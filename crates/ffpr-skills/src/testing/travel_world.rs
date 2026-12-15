//! A scripted GameIO whose party moves along invented routes, for travel execution tests.
//!
//! Corresponds to TypeScript `test/fixtures/skills/travel/fake-world.ts`.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use ffpr_data::Cell;
use ffpr_io::{Fields, GameIoError, Reply, Vehicle};
use serde_json::{Map, Value, json};

use super::pilot::{FakePilot, FakeReply};
use super::travel_maps::travel_collision_rows;
use crate::move_::{MoveMode, NavigateArrived, NavigateResult, NavigateTally};
use crate::travel::TravelWalk;

/// Builds a `pos` reply for one map and cell, merged with `fields`.
pub fn pos_reply(map: i64, cell: Cell, fields: Value) -> Reply {
    let mut pos = Map::new();
    pos.insert("map".to_owned(), json!(map));
    pos.insert("cell".to_owned(), json!(cell));
    pos.insert("state".to_owned(), json!("Player"));
    pos.insert("moving".to_owned(), json!(false));
    if let Some(extra) = fields.as_object() {
        for (key, value) in extra {
            pos.insert(key.clone(), value.clone());
        }
    }
    let mut reply = Map::new();
    reply.insert("ok".to_owned(), json!(true));
    reply.insert("pos".to_owned(), Value::Object(pos));
    reply
}

fn collision_reply(map_id: i64, player_cell: Cell) -> Reply {
    let layers = match travel_collision_rows(map_id) {
        None => Vec::new(),
        Some(rows) => vec![json!({ "name": "GroundCollision", "rows": rows })],
    };
    value_reply(json!({
        "ok": true,
        "collision": {
            "name": null,
            "searchLayer": 1,
            "playerCell": player_cell,
            "layers": layers,
        },
    }))
}

fn value_reply(value: Value) -> Reply {
    match value {
        Value::Object(map) => map,
        _ => Map::new(),
    }
}

fn reply_result(value: Value) -> Result<Reply, GameIoError> {
    Ok(value_reply(value))
}

/// Mutable simulated game state backing [`TravelPilot`].
#[derive(Debug, Clone, PartialEq)]
pub struct TravelState {
    pub map: i64,
    pub cell: Cell,
    /// A stale cell `pos` keeps reporting after a map change until the next collision read.
    pub pos_lag: Option<Cell>,
    pub move_state: String,
    pub ready: bool,
    pub vehicles: Vec<Vehicle>,
    /// Facing used by faceAndConfirm; absent means the reply leaves it out.
    pub dir: Option<String>,
}

impl TravelState {
    /// Creates a walking, ready state with no vehicles.
    pub fn new(map: i64, cell: Cell) -> Self {
        Self {
            map,
            cell,
            pos_lag: None,
            move_state: String::new(),
            ready: true,
            vehicles: Vec::new(),
            dir: None,
        }
    }
}

/// One scripted walk route step from one cell to another.
#[derive(Debug, Clone, PartialEq)]
pub struct RouteStep {
    pub map: i64,
    pub cell: Cell,
    /// `Some(false)` means the walk reached the exit but no map change happened.
    pub entered: Option<bool>,
    /// The ride state after entering this cell; absent leaves it unchanged.
    pub riding: Option<String>,
    /// What `pos` reports before the collision read catches up with the new map's landing.
    pub stale_pos: Option<Cell>,
}

/// One recorded walk seam call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TravelWalkCall {
    pub map: i64,
    pub goal: Cell,
    pub mode: MoveMode,
}

/// Scripted travel test double: a [`FakePilot`], its state, routes and walk seam.
pub struct TravelPilot {
    pub pilot: FakePilot,
    pub state: Arc<Mutex<TravelState>>,
    routes: Arc<Mutex<HashMap<String, RouteStep>>>,
    calls: Arc<Mutex<Vec<TravelWalkCall>>>,
}

impl TravelPilot {
    pub fn state(&self) -> MutexGuard<'_, TravelState> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn calls(&self) -> Vec<TravelWalkCall> {
        self.calls
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    /// The walk seam bound to this pilot's state, routes and recorded calls.
    pub fn walk<'a>(&self) -> TravelWalk<'a> {
        let state = self.state.clone();
        let routes = self.routes.clone();
        let calls = self.calls.clone();
        TravelWalk::new(move |io, cancel, goal, options| {
            let mode = options.mode.unwrap_or(MoveMode::Walk);
            let state = state.clone();
            let routes = routes.clone();
            let calls = calls.clone();
            Box::pin(async move {
                io.sleep(0, cancel).await?;
                let mut guard = state.lock().unwrap_or_else(PoisonError::into_inner);
                calls
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push(TravelWalkCall {
                        map: guard.map,
                        goal,
                        mode,
                    });
                if mode == MoveMode::Flying {
                    guard.cell = goal;
                    guard.move_state.clear();
                    let map_id = guard.map;
                    drop(guard);
                    return Ok(arrived(map_id, goal, false, "飞到入口附近降落"));
                }
                let step = routes
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .get(&route_key(guard.map, goal))
                    .cloned();
                if let Some(step) = step {
                    guard.cell = goal;
                    if step.entered == Some(false) {
                        let map_id = guard.map;
                        drop(guard);
                        return Ok(arrived(map_id, goal, false, "走到入口却没有换图"));
                    }
                    guard.map = step.map;
                    guard.cell = step.cell;
                    if let Some(stale) = step.stale_pos {
                        guard.pos_lag = Some(stale);
                    }
                    if let Some(riding) = step.riding {
                        guard.move_state = riding;
                    }
                    let map_id = guard.map;
                    let cell = guard.cell;
                    drop(guard);
                    return Ok(arrived(map_id, cell, true, &format!("换到地图 {map_id}")));
                }
                let vehicle = guard
                    .vehicles
                    .iter()
                    .find(|candidate| {
                        candidate.map == Some(guard.map) && candidate.cell == Some(goal)
                    })
                    .cloned();
                let stepped = guard.cell != goal;
                guard.cell = goal;
                if let Some(vehicle) = vehicle {
                    if !stepped {
                        let map_id = guard.map;
                        drop(guard);
                        return Ok(arrived(map_id, goal, false, "走到了交通工具所在的格子"));
                    }
                    apply_vehicle_mount(&mut guard, vehicle.type_name.as_deref());
                    let map_id = guard.map;
                    drop(guard);
                    return Ok(arrived(map_id, goal, false, "上了停在这里的交通工具"));
                }
                let map_id = guard.map;
                drop(guard);
                Ok(arrived(map_id, goal, false, "走到了,没有换图"))
            })
        })
    }
}

fn apply_vehicle_mount(state: &mut TravelState, type_name: Option<&str>) {
    match type_name {
        Some("Ship") => state.move_state = "Ship".to_owned(),
        Some(name) if name.contains("Chocobo") => state.move_state = "Chocobo".to_owned(),
        Some("Drake") => state.move_state = "LowFlying".to_owned(),
        _ => {}
    }
}

fn arrived(map_id: i64, cell: Cell, entered_map: bool, detail: &str) -> NavigateResult {
    NavigateResult::Arrived(NavigateArrived {
        goal: cell,
        map_id,
        cell,
        detail: detail.to_owned(),
        tally: NavigateTally {
            plans: 1,
            turns: 1,
            elapsed_ms: 0.0,
            carries: 0,
            story_stops: 0,
            fight_paused_ms: 0.0,
            story_paused_ms: 0.0,
            story_map_stops: 0,
        },
        events: Vec::new(),
        trigger_cell: None,
        entered_map,
    })
}

/// Route key `map:x,y`.
pub fn route_key(map: i64, cell: Cell) -> String {
    format!("{map}:{},{}", cell[0], cell[1])
}

/// Adds one route step to `routes`.
pub fn add_route(
    routes: &mut HashMap<String, RouteStep>,
    from_map: i64,
    from_cell: Cell,
    to_map: i64,
    to_cell: Cell,
    riding: Option<&str>,
    stale_pos: Option<Cell>,
) {
    routes.insert(
        route_key(from_map, from_cell),
        RouteStep {
            map: to_map,
            cell: to_cell,
            entered: None,
            riding: riding.map(str::to_owned),
            stale_pos,
        },
    );
}

/// Creates a scripted travel pilot for one test.
pub fn travel_pilot(state: TravelState, routes: HashMap<String, RouteStep>) -> TravelPilot {
    let state = Arc::new(Mutex::new(state));
    let routes = Arc::new(Mutex::new(routes));
    let calls: Arc<Mutex<Vec<TravelWalkCall>>> = Arc::new(Mutex::new(Vec::new()));
    let pilot = FakePilot::new();

    {
        let state = state.clone();
        pilot.set_on(
            "pos",
            FakeReply::func(move |_fields| {
                let guard = state.lock().unwrap_or_else(PoisonError::into_inner);
                let mut extra = Map::new();
                if let Some(dir) = &guard.dir {
                    extra.insert("dir".to_owned(), json!(dir));
                }
                Ok(pos_reply(guard.map, guard.cell, Value::Object(extra)))
            }),
        );
    }
    {
        let state = state.clone();
        pilot.set_on(
            "collision",
            FakeReply::func(move |_fields| {
                let mut guard = state.lock().unwrap_or_else(PoisonError::into_inner);
                let reply = collision_reply(guard.map, guard.cell);
                guard.pos_lag = None;
                Ok(reply)
            }),
        );
    }
    {
        let state = state.clone();
        pilot.set_on_query(
            "sample",
            FakeReply::func(move |_fields| {
                let guard = state.lock().unwrap_or_else(PoisonError::into_inner);
                reply_result(json!({
                    "ok": true,
                    "sample": { "field": { "moveState": guard.move_state } },
                }))
            }),
        );
    }
    {
        let state = state.clone();
        pilot.set_on_query(
            "vehicles",
            FakeReply::func(move |_fields| {
                let guard = state.lock().unwrap_or_else(PoisonError::into_inner);
                let list = serde_json::to_value(&guard.vehicles)
                    .unwrap_or_else(|_| Value::Array(Vec::new()));
                reply_result(json!({
                    "ok": true,
                    "vehicles": { "ready": guard.ready, "list": list },
                }))
            }),
        );
    }
    {
        let state = state.clone();
        let routes = routes.clone();
        pilot.set_on(
            "keys",
            FakeReply::func(move |fields: &Fields| {
                let keys: Vec<String> = fields
                    .get("keys")
                    .and_then(Value::as_array)
                    .map(|items| {
                        items
                            .iter()
                            .filter_map(|key| key.as_str().map(str::to_owned))
                            .collect()
                    })
                    .unwrap_or_default();
                let mut guard = state.lock().unwrap_or_else(PoisonError::into_inner);
                for key in keys {
                    let head = key.split(':').next().unwrap_or("");
                    if matches!(head, "Up" | "Down" | "Left" | "Right") {
                        guard.dir = Some(head.to_owned());
                    }
                    if head != "Enter" {
                        continue;
                    }
                    if !guard.move_state.is_empty() && guard.move_state != "Walk" {
                        // Confirm steps off a chocobo/ship; the real game does not dismount on cancel.
                        guard.move_state.clear();
                        continue;
                    }
                    let here = guard
                        .vehicles
                        .iter()
                        .find(|vehicle| {
                            vehicle.map == Some(guard.map) && vehicle.cell == Some(guard.cell)
                        })
                        .cloned();
                    if let Some(here) = here {
                        // A vehicle left under the party is mounted with confirm, not by a
                        // zero-length step.
                        apply_vehicle_mount(&mut guard, here.type_name.as_deref());
                        continue;
                    }
                    let Some(dir) = guard.dir.clone() else {
                        continue;
                    };
                    let target = cell_in_front(guard.cell, &dir);
                    let step = routes
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .get(&route_key(guard.map, target))
                        .cloned();
                    let Some(step) = step else {
                        continue;
                    };
                    if step.entered == Some(false) {
                        continue;
                    }
                    guard.map = step.map;
                    guard.cell = step.cell;
                    if let Some(stale) = step.stale_pos {
                        guard.pos_lag = Some(stale);
                    }
                    if let Some(riding) = step.riding {
                        guard.move_state = riding;
                    }
                }
                reply_result(json!({ "ok": true }))
            }),
        );
    }
    TravelPilot {
        pilot,
        state,
        routes,
        calls,
    }
}

fn cell_in_front(cell: Cell, dir: &str) -> Cell {
    match dir {
        "Up" => [cell[0], cell[1] - 1],
        "Down" => [cell[0], cell[1] + 1],
        "Left" => [cell[0] - 1, cell[1]],
        _ => [cell[0] + 1, cell[1]],
    }
}

/// One parked ship.
pub fn ship(map: i64, cell: Cell, enabled: bool) -> Vehicle {
    Vehicle {
        id: Some(1),
        r#type: Some(2),
        type_name: Some("Ship".to_owned()),
        map: Some(map),
        cell: Some(cell),
        layer: Some(0),
        direction: Some(0),
        enabled: Some(enabled),
        riding: Some(false),
    }
}

/// One parked yellow chocobo.
pub fn chocobo(map: i64, cell: Cell) -> Vehicle {
    Vehicle {
        id: Some(2),
        r#type: Some(9),
        type_name: Some("YellowChocobo".to_owned()),
        map: Some(map),
        cell: Some(cell),
        layer: Some(0),
        direction: Some(0),
        enabled: Some(true),
        riding: Some(false),
    }
}

/// One parked wind drake.
pub fn drake(map: i64, cell: Cell) -> Vehicle {
    Vehicle {
        id: Some(4),
        r#type: Some(7),
        type_name: Some("Drake".to_owned()),
        map: Some(map),
        cell: Some(cell),
        layer: Some(0),
        direction: Some(0),
        enabled: Some(true),
        riding: Some(false),
    }
}
