//! Grind walking helpers (docs/game-split.md §3.3 `readWalkGrid/nextStep/stepTo` and
//! `leaveChocobo`, §4 `skills/grind/walk` and §5 task I). The old loop had its own walking state
//! machine; this module filters walkable cells from live collision/terrain and chooses straight
//! pacing lines (preferring 1-cell-wide corridors or room rows of 3-6 steps) so
//! `skills/move.navigate` walks cleanly between endpoints instead of hitting walls.
//!
//! 11-10 live: the opening starts the party on Boko, and the old grind rode it for eight minutes
//! without one battle. A ground mount must be left before grinding, and the game only proves the
//! dismount by changing `sample.field.moveState`; the key press alone is not enough.
//!
//! 12-14 live (task 109): on FF5 Wind Shrine 3F (map 205), rotating fixed offsets without checking
//! collision wasted ~40% of moves on walls or unreachable goals (83 no-path and 16 blocked out of
//! 239 moves). Read live collision from `MoveSession.liveGrids` (or once via `readMapFeatures`),
//! keep only walkable cells, and pace back and forth between the two ends of a straight line.
//!
//! Corresponds to TypeScript `src/skills/grind/walk.ts`.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};

use ffpr_data::{
    Cell, GameData, GameMap, LAYER_Z, OPEN, OrderedMap, cell_key, edge_key, half_wall_blocks,
    map_by_id, terrain_rule, world_point,
};
use ffpr_io::{EncounterRegion, GameEntity, GameIO, GameIoError, KeysOptions, create_game_client};
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;

use crate::move_::{
    LiveMapGrid, MoveMode, MoveSession, MoveUnknownReason, ReadFeaturesOptions,
    ReadMapFeaturesResult, SayHook, layered_cuts, read_map_features, world_cuts,
};

/// How long a chocobo dismount is watched for before giving up (old task 128).
pub const CHOCOBO_DISMOUNT_MS: u64 = 4_000;
const DISMOUNT_POLL_MS: u64 = 300;

/// Consecutive failures to reach one line endpoint before switching to another straight line.
pub const MAX_PACE_ENDPOINT_FAILURES: usize = 2;

const MIN_PACE_STEPS: usize = 2;
const PREFERRED_MIN_STEPS: usize = 3;
const PREFERRED_MAX_STEPS: usize = 6;
/// Span used when slicing a longer straight run (5 steps = 6 cells, inside 3-6 either way).
const SLICE_PACE_STEPS: usize = 5;
const PACE_SEARCH_RADIUS: i64 = 18;
const NEARBY_CORRIDOR_DISTANCE: f64 = 10.0;

const CARDINAL_STEPS: [[i64; 2]; 4] = [[1, 0], [-1, 0], [0, 1], [0, -1]];

const STEPS: [[i64; 2]; 12] = [
    [1, 0],
    [-1, 0],
    [0, 1],
    [0, -1],
    [1, 1],
    [-1, 1],
    [1, -1],
    [-1, -1],
    [2, 0],
    [-2, 0],
    [0, 2],
    [0, -2],
];

/// Result of [`ensure_on_foot`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum OnFootResult {
    #[serde(rename = "on-foot", rename_all = "camelCase")]
    OnFoot {
        dismounted: bool,
        detail: String,
    },
    Failed {
        detail: String,
    },
    Unknown {
        detail: String,
    },
}

impl OnFootResult {
    pub const fn kind(&self) -> &'static str {
        match self {
            Self::OnFoot { .. } => "on-foot",
            Self::Failed { .. } => "failed",
            Self::Unknown { .. } => "unknown",
        }
    }

    pub fn detail(&self) -> &str {
        match self {
            Self::OnFoot { detail, .. } | Self::Failed { detail } | Self::Unknown { detail } => {
                detail
            }
        }
    }
}

/// Axis of a straight pacing line.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PaceAxis {
    Horizontal,
    Vertical,
}

/// One straight line between two endpoints.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PaceLine {
    pub axis: PaceAxis,
    pub start: Cell,
    pub end: Cell,
    pub cells: Vec<Cell>,
    /// Number of steps between `start` and `end` (`cells.length - 1`).
    pub steps: usize,
    /// True when every cell on the line has non-walkable cells on both perpendicular sides.
    pub narrow: bool,
}

/// How a pace target was chosen.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PaceMode {
    Line,
    Adjacent,
    Fallback,
}

/// The next target cell for a grind walk.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PacePlan {
    pub target: Cell,
    pub mode: PaceMode,
    pub line: Option<PaceLine>,
}

/// Result of one walk attempt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PaceOutcome {
    pub mode: PaceMode,
    pub target: Cell,
    pub reached: bool,
    pub blocked: bool,
    pub battles: i64,
}

type WalkPredicate = Box<dyn Fn(Cell) -> bool + Send + Sync>;
type EdgePredicate = Box<dyn Fn(Cell, Cell) -> bool + Send + Sync>;

/// Walkability predicate built from live collision or world terrain.
pub struct WalkSurface {
    is_walkable_fn: WalkPredicate,
    is_edge_open_fn: EdgePredicate,
}

impl WalkSurface {
    pub fn is_walkable(&self, cell: Cell) -> bool {
        (self.is_walkable_fn)(cell)
    }

    pub fn is_edge_open(&self, from: Cell, to: Cell) -> bool {
        (self.is_edge_open_fn)(from, to)
    }

    pub fn walkable_neighbors(&self, cell: Cell) -> Vec<Cell> {
        let mut out = Vec::new();
        for [dx, dy] in CARDINAL_STEPS {
            let next = [cell[0] + dx, cell[1] + dy];
            if self.is_walkable(next) && self.is_edge_open(cell, next) {
                out.push(next);
            }
        }
        out
    }
}

/// Input for [`build_walk_surface`].
pub struct WalkSurfaceInput<'a> {
    pub live: &'a LiveMapGrid,
    pub map: Option<&'a GameMap>,
    pub exit_cells: &'a HashSet<String>,
    pub region: Option<&'a EncounterRegion>,
    pub here: Cell,
    pub mode: MoveMode,
    pub session: &'a MoveSession,
}

/// Options for [`GrindPacer::choose_target`].
pub struct ChooseTargetOptions<'a, 'b> {
    pub map_id: i64,
    pub here: Cell,
    pub data: &'a GameData,
    pub exit_cells: &'a HashSet<String>,
    pub region: Option<&'a EncounterRegion>,
    pub mode: MoveMode,
    pub session: &'a mut MoveSession,
    pub say: Option<SayHook<'b>>,
}

fn same_cell(left: Option<Cell>, right: Option<Cell>) -> bool {
    match (left, right) {
        (Some(left), Some(right)) => left[0] == right[0] && left[1] == right[1],
        _ => false,
    }
}

fn manhattan(left: Cell, right: Cell) -> i64 {
    (left[0] - right[0]).abs() + (left[1] - right[1]).abs()
}

async fn read_move_state(
    io: &dyn GameIO,
    cancel: &CancellationToken,
) -> Result<Option<String>, String> {
    let sample = create_game_client(io, cancel)
        .sample()
        .await
        .map_err(|error| error.to_string())?;
    let Some(field) = sample.field else {
        return Ok(None);
    };
    Ok(Some(field.move_state.unwrap_or_default()))
}

/// Leave a ground chocobo before grinding. A ship is not left here: the ship check is whether
/// this sea region has encounters at all, which `skills/grind/loop` does from live data.
pub async fn ensure_on_foot(
    io: &dyn GameIO,
    cancel: &CancellationToken,
) -> Result<OnFootResult, GameIoError> {
    let ride = match read_move_state(io, cancel).await {
        Ok(ride) => ride,
        Err(error) => {
            return Ok(OnFootResult::Unknown {
                detail: format!("读骑乘状态失败:{error}"),
            });
        }
    };
    let Some(ride) = ride else {
        return Ok(OnFootResult::Unknown {
            detail: "快照里没有场地状态,读不到骑着什么".to_owned(),
        });
    };
    if ride != "Chocobo" {
        return Ok(OnFootResult::OnFoot {
            dismounted: false,
            detail: String::new(),
        });
    }

    let keys = ["Backspace".to_owned()];
    if let Err(error) = create_game_client(io, cancel)
        .keys(
            &keys,
            Some(KeysOptions {
                gap: Some(200),
                ..Default::default()
            }),
        )
        .await
    {
        return Ok(OnFootResult::Failed {
            detail: format!("按取消下鸟失败:{error}"),
        });
    }
    let deadline = io.now() + CHOCOBO_DISMOUNT_MS as f64;
    loop {
        let ride = match read_move_state(io, cancel).await {
            Ok(ride) => ride,
            Err(error) => {
                return Ok(OnFootResult::Unknown {
                    detail: format!("下鸟后读骑乘状态失败:{error}"),
                });
            }
        };
        if ride.as_deref() != Some("Chocobo") {
            return Ok(OnFootResult::OnFoot {
                dismounted: true,
                detail: "先从陆行鸟上下来再刷".to_owned(),
            });
        }
        if io.now() >= deadline {
            return Ok(OnFootResult::Failed {
                detail: "骑着陆行鸟,按取消也没下来;先下鸟再刷".to_owned(),
            });
        }
        io.sleep(DISMOUNT_POLL_MS, cancel).await?;
    }
}

fn inside_region(cell: Cell, region: Option<&EncounterRegion>) -> bool {
    let Some(region) = region else {
        return true;
    };
    let (Some(start), Some(end)) = (region.start, region.end) else {
        return true;
    };
    cell[0] >= start[0].min(end[0])
        && cell[0] <= start[0].max(end[0])
        && cell[1] >= start[1].min(end[1])
        && cell[1] <= start[1].max(end[1])
}

/// Nearby cells to try, nearest ring first; used when live collision cannot be read.
pub fn nearby_cells(here: Cell, region: Option<&EncounterRegion>) -> Vec<Cell> {
    let mut out = Vec::new();
    for [dx, dy] in STEPS {
        let cell = [here[0] + dx, here[1] + dy];
        if inside_region(cell, region) {
            out.push(cell);
        }
    }
    out
}

/// Pick the turn-th candidate so two calls in a row do not stand still.
pub fn next_cell(candidates: &[Cell], turn: usize) -> Option<Cell> {
    if candidates.is_empty() {
        return None;
    }
    candidates.get(turn % candidates.len()).copied()
}

/// A live region restricts walking when its bounds are readable. 11-12/G:4381: a world region's
/// bounds may be all zero, so an unreadable bound means "whole map", never "not in the region".
pub fn region_bounds(region: Option<&EncounterRegion>) -> String {
    let Some(region) = region else {
        return "整张地图".to_owned();
    };
    let (Some(start), Some(end)) = (region.start, region.end) else {
        return "整张地图".to_owned();
    };
    format!("区域 ({}, {})–({}, {})", start[0], start[1], end[0], end[1])
}

/// Canonical identifier of a pacing line, invariant along its sorted endpoints.
pub fn pace_line_key(line: &PaceLine) -> String {
    format!(
        "{},{}|{},{}",
        line.start[0], line.start[1], line.end[0], line.end[1]
    )
}

fn normalize_entity_kind(entity: &GameEntity) -> String {
    let raw = entity
        .kind
        .as_deref()
        .or(entity.class.as_deref())
        .unwrap_or("");
    raw.strip_suffix("Property").unwrap_or(raw).to_lowercase()
}

fn can_be_solid_map_entity(kind: &str) -> bool {
    !kind.contains("npc") && !kind.contains("tileanim") && !kind.contains("effect")
}

fn matches_id(entity_id: Option<i64>, id: Option<i64>) -> bool {
    entity_id.is_none() || id.is_none() || entity_id == id
}

fn is_solid_map_entity(map: &GameMap, entity: &GameEntity, cell: Cell) -> bool {
    if map.events.iter().any(|event| {
        event.solid == Some(Some(true))
            && same_cell(event.cell, Some(cell))
            && matches_id(entity.id, event.entity_id)
    }) {
        return true;
    }
    map.solids.as_deref().unwrap_or(&[]).iter().any(|solid| {
        same_cell(Some(solid.cell), Some(cell)) && matches_id(entity.id, solid.entity_id)
    })
}

/// Entities whose cells must never be chosen as grind pacing tiles: exits, chests, counters,
/// colliders, NPCs and active solid events/objects.
fn is_grind_blocking_entity(entity: &GameEntity, map: Option<&GameMap>) -> bool {
    let Some(cell) = entity.cell else {
        return false;
    };
    let kind = normalize_entity_kind(entity);
    if kind.contains("gotomap")
        || kind.contains("tresurebox")
        || kind.contains("treasure")
        || kind.contains("relayinteraction")
        || kind.contains("collider")
        || kind.contains("solid")
        || kind.contains("npc")
        || kind.contains("person")
        || kind.contains("people")
    {
        return true;
    }
    if let Some(map) = map
        && (kind.contains("event") || can_be_solid_map_entity(&kind))
    {
        return is_solid_map_entity(map, entity, cell);
    }
    false
}

fn cell_char(rows: &[String], cell: Cell) -> String {
    let (Ok(x), Ok(y)) = (usize::try_from(cell[0]), usize::try_from(cell[1])) else {
        return String::new();
    };
    let Some(row) = rows.get(y) else {
        return String::new();
    };
    row.chars()
        .nth(x)
        .map_or_else(String::new, |ch| ch.to_string())
}

fn collect_collision_heights(live: &LiveMapGrid) -> Vec<(i32, Vec<String>)> {
    let mut heights: Vec<(i32, Vec<String>)> = Vec::new();
    if let Some(grid) = &live.grid
        && !grid.heights.is_empty()
    {
        for (z, rows) in grid.heights.iter() {
            heights.push((*z, rows.clone()));
        }
        return heights;
    }
    let Some(collision) = &live.collision else {
        return heights;
    };
    for (index, layer) in collision.layers.iter().enumerate() {
        let z = layer
            .name
            .as_deref()
            .and_then(|name| {
                LAYER_Z
                    .iter()
                    .find(|(known, _)| *known == name)
                    .map(|(_, z)| *z)
            })
            .unwrap_or(index as i32);
        if let Some((_, existing)) = heights.iter_mut().find(|(known, _)| *known == z) {
            *existing = layer.rows.clone();
        } else {
            heights.push((z, layer.rows.clone()));
        }
    }
    heights
}

fn select_collision_layer(
    heights: &[(i32, Vec<String>)],
    preferred: Option<i32>,
    here: Cell,
) -> Option<(i32, Vec<String>)> {
    if heights.is_empty() {
        return None;
    }
    if let Some(preferred) = preferred
        && let Some((_, rows)) = heights.iter().find(|(z, _)| *z == preferred)
        && (heights.len() == 1 || cell_char(rows, here) == "0")
    {
        return Some((preferred, rows.clone()));
    }
    for (z, rows) in heights {
        if cell_char(rows, here) == "0" {
            return Some((*z, rows.clone()));
        }
    }
    for (z, rows) in heights {
        if OPEN.contains(&cell_char(rows, here).as_str()) {
            return Some((*z, rows.clone()));
        }
    }
    if let Some(preferred) = preferred
        && let Some((_, rows)) = heights.iter().find(|(z, _)| *z == preferred)
    {
        return Some((preferred, rows.clone()));
    }
    heights.first().map(|(z, rows)| (*z, rows.clone()))
}

fn collect_blocked_cells(
    live: &LiveMapGrid,
    map: Option<&GameMap>,
    exit_cells: &HashSet<String>,
    active_layer: Option<i32>,
) -> HashSet<String> {
    let mut blocked = exit_cells.clone();
    if let Some(grid) = &live.grid {
        for key in &grid.blocked {
            blocked.insert(key.clone());
        }
        if let Some(active_layer) = active_layer
            && let Some(dangers) = &grid.dangers
        {
            for (key, danger_layer) in dangers {
                if danger_layer.is_none() || *danger_layer == Some(active_layer) {
                    blocked.insert(key.clone());
                }
            }
        }
    }
    for entity in &live.entities {
        if entity.active == Some(false) || entity.cell.is_none() {
            continue;
        }
        if is_grind_blocking_entity(entity, map)
            && let Some(cell) = entity.cell
        {
            blocked.insert(cell_key(cell[0], cell[1]));
        }
    }
    if let Some(map) = map {
        for chest in &map.chests {
            if !chest.hidden {
                blocked.insert(cell_key(chest.cell[0], chest.cell[1]));
            }
        }
        if let Some(world) = &map.world {
            for exit in &map.world_exits {
                if let Some(cell) = world_point(world, exit.point) {
                    blocked.insert(cell_key(cell[0], cell[1]));
                }
            }
        }
    }
    blocked
}

fn make_walk_surface(
    is_walkable: impl Fn(Cell) -> bool + Send + Sync + 'static,
    is_edge_open: impl Fn(Cell, Cell) -> bool + Send + Sync + 'static,
) -> WalkSurface {
    WalkSurface {
        is_walkable_fn: Box::new(is_walkable),
        is_edge_open_fn: Box::new(is_edge_open),
    }
}

/// Build a walkability predicate from the map's live collision (indoor) or live terrain (world),
/// excluding solid objects, chests, NPCs, exits, conveyors and cells outside the encounter region.
pub fn build_walk_surface(input: &WalkSurfaceInput<'_>) -> Option<WalkSurface> {
    let WalkSurfaceInput {
        live,
        map,
        exit_cells,
        region,
        here,
        mode,
        session,
    } = input;
    if let Some(collision) = &live.collision
        && !collision.layers.is_empty()
    {
        let heights = collect_collision_heights(live);
        let preferred = live.grid.as_ref().map(|grid| grid.z).or_else(|| {
            collision
                .search_layer
                .map(|value| i32::try_from(value).unwrap_or(i32::MAX))
        });
        let selected = select_collision_layer(&heights, preferred, *here)?;
        let blocked = collect_blocked_cells(live, *map, exit_cells, Some(selected.0));
        let cuts = layered_cuts(session, live.map_id)
            .get(&selected.0)
            .cloned()
            .unwrap_or_default();
        let rows = selected.1;
        let rows_for_edge = rows.clone();
        let region = region.cloned();
        // Half-wall cells ("2"-"5") are walkable and close one edge each, as in the route search;
        // 12-14 sim: the cell below FF5 map 193's chest is a "5", the only way out of that pocket.
        return Some(make_walk_surface(
            move |cell: Cell| {
                OPEN.contains(&cell_char(&rows, cell).as_str())
                    && !blocked.contains(&cell_key(cell[0], cell[1]))
                    && inside_region(cell, region.as_ref())
            },
            move |from: Cell, to: Cell| {
                !cuts.contains(&edge_key(from, to))
                    && !half_wall_blocks(
                        &cell_char(&rows_for_edge, from),
                        &cell_char(&rows_for_edge, to),
                        to[0] - from[0],
                        to[1] - from[1],
                    )
            },
        ));
    }

    if let Some(world) = &live.world
        && !world.cells.is_empty()
    {
        let blocked = collect_blocked_cells(live, *map, exit_cells, None);
        let cells = world.cells.clone();
        let rule = terrain_rule(*mode == MoveMode::Ship, *mode == MoveMode::Flying);
        let cuts = world_cuts(session, live.map_id);
        let region = region.cloned();
        return Some(make_walk_surface(
            move |cell: Cell| {
                let key = cell_key(cell[0], cell[1]);
                if blocked.contains(&key) {
                    return false;
                }
                let Some(value) = cells.get(&key) else {
                    return false;
                };
                rule(*value) && inside_region(cell, region.as_ref())
            },
            move |from: Cell, to: Cell| !cuts.contains(&edge_key(from, to)),
        ));
    }
    None
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ReachableCell {
    cell: Cell,
    dist: i64,
}

fn reachable_walkable_cells(
    surface: &WalkSurface,
    here: Cell,
    radius: i64,
) -> OrderedMap<String, ReachableCell> {
    let mut visited: HashMap<String, i64> = HashMap::new();
    let here_key = cell_key(here[0], here[1]);
    visited.insert(here_key.clone(), 0);
    let mut reachable: OrderedMap<String, ReachableCell> = OrderedMap::new();
    if surface.is_walkable(here) {
        reachable.insert(
            here_key,
            ReachableCell {
                cell: here,
                dist: 0,
            },
        );
    }
    let mut queue: Vec<Cell> = vec![here];
    let mut head = 0;
    while head < queue.len() {
        let current = queue[head];
        head += 1;
        let dist = visited
            .get(&cell_key(current[0], current[1]))
            .copied()
            .unwrap_or(0);
        if dist >= radius {
            continue;
        }
        for [dx, dy] in CARDINAL_STEPS {
            let next = [current[0] + dx, current[1] + dy];
            let key = cell_key(next[0], next[1]);
            if visited.contains_key(&key) {
                continue;
            }
            if !surface.is_walkable(next) || !surface.is_edge_open(current, next) {
                continue;
            }
            visited.insert(key.clone(), dist + 1);
            reachable.insert(
                key,
                ReachableCell {
                    cell: next,
                    dist: dist + 1,
                },
            );
            queue.push(next);
        }
    }
    reachable
}

fn is_narrow_cell(surface: &WalkSurface, cell: Cell, axis: PaceAxis) -> bool {
    match axis {
        PaceAxis::Horizontal => {
            !surface.is_walkable([cell[0], cell[1] - 1])
                && !surface.is_walkable([cell[0], cell[1] + 1])
        }
        PaceAxis::Vertical => {
            !surface.is_walkable([cell[0] - 1, cell[1]])
                && !surface.is_walkable([cell[0] + 1, cell[1]])
        }
    }
}

fn split_straight_runs(cells: &[Cell], axis: PaceAxis, surface: &WalkSurface) -> Vec<Vec<Cell>> {
    let mut runs: Vec<Vec<Cell>> = Vec::new();
    let mut current: Vec<Cell> = Vec::new();
    for cell in cells {
        let prev = current.last().copied();
        let adjacent = prev.is_some_and(|prev| {
            let next_along_axis = match axis {
                PaceAxis::Horizontal => cell[0] == prev[0] + 1 && cell[1] == prev[1],
                PaceAxis::Vertical => cell[1] == prev[1] + 1 && cell[0] == prev[0],
            };
            next_along_axis
                && surface.is_edge_open(prev, *cell)
                && surface.is_edge_open(*cell, prev)
        });
        if adjacent {
            current.push(*cell);
        } else {
            if !current.is_empty() {
                runs.push(std::mem::take(&mut current));
            }
            current = vec![*cell];
        }
    }
    if !current.is_empty() {
        runs.push(current);
    }
    runs
}

fn narrow_sub_runs(run: &[Cell], axis: PaceAxis, surface: &WalkSurface) -> Vec<Vec<Cell>> {
    let mut out: Vec<Vec<Cell>> = Vec::new();
    let mut current: Vec<Cell> = Vec::new();
    for cell in run {
        if is_narrow_cell(surface, *cell, axis) {
            current.push(*cell);
        } else {
            if !current.is_empty() {
                out.push(std::mem::take(&mut current));
            }
            current = Vec::new();
        }
    }
    if !current.is_empty() {
        out.push(current);
    }
    out
}

#[derive(Debug, Clone, PartialEq)]
struct ScoredLine {
    line: PaceLine,
    min_dist: f64,
    max_endpoint_dist: i64,
    touches_avoided_endpoint: bool,
}

fn build_scored_line(
    cells: &[Cell],
    axis: PaceAxis,
    surface: &WalkSurface,
    reachable: &OrderedMap<String, ReachableCell>,
    here: Cell,
    avoided_endpoints: &HashSet<String>,
) -> Option<ScoredLine> {
    let start = *cells.first()?;
    let end = *cells.last()?;
    if cells.len() < MIN_PACE_STEPS + 1 {
        return None;
    }
    let mut min_dist = f64::INFINITY;
    let mut narrow = true;
    for cell in cells {
        if let Some(entry) = reachable.get(&cell_key(cell[0], cell[1])) {
            let dist = entry.dist as f64;
            if dist < min_dist {
                min_dist = dist;
            }
        }
        if !is_narrow_cell(surface, *cell, axis) {
            narrow = false;
        }
    }
    let line = PaceLine {
        axis,
        start,
        end,
        cells: cells.to_vec(),
        steps: cells.len() - 1,
        narrow,
    };
    Some(ScoredLine {
        line,
        min_dist,
        max_endpoint_dist: manhattan(here, start).max(manhattan(here, end)),
        touches_avoided_endpoint: avoided_endpoints.contains(&cell_key(start[0], start[1]))
            || avoided_endpoints.contains(&cell_key(end[0], end[1])),
    })
}

fn slice_indices_for_run(
    run: &[Cell],
    slice_len: usize,
    reachable: &OrderedMap<String, ReachableCell>,
) -> Vec<usize> {
    let max_start = run.len().saturating_sub(slice_len);
    let mut anchor = 0_usize;
    let mut best_dist = f64::INFINITY;
    for (index, cell) in run.iter().enumerate() {
        let dist = reachable
            .get(&cell_key(cell[0], cell[1]))
            .map_or(f64::INFINITY, |entry| entry.dist as f64);
        if dist < best_dist {
            best_dist = dist;
            anchor = index;
        }
    }
    let max_start_i = max_start as i64;
    let clamp = |value: i64| value.max(0).min(max_start_i) as usize;
    let mut starts: Vec<usize> = Vec::new();
    let mut add = |value: usize| {
        if !starts.contains(&value) {
            starts.push(value);
        }
    };
    add(clamp(anchor as i64 - (SLICE_PACE_STEPS / 2) as i64));
    add(clamp(anchor as i64));
    add(clamp(anchor as i64 - SLICE_PACE_STEPS as i64));
    add(0);
    add(max_start);
    let mut index = 0;
    while index <= max_start {
        add(index);
        index += 3;
    }
    starts
}

#[allow(clippy::too_many_arguments)]
fn collect_run_candidates(
    run: &[Cell],
    axis: PaceAxis,
    surface: &WalkSurface,
    reachable: &OrderedMap<String, ReachableCell>,
    here: Cell,
    excluded_lines: &HashSet<String>,
    avoided_endpoints: &HashSet<String>,
    into: &mut OrderedMap<String, ScoredLine>,
) {
    let Some(steps) = run.len().checked_sub(1) else {
        return;
    };
    if steps < MIN_PACE_STEPS {
        return;
    }
    let slices: Vec<Vec<Cell>> = if steps <= PREFERRED_MAX_STEPS {
        vec![run.to_vec()]
    } else {
        slice_indices_for_run(run, SLICE_PACE_STEPS + 1, reachable)
            .into_iter()
            .filter_map(|start| {
                let end = (start + SLICE_PACE_STEPS + 1).min(run.len());
                run.get(start..end).map(<[Cell]>::to_vec)
            })
            .collect()
    };
    for slice in &slices {
        let Some(scored) =
            build_scored_line(slice, axis, surface, reachable, here, avoided_endpoints)
        else {
            continue;
        };
        let key = pace_line_key(&scored.line);
        if excluded_lines.contains(&key) || into.contains_key(&key) {
            continue;
        }
        into.insert(key, scored);
    }
}

fn compare_scored_lines(left: &ScoredLine, right: &ScoredLine) -> Ordering {
    let left_preferred = (PREFERRED_MIN_STEPS..=PREFERRED_MAX_STEPS).contains(&left.line.steps);
    let right_preferred = (PREFERRED_MIN_STEPS..=PREFERRED_MAX_STEPS).contains(&right.line.steps);
    if left_preferred != right_preferred {
        return right_preferred.cmp(&left_preferred);
    }

    if left.touches_avoided_endpoint != right.touches_avoided_endpoint {
        return if left.touches_avoided_endpoint {
            Ordering::Greater
        } else {
            Ordering::Less
        };
    }

    let left_corridor = left.line.narrow && left.min_dist <= NEARBY_CORRIDOR_DISTANCE;
    let right_corridor = right.line.narrow && right.min_dist <= NEARBY_CORRIDOR_DISTANCE;
    if left_corridor != right_corridor {
        return right_corridor.cmp(&left_corridor);
    }

    if let Some(order) = left.min_dist.partial_cmp(&right.min_dist)
        && order != Ordering::Equal
    {
        return order;
    }

    let left_horizontal = left.line.axis == PaceAxis::Horizontal;
    let right_horizontal = right.line.axis == PaceAxis::Horizontal;
    if left_horizontal != right_horizontal {
        return right_horizontal.cmp(&left_horizontal);
    }

    if left.line.steps != right.line.steps {
        return right.line.steps.cmp(&left.line.steps);
    }

    if left.max_endpoint_dist != right.max_endpoint_dist {
        return left.max_endpoint_dist.cmp(&right.max_endpoint_dist);
    }

    for (left_value, right_value) in [
        (left.line.start[1], right.line.start[1]),
        (left.line.start[0], right.line.start[0]),
        (left.line.end[1], right.line.end[1]),
        (left.line.end[0], right.line.end[0]),
    ] {
        if left_value != right_value {
            return left_value.cmp(&right_value);
        }
    }
    Ordering::Equal
}

fn push_group(groups: &mut OrderedMap<i64, Vec<Cell>>, key: i64, cell: Cell) {
    let mut group = groups.get(&key).cloned().unwrap_or_default();
    group.push(cell);
    groups.insert(key, group);
}

#[allow(clippy::too_many_arguments)]
fn collect_axis_candidates(
    groups: &OrderedMap<i64, Vec<Cell>>,
    axis: PaceAxis,
    surface: &WalkSurface,
    reachable: &OrderedMap<String, ReachableCell>,
    here: Cell,
    excluded_lines: &HashSet<String>,
    avoided_endpoints: &HashSet<String>,
    candidates: &mut OrderedMap<String, ScoredLine>,
) {
    for group in groups.values() {
        let mut sorted = group.clone();
        match axis {
            PaceAxis::Horizontal => sorted.sort_by_key(|cell| cell[0]),
            PaceAxis::Vertical => sorted.sort_by_key(|cell| cell[1]),
        }
        for run in split_straight_runs(&sorted, axis, surface) {
            for sub in narrow_sub_runs(&run, axis, surface) {
                collect_run_candidates(
                    &sub,
                    axis,
                    surface,
                    reachable,
                    here,
                    excluded_lines,
                    avoided_endpoints,
                    candidates,
                );
            }
            collect_run_candidates(
                &run,
                axis,
                surface,
                reachable,
                here,
                excluded_lines,
                avoided_endpoints,
                candidates,
            );
        }
    }
}

/// Select the best reachable straight pacing line from `here`, preferring a nearby 1-cell-wide
/// corridor or a room row of 3-6 steps, or null if no straight line of length >= 2 exists.
pub fn select_pace_line(
    surface: &WalkSurface,
    here: Cell,
    excluded_lines: Option<&HashSet<String>>,
    avoided_endpoints: Option<&HashSet<String>>,
) -> Option<PaceLine> {
    let empty = HashSet::new();
    let excluded_lines = excluded_lines.unwrap_or(&empty);
    let avoided_endpoints = avoided_endpoints.unwrap_or(&empty);
    let reachable = reachable_walkable_cells(surface, here, PACE_SEARCH_RADIUS);
    if reachable.len() < MIN_PACE_STEPS + 1 {
        return None;
    }

    let mut by_row: OrderedMap<i64, Vec<Cell>> = OrderedMap::new();
    let mut by_col: OrderedMap<i64, Vec<Cell>> = OrderedMap::new();
    for entry in reachable.values() {
        let cell = entry.cell;
        push_group(&mut by_row, cell[1], cell);
        push_group(&mut by_col, cell[0], cell);
    }

    let mut candidates: OrderedMap<String, ScoredLine> = OrderedMap::new();
    collect_axis_candidates(
        &by_row,
        PaceAxis::Horizontal,
        surface,
        &reachable,
        here,
        excluded_lines,
        avoided_endpoints,
        &mut candidates,
    );
    collect_axis_candidates(
        &by_col,
        PaceAxis::Vertical,
        surface,
        &reachable,
        here,
        excluded_lines,
        avoided_endpoints,
        &mut candidates,
    );

    let mut ranked: Vec<ScoredLine> = candidates.values().cloned().collect();
    ranked.sort_by(compare_scored_lines);
    ranked.first().map(|scored| scored.line.clone())
}

fn has_usable_grid(live: Option<&LiveMapGrid>, here: Cell) -> bool {
    let Some(live) = live else {
        return false;
    };
    if let Some(collision) = &live.collision
        && !collision.layers.is_empty()
    {
        return true;
    }
    if let Some(world) = &live.world
        && !world.cells.is_empty()
    {
        return world.cells.contains_key(&cell_key(here[0], here[1]));
    }
    false
}

fn read_reason_text(reason: &MoveUnknownReason) -> String {
    match reason {
        MoveUnknownReason::PositionUnreadable { detail }
        | MoveUnknownReason::CellsUnreadable { detail }
        | MoveUnknownReason::CollisionUnreadable { detail }
        | MoveUnknownReason::EntitiesUnreadable { detail }
        | MoveUnknownReason::StaticMapMissing { detail, .. } => detail.clone(),
        MoveUnknownReason::MapMismatch { expected, actual } => format!(
            "期望地图 {expected},实际 {}",
            actual.map_or_else(|| "未知".to_owned(), |value| value.to_string())
        ),
        MoveUnknownReason::StartOutsideGrid { start, .. } => {
            format!("起点 ({},{}) 不在碰撞网格里", start[0], start[1])
        }
        MoveUnknownReason::WorldWindowLimit { windows } => {
            format!("世界地形窗口读满 {windows} 个")
        }
        MoveUnknownReason::IncompleteTerrain { detail, .. } => {
            detail.clone().unwrap_or_else(|| "地形不完整".to_owned())
        }
    }
}

async fn ensure_live_map_grid(
    io: &dyn GameIO,
    cancel: &CancellationToken,
    options: &mut ChooseTargetOptions<'_, '_>,
    read_failed_maps: &mut HashSet<i64>,
) -> bool {
    let map_id = options.map_id;
    let here = options.here;
    if has_usable_grid(options.session.live_grids.get(&map_id), here) {
        return true;
    }
    if read_failed_maps.contains(&map_id) {
        return false;
    }

    let mut reason = "实时碰撞为空".to_owned();
    let mut read_options = ReadFeaturesOptions::new(options.data);
    read_options.mode = Some(options.mode);
    read_options.session = Some(&mut *options.session);
    read_options.expected_map_id = Some(map_id);
    match read_map_features(io, cancel, read_options).await {
        Ok(ReadMapFeaturesResult::Features(_)) => {
            if has_usable_grid(options.session.live_grids.get(&map_id), here) {
                return true;
            }
        }
        Ok(ReadMapFeaturesResult::Unknown {
            reason: unknown, ..
        }) => {
            reason = read_reason_text(&unknown);
        }
        Err(error) => reason = error.to_string(),
    }
    read_failed_maps.insert(map_id);
    if let Some(say) = &options.say {
        say.call(&format!(
            "  读不到地图 {map_id} 的实时碰撞({reason}),退回按周围格子轮流走"
        ));
    }
    false
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LineEnd {
    Start,
    End,
}

impl LineEnd {
    fn flip(self) -> Self {
        match self {
            Self::Start => Self::End,
            Self::End => Self::Start,
        }
    }
}

/// Stateful straight-line pacer for one grind call. Caches live collision via `MoveSession`,
/// walks back and forth between the two ends of a straight line, resumes toward the unfinished
/// end after a battle, switches lines after two consecutive failures on one endpoint, and falls
/// back to walkable adjacent cells (or legacy `nearbyCells` when collision is unreadable).
pub struct GrindPacer {
    active_line: Option<PaceLine>,
    goal_end: LineEnd,
    endpoint_failures: usize,
    failed_lines: HashSet<String>,
    failed_endpoints: HashSet<String>,
    read_failed_maps: HashSet<i64>,
    fallback_turn: usize,
}

impl Default for GrindPacer {
    fn default() -> Self {
        Self::new()
    }
}

impl GrindPacer {
    pub fn new() -> Self {
        Self {
            active_line: None,
            goal_end: LineEnd::End,
            endpoint_failures: 0,
            failed_lines: HashSet::new(),
            failed_endpoints: HashSet::new(),
            read_failed_maps: HashSet::new(),
            fallback_turn: 0,
        }
    }

    /// Reset the current straight line (e.g. after resting at an inn and returning).
    pub fn reset_line(&mut self) {
        self.active_line = None;
        self.endpoint_failures = 0;
    }

    /// Choose the next target cell to pass to `move`.
    pub async fn choose_target(
        &mut self,
        io: &dyn GameIO,
        cancel: &CancellationToken,
        mut options: ChooseTargetOptions<'_, '_>,
    ) -> Option<PacePlan> {
        let live_usable =
            ensure_live_map_grid(io, cancel, &mut options, &mut self.read_failed_maps).await;
        if !live_usable {
            return self.legacy_fallback(options.here, options.region, options.exit_cells);
        }

        let map = map_by_id(options.data, options.map_id).value;
        let surface = {
            let Some(live) = options.session.live_grids.get(&options.map_id) else {
                return self.legacy_fallback(options.here, options.region, options.exit_cells);
            };
            build_walk_surface(&WalkSurfaceInput {
                live,
                map: map.as_ref(),
                exit_cells: options.exit_cells,
                region: options.region,
                here: options.here,
                mode: options.mode,
                session: &*options.session,
            })
        };
        let Some(surface) = surface else {
            if !self.read_failed_maps.contains(&options.map_id) {
                self.read_failed_maps.insert(options.map_id);
                if let Some(say) = &options.say {
                    say.call(&format!(
                        "  地图 {} 的实时碰撞不可用,退回按周围格子轮流走",
                        options.map_id
                    ));
                }
            }
            return self.legacy_fallback(options.here, options.region, options.exit_cells);
        };

        let active_invalid = self
            .active_line
            .as_ref()
            .is_some_and(|active| !active.cells.iter().all(|cell| surface.is_walkable(*cell)));
        if active_invalid {
            self.active_line = None;
            self.endpoint_failures = 0;
        }

        if self.active_line.is_none() {
            let picked = select_pace_line(
                &surface,
                options.here,
                Some(&self.failed_lines),
                Some(&self.failed_endpoints),
            );
            if let Some(picked) = picked {
                self.goal_end = initial_goal_end(options.here, &picked);
                self.active_line = Some(picked);
                self.endpoint_failures = 0;
            }
        }

        if let Some(line) = self.active_line.clone() {
            let mut target = match self.goal_end {
                LineEnd::Start => line.start,
                LineEnd::End => line.end,
            };
            if same_cell(Some(options.here), Some(target)) {
                self.goal_end = self.goal_end.flip();
                self.endpoint_failures = 0;
                target = match self.goal_end {
                    LineEnd::Start => line.start,
                    LineEnd::End => line.end,
                };
            }
            return Some(PacePlan {
                target,
                mode: PaceMode::Line,
                line: Some(line),
            });
        }

        let neighbors = surface.walkable_neighbors(options.here);
        let target = next_cell(&neighbors, self.fallback_turn);
        self.fallback_turn += 1;
        target.map(|target| PacePlan {
            target,
            mode: PaceMode::Adjacent,
            line: None,
        })
    }

    /// Record the result of one `move` call so the pacer knows whether to flip or switch lines.
    pub fn record_outcome(&mut self, outcome: &PaceOutcome) {
        if outcome.mode != PaceMode::Line {
            return;
        }
        let Some(active) = self.active_line.clone() else {
            return;
        };
        if outcome.reached {
            self.endpoint_failures = 0;
            self.goal_end = self.goal_end.flip();
            return;
        }
        if outcome.battles > 0 {
            // Battle interrupted the walk before reaching the endpoint: keep the same goalEnd so the
            // next move continues from the post-battle cell toward the unfinished end.
            self.endpoint_failures = 0;
            return;
        }
        if outcome.blocked {
            self.endpoint_failures += 1;
            if self.endpoint_failures >= MAX_PACE_ENDPOINT_FAILURES {
                self.failed_lines.insert(pace_line_key(&active));
                self.failed_endpoints
                    .insert(cell_key(outcome.target[0], outcome.target[1]));
                self.active_line = None;
                self.endpoint_failures = 0;
            }
        }
    }

    fn legacy_fallback(
        &mut self,
        here: Cell,
        region: Option<&EncounterRegion>,
        exit_cells: &HashSet<String>,
    ) -> Option<PacePlan> {
        let candidates: Vec<Cell> = nearby_cells(here, region)
            .into_iter()
            .filter(|cell| !exit_cells.contains(&cell_key(cell[0], cell[1])))
            .collect();
        let target = next_cell(&candidates, self.fallback_turn);
        self.fallback_turn += 1;
        target.map(|target| PacePlan {
            target,
            mode: PaceMode::Fallback,
            line: None,
        })
    }
}

fn initial_goal_end(here: Cell, line: &PaceLine) -> LineEnd {
    if same_cell(Some(here), Some(line.start)) {
        return LineEnd::End;
    }
    if same_cell(Some(here), Some(line.end)) {
        return LineEnd::Start;
    }
    if manhattan(here, line.end) >= manhattan(here, line.start) {
        LineEnd::End
    } else {
        LineEnd::Start
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{HashMap, HashSet};

    use ffpr_data::query::MonsterRow;
    use ffpr_data::query::{BuildIndexesExtras, ExportInput, StaticTables, build_indexes};
    use ffpr_data::{Cell, CellValue, GameData, GameDataSummary, GameMapFile, parse_game_map_file};
    use ffpr_data::{StaticMapRow, cell_key};
    use ffpr_io::{Collision, CollisionLayer, EncounterRegion, GameEntity};
    use serde_json::{Value, json};
    use tokio_util::sync::CancellationToken;

    use super::{
        ChooseTargetOptions, GrindPacer, PaceAxis, PaceMode, PaceOutcome, WalkSurfaceInput,
        build_walk_surface, ensure_on_foot, pace_line_key, select_pace_line,
    };
    use crate::move_::{
        LiveMapGrid, LiveWorldGrid, MoveMode, WorldWindowBounds, create_move_session,
    };
    use crate::testing::grind::{FakeGrindOptions, FakeGrindWorld};
    use crate::testing::grind_data::{GRIND_AREA, GRIND_MAP, SLIME_BOOK, SLIME_ID};

    fn make_entity(
        kind: &str,
        name: &str,
        cell: Cell,
        id: Option<i64>,
        active: Option<bool>,
    ) -> GameEntity {
        GameEntity {
            kind: Some(kind.to_owned()),
            class: None,
            name: Some(name.to_owned()),
            cell: Some(cell),
            active,
            tile: None,
            pos: None,
            id,
            layer: None,
            my_layer: None,
            link_object_id: None,
            script: None,
            is_already_hit: false,
            is_playing: false,
            switch_seconds: None,
            gimmick_area: None,
            to_map: None,
            npc: None,
            content: None,
            num: None,
            flag: None,
            hidden: None,
            treasure_type: None,
            opened: None,
            content_name: None,
        }
    }

    fn make_live_grid(
        map_id: i64,
        rows: &[&str],
        entities: Vec<GameEntity>,
        player_cell: Cell,
    ) -> LiveMapGrid {
        LiveMapGrid {
            map_id,
            world: None,
            collision: Some(Collision {
                name: Some(format!("Map_{map_id}")),
                search_layer: Some(1),
                player_cell: Some(player_cell),
                layers: vec![CollisionLayer {
                    name: Some("GroundCollision".to_owned()),
                    rows: rows.iter().map(|row| (*row).to_owned()).collect(),
                }],
            }),
            entities,
            grid: None,
        }
    }

    fn make_indoor_data(map_id: i64, rows: &[&str], extra: Value) -> GameData {
        let height = rows.len() as i64;
        let width = rows.first().map_or(0, |row| row.chars().count()) as i64;
        let mut base = json!({
            "id": map_id,
            "name": format!("WalkMap_{map_id}"),
            "title": null,
            "packageName": format!("walk_{map_id}"),
            "assetName": format!("walk_{map_id}"),
            "titleKey": null,
            "areaId": GRIND_AREA,
            "saveAvailable": null,
            "width": width,
            "height": height,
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
            "collision": [{
                "name": "GroundCollision",
                "width": width,
                "height": height,
                "rows": rows,
            }],
            "damage": [],
            "hiddenPassages": [],
            "toLayers": [],
            "unresolved": [],
        });
        if let (Some(target), Some(extra)) = (base.as_object_mut(), extra.as_object()) {
            for (key, value) in extra {
                target.insert(key.clone(), value.clone());
            }
        }
        let parsed: GameMapFile = match parse_game_map_file(&base) {
            Some(parsed) => parsed,
            None => panic!("自编地图 {map_id} 解析失败"),
        };
        let tables = StaticTables {
            maps: vec![StaticMapRow {
                id: map_id,
                name: Some(format!("WalkMap_{map_id}")),
                area_id: Some(GRIND_AREA),
                area_name: Some("测试练级区".to_owned()),
                area_type: Some("field".to_owned()),
            }],
            encounters: vec![ffpr_data::EncounterRow {
                scope: Some(ffpr_data::EncounterScope::Map),
                map_id: Some(map_id),
                area_id: Some(GRIND_AREA),
                group_id: 1,
                weight: Some(100),
                monster_ids: vec![SLIME_ID],
            }],
            items: Vec::new(),
            magic: Vec::new(),
            monsters: vec![MonsterRow {
                id: SLIME_ID,
                name: Some("测试史莱姆".to_owned()),
                book_id: Some(SLIME_BOOK),
                level: Some(1),
                hp: Some(10),
                mp: Some(0),
                weak: Vec::new(),
                absorb: Vec::new(),
                nullify: Vec::new(),
                status_immune: Vec::new(),
                drops: Vec::new(),
                steal: Vec::new(),
                boss: Some(false),
                script_id: None,
                moves: Some(Vec::new()),
            }],
            shops: Vec::new(),
            treasures: Vec::new(),
        };
        build_indexes(
            "ff1",
            ExportInput {
                maps: vec![parsed],
                items: Vec::new(),
                characters: None,
                summary: GameDataSummary {
                    game: "ff1".to_owned(),
                    maps: 1,
                },
            },
            tables,
            BuildIndexesExtras::default(),
        )
    }

    fn region(start: Cell, end: Cell) -> EncounterRegion {
        EncounterRegion {
            grid: Some(1),
            start: Some(start),
            end: Some(end),
            current: true,
            parties: Vec::new(),
        }
    }

    #[test]
    fn walk_surface_excludes_walls_half_walls_chests_npcs_solid_events_exits_and_outside_region_cells()
     {
        let rows = ["11111111", "10000031", "10000001", "11111111"];
        let data = make_indoor_data(
            GRIND_MAP,
            &rows,
            json!({
                "events": [
                    {
                        "file": "ev_solid.json",
                        "name": "实心机关",
                        "cell": [4, 1],
                        "rect": { "x1": 4, "y1": 1, "x2": 4, "y2": 1 },
                        "scriptId": 100,
                        "objectType": 5,
                        "entityId": 50,
                        "solid": true,
                        "encounterGroupId": null,
                        "monsterIds": null,
                        "layer": null,
                        "condition": null,
                        "inline": false,
                    },
                    {
                        "file": "ev_gone.json",
                        "name": "已消失首领",
                        "cell": [5, 1],
                        "rect": { "x1": 5, "y1": 1, "x2": 5, "y2": 1 },
                        "scriptId": 101,
                        "objectType": 10,
                        "entityId": 51,
                        "solid": true,
                        "encounterGroupId": null,
                        "monsterIds": null,
                        "layer": null,
                        "condition": null,
                        "inline": false,
                    },
                ],
            }),
        );
        let live = make_live_grid(
            GRIND_MAP,
            &rows,
            vec![
                make_entity("TresureBox", "宝箱", [2, 1], None, Some(true)),
                make_entity("Npc", "路人", [3, 1], None, Some(true)),
                make_entity("Event", "实心机关", [4, 1], Some(50), Some(true)),
                make_entity("Event", "已消失首领", [5, 1], Some(51), Some(false)),
                make_entity("GotoMap", "出口", [1, 2], None, Some(true)),
            ],
            [1, 1],
        );
        let region = region([1, 1], [5, 2]);
        let exit_cells = HashSet::from([cell_key(2, 2)]);
        let session = create_move_session();
        let surface = build_walk_surface(&WalkSurfaceInput {
            live: &live,
            map: data.maps.first(),
            exit_cells: &exit_cells,
            region: Some(&region),
            here: [1, 1],
            mode: MoveMode::Walk,
            session: &session,
        });
        let surface = surface.expect("walk surface");

        assert!(!surface.is_walkable([0, 0]));
        assert!(!surface.is_walkable([6, 1]));
        assert!(!surface.is_walkable([2, 1]));
        assert!(!surface.is_walkable([3, 1]));
        assert!(!surface.is_walkable([4, 1]));
        assert!(surface.is_walkable([5, 1]));
        assert!(!surface.is_walkable([1, 2]));
        assert!(!surface.is_walkable([2, 2]));
        assert!(!surface.is_walkable([6, 2]));
        assert!(surface.is_walkable([1, 1]));
        assert!(surface.is_walkable([3, 2]));
        assert!(surface.walkable_neighbors([1, 1]).is_empty());
        assert_eq!(surface.walkable_neighbors([4, 2]), vec![[5, 2], [3, 2]]);
    }

    #[test]
    fn build_walk_surface_treats_half_wall_cells_as_walkable_and_closes_only_their_walled_edge() {
        // 12-14 sim, FF5 map 193: the cell below the chest pocket is a "5" (walled on its left); it is
        // the only way out, so a surface that only accepted "0" found no neighbours at all.
        let rows = ["11111", "10111", "00500", "11111"];
        let data = make_indoor_data(GRIND_MAP, &rows, json!({}));
        let live = make_live_grid(GRIND_MAP, &rows, Vec::new(), [1, 1]);
        let exit_cells = HashSet::new();
        let session = create_move_session();
        let surface = build_walk_surface(&WalkSurfaceInput {
            live: &live,
            map: data.maps.first(),
            exit_cells: &exit_cells,
            region: None,
            here: [1, 1],
            mode: MoveMode::Walk,
            session: &session,
        });
        let surface = surface.expect("walk surface");
        assert!(surface.is_walkable([2, 2]));
        assert_eq!(surface.walkable_neighbors([1, 1]), vec![[1, 2]]);
        assert!(!surface.is_edge_open([1, 2], [2, 2]));
        assert!(surface.is_edge_open([3, 2], [2, 2]));
        assert!(surface.is_edge_open([2, 2], [3, 2]));
    }

    #[test]
    fn select_pace_line_prefers_a_nearby_one_wide_corridor_over_an_open_room_row_and_a_row_inside_an_open_room()
     {
        let open_rows = [
            "111111111",
            "100000001",
            "100000001",
            "100000001",
            "100000001",
            "111111111",
        ];
        let open_live = make_live_grid(GRIND_MAP, &open_rows, Vec::new(), [4, 2]);
        let exit_cells = HashSet::new();
        let session = create_move_session();
        let open_surface = build_walk_surface(&WalkSurfaceInput {
            live: &open_live,
            map: None,
            exit_cells: &exit_cells,
            region: None,
            here: [4, 2],
            mode: MoveMode::Walk,
            session: &session,
        });
        let open_surface = open_surface.expect("open surface");
        let room_line = select_pace_line(&open_surface, [4, 2], None, None).expect("room line");
        assert_eq!(room_line.axis, PaceAxis::Horizontal);
        assert_eq!(room_line.start[1], 2);
        assert!((3..=6).contains(&room_line.steps));

        let corridor_rows = [
            "1111111111",
            "1000011111",
            "1000000001",
            "1000011111",
            "1111111111",
        ];
        let corridor_live = make_live_grid(GRIND_MAP, &corridor_rows, Vec::new(), [2, 2]);
        let corridor_surface = build_walk_surface(&WalkSurfaceInput {
            live: &corridor_live,
            map: None,
            exit_cells: &exit_cells,
            region: None,
            here: [2, 2],
            mode: MoveMode::Walk,
            session: &session,
        });
        let corridor_surface = corridor_surface.expect("corridor surface");
        let narrow_line =
            select_pace_line(&corridor_surface, [2, 2], None, None).expect("narrow line");
        assert!(narrow_line.narrow);
        assert_eq!(pace_line_key(&narrow_line), "5,2|8,2");
    }

    #[test]
    fn walk_surface_filters_world_terrain_by_travel_mode_entrances_and_encounter_region() {
        let cells: HashMap<String, CellValue> = HashMap::from([
            ("10,10".to_owned(), Some(1)),
            ("11,10".to_owned(), Some(1)),
            ("12,10".to_owned(), Some(19)),
            ("13,10".to_owned(), Some(16)),
            ("14,10".to_owned(), Some(16)),
            ("15,10".to_owned(), Some(16)),
        ]);
        let live = LiveMapGrid {
            map_id: 1,
            world: Some(LiveWorldGrid {
                cells,
                min_x: 10,
                max_x: 15,
                min_y: 10,
                max_y: 10,
                known: vec![WorldWindowBounds {
                    min_x: 10,
                    max_x: 15,
                    min_y: 10,
                    max_y: 10,
                }],
            }),
            collision: None,
            entities: vec![make_entity(
                "GotoMap",
                "城镇入口",
                [11, 10],
                None,
                Some(true),
            )],
            grid: None,
        };
        let region = region([10, 10], [14, 10]);
        let exit_cells = HashSet::new();
        let session = create_move_session();

        let foot = build_walk_surface(&WalkSurfaceInput {
            live: &live,
            map: None,
            exit_cells: &exit_cells,
            region: Some(&region),
            here: [10, 10],
            mode: MoveMode::Walk,
            session: &session,
        });
        let foot = foot.expect("foot surface");
        assert!(foot.is_walkable([10, 10]));
        assert!(!foot.is_walkable([11, 10]));
        assert!(!foot.is_walkable([12, 10]));
        assert!(!foot.is_walkable([13, 10]));

        let ship = build_walk_surface(&WalkSurfaceInput {
            live: &live,
            map: None,
            exit_cells: &exit_cells,
            region: Some(&region),
            here: [13, 10],
            mode: MoveMode::Ship,
            session: &session,
        });
        let ship = ship.expect("ship surface");
        assert!(!ship.is_walkable([10, 10]));
        assert!(ship.is_walkable([13, 10]));
        assert!(ship.is_walkable([14, 10]));
        assert!(!ship.is_walkable([15, 10]));
    }

    #[tokio::test]
    async fn ensure_on_foot_dismounts_a_chocobo_with_backspace_and_reports_on_foot_without_a_mount()
    {
        let world = FakeGrindWorld::new(FakeGrindOptions {
            ride: Some("Chocobo".to_owned()),
            ..Default::default()
        });
        let cancel = CancellationToken::new();
        let result = ensure_on_foot(&world, &cancel)
            .await
            .expect("ensure on foot");
        assert_eq!(
            result,
            super::OnFootResult::OnFoot {
                dismounted: true,
                detail: "先从陆行鸟上下来再刷".to_owned(),
            }
        );
        assert_eq!(world.keys_sent(), vec![vec!["Backspace".to_owned()]]);

        let walking = FakeGrindWorld::new(FakeGrindOptions::default());
        let result = ensure_on_foot(&walking, &cancel)
            .await
            .expect("on foot result");
        assert_eq!(
            result,
            super::OnFootResult::OnFoot {
                dismounted: false,
                detail: String::new(),
            }
        );
        assert!(walking.keys_sent().is_empty());
    }
    #[tokio::test]
    async fn grind_pacer_walks_between_corridor_endpoints_and_flips_at_the_goal() {
        let rows = ["1111111", "1000001", "1111111"];
        let data = make_indoor_data(GRIND_MAP, &rows, json!({}));
        let world = FakeGrindWorld::new(FakeGrindOptions {
            map_id: Some(GRIND_MAP),
            cell: Some([1, 1]),
            ..Default::default()
        });
        let cancel = CancellationToken::new();
        let mut session = create_move_session();
        session.live_grids.insert(
            GRIND_MAP,
            make_live_grid(GRIND_MAP, &rows, Vec::new(), [1, 1]),
        );
        let exit_cells = HashSet::new();
        let mut pacer = GrindPacer::new();

        let first = pacer
            .choose_target(
                &world,
                &cancel,
                ChooseTargetOptions {
                    map_id: GRIND_MAP,
                    here: [1, 1],
                    data: &data,
                    exit_cells: &exit_cells,
                    region: None,
                    mode: MoveMode::Walk,
                    session: &mut session,
                    say: None,
                },
            )
            .await
            .expect("first target");
        assert_eq!(first.mode, PaceMode::Line);
        assert_eq!(first.target, [5, 1]);
        assert_eq!(
            first.line.as_ref().map(pace_line_key),
            Some("1,1|5,1".to_owned())
        );

        pacer.record_outcome(&PaceOutcome {
            mode: first.mode,
            target: first.target,
            reached: true,
            blocked: false,
            battles: 0,
        });
        let second = pacer
            .choose_target(
                &world,
                &cancel,
                ChooseTargetOptions {
                    map_id: GRIND_MAP,
                    here: [5, 1],
                    data: &data,
                    exit_cells: &exit_cells,
                    region: None,
                    mode: MoveMode::Walk,
                    session: &mut session,
                    say: None,
                },
            )
            .await
            .expect("second target");
        assert_eq!(second.target, [1, 1]);
    }

    #[tokio::test]
    async fn grind_pacer_switches_lines_after_two_blocked_endpoints_and_falls_back_without_collision()
     {
        let rows = ["1111111", "1000001", "1000001", "1111111"];
        let data = make_indoor_data(GRIND_MAP, &rows, json!({}));
        let world = FakeGrindWorld::new(FakeGrindOptions {
            map_id: Some(GRIND_MAP),
            cell: Some([1, 1]),
            ..Default::default()
        });
        let cancel = CancellationToken::new();
        let mut session = create_move_session();
        session.live_grids.insert(
            GRIND_MAP,
            make_live_grid(GRIND_MAP, &rows, Vec::new(), [1, 1]),
        );
        let exit_cells = HashSet::new();
        let mut pacer = GrindPacer::new();
        for _ in 0..2 {
            let plan = pacer
                .choose_target(
                    &world,
                    &cancel,
                    ChooseTargetOptions {
                        map_id: GRIND_MAP,
                        here: [1, 1],
                        data: &data,
                        exit_cells: &exit_cells,
                        region: None,
                        mode: MoveMode::Walk,
                        session: &mut session,
                        say: None,
                    },
                )
                .await
                .expect("blocked plan");
            assert_eq!(plan.target, [5, 1]);
            pacer.record_outcome(&PaceOutcome {
                mode: plan.mode,
                target: plan.target,
                reached: false,
                blocked: true,
                battles: 0,
            });
        }
        let switched = pacer
            .choose_target(
                &world,
                &cancel,
                ChooseTargetOptions {
                    map_id: GRIND_MAP,
                    here: [1, 1],
                    data: &data,
                    exit_cells: &exit_cells,
                    region: None,
                    mode: MoveMode::Walk,
                    session: &mut session,
                    say: None,
                },
            )
            .await
            .expect("switched plan");
        assert_eq!(switched.mode, PaceMode::Line);
        assert_eq!(switched.target[1], 2);
        assert!(switched.target[0] == 1 || switched.target[0] == 5);

        let mut no_collision_session = create_move_session();
        let mut fallback_pacer = GrindPacer::new();
        let pacer_says = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let says_clone = std::sync::Arc::clone(&pacer_says);
        let say_hook = crate::move_::SayHook::new(move |line| {
            says_clone
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(line.to_owned());
        });
        let fallback = fallback_pacer
            .choose_target(
                &world,
                &cancel,
                ChooseTargetOptions {
                    map_id: GRIND_MAP,
                    here: [1, 1],
                    data: &data,
                    exit_cells: &exit_cells,
                    region: None,
                    mode: MoveMode::Walk,
                    session: &mut no_collision_session,
                    say: Some(say_hook),
                },
            )
            .await
            .expect("fallback plan");
        assert_eq!(fallback.mode, PaceMode::Fallback);
        assert_eq!(fallback.target, [2, 1]);
        let notes = pacer_says
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        assert_eq!(notes.len(), 1);
        assert!(notes[0].contains("读不到地图 500 的实时碰撞"));
        assert!(notes[0].contains("退回"));
    }
}
