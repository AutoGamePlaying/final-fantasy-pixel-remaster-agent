//! Script-moved jump objects for M2a (`docs/migration-plan.md` §6 M2a, `docs/rust-plan.md` §2).
//!
//! Corresponds to `src/data/export/jumps.ts`. This is the sole jump parser: it follows player
//! `Move` instructions, `ChangeScript` chains, timer relocation, and chained step stones.
//! 11-12: keeping a second legacy parser in the map exporter silently omitted more than thirty
//! valid jumps.

use std::collections::{HashMap, HashSet};

use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::shared::{list, records, text};

use super::csv::csv_integer_value;
use super::tiled::{object_cell, object_name, object_type, property_value, tile_layers};
use super::types::{
    CellTuple, CollisionLayer, JumpFacing, JumpKind, JumpSkip, MapJump, NamedJsonFile,
};

/// Jump facings in the instruction operand order (`0..3`: Up, Right, Down, Left).
pub const JUMP_FACINGS: [JumpFacing; 4] = [
    JumpFacing::Up,
    JumpFacing::Right,
    JumpFacing::Down,
    JumpFacing::Left,
];

/// Unit grid delta for each [`JumpFacing`], matching `JUMP_DELTAS` in `src/data/export/jumps.ts`.
pub const JUMP_DELTAS: [(JumpFacing, CellTuple); 4] = [
    (JumpFacing::Up, [0, -1]),
    (JumpFacing::Right, [1, 0]),
    (JumpFacing::Down, [0, 1]),
    (JumpFacing::Left, [-1, 0]),
];

/// Returns the unit `[dx, dy]` grid delta for `facing`.
pub const fn jump_delta(facing: JumpFacing) -> CellTuple {
    match facing {
        JumpFacing::Up => [0, -1],
        JumpFacing::Right => [1, 0],
        JumpFacing::Down => [0, 1],
        JumpFacing::Left => [-1, 0],
    }
}

/// Parsed jump edges and skipped jump candidates returned by [`parse_jumps`].
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JumpParse {
    pub jumps: Vec<MapJump>,
    pub skipped: Vec<JumpSkip>,
}

struct ScriptInstruction {
    mnemonic: String,
    values: Vec<i64>,
    texts: Vec<String>,
}

type PlayerSteps = Vec<(i64, i64)>;

fn script_program(value: &Value) -> Option<Vec<ScriptInstruction>> {
    let obj = value.as_object()?;
    let mnemonics = obj.get("Mnemonics")?;
    if !mnemonics.is_array() {
        return None;
    }
    let mut instructions = Vec::new();
    for entry in records(mnemonics) {
        let mnemonic = entry.get("mnemonic").and_then(text).unwrap_or("");
        if mnemonic.is_empty() {
            continue;
        }
        let operands = entry.get("operands").and_then(Value::as_object);
        let values = operands
            .and_then(|ops| ops.get("iValues"))
            .map(list)
            .unwrap_or(&[])
            .iter()
            .map(|item| csv_integer_value(item).unwrap_or(0))
            .collect();
        let texts = operands
            .and_then(|ops| ops.get("sValues"))
            .map(list)
            .unwrap_or(&[])
            .iter()
            .map(|item| text(item).unwrap_or("").to_owned())
            .collect();
        instructions.push(ScriptInstruction {
            mnemonic: mnemonic.to_owned(),
            values,
            texts,
        });
    }
    (!instructions.is_empty()).then_some(instructions)
}

fn run_player_steps(instructions: &[ScriptInstruction], entry: i64) -> Option<PlayerSteps> {
    let Ok(mut index) = usize::try_from(entry) else {
        return None;
    };
    let mut steps: PlayerSteps = Vec::new();
    let mut returns: Vec<usize> = Vec::new();
    let mut seen: HashSet<usize> = HashSet::new();
    for _guard in 0..1024 {
        let Some(instruction) = instructions.get(index) else {
            break;
        };
        if !seen.insert(index) {
            return None;
        }
        if instruction.mnemonic == "Move" {
            let direction = instruction.values.first().copied().unwrap_or(-1);
            let cells = instruction.values.get(1).copied().unwrap_or(0);
            if !(0..=3).contains(&direction) || cells <= 0 || cells > 64 {
                return None;
            }
            steps.push((direction, cells));
            index += 1;
            continue;
        }
        if instruction.mnemonic == "SetPuppet" && instruction.values.get(1) == Some(&-1001) {
            let target = instruction.values.get(2).copied().unwrap_or(-1);
            let target_idx = usize::try_from(target)
                .ok()
                .filter(|&t| t < instructions.len())?;
            returns.push(index + 1);
            index = target_idx;
            continue;
        }
        if instruction.mnemonic == "Call" {
            let target = instruction.values.first().copied().unwrap_or(-1);
            let target_idx = usize::try_from(target)
                .ok()
                .filter(|&t| t < instructions.len())?;
            returns.push(index + 1);
            index = target_idx;
            continue;
        }
        if instruction.mnemonic == "Exit" || instruction.mnemonic == "ChangeScript" {
            break;
        }
        if instruction.mnemonic == "Return" {
            let Some(next) = returns.pop() else {
                break;
            };
            index = next;
            continue;
        }
        index += 1;
    }
    (!steps.is_empty()).then_some(steps)
}

/// `SetPuppet` slot 0 with entity `-1001` is the player; its third operand is the script entry.
fn direct_paths(instructions: &[ScriptInstruction]) -> IndexMap<JumpFacing, PlayerSteps> {
    let mut paths = IndexMap::new();
    if let Some(branch) = instructions
        .iter()
        .find(|item| item.mnemonic == "BranchByPlayerDirection")
    {
        // Operands are labels in Up, Right, Down, Left order.
        for (direction, facing) in JUMP_FACINGS.iter().copied().enumerate() {
            let target = branch.values.get(direction).copied().unwrap_or(0);
            if target <= 0
                || usize::try_from(target)
                    .ok()
                    .is_none_or(|t| t >= instructions.len())
            {
                continue;
            }
            if let Some(steps) = run_player_steps(instructions, target) {
                paths.insert(facing, steps);
            }
        }
        return paths;
    }
    let Some(puppet) = instructions
        .iter()
        .find(|item| item.mnemonic == "SetPuppet" && item.values.get(1) == Some(&-1001))
    else {
        return paths;
    };
    let entry = puppet.values.get(2).copied().unwrap_or(-1);
    if let Some(steps) = run_player_steps(instructions, entry) {
        for facing in JUMP_FACINGS {
            paths.insert(facing, steps.clone());
        }
    }
    paths
}

fn strip_json(value: &str) -> &str {
    value.strip_suffix(".json").unwrap_or(value)
}

fn script_programs(scripts: &[NamedJsonFile]) -> HashMap<String, Vec<ScriptInstruction>> {
    let mut programs = HashMap::new();
    for item in scripts {
        let name = strip_json(&item.file).to_owned();
        if let Some(program) = script_program(&item.value) {
            programs.insert(name, program);
        }
    }
    programs
}

fn first_non_empty_text(instruction: &ScriptInstruction) -> Option<&str> {
    instruction
        .texts
        .first()
        .map(String::as_str)
        .filter(|text| !text.is_empty())
}

fn script_paths(
    instructions: &[ScriptInstruction],
    programs: &HashMap<String, Vec<ScriptInstruction>>,
    seen: &mut HashSet<String>,
) -> IndexMap<JumpFacing, PlayerSteps> {
    let local = direct_paths(instructions);
    let Some(next_text) = instructions.iter().find_map(|item| {
        (item.mnemonic == "ChangeScript")
            .then(|| first_non_empty_text(item))
            .flatten()
    }) else {
        return local;
    };
    let next_name = strip_json(next_text);
    let Some(next) = programs.get(next_name) else {
        return local;
    };
    if !seen.insert(next_name.to_owned()) {
        return local;
    }
    let more = script_paths(next, programs, seen);
    if local.is_empty() {
        return more;
    }
    let mut out = IndexMap::new();
    for (facing, steps) in local {
        if let Some(after) = more.get(&facing) {
            let mut combined = Vec::with_capacity(steps.len() + after.len());
            combined.extend_from_slice(&steps);
            combined.extend_from_slice(after);
            out.insert(facing, combined);
        } else {
            out.insert(facing, steps);
        }
    }
    out
}

fn timer_jump_name(instructions: &[ScriptInstruction]) -> Option<&str> {
    let timer_text = instructions.iter().find_map(|item| {
        (item.mnemonic == "SetTimer")
            .then(|| first_non_empty_text(item))
            .flatten()
    })?;
    Some(strip_json(timer_text))
}

const fn is_jump_walkable(code_unit: u16) -> bool {
    matches!(code_unit, 0x30 | 0x32 | 0x33 | 0x34 | 0x35)
}

struct JumpLayer {
    width: usize,
    height: usize,
    walkable: Vec<bool>,
    components: Vec<i32>,
}

fn jump_layer_rows(rows: &[String]) -> Option<JumpLayer> {
    let height = rows.len();
    let width = rows.first().map_or(0, |row| row.encode_utf16().count());
    if width == 0 || height == 0 {
        return None;
    }
    let total = width.checked_mul(height)?;
    let mut walkable = vec![false; total];
    for (y, row) in rows.iter().enumerate() {
        for (x, unit) in row.encode_utf16().take(width).enumerate() {
            walkable[y * width + x] = is_jump_walkable(unit);
        }
    }
    let mut components = vec![-1_i32; total];
    let mut next_component = 0_i32;
    let mut queue: Vec<usize> = Vec::new();
    for start in 0..total {
        if !walkable[start] || components[start] != -1 {
            continue;
        }
        components[start] = next_component;
        queue.clear();
        queue.push(start);
        let mut head = 0;
        while head < queue.len() {
            let index = queue[head];
            head += 1;
            let x = (index % width) as isize;
            let y = (index / width) as isize;
            for (dx, dy) in [(1_isize, 0_isize), (-1, 0), (0, 1), (0, -1)] {
                let nx = x + dx;
                let ny = y + dy;
                if nx < 0 || ny < 0 || nx >= width as isize || ny >= height as isize {
                    continue;
                }
                let neighbour = (ny as usize) * width + (nx as usize);
                if !walkable[neighbour] || components[neighbour] != -1 {
                    continue;
                }
                components[neighbour] = next_component;
                queue.push(neighbour);
            }
        }
        next_component += 1;
    }
    Some(JumpLayer {
        width,
        height,
        walkable,
        components,
    })
}

fn jump_cell(layer: &JumpLayer, cell: CellTuple) -> Option<usize> {
    let x = usize::try_from(cell[0]).ok()?;
    let y = usize::try_from(cell[1]).ok()?;
    if x >= layer.width || y >= layer.height {
        return None;
    }
    Some(y * layer.width + x)
}

fn jump_landing(start: CellTuple, steps: &[(i64, i64)]) -> CellTuple {
    let mut x = start[0];
    let mut y = start[1];
    for &(direction, cells) in steps {
        let facing = usize::try_from(direction)
            .ok()
            .and_then(|idx| JUMP_FACINGS.get(idx).copied())
            .unwrap_or(JumpFacing::Up);
        let [dx, dy] = jump_delta(facing);
        x += dx * cells;
        y += dy * cells;
    }
    [x, y]
}

fn direction_between(from: CellTuple, to: CellTuple) -> Option<JumpFacing> {
    if from[0] == to[0] && from[1] != to[1] {
        return Some(if to[1] < from[1] {
            JumpFacing::Up
        } else {
            JumpFacing::Down
        });
    }
    if from[1] == to[1] && from[0] != to[0] {
        return Some(if to[0] < from[0] {
            JumpFacing::Left
        } else {
            JumpFacing::Right
        });
    }
    None
}

fn facing_of_first_step(steps: &[(i64, i64)]) -> JumpFacing {
    let first_direction = steps.first().map_or(0, |&(direction, _)| direction);
    usize::try_from(first_direction)
        .ok()
        .and_then(|idx| JUMP_FACINGS.get(idx).copied())
        .unwrap_or(JumpFacing::Down)
}

#[derive(Clone, Copy)]
struct StepTrigger {
    facing: JumpFacing,
    land: CellTuple,
}

struct RawJump {
    cell: CellTuple,
    kind: JumpKind,
    facing: JumpFacing,
    start: CellTuple,
    land: CellTuple,
    script: String,
    exportable: bool,
}

fn trigger_for(
    triggers: &HashMap<CellTuple, Vec<StepTrigger>>,
    cell: CellTuple,
    arrival: Option<JumpFacing>,
    previous: CellTuple,
) -> Option<StepTrigger> {
    let found = triggers.get(&cell)?;
    if found.is_empty() {
        return None;
    }
    if let Some(arrival_facing) = arrival
        && let Some(&exact) = found.iter().find(|item| item.facing == arrival_facing)
    {
        return Some(exact);
    }
    if let Some(&forward) = found
        .iter()
        .find(|item| item.land[0] != previous[0] || item.land[1] != previous[1])
    {
        return Some(forward);
    }
    found.first().copied()
}

/// A step trigger runs on arrival, so follow it until the chain reaches a normal cell.
fn chain_landing(
    start: CellTuple,
    landing: CellTuple,
    triggers: &HashMap<CellTuple, Vec<StepTrigger>>,
) -> CellTuple {
    let mut previous = start;
    let mut current = landing;
    let mut seen = HashSet::from([start, landing]);
    for _guard in 0..32 {
        let Some(trigger) = trigger_for(
            triggers,
            current,
            direction_between(previous, current),
            previous,
        ) else {
            break;
        };
        let next = trigger.land;
        if !seen.insert(next) {
            break;
        }
        previous = current;
        current = next;
    }
    current
}

struct Candidate {
    cell: CellTuple,
    name: String,
    script_id: i64,
    kind: JumpKind,
    script_name: String,
    paths: IndexMap<JumpFacing, PlayerSteps>,
    timer: bool,
}

fn add_trigger(
    triggers: &mut HashMap<CellTuple, Vec<StepTrigger>>,
    cell: CellTuple,
    trigger: StepTrigger,
) {
    let found = triggers.entry(cell).or_default();
    if found
        .iter()
        .any(|item| item.facing == trigger.facing && item.land == trigger.land)
    {
        return;
    }
    found.push(trigger);
}

fn timer_candidate(
    base: &Candidate,
    programs: &HashMap<String, Vec<ScriptInstruction>>,
    instructions: &[ScriptInstruction],
) -> Option<Candidate> {
    let timer = timer_jump_name(instructions)?;
    let timer_program = programs.get(timer)?;
    let change_text = timer_program.iter().find_map(|item| {
        (item.mnemonic == "ChangeScript")
            .then(|| first_non_empty_text(item))
            .flatten()
    })?;
    let jump_name = strip_json(change_text);
    let jump_program = programs.get(jump_name)?;
    let mut seen = HashSet::from([jump_name.to_owned()]);
    let paths = script_paths(jump_program, programs, &mut seen);
    let (_, steps) = paths.first()?;
    let facing = facing_of_first_step(steps);
    let mut single_path = IndexMap::new();
    single_path.insert(facing, steps.clone());
    Some(Candidate {
        cell: base.cell,
        name: base.name.clone(),
        script_id: base.script_id,
        kind: JumpKind::Step,
        script_name: jump_name.to_owned(),
        paths: single_path,
        timer: true,
    })
}

fn raw_jumps(candidate: &Candidate, layers: &[JumpLayer]) -> Vec<RawJump> {
    let mut raw = Vec::new();
    if candidate.timer {
        if let Some((&facing, steps)) = candidate.paths.first() {
            raw.push(RawJump {
                cell: candidate.cell,
                kind: JumpKind::Step,
                facing,
                start: candidate.cell,
                land: jump_landing(candidate.cell, steps),
                script: candidate.script_name.clone(),
                exportable: true,
            });
        }
        return raw;
    }
    let has_stand = candidate.kind == JumpKind::Step
        && layers.iter().any(|feature| {
            JUMP_FACINGS.iter().copied().any(|facing| {
                let delta = jump_delta(facing);
                let stand = [candidate.cell[0] - delta[0], candidate.cell[1] - delta[1]];
                jump_cell(feature, stand).is_some_and(|index| feature.walkable[index])
            })
        });
    if candidate.kind == JumpKind::Step && !has_stand {
        if let Some((_, steps)) = candidate.paths.first() {
            let facing = facing_of_first_step(steps);
            raw.push(RawJump {
                cell: candidate.cell,
                kind: JumpKind::Step,
                facing,
                start: candidate.cell,
                land: jump_landing(candidate.cell, steps),
                script: candidate.script_name.clone(),
                exportable: true,
            });
        }
        return raw;
    }
    for feature in layers {
        if jump_cell(feature, candidate.cell).is_none() {
            continue;
        }
        for facing in JUMP_FACINGS {
            let Some(steps) = candidate.paths.get(&facing) else {
                continue;
            };
            let delta = jump_delta(facing);
            let stand = [candidate.cell[0] - delta[0], candidate.cell[1] - delta[1]];
            let standable = jump_cell(feature, stand).is_some_and(|index| feature.walkable[index]);
            if candidate.kind == JumpKind::Touch && !standable {
                continue;
            }
            let start = if candidate.kind == JumpKind::Step {
                candidate.cell
            } else {
                stand
            };
            raw.push(RawJump {
                cell: candidate.cell,
                kind: candidate.kind,
                facing,
                start,
                land: jump_landing(start, steps),
                script: candidate.script_name.clone(),
                exportable: candidate.kind == JumpKind::Touch || standable,
            });
        }
    }
    raw
}

fn valid_landing(entry: &RawJump, final_cell: CellTuple, layers: &[JumpLayer]) -> bool {
    for feature in layers {
        let start_cell = if entry.kind == JumpKind::Step {
            entry.cell
        } else {
            entry.start
        };
        let (Some(start_index), Some(land_index)) = (
            jump_cell(feature, start_cell),
            jump_cell(feature, final_cell),
        ) else {
            continue;
        };
        if !feature.walkable[land_index] {
            continue;
        }
        let start_block = feature.components[start_index];
        let land_block = feature.components[land_index];
        if land_block < 0 {
            continue;
        }
        if start_block < 0 {
            if entry.kind != JumpKind::Step {
                continue;
            }
        } else if start_block == land_block {
            continue;
        }
        return true;
    }
    false
}

/// Parses script-moved jumps from a map's entity layer, scripts, and collision layers.
///
/// Candidates are `object_type` 2 (`step`) and `object_type` 5 (`touch`) objects whose script
/// moves the player. A step with no walkable stand remains available as a trigger-cell edge for
/// another jump landing there.
pub fn parse_jumps(
    entity: &Value,
    scripts: &[NamedJsonFile],
    script_names: Option<&IndexMap<i64, String>>,
    layers: &[CollisionLayer],
) -> JumpParse {
    let layers_ready: Vec<JumpLayer> = layers
        .iter()
        .filter_map(|layer| jump_layer_rows(&layer.rows))
        .collect();
    let mut jumps: Vec<MapJump> = Vec::new();
    let mut skipped: Vec<JumpSkip> = Vec::new();
    if layers_ready.is_empty() {
        return JumpParse { jumps, skipped };
    }
    let programs = script_programs(scripts);
    let mut all_triggers: HashMap<CellTuple, Vec<StepTrigger>> = HashMap::new();
    let mut candidates: Vec<Candidate> = Vec::new();

    for layer in tile_layers(entity) {
        for object in layer.get("objects").map(list).unwrap_or(&[]) {
            if !object.is_object() {
                continue;
            }
            let obj_type = object_type(object);
            if obj_type != Some(2) && obj_type != Some(5) {
                continue;
            }
            let script_id = property_value(object, "script_id").and_then(csv_integer_value);
            let cell = object_cell(object);
            let (Some(script_id), Some(cell)) = (script_id.filter(|&id| id > 0), cell) else {
                continue;
            };
            let name = object_name(object).to_owned();
            let Some(script_name) = script_names.and_then(|names| names.get(&script_id)) else {
                skipped.push(JumpSkip {
                    cell,
                    name,
                    script_id: Some(script_id),
                    reason: format!("script.csv 里没有脚本 {script_id}"),
                });
                continue;
            };
            let script_json_file = format!("{script_name}.json");
            let Some(script) = scripts
                .iter()
                .find(|item| item.file == script_json_file || item.file == *script_name)
            else {
                skipped.push(JumpSkip {
                    cell,
                    name,
                    script_id: Some(script_id),
                    reason: format!("没有脚本文件 {script_name}"),
                });
                continue;
            };
            let Some(instructions) = script_program(&script.value) else {
                skipped.push(JumpSkip {
                    cell,
                    name,
                    script_id: Some(script_id),
                    reason: format!("脚本 {script_name} 读不懂"),
                });
                continue;
            };
            let kind = if obj_type == Some(2) {
                JumpKind::Step
            } else {
                JumpKind::Touch
            };
            let base = Candidate {
                cell,
                name,
                script_id,
                kind,
                script_name: script_name.clone(),
                paths: IndexMap::new(),
                timer: false,
            };
            if let Some(timed) = timer_candidate(&base, &programs, &instructions) {
                candidates.push(timed);
                continue;
            }
            let moves_player = instructions
                .iter()
                .any(|item| item.mnemonic == "SetPuppet" && item.values.get(1) == Some(&-1001));
            if !moves_player {
                continue;
            }
            // Mirrors TS `scriptPaths(instructions, programs, new Set([instructions]))`: because
            // TS re-parses `instructions` into a fresh array distinct from `programs.get(...)`,
            // `seen` does not initially match any entry in `programs`.
            let mut seen = HashSet::new();
            let paths = script_paths(&instructions, &programs, &mut seen);
            if paths.is_empty() {
                skipped.push(JumpSkip {
                    cell: base.cell,
                    name: base.name,
                    script_id: Some(base.script_id),
                    reason: format!("脚本 {} 没有玩家的 Move", base.script_name),
                });
                continue;
            }
            let is_step = base.kind == JumpKind::Step;
            if is_step {
                for facing in JUMP_FACINGS {
                    if let Some(steps) = paths.get(&facing) {
                        add_trigger(
                            &mut all_triggers,
                            cell,
                            StepTrigger {
                                facing,
                                land: jump_landing(cell, steps),
                            },
                        );
                    }
                }
            }
            candidates.push(Candidate { paths, ..base });
        }
    }

    for candidate in &candidates {
        let raw = raw_jumps(candidate, &layers_ready);
        if raw.is_empty() {
            skipped.push(JumpSkip {
                cell: candidate.cell,
                name: candidate.name.clone(),
                script_id: Some(candidate.script_id),
                reason: format!("脚本 {} 四周没有可站的格子", candidate.script_name),
            });
            continue;
        }
        let mut found = false;
        for entry in raw {
            if !entry.exportable {
                found = true;
                continue;
            }
            let final_cell = chain_landing(entry.start, entry.land, &all_triggers);
            if !valid_landing(&entry, final_cell, &layers_ready) {
                continue;
            }
            let duplicate = jumps.iter().any(|jump| {
                jump.cell == entry.cell
                    && jump.kind == entry.kind
                    && jump.facing == entry.facing
                    && jump.land == final_cell
            });
            if duplicate {
                found = true;
                continue;
            }
            jumps.push(MapJump {
                cell: entry.cell,
                kind: entry.kind,
                facing: entry.facing,
                land: final_cell,
                script: entry.script,
            });
            found = true;
        }
        if !found {
            skipped.push(JumpSkip {
                cell: candidate.cell,
                name: candidate.name.clone(),
                script_id: Some(candidate.script_id),
                reason: format!("脚本 {} 的落点不可走或和起点同一块", candidate.script_name),
            });
        }
    }

    JumpParse { jumps, skipped }
}

#[cfg(test)]
mod tests {
    use indexmap::IndexMap;
    use serde_json::{Value, json};

    use super::{JUMP_DELTAS, JUMP_FACINGS, JumpParse, jump_delta, parse_jumps};
    use crate::export::types::{CellTuple, CollisionLayer, JumpFacing, JumpKind, NamedJsonFile};

    const ROWS: &[&str] = &[
        "11111111111111111",
        "00011111101111100",
        "00011111101111100",
        "11111111111111111",
    ];

    fn collision_layer(rows: &[&str]) -> CollisionLayer {
        CollisionLayer {
            name: String::new(),
            width: rows.first().map_or(0, |row| row.len() as i64),
            height: rows.len() as i64,
            rows: rows.iter().map(|row| (*row).to_owned()).collect(),
        }
    }

    fn tile_object(
        name: &str,
        cell: CellTuple,
        object_type: i64,
        extra: &[(&str, Value)],
    ) -> Value {
        let mut properties = vec![json!({ "name": "object_type", "value": object_type })];
        for (prop_name, value) in extra {
            properties.push(json!({ "name": prop_name, "value": value }));
        }
        json!({
            "gid": 1,
            "x": cell[0] * 16,
            "y": (cell[1] + 1) * 16,
            "width": 16,
            "height": 16,
            "name": name,
            "properties": properties,
        })
    }

    fn jump_script(
        name: &str,
        entry: usize,
        moves: &[(i64, i64)],
        branch: Option<&[i64]>,
    ) -> NamedJsonFile {
        let mut mnemonics: Vec<Value> = match branch {
            None => vec![
                json!({ "mnemonic": "Nop", "operands": {} }),
                json!({ "mnemonic": "SetPuppet", "operands": { "iValues": [0, -1001, entry] } }),
                json!({ "mnemonic": "Return", "operands": {} }),
            ],
            Some(branch_targets) => vec![
                json!({ "mnemonic": "Nop", "operands": {} }),
                json!({ "mnemonic": "BranchByPlayerDirection", "operands": { "iValues": branch_targets } }),
                json!({ "mnemonic": "SetPuppet", "operands": { "iValues": [0, -1001, entry] } }),
                json!({ "mnemonic": "Exit", "operands": {} }),
            ],
        };
        while mnemonics.len() < entry {
            mnemonics.push(json!({ "mnemonic": "Nop", "operands": {} }));
        }
        mnemonics.push(json!({ "mnemonic": "Nop", "operands": {} }));
        for &(direction, cells) in moves {
            mnemonics
                .push(json!({ "mnemonic": "Move", "operands": { "iValues": [direction, cells] } }));
        }
        mnemonics.push(json!({ "mnemonic": "Exit", "operands": {} }));
        NamedJsonFile {
            file: format!("{name}.json"),
            value: json!({ "Mnemonics": mnemonics }),
        }
    }

    fn raw_script(name: &str, instructions: &[(&str, &[i64], &[&str])]) -> NamedJsonFile {
        let mnemonics: Vec<Value> = instructions
            .iter()
            .map(|(mnemonic, i_values, s_values)| {
                json!({
                    "mnemonic": mnemonic,
                    "operands": { "iValues": i_values, "sValues": s_values },
                })
            })
            .collect();
        NamedJsonFile {
            file: format!("{name}.json"),
            value: json!({ "Mnemonics": mnemonics }),
        }
    }

    #[test]
    fn jump_deltas_match_cardinal_facing_order() {
        assert_eq!(
            JUMP_FACINGS,
            [
                JumpFacing::Up,
                JumpFacing::Right,
                JumpFacing::Down,
                JumpFacing::Left,
            ]
        );
        assert_eq!(
            JUMP_DELTAS,
            [
                (JumpFacing::Up, [0, -1]),
                (JumpFacing::Right, [1, 0]),
                (JumpFacing::Down, [0, 1]),
                (JumpFacing::Left, [-1, 0]),
            ]
        );
        for (facing, delta) in JUMP_DELTAS {
            assert_eq!(jump_delta(facing), delta);
        }
    }

    #[test]
    fn step_and_touch_jumps_retain_only_standable_cross_component_landings() {
        let entity = json!({
            "layers": [
                {
                    "objects": [
                        tile_object("测试踏步", [2, 1], 2, &[("script_id", json!(1))]),
                        tile_object("测试触发", [10, 1], 5, &[("script_id", json!(2))]),
                        tile_object("测试墙外", [10, 2], 5, &[("script_id", json!(3))]),
                    ]
                }
            ]
        });
        let scripts = vec![
            jump_script("sc_step_test", 3, &[(1, 7)], None),
            jump_script("sc_touch_test", 3, &[(1, 6)], None),
            jump_script("sc_wall_test", 3, &[(1, 20)], None),
        ];
        let script_names = IndexMap::from([
            (1, "sc_step_test".to_owned()),
            (2, "sc_touch_test".to_owned()),
            (3, "sc_wall_test".to_owned()),
        ]);
        let parsed = parse_jumps(
            &entity,
            &scripts,
            Some(&script_names),
            &[collision_layer(ROWS)],
        );
        let summary: Vec<(CellTuple, JumpKind, JumpFacing, CellTuple)> = parsed
            .jumps
            .iter()
            .map(|jump| (jump.cell, jump.kind, jump.facing, jump.land))
            .collect();
        assert_eq!(
            summary,
            vec![
                ([2, 1], JumpKind::Step, JumpFacing::Up, [9, 1]),
                ([2, 1], JumpKind::Step, JumpFacing::Right, [9, 1]),
                ([10, 1], JumpKind::Touch, JumpFacing::Right, [15, 1]),
            ]
        );
        assert_eq!(parsed.skipped.len(), 1);
        let reason = &parsed.skipped[0].reason;
        assert!(
            reason.contains("落点不可走") || reason.contains("同一块"),
            "unexpected skip reason: {reason}"
        );
    }

    #[test]
    fn direction_branches_expose_only_facings_with_a_usable_stand() {
        let entity = json!({
            "layers": [
                { "objects": [tile_object("测试方向", [2, 1], 2, &[("script_id", json!(1))])] }
            ]
        });
        let scripts = vec![jump_script(
            "sc_direction_test",
            6,
            &[(1, 7)],
            Some(&[0, 5, 0, 0]),
        )];
        let script_names = IndexMap::from([(1, "sc_direction_test".to_owned())]);
        let parsed = parse_jumps(
            &entity,
            &scripts,
            Some(&script_names),
            &[collision_layer(ROWS)],
        );
        let summary: Vec<(JumpFacing, CellTuple)> = parsed
            .jumps
            .iter()
            .map(|jump| (jump.facing, jump.land))
            .collect();
        assert_eq!(summary, vec![(JumpFacing::Right, [9, 1])]);
    }

    #[test]
    fn landing_on_another_step_stone_follows_the_chain_and_exports_its_trigger_edge() {
        let rows = ["1111111111111111", "0011111011100000", "1111111111111111"];
        let entity = json!({
            "layers": [
                {
                    "objects": [
                        tile_object("测试连锁入口", [2, 1], 5, &[("script_id", json!(1))]),
                        tile_object("测试连锁踏步", [7, 1], 2, &[("script_id", json!(2))]),
                    ]
                }
            ]
        });
        let scripts = vec![
            jump_script("sc_chain_touch", 3, &[(1, 6)], None),
            jump_script("sc_chain_step", 3, &[(1, 6)], None),
        ];
        let script_names = IndexMap::from([
            (1, "sc_chain_touch".to_owned()),
            (2, "sc_chain_step".to_owned()),
        ]);
        let parsed = parse_jumps(
            &entity,
            &scripts,
            Some(&script_names),
            &[collision_layer(&rows)],
        );
        let summary: Vec<(CellTuple, JumpKind, CellTuple)> = parsed
            .jumps
            .iter()
            .map(|jump| (jump.cell, jump.kind, jump.land))
            .collect();
        assert_eq!(
            summary,
            vec![
                ([2, 1], JumpKind::Touch, [13, 1]),
                ([7, 1], JumpKind::Step, [13, 1]),
            ]
        );
    }

    #[test]
    fn change_script_appends_every_later_player_move_exactly_once() {
        let entity = json!({
            "layers": [
                { "objects": [tile_object("测试脚本链", [1, 1], 5, &[("script_id", json!(1))])] }
            ]
        });
        let scripts = vec![
            raw_script(
                "sc_chain_a",
                &[
                    ("SetPuppet", &[0, -1001, 3], &[]),
                    ("ChangeScript", &[], &["sc_chain_b"]),
                    ("Return", &[], &[]),
                    ("Move", &[1, 2], &[]),
                    ("Exit", &[], &[]),
                ],
            ),
            raw_script(
                "sc_chain_b",
                &[
                    ("SetPuppet", &[0, -1001, 2], &[]),
                    ("ChangeScript", &[], &["sc_chain_c"]),
                    ("Move", &[1, 3], &[]),
                    ("Exit", &[], &[]),
                ],
            ),
            raw_script(
                "sc_chain_c",
                &[
                    ("SetPuppet", &[0, -1001, 1], &[]),
                    ("Move", &[1, 3], &[]),
                    ("Exit", &[], &[]),
                ],
            ),
        ];
        let script_names = IndexMap::from([(1, "sc_chain_a".to_owned())]);
        let rows = ["111111111111111", "011111100011000", "111111111111111"];
        let parsed = parse_jumps(
            &entity,
            &scripts,
            Some(&script_names),
            &[collision_layer(&rows)],
        );
        let landings: Vec<CellTuple> = parsed.jumps.iter().map(|jump| jump.land).collect();
        assert_eq!(landings, vec![[8, 1]]);
    }

    #[test]
    fn timer_relocation_follows_the_relocated_script() {
        let entity = json!({
            "layers": [
                { "objects": [tile_object("测试计时踏步", [2, 1], 2, &[("script_id", json!(1))])] }
            ]
        });
        let scripts = vec![
            raw_script(
                "sc_timer_test",
                &[("SetTimer", &[], &["sc_relocation"]), ("Exit", &[], &[])],
            ),
            raw_script(
                "sc_relocation",
                &[
                    ("ChangeScript", &[], &["sc_timer_jump"]),
                    ("Exit", &[], &[]),
                ],
            ),
            raw_script(
                "sc_timer_jump",
                &[
                    ("SetPuppet", &[0, -1001, 1], &[]),
                    ("Move", &[1, 7], &[]),
                    ("Exit", &[], &[]),
                ],
            ),
        ];
        let script_names = IndexMap::from([(1, "sc_timer_test".to_owned())]);
        let parsed = parse_jumps(
            &entity,
            &scripts,
            Some(&script_names),
            &[collision_layer(ROWS)],
        );
        let summary: Vec<(CellTuple, CellTuple)> = parsed
            .jumps
            .iter()
            .map(|jump| (jump.cell, jump.land))
            .collect();
        assert_eq!(summary, vec![([2, 1], [9, 1])]);
    }

    #[test]
    fn a_step_with_no_stand_remains_available_when_another_jump_lands_on_it() {
        let rows = ["1111111111111111", "0011111011100000", "1111111111111111"];
        let entity = json!({
            "layers": [
                { "objects": [tile_object("测试无站位", [7, 1], 2, &[("script_id", json!(2))])] }
            ]
        });
        let scripts = vec![jump_script("sc_no_stand", 3, &[(1, 6)], None)];
        let script_names = IndexMap::from([(2, "sc_no_stand".to_owned())]);
        let parsed = parse_jumps(
            &entity,
            &scripts,
            Some(&script_names),
            &[collision_layer(&rows)],
        );
        let summary: Vec<(CellTuple, CellTuple)> = parsed
            .jumps
            .iter()
            .map(|jump| (jump.cell, jump.land))
            .collect();
        assert_eq!(summary, vec![([7, 1], [13, 1])]);
    }

    #[test]
    fn missing_scripts_unreadable_scripts_and_unstandable_touches_record_chinese_reasons() {
        let entity = json!({
            "layers": [
                {
                    "objects": [
                        tile_object("缺映射", [1, 1], 5, &[("script_id", json!(10))]),
                        tile_object("缺文件", [1, 1], 5, &[("script_id", json!(11))]),
                        tile_object("坏脚本", [1, 1], 5, &[("script_id", json!(12))]),
                        tile_object("无移动", [1, 1], 5, &[("script_id", json!(13))]),
                        tile_object("墙里触发", [5, 1], 5, &[("script_id", json!(14))]),
                    ]
                }
            ]
        });
        let scripts = vec![
            NamedJsonFile {
                file: "sc_bad.json".to_owned(),
                value: json!({ "Mnemonics": [] }),
            },
            raw_script(
                "sc_no_move",
                &[
                    ("SetPuppet", &[0, -1001, 2], &[]),
                    ("Exit", &[], &[]),
                    ("Nop", &[], &[]),
                    ("Exit", &[], &[]),
                ],
            ),
            jump_script("sc_walled", 3, &[(1, 4)], None),
        ];
        let script_names = IndexMap::from([
            (11, "sc_missing".to_owned()),
            (12, "sc_bad".to_owned()),
            (13, "sc_no_move".to_owned()),
            (14, "sc_walled".to_owned()),
        ]);
        let parsed = parse_jumps(
            &entity,
            &scripts,
            Some(&script_names),
            &[collision_layer(ROWS)],
        );
        assert!(parsed.jumps.is_empty());
        let reasons: Vec<&str> = parsed
            .skipped
            .iter()
            .map(|skip| skip.reason.as_str())
            .collect();
        assert_eq!(
            reasons,
            vec![
                "script.csv 里没有脚本 10",
                "没有脚本文件 sc_missing",
                "脚本 sc_bad 读不懂",
                "脚本 sc_no_move 没有玩家的 Move",
                "脚本 sc_walled 四周没有可站的格子",
            ]
        );

        let serialized = serde_json::to_value(&parsed).expect("serialize JumpParse");
        let reparsed: JumpParse = serde_json::from_value(serialized).expect("deserialize");
        assert_eq!(reparsed, parsed);
    }
}
