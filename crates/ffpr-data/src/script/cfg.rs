//! Control-flow graph and path-condition primitives for script IR.
//!
//! Corresponds to `src/data/script/cfg.ts`. Local jumps use instruction indices; battle, timer,
//! and script changes are external edges and are never inlined implicitly.

use std::cell::RefCell;
use std::collections::HashSet;
use std::hash::{Hash, Hasher};
use std::rc::Rc;
use std::sync::{Arc, LazyLock};

use serde::ser::SerializeMap;
use serde::{Deserialize, Serialize, Serializer};

use super::ir::{Script, ScriptInstruction, integer_operand, string_operand};

/// Classification of a named game-state reference in script comparisons and writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum StateKind {
    Flag,
    Variable,
    Selection,
    Unknown,
}

/// Value operand used on either side of a script comparison or variable write.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum ValueOperand {
    Immediate {
        value: i64,
    },
    #[serde(rename_all = "camelCase")]
    State {
        state_kind: StateKind,
        name: String,
        index: i64,
    },
    Unknown {
        name: String,
    },
}

/// Atomic branch condition extracted from one conditional script instruction.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum Condition {
    Comparison {
        left: ValueOperand,
        operator: String,
        right: ValueOperand,
    },
    #[serde(rename_all = "camelCase")]
    PlayerDirection {
        target_slot: usize,
    },
    #[serde(rename_all = "camelCase")]
    EntityActive {
        entity_id: i64,
        active: i64,
    },
    #[serde(rename_all = "camelCase")]
    Leader {
        leader_id: i64,
    },
    OriginalAudioType,
    Unknown {
        reason: String,
    },
}

/// Underlying node of a [`PathCondition`] boolean expression DAG.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum PathNode {
    Always,
    Atom { condition: Condition },
    Not { value: PathCondition },
    All { values: Vec<PathCondition> },
    Any { values: Vec<PathCondition> },
    Unknown { reason: String },
}

/// Thread-local interning hook used by parity dumps (`docs/rust-plan.md` §3) so shared
/// [`PathCondition`] handles serialize as `{"$path": "<id>"}` instead of expanding the full DAG.
pub trait PathConditionInterner {
    fn intern(&mut self, path: &PathCondition) -> String;
}

thread_local! {
    static PATH_CONDITION_INTERNER: RefCell<Option<Rc<RefCell<dyn PathConditionInterner>>>> =
        const { RefCell::new(None) };
}

/// Runs `action` with `interner` installed on the current thread so every [`PathCondition`]
/// serialized inside `action` emits `{"$path": "<id>"}` and registers its shallow node.
///
/// The previous hook (if any) is restored unconditionally when `action` finishes or unwinds.
pub fn with_path_condition_interner<R>(
    interner: Rc<RefCell<dyn PathConditionInterner>>,
    action: impl FnOnce() -> R,
) -> R {
    struct Reset(Option<Rc<RefCell<dyn PathConditionInterner>>>);

    impl Drop for Reset {
        fn drop(&mut self) {
            PATH_CONDITION_INTERNER.with(|slot| {
                *slot.borrow_mut() = self.0.take();
            });
        }
    }

    let previous = PATH_CONDITION_INTERNER.with(|slot| slot.borrow_mut().replace(interner));
    let _reset = Reset(previous);
    action()
}

/// Shared handle to a boolean path condition guarding an instruction or effect.
///
/// Cloning only increments the [`Arc`] reference count so large flag-graph effect and read lists
/// sharing one long path do not deep-copy the expression tree.
#[derive(Debug, Clone, Eq, Deserialize)]
#[serde(transparent)]
pub struct PathCondition(Arc<PathNode>);

impl Serialize for PathCondition {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        let interned = PATH_CONDITION_INTERNER.with(|slot| {
            let hook = slot.borrow().as_ref().map(Rc::clone);
            hook.map(|interner| interner.borrow_mut().intern(self))
        });
        if let Some(id) = interned {
            let mut map = serializer.serialize_map(Some(1))?;
            map.serialize_entry("$path", &id)?;
            map.end()
        } else {
            self.0.serialize(serializer)
        }
    }
}

impl PartialEq for PathCondition {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0) || *self.0 == *other.0
    }
}

impl Hash for PathCondition {
    fn hash<H: Hasher>(&self, state: &mut H) {
        self.0.hash(state);
    }
}

static ALWAYS_CONDITION: LazyLock<PathCondition> =
    LazyLock::new(|| PathCondition(Arc::new(PathNode::Always)));

impl PathCondition {
    /// Returns a shared handle to the unconditional [`PathNode::Always`] node.
    pub fn always() -> Self {
        ALWAYS_CONDITION.clone()
    }

    /// Wraps an atomic [`Condition`] into a [`PathCondition`] handle.
    pub fn atom(condition: Condition) -> Self {
        Self(Arc::new(PathNode::Atom { condition }))
    }

    /// Wraps a negated child [`PathCondition`] handle.
    #[allow(clippy::should_implement_trait)]
    pub fn not(value: PathCondition) -> Self {
        Self(Arc::new(PathNode::Not { value }))
    }

    /// Wraps a conjunction of child [`PathCondition`] handles.
    pub fn all(values: Vec<PathCondition>) -> Self {
        Self(Arc::new(PathNode::All { values }))
    }

    /// Wraps a disjunction of child [`PathCondition`] handles.
    pub fn any(values: Vec<PathCondition>) -> Self {
        Self(Arc::new(PathNode::Any { values }))
    }

    /// Wraps an unknown branch condition reason into a [`PathCondition`] handle.
    pub fn unknown(reason: impl Into<String>) -> Self {
        Self(Arc::new(PathNode::Unknown {
            reason: reason.into(),
        }))
    }

    /// Borrows the underlying [`PathNode`].
    pub fn node(&self) -> &PathNode {
        &self.0
    }

    /// Returns the raw pointer identity of the shared [`PathNode`] for DAG memoization.
    pub fn as_ptr(&self) -> *const PathNode {
        Arc::as_ptr(&self.0)
    }

    /// Returns `true` when two handles point to the same underlying [`PathNode`] allocation.
    pub fn ptr_eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }

    /// Returns the current strong reference count of the shared [`PathNode`].
    pub fn strong_count(&self) -> usize {
        Arc::strong_count(&self.0)
    }
}

/// Kind of edge in a script control-flow graph.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ControlFlowEdgeKind {
    Next,
    Jump,
    Branch,
    Call,
    Return,
    Exit,
    ChangeScript,
    TriggerScriptChange,
    BattleContinuation,
    Timer,
    Unknown,
}

/// One directed control-flow edge out of an instruction.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ControlFlowEdge {
    pub from: usize,
    pub kind: ControlFlowEdgeKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub to: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub condition: Option<PathCondition>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub script: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub return_to: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub asynchronous: Option<bool>,
}

/// Diagnostic category for a malformed or dynamic control-flow edge.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ControlFlowIssueKind {
    InvalidTarget,
    MissingTarget,
    DynamicTarget,
}

/// Diagnostic emitted while building a script's control-flow graph.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ControlFlowIssue {
    pub instruction_index: usize,
    pub kind: ControlFlowIssueKind,
    pub reason: String,
}

/// Complete control-flow graph and construction diagnostics for one script.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ControlFlow {
    pub edges: Vec<ControlFlowEdge>,
    pub issues: Vec<ControlFlowIssue>,
}

/// Returns a shared handle to the unconditional path condition.
pub fn always() -> PathCondition {
    PathCondition::always()
}

/// Wraps an atomic [`Condition`] into a [`PathCondition`].
pub fn atom(condition: Condition) -> PathCondition {
    PathCondition::atom(condition)
}

/// Negates a [`PathCondition`], collapsing double negation.
pub fn negate(value: PathCondition) -> PathCondition {
    match value.node() {
        PathNode::Not { value: inner } => inner.clone(),
        _ => PathCondition::not(value),
    }
}

/// Combines conditions with logical AND, flattening one level of `All`, dropping `Always`, and
/// deduplicating while preserving first-seen order.
pub fn all_conditions(values: impl IntoIterator<Item = PathCondition>) -> PathCondition {
    let mut flattened = Vec::new();
    for value in values {
        match value.node() {
            PathNode::All { values: inner } => flattened.extend(inner.iter().cloned()),
            PathNode::Always => {}
            _ => flattened.push(value),
        }
    }
    let filtered = flattened
        .into_iter()
        .filter(|value| !matches!(value.node(), PathNode::Always));
    let mut unique = unique_conditions(filtered);
    match unique.len() {
        0 => always(),
        1 => unique.pop().unwrap_or_else(always),
        _ => PathCondition::all(unique),
    }
}

/// Combines conditions with logical OR, flattening one level of `Any`, short-circuiting to
/// `Always`, and deduplicating while preserving first-seen order.
pub fn any_conditions(values: impl IntoIterator<Item = PathCondition>) -> PathCondition {
    let mut flattened = Vec::new();
    for value in values {
        match value.node() {
            PathNode::Any { values: inner } => flattened.extend(inner.iter().cloned()),
            _ => flattened.push(value),
        }
    }
    if flattened
        .iter()
        .any(|value| matches!(value.node(), PathNode::Always))
    {
        return always();
    }
    let mut unique = unique_conditions(flattened);
    match unique.len() {
        0 => always(),
        1 => unique.pop().unwrap_or_else(always),
        _ => PathCondition::any(unique),
    }
}

/// Builds the intra-script control-flow graph and external continuation edges.
pub fn build_control_flow(script: &Script) -> ControlFlow {
    let mut edges = Vec::new();
    let mut issues = Vec::new();
    let local_targets = branch_jump_targets(script);

    for instruction in &script.instructions {
        let index = instruction.index;
        let next = if index + 1 < script.instructions.len() {
            Some(index + 1)
        } else {
            None
        };
        match instruction.mnemonic.as_str() {
            "Branch" | "BranchByLeader" | "BranchByEntityActive" | "BranchByOriginalAudioType" => {
                add_binary_branch(script, instruction, next, &mut edges, &mut issues);
            }
            "BranchByPlayerDirection" => {
                add_direction_branches(script, instruction, next, &mut edges, &mut issues);
            }
            "Jump" => {
                add_local_edge(
                    script,
                    instruction,
                    integer_operand(instruction, 0),
                    ControlFlowEdgeKind::Jump,
                    &mut edges,
                    &mut issues,
                    None,
                    None,
                );
            }
            "Call" => {
                add_local_edge(
                    script,
                    instruction,
                    integer_operand(instruction, 0),
                    ControlFlowEdgeKind::Call,
                    &mut edges,
                    &mut issues,
                    next,
                    None,
                );
            }
            "Return" => {
                edges.push(simple_edge(index, ControlFlowEdgeKind::Return));
            }
            "Exit" | "GoToTitle" | "ShowHelpAndExit" => {
                edges.push(simple_edge(index, ControlFlowEdgeKind::Exit));
            }
            "ChangeMap" => {
                // 12-15 (task 110): in FFPR scripts, ChangeMap ends the current script; 91 FF5
                // scripts (e.g. sc_20020_to_world, sc_20050_to_20051_1) place the next branch
                // label directly after ChangeMap without Exit. Do not fall through into another
                // branch/jump target.
                if let Some(next_index) = next
                    && local_targets.contains(&(next_index as i64))
                {
                    edges.push(simple_edge(index, ControlFlowEdgeKind::Exit));
                } else {
                    add_next(next, index, &mut edges);
                }
            }
            "ChangeScript" => {
                add_external_edge(
                    instruction,
                    ControlFlowEdgeKind::ChangeScript,
                    &mut edges,
                    &mut issues,
                    false,
                    false,
                );
                add_next(next, index, &mut edges);
            }
            "ChangeScriptAtOnTrigger" => {
                edges.push(ControlFlowEdge {
                    from: index,
                    kind: ControlFlowEdgeKind::TriggerScriptChange,
                    to: None,
                    condition: None,
                    script: None,
                    return_to: None,
                    asynchronous: Some(true),
                });
                issues.push(ControlFlowIssue {
                    instruction_index: index,
                    kind: ControlFlowIssueKind::DynamicTarget,
                    reason: "ChangeScriptAtOnTrigger 的目标要由触发对象绑定确定".to_owned(),
                });
                add_next(next, index, &mut edges);
            }
            "Encount" | "EncountBoss" => {
                add_external_edge(
                    instruction,
                    ControlFlowEdgeKind::BattleContinuation,
                    &mut edges,
                    &mut issues,
                    false,
                    true,
                );
                add_next(next, index, &mut edges);
            }
            "SetTimer" => {
                add_external_edge(
                    instruction,
                    ControlFlowEdgeKind::Timer,
                    &mut edges,
                    &mut issues,
                    true,
                    false,
                );
                add_next(next, index, &mut edges);
            }
            _ => {
                add_next(next, index, &mut edges);
            }
        }
    }

    ControlFlow { edges, issues }
}

/// Parses the binary branch condition of a conditional instruction.
pub fn condition_of(instruction: &ScriptInstruction) -> PathCondition {
    match instruction.mnemonic.as_str() {
        "Branch" => atom(comparison_condition(instruction)),
        "BranchByLeader" => match integer_operand(instruction, 0) {
            Some(leader_id) => atom(Condition::Leader { leader_id }),
            None => unknown_condition("BranchByLeader 缺少队长编号"),
        },
        "BranchByEntityActive" => {
            match (
                integer_operand(instruction, 0),
                integer_operand(instruction, 1),
            ) {
                (Some(entity_id), Some(active)) => {
                    atom(Condition::EntityActive { entity_id, active })
                }
                _ => unknown_condition("BranchByEntityActive 缺少实体编号或状态值"),
            }
        }
        "BranchByOriginalAudioType" => atom(Condition::OriginalAudioType),
        other => unknown_condition(format!("{other} 不是二元条件分支")),
    }
}

/// Classifies a named script state reference (`Flag`, `Variable`, `MessageSelection`, or unknown).
pub(crate) fn state_operand(name: &str, index: i64) -> ValueOperand {
    let lowered = name.to_ascii_lowercase();
    let state_kind = if lowered.contains("flag") {
        StateKind::Flag
    } else if lowered.contains("variable") {
        StateKind::Variable
    } else if name == "MessageSelection" {
        StateKind::Selection
    } else {
        StateKind::Unknown
    };
    ValueOperand::State {
        state_kind,
        name: name.to_owned(),
        index,
    }
}

fn simple_edge(from: usize, kind: ControlFlowEdgeKind) -> ControlFlowEdge {
    ControlFlowEdge {
        from,
        kind,
        to: None,
        condition: None,
        script: None,
        return_to: None,
        asynchronous: None,
    }
}

fn add_binary_branch(
    script: &Script,
    instruction: &ScriptInstruction,
    next: Option<usize>,
    edges: &mut Vec<ControlFlowEdge>,
    issues: &mut Vec<ControlFlowIssue>,
) {
    let target_index = match instruction.mnemonic.as_str() {
        "Branch" => 2,
        "BranchByOriginalAudioType" => 0,
        "BranchByLeader" => 1,
        _ => 2,
    };
    let condition = condition_of(instruction);
    add_local_edge(
        script,
        instruction,
        integer_operand(instruction, target_index),
        ControlFlowEdgeKind::Branch,
        edges,
        issues,
        None,
        Some(condition.clone()),
    );
    if let Some(next_index) = next {
        edges.push(ControlFlowEdge {
            from: instruction.index,
            kind: ControlFlowEdgeKind::Branch,
            to: Some(next_index),
            condition: Some(negate(condition)),
            script: None,
            return_to: None,
            asynchronous: None,
        });
    }
}

fn add_direction_branches(
    script: &Script,
    instruction: &ScriptInstruction,
    next: Option<usize>,
    edges: &mut Vec<ControlFlowEdge>,
    issues: &mut Vec<ControlFlowIssue>,
) {
    for slot in 0..4 {
        let raw_target = integer_operand(instruction, slot);
        let target = if raw_target == Some(0) {
            next.map(|index| index as i64)
        } else {
            raw_target
        };
        add_local_edge(
            script,
            instruction,
            target,
            ControlFlowEdgeKind::Branch,
            edges,
            issues,
            None,
            Some(atom(Condition::PlayerDirection { target_slot: slot })),
        );
    }
}

#[allow(clippy::too_many_arguments)]
fn add_local_edge(
    script: &Script,
    instruction: &ScriptInstruction,
    target: Option<i64>,
    kind: ControlFlowEdgeKind,
    edges: &mut Vec<ControlFlowEdge>,
    issues: &mut Vec<ControlFlowIssue>,
    return_to: Option<usize>,
    condition: Option<PathCondition>,
) {
    let Some(target_value) = target else {
        issues.push(ControlFlowIssue {
            instruction_index: instruction.index,
            kind: ControlFlowIssueKind::MissingTarget,
            reason: format!("{} 缺少目标指令下标", instruction.mnemonic),
        });
        edges.push(simple_edge(instruction.index, ControlFlowEdgeKind::Unknown));
        return;
    };
    let target_usize = usize::try_from(target_value).ok();
    let Some(valid_target) = target_usize.filter(|&index| index < script.instructions.len()) else {
        issues.push(ControlFlowIssue {
            instruction_index: instruction.index,
            kind: ControlFlowIssueKind::InvalidTarget,
            reason: format!(
                "{} 的目标 {} 不在 0..{} 内",
                instruction.mnemonic,
                target_value,
                script.instructions.len() as isize - 1
            ),
        });
        edges.push(simple_edge(instruction.index, ControlFlowEdgeKind::Unknown));
        return;
    };
    edges.push(ControlFlowEdge {
        from: instruction.index,
        kind,
        to: Some(valid_target),
        condition,
        script: None,
        return_to,
        asynchronous: None,
    });
}

fn add_external_edge(
    instruction: &ScriptInstruction,
    kind: ControlFlowEdgeKind,
    edges: &mut Vec<ControlFlowEdge>,
    issues: &mut Vec<ControlFlowIssue>,
    asynchronous: bool,
    optional: bool,
) {
    let target = string_operand(instruction, 0).filter(|text| !text.is_empty());
    let Some(script_name) = target else {
        if optional {
            return;
        }
        issues.push(ControlFlowIssue {
            instruction_index: instruction.index,
            kind: ControlFlowIssueKind::MissingTarget,
            reason: format!("{} 缺少接续脚本名", instruction.mnemonic),
        });
        edges.push(simple_edge(instruction.index, ControlFlowEdgeKind::Unknown));
        return;
    };
    edges.push(ControlFlowEdge {
        from: instruction.index,
        kind,
        to: None,
        condition: None,
        script: Some(script_name.to_owned()),
        return_to: None,
        asynchronous: Some(asynchronous),
    });
}

fn add_next(next: Option<usize>, from: usize, edges: &mut Vec<ControlFlowEdge>) {
    if let Some(to) = next {
        edges.push(ControlFlowEdge {
            from,
            kind: ControlFlowEdgeKind::Next,
            to: Some(to),
            condition: None,
            script: None,
            return_to: None,
            asynchronous: None,
        });
    }
}

fn comparison_condition(instruction: &ScriptInstruction) -> Condition {
    let left_name = string_operand(instruction, 0).filter(|text| !text.is_empty());
    let operator = string_operand(instruction, 1).filter(|text| !text.is_empty());
    let right_name = string_operand(instruction, 2).filter(|text| !text.is_empty());
    let left_index = integer_operand(instruction, 0);
    let right_index = integer_operand(instruction, 1);

    let (Some(left_name), Some(operator), Some(right_name), Some(left_index), Some(right_index)) =
        (left_name, operator, right_name, left_index, right_index)
    else {
        return Condition::Unknown {
            reason: "Branch 的比较类型、运算符或操作数不完整".to_owned(),
        };
    };

    Condition::Comparison {
        left: state_operand(left_name, left_index),
        operator: operator.to_owned(),
        right: if right_name == "imm" {
            ValueOperand::Immediate { value: right_index }
        } else {
            state_operand(right_name, right_index)
        },
    }
}

fn unknown_condition(reason: impl Into<String>) -> PathCondition {
    PathCondition::unknown(reason)
}

fn unique_conditions(values: impl IntoIterator<Item = PathCondition>) -> Vec<PathCondition> {
    let mut iter = values.into_iter();
    let Some(first) = iter.next() else {
        return Vec::new();
    };
    let Some(second) = iter.next() else {
        return vec![first];
    };
    let mut seen_ptrs = HashSet::new();
    let mut seen_values = HashSet::new();
    let mut result = Vec::new();
    for value in [first, second].into_iter().chain(iter) {
        if !seen_ptrs.insert(value.as_ptr()) {
            continue;
        }
        if seen_values.insert(value.clone()) {
            result.push(value);
        }
    }
    result
}

fn branch_jump_targets(script: &Script) -> HashSet<i64> {
    let mut targets = HashSet::new();
    for instruction in &script.instructions {
        match instruction.mnemonic.as_str() {
            "Jump" | "BranchByOriginalAudioType" => {
                if let Some(target) = integer_operand(instruction, 0) {
                    targets.insert(target);
                }
            }
            "BranchByLeader" => {
                if let Some(target) = integer_operand(instruction, 1) {
                    targets.insert(target);
                }
            }
            "Branch" | "BranchByEntityActive" => {
                if let Some(target) = integer_operand(instruction, 2) {
                    targets.insert(target);
                }
            }
            "BranchByPlayerDirection" => {
                for slot in 0..4 {
                    if let Some(target) = integer_operand(instruction, slot)
                        && target != 0
                    {
                        targets.insert(target);
                    }
                }
            }
            _ => {}
        }
    }
    targets
}

#[cfg(test)]
mod tests {
    use super::{
        Condition, ControlFlowEdge, ControlFlowEdgeKind, PathCondition, PathNode, StateKind,
        ValueOperand, all_conditions, always, any_conditions, atom, build_control_flow, negate,
    };
    use crate::script::ir::{
        InstructionType, Script, ScriptInstruction, ScriptOperands, ScriptSegment,
    };
    use crate::script::test_support::fixture_script;

    #[test]
    fn cfg_preserves_branch_true_false_edges_and_right_flag_comparison() {
        let flow = build_control_flow(&fixture_script("branches"));
        let first: Vec<&ControlFlowEdge> = flow
            .edges
            .iter()
            .filter(|edge| edge.from == 1 && edge.kind == ControlFlowEdgeKind::Branch)
            .collect();
        let targets: Vec<Option<usize>> = first.iter().map(|edge| edge.to).collect();
        assert_eq!(targets, vec![Some(4), Some(2)]);
        assert!(matches!(
            first
                .first()
                .and_then(|edge| edge.condition.as_ref())
                .map(PathCondition::node),
            Some(PathNode::Atom { .. })
        ));
        assert!(matches!(
            first
                .get(1)
                .and_then(|edge| edge.condition.as_ref())
                .map(PathCondition::node),
            Some(PathNode::Not { .. })
        ));

        let second = flow
            .edges
            .iter()
            .find(|edge| edge.from == 4 && edge.to == Some(6))
            .expect("second branch edge should exist");
        match second.condition.as_ref().map(PathCondition::node) {
            Some(PathNode::Atom {
                condition: Condition::Comparison { right, .. },
            }) => {
                assert!(matches!(right, ValueOperand::State { .. }));
            }
            other => panic!("expected comparison condition on second Branch, got {other:?}"),
        }
    }

    #[test]
    fn cfg_call_carries_return_site_and_battle_timer_use_external_edges() {
        let flow = build_control_flow(&fixture_script("calls"));
        assert_eq!(
            flow.edges
                .iter()
                .find(|edge| edge.kind == ControlFlowEdgeKind::Call),
            Some(&ControlFlowEdge {
                from: 1,
                kind: ControlFlowEdgeKind::Call,
                to: Some(5),
                condition: None,
                script: None,
                return_to: Some(2),
                asynchronous: None,
            })
        );
        assert_eq!(
            flow.edges
                .iter()
                .find(|edge| edge.kind == ControlFlowEdgeKind::BattleContinuation)
                .and_then(|edge| edge.script.as_deref()),
            Some("sc_spec_after")
        );

        let linear = build_control_flow(&fixture_script("linear"));
        assert_eq!(
            linear
                .edges
                .iter()
                .find(|edge| edge.kind == ControlFlowEdgeKind::Timer),
            Some(&ControlFlowEdge {
                from: 12,
                kind: ControlFlowEdgeKind::Timer,
                to: None,
                condition: None,
                script: Some("sc_spec_timeout".to_owned()),
                return_to: None,
                asynchronous: Some(true),
            })
        );
    }

    #[test]
    fn direction_branch_zero_target_means_next_instruction_not_entry() {
        let flow = build_control_flow(&fixture_script("special-branches"));
        let targets: Vec<Option<usize>> = flow
            .edges
            .iter()
            .filter(|edge| edge.from == 1 && edge.kind == ControlFlowEdgeKind::Branch)
            .map(|edge| edge.to)
            .collect();
        assert_eq!(targets, vec![Some(2), Some(3), Some(2), Some(3)]);
        assert!(flow.issues.is_empty());
    }

    #[test]
    fn change_map_before_branch_target_exits_instead_of_falling_through() {
        let make_inst =
            |index: usize, mnemonic: &str, i_values: Vec<i64>, s_values: Vec<&str>, label: &str| {
                ScriptInstruction {
                    index,
                    label: label.to_owned(),
                    mnemonic: mnemonic.to_owned(),
                    instruction_type: InstructionType::Type1,
                    comment: String::new(),
                    operands: ScriptOperands {
                        i_values,
                        r_values: Vec::new(),
                        s_values: s_values.into_iter().map(str::to_owned).collect(),
                    },
                }
            };
        let script = Script {
            name: "sc_branch_map".to_owned(),
            segments: vec![ScriptSegment {
                label: "Main".to_owned(),
                entry_point: 0,
                count: 5,
            }],
            instructions: vec![
                make_inst(
                    0,
                    "Branch",
                    vec![125, 1, 2],
                    vec!["ScenarioFlag1", "＝", "imm"],
                    "",
                ),
                make_inst(1, "ChangeMap", vec![1, 8], vec![], ""),
                make_inst(2, "Nop", vec![], vec![], "e_125"),
                make_inst(3, "ChangeMap", vec![19, 9], vec![], ""),
                make_inst(4, "Exit", vec![], vec![], ""),
            ],
        };
        let flow = build_control_flow(&script);
        let from_one: Vec<&ControlFlowEdge> =
            flow.edges.iter().filter(|edge| edge.from == 1).collect();
        assert_eq!(
            from_one,
            vec![&ControlFlowEdge {
                from: 1,
                kind: ControlFlowEdgeKind::Exit,
                to: None,
                condition: None,
                script: None,
                return_to: None,
                asynchronous: None,
            }]
        );
    }

    #[test]
    fn shared_path_condition_handle_attaches_long_path_to_100k_records_without_deep_copy() {
        let atoms: Vec<PathCondition> = (0..2_000)
            .map(|index| {
                atom(Condition::Comparison {
                    left: ValueOperand::State {
                        state_kind: StateKind::Flag,
                        name: "ScenarioFlag1".to_owned(),
                        index,
                    },
                    operator: "＝".to_owned(),
                    right: ValueOperand::Immediate { value: 1 },
                })
            })
            .collect();
        let long_path = all_conditions(atoms.iter().cloned());
        assert_eq!(long_path.strong_count(), 1);
        // Combining into `All` kept shared handles to every child atom instead of copying them.
        assert_eq!(atoms[0].strong_count(), 2);

        const RECORD_COUNT: usize = 100_000;
        let records: Vec<PathCondition> = (0..RECORD_COUNT).map(|_| long_path.clone()).collect();
        assert_eq!(long_path.strong_count(), RECORD_COUNT + 1);
        assert!(records[0].ptr_eq(&records[RECORD_COUNT - 1]));
        assert_eq!(records[0], records[RECORD_COUNT - 1]);
        // Combining with `Always` reuses the child handles without duplicating the 2,000 atoms.
        let combined = all_conditions([always(), long_path.clone()]);
        assert_eq!(atoms[0].strong_count(), 3);
        assert_eq!(combined, long_path);

        // Negating and double-negating returns the original handle without allocating a copy.
        let negated = negate(long_path.clone());
        let double_negated = negate(negated);
        assert!(double_negated.ptr_eq(&long_path));

        // JSON shape remains transparently identical to `PathNode`.
        let small = any_conditions([atoms[0].clone(), negate(atoms[1].clone())]);
        let json = serde_json::to_string(&small).expect("serialize PathCondition");
        assert!(json.starts_with(r#"{"kind":"any","values":[{"kind":"atom""#));
        let round_tripped: PathCondition =
            serde_json::from_str(&json).expect("deserialize PathCondition");
        assert_eq!(round_tripped, small);
    }
}
