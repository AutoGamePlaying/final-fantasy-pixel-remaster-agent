//! Pure path finding over world terrain and indoor collision grids (`docs/migration-plan.md` §6,
//! M2a). This module performs no file, bridge, atlas or game-host I/O; callers supply values.

use std::{
    collections::{HashMap, HashSet, VecDeque},
    error::Error,
    fmt,
    hash::Hash,
};

use serde::Serialize;
use serde_json::Value;

pub type Cell = [i64; 2];
pub type CellValue = Option<i32>;
pub type CellRule = dyn Fn(CellValue) -> bool;

/// An insertion-ordered map. JavaScript's `Map` iteration order affects route tie breaking.
#[derive(Clone, Debug)]
pub struct OrderedMap<K, V> {
    entries: Vec<(K, V)>,
    positions: HashMap<K, usize>,
}

impl<K: PartialEq, V: PartialEq> PartialEq for OrderedMap<K, V> {
    fn eq(&self, other: &Self) -> bool {
        self.entries == other.entries
    }
}

impl<K: Eq, V: Eq> Eq for OrderedMap<K, V> {}

impl<K, V> Default for OrderedMap<K, V> {
    fn default() -> Self {
        Self {
            entries: Vec::new(),
            positions: HashMap::new(),
        }
    }
}

impl<K: Eq + Hash + Clone, V> OrderedMap<K, V> {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn insert(&mut self, key: K, value: V) {
        if let Some(index) = self.positions.get(&key).copied() {
            if let Some(entry) = self.entries.get_mut(index) {
                entry.1 = value;
            }
            return;
        }
        self.positions.insert(key.clone(), self.entries.len());
        self.entries.push((key, value));
    }

    pub fn get(&self, key: &K) -> Option<&V> {
        let index = self.positions.get(key).copied()?;
        self.entries.get(index).map(|(_, value)| value)
    }

    pub fn contains_key(&self, key: &K) -> bool {
        self.positions.contains_key(key)
    }

    pub fn keys(&self) -> impl Iterator<Item = &K> {
        self.entries.iter().map(|(key, _)| key)
    }

    pub fn values(&self) -> impl Iterator<Item = &V> {
        self.entries.iter().map(|(_, value)| value)
    }

    pub fn iter(&self) -> impl Iterator<Item = (&K, &V)> {
        self.entries.iter().map(|(key, value)| (key, value))
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

impl<K: Eq + Hash + Clone, V> FromIterator<(K, V)> for OrderedMap<K, V> {
    fn from_iter<T: IntoIterator<Item = (K, V)>>(iter: T) -> Self {
        let mut map = Self::new();
        for (key, value) in iter {
            map.insert(key, value);
        }
        map
    }
}

impl<'a, K, V> IntoIterator for &'a OrderedMap<K, V> {
    type Item = &'a (K, V);
    type IntoIter = std::slice::Iter<'a, (K, V)>;

    fn into_iter(self) -> Self::IntoIter {
        self.entries.iter()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NavError {
    message: String,
}

impl NavError {
    fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

impl fmt::Display for NavError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(&self.message)
    }
}

impl Error for NavError {}

pub type NavResult<T> = Result<T, NavError>;

/// A cell grid as the world map's cells reply, or one merged/layered collision grid.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CellGrid {
    pub origin: Cell,
    pub center: Cell,
    pub attr: Vec<Vec<CellValue>>,
    /// Stair cells, keyed with `cell_key`; only indoor grids have them.
    pub stairs: Option<HashSet<String>>,
}

/// A ToLayer cell and the layer it puts the party on; `to` is null when the bridge did not
/// read one (an older plugin). 11-03, Fire-Powered Ship 261: (15,19)/(16,19) go to Upper
/// (2), (15,20)/(16,20) to Ground (1), whichever side the party steps on from.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct LayerChange {
    pub cell: Cell,
    pub to: Option<i32>,
}

/// A way between cells found by walking: a conveyor ride, a fall, or a layer change.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ObservedMove {
    pub from: Cell,
    pub to: Cell,
    pub how: String,
    /// "conveyor", "fall", "layer"; absent on older records, then `how` is read.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    /// The layer the party stood on after the move, when it was read.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub to_layer: Option<i32>,
    /// The layer the party stood on when this was observed (a blocked step, a conveyor).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub layer: Option<i32>,
    /// Blocked-step history: how many times a blocked step was hit; absent on old records, read as 1.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub count: Option<i32>,
    /// Blocked-step history: when a blocked step was first recorded.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub at: Option<String>,
}

/// A cell that may carry the party away, and the layer it is on; null when not known.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct DangerCell {
    pub cell: Cell,
    pub layer: Option<i32>,
}

/// A hidden-passage cell marked by the game files and the layer where it opens.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct PassageCell {
    pub cell: Cell,
    pub layer: Option<i32>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Transition {
    Cell(Cell),
    Change(LayerChange),
}

impl From<Cell> for Transition {
    fn from(cell: Cell) -> Self {
        Self::Cell(cell)
    }
}

impl From<LayerChange> for Transition {
    fn from(change: LayerChange) -> Self {
        Self::Change(change)
    }
}

/// Integer-keyed heights keep the Python dict's insertion order, which BFS depends on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LayeredGrid {
    pub heights: OrderedMap<i32, Vec<String>>,
    pub center: Cell,
    pub z: i32,
    pub blocked: HashSet<String>,
    /// Cells that change height without a stair code (the bridge's ToLayer entities: vents,
    /// lifts, holes), and the layer each one targets. Keyed with `cell_key`. 11-03: the
    /// Fire-Powered Ship's map 261 has four at (15,19), (16,19), (15,20) and (16,20); no
    /// collision code marks them.
    pub transitions: Option<HashMap<String, Option<i32>>>,
    /// Walking moves seen earlier on this map, keyed by the cell they start from.
    pub moves: Option<HashMap<String, Vec<ObservedMove>>>,
    /// Cells that carry the party away (conveyors, water currents), keyed by cell. A number is
    /// the height the danger is on; null means every height (older entities without `myLayer`).
    pub dangers: Option<HashMap<String, Option<i32>>>,
    /// Hidden-passage cells from the game files, by cell. Null means every height.
    pub passages: Option<HashMap<String, Option<i32>>>,
    /// Story/event trigger cells. They are walkable even if the collision snapshot calls them walls.
    pub events: Option<HashSet<String>>,
}

/// A cell with the height it is on, as the layered search walks it.
pub type LayerNode = [i64; 3];

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct LayeredRouteResult {
    pub path: Vec<LayerNode>,
    pub danger: Vec<LayerNode>,
    pub passage: Vec<LayerNode>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct LayeredView {
    pub center: Cell,
    pub rows: Vec<String>,
}

pub fn cell_key(x: i64, y: i64) -> String {
    format!("{x},{y}")
}

/// The key for one step, which may be blocked on its own (10-20).
pub fn edge_key(from: Cell, to: Cell) -> String {
    format!("{},{}>{},{}", from[0], from[1], to[0], to[1])
}

/// The height an entity's `myLayer` names. The bridge writes the game's map layer (9 bottom,
/// 10 ground, 11 upper); LAYER_Z is the route searcher's height, nine less (11-09, Walse
/// Castle 54: the water at myLayer 10 is on Ground, myLayer 11 on Upper). Null when the
/// reply has no such layer, as older entity records.
pub fn entity_layer(value: &Value) -> Option<i32> {
    let number = value.as_f64().filter(|number| number.is_finite())?;
    let layer = number.trunc() - 9.0;
    (layer >= 0.0).then_some(layer as i32)
}

/// Attribute grid with the player marked @; columns and rows labelled with cell numbers.
pub fn render_cells(cells: &CellGrid) -> String {
    let [x0, y0] = cells.origin;
    let [cx, cy] = cells.center;
    let rows = &cells.attr;
    let mut width = 0;
    for row in rows {
        for value in row.iter().flatten() {
            width = width.max(value.to_string().len());
        }
    }
    let first_columns = rows.first().map_or(1, Vec::len);
    width = width.max((x0 + first_columns as i64 - 1).to_string().len());
    let columns = rows.first().map_or(0, Vec::len);
    let header = (0..columns)
        .map(|index| format!("{:>width$}", x0 + index as i64, width = width))
        .collect::<Vec<_>>()
        .join(" ");
    let mut out = vec![format!("     {header}")];
    for (j, row) in rows.iter().enumerate() {
        let cells_text = row
            .iter()
            .enumerate()
            .map(|(i, value)| {
                let mark = if x0 + i as i64 == cx && y0 + j as i64 == cy {
                    "@".to_owned()
                } else {
                    value.map_or_else(|| "?".to_owned(), |value| value.to_string())
                };
                format!("{mark:>width$}", width = width)
            })
            .collect::<Vec<_>>()
            .join(" ");
        out.push(format!("{:>4} {cells_text}", y0 + j as i64));
    }
    out.join("\n")
}

// World-map cell attributes (FF5 map 1): what a ship and a walking party can cross.
pub const SEA: &[i32] = &[16];
pub const BLOCKED_ON_FOOT: &[i32] = &[16, 19, 27];
pub const MOUNTAINS: &[i32] = &[19, 27];

pub fn passable(value: CellValue, by_ship: bool) -> bool {
    let Some(value) = value else {
        return false;
    };
    if by_ship {
        SEA.contains(&value)
    } else {
        !BLOCKED_ON_FOOT.contains(&value)
    }
}

/// Which world-map cells can be crossed: by ship the sea, on foot the land, and on the wind
/// drake everything but mountains (it flies low: sea, forest and hills yes, the mountains 19
/// and 27 no, 10-21). Landing is a separate step.
pub fn terrain_rule(by_ship: bool, flying: bool) -> impl Fn(CellValue) -> bool {
    move |value| {
        if flying {
            value.is_some_and(|value| !MOUNTAINS.contains(&value))
        } else {
            passable(value, by_ship)
        }
    }
}

/// Collision grids: 0 is floor, anything else a wall or an occupied cell.
pub fn floor_rule(value: CellValue) -> bool {
    value == Some(0)
}

/// Breadth-first search from the player; returns each reached cell's predecessor. `cut` holds
/// steps (from, to) found blocked on the way: passing from one cell to the next is not always
/// possible in both directions or from every side, so a failed step closes that step only, not
/// the cell (10-20).
pub fn search(
    cells: &CellGrid,
    goal: Cell,
    rule: &CellRule,
    cut: &HashSet<String>,
) -> OrderedMap<String, Option<Cell>> {
    let [x0, y0] = cells.origin;
    let rows = &cells.attr;
    let start = cells.center;
    let [goal_x, goal_y] = goal;
    let mut previous = OrderedMap::new();
    let mut queue = VecDeque::from([start]);
    previous.insert(cell_key(start[0], start[1]), None);
    let empty_stairs = HashSet::new();
    let stairs = cells.stairs.as_ref().unwrap_or(&empty_stairs);

    let ok = |x: i64, y: i64| {
        let (Some(j), Some(i)) = (
            y.checked_sub(y0).and_then(|v| usize::try_from(v).ok()),
            x.checked_sub(x0).and_then(|v| usize::try_from(v).ok()),
        ) else {
            return false;
        };
        if j >= rows.len() || i >= rows.first().map_or(0, Vec::len) {
            return false;
        }
        (x == goal_x && y == goal_y)
            || rows
                .get(j)
                .and_then(|row| row.get(i))
                .map_or(rule(None), |value| rule(*value))
    };

    while let Some(cell) = queue.pop_front() {
        if cell[0] == goal_x && cell[1] == goal_y {
            break;
        }
        let [x, y] = cell;
        let neighbours = [[x + 1, y], [x - 1, y], [x, y + 1], [x, y - 1]];
        for next in neighbours {
            let [nx, ny] = next;
            // Stairs are climbed up or down only: no stepping onto or off them sideways (Carwen,
            // 10-20: (23,22) → (24,22) onto a stair cell failed).
            let sideways =
                ny == y && (stairs.contains(&cell_key(x, y)) || stairs.contains(&cell_key(nx, ny)));
            let key = cell_key(nx, ny);
            if !previous.contains_key(&key)
                && !cut.contains(&edge_key(cell, next))
                && !sideways
                && ok(nx, ny)
            {
                previous.insert(key, Some(cell));
                queue.push_back(next);
            }
        }
    }
    previous
}

fn trace(previous: &OrderedMap<String, Option<Cell>>, end: Cell) -> NavResult<Vec<Cell>> {
    let mut path = vec![end];
    while let Some(cell) = path.last().copied() {
        match previous.get(&cell_key(cell[0], cell[1])) {
            Some(None) => break,
            Some(Some(before)) => path.push(*before),
            None => {
                return Err(NavError::new(format!(
                    "寻路结果里没有格子 ({},{})",
                    cell[0], cell[1]
                )));
            }
        }
    }
    path.reverse();
    Ok(path)
}

fn cell_from_key(key: &str) -> Option<Cell> {
    let (x, y) = key.split_once(',')?;
    Some([x.parse().ok()?, y.parse().ok()?])
}

fn node_from_key(key: &str) -> Option<LayerNode> {
    let mut parts = key.split(',');
    let x = parts.next()?.parse().ok()?;
    let y = parts.next()?.parse().ok()?;
    let z = parts.next()?.parse().ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some([x, y, z])
}

fn manhattan(cell: Cell, goal: Cell) -> i128 {
    (i128::from(cell[0]) - i128::from(goal[0])).abs()
        + (i128::from(cell[1]) - i128::from(goal[1])).abs()
}

fn node_manhattan(node: LayerNode, goal: Cell) -> i128 {
    (i128::from(node[0]) - i128::from(goal[0])).abs()
        + (i128::from(node[1]) - i128::from(goal[1])).abs()
}

/// Shortest 4-way path from the player to goal over the cell grid, or null.
///
/// The start cell is always allowed (a ship sits on its own cell; a party may stand on a town
/// entrance), and so is the goal, which may be an entrance or a shore cell.
pub fn find_path(cells: &CellGrid, goal: Cell, by_ship: bool) -> NavResult<Option<Vec<Cell>>> {
    let cut = HashSet::new();
    let previous = search(cells, goal, &terrain_rule(by_ship, false), &cut);
    if previous.contains_key(&cell_key(goal[0], goal[1])) {
        trace(&previous, goal).map(Some)
    } else {
        Ok(None)
    }
}

/// The path to goal or, when it is out of reach or out of view, to the reachable cell nearest
/// to it. `rule` says which cell values can be crossed; `cut` closes single steps.
pub fn path_toward(
    cells: &CellGrid,
    goal: Cell,
    rule: &CellRule,
    cut: &HashSet<String>,
) -> NavResult<Vec<Cell>> {
    let previous = search(cells, goal, rule, cut);
    let goal_key = cell_key(goal[0], goal[1]);
    if previous.contains_key(&goal_key) {
        return trace(&previous, goal);
    }
    let mut best = cells.center;
    let mut best_distance = manhattan(best, goal);
    for key in previous.keys() {
        let Some(cell) = cell_from_key(key) else {
            continue;
        };
        let distance = manhattan(cell, goal);
        if distance < best_distance {
            best = cell;
            best_distance = distance;
        }
    }
    trace(&previous, best)
}

/// The cells where the path turns, plus its end: one closed-loop walk per straight run.
pub fn corners(path: &[Cell]) -> Vec<Cell> {
    let mut out = Vec::new();
    for i in 1..path.len() {
        let cell = path[i];
        let before = path[i - 1];
        if i == path.len() - 1 {
            out.push(cell);
            continue;
        }
        let after = path[i + 1];
        let before_step = [cell[0] - before[0], cell[1] - before[1]];
        let after_step = [after[0] - cell[0], after[1] - cell[1]];
        if before_step != after_step {
            out.push(cell);
        }
    }
    out
}

/// World maps carry terrain codes; towns and dungeons read as all zeros.
pub fn has_terrain(cells: &CellGrid) -> bool {
    cells.attr.iter().any(|row| {
        row.iter()
            .any(|value| value.is_some_and(|value| value != 0))
    })
}

/// 3 and 5 mark the upper landing of a stair on some indoor maps (Ship Graveyard 215, Carwen's
/// terraces, seen 10-20); `layered_route` only changes height when the higher cell has the code.
/// 11-05, Sunken Ship 5 (216): a 5 on the bottom floor is a plain half-wall, not a stair up.
pub const STAIRS: &[&str] = &["3", "5"];

/// What a half-cell wall blocks, from MapConstants.CollisionId: 2 HALF_TOP, 3 HALF_RIGHT,
/// 4 HALF_BOTTOM, 5 HALF_LEFT. All four are walkable; each closes one edge of its cell.
///
/// 11-03, Fire-Powered Ship 261, after the first real walk: (8,22)→(7,22) and
/// (8,23)→(7,23) were refused although both are "5", and (17,23)→(18,23) was refused although
/// (17,23) is "3". That is the direction in the enum: 3 walls off the cell's right edge, 5 its
/// left. A wall on a cell's right edge blocks the step (x,y)→(x+1,y); one on a cell's left edge
/// blocks (x-1,y)→(x,y). The cell itself is walkable, and remains so from the other sides.
///
/// 2/4 are the vertical pair: 2 HALF_TOP blocks (x,y)→(x,y-1), 4 HALF_BOTTOM blocks
/// (x,y)→(x,y+1). The map's y grows downwards (collision row y+1 is south; the probe's world y
/// shrinks as the cell's y grows: (17,21) at -56, (17,22) at -72), so y-1 is up. The 4 ledge at
/// (15-17,18) can therefore be stepped onto from (15,17) above and walked right to (18,18),
/// but not climbed back from (15,19) below.
pub fn half_wall_blocks(here: &str, there: &str, dx: i64, dy: i64) -> bool {
    if dx > 0 {
        return here == "3" || there == "5";
    }
    if dx < 0 {
        return here == "5" || there == "3";
    }
    if dy > 0 {
        return here == "4" || there == "2";
    }
    if dy < 0 {
        return here == "2" || there == "4";
    }
    false
}

// The route searcher's height (the z of its cells) for each collision layer, by name: the
// street of Carwen is BottomCollision at 0, its terraces GroundCollision at 1 (10-20); a
// single-layer map is GroundCollision at 1 (Ship Graveyard).
pub const LAYER_Z: &[(&str, i32)] = &[
    ("BottomCollision", 0),
    ("GroundCollision", 1),
    ("UpperCollision", 2),
    ("TopCollision", 2),
];

#[derive(Clone, Debug)]
struct CollisionLayer {
    name: String,
    rows: Vec<String>,
}

#[derive(Clone, Debug)]
struct CollisionData {
    layers: Vec<CollisionLayer>,
    here: Option<Cell>,
    passages: Vec<PassageCell>,
}

fn js_truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(value) => *value,
        Value::Number(number) => number.as_f64().is_some_and(|number| number != 0.0),
        Value::String(value) => !value.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

fn string_rows(value: &Value) -> NavResult<Vec<String>> {
    let Value::Array(rows) = value else {
        return Err(NavError::new("碰撞层的 rows 不是字符串数组"));
    };
    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let Value::String(row) = row else {
            return Err(NavError::new("碰撞层的 rows 不是字符串数组"));
        };
        out.push(row.clone());
    }
    Ok(out)
}

fn cell_or_null(value: Option<&Value>) -> NavResult<Option<Cell>> {
    let Some(value) = value else {
        return Ok(None);
    };
    if !js_truthy(value) {
        return Ok(None);
    }
    let Value::Array(items) = value else {
        return Err(NavError::new("碰撞回复里的格子不是 [x, y]"));
    };
    if items.len() < 2 {
        return Err(NavError::new("碰撞回复里的格子不是 [x, y]"));
    }
    let x = items[0].as_i64();
    let y = items[1].as_i64();
    match (x, y) {
        (Some(x), Some(y)) => Ok(Some([x, y])),
        _ => Err(NavError::new("碰撞回复里的格子不是 [x, y]")),
    }
}

/// Hidden-passage cells attached by the static world model, absent in older collision values.
fn passage_cells(value: Option<&Value>) -> NavResult<Vec<PassageCell>> {
    let mut out = Vec::new();
    let Some(Value::Array(entries)) = value else {
        return Ok(out);
    };
    for entry in entries {
        let Value::Object(entry) = entry else {
            continue;
        };
        let Some(cell) = cell_or_null(entry.get("cell"))? else {
            continue;
        };
        let layer = entry
            .get("layer")
            .and_then(Value::as_f64)
            .filter(|layer| layer.is_finite())
            .map(|layer| layer.trunc() as i32);
        out.push(PassageCell { cell, layer });
    }
    Ok(out)
}

fn collision_data(collision: &Value) -> NavResult<CollisionData> {
    let Value::Object(collision) = collision else {
        return Err(NavError::new("碰撞回复不是对象"));
    };
    let mut layers = Vec::new();
    if let Some(Value::Array(entries)) = collision.get("layers") {
        for layer in entries {
            let Value::Object(layer) = layer else {
                continue;
            };
            if !layer.get("rows").is_some_and(js_truthy) {
                continue;
            }
            let rows = layer
                .get("rows")
                .ok_or_else(|| NavError::new("碰撞层的 rows 不是字符串数组"))?;
            layers.push(CollisionLayer {
                name: layer
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned(),
                rows: string_rows(rows)?,
            });
        }
    }
    Ok(CollisionData {
        layers,
        here: cell_or_null(collision.get("playerCell"))?,
        passages: passage_cells(collision.get("passages"))?,
    })
}

fn parse_js_number(value: &str) -> Option<f64> {
    let value = value.trim();
    if value == "Infinity" || value == "+Infinity" {
        return Some(f64::INFINITY);
    }
    if value == "-Infinity" {
        return Some(f64::NEG_INFINITY);
    }
    let radix_value = |prefix: &str, radix: u32| {
        value
            .strip_prefix(prefix)
            .and_then(|digits| u64::from_str_radix(digits, radix).ok())
            .map(|number| number as f64)
    };
    if let Some(number) = radix_value("0x", 16)
        .or_else(|| radix_value("0X", 16))
        .or_else(|| radix_value("0b", 2))
        .or_else(|| radix_value("0B", 2))
        .or_else(|| radix_value("0o", 8))
        .or_else(|| radix_value("0O", 8))
    {
        return Some(number);
    }
    value.parse().ok()
}

fn int_or_zero(value: Option<&Value>) -> i32 {
    let number = match value {
        Some(Value::Number(number)) => number.as_f64(),
        Some(Value::String(text)) if !text.trim().is_empty() => parse_js_number(text),
        _ => None,
    };
    number
        .filter(|number| number.is_finite())
        .map_or(0, |number| number.trunc() as i32)
}

/// Every collision layer of a town or dungeon merged into one cell grid like the world map's:
/// a cell is open when any layer has it open (0) or as stairs (3, 5), else a wall. Occupied
/// cells (chests, NPCs) are walls; `stairs` lists the stair cells.
///
/// Maps have heights (Carwen: BottomCollision for the street, GroundCollision for the terraces
/// with the shops), joined by stairs. One layer alone showed the shops as walls (10-20). The
/// union can join two heights where no stairs do; a step that fails is cut on the way, and the
/// game's own route search may be tried first by the execution layer.
///
/// 11-03: this merged view is no longer used for walking. On Fire-Powered Ship 261 the floor
/// above and the walls below joined into ways that do not exist, and the party's height was
/// wrong. `plan()` uses `layered_grid`/`layered_route`; this function stays for the older fixture
/// comparisons.
pub fn indoor_grid(collision: &Value, blocked: &[Cell]) -> NavResult<Option<CellGrid>> {
    let CollisionData { layers, here, .. } = collision_data(collision)?;
    let (Some(first), Some(here)) = (layers.first(), here) else {
        return Ok(None);
    };
    let height = first.rows.len();
    let width = first.rows.first().map_or(0, |row| row.chars().count());
    let mut attr = vec![vec![Some(1); width]; height];
    let mut stairs = HashSet::new();
    for layer in layers {
        for y in 0..height.min(layer.rows.len()) {
            let row = layer.rows.get(y).map_or("", String::as_str);
            let characters: Vec<char> = row.chars().collect();
            for (x, ch) in characters.iter().enumerate().take(width) {
                let ch = ch.to_string();
                if ch != "1"
                    && ch != "#"
                    && let Some(target) = attr.get_mut(y).and_then(|row| row.get_mut(x))
                {
                    *target = Some(0);
                }
                if STAIRS.contains(&ch.as_str()) {
                    stairs.insert(cell_key(x as i64, y as i64));
                }
            }
        }
    }
    for [x, y] in blocked.iter().copied() {
        if (x != here[0] || y != here[1])
            && let (Ok(xi), Ok(yi)) = (usize::try_from(x), usize::try_from(y))
            && yi < height
            && xi < width
            && let Some(target) = attr.get_mut(yi).and_then(|row| row.get_mut(xi))
        {
            *target = Some(1);
        }
    }
    Ok(Some(CellGrid {
        origin: [0, 0],
        center: here,
        attr,
        stairs: Some(stairs),
    }))
}

/// The collision layers kept apart (`docs/migration-plan.md` §6): for each height, which cells are open
/// (0) and which are stairs (3, 5); the player's height from the route searcher. Merging the
/// heights made ways where there are none (10-21: Walse town and castle).
///
/// 11-03: the Fire-Powered Ship's map 261 was entered with every layer merged, so the floor
/// above and the walls below joined into ways that do not exist. `searchLayer` from the bridge
/// (1 there) decides the start height; `transitions` are the ToLayer cells read from entities,
/// the only places besides stairs where the height may change.
pub fn layered_grid(
    collision: &Value,
    blocked: &[Cell],
    transitions: &[Transition],
    moves: &[ObservedMove],
    dangers: &[DangerCell],
    event_cells: &HashSet<String>,
) -> NavResult<Option<LayeredGrid>> {
    let CollisionData {
        layers,
        here,
        passages,
    } = collision_data(collision)?;
    let (Some(_), Some(here)) = (layers.first(), here) else {
        return Ok(None);
    };
    let mut heights = OrderedMap::new();
    for (index, layer) in layers.into_iter().enumerate() {
        let z = LAYER_Z
            .iter()
            .find_map(|(name, z)| (name == &layer.name).then_some(*z))
            .unwrap_or(index as i32);
        heights.insert(z, layer.rows);
    }
    let mut z = int_or_zero(collision.get("searchLayer"));
    if !heights.contains_key(&z)
        && let Some(first) = heights.keys().next()
    {
        z = *first;
    }
    let blocked_cells = blocked
        .iter()
        .map(|[x, y]| cell_key(*x, *y))
        .collect::<HashSet<_>>();
    let mut transition_cells = HashMap::new();
    for item in transitions {
        match item {
            Transition::Change(change) => {
                transition_cells.insert(cell_key(change.cell[0], change.cell[1]), change.to);
            }
            Transition::Cell(cell) => {
                transition_cells.insert(cell_key(cell[0], cell[1]), None);
            }
        }
    }
    let mut move_cells: HashMap<String, Vec<ObservedMove>> = HashMap::new();
    for observed_move in moves {
        if !is_travel_move(observed_move) {
            continue;
        }
        let key = cell_key(observed_move.from[0], observed_move.from[1]);
        move_cells
            .entry(key)
            .or_default()
            .push(observed_move.clone());
    }
    let danger_cells = dangers
        .iter()
        .map(|danger| (cell_key(danger.cell[0], danger.cell[1]), danger.layer))
        .collect();
    let passage_cells = passages
        .into_iter()
        .map(|passage| (cell_key(passage.cell[0], passage.cell[1]), passage.layer))
        .collect();
    Ok(Some(LayeredGrid {
        heights,
        center: here,
        z,
        blocked: blocked_cells,
        transitions: Some(transition_cells),
        moves: Some(move_cells),
        dangers: Some(danger_cells),
        passages: Some(passage_cells),
        events: (!event_cells.is_empty()).then(|| event_cells.clone()),
    }))
}

/// Conveyors and falls carry the party the moment it steps on the cell; a layer move is a
/// height change with no forced step. Older records only have `how`. An "调查后跳" link is a
/// same-map directed jump, so the region search must follow it; the walk still stops before the
/// gap and the interact presses confirm.
fn is_travel_move(observed_move: &ObservedMove) -> bool {
    let kind = observed_move.kind.as_deref().unwrap_or("");
    if kind == "conveyor" || kind == "fall" || kind == "layer" {
        return true;
    }
    observed_move.how.contains("传送带")
        || observed_move.how.contains("掉下去")
        || observed_move.how.contains("换层")
        || observed_move.how.contains("调查后跳")
}

fn forced_move(observed_move: &ObservedMove) -> bool {
    let kind = observed_move.kind.as_deref().unwrap_or("");
    if kind == "conveyor" || kind == "fall" {
        return true;
    }
    observed_move.how.contains("传送带") || observed_move.how.contains("掉下去")
}

fn is_open(value: &str) -> bool {
    OPEN.contains(&value)
}

fn cell_at(grid: &LayeredGrid, x: i64, y: i64, z: i32) -> String {
    let Some(rows) = grid.heights.get(&z) else {
        return "1".to_owned();
    };
    let (Ok(xi), Ok(yi)) = (usize::try_from(x), usize::try_from(y)) else {
        return "1".to_owned();
    };
    let Some(row) = rows.get(yi) else {
        return "1".to_owned();
    };
    if xi >= row.chars().count() {
        return "1".to_owned();
    }
    let start = x == grid.center[0] && y == grid.center[1];
    let key = cell_key(x, y);
    if grid.blocked.contains(&key) && !start {
        return "1".to_owned();
    }
    let value = row.chars().nth(xi).unwrap_or('1').to_string();
    // Hidden-passage data: the game files know a hidden passage where the live collision still has a
    // wall. Open it on the floor its own layer names; a plan enters it only when no ordinary
    // way reaches the goal.
    let passage_layer = grid.passages.as_ref().and_then(|cells| cells.get(&key));
    let passage_here = match passage_layer {
        Some(None) => true,
        Some(Some(layer)) => *layer == z,
        None => false,
    };
    if !is_open(&value) && passage_here {
        return "0".to_owned();
    }
    // Story-trigger data: a story trigger is walked onto; even a stale collision row that calls it a
    // wall must not hide the only corridor.
    if grid
        .events
        .as_ref()
        .is_some_and(|cells| cells.contains(&key))
    {
        return "0".to_owned();
    }
    // 11-09: the party may stand on a cell the collision data calls a wall (a GotoMap or
    // PointIn door/landing; the game drops it there). That cell is walkable from the party's
    // side, or every search starting on it stayed put and called the goal unreachable.
    if start && !is_open(&value) {
        "0".to_owned()
    } else {
        value
    }
}

fn node_key(node: LayerNode) -> String {
    format!("{},{},{}", node[0], node[1], node[2])
}

/// Whether stepping on this node is dangerous; a danger with no layer applies everywhere.
pub fn is_danger_node(grid: &LayeredGrid, node: LayerNode) -> bool {
    match grid
        .dangers
        .as_ref()
        .and_then(|cells| cells.get(&cell_key(node[0], node[1])))
    {
        Some(None) => true,
        Some(Some(layer)) => i64::from(*layer) == node[2],
        None => false,
    }
}

/// Whether this node is a hidden passage; a passage with no layer applies everywhere.
pub fn is_passage_node(grid: &LayeredGrid, node: LayerNode) -> bool {
    match grid
        .passages
        .as_ref()
        .and_then(|cells| cells.get(&cell_key(node[0], node[1])))
    {
        Some(None) => true,
        Some(Some(layer)) => i64::from(*layer) == node[2],
        None => false,
    }
}

fn enqueue(
    previous: &mut OrderedMap<String, Option<LayerNode>>,
    queue: &mut VecDeque<LayerNode>,
    from: LayerNode,
    to: LayerNode,
) {
    let key = node_key(to);
    if !previous.contains_key(&key) {
        previous.insert(key, Some(from));
        queue.push_back(to);
    }
}

fn at_goal(x: i64, y: i64, goal: Cell) -> bool {
    x == goal[0] && y == goal[1]
}

/// Breadth-first over (x, y, height). Within a height, open cells connect to their
/// neighbours; a vertical step whose upper cell is a stair (3, 5), or a ToLayer cell, changes
/// height. The goal counts on any height. Returns the path's cells with their heights, or the
/// path to the reachable cell nearest the goal.
///
/// 11-03, Fire-Powered Ship 261: the party stood on (17,21), a "3" cell on the floor the
/// route searcher calls height 1. A 3/5 cell is walkable but its one walled side cannot be
/// crossed (`half_wall_blocks`); a step found blocked on the way is put in `cut` and avoided.
pub fn layered_route(
    grid: &LayeredGrid,
    goal: Cell,
    cut: &HashSet<String>,
    layer_cut: &HashMap<i32, HashSet<String>>,
    allow_danger: bool,
    allow_passage: bool,
) -> NavResult<Vec<LayerNode>> {
    let start = [grid.center[0], grid.center[1], i64::from(grid.z)];
    let mut previous = OrderedMap::new();
    previous.insert(node_key(start), None);
    let mut queue = VecDeque::from([start]);
    let empty_transitions = HashMap::new();
    let transitions = grid.transitions.as_ref().unwrap_or(&empty_transitions);
    let empty_moves = HashMap::new();
    let moves = grid.moves.as_ref().unwrap_or(&empty_moves);
    let mut end = None;

    while let Some(node) = queue.pop_front() {
        let [x, y, z_raw] = node;
        if at_goal(x, y, goal) {
            end = Some(node);
            break;
        }
        let Ok(z) = i32::try_from(z_raw) else {
            continue;
        };
        let here = cell_at(grid, x, y, z);
        let outgoing = moves.get(&cell_key(x, y)).map(Vec::as_slice).unwrap_or(&[]);
        // A conveyor or a hole carries the party at once: no stepping off it first.
        if !outgoing.iter().any(forced_move) {
            let neighbours = [[x + 1, y], [x - 1, y], [x, y + 1], [x, y - 1]];
            for [nx, ny] in neighbours {
                let edge = edge_key([x, y], [nx, ny]);
                if cut.contains(&edge)
                    || layer_cut.get(&z).is_some_and(|edges| edges.contains(&edge))
                {
                    continue;
                }
                let key = cell_key(nx, ny);
                let change = transitions.get(&key);
                let candidates: Vec<i32> = match change {
                    Some(None) => heights_keys(grid),
                    Some(Some(change)) => vec![*change],
                    None if ny == y => vec![z],
                    None => heights_keys(grid),
                };
                for nz in candidates {
                    let there = cell_at(grid, nx, ny, nz);
                    let is_goal = at_goal(nx, ny, goal);
                    if !is_open(&there) && !is_goal {
                        continue;
                    }
                    let next_node = [nx, ny, i64::from(nz)];
                    if !allow_danger && is_danger_node(grid, next_node) && !is_goal {
                        continue;
                    }
                    if !allow_passage && is_passage_node(grid, next_node) && !is_goal {
                        continue;
                    }
                    // A change of height through a plain step needs a stair cell. A ToLayer cell
                    // names its target layer itself (11-03, Fire-Powered Ship 261). The stair is on
                    // the upper floor: climbing needs the cell entered there to be a stair, going
                    // down the cell left there. 11-05, Sunken Ship 5 (216): (4,14) on the bottom
                    // floor is a "5" half-wall, not a stair up; accepting it planned
                    // (4,14,0)→(4,13,1), a step the game keeps on the bottom floor.
                    let stair = if nz > z {
                        STAIRS.contains(&there.as_str())
                    } else {
                        STAIRS.contains(&here.as_str())
                    };
                    if nz != z && change.is_none() && !stair {
                        continue;
                    }
                    if half_wall_blocks(&here, &there, nx - x, ny - y) {
                        continue;
                    }
                    enqueue(&mut previous, &mut queue, node, next_node);
                }
            }
        }
        for observed_move in outgoing {
            let [tx, ty] = observed_move.to;
            let nz = observed_move.to_layer.unwrap_or(z);
            let there = cell_at(grid, tx, ty, nz);
            let is_goal = at_goal(tx, ty, goal);
            if !is_open(&there) && !is_goal {
                continue;
            }
            let next_node = [tx, ty, i64::from(nz)];
            if !allow_danger && is_danger_node(grid, next_node) && !is_goal {
                continue;
            }
            if !allow_passage && is_passage_node(grid, next_node) && !is_goal {
                continue;
            }
            enqueue(&mut previous, &mut queue, node, next_node);
        }
    }

    let end = match end {
        Some(end) => end,
        None => {
            let mut best = start;
            let mut best_distance = node_manhattan(best, goal);
            for key in previous.keys() {
                let Some(node) = node_from_key(key) else {
                    continue;
                };
                let distance = node_manhattan(node, goal);
                if distance < best_distance {
                    best = node;
                    best_distance = distance;
                }
            }
            best
        }
    };
    let mut path = vec![end];
    while let Some(last) = path.last().copied() {
        match previous.get(&node_key(last)) {
            Some(None) => break,
            Some(Some(before)) => path.push(*before),
            None => return Err(NavError::new("分层寻路结果里没有这个格子")),
        }
    }
    path.reverse();
    Ok(path)
}

fn heights_keys(grid: &LayeredGrid) -> Vec<i32> {
    grid.heights.keys().copied().collect()
}

/// Connected components of the layered grid, following the same moves as `layered_route`: open
/// neighbours, stairs and ToLayer cells for height changes, half-walls, the same-map moves, and
/// cuts. Region search uses it to name the block of a map each exit and landing belongs to, so a map
/// split in two by its collision data can be planned as two nodes instead of one.
///
/// With `allow_danger` false, cells that carry the party away are not entered (hazard avoidance);
/// callers ask a second time with true to find the blocks reachable only by stepping on one.
/// Hidden-passage data does the same for hidden passages with `allow_passage`.
/// Returns nodeKey → component id; ids count up in scan order. The grid's center cell is open
/// like `layered_route`'s start, so a live collision reply can place the party on a wall cell.
pub fn layered_components(
    grid: &LayeredGrid,
    cut: &HashSet<String>,
    layer_cut: &HashMap<i32, HashSet<String>>,
    allow_danger: bool,
    allow_passage: bool,
) -> OrderedMap<String, i32> {
    let mut blocks = OrderedMap::new();
    let empty_transitions = HashMap::new();
    let transitions = grid.transitions.as_ref().unwrap_or(&empty_transitions);
    let empty_moves = HashMap::new();
    let moves = grid.moves.as_ref().unwrap_or(&empty_moves);
    let mut next = 0;

    fn add(
        blocks: &mut OrderedMap<String, i32>,
        node: LayerNode,
        id: i32,
        queue: &mut VecDeque<LayerNode>,
    ) {
        let key = node_key(node);
        if blocks.contains_key(&key) {
            return;
        }
        blocks.insert(key, id);
        queue.push_back(node);
    }

    for (z, rows) in grid.heights.iter() {
        for y in 0..rows.len() {
            let width = rows.get(y).map_or(0, |row| row.chars().count());
            for x in 0..width {
                let first = [x as i64, y as i64, i64::from(*z)];
                let first_key = node_key(first);
                if blocks.contains_key(&first_key)
                    || !is_open(&cell_at(grid, first[0], first[1], *z))
                {
                    continue;
                }
                if !allow_danger && is_danger_node(grid, first) {
                    continue;
                }
                if !allow_passage && is_passage_node(grid, first) {
                    continue;
                }
                let id = next;
                next += 1;
                let mut queue = VecDeque::new();
                add(&mut blocks, first, id, &mut queue);
                while let Some(node) = queue.pop_front() {
                    let [cx, cy, cz_raw] = node;
                    let Ok(cz) = i32::try_from(cz_raw) else {
                        continue;
                    };
                    let here = cell_at(grid, cx, cy, cz);
                    let outgoing = moves
                        .get(&cell_key(cx, cy))
                        .map(Vec::as_slice)
                        .unwrap_or(&[]);
                    if !outgoing.iter().any(forced_move) {
                        let neighbours = [[cx + 1, cy], [cx - 1, cy], [cx, cy + 1], [cx, cy - 1]];
                        for [nx, ny] in neighbours {
                            let edge = edge_key([cx, cy], [nx, ny]);
                            if cut.contains(&edge)
                                || layer_cut
                                    .get(&cz)
                                    .is_some_and(|edges| edges.contains(&edge))
                            {
                                continue;
                            }
                            let key = cell_key(nx, ny);
                            let change = transitions.get(&key);
                            let candidates: Vec<i32> = match change {
                                Some(None) => heights_keys(grid),
                                Some(Some(change)) => vec![*change],
                                None if ny == cy => vec![cz],
                                None => heights_keys(grid),
                            };
                            for nz in candidates {
                                let there = cell_at(grid, nx, ny, nz);
                                if !is_open(&there) {
                                    continue;
                                }
                                let next_node = [nx, ny, i64::from(nz)];
                                if !allow_danger && is_danger_node(grid, next_node) {
                                    continue;
                                }
                                if !allow_passage && is_passage_node(grid, next_node) {
                                    continue;
                                }
                                let stair = if nz > cz {
                                    STAIRS.contains(&there.as_str())
                                } else {
                                    STAIRS.contains(&here.as_str())
                                };
                                if nz != cz && change.is_none() && !stair {
                                    continue;
                                }
                                if half_wall_blocks(&here, &there, nx - cx, ny - cy) {
                                    continue;
                                }
                                add(&mut blocks, next_node, id, &mut queue);
                            }
                        }
                    }
                    for observed_move in outgoing {
                        let [tx, ty] = observed_move.to;
                        let nz = observed_move.to_layer.unwrap_or(cz);
                        if !is_open(&cell_at(grid, tx, ty, nz)) {
                            continue;
                        }
                        let next_node = [tx, ty, i64::from(nz)];
                        if !allow_danger && is_danger_node(grid, next_node) {
                            continue;
                        }
                        if !allow_passage && is_passage_node(grid, next_node) {
                            continue;
                        }
                        add(&mut blocks, next_node, id, &mut queue);
                    }
                }
            }
        }
    }
    blocks
}

/// A route that keeps off conveyors, water currents and hidden passages when it can, and uses
/// them only when that is the only way to the goal. `danger` lists the dangerous nodes stepped
/// on, so the caller can say the party will be carried away (11-09, Walse Castle 54); `passage`
/// lists the hidden-passage nodes (hidden-passage handling).
pub fn layered_route_avoiding(
    grid: &LayeredGrid,
    goal: Cell,
    cut: &HashSet<String>,
    layer_cut: &HashMap<i32, HashSet<String>>,
) -> NavResult<LayeredRouteResult> {
    let safe = layered_route(grid, goal, cut, layer_cut, false, false)?;
    if safe.last().is_some_and(|end| at_goal(end[0], end[1], goal)) {
        return Ok(LayeredRouteResult {
            path: safe,
            danger: Vec::new(),
            passage: Vec::new(),
        });
    }
    // Hidden-passage data: ordinary ways first, then a hidden passage with no danger, and only then a
    // passage that also steps on a conveyor or water current.
    let through = layered_route(grid, goal, cut, layer_cut, false, true)?;
    if through
        .last()
        .is_some_and(|end| at_goal(end[0], end[1], goal))
    {
        let passage = passage_nodes(grid, &through, goal);
        return Ok(LayeredRouteResult {
            path: through,
            danger: Vec::new(),
            passage,
        });
    }
    let risky = layered_route(grid, goal, cut, layer_cut, true, true)?;
    if !risky
        .last()
        .is_some_and(|end| at_goal(end[0], end[1], goal))
    {
        return Ok(LayeredRouteResult {
            path: safe,
            danger: Vec::new(),
            passage: Vec::new(),
        });
    }
    let danger = risky
        .iter()
        .enumerate()
        .filter(|(index, node)| {
            let last = *index == risky.len() - 1;
            !last && *index != 0 && is_danger_node(grid, **node) && !at_goal(node[0], node[1], goal)
        })
        .map(|(_, node)| *node)
        .collect();
    let passage = passage_nodes(grid, &risky, goal);
    Ok(LayeredRouteResult {
        path: risky,
        danger,
        passage,
    })
}

/// The hidden-passage nodes a path steps on, excluding its start and goal cells.
fn passage_nodes(grid: &LayeredGrid, path: &[LayerNode], goal: Cell) -> Vec<LayerNode> {
    path.iter()
        .enumerate()
        .filter(|(index, node)| {
            let last = *index == path.len() - 1;
            !last
                && *index != 0
                && is_passage_node(grid, **node)
                && !at_goal(node[0], node[1], goal)
        })
        .map(|(_, node)| *node)
        .collect()
}

/// The cells of `layered_route`: the path, or the path to the reachable cell nearest the goal.
/// Use `layered_route` when the height of the end matters (which floor the party arrives on).
pub fn layered_path(grid: &LayeredGrid, goal: Cell, cut: &HashSet<String>) -> NavResult<Vec<Cell>> {
    layered_route(grid, goal, cut, &HashMap::new(), false, false)
        .map(|path| path.into_iter().map(|node| [node[0], node[1]]).collect())
}

pub const OPEN: &[&str] = &["0", "2", "3", "4", "5"];

/// The layered grid drawn from where the player stands: per cell "." open on the player's
/// height, ":" open only on another height, "=" a ToLayer cell (a height change), ">" a "3"
/// half-wall (walled on its right), "<" a "5" (walled on its left), "^" a "2" (walled above),
/// "v" a "4" (walled below), "+" a hidden passage on the party's height, "#" wall.
/// The party's own height is grid.z; the rows show the other height as ":"
/// so the model can tell a two-floor map from one.
///
/// 11-03, Fire-Powered Ship 261: the real walk was stopped at (8,22)→(7,22), (8,23)→(7,23)
/// and (17,23)→(18,23); those are the walled sides of 5 and 3, so the view names the side
/// instead of pretending every half-wall is a stair or a whole wall.
pub fn layered_view(grid: &LayeredGrid) -> LayeredView {
    let mut height = 0;
    let mut width = 0;
    for rows in grid.heights.values() {
        height = height.max(rows.len());
        for row in rows {
            width = width.max(row.chars().count());
        }
    }
    let mut rows = Vec::new();
    for y in 0..height {
        let mut line = String::new();
        for x in 0..width {
            let own = cell_at(grid, x as i64, y as i64, grid.z);
            let others: Vec<String> = grid
                .heights
                .keys()
                .filter(|other| **other != grid.z)
                .map(|other| cell_at(grid, x as i64, y as i64, *other))
                .collect();
            let key = cell_key(x as i64, y as i64);
            let passage = grid.passages.as_ref().and_then(|cells| cells.get(&key));
            let passage_here = match passage {
                Some(None) => true,
                Some(Some(layer)) => *layer == grid.z,
                None => false,
            };
            let mark = if grid
                .transitions
                .as_ref()
                .is_some_and(|transitions| transitions.contains_key(&key))
            {
                "="
            } else if passage_here {
                "+"
            } else if own == "3" {
                ">"
            } else if own == "5" {
                "<"
            } else if own == "2" {
                "^"
            } else if own == "4" {
                "v"
            } else if own == "0" {
                "."
            } else if others.iter().any(|value| is_open(value)) {
                ":"
            } else {
                "#"
            };
            line.push_str(mark);
        }
        rows.push(line);
    }
    LayeredView {
        center: grid.center,
        rows,
    }
}

#[cfg(test)]
mod tests {
    use std::collections::{HashMap, HashSet};

    use serde_json::{Value, json};

    use super::{
        Cell, CellGrid, CellValue, DangerCell, LayerChange, LayerNode, LayeredGrid, ObservedMove,
        Transition, cell_key, corners, edge_key, entity_layer, find_path, floor_rule,
        half_wall_blocks, has_terrain, indoor_grid, layered_grid, layered_path, layered_route,
        layered_route_avoiding, layered_view, passable, path_toward, render_cells, terrain_rule,
    };

    fn empty_grid_options(collision: Value) -> LayeredGrid {
        layered_grid(&collision, &[], &[], &[], &[], &HashSet::new())
            .expect("collision data is valid")
            .expect("collision has a layer and player cell")
    }

    fn path_toward_open(cells: &CellGrid, goal: Cell) -> Vec<Cell> {
        path_toward(cells, goal, &floor_rule, &HashSet::new())
            .expect("searched path has a predecessor chain")
    }

    fn route(grid: &LayeredGrid, goal: Cell) -> Vec<LayerNode> {
        layered_route(grid, goal, &HashSet::new(), &HashMap::new(), false, false)
            .expect("layered path has a predecessor chain")
    }

    fn path(grid: &LayeredGrid, goal: Cell) -> Vec<Cell> {
        layered_path(grid, goal, &HashSet::new()).expect("layered path has a predecessor chain")
    }

    #[test]
    fn ship_walking_and_flying_terrain_rules_produce_distinct_shortest_paths() {
        let cells = CellGrid {
            origin: [0, 0],
            center: [0, 1],
            attr: vec![
                vec![Some(19), Some(19), Some(19), Some(19)],
                vec![Some(16), Some(16), Some(16), Some(3)],
                vec![Some(19), Some(19), Some(19), Some(19)],
            ],
            stairs: None,
        };
        assert_eq!(
            find_path(&cells, [3, 1], true).expect("path trace succeeds"),
            Some(vec![[0, 1], [1, 1], [2, 1], [3, 1]])
        );
        assert_eq!(
            find_path(&cells, [3, 1], false).expect("path trace succeeds"),
            None
        );
        let fly = terrain_rule(false, true);
        let values: [CellValue; 5] = [Some(16), Some(19), Some(27), Some(4), None];
        assert_eq!(values.map(fly), [true, false, false, true, false]);
        assert!(passable(Some(16), true));
        assert!(!passable(Some(16), false));
        assert_eq!(
            corners(&[[0, 0], [1, 0], [2, 0], [2, 1]]),
            vec![[2, 0], [2, 1]]
        );
    }

    #[test]
    fn path_toward_returns_nearest_reachable_cell_and_honors_one_directed_cut() {
        let cells = CellGrid {
            origin: [0, 0],
            center: [0, 0],
            attr: vec![vec![Some(0), Some(0), Some(0), Some(19), Some(3)]],
            stairs: None,
        };
        assert_eq!(
            path_toward_open(&cells, [4, 0]),
            vec![[0, 0], [1, 0], [2, 0]]
        );
        let open = CellGrid {
            origin: [0, 0],
            center: [0, 0],
            attr: vec![
                vec![Some(0), Some(0), Some(0)],
                vec![Some(0), Some(0), Some(0)],
            ],
            stairs: None,
        };
        let cut = HashSet::from([edge_key([1, 0], [2, 0])]);
        assert_eq!(
            path_toward(&open, [2, 0], &floor_rule, &cut)
                .expect("searched path has a predecessor chain"),
            vec![[0, 0], [1, 0], [1, 1], [2, 1], [2, 0]]
        );
        assert_eq!(cell_key(-2, 4), "-2,4");
        assert!(!has_terrain(&open));
    }

    #[test]
    fn indoor_merging_marks_stairs_and_stairs_forbid_sideways_entry() {
        let collision = json!({
            "playerCell": [0, 2],
            "layers": [
                { "name": "BottomCollision", "rows": ["111", "111", "000"] },
                { "name": "GroundCollision", "rows": ["110", "113", "111"] }
            ]
        });
        let grid = indoor_grid(&collision, &[])
            .expect("collision data is valid")
            .expect("collision has a layer and player cell");
        assert_eq!(
            grid.attr,
            vec![
                vec![Some(1), Some(1), Some(0)],
                vec![Some(1), Some(1), Some(0)],
                vec![Some(0), Some(0), Some(0)]
            ]
        );
        let mut stairs = grid.stairs.iter().flatten().cloned().collect::<Vec<_>>();
        stairs.sort();
        assert_eq!(stairs, vec!["2,1"]);
        let stair_grid = CellGrid {
            origin: [0, 0],
            center: [0, 1],
            attr: vec![
                vec![Some(0), Some(0), Some(0)],
                vec![Some(0), Some(0), Some(0)],
                vec![Some(0), Some(0), Some(0)],
            ],
            stairs: Some(HashSet::from(["1,1".to_owned()])),
        };
        assert!(
            !path_toward_open(&stair_grid, [2, 1])
                .iter()
                .any(|cell| cell_key(cell[0], cell[1]) == "1,1")
        );
        let vertical = CellGrid {
            center: [1, 2],
            ..stair_grid
        };
        assert_eq!(
            path_toward_open(&vertical, [1, 0]),
            vec![[1, 2], [1, 1], [1, 0]]
        );
    }

    #[test]
    fn layered_routes_change_height_only_at_stairs_or_an_explicit_to_layer_target() {
        let grid = empty_grid_options(json!({
            "playerCell": [0, 2],
            "searchLayer": 0,
            "layers": [
                { "name": "BottomCollision", "rows": ["111", "111", "000"] },
                { "name": "GroundCollision", "rows": ["000", "013", "111"] }
            ]
        }));
        assert_eq!(grid.z, 0);
        assert_eq!(
            path(&grid, [0, 0]),
            vec![[0, 2], [1, 2], [2, 2], [2, 1], [2, 0], [1, 0], [0, 0]]
        );
        let changed = layered_grid(
            &json!({
                "playerCell": [0, 0],
                "searchLayer": 1,
                "layers": [
                    { "name": "GroundCollision", "rows": ["00"] },
                    { "name": "UpperCollision", "rows": ["11"] }
                ]
            }),
            &[],
            &[Transition::Change(LayerChange {
                cell: [1, 0],
                to: Some(2),
            })],
            &[],
            &[],
            &HashSet::new(),
        )
        .expect("collision data is valid")
        .expect("collision has a layer and player cell");
        assert_eq!(route(&changed, [1, 0]).last(), Some(&[1, 0, 2]));
        assert_eq!(entity_layer(&json!(11)), Some(2));
        assert_eq!(entity_layer(&json!(8)), None);
    }

    #[test]
    fn all_four_half_wall_codes_block_only_their_own_directed_side() {
        let half_wall_path = |rows: &[&str], start: Cell, goal: Cell| {
            let grid = empty_grid_options(json!({
                "playerCell": start,
                "searchLayer": 0,
                "layers": [{ "name": "GroundCollision", "rows": rows }]
            }));
            path(&grid, goal)
        };
        assert_eq!(
            half_wall_path(&["00300"], [0, 0], [4, 0]).last(),
            Some(&[2, 0])
        );
        assert_eq!(
            half_wall_path(&["00300"], [4, 0], [0, 0]).last(),
            Some(&[3, 0])
        );
        assert_eq!(
            half_wall_path(&["00500"], [0, 0], [4, 0]).last(),
            Some(&[1, 0])
        );
        assert_eq!(
            half_wall_path(&["00500"], [4, 0], [0, 0]).last(),
            Some(&[2, 0])
        );
        assert_eq!(
            half_wall_path(&["101", "141", "101"], [1, 0], [1, 2]).last(),
            Some(&[1, 1])
        );
        assert_eq!(
            half_wall_path(&["101", "141", "101"], [1, 2], [1, 0]).last(),
            Some(&[1, 2])
        );
        assert_eq!(
            half_wall_path(&["101", "121", "101"], [1, 2], [1, 0]).last(),
            Some(&[1, 1])
        );
        assert_eq!(
            half_wall_path(&["101", "121", "101"], [1, 0], [1, 2]).last(),
            Some(&[1, 0])
        );
        assert!(!half_wall_blocks("0", "0", 1, 0));
    }

    #[test]
    fn forced_moves_danger_and_hidden_passages_are_directed_and_used_only_when_needed() {
        let collision = json!({
            "searchLayer": 1,
            "playerCell": [0, 0],
            "layers": [{ "name": "GroundCollision", "rows": ["000", "111", "000"] }]
        });
        let moved = layered_grid(
            &collision,
            &[],
            &[],
            &[ObservedMove {
                from: [0, 0],
                to: [0, 2],
                how: "测试传送".to_owned(),
                kind: Some("conveyor".to_owned()),
                ..ObservedMove::default()
            }],
            &[],
            &HashSet::new(),
        )
        .expect("collision data is valid")
        .expect("collision has a layer and player cell");
        assert_eq!(route(&moved, [0, 2]), vec![[0, 0, 1], [0, 2, 1]]);
        let split = layered_grid(
            &json!({
                "searchLayer": 1,
                "playerCell": [0, 0],
                "layers": [{ "name": "GroundCollision", "rows": ["000", "111", "000"] }]
            }),
            &[],
            &[],
            &[],
            &[DangerCell {
                cell: [1, 1],
                layer: Some(1),
            }],
            &HashSet::new(),
        )
        .expect("collision data is valid")
        .expect("collision has a layer and player cell");
        let risky = layered_route_avoiding(&split, [2, 0], &HashSet::new(), &HashMap::new())
            .expect("layered path has a predecessor chain");
        assert_eq!(risky.path.last(), Some(&[2, 0, 1]));
        let passage = empty_grid_options(json!({
            "searchLayer": 1,
            "playerCell": [0, 0],
            "passages": [{ "cell": [1, 1], "layer": 1 }],
            "layers": [{ "name": "GroundCollision", "rows": ["000", "111", "000"] }]
        }));
        let through = layered_route_avoiding(&passage, [2, 2], &HashSet::new(), &HashMap::new())
            .expect("layered path has a predecessor chain");
        assert_eq!(through.path.last(), Some(&[2, 2, 1]));
        assert_eq!(through.passage, vec![[1, 1, 1]]);
    }

    #[test]
    fn cell_and_layered_views_label_positions_half_walls_and_transitions() {
        let rendered = render_cells(&CellGrid {
            origin: [4, 2],
            center: [5, 3],
            attr: vec![vec![Some(0), Some(1)], vec![Some(7), None]],
            stairs: None,
        });
        assert_eq!(
            rendered.split('\n').collect::<Vec<_>>(),
            vec!["     4 5", "   2 0 1", "   3 7 @"]
        );
        let grid = layered_grid(
            &json!({
                "playerCell": [1, 0],
                "searchLayer": 0,
                "layers": [{ "name": "GroundCollision", "rows": ["12345"] }]
            }),
            &[],
            &[Transition::Change(LayerChange {
                cell: [0, 0],
                to: Some(1),
            })],
            &[],
            &[],
            &HashSet::new(),
        )
        .expect("collision data is valid")
        .expect("collision has a layer and player cell");
        assert_eq!(
            layered_view(&grid),
            super::LayeredView {
                center: [1, 0],
                rows: vec!["=^>v<".to_owned()]
            }
        );
    }
}
