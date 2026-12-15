//! Field operations of the offline fake game (`docs/migration-plan.md` §2 principle 1, §4 and
//! §6 M4; `docs/rust-plan.md` §2 R2).
//!
//! Corresponds to TypeScript `src/io/sim/field.ts`: position, collision, entities, terrain
//! windows, cell-by-cell walking, exits, keys and wait. Every walk asks the repository first; a
//! wall stops the walk, an exit changes the map through the repository's landing, and an unknown
//! landing stops instead of guessing.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Arc;

use ffpr_data::shared::format_js_number;
use ffpr_data::{
    ActionSide, CellTuple, EntityCondition, ExitLanding, FlagGraph, GameMap, MapExitKind,
    WorldMapData, action_direction_allows, action_side_of_facing, collision_snapshot_from_map,
    map_layer_at, npc_door_openers_for_map,
};
use serde_json::{Map, Value, json};
use thiserror::Error;

use crate::types::{Fields, Reply};

use super::jumps::{SimJumpError, apply_jump, confirm_jump, step_jump};
use super::repository::GameRepository;
use super::state::{GameState, SimStateError, is_js_whitespace};
use super::types::{Facing, GameScene, GameStateSnapshot, TravelMode, VehicleKind};
use super::vehicles::{
    SimVehicleError, board_on_step, move_riding_vehicle, same_cell, toggle_vehicle, travel_mode,
};

/// Errors returned by field operations.
///
/// Chinese error messages match `src/io/sim/field.ts` and the state/vehicle/jump modules it calls.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("{0}")]
pub struct SimFieldError(pub String);

impl SimFieldError {
    fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

impl From<SimStateError> for SimFieldError {
    fn from(error: SimStateError) -> Self {
        Self(error.0)
    }
}

impl From<SimJumpError> for SimFieldError {
    fn from(error: SimJumpError) -> Self {
        Self(error.0)
    }
}

impl From<SimVehicleError> for SimFieldError {
    fn from(error: SimVehicleError) -> Self {
        Self(error.0)
    }
}

/// Called after every cell actually entered; `Ok(true)` means a normal battle just started.
pub type AfterStepCallback = Arc<dyn Fn() -> Result<bool, String> + Send + Sync>;
/// Checks a story event on the cell just entered.
pub type StepCallback = Arc<dyn Fn(i64, CellTuple) -> Result<Option<String>, String> + Send + Sync>;
/// Tries the script of a kind=event exit before using its exported landing.
pub type EventExitCallback =
    Arc<dyn Fn(i64, CellTuple) -> Result<Option<String>, String> + Send + Sync>;
/// Checks an auto event after an exit changed the map.
pub type MapEnterCallback =
    Arc<dyn Fn(i64, CellTuple) -> Result<Option<String>, String> + Send + Sync>;
/// Confirm pressed while free; `true` means a story interaction handled it.
pub type ConfirmCallback = Arc<dyn Fn() -> Result<bool, String> + Send + Sync>;
/// A direction key while a choice is open moves the choice cursor, not the party.
pub type ChoiceDirectionCallback = Arc<dyn Fn(&str) -> Result<(), String> + Send + Sync>;
/// Timers the fake clock expired while walking or jumping.
pub type ClockExpiredCallback = Arc<dyn Fn(&[String]) -> Result<(), String> + Send + Sync>;

/// Options for walking, jumping and field keys, mirroring `FieldOptions` in `field.ts`.
#[derive(Default)]
pub struct FieldOptions {
    /// Fake-clock milliseconds one walked cell takes (old live walks averaged about 200).
    pub milliseconds_per_cell: i64,
    pub after_step: Option<AfterStepCallback>,
    pub on_step: Option<StepCallback>,
    pub on_event_exit: Option<EventExitCallback>,
    pub on_map_enter: Option<MapEnterCallback>,
    pub on_confirm: Option<ConfirmCallback>,
    pub on_choice_direction: Option<ChoiceDirectionCallback>,
    pub on_clock_expired: Option<ClockExpiredCallback>,
    /// Flag graph used to block a jump whose script condition is false or unknown.
    pub graph: Option<FlagGraph>,
}

const DEFAULT_KEY_HOLD_MS: f64 = 70.0;
const TURN_ONLY_MAX_MS: f64 = 60.0;
const STEP_MIN_HOLD_MS: f64 = 90.0;

/// Relay cells are checked around a shopkeeper or door-opening NPC in this direction order.
const RELAY_DIRECTIONS: [(i64, i64, ActionSide); 4] = [
    (0, -1, ActionSide::Down),
    (0, 1, ActionSide::Up),
    (-1, 0, ActionSide::Right),
    (1, 0, ActionSide::Left),
];

fn make_object<const N: usize>(entries: [(&str, Value); N]) -> Map<String, Value> {
    let mut map = Map::with_capacity(N);
    for (key, value) in entries {
        map.insert(key.to_owned(), value);
    }
    map
}

fn cell_value(cell: CellTuple) -> Value {
    json!([cell[0], cell[1]])
}

fn opt_i64(value: Option<i64>) -> Value {
    value.map_or(Value::Null, |value| json!(value))
}

fn opt_string(value: Option<&str>) -> Value {
    value.map_or(Value::Null, |value| json!(value))
}

fn js_number_value(value: f64) -> Value {
    serde_json::from_str(&format_js_number(value)).unwrap_or(Value::Null)
}

fn json_integer(value: &Value) -> Option<i64> {
    let number = value.as_number()?;
    if let Some(integer) = number.as_i64() {
        return Some(integer);
    }
    let float = number.as_f64()?;
    if float.is_finite()
        && float.fract() == 0.0
        && float >= i64::MIN as f64
        && float <= i64::MAX as f64
    {
        Some(float as i64)
    } else {
        None
    }
}

/// ECMAScript `Number(text)` for the numeric strings the fake game parses.
fn parse_js_number(text: &str) -> f64 {
    let trimmed = text.trim_matches(is_js_whitespace);
    if trimmed.is_empty() {
        return 0.0;
    }
    match trimmed {
        "Infinity" | "+Infinity" => return f64::INFINITY,
        "-Infinity" => return f64::NEG_INFINITY,
        _ => {}
    }
    if let Some(rest) = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
    {
        return u128::from_str_radix(rest, 16)
            .map(|value| value as f64)
            .unwrap_or(f64::NAN);
    }
    if let Some(rest) = trimmed
        .strip_prefix("0b")
        .or_else(|| trimmed.strip_prefix("0B"))
    {
        return u128::from_str_radix(rest, 2)
            .map(|value| value as f64)
            .unwrap_or(f64::NAN);
    }
    if let Some(rest) = trimmed
        .strip_prefix("0o")
        .or_else(|| trimmed.strip_prefix("0O"))
    {
        return u128::from_str_radix(rest, 8)
            .map(|value| value as f64)
            .unwrap_or(f64::NAN);
    }
    // Reject Rust-only spellings such as "inf", "infinity", and "nan" that ECMAScript rejects.
    let mut chars = trimmed.chars().peekable();
    if matches!(chars.peek(), Some('+') | Some('-')) {
        chars.next();
    }
    let mut seen_digit = false;
    let mut seen_dot = false;
    let mut seen_exp = false;
    for ch in chars {
        match ch {
            '0'..='9' => seen_digit = true,
            '.' if !seen_dot && !seen_exp => seen_dot = true,
            'e' | 'E' if !seen_exp && seen_digit => {
                seen_exp = true;
                seen_digit = false;
            }
            '+' | '-' if seen_exp && !seen_digit => {}
            _ => return f64::NAN,
        }
    }
    if !seen_digit {
        return f64::NAN;
    }
    trimmed.parse::<f64>().unwrap_or(f64::NAN)
}

fn call_after_step(options: &FieldOptions) -> Result<bool, SimFieldError> {
    match &options.after_step {
        Some(callback) => callback().map_err(SimFieldError::new),
        None => Ok(false),
    }
}

fn call_on_step(
    options: &FieldOptions,
    map_id: i64,
    cell: CellTuple,
) -> Result<Option<String>, SimFieldError> {
    match &options.on_step {
        Some(callback) => callback(map_id, cell).map_err(SimFieldError::new),
        None => Ok(None),
    }
}

fn call_on_event_exit(
    options: &FieldOptions,
    map_id: i64,
    cell: CellTuple,
) -> Result<Option<String>, SimFieldError> {
    match &options.on_event_exit {
        Some(callback) => callback(map_id, cell).map_err(SimFieldError::new),
        None => Ok(None),
    }
}

fn call_on_map_enter(
    options: &FieldOptions,
    map_id: i64,
    cell: CellTuple,
) -> Result<Option<String>, SimFieldError> {
    match &options.on_map_enter {
        Some(callback) => callback(map_id, cell).map_err(SimFieldError::new),
        None => Ok(None),
    }
}

fn call_on_confirm(options: &FieldOptions) -> Result<bool, SimFieldError> {
    match &options.on_confirm {
        Some(callback) => callback().map_err(SimFieldError::new),
        None => Ok(false),
    }
}

fn call_on_choice_direction(options: &FieldOptions, key: &str) -> Result<(), SimFieldError> {
    match &options.on_choice_direction {
        Some(callback) => callback(key).map_err(SimFieldError::new),
        None => Ok(()),
    }
}

fn call_on_clock_expired(options: &FieldOptions, scripts: &[String]) -> Result<(), SimFieldError> {
    match &options.on_clock_expired {
        Some(callback) => callback(scripts).map_err(SimFieldError::new),
        None => Ok(()),
    }
}

fn apply_jump_field(
    state: &GameState,
    repository: &GameRepository,
    jump: &ffpr_data::MapJump,
    milliseconds: i64,
    options: &FieldOptions,
) -> Result<(), SimFieldError> {
    let callback = options.on_clock_expired.as_ref();
    let mut forward = |scripts: &[String]| -> Result<(), String> {
        match callback {
            Some(callback) => callback(scripts),
            None => Ok(()),
        }
    };
    apply_jump(state, repository, jump, milliseconds, Some(&mut forward))?;
    Ok(())
}

/// Story dispatch says "event"/"dialog"; the bridge's walk reply says `state:Event`. Mapping here
/// keeps `skills/move` from calling a genuine cutscene stop an unreadable reply.
fn bridge_walk_reason(reason: &str) -> String {
    match reason {
        "event" | "dialog" => "state:Event".to_owned(),
        "battle" => "battle".to_owned(),
        "map_changed" => "map_changed".to_owned(),
        other => other.to_owned(),
    }
}

pub fn position_reply(state: &GameState, repository: &GameRepository) -> Reply {
    make_object([
        ("ok", json!(true)),
        (
            "pos",
            Value::Object(position_body(&state.snapshot(), repository)),
        ),
    ])
}

pub fn position_body(snapshot: &GameStateSnapshot, repository: &GameRepository) -> Reply {
    let map = repository.map(snapshot.position.map_id);
    let scene = snapshot.scene;
    make_object([
        ("map", json!(snapshot.position.map_id)),
        ("area", opt_i64(map.and_then(|map| map.area_id))),
        ("areaType", area_type_value(map)),
        (
            "areaText",
            opt_string(map.and_then(|map| map.area_name.as_deref())),
        ),
        ("state", json!(scene_state(scene))),
        ("cell", cell_value(snapshot.position.cell)),
        ("dir", json!(snapshot.position.facing.as_str())),
        ("moving", json!(false)),
        (
            "dialog",
            json!(matches!(scene, GameScene::Dialog | GameScene::Choice)),
        ),
        ("battle", json!(scene == GameScene::Battle)),
        ("saves", json!(snapshot.saves)),
        ("timer", timer_body(snapshot)),
    ])
}

/// The nearest running fake-clock timer, shaped like the bridge's countdown.
fn timer_body(snapshot: &GameStateSnapshot) -> Value {
    let mut nearest = None;
    for timer in &snapshot.timers {
        if nearest.is_none_or(|current: &crate::sim::types::TimerEntry| {
            timer.remaining_ms < current.remaining_ms
        }) {
            nearest = Some(timer);
        }
    }
    let Some(nearest) = nearest else {
        return Value::Null;
    };
    Value::Object(make_object([
        ("active", json!(true)),
        (
            "seconds",
            js_number_value((nearest.remaining_ms as f64 / 1000.0).max(0.0)),
        ),
        ("paused", json!(false)),
    ]))
}

/// Event objects whose entity conditions are false are not active: 1→30's ship route crosses the
/// sea event at (160,105), whose [12]=1 condition is not met yet. The real bridge reports inactive
/// GotoMap objects, and the world path planner must not treat them as entrances that cut the route.
fn entity_condition_active(state: &GameState, conditions: Option<&Vec<EntityCondition>>) -> bool {
    let Some(conditions) = conditions else {
        return true;
    };
    conditions.iter().all(|condition| {
        state
            .flag_value(&condition.flag, condition.index)
            .unwrap_or(0)
            == condition.value
    })
}

pub fn collision_reply(state: &GameState, repository: &GameRepository) -> Reply {
    let snapshot = state.snapshot();
    let map = repository.map(snapshot.position.map_id);
    let collision = map.and_then(|map| collision_snapshot_from_map(&map.file));
    let script_layer = snapshot.position.layer;
    // The bridge reports the route searcher's layer. On a single-collision-layer map that is the
    // one layer (GroundCollision = 1), even while a script still calls the party layer 0/2/3
    // (11-24, map 193: the live bridge said 1 while the fake game said 0).
    let search_layer = match script_layer {
        None => collision
            .as_ref()
            .and_then(|collision| collision.search_layer)
            .map(i64::from),
        Some(layer) => Some(
            repository
                .collision_height_for(snapshot.position.map_id, layer)
                .unwrap_or(layer),
        ),
    };
    let layers = match &collision {
        Some(collision) => collision
            .layers
            .iter()
            .map(|layer| {
                Value::Object(make_object([
                    ("name", json!(layer.name)),
                    ("rows", json!(layer.rows)),
                ]))
            })
            .collect::<Vec<_>>(),
        None => Vec::new(),
    };
    make_object([
        ("ok", json!(true)),
        (
            "collision",
            Value::Object(make_object([
                ("name", opt_string(map.map(|map| map.name.as_str()))),
                ("searchLayer", opt_i64(search_layer)),
                ("playerCell", cell_value(snapshot.position.cell)),
                ("layers", Value::Array(layers)),
            ])),
        ),
    ])
}

pub fn entities_reply(state: &GameState, repository: &GameRepository) -> Reply {
    let snapshot = state.snapshot();
    let map = repository.map(snapshot.position.map_id);
    let entities = match map {
        Some(map) => map_entities(state, map, repository),
        None => Vec::new(),
    };
    make_object([
        ("ok", json!(true)),
        (
            "entities",
            Value::Object(make_object([
                ("total", json!(entities.len())),
                ("entities", Value::Array(entities)),
            ])),
        ),
    ])
}

fn base_entity(map: &GameMap, kind: &str, name: &str, cell: CellTuple) -> Map<String, Value> {
    let my_layer = map_layer_at(&map.file, cell).map(|height| i64::from(height) + 9);
    make_object([
        ("kind", json!(kind)),
        ("class", json!(format!("{kind}Property"))),
        ("name", json!(name)),
        ("cell", cell_value(cell)),
        ("active", json!(true)),
        ("myLayer", opt_i64(my_layer)),
    ])
}

fn map_entities(state: &GameState, map: &GameMap, repository: &GameRepository) -> Vec<Value> {
    let mut entities: Vec<Value> = Vec::new();
    let mut listed: HashSet<i64> = HashSet::new();
    for event in &map.events {
        let Some(base_cell) = event.cell else {
            continue;
        };
        let runtime = event
            .entity_id
            .and_then(|entity_id| state.entity_state(map.id, entity_id));
        if runtime.is_some_and(|runtime| !runtime.active) {
            continue;
        }
        if let Some(entity_id) = event.entity_id {
            listed.insert(entity_id);
        }
        let cell = runtime.map_or(base_cell, |runtime| runtime.cell);
        let mut entity = base_entity(map, "Event", &event.name, cell);
        entity.insert(
            "active".to_owned(),
            json!(entity_condition_active(state, event.condition.as_ref())),
        );
        entity.insert("id".to_owned(), opt_i64(event.entity_id));
        entity.insert("script".to_owned(), opt_i64(event.script_id));
        entities.push(Value::Object(entity));
    }
    for npc in &map.npcs {
        let runtime = npc
            .entity_id
            .and_then(|entity_id| state.entity_state(map.id, entity_id));
        if runtime.is_some_and(|runtime| !runtime.active) {
            continue;
        }
        if let Some(entity_id) = npc.entity_id {
            listed.insert(entity_id);
        }
        let cell = runtime
            .map(|runtime| runtime.cell)
            .or(npc.spawn_cell)
            .unwrap_or(npc.cell);
        let mut entity = base_entity(map, "Npc", &npc.name, cell);
        entity.insert("id".to_owned(), opt_i64(npc.entity_id));
        entity.insert("script".to_owned(), opt_i64(npc.script_id));
        entities.push(Value::Object(entity));
    }
    for solid in map.solids.iter().flatten() {
        let runtime = solid
            .entity_id
            .and_then(|entity_id| state.entity_state(map.id, entity_id));
        if runtime.is_some_and(|runtime| !runtime.active) {
            continue;
        }
        if let Some(entity_id) = solid.entity_id {
            if listed.contains(&entity_id) {
                continue;
            }
            listed.insert(entity_id);
        }
        let cell = runtime.map_or(solid.cell, |runtime| runtime.cell);
        let mut entity = base_entity(map, "DefaultEntity", &solid.name, cell);
        entity.insert(
            "active".to_owned(),
            json!(entity_condition_active(
                state,
                solid
                    .condition
                    .as_ref()
                    .and_then(|condition| condition.as_ref())
            )),
        );
        entity.insert("id".to_owned(), opt_i64(solid.entity_id));
        entity.insert("script".to_owned(), opt_i64(solid.script_id));
        entities.push(Value::Object(entity));
    }
    for chest in &map.chests {
        let mut entity = base_entity(map, "TresureBox", &chest.name, chest.cell);
        entity.insert("content".to_owned(), json!(chest.content_id));
        entity.insert("num".to_owned(), opt_i64(chest.content_num));
        entity.insert("flag".to_owned(), opt_i64(chest.flag_id));
        entity.insert("hidden".to_owned(), json!(chest.hidden));
        entity.insert("treasureType".to_owned(), json!(1));
        entity.insert(
            "opened".to_owned(),
            match chest.flag_id {
                None => Value::Null,
                Some(flag_id) => json!(state.is_chest_open(map.id, flag_id)),
            },
        );
        entities.push(Value::Object(entity));
    }
    for item in &map.hidden_items {
        let mut entity = base_entity(map, "TresureBox", "隐藏道具", item.cell);
        entity.insert("content".to_owned(), json!(item.content_id));
        entity.insert("num".to_owned(), opt_i64(item.content_num));
        entity.insert("flag".to_owned(), opt_i64(item.flag_id));
        entity.insert("hidden".to_owned(), json!(true));
        entity.insert("treasureType".to_owned(), json!(2));
        entity.insert(
            "opened".to_owned(),
            match item.flag_id {
                None => Value::Null,
                Some(flag_id) => json!(state.is_chest_open(map.id, flag_id)),
            },
        );
        entities.push(Value::Object(entity));
    }
    for exit in &map.exits {
        // A kind=event exit is an Event object that runs a script; it is not a GotoMap entrance.
        // Listing it as GotoMap made the world route planner cut the sea at (160,105)/(161,105),
        // the helm-event cells between the ship start and Tule.
        if exit.kind == MapExitKind::Event {
            continue;
        }
        let mut entity = base_entity(map, "GotoMap", &exit.name, exit.cell);
        entity.insert("toMap".to_owned(), json!(exit.to_map));
        entities.push(Value::Object(entity));
    }
    for point in &map.save_points {
        let mut entity = base_entity(map, "SavePoint", &point.name, point.cell);
        entity.insert("id".to_owned(), opt_i64(point.object_type));
        entities.push(Value::Object(entity));
    }
    for point in &map.restore_points {
        let mut entity = base_entity(map, "RestorePoint", &point.name, point.cell);
        entity.insert("id".to_owned(), opt_i64(point.object_type));
        entities.push(Value::Object(entity));
    }
    for layer in &map.to_layers {
        let mut entity = base_entity(map, "ToLayer", "换层", layer.cell);
        entity.insert("layer".to_owned(), opt_i64(layer.layer));
        entities.push(Value::Object(entity));
    }
    append_counter_relays(state, map, repository, &mut entities);
    entities
}

/// 12-13 (task 108): the real game places `RelayInteraction` (object_type=16) on counter tiles in
/// front of shopkeepers and counter NPCs (e.g. FF5 map 31 (9,11) before NPC #8), which is not
/// exported in `knowledge` maps. Expose matching counter cells here so `skills/interact` picks the
/// across-counter stand cell first instead of walking into the counter wall.
fn append_counter_relays(
    state: &GameState,
    map: &GameMap,
    repository: &GameRepository,
    entities: &mut Vec<Value>,
) {
    let mut occupied: HashSet<String> = HashSet::new();
    for entity in entities.iter() {
        let Some(cell) = entity.get("cell").and_then(Value::as_array) else {
            continue;
        };
        if cell.len() != 2 {
            continue;
        }
        if let (Some(x), Some(y)) = (cell[0].as_i64(), cell[1].as_i64()) {
            occupied.insert(format!("{x},{y}"));
        }
    }
    let opener_npc_ids: HashSet<i64> = npc_door_openers_for_map(repository.game_data(), map.id)
        .into_iter()
        .map(|opener| opener.npc.entity_id)
        .collect();
    let mut added: HashSet<String> = HashSet::new();
    for npc in &map.npcs {
        let runtime = npc
            .entity_id
            .and_then(|entity_id| state.entity_state(map.id, entity_id));
        if runtime.is_some_and(|runtime| !runtime.active) {
            continue;
        }
        let is_counter_npc = npc.shop_id.is_some()
            || npc
                .entity_id
                .is_some_and(|entity_id| opener_npc_ids.contains(&entity_id));
        if !is_counter_npc {
            continue;
        }
        let npc_cell = runtime
            .map(|runtime| runtime.cell)
            .or(npc.spawn_cell)
            .unwrap_or(npc.cell);
        if npc_cell[0] < 0 || npc_cell[1] < 0 {
            continue;
        }
        for (dx, dy, facing) in RELAY_DIRECTIONS {
            if !action_direction_allows(npc.accept_action_direction, action_side_of_facing(facing))
            {
                continue;
            }
            let mid: CellTuple = [npc_cell[0] + dx, npc_cell[1] + dy];
            let key = format!("{},{}", mid[0], mid[1]);
            if occupied.contains(&key) || added.contains(&key) {
                continue;
            }
            if repository.can_walk(map.id, mid, None, Some(state)).walkable {
                continue;
            }
            let beyond: CellTuple = [npc_cell[0] + dx * 2, npc_cell[1] + dy * 2];
            if !repository
                .can_walk(map.id, beyond, None, Some(state))
                .walkable
            {
                continue;
            }
            added.insert(key);
            let mut entity = base_entity(map, "RelayInteraction", "RelayInteraction", mid);
            entity.insert("id".to_owned(), Value::Null);
            entity.insert("script".to_owned(), json!(0));
            entities.push(Value::Object(entity));
        }
    }
}

pub fn cells_reply(
    state: &GameState,
    repository: &GameRepository,
    fields: &Fields,
) -> Result<Reply, SimFieldError> {
    let snapshot = state.snapshot();
    let radius = radius_field(fields.get("r"))?;
    let at = match fields.get("at") {
        None => snapshot.position.cell,
        Some(value) => cell_field(value, "cells.at")?,
    };
    let map = repository.map(snapshot.position.map_id);
    let origin: CellTuple = [at[0] - radius, at[1] - radius];
    let span = radius * 2 + 1;
    let mut attr: Vec<Value> = Vec::with_capacity(span as usize);
    for y in 0..span {
        let mut row: Vec<Value> = Vec::with_capacity(span as usize);
        for x in 0..span {
            let value = match map.and_then(|map| map.world.as_ref()) {
                Some(world) => match world_cell_code(world, origin[0] + x, origin[1] + y)? {
                    Some(code) => json!(code),
                    None => Value::Null,
                },
                None => json!(0),
            };
            row.push(value);
        }
        attr.push(Value::Array(row));
    }
    Ok(make_object([
        ("ok", json!(true)),
        (
            "cells",
            Value::Object(make_object([
                ("center", cell_value(at)),
                ("at", cell_value(at)),
                ("origin", cell_value(origin)),
                ("attr", Value::Array(attr)),
            ])),
        ),
    ]))
}

/// The bridge's `cells.attr` is the map's own attribute.json terrain code, whatever the ride
/// (11-23, task 82: real LowFlying windows return 3/4/6/7/16/19/20/44, never synthetic mode
/// codes). A missing terrain layer is a data error, not something to guess from `modes`.
fn world_cell_code(world: &WorldMapData, x: i64, y: i64) -> Result<Option<i64>, SimFieldError> {
    if x < 0 || y < 0 || x >= world.width || y >= world.height {
        return Ok(None);
    }
    let Some(row) = world.terrain.get(y as usize) else {
        return Err(SimFieldError::new(format!(
            "世界地图缺少 attribute.json 地形层（第 {y} 行），不能给出桥插件的 attr"
        )));
    };
    let Some(text) = row.split(',').nth(x as usize) else {
        return Err(SimFieldError::new(format!(
            "世界地图的地形层第 {y} 行缺少第 {x} 列，不能给出桥插件的 attr"
        )));
    };
    let value = parse_js_number(text);
    if !value.is_finite() || value.fract() != 0.0 {
        return Err(SimFieldError::new(format!(
            "世界地图的地形层 ({x}, {y}) 不是整数：{text}"
        )));
    }
    Ok(Some(value as i64))
}

pub fn walkpath_reply(
    state: &GameState,
    repository: &GameRepository,
    fields: &Fields,
    options: &FieldOptions,
) -> Result<Reply, SimFieldError> {
    let path = path_field(fields.get("path"))?;
    if path.is_empty() {
        return Ok(bad_path(state, repository, "路径是空的"));
    }
    let mut current = state.snapshot().position.cell;
    let mut index: i64 = -1;
    let mut steps: i64 = 0;
    for (position, &cell) in path.iter().enumerate() {
        let position = position as i64;
        if same_cell(cell, current) {
            index = position;
            continue;
        }
        if !adjacent(current, cell) {
            return Ok(bad_path(
                state,
                repository,
                &format!(
                    "路径第 {position} 格 ({},{}) 不挨着上一格",
                    cell[0], cell[1]
                ),
            ));
        }
        let outcome = move_one(state, repository, cell, options)?;
        match outcome {
            StepOutcome::Blocked => {
                return Ok(make_object([
                    ("ok", json!(false)),
                    ("error", Value::Null),
                    ("reason", json!("blocked")),
                    ("index", json!(index)),
                    ("steps", json!(steps)),
                    ("next", cell_value(cell)),
                    (
                        "pos",
                        Value::Object(position_body(&state.snapshot(), repository)),
                    ),
                ]));
            }
            StepOutcome::ExitLandingUnknown(error) => {
                return Ok(make_object([
                    ("ok", json!(false)),
                    ("error", json!(error)),
                    ("reason", json!("exit_landing_unknown")),
                    ("index", json!(position)),
                    ("steps", json!(steps + 1)),
                    ("next", Value::Null),
                    (
                        "pos",
                        Value::Object(position_body(&state.snapshot(), repository)),
                    ),
                ]));
            }
            StepOutcome::LayerUnknown(error) => {
                return Ok(make_object([
                    ("ok", json!(false)),
                    ("error", json!(error)),
                    ("reason", json!("layer_unknown")),
                    ("index", json!(position)),
                    ("steps", json!(steps + 1)),
                    ("next", Value::Null),
                    (
                        "pos",
                        Value::Object(position_body(&state.snapshot(), repository)),
                    ),
                ]));
            }
            _ => {}
        }
        steps += 1;
        index = position;
        current = cell;
        match outcome {
            StepOutcome::EventExit {
                to_map,
                landing,
                error,
            } => {
                let entered = state.snapshot().position;
                let step_reason = match call_on_event_exit(options, entered.map_id, entered.cell)? {
                    Some(reason) => Some(reason),
                    None => call_on_step(options, entered.map_id, entered.cell)?,
                };
                if let Some(reason) = step_reason {
                    return Ok(stop_reply(
                        state,
                        repository,
                        None,
                        &bridge_walk_reason(&reason),
                        index,
                        steps,
                        None,
                    ));
                }
                // Inactive event object: the cell is ordinary terrain; do not use the landing fallback.
                let map_id = state.snapshot().position.map_id;
                if !repository
                    .objects_on(map_id, cell, Some(state))
                    .events
                    .is_empty()
                {
                    continue;
                }
                let Some(landing) = landing else {
                    return Ok(stop_reply(
                        state,
                        repository,
                        error.as_deref(),
                        "exit_landing_unknown",
                        index,
                        steps,
                        None,
                    ));
                };
                state.change_map(to_map, landing.cell, landing.layer.map(i64::from))?;
                move_riding_vehicle(state, repository, to_map, landing.cell);
                let entered = state.snapshot().position;
                let enter_reason = call_on_map_enter(options, entered.map_id, entered.cell)?;
                let reason = enter_reason
                    .as_deref()
                    .map_or_else(|| "map_changed".to_owned(), bridge_walk_reason);
                return Ok(stop_reply(
                    state, repository, None, &reason, index, steps, None,
                ));
            }
            StepOutcome::Jumped => {
                // The scripted move left the planned cells; report where it put the party.
                return Ok(stop_reply(
                    state, repository, None, "off_path", index, steps, None,
                ));
            }
            StepOutcome::MapChanged => {
                let entered = state.snapshot().position;
                let enter_reason = call_on_map_enter(options, entered.map_id, entered.cell)?;
                let reason = enter_reason
                    .as_deref()
                    .map_or_else(|| "map_changed".to_owned(), bridge_walk_reason);
                return Ok(stop_reply(
                    state, repository, None, &reason, index, steps, None,
                ));
            }
            _ => {}
        }
        let step_reason = call_on_step(options, state.snapshot().position.map_id, cell)?;
        if let Some(reason) = step_reason {
            return Ok(stop_reply(
                state,
                repository,
                None,
                &bridge_walk_reason(&reason),
                index,
                steps,
                None,
            ));
        }
        if call_after_step(options)? {
            return Ok(stop_reply(
                state, repository, None, "battle", index, steps, None,
            ));
        }
    }
    Ok(make_object([
        ("ok", json!(true)),
        ("error", Value::Null),
        ("reason", json!("arrived")),
        ("index", json!(index)),
        ("steps", json!(steps)),
        ("next", Value::Null),
        (
            "pos",
            Value::Object(position_body(&state.snapshot(), repository)),
        ),
    ]))
}

pub fn walk_reply(
    state: &GameState,
    repository: &GameRepository,
    fields: &Fields,
    options: &FieldOptions,
) -> Result<Reply, SimFieldError> {
    let to = match fields.get("to") {
        None => {
            return Err(SimFieldError::new("假游戏的 walk.to 不是 [x, y] 整数格"));
        }
        Some(value) => cell_field(value, "walk.to")?,
    };
    let path = simple_path(state, repository, to);
    let Some(path) = path else {
        let current = state.snapshot().position.cell;
        return Ok(make_object([
            ("ok", json!(false)),
            (
                "error",
                json!(format!(
                    "找不到从 ({},{}) 到 ({},{}) 的路",
                    current[0], current[1], to[0], to[1]
                )),
            ),
            ("reason", json!("no_path")),
            ("index", Value::Null),
            ("steps", json!(0)),
            ("next", Value::Null),
            (
                "pos",
                Value::Object(position_body(&state.snapshot(), repository)),
            ),
        ]));
    };
    let mut path_fields = Fields::new();
    path_fields.insert(
        "path".to_owned(),
        Value::Array(path.into_iter().map(cell_value).collect()),
    );
    walkpath_reply(state, repository, &path_fields, options)
}

pub fn wait_reply(state: &GameState, repository: &GameRepository) -> Reply {
    make_object([
        ("ok", json!(true)),
        ("error", Value::Null),
        ("reason", json!("waited")),
        ("index", Value::Null),
        ("steps", json!(0)),
        ("next", Value::Null),
        (
            "pos",
            Value::Object(position_body(&state.snapshot(), repository)),
        ),
    ])
}

fn is_confirm_key(name: &str) -> bool {
    matches!(name, "Enter" | "TextEnter")
}

fn is_cancel_key(name: &str) -> bool {
    matches!(name, "Backspace" | "Escape" | "Cancel")
}

fn direction_step(name: &str) -> Option<CellTuple> {
    match name {
        "Up" => Some([0, -1]),
        "Right" => Some([1, 0]),
        "Down" => Some([0, 1]),
        "Left" => Some([-1, 0]),
        _ => None,
    }
}

pub fn keys_reply(
    state: &GameState,
    repository: &GameRepository,
    fields: &Fields,
    options: &FieldOptions,
) -> Result<Reply, SimFieldError> {
    let keys = key_list_field(fields.get("keys"))?;
    let mut error: Option<String> = None;
    let mut battle = false;
    for raw in &keys {
        let mut parts = raw.split(':');
        let name = parts.next().unwrap_or(raw.as_str());
        let hold_text = parts.next();
        if let Some(step) = direction_step(name) {
            let snapshot = state.snapshot();
            // Menus and choices also receive direction keys; only the field moves the party.
            if snapshot.scene == GameScene::Choice {
                call_on_choice_direction(options, name)?;
                continue;
            }
            if snapshot.scene != GameScene::Free {
                continue;
            }
            let Some(facing) = Facing::parse(name) else {
                continue;
            };
            // Bridge Keyboard's default hold is 70 ms. 60 ms is the old turn-only hold and 90 ms
            // the step hold (11-12, JUMP_FACE_MS/JUMP_STEP_MS); in between the real game's result
            // was never confirmed, so the caller must write the duration instead of guessing.
            let hold = match hold_text {
                None => DEFAULT_KEY_HOLD_MS,
                Some(text) => {
                    let parsed = parse_js_number(text);
                    if !parsed.is_finite() || parsed.fract() != 0.0 || parsed < 0.0 {
                        return Err(SimFieldError::new(format!("方向键时长不是非负整数：{raw}")));
                    }
                    parsed
                }
            };
            if hold <= TURN_ONLY_MAX_MS {
                state.set_facing(facing);
                continue;
            }
            if hold < STEP_MIN_HOLD_MS {
                return Err(SimFieldError::new(format!(
                    "按键时长 {} ms 在真机上是转身还是走一步未确认，请写明 :60 或 :90（按键 {raw}）",
                    format_js_number(hold)
                )));
            }
            state.set_facing(facing);
            let next: CellTuple = [
                snapshot.position.cell[0] + step[0],
                snapshot.position.cell[1] + step[1],
            ];
            let outcome = move_one(state, repository, next, options)?;
            match outcome {
                StepOutcome::LayerUnknown(outcome_error) => {
                    if error.is_none() {
                        error = Some(outcome_error);
                    }
                    break;
                }
                StepOutcome::EventExit {
                    to_map,
                    landing,
                    error: outcome_error,
                } => {
                    let entered = state.snapshot().position;
                    let step_reason =
                        match call_on_event_exit(options, entered.map_id, entered.cell)? {
                            Some(reason) => Some(reason),
                            None => call_on_step(options, entered.map_id, entered.cell)?,
                        };
                    if step_reason.is_some() {
                        battle = state.snapshot().scene == GameScene::Battle;
                        break;
                    }
                    // The exit's event object exists but its condition is false (the helm event
                    // after [13]=1). It is ordinary terrain then, not a teleport: stepping over
                    // it must not change the map. Only an exit with no event object keeps the old
                    // landing fallback.
                    if !repository
                        .objects_on(entered.map_id, entered.cell, Some(state))
                        .events
                        .is_empty()
                    {
                        break;
                    }
                    let Some(landing) = landing else {
                        if error.is_none() {
                            error = outcome_error;
                        }
                        break;
                    };
                    state.change_map(to_map, landing.cell, landing.layer.map(i64::from))?;
                    move_riding_vehicle(state, repository, to_map, landing.cell);
                    let landed = state.snapshot().position;
                    call_on_map_enter(options, landed.map_id, landed.cell)?;
                    break;
                }
                StepOutcome::MapChanged => {
                    let entered = state.snapshot().position;
                    call_on_map_enter(options, entered.map_id, entered.cell)?;
                    break;
                }
                StepOutcome::Blocked => {}
                StepOutcome::ExitLandingUnknown(outcome_error) => {
                    if error.is_none() {
                        error = Some(outcome_error);
                    }
                    let entered = state.snapshot().position.cell;
                    let step_reason =
                        call_on_step(options, state.snapshot().position.map_id, entered)?;
                    if step_reason.is_some() {
                        battle = state.snapshot().scene == GameScene::Battle;
                        break;
                    }
                    if call_after_step(options)? {
                        battle = true;
                        break;
                    }
                }
                StepOutcome::Moved | StepOutcome::Jumped => {
                    let entered = state.snapshot().position.cell;
                    let step_reason =
                        call_on_step(options, state.snapshot().position.map_id, entered)?;
                    if step_reason.is_some() {
                        battle = state.snapshot().scene == GameScene::Battle;
                        break;
                    }
                    if call_after_step(options)? {
                        battle = true;
                        break;
                    }
                }
            }
            continue;
        }
        if is_confirm_key(name) {
            if !call_on_confirm(options)? {
                let snapshot = state.snapshot();
                // 11-23: Enter belongs to the open screen, not the field. A battle result screen
                // still consumes the confirm; sending it to the field dismounted the chocobo
                // mid-cutscene.
                if snapshot.scene != GameScene::Free {
                    battle = snapshot.scene == GameScene::Battle;
                    continue;
                }
                let jump = if snapshot
                    .vehicle
                    .as_ref()
                    .is_some_and(|vehicle| vehicle.riding)
                {
                    None
                } else {
                    confirm_jump(state, repository, options.graph.as_ref())
                };
                if let Some(jump) = jump {
                    apply_jump_field(
                        state,
                        repository,
                        &jump,
                        options.milliseconds_per_cell,
                        options,
                    )?;
                } else {
                    let result = toggle_vehicle(state, repository)?;
                    if !result.ok && error.is_none() {
                        error = result.error;
                    }
                }
            }
            if state.snapshot().scene != GameScene::Free {
                battle = state.snapshot().scene == GameScene::Battle;
                break;
            }
            continue;
        }
        if is_cancel_key(name) {
            continue;
        }
        return Err(SimFieldError::new(format!("假游戏还不支持按键 {name}")));
    }
    Ok(make_object([
        ("ok", json!(error.is_none())),
        ("sent", json!(keys.len())),
        ("via", json!("game")),
        ("error", error.map_or(Value::Null, Value::String)),
        ("battle", json!(battle)),
    ]))
}

pub fn leave_reply(state: &GameState, repository: &GameRepository) -> Reply {
    make_object([
        ("ok", json!(true)),
        ("presses", json!(0)),
        (
            "pos",
            Value::Object(position_body(&state.snapshot(), repository)),
        ),
        ("error", Value::Null),
    ])
}

enum StepOutcome {
    Moved,
    Jumped,
    MapChanged,
    Blocked,
    LayerUnknown(String),
    EventExit {
        to_map: i64,
        landing: Option<ExitLanding>,
        error: Option<String>,
    },
    ExitLandingUnknown(String),
}

fn stop_reply(
    state: &GameState,
    repository: &GameRepository,
    error: Option<&str>,
    reason: &str,
    index: i64,
    steps: i64,
    next: Option<CellTuple>,
) -> Reply {
    make_object([
        ("ok", json!(false)),
        ("error", opt_string(error)),
        ("reason", json!(reason)),
        ("index", json!(index)),
        ("steps", json!(steps)),
        ("next", next.map_or(Value::Null, cell_value)),
        (
            "pos",
            Value::Object(position_body(&state.snapshot(), repository)),
        ),
    ])
}

fn bad_path(state: &GameState, repository: &GameRepository, detail: &str) -> Reply {
    make_object([
        ("ok", json!(false)),
        ("error", json!(detail)),
        ("reason", json!("bad_path")),
        ("index", Value::Null),
        ("steps", json!(0)),
        ("next", Value::Null),
        (
            "pos",
            Value::Object(position_body(&state.snapshot(), repository)),
        ),
    ])
}

fn adjacent(left: CellTuple, right: CellTuple) -> bool {
    (left[0] - right[0]).abs() + (left[1] - right[1]).abs() == 1
}

pub fn scene_state(scene: GameScene) -> &'static str {
    match scene {
        GameScene::Free => "Player",
        GameScene::Dialog | GameScene::Choice => "Event",
        GameScene::Battle => "Battle",
        GameScene::GameOver => "GameOver",
        GameScene::Shop => "Shop",
        GameScene::Menu | GameScene::NameInput => "Menu",
    }
}

fn area_type_value(map: Option<&GameMap>) -> Value {
    let Some(text) = map.and_then(|map| map.area_type.as_deref()) else {
        return Value::Null;
    };
    let value = parse_js_number(text);
    if value.is_finite() {
        js_number_value(value)
    } else {
        Value::Null
    }
}

fn radius_field(value: Option<&Value>) -> Result<i64, SimFieldError> {
    let Some(value) = value else {
        return Ok(8);
    };
    if value.is_null() {
        return Ok(8);
    }
    let Some(number) = value.as_number() else {
        return Err(SimFieldError::new("假游戏的 cells.r 必须是正整数"));
    };
    let Some(parsed) = number.as_f64() else {
        return Err(SimFieldError::new("假游戏的 cells.r 必须是正整数"));
    };
    if !parsed.is_finite() || parsed.fract() != 0.0 || parsed < 1.0 {
        return Err(SimFieldError::new("假游戏的 cells.r 必须是正整数"));
    }
    if parsed > 32.0 {
        Ok(32)
    } else {
        Ok(parsed as i64)
    }
}

fn path_field(value: Option<&Value>) -> Result<Vec<CellTuple>, SimFieldError> {
    let Some(Value::Array(items)) = value else {
        return Err(SimFieldError::new("假游戏的 walkpath.path 不是格子数组"));
    };
    let mut path = Vec::with_capacity(items.len());
    for (index, item) in items.iter().enumerate() {
        path.push(cell_field(item, &format!("walkpath.path[{index}]"))?);
    }
    Ok(path)
}

fn key_list_field(value: Option<&Value>) -> Result<Vec<String>, SimFieldError> {
    let Some(Value::Array(items)) = value else {
        return Err(SimFieldError::new("假游戏的 keys.keys 不是按键名数组"));
    };
    let mut keys = Vec::with_capacity(items.len());
    for (index, item) in items.iter().enumerate() {
        let Some(text) = item.as_str() else {
            return Err(SimFieldError::new(format!(
                "假游戏的 keys.keys[{index}] 不是按键名"
            )));
        };
        keys.push(text.to_owned());
    }
    Ok(keys)
}

fn cell_field(value: &Value, path: &str) -> Result<CellTuple, SimFieldError> {
    let Some(items) = value.as_array() else {
        return Err(SimFieldError::new(format!(
            "假游戏的 {path} 不是 [x, y] 整数格"
        )));
    };
    if items.len() < 2 {
        return Err(SimFieldError::new(format!(
            "假游戏的 {path} 不是 [x, y] 整数格"
        )));
    }
    let (Some(x), Some(y)) = (json_integer(&items[0]), json_integer(&items[1])) else {
        return Err(SimFieldError::new(format!(
            "假游戏的 {path} 不是 [x, y] 整数格"
        )));
    };
    Ok([x, y])
}

fn to_layer_target(
    repository: &GameRepository,
    map_id: i64,
    cell: CellTuple,
) -> Option<LayerTarget> {
    let layers = repository.to_layers_on(map_id, cell);
    if layers.is_empty() {
        return None;
    }
    let targets: HashSet<Option<i64>> = layers.iter().map(|layer| layer.layer).collect();
    if targets.len() != 1 {
        return Some(LayerTarget {
            layer: None,
            error: Some(format!(
                "地图 {map_id} 格子 ({},{}) 有 {} 个不同的换层目标",
                cell[0],
                cell[1],
                targets.len()
            )),
        });
    }
    let Some(layer) = layers.first().and_then(|layer| layer.layer) else {
        return Some(LayerTarget {
            layer: None,
            error: Some(format!(
                "地图 {map_id} 格子 ({},{}) 的换层目标层未知",
                cell[0], cell[1]
            )),
        });
    };
    Some(LayerTarget {
        layer: Some(layer),
        error: None,
    })
}

struct LayerTarget {
    layer: Option<i64>,
    error: Option<String>,
}

fn can_step(
    repository: &GameRepository,
    state: &GameState,
    map_id: i64,
    cell: CellTuple,
    layer: Option<i64>,
    mode: TravelMode,
) -> bool {
    // A town/dungeon has no world terrain: walking there uses collision even if the state still
    // says a drake is ridden (the real game dismounts at the entrance). Before this, every step
    // from Carwen was "走不过去" after landing there while still marked as flying (11-23).
    if mode == TravelMode::Walk
        || repository
            .map(map_id)
            .and_then(|map| map.world.as_ref())
            .is_none()
    {
        return repository
            .can_walk(map_id, cell, layer, Some(state))
            .walkable;
    }
    repository.can_travel(map_id, cell, mode).passable
}

fn facing_of_step(dx: i64, dy: i64) -> Option<Facing> {
    match (dx, dy) {
        (0, -1) => Some(Facing::Up),
        (1, 0) => Some(Facing::Right),
        (0, 1) => Some(Facing::Down),
        (-1, 0) => Some(Facing::Left),
        _ => None,
    }
}

fn move_one(
    state: &GameState,
    repository: &GameRepository,
    cell: CellTuple,
    options: &FieldOptions,
) -> Result<StepOutcome, SimFieldError> {
    let snapshot = state.snapshot();
    let map_id = snapshot.position.map_id;
    let mode = travel_mode(&snapshot);
    let facing = facing_of_step(
        cell[0] - snapshot.position.cell[0],
        cell[1] - snapshot.position.cell[1],
    );
    // Pressing into a wall still turns the party; a touch stone is met face-first this way.
    if let Some(facing) = facing {
        state.set_facing(facing);
    }
    let change = to_layer_target(repository, map_id, cell);
    if let Some(change) = &change
        && let Some(error) = &change.error
    {
        return Ok(StepOutcome::LayerUnknown(error.clone()));
    }
    let layer = change
        .as_ref()
        .and_then(|change| change.layer)
        .or(snapshot.position.layer);
    let mut walkable = can_step(repository, state, map_id, cell, layer, mode);
    if !walkable && mode == TravelMode::Walk {
        // A parked ship/chocobo is boarded by stepping onto its cell, even when the cell is sea.
        if let Some(parked) = &snapshot.vehicle
            && !parked.riding
            && parked.map_id == map_id
            && same_cell(parked.cell, cell)
            && !matches!(
                parked.kind,
                VehicleKind::Drake | VehicleKind::Airship | VehicleKind::Submarine
            )
        {
            walkable = true;
        }
    }
    if !walkable && mode == TravelMode::Ship {
        // 11-11, Tule: the ship stays on its sea cell and the party steps ashore. The real game
        // changes from Ship to walk on that first land step; it does not wait for a confirm key.
        let shore = repository.can_walk(map_id, cell, layer, Some(state));
        if shore.walkable {
            state.set_riding(false)?;
            walkable = true;
        }
    }
    if !walkable {
        return Ok(StepOutcome::Blocked);
    }
    state.move_to_layer(cell, layer)?;
    board_on_step(state)?;
    move_riding_vehicle(state, repository, map_id, cell);
    let expired = state.advance_clock(options.milliseconds_per_cell)?;
    call_on_clock_expired(options, &expired)?;
    if state.snapshot().position.map_id != map_id {
        return Ok(StepOutcome::MapChanged);
    }
    if let Some(facing) = facing {
        let jump = step_jump(
            state,
            repository,
            options.graph.as_ref(),
            map_id,
            cell,
            facing,
        );
        if let Some(jump) = jump {
            apply_jump_field(
                state,
                repository,
                &jump,
                options.milliseconds_per_cell,
                options,
            )?;
            return Ok(StepOutcome::Jumped);
        }
    }
    // 11-23: a flying drake crosses a town entrance without entering it (North Mountain's
    // (226,40) and the Tycoon meteorite cell blocked every southern route). Landing and walking
    // are separate steps; only a walking/ship step uses the world exit.
    if repository
        .map(map_id)
        .and_then(|map| map.world.as_ref())
        .is_some()
        && matches!(mode, TravelMode::Drake | TravelMode::Airship)
    {
        return Ok(StepOutcome::Moved);
    }
    let exit = repository.exit_landing(
        map_id,
        cell,
        super::repository::ExitLandingOptions::default(),
        Some(state),
    );
    let Some(found_exit) = exit.exit else {
        return Ok(StepOutcome::Moved);
    };
    // A kind=event exit is a script trigger, not a raw teleport: the event script owns the
    // ChangeMap (and its continuation). Changing map here skipped the script entirely, which is
    // why map 577's Boco cutscene never ran and the party stayed on the isolated landing cell.
    // The caller tries the script first and falls back to the exported landing only when no event
    // fired, which keeps old map exits without a reachable script working.
    if found_exit.kind == MapExitKind::Event {
        return Ok(StepOutcome::EventExit {
            to_map: found_exit.to_map,
            landing: exit.landing,
            error: exit.reason,
        });
    }
    let Some(landing) = exit.landing else {
        let error = match exit.reason {
            None => "落点未知".to_owned(),
            Some(reason) => format!("落点未知：{reason}"),
        };
        return Ok(StepOutcome::ExitLandingUnknown(error));
    };
    state.change_map(
        found_exit.to_map,
        landing.cell,
        landing.layer.map(i64::from),
    )?;
    move_riding_vehicle(state, repository, found_exit.to_map, landing.cell);
    Ok(StepOutcome::MapChanged)
}

fn simple_path(
    state: &GameState,
    repository: &GameRepository,
    goal: CellTuple,
) -> Option<Vec<CellTuple>> {
    let snapshot = state.snapshot();
    let map = repository.map(snapshot.position.map_id)?;
    let start = snapshot.position.cell;
    if same_cell(start, goal) {
        return Some(vec![start]);
    }
    let bounds = map_bounds(map)?;
    let mode = travel_mode(&snapshot);
    let exits: HashSet<String> = map
        .exits
        .iter()
        .map(|exit| format!("{},{}", exit.cell[0], exit.cell[1]))
        .collect();
    let mut previous: HashMap<String, Option<CellTuple>> = HashMap::new();
    let mut queue: VecDeque<CellTuple> = VecDeque::new();
    queue.push_back(start);
    previous.insert(format!("{},{}", start[0], start[1]), None);
    while let Some(here) = queue.pop_front() {
        if same_cell(here, goal) {
            break;
        }
        for next in neighbours(here, bounds) {
            let key = format!("{},{}", next[0], next[1]);
            if previous.contains_key(&key) {
                continue;
            }
            if exits.contains(&key) && !same_cell(next, goal) {
                continue;
            }
            if !can_step(
                repository,
                state,
                snapshot.position.map_id,
                next,
                snapshot.position.layer,
                mode,
            ) {
                continue;
            }
            previous.insert(key, Some(here));
            queue.push_back(next);
        }
    }
    let goal_key = format!("{},{}", goal[0], goal[1]);
    if !previous.contains_key(&goal_key) {
        return None;
    }
    let mut path = Vec::new();
    let mut cursor = goal;
    loop {
        path.push(cursor);
        match previous.get(&format!("{},{}", cursor[0], cursor[1])) {
            Some(Some(previous_cell)) => cursor = *previous_cell,
            _ => break,
        }
    }
    path.reverse();
    Some(path)
}

#[derive(Clone, Copy)]
struct MapBounds {
    min_x: i64,
    min_y: i64,
    max_x: i64,
    max_y: i64,
}

fn map_bounds(map: &GameMap) -> Option<MapBounds> {
    if let Some(world) = &map.world {
        return Some(MapBounds {
            min_x: 0,
            min_y: 0,
            max_x: world.width - 1,
            max_y: world.height - 1,
        });
    }
    let mut width = 0;
    let mut height = 0;
    for layer in &map.collision {
        width = width.max(layer.width);
        height = height.max(layer.height);
    }
    if width == 0 || height == 0 {
        return None;
    }
    Some(MapBounds {
        min_x: 0,
        min_y: 0,
        max_x: width - 1,
        max_y: height - 1,
    })
}

fn neighbours(cell: CellTuple, bounds: MapBounds) -> Vec<CellTuple> {
    let mut out = Vec::with_capacity(4);
    if cell[1] > bounds.min_y {
        out.push([cell[0], cell[1] - 1]);
    }
    if cell[0] < bounds.max_x {
        out.push([cell[0] + 1, cell[1]]);
    }
    if cell[1] < bounds.max_y {
        out.push([cell[0], cell[1] + 1]);
    }
    if cell[0] > bounds.min_x {
        out.push([cell[0] - 1, cell[1]]);
    }
    out
}

#[cfg(test)]
mod tests {
    #![allow(clippy::bool_assert_comparison)]

    use std::fs;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    use ffpr_data::shared::Env;
    use ffpr_data::{load_flag_graph, load_game_data};
    use serde_json::{Value, json};

    use crate::replies::{
        parse_cells, parse_collision, parse_entities, parse_keys, parse_walk_result,
    };
    use crate::sim::repository::GameRepository;
    use crate::sim::testing::{
        FieldStateOptions, repository_and_data, state_at, with_layer_change, with_wall,
        without_landing,
    };
    use crate::sim::types::{Facing, GameScene, VehicleKind, VehicleState};
    use crate::types::Fields;

    use super::{
        FieldOptions, cells_reply, collision_reply, entities_reply, keys_reply, leave_reply,
        position_reply, wait_reply, walk_reply, walkpath_reply,
    };

    fn fields(value: Value) -> Fields {
        value.as_object().cloned().unwrap_or_default()
    }

    fn path_fields(cells: &[[i64; 2]]) -> Fields {
        let mut fields = Fields::new();
        fields.insert(
            "path".to_owned(),
            Value::Array(cells.iter().map(|cell| json!([cell[0], cell[1]])).collect()),
        );
        fields
    }

    fn keys_fields(keys: &[&str]) -> Fields {
        let mut fields = Fields::new();
        fields.insert("keys".to_owned(), json!(keys));
        fields
    }

    fn options(milliseconds_per_cell: i64) -> FieldOptions {
        FieldOptions {
            milliseconds_per_cell,
            ..FieldOptions::default()
        }
    }

    #[test]
    fn field_replies_keep_typescript_key_order() {
        let (repository, _) = repository_and_data();
        let state = state_at(5, [1, 1], FieldStateOptions::default());
        let reply = position_reply(&state, &repository);
        assert_eq!(
            serde_json::to_string(&Value::Object(reply)).expect("json"),
            r#"{"ok":true,"pos":{"map":5,"area":50,"areaType":1,"areaText":"测试走廊","state":"Player","cell":[1,1],"dir":"Right","moving":false,"dialog":false,"battle":false,"saves":0,"timer":null}}"#
        );
        let reply = leave_reply(&state, &repository);
        assert_eq!(
            serde_json::to_string(&Value::Object(reply)).expect("json"),
            r#"{"ok":true,"presses":0,"pos":{"map":5,"area":50,"areaType":1,"areaText":"测试走廊","state":"Player","cell":[1,1],"dir":"Right","moving":false,"dialog":false,"battle":false,"saves":0,"timer":null},"error":null}"#
        );
        let reply = wait_reply(&state, &repository);
        assert_eq!(
            serde_json::to_string(&Value::Object(reply)).expect("json"),
            r#"{"ok":true,"error":null,"reason":"waited","index":null,"steps":0,"next":null,"pos":{"map":5,"area":50,"areaType":1,"areaText":"测试走廊","state":"Player","cell":[1,1],"dir":"Right","moving":false,"dialog":false,"battle":false,"saves":0,"timer":null}}"#
        );
        let reply = walkpath_reply(&state, &repository, &path_fields(&[[1, 1]]), &options(200))
            .expect("walkpath");
        assert_eq!(
            serde_json::to_string(&Value::Object(reply)).expect("json"),
            r#"{"ok":true,"error":null,"reason":"arrived","index":0,"steps":0,"next":null,"pos":{"map":5,"area":50,"areaType":1,"areaText":"测试走廊","state":"Player","cell":[1,1],"dir":"Right","moving":false,"dialog":false,"battle":false,"saves":0,"timer":null}}"#
        );
        let reply =
            keys_reply(&state, &repository, &keys_fields(&["Enter"]), &options(200)).expect("keys");
        assert_eq!(
            serde_json::to_string(&Value::Object(reply)).expect("json"),
            r#"{"ok":true,"sent":1,"via":"game","error":null,"battle":false}"#
        );
    }

    #[test]
    fn world_cells_report_the_maps_raw_attribute_codes_not_per_ride_codes() {
        let (repository, _) = repository_and_data();
        let state = state_at(
            1,
            [2, 2],
            FieldStateOptions {
                layer: None,
                ..FieldStateOptions::default()
            },
        );
        let reply = cells_reply(
            &state,
            &repository,
            &fields(json!({ "r": 1, "at": [1, 1] })),
        )
        .expect("cells");
        let parsed = parse_cells(&Value::Object(reply)).expect("parse cells");
        assert_eq!(
            parsed.attr,
            vec![
                vec![Some(16), Some(19), Some(3)],
                vec![Some(19), Some(3), Some(3)],
                vec![Some(3), Some(3), Some(3)],
            ]
        );
        let reply = cells_reply(
            &state,
            &repository,
            &fields(json!({ "r": 1, "at": [1, 1] })),
        )
        .expect("cells");
        let value = Value::Object(reply);
        assert_eq!(
            serde_json::to_string(&value).expect("json"),
            r#"{"ok":true,"cells":{"center":[1,1],"at":[1,1],"origin":[0,0],"attr":[[16,19,3],[19,3,3],[3,3,3]]}}"#
        );
    }

    #[test]
    fn walkpath_walks_cell_by_cell_and_advances_the_fake_clock() {
        let (repository, _) = repository_and_data();
        let state = state_at(
            5,
            [1, 1],
            FieldStateOptions {
                clock_ms: 100,
                ..FieldStateOptions::default()
            },
        );
        let reply = walkpath_reply(
            &state,
            &repository,
            &path_fields(&[[1, 1], [2, 1], [3, 1]]),
            &options(200),
        )
        .expect("walkpath");
        let walked = parse_walk_result(&Value::Object(reply)).expect("parse walk");
        assert_eq!(walked.ok, true);
        assert_eq!(walked.reason.as_deref(), Some("arrived"));
        assert_eq!(walked.index, Some(2));
        assert_eq!(walked.steps, Some(2));
        assert_eq!(walked.pos.as_ref().and_then(|pos| pos.cell), Some([3, 1]));
        assert_eq!(state.snapshot().clock_ms, 500);
        assert_eq!(state.snapshot().position.cell, [3, 1]);
        let reply = wait_reply(&state, &repository);
        assert_eq!(
            parse_walk_result(&Value::Object(reply))
                .expect("parse wait")
                .ok,
            true
        );
    }

    #[test]
    fn walk_plans_a_short_route_through_the_repository_and_moves_there() {
        let (repository, _) = repository_and_data();
        let state = state_at(5, [1, 1], FieldStateOptions::default());
        let reply = walk_reply(
            &state,
            &repository,
            &fields(json!({ "to": [3, 1], "timeout": 1000 })),
            &options(200),
        )
        .expect("walk");
        let walked = parse_walk_result(&Value::Object(reply)).expect("parse walk");
        assert_eq!(walked.ok, true);
        assert_eq!(walked.reason.as_deref(), Some("arrived"));
        assert_eq!(state.snapshot().position.cell, [3, 1]);
    }

    #[test]
    fn a_wall_stops_the_walk_before_the_cell_and_reports_blocked() {
        let (_, data) = repository_and_data();
        let repository = GameRepository::new(with_wall(&data, 5, [3, 1]), None);
        let state = state_at(5, [1, 1], FieldStateOptions::default());
        let reply = walkpath_reply(
            &state,
            &repository,
            &path_fields(&[[1, 1], [2, 1], [3, 1], [4, 1]]),
            &options(200),
        )
        .expect("walkpath");
        let walked = parse_walk_result(&Value::Object(reply)).expect("parse walk");
        assert_eq!(walked.ok, false);
        assert_eq!(walked.reason.as_deref(), Some("blocked"));
        assert_eq!(walked.index, Some(1));
        assert_eq!(walked.steps, Some(1));
        assert_eq!(walked.next, Some([3, 1]));
        assert_eq!(walked.pos.as_ref().and_then(|pos| pos.cell), Some([2, 1]));
        assert_eq!(state.snapshot().position.cell, [2, 1]);
        assert_eq!(state.snapshot().clock_ms, 200);
    }

    #[test]
    fn stepping_on_a_to_layer_cell_changes_the_floor_and_collision_search_layer() {
        let (_, data) = repository_and_data();
        let repository = GameRepository::new(with_layer_change(&data, 5, [3, 1], 0), None);
        let state = state_at(5, [1, 1], FieldStateOptions::default());
        let reply = walkpath_reply(
            &state,
            &repository,
            &path_fields(&[[1, 1], [2, 1], [3, 1]]),
            &options(200),
        )
        .expect("walkpath");
        let walked = parse_walk_result(&Value::Object(reply)).expect("parse walk");
        assert_eq!(walked.ok, true);
        assert_eq!(walked.reason.as_deref(), Some("arrived"));
        assert_eq!(
            state.snapshot().position,
            crate::sim::types::PositionState {
                map_id: 5,
                cell: [3, 1],
                layer: Some(0),
                facing: Facing::Right,
            }
        );
        let collision = parse_collision(&Value::Object(collision_reply(&state, &repository)))
            .expect("parse collision");
        assert_eq!(collision.search_layer, Some(0));
    }

    #[test]
    fn a_single_ground_collision_map_reports_search_layer_one_like_the_real_bridge() {
        let (repository, _) = repository_and_data();
        let state = state_at(
            5,
            [1, 1],
            FieldStateOptions {
                layer: Some(0),
                ..FieldStateOptions::default()
            },
        );
        let collision = parse_collision(&Value::Object(collision_reply(&state, &repository)))
            .expect("parse collision");
        assert_eq!(collision.search_layer, Some(1));
    }

    #[test]
    fn stepping_on_an_exit_changes_the_map_and_an_unknown_landing_stops() {
        let (repository, _) = repository_and_data();
        let state = state_at(5, [1, 1], FieldStateOptions::default());
        let reply = walkpath_reply(
            &state,
            &repository,
            &path_fields(&[[1, 1], [2, 1], [3, 1], [4, 1], [5, 1]]),
            &options(200),
        )
        .expect("walkpath");
        let walked = parse_walk_result(&Value::Object(reply)).expect("parse walk");
        assert_eq!(walked.ok, false);
        assert_eq!(walked.reason.as_deref(), Some("map_changed"));
        assert_eq!(walked.steps, Some(4));
        let pos = walked.pos.expect("pos");
        assert_eq!(pos.cell, Some([2, 2]));
        assert_eq!(pos.map, Some(3));
        assert_eq!(
            state.snapshot().position,
            crate::sim::types::PositionState {
                map_id: 3,
                cell: [2, 2],
                layer: Some(1),
                facing: Facing::Right,
            }
        );

        let (_, data) = repository_and_data();
        let repository = GameRepository::new(without_landing(&data, 3), None);
        let state = state_at(5, [1, 1], FieldStateOptions::default());
        let reply = walkpath_reply(
            &state,
            &repository,
            &path_fields(&[[1, 1], [2, 1], [3, 1], [4, 1], [5, 1]]),
            &options(200),
        )
        .expect("walkpath");
        let walked = parse_walk_result(&Value::Object(reply)).expect("parse walk");
        assert_eq!(walked.ok, false);
        assert_eq!(walked.reason.as_deref(), Some("exit_landing_unknown"));
        assert!(
            walked
                .error
                .as_deref()
                .is_some_and(|text| text.contains("落点未知"))
        );
        assert_eq!(walked.pos.as_ref().and_then(|pos| pos.map), Some(5));
        assert_eq!(walked.pos.as_ref().and_then(|pos| pos.cell), Some([5, 1]));
        assert_eq!(state.snapshot().position.map_id, 5);
    }

    #[test]
    fn boarding_and_sailing_a_ship_keeps_it_under_the_party_but_enter_on_deck_is_unknown() {
        let (repository, _) = repository_and_data();
        let state = state_at(
            6,
            [1, 1],
            FieldStateOptions {
                layer: Some(0),
                vehicle: Some(VehicleState {
                    kind: VehicleKind::Ship,
                    map_id: 6,
                    cell: [1, 1],
                    riding: false,
                    enabled: None,
                    transportation_id: None,
                }),
                ..FieldStateOptions::default()
            },
        );
        let options = options(200);
        let reply =
            keys_reply(&state, &repository, &keys_fields(&["Enter"]), &options).expect("enter");
        assert_eq!(
            parse_keys(&Value::Object(reply)).expect("parse keys").ok,
            true
        );
        assert_eq!(
            state.snapshot().vehicle.as_ref().map(|v| v.riding),
            Some(true)
        );

        let reply =
            keys_reply(&state, &repository, &keys_fields(&["Right:90"]), &options).expect("right");
        assert_eq!(
            parse_keys(&Value::Object(reply)).expect("parse keys").ok,
            true
        );
        assert_eq!(state.snapshot().position.cell, [2, 1]);
        assert_eq!(
            state.snapshot().vehicle.as_ref().map(|v| v.cell),
            Some([2, 1])
        );
        let reply =
            keys_reply(&state, &repository, &keys_fields(&["Right:90"]), &options).expect("right");
        assert_eq!(
            parse_keys(&Value::Object(reply)).expect("parse keys").ok,
            true
        );
        assert_eq!(state.snapshot().position.cell, [3, 1]);

        let error = keys_reply(&state, &repository, &keys_fields(&["Enter"]), &options)
            .expect_err("enter on ship deck is unknown");
        assert!(
            error.to_string().contains("不知道真游戏在船上按确认"),
            "{error}"
        );
        assert_eq!(state.snapshot().position.cell, [3, 1]);
        assert_eq!(
            state.snapshot().vehicle.as_ref().map(|v| v.riding),
            Some(true)
        );
        assert_eq!(
            state.snapshot().vehicle.as_ref().map(|v| v.cell),
            Some([3, 1])
        );
    }

    #[test]
    fn stepping_from_a_ship_onto_land_leaves_the_ship_and_walks_ashore() {
        let (repository, _) = repository_and_data();
        let state = state_at(
            6,
            [3, 1],
            FieldStateOptions {
                layer: Some(0),
                vehicle: Some(VehicleState {
                    kind: VehicleKind::Ship,
                    map_id: 6,
                    cell: [3, 1],
                    riding: true,
                    enabled: None,
                    transportation_id: None,
                }),
                ..FieldStateOptions::default()
            },
        );
        let reply = keys_reply(
            &state,
            &repository,
            &keys_fields(&["Right:90"]),
            &options(200),
        )
        .expect("right");
        assert_eq!(
            parse_keys(&Value::Object(reply)).expect("parse keys").ok,
            true
        );
        assert_eq!(state.snapshot().position.cell, [4, 1]);
        assert_eq!(
            state.snapshot().vehicle.as_ref().map(|v| v.riding),
            Some(false)
        );
        assert_eq!(
            state.snapshot().vehicle.as_ref().map(|v| v.cell),
            Some([3, 1])
        );
    }

    #[test]
    fn a_field_confirm_does_not_dismount_a_riding_chocobo_while_a_battle_is_open() {
        let (repository, _) = repository_and_data();
        let state = state_at(
            5,
            [1, 1],
            FieldStateOptions {
                vehicle: Some(VehicleState {
                    kind: VehicleKind::Chocobo,
                    map_id: 5,
                    cell: [1, 1],
                    riding: true,
                    enabled: None,
                    transportation_id: None,
                }),
                ..FieldStateOptions::default()
            },
        );
        state.set_scene(GameScene::Battle);
        let reply = keys_reply(&state, &repository, &keys_fields(&["Enter"]), &options(200))
            .expect("enter");
        assert_eq!(
            parse_keys(&Value::Object(reply)).expect("parse keys").ok,
            true
        );
        assert_eq!(
            state.snapshot().vehicle.as_ref().map(|v| v.riding),
            Some(true)
        );
        assert_eq!(state.snapshot().position.cell, [1, 1]);
    }

    #[test]
    fn a_direction_tap_turns_first_and_invalid_holds_are_rejected() {
        let (repository, _) = repository_and_data();
        let state = state_at(
            5,
            [1, 1],
            FieldStateOptions {
                facing: Facing::Up,
                ..FieldStateOptions::default()
            },
        );
        let options = options(200);
        let reply =
            keys_reply(&state, &repository, &keys_fields(&["Right:60"]), &options).expect("turn");
        assert_eq!(
            parse_keys(&Value::Object(reply)).expect("parse keys").ok,
            true
        );
        assert_eq!(state.snapshot().position.cell, [1, 1]);
        assert_eq!(state.snapshot().position.facing, Facing::Right);

        let reply =
            keys_reply(&state, &repository, &keys_fields(&["Right:90"]), &options).expect("step");
        assert_eq!(
            parse_keys(&Value::Object(reply)).expect("parse keys").ok,
            true
        );
        assert_eq!(state.snapshot().position.cell, [2, 1]);

        let error = keys_reply(&state, &repository, &keys_fields(&["Right"]), &options)
            .expect_err("default hold 70 is unconfirmed");
        assert!(
            error.to_string().contains("按键时长 70 ms")
                && error.to_string().contains(":60 或 :90"),
            "{error}"
        );
        let error = keys_reply(&state, &repository, &keys_fields(&["Right:75"]), &options)
            .expect_err("hold 75 is unconfirmed");
        assert!(error.to_string().contains("按键时长 75 ms"), "{error}");
        let error = keys_reply(&state, &repository, &keys_fields(&["Right:abc"]), &options)
            .expect_err("non-integer hold");
        assert!(
            error
                .to_string()
                .contains("方向键时长不是非负整数：Right:abc"),
            "{error}"
        );
        let error = keys_reply(&state, &repository, &keys_fields(&["Jump"]), &options)
            .expect_err("unsupported key");
        assert!(
            error.to_string().contains("假游戏还不支持按键 Jump"),
            "{error}"
        );
    }

    #[test]
    fn stepping_onto_a_waiting_chocobo_mounts_it_without_pressing_confirm() {
        let (repository, _) = repository_and_data();
        let state = state_at(
            5,
            [1, 1],
            FieldStateOptions {
                vehicle: Some(VehicleState {
                    kind: VehicleKind::Chocobo,
                    map_id: 5,
                    cell: [2, 1],
                    riding: false,
                    enabled: None,
                    transportation_id: None,
                }),
                ..FieldStateOptions::default()
            },
        );
        let reply = keys_reply(
            &state,
            &repository,
            &keys_fields(&["Right:90"]),
            &options(200),
        )
        .expect("step");
        assert_eq!(
            parse_keys(&Value::Object(reply)).expect("parse keys").ok,
            true
        );
        assert_eq!(state.snapshot().position.cell, [2, 1]);
        assert_eq!(
            state.snapshot().vehicle.as_ref().map(|v| v.riding),
            Some(true)
        );
    }

    #[test]
    fn a_chest_cell_is_solid_and_cannot_be_walked_onto() {
        let (repository, _) = repository_and_data();
        let state = state_at(2, [2, 1], FieldStateOptions::default());
        let reply = walk_reply(
            &state,
            &repository,
            &fields(json!({ "to": [1, 1] })),
            &options(200),
        )
        .expect("walk");
        let walked = parse_walk_result(&Value::Object(reply)).expect("parse walk");
        assert_eq!(walked.reason.as_deref(), Some("no_path"));
    }

    #[test]
    fn collision_and_entities_replies_keep_typescript_key_orders() {
        let (repository, _) = repository_and_data();
        let state = state_at(5, [1, 1], FieldStateOptions::default());
        let collision = collision_reply(&state, &repository);
        assert_eq!(
            serde_json::to_string(&Value::Object(collision)).expect("json"),
            r#"{"ok":true,"collision":{"name":"Map_TestCorridor","searchLayer":1,"playerCell":[1,1],"layers":[{"name":"GroundCollision","rows":["1111111","1000001","1111111"]}]}}"#
        );

        let state = state_at(2, [2, 1], FieldStateOptions::default());
        let value = Value::Object(entities_reply(&state, &repository));
        let body = value.get("entities").expect("entities");
        assert_eq!(body.get("total"), Some(&json!(8)));
        let rows = body
            .get("entities")
            .and_then(Value::as_array)
            .expect("entity rows");
        for row in rows {
            let kind = row.get("kind").and_then(Value::as_str).unwrap_or("");
            let keys: Vec<&str> = row
                .as_object()
                .map(|object| object.keys().map(String::as_str).collect())
                .unwrap_or_default();
            let expected: Vec<&str> = match kind {
                "Event" | "Npc" | "DefaultEntity" | "RelayInteraction" => vec![
                    "kind", "class", "name", "cell", "active", "myLayer", "id", "script",
                ],
                "TresureBox" => vec![
                    "kind",
                    "class",
                    "name",
                    "cell",
                    "active",
                    "myLayer",
                    "content",
                    "num",
                    "flag",
                    "hidden",
                    "treasureType",
                    "opened",
                ],
                "GotoMap" => vec![
                    "kind", "class", "name", "cell", "active", "myLayer", "toMap",
                ],
                "SavePoint" | "RestorePoint" => {
                    vec!["kind", "class", "name", "cell", "active", "myLayer", "id"]
                }
                "ToLayer" => vec![
                    "kind", "class", "name", "cell", "active", "myLayer", "layer",
                ],
                other => panic!("unexpected entity kind {other}"),
            };
            assert_eq!(keys, expected, "kind {kind}");
        }
        let first = &rows[0];
        assert_eq!(first.get("kind"), Some(&json!("Event")));
        assert_eq!(first.get("cell"), Some(&json!([2, 3])));
        assert_eq!(first.get("myLayer"), Some(&json!(10)));
        assert_eq!(first.get("script"), Some(&json!(1)));
    }

    // --- NPC door fixture (the non-full-game case of test/io/sim/npc-doors.test.ts) ---

    static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new(label: &str) -> Self {
            let id = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "ffpr-sim-field-{label}-{}-{id}",
                std::process::id()
            ));
            fs::create_dir_all(&path).expect("create temp dir");
            Self { path }
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn write_json(path: &std::path::Path, value: &Value) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("mkdir");
        }
        fs::write(
            path,
            format!(
                "{}\n",
                serde_json::to_string_pretty(value).expect("serialize fixture")
            ),
        )
        .expect("write fixture json");
    }

    fn raw_script(name: &str, segments: Value, mnemonics: Vec<Value>) -> Value {
        json!({
            "Name": name,
            "Segments": segments,
            "Mnemonics": mnemonics
        })
    }

    fn instruction(
        mnemonic: &str,
        type_value: i64,
        label: &str,
        i_values: &[i64],
        s_values: &[&str],
    ) -> Value {
        json!({
            "label": label,
            "mnemonic": mnemonic,
            "type": type_value,
            "comment": "",
            "operands": {
                "iValues": i_values,
                "rValues": [],
                "sValues": s_values
            }
        })
    }

    fn npc_door_fixture() -> (TempDir, GameRepository, ffpr_data::FlagGraph) {
        let temp = TempDir::new("npc-doors");
        let export_root = temp.path.join("game-export");
        let files_root = export_root.join("ff1").join("export");
        let master_dir = files_root.join("Data").join("Master");
        let message_dir = files_root.join("Data").join("Message");
        let hall_script_dir = files_root
            .join("Res")
            .join("Map")
            .join("Map_TestHall")
            .join("Map_TestHall");
        let maps_dir = temp
            .path
            .join("knowledge")
            .join("ff1")
            .join("files")
            .join("maps");
        let static_dir = temp.path.join("knowledge").join("ff1").join("static");
        for dir in [
            &master_dir,
            &message_dir,
            &hall_script_dir,
            &maps_dir,
            &static_dir,
        ] {
            fs::create_dir_all(dir).expect("mkdir fixture");
        }
        write_json(
            &files_root.join("manifest.json"),
            &json!({
                "tool": "ffpr-export",
                "toolVersion": "0.0.0-test",
                "command": "export",
                "status": "completed",
                "game": { "id": "ff1" },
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
            "id,script_name\n4001,sc_npc_test_hall\n4002,sc_npc_test_ambiguous\n4003,sc_npc_test_guard\n",
        )
        .expect("script.csv");
        fs::write(
            message_dir.join("system_zhc.txt"),
            "MSG_SYSTEM_099\t是\nMSG_SYSTEM_100\t否\n",
        )
        .expect("system messages");
        fs::write(
            message_dir.join("story_mes_zhc.txt"),
            "TEST_HALL_ASK\t你是新手吗？\nTEST_HALL_WELCOME\t请进！\nTEST_HALL_KICK\t请出去！\nTEST_HALL_ALREADY\t欢迎再来。\nTEST_GUARD_OPEN\t门已打开。\n",
        )
        .expect("story messages");

        let full_choice = raw_script(
            "sc_npc_test_hall",
            json!([
                { "Label": "Main", "EntryPoint": 0, "Count": 16 },
                { "Label": "HideDoor1", "EntryPoint": 16, "Count": 3 },
                { "Label": "HideDoor2", "EntryPoint": 19, "Count": 3 }
            ]),
            vec![
                instruction("Nop", 1, "Main", &[], &[]),
                instruction(
                    "Branch",
                    1,
                    "",
                    &[1, 1, 14],
                    &["ScenarioFlag3", "＝", "imm"],
                ),
                instruction("Msg", 1, "", &[], &["TEST_HALL_ASK"]),
                instruction("Select", 1, "", &[0, 0], &[]),
                instruction(
                    "Branch",
                    1,
                    "",
                    &[0, 1, 11],
                    &["MessageSelection", "＝", "imm"],
                ),
                instruction("Msg", 1, "", &[], &["TEST_HALL_WELCOME"]),
                instruction("SetPuppet", 1, "", &[0, 40, 16], &[]),
                instruction("SetPuppet", 1, "", &[1, 41, 19], &[]),
                instruction("ExecPuppet", 1, "", &[0], &[]),
                instruction("SetFlag", 1, "", &[1], &["ScenarioFlag3"]),
                instruction("Exit", 1, "", &[], &[]),
                instruction("Msg", 1, "", &[], &["TEST_HALL_KICK"]),
                instruction("ChangeMap", 1, "", &[51, 2], &[]),
                instruction("Exit", 1, "", &[], &[]),
                instruction("Msg", 1, "", &[], &["TEST_HALL_ALREADY"]),
                instruction("Exit", 1, "", &[], &[]),
                instruction("Nop", 2, "HideDoor1", &[], &[]),
                instruction("Hide", 2, "", &[], &[]),
                instruction("Exit", 2, "", &[], &[]),
                instruction("Nop", 2, "HideDoor2", &[], &[]),
                instruction("Hide", 2, "", &[], &[]),
                instruction("Exit", 2, "", &[], &[]),
            ],
        );
        let ambiguous = raw_script(
            "sc_npc_test_ambiguous",
            json!([
                { "Label": "Main", "EntryPoint": 0, "Count": 11 },
                { "Label": "HideDoor", "EntryPoint": 11, "Count": 3 }
            ]),
            vec![
                instruction("Nop", 1, "Main", &[], &[]),
                instruction("Select", 1, "", &[0, 0], &[]),
                instruction(
                    "Branch",
                    1,
                    "",
                    &[0, 1, 7],
                    &["MessageSelection", "＝", "imm"],
                ),
                instruction("SetPuppet", 1, "", &[0, 42, 11], &[]),
                instruction("ExecPuppet", 1, "", &[0], &[]),
                instruction("Exit", 1, "", &[], &[]),
                instruction("Nop", 1, "", &[], &[]),
                instruction("SetPuppet", 1, "", &[0, 42, 11], &[]),
                instruction("ExecPuppet", 1, "", &[0], &[]),
                instruction("Exit", 1, "", &[], &[]),
                instruction("Exit", 1, "", &[], &[]),
                instruction("Nop", 2, "HideDoor", &[], &[]),
                instruction("Hide", 2, "", &[], &[]),
                instruction("Exit", 2, "", &[], &[]),
            ],
        );
        let no_choice = raw_script(
            "sc_npc_test_guard",
            json!([
                { "Label": "Main", "EntryPoint": 0, "Count": 6 },
                { "Label": "HideGate", "EntryPoint": 6, "Count": 3 }
            ]),
            vec![
                instruction("Nop", 1, "Main", &[], &[]),
                instruction("Msg", 1, "", &[], &["TEST_GUARD_OPEN"]),
                instruction("SetPuppet", 1, "", &[0, 45, 6], &[]),
                instruction("ExecPuppet", 1, "", &[0], &[]),
                instruction("SetFlag", 1, "", &[2], &["ScenarioFlag3"]),
                instruction("Exit", 1, "", &[], &[]),
                instruction("Nop", 2, "HideGate", &[], &[]),
                instruction("Hide", 2, "", &[], &[]),
                instruction("Exit", 2, "", &[], &[]),
            ],
        );
        write_json(&hall_script_dir.join("sc_npc_test_hall.json"), &full_choice);
        write_json(
            &hall_script_dir.join("sc_npc_test_ambiguous.json"),
            &ambiguous,
        );
        write_json(&hall_script_dir.join("sc_npc_test_guard.json"), &no_choice);

        write_json(
            &maps_dir.join("50.json"),
            &json!({
                "id": 50,
                "name": "Map_TestHall",
                "title": { "ja": "テスト館", "en": "Test Hall", "zhc": "测试馆" },
                "packageName": "Map_TestHall",
                "assetName": "map_test_hall",
                "titleKey": "TEST_HALL",
                "areaId": 50,
                "saveAvailable": true,
                "width": 8,
                "height": 6,
                "chests": [],
                "exits": [],
                "events": [],
                "jumps": [],
                "npcs": [
                    {
                        "cell": [2, 1],
                        "name": "测试接待员",
                        "objectType": 6,
                        "file": "entity_default.json",
                        "entityId": 8,
                        "messageKey": null,
                        "scriptId": 4001,
                        "shopId": null,
                        "acceptActionDirection": 15
                    },
                    {
                        "cell": [6, 1],
                        "name": "测试模糊员",
                        "objectType": 6,
                        "file": "entity_default.json",
                        "entityId": 9,
                        "messageKey": null,
                        "scriptId": 4002,
                        "shopId": null,
                        "acceptActionDirection": 15
                    },
                    {
                        "cell": [5, 1],
                        "name": "测试卫兵",
                        "objectType": 6,
                        "file": "entity_default.json",
                        "entityId": 10,
                        "messageKey": null,
                        "scriptId": 4003,
                        "shopId": null,
                        "acceptActionDirection": 15
                    }
                ],
                "hiddenItems": [],
                "hiddenItemSkipped": 0,
                "savePoints": [],
                "restorePoints": [],
                "moveAreas": [],
                "collision": [
                    {
                        "name": "GroundCollision",
                        "width": 8,
                        "height": 6,
                        "rows": ["11111111", "10000001", "11111001", "10000001", "10000001", "11111111"]
                    }
                ],
                "damage": [],
                "hiddenPassages": [],
                "toLayers": [],
                "unresolved": [],
                "solids": [
                    { "entityId": 40, "cell": [4, 3], "name": "测试柜台门上", "objectType": 5, "scriptId": 0, "file": "entity_default.json", "layer": "entity_default" },
                    { "entityId": 41, "cell": [4, 4], "name": "测试柜台门下", "objectType": 5, "scriptId": 0, "file": "entity_default.json", "layer": "entity_default" },
                    { "entityId": 42, "cell": [6, 3], "name": "测试未知门", "objectType": 5, "scriptId": 0, "file": "entity_default.json", "layer": "entity_default" },
                    { "entityId": 45, "cell": [5, 3], "name": "测试卫兵门", "objectType": 5, "scriptId": 0, "file": "entity_default.json", "layer": "entity_default" }
                ],
                "doors": [
                    {
                        "door": { "entityId": 40, "cell": [4, 3], "name": "测试柜台门上" },
                        "switch": null,
                        "scriptId": 4001,
                        "scriptName": "sc_npc_test_hall",
                        "self": false
                    },
                    {
                        "door": { "entityId": 41, "cell": [4, 4], "name": "测试柜台门下" },
                        "switch": null,
                        "scriptId": 4001,
                        "scriptName": "sc_npc_test_hall",
                        "self": false
                    },
                    {
                        "door": { "entityId": 42, "cell": [6, 3], "name": "测试未知门" },
                        "switch": null,
                        "scriptId": 4002,
                        "scriptName": "sc_npc_test_ambiguous",
                        "self": false
                    },
                    {
                        "door": { "entityId": 45, "cell": [5, 3], "name": "测试卫兵门" },
                        "switch": null,
                        "scriptId": 4003,
                        "scriptName": "sc_npc_test_guard",
                        "self": false
                    }
                ]
            }),
        );
        write_json(
            &maps_dir.join("51.json"),
            &json!({
                "id": 51,
                "name": "Map_Outside",
                "title": { "ja": "外", "en": "Outside", "zhc": "外面" },
                "packageName": "Map_Outside",
                "assetName": "map_outside",
                "titleKey": "TEST_OUTSIDE",
                "areaId": 51,
                "saveAvailable": true,
                "width": 4,
                "height": 4,
                "chests": [],
                "exits": [],
                "events": [],
                "jumps": [],
                "npcs": [],
                "hiddenItems": [],
                "hiddenItemSkipped": 0,
                "savePoints": [],
                "restorePoints": [],
                "moveAreas": [],
                "points": [{ "id": 2, "name": "馆外落点", "cell": [1, 1], "layer": 1 }],
                "collision": [
                    {
                        "name": "GroundCollision",
                        "width": 4,
                        "height": 4,
                        "rows": ["1111", "1001", "1001", "1111"]
                    }
                ],
                "damage": [],
                "hiddenPassages": [],
                "toLayers": [],
                "unresolved": []
            }),
        );
        write_json(
            &temp
                .path
                .join("knowledge")
                .join("ff1")
                .join("files")
                .join("items.json"),
            &json!({ "items": [] }),
        );
        write_json(
            &temp
                .path
                .join("knowledge")
                .join("ff1")
                .join("files")
                .join("summary.json"),
            &json!({ "game": "ff1", "maps": 2 }),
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
                &static_dir.join(format!("{name}.json")),
                &json!({ "game": "ff1", "table": name, "rows": [] }),
            );
        }
        let export = export_root.to_string_lossy().into_owned();
        let deps = temp.path.to_string_lossy().into_owned();
        let env = Env::from_pairs([
            ("FFPR_DEPS", deps.as_str()),
            ("FFPR_GAME_EXPORT", export.as_str()),
        ]);
        let data = load_game_data("ff1", &env).expect("npc door fixture data");
        let graph = load_flag_graph("ff1", &env).expect("npc door fixture graph");
        let repository = GameRepository::new(data, Some(env));
        (temp, repository, graph)
    }

    #[tokio::test]
    async fn npc_script_doors_are_solid_before_talk_and_ambiguous_doors_stay_passable() {
        let (_temp, repository, _graph) = npc_door_fixture();
        repository.prepare(None).await.expect("prepare fixture");
        let state = state_at(
            50,
            [3, 3],
            FieldStateOptions {
                layer: Some(1),
                facing: Facing::Right,
                ..FieldStateOptions::default()
            },
        );
        let door = repository.can_walk(50, [4, 3], Some(1), Some(&state));
        assert_eq!(door.walkable, false);
        assert!(
            door.reason
                .as_deref()
                .is_some_and(|text| text.contains("测试柜台门上")),
            "{:?}",
            door.reason
        );
        assert_eq!(
            repository
                .can_walk(50, [4, 4], Some(1), Some(&state))
                .walkable,
            false
        );
        assert_eq!(
            repository
                .can_walk(50, [5, 3], Some(1), Some(&state))
                .walkable,
            false
        );
        assert_eq!(
            repository
                .can_walk(50, [6, 3], Some(1), Some(&state))
                .walkable,
            true,
            "107 确定不了的门（两条分支都隐藏）保持乐观处理，不变成墙"
        );
        let entities =
            parse_entities(&Value::Object(entities_reply(&state, &repository))).expect("entities");
        assert!(
            entities.entities.iter().any(|entity| {
                entity.kind.as_deref() == Some("RelayInteraction") && entity.cell == Some([2, 2])
            }),
            "柜台格应作为 RelayInteraction 暴露"
        );
        let mut kinds: Vec<String> = entities
            .entities
            .iter()
            .filter_map(|entity| entity.kind.clone())
            .collect();
        kinds.sort();
        assert_eq!(
            kinds,
            vec![
                "DefaultEntity",
                "DefaultEntity",
                "DefaultEntity",
                "DefaultEntity",
                "Npc",
                "Npc",
                "Npc",
                "RelayInteraction",
            ]
        );
    }
}
