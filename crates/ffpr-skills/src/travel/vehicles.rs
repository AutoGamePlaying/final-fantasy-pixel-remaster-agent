//! Live vehicle state and the vehicle half of travel (`docs/game-split.md` §2.2 `worldEntrance`
//! and `keepDrake`, §3.1 `flying/landHere/land/board/landingSpots/flyIn`, §3.2
//! `readVehicles/rideState/worldModesFor/worldRide` and `shipApproach/boardingVehicle`, §4
//! `skills/travel/vehicles`). Where a vehicle is parked is always read live; the old
//! `drake.json`/`keepDrake` persistence is not migrated because the `vehicles` reply already
//! carries the drake's cell.
//!
//! Corresponds to TypeScript `src/skills/travel/vehicles.ts`.

use std::collections::{HashMap, HashSet};

use ffpr_data::{
    Cell, CellGrid, CellValue, GameData, WorldMode, cell_key, foot_attribute_id, search,
    terrain_rule, world_mode_of_move_state,
};
use ffpr_io::{GameIO, KeysOptions, Position, Vehicle, create_game_client};
use tokio_util::sync::CancellationToken;

use super::graph::{
    GraphCache, MapWorld, StaticReach, create_graph_cache, is_world_map, map_world, static_reach,
    world_zone_at_cell, world_zone_near,
};
use super::types::{
    BoardFailureReason, BoardOptions, BoardOutcome, Boarding, DismountOutcome, LandFailureReason,
    LandOptions, LandOutcome, ObservedLanding, TravelError, VehicleTable, WorldRide,
};
use crate::move_::{NavigateOptions, navigate};

// Real MoveState names only: the drake flies LowFlying, the airship AirShip.
pub const FLYING_STATES: &[&str] = &["LowFlying", "AirShip"];
/// Foot ids the wind drake may land on. transportation.csv row 4 (type 7, drake) has
/// `landing_group_id` 3, and transportation_group.csv row 3 allows these `typeN` columns; the
/// old {3,4} was only grass/plains and missed forest 6 and the high-bit 44 (foot 12) landing at
/// Walse Tower. 11-23 real LowFlying records landed on foot 3, 4, 6 and 12.
pub const LANDABLE: &[i64] = &[2, 3, 4, 6, 7, 8, 9, 10, 12, 13, 14, 15, 18, 20, 26, 28];
/// How far from an exit a ship may look for a sea cell to dock at (old task 143).
pub const SHIP_APPROACH_RADIUS: i64 = 64;
const RIDE_WAIT_MS: u64 = 2_000;
const RIDE_POLL_MS: u64 = 200;
const LANDING_TIMEOUT_MS: u64 = 4_000;
const LANDING_POLL_MS: u64 = 300;
const LANDING_TRIES: usize = 4;

/// The world-map terrain mode a vehicle crosses, from the bridge's type name (old task 143).
pub fn vehicle_world_mode(vehicle: &Vehicle) -> Option<WorldMode> {
    let raw = vehicle.type_name.as_deref().unwrap_or("");
    let name: String = raw
        .chars()
        .filter(|ch| ch.is_ascii_alphabetic())
        .map(|ch| ch.to_ascii_lowercase())
        .collect();
    if name == "ship" {
        return Some(WorldMode::Ship);
    }
    if name == "chocobo" || name == "yellowchocobo" || name == "boko" {
        return Some(WorldMode::Chocobo);
    }
    if name == "blackchocobo" {
        return Some(WorldMode::BlackChocobo);
    }
    if name == "drake" || name == "lowflying" {
        return Some(WorldMode::Drake);
    }
    if name == "airship" || name == "specialplane" || name == "plane" {
        return Some(WorldMode::Airship);
    }
    if name == "submarine" {
        return Some(WorldMode::Submarine);
    }
    match vehicle.r#type {
        Some(2) => Some(WorldMode::Ship),
        Some(3 | 8) => Some(WorldMode::Airship),
        Some(6) => Some(WorldMode::Submarine),
        Some(7) => Some(WorldMode::Drake),
        Some(9 | 11) => Some(WorldMode::Chocobo),
        Some(10) => Some(WorldMode::BlackChocobo),
        _ => None,
    }
}

fn error_text(error: &impl std::fmt::Display) -> String {
    error.to_string()
}

/// Ask where the owned vehicles are parked. A bridge without the op is a missing capability,
/// not an empty vehicle list; callers keep the old walking default. 11-12: before the first
/// save the save-data `enable` stays false although the ship is parked next to Tule, so a
/// vehicle whose `map` matches the world map still counts as usable.
pub async fn read_vehicles(io: &dyn GameIO, cancel: &CancellationToken) -> VehicleTable {
    match create_game_client(io, cancel).vehicles().await {
        Ok(reply) => VehicleTable {
            ready: reply.ready,
            available: true,
            list: reply.list,
            detail: None,
        },
        Err(error) => VehicleTable {
            ready: false,
            available: false,
            list: Vec::new(),
            detail: Some(error_text(&error)),
        },
    }
}

/// How the party moves on the field, or "" when walking or the sample cannot be read.
pub async fn ride_state(io: &dyn GameIO, cancel: &CancellationToken) -> String {
    match create_game_client(io, cancel).sample().await {
        Ok(sample) => sample
            .field
            .and_then(|field| field.move_state)
            .unwrap_or_default(),
        Err(_) => String::new(),
    }
}

/// On the wind drake / in the air (old `flying`).
pub async fn flying(io: &dyn GameIO, cancel: &CancellationToken) -> bool {
    let state = ride_state(io, cancel).await;
    FLYING_STATES.contains(&state.as_str())
}

/// The travel mode named by the live ride state; null when it is not a world ride.
pub fn transport_mode_of(state: &str) -> Option<WorldMode> {
    if state.is_empty() {
        return Some(WorldMode::Walk);
    }
    world_mode_of_move_state(state)
}

/// What the party is riding now, or null when the sample cannot be read.
pub async fn current_transport_mode(
    io: &dyn GameIO,
    cancel: &CancellationToken,
) -> Option<WorldMode> {
    match create_game_client(io, cancel).sample().await {
        Ok(sample) => {
            let state = sample
                .field
                .and_then(|field| field.move_state)
                .unwrap_or_default();
            transport_mode_of(&state)
        }
        Err(_) => None,
    }
}

/// Step off the current vehicle with confirm where that is the game's rule (for example a
/// chocobo). Ships are handled by `travel.ts`: sail beside the shore and step onto land instead
/// of pressing Enter at sea (11-11). A ride state that never becomes walking is a failure.
pub async fn dismount(
    io: &dyn GameIO,
    cancel: &CancellationToken,
) -> Result<DismountOutcome, TravelError> {
    let before = ride_state(io, cancel).await;
    if before.is_empty() || before == "Walk" {
        return Ok(DismountOutcome::NotRiding {
            detail: "本来就在步行".to_owned(),
        });
    }
    let pressed = create_game_client(io, cancel)
        .keys(
            &["Enter".to_owned()],
            Some(KeysOptions {
                gap: Some(200),
                via: None,
            }),
        )
        .await?;
    if !pressed.ok {
        return Ok(DismountOutcome::Failed {
            detail: format!(
                "从 {before} 上下来时按确认没成功:{}",
                pressed.error.as_deref().unwrap_or("桥插件没有说明原因")
            ),
        });
    }
    let deadline = io.now() + RIDE_WAIT_MS as f64;
    loop {
        let state = ride_state(io, cancel).await;
        if state.is_empty() || state == "Walk" {
            return Ok(DismountOutcome::Walking {
                detail: format!("从 {before} 上下来了"),
            });
        }
        if io.now() >= deadline {
            return Ok(DismountOutcome::Failed {
                detail: format!(
                    "在 {before} 上按了确认，但交通方式还是 {}",
                    if state.is_empty() {
                        "读不到"
                    } else {
                        &state
                    }
                ),
            });
        }
        io.sleep(RIDE_POLL_MS, cancel).await?;
    }
}

fn usable_on(vehicle: &Vehicle, map_id: i64) -> bool {
    if vehicle.cell.is_none() {
        return false;
    }
    if vehicle.map.is_some_and(|map| map != map_id) {
        return false;
    }
    if vehicle.enabled == Some(false) && vehicle.map.is_none() {
        return false;
    }
    true
}

/// The surface modes a walking party can use with the vehicles parked on this world map. The
/// caller must have read a ready vehicle table first; a missing/unready reply returns no mode,
/// because assuming a ship would plan a sea route that does not exist.
pub fn surface_world_modes(map_id: i64, vehicles: &VehicleTable) -> Vec<WorldMode> {
    if !vehicles.available || !vehicles.ready {
        return Vec::new();
    }
    let mut modes: Vec<WorldMode> = vec![WorldMode::Walk];
    for vehicle in &vehicles.list {
        if !usable_on(vehicle, map_id) {
            continue;
        }
        let Some(mode) = vehicle_world_mode(vehicle) else {
            continue;
        };
        // 11-23: a landed drake is still a route from a town. Leaving it out made every chapter 3
        // move from Carwen say "没有出口路线" because the party was walking again.
        if matches!(
            mode,
            WorldMode::Ship | WorldMode::Chocobo | WorldMode::BlackChocobo | WorldMode::Drake
        ) && !modes.contains(&mode)
        {
            modes.push(mode);
        }
    }
    modes
}

/// Which world-map terrain grids the live ride state can cross (old task 123).
pub async fn world_modes_for(
    io: &dyn GameIO,
    cancel: &CancellationToken,
    map_id: i64,
    vehicles: &VehicleTable,
) -> Option<Vec<WorldMode>> {
    if !vehicles.available || !vehicles.ready {
        return None;
    }
    let mode = transport_mode_of(&ride_state(io, cancel).await);
    if let Some(mode) = mode
        && mode != WorldMode::Walk
    {
        return Some(vec![WorldMode::Walk, mode]);
    }
    Some(surface_world_modes(map_id, vehicles))
}

/// The modes for a whole route, which may start indoors and enter a world map later. Every
/// world map in the data contributes its parked vehicles; `fromMapId` also contributes real
/// parked vehicles that the bridge reports on the current map. Script-only mount NPCs are absent.
pub async fn route_world_modes(
    io: &dyn GameIO,
    cancel: &CancellationToken,
    data: &GameData,
    vehicles: &VehicleTable,
    from_map_id: Option<i64>,
) -> Option<Vec<WorldMode>> {
    if !vehicles.available || !vehicles.ready {
        return None;
    }
    let mode = transport_mode_of(&ride_state(io, cancel).await);
    if let Some(mode) = mode
        && mode != WorldMode::Walk
    {
        return Some(vec![WorldMode::Walk, mode]);
    }
    let mut modes: Vec<WorldMode> = Vec::new();
    if let Some(from_map_id) = from_map_id {
        for mode in surface_world_modes(from_map_id, vehicles) {
            if !modes.contains(&mode) {
                modes.push(mode);
            }
        }
    }
    for map in &data.maps {
        if map.world.is_none() {
            continue;
        }
        for mode in surface_world_modes(map.id, vehicles) {
            if !modes.contains(&mode) {
                modes.push(mode);
            }
        }
    }
    if modes.is_empty() {
        modes.push(WorldMode::Walk);
    }
    Some(modes)
}

/// 11-11: the opening starts on Boko. The yellow chocobo crosses the same land as walking and
/// the game dismounts it at a town/dungeon entrance, so route it as walking. A ship is sailed
/// to a shore; an unrecognised ride stops instead of guessing how to leave it.
pub async fn world_ride(io: &dyn GameIO, cancel: &CancellationToken) -> WorldRide {
    let state = ride_state(io, cancel).await;
    let Some(mode) = transport_mode_of(&state) else {
        return WorldRide {
            flying: false,
            mode: WorldMode::Walk,
            stop: Some(format!(
                "现在在真机 MoveState {state} 上，出行不能把它当成世界地图载具"
            )),
        };
    };
    if matches!(mode, WorldMode::Drake | WorldMode::Airship) {
        return WorldRide {
            flying: true,
            mode,
            stop: None,
        };
    }
    WorldRide {
        flying: false,
        mode,
        stop: None,
    }
}

/// An entrance (town, castle, dungeon) on the world map at or right next to the goal (old
/// `worldEntrance`). Static exits are enough; the live GotoMap entities add nothing here.
pub fn world_entrance(data: &GameData, map_id: i64, goal: Cell) -> bool {
    data.exits.iter().any(|exit| {
        exit.map_id == map_id
            && (exit.cell[0] - goal[0]).abs() + (exit.cell[1] - goal[1]).abs() <= 1
    })
}

fn same_cell(left: Cell, right: Cell) -> bool {
    left[0] == right[0] && left[1] == right[1]
}

fn cell_text(cell: Option<Cell>) -> String {
    match cell {
        None => "读不到格子".to_owned(),
        Some([x, y]) => format!("({x}, {y})"),
    }
}

fn zone_at(
    world: &MapWorld<'_>,
    map_id: i64,
    cell: Cell,
    modes: &[WorldMode],
    cache: &mut GraphCache,
) -> Option<i32> {
    world_zone_near(world, map_id, cell, modes, cache)
}

/// A real sea/land cell, not an out-of-bounds cell borrowing a neighbour's zone.
fn direct_zone(
    world: &MapWorld<'_>,
    map_id: i64,
    cell: Cell,
    modes: &[WorldMode],
    cache: &mut GraphCache,
) -> Option<i32> {
    world_zone_at_cell(world, map_id, cell, modes, cache)
}

/// The ship cell nearest `exit` that is in the ship's own world block and has walkable land
/// next to it. At Tule the exit is (130,89), land (131,89) is between it and the sea (132,89),
/// so a one-leg walk could not start (11-11). Returns null when the shore or our sea block is
/// not known.
pub fn ship_approach(world: &MapWorld<'_>, map_id: i64, exit: Cell, from: Cell) -> Option<Cell> {
    let mut cache = create_graph_cache();
    ship_approach_cached(world, map_id, exit, from, &mut cache)
}

fn ship_approach_cached(
    world: &MapWorld<'_>,
    map_id: i64,
    exit: Cell,
    from: Cell,
    cache: &mut GraphCache,
) -> Option<Cell> {
    let ship_zone = zone_at(world, map_id, from, &[WorldMode::Ship], cache);
    let exit_walk = zone_at(world, map_id, exit, &[WorldMode::Walk], cache);
    let (Some(ship_zone), Some(exit_walk)) = (ship_zone, exit_walk) else {
        return None;
    };
    for radius in 1..=SHIP_APPROACH_RADIUS {
        for dx in -radius..=radius {
            for dy in -radius..=radius {
                if dx.abs().max(dy.abs()) != radius {
                    continue;
                }
                let cell: Cell = [exit[0] + dx, exit[1] + dy];
                if same_cell(cell, from) {
                    return Some(cell);
                }
                if direct_zone(world, map_id, cell, &[WorldMode::Ship], cache) != Some(ship_zone) {
                    continue;
                }
                let neighbours: [Cell; 4] = [
                    [cell[0] + 1, cell[1]],
                    [cell[0] - 1, cell[1]],
                    [cell[0], cell[1] + 1],
                    [cell[0], cell[1] - 1],
                ];
                if neighbours.iter().any(|&neighbour| {
                    direct_zone(world, map_id, neighbour, &[WorldMode::Walk], cache)
                        == Some(exit_walk)
                }) {
                    return Some(cell);
                }
            }
        }
    }
    None
}

fn ship_has_walkable_shore(
    world: &MapWorld<'_>,
    map_id: i64,
    from: Cell,
    ship_cell: Cell,
    cache: &mut GraphCache,
) -> bool {
    let Some(walk_zone) = zone_at(world, map_id, from, &[WorldMode::Walk], cache) else {
        return false;
    };
    if direct_zone(world, map_id, ship_cell, &[WorldMode::Walk], cache) == Some(walk_zone) {
        return true;
    }
    let neighbours: [Cell; 4] = [
        [ship_cell[0] + 1, ship_cell[1]],
        [ship_cell[0] - 1, ship_cell[1]],
        [ship_cell[0], ship_cell[1] + 1],
        [ship_cell[0], ship_cell[1] - 1],
    ];
    neighbours
        .iter()
        .any(|&cell| direct_zone(world, map_id, cell, &[WorldMode::Walk], cache) == Some(walk_zone))
}

/// Pick the vehicle to board when `exit` is not walk-reachable (old task 143). A ship must be
/// in a sea block that can dock at this exit and have a shore the party can walk to; a chocobo
/// is standing on a reachable land cell. Ships win ties because the story's sea routes are the
/// ones with a dock.
pub fn boarding_candidate(
    world: &MapWorld<'_>,
    map_id: i64,
    from: Cell,
    exit: Cell,
    vehicles: &VehicleTable,
    ship_only: bool,
) -> Option<Boarding> {
    let mut cache = create_graph_cache();
    boarding_candidate_cached(world, map_id, from, exit, vehicles, ship_only, &mut cache)
}

fn boarding_candidate_cached(
    world: &MapWorld<'_>,
    map_id: i64,
    from: Cell,
    exit: Cell,
    vehicles: &VehicleTable,
    ship_only: bool,
    cache: &mut GraphCache,
) -> Option<Boarding> {
    if !is_world_map(world, map_id) || !vehicles.available || !vehicles.ready {
        return None;
    }
    let walk = static_reach(
        world,
        map_id,
        ObservedLanding {
            cell: from,
            layer: None,
        },
        exit,
        None,
        cache,
    );
    if !matches!(walk, StaticReach::Unreachable) {
        return None;
    }
    let walk_zone = zone_at(world, map_id, from, &[WorldMode::Walk], cache);
    let mut best: Option<Boarding> = None;
    let mut best_rank: i64 = i64::MAX;
    let mut best_distance: i64 = i64::MAX;
    for vehicle in &vehicles.list {
        if !usable_on(vehicle, map_id) {
            continue;
        }
        let Some(cell) = vehicle.cell else {
            continue;
        };
        let Some(mode) = vehicle_world_mode(vehicle) else {
            continue;
        };
        // 11-23: a landed drake/airship is a route from a town, so boarding it is part of the
        // same route. Leaving it out made the planner count the parked drake but the executor
        // only walk, which failed every post-Walse-King move to the tower island.
        if !matches!(
            mode,
            WorldMode::Ship
                | WorldMode::Chocobo
                | WorldMode::BlackChocobo
                | WorldMode::Drake
                | WorldMode::Airship
        ) {
            continue;
        }
        if mode == WorldMode::Ship {
            if !ship_has_walkable_shore(world, map_id, from, cell, cache) {
                continue;
            }
            if !ship_only && ship_approach_cached(world, map_id, exit, cell, cache).is_none() {
                continue;
            }
        } else {
            let Some(walk_zone) = walk_zone else {
                continue;
            };
            if direct_zone(world, map_id, cell, &[WorldMode::Walk], cache) != Some(walk_zone) {
                continue;
            }
            let vehicle_zone = direct_zone(world, map_id, cell, &[mode], cache);
            if vehicle_zone.is_none()
                || vehicle_zone != zone_at(world, map_id, exit, &[mode], cache)
            {
                continue;
            }
        }
        let rank = if mode == WorldMode::Ship { 0 } else { 1 };
        let distance = (from[0] - cell[0]).abs() + (from[1] - cell[1]).abs();
        if rank < best_rank || (rank == best_rank && distance < best_distance) {
            best = Some(Boarding {
                vehicle: vehicle.clone(),
                mode,
                cell,
            });
            best_rank = rank;
            best_distance = distance;
        }
    }
    best
}

fn expected_rides(mode: WorldMode) -> &'static [&'static str] {
    match mode {
        WorldMode::Ship => &["Ship"],
        WorldMode::BlackChocobo => &["BlackChocobo", "YellowChocobo", "Chocobo"],
        WorldMode::Chocobo => &["YellowChocobo", "Chocobo"],
        WorldMode::Drake => &["LowFlying", "HighFlying", "Flying"],
        WorldMode::Airship => &["HighFlying", "Flying"],
        WorldMode::Submarine => &["Submarine"],
        WorldMode::Walk => &["Walk"],
    }
}

fn needs_confirm(mode: WorldMode) -> bool {
    matches!(
        mode,
        WorldMode::Drake | WorldMode::Airship | WorldMode::Submarine
    )
}

async fn wait_for_ride(
    io: &dyn GameIO,
    cancel: &CancellationToken,
    expected: &[&str],
) -> Result<String, TravelError> {
    let deadline = io.now() + RIDE_WAIT_MS as f64;
    loop {
        let state = ride_state(io, cancel).await;
        if expected.contains(&state.as_str()) {
            return Ok(state);
        }
        if io.now() >= deadline {
            return Ok(state);
        }
        io.sleep(RIDE_POLL_MS, cancel).await?;
    }
}

/// Walk onto the vehicle's cell and, for the drake/airship, press confirm. The game itself
/// boards a ship or mounts a chocobo when the party steps on it (11-11). A ride state that
/// never changes is a failure, not a success: the route would otherwise walk on foot while
/// the planner thinks it is sailing.
pub async fn board<'a>(
    io: &'a dyn GameIO,
    cancel: &'a CancellationToken,
    mut options: BoardOptions<'a>,
) -> Result<BoardOutcome, TravelError> {
    let walk_hook = options.walk.take();
    let mut nav = NavigateOptions::new(options.data);
    nav.session = options.session.take();
    nav.say = options.say.take();
    let walked = match &walk_hook {
        Some(walk) => walk.call(io, cancel, options.cell, nav).await?,
        None => navigate(io, cancel, options.cell, nav).await?,
    };
    if walked.kind() == "unknown" {
        return Ok(BoardOutcome::Failed {
            reason: BoardFailureReason::Unreadable,
            cell: walked.cell(),
            detail: walked.detail().to_owned(),
        });
    }
    if walked.kind() != "arrived" {
        return Ok(BoardOutcome::Failed {
            reason: BoardFailureReason::WalkFailed,
            cell: walked.cell(),
            detail: walked.detail().to_owned(),
        });
    }
    let walked_cell = walked.cell();
    if needs_confirm(options.mode) {
        let pressed = create_game_client(io, cancel)
            .keys(
                &["Enter".to_owned()],
                Some(KeysOptions {
                    gap: Some(200),
                    via: None,
                }),
            )
            .await?;
        if !pressed.ok {
            return Ok(BoardOutcome::Failed {
                reason: BoardFailureReason::NoRide,
                cell: walked_cell,
                detail: format!(
                    "在 {} 按确认没成功:{}",
                    cell_text(Some(options.cell)),
                    pressed.error.as_deref().unwrap_or("桥插件没有说明原因")
                ),
            });
        }
    }
    let expected = expected_rides(options.mode);
    let mut state = wait_for_ride(io, cancel, expected).await?;
    if !expected.contains(&state.as_str()) && !needs_confirm(options.mode) {
        // Walking zero cells onto a bird that was left under the party triggers no step, so the
        // auto-mount does not happen; confirm mounts it (the fake game toggles on Enter too).
        let mounted = create_game_client(io, cancel)
            .keys(
                &["Enter".to_owned()],
                Some(KeysOptions {
                    gap: Some(200),
                    via: None,
                }),
            )
            .await?;
        if mounted.ok {
            state = wait_for_ride(io, cancel, expected).await?;
        }
    }
    if !expected.contains(&state.as_str()) {
        return Ok(BoardOutcome::Failed {
            reason: BoardFailureReason::NoRide,
            cell: walked_cell,
            detail: format!(
                "走到了 {},但没有骑上{}(现在是 {})",
                cell_text(Some(options.cell)),
                vehicle_mode_text(options.mode),
                if state.is_empty() { "步行" } else { &state }
            ),
        });
    }
    let after = create_game_client(io, cancel).pos().await?;
    let cell = if after.map.is_none() {
        options.cell
    } else {
        after.cell.unwrap_or(options.cell)
    };
    Ok(BoardOutcome::Boarded {
        mode: options.mode,
        cell,
        ride_state: state,
        detail: format!(
            "在 {} 上了{}",
            cell_text(Some(options.cell)),
            vehicle_mode_text(options.mode)
        ),
    })
}

/// Chinese name of a travel mode.
pub fn vehicle_mode_text(mode: WorldMode) -> &'static str {
    match mode {
        WorldMode::Ship => "船",
        WorldMode::Chocobo | WorldMode::BlackChocobo => "陆行鸟",
        WorldMode::Drake => "飞龙",
        WorldMode::Airship => "飞空艇",
        WorldMode::Submarine => "潜水艇",
        WorldMode::Walk => "步行",
    }
}

/// Landable terrain in view: those connected on foot to `near`, nearest by walk first, or all
/// of them nearest to the player first (old `landingSpots`, 10-21: a landing west of Tycoon was
/// cut off from the castle by mountains).
pub fn landing_spots(cells: &CellGrid, near: Option<Cell>) -> Vec<Cell> {
    let [x0, y0] = cells.origin;
    let mut open_ground: Vec<Cell> = Vec::new();
    let mut by_key: HashMap<String, Cell> = HashMap::new();
    for (j, row) in cells.attr.iter().enumerate() {
        for (i, value) in row.iter().enumerate() {
            let Some(number) = *value else {
                continue;
            };
            if !LANDABLE.contains(&foot_attribute_id(i64::from(number))) {
                continue;
            }
            let cell: Cell = [x0 + i as i64, y0 + j as i64];
            open_ground.push(cell);
            by_key.insert(cell_key(cell[0], cell[1]), cell);
        }
    }
    let Some(near) = near else {
        let here = cells.center;
        let mut list = open_ground;
        list.sort_by(|a, b| {
            let da = (a[0] - here[0]).abs() + (a[1] - here[1]).abs();
            let db = (b[0] - here[0]).abs() + (b[1] - here[1]).abs();
            da.cmp(&db)
        });
        return list;
    };
    // Breadth-first from the entrance on foot: the map's key order is the walking distance.
    let mut search_cells = cells.clone();
    search_cells.center = near;
    let cuts: HashSet<String> = HashSet::new();
    let rule = terrain_rule(false, false);
    let walked = search(&search_cells, [-1, -1], &rule, &cuts);
    walked
        .keys()
        .filter_map(|key| by_key.get(key).copied())
        .collect()
}

/// Bring the wind drake down. It lands where its transportation landing group allows, and a
/// landing must be able to walk to the target entrance (10-21: Tycoon's west landing was cut
/// off by mountains). One position read after the key is not enough; the landing animation
/// plays for a second or two.
pub async fn land<'a>(
    io: &'a dyn GameIO,
    cancel: &'a CancellationToken,
    options: LandOptions<'a>,
) -> Result<LandOutcome, TravelError> {
    let LandOptions {
        data,
        mut session,
        near,
        say,
        walk,
    } = options;
    if !flying(io, cancel).await {
        let position = create_game_client(io, cancel).pos().await?;
        return Ok(LandOutcome::Failed {
            reason: LandFailureReason::NotFlying,
            cell: position.cell,
            detail: "现在没有在飞,不用降落".to_owned(),
        });
    }
    let client = create_game_client(io, cancel);
    let cells = match client.cells(Some(8), None).await {
        Ok(cells) => cells,
        Err(error) => {
            return Ok(LandOutcome::Failed {
                reason: LandFailureReason::Unreadable,
                cell: None,
                detail: error_text(&error),
            });
        }
    };
    let (Some(origin), Some(center)) = (cells.origin, cells.center) else {
        return Ok(LandOutcome::Failed {
            reason: LandFailureReason::Unreadable,
            cell: cells.center,
            detail: "读不到降落用的地形".to_owned(),
        });
    };
    if cells.attr.is_empty() {
        return Ok(LandOutcome::Failed {
            reason: LandFailureReason::Unreadable,
            cell: cells.center,
            detail: "读不到降落用的地形".to_owned(),
        });
    }
    let attr: Vec<Vec<CellValue>> = cells
        .attr
        .iter()
        .map(|row| {
            row.iter()
                .map(|value| value.and_then(|number| i32::try_from(number).ok()))
                .collect()
        })
        .collect();
    let grid = CellGrid {
        origin,
        center,
        attr,
        stairs: None,
    };
    let here = center;
    let position = client.pos().await?;
    // An entrance cell is landable terrain but stepping onto it changes the map, so it is never a
    // landing spot: the old {3,4} set hid this because town entrances are attribute 20/2.
    let entrances: HashSet<String> = match position.map {
        None => HashSet::new(),
        Some(map_id) => options
            .data
            .exits
            .iter()
            .filter(|exit| exit.map_id == map_id)
            .map(|exit| cell_key(exit.cell[0], exit.cell[1]))
            .collect(),
    };
    // 11-23: landingSpots uses the bridge foot attribute, which calls foot 10 (mountain) open
    // while the exported world walk grid blocks it. Walse Castle's drake landed on such a cell,
    // then nobody could walk onto it to board. A landing the travel graph cannot walk from is
    // not a landing spot, so keep only world cells its own walk layer marks passable.
    let walk_rows = position
        .map
        .and_then(|map_id| {
            options
                .data
                .maps
                .iter()
                .find(|map| map.id == map_id)
                .map(|map| &map.file)
        })
        .and_then(|file| file.world.as_ref())
        .and_then(|world| world.modes.get(&WorldMode::Walk))
        .map(Vec::as_slice);
    let mut spots: Vec<Cell> = landing_spots(&grid, near)
        .into_iter()
        .filter(|spot| {
            !entrances.contains(&cell_key(spot[0], spot[1])) && walkable_landing(walk_rows, *spot)
        })
        .collect();
    if near.is_none() && spots.iter().any(|spot| same_cell(*spot, here)) {
        let mut reordered = vec![here];
        reordered.extend(spots.into_iter().filter(|spot| !same_cell(*spot, here)));
        spots = reordered;
    }
    for spot in spots.into_iter().take(LANDING_TRIES) {
        if !same_cell(spot, here) {
            let mut nav = NavigateOptions::new(data);
            nav.session = session.as_deref_mut();
            nav.mode = Some(crate::move_::MoveMode::Flying);
            nav.say = say.as_ref().map(crate::interact::rebind_say);
            let reached = match &walk {
                Some(walk) => walk.call(io, cancel, spot, nav).await?,
                None => navigate(io, cancel, spot, nav).await?,
            };
            if reached.kind() != "arrived" {
                continue;
            }
        }
        let pressed = client
            .keys(
                &["Enter".to_owned()],
                Some(KeysOptions {
                    gap: Some(200),
                    via: None,
                }),
            )
            .await?;
        if !pressed.ok {
            continue;
        }
        let deadline = io.now() + LANDING_TIMEOUT_MS as f64;
        while io.now() < deadline && flying(io, cancel).await {
            io.sleep(LANDING_POLL_MS, cancel).await?;
        }
        if flying(io, cancel).await {
            continue;
        }
        let position: Position = client.pos().await?;
        return Ok(LandOutcome::Landed {
            cell: position.cell,
            detail: format!("降落了,在 {}", cell_text(position.cell)),
        });
    }
    let detail = match near {
        None => "附近 8 格内找不到能降落的地形,飞到开阔的平地上再试".to_owned(),
        Some(near) => format!("附近 8 格内找不到能走到 {} 的降落点", cell_text(Some(near))),
    };
    Ok(LandOutcome::Failed {
        reason: LandFailureReason::NoSpot,
        cell: Some(here),
        detail,
    })
}

fn walkable_landing(rows: Option<&[String]>, spot: Cell) -> bool {
    let Some(rows) = rows else {
        return true;
    };
    let (Ok(y), Ok(x)) = (usize::try_from(spot[1]), usize::try_from(spot[0])) else {
        return false;
    };
    let Some(row) = rows.get(y) else {
        return false;
    };
    if row.is_ascii() {
        row.as_bytes().get(x) == Some(&b'1')
    } else {
        row.encode_utf16().nth(x) == Some(u16::from(b'1'))
    }
}

/// The map graph for a world map, for callers that need the static zones.
pub fn static_world(data: &GameData) -> MapWorld<'_> {
    map_world(data, &[], &[])
}

/// The zone of a world cell, exposed for diagnostics and tests.
pub fn world_mode_zone(
    data: &GameData,
    map_id: i64,
    cell: Cell,
    modes: &[WorldMode],
) -> Option<i32> {
    let world = map_world(data, &[], &[]);
    let mut cache = create_graph_cache();
    zone_at(&world, map_id, cell, modes, &mut cache)
}

/// A short structured description for `planVehicleStatus`-style diagnostics.
pub fn describe_vehicles(table: &VehicleTable) -> String {
    if !table.available {
        return format!(
            "读不到交通工具:{}",
            table.detail.as_deref().unwrap_or("桥插件没有这个能力")
        );
    }
    if !table.ready {
        return "交通工具还没准备好(标题画面或存档载入中)".to_owned();
    }
    if table.list.is_empty() {
        return "没有可用交通工具".to_owned();
    }
    table
        .list
        .iter()
        .map(|vehicle| {
            let mode = vehicle_world_mode(vehicle);
            let where_text = if vehicle.map.is_none() || vehicle.cell.is_none() {
                "位置读不到".to_owned()
            } else {
                format!(
                    "地图 {} {}",
                    vehicle.map.unwrap_or_default(),
                    cell_text(vehicle.cell)
                )
            };
            let name = vehicle
                .type_name
                .clone()
                .or_else(|| mode.map(|mode| mode.as_str().to_owned()))
                .unwrap_or_else(|| "交通工具".to_owned());
            format!(
                "{name} {where_text}{}",
                if vehicle.riding == Some(true) {
                    " (骑着)"
                } else {
                    ""
                }
            )
        })
        .collect::<Vec<_>>()
        .join("、")
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use ffpr_data::{Cell, CellGrid, WorldMode};
    use ffpr_io::{GameIoError, Reply};
    use serde_json::json;
    use tokio_util::sync::CancellationToken;

    use super::{
        board, boarding_candidate, land, landing_spots, read_vehicles, route_world_modes,
        ship_approach, surface_world_modes, vehicle_world_mode, world_entrance, world_modes_for,
        world_ride,
    };
    use crate::testing::pilot::FakeReply;
    use crate::testing::travel_maps::travel_game_data;
    use crate::testing::travel_world::{TravelState, chocobo, drake, ship, travel_pilot};
    use crate::travel::types::{
        BoardOptions, BoardOutcome, LandOptions, LandOutcome, VehicleTable,
    };

    fn value_reply(value: serde_json::Value) -> Reply {
        match value {
            serde_json::Value::Object(map) => map,
            _ => serde_json::Map::new(),
        }
    }

    fn sample(move_state: &str) -> Reply {
        value_reply(json!({
            "ok": true,
            "sample": { "field": { "moveState": move_state } },
        }))
    }

    fn cells_reply(center: Cell, rows: &[Vec<i64>]) -> Reply {
        let origin = [center[0] - 2, center[1] - 2];
        value_reply(json!({
            "ok": true,
            "cells": {
                "center": center,
                "at": center,
                "origin": origin,
                "attr": rows,
            },
        }))
    }

    #[test]
    fn a_ship_parked_on_the_current_world_map_counts_even_before_the_first_save() {
        let table = VehicleTable {
            ready: true,
            available: true,
            list: vec![ship(1, [2, 0], false)],
            detail: None,
        };
        assert_eq!(
            surface_world_modes(1, &table),
            vec![WorldMode::Walk, WorldMode::Ship]
        );
        assert_eq!(surface_world_modes(2, &table), vec![WorldMode::Walk]);
    }

    #[test]
    fn a_landed_drake_is_still_a_route_from_a_town() {
        let table = VehicleTable {
            ready: true,
            available: true,
            list: vec![drake(1, [2, 0])],
            detail: None,
        };
        assert_eq!(
            surface_world_modes(1, &table),
            vec![WorldMode::Walk, WorldMode::Drake]
        );
        assert_eq!(surface_world_modes(2, &table), vec![WorldMode::Walk]);
    }

    #[tokio::test]
    async fn a_vehicle_table_that_is_not_ready_or_not_available_never_invents_a_ship() {
        let cancel = CancellationToken::new();
        let not_ready = VehicleTable {
            ready: false,
            available: true,
            list: vec![ship(1, [2, 0], true)],
            detail: None,
        };
        let unavailable = VehicleTable {
            ready: false,
            available: false,
            list: Vec::new(),
            detail: Some("没有 vehicles".to_owned()),
        };
        let mut state = TravelState::new(1, [0, 0]);
        state.ready = false;
        let script = travel_pilot(state, HashMap::new());
        assert!(surface_world_modes(1, &not_ready).is_empty());
        assert!(surface_world_modes(1, &unavailable).is_empty());
        assert_eq!(
            world_modes_for(&script.pilot, &cancel, 1, &unavailable).await,
            None
        );
    }

    #[tokio::test]
    async fn the_live_ride_state_decides_which_world_terrain_the_route_may_cross() {
        let cancel = CancellationToken::new();
        let cases: [(&str, [WorldMode; 2]); 5] = [
            ("LowFlying", [WorldMode::Walk, WorldMode::Drake]),
            ("AirShip", [WorldMode::Walk, WorldMode::Airship]),
            ("Chocobo", [WorldMode::Walk, WorldMode::Chocobo]),
            ("Ship", [WorldMode::Walk, WorldMode::Ship]),
            ("", [WorldMode::Walk, WorldMode::Ship]),
        ];
        for (state_text, expected) in cases {
            let mut state = TravelState::new(1, [0, 0]);
            state.move_state = state_text.to_owned();
            state.vehicles = vec![ship(1, [2, 0], false)];
            let script = travel_pilot(state, HashMap::new());
            let table = read_vehicles(&script.pilot, &cancel).await;
            assert_eq!(
                world_modes_for(&script.pilot, &cancel, 1, &table).await,
                Some(expected.to_vec())
            );
        }
    }

    #[tokio::test]
    async fn read_vehicles_reports_a_missing_bridge_capability_instead_of_inventing_an_empty_list()
    {
        let cancel = CancellationToken::new();
        let mut state = TravelState::new(1, [0, 0]);
        state.ready = false;
        let script = travel_pilot(state, HashMap::new());
        script.pilot.set_on_query(
            "vehicles",
            FakeReply::func(|_fields| Err(GameIoError::new("没有 vehicles 能力"))),
        );
        let table = read_vehicles(&script.pilot, &cancel).await;
        assert!(!table.available);
        assert!(table.detail.unwrap_or_default().contains("vehicles"));
    }

    #[test]
    fn a_ship_must_be_able_to_dock_near_the_exit_and_have_a_walkable_shore() {
        let game = travel_game_data();
        let world = super::map_world(&game, &[], &[]);
        let table = VehicleTable {
            ready: true,
            available: true,
            list: vec![ship(1, [2, 0], false)],
            detail: None,
        };
        let boarding = boarding_candidate(&world, 1, [0, 0], [5, 0], &table, false);
        let boarding = boarding.expect("boarding candidate");
        assert_eq!(boarding.mode, WorldMode::Ship);
        assert_eq!(boarding.cell, [2, 0]);
        assert_eq!(ship_approach(&world, 1, [5, 0], [2, 0]), Some([4, 0]));
    }

    #[test]
    fn a_parked_drake_is_picked_when_the_exit_is_unreachable_on_foot() {
        let game = travel_game_data();
        let world = super::map_world(&game, &[], &[]);
        let table = VehicleTable {
            ready: true,
            available: true,
            list: vec![drake(1, [1, 0])],
            detail: None,
        };
        let boarding = boarding_candidate(&world, 1, [0, 0], [5, 0], &table, false);
        let boarding = boarding.expect("boarding candidate");
        assert_eq!(boarding.mode, WorldMode::Drake);
        assert_eq!(boarding.cell, [1, 0]);
    }

    #[test]
    fn a_chocobo_across_the_sea_is_not_picked_as_a_ship_substitute() {
        let game = travel_game_data();
        let world = super::map_world(&game, &[], &[]);
        let table = VehicleTable {
            ready: true,
            available: true,
            list: vec![chocobo(1, [0, 0])],
            detail: None,
        };
        assert_eq!(
            boarding_candidate(&world, 1, [0, 0], [5, 0], &table, false),
            None
        );
    }

    #[test]
    fn world_entrance_sees_the_entry_at_or_next_to_the_goal() {
        let game = travel_game_data();
        assert!(world_entrance(&game, 1, [5, 0]));
        assert!(world_entrance(&game, 1, [4, 0]));
        assert!(!world_entrance(&game, 1, [0, 0]));
    }

    #[tokio::test]
    async fn stepping_onto_a_parked_ship_boards_it_and_confirms_the_ride_state() {
        let cancel = CancellationToken::new();
        let game = travel_game_data();
        let mut state = TravelState::new(1, [0, 0]);
        state.vehicles = vec![ship(1, [2, 0], false)];
        let script = travel_pilot(state, HashMap::new());
        let result = board(
            &script.pilot,
            &cancel,
            BoardOptions {
                data: &game,
                session: None,
                cell: [2, 0],
                mode: WorldMode::Ship,
                say: None,
                walk: Some(script.walk()),
            },
        )
        .await
        .expect("board");
        assert!(matches!(result, BoardOutcome::Boarded { .. }));
        assert_eq!(script.state().move_state, "Ship");
    }

    #[tokio::test]
    async fn a_bird_left_under_the_party_is_mounted_with_confirm_before_moving_on() {
        let cancel = CancellationToken::new();
        let game = travel_game_data();
        let mut state = TravelState::new(33, [0, 0]);
        state.vehicles = vec![chocobo(33, [0, 0])];
        let script = travel_pilot(state, HashMap::new());
        let result = board(
            &script.pilot,
            &cancel,
            BoardOptions {
                data: &game,
                session: None,
                cell: [0, 0],
                mode: WorldMode::Chocobo,
                say: None,
                walk: Some(script.walk()),
            },
        )
        .await
        .expect("board");
        assert!(matches!(result, BoardOutcome::Boarded { .. }));
        assert_eq!(script.state().move_state, "Chocobo");
    }

    #[tokio::test]
    async fn the_drake_lands_on_grass_that_can_walk_to_the_target_entrance() {
        let cancel = CancellationToken::new();
        let game = travel_game_data();
        let mut state = TravelState::new(1, [0, 0]);
        state.move_state = "LowFlying".to_owned();
        let script = travel_pilot(state, HashMap::new());
        let rows: Vec<Vec<i64>> = (0..5).map(|_| vec![3, 3, 3, 3, 3]).collect();
        script.pilot.set_on("cells", cells_reply([0, 0], &rows));
        script.pilot.set_on("keys", json!({ "ok": true }));
        script.pilot.set_on_query(
            "sample",
            vec![
                sample("LowFlying"),
                sample("LowFlying"),
                sample(""),
                sample(""),
            ],
        );
        let result = land(
            &script.pilot,
            &cancel,
            LandOptions {
                data: &game,
                session: None,
                near: Some([0, 0]),
                say: None,
                walk: Some(script.walk()),
            },
        )
        .await
        .expect("land");
        match result {
            LandOutcome::Landed { cell, .. } => assert_eq!(cell, Some([0, 0])),
            other => panic!("expected landed, got {other:?}"),
        }
    }

    #[test]
    fn landing_spots_only_offers_grass_connected_on_foot_to_the_entrance() {
        let cells = CellGrid {
            origin: [0, 0],
            center: [0, 0],
            attr: vec![vec![Some(0), Some(3), Some(6), Some(44), Some(19), Some(4)]],
            stairs: None,
        };
        assert_eq!(
            landing_spots(&cells, Some([0, 0])),
            vec![[1, 0], [2, 0], [3, 0]]
        );
        assert_eq!(
            landing_spots(&cells, None),
            vec![[1, 0], [2, 0], [3, 0], [5, 0]]
        );
    }

    #[test]
    fn the_live_boko_type_is_a_chocobo_even_when_it_is_disabled_off_map() {
        let mut vehicle = chocobo(-1, [20, 30]);
        vehicle.r#type = Some(11);
        vehicle.type_name = Some("Boko".to_owned());
        vehicle.enabled = Some(false);
        assert_eq!(vehicle_world_mode(&vehicle), Some(WorldMode::Chocobo));
    }

    #[tokio::test]
    async fn a_new_game_on_the_yellow_bird_recognizes_the_real_chocobo_state() {
        let cancel = CancellationToken::new();
        let mut state = TravelState::new(1, [0, 0]);
        state.move_state = "Chocobo".to_owned();
        let script = travel_pilot(state, HashMap::new());
        let ride = world_ride(&script.pilot, &cancel).await;
        assert_eq!(
            ride,
            crate::travel::types::WorldRide {
                flying: false,
                mode: WorldMode::Chocobo,
                stop: None,
            }
        );
    }

    #[tokio::test]
    async fn a_chocobo_parked_on_the_current_map_adds_its_mode_to_the_route() {
        let cancel = CancellationToken::new();
        let game = travel_game_data();
        let mut state = TravelState::new(1, [0, 0]);
        state.vehicles = vec![chocobo(1, [2, 0])];
        let script = travel_pilot(state, HashMap::new());
        let table = read_vehicles(&script.pilot, &cancel).await;
        assert_eq!(
            route_world_modes(&script.pilot, &cancel, &game, &table, Some(1)).await,
            Some(vec![WorldMode::Walk, WorldMode::Chocobo])
        );
    }

    #[tokio::test]
    async fn a_ride_state_travel_cannot_leave_stops_the_route_instead_of_guessing() {
        let cancel = CancellationToken::new();
        let mut state = TravelState::new(1, [0, 0]);
        state.move_state = "Submarine".to_owned();
        let script = travel_pilot(state, HashMap::new());
        let ride = world_ride(&script.pilot, &cancel).await;
        assert!(ride.stop.unwrap_or_default().contains("Submarine"));
    }
}
