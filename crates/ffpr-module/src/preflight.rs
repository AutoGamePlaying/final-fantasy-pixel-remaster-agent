//! Fake-game pre-run implementation for the submit gate (task 67, `docs/migration-plan.md` §2
//! principle 3 and §6 M7; `docs/rust-plan.md` §2 R4).
//!
//! Corresponds to TypeScript `src/host/preflight.ts`. `ffpr_planner::gate` owns the contract;
//! this host module composes the executor with `ffpr_io::sim`, builds the same report the command
//! line prints, verifies the ending event's flags with `verify_chapter_goal`, and saves the passed
//! chapter's end state for the next chapter's pre-run.
//!
//! The snapshot is written when the pre-run passes, not only when an executor runs the chapter.
//! That is deliberate: `execute=none` still has to support planning chapters 1, 2 and 3 in a row,
//! so each accepted plan leaves the next chapter a start state. `execute=sim` overwrites the same
//! file with its own end state after the background run finishes.
//!
//! The pre-run never calls a model. Its progress lives in a temporary directory and its structured
//! log goes to `run/preflight-<game>.jsonl`, keeping fake-game events out of real-run reports,
//! resume and the sidebar. Only the end-state snapshot shares `<deps>/run/` with real runs.
//! The start state is explicit: chapter 1 loads the new-game file, later chapters must have the
//! previous chapter's snapshot. A missing snapshot is a Chinese failure, never a fresh game.

use std::collections::HashMap;
use std::future::Future;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError, Weak};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{anyhow, bail};
use ffpr_data::shared::{Env, format_js_number, js_round, run_dir};
use ffpr_data::{FlagGraph, GameData, NpcDoorOpener, npc_door_openers_for_map};
use ffpr_io::sim::{
    GameRepository, GameState, GameStateInit, LoadStartStateOptions, load_start_state,
};
use ffpr_planner::gate::{
    ChapterPreflight, DEFAULT_PREFLIGHT_TIMEOUT_MS, PreflightGoalResult, PreflightGoalStatus,
    PreflightRequest, PreflightResult, PreflightSignal, PreflightStart, PreflightStartKind,
    PreflightStationResult, PreflightStationStatus,
};
use ffpr_runner::{
    BuildChapterRunReportInput, ChapterGoalStatus, ChapterNowFn, ChapterOptions, ChapterPlan,
    ChapterRunReport, ChapterRunStatus, RunEvent, RunLogger, RunLoggerOptions, RunReportFallback,
    RunReportStationResult, RunnerContextInput, StationPolicy, StationTarget,
    build_chapter_run_report, create_runner_context, execute_chapter, format_iso_millis,
    read_run_events, verify_chapter_goal,
};
use serde_json::{Map, Value, json};
use time::OffsetDateTime;
use tokio::fs;
use tokio_util::sync::CancellationToken;

use crate::sim_io::{OpenSimGameOptions, open_sim_game};

const YES_NO_MESSAGE_KEYS: [&str; 2] = ["MSG_SYSTEM_099", "MSG_SYSTEM_100"];

const SNAPSHOT_ARRAY_KEYS: [&str; 11] = [
    "party",
    "items",
    "openedChests",
    "bestiary",
    "flags",
    "triggeredEvents",
    "variables",
    "unlockedJobs",
    "timers",
    "scriptOverrides",
    "debug",
];

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

type RunnerDataCache = HashMap<usize, (Weak<GameData>, Arc<GameData>)>;

fn preflight_runner_data_cache() -> &'static Mutex<RunnerDataCache> {
    static CACHE: OnceLock<Mutex<RunnerDataCache>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

#[cfg(test)]
static RUNNER_DATA_CLONE_COUNTS: OnceLock<Mutex<HashMap<usize, usize>>> = OnceLock::new();

#[cfg(test)]
fn record_runner_data_clone(key: usize) {
    let mut counts = RUNNER_DATA_CLONE_COUNTS
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    *counts.entry(key).or_insert(0) += 1;
}

#[cfg(test)]
fn runner_data_clone_count(key: usize) -> usize {
    RUNNER_DATA_CLONE_COUNTS
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(&key)
        .copied()
        .unwrap_or(0)
}

/// 12-13 (task 108): the fake game keeps full `self.data` so NPC-scripted doors stay closed
/// dynamic solids, while the runner's view clears `npc_door_openers` so task 107's runtime
/// auto-opener cannot silently hide a missing NPC talk/choose station. The stripped copy is
/// cached per live source `GameData` allocation, so repeated pre-runs do not deep-clone the whole
/// game data every time. The cache holds a `Weak` source and checks `Arc::ptr_eq` on a hit, so a
/// freed source whose address is reused by another `GameData` never returns a stale copy; dead
/// entries are pruned on each access so test fixtures do not grow the cache forever.
fn preflight_runner_data(data: &Arc<GameData>) -> Arc<GameData> {
    let key = Arc::as_ptr(data) as usize;
    let mut cache = preflight_runner_data_cache()
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    cache.retain(|_, (source, _)| source.strong_count() > 0);
    if let Some((source, stripped)) = cache.get(&key)
        && let Some(cached_source) = source.upgrade()
        && Arc::ptr_eq(&cached_source, data)
    {
        return Arc::clone(stripped);
    }
    let mut stripped = (**data).clone();
    stripped.npc_door_openers = Vec::new();
    #[cfg(test)]
    record_runner_data_clone(key);
    let stripped = Arc::new(stripped);
    cache.insert(key, (Arc::downgrade(data), Arc::clone(&stripped)));
    stripped
}

/// Fake-game events stay separate from the real `run-<game>.jsonl` consumed by reports.
pub fn preflight_run_file(game: &str, env: &Env) -> PathBuf {
    run_dir(env).join(format!("preflight-{game}.jsonl"))
}

/// `<deps>/run/chapter-<n>-end-<game>.json`; one passed pre-run per chapter.
pub fn chapter_end_state_path(game: &str, chapter: i64, env: &Env) -> anyhow::Result<PathBuf> {
    if chapter <= 0 {
        bail!("章节终局状态要按正整数章号保存，收到 {chapter}");
    }
    Ok(run_dir(env).join(format!("chapter-{chapter}-end-{game}.json")))
}

/// The highest chapter that has a saved end state, or `None` before the first passed pre-run.
/// Offline planning uses it together with the progress file to decide the next chapter without
/// touching the game host. A missing `<deps>/run/` is normal and means "no snapshot".
pub async fn latest_chapter_end_number(
    game: &str,
    env: &Env,
    signal: Option<&CancellationToken>,
) -> anyhow::Result<Option<i64>> {
    if signal.is_some_and(CancellationToken::is_cancelled) {
        bail!("操作已取消");
    }
    let directory = run_dir(env);
    let mut entries = match fs::read_dir(&directory).await {
        Ok(entries) => entries,
        Err(error) => {
            if signal.is_some_and(CancellationToken::is_cancelled) {
                bail!("操作已取消");
            }
            if error.kind() == ErrorKind::NotFound {
                return Ok(None);
            }
            bail!("列不出章终局状态目录 {}：{error}", directory.display());
        }
    };
    let prefix = "chapter-";
    let suffix = format!("-end-{game}.json");
    let mut latest: Option<i64> = None;
    loop {
        if signal.is_some_and(CancellationToken::is_cancelled) {
            bail!("操作已取消");
        }
        let next = entries
            .next_entry()
            .await
            .map_err(|error| anyhow!("列不出章终局状态目录 {}：{error}", directory.display()))?;
        let Some(entry) = next else {
            break;
        };
        let file_type = match entry.file_type().await {
            Ok(file_type) => file_type,
            Err(_) => continue,
        };
        if !file_type.is_file() {
            continue;
        }
        let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
            continue;
        };
        if name.len() <= prefix.len() + suffix.len()
            || !name.starts_with(prefix)
            || !name.ends_with(&suffix)
        {
            continue;
        }
        let digits = &name[prefix.len()..name.len() - suffix.len()];
        if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        if let Ok(chapter) = digits.parse::<i64>()
            && chapter > 0
            && latest.is_none_or(|current| chapter > current)
        {
            latest = Some(chapter);
        }
    }
    Ok(latest)
}

/// Encodes a [`GameState`] into the opaque JSON payload stored on [`PreflightStart::state`].
pub fn game_state_to_preflight_value(state: &GameState) -> Value {
    let snapshot = state.snapshot();
    let init = GameStateInit {
        position: snapshot.position,
        scene: Some(snapshot.scene),
        vehicle: snapshot.vehicle,
        party: Some(snapshot.party),
        items: Some(snapshot.items),
        money: Some(snapshot.money),
        opened_chests: Some(snapshot.opened_chests),
        bestiary: Some(snapshot.bestiary),
        flags: Some(snapshot.flags),
        triggered_events: Some(snapshot.triggered_events),
        variables: Some(snapshot.variables),
        unlocked_jobs: Some(snapshot.unlocked_jobs),
        timers: Some(snapshot.timers),
        script_overrides: Some(snapshot.script_overrides),
        entities: Some(snapshot.entities),
        debug: Some(snapshot.debug),
        clock_ms: Some(snapshot.clock_ms),
    };
    // `GameStateInit` only holds integers, strings, booleans, enums and vectors; serialization is
    // infallible.
    serde_json::to_value(init).expect("GameStateInit serializes to JSON")
}

/// Reconstructs a [`GameState`] from [`PreflightStart::state`].
pub fn game_state_from_preflight_value(value: &Value) -> Result<GameState, String> {
    let Some(obj) = value.as_object() else {
        return Err("不是假游戏状态对象".to_owned());
    };
    if !obj.get("position").is_some_and(Value::is_object) {
        return Err("缺少 position".to_owned());
    }
    let init: GameStateInit =
        serde_json::from_value(value.clone()).map_err(|error| error.to_string())?;
    GameState::new(init).map_err(|error| error.to_string())
}

/// Options accepted by [`load_preflight_start`].
pub struct LoadPreflightStartOptions {
    pub game: String,
    pub chapter: i64,
    pub data: Arc<GameData>,
    pub env: Option<Env>,
    pub signal: Option<CancellationToken>,
}

/// Chapter 1 starts from the new-game file the command line uses. Later chapters require the
/// previous chapter's saved end state; there is deliberately no fallback to a new game, because
/// that would pre-run chapter N against world flags it can never have.
pub async fn load_preflight_start(
    options: LoadPreflightStartOptions,
) -> anyhow::Result<PreflightStart> {
    if options.chapter <= 0 {
        bail!("预跑要按正整数章号取起始状态，收到 {}", options.chapter);
    }
    let env = options.env.unwrap_or_else(Env::process);
    if options.chapter == 1 {
        let state = load_start_state(
            &options.game,
            LoadStartStateOptions {
                data: Some(options.data),
                env: Some(env),
            },
            options.signal.as_ref(),
        )
        .await
        .map_err(|error| {
            if options
                .signal
                .as_ref()
                .is_some_and(CancellationToken::is_cancelled)
            {
                return anyhow!("操作已取消");
            }
            anyhow!("缺第 1 章的新游戏假游戏状态，无法预跑：{error}")
        })?;
        return Ok(PreflightStart {
            kind: PreflightStartKind::NewGame,
            label: "第 1 章新游戏状态".to_owned(),
            state: game_state_to_preflight_value(&state),
        });
    }
    let previous = options.chapter - 1;
    let path = chapter_end_state_path(&options.game, previous, &env)?;
    if options
        .signal
        .as_ref()
        .is_some_and(CancellationToken::is_cancelled)
    {
        bail!("操作已取消");
    }
    let body = match fs::read_to_string(&path).await {
        Ok(body) => body,
        Err(error) => {
            if options
                .signal
                .as_ref()
                .is_some_and(CancellationToken::is_cancelled)
            {
                bail!("操作已取消");
            }
            if error.kind() == ErrorKind::NotFound {
                bail!(
                    "缺上一章（第 {previous} 章）的假游戏状态，无法预跑：{} 不存在。\
                     先让第 {previous} 章的预跑通过。",
                    path.display()
                );
            }
            bail!("读不了上一章的假游戏状态 {}：{error}", path.display());
        }
    };
    let parsed: Value = serde_json::from_str(&body).map_err(|error| {
        anyhow!(
            "读不懂上一章的假游戏状态 {} 的 JSON：{error}",
            path.display()
        )
    })?;
    let state = parse_chapter_end_state(&parsed, &options.game, previous, &path)?;
    Ok(PreflightStart {
        kind: PreflightStartKind::Snapshot,
        label: format!("第 {previous} 章预跑的终局状态"),
        state: game_state_to_preflight_value(&state),
    })
}

fn js_value_string(value: Option<&Value>) -> String {
    match value {
        None => "undefined".to_owned(),
        Some(Value::Null) => "null".to_owned(),
        Some(Value::Bool(flag)) => flag.to_string(),
        Some(Value::Number(number)) => number
            .as_f64()
            .map(format_js_number)
            .unwrap_or_else(|| number.to_string()),
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(_)) => value.map(Value::to_string).unwrap_or_default(),
        Some(Value::Object(_)) => "[object Object]".to_owned(),
    }
}

fn parse_chapter_end_state(
    value: &Value,
    game: &str,
    chapter: i64,
    path: &Path,
) -> anyhow::Result<GameState> {
    let shown = path.display();
    let Some(record) = value.as_object() else {
        bail!("上一章的假游戏状态 {shown} 不是 JSON 对象");
    };
    if record.get("version").and_then(Value::as_f64) != Some(1.0) {
        bail!("上一章的假游戏状态 {shown} 的 version 不是 1");
    }
    if record.get("game").and_then(Value::as_str) != Some(game) {
        bail!(
            "上一章的假游戏状态 {shown} 属于 {}，不是 {game}",
            js_value_string(record.get("game"))
        );
    }
    if record.get("chapter").and_then(Value::as_f64) != Some(chapter as f64) {
        bail!(
            "上一章的假游戏状态 {shown} 是第 {} 章，不是 {chapter}",
            js_value_string(record.get("chapter"))
        );
    }
    let Some(body) = record.get("state").and_then(Value::as_object) else {
        bail!("上一章的假游戏状态 {shown} 没有 state 对象");
    };
    if !body.get("position").is_some_and(Value::is_object) {
        bail!("上一章的假游戏状态 {shown} 没有 position");
    }
    for key in SNAPSHOT_ARRAY_KEYS {
        if let Some(entry) = body.get(key)
            && !entry.is_array()
        {
            bail!("上一章的假游戏状态 {shown} 的 state.{key} 不是数组");
        }
    }
    let init: GameStateInit = serde_json::from_value(Value::Object(body.clone()))
        .map_err(|error| anyhow!("上一章的假游戏状态 {shown} 用不了：{error}"))?;
    GameState::new(init).map_err(|error| anyhow!("上一章的假游戏状态 {shown} 用不了：{error}"))
}

/// Options accepted by [`save_chapter_end_state`].
pub struct SaveChapterEndStateOptions<'a> {
    pub game: &'a str,
    pub chapter: i64,
    pub state: &'a GameState,
    pub env: Option<&'a Env>,
    pub signal: Option<&'a CancellationToken>,
    pub now: Option<ChapterNowFn>,
}

fn unique_temp_path(target: &Path) -> PathBuf {
    let pid = std::process::id();
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let mut raw = target.as_os_str().to_os_string();
    raw.push(format!(".{pid}.{nanos}-{seq:016x}.tmp"));
    PathBuf::from(raw)
}

/// Save only what the next pre-run needs; dialog/save-slot UI state is not part of a start.
pub async fn save_chapter_end_state(
    options: SaveChapterEndStateOptions<'_>,
) -> anyhow::Result<PathBuf> {
    let owned_env;
    let env = match options.env {
        Some(env) => env,
        None => {
            owned_env = Env::process();
            &owned_env
        }
    };
    let path = chapter_end_state_path(options.game, options.chapter, env)?;
    let snapshot = options.state.snapshot();
    let now = options
        .now
        .unwrap_or_else(|| Arc::new(OffsetDateTime::now_utc));

    // Preserve exact TypeScript key order and explicit `null` for `vehicle` (omit `entities`,
    // `dialog`, `nameInput`, `saves`, `savedGame`, matching `saveChapterEndState` in preflight.ts).
    let mut state_map = Map::new();
    state_map.insert(
        "position".to_owned(),
        serde_json::to_value(snapshot.position)?,
    );
    state_map.insert("scene".to_owned(), serde_json::to_value(snapshot.scene)?);
    state_map.insert(
        "vehicle".to_owned(),
        serde_json::to_value(snapshot.vehicle)?,
    );
    state_map.insert("party".to_owned(), serde_json::to_value(&snapshot.party)?);
    state_map.insert("items".to_owned(), serde_json::to_value(&snapshot.items)?);
    state_map.insert("money".to_owned(), json!(snapshot.money));
    state_map.insert(
        "openedChests".to_owned(),
        serde_json::to_value(&snapshot.opened_chests)?,
    );
    state_map.insert(
        "bestiary".to_owned(),
        serde_json::to_value(&snapshot.bestiary)?,
    );
    state_map.insert("flags".to_owned(), serde_json::to_value(&snapshot.flags)?);
    state_map.insert(
        "triggeredEvents".to_owned(),
        serde_json::to_value(&snapshot.triggered_events)?,
    );
    state_map.insert(
        "variables".to_owned(),
        serde_json::to_value(&snapshot.variables)?,
    );
    state_map.insert(
        "unlockedJobs".to_owned(),
        serde_json::to_value(&snapshot.unlocked_jobs)?,
    );
    state_map.insert("timers".to_owned(), serde_json::to_value(&snapshot.timers)?);
    state_map.insert(
        "scriptOverrides".to_owned(),
        serde_json::to_value(&snapshot.script_overrides)?,
    );
    state_map.insert("debug".to_owned(), serde_json::to_value(&snapshot.debug)?);
    state_map.insert("clockMs".to_owned(), json!(snapshot.clock_ms));

    let mut file_map = Map::new();
    file_map.insert("version".to_owned(), json!(1));
    file_map.insert("game".to_owned(), json!(options.game));
    file_map.insert("chapter".to_owned(), json!(options.chapter));
    file_map.insert("savedAt".to_owned(), json!(format_iso_millis(now())));
    file_map.insert("state".to_owned(), Value::Object(state_map));

    let mut body = serde_json::to_string_pretty(&Value::Object(file_map))?;
    body.push('\n');

    let temporary = unique_temp_path(&path);
    let write_result: anyhow::Result<()> = async {
        if options.signal.is_some_and(CancellationToken::is_cancelled) {
            bail!("操作已取消");
        }
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent).await?;
        }
        if options.signal.is_some_and(CancellationToken::is_cancelled) {
            bail!("操作已取消");
        }
        fs::write(&temporary, body.as_bytes()).await?;
        if options.signal.is_some_and(CancellationToken::is_cancelled) {
            bail!("操作已取消");
        }
        fs::rename(&temporary, &path).await?;
        Ok(())
    }
    .await;

    match write_result {
        Ok(()) => Ok(path),
        Err(error) => {
            // The temporary file may not exist; the original error is the actionable one.
            let _ = fs::remove_file(&temporary).await;
            bail!("写不了章节终局状态 {}：{error}", path.display());
        }
    }
}

/// Options accepted by [`SimChapterPreflight::new`].
pub struct SimChapterPreflightOptions {
    pub game: String,
    pub data: Arc<GameData>,
    pub graph: Option<FlagGraph>,
    pub env: Option<Env>,
    pub now: Option<ChapterNowFn>,
}

fn timeout_of(request: &PreflightRequest) -> anyhow::Result<i64> {
    match request.timeout_ms {
        None => Ok(DEFAULT_PREFLIGHT_TIMEOUT_MS),
        Some(value) if value <= 0 => bail!("预跑时间上限要是正数，收到 {value}"),
        Some(value) => Ok(value.max(1)),
    }
}

/// Mirrors `/走不过去|到不了|找不到.*路|无路|blocked|unreachable/iu` in `src/host/preflight.ts`.
fn is_walk_block_reason(reason: &str) -> bool {
    if reason.contains("走不过去") || reason.contains("到不了") || reason.contains("无路")
    {
        return true;
    }
    let lower = reason.to_ascii_lowercase();
    if lower.contains("blocked") || lower.contains("unreachable") {
        return true;
    }
    for line in reason.split(['\n', '\r', '\u{2028}', '\u{2029}']) {
        if let Some(pos) = line.find("找不到")
            && line[pos + "找不到".len()..].contains('路')
        {
            return true;
        }
    }
    false
}

fn target_map_id(target: Option<&StationTarget>) -> Option<i64> {
    match target? {
        StationTarget::Map(r) => Some(r.map_id),
        StationTarget::Event(r) => Some(r.map_id),
        StationTarget::Npc(r) => Some(r.map_id),
        StationTarget::Chest(r) => Some(r.map_id),
        StationTarget::HiddenItem(r) => Some(r.map_id),
        StationTarget::Exit(r) => Some(r.map_id),
        StationTarget::SavePoint(r) => Some(r.map_id),
        StationTarget::RestorePoint(r) => Some(r.map_id),
        StationTarget::Shop(_) | StationTarget::Boss(_) => None,
    }
}

fn closed_npc_door_choice_text<'a>(
    opener: &NpcDoorOpener,
    repository: &'a GameRepository,
) -> Option<&'a str> {
    let choice_index = opener.choice_index?;
    if opener.choice_count != Some(2) {
        return None;
    }
    let index = usize::try_from(choice_index).ok()?;
    let key = *YES_NO_MESSAGE_KEYS.get(index)?;
    repository.message_text(key)
}

fn format_npc_door_hint_group(
    map_id: i64,
    group: &[&NpcDoorOpener],
    repository: &GameRepository,
) -> String {
    let Some(first) = group.first().copied() else {
        return String::new();
    };
    let doors = group
        .iter()
        .map(|entry| {
            format!(
                "({},{})「{}」",
                entry.door.cell[0], entry.door.cell[1], entry.door.name
            )
        })
        .collect::<Vec<_>>()
        .join("、");
    let mut npc_ref_map = Map::new();
    npc_ref_map.insert("kind".to_owned(), json!("npc"));
    npc_ref_map.insert("mapId".to_owned(), json!(map_id));
    npc_ref_map.insert("file".to_owned(), json!(first.npc.file));
    npc_ref_map.insert("entityId".to_owned(), json!(first.npc.entity_id));
    let npc_ref = serde_json::to_string(&Value::Object(npc_ref_map)).unwrap_or_default();
    let npc_at = format!("({},{})", first.npc.cell[0], first.npc.cell[1]);
    let label = closed_npc_door_choice_text(first, repository);
    let how = match first.choice_index {
        None => "对话即可打开（do: \"talk\"）".to_owned(),
        Some(choice_index) => {
            let label_text = label.map_or_else(String::new, |text| format!("「{text}」"));
            format!(
                "对话，选第 {} 项{label_text}（do: \"choose\", choose: {choice_index}）才打开",
                choice_index + 1
            )
        }
    };
    format!(
        "地图 {map_id} 仍有未打开的门 {doors}：\
         需先加站与 NPC {npc_ref}「{}」{npc_at} {how}（脚本 {}）",
        first.npc.name, first.script_name
    )
}

/// When a station stops on a walk-block and the map still has an active NPC-scripted door, attach
/// the door and its data-derived NPC opener so the planner sees how to open it instead of only
/// "走不过去" (task 108).
fn closed_npc_door_hint(
    data: &GameData,
    state: &GameState,
    repository: &GameRepository,
    plan: &ChapterPlan,
    station: &PreflightStationResult,
) -> String {
    if !matches!(
        station.result,
        PreflightStationStatus::Failed | PreflightStationStatus::Blocked
    ) {
        return String::new();
    }
    let Some(reason) = station.reason.as_deref() else {
        return String::new();
    };
    if !is_walk_block_reason(reason) {
        return String::new();
    }
    let planned = usize::try_from(station.segment)
        .ok()
        .and_then(|segment| plan.segments.get(segment))
        .and_then(|segment| {
            usize::try_from(station.station)
                .ok()
                .and_then(|idx| segment.stations.get(idx))
        });

    let mut map_ids: Vec<i64> = Vec::new();
    if let Some(planned_map) = target_map_id(planned.map(|item| &item.target)) {
        map_ids.push(planned_map);
    }
    let current_map = state.snapshot().position.map_id;
    if !map_ids.contains(&current_map) {
        map_ids.push(current_map);
    }

    let mut hints: Vec<String> = Vec::new();
    for map_id in map_ids {
        let active: Vec<NpcDoorOpener> = npc_door_openers_for_map(data, map_id)
            .into_iter()
            .filter(|opener| {
                state
                    .entity_state(map_id, opener.door.entity_id)
                    .is_none_or(|entity| entity.active)
            })
            .collect();
        if active.is_empty() {
            continue;
        }
        let mut grouped: Vec<(String, Vec<&NpcDoorOpener>)> = Vec::new();
        for opener in &active {
            let choice_part = opener
                .choice_index
                .map_or_else(|| "null".to_owned(), |idx| idx.to_string());
            let key = format!(
                "{}:{}:{choice_part}",
                opener.npc.entity_id, opener.script_id
            );
            if let Some((_, list)) = grouped.iter_mut().find(|(existing, _)| existing == &key) {
                list.push(opener);
            } else {
                grouped.push((key, vec![opener]));
            }
        }
        for (_, group) in grouped {
            let text = format_npc_door_hint_group(map_id, &group, repository);
            if !text.is_empty() {
                hints.push(text);
            }
        }
    }
    if hints.is_empty() {
        String::new()
    } else {
        format!("；{}", hints.join("；"))
    }
}

fn station_line(station: &PreflightStationResult, hint: &str) -> String {
    let where_ = format!("第 {} 段第 {} 站", station.segment + 1, station.station + 1);
    let name = station
        .target
        .as_deref()
        .or(station.action.as_deref())
        .unwrap_or("未知目标");
    let action = station
        .action
        .as_deref()
        .map_or_else(String::new, |item| format!("{item} "));
    let result = match station.result {
        PreflightStationStatus::Failed => "失败",
        PreflightStationStatus::Skipped => "被跳过",
        PreflightStationStatus::Blocked => "停在需要人处理的场面",
        PreflightStationStatus::Current => "没跑完",
        PreflightStationStatus::Pending => "没开始",
        PreflightStationStatus::Done => "完成",
    };
    let reason = station
        .reason
        .as_deref()
        .unwrap_or("（运行报告没有记录原因）");
    format!("{where_}（{action}{name}）：{result}，{reason}{hint}")
}

fn fallback_line(fallback: &RunReportFallback) -> String {
    let station = fallback
        .station
        .map_or_else(String::new, |index| format!("第 {} 站", index + 1));
    let where_ = fallback.segment.map_or_else(
        || "章级".to_owned(),
        |index| format!("第 {} 段{station}", index + 1),
    );
    format!("{where_}用了兜底「{}」：{}", fallback.kind, fallback.reason)
}

fn map_station_result(status: RunReportStationResult) -> PreflightStationStatus {
    match status {
        RunReportStationResult::Done => PreflightStationStatus::Done,
        RunReportStationResult::Failed => PreflightStationStatus::Failed,
        RunReportStationResult::Skipped => PreflightStationStatus::Skipped,
        RunReportStationResult::Blocked => PreflightStationStatus::Blocked,
        RunReportStationResult::Pending => PreflightStationStatus::Pending,
        RunReportStationResult::Current => PreflightStationStatus::Current,
    }
}

fn station_results(report: &ChapterRunReport) -> Vec<PreflightStationResult> {
    report
        .segments
        .iter()
        .flat_map(|segment| {
            segment
                .stations
                .iter()
                .map(|station| PreflightStationResult {
                    segment: station.segment,
                    station: station.station,
                    section: station.section.clone(),
                    action: station.do_action.clone(),
                    target: station.to.clone(),
                    result: map_station_result(station.result),
                    reason: station.reason.clone(),
                    ms: station.ms.map(|value| value.round() as i64),
                })
        })
        .collect()
}

fn goal_status_str(status: PreflightGoalStatus) -> &'static str {
    match status {
        PreflightGoalStatus::Met => "met",
        PreflightGoalStatus::Unmet => "unmet",
        PreflightGoalStatus::Unavailable => "unavailable",
    }
}

fn dedupe_strings(first: Vec<String>, second: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    for item in first.into_iter().chain(second.iter().cloned()) {
        if !out.contains(&item) {
            out.push(item);
        }
    }
    out
}

fn timeout_result(
    duration_ms: i64,
    timeout_ms: i64,
    stations: Vec<PreflightStationResult>,
    warnings: Vec<String>,
) -> PreflightResult {
    let seconds = js_round(timeout_ms as f64 / 1_000.0) as i64;
    PreflightResult {
        ok: false,
        stations,
        goal: PreflightGoalResult {
            status: PreflightGoalStatus::Unavailable,
            detail: "预跑超时，没核对章目标".to_owned(),
        },
        problems: vec![format!("整章预跑超时（上限 {seconds} 秒）。")],
        warnings,
        timeout: true,
        duration_ms,
    }
}

fn error_result(error: &anyhow::Error, duration_ms: i64, warnings: Vec<String>) -> PreflightResult {
    PreflightResult {
        ok: false,
        stations: Vec::new(),
        goal: PreflightGoalResult {
            status: PreflightGoalStatus::Unavailable,
            detail: "预跑出错，没核对章目标".to_owned(),
        },
        problems: vec![format!("假游戏预跑出错：{error}")],
        warnings,
        timeout: false,
        duration_ms,
    }
}

fn elapsed_ms(started: &Instant) -> i64 {
    i64::try_from(started.elapsed().as_millis()).unwrap_or(i64::MAX)
}

struct TempDirGuard {
    path: PathBuf,
}

impl TempDirGuard {
    async fn create(prefix: &str) -> anyhow::Result<Self> {
        let pid = std::process::id();
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("{prefix}{pid}-{nanos}-{seq}"));
        fs::create_dir_all(&path).await?;
        Ok(Self { path })
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

/// The concrete pre-run. It reads only its injected game data and graph; the start state and
/// environment stay explicit, so two games or two chapter snapshots cannot mix.
pub struct SimChapterPreflight {
    game: String,
    data: Arc<GameData>,
    graph: Option<FlagGraph>,
    env: Env,
    now: ChapterNowFn,
}

impl SimChapterPreflight {
    /// Creates a new fake-game preflight runner.
    pub fn new(options: SimChapterPreflightOptions) -> Self {
        Self {
            game: options.game,
            data: options.data,
            graph: options.graph,
            env: options.env.unwrap_or_else(Env::process),
            now: options
                .now
                .unwrap_or_else(|| Arc::new(OffsetDateTime::now_utc)),
        }
    }

    /// Runs one whole-chapter preflight with full live cancellation through `cancel`.
    pub async fn run_with_token(
        &self,
        request: &PreflightRequest,
        cancel: Option<&CancellationToken>,
    ) -> anyhow::Result<PreflightResult> {
        let started = Instant::now();
        let timeout_ms = timeout_of(request)?;
        let state = game_state_from_preflight_value(&request.start.state)
            .map_err(|_| anyhow!("预跑起始状态不是假游戏状态：{}", request.start.label))?;
        let warnings: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let timed_out = Arc::new(AtomicBool::new(false));
        let directory = TempDirGuard::create("ffpr-preflight-").await?;

        let run_cancel = match cancel {
            Some(parent) => parent.child_token(),
            None => CancellationToken::new(),
        };
        let timer_cancel = run_cancel.clone();
        let timer_flag = Arc::clone(&timed_out);
        let timer_handle = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(timeout_ms as u64)).await;
            timer_flag.store(true, Ordering::SeqCst);
            timer_cancel.cancel();
        });

        let body_result: anyhow::Result<PreflightResult> = async {
            let opened = open_sim_game(OpenSimGameOptions {
                game: self.game.clone(),
                data: Arc::clone(&self.data),
                graph: self.graph.clone(),
                signal: Some(run_cancel.clone()),
                state: Some(state.clone()),
                start: None,
                encounters: None,
                milliseconds_per_cell: None,
                seed: None,
                env: Some(self.env.clone()),
            })
            .await?;

            let warnings_sink = Arc::clone(&warnings);
            let logger = RunLogger::new(RunLoggerOptions {
                game: self.game.clone(),
                file: Some(preflight_run_file(&self.game, &self.env)),
                env: Some(self.env.clone()),
                run: None,
                chapter: Some(request.plan.chapter),
                segment: None,
                section: None,
                now: None,
                warn: Some(Box::new(move |message: &str| {
                    warnings_sink
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .push(message.to_owned());
                })),
            });

            // 12-13 (task 108): the fake game keeps full `self.data` so NPC-scripted doors are
            // closed dynamic solids, while preflight strips `npc_door_openers` from the runner's
            // view so task 107's runtime auto-opener does not silently hide a missing NPC
            // talk/choose station.
            let runner_data = preflight_runner_data(&self.data);

            let mut context_input = RunnerContextInput::new(&opened.io, &runner_data, &logger);
            context_input.policy = Some(StationPolicy {
                retries: request.plan.fallback.retries,
                skip_optional: request.plan.fallback.skip_optional,
                retry_delay_ms: 500,
                heal_below_pct: request.plan.fallback.heal_below_pct,
            });
            context_input.chapter = Some(request.plan.chapter);
            context_input.graph = self.graph.as_ref();
            let context = create_runner_context(context_input);

            let run = execute_chapter(
                &context,
                &request.plan,
                None,
                ChapterOptions {
                    progress_path: Some(directory.path().join("chapter-progress.json")),
                    ..ChapterOptions::default()
                },
                &run_cancel,
            )
            .await;
            timer_handle.abort();
            let run = run.map_err(|error| anyhow!(error.to_string()))?;

            logger.flush().await;
            if cancel.is_some_and(CancellationToken::is_cancelled) {
                bail!("操作已取消");
            }
            let events: Vec<RunEvent> = read_run_events(logger.file())
                .await
                .map_err(|error| anyhow!(error.to_string()))?
                .into_iter()
                .filter(|event| event.run == logger.run())
                .collect();
            let report = build_chapter_run_report(BuildChapterRunReportInput {
                game: &self.game,
                run: logger.run(),
                events: &events,
                plan: Some(&request.plan),
                progress: Some(&run.progress),
                chapter: None,
                chapter_events: None,
            });
            let stations = station_results(&report);
            let collected_warnings = warnings
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone();
            if timed_out.load(Ordering::SeqCst) {
                return Ok(timeout_result(
                    elapsed_ms(&started),
                    timeout_ms,
                    stations,
                    dedupe_strings(collected_warnings, &report.warnings),
                ));
            }

            let checked =
                verify_chapter_goal(&context, &request.plan, &CancellationToken::new()).await;
            let goal = PreflightGoalResult {
                status: match checked.status {
                    ChapterGoalStatus::Met => PreflightGoalStatus::Met,
                    ChapterGoalStatus::Unmet => PreflightGoalStatus::Unmet,
                    ChapterGoalStatus::Unavailable => PreflightGoalStatus::Unavailable,
                },
                detail: checked.detail,
            };

            let mut problems: Vec<String> = Vec::new();
            for station in &stations {
                if matches!(
                    station.result,
                    PreflightStationStatus::Failed
                        | PreflightStationStatus::Skipped
                        | PreflightStationStatus::Blocked
                        | PreflightStationStatus::Current
                ) {
                    let hint = closed_npc_door_hint(
                        &self.data,
                        &state,
                        &opened.repository,
                        &request.plan,
                        station,
                    );
                    problems.push(station_line(station, &hint));
                }
            }
            for fallback in &report.fallbacks.items {
                problems.push(fallback_line(fallback));
            }
            // A failed structured-log write must not hide a fallback the in-memory tracker saw.
            if report.fallbacks.total == 0 {
                for line in &run.progress.fallbacks {
                    problems.push(format!("章级用了兜底：{line}"));
                }
            }
            if goal.status != PreflightGoalStatus::Met {
                problems.push(format!(
                    "章目标没有核对通过（{}）：{}",
                    goal_status_str(goal.status),
                    goal.detail
                ));
            }
            if problems.is_empty() && run.status != ChapterRunStatus::Done {
                problems.push(format!(
                    "整章预跑没跑完（{}）：{}",
                    run.status.as_str(),
                    run.detail
                ));
            }
            let mut ok = problems.is_empty()
                && run.status == ChapterRunStatus::Done
                && goal.status == PreflightGoalStatus::Met;
            if ok
                && let Err(error) = save_chapter_end_state(SaveChapterEndStateOptions {
                    game: &self.game,
                    chapter: request.plan.chapter,
                    state: &state,
                    env: Some(&self.env),
                    signal: cancel,
                    now: Some(Arc::clone(&self.now)),
                })
                .await
            {
                problems.push(format!("预跑通过，但保存终局状态失败：{error}"));
                ok = false;
            }
            Ok(PreflightResult {
                ok,
                stations,
                goal,
                problems,
                warnings: dedupe_strings(collected_warnings, &report.warnings),
                timeout: false,
                duration_ms: elapsed_ms(&started),
            })
        }
        .await;

        timer_handle.abort();
        drop(directory);

        match body_result {
            Ok(result) => Ok(result),
            Err(error) => {
                if cancel.is_some_and(CancellationToken::is_cancelled) {
                    return Err(error);
                }
                let collected_warnings = warnings
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .clone();
                if timed_out.load(Ordering::SeqCst) {
                    return Ok(timeout_result(
                        elapsed_ms(&started),
                        timeout_ms,
                        Vec::new(),
                        collected_warnings,
                    ));
                }
                Ok(error_result(
                    &error,
                    elapsed_ms(&started),
                    collected_warnings,
                ))
            }
        }
    }
}

struct CancelOnDrop {
    token: CancellationToken,
    armed: bool,
}

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        if self.armed {
            self.token.cancel();
        }
    }
}

impl ChapterPreflight for SimChapterPreflight {
    fn run<'a>(
        &'a self,
        request: &'a PreflightRequest,
        signal: Option<&'a dyn PreflightSignal>,
    ) -> Pin<Box<dyn Future<Output = Result<PreflightResult, String>> + Send + 'a>> {
        let already_cancelled = signal.is_some_and(PreflightSignal::is_cancelled);
        let cloned = Self {
            game: self.game.clone(),
            data: Arc::clone(&self.data),
            graph: self.graph.clone(),
            env: self.env.clone(),
            now: Arc::clone(&self.now),
        };
        let owned_request = request.clone();
        Box::pin(async move {
            let cancel = CancellationToken::new();
            if already_cancelled {
                cancel.cancel();
            }
            let mut guard = CancelOnDrop {
                token: cancel.clone(),
                armed: true,
            };
            // `ffpr_runner::execute_chapter` currently yields a `!Send` future due to `!Send`
            // internal skill futures; drive it on a dedicated single-threaded tokio runtime inside
            // `spawn_blocking` so `ChapterPreflight::run` satisfies its `+ Send` trait contract.
            let joined = tokio::task::spawn_blocking(move || {
                let runtime = tokio::runtime::Builder::new_current_thread()
                    .enable_all()
                    .build()
                    .map_err(|error| format!("启动预跑运行时失败：{error}"))?;
                runtime
                    .block_on(cloned.run_with_token(&owned_request, Some(&cancel)))
                    .map_err(|error| error.to_string())
            })
            .await;
            // 12-16: repeated chapter 2 pre-runs grew `ffpr-module` to 9 GB and got it OOM-killed;
            // `malloc_trim(0)` dropped 1.29 GB resident to 105 MB. Trim glibc's freed arena pages
            // after `spawn_blocking` ends, whether the pre-run succeeded or failed.
            crate::memory::release_free_memory();
            guard.armed = false;
            joined.map_err(|error| format!("预跑任务失败：{error}"))?
        })
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::sync::Arc;

    use ffpr_data::shared::Env;
    use ffpr_data::{has_verified_game_export, load_flag_graph, load_game_data};
    use ffpr_io::sim::{Facing, GameState, GameStateInit, PartyMemberState, PositionState};
    use ffpr_planner::gate::{
        ChapterPreflight, PreflightGoalStatus, PreflightRequest, PreflightStart,
        PreflightStartKind, PreflightStationStatus,
    };
    use ffpr_runner::{
        ChapterBossLostFallback, ChapterFallback, ChapterPlan, EventReference, NpcReference,
        PlanEquipMode, PlanPrep, PlanStation, PlanStationAction, SegmentPlan, StationTarget,
        read_run_events, run_file,
    };
    use serde_json::{Value, json};
    use time::OffsetDateTime;

    use super::{
        LoadPreflightStartOptions, SaveChapterEndStateOptions, SimChapterPreflight,
        SimChapterPreflightOptions, TempDirGuard, chapter_end_state_path,
        game_state_to_preflight_value, is_walk_block_reason, latest_chapter_end_number,
        load_preflight_start, preflight_run_file, preflight_runner_data,
        preflight_runner_data_cache, runner_data_clone_count, save_chapter_end_state,
    };

    fn repo_root() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
    }

    fn gate_fixture_deps() -> PathBuf {
        repo_root().join("test/fixtures/planner/gate/deps")
    }

    fn event_ref(entity_id: i64) -> EventReference {
        EventReference {
            map_id: 501,
            file: "ev_gate.json".to_owned(),
            entity_id,
            name: None,
        }
    }

    fn simple_plan(station_entity_id: i64) -> ChapterPlan {
        ChapterPlan {
            version: 2,
            chapter: 1,
            goal: "预跑测试章".to_owned(),
            end_event: Some(event_ref(15)),
            segments: vec![SegmentPlan {
                version: 2,
                index: 0,
                section: "预跑".to_owned(),
                goal: "走到预跑剧情".to_owned(),
                prep: PlanPrep {
                    jobs: Vec::new(),
                    equip: PlanEquipMode::Optimize,
                    buy: Vec::new(),
                    rows: Vec::new(),
                },
                stations: vec![PlanStation {
                    index: 0,
                    target: StationTarget::Event(event_ref(station_entity_id)),
                    do_action: PlanStationAction::Story,
                    why: None,
                    choose: None,
                    until: None,
                    items: None,
                    optional: None,
                    book: None,
                }],
                battle: Vec::new(),
                bosses: Vec::new(),
                turn_back: Vec::new(),
                notes: None,
                dropped: None,
            }],
            growth: Vec::new(),
            fallback: ChapterFallback {
                retries: 1,
                boss_lost: ChapterBossLostFallback {
                    levels: 1,
                    where_map: None,
                    tries: 1,
                },
                skip_optional: true,
                heal_below_pct: 30.0,
            },
            skipped: None,
            notes: None,
        }
    }

    async fn setup_gate_env() -> (
        TempDirGuard,
        Env,
        Arc<ffpr_data::GameData>,
        ffpr_data::FlagGraph,
    ) {
        let gate_deps = gate_fixture_deps();
        let temp = TempDirGuard::create("ffpr-preflight-test-")
            .await
            .expect("temp dir");
        fs::create_dir_all(temp.path().join("sim")).expect("sim dir");
        fs::copy(
            gate_deps.join("sim/ff5-start.json"),
            temp.path().join("sim/ff5-start.json"),
        )
        .expect("copy ff5-start.json");
        let fixture_env = Env::from_pairs([
            ("FFPR_DEPS", gate_deps.to_string_lossy().into_owned()),
            ("FFPR_GAME_EXPORT", gate_deps.to_string_lossy().into_owned()),
        ]);
        let data = load_game_data("ff5", &fixture_env).expect("load fixture game data");
        let graph = load_flag_graph("ff5", &fixture_env).expect("load fixture flag graph");
        let env = Env::from_pairs([
            ("FFPR_DEPS", temp.path().to_string_lossy().into_owned()),
            ("FFPR_GAME_EXPORT", gate_deps.to_string_lossy().into_owned()),
        ]);
        (temp, env, data, graph)
    }

    #[tokio::test]
    async fn complete_plan_passes_preflight_verifies_goal_and_saves_end_state() {
        let (temp, env, data, graph) = setup_gate_env().await;
        let preflight = SimChapterPreflight::new(SimChapterPreflightOptions {
            game: "ff5".to_owned(),
            data: Arc::clone(&data),
            graph: Some(graph),
            env: Some(env.clone()),
            now: None,
        });
        let start = load_preflight_start(LoadPreflightStartOptions {
            game: "ff5".to_owned(),
            chapter: 1,
            data: Arc::clone(&data),
            env: Some(env.clone()),
            signal: None,
        })
        .await
        .expect("load chapter 1 start");
        assert_eq!(start.kind, PreflightStartKind::NewGame);

        let result = preflight
            .run_with_token(
                &PreflightRequest {
                    plan: simple_plan(15),
                    start,
                    timeout_ms: Some(30_000),
                },
                None,
            )
            .await
            .expect("preflight run");
        assert!(result.ok, "{}", result.problems.join("\n"));
        assert_eq!(
            result.goal.status,
            PreflightGoalStatus::Met,
            "{}",
            result.goal.detail
        );
        assert!(result.problems.is_empty());
        assert_eq!(result.stations.len(), 1);
        assert_eq!(result.stations[0].result, PreflightStationStatus::Done);

        let snapshot = load_preflight_start(LoadPreflightStartOptions {
            game: "ff5".to_owned(),
            chapter: 2,
            data: Arc::clone(&data),
            env: Some(env.clone()),
            signal: None,
        })
        .await
        .expect("load chapter 2 snapshot");
        assert_eq!(snapshot.kind, PreflightStartKind::Snapshot);
        assert!(snapshot.label.contains("第 1 章"));
        assert!(
            chapter_end_state_path("ff5", 1, &env)
                .expect("end state path")
                .starts_with(temp.path())
        );
        assert_eq!(
            latest_chapter_end_number("ff5", &env, None)
                .await
                .expect("latest end number"),
            Some(1)
        );
        assert!(
            !read_run_events(preflight_run_file("ff5", &env))
                .await
                .expect("read preflight events")
                .is_empty()
        );
        assert!(
            read_run_events(run_file("ff5", &env))
                .await
                .expect("read live run events")
                .is_empty()
        );
    }

    #[tokio::test]
    async fn two_preflights_share_one_stripped_runner_data_copy() {
        let (_temp, env, data, graph) = setup_gate_env().await;
        let preflight = SimChapterPreflight::new(SimChapterPreflightOptions {
            game: "ff5".to_owned(),
            data: Arc::clone(&data),
            graph: Some(graph),
            env: Some(env.clone()),
            now: None,
        });
        let start = load_preflight_start(LoadPreflightStartOptions {
            game: "ff5".to_owned(),
            chapter: 1,
            data: Arc::clone(&data),
            env: Some(env),
            signal: None,
        })
        .await
        .expect("load chapter 1 start");
        let key = Arc::as_ptr(&data) as usize;
        for _ in 0..2 {
            let result = preflight
                .run(
                    &PreflightRequest {
                        plan: simple_plan(15),
                        start: start.clone(),
                        timeout_ms: Some(30_000),
                    },
                    None,
                )
                .await
                .expect("preflight run");
            assert!(result.ok, "{}", result.problems.join("\n"));
        }
        assert_eq!(runner_data_clone_count(key), 1);
        let stripped = preflight_runner_data(&data);
        assert!(stripped.npc_door_openers.is_empty());
        assert_eq!(stripped.maps.len(), data.maps.len());
        assert_eq!(stripped.static_maps.len(), data.static_maps.len());
    }

    #[tokio::test]
    async fn runner_data_cache_rebuilds_when_a_freed_source_address_is_reused() {
        let (_temp, _env, data, _graph) = setup_gate_env().await;
        let mut first = (*data).clone();
        first.summary.maps = 1111;
        let first = Arc::new(first);
        let stripped_first = preflight_runner_data(&first);
        assert_eq!(stripped_first.summary.maps, 1111);
        drop(stripped_first);
        drop(first);

        let mut second = (*data).clone();
        second.summary.maps = 2222;
        let second = Arc::new(second);
        let stripped_second = preflight_runner_data(&second);
        assert_eq!(stripped_second.summary.maps, 2222);
        let cache = preflight_runner_data_cache()
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        assert!(
            cache
                .values()
                .all(|(_, stripped)| stripped.summary.maps != 1111),
            "the dropped source's stripped copy should not stay cached"
        );
        drop(cache);
        let stripped_again = preflight_runner_data(&second);
        assert!(Arc::ptr_eq(&stripped_second, &stripped_again));
    }

    #[tokio::test]
    async fn missing_required_story_station_rejects_with_station_and_reason() {
        let (_temp, env, data, graph) = setup_gate_env().await;
        let preflight = SimChapterPreflight::new(SimChapterPreflightOptions {
            game: "ff5".to_owned(),
            data: Arc::clone(&data),
            graph: Some(graph),
            env: Some(env.clone()),
            now: None,
        });
        let start = load_preflight_start(LoadPreflightStartOptions {
            game: "ff5".to_owned(),
            chapter: 1,
            data: Arc::clone(&data),
            env: Some(env.clone()),
            signal: None,
        })
        .await
        .expect("load chapter 1 start");
        let result = preflight
            .run_with_token(
                &PreflightRequest {
                    plan: simple_plan(2),
                    start,
                    timeout_ms: Some(30_000),
                },
                None,
            )
            .await
            .expect("preflight run");
        assert!(!result.ok);
        let station_problem = result
            .problems
            .iter()
            .find(|problem| problem.contains("第 1 段第 1 站"))
            .expect("station problem present");
        assert!(
            station_problem.contains("剧情接") || station_problem.contains("事件"),
            "{station_problem}"
        );
        assert!(station_problem.len() > "第 1 段第 1 站".len());
        assert_eq!(
            result.goal.status,
            PreflightGoalStatus::Unmet,
            "{}",
            result.goal.detail
        );
        assert!(
            result.goal.detail.contains("未置位"),
            "{}",
            result.goal.detail
        );
        assert!(
            !result.goal.detail.contains("没有返回") && !result.goal.detail.contains("读不出"),
            "{}",
            result.goal.detail
        );
    }

    #[tokio::test]
    async fn missing_previous_chapter_snapshot_fails_without_new_game_fallback() {
        let (_temp, _env, data, _graph) = setup_gate_env().await;
        let fresh = TempDirGuard::create("ffpr-preflight-missing-")
            .await
            .expect("fresh temp dir");
        let missing_env =
            Env::from_pairs([("FFPR_DEPS", fresh.path().to_string_lossy().into_owned())]);
        let error = load_preflight_start(LoadPreflightStartOptions {
            game: "ff5".to_owned(),
            chapter: 2,
            data,
            env: Some(missing_env),
            signal: None,
        })
        .await
        .expect_err("must reject missing snapshot");
        assert!(
            error
                .to_string()
                .contains("缺上一章（第 1 章）的假游戏状态，无法预跑"),
            "{error}"
        );
    }

    #[tokio::test]
    async fn missing_npc_door_dialog_rejects_with_door_and_opener_hint_and_passes_with_choose() {
        let fixture_root = TempDirGuard::create("ffpr-preflight-npcdoor-")
            .await
            .expect("fixture root");
        let export_root = fixture_root.path().join("game-export");
        let files_root = export_root.join("ff2/export");
        let master_dir = files_root.join("Data/Master");
        let message_dir = files_root.join("Data/Message");
        let script_dir = files_root.join("Res/Map/Map_DoorGate/Map_DoorGate");
        let maps_dir = fixture_root.path().join("knowledge/ff2/files/maps");
        let static_dir = fixture_root.path().join("knowledge/ff2/static");
        for dir in [
            &master_dir,
            &message_dir,
            &script_dir,
            &maps_dir,
            &static_dir,
        ] {
            fs::create_dir_all(dir).expect("create fixture dir");
        }
        let write_json = |path: PathBuf, value: Value| {
            let mut text = serde_json::to_string_pretty(&value).expect("serialize fixture json");
            text.push('\n');
            fs::write(path, text).expect("write fixture json");
        };

        write_json(
            files_root.join("manifest.json"),
            json!({
                "tool": "ffpr-export",
                "toolVersion": "0.0.0-test",
                "command": "export",
                "status": "completed",
                "game": { "id": "ff2" },
                "steamBuildId": "test-build-1",
                "failures": []
            }),
        );
        fs::write(
            master_dir.join("monster.csv"),
            "id,mes_id_name,boss,exp,gil\n",
        )
        .expect("monster.csv");
        fs::write(
            master_dir.join("monster_party.csv"),
            "id,monster1,monster2,monster3,get_ap\n",
        )
        .expect("monster_party.csv");
        fs::write(
            master_dir.join("script.csv"),
            "id,script_name\n5001,sc_npc_preflight_door\n5002,sc_e_preflight_end\n",
        )
        .expect("script.csv");
        fs::write(
            message_dir.join("system_zhc.txt"),
            "MSG_SYSTEM_099\t是\nMSG_SYSTEM_100\t否\n",
        )
        .expect("system_zhc.txt");
        fs::write(
            message_dir.join("story_mes_zhc.txt"),
            "TEST_PREFLIGHT_ASK\t要进馆吗？\nTEST_PREFLIGHT_OK\t请进！\n",
        )
        .expect("story_mes_zhc.txt");
        write_json(
            script_dir.join("sc_npc_preflight_door.json"),
            json!({
                "Name": "sc_npc_preflight_door",
                "Segments": [
                    { "Label": "Main", "EntryPoint": 0, "Count": 11 },
                    { "Label": "HideDoor", "EntryPoint": 11, "Count": 3 }
                ],
                "Mnemonics": [
                    { "label": "Main", "mnemonic": "Nop", "type": 1, "comment": "", "operands": {} },
                    { "label": "", "mnemonic": "Msg", "type": 1, "comment": "", "operands": { "iValues": [], "rValues": [], "sValues": ["TEST_PREFLIGHT_ASK"] } },
                    { "label": "", "mnemonic": "Select", "type": 1, "comment": "", "operands": { "iValues": [0, 0], "rValues": [], "sValues": [] } },
                    { "label": "", "mnemonic": "Branch", "type": 1, "comment": "", "operands": { "iValues": [0, 1, 9], "rValues": [], "sValues": ["MessageSelection", "＝", "imm"] } },
                    { "label": "", "mnemonic": "Msg", "type": 1, "comment": "", "operands": { "iValues": [], "rValues": [], "sValues": ["TEST_PREFLIGHT_OK"] } },
                    { "label": "", "mnemonic": "SetPuppet", "type": 1, "comment": "", "operands": { "iValues": [0, 40, 11], "rValues": [], "sValues": [] } },
                    { "label": "", "mnemonic": "ExecPuppet", "type": 1, "comment": "", "operands": { "iValues": [0], "rValues": [], "sValues": [] } },
                    { "label": "", "mnemonic": "SetFlag", "type": 1, "comment": "", "operands": { "iValues": [1], "rValues": [], "sValues": ["ScenarioFlag3"] } },
                    { "label": "", "mnemonic": "Exit", "type": 1, "comment": "", "operands": {} },
                    { "label": "", "mnemonic": "Exit", "type": 1, "comment": "", "operands": {} },
                    { "label": "", "mnemonic": "Exit", "type": 1, "comment": "", "operands": {} },
                    { "label": "HideDoor", "mnemonic": "Nop", "type": 2, "comment": "", "operands": {} },
                    { "label": "", "mnemonic": "Hide", "type": 2, "comment": "", "operands": {} },
                    { "label": "", "mnemonic": "Exit", "type": 2, "comment": "", "operands": {} }
                ]
            }),
        );
        write_json(
            script_dir.join("sc_e_preflight_end.json"),
            json!({
                "Name": "sc_e_preflight_end",
                "Segments": [{ "Label": "Main", "EntryPoint": 0, "Count": 3 }],
                "Mnemonics": [
                    { "label": "Main", "mnemonic": "Nop", "type": 1, "comment": "", "operands": {} },
                    { "label": "", "mnemonic": "SetFlag", "type": 1, "comment": "", "operands": { "iValues": [1], "rValues": [], "sValues": ["ScenarioFlag1"] } },
                    { "label": "", "mnemonic": "Exit", "type": 1, "comment": "", "operands": {} }
                ]
            }),
        );
        write_json(
            maps_dir.join("550.json"),
            json!({
                "id": 550,
                "name": "Map_DoorGate",
                "title": { "ja": "テスト館", "en": "Door Gate", "zhc": "测试门馆" },
                "packageName": "Map_DoorGate",
                "assetName": "map_door_gate",
                "titleKey": "TEST_DOOR_GATE",
                "areaId": 550,
                "saveAvailable": true,
                "width": 7,
                "height": 5,
                "chests": [],
                "exits": [],
                "events": [{
                    "file": "entity_default.json",
                    "name": "通关事件",
                    "cell": [5, 1],
                    "rect": { "x1": 5, "y1": 1, "x2": 5, "y2": 1 },
                    "scriptId": 5002,
                    "objectType": 2,
                    "entityId": 90,
                    "solid": false,
                    "encounterGroupId": null,
                    "monsterIds": null,
                    "layer": "entity_default",
                    "condition": null,
                    "inline": false
                }],
                "jumps": [],
                "npcs": [{
                    "cell": [2, 1],
                    "name": "测试接待员",
                    "objectType": 6,
                    "file": "entity_default.json",
                    "entityId": 8,
                    "messageKey": null,
                    "scriptId": 5001,
                    "shopId": null,
                    "acceptActionDirection": 15
                }],
                "hiddenItems": [],
                "hiddenItemSkipped": 0,
                "savePoints": [],
                "restorePoints": [],
                "moveAreas": [],
                "collision": [{
                    "name": "GroundCollision",
                    "width": 7,
                    "height": 5,
                    "rows": ["1111111", "1000001", "1111001", "1000001", "1111111"]
                }],
                "damage": [],
                "hiddenPassages": [],
                "toLayers": [],
                "unresolved": [],
                "solids": [{
                    "entityId": 40,
                    "cell": [4, 3],
                    "name": "测试柜台门",
                    "objectType": 5,
                    "scriptId": 0,
                    "file": "entity_default.json",
                    "layer": "entity_default"
                }],
                "doors": [{
                    "door": { "entityId": 40, "cell": [4, 3], "name": "测试柜台门" },
                    "switch": null,
                    "scriptId": 5001,
                    "scriptName": "sc_npc_preflight_door",
                    "self": false
                }]
            }),
        );
        write_json(
            fixture_root.path().join("knowledge/ff2/files/items.json"),
            json!({ "items": [] }),
        );
        write_json(
            fixture_root.path().join("knowledge/ff2/files/summary.json"),
            json!({ "game": "ff2", "maps": 1 }),
        );
        for name in [
            "encounters",
            "items",
            "magic",
            "maps",
            "monsters",
            "shops",
            "treasures",
        ] {
            write_json(
                static_dir.join(format!("{name}.json")),
                json!({ "game": "ff2", "table": name, "rows": [] }),
            );
        }

        let fixture_env = Env::from_pairs([
            (
                "FFPR_DEPS",
                fixture_root.path().to_string_lossy().into_owned(),
            ),
            (
                "FFPR_GAME_EXPORT",
                export_root.to_string_lossy().into_owned(),
            ),
        ]);
        let door_data = load_game_data("ff2", &fixture_env).expect("load door game data");
        let door_graph = load_flag_graph("ff2", &fixture_env).expect("load door flag graph");

        let make_state = || {
            let mut init = GameStateInit::new(PositionState {
                map_id: 550,
                cell: [2, 3],
                layer: Some(1),
                facing: Facing::Right,
            });
            init.party = Some(vec![PartyMemberState {
                character_id: Some(1),
                name: "测试勇者".to_owned(),
                job_id: Some(1),
                job: "自由人".to_owned(),
                level: 1,
                hp: 30,
                max_hp: 30,
                mp: 5,
                max_mp: 5,
                statuses: Vec::new(),
                skills: Vec::new(),
                equipment: None,
                experience: None,
                stats: None,
            }]);
            GameState::new(init).expect("make door state")
        };

        let end_target = EventReference {
            map_id: 550,
            file: "entity_default.json".to_owned(),
            entity_id: 90,
            name: None,
        };
        let make_door_plan = |stations: Vec<PlanStation>| ChapterPlan {
            version: 2,
            chapter: 1,
            goal: "测试 NPC 门预跑".to_owned(),
            end_event: Some(end_target.clone()),
            segments: vec![SegmentPlan {
                version: 2,
                index: 0,
                section: "门馆".to_owned(),
                goal: "穿过门触发通关事件".to_owned(),
                prep: PlanPrep {
                    jobs: Vec::new(),
                    equip: PlanEquipMode::Keep,
                    buy: Vec::new(),
                    rows: Vec::new(),
                },
                stations,
                battle: Vec::new(),
                bosses: Vec::new(),
                turn_back: Vec::new(),
                notes: None,
                dropped: None,
            }],
            growth: Vec::new(),
            fallback: ChapterFallback {
                retries: 0,
                boss_lost: ChapterBossLostFallback {
                    levels: 1,
                    where_map: None,
                    tries: 1,
                },
                skip_optional: false,
                heal_below_pct: 30.0,
            },
            skipped: None,
            notes: None,
        };

        let preflight = SimChapterPreflight::new(SimChapterPreflightOptions {
            game: "ff2".to_owned(),
            data: door_data,
            graph: Some(door_graph),
            env: Some(fixture_env),
            now: None,
        });

        let rejected = preflight
            .run(
                &PreflightRequest {
                    plan: make_door_plan(vec![PlanStation {
                        index: 0,
                        target: StationTarget::Event(end_target.clone()),
                        do_action: PlanStationAction::Story,
                        why: None,
                        choose: None,
                        until: None,
                        items: None,
                        optional: None,
                        book: None,
                    }]),
                    start: PreflightStart {
                        kind: PreflightStartKind::NewGame,
                        label: "测试起跑".to_owned(),
                        state: game_state_to_preflight_value(&make_state()),
                    },
                    timeout_ms: Some(30_000),
                },
                None,
            )
            .await
            .expect("rejected preflight");
        assert!(!rejected.ok);
        let problem = rejected
            .problems
            .iter()
            .find(|line| line.contains("第 1 段第 1 站"))
            .expect("station problem present");
        assert!(problem.contains("(4,3)「测试柜台门」"), "{problem}");
        assert!(
            problem.contains(
                "\"kind\":\"npc\",\"mapId\":550,\"file\":\"entity_default.json\",\"entityId\":8"
            ),
            "{problem}"
        );
        assert!(
            problem.contains("选第 1 项「是」（do: \"choose\", choose: 0）"),
            "{problem}"
        );

        let passed = preflight
            .run(
                &PreflightRequest {
                    plan: make_door_plan(vec![
                        PlanStation {
                            index: 0,
                            target: StationTarget::Npc(NpcReference {
                                map_id: 550,
                                file: "entity_default.json".to_owned(),
                                entity_id: 8,
                                name: None,
                            }),
                            do_action: PlanStationAction::Choose,
                            why: None,
                            choose: Some(ffpr_runner::PlanChoose::Index(0)),
                            until: None,
                            items: None,
                            optional: None,
                            book: None,
                        },
                        PlanStation {
                            index: 1,
                            target: StationTarget::Event(end_target.clone()),
                            do_action: PlanStationAction::Story,
                            why: None,
                            choose: None,
                            until: None,
                            items: None,
                            optional: None,
                            book: None,
                        },
                    ]),
                    start: PreflightStart {
                        kind: PreflightStartKind::NewGame,
                        label: "测试起跑".to_owned(),
                        state: game_state_to_preflight_value(&make_state()),
                    },
                    timeout_ms: Some(30_000),
                },
                None,
            )
            .await
            .expect("passed preflight");
        assert!(passed.ok, "{}", passed.problems.join("\n"));
        assert_eq!(
            passed.goal.status,
            PreflightGoalStatus::Met,
            "{}",
            passed.goal.detail
        );
    }

    #[tokio::test]
    async fn snapshot_shape_preserves_key_order_explicit_null_vehicle_and_validates_fields() {
        let (_temp, env, data, _graph) = setup_gate_env().await;
        let state = GameState::new(GameStateInit::new(PositionState {
            map_id: 501,
            cell: [1, 1],
            layer: Some(1),
            facing: Facing::Down,
        }))
        .expect("state");
        let fixed_now = Arc::new(|| {
            OffsetDateTime::from_unix_timestamp(946_684_800).expect("2000-01-01T00:00:00Z")
        });
        let path = save_chapter_end_state(SaveChapterEndStateOptions {
            game: "ff5",
            chapter: 1,
            state: &state,
            env: Some(&env),
            signal: None,
            now: Some(fixed_now),
        })
        .await
        .expect("save snapshot");
        let raw = fs::read_to_string(&path).expect("read snapshot");
        assert!(raw.ends_with('\n'));
        let parsed: Value = serde_json::from_str(&raw).expect("parse snapshot");
        let top_keys: Vec<&str> = parsed
            .as_object()
            .expect("top object")
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(
            top_keys,
            vec!["version", "game", "chapter", "savedAt", "state"]
        );
        assert_eq!(parsed["savedAt"], "2000-01-01T00:00:00.000Z");
        let state_obj = parsed["state"].as_object().expect("state object");
        let state_keys: Vec<&str> = state_obj.keys().map(String::as_str).collect();
        assert_eq!(
            state_keys,
            vec![
                "position",
                "scene",
                "vehicle",
                "party",
                "items",
                "money",
                "openedChests",
                "bestiary",
                "flags",
                "triggeredEvents",
                "variables",
                "unlockedJobs",
                "timers",
                "scriptOverrides",
                "debug",
                "clockMs",
            ]
        );
        assert_eq!(state_obj["vehicle"], Value::Null);

        // Corrupt snapshot fields trigger exact TS Chinese error messages.
        let bad_cases = [
            ("[]", "不是 JSON 对象"),
            (r#"{"version":2}"#, "的 version 不是 1"),
            (
                r#"{"version":1,"game":"ff4","chapter":1,"state":{}}"#,
                "属于 ff4，不是 ff5",
            ),
            (
                r#"{"version":1,"game":"ff5","chapter":2,"state":{}}"#,
                "是第 2 章，不是 1",
            ),
            (
                r#"{"version":1,"game":"ff5","chapter":1,"state":null}"#,
                "没有 state 对象",
            ),
            (
                r#"{"version":1,"game":"ff5","chapter":1,"state":{}}"#,
                "没有 position",
            ),
            (
                r#"{"version":1,"game":"ff5","chapter":1,"state":{"position":{"mapId":501,"cell":[1,1],"facing":"Down"},"party":"bad"}}"#,
                "的 state.party 不是数组",
            ),
        ];
        for (body, expected) in bad_cases {
            fs::write(&path, body).expect("write corrupt snapshot");
            let error = load_preflight_start(LoadPreflightStartOptions {
                game: "ff5".to_owned(),
                chapter: 2,
                data: Arc::clone(&data),
                env: Some(env.clone()),
                signal: None,
            })
            .await
            .expect_err("corrupt snapshot rejected");
            assert!(error.to_string().contains(expected), "{body} => {error}");
        }

        assert!(is_walk_block_reason("走不过去"));
        assert!(is_walk_block_reason("找不到通往门口的路"));
        assert!(is_walk_block_reason("Target UNREACHABLE"));
        assert!(!is_walk_block_reason("找不到门口\n后面有路"));
    }

    fn current_vm_rss_kb() -> Option<u64> {
        let status = fs::read_to_string("/proc/self/status").ok()?;
        status.lines().find_map(|line| {
            line.strip_prefix("VmRSS:")
                .and_then(|rest| rest.split_whitespace().next())
                .and_then(|value| value.parse().ok())
        })
    }

    /// 12-16: measure resident memory across repeated real pre-runs in one process. Run under
    /// `flock /tmp/ffpr-heavy.lock` with real deps and `-- --ignored --nocapture`.
    #[tokio::test]
    #[ignore = "reads real FF5 deps and measures VmRSS across five preflight runs"]
    async fn real_chapter_1_plan_preflight_five_runs_keep_vm_rss_flat_when_deps_present() {
        let env = Env::process();
        let Some(deps) = env.get("FFPR_DEPS").map(PathBuf::from) else {
            eprintln!("skipping real preflight memory test: FFPR_DEPS is unset");
            return;
        };
        let plan_path = deps.join("run/ch1-plan-task108.json");
        if !has_verified_game_export("ff5", &env)
            || !plan_path.is_file()
            || !deps.join("sim/ff5-start.json").is_file()
            || !deps.join("knowledge/ff5/files/summary.json").is_file()
        {
            eprintln!(
                "skipping real preflight memory test: export or ch1-plan-task108.json missing"
            );
            return;
        }
        let body = fs::read_to_string(&plan_path).expect("read real plan");
        let plan: ChapterPlan = serde_json::from_str(&body).expect("parse real plan");
        assert_eq!(plan.chapter, 1);
        let data = load_game_data("ff5", &env).expect("load real ff5 data");
        let graph = load_flag_graph("ff5", &env).expect("load real ff5 flag graph");
        let preflight = SimChapterPreflight::new(SimChapterPreflightOptions {
            game: "ff5".to_owned(),
            data: Arc::clone(&data),
            graph: Some(graph),
            env: Some(env.clone()),
            now: None,
        });
        let start = load_preflight_start(LoadPreflightStartOptions {
            game: "ff5".to_owned(),
            chapter: 1,
            data,
            env: Some(env),
            signal: None,
        })
        .await
        .expect("load real start state");
        for run in 1..=5 {
            let result = preflight
                .run(
                    &PreflightRequest {
                        plan: plan.clone(),
                        start: start.clone(),
                        timeout_ms: Some(120_000),
                    },
                    None,
                )
                .await
                .expect("real preflight run");
            assert!(result.ok, "run {run}: {}", result.problems.join("\n"));
            println!(
                "preflight run {run}: VmRSS {} kB",
                current_vm_rss_kb().unwrap_or(0)
            );
        }
    }

    #[tokio::test]
    async fn real_chapter_1_plan_copy_passes_sim_preflight_when_deps_present() {
        let env = Env::process();
        let Some(deps) = env.get("FFPR_DEPS").map(PathBuf::from) else {
            eprintln!("skipping real preflight test: FFPR_DEPS is unset");
            return;
        };
        let plan_path = deps.join("run/accept-ch1/plan-round5.json");
        if !has_verified_game_export("ff5", &env)
            || !plan_path.is_file()
            || !deps.join("sim/ff5-start.json").is_file()
            || !deps.join("knowledge/ff5/files/summary.json").is_file()
        {
            eprintln!(
                "skipping real preflight test: export or accept-ch1/plan-round5.json missing"
            );
            return;
        }
        let body = fs::read_to_string(&plan_path).expect("read real plan");
        let plan: ChapterPlan = serde_json::from_str(&body).expect("parse real plan");
        assert_eq!(plan.chapter, 1);
        let data = load_game_data("ff5", &env).expect("load real ff5 data");
        let graph = load_flag_graph("ff5", &env).expect("load real ff5 flag graph");
        let preflight = SimChapterPreflight::new(SimChapterPreflightOptions {
            game: "ff5".to_owned(),
            data: Arc::clone(&data),
            graph: Some(graph),
            env: Some(env.clone()),
            now: None,
        });
        let start = load_preflight_start(LoadPreflightStartOptions {
            game: "ff5".to_owned(),
            chapter: 1,
            data,
            env: Some(env),
            signal: None,
        })
        .await
        .expect("load real start state");
        let result = preflight
            .run_with_token(
                &PreflightRequest {
                    plan,
                    start,
                    timeout_ms: Some(120_000),
                },
                None,
            )
            .await
            .expect("real preflight run");
        assert!(!result.timeout);
        assert!(result.ok, "{}", result.problems.join("\n"));
        assert_eq!(
            result.goal.status,
            PreflightGoalStatus::Met,
            "{}",
            result.goal.detail
        );
        assert!(
            result
                .stations
                .iter()
                .all(|station| station.result == PreflightStationStatus::Done),
            "{}",
            result.problems.join("\n")
        );
    }
}
