//! Main-story requirements for a chapter ending.
//!
//! Corresponds to `src/data/script/required.ts`. Explicit positive `ScenarioFlag` prerequisites
//! are followed first. When a story event has no such prerequisite, the previous usable writer in
//! the same `ScenarioFlag` sequence is the predecessor: several FF5 scenes are ordered by the
//! story itself, not by a `Branch` instruction (for example flag 16 does not read flag 14).
//! Repeated trigger cells and alternative usable writers stay in one requirement group; uncertain
//! chains produce issues instead of mandatory events.

use std::collections::{HashMap, HashSet, VecDeque};

use indexmap::{IndexMap, IndexSet};
use serde::{Deserialize, Serialize};

use super::cfg::{
    Condition, PathCondition, PathNode, StateKind, ValueOperand, all_conditions, negate,
};
use super::conditions::{FlagState, Truth, flag_key};
use super::effects::{ItemOperation, PartyOperation, ScriptEffectPayload, SysCallMeaning};
use super::files::locale_compare;
use super::graph::{EventNode, FlagGraph};

/// Map/layer/entity selector identifying a story event object in a [`FlagGraph`].
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StoryEventSelector {
    pub map_id: i64,
    pub file: String,
    pub entity_id: i64,
}

/// One required story-flag group returned by [`required_story_events`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RequiredStoryEvent {
    pub flag: String,
    pub index: i64,
    /// Alternative objects that set the same story flag; any one can satisfy this requirement.
    pub nodes: Vec<EventNode>,
    /// Planned dependent events that necessarily trigger this explicit prerequisite on their route.
    pub automatic_before: Vec<EventNode>,
}

/// Required main-story flag groups and unresolved chain diagnostics for a chapter ending.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RequiredStoryEvents {
    pub events: Vec<RequiredStoryEvent>,
    /// Places where the graph cannot decide a unique chain; callers must not turn these into passes.
    pub issues: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct FlagRequirement {
    flag: String,
    index: i64,
}

struct ProducerCandidate<'a> {
    node: &'a EventNode,
    path: PathCondition,
}

struct ProducerGroup<'a> {
    flag: String,
    index: i64,
    candidates: Vec<ProducerCandidate<'a>>,
}

struct CandidateAnalysis<'a> {
    nodes: Vec<&'a EventNode>,
    prerequisites: Vec<FlagRequirement>,
    certain: bool,
}

/// Evaluates `path` under three-valued logic where any flag key absent from `flags` defaults to
/// `0` (mirroring `zeroFlags(initialFlags)` in `src/data/script/required.ts`).
fn evaluate_path_zero_default(path: &PathCondition, flags: &FlagState) -> Truth {
    let mut memo = HashMap::new();
    evaluate_path_zero_memo(path, flags, &mut memo)
}

fn evaluate_path_zero_memo(
    path: &PathCondition,
    flags: &FlagState,
    memo: &mut HashMap<*const PathNode, Truth>,
) -> Truth {
    if let Some(&cached) = memo.get(&path.as_ptr()) {
        return cached;
    }
    let result = match path.node() {
        PathNode::Always => Truth::True,
        PathNode::Unknown { .. } => Truth::Unknown,
        PathNode::Not { value } => invert(evaluate_path_zero_memo(value, flags, memo)),
        PathNode::All { values } => {
            let mut unknown = false;
            let mut out = Truth::True;
            for value in values {
                match evaluate_path_zero_memo(value, flags, memo) {
                    Truth::False => {
                        out = Truth::False;
                        unknown = false;
                        break;
                    }
                    Truth::Unknown => unknown = true,
                    Truth::True => {}
                }
            }
            if unknown { Truth::Unknown } else { out }
        }
        PathNode::Any { values } => {
            let mut unknown = false;
            let mut out = Truth::False;
            for value in values {
                match evaluate_path_zero_memo(value, flags, memo) {
                    Truth::True => {
                        out = Truth::True;
                        unknown = false;
                        break;
                    }
                    Truth::Unknown => unknown = true,
                    Truth::False => {}
                }
            }
            if unknown { Truth::Unknown } else { out }
        }
        PathNode::Atom { condition } => evaluate_condition_zero_default(condition, flags),
    };
    if matches!(
        path.node(),
        PathNode::Not { .. } | PathNode::All { .. } | PathNode::Any { .. }
    ) {
        memo.insert(path.as_ptr(), result);
    }
    result
}

fn evaluate_condition_zero_default(condition: &Condition, flags: &FlagState) -> Truth {
    let Condition::Comparison {
        left,
        operator,
        right,
    } = condition
    else {
        return Truth::Unknown;
    };
    let (Some(left), Some(right)) = (
        operand_value_zero_default(left, flags),
        operand_value_zero_default(right, flags),
    ) else {
        return Truth::Unknown;
    };
    match operator.as_str() {
        "＝" | "=" => boolean_truth(left == right),
        "≠" | "!=" => boolean_truth(left != right),
        "＜" | "<" => boolean_truth(left < right),
        "＞" | ">" => boolean_truth(left > right),
        "≤" | "<=" => boolean_truth(left <= right),
        "≥" | ">=" => boolean_truth(left >= right),
        _ => Truth::Unknown,
    }
}

fn operand_value_zero_default(operand: &ValueOperand, flags: &FlagState) -> Option<i64> {
    match operand {
        ValueOperand::Immediate { value } => Some(*value),
        ValueOperand::State {
            state_kind: StateKind::Flag,
            name,
            index,
        } => Some(flags.get(&flag_key(name, *index)).copied().unwrap_or(0)),
        _ => None,
    }
}

fn invert(value: Truth) -> Truth {
    match value {
        Truth::True => Truth::False,
        Truth::False => Truth::True,
        Truth::Unknown => Truth::Unknown,
    }
}

fn boolean_truth(value: bool) -> Truth {
    if value { Truth::True } else { Truth::False }
}

/// Finds all [`EventNode`]s in `graph` matching `selector`'s map, event layer file, and entity id.
pub fn flag_graph_nodes<'a>(
    graph: &'a FlagGraph,
    selector: &StoryEventSelector,
) -> Vec<&'a EventNode> {
    let layer = selector
        .file
        .strip_suffix(".json")
        .unwrap_or(&selector.file);
    graph
        .nodes
        .iter()
        .filter(|node| {
            node.map_id == selector.map_id
                && node.entity_id == Some(selector.entity_id)
                && node.layer.as_deref() == Some(layer)
        })
        .collect()
}

fn story_flag(flag: &str) -> bool {
    flag.strip_prefix("ScenarioFlag")
        .is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|byte| byte.is_ascii_digit()))
}

fn node_story_flags(node: &EventNode) -> Vec<FlagRequirement> {
    let mut found: IndexMap<String, FlagRequirement> = IndexMap::new();
    for write in &node.writes {
        if !write.value || !story_flag(&write.flag) {
            continue;
        }
        found.insert(
            flag_key(&write.flag, write.index),
            FlagRequirement {
                flag: write.flag.clone(),
                index: write.index,
            },
        );
    }
    let mut values: Vec<FlagRequirement> = found.into_values().collect();
    values.sort_by_key(|requirement| requirement.index);
    values
}

fn positive_flag_requirement(path: &PathCondition) -> Option<FlagRequirement> {
    let (atom_path, wanted_value) = match path.node() {
        PathNode::Atom { .. } => (path, 1_i64),
        PathNode::Not { value } => (value, 0_i64),
        _ => return None,
    };
    let PathNode::Atom {
        condition:
            Condition::Comparison {
                left,
                operator,
                right,
            },
    } = atom_path.node()
    else {
        return None;
    };
    if operator != "=" && operator != "＝" {
        return None;
    }
    let ValueOperand::State {
        state_kind: StateKind::Flag,
        name,
        index,
    } = left
    else {
        return None;
    };
    if !story_flag(name) {
        return None;
    }
    if !matches!(right, ValueOperand::Immediate { value } if *value == wanted_value) {
        return None;
    }
    Some(FlagRequirement {
        flag: name.clone(),
        index: *index,
    })
}

fn requirements(
    path: &PathCondition,
    flags: &FlagState,
    issues: &mut Vec<String>,
) -> Vec<FlagRequirement> {
    if evaluate_path_zero_default(path, flags) == Truth::True {
        return Vec::new();
    }
    match path.node() {
        PathNode::Always => Vec::new(),
        PathNode::Unknown { reason } => {
            issues.push(format!("触发条件无法解析：{reason}"));
            Vec::new()
        }
        PathNode::Not { .. } | PathNode::Atom { .. } => {
            positive_flag_requirement(path).into_iter().collect()
        }
        PathNode::All { values } => values
            .iter()
            .flat_map(|value| requirements(value, flags, issues))
            .collect(),
        PathNode::Any { values } => {
            let possible: Vec<&PathCondition> = values
                .iter()
                .filter(|value| evaluate_path_zero_default(value, flags) != Truth::False)
                .collect();
            if possible.len() == 1 {
                return requirements(possible[0], flags, issues);
            }
            issues.push(
                if possible.is_empty() {
                    "触发条件的所有可选分支都与当前起始旗标矛盾"
                } else {
                    "触发条件有多个可选分支，不能唯一确定前置剧情"
                }
                .to_owned(),
            );
            Vec::new()
        }
    }
}

fn producer_groups(graph: &FlagGraph) -> IndexMap<String, ProducerGroup<'_>> {
    let mut groups: IndexMap<String, ProducerGroup<'_>> = IndexMap::new();
    for node in &graph.nodes {
        for write in &node.writes {
            if !write.value || !story_flag(&write.flag) {
                continue;
            }
            let key = flag_key(&write.flag, write.index);
            let group = groups.entry(key).or_insert_with(|| ProducerGroup {
                flag: write.flag.clone(),
                index: write.index,
                candidates: Vec::new(),
            });
            group.candidates.push(ProducerCandidate {
                node,
                path: all_conditions([node.availability.clone(), write.path.clone()]),
            });
        }
    }
    groups
}

fn predecessor<'a>(
    producers: &'a IndexMap<String, ProducerGroup<'a>>,
    current: &FlagRequirement,
) -> Option<&'a ProducerGroup<'a>> {
    let mut previous: Option<&ProducerGroup<'a>> = None;
    for candidate in producers.values() {
        if candidate.flag != current.flag || candidate.index >= current.index {
            continue;
        }
        if previous.is_none_or(|prev| candidate.index > prev.index) {
            previous = Some(candidate);
        }
    }
    previous
}

fn blocked_by_initial_flags(path: &PathCondition, flags: &FlagState) -> bool {
    let mut memo = HashMap::new();
    blocked_by_initial_flags_memo(path, flags, &mut memo)
}

fn blocked_by_initial_flags_memo(
    path: &PathCondition,
    flags: &FlagState,
    memo: &mut HashMap<*const PathNode, bool>,
) -> bool {
    if let Some(&cached) = memo.get(&path.as_ptr()) {
        return cached;
    }
    let result = if evaluate_path_zero_default(path, flags) != Truth::False {
        false
    } else {
        match path.node() {
            PathNode::Atom { .. } | PathNode::Not { .. } => {
                positive_flag_requirement(path).is_none()
            }
            PathNode::All { values } => values
                .iter()
                .any(|value| blocked_by_initial_flags_memo(value, flags, memo)),
            PathNode::Any { values } => values
                .iter()
                .all(|value| blocked_by_initial_flags_memo(value, flags, memo)),
            PathNode::Always | PathNode::Unknown { .. } => true,
        }
    };
    memo.insert(path.as_ptr(), result);
    result
}

fn needs_unconfirmed_resource(candidate: &ProducerCandidate<'_>, flags: &FlagState) -> bool {
    candidate.node.effects.iter().any(|entry| {
        let consumes_item = matches!(
            entry.effect.payload,
            ScriptEffectPayload::Item {
                operation: ItemOperation::Use,
                ..
            }
        );
        let removes_member = matches!(
            entry.effect.payload,
            ScriptEffectPayload::SysCall {
                meaning: SysCallMeaning::Party {
                    operation: PartyOperation::Leave,
                    ..
                },
                ..
            }
        );
        if !consumes_item && !removes_member {
            return false;
        }
        let path_without_effect =
            all_conditions([candidate.path.clone(), negate(entry.path.clone())]);
        evaluate_path_zero_default(&path_without_effect, flags) == Truth::False
    })
}

fn same_prerequisites(left: &[FlagRequirement], right: &[FlagRequirement]) -> bool {
    let mut left_keys: Vec<String> = left
        .iter()
        .map(|value| flag_key(&value.flag, value.index))
        .collect();
    let mut right_keys: Vec<String> = right
        .iter()
        .map(|value| flag_key(&value.flag, value.index))
        .collect();
    left_keys.sort();
    right_keys.sort();
    left_keys == right_keys
}

fn analyze_candidates<'a>(
    group: &'a ProducerGroup<'a>,
    flags: &FlagState,
    issues: &mut Vec<String>,
    keep_all: bool,
    end_node_id: &str,
) -> CandidateAnalysis<'a> {
    let candidates: Vec<&ProducerCandidate<'a>> = if keep_all {
        group.candidates.iter().collect()
    } else {
        group
            .candidates
            .iter()
            .filter(|candidate| {
                !blocked_by_initial_flags(&candidate.path, flags)
                    && !needs_unconfirmed_resource(candidate, flags)
            })
            .collect()
    };
    let key = flag_key(&group.flag, group.index);
    if candidates.is_empty() {
        issues.push(format!(
            "{key} 的置位者都与本章起始状态矛盾，或置位路径需要无法确认的道具、队员"
        ));
        return CandidateAnalysis {
            nodes: Vec::new(),
            prerequisites: Vec::new(),
            certain: false,
        };
    }

    let mut unique_nodes: IndexMap<&str, &EventNode> = IndexMap::new();
    for candidate in &candidates {
        unique_nodes.insert(candidate.node.id.as_str(), candidate.node);
    }
    let nodes: Vec<&EventNode> = unique_nodes.into_values().collect();

    let end_candidates: Vec<&ProducerCandidate<'a>> = if keep_all {
        candidates
            .iter()
            .copied()
            .filter(|candidate| candidate.node.id == end_node_id)
            .collect()
    } else {
        Vec::new()
    };
    let ready: Vec<&ProducerCandidate<'a>> = candidates
        .iter()
        .copied()
        .filter(|candidate| evaluate_path_zero_default(&candidate.path, flags) == Truth::True)
        .collect();
    let prerequisite_candidates: &[&ProducerCandidate<'a>] = if !end_candidates.is_empty() {
        &end_candidates
    } else if !ready.is_empty() {
        &ready
    } else {
        &candidates
    };

    let mut prerequisites: Vec<Vec<FlagRequirement>> =
        Vec::with_capacity(prerequisite_candidates.len());
    let mut certain = true;
    for candidate in prerequisite_candidates {
        let issue_count = issues.len();
        let found = requirements(&candidate.node.availability, flags, issues);
        if issues.len() != issue_count {
            certain = false;
        }
        prerequisites.push(found);
    }
    let first = prerequisites.first().cloned().unwrap_or_default();
    if prerequisites
        .iter()
        .any(|found| !same_prerequisites(&first, found))
    {
        issues.push(format!("{key} 有多个可达置位者，但它们的前置剧情不唯一"));
        certain = false;
    }

    CandidateAnalysis {
        nodes,
        prerequisites: first,
        certain,
    }
}

fn add_parent<'a>(
    parents: &mut HashMap<String, Vec<&'a EventNode>>,
    key: &str,
    node: &'a EventNode,
) {
    let existing = parents.entry(key.to_owned()).or_default();
    if existing.iter().any(|parent| parent.id == node.id) {
        return;
    }
    existing.push(node);
}

/// Returns one group per required story flag.
///
/// `end` itself is always required, even when its one-shot availability is already true in the
/// starting state. A producer whose flag was already set before the chapter is the recursion
/// boundary. Every write path is an alternative candidate; only candidates compatible with the
/// chapter start contribute prerequisites. The adjacent-flag fallback stops with an issue when no
/// unique, usable candidate chain can be established.
pub fn required_story_events(
    graph: &FlagGraph,
    end: &EventNode,
    initial_flags: &FlagState,
) -> RequiredStoryEvents {
    let producers = producer_groups(graph);
    let mut issues = Vec::new();
    let mut required: IndexMap<String, RequiredStoryEvent> = IndexMap::new();
    let mut visited: HashSet<String> = HashSet::new();
    let mut queue: VecDeque<FlagRequirement> = node_story_flags(end).into();
    let mut parents: HashMap<String, Vec<&EventNode>> = HashMap::new();
    let end_flags: HashSet<String> = queue
        .iter()
        .map(|entry| flag_key(&entry.flag, entry.index))
        .collect();
    let mut minimum: HashMap<String, i64> = HashMap::new();
    for producer in producers.values() {
        if producer.index == 0 {
            continue;
        }
        minimum
            .entry(producer.flag.clone())
            .and_modify(|current| *current = (*current).min(producer.index))
            .or_insert(producer.index);
    }

    while let Some(wanted) = queue.pop_front() {
        let key = flag_key(&wanted.flag, wanted.index);
        if !visited.insert(key.clone()) {
            continue;
        }
        let Some(group) = producers.get(&key) else {
            issues.push(format!("没有事件会设置 {key}"));
            continue;
        };
        if !end_flags.contains(&key) && initial_flags.get(&key).copied().unwrap_or(0) == 1 {
            continue;
        }
        let analysis = analyze_candidates(
            group,
            initial_flags,
            &mut issues,
            end_flags.contains(&key),
            &end.id,
        );
        if analysis.nodes.is_empty() {
            continue;
        }
        required.insert(
            key.clone(),
            RequiredStoryEvent {
                flag: group.flag.clone(),
                index: group.index,
                nodes: analysis.nodes.iter().map(|&node| node.clone()).collect(),
                automatic_before: parents
                    .get(&key)
                    .map(|list| list.iter().map(|&node| node.clone()).collect())
                    .unwrap_or_default(),
            },
        );
        if !analysis.certain {
            continue;
        }
        for prerequisite in &analysis.prerequisites {
            let prerequisite_key = flag_key(&prerequisite.flag, prerequisite.index);
            for &node in &analysis.nodes {
                add_parent(&mut parents, &prerequisite_key, node);
            }
            queue.push_back(prerequisite.clone());
        }
        if !analysis.prerequisites.is_empty()
            || minimum.get(&wanted.flag).copied() == Some(wanted.index)
        {
            continue;
        }
        if let Some(previous) = predecessor(&producers, &wanted)
            && minimum.get(&wanted.flag).copied() != Some(previous.index)
        {
            queue.push_back(FlagRequirement {
                flag: previous.flag.clone(),
                index: previous.index,
            });
        }
    }

    let mut events: Vec<RequiredStoryEvent> = required.into_values().collect();
    events.sort_by(|left, right| {
        locale_compare(&left.flag, &right.flag).then_with(|| left.index.cmp(&right.index))
    });
    let unique_issues: IndexSet<String> = issues.into_iter().collect();

    RequiredStoryEvents {
        events,
        issues: unique_issues.into_iter().collect(),
    }
}

#[cfg(test)]
mod tests {
    use crate::script::bindings::BoundObjectKind;
    use crate::script::cfg::{Condition, PathCondition, StateKind, ValueOperand, always, atom};
    use crate::script::conditions::FlagState;
    use crate::script::effects::{
        EffectOccurrence, ItemOperation, ScriptEffect, ScriptEffectPayload,
    };
    use crate::script::graph::{EventEffect, EventFlagWrite, EventNode, FlagGraph};

    use super::{StoryEventSelector, flag_graph_nodes, required_story_events};

    fn flags(entries: &[(&str, i64)]) -> FlagState {
        entries
            .iter()
            .map(|&(key, value)| (key.to_owned(), value))
            .collect()
    }

    fn needs_flag(index: i64) -> PathCondition {
        atom(Condition::Comparison {
            left: ValueOperand::State {
                state_kind: StateKind::Flag,
                name: "ScenarioFlag1".to_owned(),
                index,
            },
            operator: "＝".to_owned(),
            right: ValueOperand::Immediate { value: 1 },
        })
    }

    fn story_node(
        index: i64,
        availability: PathCondition,
        entity_id: i64,
        effects: Vec<EventEffect>,
    ) -> EventNode {
        EventNode {
            id: format!("10:event:{entity_id}:1,1:0"),
            map_id: 10,
            map_name: "自编地图".to_owned(),
            object_kind: BoundObjectKind::Event,
            object_name: format!("剧情 {entity_id}"),
            cell: Some([1, 1]),
            entity_id: Some(entity_id),
            script_id: entity_id,
            script_name: format!("sc_{entity_id}"),
            script_location: format!("fixture/sc_{entity_id}"),
            layer: Some("ev_story".to_owned()),
            availability,
            effects,
            writes: vec![EventFlagWrite {
                flag: "ScenarioFlag1".to_owned(),
                index,
                value: true,
                path: always(),
                after_battle: false,
                script_name: format!("sc_{entity_id}"),
            }],
            reads: vec![],
        }
    }

    fn fixture() -> FlagGraph {
        let nodes = vec![
            story_node(1, always(), 1, vec![]),
            story_node(2, always(), 2, vec![]),
            story_node(3, needs_flag(2), 3, vec![]),
            story_node(4, always(), 4, vec![]),
        ];
        FlagGraph {
            nodes,
            edges: vec![],
            bindings: vec![],
            issues: vec![],
            layer_stats: vec![],
        }
    }

    #[test]
    fn required_story_follows_explicit_prerequisites_then_main_story_sequence_without_opening() {
        let graph = fixture();
        let end = &graph.nodes[3];
        let result = required_story_events(&graph, end, &FlagState::new());
        assert_eq!(
            result
                .events
                .iter()
                .map(|event| event.index)
                .collect::<Vec<_>>(),
            vec![2, 3, 4]
        );
        assert_eq!(
            result.events[0]
                .automatic_before
                .iter()
                .map(|node| node.script_name.as_str())
                .collect::<Vec<_>>(),
            vec!["sc_3"]
        );
    }

    #[test]
    fn or_condition_eliminates_false_branch_by_initial_flags_and_keeps_unique_branch() {
        let mut graph = fixture();
        graph.nodes[2].availability = PathCondition::any(vec![
            needs_flag(99),
            atom(Condition::Leader { leader_id: 1 }),
        ]);
        let end = graph.nodes[3].clone();

        let result = required_story_events(&graph, &end, &FlagState::new());

        assert!(result.issues.is_empty());
        assert_eq!(
            result
                .events
                .iter()
                .map(|event| event.index)
                .collect::<Vec<_>>(),
            vec![2, 3, 4]
        );
    }

    #[test]
    fn already_satisfied_initial_flag_stops_recursion_and_flag_graph_nodes_matches_layer_and_entity()
     {
        let graph = fixture();
        let matched = flag_graph_nodes(
            &graph,
            &StoryEventSelector {
                map_id: 10,
                file: "ev_story.json".to_owned(),
                entity_id: 4,
            },
        );
        let end = matched.first().copied().expect("end node should match");
        let result = required_story_events(&graph, end, &flags(&[("ScenarioFlag1[2]", 1)]));
        assert_eq!(
            result
                .events
                .iter()
                .map(|event| event.index)
                .collect::<Vec<_>>(),
            vec![3, 4]
        );
    }

    #[test]
    fn multiple_writers_recurse_only_on_already_ready_candidate() {
        let mut graph = fixture();
        graph.nodes = vec![
            story_node(2, needs_flag(1), 20, vec![]),
            story_node(2, needs_flag(99), 21, vec![]),
            story_node(3, needs_flag(2), 3, vec![]),
        ];
        let end = graph.nodes[2].clone();
        let result = required_story_events(&graph, &end, &flags(&[("ScenarioFlag1[1]", 1)]));

        assert_eq!(
            result
                .events
                .iter()
                .map(|event| event.index)
                .collect::<Vec<_>>(),
            vec![2, 3]
        );
        assert_eq!(
            result.events[0]
                .nodes
                .iter()
                .map(|node| node.entity_id)
                .collect::<Vec<_>>(),
            vec![Some(20), Some(21)]
        );
        assert!(result.issues.is_empty());
    }

    #[test]
    fn writer_contradicting_initial_flags_is_excluded_and_reported() {
        let mut graph = fixture();
        graph.nodes = vec![
            story_node(2, PathCondition::not(needs_flag(1)), 2, vec![]),
            story_node(3, needs_flag(2), 3, vec![]),
        ];
        let end = graph.nodes[1].clone();
        let result = required_story_events(&graph, &end, &flags(&[("ScenarioFlag1[1]", 1)]));

        assert_eq!(
            result
                .events
                .iter()
                .map(|event| event.index)
                .collect::<Vec<_>>(),
            vec![3]
        );
        assert!(
            result
                .issues
                .iter()
                .any(|issue| issue.contains("ScenarioFlag1[2]"))
        );
    }

    #[test]
    fn ambiguous_prerequisites_across_candidates_report_issue_instead_of_guessing() {
        let mut graph = fixture();
        graph.nodes = vec![
            story_node(1, always(), 1, vec![]),
            story_node(2, always(), 2, vec![]),
            story_node(3, needs_flag(1), 30, vec![]),
            story_node(3, needs_flag(2), 31, vec![]),
            story_node(4, needs_flag(3), 4, vec![]),
        ];
        let end = graph.nodes[4].clone();
        let result = required_story_events(&graph, &end, &FlagState::new());

        assert_eq!(
            result
                .events
                .iter()
                .map(|event| event.index)
                .collect::<Vec<_>>(),
            vec![3, 4]
        );
        assert!(
            result
                .issues
                .iter()
                .any(|issue| issue.contains("前置剧情不唯一"))
        );
    }

    #[test]
    fn writer_requiring_item_consumption_is_not_treated_as_reachable_required_station() {
        let mut graph = fixture();
        graph.nodes = vec![
            story_node(
                2,
                always(),
                20,
                vec![EventEffect {
                    script_name: "sc_20".to_owned(),
                    script_location: "fixture/sc_20".to_owned(),
                    instruction_index: 1,
                    path: always(),
                    after_battle: false,
                    effect: ScriptEffect {
                        instruction_index: 1,
                        entry_point: 0,
                        segment: "Main".to_owned(),
                        path: always(),
                        occurrence: EffectOccurrence::Unconditional,
                        payload: ScriptEffectPayload::Item {
                            operation: ItemOperation::Use,
                            item_id: Some(57),
                            quantity: Some(1),
                        },
                    },
                }],
            ),
            story_node(3, needs_flag(2), 3, vec![]),
        ];
        let end = graph.nodes[1].clone();
        let result = required_story_events(&graph, &end, &FlagState::new());

        assert_eq!(
            result
                .events
                .iter()
                .map(|event| event.index)
                .collect::<Vec<_>>(),
            vec![3]
        );
        assert!(result.issues.iter().any(|issue| issue.contains("道具")));
    }
}
