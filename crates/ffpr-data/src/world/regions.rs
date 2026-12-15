//! Pure connected walking regions from exported collision, events, damage, ToLayer cells and jumps
//! (`docs/migration-plan.md` §6, M2a).
//!
//! Corresponds to `src/data/world/regions.ts`. Exit, landing and lift cells all use `blocks_at`.
//! Cache storage, atlas ownership and Pilot calls deliberately remain outside this data-layer
//! module.

use std::collections::{HashMap, HashSet, VecDeque};

use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::export::types::{GameMapFile, MapJump};

use super::jumps::{is_jump_move, jump_moves, jumps_from_observed};
use super::nav::{
    Cell, DangerCell, LAYER_Z, LayerChange, LayeredGrid, ObservedMove, OrderedMap, PassageCell,
    Transition, cell_key, edge_key, layered_components, layered_grid,
};

const DEFAULT_BLOCKED_TRUST_COUNT: i32 = 3;

/// One named collision layer inside a [`CollisionSnapshot`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CollisionSnapshotLayer {
    pub name: String,
    pub rows: Vec<String>,
}

/// Snapshot of a map's collision layers and optional hidden-passage metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CollisionSnapshot {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub search_layer: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub at: Option<String>,
    pub layers: Vec<CollisionSnapshotLayer>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub passages: Option<Vec<PassageCell>>,
}

/// Parses an untyped JSON value into a [`CollisionSnapshot`], omitting malformed layers.
pub fn collision_snapshot(value: &Value) -> Option<CollisionSnapshot> {
    let record = value.as_object()?;
    let mut layers = Vec::new();
    if let Some(entries) = record.get("layers").and_then(Value::as_array) {
        for layer in entries {
            let Some(layer) = layer.as_object() else {
                continue;
            };
            let Some(name) = layer.get("name").and_then(Value::as_str) else {
                continue;
            };
            let Some(raw_rows) = layer.get("rows").and_then(Value::as_array) else {
                continue;
            };
            let mut rows = Vec::with_capacity(raw_rows.len());
            let mut all_strings = true;
            for row in raw_rows {
                if let Some(text) = row.as_str() {
                    rows.push(text.to_owned());
                } else {
                    all_strings = false;
                    break;
                }
            }
            if !all_strings {
                continue;
            }
            layers.push(CollisionSnapshotLayer {
                name: name.to_owned(),
                rows,
            });
        }
    }
    if layers.is_empty() {
        return None;
    }
    let name = record
        .get("name")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let search_layer = record
        .get("searchLayer")
        .and_then(Value::as_f64)
        .filter(|number| number.is_finite())
        .map(|number| number.trunc() as i32);
    let source = record
        .get("source")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let at = record.get("at").and_then(Value::as_str).map(str::to_owned);
    Some(CollisionSnapshot {
        name,
        search_layer,
        source,
        at,
        layers,
        passages: None,
    })
}

fn layer_z(name: &str) -> Option<i32> {
    LAYER_Z
        .iter()
        .find_map(|&(layer_name, z)| (layer_name == name).then_some(z))
}

/// `GroundHiddenPassage` opens `GroundCollision`; `GroundDamage` belongs to that same floor.
fn collision_name_for(value_name: &str) -> String {
    if let Some(prefix) = value_name.strip_suffix("HiddenPassage") {
        return format!("{prefix}Collision");
    }
    if let Some(prefix) = value_name.strip_suffix("Damage") {
        return format!("{prefix}Collision");
    }
    "Collision".to_owned()
}

fn layer_height(name: &str) -> Option<i32> {
    layer_z(&collision_name_for(name))
}

fn default_search_layer(layers: &[CollisionSnapshotLayer]) -> i32 {
    let names: HashSet<&str> = layers.iter().map(|layer| layer.name.as_str()).collect();
    if names.contains("GroundCollision") {
        return layer_z("GroundCollision").unwrap_or(1);
    }
    if names.contains("BottomCollision") {
        return layer_z("BottomCollision").unwrap_or(0);
    }
    if names.contains("UpperCollision") {
        return layer_z("UpperCollision").unwrap_or(2);
    }
    if names.contains("TopCollision") {
        return layer_z("TopCollision").unwrap_or(2);
    }
    layers
        .first()
        .and_then(|first| layer_z(&first.name))
        .unwrap_or(0)
}

fn set_row_cell(rows: &mut [String], x: i64, y: i64, value: char) {
    let (Ok(x), Ok(y)) = (usize::try_from(x), usize::try_from(y)) else {
        return;
    };
    let Some(row) = rows.get_mut(y) else {
        return;
    };
    if row.is_ascii() && value.is_ascii() {
        if x < row.len() {
            let mut bytes = std::mem::take(row).into_bytes();
            bytes[x] = value as u8;
            if let Ok(updated) = String::from_utf8(bytes) {
                *row = updated;
            }
        }
        return;
    }
    let mut chars: Vec<char> = row.chars().collect();
    if x < chars.len() {
        chars[x] = value;
        *row = chars.into_iter().collect();
    }
}

fn open_hidden_passages(file: &GameMapFile, layers: &mut [CollisionSnapshotLayer]) {
    for passage in &file.hidden_passages {
        if passage.cells.is_empty() {
            continue;
        }
        let wanted = collision_name_for(&passage.name);
        let index = layers
            .iter()
            .position(|layer| layer.name == wanted)
            .or_else(|| (layers.len() == 1).then_some(0));
        let Some(index) = index else {
            continue;
        };
        let Some(layer) = layers.get_mut(index) else {
            continue;
        };
        for entry in &passage.cells {
            set_row_cell(&mut layer.rows, entry[0], entry[1], '0');
        }
    }
}

/// Extracts deduplicated hidden-passage cells and their floor heights from an exported map.
pub fn passage_cells_from_map(file: &GameMapFile) -> Vec<PassageCell> {
    let mut found: IndexMap<(Cell, Option<i32>), PassageCell> = IndexMap::new();
    for layer in &file.hidden_passages {
        let height = layer_height(&layer.name);
        for entry in &layer.cells {
            let cell = [entry[0], entry[1]];
            found.insert(
                (cell, height),
                PassageCell {
                    cell,
                    layer: height,
                },
            );
        }
    }
    found.into_values().collect()
}

/// Extracts deduplicated damage cells and their floor heights from an exported map.
pub fn danger_cells_from_map(file: &GameMapFile) -> Vec<DangerCell> {
    let mut found: IndexMap<(Cell, Option<i32>), DangerCell> = IndexMap::new();
    for layer in &file.damage {
        let height = layer_height(&layer.name);
        for entry in &layer.cells {
            let cell = [entry[0], entry[1]];
            found.insert(
                (cell, height),
                DangerCell {
                    cell,
                    layer: height,
                },
            );
        }
    }
    found.into_values().collect()
}

/// Collects event-trigger and door-solid cell keys treated as optimistically walkable during
/// static region planning.
pub fn event_cells_from_map(file: &GameMapFile) -> HashSet<String> {
    let mut cells = HashSet::new();
    for event in &file.events {
        if let Some(cell) = event.cell {
            cells.insert(cell_key(cell[0], cell[1]));
        }
    }
    // A door collision is solid in the live entity list but the party may still need to walk
    // through it after its switch script runs. Keep static planning optimistic, exactly like a
    // story-trigger cell; walking execution re-reads the active entity (task 89).
    if let Some(solids) = &file.solids {
        for solid in solids {
            cells.insert(cell_key(solid.cell[0], solid.cell[1]));
        }
    }
    cells
}

/// Builds a [`CollisionSnapshot`] from an exported map, opening marked hidden passages.
pub fn collision_snapshot_from_map(file: &GameMapFile) -> Option<CollisionSnapshot> {
    if file.collision.is_empty() {
        return None;
    }
    let mut layers: Vec<CollisionSnapshotLayer> = file
        .collision
        .iter()
        .map(|layer| CollisionSnapshotLayer {
            name: layer.name.clone(),
            rows: layer.rows.clone(),
        })
        .collect();
    open_hidden_passages(file, &mut layers);
    let passages = passage_cells_from_map(file);
    let search_layer = default_search_layer(&layers);
    Some(CollisionSnapshot {
        name: None,
        search_layer: Some(search_layer),
        source: None,
        at: None,
        layers,
        passages: (!passages.is_empty()).then_some(passages),
    })
}

/// Connected-component membership of one standable `(cell, layer)` in a [`MapRegion`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegionBlock {
    pub id: String,
    pub risky: i32,
    pub safe: Option<i32>,
    pub passage: Option<i32>,
}

/// Static reachability answer between region blocks and a target cell.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Reachability {
    pub ok: bool,
    pub risky: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub passage: Option<bool>,
}

fn hazard_cells(moves: &[ObservedMove]) -> Vec<DangerCell> {
    let mut found: IndexMap<String, DangerCell> = IndexMap::new();
    for observed in moves {
        let kind = observed.kind.as_deref().unwrap_or("");
        let carries = kind == "conveyor"
            || kind == "fall"
            || observed.how.contains("传送带")
            || observed.how.contains("掉下去");
        if !carries {
            continue;
        }
        found.insert(
            cell_key(observed.from[0], observed.from[1]),
            DangerCell {
                cell: observed.from,
                layer: observed.layer,
            },
        );
    }
    found.into_values().collect()
}

/// Only a blocked step observed `trust` times is a cut; story-trigger refusals are not walls.
fn trusted_cuts(
    moves: &[ObservedMove],
    grid: &LayeredGrid,
    trust: i32,
    event_cells: &HashSet<String>,
) -> HashMap<i32, HashSet<String>> {
    let mut cuts: HashMap<i32, HashSet<String>> = HashMap::new();
    let Some(&base) = grid.heights.keys().next() else {
        return cuts;
    };
    let center = cell_key(grid.center[0], grid.center[1]);
    for observed in moves {
        if observed.how != "走不过去" || observed.count.unwrap_or(1) < trust {
            continue;
        }
        let from = cell_key(observed.from[0], observed.from[1]);
        let to = cell_key(observed.to[0], observed.to[1]);
        if from == center || to == center {
            continue;
        }
        if event_cells.contains(&from) || event_cells.contains(&to) {
            continue;
        }
        let layer = observed.layer.unwrap_or(base);
        if !grid.heights.contains_key(&layer) {
            continue;
        }
        cuts.entry(layer)
            .or_default()
            .insert(edge_key(observed.from, observed.to));
    }
    cuts
}

fn node_key(x: i64, y: i64, z: i32) -> String {
    format!("{x},{y},{z}")
}

/// Directed jump edges connect component ids without merging them into undirected components.
fn jump_edges(
    moves: &[ObservedMove],
    grid: &LayeredGrid,
    blocks: &OrderedMap<String, i32>,
) -> HashMap<i32, Vec<i32>> {
    let mut edges: HashMap<i32, Vec<i32>> = HashMap::new();
    for observed in moves {
        if !observed.how.contains("调查后跳") {
            continue;
        }
        let from_layers: Vec<i32> = match observed.layer {
            Some(layer) => vec![layer],
            None => grid.heights.keys().copied().collect(),
        };
        for from_layer in from_layers {
            let Some(&from) = blocks.get(&node_key(observed.from[0], observed.from[1], from_layer))
            else {
                continue;
            };
            let to_layer = observed.to_layer.unwrap_or(from_layer);
            let Some(&to) = blocks.get(&node_key(observed.to[0], observed.to[1], to_layer)) else {
                continue;
            };
            let list = edges.entry(from).or_default();
            if !list.contains(&to) {
                list.push(to);
            }
        }
    }
    edges
}

fn jump_reaches(edges: &HashMap<i32, Vec<i32>>, from: &[i32], target: &[i32]) -> bool {
    if from.is_empty() || target.is_empty() {
        return false;
    }
    let mut seen: HashSet<i32> = from.iter().copied().collect();
    let mut queue: VecDeque<i32> = from.iter().copied().collect();
    while let Some(id) = queue.pop_front() {
        if let Some(nexts) = edges.get(&id) {
            for &next in nexts {
                if seen.insert(next) {
                    queue.push_back(next);
                }
            }
        }
    }
    target.iter().any(|id| seen.contains(id))
}

/// Static connected walking regions of one map across safe, hidden-passage, and risky graphs.
#[derive(Debug, Clone)]
pub struct MapRegion {
    pub map_id: i64,
    pub layer: Option<i32>,
    grid: LayeredGrid,
    safe: OrderedMap<String, i32>,
    passage: OrderedMap<String, i32>,
    risky: OrderedMap<String, i32>,
    safe_jumps: HashMap<i32, Vec<i32>>,
    passage_jumps: HashMap<i32, Vec<i32>>,
    risky_jumps: HashMap<i32, Vec<i32>>,
}

impl MapRegion {
    fn new(
        map_id: i64,
        grid: LayeredGrid,
        safe: OrderedMap<String, i32>,
        passage: OrderedMap<String, i32>,
        risky: OrderedMap<String, i32>,
        jumps: &[ObservedMove],
    ) -> Self {
        let safe_jumps = jump_edges(jumps, &grid, &safe);
        let passage_jumps = jump_edges(jumps, &grid, &passage);
        let risky_jumps = jump_edges(jumps, &grid, &risky);
        let layer = Some(grid.z);
        Self {
            map_id,
            layer,
            grid,
            safe,
            passage,
            risky,
            safe_jumps,
            passage_jumps,
            risky_jumps,
        }
    }

    /// Returns the distinct region blocks present at `(cell, layer)` (or across all layers when
    /// `layer` is `None`).
    pub fn blocks_at(&self, cell: Cell, layer: Option<i32>) -> Vec<RegionBlock> {
        let layers: Vec<i32> = match layer {
            None => self.grid.heights.keys().copied().collect(),
            Some(z) if self.grid.heights.contains_key(&z) => vec![z],
            Some(_) => Vec::new(),
        };
        let mut found: IndexMap<String, RegionBlock> = IndexMap::new();
        for z in layers {
            let key = node_key(cell[0], cell[1], z);
            let Some(&risky) = self.risky.get(&key) else {
                continue;
            };
            let safe = self.safe.get(&key).copied();
            let passage = self.passage.get(&key).copied();
            let id = match safe {
                Some(safe_id) => format!("{risky}:{safe_id}"),
                None => format!("{risky}:-"),
            };
            found.insert(
                id.clone(),
                RegionBlock {
                    id,
                    risky,
                    safe,
                    passage,
                },
            );
        }
        found.into_values().collect()
    }

    /// Tests whether `(cell, layer)` is reachable from any block in `from`, preferring safe paths,
    /// then hidden passages, then risky hazard paths.
    pub fn reachable(&self, from: &[RegionBlock], cell: Cell, layer: Option<i32>) -> Reachability {
        let target = self.blocks_at(cell, layer);
        // Off-grid doors and old partial data stay optimistic; absence of geometry is not a wall.
        if target.is_empty() || from.is_empty() {
            return Reachability {
                ok: true,
                risky: false,
                passage: None,
            };
        }
        let from_safe: Vec<i32> = from.iter().filter_map(|block| block.safe).collect();
        let target_safe: Vec<i32> = target.iter().filter_map(|block| block.safe).collect();
        if from_safe.iter().any(|id| target_safe.contains(id))
            || jump_reaches(&self.safe_jumps, &from_safe, &target_safe)
        {
            return Reachability {
                ok: true,
                risky: false,
                passage: None,
            };
        }
        let from_passage: Vec<i32> = from.iter().filter_map(|block| block.passage).collect();
        let target_passage: Vec<i32> = target.iter().filter_map(|block| block.passage).collect();
        if from_passage.iter().any(|id| target_passage.contains(id))
            || jump_reaches(&self.passage_jumps, &from_passage, &target_passage)
        {
            return Reachability {
                ok: true,
                risky: false,
                passage: Some(true),
            };
        }
        let from_risky: Vec<i32> = from.iter().map(|block| block.risky).collect();
        let target_risky: Vec<i32> = target.iter().map(|block| block.risky).collect();
        if from_risky.iter().any(|id| target_risky.contains(id))
            || jump_reaches(&self.risky_jumps, &from_risky, &target_risky)
        {
            return Reachability {
                ok: true,
                risky: true,
                passage: None,
            };
        }
        Reachability {
            ok: false,
            risky: false,
            passage: None,
        }
    }
}

/// Optional inputs to [`build_region_from_snapshot`].
#[derive(Debug, Clone, Default)]
pub struct RegionOptions {
    pub moves: Vec<ObservedMove>,
    pub trust: Option<i32>,
    pub dangers: Vec<DangerCell>,
    pub event_cells: HashSet<String>,
    pub jumps: Vec<MapJump>,
    pub transitions: Vec<LayerChange>,
}

/// Optional inputs to [`build_map_region`].
#[derive(Debug, Clone, Default)]
pub struct MapRegionOptions {
    pub moves: Vec<ObservedMove>,
    pub trust: Option<i32>,
    pub dangers: Vec<DangerCell>,
    pub event_cells: HashSet<String>,
    pub jumps: Vec<MapJump>,
    pub transitions: Vec<LayerChange>,
    pub center: Option<Cell>,
}

fn snapshot_to_reply(collision: &CollisionSnapshot, center: Cell) -> Value {
    let mut reply = Map::new();
    if let Some(name) = &collision.name {
        reply.insert("name".to_owned(), Value::String(name.clone()));
    }
    if let Some(search_layer) = collision.search_layer {
        reply.insert("searchLayer".to_owned(), Value::from(search_layer));
    }
    if let Some(source) = &collision.source {
        reply.insert("source".to_owned(), Value::String(source.clone()));
    }
    if let Some(at) = &collision.at {
        reply.insert("at".to_owned(), Value::String(at.clone()));
    }
    if let Some(passages) = &collision.passages {
        let entries = passages
            .iter()
            .map(|passage| {
                let mut item = Map::new();
                item.insert(
                    "cell".to_owned(),
                    Value::Array(vec![
                        Value::from(passage.cell[0]),
                        Value::from(passage.cell[1]),
                    ]),
                );
                item.insert(
                    "layer".to_owned(),
                    passage.layer.map_or(Value::Null, Value::from),
                );
                Value::Object(item)
            })
            .collect();
        reply.insert("passages".to_owned(), Value::Array(entries));
    }
    reply.insert(
        "playerCell".to_owned(),
        Value::Array(vec![Value::from(center[0]), Value::from(center[1])]),
    );
    let layers = collision
        .layers
        .iter()
        .map(|layer| {
            let mut item = Map::new();
            item.insert("name".to_owned(), Value::String(layer.name.clone()));
            item.insert(
                "rows".to_owned(),
                Value::Array(
                    layer
                        .rows
                        .iter()
                        .map(|row| Value::String(row.clone()))
                        .collect(),
                ),
            );
            Value::Object(item)
        })
        .collect();
    reply.insert("layers".to_owned(), Value::Array(layers));
    Value::Object(reply)
}

/// Builds a [`MapRegion`] from a [`CollisionSnapshot`], center cell, and optional overlays.
pub fn build_region_from_snapshot(
    map_id: i64,
    collision: &CollisionSnapshot,
    center: Cell,
    options: &RegionOptions,
) -> Option<MapRegion> {
    let reply = snapshot_to_reply(collision, center);
    let mut hazards = hazard_cells(&options.moves);
    hazards.extend(options.dangers.iter().cloned());
    let jump_seeds: Vec<ObservedMove> = options
        .moves
        .iter()
        .filter(|observed| {
            observed.kind.as_deref() != Some("jump") && observed.how.contains("调查后跳")
        })
        .cloned()
        .collect();
    let walk_moves: Vec<ObservedMove> = options
        .moves
        .iter()
        .filter(|observed| !is_jump_move(observed))
        .cloned()
        .collect();
    let transitions: Vec<Transition> = options
        .transitions
        .iter()
        .cloned()
        .map(Transition::Change)
        .collect();
    // Guaranteed to succeed: `snapshot_to_reply` constructs a valid object with typed
    // `playerCell: [i64, i64]`, `layers: [{ name: String, rows: Vec<String> }]`, and typed
    // `passages`, so every validation check in `layered_grid` passes.
    let grid = layered_grid(
        &reply,
        &[],
        &transitions,
        &walk_moves,
        &hazards,
        &options.event_cells,
    )
    .expect("typed CollisionSnapshot always forms a valid layered collision reply")?;
    let trust = options.trust.unwrap_or(DEFAULT_BLOCKED_TRUST_COUNT).max(1);
    let cuts = trusted_cuts(&options.moves, &grid, trust, &options.event_cells);
    let empty_cut = HashSet::new();
    let safe = layered_components(&grid, &empty_cut, &cuts, false, false);
    let passage = layered_components(&grid, &empty_cut, &cuts, false, true);
    let risky = layered_components(&grid, &empty_cut, &cuts, true, true);
    let heights: Vec<i32> = grid.heights.keys().copied().collect();
    let observed_jumps = jumps_from_observed(&jump_seeds, |cell| {
        heights
            .iter()
            .any(|&z| safe.contains_key(&node_key(cell[0], cell[1], z)))
    });
    let mut jump_links = jump_moves(&options.jumps);
    jump_links.extend(jump_moves(&observed_jumps));
    Some(MapRegion::new(
        map_id,
        grid,
        safe,
        passage,
        risky,
        &jump_links,
    ))
}

/// Builds a [`MapRegion`] directly from an exported [`GameMapFile`].
pub fn build_map_region(file: &GameMapFile, options: &MapRegionOptions) -> Option<MapRegion> {
    let snapshot = collision_snapshot_from_map(file)?;
    let mut event_cells = event_cells_from_map(file);
    event_cells.extend(options.event_cells.iter().cloned());
    let mut dangers = danger_cells_from_map(file);
    dangers.extend(options.dangers.iter().cloned());
    let mut jumps = file.jumps.clone();
    jumps.extend(options.jumps.iter().cloned());
    let mut transitions: Vec<LayerChange> = file
        .to_layers
        .iter()
        .map(|item| LayerChange {
            cell: item.cell,
            to: item.layer.map(|layer| layer as i32),
        })
        .collect();
    transitions.extend(options.transitions.iter().cloned());
    let region_options = RegionOptions {
        moves: options.moves.clone(),
        trust: options.trust,
        dangers,
        event_cells,
        jumps,
        transitions,
    };
    build_region_from_snapshot(
        file.id,
        &snapshot,
        options.center.unwrap_or([-1, -1]),
        &region_options,
    )
}

#[cfg(test)]
mod tests {
    use indexmap::IndexMap;
    use serde_json::{Value, json};

    use crate::export::types::{
        GameMapFile, JumpFacing, JumpKind, MapExit, MapExitKind, MapJump, WorldArrival,
        WorldMapData, WorldMode, parse_game_map_file,
    };

    use super::super::jumps::{jump_moves, jumps_from_observed};
    use super::super::landings::{ExitLanding, LandingSource, find_exit_landing};
    use super::super::nav::{DangerCell, ObservedMove, PassageCell};
    use super::super::world::{build_world_zones, world_point, world_zone_at};
    use super::{
        CollisionSnapshot, CollisionSnapshotLayer, MapRegionOptions, Reachability,
        build_map_region, collision_snapshot, collision_snapshot_from_map, danger_cells_from_map,
        passage_cells_from_map,
    };

    fn make_map(id: i64, fields: Value) -> GameMapFile {
        let mut base = json!({
            "id": id,
            "name": format!("TestMap_{id}"),
            "title": null,
            "packageName": format!("Test_{id}"),
            "assetName": format!("test_{id}"),
            "titleKey": null,
            "areaId": null,
            "saveAvailable": null,
            "width": null,
            "height": null,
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
            "collision": [],
            "damage": [],
            "hiddenPassages": [],
            "toLayers": [],
            "unresolved": []
        });
        if let (Some(base_obj), Some(extra_obj)) = (base.as_object_mut(), fields.as_object()) {
            for (key, value) in extra_obj {
                base_obj.insert(key.clone(), value.clone());
            }
        }
        parse_game_map_file(&base).expect("synthetic map parses")
    }

    fn make_exit(cell: [i64; 2], to_map: i64, to_point: Option<i64>) -> MapExit {
        MapExit {
            cell,
            name: "测试出口".to_owned(),
            to_map,
            to_point,
            kind: MapExitKind::Goto,
            layer: None,
            condition: None,
            allowed_transport: None,
            requires_vehicle: None,
            vehicle_after_exit: None,
            vehicle_source: None,
        }
    }

    #[test]
    fn exported_map_opens_marked_hidden_passages_and_derives_floor_and_damage_cells() {
        let map = make_map(
            10,
            json!({
                "collision": [{ "name": "GroundCollision", "width": 3, "height": 3, "rows": ["000", "111", "000"] }],
                "hiddenPassages": [{ "name": "GroundHiddenPassage", "width": 3, "height": 3, "cells": [[1, 1, 1]] }],
                "damage": [{ "name": "GroundDamage", "width": 3, "height": 3, "cells": [[2, 2, 4]] }]
            }),
        );
        let snapshot = collision_snapshot_from_map(&map).expect("snapshot exists");
        assert_eq!(snapshot.search_layer, Some(1));
        assert_eq!(
            snapshot.layers[0].rows,
            vec!["000".to_owned(), "101".to_owned(), "000".to_owned()]
        );
        assert_eq!(
            passage_cells_from_map(&map),
            vec![PassageCell {
                cell: [1, 1],
                layer: Some(1)
            }]
        );
        assert_eq!(
            danger_cells_from_map(&map),
            vec![DangerCell {
                cell: [2, 2],
                layer: Some(1)
            }]
        );
    }

    #[test]
    fn damage_cell_separates_safe_regions_but_risky_reachability_still_crosses_it() {
        let map = make_map(
            11,
            json!({
                "collision": [
                    { "name": "GroundCollision", "width": 5, "height": 3, "rows": ["00000", "11111", "00000"] }
                ],
                "damage": [{ "name": "GroundDamage", "width": 5, "height": 3, "cells": [[2, 2, 2]] }]
            }),
        );
        let region = build_map_region(&map, &MapRegionOptions::default()).expect("region builds");
        let from = region.blocks_at([0, 2], Some(1));
        assert_eq!(
            region.reachable(&from, [4, 2], Some(1)),
            Reachability {
                ok: true,
                risky: true,
                passage: None
            }
        );
        assert_eq!(
            region.reachable(&from, [0, 0], Some(1)),
            Reachability {
                ok: false,
                risky: false,
                passage: None
            }
        );
    }

    #[test]
    fn hidden_passage_joins_safe_reachability_only_with_explicit_passage_marker() {
        let map = make_map(
            12,
            json!({
                "collision": [{ "name": "GroundCollision", "width": 3, "height": 3, "rows": ["000", "111", "000"] }],
                "hiddenPassages": [{ "name": "GroundHiddenPassage", "width": 3, "height": 3, "cells": [[1, 1, 1]] }]
            }),
        );
        let region = build_map_region(&map, &MapRegionOptions::default()).expect("region builds");
        assert_eq!(
            region.reachable(&region.blocks_at([0, 0], Some(1)), [2, 2], Some(1)),
            Reachability {
                ok: true,
                risky: false,
                passage: Some(true)
            }
        );
    }

    #[test]
    fn directed_exported_jumps_connect_regions_one_way_and_expose_stand_and_trigger_edges() {
        let map = make_map(
            13,
            json!({
                "collision": [
                    { "name": "GroundCollision", "width": 5, "height": 3, "rows": ["00000", "11111", "00000"] }
                ],
                "jumps": [{ "cell": [2, 1], "kind": "touch", "facing": "Up", "land": [2, 0], "script": "sc_test_jump" }]
            }),
        );
        let region = build_map_region(&map, &MapRegionOptions::default()).expect("region builds");
        let south = region.blocks_at([2, 2], Some(1));
        assert!(region.reachable(&south, [2, 0], Some(1)).ok);
        assert!(
            !region
                .reachable(&region.blocks_at([2, 0], Some(1)), [2, 2], Some(1))
                .ok
        );
        assert_eq!(
            jump_moves(&map.jumps),
            vec![ObservedMove {
                from: [2, 2],
                to: [2, 0],
                how: "调查后跳".to_owned(),
                kind: Some("jump".to_owned()),
                ..ObservedMove::default()
            }]
        );
    }

    #[test]
    fn observed_jumps_use_standable_neighbour_and_trusted_blocked_steps_split_regions() {
        let jumps = jumps_from_observed(
            &[ObservedMove {
                from: [2, 2],
                to: [5, 2],
                how: "调查后跳".to_owned(),
                ..ObservedMove::default()
            }],
            |cell| cell[0] == 1 || cell[0] == 5,
        );
        assert_eq!(
            jumps,
            vec![MapJump {
                cell: [2, 2],
                kind: JumpKind::Touch,
                facing: JumpFacing::Right,
                land: [5, 2],
                script: "atlas-link".to_owned(),
            }]
        );
        let map = make_map(
            14,
            json!({
                "collision": [{ "name": "GroundCollision", "width": 3, "height": 1, "rows": ["000"] }]
            }),
        );
        let region = build_map_region(
            &map,
            &MapRegionOptions {
                moves: vec![ObservedMove {
                    from: [1, 0],
                    to: [2, 0],
                    how: "走不过去".to_owned(),
                    count: Some(3),
                    layer: Some(1),
                    ..ObservedMove::default()
                }],
                ..MapRegionOptions::default()
            },
        )
        .expect("region builds");
        assert!(
            !region
                .reachable(&region.blocks_at([0, 0], Some(1)), [2, 0], Some(1))
                .ok
        );
    }

    #[test]
    fn world_zones_split_walking_at_walls_and_join_ship_components_at_adjacent_transfer_cells() {
        let world = WorldMapData {
            width: 5,
            height: 2,
            terrain: vec!["3,3,16,3,3".to_owned(), "3,3,16,3,3".to_owned()],
            modes: IndexMap::from([
                (
                    WorldMode::Walk,
                    vec!["11011".to_owned(), "11011".to_owned()],
                ),
                (
                    WorldMode::Ship,
                    vec!["11111".to_owned(), "11111".to_owned()],
                ),
            ]),
            points: vec![WorldArrival {
                point: 4,
                cell: [3, 1],
                name: "测试点".to_owned(),
            }],
        };
        let walking = build_world_zones(&world, &[WorldMode::Walk]).expect("walking zones");
        assert_ne!(
            world_zone_at(&walking, [0, 0]),
            world_zone_at(&walking, [4, 0])
        );
        let combined =
            build_world_zones(&world, &[WorldMode::Walk, WorldMode::Ship]).expect("combined zones");
        assert_eq!(
            world_zone_at(&combined, [0, 0]),
            world_zone_at(&combined, [4, 0])
        );
        assert_eq!(world_zone_at(&combined, [-1, 0]), None);
        assert_eq!(world_point(&world, 4), Some([3, 1]));
        assert_eq!(build_world_zones(&world, &[WorldMode::Airship]), None);
    }

    #[test]
    fn exit_landings_prefer_explicit_points_then_a_unique_reverse_exit() {
        let source = make_map(
            20,
            json!({
                "exits": [{ "cell": [4, 4], "name": "测试出口", "toMap": 21, "toPoint": 2, "kind": "goto" }]
            }),
        );
        let target = make_map(
            21,
            json!({
                "collision": [{
                    "name": "GroundCollision",
                    "width": 8,
                    "height": 8,
                    "rows": vec!["00000000"; 8]
                }],
                "points": [{ "cell": [2, 3], "id": 2, "layer": 1, "direction": 4 }]
            }),
        );
        let first_exit = source.exits[0].clone();
        let maps = IndexMap::from([(20, source.clone()), (21, target)]);
        assert_eq!(
            find_exit_landing(&maps, 20, &first_exit),
            Some(ExitLanding {
                cell: [2, 3],
                layer: Some(1),
                source: LandingSource::Point,
            })
        );

        let reverse = make_map(
            22,
            json!({
                "exits": [{ "cell": [6, 5], "name": "测试出口", "toMap": 20, "toPoint": 2, "kind": "goto" }],
                "points": [{ "cell": [0, 0], "id": 9 }]
            }),
        );
        let reverse_maps = IndexMap::from([(20, source.clone()), (22, reverse)]);
        assert_eq!(
            find_exit_landing(&reverse_maps, 20, &make_exit([4, 4], 22, Some(2))),
            Some(ExitLanding {
                cell: [6, 5],
                layer: None,
                source: LandingSource::Rule,
            })
        );
        let only_source = IndexMap::from([(20, source)]);
        assert_eq!(
            find_exit_landing(&only_source, 20, &make_exit([4, 4], 99, None)),
            None
        );
    }

    #[test]
    fn map_with_several_world_exits_lands_on_the_point_the_exit_names() {
        let source = make_map(
            31,
            json!({
                "worldExits": [
                    { "to": 1, "point": 7 },
                    { "to": 1, "point": 8 }
                ]
            }),
        );
        let world = make_map(
            1,
            json!({
                "collision": [{ "name": "GroundCollision", "width": 4, "height": 2, "rows": ["0000", "0000"] }],
                "world": {
                    "width": 4,
                    "height": 2,
                    "terrain": ["3,3,3,3", "3,3,3,3"],
                    "modes": { "walk": ["1111", "1111"] },
                    "points": [
                        { "point": 7, "cell": [0, 0], "name": "测试点甲" },
                        { "point": 8, "cell": [3, 1], "name": "测试点乙" }
                    ]
                }
            }),
        );
        let maps = IndexMap::from([(31, source), (1, world)]);
        assert_eq!(
            find_exit_landing(&maps, 31, &make_exit([0, 0], 1, Some(8))),
            Some(ExitLanding {
                cell: [3, 1],
                layer: Some(1),
                source: LandingSource::Point,
            })
        );
        assert_eq!(
            find_exit_landing(&maps, 31, &make_exit([0, 0], 1, Some(7))),
            Some(ExitLanding {
                cell: [0, 0],
                layer: Some(1),
                source: LandingSource::Point,
            })
        );
    }

    #[test]
    fn world_exits_use_the_source_script_point_before_the_exit_point() {
        let source = make_map(
            30,
            json!({
                "worldExits": [{ "to": 1, "point": 8 }]
            }),
        );
        let world = make_map(
            1,
            json!({
                "collision": [{ "name": "GroundCollision", "width": 4, "height": 2, "rows": ["0000", "0000"] }],
                "world": {
                    "width": 4,
                    "height": 2,
                    "terrain": ["3,3,3,3", "3,3,3,3"],
                    "modes": { "walk": ["1111", "1111"] },
                    "points": [
                        { "point": 7, "cell": [0, 0], "name": "测试点甲" },
                        { "point": 8, "cell": [3, 1], "name": "测试点乙" }
                    ]
                }
            }),
        );
        let maps = IndexMap::from([(30, source), (1, world)]);
        assert_eq!(
            find_exit_landing(&maps, 30, &make_exit([0, 0], 1, Some(7))),
            Some(ExitLanding {
                cell: [3, 1],
                layer: Some(1),
                source: LandingSource::Point,
            })
        );
    }

    #[test]
    fn collision_snapshot_narrows_json_and_preserves_key_order() {
        assert_eq!(collision_snapshot(&json!(null)), None);
        assert_eq!(collision_snapshot(&json!({ "layers": [] })), None);
        let parsed = collision_snapshot(&json!({
            "name": "Test",
            "searchLayer": 1.9,
            "source": "live",
            "at": "2026-12-15",
            "layers": [
                { "name": "Bad", "rows": [1, 2] },
                { "name": "GroundCollision", "rows": ["00", "01"] }
            ]
        }))
        .expect("valid snapshot parses");
        assert_eq!(
            parsed,
            CollisionSnapshot {
                name: Some("Test".to_owned()),
                search_layer: Some(1),
                source: Some("live".to_owned()),
                at: Some("2026-12-15".to_owned()),
                layers: vec![CollisionSnapshotLayer {
                    name: "GroundCollision".to_owned(),
                    rows: vec!["00".to_owned(), "01".to_owned()],
                }],
                passages: None,
            }
        );
        assert_eq!(
            serde_json::to_string(&parsed).expect("serialize snapshot"),
            r#"{"name":"Test","searchLayer":1,"source":"live","at":"2026-12-15","layers":[{"name":"GroundCollision","rows":["00","01"]}]}"#
        );

        let safe_reach = Reachability {
            ok: true,
            risky: false,
            passage: None,
        };
        assert_eq!(
            serde_json::to_string(&safe_reach).expect("serialize Reachability"),
            r#"{"ok":true,"risky":false}"#
        );
        let passage_reach = Reachability {
            ok: true,
            risky: false,
            passage: Some(true),
        };
        assert_eq!(
            serde_json::to_string(&passage_reach).expect("serialize Reachability"),
            r#"{"ok":true,"risky":false,"passage":true}"#
        );
    }
}
