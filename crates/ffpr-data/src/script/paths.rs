//! Per-instruction path conditions for entity-layer and puppet visibility.
//!
//! Corresponds to `src/data/script/paths.ts`. Instead of enumerating every branch combination,
//! each target performs a reverse walk over the CFG and keeps only branch edges that every route
//! to the target must take, keeping large `sc_map_*` scripts linear in instruction count. Call
//! sites and `SetPuppet` sub-entries contribute their own conditions so puppet `Show`/`Hide`
//! instructions inherit the map flow that registers them.

use std::collections::{HashMap, HashSet, VecDeque};

use indexmap::{IndexMap, IndexSet};
use serde::{Deserialize, Serialize};

use super::cfg::{
    Condition, ControlFlow, ControlFlowEdge, ControlFlowEdgeKind, PathCondition, PathNode,
    all_conditions, always, any_conditions, build_control_flow,
};
use super::ir::{Script, ScriptSegment, main_entry_point};

/// Visibility condition for one `SetEntities` layer activation instruction.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LayerVisibility {
    pub layer: String,
    pub instruction_index: usize,
    pub path: PathCondition,
}

/// Visibility condition for one puppet/player `Show`/`Hide` instruction.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PuppetVisibility {
    pub instruction_index: usize,
    pub entry_point: usize,
    pub segment: String,
    pub visible: bool,
    pub path: PathCondition,
}

/// Full visibility analysis result for one script.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VisibilityAnalysis {
    pub layers: Vec<LayerVisibility>,
    pub puppets: Vec<PuppetVisibility>,
    pub issues: Vec<String>,
}

/// Solved per-instruction conditions for one segment, mirroring `solveSegmentConditions` in TS.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SegmentConditions {
    pub conditions: IndexMap<usize, PathCondition>,
    pub issues: Vec<String>,
}

struct SegmentFlow {
    outgoing: IndexMap<usize, Vec<ControlFlowEdge>>,
    predecessors: IndexMap<usize, Vec<usize>>,
}

struct LocalCondition {
    path: PathCondition,
    issue: Option<String>,
}

#[derive(Clone)]
struct EntrySite {
    segment: ScriptSegment,
    instruction_index: usize,
}

fn is_condition_mnemonic(mnemonic: &str) -> bool {
    matches!(
        mnemonic,
        "Branch"
            | "BranchByPlayerDirection"
            | "BranchByEntityActive"
            | "BranchByLeader"
            | "BranchByOriginalAudioType"
    )
}

/// Analyzes entity-layer and puppet visibility conditions across all segments of `script`.
pub fn analyze_visibility(script: &Script) -> VisibilityAnalysis {
    let flow = build_control_flow(script);
    let mut analysis = ConditionAnalysis::new(script, flow);
    let mut layers = Vec::new();
    let mut puppets = Vec::new();
    let mut issues = Vec::new();
    let mut visited_entries = HashSet::new();

    for segment in &script.segments {
        if !visited_entries.insert(segment.entry_point) {
            continue;
        }
        let end = segment.entry_point.saturating_add(segment.count);
        for index in segment.entry_point..end {
            let Some(instruction) = script.instructions.get(index) else {
                continue;
            };
            if !matches!(
                instruction.mnemonic.as_str(),
                "SetEntities" | "Show" | "Hide" | "ShowPlayer" | "HidePlayer"
            ) {
                continue;
            }
            let condition = analysis.condition_at(segment, index, &HashSet::new());
            if let Some(issue) = condition.issue {
                issues.push(issue);
            }
            if instruction.mnemonic == "SetEntities" {
                let layer = instruction
                    .operands
                    .s_values
                    .first()
                    .map(String::as_str)
                    .unwrap_or("");
                if layer.is_empty() {
                    issues.push(format!(
                        "{} 第 {index} 条 SetEntities 缺少层名",
                        script.name
                    ));
                } else {
                    layers.push(LayerVisibility {
                        layer: layer.to_owned(),
                        instruction_index: index,
                        path: condition.path,
                    });
                }
            } else {
                puppets.push(PuppetVisibility {
                    instruction_index: index,
                    entry_point: analysis.nearest_entry(segment, index),
                    segment: segment.label.clone(),
                    visible: matches!(instruction.mnemonic.as_str(), "Show" | "ShowPlayer"),
                    path: condition.path,
                });
            }
        }
    }

    VisibilityAnalysis {
        layers,
        puppets,
        issues: unique_strings(issues),
    }
}

/// Solves one segment's conditions relative to its own entry, for callers and diagnostics.
pub fn solve_segment_conditions(script: &Script, segment: &ScriptSegment) -> SegmentConditions {
    let flow = build_control_flow(script);
    let mut analysis = ConditionAnalysis::new(script, flow);
    let mut conditions = IndexMap::new();
    let mut issues = IndexSet::new();
    let end = segment.entry_point.saturating_add(segment.count);
    for index in segment.entry_point..end {
        let condition = analysis.condition_at(segment, index, &HashSet::new());
        conditions.insert(index, condition.path);
        if let Some(issue) = condition.issue {
            issues.insert(issue);
        }
    }
    SegmentConditions {
        conditions,
        issues: issues.into_iter().collect(),
    }
}

struct ConditionAnalysis<'a> {
    script: &'a Script,
    flow: ControlFlow,
    segment_flow: HashMap<usize, SegmentFlow>,
    entry_sources: HashMap<usize, Vec<EntrySite>>,
    puppet_entries: HashMap<usize, Vec<usize>>,
    entries: HashMap<usize, PathCondition>,
    root_entry: usize,
}

impl<'a> ConditionAnalysis<'a> {
    fn new(script: &'a Script, flow: ControlFlow) -> Self {
        let segment_by_index = segment_owners(script);
        let root_entry = main_entry_point(script);
        let mut entry_sources: HashMap<usize, Vec<EntrySite>> = HashMap::new();
        let mut puppet_entries: HashMap<usize, Vec<usize>> = HashMap::new();

        for edge in &flow.edges {
            if edge.kind != ControlFlowEdgeKind::Call {
                continue;
            }
            let Some(target) = edge.to else {
                continue;
            };
            let Some(caller) = segment_by_index.get(&edge.from) else {
                continue;
            };
            entry_sources.entry(target).or_default().push(EntrySite {
                segment: (*caller).clone(),
                instruction_index: edge.from,
            });
        }

        for instruction in &script.instructions {
            if instruction.mnemonic != "SetPuppet" {
                continue;
            }
            let Some(raw_target) = instruction.operands.i_values.get(2).copied() else {
                continue;
            };
            if raw_target <= 0 {
                continue;
            }
            let Ok(target) = usize::try_from(raw_target) else {
                continue;
            };
            if target >= script.instructions.len() {
                continue;
            }
            let Some(segment) = segment_by_index.get(&instruction.index) else {
                continue;
            };
            entry_sources.entry(target).or_default().push(EntrySite {
                segment: (*segment).clone(),
                instruction_index: instruction.index,
            });
            puppet_entries
                .entry(segment.entry_point)
                .or_default()
                .push(target);
        }

        Self {
            script,
            flow,
            segment_flow: HashMap::new(),
            entry_sources,
            puppet_entries,
            entries: HashMap::new(),
            root_entry,
        }
    }

    fn nearest_entry(&self, segment: &ScriptSegment, index: usize) -> usize {
        let mut entry = segment.entry_point;
        if let Some(candidates) = self.puppet_entries.get(&segment.entry_point) {
            for &candidate in candidates {
                if candidate > entry && candidate <= index {
                    entry = candidate;
                }
            }
        }
        entry
    }

    fn condition_at(
        &mut self,
        segment: &ScriptSegment,
        index: usize,
        stack: &HashSet<usize>,
    ) -> LocalCondition {
        let entry = self.nearest_entry(segment, index);
        let local = self.local_condition(segment, entry, index);
        let entry_condition = self.entry_condition(entry, stack);
        if matches!(local.path.node(), PathNode::Unknown { .. }) {
            return local;
        }
        if let PathNode::Unknown { reason } = entry_condition.node() {
            return LocalCondition {
                issue: Some(reason.clone()),
                path: entry_condition,
            };
        }
        let path = all_conditions([entry_condition, local.path]);
        if contains_unknown(&path) {
            let reason = format!("{} 第 {index} 条的路径条件含未知分支", self.script.name);
            return LocalCondition {
                path: PathCondition::unknown(reason.clone()),
                issue: Some(reason),
            };
        }
        LocalCondition {
            path,
            issue: local.issue,
        }
    }

    fn entry_condition(&mut self, entry_point: usize, stack: &HashSet<usize>) -> PathCondition {
        if let Some(cached) = self.entries.get(&entry_point) {
            return cached.clone();
        }
        if entry_point == self.root_entry {
            self.entries.insert(entry_point, always());
            return always();
        }
        let Some(sources) = self.entry_sources.get(&entry_point).cloned() else {
            self.entries.insert(entry_point, always());
            return always();
        };
        if sources.is_empty() {
            self.entries.insert(entry_point, always());
            return always();
        }
        if stack.contains(&entry_point) {
            let reason = format!(
                "{} 的入口 {entry_point} 处在调用环中，调用条件未知",
                self.script.name
            );
            return PathCondition::unknown(reason);
        }
        let mut next_stack = stack.clone();
        next_stack.insert(entry_point);
        let mut conditions = Vec::new();
        for source in sources {
            let condition =
                self.condition_at(&source.segment, source.instruction_index, &next_stack);
            if matches!(condition.path.node(), PathNode::Unknown { .. }) {
                continue;
            }
            conditions.push(condition.path);
        }
        let path = if conditions.is_empty() {
            always()
        } else {
            any_conditions(conditions)
        };
        self.entries.insert(entry_point, path.clone());
        path
    }

    fn local_condition(
        &mut self,
        segment: &ScriptSegment,
        entry: usize,
        target: usize,
    ) -> LocalCondition {
        if target == entry {
            return LocalCondition {
                path: always(),
                issue: None,
            };
        }
        self.ensure_segment_flow(segment);
        let Some(flow) = self.segment_flow.get(&segment.entry_point) else {
            return LocalCondition {
                path: always(),
                issue: None,
            };
        };

        // Preserve BFS insertion order to match JavaScript `Set` iteration order.
        let mut visited = IndexSet::new();
        visited.insert(target);
        let mut queue = VecDeque::new();
        queue.push_back(target);

        while let Some(index) = queue.pop_front() {
            if let Some(preds) = flow.predecessors.get(&index) {
                for &predecessor in preds {
                    if predecessor < entry || visited.contains(&predecessor) {
                        continue;
                    }
                    visited.insert(predecessor);
                    queue.push_back(predecessor);
                }
            }
        }

        if !visited.contains(&entry) {
            let reason = format!("{} 第 {target} 条不可从入口 {entry} 到达", self.script.name);
            return LocalCondition {
                path: PathCondition::unknown(reason.clone()),
                issue: Some(reason),
            };
        }

        let mut conditions = Vec::new();
        let mut issue: Option<String> = None;
        for &index in &visited {
            let mnemonic = self
                .script
                .instructions
                .get(index)
                .map(|instruction| instruction.mnemonic.as_str())
                .unwrap_or("");
            if !is_condition_mnemonic(mnemonic) {
                continue;
            }
            let outgoing = flow.outgoing.get(&index).map(Vec::as_slice).unwrap_or(&[]);
            let reached: Vec<&ControlFlowEdge> = outgoing
                .iter()
                .filter(|edge| {
                    edge.to
                        .is_some_and(|to| to >= entry && visited.contains(&to))
                })
                .collect();
            if reached.is_empty() {
                continue;
            }
            if mnemonic == "BranchByPlayerDirection" {
                if reached.len() < 4 {
                    for edge in reached {
                        match &edge.condition {
                            Some(condition) => conditions.push(condition.clone()),
                            None => {
                                issue = Some(format!(
                                    "{} 第 {index} 条朝向分支缺少条件",
                                    self.script.name
                                ));
                            }
                        }
                    }
                }
                continue;
            }
            if reached.len() == 1 {
                match reached.first().and_then(|edge| edge.condition.as_ref()) {
                    Some(condition) => conditions.push(condition.clone()),
                    None => {
                        issue = Some(format!(
                            "{} 第 {index} 条条件分支缺少条件",
                            self.script.name
                        ));
                    }
                }
            } else if reaches_itself(index, flow, &visited, entry) {
                issue = Some(format!(
                    "{} 的段 {} 在第 {index} 条分支处有环，路径条件未知",
                    self.script.name, segment.label
                ));
            }
        }

        if let Some(reason) = issue {
            return LocalCondition {
                path: PathCondition::unknown(reason.clone()),
                issue: Some(reason),
            };
        }
        let path = all_conditions(conditions);
        if contains_unknown(&path) {
            let reason = format!("{} 第 {target} 条的路径条件含未知分支", self.script.name);
            return LocalCondition {
                path: PathCondition::unknown(reason.clone()),
                issue: Some(reason),
            };
        }
        LocalCondition { path, issue: None }
    }

    fn ensure_segment_flow(&mut self, segment: &ScriptSegment) {
        if self.segment_flow.contains_key(&segment.entry_point) {
            return;
        }
        let start = segment.entry_point;
        let end = segment.entry_point.saturating_add(segment.count);
        let inside =
            |index: Option<usize>| index.is_some_and(|value| value >= start && value < end);

        let mut outgoing: IndexMap<usize, Vec<ControlFlowEdge>> = IndexMap::new();
        for edge in &self.flow.edges {
            if !inside(Some(edge.from)) {
                continue;
            }
            if edge.kind == ControlFlowEdgeKind::Call {
                if let Some(return_to) = edge.return_to.filter(|&value| inside(Some(value))) {
                    outgoing
                        .entry(edge.from)
                        .or_default()
                        .push(ControlFlowEdge {
                            from: edge.from,
                            kind: ControlFlowEdgeKind::Next,
                            to: Some(return_to),
                            condition: None,
                            script: None,
                            return_to: None,
                            asynchronous: None,
                        });
                }
                continue;
            }
            if !matches!(
                edge.kind,
                ControlFlowEdgeKind::Next | ControlFlowEdgeKind::Jump | ControlFlowEdgeKind::Branch
            ) || !inside(edge.to)
            {
                continue;
            }
            outgoing.entry(edge.from).or_default().push(edge.clone());
        }

        let mut predecessors: IndexMap<usize, Vec<usize>> = IndexMap::new();
        for (&from, edges) in &outgoing {
            for edge in edges {
                if let Some(to) = edge.to {
                    predecessors.entry(to).or_default().push(from);
                }
            }
        }

        self.segment_flow.insert(
            segment.entry_point,
            SegmentFlow {
                outgoing,
                predecessors,
            },
        );
    }
}

fn reaches_itself(
    start: usize,
    flow: &SegmentFlow,
    visited: &IndexSet<usize>,
    entry: usize,
) -> bool {
    let mut seen = HashSet::new();
    let mut queue = VecDeque::new();
    queue.push_back(start);

    while let Some(index) = queue.pop_front() {
        if let Some(edges) = flow.outgoing.get(&index) {
            for edge in edges {
                let Some(to) = edge.to else {
                    continue;
                };
                if to < entry || !visited.contains(&to) {
                    continue;
                }
                if to == start {
                    return true;
                }
                if seen.insert(to) {
                    queue.push_back(to);
                }
            }
        }
    }
    false
}

fn segment_owners(script: &Script) -> HashMap<usize, &ScriptSegment> {
    let mut owners = HashMap::new();
    for segment in &script.segments {
        let end = segment.entry_point.saturating_add(segment.count);
        for index in segment.entry_point..end {
            owners.entry(index).or_insert(segment);
        }
    }
    owners
}

fn contains_unknown(path: &PathCondition) -> bool {
    let mut memo = HashMap::new();
    contains_unknown_memo(path, &mut memo)
}

fn contains_unknown_memo(path: &PathCondition, memo: &mut HashMap<*const PathNode, bool>) -> bool {
    if let Some(&cached) = memo.get(&path.as_ptr()) {
        return cached;
    }
    let result = match path.node() {
        PathNode::Always => false,
        PathNode::Unknown { .. } => true,
        PathNode::Atom { condition } => matches!(condition, Condition::Unknown { .. }),
        PathNode::Not { value } => contains_unknown_memo(value, memo),
        PathNode::All { values } | PathNode::Any { values } => values
            .iter()
            .any(|value| contains_unknown_memo(value, memo)),
    };
    memo.insert(path.as_ptr(), result);
    result
}

fn unique_strings(values: Vec<String>) -> Vec<String> {
    let mut seen = IndexSet::new();
    for value in values {
        seen.insert(value);
    }
    seen.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use serde_json::{Value, json};

    use super::analyze_visibility;
    use crate::script::cfg::{Condition, PathCondition, PathNode, StateKind, ValueOperand, always};
    use crate::script::ir::parse_script;
    use crate::script::test_support::fixture_script;

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Truth {
        True,
        False,
        Unknown,
    }

    // Minimal three-valued evaluator mirroring `src/data/script/conditions.ts` for porting
    // `test/data/script/paths.test.ts` before `conditions.rs` is added in another task.
    fn evaluate_path(path: &PathCondition, flags: &HashMap<&str, i64>) -> Truth {
        match path.node() {
            PathNode::Always => Truth::True,
            PathNode::Unknown { .. } => Truth::Unknown,
            PathNode::Not { value } => match evaluate_path(value, flags) {
                Truth::True => Truth::False,
                Truth::False => Truth::True,
                Truth::Unknown => Truth::Unknown,
            },
            PathNode::All { values } => {
                let mut unknown = false;
                for value in values {
                    match evaluate_path(value, flags) {
                        Truth::False => return Truth::False,
                        Truth::Unknown => unknown = true,
                        Truth::True => {}
                    }
                }
                if unknown { Truth::Unknown } else { Truth::True }
            }
            PathNode::Any { values } => {
                let mut unknown = false;
                for value in values {
                    match evaluate_path(value, flags) {
                        Truth::True => return Truth::True,
                        Truth::Unknown => unknown = true,
                        Truth::False => {}
                    }
                }
                if unknown {
                    Truth::Unknown
                } else {
                    Truth::False
                }
            }
            PathNode::Atom { condition } => evaluate_condition(condition, flags),
        }
    }

    fn evaluate_condition(condition: &Condition, flags: &HashMap<&str, i64>) -> Truth {
        let Condition::Comparison {
            left,
            operator,
            right,
        } = condition
        else {
            return Truth::Unknown;
        };
        let (Some(left), Some(right)) = (operand_value(left, flags), operand_value(right, flags))
        else {
            return Truth::Unknown;
        };
        let result = match operator.as_str() {
            "＝" | "=" => left == right,
            "≠" | "!=" => left != right,
            "＜" | "<" => left < right,
            "＞" | ">" => left > right,
            "≤" | "<=" => left <= right,
            "≥" | ">=" => left >= right,
            _ => return Truth::Unknown,
        };
        if result { Truth::True } else { Truth::False }
    }

    fn operand_value(operand: &ValueOperand, flags: &HashMap<&str, i64>) -> Option<i64> {
        match operand {
            ValueOperand::Immediate { value } => Some(*value),
            ValueOperand::State {
                state_kind: StateKind::Flag,
                name,
                index,
            } => {
                let key = format!("{name}[{index}]");
                flags.get(key.as_str()).copied()
            }
            _ => None,
        }
    }

    #[test]
    fn set_entities_conditions_use_reverse_branches_without_enumerating_all_paths() {
        let analysis = analyze_visibility(&fixture_script("visibility"));
        assert!(analysis.issues.is_empty());
        let layer_a = analysis
            .layers
            .iter()
            .find(|layer| layer.layer == "ev_spec_a")
            .expect("ev_spec_a should exist");
        let layer_b = analysis
            .layers
            .iter()
            .find(|layer| layer.layer == "ev_spec_b")
            .expect("ev_spec_b should exist");

        let zero = HashMap::from([("ScenarioFlag1[5]", 0)]);
        let one = HashMap::from([("ScenarioFlag1[5]", 1)]);
        assert_eq!(evaluate_path(&layer_a.path, &zero), Truth::True);
        assert_eq!(evaluate_path(&layer_a.path, &one), Truth::False);
        assert_eq!(evaluate_path(&layer_b.path, &one), Truth::True);
        assert_eq!(evaluate_path(&layer_b.path, &zero), Truth::False);
    }

    #[test]
    fn call_and_set_puppet_sub_entries_propagate_caller_conditions_to_show_hide() {
        let analysis = analyze_visibility(&fixture_script("visibility"));
        let hides: Vec<_> = analysis
            .puppets
            .iter()
            .filter(|puppet| !puppet.visible)
            .collect();
        let shows: Vec<_> = analysis
            .puppets
            .iter()
            .filter(|puppet| puppet.visible)
            .collect();
        assert_eq!(hides.len(), 2);
        assert_eq!(shows.len(), 1);

        let one = HashMap::from([("ScenarioFlag1[6]", 1)]);
        let zero = HashMap::from([("ScenarioFlag1[6]", 0)]);
        for puppet in hides.iter().chain(shows.iter()) {
            assert_eq!(evaluate_path(&puppet.path, &one), Truth::True);
            assert_eq!(evaluate_path(&puppet.path, &zero), Truth::False);
        }
        let hide_entries: Vec<usize> = hides.iter().map(|puppet| puppet.entry_point).collect();
        assert_eq!(hide_entries, vec![12, 15]);
    }

    #[test]
    fn long_linear_script_is_not_flagged_incomplete_by_4096_path_limit() {
        let mut instructions: Vec<Value> = (0..5000)
            .map(|_| {
                json!({
                    "label": "",
                    "mnemonic": "Nop",
                    "type": 1,
                    "comment": "",
                    "operands": { "iValues": [], "rValues": [], "sValues": [] }
                })
            })
            .collect();
        instructions.push(json!({
            "label": "",
            "mnemonic": "SetEntities",
            "type": 1,
            "comment": "",
            "operands": { "iValues": [], "rValues": [], "sValues": ["ev_long"] }
        }));
        let script = parse_script(
            &json!({
                "Name": "sc_spec_long",
                "Segments": [{ "Label": "Main", "EntryPoint": 0, "Count": instructions.len() }],
                "Mnemonics": instructions
            }),
            None,
        )
        .expect("long linear script should parse");
        let analysis = analyze_visibility(&script);
        assert!(analysis.issues.is_empty());
        assert_eq!(analysis.layers.len(), 1);
        assert_eq!(
            analysis.layers.first().map(|layer| &layer.path),
            Some(&always())
        );
    }
}
