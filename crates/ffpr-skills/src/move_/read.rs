//! Reads one move's live position and map features (`docs/game-split.md` §3.1 `blockingCells`,
//! `landingCells`, `collisionLayer` and §5 task B). Static features come from the map file that
//! `ffpr-data` supplies; every live read is kept in this move's [`MoveSession`], never in an
//! atlas. A reply that cannot be read becomes `unknown`, distinct from a disconnected goal.
//!
//! Corresponds to TypeScript `src/skills/move/read.ts`.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};

use ffpr_data::{
    Cell, CellGrid, CellValue, DangerCell, GameMap, LayerChange, OPEN, ObservedMove, OrderedMap,
    PassageCell, Transition, cell_key, danger_cells_from_map, entity_layer, has_terrain,
    jump_moves, jumps_from_observed, layered_grid, map_by_id, passage_cells_from_map, path_toward,
    terrain_rule, world_point,
};
use ffpr_io::{Collision, GameClient, GameEntity, GameIO, Position, create_game_client};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use super::session::{create_move_session, world_cuts};
use super::types::{
    IndoorMapFeatures, LiveMapGrid, LiveWorldGrid, MapLanding, MoveError, MoveMapFeatures,
    MoveMode, MoveSession, MoveUnknownReason, PlanStart, PositionUnreadableReason,
    ReadFeaturesOptions, ReadMapFeaturesResult, ReadPositionOptions, ReadPositionResult,
    WorldMapFeatures, WorldWindowBounds,
};

const DEFAULT_WORLD_RADIUS: i64 = 24;
const MAX_WORLD_RADIUS: i64 = 24;
const DEFAULT_MAX_WORLD_WINDOWS: usize = 40;
const DEFAULT_POSITION_TIMEOUT_MS: u64 = 3_000;
const DEFAULT_POSITION_POLL_MS: u64 = 150;
const DEFAULT_STABLE_READS: usize = 2;
const ENTITY_QUERY_MAX: u64 = 400;

/*
 * 11-10: Fire-Powered Ship 270's sliding floor is an entity, not a collision change. A map is
 * marked as moving in this move's session so its refusals are treated as a snapshot rather than
 * a permanent wall (the old MOVING_GIMMICK_WORDS list).
 */
const MOVING_GIMMICK_WORDS: &[&str] = &["滑动地板", "移动平台", "Gimmick"];

#[derive(Debug, Clone, Copy)]
enum UnknownFeatureKind {
    Cells,
    Collision,
    Entities,
}

fn clamp_radius(value: Option<i64>) -> u64 {
    match value {
        None => DEFAULT_WORLD_RADIUS as u64,
        Some(v) => v.clamp(1, MAX_WORLD_RADIUS) as u64,
    }
}

fn window_limit(value: Option<i64>) -> usize {
    match value {
        None => DEFAULT_MAX_WORLD_WINDOWS,
        Some(v) => v.max(1) as usize,
    }
}

/// Polls for a stable live position: the same map and cell, not moving, read `stable_reads` times
/// in a row. A movement or map fade is a changing read, not a position to plan from.
pub async fn read_position(
    io: &dyn GameIO,
    cancel: &CancellationToken,
    options: ReadPositionOptions,
) -> Result<ReadPositionResult, MoveError> {
    let client = create_game_client(io, cancel);
    let timeout_ms = options.timeout_ms.unwrap_or(DEFAULT_POSITION_TIMEOUT_MS);
    let poll_ms = options.poll_ms.unwrap_or(DEFAULT_POSITION_POLL_MS).max(1);
    let stable_reads = options.stable_reads.unwrap_or(DEFAULT_STABLE_READS).max(1);
    let deadline = io.now() + timeout_ms as f64;
    let mut last: Option<Position> = None;
    let mut last_key: Option<String> = None;
    let mut stable: usize = 0;
    let mut detail = "还没读到位置".to_owned();

    loop {
        match client.pos().await {
            Ok(position) => {
                if let (Some(map), Some(cell)) = (position.map, position.cell)
                    && !position.moving
                {
                    let key = format!("{map}:{},{}", cell[0], cell[1]);
                    stable = if last_key.as_deref() == Some(key.as_str()) {
                        stable + 1
                    } else {
                        1
                    };
                    last_key = Some(key);
                    if stable >= stable_reads {
                        return Ok(ReadPositionResult::Ready { position });
                    }
                    last = Some(position);
                } else {
                    last_key = None;
                    stable = 0;
                    detail = if position.map.is_none() {
                        "位置回复里没有地图号".to_owned()
                    } else if position.cell.is_none() {
                        "位置回复里没有格子".to_owned()
                    } else {
                        "人物还在格与格之间移动".to_owned()
                    };
                    last = Some(position);
                }
            }
            Err(error) => {
                last_key = None;
                stable = 0;
                detail = error.to_string();
            }
        }
        if io.now() >= deadline {
            return Ok(ReadPositionResult::Unknown {
                reason: PositionUnreadableReason::new(detail),
                position: last,
            });
        }
        io.sleep(poll_ms, cancel).await?;
    }
}

/// Reads the current map's live features and keeps the raw replies in this move's session.
pub async fn read_map_features(
    io: &dyn GameIO,
    cancel: &CancellationToken,
    options: ReadFeaturesOptions<'_>,
) -> Result<ReadMapFeaturesResult, MoveError> {
    let client = create_game_client(io, cancel);
    let mut throwaway = create_move_session();
    let session = options.session.unwrap_or(&mut throwaway);

    let position = match read_position(io, cancel, ReadPositionOptions::default()).await? {
        ReadPositionResult::Ready { position } => position,
        ReadPositionResult::Unknown { reason, .. } => {
            return Ok(ReadMapFeaturesResult::Unknown {
                map_id: options.expected_map_id,
                reason: reason.into(),
            });
        }
    };
    let Some(map_id) = position.map else {
        return Ok(ReadMapFeaturesResult::Unknown {
            map_id: options.expected_map_id,
            reason: MoveUnknownReason::PositionUnreadable {
                detail: "位置回复里没有地图号".to_owned(),
            },
        });
    };
    if let Some(expected) = options.expected_map_id
        && expected != map_id
    {
        return Ok(ReadMapFeaturesResult::Unknown {
            map_id: Some(map_id),
            reason: MoveUnknownReason::MapMismatch {
                expected,
                actual: Some(map_id),
            },
        });
    }

    let static_map = map_by_id(options.data, map_id);
    let Some(map) = static_map.value else {
        return Ok(ReadMapFeaturesResult::Unknown {
            map_id: Some(map_id),
            reason: MoveUnknownReason::StaticMapMissing {
                map_id,
                detail: static_map
                    .reason
                    .unwrap_or_else(|| format!("没有地图 {map_id} 的静态数据")),
            },
        });
    };

    let radius = clamp_radius(options.world_radius);
    let cells = match client.cells(Some(radius), None).await {
        Ok(cells) => cells,
        Err(error) => {
            return Ok(unknown_feature(
                Some(map_id),
                UnknownFeatureKind::Cells,
                error.to_string(),
            ));
        }
    };
    let Some(start) = cells.center.or(position.cell) else {
        return Ok(unknown_feature(
            Some(map_id),
            UnknownFeatureKind::Cells,
            "地形回复里没有中心格".to_owned(),
        ));
    };
    let Some(grid) = cell_grid_of(cells.origin, start, &cells.attr) else {
        return Ok(unknown_feature(
            Some(map_id),
            UnknownFeatureKind::Cells,
            "地形回复里没有可用的 origin/attr".to_owned(),
        ));
    };

    let world = map.world.is_some() || has_terrain(&grid);
    if world {
        return read_world_features(
            client,
            map_id,
            &map,
            position,
            start,
            grid,
            session,
            WorldReadConfig {
                mode: options.mode,
                world_radius: options.world_radius,
                max_world_windows: options.max_world_windows,
                goal: options.goal,
            },
        )
        .await;
    }
    read_indoor_features(client, map_id, &map, position, session).await
}

struct WorldReadConfig {
    mode: Option<MoveMode>,
    world_radius: Option<i64>,
    max_world_windows: Option<i64>,
    goal: Option<Cell>,
}

fn unknown_feature(
    map_id: Option<i64>,
    kind: UnknownFeatureKind,
    detail: String,
) -> ReadMapFeaturesResult {
    let reason = match kind {
        UnknownFeatureKind::Cells => MoveUnknownReason::CellsUnreadable { detail },
        UnknownFeatureKind::Collision => MoveUnknownReason::CollisionUnreadable { detail },
        UnknownFeatureKind::Entities => MoveUnknownReason::EntitiesUnreadable { detail },
    };
    ReadMapFeaturesResult::Unknown { map_id, reason }
}

fn cell_grid_of(origin: Option<Cell>, center: Cell, attr: &[Vec<Option<i64>>]) -> Option<CellGrid> {
    let origin = origin?;
    if attr.is_empty() {
        return None;
    }
    let converted = attr
        .iter()
        .map(|row| {
            row.iter()
                .map(|value| value.and_then(|v| i32::try_from(v).ok()))
                .collect()
        })
        .collect();
    Some(CellGrid {
        origin,
        center,
        attr: converted,
        stairs: None,
    })
}

#[allow(clippy::too_many_arguments)]
async fn read_world_features(
    client: GameClient<'_>,
    map_id: i64,
    map: &GameMap,
    position: Position,
    start: Cell,
    initial: CellGrid,
    session: &mut MoveSession,
    config: WorldReadConfig,
) -> Result<ReadMapFeaturesResult, MoveError> {
    let live_entities = match client.entities("GotoMap", Some(300)).await {
        Ok(reply) => reply.entities,
        Err(error) => {
            return Ok(unknown_feature(
                Some(map_id),
                UnknownFeatureKind::Entities,
                error.to_string(),
            ));
        }
    };
    // 11-23: a flying drake crosses an arrival point on the world map. Blocking every
    // worldExits point made North Mountain's (226,40) wall off the only way south, so the plan
    // stopped at (231,63). Only live GotoMap objects are closed in the air.
    let mode = config.mode.unwrap_or(MoveMode::Walk);
    let entrances = if mode == MoveMode::Flying {
        Vec::new()
    } else {
        let mut raw_entrances: Vec<Cell> = live_entities
            .iter()
            .filter_map(|entity| {
                if entity.active != Some(false) {
                    entity.cell
                } else {
                    None
                }
            })
            .collect();
        raw_entrances.extend(static_world_entrances(map));
        unique_cells(&raw_entrances)
    };

    let cuts = world_cuts(session, map_id);
    let mut terrain = session
        .live_grids
        .get_mut(&map_id)
        .and_then(|live| live.world.take())
        .unwrap_or_else(|| empty_world_grid(&initial));
    merge_world_window(&mut terrain, &initial);
    let live_entry = session.live_grids.entry(map_id).insert_entry(LiveMapGrid {
        map_id,
        world: Some(terrain),
        collision: None,
        entities: live_entities,
        grid: None,
    });
    let terrain = live_entry
        .into_mut()
        .world
        .get_or_insert_with(|| empty_world_grid(&initial));

    let radius = clamp_radius(config.world_radius);
    let limit = window_limit(config.max_world_windows);
    let rule = terrain_rule(mode == MoveMode::Ship, mode == MoveMode::Flying);
    let mut windows_read: usize = 1;

    let build_route_grid = |terrain: &LiveWorldGrid| {
        let merged = grid_from_world(terrain, start);
        without_entrances(merged, &entrances, config.goal)
    };
    let mut path = match config.goal {
        None => Vec::new(),
        Some(goal) => path_toward(&build_route_grid(terrain), goal, &rule, &cuts)?,
    };
    let mut failed_window: Option<String> = None;

    while let Some(goal) = config.goal {
        if last_cell(&path) == Some(goal) || windows_read >= limit {
            break;
        }
        let centers = window_centers(terrain, start, goal, limit - windows_read, radius as i64);
        let Some(&center) = centers.first() else {
            break;
        };
        match client.cells(Some(radius), Some(center)).await {
            Ok(reply) => {
                let Some(window) =
                    cell_grid_of(reply.origin, reply.center.unwrap_or(center), &reply.attr)
                else {
                    failed_window = Some("地形窗口回复里没有可用的 origin/attr".to_owned());
                    break;
                };
                merge_world_window(terrain, &window);
                windows_read += 1;
                match path_toward(&build_route_grid(terrain), goal, &rule, &cuts) {
                    Ok(next_path) => path = next_path,
                    Err(error) => {
                        failed_window = Some(error.to_string());
                        break;
                    }
                }
            }
            Err(error) => {
                failed_window = Some(error.to_string());
                break;
            }
        }
    }

    if let Some(goal) = config.goal
        && last_cell(&path) != Some(goal)
        && let Some(failed) = failed_window
    {
        return Ok(unknown_feature(
            Some(map_id),
            UnknownFeatureKind::Cells,
            format!("读到第 {} 个世界窗口时失败：{failed}", windows_read + 1),
        ));
    }

    let final_grid = build_route_grid(terrain);
    let features = WorldMapFeatures {
        map_id,
        position,
        start: PlanStart {
            cell: start,
            layer: None,
        },
        grid: final_grid,
        blocked: Vec::new(),
        entrances,
        events: HashSet::new(),
        landings: Vec::new(),
        moving_gimmick: false,
        windows_read,
    };
    Ok(ReadMapFeaturesResult::Features(MoveMapFeatures::World(
        Box::new(features),
    )))
}

async fn read_indoor_features(
    client: GameClient<'_>,
    map_id: i64,
    map: &GameMap,
    position: Position,
    session: &mut MoveSession,
) -> Result<ReadMapFeaturesResult, MoveError> {
    let collision = match client.collision().await {
        Ok(collision) => collision,
        Err(error) => {
            return Ok(unknown_feature(
                Some(map_id),
                UnknownFeatureKind::Collision,
                error.to_string(),
            ));
        }
    };
    if collision.layers.is_empty() || collision.player_cell.is_none() {
        return Ok(unknown_feature(
            Some(map_id),
            UnknownFeatureKind::Collision,
            "碰撞回复里没有层或玩家格子".to_owned(),
        ));
    }
    let entities = match client.entities("All", Some(ENTITY_QUERY_MAX)).await {
        Ok(reply) => reply.entities,
        Err(error) => {
            return Ok(unknown_feature(
                Some(map_id),
                UnknownFeatureKind::Entities,
                error.to_string(),
            ));
        }
    };
    session.live_grids.insert(
        map_id,
        LiveMapGrid {
            map_id,
            world: None,
            collision: Some(collision.clone()),
            entities: entities.clone(),
            grid: None,
        },
    );

    let mut blocked: OrderedMap<String, Cell> = OrderedMap::new();
    let mut entrances: OrderedMap<String, Cell> = OrderedMap::new();
    // 11-24 live (task 101): seed live `events` with non-solid step triggers only, never with
    // `solid: true` events or `map.solids` (eventCellsFromMap keeps solids optimistic for static
    // region graphs only). Otherwise a solid DefaultEntity overrides live collision=1 back to 0.
    let mut events = step_event_cells_from_map(map);
    let mut transitions: Vec<Transition> = map
        .to_layers
        .iter()
        .map(|layer| {
            Transition::Change(LayerChange {
                cell: layer.cell,
                to: layer.layer.and_then(|value| i32::try_from(value).ok()),
            })
        })
        .collect();
    let mut dangers: Vec<DangerCell> = danger_cells_from_map(map);
    let passages: Vec<PassageCell> = passage_cells_from_map(map);
    let mut landings: OrderedMap<String, MapLanding> = OrderedMap::new();

    for entity in &entities {
        // None means the bridge could not read the flag; only an explicit false hides the entity.
        if entity.active == Some(false) {
            continue;
        }
        let Some(cell) = entity.cell else {
            continue;
        };
        let key = cell_key(cell[0], cell[1]);
        let kind = entity_kind(entity);
        if kind.contains("gotomap") {
            entrances.insert(key.clone(), cell);
            blocked.insert(key, cell);
            continue;
        }
        if kind.contains("tolayer") {
            transitions.push(Transition::Change(LayerChange {
                cell,
                to: entity.layer.and_then(|value| i32::try_from(value).ok()),
            }));
            continue;
        }
        if kind.contains("pointin") {
            if entity.name.as_deref().unwrap_or("").contains("落下点") {
                continue;
            }
            let my_layer = entity.my_layer.map_or(Value::Null, Value::from);
            landings.insert(
                key,
                MapLanding {
                    cell,
                    layer: entity_layer(&my_layer),
                },
            );
            continue;
        }
        if kind.contains("event") {
            if is_solid_map_entity(map, entity, cell) {
                blocked.insert(key.clone(), cell);
                events.remove(&key);
            } else {
                events.insert(key);
            }
            if is_conveyor_event(entity.name.as_deref()) {
                // 11-09: the same conveyor/current cell on another floor is ordinary floor.
                let my_layer = entity.my_layer.map_or(Value::Null, Value::from);
                dangers.push(DangerCell {
                    cell,
                    layer: entity_layer(&my_layer),
                });
            }
            continue;
        }
        // 11-24 live (task 101): the bridge reports Tiled object_type 5/10 solid events and door
        // collisions as DefaultEntity / DefaultAnimEntity rather than Event (map 198 sc_e_0013 at
        // (20,11)). Match active live entities against static solid metadata regardless of Event kind.
        if can_be_solid_map_entity(&kind) && is_solid_map_entity(map, entity, cell) {
            blocked.insert(key.clone(), cell);
            events.remove(&key);
            continue;
        }
        if is_blocking_entity(&kind) {
            blocked.insert(key, cell);
        }
    }

    let moving_gimmick = entities.iter().any(is_moving_gimmick_entity);
    if moving_gimmick {
        session.moving_gimmicks.insert(map_id);
    }

    let blocked_cells: Vec<Cell> = blocked.values().copied().collect();
    let observed = session
        .observations
        .get(&map_id)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let walkable = walkable_test(&collision, &blocked_cells);
    let observed_jump_candidates: Vec<ObservedMove> = observed
        .iter()
        .filter(|observed_move| {
            observed_move.kind.as_deref() != Some("jump") && observed_move.how.contains("调查后跳")
        })
        .cloned()
        .collect();
    let observed_jumps = jumps_from_observed(&observed_jump_candidates, walkable);
    let mut jumps = map.jumps.clone();
    jumps.extend(observed_jumps);
    let mut moves = observed.to_vec();
    moves.extend(jump_moves(&jumps));

    let collision_with_passages = json!({
        "name": collision.name,
        "searchLayer": collision.search_layer,
        "playerCell": collision.player_cell,
        "layers": collision.layers,
        "passages": passages,
    });
    let Some(grid) = layered_grid(
        &collision_with_passages,
        &blocked_cells,
        &transitions,
        &moves,
        &dangers,
        &events,
    )?
    else {
        return Ok(unknown_feature(
            Some(map_id),
            UnknownFeatureKind::Collision,
            "碰撞回复不能构成分层网格".to_owned(),
        ));
    };

    session.live_grids.insert(
        map_id,
        LiveMapGrid {
            map_id,
            world: None,
            collision: Some(collision),
            entities,
            grid: Some(grid.clone()),
        },
    );

    let start = PlanStart {
        cell: grid.center,
        layer: Some(grid.z),
    };
    let features = IndoorMapFeatures {
        map_id,
        position,
        start,
        grid,
        jumps,
        blocked: blocked_cells,
        entrances: entrances.values().copied().collect(),
        events,
        landings: landings.values().copied().collect(),
        moving_gimmick,
        windows_read: 1,
    };
    Ok(ReadMapFeaturesResult::Features(MoveMapFeatures::Indoor(
        Box::new(features),
    )))
}

/// Static world arrival cells, from `ffpr-data`'s world points and world exits.
fn static_world_entrances(map: &GameMap) -> Vec<Cell> {
    let Some(world) = map.world.as_ref() else {
        return Vec::new();
    };
    let mut cells = Vec::new();
    for exit in &map.world_exits {
        if let Some(cell) = world_point(world, exit.point) {
            cells.push(cell);
        }
    }
    cells
}

fn entity_kind(entity: &GameEntity) -> String {
    let raw = entity
        .kind
        .as_deref()
        .or(entity.class.as_deref())
        .unwrap_or("");
    raw.strip_suffix("Property").unwrap_or(raw).to_lowercase()
}

/// Step-trigger cells only: solid events and door collisions are checked against live entities.
fn step_event_cells_from_map(map: &GameMap) -> HashSet<String> {
    let mut out = HashSet::new();
    for event in &map.events {
        if event.solid == Some(Some(true)) {
            continue;
        }
        if let Some(cell) = event.cell {
            out.insert(cell_key(cell[0], cell[1]));
        }
    }
    out
}

/// Non-NPC live kinds that may carry a static `solid: true` event or `map.solids` collider.
fn can_be_solid_map_entity(kind: &str) -> bool {
    !kind.contains("npc") && !kind.contains("tileanim") && !kind.contains("effect")
}

fn is_solid_map_entity(map: &GameMap, entity: &GameEntity, cell: Cell) -> bool {
    let matches_id = |id: Option<i64>| entity.id.is_none() || id.is_none() || id == entity.id;
    if map.events.iter().any(|event| {
        event.solid == Some(Some(true)) && event.cell == Some(cell) && matches_id(event.entity_id)
    }) {
        return true;
    }
    map.solids
        .as_deref()
        .unwrap_or(&[])
        .iter()
        .any(|solid| solid.cell == cell && matches_id(solid.entity_id))
}

fn is_blocking_entity(kind: &str) -> bool {
    // A plain NPC is not a wall for a planned route: the Tule alley NPC stands on the only cell
    // into the barrel alcove and the old run walked through (11-11, 30 (45,37)). Counters and
    // treasure boxes still block; they are the objects a station must face from outside.
    kind.contains("tresurebox") || kind.contains("treasure") || kind.contains("relayinteraction")
}

fn is_conveyor_event(name: Option<&str>) -> bool {
    name.is_some_and(|text| text.contains("流される"))
}

fn is_moving_gimmick_entity(entity: &GameEntity) -> bool {
    let words = format!(
        "{} {} {}",
        entity.name.as_deref().unwrap_or(""),
        entity.kind.as_deref().unwrap_or(""),
        entity.class.as_deref().unwrap_or(""),
    )
    .to_lowercase();
    MOVING_GIMMICK_WORDS
        .iter()
        .any(|word| words.contains(&word.to_lowercase()))
}

fn walkable_test<'a>(collision: &'a Collision, blocked: &[Cell]) -> impl Fn(Cell) -> bool + 'a {
    let occupied: HashSet<String> = blocked
        .iter()
        .map(|cell| cell_key(cell[0], cell[1]))
        .collect();
    move |cell: Cell| {
        if occupied.contains(&cell_key(cell[0], cell[1])) {
            return false;
        }
        let (Ok(x), Ok(y)) = (usize::try_from(cell[0]), usize::try_from(cell[1])) else {
            return false;
        };
        collision.layers.iter().any(|layer| {
            layer
                .rows
                .get(y)
                .and_then(|row| row.chars().nth(x))
                .is_some_and(|ch| {
                    let mut buf = [0u8; 4];
                    let text = ch.encode_utf8(&mut buf);
                    OPEN.contains(&&*text)
                })
        })
    }
}

fn unique_cells(cells: &[Cell]) -> Vec<Cell> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for &cell in cells {
        let key = cell_key(cell[0], cell[1]);
        if seen.insert(key) {
            out.push(cell);
        }
    }
    out
}

fn empty_world_grid(cells: &CellGrid) -> LiveWorldGrid {
    LiveWorldGrid {
        cells: HashMap::new(),
        min_x: cells.origin[0],
        max_x: cells.origin[0] - 1,
        min_y: cells.origin[1],
        max_y: cells.origin[1] - 1,
        known: Vec::new(),
    }
}

/// Adds one live window to the move's terrain, overwriting the cells it covers.
fn merge_world_window(terrain: &mut LiveWorldGrid, grid: &CellGrid) {
    let [x0, y0] = grid.origin;
    let mut max_x = x0 - 1;
    let mut max_y = y0 - 1;
    for (j, row) in grid.attr.iter().enumerate() {
        for (i, &value) in row.iter().enumerate() {
            let x = x0 + i as i64;
            let y = y0 + j as i64;
            terrain.cells.insert(cell_key(x, y), value);
            if x < terrain.min_x {
                terrain.min_x = x;
            }
            if x > terrain.max_x {
                terrain.max_x = x;
            }
            if y < terrain.min_y {
                terrain.min_y = y;
            }
            if y > terrain.max_y {
                terrain.max_y = y;
            }
            if x > max_x {
                max_x = x;
            }
            if y > max_y {
                max_y = y;
            }
        }
    }
    if !grid.attr.is_empty() {
        terrain.known.push(WorldWindowBounds {
            min_x: x0,
            max_x,
            min_y: y0,
            max_y,
        });
    }
}

fn grid_from_world(terrain: &LiveWorldGrid, center: Cell) -> CellGrid {
    let width = (terrain.max_x - terrain.min_x + 1).max(0) as usize;
    let height = (terrain.max_y - terrain.min_y + 1).max(0) as usize;
    let mut attr: Vec<Vec<CellValue>> = vec![vec![None; width]; height];
    for (key, &value) in &terrain.cells {
        let Some((x_str, y_str)) = key.split_once(',') else {
            continue;
        };
        let (Ok(raw_x), Ok(raw_y)) = (x_str.parse::<i64>(), y_str.parse::<i64>()) else {
            continue;
        };
        let (Ok(x), Ok(y)) = (
            usize::try_from(raw_x - terrain.min_x),
            usize::try_from(raw_y - terrain.min_y),
        ) else {
            continue;
        };
        if let Some(row) = attr.get_mut(y)
            && x < width
        {
            row[x] = value;
        }
    }
    CellGrid {
        origin: [terrain.min_x, terrain.min_y],
        center,
        attr,
        stairs: None,
    }
}

/// The world grid with every entrance but the goal made impassable (`None` crosses under no rule).
///
/// 10-27: stepping on another place's entrance walks into it, so a long world route must not
/// cross one; the target entrance stays open because that is the goal.
fn without_entrances(mut cells: CellGrid, entrances: &[Cell], goal: Option<Cell>) -> CellGrid {
    let [x0, y0] = cells.origin;
    let closed: Vec<Cell> = entrances
        .iter()
        .copied()
        .filter(|&cell| goal.is_none_or(|target| cell != target))
        .collect();
    if closed.is_empty() {
        return cells;
    }
    for [x, y] in closed {
        if let (Ok(xi), Ok(yi)) = (usize::try_from(x - x0), usize::try_from(y - y0))
            && let Some(row) = cells.attr.get_mut(yi)
            && xi < row.len()
        {
            row[xi] = None;
        }
    }
    cells
}

fn window_known(terrain: &LiveWorldGrid, center: Cell, radius: i64) -> bool {
    terrain.known.iter().any(|window| {
        center[0] - radius >= window.min_x
            && center[0] + radius <= window.max_x
            && center[1] - radius >= window.min_y
            && center[1] + radius <= window.max_y
    })
}

fn segment_distance(point: Cell, from: Cell, to: Cell) -> f64 {
    let dx = (to[0] - from[0]) as f64;
    let dy = (to[1] - from[1]) as f64;
    let length_squared = dx * dx + dy * dy;
    if length_squared == 0.0 {
        return ((point[0] - from[0]).abs() + (point[1] - from[1]).abs()) as f64;
    }
    let raw_t =
        (((point[0] - from[0]) as f64) * dx + ((point[1] - from[1]) as f64) * dy) / length_squared;
    let t = raw_t.clamp(0.0, 1.0);
    (point[0] as f64 - (from[0] as f64 + t * dx)).abs()
        + (point[1] as f64 - (from[1] as f64 + t * dy)).abs()
}

struct WindowCandidate {
    center: Cell,
    distance: f64,
    to_goal: i64,
}

/// Corridor-first window centres toward the goal, skipping windows already read.
fn window_centers(
    terrain: &LiveWorldGrid,
    from: Cell,
    goal: Cell,
    limit: usize,
    radius: i64,
) -> Vec<Cell> {
    if limit == 0 {
        return Vec::new();
    }
    let margin = radius * 2;
    let min_x = terrain.min_x.min(goal[0]) - margin;
    let max_x = terrain.max_x.max(goal[0]) + margin;
    let min_y = terrain.min_y.min(goal[1]) - margin;
    let max_y = terrain.max_y.max(goal[1]) + margin;
    let mut candidates = Vec::new();
    let mut x = min_x;
    while x <= max_x {
        let mut y = min_y;
        while y <= max_y {
            let center: Cell = [x, y];
            if !window_known(terrain, center, radius) {
                candidates.push(WindowCandidate {
                    center,
                    distance: segment_distance(center, from, goal),
                    to_goal: (center[0] - goal[0]).abs() + (center[1] - goal[1]).abs(),
                });
            }
            y += radius;
        }
        x += radius;
    }
    candidates.sort_by(|left, right| {
        left.distance
            .partial_cmp(&right.distance)
            .unwrap_or(Ordering::Equal)
            .then_with(|| left.to_goal.cmp(&right.to_goal))
    });
    candidates
        .into_iter()
        .take(limit)
        .map(|candidate| candidate.center)
        .collect()
}

fn last_cell(path: &[Cell]) -> Option<Cell> {
    path.last().copied()
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use tokio_util::sync::CancellationToken;

    use super::{read_map_features, read_position};
    use crate::move_::session::create_move_session;
    use crate::move_::types::{
        MoveMapFeatures, MoveUnknownReason, ReadFeaturesOptions, ReadMapFeaturesResult,
        ReadPositionOptions, ReadPositionResult,
    };
    use crate::testing::move_maps::move_game_data;
    use crate::testing::move_replies::{
        cells_reply, collision_reply, empty_ground, entities_reply, entity, no_entities, pos_reply,
    };
    use crate::testing::pilot::{FakePilot, PilotCall};

    #[tokio::test]
    async fn read_position_waits_for_two_identical_stationary_reads() {
        let cancel = CancellationToken::new();
        let pilot = FakePilot::new().on(
            "pos",
            vec![
                pos_reply(Some(7), Some([1, 2]), json!({ "moving": true })),
                pos_reply(Some(7), Some([1, 2]), json!({})),
                pos_reply(Some(7), Some([1, 2]), json!({})),
            ],
        );

        let result = read_position(
            &pilot,
            &cancel,
            ReadPositionOptions {
                timeout_ms: Some(1_000),
                poll_ms: Some(50),
                stable_reads: None,
            },
        )
        .await
        .expect("read_position");

        let ReadPositionResult::Ready { position } = result else {
            panic!("expected Ready, got {result:?}");
        };
        assert_eq!(position.map, Some(7));
        assert_eq!(position.cell, Some([1, 2]));
        let pos_calls = pilot
            .calls()
            .into_iter()
            .filter(|call| matches!(call, PilotCall::Send { op, .. } if op == "pos"))
            .count();
        assert_eq!(pos_calls, 3);
    }

    #[tokio::test]
    async fn read_position_reports_an_unreadable_position_instead_of_inventing_a_cell() {
        let cancel = CancellationToken::new();
        let pilot = FakePilot::new().on("pos", json!({ "ok": false, "error": "桥没回位置" }));

        let result = read_position(
            &pilot,
            &cancel,
            ReadPositionOptions {
                timeout_ms: Some(200),
                poll_ms: Some(50),
                stable_reads: None,
            },
        )
        .await
        .expect("read_position");

        let ReadPositionResult::Unknown { reason, position } = result else {
            panic!("expected Unknown, got {result:?}");
        };
        assert_eq!(reason.kind(), "position-unreadable");
        assert!(
            reason.detail.contains("桥没回位置"),
            "detail: {}",
            reason.detail
        );
        assert_eq!(position, None);
    }

    #[tokio::test]
    async fn read_map_features_keeps_live_collision_and_entities_in_the_move_session_only() {
        let cancel = CancellationToken::new();
        let game = move_game_data();
        let rows = ["000", "000", "000"];
        let pilot = FakePilot::new()
            .on("pos", pos_reply(Some(100), Some([0, 0]), json!({})))
            .on("cells", empty_ground())
            .on(
                "collision",
                collision_reply([0, 0], &[("GroundCollision", &rows)], None),
            )
            .on(
                "entities",
                entities_reply(&[
                    entity(json!({ "kind": "TresureBox", "name": "木箱", "cell": [1, 1], "myLayer": 10 })),
                    entity(json!({ "kind": "Npc", "name": "临时路人", "cell": [1, 2], "myLayer": 10 })),
                    entity(json!({ "kind": "Gimmick", "name": "滑动地板", "cell": [2, 2], "myLayer": 10 })),
                ]),
            );
        let mut session = create_move_session();

        let mut opts = ReadFeaturesOptions::new(&game);
        opts.session = Some(&mut session);
        let result = read_map_features(&pilot, &cancel, opts)
            .await
            .expect("read_map_features");

        let ReadMapFeaturesResult::Features(MoveMapFeatures::Indoor(features)) = result else {
            panic!("expected indoor features, got {result:?}");
        };
        assert_eq!(features.blocked, vec![[1, 1]]);
        assert!(features.moving_gimmick);
        assert!(session.moving_gimmicks.contains(&100));
        assert_eq!(
            session
                .live_grids
                .get(&100)
                .and_then(|live| live.collision.as_ref())
                .map(|c| c.layers.len()),
            Some(1),
        );
        assert_eq!(
            session.live_grids.get(&100).map(|live| live.entities.len()),
            Some(3),
        );
    }

    #[tokio::test]
    async fn read_map_features_blocks_active_solid_events_without_hiding_step_events() {
        let cancel = CancellationToken::new();
        let game = move_game_data();
        let rows = ["000", "000", "000"];
        let pilot = FakePilot::new()
            .on("pos", pos_reply(Some(110), Some([0, 0]), json!({})))
            .on("cells", empty_ground())
            .on(
                "collision",
                collision_reply([0, 0], &[("GroundCollision", &rows)], None),
            )
            .on(
                "entities",
                entities_reply(&[
                    entity(json!({ "id": 51, "kind": "Event", "name": "实心跳石", "cell": [1, 1], "myLayer": 10 })),
                    entity(json!({ "id": 52, "kind": "Event", "name": "踩格剧情", "cell": [2, 1], "myLayer": 10 })),
                    entity(json!({
                        "id": 53,
                        "kind": "Event",
                        "name": "条件不成立的实心事件",
                        "cell": [2, 2],
                        "myLayer": 10,
                        "active": false,
                    })),
                ]),
            );

        let result = read_map_features(&pilot, &cancel, ReadFeaturesOptions::new(&game))
            .await
            .expect("read_map_features");

        let ReadMapFeaturesResult::Features(MoveMapFeatures::Indoor(features)) = result else {
            panic!("expected indoor features, got {result:?}");
        };
        assert_eq!(features.blocked.len(), 1);
        assert_eq!(features.blocked, vec![[1, 1]]);
        assert!(!features.events.contains("1,1"));
        assert!(features.events.contains("2,1"));
    }

    #[tokio::test]
    async fn read_map_features_blocks_active_default_entity_and_default_anim_entity_solids_instead_of_opening_them_as_step_events()
     {
        let cancel = CancellationToken::new();
        let game = move_game_data();
        let rows = ["11111", "10001", "10101", "10001", "11111"];
        let pilot = FakePilot::new()
            .on("pos", pos_reply(Some(111), Some([2, 3]), json!({})))
            .on("cells", empty_ground())
            .on(
                "collision",
                collision_reply([2, 3], &[("GroundCollision", &rows)], None),
            )
            .on(
                "entities",
                entities_reply(&[
                    entity(json!({ "id": 61, "kind": "DefaultEntity", "name": "方向限制实心机关", "cell": [2, 2] })),
                    entity(json!({ "id": 62, "kind": "DefaultAnimEntity", "name": "实心动画物件", "cell": [1, 2] })),
                    entity(json!({ "id": 63, "kind": "DefaultEntity", "name": "测试实心门碰撞", "cell": [3, 2] })),
                ]),
            );

        let result = read_map_features(&pilot, &cancel, ReadFeaturesOptions::new(&game))
            .await
            .expect("read_map_features");

        let ReadMapFeaturesResult::Features(MoveMapFeatures::Indoor(features)) = result else {
            panic!("expected indoor features, got {result:?}");
        };
        assert_eq!(features.blocked, vec![[2, 2], [1, 2], [3, 2]]);
        assert!(!features.events.contains("2,2"));
        assert!(!features.events.contains("1,2"));
        assert!(!features.events.contains("3,2"));
    }

    #[tokio::test]
    async fn read_map_features_turns_unreadable_terrain_into_unknown_not_an_empty_map() {
        let cancel = CancellationToken::new();
        let game = move_game_data();
        let pilot = FakePilot::new()
            .on("pos", pos_reply(Some(100), Some([0, 0]), json!({})))
            .on(
                "cells",
                json!({ "ok": true, "cells": { "center": null, "at": null, "origin": null, "attr": [] } }),
            );

        let result = read_map_features(&pilot, &cancel, ReadFeaturesOptions::new(&game))
            .await
            .expect("read_map_features");

        assert!(matches!(
            result,
            ReadMapFeaturesResult::Unknown {
                reason: MoveUnknownReason::CellsUnreadable { .. },
                ..
            }
        ));
    }

    #[tokio::test]
    async fn read_map_features_reports_unreadable_collision_as_unknown() {
        let cancel = CancellationToken::new();
        let game = move_game_data();
        let pilot = FakePilot::new()
            .on("pos", pos_reply(Some(100), Some([0, 0]), json!({})))
            .on("cells", empty_ground())
            .on("collision", json!({ "ok": false, "error": "碰撞层没读到" }));

        let result = read_map_features(&pilot, &cancel, ReadFeaturesOptions::new(&game))
            .await
            .expect("read_map_features");

        assert!(matches!(
            result,
            ReadMapFeaturesResult::Unknown {
                reason: MoveUnknownReason::CollisionUnreadable { .. },
                ..
            }
        ));
    }

    #[tokio::test]
    async fn read_map_features_reports_unreadable_entities_as_unknown() {
        let cancel = CancellationToken::new();
        let game = move_game_data();
        let rows = ["000", "000", "000"];
        let pilot = FakePilot::new()
            .on("pos", pos_reply(Some(100), Some([0, 0]), json!({})))
            .on("cells", empty_ground())
            .on(
                "collision",
                collision_reply([0, 0], &[("GroundCollision", &rows)], None),
            )
            .on("entities", json!({ "ok": false, "error": "实体没读到" }));

        let result = read_map_features(&pilot, &cancel, ReadFeaturesOptions::new(&game))
            .await
            .expect("read_map_features");

        assert!(matches!(
            result,
            ReadMapFeaturesResult::Unknown {
                reason: MoveUnknownReason::EntitiesUnreadable { .. },
                ..
            }
        ));
    }

    #[tokio::test]
    async fn a_map_missing_from_static_data_is_unknown_not_planned_from_live_data_alone() {
        let cancel = CancellationToken::new();
        let game = move_game_data();
        let pilot = FakePilot::new().on("pos", pos_reply(Some(999), Some([0, 0]), json!({})));

        let result = read_map_features(&pilot, &cancel, ReadFeaturesOptions::new(&game))
            .await
            .expect("read_map_features");

        assert!(matches!(
            result,
            ReadMapFeaturesResult::Unknown {
                reason: MoveUnknownReason::StaticMapMissing { map_id: 999, .. },
                ..
            }
        ));
    }

    #[tokio::test]
    async fn read_map_features_rejects_a_position_on_another_map_than_the_expected_one() {
        let cancel = CancellationToken::new();
        let game = move_game_data();
        let pilot = FakePilot::new().on("pos", pos_reply(Some(100), Some([0, 0]), json!({})));

        let mut opts = ReadFeaturesOptions::new(&game);
        opts.expected_map_id = Some(101);
        let result = read_map_features(&pilot, &cancel, opts)
            .await
            .expect("read_map_features");

        assert_eq!(
            result,
            ReadMapFeaturesResult::Unknown {
                map_id: Some(100),
                reason: MoveUnknownReason::MapMismatch {
                    expected: 101,
                    actual: Some(100),
                },
            },
        );
    }

    #[tokio::test]
    async fn a_world_map_is_recognised_from_data_world_even_when_the_window_holds_only_zeros() {
        let cancel = CancellationToken::new();
        let game = move_game_data();
        let row = [Some(0), Some(0), Some(0)];
        let pilot = FakePilot::new()
            .on("pos", pos_reply(Some(1), Some([0, 0]), json!({})))
            .on("cells", cells_reply([0, 0], [-1, -1], &[&row, &row, &row]))
            .on("entities", no_entities());

        let mut opts = ReadFeaturesOptions::new(&game);
        opts.world_radius = Some(2);
        let result = read_map_features(&pilot, &cancel, opts)
            .await
            .expect("read_map_features");

        assert!(matches!(
            result,
            ReadMapFeaturesResult::Features(MoveMapFeatures::World(_))
        ));
    }
}
