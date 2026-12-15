//! Doors opened by an NPC script (task 107, live FF5 map 31 Beginner's Hall counter).
//!
//! Corresponds to `src/data/script/npc-doors.ts`. Exported `map.doors` already pairs each hidden
//! solid (`object_type 5`) with the script that hides it, leaving `switch: null` when the script
//! belongs to an NPC rather than an event trigger. This module matches each `switch === null`
//! door link to the unique same-map NPC with that `scriptId`, then walks the script CFG from its
//! main entry to determine whether hiding the door happens without a choice (`choiceIndex: null`)
//! or on one unique `MessageSelection` branch after a single `Select`. Ambiguous or unanalyzable
//! scripts are excluded rather than guessed.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io;
use std::path::Path;

use indexmap::IndexMap;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;

use crate::export::csv::is_js_whitespace;
use crate::export::types::deserialize_optional_nullable;
use crate::export::{CellTuple, GameMapFile, MapDoorSwitch, Npc};

use super::bindings::{ScriptResolution, resolve_map_script};
use super::cfg::{
    Condition, ControlFlowEdge, ControlFlowEdgeKind, PathCondition, PathNode, StateKind,
    ValueOperand, all_conditions, always, build_control_flow,
};
use super::files::{ScriptFile, ScriptFileIndex, ScriptSource, locale_compare};
use super::ir::{Script, ScriptParseError, integer_operand, main_entry_point, string_operand};
use super::puppets::{PuppetMove, parse_puppet_program};

const MAX_TRAVERSAL_STATES: usize = 4096;

/// One `SetFlag` write observed along an NPC door-opening path.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DoorOpenerFlag {
    pub flag: String,
    pub index: i64,
}

/// Target door reference inside [`NpcDoorOpener`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DoorOpenerDoor {
    pub entity_id: i64,
    pub cell: CellTuple,
    pub name: String,
}

/// NPC reference inside [`NpcDoorOpener`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DoorOpenerNpc {
    pub entity_id: i64,
    pub cell: CellTuple,
    pub name: String,
    pub file: String,
    /// `accept_action_direction` from the map export, when present.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_optional_nullable"
    )]
    pub accept_action_direction: Option<Option<i64>>,
}

/// One NPC-scripted door opener linking a `switch === null` door to its unique same-map NPC.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NpcDoorOpener {
    pub map_id: i64,
    pub door: DoorOpenerDoor,
    pub npc: DoorOpenerNpc,
    pub script_id: i64,
    pub script_name: String,
    /// Zero-based `MessageSelection` index that hides the door; `None` (`null`) means talking
    /// opens it.
    pub choice_index: Option<i64>,
    /// Expected option count from the script's `Select` instruction; `None` (`null`) when
    /// `choice_index` is `None`.
    pub choice_count: Option<i64>,
    /// Flags set via `SetFlag` along the door-opening path.
    pub sets_flags: Vec<DoorOpenerFlag>,
}

/// Choice and flag-write summary extracted from one NPC door-opening script.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NpcDoorScriptAnalysis {
    pub choice_index: Option<i64>,
    pub choice_count: Option<i64>,
    pub sets_flags: Vec<DoorOpenerFlag>,
}

/// Errors returned while loading on-demand map scripts for NPC door openers.
///
/// Chinese error messages match `src/data/script/npc-doors.ts` verbatim.
#[derive(Debug, Error)]
pub enum NpcDoorError {
    #[error("读取门脚本文件 {path} 失败：{source}")]
    ReadFile {
        path: String,
        #[source]
        source: io::Error,
    },
    #[error("解析门脚本文件 {path} 失败：{source}")]
    ParseJson {
        path: String,
        #[source]
        source: serde_json::Error,
    },
    #[error("读取地图脚本目录 {directory} 失败：{source}")]
    ReadDirectory {
        directory: String,
        #[source]
        source: io::Error,
    },
    #[error("读取地图脚本目录 {directory} 失败：{source}")]
    ReadDirectoryScript {
        directory: String,
        #[source]
        source: Box<NpcDoorError>,
    },
    #[error(transparent)]
    ParseScript(#[from] ScriptParseError),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
struct SelectSite {
    instruction_index: usize,
    option_count: i64,
}

struct HideSite {
    selects: Vec<SelectSite>,
    selection_path: PathCondition,
}

struct FlagSite {
    flag: String,
    index: i64,
    selects: Vec<SelectSite>,
    selection_path: PathCondition,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SelectionTruth {
    True,
    False,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PuppetDoorVerdict {
    Hides,
    Other,
    Invalid,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct ActiveKey {
    index: usize,
    returns: Vec<usize>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct MemoKey {
    index: usize,
    returns: Vec<usize>,
    selects: Vec<SelectSite>,
    selection_path: PathCondition,
    hid_before: bool,
}

enum SelectionAtom<'a> {
    NonSelection,
    Invalid,
    Valid {
        left_is_sel: bool,
        other_value: i64,
        operator: &'a str,
    },
}

struct ExploreContext<'a> {
    script: &'a Script,
    door_entity_id: i64,
    edges: HashMap<usize, Vec<&'a ControlFlowEdge>>,
    flow_issue_sites: HashSet<usize>,
    hide_sites: Vec<HideSite>,
    flag_sites: Vec<FlagSite>,
    memo: HashMap<MemoKey, bool>,
    active: HashSet<ActiveKey>,
    visited_states: usize,
    unanalyzable: bool,
}

/// Option count for a `Select` instruction: 0 or omitted is the engine's 2-option yes/no prompt.
fn select_option_count(mode: Option<i64>) -> Option<i64> {
    match mode {
        None | Some(0) => Some(2),
        Some(value) if value >= 2 => Some(value),
        Some(_) => None,
    }
}

fn group_edges(edges: &[ControlFlowEdge]) -> HashMap<usize, Vec<&ControlFlowEdge>> {
    let mut groups: HashMap<usize, Vec<&ControlFlowEdge>> = HashMap::new();
    for edge in edges {
        groups.entry(edge.from).or_default().push(edge);
    }
    groups
}

fn contains_unknown_condition(path: &PathCondition) -> bool {
    match path.node() {
        PathNode::Always => false,
        PathNode::Unknown { .. } => true,
        PathNode::Atom { condition } => matches!(condition, Condition::Unknown { .. }),
        PathNode::Not { value } => contains_unknown_condition(value),
        PathNode::All { values } | PathNode::Any { values } => {
            values.iter().any(contains_unknown_condition)
        }
    }
}

fn references_selection_operand(operand: &ValueOperand) -> bool {
    matches!(
        operand,
        ValueOperand::State {
            state_kind: StateKind::Selection,
            ..
        }
    )
}

fn references_selection(path: &PathCondition) -> bool {
    match path.node() {
        PathNode::Always | PathNode::Unknown { .. } => false,
        PathNode::Atom { condition } => matches!(
            condition,
            Condition::Comparison { left, right, .. }
                if references_selection_operand(left) || references_selection_operand(right)
        ),
        PathNode::Not { value } => references_selection(value),
        PathNode::All { values } | PathNode::Any { values } => {
            values.iter().any(references_selection)
        }
    }
}

fn project_selection_edge(condition: Option<&PathCondition>) -> Option<PathCondition> {
    let condition = condition?;
    if matches!(condition.node(), PathNode::Always) {
        return None;
    }
    if contains_unknown_condition(condition) {
        return Some(PathCondition::unknown("分支条件无法完整解析"));
    }
    references_selection(condition).then(|| condition.clone())
}

fn compare_values(left: i64, operator: &str, right: i64) -> Option<bool> {
    match operator {
        "＝" | "=" => Some(left == right),
        "≠" | "!=" => Some(left != right),
        "＜" | "<" => Some(left < right),
        "＞" | ">" => Some(left > right),
        "≤" | "<=" => Some(left <= right),
        "≥" | ">=" => Some(left >= right),
        _ => None,
    }
}

fn classify_selection_atom(condition: &Condition, option_count: i64) -> SelectionAtom<'_> {
    let Condition::Comparison {
        left,
        operator,
        right,
    } = condition
    else {
        return SelectionAtom::NonSelection;
    };
    let left_is_sel = references_selection_operand(left);
    let right_is_sel = references_selection_operand(right);
    if !left_is_sel && !right_is_sel {
        return SelectionAtom::NonSelection;
    }
    if left_is_sel && right_is_sel {
        return SelectionAtom::Invalid;
    }
    let other = if left_is_sel { right } else { left };
    let ValueOperand::Immediate { value } = *other else {
        return SelectionAtom::Invalid;
    };
    if value < 0 || value >= option_count {
        return SelectionAtom::Invalid;
    }
    if compare_values(0, operator, value).is_none() {
        return SelectionAtom::Invalid;
    }
    SelectionAtom::Valid {
        left_is_sel,
        other_value: value,
        operator: operator.as_str(),
    }
}

fn selection_path_valid(path: &PathCondition, option_count: i64) -> bool {
    match path.node() {
        PathNode::Always => true,
        PathNode::Unknown { .. } => false,
        PathNode::Atom { condition } => !matches!(
            classify_selection_atom(condition, option_count),
            SelectionAtom::Invalid
        ),
        PathNode::Not { value } => selection_path_valid(value, option_count),
        PathNode::All { values } | PathNode::Any { values } => values
            .iter()
            .all(|entry| selection_path_valid(entry, option_count)),
    }
}

fn evaluate_selection_path(
    path: &PathCondition,
    selection: i64,
    option_count: i64,
) -> SelectionTruth {
    match path.node() {
        PathNode::Always => SelectionTruth::True,
        PathNode::Unknown { .. } => SelectionTruth::Unknown,
        PathNode::Atom { condition } => match classify_selection_atom(condition, option_count) {
            SelectionAtom::NonSelection | SelectionAtom::Invalid => SelectionTruth::Unknown,
            SelectionAtom::Valid {
                left_is_sel,
                other_value,
                operator,
            } => {
                let (left, right) = if left_is_sel {
                    (selection, other_value)
                } else {
                    (other_value, selection)
                };
                match compare_values(left, operator, right) {
                    Some(true) => SelectionTruth::True,
                    Some(false) => SelectionTruth::False,
                    None => SelectionTruth::Unknown,
                }
            }
        },
        PathNode::Not { value } => match evaluate_selection_path(value, selection, option_count) {
            SelectionTruth::True => SelectionTruth::False,
            SelectionTruth::False => SelectionTruth::True,
            SelectionTruth::Unknown => SelectionTruth::Unknown,
        },
        PathNode::All { values } => {
            let mut unknown = false;
            for entry in values {
                match evaluate_selection_path(entry, selection, option_count) {
                    SelectionTruth::False => return SelectionTruth::False,
                    SelectionTruth::Unknown => unknown = true,
                    SelectionTruth::True => {}
                }
            }
            if unknown {
                SelectionTruth::Unknown
            } else {
                SelectionTruth::True
            }
        }
        PathNode::Any { values } => {
            let mut unknown = false;
            for entry in values {
                match evaluate_selection_path(entry, selection, option_count) {
                    SelectionTruth::True => return SelectionTruth::True,
                    SelectionTruth::Unknown => unknown = true,
                    SelectionTruth::False => {}
                }
            }
            if unknown {
                SelectionTruth::Unknown
            } else {
                SelectionTruth::False
            }
        }
    }
}

fn puppet_hides_door(
    script: &Script,
    entity_id: Option<i64>,
    entry_point: Option<i64>,
    door_entity_id: i64,
) -> PuppetDoorVerdict {
    if entity_id != Some(door_entity_id) {
        return PuppetDoorVerdict::Other;
    }
    let Some(entry_point) = entry_point else {
        return PuppetDoorVerdict::Invalid;
    };
    let program = parse_puppet_program(script, entry_point);
    if program.issue.is_some() {
        return PuppetDoorVerdict::Invalid;
    }
    let last_visible = program.moves.iter().rev().find_map(|puppet_move| {
        if let PuppetMove::Visibility { visible, .. } = puppet_move {
            Some(*visible)
        } else {
            None
        }
    });
    if last_visible == Some(false) {
        PuppetDoorVerdict::Hides
    } else {
        PuppetDoorVerdict::Other
    }
}

fn unique_flags(flags: impl IntoIterator<Item = DoorOpenerFlag>) -> Vec<DoorOpenerFlag> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for item in flags {
        let key = format!("{}[{}]", item.flag, item.index);
        if seen.insert(key) {
            out.push(item);
        }
    }
    out
}

impl ExploreContext<'_> {
    fn explore(
        &mut self,
        index: usize,
        returns: &[usize],
        selects: &[SelectSite],
        selection_path: &PathCondition,
        hid_before: bool,
    ) -> bool {
        if self.unanalyzable {
            return false;
        }
        self.visited_states += 1;
        if self.visited_states > MAX_TRAVERSAL_STATES {
            self.unanalyzable = true;
            return false;
        }
        let active_key = ActiveKey {
            index,
            returns: returns.to_vec(),
        };
        if self.active.contains(&active_key) {
            self.unanalyzable = true;
            return false;
        }
        let memo_key = MemoKey {
            index,
            returns: returns.to_vec(),
            selects: selects.to_vec(),
            selection_path: selection_path.clone(),
            hid_before,
        };
        if let Some(&cached) = self.memo.get(&memo_key) {
            return cached;
        }

        let Some(instruction) = self.script.instructions.get(index) else {
            self.unanalyzable = true;
            return false;
        };
        if self.flow_issue_sites.contains(&index) {
            self.unanalyzable = true;
            return false;
        }

        let next_selects: Vec<SelectSite> = if instruction.mnemonic == "Select" {
            let Some(option_count) = select_option_count(integer_operand(instruction, 0)) else {
                self.unanalyzable = true;
                return false;
            };
            let mut updated = selects.to_vec();
            updated.push(SelectSite {
                instruction_index: index,
                option_count,
            });
            updated
        } else {
            selects.to_vec()
        };

        let mut hid_now = false;
        if instruction.mnemonic == "SetPuppet" {
            match puppet_hides_door(
                self.script,
                integer_operand(instruction, 1),
                integer_operand(instruction, 2),
                self.door_entity_id,
            ) {
                PuppetDoorVerdict::Invalid => {
                    self.unanalyzable = true;
                    return false;
                }
                PuppetDoorVerdict::Hides => {
                    hid_now = true;
                    self.hide_sites.push(HideSite {
                        selects: next_selects.clone(),
                        selection_path: selection_path.clone(),
                    });
                }
                PuppetDoorVerdict::Other => {}
            }
        }

        self.active.insert(active_key.clone());
        let mut hid_after = false;
        let outgoing = self.edges.get(&index).cloned().unwrap_or_default();
        for edge in outgoing {
            if edge.kind == ControlFlowEdgeKind::Unknown {
                self.unanalyzable = true;
                break;
            }
            if edge.kind == ControlFlowEdgeKind::Return {
                if let Some((&return_index, rest)) = returns.split_last()
                    && self.explore(
                        return_index,
                        rest,
                        &next_selects,
                        selection_path,
                        hid_before || hid_now,
                    )
                {
                    hid_after = true;
                }
                continue;
            }
            let Some(to) = edge.to else {
                continue;
            };
            if !matches!(
                edge.kind,
                ControlFlowEdgeKind::Next
                    | ControlFlowEdgeKind::Jump
                    | ControlFlowEdgeKind::Branch
                    | ControlFlowEdgeKind::Call
            ) {
                continue;
            }
            let next_path = match project_selection_edge(edge.condition.as_ref()) {
                None => selection_path.clone(),
                Some(projected) => all_conditions([selection_path.clone(), projected]),
            };
            let mut next_returns = returns.to_vec();
            if edge.kind == ControlFlowEdgeKind::Call
                && let Some(return_to) = edge.return_to
            {
                next_returns.push(return_to);
            }
            if self.explore(
                to,
                &next_returns,
                &next_selects,
                &next_path,
                hid_before || hid_now,
            ) {
                hid_after = true;
            }
        }
        self.active.remove(&active_key);

        let reaches_hide = hid_now || hid_after;
        let on_opening_path = hid_before || reaches_hide;
        if !self.unanalyzable
            && on_opening_path
            && instruction.mnemonic == "SetFlag"
            && let (Some(flag), Some(flag_index)) = (
                string_operand(instruction, 0),
                integer_operand(instruction, 0),
            )
            && flag.to_ascii_lowercase().contains("flag")
        {
            self.flag_sites.push(FlagSite {
                flag: flag.to_owned(),
                index: flag_index,
                selects: next_selects,
                selection_path: selection_path.clone(),
            });
        }

        self.memo.insert(memo_key, reaches_hide);
        reaches_hide
    }
}

/// Analyzes one NPC script to see how it hides `door_entity_id`.
///
/// Returns `None` when the script does not hide the door, hides it on multiple choice branches,
/// or cannot be analyzed safely.
pub fn analyze_npc_door_script(
    script: &Script,
    door_entity_id: i64,
) -> Option<NpcDoorScriptAnalysis> {
    let flow = build_control_flow(script);
    let edges = group_edges(&flow.edges);
    let flow_issue_sites: HashSet<usize> = flow
        .issues
        .iter()
        .map(|issue| issue.instruction_index)
        .collect();

    let mut context = ExploreContext {
        script,
        door_entity_id,
        edges,
        flow_issue_sites,
        hide_sites: Vec::new(),
        flag_sites: Vec::new(),
        memo: HashMap::new(),
        active: HashSet::new(),
        visited_states: 0,
        unanalyzable: false,
    };

    context.explore(main_entry_point(script), &[], &[], &always(), false);
    if context.unanalyzable || context.hide_sites.is_empty() {
        return None;
    }

    // Every hiding site must agree on whether it passed through no Select or the exact same Select.
    if context
        .hide_sites
        .iter()
        .all(|site| site.selects.is_empty())
    {
        if context.hide_sites.iter().any(|site| {
            contains_unknown_condition(&site.selection_path)
                || references_selection(&site.selection_path)
        }) {
            return None;
        }
        let flags = unique_flags(
            context
                .flag_sites
                .iter()
                .filter(|site| site.selects.is_empty())
                .map(|site| DoorOpenerFlag {
                    flag: site.flag.clone(),
                    index: site.index,
                }),
        );
        return Some(NpcDoorScriptAnalysis {
            choice_index: None,
            choice_count: None,
            sets_flags: flags,
        });
    }

    if !context
        .hide_sites
        .iter()
        .all(|site| site.selects.len() == 1)
    {
        return None;
    }
    let select = context.hide_sites.first()?.selects.first().copied()?;
    if context.hide_sites.iter().any(|site| {
        site.selects.first().map(|s| s.instruction_index) != Some(select.instruction_index)
    }) {
        return None;
    }

    for site in &context.hide_sites {
        if !selection_path_valid(&site.selection_path, select.option_count) {
            return None;
        }
    }

    let mut matching_choices = Vec::new();
    for option in 0..select.option_count {
        let allowed = context.hide_sites.iter().any(|site| {
            evaluate_selection_path(&site.selection_path, option, select.option_count)
                != SelectionTruth::False
        });
        if allowed {
            matching_choices.push(option);
        }
    }
    if matching_choices.len() != 1 {
        return None;
    }
    let choice_index = *matching_choices.first()?;

    let flags = unique_flags(
        context
            .flag_sites
            .iter()
            .filter(|site| {
                site.selects.len() == 1
                    && site.selects.first().map(|s| s.instruction_index)
                        == Some(select.instruction_index)
                    && selection_path_valid(&site.selection_path, select.option_count)
                    && evaluate_selection_path(
                        &site.selection_path,
                        choice_index,
                        select.option_count,
                    ) != SelectionTruth::False
            })
            .map(|site| DoorOpenerFlag {
                flag: site.flag.clone(),
                index: site.index,
            }),
    );

    Some(NpcDoorScriptAnalysis {
        choice_index: Some(choice_index),
        choice_count: Some(select.option_count),
        sets_flags: flags,
    })
}

struct CandidateDoorLink<'a> {
    map: &'a GameMapFile,
    link: &'a MapDoorSwitch,
    door_entity_id: i64,
    npc: &'a Npc,
    npc_entity_id: i64,
}

fn candidate_door_links<'a>(
    maps: impl IntoIterator<Item = &'a GameMapFile>,
) -> Vec<CandidateDoorLink<'a>> {
    let mut found = Vec::new();
    for map in maps {
        for link in map.doors.as_deref().unwrap_or(&[]) {
            if link.switch.is_some() {
                continue;
            }
            if link.script_id <= 0 {
                continue;
            }
            let Some(door_entity_id) = link.door.entity_id else {
                continue;
            };
            let npcs: Vec<&Npc> = map
                .npcs
                .iter()
                .filter(|npc| npc.script_id == Some(link.script_id))
                .collect();
            if npcs.len() != 1 {
                continue;
            }
            let npc = npcs[0];
            let Some(npc_entity_id) = npc.entity_id else {
                continue;
            };
            found.push(CandidateDoorLink {
                map,
                link,
                door_entity_id,
                npc,
                npc_entity_id,
            });
        }
    }
    found
}

fn npc_door_openers_for_iter<'a>(
    maps: impl IntoIterator<Item = &'a GameMapFile>,
    scripts: &ScriptFileIndex,
) -> Result<Vec<NpcDoorOpener>, ScriptParseError> {
    let candidates = candidate_door_links(maps);
    if candidates.is_empty() {
        return Ok(Vec::new());
    }
    let mut openers = Vec::new();
    let mut seen: HashSet<(i64, i64, i64, i64)> = HashSet::new();
    for candidate in candidates {
        let resolved =
            match resolve_map_script(scripts, candidate.map, &candidate.link.script_name)? {
                ScriptResolution::Resolved(resolved) => resolved,
                ScriptResolution::Issue(_) => continue,
            };
        let Some(analysis) = analyze_npc_door_script(&resolved.script, candidate.door_entity_id)
        else {
            continue;
        };
        let key = (
            candidate.map.id,
            candidate.door_entity_id,
            candidate.npc_entity_id,
            candidate.link.script_id,
        );
        if !seen.insert(key) {
            continue;
        }
        openers.push(NpcDoorOpener {
            map_id: candidate.map.id,
            door: DoorOpenerDoor {
                entity_id: candidate.door_entity_id,
                cell: candidate.link.door.cell,
                name: candidate.link.door.name.clone(),
            },
            npc: DoorOpenerNpc {
                entity_id: candidate.npc_entity_id,
                cell: candidate.npc.cell,
                name: candidate.npc.name.clone(),
                file: candidate.npc.file.clone(),
                accept_action_direction: candidate.npc.accept_action_direction,
            },
            script_id: candidate.link.script_id,
            script_name: candidate.link.script_name.clone(),
            choice_index: analysis.choice_index,
            choice_count: analysis.choice_count,
            sets_flags: analysis.sets_flags,
        });
    }
    Ok(openers)
}

/// Finds every `switch === null` door link opened by a unique same-map NPC script, along with
/// the choice option index (or `None` when dialog alone opens it) and the flags set on that branch.
pub fn npc_door_openers(
    maps: &[GameMapFile],
    scripts: &ScriptFileIndex,
) -> Result<Vec<NpcDoorOpener>, ScriptParseError> {
    npc_door_openers_for_iter(maps.iter(), scripts)
}

fn decode_base64(value: &str) -> Option<String> {
    let mut compact = Vec::with_capacity(value.len());
    for ch in value.chars() {
        if is_js_whitespace(ch) {
            continue;
        }
        if !ch.is_ascii() {
            return None;
        }
        compact.push(ch as u8);
    }
    let (chunks, remainder) = compact.as_chunks::<4>();
    if !remainder.is_empty() {
        return None;
    }

    let mut output = Vec::with_capacity(chunks.len() * 3);
    let chunk_count = chunks.len();
    for (chunk_index, chunk) in chunks.iter().enumerate() {
        let is_last = chunk_index + 1 == chunk_count;
        let a = base64_sextet(chunk[0])?;
        let b = base64_sextet(chunk[1])?;
        if is_last && chunk[2] == b'=' && chunk[3] == b'=' {
            output.push((a << 2) | (b >> 4));
        } else if is_last && chunk[3] == b'=' {
            let c = base64_sextet(chunk[2])?;
            output.push((a << 2) | (b >> 4));
            output.push((b << 4) | (c >> 2));
        } else {
            let c = base64_sextet(chunk[2])?;
            let d = base64_sextet(chunk[3])?;
            output.push((a << 2) | (b >> 4));
            output.push((b << 4) | (c >> 2));
            output.push((c << 6) | d);
        }
    }

    Some(String::from_utf8_lossy(&output).into_owned())
}

fn base64_sextet(byte: u8) -> Option<u8> {
    match byte {
        b'A'..=b'Z' => Some(byte - b'A'),
        b'a'..=b'z' => Some(byte - b'a' + 26),
        b'0'..=b'9' => Some(byte - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    }
}

fn script_name_of(value: &Value, fallback: &str) -> String {
    value
        .as_object()
        .and_then(|record| record.get("Name"))
        .and_then(Value::as_str)
        .filter(|name| !name.is_empty())
        .unwrap_or(fallback)
        .to_owned()
}

fn read_optional_json(path: &Path) -> Result<Option<Value>, NpcDoorError> {
    let body = match fs::read_to_string(path) {
        Ok(body) => body,
        Err(source) if source.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(source) => {
            return Err(NpcDoorError::ReadFile {
                path: path.to_string_lossy().into_owned(),
                source,
            });
        }
    };
    let parsed: Value = serde_json::from_str(&body).map_err(|source| NpcDoorError::ParseJson {
        path: path.to_string_lossy().into_owned(),
        source,
    })?;
    Ok(Some(parsed))
}

fn unique_aliases(base: &str, name: &str) -> Vec<String> {
    if base == name {
        vec![base.to_owned()]
    } else {
        vec![base.to_owned(), name.to_owned()]
    }
}

fn read_map_script_files(
    files_root: &Path,
    map: &GameMapFile,
) -> Result<Vec<ScriptFile>, NpcDoorError> {
    let mut files = Vec::new();
    let map_dir = files_root
        .join("Res")
        .join("Map")
        .join(&map.package_name)
        .join(&map.name);
    let map_dir_text = map_dir.to_string_lossy().into_owned();
    match fs::read_dir(&map_dir) {
        Ok(entries) => {
            for entry_result in entries {
                let entry = entry_result.map_err(|source| NpcDoorError::ReadDirectory {
                    directory: map_dir_text.clone(),
                    source,
                })?;
                let file_type =
                    entry
                        .file_type()
                        .map_err(|source| NpcDoorError::ReadDirectory {
                            directory: map_dir_text.clone(),
                            source,
                        })?;
                if !file_type.is_file() {
                    continue;
                }
                let entry_name = entry.file_name().to_string_lossy().into_owned();
                if !entry_name.starts_with("sc_") || !entry_name.ends_with(".json") {
                    continue;
                }
                let value = match read_optional_json(&entry.path()) {
                    Ok(Some(Value::Null)) | Ok(None) => continue,
                    Ok(Some(value)) => value,
                    Err(error) => {
                        return Err(NpcDoorError::ReadDirectoryScript {
                            directory: map_dir_text,
                            source: Box::new(error),
                        });
                    }
                };
                let base = entry_name.strip_suffix(".json").unwrap_or(&entry_name);
                let name = script_name_of(&value, base);
                files.push(ScriptFile {
                    aliases: unique_aliases(base, &name),
                    name,
                    source: ScriptSource::Disk,
                    location: format!("Res/Map/{}/{}/{entry_name}", map.package_name, map.name),
                    value: value.into(),
                });
            }
        }
        Err(source) if source.kind() == io::ErrorKind::NotFound => {}
        Err(source) => {
            return Err(NpcDoorError::ReadDirectory {
                directory: map_dir_text,
                source,
            });
        }
    }

    let pkg_path = files_root
        .join("Res")
        .join("Map")
        .join(&map.package_name)
        .join("package.json");
    if let Some(Value::Object(pkg_record)) = read_optional_json(&pkg_path)?
        && let Some(Value::Array(map_entries)) = pkg_record.get("map")
    {
        for (map_index, map_entry) in map_entries.iter().enumerate() {
            let Some(map_obj) = map_entry.as_object() else {
                continue;
            };
            if map_obj.get("name").and_then(Value::as_str) != Some(map.name.as_str()) {
                continue;
            }
            let Some(Value::Array(scripts)) = map_obj.get("script") else {
                continue;
            };
            for (script_index, script) in scripts.iter().enumerate() {
                let Some(script_obj) = script.as_object() else {
                    continue;
                };
                let Some(inline) = script_obj
                    .get("inline")
                    .and_then(Value::as_str)
                    .filter(|text| !text.is_empty())
                else {
                    continue;
                };
                let Some(decoded) = decode_base64(inline) else {
                    continue;
                };
                let Ok(parsed) = serde_json::from_str::<Value>(&decoded) else {
                    continue;
                };
                let base = script_obj
                    .get("name")
                    .and_then(Value::as_str)
                    .filter(|text| !text.is_empty())
                    .map(str::to_owned)
                    .unwrap_or_else(|| format!("inline_{map_index}_{script_index}"));
                let name = script_name_of(&parsed, &base);
                files.push(ScriptFile {
                    aliases: unique_aliases(&base, &name),
                    name,
                    source: ScriptSource::Inline,
                    location: format!(
                        "Res/Map/{}/package.json:{}:{base}",
                        map.package_name, map.name
                    ),
                    value: parsed.into(),
                });
            }
        }
    }

    Ok(files)
}

fn index_script_files(mut files: Vec<ScriptFile>) -> ScriptFileIndex {
    files.sort_by(|left, right| locale_compare(&left.location, &right.location));
    let mut by_name: IndexMap<String, Vec<ScriptFile>> = IndexMap::new();
    for file in &files {
        for alias in &file.aliases {
            let key = alias.to_lowercase();
            let group = by_name.entry(key).or_default();
            if !group
                .iter()
                .any(|candidate| candidate.location == file.location)
            {
                group.push(file.clone());
            }
        }
    }
    ScriptFileIndex { files, by_name }
}

/// Loads only the map scripts needed to resolve NPC-opened doors during `load_game_data`, avoiding
/// parsing every script in the title when only a few maps have `switch === null` NPC door links.
pub fn load_npc_door_openers_for_maps(
    maps: &[GameMapFile],
    files_root: impl AsRef<Path>,
) -> Result<Vec<NpcDoorOpener>, NpcDoorError> {
    let candidates = candidate_door_links(maps.iter());
    if candidates.is_empty() {
        return Ok(Vec::new());
    }
    let mut candidate_maps: IndexMap<i64, &GameMapFile> = IndexMap::new();
    for candidate in candidates {
        candidate_maps
            .entry(candidate.map.id)
            .or_insert(candidate.map);
    }
    let files_root = files_root.as_ref();
    let mut all_files = Vec::new();
    for &map in candidate_maps.values() {
        all_files.extend(read_map_script_files(files_root, map)?);
    }
    let index = index_script_files(all_files);
    Ok(npc_door_openers_for_iter(
        candidate_maps.values().copied(),
        &index,
    )?)
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    use indexmap::IndexMap;
    use serde_json::{Value, json};

    use crate::export::{GameMapFile, parse_game_map_file};
    use crate::script::files::{ScriptFile, ScriptFileIndex, ScriptSource};
    use crate::script::ir::parse_script;

    use super::{
        DoorOpenerDoor, DoorOpenerFlag, DoorOpenerNpc, NpcDoorOpener, NpcDoorScriptAnalysis,
        analyze_npc_door_script, load_npc_door_openers_for_maps, npc_door_openers,
    };

    struct RawInstruction<'a> {
        mnemonic: &'a str,
        instruction_type: u8,
        label: &'a str,
        i_values: &'a [i64],
        r_values: &'a [f64],
        s_values: &'a [&'a str],
    }

    impl<'a> RawInstruction<'a> {
        const fn new(mnemonic: &'a str) -> Self {
            Self {
                mnemonic,
                instruction_type: 1,
                label: "",
                i_values: &[],
                r_values: &[],
                s_values: &[],
            }
        }
    }

    fn make_raw_script(
        name: &str,
        segments: &[(&str, usize, usize)],
        mnemonics: &[RawInstruction<'_>],
    ) -> Value {
        json!({
            "Name": name,
            "Segments": segments
                .iter()
                .map(|&(label, entry_point, count)| json!({
                    "Label": label,
                    "EntryPoint": entry_point,
                    "Count": count,
                }))
                .collect::<Vec<_>>(),
            "Mnemonics": mnemonics
                .iter()
                .map(|item| json!({
                    "label": item.label,
                    "mnemonic": item.mnemonic,
                    "type": item.instruction_type,
                    "comment": "",
                    "operands": {
                        "iValues": item.i_values,
                        "rValues": item.r_values,
                        "sValues": item.s_values,
                    },
                }))
                .collect::<Vec<_>>(),
        })
    }

    fn make_script_index(
        package_name: &str,
        map_name: &str,
        entries: Vec<(&str, Value)>,
    ) -> ScriptFileIndex {
        let files: Vec<ScriptFile> = entries
            .into_iter()
            .map(|(name, value)| ScriptFile {
                name: name.to_owned(),
                aliases: vec![name.to_owned()],
                source: ScriptSource::Disk,
                location: format!("Res/Map/{package_name}/{map_name}/{name}.json"),
                value: value.into(),
            })
            .collect();
        let mut by_name: IndexMap<String, Vec<ScriptFile>> = IndexMap::new();
        for file in &files {
            by_name
                .entry(file.name.to_lowercase())
                .or_default()
                .push(file.clone());
        }
        ScriptFileIndex { files, by_name }
    }

    fn make_test_map(overrides: Value) -> GameMapFile {
        let mut base = json!({
            "id": 500,
            "name": "Map_TestHall",
            "title": null,
            "packageName": "Map_TestPkg",
            "assetName": "test_hall",
            "titleKey": null,
            "areaId": null,
            "saveAvailable": null,
            "width": 10,
            "height": 10,
            "chests": [],
            "exits": [],
            "events": [],
            "jumps": [],
            "npcs": [],
            "doors": [],
            "solids": [],
            "hiddenItems": [],
            "hiddenItemSkipped": 0,
            "savePoints": [],
            "restorePoints": [],
            "moveAreas": [],
            "collision": [],
            "damage": [],
            "hiddenPassages": [],
            "toLayers": [],
            "unresolved": [],
        });
        if let (Some(base_obj), Some(override_obj)) = (base.as_object_mut(), overrides.as_object())
        {
            for (key, value) in override_obj {
                base_obj.insert(key.clone(), value.clone());
            }
        }
        parse_game_map_file(&base).expect("test map should parse")
    }

    /// Choice 0 calls a hide subroutine and sets a scenario flag; choice 1 leaves via ChangeMap.
    fn choice_zero_opens_script(name: &str, door_entity_id: i64) -> Value {
        let set_puppet = [0, door_entity_id, 15];
        make_raw_script(
            name,
            &[("Main", 0, 11), ("OpenDoor", 11, 6)],
            &[
                // 0: already-open guard
                RawInstruction {
                    i_values: &[7, 1, 9],
                    s_values: &["ScenarioFlag3", "＝", "imm"],
                    ..RawInstruction::new("Branch")
                },
                // 1: question + Select (mode 0 => 2 choices)
                RawInstruction {
                    s_values: &["TEST_ASK_01"],
                    ..RawInstruction::new("Msg")
                },
                RawInstruction {
                    i_values: &[0, 0],
                    ..RawInstruction::new("Select")
                },
                // 3: choice 1 jumps to ChangeMap at 7; fallthrough is choice 0
                RawInstruction {
                    i_values: &[0, 1, 7],
                    s_values: &["MessageSelection", "＝", "imm"],
                    ..RawInstruction::new("Branch")
                },
                // 4: choice 0 calls OpenDoor, sets ScenarioFlag3[7], exits
                RawInstruction {
                    i_values: &[11],
                    ..RawInstruction::new("Call")
                },
                RawInstruction {
                    i_values: &[7],
                    s_values: &["ScenarioFlag3"],
                    ..RawInstruction::new("SetFlag")
                },
                RawInstruction::new("Exit"),
                // 7: choice 1 changes map
                RawInstruction {
                    i_values: &[499, 1],
                    s_values: &["sc_test_out"],
                    ..RawInstruction::new("ChangeMap")
                },
                RawInstruction::new("Exit"),
                // 9: already-open message
                RawInstruction {
                    s_values: &["TEST_OPENED_01"],
                    ..RawInstruction::new("Msg")
                },
                RawInstruction::new("Exit"),
                // 11: OpenDoor subroutine -> SetPuppet doorEntityId -> Hide
                RawInstruction {
                    instruction_type: 2,
                    label: "OpenDoor",
                    ..RawInstruction::new("Nop")
                },
                RawInstruction {
                    instruction_type: 2,
                    i_values: &set_puppet,
                    ..RawInstruction::new("SetPuppet")
                },
                RawInstruction {
                    instruction_type: 2,
                    i_values: &[0],
                    ..RawInstruction::new("ExecPuppet")
                },
                RawInstruction {
                    instruction_type: 2,
                    ..RawInstruction::new("Return")
                },
                // 15: puppet hide program
                RawInstruction {
                    instruction_type: 2,
                    ..RawInstruction::new("Hide")
                },
                RawInstruction {
                    instruction_type: 2,
                    ..RawInstruction::new("Exit")
                },
            ],
        )
    }

    /// Hides the door directly on talk without any Select instruction.
    fn no_choice_opens_script(name: &str, door_entity_id: i64) -> Value {
        let set_puppet = [0, door_entity_id, 9];
        make_raw_script(
            name,
            &[("Main", 0, 5), ("OpenDoor", 5, 6)],
            &[
                RawInstruction {
                    s_values: &["TEST_GREET"],
                    ..RawInstruction::new("Msg")
                },
                RawInstruction {
                    i_values: &[5],
                    ..RawInstruction::new("Call")
                },
                RawInstruction {
                    i_values: &[9],
                    s_values: &["ScenarioFlag2"],
                    ..RawInstruction::new("SetFlag")
                },
                RawInstruction::new("Exit"),
                RawInstruction::new("Exit"),
                RawInstruction {
                    instruction_type: 2,
                    label: "OpenDoor",
                    ..RawInstruction::new("Nop")
                },
                RawInstruction {
                    instruction_type: 2,
                    i_values: &set_puppet,
                    ..RawInstruction::new("SetPuppet")
                },
                RawInstruction {
                    instruction_type: 2,
                    i_values: &[0],
                    ..RawInstruction::new("ExecPuppet")
                },
                RawInstruction {
                    instruction_type: 2,
                    ..RawInstruction::new("Return")
                },
                RawInstruction {
                    instruction_type: 2,
                    ..RawInstruction::new("Hide")
                },
                RawInstruction {
                    instruction_type: 2,
                    ..RawInstruction::new("Exit")
                },
            ],
        )
    }

    /// Both branches after Select call the hiding subroutine -> ambiguous, must be excluded.
    fn both_branches_hide_script(name: &str, door_entity_id: i64) -> Value {
        let set_puppet = [0, door_entity_id, 11];
        make_raw_script(
            name,
            &[("Main", 0, 7), ("OpenDoor", 7, 6)],
            &[
                RawInstruction {
                    i_values: &[0, 0],
                    ..RawInstruction::new("Select")
                },
                RawInstruction {
                    i_values: &[0, 1, 4],
                    s_values: &["MessageSelection", "＝", "imm"],
                    ..RawInstruction::new("Branch")
                },
                RawInstruction {
                    i_values: &[7],
                    ..RawInstruction::new("Call")
                },
                RawInstruction::new("Exit"),
                RawInstruction {
                    i_values: &[7],
                    ..RawInstruction::new("Call")
                },
                RawInstruction::new("Exit"),
                RawInstruction::new("Exit"),
                RawInstruction {
                    instruction_type: 2,
                    label: "OpenDoor",
                    ..RawInstruction::new("Nop")
                },
                RawInstruction {
                    instruction_type: 2,
                    i_values: &set_puppet,
                    ..RawInstruction::new("SetPuppet")
                },
                RawInstruction {
                    instruction_type: 2,
                    i_values: &[0],
                    ..RawInstruction::new("ExecPuppet")
                },
                RawInstruction {
                    instruction_type: 2,
                    ..RawInstruction::new("Return")
                },
                RawInstruction {
                    instruction_type: 2,
                    ..RawInstruction::new("Hide")
                },
                RawInstruction {
                    instruction_type: 2,
                    ..RawInstruction::new("Exit")
                },
            ],
        )
    }

    /// Three-option Select where only option 1 hides the door.
    fn three_choice_middle_opens_script(name: &str, door_entity_id: i64) -> Value {
        let set_puppet = [0, door_entity_id, 13];
        make_raw_script(
            name,
            &[("Main", 0, 9), ("OpenDoor", 9, 6)],
            &[
                RawInstruction {
                    i_values: &[3, 0],
                    ..RawInstruction::new("Select")
                },
                RawInstruction {
                    i_values: &[0, 0, 7],
                    s_values: &["MessageSelection", "＝", "imm"],
                    ..RawInstruction::new("Branch")
                },
                RawInstruction {
                    i_values: &[0, 1, 5],
                    s_values: &["MessageSelection", "＝", "imm"],
                    ..RawInstruction::new("Branch")
                },
                // option 2: do nothing
                RawInstruction::new("Exit"),
                RawInstruction::new("Exit"),
                // 5: option 1 opens door
                RawInstruction {
                    i_values: &[9],
                    ..RawInstruction::new("Call")
                },
                RawInstruction::new("Exit"),
                // 7: option 0 changes map
                RawInstruction {
                    i_values: &[499, 1],
                    ..RawInstruction::new("ChangeMap")
                },
                RawInstruction::new("Exit"),
                RawInstruction {
                    instruction_type: 2,
                    label: "OpenDoor",
                    ..RawInstruction::new("Nop")
                },
                RawInstruction {
                    instruction_type: 2,
                    i_values: &set_puppet,
                    ..RawInstruction::new("SetPuppet")
                },
                RawInstruction {
                    instruction_type: 2,
                    i_values: &[0],
                    ..RawInstruction::new("ExecPuppet")
                },
                RawInstruction {
                    instruction_type: 2,
                    ..RawInstruction::new("Return")
                },
                RawInstruction {
                    instruction_type: 2,
                    ..RawInstruction::new("Hide")
                },
                RawInstruction {
                    instruction_type: 2,
                    ..RawInstruction::new("Exit")
                },
            ],
        )
    }

    fn temp_dir(prefix: &str) -> PathBuf {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("{prefix}-{}-{id}", std::process::id()));
        fs::create_dir_all(&path).expect("temp directory should be created");
        path
    }

    #[test]
    fn select_choice_zero_calls_hide_subroutine_and_sets_flag() {
        let map = make_test_map(json!({
            "doors": [
                {
                    "door": { "entityId": 40, "cell": [4, 3], "name": "测试柜台" },
                    "switch": null,
                    "scriptId": 901,
                    "scriptName": "sc_npc_test_door",
                    "self": false,
                }
            ],
            "npcs": [
                {
                    "cell": [2, 1],
                    "name": "测试引导员",
                    "objectType": 6,
                    "file": "entity_default.json",
                    "entityId": 8,
                    "messageKey": null,
                    "scriptId": 901,
                    "shopId": null,
                    "acceptActionDirection": 15,
                }
            ],
        }));
        let scripts = make_script_index(
            "Map_TestPkg",
            "Map_TestHall",
            vec![(
                "sc_npc_test_door",
                choice_zero_opens_script("sc_npc_test_door", 40),
            )],
        );

        let found = npc_door_openers(&[map], &scripts).expect("door openers should analyze");
        assert_eq!(found.len(), 1);
        assert_eq!(
            found[0],
            NpcDoorOpener {
                map_id: 500,
                door: DoorOpenerDoor {
                    entity_id: 40,
                    cell: [4, 3],
                    name: "测试柜台".to_owned(),
                },
                npc: DoorOpenerNpc {
                    entity_id: 8,
                    cell: [2, 1],
                    name: "测试引导员".to_owned(),
                    file: "entity_default.json".to_owned(),
                    accept_action_direction: Some(Some(15)),
                },
                script_id: 901,
                script_name: "sc_npc_test_door".to_owned(),
                choice_index: Some(0),
                choice_count: Some(2),
                sets_flags: vec![DoorOpenerFlag {
                    flag: "ScenarioFlag3".to_owned(),
                    index: 7,
                }],
            }
        );
    }

    #[test]
    fn hiding_door_without_select_gives_null_choice_index() {
        let map = make_test_map(json!({
            "doors": [
                {
                    "door": { "entityId": 50, "cell": [5, 5], "name": "测试木门" },
                    "switch": null,
                    "scriptId": 902,
                    "scriptName": "sc_npc_test_direct",
                    "self": false,
                }
            ],
            "npcs": [
                {
                    "cell": [4, 5],
                    "name": "测试门卫",
                    "objectType": 6,
                    "file": "entity_default.json",
                    "entityId": 12,
                    "messageKey": null,
                    "scriptId": 902,
                    "shopId": null,
                }
            ],
        }));
        let scripts = make_script_index(
            "Map_TestPkg",
            "Map_TestHall",
            vec![(
                "sc_npc_test_direct",
                no_choice_opens_script("sc_npc_test_direct", 50),
            )],
        );

        let found = npc_door_openers(&[map], &scripts).expect("door openers should analyze");
        assert_eq!(found.len(), 1);
        let opener = &found[0];
        assert_eq!(opener.choice_index, None);
        assert_eq!(opener.choice_count, None);
        assert_eq!(opener.npc.accept_action_direction, None);
        assert_eq!(
            opener.sets_flags,
            vec![DoorOpenerFlag {
                flag: "ScenarioFlag2".to_owned(),
                index: 9,
            }]
        );

        // Absent acceptActionDirection must be omitted in JSON, while choiceIndex/choiceCount emit null.
        let encoded = serde_json::to_value(opener).expect("opener should serialize");
        let npc_obj = encoded
            .get("npc")
            .and_then(Value::as_object)
            .expect("npc object should exist");
        assert!(!npc_obj.contains_key("acceptActionDirection"));
        assert_eq!(encoded.get("choiceIndex"), Some(&Value::Null));
        assert_eq!(encoded.get("choiceCount"), Some(&Value::Null));
    }

    #[test]
    fn both_selection_branches_hiding_door_is_excluded() {
        let map = make_test_map(json!({
            "doors": [
                {
                    "door": { "entityId": 60, "cell": [3, 3], "name": "测试双开门" },
                    "switch": null,
                    "scriptId": 903,
                    "scriptName": "sc_npc_test_both",
                    "self": false,
                }
            ],
            "npcs": [
                {
                    "cell": [2, 3],
                    "name": "测试守门人",
                    "objectType": 6,
                    "file": "entity_default.json",
                    "entityId": 13,
                    "messageKey": null,
                    "scriptId": 903,
                    "shopId": null,
                }
            ],
        }));
        let scripts = make_script_index(
            "Map_TestPkg",
            "Map_TestHall",
            vec![(
                "sc_npc_test_both",
                both_branches_hide_script("sc_npc_test_both", 60),
            )],
        );

        assert_eq!(
            npc_door_openers(&[map], &scripts).expect("door openers should analyze"),
            vec![]
        );
    }

    #[test]
    fn two_npcs_sharing_same_door_script_on_same_map_are_excluded() {
        let map = make_test_map(json!({
            "doors": [
                {
                    "door": { "entityId": 70, "cell": [4, 4], "name": "测试闸门" },
                    "switch": null,
                    "scriptId": 904,
                    "scriptName": "sc_npc_test_shared",
                    "self": false,
                }
            ],
            "npcs": [
                {
                    "cell": [2, 2],
                    "name": "测试甲",
                    "objectType": 6,
                    "file": "entity_default.json",
                    "entityId": 21,
                    "messageKey": null,
                    "scriptId": 904,
                    "shopId": null,
                },
                {
                    "cell": [2, 3],
                    "name": "测试乙",
                    "objectType": 6,
                    "file": "entity_default.json",
                    "entityId": 22,
                    "messageKey": null,
                    "scriptId": 904,
                    "shopId": null,
                }
            ],
        }));
        let scripts = make_script_index(
            "Map_TestPkg",
            "Map_TestHall",
            vec![(
                "sc_npc_test_shared",
                choice_zero_opens_script("sc_npc_test_shared", 70),
            )],
        );

        assert_eq!(
            npc_door_openers(&[map], &scripts).expect("door openers should analyze"),
            vec![]
        );
    }

    #[test]
    fn three_choice_script_finds_unique_option_and_door_with_switch_is_excluded() {
        let script = parse_script(&three_choice_middle_opens_script("sc_npc_three", 80), None)
            .expect("script should parse");
        let analysis = analyze_npc_door_script(&script, 80);
        assert_eq!(
            analysis,
            Some(NpcDoorScriptAnalysis {
                choice_index: Some(1),
                choice_count: Some(3),
                sets_flags: vec![],
            })
        );

        let with_switch = make_test_map(json!({
            "doors": [
                {
                    "door": { "entityId": 80, "cell": [4, 4], "name": "带开关的门" },
                    "switch": { "entityId": 9, "file": "entity_default.json", "cell": [3, 4], "name": "拉杆" },
                    "scriptId": 905,
                    "scriptName": "sc_npc_three",
                    "self": false,
                }
            ],
            "npcs": [
                {
                    "cell": [2, 4],
                    "name": "测试旁观者",
                    "objectType": 6,
                    "file": "entity_default.json",
                    "entityId": 25,
                    "messageKey": null,
                    "scriptId": 905,
                    "shopId": null,
                }
            ],
        }));
        let scripts = make_script_index(
            "Map_TestPkg",
            "Map_TestHall",
            vec![(
                "sc_npc_three",
                three_choice_middle_opens_script("sc_npc_three", 80),
            )],
        );
        assert_eq!(
            npc_door_openers(&[with_switch], &scripts).expect("door openers should analyze"),
            vec![]
        );
    }

    #[test]
    fn load_npc_door_openers_for_maps_loads_disk_scripts_on_demand() {
        let root = temp_dir("ffpr-npc-doors");
        let dir = root
            .join("Res")
            .join("Map")
            .join("Map_TestPkg")
            .join("Map_TestHall");
        fs::create_dir_all(&dir).expect("map script dir should be created");
        fs::write(
            dir.join("sc_npc_test_disk.json"),
            serde_json::to_string(&choice_zero_opens_script("sc_npc_test_disk", 41))
                .expect("script should serialize"),
        )
        .expect("script file should write");

        let map = make_test_map(json!({
            "doors": [
                {
                    "door": { "entityId": 41, "cell": [4, 3], "name": "测试磁盘柜台" },
                    "switch": null,
                    "scriptId": 906,
                    "scriptName": "sc_npc_test_disk",
                    "self": false,
                }
            ],
            "npcs": [
                {
                    "cell": [2, 1],
                    "name": "测试磁盘引导员",
                    "objectType": 6,
                    "file": "entity_default.json",
                    "entityId": 31,
                    "messageKey": null,
                    "scriptId": 906,
                    "shopId": null,
                }
            ],
        }));

        let loaded =
            load_npc_door_openers_for_maps(&[map], &root).expect("disk door openers should load");
        let _ = fs::remove_dir_all(&root);

        assert_eq!(loaded.len(), 1);
        let opener = &loaded[0];
        assert_eq!(opener.npc.entity_id, 31);
        assert_eq!(opener.choice_index, Some(0));
        assert_eq!(opener.choice_count, Some(2));
    }

    fn encode_base64(bytes: &[u8]) -> String {
        const TABLE: &[u8; 64] =
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
        let mut out = String::new();
        for chunk in bytes.chunks(3) {
            let b0 = chunk[0];
            let b1 = chunk.get(1).copied().unwrap_or(0);
            let b2 = chunk.get(2).copied().unwrap_or(0);
            out.push(TABLE[(b0 >> 2) as usize] as char);
            out.push(TABLE[(((b0 & 0x03) << 4) | (b1 >> 4)) as usize] as char);
            if chunk.len() > 1 {
                out.push(TABLE[(((b1 & 0x0f) << 2) | (b2 >> 6)) as usize] as char);
            } else {
                out.push('=');
            }
            if chunk.len() > 2 {
                out.push(TABLE[(b2 & 0x3f) as usize] as char);
            } else {
                out.push('=');
            }
        }
        out
    }

    #[test]
    fn load_npc_door_openers_for_maps_reads_inline_package_scripts_and_nullable_direction() {
        let root = temp_dir("ffpr-npc-doors-inline");
        let pkg_dir = root.join("Res").join("Map").join("Map_TestPkg");
        fs::create_dir_all(&pkg_dir).expect("package dir should be created");
        let script_json = serde_json::to_string(&choice_zero_opens_script("sc_npc_inline", 42))
            .expect("script should serialize");
        let pkg_json = json!({
            "map": [
                {
                    "name": "Map_TestHall",
                    "script": [
                        {
                            "name": "sc_npc_inline",
                            "inline": encode_base64(script_json.as_bytes()),
                        }
                    ]
                }
            ]
        });
        fs::write(
            pkg_dir.join("package.json"),
            serde_json::to_string(&pkg_json).expect("package should serialize"),
        )
        .expect("package.json should write");

        let map = make_test_map(json!({
            "doors": [
                {
                    "door": { "entityId": 42, "cell": [4, 3], "name": "测试内嵌门" },
                    "switch": null,
                    "scriptId": 907,
                    "scriptName": "sc_npc_inline",
                    "self": false,
                }
            ],
            "npcs": [
                {
                    "cell": [2, 1],
                    "name": "测试内嵌引导员",
                    "objectType": 6,
                    "file": "entity_default.json",
                    "entityId": 32,
                    "messageKey": null,
                    "scriptId": 907,
                    "shopId": null,
                    "acceptActionDirection": null,
                }
            ],
        }));

        let loaded =
            load_npc_door_openers_for_maps(&[map], &root).expect("inline door openers should load");
        let _ = fs::remove_dir_all(&root);

        assert_eq!(loaded.len(), 1);
        let opener = &loaded[0];
        assert_eq!(opener.npc.accept_action_direction, Some(None));
        let encoded = serde_json::to_value(opener).expect("opener should serialize");
        let npc_obj = encoded
            .get("npc")
            .and_then(Value::as_object)
            .expect("npc object should exist");
        assert_eq!(npc_obj.get("acceptActionDirection"), Some(&Value::Null));
        let round_tripped: NpcDoorOpener =
            serde_json::from_value(encoded).expect("opener should round-trip");
        assert_eq!(round_tripped, *opener);
    }
}
