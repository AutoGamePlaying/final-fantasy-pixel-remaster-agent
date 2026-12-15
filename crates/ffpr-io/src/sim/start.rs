//! New-game state for the offline fake game (`docs/migration-plan.md` §2 principle 1, §4 and
//! §6 M4; `docs/rust-plan.md` §2 R2).
//!
//! Corresponds to TypeScript `src/io/sim/start.ts`. Values the public data API can answer are
//! derived from data: world arrival points, map/area existence, character growth and item ids.
//! Values the exports do not expose (`initialize_data.csv` and the opening script chain) live in
//! the uncommitted `<deps>/sim/<game>-start.json`, with one source note per block. Party rows
//! carry character ids so later battles can use the export. A missing file is a Chinese error
//! that says which file and how to provide it.

use std::future::Future;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use ffpr_data::shared::{Env, Json, deps_dir, list, text};
use ffpr_data::{GameData, load_game_data, map_layer_at};
use serde_json::Value;
use thiserror::Error;
use tokio_util::sync::CancellationToken;

use super::repository::GameRepository;
use super::state::{GameState, is_js_whitespace};
use super::types::{
    CellTuple, ChestFlag, Facing, FlagEntry, GameScene, GameStateInit, ItemStack, PartyMemberState,
    PositionState, VehicleKind, VehicleState,
};
use super::vehicles::same_cell;

/// Errors returned while reading, validating, or resolving `<deps>/sim/<game>-start.json`.
///
/// Chinese error messages match `src/io/sim/start.ts` verbatim.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("{0}")]
pub struct SimStartError(pub String);

impl SimStartError {
    fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

/// Options accepted by [`load_start_state`].
#[derive(Debug, Clone, Default)]
pub struct LoadStartStateOptions {
    pub data: Option<Arc<GameData>>,
    pub env: Option<Env>,
}

struct ParsedPosition {
    map_id: i64,
    arrival_point: Option<i64>,
    cell: Option<CellTuple>,
    /// Distinguishes omitted (`None`), explicit `null` (`Some(None)`), and an integer layer
    /// (`Some(Some(n))`), matching TypeScript `number | null | undefined`.
    layer: Option<Option<i64>>,
    facing: Facing,
}

struct ParsedStart {
    position: ParsedPosition,
    vehicle: Option<VehicleState>,
    party: Vec<PartyMemberState>,
    items: Vec<ItemStack>,
    money: i64,
    opened_chests: Vec<ChestFlag>,
    bestiary: Vec<i64>,
    flags: Vec<FlagEntry>,
    triggered_events: Vec<String>,
    clock_ms: i64,
}

/// Returns `<deps>/sim/<game>-start.json` for `game` under `env`.
pub fn start_file_path(game: &str, env: &Env) -> PathBuf {
    deps_dir(env).join("sim").join(format!("{game}-start.json"))
}

/// Loads and validates `<deps>/sim/<game>-start.json` against `game`'s offline data, returning a
/// fresh [`GameState`].
pub async fn load_start_state(
    game: &str,
    options: LoadStartStateOptions,
    cancellation: Option<&CancellationToken>,
) -> Result<GameState, SimStartError> {
    let env = options.env.clone().unwrap_or_else(Env::process);
    let path = start_file_path(game, &env);
    let path_str = path.to_string_lossy().into_owned();
    let raw = read_start_json(&path, &path_str, cancellation).await?;
    let parsed = parse_start_file(&raw, game, &path_str)?;
    let data = match options.data {
        Some(data) => data,
        None => {
            let load_game = game.to_owned();
            let load_env = env.clone();
            run_cancellable(cancellation, async move {
                tokio::task::spawn_blocking(move || load_game_data(&load_game, &load_env))
                    .await
                    .map_err(|err| SimStartError::new(format!("装载游戏数据任务失败：{err}")))?
                    .map_err(|err| SimStartError::new(err.to_string()))
            })
            .await?
        }
    };
    if data.game != game {
        return Err(SimStartError::new(format!(
            "要装载 {game} 的开局状态，实际数据属于 {}",
            data.game
        )));
    }
    let repository = GameRepository::new(Arc::clone(&data), options.env);
    let position = resolve_position(&parsed.position, &repository)?;
    let vehicle = resolve_vehicle(parsed.vehicle, &repository)?;
    for item in &parsed.items {
        if !data.items.iter().any(|row| row.id == item.item_id) {
            return Err(SimStartError::new(format!(
                "{path_str} 的背包里有不存在的道具 {}",
                item.item_id
            )));
        }
    }
    GameState::new(GameStateInit {
        position,
        scene: Some(GameScene::Free),
        vehicle,
        party: Some(parsed.party),
        items: Some(parsed.items),
        money: Some(parsed.money),
        opened_chests: Some(parsed.opened_chests),
        bestiary: Some(parsed.bestiary),
        flags: Some(parsed.flags),
        triggered_events: Some(parsed.triggered_events),
        variables: None,
        unlocked_jobs: None,
        timers: None,
        script_overrides: None,
        entities: None,
        debug: None,
        clock_ms: Some(parsed.clock_ms),
    })
    .map_err(|err| SimStartError::new(err.to_string()))
}

async fn run_cancellable<T, F>(
    cancellation: Option<&CancellationToken>,
    future: F,
) -> Result<T, SimStartError>
where
    F: Future<Output = Result<T, SimStartError>>,
{
    match cancellation {
        None => future.await,
        Some(token) => {
            if token.is_cancelled() {
                return Err(SimStartError::new("假游戏开局状态装载已取消"));
            }
            tokio::select! {
                biased;
                () = token.cancelled() => Err(SimStartError::new("假游戏开局状态装载已取消")),
                result = future => result,
            }
        }
    }
}

async fn read_start_json(
    path: &Path,
    path_str: &str,
    cancellation: Option<&CancellationToken>,
) -> Result<Value, SimStartError> {
    let body = run_cancellable(cancellation, async {
        tokio::fs::read_to_string(path).await.map_err(|error| {
            if error.kind() == ErrorKind::NotFound {
                SimStartError::new(format!(
                    "找不到开局状态文件 {path_str}；先新开一局游戏，把起点、队伍初值和来源写进这个文件。"
                ))
            } else {
                SimStartError::new(format!("读不了开局状态文件 {path_str}：{error}"))
            }
        })
    })
    .await?;
    serde_json::from_str(&body).map_err(|error| {
        SimStartError::new(format!("读不懂开局状态文件 {path_str} 的 JSON：{error}"))
    })
}

fn parse_start_file(value: &Value, game: &str, path: &str) -> Result<ParsedStart, SimStartError> {
    let root = as_record(Some(value), &format!("{path} 的顶层"))?;
    let root_game = root.get("game").and_then(text);
    if root_game != Some(game) {
        return Err(SimStartError::new(format!(
            "{path} 的 game 不是 {game}，而是 {}",
            root_game.unwrap_or("（空）")
        )));
    }
    let sources = as_record(root.get("sources"), &format!("{path} 的 sources"))?;
    let position_label = format!("{path} 的 position");
    let position_body = as_record(root.get("position"), &position_label)?;
    let position = ParsedPosition {
        map_id: integer_field(position_body, "mapId", &position_label)?,
        arrival_point: optional_integer_field(position_body, "arrivalPoint", &position_label)?,
        cell: optional_cell_field(position_body, "cell", &position_label)?,
        layer: optional_layer_field(position_body, "layer", &position_label)?,
        facing: parse_facing(
            position_body.get("facing"),
            &format!("{path} 的 position.facing"),
        )?,
    };
    if position.arrival_point.is_none() && position.cell.is_none() {
        return Err(SimStartError::new(format!(
            "{path} 的 position 需要 arrivalPoint 或 cell 至少一个"
        )));
    }
    require_source(sources, "position", path)?;

    let vehicle = match root.get("vehicle") {
        None => None,
        Some(raw_vehicle) => Some(parse_vehicle(raw_vehicle, path)?),
    };
    if vehicle.is_some() {
        require_source(sources, "vehicle", path)?;
    }

    let party = parse_party(root.get("party"), path)?;
    require_source(sources, "party", path)?;

    let items = parse_items(root.get("inventory"), path)?;
    require_source(sources, "inventory", path)?;

    // Mirror JS `root.gil ?? root.money`: fall back when `gil` is absent or null.
    let gil_value = match root.get("gil") {
        Some(value) if !value.is_null() => Some(value),
        _ => root.get("money"),
    };
    let money = optional_integer(gil_value, &format!("{path} 的 gil"), 0)?;
    if money < 0 {
        return Err(SimStartError::new(format!("{path} 的 gil 不能为负数")));
    }
    require_source(sources, "gil", path)?;

    let flags = parse_flags(root.get("flags"), path)?;
    require_source(sources, "flags", path)?;

    let opened_chests = parse_chests(root.get("openedChests"), path)?;
    if root.contains_key("openedChests") {
        require_source(sources, "openedChests", path)?;
    }

    let bestiary = parse_numbers(root.get("bestiary"), &format!("{path} 的 bestiary"))?;
    if root.contains_key("bestiary") {
        require_source(sources, "bestiary", path)?;
    }

    let triggered_events = parse_strings(
        root.get("triggeredEvents"),
        &format!("{path} 的 triggeredEvents"),
    )?;
    if root.contains_key("triggeredEvents") {
        require_source(sources, "triggeredEvents", path)?;
    }

    let clock_ms = optional_integer(root.get("clockMs"), &format!("{path} 的 clockMs"), 0)?;
    if clock_ms < 0 {
        return Err(SimStartError::new(format!("{path} 的 clockMs 不能为负数")));
    }
    if root.contains_key("clockMs") {
        require_source(sources, "clockMs", path)?;
    }

    Ok(ParsedStart {
        position,
        vehicle,
        party,
        items,
        money,
        opened_chests,
        bestiary,
        flags,
        triggered_events,
        clock_ms,
    })
}

fn parse_vehicle(value: &Value, path: &str) -> Result<VehicleState, SimStartError> {
    let label = format!("{path} 的 vehicle");
    let body = as_record(Some(value), &label)?;
    let kind_text = body.get("kind").and_then(text);
    let Some(kind) = kind_text.and_then(VehicleKind::parse) else {
        return Err(SimStartError::new(format!(
            "{path} 的 vehicle.kind 不是已知交通工具：{}",
            kind_text.unwrap_or("（空）")
        )));
    };
    Ok(VehicleState {
        kind,
        map_id: integer_field(body, "mapId", &label)?,
        cell: cell_field(body, "cell", &label)?,
        riding: boolean_field(body, "riding", &label)?,
        enabled: None,
        transportation_id: None,
    })
}

fn parse_party(value: Option<&Value>, path: &str) -> Result<Vec<PartyMemberState>, SimStartError> {
    let rows = value.map(list).unwrap_or(&[]);
    if rows.is_empty() {
        return Err(SimStartError::new(format!("{path} 的 party 不能为空")));
    }
    let mut party = Vec::with_capacity(rows.len());
    for (index, row) in rows.iter().enumerate() {
        let label = format!("{path} 的 party[{index}]");
        let body = as_record(Some(row), &label)?;
        let character_id = optional_integer_field(body, "characterId", &label)?;
        let job_id = optional_integer_field(body, "jobId", &label)?;
        let experience =
            optional_integer(body.get("experience"), &format!("{label}.experience"), 0)?;
        party.push(PartyMemberState {
            character_id,
            name: non_empty_text(body.get("name"), &format!("{label}.name"))?,
            job_id,
            job: non_empty_text(body.get("job"), &format!("{label}.job"))?,
            level: integer_field(body, "level", &label)?,
            hp: integer_field(body, "hp", &label)?,
            max_hp: integer_field(body, "maxHp", &label)?,
            mp: integer_field(body, "mp", &label)?,
            max_mp: integer_field(body, "maxMp", &label)?,
            statuses: parse_strings(body.get("statuses"), &format!("{label}.statuses"))?,
            skills: parse_strings(body.get("skills"), &format!("{label}.skills"))?,
            equipment: None,
            experience: Some(experience),
            stats: None,
        });
    }
    Ok(party)
}

fn parse_items(value: Option<&Value>, path: &str) -> Result<Vec<ItemStack>, SimStartError> {
    let rows = value.map(list).unwrap_or(&[]);
    let mut items = Vec::with_capacity(rows.len());
    for (index, row) in rows.iter().enumerate() {
        let label = format!("{path} 的 inventory[{index}]");
        let body = as_record(Some(row), &label)?;
        let item_id = integer_field(body, "itemId", &label)?;
        let count = integer_field(body, "count", &label)?;
        if count <= 0 {
            return Err(SimStartError::new(format!("{label}.count 必须大于 0")));
        }
        items.push(ItemStack { item_id, count });
    }
    Ok(items)
}

fn parse_flags(value: Option<&Value>, path: &str) -> Result<Vec<FlagEntry>, SimStartError> {
    let rows = value.map(list).unwrap_or(&[]);
    let mut flags = Vec::with_capacity(rows.len());
    for (index, row) in rows.iter().enumerate() {
        let label = format!("{path} 的 flags[{index}]");
        let body = as_record(Some(row), &label)?;
        flags.push(FlagEntry {
            kind: non_empty_text(body.get("kind"), &format!("{label}.kind"))?,
            index: integer_field(body, "index", &label)?,
            value: integer_field(body, "value", &label)?,
        });
    }
    Ok(flags)
}

fn parse_chests(value: Option<&Value>, path: &str) -> Result<Vec<ChestFlag>, SimStartError> {
    let rows = value.map(list).unwrap_or(&[]);
    let mut chests = Vec::with_capacity(rows.len());
    for (index, row) in rows.iter().enumerate() {
        let label = format!("{path} 的 openedChests[{index}]");
        let body = as_record(Some(row), &label)?;
        chests.push(ChestFlag {
            map_id: integer_field(body, "mapId", &label)?,
            flag_id: integer_field(body, "flagId", &label)?,
        });
    }
    Ok(chests)
}

fn parse_numbers(value: Option<&Value>, path: &str) -> Result<Vec<i64>, SimStartError> {
    let Some(value) = value else {
        return Ok(Vec::new());
    };
    let rows = list(value);
    let mut numbers = Vec::with_capacity(rows.len());
    for (index, item) in rows.iter().enumerate() {
        let Some(number) = json_integer(item) else {
            return Err(SimStartError::new(format!("{path}[{index}] 不是整数")));
        };
        numbers.push(number);
    }
    Ok(numbers)
}

fn parse_strings(value: Option<&Value>, path: &str) -> Result<Vec<String>, SimStartError> {
    let Some(value) = value else {
        return Ok(Vec::new());
    };
    let rows = list(value);
    let mut strings = Vec::with_capacity(rows.len());
    for (index, item) in rows.iter().enumerate() {
        let Some(entry) = item.as_str() else {
            return Err(SimStartError::new(format!("{path}[{index}] 不是字符串")));
        };
        strings.push(entry.to_owned());
    }
    Ok(strings)
}

fn resolve_position(
    position: &ParsedPosition,
    repository: &GameRepository,
) -> Result<PositionState, SimStartError> {
    let Some(map) = repository.map(position.map_id) else {
        return Err(SimStartError::new(format!(
            "开局位置的地图 {} 不在游戏数据里",
            position.map_id
        )));
    };
    let mut cell = position.cell;
    if let Some(arrival_point) = position.arrival_point {
        let point = repository.world_point(position.map_id, arrival_point);
        let Some(point_cell) = point.cell else {
            return Err(SimStartError::new(format!(
                "开局到达点解析失败：{}",
                point.reason.as_deref().unwrap_or("没有落点")
            )));
        };
        if let Some(written) = cell
            && !same_cell(written, point_cell)
        {
            return Err(SimStartError::new(format!(
                "开局位置同时写了 cell ({},{}) 和到达点 {arrival_point}（落点 ({},{})），两者不一致",
                written[0], written[1], point_cell[0], point_cell[1]
            )));
        }
        cell = Some(point_cell);
    }
    let Some(cell) = cell else {
        return Err(SimStartError::new(format!(
            "开局位置的地图 {} 没有格子",
            position.map_id
        )));
    };
    let layer = match position.layer {
        Some(explicit) => explicit,
        None => {
            if map.world.is_some() {
                Some(0)
            } else {
                map_layer_at(&map.file, cell).map(i64::from)
            }
        }
    };
    if layer.is_none() && !map.collision.is_empty() {
        return Err(SimStartError::new(format!(
            "开局位置 ({},{}) 在带碰撞的地图 {} 上没有层",
            cell[0], cell[1], position.map_id
        )));
    }
    Ok(PositionState {
        map_id: position.map_id,
        cell,
        layer,
        facing: position.facing,
    })
}

fn resolve_vehicle(
    vehicle: Option<VehicleState>,
    repository: &GameRepository,
) -> Result<Option<VehicleState>, SimStartError> {
    let Some(vehicle) = vehicle else {
        return Ok(None);
    };
    if repository.map(vehicle.map_id).is_none() {
        return Err(SimStartError::new(format!(
            "开局交通工具的地图 {} 不在游戏数据里",
            vehicle.map_id
        )));
    }
    Ok(Some(vehicle))
}

fn require_source(sources: &Json, key: &str, path: &str) -> Result<(), SimStartError> {
    let valid = sources
        .get(key)
        .and_then(Value::as_str)
        .is_some_and(|value| !value.trim_matches(is_js_whitespace).is_empty());
    if !valid {
        return Err(SimStartError::new(format!(
            "{path} 的 sources.{key} 必须写明这个值的来源"
        )));
    }
    Ok(())
}

fn as_record<'a>(value: Option<&'a Value>, label: &str) -> Result<&'a Json, SimStartError> {
    value
        .and_then(Value::as_object)
        .ok_or_else(|| SimStartError::new(format!("{label} 不是对象")))
}

fn json_integer(value: &Value) -> Option<i64> {
    if let Some(integer) = value.as_i64() {
        return Some(integer);
    }
    if let Some(unsigned) = value.as_u64() {
        return i64::try_from(unsigned).ok();
    }
    let float = value.as_f64()?;
    if float.is_finite()
        && float.fract() == 0.0
        && float >= (i64::MIN as f64)
        && float < 9_223_372_036_854_775_808.0
    {
        Some(float as i64)
    } else {
        None
    }
}

fn integer_field(body: &Json, key: &str, path: &str) -> Result<i64, SimStartError> {
    body.get(key)
        .and_then(json_integer)
        .ok_or_else(|| SimStartError::new(format!("{path}.{key} 不是整数")))
}

fn optional_integer_field(
    body: &Json,
    key: &str,
    path: &str,
) -> Result<Option<i64>, SimStartError> {
    if !body.contains_key(key) {
        return Ok(None);
    }
    integer_field(body, key, path).map(Some)
}

fn optional_integer(
    value: Option<&Value>,
    path: &str,
    fallback: i64,
) -> Result<i64, SimStartError> {
    let Some(value) = value else {
        return Ok(fallback);
    };
    json_integer(value).ok_or_else(|| SimStartError::new(format!("{path} 不是整数")))
}

fn optional_cell_field(
    body: &Json,
    key: &str,
    path: &str,
) -> Result<Option<CellTuple>, SimStartError> {
    if !body.contains_key(key) {
        return Ok(None);
    }
    cell_field(body, key, path).map(Some)
}

fn cell_field(body: &Json, key: &str, path: &str) -> Result<CellTuple, SimStartError> {
    let invalid = || SimStartError::new(format!("{path}.{key} 不是 [x, y] 整数格"));
    let Some(array) = body.get(key).and_then(Value::as_array) else {
        return Err(invalid());
    };
    if array.len() < 2 {
        return Err(invalid());
    }
    let (Some(x), Some(y)) = (json_integer(&array[0]), json_integer(&array[1])) else {
        return Err(invalid());
    };
    Ok([x, y])
}

fn optional_layer_field(
    body: &Json,
    key: &str,
    path: &str,
) -> Result<Option<Option<i64>>, SimStartError> {
    let Some(value) = body.get(key) else {
        return Ok(None);
    };
    if value.is_null() {
        return Ok(Some(None));
    }
    let Some(layer) = json_integer(value).filter(|&n| n >= 0) else {
        return Err(SimStartError::new(format!(
            "{path}.{key} 不是非负整数或 null"
        )));
    };
    Ok(Some(Some(layer)))
}

fn boolean_field(body: &Json, key: &str, path: &str) -> Result<bool, SimStartError> {
    body.get(key)
        .and_then(Value::as_bool)
        .ok_or_else(|| SimStartError::new(format!("{path}.{key} 不是布尔值")))
}

fn non_empty_text(value: Option<&Value>, path: &str) -> Result<String, SimStartError> {
    let Some(result) = value
        .and_then(text)
        .filter(|candidate| !candidate.trim_matches(is_js_whitespace).is_empty())
    else {
        return Err(SimStartError::new(format!("{path} 不是非空字符串")));
    };
    Ok(result.to_owned())
}

fn parse_facing(value: Option<&Value>, path: &str) -> Result<Facing, SimStartError> {
    value
        .and_then(text)
        .and_then(Facing::parse)
        .ok_or_else(|| SimStartError::new(format!("{path} 不是 Up/Right/Down/Left")))
}

#[cfg(test)]
mod tests {
    use ffpr_data::shared::Env;

    use crate::sim::testing::{fixture_game_data, fixture_start_state, sim_fixture_deps};
    use crate::sim::types::{
        ChestFlag, Facing, FlagEntry, GameScene, ItemStack, PositionState, VehicleKind,
        VehicleState,
    };

    use super::{LoadStartStateOptions, load_start_state};

    // --- Ported from test/io/sim/start.test.ts ---

    #[tokio::test]
    async fn a_new_game_starts_at_the_world_arrival_point_with_party_bag_and_flags() {
        let state = fixture_start_state().await;
        let snapshot = state.snapshot();

        assert_eq!(
            snapshot.position,
            PositionState {
                map_id: 1,
                cell: [2, 2],
                layer: Some(0),
                facing: Facing::Right,
            }
        );
        assert_eq!(snapshot.scene, GameScene::Free);
        assert_eq!(
            snapshot.vehicle,
            Some(VehicleState {
                kind: VehicleKind::Chocobo,
                map_id: 1,
                cell: [2, 2],
                riding: true,
                enabled: None,
                transportation_id: None,
            })
        );
        let party_rows: Vec<(&str, &str, i64, i64)> = snapshot
            .party
            .iter()
            .map(|member| {
                (
                    member.name.as_str(),
                    member.job.as_str(),
                    member.level,
                    member.hp,
                )
            })
            .collect();
        assert_eq!(party_rows, vec![("测试勇者", "自由人", 1, 30)]);
        assert_eq!(
            snapshot.items,
            vec![
                ItemStack {
                    item_id: 10,
                    count: 1,
                },
                ItemStack {
                    item_id: 20,
                    count: 2,
                },
            ]
        );
        assert_eq!(snapshot.money, 500);
        assert_eq!(
            snapshot.flags,
            vec![FlagEntry {
                kind: "ScenarioFlag1".to_owned(),
                index: 0,
                value: 1,
            }]
        );
        assert_eq!(snapshot.bestiary, vec![500]);
        assert_eq!(
            snapshot.opened_chests,
            vec![ChestFlag {
                map_id: 2,
                flag_id: 11,
            }]
        );
        assert_eq!(snapshot.triggered_events, vec!["2:ev_test.json:7"]);
        assert_eq!(snapshot.clock_ms, 1000);
    }

    #[tokio::test]
    async fn a_missing_start_file_is_reported_in_chinese_with_the_expected_path() {
        let data = fixture_game_data();
        let missing_dir = sim_fixture_deps().join("missing");
        let env = Env::from_pairs([("FFPR_DEPS", missing_dir.to_string_lossy().into_owned())]);
        let err = load_start_state(
            "ff1",
            LoadStartStateOptions {
                data: Some(data),
                env: Some(env),
            },
            None,
        )
        .await
        .expect_err("missing start file should fail");
        let message = err.to_string();
        assert!(message.contains("找不到开局状态文件"), "{message}");
        assert!(message.contains("ff1-start.json"), "{message}");
    }

    #[tokio::test]
    async fn an_arrival_point_that_disagrees_with_the_files_cell_is_rejected() {
        let data = fixture_game_data();
        let bad_dir = sim_fixture_deps().join("bad");
        let env = Env::from_pairs([("FFPR_DEPS", bad_dir.to_string_lossy().into_owned())]);
        let err = load_start_state(
            "ff1",
            LoadStartStateOptions {
                data: Some(data),
                env: Some(env),
            },
            None,
        )
        .await
        .expect_err("disagreeing arrivalPoint and cell should fail");
        assert!(err.to_string().contains("两者不一致"), "{err}");
    }

    #[tokio::test]
    async fn a_start_file_without_source_notes_is_rejected() {
        let data = fixture_game_data();
        let nosource_dir = sim_fixture_deps().join("nosource");
        let env = Env::from_pairs([("FFPR_DEPS", nosource_dir.to_string_lossy().into_owned())]);
        let err = load_start_state(
            "ff1",
            LoadStartStateOptions {
                data: Some(data),
                env: Some(env),
            },
            None,
        )
        .await
        .expect_err("missing sources.position should fail");
        assert!(err.to_string().contains("sources.position"), "{err}");
    }
}
