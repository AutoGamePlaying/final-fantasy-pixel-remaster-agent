//! Read-only data repository for the offline fake game (`docs/migration-plan.md` §2 principles 1–2,
//! §6 M4; `docs/rust-plan.md` §2 R2).
//!
//! Corresponds to TypeScript `src/io/sim/repository.ts`. It answers questions on top of
//! `ffpr_data`'s query and world layers only: whether a cell is walkable, where an exit lands,
//! whether a travel mode may cross a world cell, and what objects sit on a cell. Preflight
//! reports missing maps, collision data, and exit landings before a run starts. Export parsing
//! stays in `ffpr_data`; this repository only reads prepared master tables and never writes game
//! data.

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};

use ffpr_data::shared::Env;
use ffpr_data::{
    CellTuple, CollisionSnapshot, EntityCondition, EventEffect, ExitLanding, GameCharacter,
    GameData, GameMap, GameMapFile, ItemKind, JumpKind, LAYER_Z, LocatedExit, LocatedPoint,
    MapChest, MapEvent, MapExitKind, MapHiddenItem, MapNpc, MapSolid, OPEN, ScriptFileIndex,
    ToLayer, cell_key as grid_cell_key, character_by_id, character_level_at, characters_named,
    collision_snapshot_from_map, csv_integer, event_cells_from_map, find_exit_landing, item_by_id,
    load_game_data, load_scripts, map_by_id, map_layer_at, npc_door_openers_for_map, objects_at,
    parse_csv_table, parse_message_table, parse_script, summarize_script, verify_game_export,
    world_point as world_point_at,
};
use indexmap::{IndexMap, IndexSet};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::sync::Mutex as AsyncMutex;
use tokio_util::sync::CancellationToken;

use super::state::{GameState, is_js_whitespace};
use super::types::{EQUIPMENT_SLOTS, EquipmentSlot, PartyMemberState, TravelMode, VehicleKind};

/// Errors returned by [`GameRepository`] loading, preparation, and master-rule queries.
///
/// Chinese error messages match `src/io/sim/repository.ts` verbatim.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("{0}")]
pub struct SimRepositoryError(pub String);

impl SimRepositoryError {
    fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

/// Answer to [`GameRepository::can_walk`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Walkability {
    pub map_id: i64,
    pub cell: CellTuple,
    pub layer: Option<i64>,
    pub walkable: bool,
    /// `None` (`null`) when the answer came from data; Chinese reason otherwise.
    pub reason: Option<String>,
}

/// Answer to [`GameRepository::can_travel`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Travelability {
    pub map_id: i64,
    pub cell: CellTuple,
    pub mode: TravelMode,
    pub passable: bool,
    pub reason: Option<String>,
}

/// Optional filters passed to [`GameRepository::exit_landing`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ExitLandingOptions {
    pub to_map: Option<i64>,
    pub to_point: Option<i64>,
}

/// Answer to [`GameRepository::exit_landing`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ExitLandingQuery {
    pub exit: Option<LocatedExit>,
    pub landing: Option<ExitLanding>,
    pub reason: Option<String>,
}

/// Answer to [`GameRepository::objects_on`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CellObjectsQuery {
    pub map_id: i64,
    pub cell: CellTuple,
    pub events: Vec<MapEvent>,
    pub npcs: Vec<MapNpc>,
    pub chests: Vec<MapChest>,
    pub hidden_items: Vec<MapHiddenItem>,
    pub exits: Vec<LocatedExit>,
    pub save_points: Vec<LocatedPoint>,
    pub restore_points: Vec<LocatedPoint>,
    pub reason: Option<String>,
}

/// Answer to [`GameRepository::world_point`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorldPointQuery {
    pub cell: Option<CellTuple>,
    pub layer: Option<i64>,
    pub reason: Option<String>,
}

/// Kind of problem reported by [`GameRepository::preflight`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PreflightProblemKind {
    MissingMap,
    DuplicateMap,
    MissingCollision,
    MissingExitTarget,
    MissingExitLanding,
}

impl PreflightProblemKind {
    /// Returns the canonical kebab-case wire string matching TypeScript `PreflightProblemKind`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::MissingMap => "missing-map",
            Self::DuplicateMap => "duplicate-map",
            Self::MissingCollision => "missing-collision",
            Self::MissingExitTarget => "missing-exit-target",
            Self::MissingExitLanding => "missing-exit-landing",
        }
    }
}

/// One missing map, collision, or exit-landing issue found during [`GameRepository::preflight`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PreflightProblem {
    pub kind: PreflightProblemKind,
    pub map_id: i64,
    pub detail: String,
}

/// Summary returned by [`GameRepository::preflight`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PreflightReport {
    pub maps: Vec<i64>,
    pub ok: bool,
    pub problems: Vec<PreflightProblem>,
}

/// Options accepted by [`load_game_repository`].
#[derive(Debug, Clone, Default)]
pub struct LoadGameRepositoryOptions {
    pub data: Option<Arc<GameData>>,
    pub env: Option<Env>,
}

/// Weapon or armor category inside [`EquipmentDefinition`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum EquipmentKind {
    Weapon,
    Armor,
}

impl EquipmentKind {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Weapon => "weapon",
            Self::Armor => "armor",
        }
    }
}

/// Equipment stats, slots, and job group loaded from `weapon.csv`/`armor.csv` and `parts_group.csv`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EquipmentDefinition {
    pub item_id: i64,
    pub name: String,
    pub kind: EquipmentKind,
    pub slots: Vec<EquipmentSlot>,
    pub job_group: i64,
    pub power: i64,
}

/// The effects of one timer script, or a Chinese reason why the data cannot supply them.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TimerScriptEffects {
    pub effects: Vec<EventEffect>,
    pub reason: Option<String>,
}

fn mode_name(mode: TravelMode) -> &'static str {
    match mode {
        TravelMode::Walk => "步行",
        TravelMode::Chocobo => "陆行鸟",
        TravelMode::BlackChocobo => "黑陆行鸟",
        TravelMode::Ship => "船",
        TravelMode::Drake => "飞龙",
        TravelMode::Airship => "飞空艇",
        TravelMode::Submarine => "潜水艇",
    }
}

fn map_cell_key(cell: CellTuple) -> String {
    grid_cell_key(cell[0], cell[1])
}

fn value_at(rows: &[String], cell: CellTuple) -> Option<String> {
    let x = usize::try_from(cell[0]).ok()?;
    let y = usize::try_from(cell[1]).ok()?;
    let row = rows.get(y)?;
    if row.is_ascii() {
        row.as_bytes()
            .get(x)
            .map(|&byte| char::from(byte).to_string())
    } else {
        row.encode_utf16()
            .nth(x)
            .and_then(|unit| char::from_u32(u32::from(unit)))
            .map(|ch| ch.to_string())
    }
}

/// Matches TypeScript `inRows`: checks `x >= 0`, `y >= 0`, and `y < rows.length` (note: out-of-range
/// `x >= rows[y].length` falls through to `value_at` returning `None`, matching TS verbatim).
fn in_rows(rows: &[String], cell: CellTuple) -> bool {
    cell[0] >= 0 && cell[1] >= 0 && (cell[1] as usize) < rows.len()
}

/// Message files are read in this order; the first file that holds a key wins.
const MESSAGE_FILES: [&str; 6] = [
    "system_zhc.txt",
    "story_mes_zhc.txt",
    "system_ja.txt",
    "story_mes_ja.txt",
    "system_en.txt",
    "story_mes_en.txt",
];

/// `transportation.csv` message ids name the vehicle a `SetVehicle` row creates.
fn transportation_vehicle(message_id: &str) -> Option<VehicleKind> {
    match message_id {
        "MSG_SYSTEM_390" => Some(VehicleKind::Chocobo),
        "MSG_SYSTEM_391" => Some(VehicleKind::BlackChocobo),
        "MSG_SYSTEM_392" => Some(VehicleKind::Drake),
        "MSG_SYSTEM_393" => Some(VehicleKind::Ship),
        "MSG_MAP_NAME_02" => Some(VehicleKind::Airship),
        "MSG_MAP_NAME_13" => Some(VehicleKind::Ship),
        "MSG_MAP_NAME_27" => Some(VehicleKind::Ship),
        "MSG_MAP_NAME_60" => Some(VehicleKind::Submarine),
        _ => None,
    }
}

struct EquipmentRules {
    definitions: HashMap<i64, EquipmentDefinition>,
    jobs: IndexMap<String, i64>,
    accepted_jobs: HashMap<(i64, i64), bool>,
    missing: Vec<String>,
}

struct MasterNames {
    conditions: HashMap<i64, String>,
    vehicles: HashMap<i64, VehicleKind>,
    /// `transportation.csv.encounter_flag`: whether this row may roll encounters.
    encounter_flags: HashMap<i64, bool>,
    /// `foot_information.csv.subtract_steps` when every terrain row agrees (FF5: 5).
    step_units: Option<i64>,
    messages: HashMap<String, String>,
}

struct PreparedData {
    master_names: MasterNames,
    scripts: Option<ScriptFileIndex>,
    equipment: EquipmentRules,
}

enum PrepareState {
    Pending,
    Ready,
    Failed(SimRepositoryError),
}

async fn read_master_text(path: PathBuf) -> Option<String> {
    tokio::fs::read_to_string(path).await.ok()
}

async fn load_messages(files_root: &Path) -> HashMap<String, String> {
    let mut messages = HashMap::new();
    for file in MESSAGE_FILES {
        let path = files_root.join("Data").join("Message").join(file);
        let Some(text) = read_master_text(path).await else {
            continue;
        };
        for (key, value) in parse_message_table(&text) {
            messages.entry(key).or_insert(value);
        }
    }
    messages
}

/// Read the master tables the fake game needs besides `data/query`: condition names,
/// `transportation.csv` rows that `SetVehicle` points at, and `foot_information.csv` step units.
/// Loaded once before the first operation, not during a run. A missing file means "name unknown",
/// never a failed run.
async fn load_master_names(files_root: &Path) -> MasterNames {
    let master = files_root.join("Data").join("Master");
    let (messages, condition_text, transportation_text, foot_text) = tokio::join!(
        load_messages(files_root),
        read_master_text(master.join("condition.csv")),
        read_master_text(master.join("transportation.csv")),
        read_master_text(master.join("foot_information.csv")),
    );
    let mut conditions = HashMap::new();
    if let Some(text) = condition_text {
        for row in parse_csv_table(&text) {
            let id = csv_integer(row.get("id").map(String::as_str));
            let key = row
                .get("mes_id_name")
                .map_or("", |value| value.trim_matches(is_js_whitespace));
            let Some(id) = id else {
                continue;
            };
            if key.is_empty() || key == "None" {
                continue;
            }
            let translated = messages.get(key).map(String::as_str);
            let name = match translated {
                None if !key.starts_with("MSG_") => Some(key),
                other => other,
            };
            if let Some(name) = name
                && !name.is_empty()
            {
                conditions.insert(id, name.to_owned());
            }
        }
    }
    let mut vehicles = HashMap::new();
    let mut encounter_flags = HashMap::new();
    if let Some(text) = transportation_text {
        for row in parse_csv_table(&text) {
            let Some(id) = csv_integer(row.get("id").map(String::as_str)) else {
                continue;
            };
            let message_id = row
                .get("message_id")
                .map_or("", |value| value.trim_matches(is_js_whitespace));
            if let Some(kind) = transportation_vehicle(message_id) {
                vehicles.insert(id, kind);
            }
            let flag = row
                .get("encounter_flag")
                .map_or("", |value| value.trim_matches(is_js_whitespace));
            if flag == "0" || flag == "1" {
                encounter_flags.insert(id, flag == "1");
            }
        }
    }
    let mut step_units = HashSet::new();
    if let Some(text) = foot_text {
        for row in parse_csv_table(&text) {
            if let Some(value) = csv_integer(row.get("subtract_steps").map(String::as_str))
                && value > 0
            {
                step_units.insert(value);
            }
        }
    }
    let single_step_unit = if step_units.len() == 1 {
        step_units.into_iter().next()
    } else {
        None
    };
    MasterNames {
        conditions,
        vehicles,
        encounter_flags,
        step_units: single_step_unit,
        messages,
    }
}

fn required_csv_integer(
    row: &ffpr_data::CsvRow,
    key: &str,
    file: &str,
) -> Result<i64, SimRepositoryError> {
    let raw = row.get(key).map(String::as_str);
    csv_integer(raw).ok_or_else(|| {
        SimRepositoryError::new(format!(
            "{file} 的 {key} 不是整数：{}",
            raw.unwrap_or("（缺字段）")
        ))
    })
}

fn master_name<'a>(key: &'a str, messages: &'a HashMap<String, String>) -> &'a str {
    messages.get(key).map_or(key, String::as_str)
}

async fn load_equipment_rules(
    files_root: &Path,
    data: &GameData,
    messages: &HashMap<String, String>,
) -> Result<EquipmentRules, SimRepositoryError> {
    let master = files_root.join("Data").join("Master");
    let names = [
        "weapon.csv",
        "armor.csv",
        "job.csv",
        "job_group.csv",
        "parts_group.csv",
    ];
    let (weapon_text, armor_text, job_text, job_group_text, parts_text) = tokio::join!(
        read_master_text(master.join(names[0])),
        read_master_text(master.join(names[1])),
        read_master_text(master.join(names[2])),
        read_master_text(master.join(names[3])),
        read_master_text(master.join(names[4])),
    );
    let texts = [
        weapon_text.as_deref(),
        armor_text.as_deref(),
        job_text.as_deref(),
        job_group_text.as_deref(),
        parts_text.as_deref(),
    ];
    let missing: Vec<String> = names
        .iter()
        .enumerate()
        .filter(|(index, _)| texts[*index].is_none())
        .map(|(_, &name)| name.to_owned())
        .collect();

    let mut parts: HashMap<i64, Vec<EquipmentSlot>> = HashMap::new();
    for row in parse_csv_table(parts_text.as_deref().unwrap_or("")) {
        let group = required_csv_integer(&row, "id", "parts_group.csv")?;
        let mut slots = Vec::new();
        for (index, &slot) in EQUIPMENT_SLOTS.iter().enumerate() {
            let key = format!("equip{}_possible", index + 1);
            if required_csv_integer(&row, &key, "parts_group.csv")? == 1 {
                slots.push(slot);
            }
        }
        parts.insert(group, slots);
    }

    let mut jobs: IndexMap<String, i64> = IndexMap::new();
    for row in parse_csv_table(job_text.as_deref().unwrap_or("")) {
        let id = required_csv_integer(&row, "id", "job.csv")?;
        let raw_key = row
            .get("mes_id_name")
            .map_or("", |value| value.trim_matches(is_js_whitespace));
        let name = master_name(raw_key, messages);
        if name.is_empty() || name == "None" {
            continue;
        }
        if jobs.contains_key(name) {
            return Err(SimRepositoryError::new(format!(
                "job.csv 的职业名「{name}」重复，不能确定职业 id"
            )));
        }
        jobs.insert(name.to_owned(), id);
    }

    let mut accepted_jobs: HashMap<(i64, i64), bool> = HashMap::new();
    for row in parse_csv_table(job_group_text.as_deref().unwrap_or("")) {
        let group = required_csv_integer(&row, "id", "job_group.csv")?;
        for &job in jobs.values() {
            let key = format!("job{job}_accept");
            let accepted = required_csv_integer(&row, &key, "job_group.csv")?;
            accepted_jobs.insert((group, job), accepted == 1);
        }
    }

    let mut definitions = HashMap::new();
    read_equipment_definitions(
        weapon_text.as_deref().unwrap_or(""),
        EquipmentKind::Weapon,
        "attack",
        data,
        &parts,
        &mut definitions,
    )?;
    read_equipment_definitions(
        armor_text.as_deref().unwrap_or(""),
        EquipmentKind::Armor,
        "defense",
        data,
        &parts,
        &mut definitions,
    )?;

    Ok(EquipmentRules {
        definitions,
        jobs,
        accepted_jobs,
        missing,
    })
}

fn read_equipment_definitions(
    text: &str,
    kind: EquipmentKind,
    power_field: &str,
    data: &GameData,
    parts: &HashMap<i64, Vec<EquipmentSlot>>,
    definitions: &mut HashMap<i64, EquipmentDefinition>,
) -> Result<(), SimRepositoryError> {
    let kind_str = kind.as_str();
    let file_name = format!("{kind_str}.csv");
    let item_kind = match kind {
        EquipmentKind::Weapon => ItemKind::Weapon,
        EquipmentKind::Armor => ItemKind::Armor,
    };
    for row in parse_csv_table(text) {
        let master_id = required_csv_integer(&row, "id", &file_name)?;
        let items: Vec<_> = data
            .items
            .iter()
            .filter(|item| item.kind == item_kind && item.type_value == Some(master_id))
            .collect();
        if items.len() > 1 {
            return Err(SimRepositoryError::new(format!(
                "道具数据有多个 {kind_str} {master_id}，不能确定装备"
            )));
        }
        let Some(&item) = items.first() else {
            continue;
        };
        let job_group = required_csv_integer(&row, "equip_job_group_id", &file_name)?;
        let parts_group = required_csv_integer(&row, "parts_group_id", &file_name)?;
        let Some(slots) = parts.get(&parts_group) else {
            return Err(SimRepositoryError::new(format!(
                "parts_group.csv 没有装备 {} 的部位组 {parts_group}",
                item.id
            )));
        };
        let Some(name) = item
            .names
            .zhc
            .as_deref()
            .or(item.names.en.as_deref())
            .or(item.names.ja.as_deref())
        else {
            return Err(SimRepositoryError::new(format!(
                "装备 {} 没有可用名字",
                item.id
            )));
        };
        let power = required_csv_integer(&row, power_field, &file_name)?;
        definitions.insert(
            item.id,
            EquipmentDefinition {
                item_id: item.id,
                name: name.to_owned(),
                kind,
                slots: slots.clone(),
                job_group,
                power,
            },
        );
    }
    Ok(())
}

fn layer_z(name: &str) -> Option<i64> {
    LAYER_Z
        .iter()
        .find_map(|&(layer_name, z)| (layer_name == name).then_some(i64::from(z)))
}

fn heights_of(collision: &CollisionSnapshot) -> IndexMap<i64, &[String]> {
    let mut heights = IndexMap::new();
    for (index, layer) in collision.layers.iter().enumerate() {
        let height = layer_z(&layer.name).unwrap_or(index as i64);
        heights.insert(height, layer.rows.as_slice());
    }
    heights
}

fn default_height(
    collision: &CollisionSnapshot,
    heights: &IndexMap<i64, &[String]>,
) -> Option<i64> {
    if let Some(search) = collision.search_layer.map(i64::from)
        && heights.contains_key(&search)
    {
        return Some(search);
    }
    heights.keys().next().copied()
}

async fn run_cancellable<T, F>(
    cancellation: Option<&CancellationToken>,
    future: F,
) -> Result<T, SimRepositoryError>
where
    F: Future<Output = Result<T, SimRepositoryError>>,
{
    match cancellation {
        None => future.await,
        Some(token) => {
            if token.is_cancelled() {
                return Err(SimRepositoryError::new("假游戏数据准备已取消"));
            }
            tokio::select! {
                biased;
                () = token.cancelled() => Err(SimRepositoryError::new("假游戏数据准备已取消")),
                result = future => result,
            }
        }
    }
}

struct GameRepositoryInner {
    game: String,
    data: Arc<GameData>,
    env: Option<Env>,
    map_files: HashMap<i64, GameMapFile>,
    collisions: HashMap<i64, Option<CollisionSnapshot>>,
    event_cells: HashMap<i64, HashSet<String>>,
    /// Touch stones are solid objects: their exported event row must not open the cell.
    touch_jump_cells: HashMap<i64, HashSet<String>>,
    /// Cells occupied by a chest or a data-marked solid event: never walkable.
    solid_cells: HashMap<i64, HashSet<String>>,
    /// Scripted `collision:true` objects by cell; hiding one removes its block (task 89).
    solid_objects: HashMap<i64, HashMap<String, Vec<MapSolid>>>,
    /// Solid event cells whose condition can make them passable once the flag is set.
    conditional_solid_cells: HashMap<i64, HashMap<String, Vec<EntityCondition>>>,
    duplicate_maps: HashSet<i64>,
    prepare_gate: AsyncMutex<PrepareState>,
    prepared: OnceLock<PreparedData>,
}

/// Thread-safe handle to the read-only data repository of one offline fake game.
///
/// Cloning a [`GameRepository`] shares the underlying `Arc<GameRepositoryInner>`, including the
/// one-time [`GameRepository::prepare`] result, matching TypeScript's shared `GameRepository`
/// instance across `SimBattle`, `SimMenus`, `SimShop`, `SimStory`, and `create_sim_game_io`.
#[derive(Clone)]
pub struct GameRepository {
    inner: Arc<GameRepositoryInner>,
}

impl std::fmt::Debug for GameRepository {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("GameRepository")
            .field("game", &self.inner.game)
            .field("maps", &self.inner.map_files.len())
            .field("prepared", &self.inner.prepared.get().is_some())
            .finish()
    }
}

impl GameRepository {
    /// Builds a repository around `data` and an optional environment override for [`Self::prepare`].
    pub fn new(data: impl Into<Arc<GameData>>, env: Option<Env>) -> Self {
        let data = data.into();
        let mut map_files = HashMap::new();
        let mut collisions = HashMap::new();
        let mut event_cells = HashMap::new();
        let mut touch_jump_cells = HashMap::new();
        let mut solid_cells = HashMap::new();
        let mut solid_objects = HashMap::new();
        let mut conditional_solid_cells = HashMap::new();
        let mut duplicate_maps = HashSet::new();

        for map in &data.maps {
            if map_files.contains_key(&map.id) {
                duplicate_maps.insert(map.id);
                continue;
            }
            map_files.insert(map.id, map.file.clone());
            collisions.insert(map.id, collision_snapshot_from_map(&map.file));
            event_cells.insert(map.id, event_cells_from_map(&map.file));
            let touch_jumps: HashSet<String> = map
                .jumps
                .iter()
                .filter(|jump| jump.kind == JumpKind::Touch)
                .map(|jump| map_cell_key(jump.cell))
                .collect();
            touch_jump_cells.insert(map.id, touch_jumps);

            let mut solid = HashSet::new();
            let mut map_solid_objects: HashMap<String, Vec<MapSolid>> = HashMap::new();
            let mut conditional: HashMap<String, Vec<EntityCondition>> = HashMap::new();

            for chest in &map.chests {
                solid.insert(map_cell_key(chest.cell));
            }
            // Only exported door links with a known opener block here: either an event switch
            // (`switch !== null`, task 89) or a unique same-map NPC script opener resolved by
            // `data/script/npc-doors.ts` (12-13, tasks 107/108: FF5 map 31 Beginner's Hall
            // counters and map 70 gate). Other `collision:true` type-5 objects and unresolved
            // `switch === null` links stay optimistic so the fake game does not turn
            // furniture/unknown doors into walls.
            let known_doors: Vec<_> = map
                .doors
                .as_deref()
                .unwrap_or(&[])
                .iter()
                .filter(|door| door.switch.is_some())
                .collect();
            let npc_doors = npc_door_openers_for_map(&data, map.id);
            let mut door_cells: HashSet<String> = known_doors
                .iter()
                .map(|door| map_cell_key(door.door.cell))
                .collect();
            door_cells.extend(
                npc_doors
                    .iter()
                    .map(|opener| map_cell_key(opener.door.cell)),
            );

            let mut door_entities: HashSet<i64> = known_doors
                .iter()
                .filter_map(|door| door.door.entity_id)
                .collect();
            door_entities.extend(npc_doors.iter().map(|opener| opener.door.entity_id));

            for object in map.solids.as_deref().unwrap_or(&[]) {
                let Some(entity_id) = object.entity_id else {
                    continue;
                };
                if !door_entities.contains(&entity_id) {
                    continue;
                }
                map_solid_objects
                    .entry(map_cell_key(object.cell))
                    .or_default()
                    .push(object.clone());
            }

            for event in &map.events {
                let Some(cell) = event.cell else {
                    continue;
                };
                if event.solid != Some(Some(true)) {
                    continue;
                }
                // A door-link cell is handled by the dynamic door object above, which disappears
                // after the switch script. Other type-5 scripted objects stay a static wall as
                // before.
                if event.object_type == Some(5) && door_cells.contains(&map_cell_key(cell)) {
                    continue;
                }
                match &event.condition {
                    None => {
                        solid.insert(map_cell_key(cell));
                    }
                    Some(condition) => {
                        conditional.insert(map_cell_key(cell), condition.clone());
                    }
                }
            }

            solid_cells.insert(map.id, solid);
            solid_objects.insert(map.id, map_solid_objects);
            conditional_solid_cells.insert(map.id, conditional);
        }

        Self {
            inner: Arc::new(GameRepositoryInner {
                game: data.game.clone(),
                data,
                env,
                map_files,
                collisions,
                event_cells,
                touch_jump_cells,
                solid_cells,
                solid_objects,
                conditional_solid_cells,
                duplicate_maps,
                prepare_gate: AsyncMutex::new(PrepareState::Pending),
                prepared: OnceLock::new(),
            }),
        }
    }

    /// Title key (`"ff1"`, `"ff5"`, ...).
    pub fn game(&self) -> &str {
        &self.inner.game
    }

    /// The loaded data, for the fake game's query and battle modules. They only call `ffpr_data`
    /// queries on it and never mutate the export.
    pub fn game_data(&self) -> &GameData {
        &self.inner.data
    }

    /// Shared `Arc<GameData>` handle for callers that store `Arc<GameData>`.
    pub fn game_data_arc(&self) -> Arc<GameData> {
        Arc::clone(&self.inner.data)
    }

    pub fn character_named(&self, name: &str) -> Result<GameCharacter, SimRepositoryError> {
        let found = characters_named(&self.inner.data, name);
        if found.reason.is_some() || found.values.len() != 1 {
            return Err(SimRepositoryError::new(found.reason.unwrap_or_else(|| {
                format!(
                    "三语名「{name}」对应 {} 个角色，不能任选一个入队或离队",
                    found.values.len()
                )
            })));
        }
        found
            .values
            .into_iter()
            .next()
            .ok_or_else(|| SimRepositoryError::new(format!("游戏数据里找不到角色「{name}」")))
    }

    /// First join uses `character_status.csv`'s own lv/exp. 11-11 live: Reina and Galuf join
    /// together at 13:24:55 at Lv1 while Bartz is already Lv2, and Faris joins at 15:30:51 at Lv3
    /// (row 4: lv3/exp50). `UserDataManager.GetAverageExpInPartyCharacter` exists, but applying it
    /// here would put them at Bartz's level and Faris above Lv8; task 62 checked that the fake
    /// game's "Galuf 1->7" was one station's accumulated levels from the wrong encounter table, not
    /// a join-level rule.
    pub fn initial_party_member(
        &self,
        character_id: i64,
    ) -> Result<PartyMemberState, SimRepositoryError> {
        let found = character_by_id(&self.inner.data, character_id);
        let Some(character) = found.value else {
            return Err(SimRepositoryError::new(format!(
                "假游戏入队失败：{}",
                found
                    .reason
                    .unwrap_or_else(|| format!("角色 {character_id} 没有数据"))
            )));
        };
        let initial = character_level_at(&self.inner.data, character_id, character.initial_level);
        let Some(initial_stats) = initial.value else {
            return Err(SimRepositoryError::new(format!(
                "假游戏入队失败：{}",
                initial.reason.as_deref().unwrap_or("角色初始成长未知")
            )));
        };
        let name = character
            .names
            .zhc
            .as_deref()
            .or(character.names.en.as_deref())
            .or(character.names.ja.as_deref());
        let job = character
            .initial_job_names
            .zhc
            .as_deref()
            .or(character.initial_job_names.en.as_deref())
            .or(character.initial_job_names.ja.as_deref());
        let (Some(name), Some(job)) = (name, job) else {
            return Err(SimRepositoryError::new(format!(
                "假游戏入队失败：角色 {character_id} 或职业 {} 没有名字",
                character.initial_job_id
            )));
        };
        Ok(PartyMemberState {
            character_id: Some(character_id),
            name: name.to_owned(),
            job_id: Some(character.initial_job_id),
            job: job.to_owned(),
            level: character.initial_level,
            hp: initial_stats.max_hp,
            max_hp: initial_stats.max_hp,
            mp: initial_stats.max_mp,
            max_mp: initial_stats.max_mp,
            statuses: Vec::new(),
            skills: Vec::new(),
            equipment: None,
            experience: Some(character.initial_experience),
            stats: Some(initial_stats.stats),
        })
    }

    pub fn equipment_definition(
        &self,
        item_id: i64,
    ) -> Result<EquipmentDefinition, SimRepositoryError> {
        let rules = self.equipment_rules()?;
        let Some(definition) = rules.definitions.get(&item_id) else {
            let found = item_by_id(&self.inner.data, item_id).value;
            let name = found
                .as_ref()
                .and_then(|item| item.names.zhc.as_deref())
                .unwrap_or("名字未知");
            return Err(SimRepositoryError::new(format!(
                "装备规则表里没有道具 {item_id}（{name}）的攻击/防御或职业数据"
            )));
        };
        Ok(definition.clone())
    }

    pub fn can_equip(
        &self,
        member: &PartyMemberState,
        definition: &EquipmentDefinition,
    ) -> Result<bool, SimRepositoryError> {
        let rules = self.equipment_rules()?;
        let Some(&job) = rules.jobs.get(&member.job) else {
            return Err(SimRepositoryError::new(format!(
                "job.csv 里找不到职业「{}」的 id",
                member.job
            )));
        };
        let Some(&accepted) = rules.accepted_jobs.get(&(definition.job_group, job)) else {
            return Err(SimRepositoryError::new(format!(
                "job_group.csv 没有职业「{}」对装备组 {} 的许可",
                member.job, definition.job_group
            )));
        };
        Ok(accepted)
    }

    fn equipment_rules(&self) -> Result<&EquipmentRules, SimRepositoryError> {
        let Some(prepared) = self.inner.prepared.get() else {
            return Err(SimRepositoryError::new(
                "假游戏还没装载装备规则，先完成 repository.prepare",
            ));
        };
        if !prepared.equipment.missing.is_empty() {
            return Err(SimRepositoryError::new(format!(
                "假游戏缺少装备规则表：{}",
                prepared.equipment.missing.join("、")
            )));
        }
        Ok(&prepared.equipment)
    }

    /// Load the master names, equipment rules, and script index once, before the first fake-game
    /// operation. Subsequent calls return the cached outcome without re-reading disk.
    pub async fn prepare(
        &self,
        cancellation: Option<&CancellationToken>,
    ) -> Result<(), SimRepositoryError> {
        if self.inner.prepared.get().is_some() {
            return Ok(());
        }
        let mut gate = self.inner.prepare_gate.lock().await;
        match &*gate {
            PrepareState::Ready => return Ok(()),
            PrepareState::Failed(err) => return Err(err.clone()),
            PrepareState::Pending => {}
        }
        let outcome = run_cancellable(cancellation, self.prepare_once(cancellation)).await;
        match outcome {
            Ok(data) => {
                let _ = self.inner.prepared.set(data);
                *gate = PrepareState::Ready;
                Ok(())
            }
            Err(err) => {
                *gate = PrepareState::Failed(err.clone());
                Err(err)
            }
        }
    }

    async fn prepare_once(
        &self,
        cancellation: Option<&CancellationToken>,
    ) -> Result<PreparedData, SimRepositoryError> {
        let env = self.inner.env.clone().unwrap_or_else(Env::process);
        let game = self.inner.game.clone();
        let verify_env = env.clone();
        let verify_game = game.clone();
        let verified =
            tokio::task::spawn_blocking(move || verify_game_export(&verify_game, &verify_env))
                .await
                .map_err(|err| SimRepositoryError::new(format!("核对游戏导出任务失败：{err}")))?
                .map_err(|err| SimRepositoryError::new(err.to_string()))?;

        let directory = PathBuf::from(&verified.directory);
        let script_game = game;
        let script_env = env;
        let (master_names, scripts_join) = tokio::join!(
            load_master_names(&directory),
            // Fixtures without Res/Map simply cannot run timer scripts; that is not a failed run.
            tokio::task::spawn_blocking(move || load_scripts(&script_game, &script_env).ok()),
        );
        let scripts = scripts_join.ok().flatten();
        let equipment =
            load_equipment_rules(&directory, &self.inner.data, &master_names.messages).await?;
        if cancellation.is_some_and(CancellationToken::is_cancelled) {
            return Err(SimRepositoryError::new("假游戏数据准备已取消"));
        }
        Ok(PreparedData {
            master_names,
            scripts,
            equipment,
        })
    }

    /// Whether the map event object on this cell is active under the current flags. The graph
    /// node's availability is the script's path, not the map object's `condition`; ignoring the
    /// latter made the helm event fire even after `[13]=1`.
    pub fn event_active(
        &self,
        state: &GameState,
        map_id: i64,
        cell: CellTuple,
        entity_id: Option<i64>,
    ) -> bool {
        if let Some(eid) = entity_id
            && state
                .entity_state(map_id, eid)
                .is_some_and(|entity| !entity.active)
        {
            return false;
        }
        let at_cell = self.objects_on(map_id, cell, None).events;
        let event = match entity_id {
            None => at_cell.first().map(|row| &row.event),
            Some(eid) => self
                .map(map_id)
                .and_then(|map| map.events.iter().find(|row| row.entity_id == Some(eid)))
                .or_else(|| {
                    at_cell
                        .iter()
                        .find(|row| row.entity_id == Some(eid))
                        .map(|row| &row.event)
                }),
        };
        let Some(condition) = event.and_then(|row| row.condition.as_deref()) else {
            return true;
        };
        condition
            .iter()
            .all(|row| state.flag_value(&row.flag, row.index).unwrap_or(0) == row.value)
    }

    /// A message table entry by key, used for the bridge's yes/no choice labels.
    pub fn message_text(&self, key: &str) -> Option<&str> {
        self.inner
            .prepared
            .get()?
            .master_names
            .messages
            .get(key)
            .map(String::as_str)
    }

    /// The Chinese condition name from `condition.csv` and the system messages, or `None`.
    pub fn condition_name(&self, id: i64) -> Option<&str> {
        self.inner
            .prepared
            .get()?
            .master_names
            .conditions
            .get(&id)
            .map(String::as_str)
    }

    /// The vehicle kind a `SetVehicle` transportation id creates, or `None` when unknown.
    pub fn vehicle_kind(&self, transportation_id: i64) -> Option<VehicleKind> {
        self.inner
            .prepared
            .get()?
            .master_names
            .vehicles
            .get(&transportation_id)
            .copied()
    }

    /// `transportation.csv.encounter_flag` for a script-created row. `None` means the row or the
    /// table was not read, so the caller must fall back to the kind, never to "no encounters".
    pub fn vehicle_encounter(&self, transportation_id: i64) -> Option<bool> {
        self.inner
            .prepared
            .get()?
            .master_names
            .encounter_flags
            .get(&transportation_id)
            .copied()
    }

    /// Encounter counter units added by one walked cell: `foot_information.csv.subtract_steps`
    /// (all 30 FF5 terrain rows are 5). `None` when the table is absent or disagrees; callers then
    /// use 1, never a guessed per-map rate.
    pub fn encounter_step_units(&self) -> Option<i64> {
        self.inner.prepared.get()?.master_names.step_units
    }

    /// A `SetTimer` names a script file, not a bound map object, so the flag graph cannot supply
    /// it. The prepared script index can: summarize that file's main entry as event effects.
    pub fn timer_effects(&self, script: &str) -> Result<TimerScriptEffects, SimRepositoryError> {
        let Some(scripts) = self
            .inner
            .prepared
            .get()
            .and_then(|prepared| prepared.scripts.as_ref())
        else {
            return Ok(TimerScriptEffects {
                effects: Vec::new(),
                reason: Some("假游戏没有读到脚本文件".to_owned()),
            });
        };
        let Some(files) = scripts.by_name.get(&script.to_lowercase()) else {
            return Ok(TimerScriptEffects {
                effects: Vec::new(),
                reason: Some(format!("数据里找不到到期脚本 {script}")),
            });
        };
        if files.is_empty() {
            return Ok(TimerScriptEffects {
                effects: Vec::new(),
                reason: Some(format!("数据里找不到到期脚本 {script}")),
            });
        }
        let locations: HashSet<&str> = files.iter().map(|file| file.location.as_str()).collect();
        if locations.len() > 1 {
            return Ok(TimerScriptEffects {
                effects: Vec::new(),
                reason: Some(format!(
                    "到期脚本 {script} 有 {} 个同名文件，不能确定",
                    locations.len()
                )),
            });
        }
        let Some(file) = files.first() else {
            return Ok(TimerScriptEffects {
                effects: Vec::new(),
                reason: Some(format!("数据里找不到到期脚本 {script}")),
            });
        };
        let parsed = parse_script(&file.value, Some(&file.name))
            .map_err(|err| SimRepositoryError::new(err.to_string()))?;
        let segment = parsed
            .segments
            .iter()
            .find(|candidate| candidate.label.to_lowercase() == "main");
        let entry_point = segment
            .or_else(|| parsed.segments.first())
            .map_or(0, |candidate| candidate.entry_point);
        let summary = summarize_script(&parsed);
        let effects = summary
            .effects
            .into_iter()
            .filter(|effect| effect.entry_point == entry_point)
            .map(|effect| EventEffect {
                script_name: parsed.name.clone(),
                script_location: file.location.clone(),
                instruction_index: effect.instruction_index,
                path: effect.path.clone(),
                after_battle: false,
                effect,
            })
            .collect();
        Ok(TimerScriptEffects {
            effects,
            reason: None,
        })
    }

    /// Every exported `ToLayer` object on a cell; an empty list means this is not a layer cell.
    pub fn to_layers_on(&self, map_id: i64, cell: CellTuple) -> Vec<ToLayer> {
        let Some(map) = self.map(map_id) else {
            return Vec::new();
        };
        map.to_layers
            .iter()
            .filter(|layer| layer.cell == cell)
            .cloned()
            .collect()
    }

    /// Resolve one map without ever choosing between duplicate exports.
    pub fn map(&self, map_id: i64) -> Option<&GameMap> {
        self.unique_map(map_id).ok()
    }

    /// Whether the party can stand on this cell on the given layer (`None` = the search layer).
    pub fn can_walk(
        &self,
        map_id: i64,
        cell: CellTuple,
        layer: Option<i64>,
        state: Option<&GameState>,
    ) -> Walkability {
        let map = match self.unique_map(map_id) {
            Ok(map) => map,
            Err(reason) => {
                return Walkability {
                    map_id,
                    cell,
                    layer,
                    walkable: false,
                    reason,
                };
            }
        };
        let collision = self.inner.collisions.get(&map_id).and_then(Option::as_ref);
        let Some(collision) = collision else {
            if map.world.is_some() {
                let (passable, reason) = self.world_travel(map, cell, TravelMode::Walk);
                return Walkability {
                    map_id,
                    cell,
                    layer,
                    walkable: passable,
                    reason,
                };
            }
            return Walkability {
                map_id,
                cell,
                layer,
                walkable: false,
                reason: Some(format!("地图 {map_id} 没有碰撞数据，也没有世界地形数据")),
            };
        };
        let heights = heights_of(collision);
        // A cutscene layer may not be an exported collision layer; on a single-layer map a script
        // layer 0-3 is the same floor (map 192's script layer 2 vs GroundCollision height 1).
        let height = match layer {
            None => default_height(collision, &heights),
            Some(requested) => Some(
                self.collision_height_for(map_id, requested)
                    .unwrap_or(requested),
            ),
        };
        let Some(height) = height else {
            return Walkability {
                map_id,
                cell,
                layer,
                walkable: false,
                reason: Some(format!("地图 {map_id} 没有碰撞层")),
            };
        };
        let Some(&rows) = heights.get(&height) else {
            return Walkability {
                map_id,
                cell,
                layer,
                walkable: false,
                reason: Some(format!("地图 {map_id} 没有第 {height} 层碰撞")),
            };
        };
        if !in_rows(rows, cell) {
            return Walkability {
                map_id,
                cell,
                layer,
                walkable: false,
                reason: Some(format!(
                    "地图 {map_id} 格子 ({},{}) 超出第 {height} 层碰撞范围",
                    cell[0], cell[1]
                )),
            };
        }
        let blocking_npc = map.npcs.iter().find(|npc| {
            let Some(entity_id) = npc.entity_id else {
                return false;
            };
            let Some(runtime) = state.and_then(|s| s.entity_state(map_id, entity_id)) else {
                return false;
            };
            runtime.active && runtime.cell == cell
        });
        let key = map_cell_key(cell);
        // A door collision is an entity, not a collision-grid value: it blocks until the switch
        // script hides it. A hidden object (state active false) no longer blocks (task 89).
        let solid_rows = self
            .inner
            .solid_objects
            .get(&map_id)
            .and_then(|by_cell| by_cell.get(&key))
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let blocking_solid = solid_rows.iter().find(|row| {
            if let Some(entity_id) = row.entity_id
                && state
                    .and_then(|s| s.entity_state(map_id, entity_id))
                    .is_some_and(|entity| !entity.active)
            {
                return false;
            }
            if let Some(Some(conditions)) = &row.condition {
                return conditions.iter().all(|condition| {
                    state
                        .and_then(|s| s.flag_value(&condition.flag, condition.index))
                        .unwrap_or(0)
                        == condition.value
                });
            }
            true
        });
        let static_solid = self
            .inner
            .solid_cells
            .get(&map_id)
            .is_some_and(|cells| cells.contains(&key));
        if blocking_npc.is_some() || blocking_solid.is_some() || static_solid {
            let reason = match blocking_solid {
                Some(solid) => format!(
                    "地图 {map_id} 格子 ({},{}) 被门/机关物件「{}」占用",
                    cell[0], cell[1], solid.name
                ),
                None => format!(
                    "地图 {map_id} 格子 ({},{}) 被实心物件占用（宝箱/NPC/实心事件）",
                    cell[0], cell[1]
                ),
            };
            return Walkability {
                map_id,
                cell,
                layer: Some(height),
                walkable: false,
                reason: Some(reason),
            };
        }
        if let Some(conditional) = self
            .inner
            .conditional_solid_cells
            .get(&map_id)
            .and_then(|by_cell| by_cell.get(&key))
        {
            match state {
                None => {
                    return Walkability {
                        map_id,
                        cell,
                        layer: Some(height),
                        walkable: false,
                        reason: Some(format!(
                            "地图 {map_id} 格子 ({},{}) 的实心事件条件未知",
                            cell[0], cell[1]
                        )),
                    };
                }
                Some(state) => {
                    let active = conditional.iter().all(|row| {
                        state.flag_value(&row.flag, row.index).unwrap_or(0) == row.value
                    });
                    if active {
                        return Walkability {
                            map_id,
                            cell,
                            layer: Some(height),
                            walkable: false,
                            reason: Some(format!(
                                "地图 {map_id} 格子 ({},{}) 被条件成立的实心事件挡住",
                                cell[0], cell[1]
                            )),
                        };
                    }
                    // The blocking event's condition is false (boss already beaten); the stair is
                    // open.
                }
            }
        }
        let value = value_at(rows, cell);
        let is_event = self
            .inner
            .event_cells
            .get(&map_id)
            .is_some_and(|cells| cells.contains(&key))
            && !self
                .inner
                .touch_jump_cells
                .get(&map_id)
                .is_some_and(|cells| cells.contains(&key));
        let walkable = value
            .as_deref()
            .is_some_and(|cell_value| OPEN.contains(&cell_value) || is_event);
        let reason = if walkable {
            None
        } else {
            Some(format!(
                "地图 {map_id} 格子 ({},{}) 在第 {height} 层是墙（碰撞值 {}）",
                cell[0],
                cell[1],
                value.as_deref().unwrap_or("?")
            ))
        };
        Walkability {
            map_id,
            cell,
            layer: Some(height),
            walkable,
            reason,
        }
    }

    /// Whether one travel mode may cross a cell. World maps use their terrain grids. The canal
    /// maps are not world maps but carry a ship lane; other indoor maps stay walk-only.
    pub fn can_travel(&self, map_id: i64, cell: CellTuple, mode: TravelMode) -> Travelability {
        if mode == TravelMode::Walk {
            let walk = self.can_walk(map_id, cell, None, None);
            return Travelability {
                map_id,
                cell,
                mode,
                passable: walk.walkable,
                reason: walk.reason,
            };
        }
        let map = match self.unique_map(map_id) {
            Ok(map) => map,
            Err(reason) => {
                return Travelability {
                    map_id,
                    cell,
                    mode,
                    passable: false,
                    reason,
                };
            }
        };
        if map.world.is_none() {
            // A chocobo that walked through a "while riding" exit (map 189) keeps carrying the
            // party on the next map, so land vehicles use the same ground collision as walking.
            if matches!(mode, TravelMode::Chocobo | TravelMode::BlackChocobo) {
                let walk = self.can_walk(map_id, cell, None, None);
                return Travelability {
                    map_id,
                    cell,
                    mode,
                    passable: walk.walkable,
                    reason: walk.reason,
                };
            }
            // The canal maps are not world maps but still carry a ship lane: collision "0" is
            // water, "1" is land. Only the water vehicles use that lane; other modes stay
            // unsupported.
            let water_vehicle = match mode {
                TravelMode::Ship => Some(ffpr_data::VehicleKind::Ship),
                TravelMode::Submarine => Some(ffpr_data::VehicleKind::Submarine),
                _ => None,
            };
            if let Some(vehicle) = water_vehicle
                && map.exits.iter().any(|exit| {
                    exit.requires_vehicle == Some(vehicle)
                        || exit.vehicle_after_exit == Some(vehicle)
                })
            {
                let (passable, reason) = self.non_world_water(map, cell);
                return Travelability {
                    map_id,
                    cell,
                    mode,
                    passable,
                    reason,
                };
            }
            return Travelability {
                map_id,
                cell,
                mode,
                passable: false,
                reason: Some(format!(
                    "地图 {map_id} 不是世界地图，{}不能用",
                    mode_name(mode)
                )),
            };
        }
        let (passable, reason) = self.world_travel(map, cell, mode);
        Travelability {
            map_id,
            cell,
            mode,
            passable,
            reason,
        }
    }

    fn non_world_water(&self, map: &GameMap, cell: CellTuple) -> (bool, Option<String>) {
        let Some(collision) = self.inner.collisions.get(&map.id).and_then(Option::as_ref) else {
            return (
                false,
                Some(format!("地图 {} 没有碰撞数据，船不能走", map.id)),
            );
        };
        let heights = heights_of(collision);
        let Some(height) = default_height(collision, &heights) else {
            return (false, Some(format!("地图 {} 没有碰撞层", map.id)));
        };
        let Some(&rows) = heights.get(&height) else {
            return (
                false,
                Some(format!("地图 {} 没有第 {height} 层碰撞", map.id)),
            );
        };
        if !in_rows(rows, cell) {
            return (
                false,
                Some(format!(
                    "地图 {} 格子 ({},{}) 超出船道范围",
                    map.id, cell[0], cell[1]
                )),
            );
        }
        let value = value_at(rows, cell);
        if value.as_deref() == Some("0") {
            return (true, None);
        }
        (
            false,
            Some(format!(
                "地图 {} 格子 ({},{}) 不是船道（碰撞值 {}）",
                map.id,
                cell[0],
                cell[1],
                value.as_deref().unwrap_or("?")
            )),
        )
    }

    /// The exact exit on a cell, plus the landing that `ffpr_data::world` computes for it.
    pub fn exit_landing(
        &self,
        map_id: i64,
        cell: CellTuple,
        options: ExitLandingOptions,
        state: Option<&GameState>,
    ) -> ExitLandingQuery {
        let rows: Vec<&LocatedExit> = self
            .inner
            .data
            .exits
            .iter()
            .filter(|exit| {
                exit.map_id == map_id
                    && exit.cell == cell
                    && options.to_map.is_none_or(|to_map| exit.to_map == to_map)
                    && options
                        .to_point
                        .is_none_or(|to_point| exit.to_point == Some(to_point))
            })
            .collect();
        // A cell can have a world exit and an event exit. If the event object's condition is true
        // the script owns the step (it changes the map itself); otherwise the normal exit runs.
        let event = rows
            .iter()
            .copied()
            .find(|exit| exit.kind == MapExitKind::Event);
        let normal = rows
            .iter()
            .copied()
            .find(|exit| exit.kind != MapExitKind::Event);
        let has_event_object = !self.objects_on(map_id, cell, None).events.is_empty();
        let event_wins = event.is_some()
            && has_event_object
            && state.is_some_and(|s| self.event_active(s, map_id, cell, None));
        let found = if event_wins { event } else { normal.or(event) };
        let Some(found) = found else {
            return ExitLandingQuery {
                exit: None,
                landing: None,
                reason: Some(format!(
                    "地图 {map_id} 格子 ({},{}) 没有出口",
                    cell[0], cell[1]
                )),
            };
        };
        let Some(landing) = find_exit_landing(&self.inner.map_files, map_id, &found.exit) else {
            return ExitLandingQuery {
                exit: Some(found.clone()),
                landing: None,
                reason: Some(format!(
                    "地图 {map_id} 格子 ({},{}) 的出口「{}」没有落点数据",
                    cell[0], cell[1], found.name
                )),
            };
        };
        ExitLandingQuery {
            exit: Some(found.clone()),
            landing: Some(landing),
            reason: None,
        }
    }

    /// Every object exactly on a cell, including puppet moves and visibility when `state` is given.
    pub fn objects_on(
        &self,
        map_id: i64,
        cell: CellTuple,
        state: Option<&GameState>,
    ) -> CellObjectsQuery {
        let map = match self.unique_map(map_id) {
            Ok(map) => map,
            Err(reason) => return Self::empty_objects(map_id, cell, reason),
        };
        let Some(state) = state else {
            let found = objects_at(&self.inner.data, map_id, cell);
            let Some(objects) = found.value else {
                return Self::empty_objects(map_id, cell, found.reason);
            };
            return CellObjectsQuery {
                map_id: objects.map_id,
                cell: objects.cell,
                events: objects.events,
                npcs: objects.npcs,
                chests: objects.chests,
                hidden_items: objects.hidden_items,
                exits: objects.exits,
                save_points: objects.save_points,
                restore_points: objects.restore_points,
                reason: None,
            };
        };
        let mut events = Vec::new();
        for event in &map.events {
            let Some(event_cell) = event.cell else {
                continue;
            };
            let runtime = event
                .entity_id
                .and_then(|entity_id| state.entity_state(map_id, entity_id));
            let occupied = runtime.map_or(event_cell, |entity| entity.cell);
            if runtime.is_some_and(|entity| !entity.active) || occupied != cell {
                continue;
            }
            let mut moved = event.clone();
            moved.cell = Some(occupied);
            events.push(MapEvent {
                map_id,
                event: moved,
            });
        }
        let mut npcs = Vec::new();
        for npc in &map.npcs {
            let runtime = npc
                .entity_id
                .and_then(|entity_id| state.entity_state(map_id, entity_id));
            let occupied = runtime
                .map(|entity| entity.cell)
                .or(npc.spawn_cell)
                .unwrap_or(npc.cell);
            if runtime.is_some_and(|entity| !entity.active) || occupied != cell {
                continue;
            }
            let mut moved = npc.clone();
            moved.cell = occupied;
            npcs.push(MapNpc { map_id, npc: moved });
        }
        // Mirror TS repository.ts verbatim: if static `objectsAt` has no entry on this cell,
        // `emptyObjects` is returned even when runtime puppet moves placed an event/NPC here.
        let found = objects_at(&self.inner.data, map_id, cell);
        let Some(objects) = found.value else {
            return Self::empty_objects(map_id, cell, found.reason);
        };
        CellObjectsQuery {
            map_id: objects.map_id,
            cell: objects.cell,
            events,
            npcs,
            chests: objects.chests,
            hidden_items: objects.hidden_items,
            exits: objects.exits,
            save_points: objects.save_points,
            restore_points: objects.restore_points,
            reason: None,
        }
    }

    /// Resolve a named world arrival point to its cell and floor.
    pub fn world_point(&self, map_id: i64, point: i64) -> WorldPointQuery {
        let map = match self.unique_map(map_id) {
            Ok(map) => map,
            Err(reason) => {
                return WorldPointQuery {
                    cell: None,
                    layer: None,
                    reason,
                };
            }
        };
        let Some(world) = &map.world else {
            return WorldPointQuery {
                cell: None,
                layer: None,
                reason: Some(format!("地图 {map_id} 不是世界地图，没有世界落点")),
            };
        };
        let Some(cell) = world_point_at(world, point) else {
            return WorldPointQuery {
                cell: None,
                layer: None,
                reason: Some(format!("地图 {map_id} 没有世界落点 {point}")),
            };
        };
        let layer = map_layer_at(&map.file, cell).map(i64::from).unwrap_or(0);
        WorldPointQuery {
            cell: Some(cell),
            layer: Some(layer),
            reason: None,
        }
    }

    /// Check collision, duplicate maps, and every exit landing for a planned map list.
    pub fn preflight(&self, map_ids: &[i64]) -> PreflightReport {
        let maps: Vec<i64> = map_ids
            .iter()
            .copied()
            .collect::<IndexSet<_>>()
            .into_iter()
            .collect();
        let mut problems = Vec::new();
        for &map_id in &maps {
            if self.inner.duplicate_maps.contains(&map_id) {
                problems.push(PreflightProblem {
                    kind: PreflightProblemKind::DuplicateMap,
                    map_id,
                    detail: format!("地图 {map_id} 有重复导出，引用不唯一"),
                });
                continue;
            }
            let map = match self.unique_map(map_id) {
                Ok(map) => map,
                Err(reason) => {
                    problems.push(PreflightProblem {
                        kind: PreflightProblemKind::MissingMap,
                        map_id,
                        detail: reason.unwrap_or_else(|| format!("地图 {map_id} 没有数据")),
                    });
                    continue;
                }
            };
            let collision = self.inner.collisions.get(&map_id).and_then(Option::as_ref);
            if collision.is_none() && map.world.is_none() {
                problems.push(PreflightProblem {
                    kind: PreflightProblemKind::MissingCollision,
                    map_id,
                    detail: format!("地图 {map_id} 没有碰撞数据，也没有世界地形数据"),
                });
            } else if collision
                .is_some_and(|snapshot| snapshot.layers.iter().any(|layer| layer.rows.is_empty()))
            {
                problems.push(PreflightProblem {
                    kind: PreflightProblemKind::MissingCollision,
                    map_id,
                    detail: format!("地图 {map_id} 的碰撞层有空行"),
                });
            }
            for exit in &map.exits {
                if !self.inner.map_files.contains_key(&exit.to_map) {
                    problems.push(PreflightProblem {
                        kind: PreflightProblemKind::MissingExitTarget,
                        map_id,
                        detail: format!(
                            "地图 {map_id} 格子 ({},{}) 的出口「{}」指向没有数据的地图 {}",
                            exit.cell[0], exit.cell[1], exit.name, exit.to_map
                        ),
                    });
                    continue;
                }
                if find_exit_landing(&self.inner.map_files, map_id, exit).is_none() {
                    problems.push(PreflightProblem {
                        kind: PreflightProblemKind::MissingExitLanding,
                        map_id,
                        detail: format!(
                            "地图 {map_id} 格子 ({},{}) 的出口「{}」到地图 {} 没有落点",
                            exit.cell[0], exit.cell[1], exit.name, exit.to_map
                        ),
                    });
                }
            }
        }
        PreflightReport {
            maps,
            ok: problems.is_empty(),
            problems,
        }
    }

    fn unique_map(&self, map_id: i64) -> Result<&GameMap, Option<String>> {
        let rows = self
            .inner
            .data
            .indexes
            .maps
            .get(&map_id)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        if rows.len() == 1 {
            return Ok(&rows[0]);
        }
        Err(map_by_id(&self.inner.data, map_id).reason)
    }

    /// The collision height to use for a script/map layer. A cutscene may set a script layer the
    /// map does not export (map 192 falls from script layer 3 to 2 while only `GroundCollision`
    /// exists); on a single-layer map a script layer 0-3 is that same floor. A larger number is
    /// not a script floor, so it stays a missing collision layer.
    pub fn collision_height_for(&self, map_id: i64, layer: i64) -> Option<i64> {
        let collision = self.inner.collisions.get(&map_id)?.as_ref()?;
        let heights = heights_of(collision);
        if heights.contains_key(&layer) {
            return Some(layer);
        }
        if (0..=3).contains(&layer) && heights.len() == 1 {
            return heights.keys().next().copied();
        }
        None
    }

    fn world_travel(
        &self,
        map: &GameMap,
        cell: CellTuple,
        mode: TravelMode,
    ) -> (bool, Option<String>) {
        let Some(rows) = map
            .world
            .as_ref()
            .and_then(|world| world.modes.get(&mode.to_world_mode()))
        else {
            return (
                false,
                Some(format!(
                    "地图 {} 没有{}的世界地形数据",
                    map.id,
                    mode_name(mode)
                )),
            );
        };
        if !in_rows(rows, cell) {
            return (
                false,
                Some(format!(
                    "地图 {} 格子 ({},{}) 超出世界地形范围",
                    map.id, cell[0], cell[1]
                )),
            );
        }
        let value = value_at(rows, cell);
        match value.as_deref() {
            Some("1") => (true, None),
            Some("0") => (
                false,
                Some(format!(
                    "地图 {} 格子 ({},{}) 不能{}通行",
                    map.id,
                    cell[0],
                    cell[1],
                    mode_name(mode)
                )),
            ),
            other => (
                false,
                Some(format!(
                    "地图 {} 格子 ({},{}) 的{}地形值未知（{}）",
                    map.id,
                    cell[0],
                    cell[1],
                    mode_name(mode),
                    other.unwrap_or("?")
                )),
            ),
        }
    }

    fn empty_objects(map_id: i64, cell: CellTuple, reason: Option<String>) -> CellObjectsQuery {
        CellObjectsQuery {
            map_id,
            cell,
            events: Vec::new(),
            npcs: Vec::new(),
            chests: Vec::new(),
            hidden_items: Vec::new(),
            exits: Vec::new(),
            save_points: Vec::new(),
            restore_points: Vec::new(),
            reason,
        }
    }
}

/// Loads `game`'s offline data (when not already supplied in `options.data`) and wraps it in a
/// [`GameRepository`].
pub async fn load_game_repository(
    game: &str,
    options: LoadGameRepositoryOptions,
    cancellation: Option<&CancellationToken>,
) -> Result<GameRepository, SimRepositoryError> {
    if cancellation.is_some_and(CancellationToken::is_cancelled) {
        return Err(SimRepositoryError::new("假游戏数据仓库装载已取消"));
    }
    let data = match options.data {
        Some(data) => data,
        None => {
            let load_env = options.env.clone().unwrap_or_else(Env::process);
            let load_game = game.to_owned();
            run_cancellable(cancellation, async move {
                tokio::task::spawn_blocking(move || load_game_data(&load_game, &load_env))
                    .await
                    .map_err(|err| SimRepositoryError::new(format!("装载游戏数据任务失败：{err}")))?
                    .map_err(|err| SimRepositoryError::new(err.to_string()))
            })
            .await?
        }
    };
    if data.game != game {
        return Err(SimRepositoryError::new(format!(
            "要装载 {game} 的数据仓库，实际数据属于 {}",
            data.game
        )));
    }
    Ok(GameRepository::new(data, options.env))
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    use ffpr_data::shared::Env;
    use ffpr_data::{
        CellObjects, CellRect, EntityCondition, GameData, GameMap, LocatedExit, MapDoorSwitch,
        MapEvent, MapExit, MapExitKind, MapSolid, MapSolidReference, MapSwitchReference, PointKind,
        ToLayer,
    };
    use serde_json::json;
    use tokio_util::sync::CancellationToken;

    use super::{
        EquipmentKind, ExitLandingOptions, GameRepository, LoadGameRepositoryOptions,
        load_game_repository,
    };
    use crate::sim::state::GameState;
    use crate::sim::testing::{
        FieldStateOptions, fixture_env, fixture_repository, repository_and_data, state_at,
        test_party, with_layer_change, with_wall, without_exit, without_landing,
    };
    use crate::sim::types::{
        EquipmentSlot, Facing, FlagEntry, GameStateInit, PositionState, TravelMode, VehicleKind,
    };

    static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

    struct TempExportRoot {
        path: PathBuf,
    }

    impl TempExportRoot {
        fn new(label: &str) -> Self {
            let id = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir()
                .join(format!("ffpr-sim-repo-{label}-{}-{id}", std::process::id()));
            fs::create_dir_all(&path).expect("create temp export dir");
            Self { path }
        }

        fn env(&self) -> Env {
            let root = self.path.to_string_lossy().into_owned();
            Env::from_pairs([
                ("FFPR_DEPS", root.as_str()),
                ("FFPR_GAME_EXPORT", root.as_str()),
            ])
        }
    }

    impl Drop for TempExportRoot {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    // --- Ported from test/io/sim/repository.test.ts ---

    #[test]
    fn indoor_cells_use_collision_per_layer_and_world_cells_use_walk_terrain() {
        let repository = fixture_repository();

        let chest = repository.can_walk(2, [1, 1], Some(1), None);
        assert!(!chest.walkable);
        assert!(
            chest.reason.as_deref().unwrap_or("").contains("实心物件"),
            "{:?}",
            chest.reason
        );
        assert!(
            !repository.can_walk(2, [1, 1], None, None).walkable,
            "None means the search layer"
        );
        let wall = repository.can_walk(2, [0, 0], Some(1), None);
        assert!(!wall.walkable);
        assert!(
            wall.reason.as_deref().unwrap_or("").contains("是墙"),
            "{:?}",
            wall.reason
        );
        assert!(!repository.can_walk(2, [2, 2], Some(1), None).walkable);

        let missing_layer = repository.can_walk(2, [1, 1], Some(9), None);
        assert!(!missing_layer.walkable);
        assert!(
            missing_layer
                .reason
                .as_deref()
                .unwrap_or("")
                .contains("没有第 9 层"),
            "{:?}",
            missing_layer.reason
        );
        assert_eq!(
            repository.can_walk(2, [1, 3], Some(2), None).walkable,
            repository.can_walk(2, [1, 3], Some(1), None).walkable,
            "a single-collision-layer map treats a script layer as that floor"
        );

        assert!(repository.can_walk(1, [2, 2], None, None).walkable);
        assert!(!repository.can_walk(1, [0, 0], None, None).walkable);
        let missing_map = repository.can_walk(99, [0, 0], None, None);
        assert!(!missing_map.walkable);
        assert!(
            missing_map
                .reason
                .as_deref()
                .unwrap_or("")
                .contains("没有找到地图 99"),
            "{:?}",
            missing_map.reason
        );
    }

    #[test]
    fn world_travel_modes_follow_their_own_terrain_grids() {
        let repository = fixture_repository();

        assert!(!repository.can_travel(1, [0, 0], TravelMode::Walk).passable);
        assert!(repository.can_travel(1, [0, 0], TravelMode::Ship).passable);
        assert!(
            repository
                .can_travel(1, [2, 2], TravelMode::Chocobo)
                .passable
        );
        assert!(!repository.can_travel(1, [2, 2], TravelMode::Ship).passable);
        assert!(
            repository
                .can_travel(1, [0, 0], TravelMode::Airship)
                .passable
        );

        let drake = repository.can_travel(1, [0, 0], TravelMode::Drake);
        assert!(!drake.passable);
        assert!(
            drake
                .reason
                .as_deref()
                .unwrap_or("")
                .contains("没有飞龙的世界地形数据"),
            "{:?}",
            drake.reason
        );

        let indoor_ship = repository.can_travel(2, [1, 1], TravelMode::Ship);
        assert!(!indoor_ship.passable);
        assert!(
            indoor_ship
                .reason
                .as_deref()
                .unwrap_or("")
                .contains("不是世界地图"),
            "{:?}",
            indoor_ship.reason
        );
    }

    #[test]
    fn exit_landing_comes_from_world_points_and_from_target_point_in_tables() {
        let repository = fixture_repository();

        let world = repository.exit_landing(2, [1, 3], ExitLandingOptions::default(), None);
        assert_eq!(world.reason, None);
        assert_eq!(world.landing.map(|landing| landing.cell), Some([2, 2]));
        assert_eq!(world.exit.as_ref().map(|exit| exit.to_map), Some(1));

        let town = repository.exit_landing(2, [3, 1], ExitLandingOptions::default(), None);
        assert_eq!(town.reason, None);
        let landing = town.landing.expect("town landing");
        assert_eq!(landing.cell, [2, 2]);
        assert_eq!(landing.layer, Some(1));

        let missing = repository.exit_landing(4, [0, 0], ExitLandingOptions::default(), None);
        assert_eq!(missing.landing, None);
        assert!(
            missing
                .reason
                .as_deref()
                .unwrap_or("")
                .contains("没有落点数据"),
            "{:?}",
            missing.reason
        );

        assert_eq!(
            repository.world_point(1, 1000).cell.map(|cell| cell[0]),
            Some(2)
        );
        assert!(
            repository
                .world_point(1, 999)
                .reason
                .as_deref()
                .unwrap_or("")
                .contains("没有世界落点 999")
        );
    }

    #[test]
    fn cell_objects_list_events_chests_npcs_exits_save_and_restore_points() {
        let repository = fixture_repository();

        let chest = repository.objects_on(2, [1, 1], None);
        assert_eq!(chest.reason, None);
        assert_eq!(chest.chests.first().and_then(|row| row.flag_id), Some(11));
        assert_eq!(
            chest.hidden_items.first().and_then(|row| row.flag_id),
            Some(12)
        );

        assert_eq!(
            repository
                .objects_on(2, [2, 3], None)
                .events
                .first()
                .and_then(|row| row.entity_id),
            Some(7)
        );
        assert_eq!(
            repository
                .objects_on(2, [3, 1], None)
                .npcs
                .first()
                .map(|row| row.name.as_str()),
            Some("测试 NPC")
        );
        assert_eq!(
            repository
                .objects_on(2, [3, 3], None)
                .save_points
                .first()
                .map(|row| row.kind),
            Some(PointKind::Save)
        );
        assert_eq!(
            repository
                .objects_on(2, [1, 3], None)
                .restore_points
                .first()
                .map(|row| row.kind),
            Some(PointKind::Restore)
        );
        assert_eq!(
            repository
                .objects_on(2, [1, 3], None)
                .exits
                .first()
                .map(|row| row.to_map),
            Some(1)
        );

        let empty = repository.objects_on(2, [0, 0], None);
        assert!(empty.events.is_empty());
        assert!(empty.chests.is_empty());
        assert!(
            empty.reason.as_deref().unwrap_or("").contains("没有找到"),
            "{:?}",
            empty.reason
        );
    }

    #[test]
    fn preflight_accepts_complete_maps_and_reports_missing_maps_collision_and_landings() {
        let repository = fixture_repository();

        let good = repository.preflight(&[2, 3]);
        assert!(good.ok, "{:?}", good.problems);
        assert_eq!(good.maps, vec![2, 3]);

        let report = repository.preflight(&[1, 2, 3, 4, 99]);
        assert!(!report.ok);
        let kinds: Vec<String> = report
            .problems
            .iter()
            .map(|problem| format!("{}:{}", problem.kind.as_str(), problem.map_id))
            .collect();
        assert!(kinds.contains(&"missing-map:99".to_owned()), "{kinds:?}");
        assert!(
            kinds.contains(&"missing-collision:4".to_owned()),
            "{kinds:?}"
        );
        assert!(
            kinds.contains(&"missing-exit-target:4".to_owned()),
            "{kinds:?}"
        );
        assert!(
            kinds.contains(&"missing-exit-landing:4".to_owned()),
            "{kinds:?}"
        );
    }

    // --- Ported from test/io/sim/conditional-exit.test.ts ---

    fn add_conditional_event_exit(data: &GameData) -> GameData {
        let cell = [1, 3];
        let source_map = data
            .maps
            .iter()
            .find(|map| map.id == 2)
            .expect("fixture map 2");
        let source_event = source_map.events.first().expect("fixture event");
        let source_exit = source_map
            .exits
            .iter()
            .find(|exit| exit.kind == MapExitKind::Goto)
            .expect("fixture goto exit");

        let mut event = source_event.clone();
        event.name = "测试条件事件出口".to_owned();
        event.cell = Some(cell);
        event.rect = Some(CellRect {
            x1: 1,
            y1: 3,
            x2: 1,
            y2: 3,
        });
        event.entity_id = Some(999);
        event.condition = Some(vec![EntityCondition {
            flag: "ScenarioFlag1".to_owned(),
            index: 99,
            value: 1,
        }]);

        let mut exit_inner = source_exit.clone();
        exit_inner.name = "测试事件出口".to_owned();
        exit_inner.cell = cell;
        exit_inner.kind = MapExitKind::Event;
        let event_exit = LocatedExit {
            map_id: 2,
            exit: exit_inner.clone(),
        };

        let mut modified = data.clone();
        let maps: Vec<GameMap> = modified
            .maps
            .iter()
            .cloned()
            .map(|mut map| {
                if map.id == 2 {
                    map.file.events.push(event.clone());
                    map.file.exits.push(exit_inner.clone());
                }
                map
            })
            .collect();
        let key = "2:1,3".to_owned();
        modified
            .indexes
            .exits
            .entry(key.clone())
            .or_default()
            .push(event_exit.clone());
        let old_objects = modified
            .indexes
            .objects
            .get(&key)
            .cloned()
            .expect("objects on 2:1,3");
        let mut changed_objects: CellObjects = old_objects;
        changed_objects.events.push(MapEvent {
            map_id: 2,
            event: event.clone(),
        });
        changed_objects.exits.push(event_exit.clone());
        modified.indexes.objects.insert(key, changed_objects);
        modified.events.push(MapEvent { map_id: 2, event });
        modified.exits.push(event_exit);
        modified.maps = maps.clone();
        for (map_id, rows) in &mut modified.indexes.maps {
            if let Some(updated) = maps.iter().find(|map| map.id == *map_id) {
                for row in rows.iter_mut() {
                    *row = updated.clone();
                }
            }
        }
        modified
    }

    #[test]
    fn a_conditional_event_exit_wins_when_active_and_the_ordinary_exit_wins_otherwise() {
        let (_, data) = repository_and_data();
        let with_both = add_conditional_event_exit(&data);
        let mut init = GameStateInit::new(PositionState {
            map_id: 2,
            cell: [1, 3],
            layer: Some(1),
            facing: Facing::Down,
        });
        init.flags = Some(vec![FlagEntry {
            kind: "ScenarioFlag1".to_owned(),
            index: 99,
            value: 1,
        }]);
        let state = GameState::new(init).expect("state");

        let repository = GameRepository::new(with_both, None);
        assert_eq!(
            repository
                .exit_landing(2, [1, 3], ExitLandingOptions::default(), Some(&state))
                .exit
                .map(|exit| exit.kind),
            Some(MapExitKind::Event)
        );
        state.set_flag("ScenarioFlag1", 99, 0);
        assert_eq!(
            repository
                .exit_landing(2, [1, 3], ExitLandingOptions::default(), Some(&state))
                .exit
                .map(|exit| exit.kind),
            Some(MapExitKind::World)
        );
    }

    // --- Additional prepare / master tables / loader tests ---

    #[tokio::test]
    async fn prepare_loads_master_names_equipment_rules_and_timer_scripts_once() {
        let (_, data) = repository_and_data();
        let temp = TempExportRoot::new("prepare");
        let export_dir = temp.path.join("ff1").join("export");
        let master = export_dir.join("Data").join("Master");
        let message = export_dir.join("Data").join("Message");
        let script_dir = export_dir.join("Res").join("Map").join("Map_1");
        fs::create_dir_all(&master).expect("mkdir master");
        fs::create_dir_all(&message).expect("mkdir message");
        fs::create_dir_all(&script_dir).expect("mkdir scripts");

        fs::write(
            export_dir.join("manifest.json"),
            serde_json::to_string_pretty(&json!({
                "tool": "ffpr-export",
                "toolVersion": "0.0.0-test",
                "command": "export",
                "status": "completed",
                "game": { "id": "ff1" },
                "steamBuildId": "test-build-1",
                "failures": []
            }))
            .expect("manifest json"),
        )
        .expect("write manifest");
        fs::write(
            message.join("system_zhc.txt"),
            "MSG_COND_1\t中毒\nMSG_YES\t是\n",
        )
        .expect("write messages");
        fs::write(
            master.join("condition.csv"),
            "id,mes_id_name\n1,MSG_COND_1\n2,沉默\n3,None\n",
        )
        .expect("write condition.csv");
        fs::write(
            master.join("transportation.csv"),
            "id,message_id,encounter_flag\n10,MSG_SYSTEM_393,1\n11,MSG_SYSTEM_390,0\n",
        )
        .expect("write transportation.csv");
        fs::write(
            master.join("foot_information.csv"),
            "id,subtract_steps\n1,5\n2,5\n",
        )
        .expect("write foot_information.csv");
        fs::write(
            master.join("weapon.csv"),
            "id,equip_job_group_id,parts_group_id,attack\n1,1,1,5\n",
        )
        .expect("write weapon.csv");
        fs::write(
            master.join("armor.csv"),
            "id,equip_job_group_id,parts_group_id,defense\n",
        )
        .expect("write armor.csv");
        fs::write(master.join("job.csv"), "id,mes_id_name\n1,自由人\n").expect("write job.csv");
        fs::write(master.join("job_group.csv"), "id,job1_accept\n1,1\n")
            .expect("write job_group.csv");
        fs::write(
            master.join("parts_group.csv"),
            "id,equip1_possible,equip2_possible,equip3_possible,equip4_possible,equip5_possible\n1,1,0,0,0,0\n",
        )
        .expect("write parts_group.csv");
        fs::write(
            script_dir.join("sc_timer_test.json"),
            serde_json::to_string(&json!({
                "Name": "sc_timer_test",
                "Segments": [{ "Label": "Main", "EntryPoint": 0, "Count": 2 }],
                "Mnemonics": [
                    {
                        "label": "Main",
                        "mnemonic": "SetFlag",
                        "type": 1,
                        "operands": { "iValues": [1, 7], "rValues": [], "sValues": ["ScenarioFlag1"] }
                    },
                    {
                        "label": "",
                        "mnemonic": "Exit",
                        "type": 1,
                        "operands": { "iValues": [], "rValues": [], "sValues": [] }
                    }
                ]
            }))
            .expect("script json"),
        )
        .expect("write timer script");

        let repository = GameRepository::new(data, Some(temp.env()));
        assert!(
            repository
                .equipment_definition(20)
                .expect_err("unprepared")
                .to_string()
                .contains("先完成 repository.prepare")
        );

        let cloned = repository.clone();
        repository.prepare(None).await.expect("prepare");
        cloned.prepare(None).await.expect("second prepare");

        assert_eq!(cloned.message_text("MSG_YES"), Some("是"));
        assert_eq!(cloned.condition_name(1), Some("中毒"));
        assert_eq!(cloned.condition_name(2), Some("沉默"));
        assert_eq!(cloned.condition_name(3), None);
        assert_eq!(cloned.vehicle_kind(10), Some(VehicleKind::Ship));
        assert_eq!(cloned.vehicle_kind(11), Some(VehicleKind::Chocobo));
        assert_eq!(cloned.vehicle_encounter(10), Some(true));
        assert_eq!(cloned.vehicle_encounter(11), Some(false));
        assert_eq!(cloned.encounter_step_units(), Some(5));

        let weapon = cloned.equipment_definition(20).expect("weapon 20");
        assert_eq!(weapon.kind, EquipmentKind::Weapon);
        assert_eq!(weapon.slots, vec![EquipmentSlot::Weapon]);
        assert_eq!(weapon.power, 5);
        assert!(
            cloned
                .can_equip(&test_party()[0], &weapon)
                .expect("can_equip")
        );

        let timer = cloned
            .timer_effects("SC_TIMER_TEST")
            .expect("timer_effects");
        assert_eq!(timer.reason, None);
        assert_eq!(timer.effects.len(), 1);
        assert_eq!(timer.effects[0].script_name, "sc_timer_test");
    }

    #[tokio::test]
    async fn load_game_repository_checks_game_id_and_loads_from_fixture_env() {
        let repository = load_game_repository(
            "ff1",
            LoadGameRepositoryOptions {
                data: None,
                env: Some(fixture_env()),
            },
            None,
        )
        .await
        .expect("load ff1 repository");
        assert_eq!(repository.game(), "ff1");
        assert!(repository.map(2).is_some());

        let mismatch = load_game_repository(
            "ff5",
            LoadGameRepositoryOptions {
                data: Some(repository.game_data_arc()),
                env: Some(fixture_env()),
            },
            None,
        )
        .await
        .expect_err("wrong game id");
        assert!(
            mismatch
                .to_string()
                .contains("要装载 ff5 的数据仓库，实际数据属于 ff1"),
            "{mismatch}"
        );
    }

    #[test]
    fn field_helpers_and_repository_rules_cover_walls_layers_exits_and_characters() {
        let (repository, data) = repository_and_data();

        // Single GroundCollision map maps script layer 0 onto floor 1.
        assert_eq!(repository.collision_height_for(5, 0), Some(1));
        assert_eq!(repository.collision_height_for(5, 9), None);

        // `with_wall` turns an open floor cell into a wall.
        assert!(repository.can_walk(5, [3, 1], Some(1), None).walkable);
        let walled = GameRepository::new(with_wall(&data, 5, [3, 1]), None);
        let wall_check = walled.can_walk(5, [3, 1], Some(1), None);
        assert!(!wall_check.walkable);
        assert!(wall_check.reason.as_deref().unwrap_or("").contains("是墙"));

        // `with_layer_change` blocks ground floor, opens bottom floor, and records ToLayer.
        let layered = GameRepository::new(with_layer_change(&data, 5, [3, 1], 0), None);
        assert!(!layered.can_walk(5, [3, 1], Some(1), None).walkable);
        assert!(layered.can_walk(5, [3, 1], Some(0), None).walkable);
        assert_eq!(
            layered.to_layers_on(5, [3, 1]),
            vec![ToLayer {
                cell: [3, 1],
                layer: Some(0),
            }]
        );

        // `without_exit` removes an exit; `without_landing` clears target PointIn rows.
        assert_eq!(
            repository
                .exit_landing(5, [5, 1], ExitLandingOptions::default(), None)
                .landing
                .map(|landing| landing.cell),
            Some([2, 2])
        );
        let cut = GameRepository::new(without_exit(&data, 5, [5, 1]), None);
        assert!(
            cut.exit_landing(5, [5, 1], ExitLandingOptions::default(), None)
                .exit
                .is_none()
        );
        let no_landing = GameRepository::new(without_landing(&data, 3), None);
        let missing = no_landing.exit_landing(5, [5, 1], ExitLandingOptions::default(), None);
        assert!(missing.exit.is_some());
        assert!(missing.landing.is_none());
        assert!(
            missing
                .reason
                .as_deref()
                .unwrap_or("")
                .contains("没有落点数据")
        );

        // Character lookup and initial party member generation.
        let hero = repository.character_named("测试勇者").expect("hero by zhc");
        assert_eq!(hero.id, 1);
        let joined = repository.initial_party_member(1).expect("initial member");
        assert_eq!(joined.character_id, Some(1));
        assert_eq!(joined.name, "测试勇者");
        assert_eq!(joined.job, "自由人");
        assert_eq!(joined.hp, 20);
        assert_eq!(joined.max_hp, 20);
        assert_eq!(joined.mp, 3);
        assert_eq!(joined.max_mp, 3);
        assert_eq!(joined.experience, Some(0));

        // `state_at` default options.
        let state = state_at(5, [1, 1], FieldStateOptions::default());
        assert_eq!(state.snapshot().position.layer, Some(1));
        assert_eq!(state.snapshot().position.facing, Facing::Right);
        assert_eq!(state.snapshot().money, 100);
    }

    #[test]
    fn dynamic_doors_conditional_solids_puppet_npcs_and_canal_lanes_match_ts() {
        let (_, data) = repository_and_data();
        let mut modified = (*data).clone();

        // Add a known switch-opened door on map 5 (2, 1), a conditional solid event on (3, 1),
        // and a ship-only exit so map 5 also exposes a canal water lane.
        for map in &mut modified.maps {
            if map.id != 5 {
                continue;
            }
            map.file.doors = Some(vec![MapDoorSwitch {
                door: MapSolidReference {
                    entity_id: Some(501),
                    cell: [2, 1],
                    name: "铁门".to_owned(),
                },
                switch: Some(MapSwitchReference {
                    entity_id: 502,
                    file: "entity_default.json".to_owned(),
                    cell: [1, 1],
                    name: "开关".to_owned(),
                }),
                script_id: 90,
                script_name: "sc_door".to_owned(),
                is_self: false,
            }]);
            map.file.solids = Some(vec![MapSolid {
                entity_id: Some(501),
                cell: [2, 1],
                name: "铁门".to_owned(),
                object_type: Some(5),
                script_id: None,
                file: "entity_default.json".to_owned(),
                layer: None,
                condition: None,
                accept_action_direction: None,
            }]);
            map.file.events.push(ffpr_data::EventTrigger {
                file: "ev_boss.json".to_owned(),
                name: "挡路首领".to_owned(),
                cell: Some([3, 1]),
                rect: None,
                script_id: Some(91),
                object_type: Some(2),
                entity_id: Some(503),
                solid: Some(Some(true)),
                encounter_group_id: None,
                monster_ids: None,
                layer: None,
                condition: Some(vec![EntityCondition {
                    flag: "ScenarioFlag1".to_owned(),
                    index: 7,
                    value: 0,
                }]),
                inline: false,
                allowed_transport: None,
                requires_vehicle: None,
                accept_action_direction: None,
            });
            map.file.exits.push(MapExit {
                cell: [4, 1],
                name: "水路出口".to_owned(),
                to_map: 1,
                to_point: Some(1000),
                kind: MapExitKind::World,
                layer: None,
                condition: None,
                allowed_transport: None,
                requires_vehicle: Some(ffpr_data::VehicleKind::Ship),
                vehicle_after_exit: None,
                vehicle_source: None,
            });
        }
        let updated_map5 = modified
            .maps
            .iter()
            .find(|map| map.id == 5)
            .cloned()
            .expect("map 5");
        modified.indexes.maps.insert(5, vec![updated_map5]);

        let repository = GameRepository::new(modified, None);
        let state = state_at(5, [1, 1], FieldStateOptions::default());

        // Door blocks until hidden via entity_state active=false.
        let door_blocked = repository.can_walk(5, [2, 1], Some(1), Some(&state));
        assert!(!door_blocked.walkable);
        assert!(
            door_blocked
                .reason
                .as_deref()
                .unwrap_or("")
                .contains("铁门")
        );
        state.set_entity_position(5, 501, [2, 1]);
        state.set_entity_active(5, 501, false).expect("hide door");
        assert!(
            repository
                .can_walk(5, [2, 1], Some(1), Some(&state))
                .walkable
        );

        // Conditional solid: unknown without state, blocked while flag==0, open once flag==1.
        let cond_unknown = repository.can_walk(5, [3, 1], Some(1), None);
        assert!(!cond_unknown.walkable);
        assert!(
            cond_unknown
                .reason
                .as_deref()
                .unwrap_or("")
                .contains("条件未知")
        );
        let cond_blocked = repository.can_walk(5, [3, 1], Some(1), Some(&state));
        assert!(!cond_blocked.walkable);
        assert!(
            cond_blocked
                .reason
                .as_deref()
                .unwrap_or("")
                .contains("条件成立的实心事件挡住")
        );
        state.set_flag("ScenarioFlag1", 7, 1);
        assert!(
            repository
                .can_walk(5, [3, 1], Some(1), Some(&state))
                .walkable
        );

        // Non-world canal ship lane: collision "0" is water, "1" is land.
        assert!(repository.can_travel(5, [4, 1], TravelMode::Ship).passable);
        assert!(!repository.can_travel(5, [0, 0], TravelMode::Ship).passable);
        assert!(
            repository
                .can_travel(5, [4, 1], TravelMode::Chocobo)
                .passable
        );
    }

    #[tokio::test]
    async fn prepare_respects_cancellation_and_caches_failure() {
        let (_, data) = repository_and_data();
        let repository = GameRepository::new(data, Some(fixture_env()));
        let cancel = CancellationToken::new();
        cancel.cancel();

        let err = repository
            .prepare(Some(&cancel))
            .await
            .expect_err("cancelled prepare");
        assert!(err.to_string().contains("已取消"), "{err}");
        let cached = repository
            .prepare(None)
            .await
            .expect_err("cached failure matches TS preparePromise");
        assert_eq!(cached, err);
    }
}
