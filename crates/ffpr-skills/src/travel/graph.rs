//! Static map graph over the game data (`docs/game-split.md` §3.2 `mapPath` and its block/world
//! zone helpers, §4 `skills/travel/graph.findMapPath`). It never reads an atlas: exits, landing
//! points, collision regions and world terrain all come from data. Only the trip's
//! `unavailable` edges and observed landings are passed in.
//!
//! Corresponds to TypeScript `src/skills/travel/graph.ts`.

use std::collections::{HashMap, HashSet, VecDeque};

use ffpr_data::{
    Cell, FlagState, GameData, GameMapFile, GameMapLookup, LAYER_Z, LocatedExit, MapExit,
    MapRegion, MapRegionOptions, PathCondition, PathNode, ScriptMapEdge, ScriptMapEdgeTrigger,
    TransportKind, Truth, VehicleKind, WorldMode, WorldZones, all_conditions, build_map_region,
    build_world_zones, condition_of_entity, evaluate_path, find_exit_landing, format_path,
    map_layer_at, world_zone_at,
};
use serde::Serialize;

use super::types::{HopKind, MapHop, ObservedLanding, TravelRide};

/// Why a gap was recorded while planning.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum MapPathGapKind {
    Vehicle,
    ScriptEdge,
    UnknownRegion,
    MissingLanding,
    MissingZone,
    GoalRegion,
}

/// One reason the data could not prove a hop.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MapPathGap {
    pub kind: MapPathGapKind,
    pub map_id: i64,
    pub cell: Option<Cell>,
    pub to_map: Option<i64>,
    pub detail: String,
}

/// Why a map path failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum MapPathFailureKind {
    NoRoute,
    MissingData,
    GoalRegion,
    SameMapUnreachable,
}

/// Structured failure reason of [`find_map_path`].
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MapPathFailure {
    pub kind: MapPathFailureKind,
    pub detail: String,
    pub gaps: Vec<MapPathGap>,
}

/// Result of [`find_map_path`].
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum MapPathResult {
    #[serde(rename_all = "camelCase")]
    Found {
        hops: Vec<MapHop>,
        same_map: bool,
        /// Data notes from script edges left unused (unreadable flags/condition, uncertain).
        notes: Vec<String>,
    },
    #[serde(rename_all = "camelCase")]
    Failed { reason: MapPathFailure },
}

impl MapPathResult {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Found { .. } => "found",
            Self::Failed { .. } => "failed",
        }
    }
}

/// Options for [`find_map_path`].
pub struct MapPathOptions<'a> {
    pub data: &'a GameData,
    pub from: i64,
    pub to: i64,
    pub start: Option<Cell>,
    pub start_layer: Option<i32>,
    /// The cell the caller will walk to after the last hop; the landing must reach it.
    pub goal: Option<Cell>,
    pub goal_layer: Option<i32>,
    /// Vehicles that can cross the world map now; the caller reads them before planning.
    pub world_modes: &'a [WorldMode],
    /// Edges that failed in this trip, keyed by `map_edge_key`.
    pub unavailable: Option<&'a HashSet<String>>,
    /// Landings actually observed in this trip, keyed by `exit_edge_key`.
    pub landings: Option<&'a HashMap<String, ObservedLanding>>,
    /// Caller-supplied lifts the data layer does not export.
    pub rides: Option<&'a [TravelRide]>,
    /// Script-driven ChangeMap edges from `data/script.loadScriptMapEdges`.
    pub script_edges: Option<&'a [ScriptMapEdge]>,
    /// Story flags the caller read before planning (`flagKey` format). Absent means unreadable:
    /// an edge whose condition needs a flag is treated as uncertain and not used.
    pub flags: Option<&'a FlagState>,
    /// The vehicle the party is on at the start, if a previous exit put it there.
    pub start_ride: Option<WorldMode>,
}

impl<'a> MapPathOptions<'a> {
    pub fn new(data: &'a GameData, from: i64, to: i64, world_modes: &'a [WorldMode]) -> Self {
        Self {
            data,
            from,
            to,
            start: None,
            start_layer: None,
            goal: None,
            goal_layer: None,
            world_modes,
            unavailable: None,
            landings: None,
            rides: None,
            script_edges: None,
            flags: None,
            start_ride: None,
        }
    }
}

/// Static per-map views built once for one plan.
pub struct MapWorld<'a> {
    pub data: &'a GameData,
    pub maps: HashMap<i64, &'a GameMapFile>,
    pub exits: HashMap<i64, Vec<&'a LocatedExit>>,
    pub rides: HashMap<i64, Vec<&'a TravelRide>>,
    pub script_edges: HashMap<i64, Vec<&'a ScriptMapEdge>>,
}

impl GameMapLookup for MapWorld<'_> {
    fn get_map(&self, id: i64) -> Option<&GameMapFile> {
        self.maps.get(&id).copied()
    }
}

/// Static caches for one plan; never persisted and never shared between trips.
#[derive(Default)]
pub struct GraphCache {
    pub regions: HashMap<String, Option<MapRegion>>,
    pub zones: HashMap<String, Option<WorldZones>>,
}

/// Creates an empty graph cache.
pub fn create_graph_cache() -> GraphCache {
    GraphCache::default()
}

/// Builds the static map views for one plan.
pub fn map_world<'a>(
    data: &'a GameData,
    rides: &'a [TravelRide],
    script_edges: &'a [ScriptMapEdge],
) -> MapWorld<'a> {
    let mut maps = HashMap::new();
    for map in &data.maps {
        maps.insert(map.id, &map.file);
    }
    let mut exits: HashMap<i64, Vec<&'a LocatedExit>> = HashMap::new();
    for exit in &data.exits {
        exits.entry(exit.map_id).or_default().push(exit);
    }
    let mut by_map: HashMap<i64, Vec<&'a TravelRide>> = HashMap::new();
    for ride in rides {
        by_map.entry(ride.from).or_default().push(ride);
    }
    let mut edges_by_map: HashMap<i64, Vec<&'a ScriptMapEdge>> = HashMap::new();
    for edge in script_edges {
        edges_by_map.entry(edge.map_id).or_default().push(edge);
    }
    MapWorld {
        data,
        maps,
        exits,
        rides: by_map,
        script_edges: edges_by_map,
    }
}

/// Whether the map is a world map with terrain data.
pub fn is_world_map(world: &MapWorld<'_>, map_id: i64) -> bool {
    world
        .maps
        .get(&map_id)
        .is_some_and(|map| map.world.is_some())
}

/// All static exits of one map.
pub fn exits_of<'a, 'w>(world: &'w MapWorld<'a>, map_id: i64) -> &'w [&'a LocatedExit] {
    world.exits.get(&map_id).map_or(&[], Vec::as_slice)
}

/// Caller-supplied lifts of one map.
pub fn rides_of<'a, 'w>(world: &'w MapWorld<'a>, map_id: i64) -> &'w [&'a TravelRide] {
    world.rides.get(&map_id).map_or(&[], Vec::as_slice)
}

/// Script-driven edges of one map.
pub fn script_edges_of<'a, 'w>(world: &'w MapWorld<'a>, map_id: i64) -> &'w [&'a ScriptMapEdge] {
    world.script_edges.get(&map_id).map_or(&[], Vec::as_slice)
}

/// A script edge tried from one region gets its own per-trip key.
pub fn script_edge_key(from: i64, cell: Cell, to: i64, script_id: i64) -> String {
    format!("{from}:{},{}:{to}:script:{script_id}", cell[0], cell[1])
}

/// The static landing of one exit, or null when the data cannot resolve it.
pub fn landing_of(
    world: &MapWorld<'_>,
    source_map: i64,
    exit: &MapExit,
) -> Option<ObservedLanding> {
    find_exit_landing(world, source_map, exit).map(|landing| ObservedLanding {
        cell: landing.cell,
        layer: landing.layer,
    })
}

/// The height an exit's collision-layer name names; null for an unknown/absent name.
pub fn exit_layer(exit: &MapExit) -> Option<i32> {
    match &exit.layer {
        None | Some(None) => None,
        Some(Some(name)) => LAYER_Z
            .iter()
            .find_map(|&(layer_name, z)| (layer_name == name).then_some(z)),
    }
}

/// One exit edge, independent of the region it is tried from.
pub fn exit_edge_key(from: i64, cell: Cell, to: i64) -> String {
    format!("{from}:{},{}:{to}:exit", cell[0], cell[1])
}

/// An exit tried from one region is only closed there (old task 74): the same exit may still
/// work after entering the map somewhere else. `at` null means "landing unknown", which never
/// matches a key and keeps the optimistic "try it and see".
pub fn map_edge_key(from: i64, at: Option<Cell>, cell: Cell, to: i64, kind: HopKind) -> String {
    let where_text = match at {
        None => "?".to_owned(),
        Some([x, y]) => format!("{x},{y}"),
    };
    format!(
        "{from}@{where_text}:{},{}:{to}:{}",
        cell[0],
        cell[1],
        kind.as_str()
    )
}

/// Three-valued static reachability inside one map.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum StaticReach {
    Reachable,
    Unreachable,
    #[serde(rename_all = "camelCase")]
    Unknown {
        detail: String,
    },
}

impl StaticReach {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Reachable => "reachable",
            Self::Unreachable => "unreachable",
            Self::Unknown { .. } => "unknown",
        }
    }

    pub fn detail(&self) -> Option<&str> {
        match self {
            Self::Unknown { detail } => Some(detail),
            _ => None,
        }
    }
}

fn region_at<'c>(
    world: &MapWorld<'_>,
    map_id: i64,
    center: Cell,
    cache: &'c mut GraphCache,
) -> Option<&'c MapRegion> {
    let key = format!("{map_id}:{},{}", center[0], center[1]);
    if !cache.regions.contains_key(&key) {
        let file = world.maps.get(&map_id).copied();
        let region = file.and_then(|file| {
            build_map_region(
                file,
                &MapRegionOptions {
                    center: Some(center),
                    ..Default::default()
                },
            )
        });
        cache.regions.insert(key.clone(), region);
    }
    cache.regions.get(&key).and_then(Option::as_ref)
}

fn zones_for<'c>(
    world: &MapWorld<'_>,
    map_id: i64,
    modes: &[WorldMode],
    cache: &'c mut GraphCache,
) -> Option<&'c WorldZones> {
    let mode_text: Vec<&str> = modes.iter().map(|mode| mode.as_str()).collect();
    let key = format!("{map_id}:{}", mode_text.join(","));
    if !cache.zones.contains_key(&key) {
        let map = world.maps.get(&map_id).and_then(|file| file.world.as_ref());
        let zones = map.and_then(|world| build_world_zones(world, modes));
        cache.zones.insert(key.clone(), zones);
    }
    cache.zones.get(&key).and_then(Option::as_ref)
}

/// The zone exactly at the cell; a sea/land check must not borrow a neighbour's zone.
pub fn world_zone_at_cell(
    world: &MapWorld<'_>,
    map_id: i64,
    cell: Cell,
    modes: &[WorldMode],
    cache: &mut GraphCache,
) -> Option<i32> {
    let zones = zones_for(world, map_id, modes, cache);
    zones.and_then(|zones| world_zone_at(zones, cell))
}

/// The zone at the cell or one of its four neighbours; an entrance can sit just outside.
pub fn world_zone_near(
    world: &MapWorld<'_>,
    map_id: i64,
    cell: Cell,
    modes: &[WorldMode],
    cache: &mut GraphCache,
) -> Option<i32> {
    let zones = zones_for(world, map_id, modes, cache)?;
    let direct = world_zone_at(zones, cell);
    if direct.is_some() {
        return direct;
    }
    let neighbours: [Cell; 4] = [
        [cell[0] + 1, cell[1]],
        [cell[0] - 1, cell[1]],
        [cell[0], cell[1] + 1],
        [cell[0], cell[1] - 1],
    ];
    for neighbour in neighbours {
        if let Some(zone) = world_zone_at(zones, neighbour) {
            return Some(zone);
        }
    }
    None
}

/// Whether one map's own static layers take the party from `from` to `goal`. A missing map
/// region or an off-grid cell is `unknown`, not "disconnected" (§7 item 8): the live walk may
/// still know a stair the collision data does not. Exit reachability uses the real layered
/// search, never "the whole map is one block" (T:1011).
pub fn static_reach(
    world: &MapWorld<'_>,
    map_id: i64,
    from: ObservedLanding,
    goal: Cell,
    goal_layer: Option<i32>,
    cache: &mut GraphCache,
) -> StaticReach {
    if is_world_map(world, map_id) {
        let modes = [WorldMode::Walk];
        let Some(zones) = zones_for(world, map_id, &modes, cache) else {
            return StaticReach::Unknown {
                detail: format!("世界地图 {map_id} 没有地形数据"),
            };
        };
        let Some(from_zone) = world_zone_at(zones, from.cell) else {
            return StaticReach::Unknown {
                detail: format!("世界地图 {map_id} 的起点不在步行区"),
            };
        };
        let Some(goal_zone) = world_zone_at(zones, goal) else {
            return StaticReach::Unreachable;
        };
        return if from_zone == goal_zone {
            StaticReach::Reachable
        } else {
            StaticReach::Unreachable
        };
    }
    let file = world.maps.get(&map_id).copied();
    // A wall-centered start is only forced open when it touches real floor. An isolated wall
    // cell is an unproven start (a stale post-map-change cell), not a one-cell region that makes
    // every exit unreachable (11-24, 193 (15,2) from the previous map).
    if let Some(file) = file
        && map_layer_at(file, from.cell).is_none()
        && !neighbours_of(from.cell)
            .iter()
            .any(|&neighbour| map_layer_at(file, neighbour).is_some())
    {
        return StaticReach::Unknown {
            detail: format!(
                "地图 {map_id} 的起点 ({}, {}) 不在碰撞网格里",
                from.cell[0], from.cell[1]
            ),
        };
    }
    let Some(region) = region_at(world, map_id, from.cell, cache) else {
        return StaticReach::Unknown {
            detail: format!("没有地图 {map_id} 的碰撞数据"),
        };
    };
    let start = region.blocks_at(from.cell, from.layer);
    let target = region.blocks_at(goal, goal_layer);
    if start.is_empty() || target.is_empty() {
        return StaticReach::Unknown {
            detail: format!("地图 {map_id} 的起点或目标不在静态网格里"),
        };
    }
    if region.reachable(&start, goal, goal_layer).ok {
        StaticReach::Reachable
    } else {
        StaticReach::Unreachable
    }
}

/// The world-map terrain a vehicle kind crosses. An object's `target_transportation_ids` is an
/// allow-list and is never read from an exit name (11-24: names found only a few of the 74
/// vehicle-only entrances). `magicalArmor` has no world terrain, so it returns null.
fn world_mode_of_vehicle(kind: VehicleKind) -> Option<WorldMode> {
    match kind {
        VehicleKind::Ship => Some(WorldMode::Ship),
        VehicleKind::Chocobo => Some(WorldMode::Chocobo),
        VehicleKind::BlackChocobo => Some(WorldMode::BlackChocobo),
        VehicleKind::Drake => Some(WorldMode::Drake),
        VehicleKind::Airship => Some(WorldMode::Airship),
        VehicleKind::Submarine => Some(WorldMode::Submarine),
        VehicleKind::MagicalArmor => None,
    }
}

/// One transport allow-list entry as a travel mode; null when it has no world terrain.
pub fn world_mode_of_transport(kind: TransportKind) -> Option<WorldMode> {
    match kind {
        TransportKind::Walk => Some(WorldMode::Walk),
        TransportKind::Ship => Some(WorldMode::Ship),
        TransportKind::Chocobo => Some(WorldMode::Chocobo),
        TransportKind::BlackChocobo => Some(WorldMode::BlackChocobo),
        TransportKind::Drake => Some(WorldMode::Drake),
        TransportKind::Airship => Some(WorldMode::Airship),
        TransportKind::Submarine => Some(WorldMode::Submarine),
        TransportKind::MagicalArmor => None,
    }
}

/// The ride an exit script leaves the party on; an effect, never the entrance condition.
fn after_mode_of(exit: &MapExit) -> Option<WorldMode> {
    exit.vehicle_after_exit.and_then(world_mode_of_vehicle)
}

/// The exit's full allow-list; null means no list, [] means no represented mode.
fn allowed_modes_of(exit: &MapExit) -> Option<Vec<WorldMode>> {
    let allowed = exit.allowed_transport.as_ref()?;
    let mut modes: Vec<WorldMode> = Vec::new();
    for kind in allowed {
        if let Some(mode) = world_mode_of_transport(*kind)
            && !modes.contains(&mode)
        {
            modes.push(mode);
        }
    }
    Some(modes)
}

/// The single required vehicle, from the walk-aware allow-list or the older single field.
fn required_mode_of(exit: &MapExit) -> Option<WorldMode> {
    if let Some(allowed) = allowed_modes_of(exit) {
        let vehicles: Vec<WorldMode> = allowed
            .iter()
            .copied()
            .filter(|&mode| mode != WorldMode::Walk)
            .collect();
        if allowed.contains(&WorldMode::Walk) || vehicles.len() != 1 {
            return None;
        }
        return vehicles.first().copied();
    }
    exit.requires_vehicle.and_then(world_mode_of_vehicle)
}

#[derive(Debug, Clone, Copy)]
struct NodeIdentity {
    map_id: i64,
    landing: Option<ObservedLanding>,
    /// The world block this landing is in; null for an indoor map or an unreadable zone.
    world_zone: Option<i32>,
    /// A vehicle the previous exit put the party on; null unless predicted by `vehicleAfterExit`.
    ride: Option<WorldMode>,
}

#[derive(Debug, Clone)]
struct SearchNode {
    identity: NodeIdentity,
    path: Vec<MapHop>,
}

fn node_key(world: &MapWorld<'_>, node: &NodeIdentity) -> String {
    let ride = node
        .ride
        .map_or("-".to_owned(), |mode| mode.as_str().to_owned());
    if is_world_map(world, node.map_id) {
        let zone = node
            .world_zone
            .map_or_else(|| "?".to_owned(), |zone| zone.to_string());
        return format!("{}@world:{}:{}", node.map_id, zone, ride);
    }
    match node.landing {
        None => format!("{}@?:{}", node.map_id, ride),
        Some(landing) => format!(
            "{}@{},{}:{}",
            node.map_id, landing.cell[0], landing.cell[1], ride
        ),
    }
}

/// Modes for one node: the live set plus a vehicle a previous exit put the party on.
fn modes_for_node(node: &NodeIdentity, world_modes: &[WorldMode]) -> Vec<WorldMode> {
    match node.ride {
        Some(ride) if !world_modes.contains(&ride) => {
            let mut modes = world_modes.to_vec();
            modes.push(ride);
            modes
        }
        _ => world_modes.to_vec(),
    }
}

struct Verified {
    ok: bool,
    proven: bool,
    detail: String,
}

/// Task 140/171: the last hop must land in the goal's own block, not merely on its map. A
/// landing the data cannot resolve keeps the old optimistic "walk in and see", but says it was
/// not proven.
fn last_hop_verified(
    world: &MapWorld<'_>,
    to: i64,
    landing: Option<ObservedLanding>,
    goal: Option<Cell>,
    goal_layer: Option<i32>,
    cache: &mut GraphCache,
) -> Verified {
    let Some(goal) = goal else {
        return Verified {
            ok: true,
            proven: false,
            detail: String::new(),
        };
    };
    if is_world_map(world, to) {
        let modes = [WorldMode::Walk];
        let Some(zones) = zones_for(world, to, &modes, cache) else {
            return Verified {
                ok: true,
                proven: false,
                detail: format!("世界地图 {to} 没有地形数据,落点没法核对"),
            };
        };
        let target_zone = world_zone_at(zones, goal);
        let land_zone = landing.and_then(|landing| world_zone_at(zones, landing.cell));
        if target_zone.is_none() || land_zone.is_none() {
            return Verified {
                ok: true,
                proven: false,
                detail: format!("世界地图 {to} 的落点或目标不在步行区"),
            };
        }
        if target_zone == land_zone {
            return Verified {
                ok: true,
                proven: true,
                detail: String::new(),
            };
        }
        let landing_text = match landing {
            None => "读不到".to_owned(),
            Some(landing) => format!("({}, {})", landing.cell[0], landing.cell[1]),
        };
        return Verified {
            ok: false,
            proven: true,
            detail: format!(
                "落点 {landing_text} 不在目标 ({}, {}) 的步行区",
                goal[0], goal[1]
            ),
        };
    }
    let Some(landing) = landing else {
        return Verified {
            ok: true,
            proven: false,
            detail: format!("地图 {to} 的落点没记过,只能进去再看"),
        };
    };
    let reach = static_reach(world, to, landing, goal, goal_layer, cache);
    match reach {
        StaticReach::Reachable => Verified {
            ok: true,
            proven: true,
            detail: String::new(),
        },
        StaticReach::Unknown { detail } => Verified {
            ok: true,
            proven: false,
            detail,
        },
        StaticReach::Unreachable => Verified {
            ok: false,
            proven: true,
            detail: format!(
                "地图 {to} 的落点 ({}, {}) 到不了目标 ({}, {})",
                landing.cell[0], landing.cell[1], goal[0], goal[1]
            ),
        },
    }
}

fn add_gap(gaps: &mut Vec<MapPathGap>, gap: MapPathGap) {
    if gaps.len() >= 12 {
        return;
    }
    if gaps
        .iter()
        .any(|entry| entry.detail == gap.detail && entry.cell == gap.cell)
    {
        return;
    }
    gaps.push(gap);
}

fn add_note(notes: &mut Vec<String>, detail: String) {
    if notes.len() >= 12 {
        return;
    }
    if !notes.contains(&detail) {
        notes.push(detail);
    }
}

/// A script edge's full condition: the ChangeMap effect's path plus the exported event object's
/// own flag conditions when that row is readable. A null entity condition means the opening flow
/// was unreadable, but the data layer's `uncertain` flag already covers the edges where that
/// makes the condition unusable; unrelated unconditional elevators must stay usable.
fn script_condition_of(edge: &ScriptMapEdge) -> PathCondition {
    match &edge.entity_condition {
        None => edge.condition.clone(),
        Some(entity_conditions) => {
            let mut conditions = vec![edge.condition.clone()];
            conditions.extend(entity_conditions.iter().map(condition_of_entity));
            all_conditions(conditions)
        }
    }
}

enum ScriptEdgeUse {
    Usable,
    Skip { detail: Option<String> },
}

/// Whether one script edge may be used now. The data layer marks incomplete edges; those and
/// conditional edges without readable flags stay unused, never optimistically on.
fn script_edge_use(edge: &ScriptMapEdge, flags: Option<&FlagState>) -> ScriptEdgeUse {
    let label = format!(
        "地图 {} {} 的脚本换图边「{}」",
        edge.map_id,
        cell_text(edge.cell),
        edge.object_name
    );
    if edge.uncertain {
        return ScriptEdgeUse::Skip {
            detail: Some(format!(
                "{label}不确定（{}），默认不用",
                edge.reason.as_deref().unwrap_or("数据层没有说明原因")
            )),
        };
    }
    if edge.to_map.is_none() || edge.landing.is_none() || edge.cell.is_none() {
        return ScriptEdgeUse::Skip {
            detail: Some(format!("{label}缺少目标或落点，按不确定不用")),
        };
    }
    let condition = script_condition_of(edge);
    if matches!(condition.node(), PathNode::Unknown { .. }) {
        return ScriptEdgeUse::Skip {
            detail: Some(format!("{label}的条件不完整，按不确定不用")),
        };
    }
    if matches!(condition.node(), PathNode::Always) {
        return ScriptEdgeUse::Usable;
    }
    let Some(flags) = flags else {
        return ScriptEdgeUse::Skip {
            detail: Some(format!(
                "{label}要剧情旗标（{}），调用方没给旗标，按不确定不用",
                format_path(&condition)
            )),
        };
    };
    match evaluate_path(&condition, flags) {
        Truth::True => ScriptEdgeUse::Usable,
        Truth::False => ScriptEdgeUse::Skip { detail: None },
        Truth::Unknown => ScriptEdgeUse::Skip {
            detail: Some(format!(
                "{label}的条件按当前旗标判不了（{}），按不确定不用",
                format_path(&condition)
            )),
        },
    }
}

/// A step edge is walked onto; an interact edge needs a reachable neighbour to stand on.
fn script_trigger_reach(
    world: &MapWorld<'_>,
    node: &SearchNode,
    edge: &ScriptMapEdge,
    cache: &mut GraphCache,
) -> StaticReach {
    let Some(landing) = node.identity.landing else {
        return StaticReach::Unknown {
            detail: "起点格子读不到".to_owned(),
        };
    };
    let Some(cell) = edge.cell else {
        return StaticReach::Unknown {
            detail: "触发格读不到".to_owned(),
        };
    };
    if edge.trigger == ScriptMapEdgeTrigger::Step {
        let layer = edge.layer.as_deref().and_then(|name| {
            LAYER_Z
                .iter()
                .find_map(|&(layer_name, z)| (layer_name == name).then_some(z))
        });
        return static_reach(world, node.identity.map_id, landing, cell, layer, cache);
    }
    let mut unknown: Option<StaticReach> = None;
    for stand in neighbours_of(cell) {
        let reach = static_reach(world, node.identity.map_id, landing, stand, None, cache);
        if matches!(reach, StaticReach::Reachable) {
            return reach;
        }
        if matches!(reach, StaticReach::Unknown { .. }) {
            unknown = Some(reach);
        }
    }
    unknown.unwrap_or(StaticReach::Unreachable)
}

fn neighbours_of(cell: Cell) -> [Cell; 4] {
    [
        [cell[0] - 1, cell[1]],
        [cell[0] + 1, cell[1]],
        [cell[0], cell[1] - 1],
        [cell[0], cell[1] + 1],
    ]
}

/// A route over the data's exits, script-driven map changes and lifts, or a structured failure.
/// A node is (map, landing) indoors and (map, world zone) on the world map, plus the vehicle a
/// previous exit put the party on. Script edges are only used when their flag condition is true;
/// an unreadable flag state makes them uncertain, never usable.
pub fn find_map_path(options: &MapPathOptions<'_>) -> MapPathResult {
    let script_edges = options.script_edges.unwrap_or(&[]);
    let world = map_world(options.data, options.rides.unwrap_or(&[]), script_edges);
    let mut cache = create_graph_cache();
    let world_modes = options.world_modes;
    let flags = options.flags;
    let mut gaps: Vec<MapPathGap> = Vec::new();
    let mut script_gaps: Vec<MapPathGap> = Vec::new();
    let mut notes: Vec<String> = Vec::new();
    let unavailable = options.unavailable;
    let landings = options.landings;
    if !world.maps.contains_key(&options.from) {
        return MapPathResult::Failed {
            reason: MapPathFailure {
                kind: MapPathFailureKind::MissingData,
                detail: format!("没有地图 {} 的静态数据", options.from),
                gaps,
            },
        };
    }
    if !world.maps.contains_key(&options.to) {
        return MapPathResult::Failed {
            reason: MapPathFailure {
                kind: MapPathFailureKind::MissingData,
                detail: format!("没有地图 {} 的静态数据", options.to),
                gaps,
            },
        };
    }
    let start_landing = options.start.map(|cell| ObservedLanding {
        cell,
        layer: options.start_layer,
    });
    let start_ride = options.start_ride;
    let mut start_modes = world_modes.to_vec();
    if let Some(ride) = start_ride
        && !start_modes.contains(&ride)
    {
        start_modes.push(ride);
    }
    let start_zone = if is_world_map(&world, options.from) && start_landing.is_some() {
        start_landing.and_then(|landing| {
            world_zone_near(&world, options.from, landing.cell, &start_modes, &mut cache)
        })
    } else {
        None
    };

    if options.from == options.to {
        if options.goal.is_none() {
            return MapPathResult::Found {
                hops: Vec::new(),
                same_map: true,
                notes,
            };
        }
        if let Some(landing) = start_landing {
            let Some(goal) = options.goal else {
                return MapPathResult::Found {
                    hops: Vec::new(),
                    same_map: true,
                    notes,
                };
            };
            let reach = static_reach(
                &world,
                options.from,
                landing,
                goal,
                options.goal_layer,
                &mut cache,
            );
            if !matches!(reach, StaticReach::Unreachable) {
                return MapPathResult::Found {
                    hops: Vec::new(),
                    same_map: true,
                    notes,
                };
            }
        } else {
            // No start cell means no proof that a detour is needed; keep the old "already there".
            return MapPathResult::Found {
                hops: Vec::new(),
                same_map: true,
                notes,
            };
        }
    }

    let start = SearchNode {
        identity: NodeIdentity {
            map_id: options.from,
            landing: start_landing,
            world_zone: start_zone,
            ride: start_ride,
        },
        path: Vec::new(),
    };
    let mut queue: VecDeque<SearchNode> = VecDeque::from([start.clone()]);
    let mut seen: HashSet<String> = HashSet::from([node_key(&world, &start.identity)]);
    while let Some(node) = queue.pop_front() {
        let identity = &node.identity;
        let modes = modes_for_node(identity, world_modes);
        for edge_ref in script_edges_of(&world, identity.map_id) {
            let edge = *edge_ref;
            let use_edge = script_edge_use(edge, flags);
            if let ScriptEdgeUse::Skip { detail } = use_edge {
                if let Some(detail) = detail {
                    add_note(&mut notes, detail.clone());
                    add_gap(
                        &mut script_gaps,
                        MapPathGap {
                            kind: MapPathGapKind::ScriptEdge,
                            map_id: identity.map_id,
                            cell: edge.cell,
                            to_map: edge.to_map,
                            detail,
                        },
                    );
                }
                continue;
            }
            let (Some(to_map), Some(target), Some(cell)) = (edge.to_map, edge.landing, edge.cell)
            else {
                continue;
            };
            let edge_key = map_edge_key(
                identity.map_id,
                identity.landing.map(|landing| landing.cell),
                cell,
                to_map,
                HopKind::Script,
            );
            if unavailable.is_some_and(|set| set.contains(&edge_key)) {
                continue;
            }
            if is_world_map(&world, identity.map_id) {
                if let Some(world_zone) = identity.world_zone {
                    let Some(zone) =
                        world_zone_near(&world, identity.map_id, cell, &modes, &mut cache)
                    else {
                        continue;
                    };
                    if zone != world_zone {
                        continue;
                    }
                }
            } else if identity.landing.is_some() {
                let reach = script_trigger_reach(&world, &node, edge, &mut cache);
                if matches!(reach, StaticReach::Unreachable) {
                    continue;
                }
                if let StaticReach::Unknown { detail } = reach {
                    add_gap(
                        &mut gaps,
                        MapPathGap {
                            kind: MapPathGapKind::UnknownRegion,
                            map_id: identity.map_id,
                            cell: edge.cell,
                            to_map: Some(to_map),
                            detail,
                        },
                    );
                }
            }
            let landing = landings
                .and_then(|map| {
                    map.get(&script_edge_key(
                        identity.map_id,
                        cell,
                        to_map,
                        edge.script_id,
                    ))
                })
                .copied()
                .unwrap_or(ObservedLanding {
                    cell: target,
                    layer: edge.landing_layer,
                });
            let hop = MapHop {
                from: identity.map_id,
                to: to_map,
                cell,
                kind: HopKind::Script,
                name: edge.object_name.clone(),
                required_mode: None,
                allowed_modes: None,
                after_mode: None,
                landing: Some(landing.cell),
                landing_layer: landing.layer,
                verified: false,
                direction: None,
                press: None,
                trigger: Some(edge.trigger),
                script_id: Some(edge.script_id),
            };
            if to_map == options.to {
                let check = last_hop_verified(
                    &world,
                    options.to,
                    Some(landing),
                    options.goal,
                    options.goal_layer,
                    &mut cache,
                );
                if !check.ok {
                    add_gap(
                        &mut gaps,
                        MapPathGap {
                            kind: MapPathGapKind::GoalRegion,
                            map_id: identity.map_id,
                            cell: edge.cell,
                            to_map: Some(to_map),
                            detail: check.detail,
                        },
                    );
                    continue;
                }
                let mut hops = node.path.clone();
                let mut verified_hop = hop;
                verified_hop.verified = check.proven;
                hops.push(verified_hop);
                return MapPathResult::Found {
                    hops,
                    same_map: options.from == options.to,
                    notes,
                };
            }
            let Some(next) = next_node(
                &world,
                to_map,
                Some(landing),
                &modes,
                None,
                &mut cache,
                &mut gaps,
            ) else {
                continue;
            };
            let key = node_key(&world, &next);
            if seen.contains(&key) {
                continue;
            }
            seen.insert(key);
            let mut path = node.path.clone();
            path.push(hop);
            queue.push_back(SearchNode {
                identity: next,
                path,
            });
        }
        for exit_ref in exits_of(&world, identity.map_id) {
            let exit: &LocatedExit = exit_ref;
            let edge_key = map_edge_key(
                identity.map_id,
                identity.landing.map(|landing| landing.cell),
                exit.cell,
                exit.to_map,
                HopKind::Exit,
            );
            if unavailable.is_some_and(|set| set.contains(&edge_key)) {
                continue;
            }
            let required = required_mode_of(exit);
            let allowed = allowed_modes_of(exit);
            if let Some(allowed) = &allowed {
                let allowed_text = modes_text(allowed);
                if allowed.is_empty() {
                    add_gap(
                        &mut gaps,
                        MapPathGap {
                            kind: MapPathGapKind::Vehicle,
                            map_id: identity.map_id,
                            cell: Some(exit.cell),
                            to_map: Some(exit.to_map),
                            detail: format!(
                                "地图 {} ({}, {}) 的交通方式名单没有能走世界地图的方式",
                                identity.map_id, exit.cell[0], exit.cell[1]
                            ),
                        },
                    );
                    continue;
                }
                if !allowed.iter().any(|mode| modes.contains(mode)) {
                    add_gap(
                        &mut gaps,
                        MapPathGap {
                            kind: MapPathGapKind::Vehicle,
                            map_id: identity.map_id,
                            cell: Some(exit.cell),
                            to_map: Some(exit.to_map),
                            detail: format!(
                                "地图 {} ({}, {}) 只允许 {}，现在可用 {}",
                                identity.map_id,
                                exit.cell[0],
                                exit.cell[1],
                                allowed_text,
                                modes_text(&modes)
                            ),
                        },
                    );
                    continue;
                }
                if !allowed.contains(&WorldMode::Walk) && allowed.len() != 1 {
                    add_gap(
                        &mut gaps,
                        MapPathGap {
                            kind: MapPathGapKind::Vehicle,
                            map_id: identity.map_id,
                            cell: Some(exit.cell),
                            to_map: Some(exit.to_map),
                            detail: format!(
                                "地图 {} ({}, {}) 允许 {}，出行只会在名单只有一种交通工具时自动选",
                                identity.map_id, exit.cell[0], exit.cell[1], allowed_text
                            ),
                        },
                    );
                    continue;
                }
            }
            if allowed.is_none()
                && (exit.requires_vehicle == Some(VehicleKind::MagicalArmor)
                    || (required.is_none() && exit.requires_vehicle.is_some()))
            {
                add_gap(
                    &mut gaps,
                    MapPathGap {
                        kind: MapPathGapKind::Vehicle,
                        map_id: identity.map_id,
                        cell: Some(exit.cell),
                        to_map: Some(exit.to_map),
                        detail: format!(
                            "地图 {} ({}, {}) 要求的交通工具 {} 没有世界地形",
                            identity.map_id,
                            exit.cell[0],
                            exit.cell[1],
                            exit.requires_vehicle.map_or("?", VehicleKind::as_str)
                        ),
                    },
                );
                continue;
            }
            if let Some(required) = required
                && !modes.contains(&required)
            {
                add_gap(
                    &mut gaps,
                    MapPathGap {
                        kind: MapPathGapKind::Vehicle,
                        map_id: identity.map_id,
                        cell: Some(exit.cell),
                        to_map: Some(exit.to_map),
                        detail: format!(
                            "地图 {} ({}, {}) 需要 {} 才能走",
                            identity.map_id,
                            exit.cell[0],
                            exit.cell[1],
                            required.as_str()
                        ),
                    },
                );
                continue;
            }
            if is_world_map(&world, identity.map_id) {
                if let Some(world_zone) = identity.world_zone {
                    let Some(zone) =
                        world_zone_near(&world, identity.map_id, exit.cell, &modes, &mut cache)
                    else {
                        continue;
                    };
                    if zone != world_zone {
                        continue;
                    }
                }
            } else if let Some(landing) = identity.landing {
                let reach = static_reach(
                    &world,
                    identity.map_id,
                    landing,
                    exit.cell,
                    exit_layer(exit),
                    &mut cache,
                );
                if matches!(reach, StaticReach::Unreachable) {
                    continue;
                }
                if let StaticReach::Unknown { detail } = reach {
                    add_gap(
                        &mut gaps,
                        MapPathGap {
                            kind: MapPathGapKind::UnknownRegion,
                            map_id: identity.map_id,
                            cell: Some(exit.cell),
                            to_map: Some(exit.to_map),
                            detail,
                        },
                    );
                }
            }
            let static_landing = landing_of(&world, identity.map_id, exit);
            if static_landing.is_none() {
                add_gap(
                    &mut gaps,
                    MapPathGap {
                        kind: MapPathGapKind::MissingLanding,
                        map_id: identity.map_id,
                        cell: Some(exit.cell),
                        to_map: Some(exit.to_map),
                        detail: format!(
                            "地图 {} ({}, {}) 到地图 {} 的落点没记过",
                            identity.map_id, exit.cell[0], exit.cell[1], exit.to_map
                        ),
                    },
                );
            }
            let observed = landings.and_then(|map| {
                map.get(&exit_edge_key(identity.map_id, exit.cell, exit.to_map))
                    .copied()
            });
            let landing = observed.or(static_landing);
            let after_mode = after_mode_of(exit);
            let hop = MapHop {
                from: identity.map_id,
                to: exit.to_map,
                cell: exit.cell,
                kind: HopKind::Exit,
                name: exit.name.clone(),
                required_mode: required,
                allowed_modes: allowed,
                after_mode,
                landing: landing.map(|landing| landing.cell),
                landing_layer: landing.and_then(|landing| landing.layer),
                verified: false,
                direction: None,
                press: None,
                trigger: None,
                script_id: None,
            };
            if exit.to_map == options.to {
                let check = last_hop_verified(
                    &world,
                    options.to,
                    landing,
                    options.goal,
                    options.goal_layer,
                    &mut cache,
                );
                if !check.ok {
                    add_gap(
                        &mut gaps,
                        MapPathGap {
                            kind: MapPathGapKind::GoalRegion,
                            map_id: identity.map_id,
                            cell: Some(exit.cell),
                            to_map: Some(exit.to_map),
                            detail: check.detail,
                        },
                    );
                    continue;
                }
                let mut hops = node.path.clone();
                let mut verified_hop = hop;
                verified_hop.verified = check.proven;
                hops.push(verified_hop);
                return MapPathResult::Found {
                    hops,
                    same_map: options.from == options.to,
                    notes,
                };
            }
            let Some(next) = next_node(
                &world,
                exit.to_map,
                landing,
                &modes,
                after_mode,
                &mut cache,
                &mut gaps,
            ) else {
                continue;
            };
            let key = node_key(&world, &next);
            if seen.contains(&key) {
                continue;
            }
            seen.insert(key);
            let mut path = node.path.clone();
            path.push(hop);
            queue.push_back(SearchNode {
                identity: next,
                path,
            });
        }
        for ride_ref in rides_of(&world, identity.map_id) {
            let ride: &TravelRide = ride_ref;
            let edge_key = map_edge_key(
                identity.map_id,
                identity.landing.map(|landing| landing.cell),
                ride.cell,
                ride.to,
                HopKind::Ride,
            );
            if unavailable.is_some_and(|set| set.contains(&edge_key)) {
                continue;
            }
            if is_world_map(&world, identity.map_id) {
                if let Some(world_zone) = identity.world_zone {
                    let Some(zone) =
                        world_zone_near(&world, identity.map_id, ride.cell, &modes, &mut cache)
                    else {
                        continue;
                    };
                    if zone != world_zone {
                        continue;
                    }
                }
            } else if let Some(landing) = identity.landing {
                let reach = static_reach(
                    &world,
                    identity.map_id,
                    landing,
                    ride.cell,
                    None,
                    &mut cache,
                );
                if matches!(reach, StaticReach::Unreachable) {
                    continue;
                }
            }
            let landing = ride.landing.map(|cell| ObservedLanding {
                cell,
                layer: ride.landing_layer,
            });
            let hop = MapHop {
                from: identity.map_id,
                to: ride.to,
                cell: ride.cell,
                kind: HopKind::Ride,
                name: String::new(),
                required_mode: None,
                allowed_modes: None,
                after_mode: None,
                landing: ride.landing,
                landing_layer: ride.landing_layer,
                verified: false,
                direction: Some(ride.direction.clone()),
                press: ride.press,
                trigger: None,
                script_id: None,
            };
            if ride.to == options.to {
                let check = last_hop_verified(
                    &world,
                    options.to,
                    landing,
                    options.goal,
                    options.goal_layer,
                    &mut cache,
                );
                if !check.ok {
                    add_gap(
                        &mut gaps,
                        MapPathGap {
                            kind: MapPathGapKind::GoalRegion,
                            map_id: identity.map_id,
                            cell: Some(ride.cell),
                            to_map: Some(ride.to),
                            detail: check.detail,
                        },
                    );
                    continue;
                }
                let mut hops = node.path.clone();
                let mut verified_hop = hop;
                verified_hop.verified = check.proven;
                hops.push(verified_hop);
                return MapPathResult::Found {
                    hops,
                    same_map: options.from == options.to,
                    notes,
                };
            }
            let Some(next) = next_node(
                &world, ride.to, landing, &modes, None, &mut cache, &mut gaps,
            ) else {
                continue;
            };
            let key = node_key(&world, &next);
            if seen.contains(&key) {
                continue;
            }
            seen.insert(key);
            let mut path = node.path.clone();
            path.push(hop);
            queue.push_back(SearchNode {
                identity: next,
                path,
            });
        }
    }

    for gap in script_gaps {
        add_gap(&mut gaps, gap);
    }
    if options.from == options.to {
        return MapPathResult::Failed {
            reason: MapPathFailure {
                kind: MapPathFailureKind::SameMapUnreachable,
                detail: format!(
                    "地图 {} 里没有从 {} 到 {} 的路,绕别的图也没有走通",
                    options.from,
                    cell_text(options.start),
                    cell_text(options.goal)
                ),
                gaps,
            },
        };
    }
    if gaps
        .iter()
        .any(|gap| gap.kind == MapPathGapKind::GoalRegion)
    {
        return MapPathResult::Failed {
            reason: MapPathFailure {
                kind: MapPathFailureKind::GoalRegion,
                detail: format!(
                    "地图 {} 的入口落点都到不了目标 {}",
                    options.to,
                    cell_text(options.goal)
                ),
                gaps,
            },
        };
    }
    let data_gap = gaps.iter().any(|gap| {
        matches!(
            gap.kind,
            MapPathGapKind::MissingLanding
                | MapPathGapKind::MissingZone
                | MapPathGapKind::UnknownRegion
        )
    });
    if data_gap {
        return MapPathResult::Failed {
            reason: MapPathFailure {
                kind: MapPathFailureKind::MissingData,
                detail: format!(
                    "地图数据里找不到从 {} 到 {} 的完整路线",
                    options.from, options.to
                ),
                gaps,
            },
        };
    }
    MapPathResult::Failed {
        reason: MapPathFailure {
            kind: MapPathFailureKind::NoRoute,
            detail: format!(
                "地图数据里没有从 {} 到 {} 的出口路线",
                options.from, options.to
            ),
            gaps,
        },
    }
}

fn cell_text(cell: Option<Cell>) -> String {
    match cell {
        None => "读不到格子".to_owned(),
        Some([x, y]) => format!("({x}, {y})"),
    }
}

fn modes_text(modes: &[WorldMode]) -> String {
    modes
        .iter()
        .map(|mode| mode.as_str())
        .collect::<Vec<_>>()
        .join("、")
}

fn next_node(
    world: &MapWorld<'_>,
    map_id: i64,
    landing: Option<ObservedLanding>,
    world_modes: &[WorldMode],
    ride: Option<WorldMode>,
    cache: &mut GraphCache,
    gaps: &mut Vec<MapPathGap>,
) -> Option<NodeIdentity> {
    if !is_world_map(world, map_id) {
        return Some(NodeIdentity {
            map_id,
            landing,
            world_zone: None,
            ride,
        });
    }
    let file = world.maps.get(&map_id).copied();
    // A world map the data does not describe is still tried as one whole block.
    if file.and_then(|file| file.world.as_ref()).is_none() {
        return Some(NodeIdentity {
            map_id,
            landing,
            world_zone: None,
            ride,
        });
    }
    let mut modes = world_modes.to_vec();
    if let Some(ride) = ride
        && !modes.contains(&ride)
    {
        modes.push(ride);
    }
    let zone =
        landing.and_then(|landing| world_zone_near(world, map_id, landing.cell, &modes, cache));
    let Some(zone) = zone else {
        add_gap(
            gaps,
            MapPathGap {
                kind: MapPathGapKind::MissingZone,
                map_id,
                cell: landing.map(|landing| landing.cell),
                to_map: Some(map_id),
                detail: format!("地图 {map_id} 的落点没有可通行的世界区"),
            },
        );
        return None;
    };
    Some(NodeIdentity {
        map_id,
        landing,
        world_zone: Some(zone),
        ride,
    })
}

#[cfg(test)]
mod tests {
    use ffpr_data::{Cell, FlagState, ScriptMapEdgeTrigger, WorldMode};

    use super::{
        MapHop, MapPathFailureKind, MapPathGapKind, MapPathOptions, MapPathResult, find_map_path,
    };
    use crate::testing::script_edges::{ScriptEdgeFields, script_edge, story_flag_condition};
    use crate::testing::travel_maps::travel_game_data;

    struct FoundPath {
        hops: Vec<MapHop>,
        same_map: bool,
    }

    struct FailedPath {
        reason: super::MapPathFailure,
    }

    fn found(result: MapPathResult) -> FoundPath {
        match result {
            MapPathResult::Found {
                hops,
                same_map,
                notes: _,
            } => FoundPath { hops, same_map },
            MapPathResult::Failed { reason } => {
                panic!("期望找到路线，实际失败:{}", reason.detail)
            }
        }
    }

    fn failed(result: MapPathResult) -> FailedPath {
        match result {
            MapPathResult::Failed { reason } => FailedPath { reason },
            MapPathResult::Found { .. } => panic!("期望找不到路线，实际找到了"),
        }
    }

    const WALK_SHIP: [WorldMode; 2] = [WorldMode::Walk, WorldMode::Ship];
    const WALK_ONLY: [WorldMode; 1] = [WorldMode::Walk];

    fn flags(entries: &[(&str, i64)]) -> FlagState {
        entries
            .iter()
            .map(|(key, value)| ((*key).to_owned(), *value))
            .collect()
    }

    #[test]
    fn a_split_map_detours_out_and_back_through_a_landing_in_the_goal_block() {
        let game = travel_game_data();
        let mut options = MapPathOptions::new(&game, 10, 10, &WALK_SHIP);
        options.start = Some([0, 0]);
        options.goal = Some([4, 0]);
        let path = found(find_map_path(&options));
        assert!(path.same_map);
        assert_eq!(path.hops.len(), 2);
        assert_eq!(
            path.hops
                .iter()
                .map(|hop| (hop.from, hop.to, hop.cell))
                .collect::<Vec<_>>(),
            vec![(10, 11, [0, 0]), (11, 10, [0, 0])]
        );
        let second = &path.hops[1];
        assert_eq!(second.landing, Some([4, 0]));
        assert!(second.verified);
    }

    #[test]
    fn the_last_hop_into_the_goal_map_must_land_in_the_goal_block() {
        let game = travel_game_data();
        let mut options = MapPathOptions::new(&game, 29, 26, &WALK_SHIP);
        options.start = Some([0, 0]);
        options.goal = Some([4, 0]);
        let path = found(find_map_path(&options));
        assert_eq!(
            path.hops
                .iter()
                .map(|hop| (hop.from, hop.to))
                .collect::<Vec<_>>(),
            vec![(29, 28), (28, 26)]
        );
        let goal_hop = &path.hops[1];
        assert_eq!(goal_hop.landing, Some([4, 0]));
    }

    #[test]
    fn a_map_with_two_exits_into_the_goal_map_picks_the_entrance_in_the_goal_block() {
        let game = travel_game_data();
        let mut options = MapPathOptions::new(&game, 10, 12, &WALK_SHIP);
        options.start = Some([0, 0]);
        options.goal = Some([4, 0]);
        let path = found(find_map_path(&options));
        assert_eq!(path.hops.len(), 1);
        let first = &path.hops[0];
        assert_eq!(first.cell, [1, 1]);
        assert_eq!(first.landing, Some([4, 0]));
    }

    #[test]
    fn a_world_hop_needs_a_mode_that_crosses_its_sea_and_ship_only_entrances_need_the_ship() {
        let game = travel_game_data();
        let mut options = MapPathOptions::new(&game, 23, 20, &WALK_SHIP);
        options.start = Some([0, 0]);
        options.goal = Some([1, 0]);
        let with_ship = found(find_map_path(&options));
        assert_eq!(
            with_ship
                .hops
                .iter()
                .map(|hop| (hop.from, hop.to))
                .collect::<Vec<_>>(),
            vec![(23, 1), (1, 20)]
        );

        let mut on_foot_options = MapPathOptions::new(&game, 23, 20, &WALK_ONLY);
        on_foot_options.start = Some([0, 0]);
        on_foot_options.goal = Some([1, 0]);
        let on_foot = failed(find_map_path(&on_foot_options));
        assert_eq!(on_foot.reason.kind, MapPathFailureKind::NoRoute);

        let mut ship_only_options = MapPathOptions::new(&game, 23, 21, &WALK_SHIP);
        ship_only_options.start = Some([0, 0]);
        ship_only_options.goal = Some([1, 0]);
        let ship_only = found(find_map_path(&ship_only_options));
        let ship_hop = &ship_only.hops[1];
        assert_eq!(ship_hop.required_mode, Some(WorldMode::Ship));

        let mut no_ship_options = MapPathOptions::new(&game, 23, 21, &WALK_ONLY);
        no_ship_options.start = Some([0, 0]);
        no_ship_options.goal = Some([1, 0]);
        let no_ship = failed(find_map_path(&no_ship_options));
        assert!(
            no_ship
                .reason
                .gaps
                .iter()
                .any(|gap| gap.detail.contains("需要 ship"))
        );
    }

    #[test]
    fn a_map_with_no_route_fails_with_a_structured_reason_instead_of_throwing() {
        let game = travel_game_data();
        let mut options = MapPathOptions::new(&game, 11, 20, &WALK_SHIP);
        options.start = Some([0, 0]);
        let result = failed(find_map_path(&options));
        assert_eq!(result.reason.kind, MapPathFailureKind::NoRoute);
        assert!(result.reason.detail.contains("11 到 20"));
    }

    #[test]
    fn unknown_maps_are_missing_data_not_no_route() {
        let game = travel_game_data();
        let mut options = MapPathOptions::new(&game, 999, 20, &WALK_SHIP);
        options.start = Some([0, 0]);
        let result = failed(find_map_path(&options));
        assert_eq!(result.reason.kind, MapPathFailureKind::MissingData);
        assert!(result.reason.detail.contains("999"));
    }

    #[test]
    fn a_vehicle_only_entrance_comes_from_requires_vehicle_not_from_its_name() {
        let game = travel_game_data();
        let mut options = MapPathOptions::new(&game, 23, 21, &WALK_SHIP);
        options.start = Some([0, 0]);
        options.goal = Some([1, 0]);
        let with_ship = found(find_map_path(&options));
        let ship_hop = &with_ship.hops[1];
        assert_eq!(ship_hop.name, "港口の入口");
        assert_eq!(ship_hop.required_mode, Some(WorldMode::Ship));

        let mut on_foot_options = MapPathOptions::new(&game, 23, 21, &WALK_ONLY);
        on_foot_options.start = Some([0, 0]);
        on_foot_options.goal = Some([1, 0]);
        let on_foot = failed(find_map_path(&on_foot_options));
        assert!(
            on_foot
                .reason
                .gaps
                .iter()
                .any(|gap| gap.detail.contains("需要 ship"))
        );
    }

    #[test]
    fn an_allow_list_containing_walking_is_not_planned_as_a_vehicle_only_entrance() {
        let game = travel_game_data();
        let mut options = MapPathOptions::new(&game, 65, 66, &WALK_ONLY);
        options.start = Some([0, 0]);
        let path = found(find_map_path(&options));
        let hop = &path.hops[0];
        assert_eq!(hop.required_mode, None);
        assert_eq!(
            hop.allowed_modes,
            Some(vec![WorldMode::Walk, WorldMode::Chocobo])
        );
    }

    #[test]
    fn vehicle_after_exit_predicts_the_next_hop_s_vehicle_but_never_blocks_entry() {
        let game = travel_game_data();
        let mut options = MapPathOptions::new(&game, 40, 21, &WALK_ONLY);
        options.start = Some([0, 0]);
        let path = found(find_map_path(&options));
        assert_eq!(
            path.hops
                .iter()
                .map(|hop| (hop.from, hop.to))
                .collect::<Vec<_>>(),
            vec![(40, 1), (1, 21)]
        );
        let first = &path.hops[0];
        let second = &path.hops[1];
        assert_eq!(first.required_mode, None);
        assert_eq!(first.after_mode, Some(WorldMode::Ship));
        assert_eq!(second.required_mode, Some(WorldMode::Ship));
        assert_eq!(path.hops.len(), 2);
    }

    #[test]
    fn an_interact_script_edge_is_recognised_as_stand_beside_and_confirm() {
        let game = travel_game_data();
        let mut fields = ScriptEdgeFields::new(50, [1, 0], 51, [0, 0]);
        fields.trigger = Some(ScriptMapEdgeTrigger::Interact);
        let edge = script_edge(fields);
        let mut options = MapPathOptions::new(&game, 50, 51, &WALK_ONLY);
        options.start = Some([0, 0]);
        options.script_edges = Some(std::slice::from_ref(&edge));
        let path = found(find_map_path(&options));
        let hop = &path.hops[0];
        assert_eq!(hop.kind.as_str(), "script");
        assert_eq!(hop.trigger, Some(ScriptMapEdgeTrigger::Interact));
    }

    #[test]
    fn a_step_script_edge_is_used_when_its_flag_condition_is_true() {
        let game = travel_game_data();
        let mut fields = ScriptEdgeFields::new(50, [1, 0], 51, [0, 0]);
        fields.condition = Some(story_flag_condition());
        let edge = script_edge(fields);
        let flag_state = flags(&[("story[1]", 1)]);
        let mut options = MapPathOptions::new(&game, 50, 51, &WALK_ONLY);
        options.start = Some([0, 0]);
        options.script_edges = Some(std::slice::from_ref(&edge));
        options.flags = Some(&flag_state);
        let path = found(find_map_path(&options));
        let hop = &path.hops[0];
        assert_eq!(hop.kind.as_str(), "script");
        assert_eq!(hop.trigger, Some(ScriptMapEdgeTrigger::Step));
        assert_eq!(hop.landing, Some([0, 0]));
    }

    #[test]
    fn a_conditional_script_edge_is_not_used_when_its_flag_condition_is_false() {
        let game = travel_game_data();
        let mut fields = ScriptEdgeFields::new(50, [1, 0], 51, [0, 0]);
        fields.condition = Some(story_flag_condition());
        let edge = script_edge(fields);
        let flag_state = flags(&[("story[1]", 0)]);
        let mut options = MapPathOptions::new(&game, 50, 51, &WALK_ONLY);
        options.start = Some([0, 0]);
        options.script_edges = Some(std::slice::from_ref(&edge));
        options.flags = Some(&flag_state);
        let result = failed(find_map_path(&options));
        assert_eq!(result.reason.kind, MapPathFailureKind::NoRoute);
        assert_eq!(result.reason.gaps.len(), 0);
    }

    #[test]
    fn conditional_script_edges_without_readable_flags_stay_unused_and_are_explained() {
        let game = travel_game_data();
        let mut fields = ScriptEdgeFields::new(50, [1, 0], 51, [0, 0]);
        fields.condition = Some(story_flag_condition());
        let edge = script_edge(fields);
        let mut options = MapPathOptions::new(&game, 50, 51, &WALK_ONLY);
        options.start = Some([0, 0]);
        options.script_edges = Some(std::slice::from_ref(&edge));
        let result = failed(find_map_path(&options));
        assert_eq!(result.reason.kind, MapPathFailureKind::NoRoute);
        let gap = &result.reason.gaps[0];
        assert_eq!(gap.kind, MapPathGapKind::ScriptEdge);
        assert!(gap.detail.contains("旗标"));
    }

    #[test]
    fn uncertain_script_edges_are_not_used_by_default() {
        let game = travel_game_data();
        let mut fields = ScriptEdgeFields::new(50, [1, 0], 51, [0, 0]);
        fields.uncertain = Some(true);
        fields.reason = Some("条件不完整".to_owned());
        let edge = script_edge(fields);
        let mut options = MapPathOptions::new(&game, 50, 51, &WALK_ONLY);
        options.start = Some([0, 0]);
        options.script_edges = Some(std::slice::from_ref(&edge));
        let result = failed(find_map_path(&options));
        assert_eq!(result.reason.kind, MapPathFailureKind::NoRoute);
        assert!(
            result
                .reason
                .gaps
                .iter()
                .any(|gap| gap.detail.contains("不确定"))
        );
    }

    #[test]
    fn a_layer_1_start_walks_around_3_5_half_wall_cells_to_the_exit() {
        let game = travel_game_data();
        let mut options = MapPathOptions::new(&game, 70, 71, &WALK_ONLY);
        options.start = Some([0, 0]);
        options.start_layer = Some(1);
        let path = found(find_map_path(&options));
        let hop = &path.hops[0];
        assert_eq!((hop.from, hop.to, hop.cell), (70, 71, [4, 0]));
    }

    #[test]
    fn a_stale_wall_centered_start_is_unproven_not_a_one_cell_region() {
        let game = travel_game_data();
        let mut options = MapPathOptions::new(&game, 10, 12, &WALK_ONLY);
        options.start = Some([2, 0]);
        options.start_layer = Some(1);
        options.goal = Some([4, 0]);
        let path = found(find_map_path(&options));
        assert!(!path.hops.is_empty());
    }

    // Keep the Cell import used by the fixture constants above.
    #[allow(dead_code)]
    const _CELL: Cell = [0, 0];
}
