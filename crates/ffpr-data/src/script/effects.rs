//! Path-sensitive, conservative summaries of one script.
//!
//! Corresponds to `src/data/script/effects.ts`. Every effect carries its entry segment and path
//! condition; external continuations stay external, and loops/unknown operations remain visible.

use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap, HashSet};

use indexmap::{IndexMap, IndexSet};
use serde::{Deserialize, Serialize};

use super::cfg::{
    Condition, ControlFlowEdge, ControlFlowEdgeKind, PathCondition, PathNode, StateKind,
    ValueOperand, all_conditions, always, any_conditions, build_control_flow, condition_of,
    state_operand,
};
use super::ir::{
    Script, ScriptInstruction, ScriptOperands, integer_operand, real_operand,
    serialize_js_f64_option, string_operand,
};
use super::mnemonics::{MnemonicCategory, classify_mnemonic};
use super::puppets::{PuppetEntity, PuppetProgram, parse_puppet_program, puppet_entity_of};

/// Whether an effect runs unconditionally, conditionally, or under an unknown branch condition.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum EffectOccurrence {
    Unconditional,
    Conditional,
    Unknown,
}

/// Target affected by an entity visibility or layer activation instruction.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum EntityTarget {
    Layer { name: String },
    Player,
    Puppet,
    Mob,
    Unknown { reason: String },
}

/// Parsed payload attached to `SetPuppet`, `ExecPuppet`, and `FinishPuppet` state-change effects.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum PuppetEffect {
    #[serde(rename_all = "camelCase")]
    Bind {
        slot: i64,
        entity: PuppetEntity,
        entry_point: i64,
        program: PuppetProgram,
    },
    Exec {
        #[serde(rename = "async")]
        is_async: bool,
    },
    Finish,
}

/// Party membership change kind for `SysCall`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PartyOperation {
    Join,
    Leave,
}

/// Vehicle mount/dismount operation for `SysCall`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum VehicleOperation {
    Mount,
    Dismount,
}

/// Classified meaning of a `SysCall` engine hook.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum SysCallMeaning {
    Party {
        operation: PartyOperation,
        character: String,
    },
    JobUnlock {
        job: String,
    },
    Vehicle {
        operation: VehicleOperation,
        #[serde(skip_serializing_if = "Option::is_none")]
        vehicle: Option<String>,
    },
    BattleResult,
    NameInput {
        character: String,
    },
    LeaderChange {
        character: String,
    },
    Shop {
        name: String,
    },
    Tutorial {
        topic: String,
    },
    Bestiary {
        entry: String,
    },
    PartySave,
    PartyRestore,
    Presentation {
        name: String,
    },
    Unknown {
        reason: String,
    },
}

/// Inclusive integer bounds for `SetRandomValue`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RandomRange {
    pub minimum: i64,
    pub maximum: i64,
}

/// Item effect operation kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ItemOperation {
    Get,
    Treasure,
    Use,
    Remove,
}

/// Entity effect operation kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum EntityOperation {
    Show,
    Hide,
    ActivateLayer,
    Restore,
}

/// Timer effect operation kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TimerOperation {
    Set,
    Finish,
    Reset,
}

/// Discriminated effect payload flattened into [`ScriptEffect`] when serialized to JSON.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum ScriptEffectPayload {
    FlagWrite {
        flag: ValueOperand,
        value: bool,
    },
    #[serde(rename_all = "camelCase")]
    VariableWrite {
        variable: ValueOperand,
        operator: String,
        value: ValueOperand,
        /// `SetRandomValue`'s inclusive integer bounds; `Calc` leaves this absent.
        #[serde(skip_serializing_if = "Option::is_none")]
        random_range: Option<RandomRange>,
    },
    #[serde(rename_all = "camelCase")]
    MapChange {
        #[serde(skip_serializing_if = "Option::is_none")]
        map_id: Option<i64>,
        #[serde(skip_serializing_if = "Option::is_none")]
        arrival_point: Option<i64>,
        #[serde(skip_serializing_if = "Option::is_none")]
        continuation: Option<String>,
    },
    Battle {
        #[serde(skip_serializing_if = "Option::is_none")]
        group: Option<i64>,
        boss: bool,
        #[serde(skip_serializing_if = "Option::is_none")]
        continuation: Option<String>,
    },
    #[serde(rename_all = "camelCase")]
    Item {
        operation: ItemOperation,
        #[serde(skip_serializing_if = "Option::is_none")]
        item_id: Option<i64>,
        #[serde(skip_serializing_if = "Option::is_none")]
        quantity: Option<i64>,
    },
    Entity {
        operation: EntityOperation,
        target: EntityTarget,
    },
    #[serde(rename_all = "camelCase")]
    Choice {
        #[serde(skip_serializing_if = "Option::is_none")]
        mode: Option<i64>,
        #[serde(skip_serializing_if = "Option::is_none")]
        default_choice: Option<i64>,
    },
    Timer {
        operation: TimerOperation,
        #[serde(skip_serializing_if = "Option::is_none")]
        script: Option<String>,
        #[serde(
            skip_serializing_if = "Option::is_none",
            serialize_with = "serialize_js_f64_option"
        )]
        seconds: Option<f64>,
        #[serde(skip_serializing_if = "Option::is_none")]
        repeating: Option<i64>,
        #[serde(skip_serializing_if = "Option::is_none")]
        enabled: Option<i64>,
    },
    #[serde(rename_all = "camelCase")]
    ScriptChange {
        #[serde(skip_serializing_if = "Option::is_none")]
        script: Option<String>,
        on_trigger: bool,
    },
    SysCall {
        name: String,
        meaning: SysCallMeaning,
    },
    StateChange {
        operation: String,
        operands: ScriptOperands,
        /// `SetPuppet`/`ExecPuppet`/`FinishPuppet` carry their parsed puppet payload here.
        #[serde(skip_serializing_if = "Option::is_none")]
        puppet: Option<PuppetEffect>,
    },
    Message {
        key: String,
        funfare: bool,
    },
    Unknown {
        mnemonic: String,
        reason: String,
    },
}

/// One path-guarded effect discovered in a script.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScriptEffect {
    pub instruction_index: usize,
    pub entry_point: usize,
    pub segment: String,
    pub path: PathCondition,
    pub occurrence: EffectOccurrence,
    #[serde(flatten)]
    pub payload: ScriptEffectPayload,
}

/// Conditional branch site encountered during traversal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConditionSite {
    pub instruction_index: usize,
    pub entry_point: usize,
    pub path: PathCondition,
    pub condition: PathCondition,
    pub targets: Vec<usize>,
}

/// External continuation kind emitted from a script.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ScriptContinuationKind {
    ChangeScript,
    BattleContinuation,
    Timer,
}

/// External script continuation edge summary.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScriptContinuation {
    pub instruction_index: usize,
    pub kind: ScriptContinuationKind,
    pub script: String,
    pub asynchronous: bool,
}

/// Diagnostic category emitted during script summarization.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum AnalysisIssueKind {
    ControlFlow,
    Loop,
    AnalysisLimit,
    UnknownCondition,
    UnknownInstruction,
    UnknownSysCall,
}

/// Diagnostic recording an incomplete or unmapped part of script summarization.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AnalysisIssue {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub instruction_index: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub entry_point: Option<usize>,
    pub kind: AnalysisIssueKind,
    pub reason: String,
}

/// Complete conservative summary of one script.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ScriptSummary {
    pub script: String,
    pub effects: Vec<ScriptEffect>,
    pub conditions: Vec<ConditionSite>,
    pub continuations: Vec<ScriptContinuation>,
    pub issues: Vec<AnalysisIssue>,
    pub complete: bool,
}

struct SegmentContext<'a> {
    entry_point: usize,
    label: &'a str,
}

type ActiveKey = (usize, Vec<usize>);

struct TraversalState {
    index: usize,
    condition: PathCondition,
    returns: Vec<usize>,
    /// Zero-based index of the most recent `Select` on this path, or `-1` before any `Select`.
    select_depth: i64,
    /// Most recently recorded effect key on this path, used to order reconverging branches.
    last_effect_key: Option<String>,
}

enum FrameAction {
    Enter(TraversalState),
    Leave(ActiveKey),
}

const STATE_LIMIT_PER_SEGMENT: usize = 4096;

fn is_state_change_mnemonic(name: &str) -> bool {
    matches!(
        name,
        "AutoSave"
            | "OpenSaveWindow"
            | "AddCondition"
            | "RemoveCondition"
            | "RecoveryHP"
            | "RecoveryMP"
            | "SubtractionHP"
            | "ExecDamageFloor"
            | "SetVehicle"
            | "SwitchVehicleActive"
            | "LoseVehicle"
            | "OnTheVehicle"
            | "AddAirShipRotateChangeTask"
            | "StartAirShipAutoManipulate"
            | "AddAirShipMoveTask"
            | "AddTelepoCache"
            | "RemoveTelepoCache"
            | "RemoveGil"
            | "SetGilTag"
            | "OrganizePartySlot"
            | "ChangePartySlot"
            | "ChangeGpsData"
            | "ChangeMapRenderArea"
            | "SetEventSkipMode"
    )
}

/// Summarizes every segment of `script` into ordered path-guarded effects, conditions,
/// continuations, and analysis issues.
pub fn summarize_script(script: &Script) -> ScriptSummary {
    let flow = build_control_flow(script);
    let edges = group_edges(&flow.edges);
    let mut effects: IndexMap<String, ScriptEffect> = IndexMap::new();
    let mut precedence: HashMap<String, HashSet<String>> = HashMap::new();
    let mut conditions: IndexMap<String, ConditionSite> = IndexMap::new();
    let mut issues: Vec<AnalysisIssue> = flow
        .issues
        .iter()
        .map(|issue| AnalysisIssue {
            instruction_index: Some(issue.instruction_index),
            entry_point: None,
            kind: AnalysisIssueKind::ControlFlow,
            reason: issue.reason.clone(),
        })
        .collect();

    for instruction in &script.instructions {
        if instruction.mnemonic == "SysCall" {
            let name = string_operand(instruction, 0).unwrap_or("");
            let meaning = classify_sys_call(name);
            if matches!(meaning, SysCallMeaning::Unknown { .. }) {
                let display = if name.is_empty() {
                    "（空名字）"
                } else {
                    name
                };
                issues.push(AnalysisIssue {
                    instruction_index: Some(instruction.index),
                    entry_point: None,
                    kind: AnalysisIssueKind::UnknownSysCall,
                    reason: format!("未知的 SysCall：{display}"),
                });
            }
        } else if classify_mnemonic(&instruction.mnemonic) == MnemonicCategory::Unknown {
            issues.push(AnalysisIssue {
                instruction_index: Some(instruction.index),
                entry_point: None,
                kind: AnalysisIssueKind::UnknownInstruction,
                reason: format!("未知指令：{}", instruction.mnemonic),
            });
        }
    }

    let mut visited_entries = HashSet::new();
    for segment in &script.segments {
        if !visited_entries.insert(segment.entry_point) {
            continue;
        }
        let context = SegmentContext {
            entry_point: segment.entry_point,
            label: &segment.label,
        };
        traverse_segment(
            script,
            &edges,
            &context,
            &mut effects,
            &mut precedence,
            &mut conditions,
            &mut issues,
        );
    }

    let complete = issues.is_empty();
    let continuations = flow.edges.iter().filter_map(continuation_of).collect();
    ScriptSummary {
        script: script.name.clone(),
        effects: order_effects(effects, &precedence),
        conditions: conditions.into_values().collect(),
        continuations,
        issues: unique_issues(issues),
        complete,
    }
}

/// Classifies a `SysCall` engine hook name into its structured [`SysCallMeaning`].
pub fn classify_sys_call(name: &str) -> SysCallMeaning {
    if let Some(character) = strip_non_empty_prefix(name, "パーティ加入：") {
        return SysCallMeaning::Party {
            operation: PartyOperation::Join,
            character: character.to_owned(),
        };
    }
    if let Some(character) = strip_non_empty_prefix(name, "パーティ離脱：") {
        return SysCallMeaning::Party {
            operation: PartyOperation::Leave,
            character: character.to_owned(),
        };
    }
    if let Some(job) = strip_non_empty_prefix(name, "ジョブ開放：") {
        return SysCallMeaning::JobUnlock {
            job: job.to_owned(),
        };
    }
    if let Some(vehicle) = strip_non_empty_prefix(name, "乗り物に乗る：") {
        return SysCallMeaning::Vehicle {
            operation: VehicleOperation::Mount,
            vehicle: Some(vehicle.to_owned()),
        };
    }
    if let Some(character) = strip_non_empty_prefix(name, "名前入力：") {
        return SysCallMeaning::NameInput {
            character: character.to_owned(),
        };
    }
    if let Some(character) = strip_non_empty_prefix(name, "操作キャラ変更:") {
        return SysCallMeaning::LeaderChange {
            character: character.to_owned(),
        };
    }
    if let Some(topic) = strip_non_empty_prefix(name, "チュートリアル：") {
        return SysCallMeaning::Tutorial {
            topic: topic.to_owned(),
        };
    }
    if let Some(entry) = strip_non_empty_prefix(name, "図鑑登録：") {
        return SysCallMeaning::Bestiary {
            entry: entry.to_owned(),
        };
    }
    if name == "乗り物から降りる" || name == "乗り物から降りる【アニメ・BGMなし】"
    {
        return SysCallMeaning::Vehicle {
            operation: VehicleOperation::Dismount,
            vehicle: None,
        };
    }
    if name == "戦闘結果取得" {
        return SysCallMeaning::BattleResult;
    }
    if name == "パーティ保存" {
        return SysCallMeaning::PartySave;
    }
    if name == "パーティ復元" {
        return SysCallMeaning::PartyRestore;
    }
    if name.ends_with("：武器屋") || name.ends_with("：防具屋") {
        return SysCallMeaning::Shop {
            name: name.to_owned(),
        };
    }
    if is_presentation_sys_call(name) {
        return SysCallMeaning::Presentation {
            name: name.to_owned(),
        };
    }
    SysCallMeaning::Unknown {
        reason: if name.is_empty() {
            "SysCall 名字为空".to_owned()
        } else {
            format!("未映射的 SysCall 名：{name}")
        },
    }
}

fn strip_non_empty_prefix<'a>(text: &'a str, prefix: &str) -> Option<&'a str> {
    text.strip_prefix(prefix).filter(|rest| !rest.is_empty())
}

/// Iterative DFS matching recursive `traverse`/`followEdge` order identically while avoiding call
/// stack overflow on 4096-step linear segments.
fn traverse_segment(
    script: &Script,
    edges: &HashMap<usize, Vec<&ControlFlowEdge>>,
    context: &SegmentContext<'_>,
    effects: &mut IndexMap<String, ScriptEffect>,
    precedence: &mut HashMap<String, HashSet<String>>,
    conditions: &mut IndexMap<String, ConditionSite>,
    issues: &mut Vec<AnalysisIssue>,
) {
    let mut states_visited = 0usize;
    let mut active: HashSet<ActiveKey> = HashSet::new();
    let mut stack: Vec<FrameAction> = vec![FrameAction::Enter(TraversalState {
        index: context.entry_point,
        condition: always(),
        returns: Vec::new(),
        select_depth: -1,
        last_effect_key: None,
    })];

    while let Some(action) = stack.pop() {
        let state = match action {
            FrameAction::Leave(key) => {
                active.remove(&key);
                continue;
            }
            FrameAction::Enter(state) => state,
        };

        if states_visited >= STATE_LIMIT_PER_SEGMENT {
            issues.push(AnalysisIssue {
                instruction_index: Some(state.index),
                entry_point: Some(context.entry_point),
                kind: AnalysisIssueKind::AnalysisLimit,
                reason: format!(
                    "段 {} 的路径状态超过 {STATE_LIMIT_PER_SEGMENT}，剩余路径按未知处理",
                    context.label
                ),
            });
            continue;
        }
        states_visited += 1;

        let active_key = (state.index, state.returns.clone());
        if active.contains(&active_key) {
            issues.push(AnalysisIssue {
                instruction_index: Some(state.index),
                entry_point: Some(context.entry_point),
                kind: AnalysisIssueKind::Loop,
                reason: format!(
                    "段 {} 在第 {} 条指令形成循环，停止展开这条路径",
                    context.label, state.index
                ),
            });
            continue;
        }

        let Some(instruction) = script.instructions.get(state.index) else {
            issues.push(AnalysisIssue {
                instruction_index: Some(state.index),
                entry_point: Some(context.entry_point),
                kind: AnalysisIssueKind::ControlFlow,
                reason: format!("段 {} 到达不存在的指令 {}", context.label, state.index),
            });
            continue;
        };

        active.insert(active_key.clone());
        stack.push(FrameAction::Leave(active_key));

        let effect_key = record_effect(
            script,
            instruction,
            context,
            &state.condition,
            state.select_depth,
            effects,
        );
        if let (Some(current_key), Some(prev_key)) = (&effect_key, &state.last_effect_key)
            && prev_key != current_key
        {
            precedence
                .entry(prev_key.clone())
                .or_default()
                .insert(current_key.clone());
        }

        let next_select_depth = if instruction.mnemonic == "Select" {
            state.select_depth + 1
        } else {
            state.select_depth
        };
        let next_last_effect_key = effect_key.or(state.last_effect_key);

        let outgoing = edges.get(&state.index).map(Vec::as_slice).unwrap_or(&[]);
        if is_condition(instruction) {
            record_condition(
                instruction,
                context,
                &state.condition,
                outgoing,
                conditions,
                issues,
            );
        }

        let mut next_states = Vec::new();
        for &edge in outgoing {
            if let Some(child) = next_state_for_edge(
                edge,
                &state.condition,
                &state.returns,
                next_select_depth,
                &next_last_effect_key,
            ) {
                next_states.push(child);
            }
        }
        // Push children in reverse so the first outgoing edge is popped and explored first.
        for child in next_states.into_iter().rev() {
            stack.push(FrameAction::Enter(child));
        }
    }
}

fn next_state_for_edge(
    edge: &ControlFlowEdge,
    current_condition: &PathCondition,
    current_returns: &[usize],
    select_depth: i64,
    last_effect_key: &Option<String>,
) -> Option<TraversalState> {
    if edge.kind == ControlFlowEdgeKind::Return {
        let (&target, rest) = current_returns.split_last()?;
        return Some(TraversalState {
            index: target,
            condition: current_condition.clone(),
            returns: rest.to_vec(),
            select_depth,
            last_effect_key: last_effect_key.clone(),
        });
    }
    if !matches!(
        edge.kind,
        ControlFlowEdgeKind::Next
            | ControlFlowEdgeKind::Jump
            | ControlFlowEdgeKind::Branch
            | ControlFlowEdgeKind::Call
    ) {
        return None;
    }
    let target = edge.to?;
    let condition = if let Some(raw_edge_condition) = &edge.condition {
        // 12-15 (task 110): tag each Branch MessageSelection with the Select ordinal on this path
        // so consecutive Selects in one script (e.g. sc_e_0210) do not contradict each other.
        let edge_condition = if select_depth > 0 {
            rewrite_selection_path(raw_edge_condition, select_depth)
        } else {
            raw_edge_condition.clone()
        };
        all_conditions([current_condition.clone(), edge_condition])
    } else {
        current_condition.clone()
    };
    let mut returns = current_returns.to_vec();
    if edge.kind == ControlFlowEdgeKind::Call
        && let Some(return_to) = edge.return_to
    {
        returns.push(return_to);
    }
    Some(TraversalState {
        index: target,
        condition,
        returns,
        select_depth,
        last_effect_key: last_effect_key.clone(),
    })
}

fn record_effect(
    script: &Script,
    instruction: &ScriptInstruction,
    context: &SegmentContext<'_>,
    path: &PathCondition,
    select_depth: i64,
    effects: &mut IndexMap<String, ScriptEffect>,
) -> Option<String> {
    let payload = make_effect_payload(script, instruction, select_depth)?;
    let payload_json = serde_json::to_string(&payload).unwrap_or_default();
    let key = format!(
        "{}:{}:{payload_json}",
        context.entry_point, instruction.index
    );
    if let Some(previous) = effects.get_mut(&key) {
        let merged_path = any_conditions([previous.path.clone(), path.clone()]);
        let occurrence = occurrence_of(&merged_path);
        previous.path = merged_path;
        previous.occurrence = occurrence;
        previous.payload = payload;
    } else {
        let occurrence = occurrence_of(path);
        effects.insert(
            key.clone(),
            ScriptEffect {
                instruction_index: instruction.index,
                entry_point: context.entry_point,
                segment: context.label.to_owned(),
                path: path.clone(),
                occurrence,
                payload,
            },
        );
    }
    Some(key)
}

fn make_effect_payload(
    script: &Script,
    instruction: &ScriptInstruction,
    select_depth: i64,
) -> Option<ScriptEffectPayload> {
    let name = instruction.mnemonic.as_str();
    let first_integer = integer_operand(instruction, 0);
    let first_string = string_operand(instruction, 0);
    let first_non_empty = first_string.filter(|text| !text.is_empty());

    match name {
        "Msg" | "MsgFunfare" => {
            let Some(key) = first_non_empty else {
                return Some(unknown_payload(name, "对话缺少消息键"));
            };
            Some(ScriptEffectPayload::Message {
                key: key.to_owned(),
                funfare: name == "MsgFunfare",
            })
        }
        "SetFlag" | "ResetFlag" => {
            let (Some(flag_name), Some(bit)) = (first_non_empty, first_integer) else {
                return Some(unknown_payload(name, "写旗标缺少类型或位号"));
            };
            Some(ScriptEffectPayload::FlagWrite {
                flag: state_operand(flag_name, bit),
                value: name == "SetFlag",
            })
        }
        "Calc" => {
            let right_name = string_operand(instruction, 2).filter(|text| !text.is_empty());
            let right_value = integer_operand(instruction, 1);
            let (Some(left_name), Some(right_name), Some(left_index), Some(right_value)) =
                (first_non_empty, right_name, first_integer, right_value)
            else {
                return Some(unknown_payload(name, "Calc 的变量或右操作数不完整"));
            };
            let value = if right_name == "imm" {
                ValueOperand::Immediate { value: right_value }
            } else {
                let effective_index = if right_name == "MessageSelection" && select_depth > 0 {
                    select_depth
                } else {
                    right_value
                };
                state_operand(right_name, effective_index)
            };
            Some(ScriptEffectPayload::VariableWrite {
                variable: state_operand(left_name, left_index),
                operator: string_operand(instruction, 1)
                    .unwrap_or("未知运算")
                    .to_owned(),
                value,
                random_range: None,
            })
        }
        "SetRandomValue" => {
            let maximum = integer_operand(instruction, 1);
            let minimum = integer_operand(instruction, 2);
            let (Some(var_name), Some(var_index), Some(maximum), Some(minimum)) =
                (first_non_empty, first_integer, maximum, minimum)
            else {
                return Some(unknown_payload(name, "随机数目标变量或范围不完整"));
            };
            Some(ScriptEffectPayload::VariableWrite {
                variable: state_operand(var_name, var_index),
                operator: "随机数".to_owned(),
                value: ValueOperand::Unknown {
                    name: "随机范围".to_owned(),
                },
                random_range: Some(RandomRange { minimum, maximum }),
            })
        }
        "ChangeMap" => Some(ScriptEffectPayload::MapChange {
            map_id: first_integer,
            arrival_point: integer_operand(instruction, 1),
            continuation: first_non_empty.map(str::to_owned),
        }),
        "Encount" | "EncountBoss" => Some(ScriptEffectPayload::Battle {
            group: first_integer,
            boss: name == "EncountBoss",
            continuation: first_non_empty.map(str::to_owned),
        }),
        "GetItem" | "TreasureBox" | "UseItem" | "RemoveItem" => {
            let operation = match name {
                "GetItem" => ItemOperation::Get,
                "TreasureBox" => ItemOperation::Treasure,
                "UseItem" => ItemOperation::Use,
                _ => ItemOperation::Remove,
            };
            Some(ScriptEffectPayload::Item {
                operation,
                item_id: first_integer,
                quantity: integer_operand(instruction, 1),
            })
        }
        "SetEntities" => {
            let Some(layer_name) = first_non_empty else {
                return Some(unknown_payload(name, "SetEntities 缺少实体层名"));
            };
            Some(ScriptEffectPayload::Entity {
                operation: EntityOperation::ActivateLayer,
                target: EntityTarget::Layer {
                    name: layer_name.to_owned(),
                },
            })
        }
        "Show" | "Hide" => Some(ScriptEffectPayload::Entity {
            operation: if name == "Show" {
                EntityOperation::Show
            } else {
                EntityOperation::Hide
            },
            target: EntityTarget::Puppet,
        }),
        "ShowPlayer" | "HidePlayer" => Some(ScriptEffectPayload::Entity {
            operation: if name == "ShowPlayer" {
                EntityOperation::Show
            } else {
                EntityOperation::Hide
            },
            target: EntityTarget::Player,
        }),
        "HideMob" => Some(ScriptEffectPayload::Entity {
            operation: EntityOperation::Hide,
            target: EntityTarget::Mob,
        }),
        "RestoreMob" => Some(ScriptEffectPayload::Entity {
            operation: EntityOperation::Restore,
            target: EntityTarget::Mob,
        }),
        "Select" => Some(ScriptEffectPayload::Choice {
            mode: first_integer,
            default_choice: integer_operand(instruction, 1),
        }),
        "SetTimer" | "FinishTimer" | "ResetTimer" => Some(ScriptEffectPayload::Timer {
            operation: match name {
                "SetTimer" => TimerOperation::Set,
                "FinishTimer" => TimerOperation::Finish,
                _ => TimerOperation::Reset,
            },
            script: first_non_empty.map(str::to_owned),
            seconds: real_operand(instruction, 0),
            repeating: integer_operand(instruction, 1),
            enabled: first_integer,
        }),
        "ChangeScript" | "ChangeScriptAtOnTrigger" => Some(ScriptEffectPayload::ScriptChange {
            script: first_non_empty.map(str::to_owned),
            on_trigger: name == "ChangeScriptAtOnTrigger",
        }),
        "SetPuppet" => {
            let slot = integer_operand(instruction, 0);
            let entity_id = integer_operand(instruction, 1);
            let entry_point = integer_operand(instruction, 2);
            let (Some(slot), Some(entity_id), Some(entry_point)) = (slot, entity_id, entry_point)
            else {
                return Some(unknown_payload(
                    name,
                    "SetPuppet 缺少轨道、实体或子程序入口",
                ));
            };
            Some(ScriptEffectPayload::StateChange {
                operation: name.to_owned(),
                operands: instruction.operands.clone(),
                puppet: Some(PuppetEffect::Bind {
                    slot,
                    entity: puppet_entity_of(Some(entity_id)),
                    entry_point,
                    program: parse_puppet_program(script, entry_point),
                }),
            })
        }
        "ExecPuppet" => Some(ScriptEffectPayload::StateChange {
            operation: name.to_owned(),
            operands: instruction.operands.clone(),
            puppet: Some(PuppetEffect::Exec {
                is_async: first_integer.unwrap_or(0) != 0,
            }),
        }),
        "FinishPuppet" => Some(ScriptEffectPayload::StateChange {
            operation: name.to_owned(),
            operands: instruction.operands.clone(),
            puppet: Some(PuppetEffect::Finish),
        }),
        "SysCall" => {
            let call_name = first_string.unwrap_or("");
            Some(ScriptEffectPayload::SysCall {
                name: call_name.to_owned(),
                meaning: classify_sys_call(call_name),
            })
        }
        other if is_state_change_mnemonic(other) => Some(ScriptEffectPayload::StateChange {
            operation: other.to_owned(),
            operands: instruction.operands.clone(),
            puppet: None,
        }),
        other if classify_mnemonic(other) == MnemonicCategory::Unknown => {
            Some(unknown_payload(other, "没有该指令的语义映射"))
        }
        _ => None,
    }
}

fn record_condition(
    instruction: &ScriptInstruction,
    context: &SegmentContext<'_>,
    path: &PathCondition,
    outgoing: &[&ControlFlowEdge],
    conditions: &mut IndexMap<String, ConditionSite>,
    issues: &mut Vec<AnalysisIssue>,
) {
    let condition = if instruction.mnemonic == "BranchByPlayerDirection" {
        any_conditions(
            outgoing
                .iter()
                .filter_map(|edge| edge.condition.as_ref().cloned()),
        )
    } else {
        condition_of(instruction)
    };
    if contains_unknown_condition(&condition) {
        issues.push(AnalysisIssue {
            instruction_index: Some(instruction.index),
            entry_point: Some(context.entry_point),
            kind: AnalysisIssueKind::UnknownCondition,
            reason: format!(
                "第 {} 条 {} 的条件无法完整解析",
                instruction.index, instruction.mnemonic
            ),
        });
    }
    let targets: Vec<usize> = outgoing.iter().filter_map(|edge| edge.to).collect();
    let key = format!("{}:{}", context.entry_point, instruction.index);
    if let Some(previous) = conditions.get_mut(&key) {
        previous.path = any_conditions([previous.path.clone(), path.clone()]);
        let mut combined = previous.targets.clone();
        combined.extend(targets);
        previous.targets = unique_numbers(combined);
    } else {
        conditions.insert(
            key,
            ConditionSite {
                instruction_index: instruction.index,
                entry_point: context.entry_point,
                path: path.clone(),
                condition,
                targets: unique_numbers(targets),
            },
        );
    }
}

fn group_edges(edges: &[ControlFlowEdge]) -> HashMap<usize, Vec<&ControlFlowEdge>> {
    let mut groups: HashMap<usize, Vec<&ControlFlowEdge>> = HashMap::new();
    for edge in edges {
        groups.entry(edge.from).or_default().push(edge);
    }
    groups
}

fn continuation_of(edge: &ControlFlowEdge) -> Option<ScriptContinuation> {
    let kind = match edge.kind {
        ControlFlowEdgeKind::ChangeScript => ScriptContinuationKind::ChangeScript,
        ControlFlowEdgeKind::BattleContinuation => ScriptContinuationKind::BattleContinuation,
        ControlFlowEdgeKind::Timer => ScriptContinuationKind::Timer,
        _ => return None,
    };
    let script = edge.script.as_ref().filter(|text| !text.is_empty())?;
    Some(ScriptContinuation {
        instruction_index: edge.from,
        kind,
        script: script.clone(),
        asynchronous: edge.asynchronous.unwrap_or(false),
    })
}

fn occurrence_of(path: &PathCondition) -> EffectOccurrence {
    if contains_unknown_condition(path) {
        EffectOccurrence::Unknown
    } else if matches!(path.node(), PathNode::Always) {
        EffectOccurrence::Unconditional
    } else {
        EffectOccurrence::Conditional
    }
}

fn contains_unknown_condition(path: &PathCondition) -> bool {
    let mut memo = HashMap::new();
    contains_unknown_condition_memo(path, &mut memo)
}

fn contains_unknown_condition_memo(
    path: &PathCondition,
    memo: &mut HashMap<*const PathNode, bool>,
) -> bool {
    if let Some(&cached) = memo.get(&path.as_ptr()) {
        return cached;
    }
    let result = match path.node() {
        PathNode::Always => false,
        PathNode::Unknown { .. } => true,
        PathNode::Atom { condition } => matches!(condition, Condition::Unknown { .. }),
        PathNode::Not { value } => contains_unknown_condition_memo(value, memo),
        PathNode::All { values } | PathNode::Any { values } => values
            .iter()
            .any(|value| contains_unknown_condition_memo(value, memo)),
    };
    memo.insert(path.as_ptr(), result);
    result
}

fn is_condition(instruction: &ScriptInstruction) -> bool {
    matches!(
        instruction.mnemonic.as_str(),
        "Branch"
            | "BranchByPlayerDirection"
            | "BranchByEntityActive"
            | "BranchByLeader"
            | "BranchByOriginalAudioType"
    )
}

fn is_presentation_sys_call(name: &str) -> bool {
    const PREFIXES: &[&str] = &[
        "特殊セピア",
        "BGMテンポ",
        "スタッフロール",
        "エンディングオフセット",
        "エンディング：",
        "エピローグメッセージ",
        "キー入力待ち",
        "UIを",
        "空中要塞爆発：",
        "海設定：",
        "長老の木",
    ];
    PREFIXES.iter().any(|prefix| name.starts_with(prefix))
}

fn unknown_payload(mnemonic: &str, reason: impl Into<String>) -> ScriptEffectPayload {
    ScriptEffectPayload::Unknown {
        mnemonic: mnemonic.to_owned(),
        reason: reason.into(),
    }
}

fn unique_issues(issues: Vec<AnalysisIssue>) -> Vec<AnalysisIssue> {
    let mut seen = IndexSet::new();
    for issue in issues {
        seen.insert(issue);
    }
    seen.into_iter().collect()
}

fn unique_numbers(mut values: Vec<usize>) -> Vec<usize> {
    values.sort_unstable();
    values.dedup();
    values
}

fn rewrite_selection_operand(operand: &ValueOperand, select_index: i64) -> ValueOperand {
    match operand {
        ValueOperand::State {
            state_kind: StateKind::Selection,
            name,
            ..
        } => ValueOperand::State {
            state_kind: StateKind::Selection,
            name: name.clone(),
            index: select_index,
        },
        other => other.clone(),
    }
}

fn rewrite_selection_path(path: &PathCondition, select_index: i64) -> PathCondition {
    let mut memo = HashMap::new();
    rewrite_selection_path_memo(path, select_index, &mut memo)
}

fn rewrite_selection_path_memo(
    path: &PathCondition,
    select_index: i64,
    memo: &mut HashMap<*const PathNode, PathCondition>,
) -> PathCondition {
    if let Some(cached) = memo.get(&path.as_ptr()) {
        return cached.clone();
    }
    let rewritten = match path.node() {
        PathNode::Always | PathNode::Unknown { .. } => path.clone(),
        PathNode::Not { value } => {
            PathCondition::not(rewrite_selection_path_memo(value, select_index, memo))
        }
        PathNode::All { values } => PathCondition::all(
            values
                .iter()
                .map(|value| rewrite_selection_path_memo(value, select_index, memo))
                .collect(),
        ),
        PathNode::Any { values } => PathCondition::any(
            values
                .iter()
                .map(|value| rewrite_selection_path_memo(value, select_index, memo))
                .collect(),
        ),
        PathNode::Atom { condition } => match condition {
            Condition::Comparison {
                left,
                operator,
                right,
            } => PathCondition::atom(Condition::Comparison {
                left: rewrite_selection_operand(left, select_index),
                operator: operator.clone(),
                right: rewrite_selection_operand(right, select_index),
            }),
            _ => path.clone(),
        },
    };
    memo.insert(path.as_ptr(), rewritten.clone());
    rewritten
}

/// 12-15 (task 110): keep reconverging join points after every branch that leads into them.
///
/// DFS insertion order placed `sc_e_0210`'s End (`SetFlag 197`, `ChangeMap 1`) before the second
/// `Select` because the flag-197 fast path visited End first. Kahn's topological sort with
/// discovery-rank tie-breaking preserves existing order on non-reconverging branches while
/// guaranteeing every causal edge runs in script order.
fn order_effects(
    effects: IndexMap<String, ScriptEffect>,
    precedence: &HashMap<String, HashSet<String>>,
) -> Vec<ScriptEffect> {
    let count = effects.len();
    let mut in_degree = vec![0isize; count];
    let mut adjacency = vec![Vec::<usize>::new(); count];

    for (from, targets) in precedence {
        let Some(from_rank) = effects.get_index_of(from) else {
            continue;
        };
        for to in targets {
            let Some(to_rank) = effects.get_index_of(to) else {
                continue;
            };
            adjacency[from_rank].push(to_rank);
            in_degree[to_rank] += 1;
        }
    }

    let mut remaining = vec![true; count];
    let mut remaining_count = count;
    let mut in_ready = vec![false; count];
    let mut ready: BinaryHeap<Reverse<usize>> = BinaryHeap::new();
    for rank in 0..count {
        if in_degree[rank] == 0 {
            in_ready[rank] = true;
            ready.push(Reverse(rank));
        }
    }

    let mut slots: Vec<Option<ScriptEffect>> = effects.into_values().map(Some).collect();
    let mut ordered = Vec::with_capacity(count);
    let mut fallback_cursor = 0usize;

    while remaining_count > 0 {
        let chosen = loop {
            match ready.pop() {
                Some(Reverse(candidate)) if remaining[candidate] => break Some(candidate),
                Some(_) => continue,
                None => break None,
            }
        }
        .or_else(|| {
            while fallback_cursor < count && !remaining[fallback_cursor] {
                fallback_cursor += 1;
            }
            (fallback_cursor < count).then_some(fallback_cursor)
        });

        let Some(chosen) = chosen else {
            break;
        };
        remaining[chosen] = false;
        remaining_count -= 1;
        if let Some(effect) = slots[chosen].take() {
            ordered.push(effect);
        }
        for &next in &adjacency[chosen] {
            if !remaining[next] {
                continue;
            }
            in_degree[next] -= 1;
            if in_degree[next] <= 0 && !in_ready[next] {
                in_ready[next] = true;
                ready.push(Reverse(next));
            }
        }
    }

    ordered
}

#[cfg(test)]
mod tests {
    use super::{
        AnalysisIssueKind, EffectOccurrence, EntityOperation, EntityTarget, RandomRange,
        ScriptContinuationKind, ScriptEffect, ScriptEffectPayload, SysCallMeaning,
        summarize_script,
    };
    use crate::parity::to_canonical_json;
    use crate::script::cfg::{Condition, PathNode, StateKind, ValueOperand, always};
    use crate::script::ir::{
        InstructionType, Script, ScriptInstruction, ScriptOperands, ScriptSegment,
    };
    use crate::script::test_support::fixture_script;

    #[test]
    fn linear_summary_captures_effects_as_unconditional() {
        let summary = summarize_script(&fixture_script("linear"));
        assert!(summary.complete);
        assert!(summary.effects.len() >= 11);
        assert!(
            summary
                .effects
                .iter()
                .all(|effect| effect.occurrence == EffectOccurrence::Unconditional)
        );
        assert_eq!(
            summary
                .effects
                .iter()
                .find(|effect| matches!(effect.payload, ScriptEffectPayload::MapChange { .. })),
            Some(&ScriptEffect {
                instruction_index: 10,
                entry_point: 0,
                segment: "Main".to_owned(),
                path: always(),
                occurrence: EffectOccurrence::Unconditional,
                payload: ScriptEffectPayload::MapChange {
                    map_id: Some(880),
                    arrival_point: Some(4),
                    continuation: Some("sc_spec_arrival".to_owned()),
                },
            })
        );
        let layer = summary.effects.iter().find(|effect| {
            matches!(
                effect.payload,
                ScriptEffectPayload::Entity {
                    operation: EntityOperation::ActivateLayer,
                    ..
                }
            )
        });
        assert!(matches!(
            layer.map(|effect| &effect.payload),
            Some(ScriptEffectPayload::Entity {
                target: EntityTarget::Layer { name },
                ..
            }) if name == "ev_spec_gate"
        ));
        let timer = summary
            .effects
            .iter()
            .find(|effect| matches!(effect.payload, ScriptEffectPayload::Timer { .. }))
            .expect("timer effect should exist");
        match &timer.payload {
            ScriptEffectPayload::Timer {
                seconds, script, ..
            } => {
                assert_eq!(*seconds, Some(2.5));
                assert_eq!(script.as_deref(), Some("sc_spec_timeout"));
            }
            other => panic!("expected Timer payload, got {other:?}"),
        }
    }

    #[test]
    fn set_random_value_preserves_target_variable_and_inclusive_integer_range() {
        let fixture = fixture_script("linear");
        let mut first = fixture.instructions[0].clone();
        first.mnemonic = "SetRandomValue".to_owned();
        first.operands = ScriptOperands {
            i_values: vec![1, 5, 0],
            r_values: Vec::new(),
            s_values: vec!["AreaLocalVariable".to_owned()],
        };
        let summary = summarize_script(&Script {
            name: fixture.name,
            segments: vec![ScriptSegment {
                label: "Main".to_owned(),
                entry_point: 0,
                count: 1,
            }],
            instructions: vec![first],
        });
        match summary.effects.first().map(|effect| &effect.payload) {
            Some(ScriptEffectPayload::VariableWrite { random_range, .. }) => {
                assert_eq!(
                    *random_range,
                    Some(RandomRange {
                        minimum: 0,
                        maximum: 5
                    })
                );
            }
            other => panic!("expected VariableWrite payload, got {other:?}"),
        }
    }

    #[test]
    fn post_terrain_sea_setting_is_presentation_sys_call_not_unknown() {
        let fixture = fixture_script("linear");
        let mut first = fixture.instructions[0].clone();
        first.mnemonic = "SysCall".to_owned();
        first.operands = ScriptOperands {
            i_values: Vec::new(),
            r_values: Vec::new(),
            s_values: vec!["海設定：地形変化後".to_owned()],
        };
        let summary = summarize_script(&Script {
            name: fixture.name,
            segments: vec![ScriptSegment {
                label: "Main".to_owned(),
                entry_point: 0,
                count: 1,
            }],
            instructions: vec![first],
        });
        assert!(matches!(
            summary.effects.first().map(|effect| &effect.payload),
            Some(ScriptEffectPayload::SysCall {
                meaning: SysCallMeaning::Presentation { .. },
                ..
            })
        ));
        assert!(summary.complete);
    }

    #[test]
    fn branch_effects_preserve_true_false_paths_and_right_flag_operand() {
        let summary = summarize_script(&fixture_script("branches"));
        assert!(summary.complete);

        let write = summary
            .effects
            .iter()
            .find(|effect| matches!(effect.payload, ScriptEffectPayload::FlagWrite { .. }))
            .expect("flag-write should exist");
        assert_eq!(write.occurrence, EffectOccurrence::Conditional);
        assert!(matches!(write.path.node(), PathNode::Not { .. }));

        let item = summary
            .effects
            .iter()
            .find(|effect| matches!(effect.payload, ScriptEffectPayload::Item { .. }))
            .expect("item effect should exist");
        assert!(matches!(item.path.node(), PathNode::All { .. }));

        let second = summary
            .conditions
            .iter()
            .find(|condition| condition.instruction_index == 4)
            .expect("condition at instruction 4 should exist");
        match second.condition.node() {
            PathNode::Atom {
                condition: Condition::Comparison { right, .. },
            } => {
                assert_eq!(
                    right,
                    &ValueOperand::State {
                        state_kind: StateKind::Flag,
                        name: "ScenarioFlag2".to_owned(),
                        index: 7,
                    }
                );
            }
            other => panic!("expected comparison with right flag, got {other:?}"),
        }
    }

    #[test]
    fn call_extracts_subroutine_effects_and_keeps_battle_continuation_after_return() {
        let summary = summarize_script(&fixture_script("calls"));
        assert!(summary.complete);

        let writes: Vec<&ScriptEffect> = summary
            .effects
            .iter()
            .filter(|effect| matches!(effect.payload, ScriptEffectPayload::FlagWrite { .. }))
            .collect();
        assert_eq!(writes.len(), 2);
        let mut segments: Vec<&str> = writes
            .iter()
            .map(|effect| effect.segment.as_str())
            .collect();
        segments.sort_unstable();
        assert_eq!(segments, vec!["Main", "Sub"]);

        let battle = summary
            .effects
            .iter()
            .find(|effect| matches!(effect.payload, ScriptEffectPayload::Battle { .. }))
            .expect("battle effect should exist");
        assert_eq!(
            battle.payload,
            ScriptEffectPayload::Battle {
                group: Some(920),
                boss: true,
                continuation: Some("sc_spec_after".to_owned()),
            }
        );
        assert!(summary.continuations.iter().any(|continuation| {
            continuation.kind == ScriptContinuationKind::BattleContinuation
                && continuation.script == "sc_spec_after"
        }));
        assert!(!summary.effects.iter().any(|effect| {
            matches!(effect.payload, ScriptEffectPayload::FlagWrite { .. })
                && effect.occurrence == EffectOccurrence::Conditional
        }));
    }

    #[test]
    fn choice_branch_attaches_selection_comparison_to_sys_call_effects() {
        let summary = summarize_script(&fixture_script("choices"));
        let choice = summary
            .effects
            .iter()
            .find(|effect| matches!(effect.payload, ScriptEffectPayload::Choice { .. }))
            .expect("choice effect should exist");
        assert_eq!(choice.occurrence, EffectOccurrence::Unconditional);

        let calls: Vec<&ScriptEffect> = summary
            .effects
            .iter()
            .filter(|effect| matches!(effect.payload, ScriptEffectPayload::SysCall { .. }))
            .collect();
        assert_eq!(calls.len(), 2);
        assert!(
            calls
                .iter()
                .all(|effect| effect.occurrence == EffectOccurrence::Conditional)
        );

        match summary.conditions.first().map(|site| site.condition.node()) {
            Some(PathNode::Atom {
                condition:
                    Condition::Comparison {
                        left:
                            ValueOperand::State {
                                state_kind: StateKind::Selection,
                                ..
                            },
                        ..
                    },
            }) => {}
            other => panic!("expected MessageSelection comparison, got {other:?}"),
        }
    }

    #[test]
    fn direction_entity_leader_and_audio_branches_preserve_conditions() {
        let summary = summarize_script(&fixture_script("special-branches"));
        assert!(summary.complete);
        assert_eq!(summary.conditions.len(), 4);
        let direction = summary
            .conditions
            .iter()
            .find(|condition| condition.instruction_index == 1)
            .expect("direction condition should exist");
        assert!(matches!(direction.condition.node(), PathNode::Any { .. }));
        assert!(
            summary
                .effects
                .iter()
                .filter(|effect| matches!(effect.payload, ScriptEffectPayload::FlagWrite { .. }))
                .all(|effect| effect.occurrence == EffectOccurrence::Conditional)
        );
    }

    #[test]
    fn unknown_instruction_and_loop_mark_summary_incomplete() {
        let summary = summarize_script(&fixture_script("unknown-loop"));
        assert!(!summary.complete);
        assert!(
            summary
                .issues
                .iter()
                .any(|issue| issue.kind == AnalysisIssueKind::UnknownInstruction)
        );
        assert!(
            summary
                .issues
                .iter()
                .any(|issue| issue.kind == AnalysisIssueKind::Loop)
        );
        assert!(summary.effects.iter().any(|effect| matches!(
            &effect.payload,
            ScriptEffectPayload::Unknown { mnemonic, .. } if mnemonic == "FutureSpin"
        )));
    }

    #[test]
    fn unknown_sys_call_keeps_name_and_marks_unknown() {
        let mut script = fixture_script("choices");
        script.instructions[3].operands.s_values = vec!["未登録の試験操作".to_owned()];
        let summary = summarize_script(&script);
        assert!(!summary.complete);
        assert!(
            summary
                .issues
                .iter()
                .any(|issue| issue.kind == AnalysisIssueKind::UnknownSysCall)
        );
        assert!(summary.effects.iter().any(|effect| matches!(
            &effect.payload,
            ScriptEffectPayload::SysCall {
                meaning: SysCallMeaning::Unknown { .. },
                ..
            }
        )));
    }

    #[test]
    fn consecutive_selects_distinguish_ordinals_and_join_point_orders_after_second_select() {
        let make_inst = |index: usize, mnemonic: &str, i_values: Vec<i64>, s_values: Vec<&str>| {
            ScriptInstruction {
                index,
                label: String::new(),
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
        let summary = summarize_script(&Script {
            name: "sc_two_selects".to_owned(),
            segments: vec![ScriptSegment {
                label: "Main".to_owned(),
                entry_point: 0,
                count: 10,
            }],
            instructions: vec![
                make_inst(0, "Msg", vec![0], vec!["Q1"]),
                make_inst(1, "Select", vec![0, 0], vec![]),
                make_inst(
                    2,
                    "Branch",
                    vec![0, 1, 9],
                    vec!["MessageSelection", "＝", "imm"],
                ),
                make_inst(
                    3,
                    "Branch",
                    vec![197, 1, 8],
                    vec!["ScenarioFlag1", "＝", "imm"],
                ),
                make_inst(4, "Msg", vec![0], vec!["Q2"]),
                make_inst(5, "Select", vec![0, 0], vec![]),
                make_inst(
                    6,
                    "Branch",
                    vec![0, 1, 8],
                    vec!["MessageSelection", "＝", "imm"],
                ),
                make_inst(7, "SetFlag", vec![10], vec!["ScenarioFlag1"]),
                make_inst(8, "SetFlag", vec![20], vec!["ScenarioFlag1"]),
                make_inst(9, "Exit", vec![], vec![]),
            ],
        });

        let second_choice_index = summary.effects.iter().position(|effect| {
            matches!(effect.payload, ScriptEffectPayload::Choice { .. })
                && effect.instruction_index == 5
        });
        let join_flag_index = summary.effects.iter().position(|effect| {
            matches!(effect.payload, ScriptEffectPayload::FlagWrite { .. })
                && effect.instruction_index == 8
        });
        let second_choice_index = second_choice_index.expect("second Select effect should exist");
        let join_flag_index = join_flag_index.expect("join SetFlag effect should exist");
        assert!(
            join_flag_index > second_choice_index,
            "join point effect must appear after second Select"
        );

        let inner_write = summary
            .effects
            .iter()
            .find(|effect| {
                matches!(effect.payload, ScriptEffectPayload::FlagWrite { .. })
                    && effect.instruction_index == 7
            })
            .expect("inner SetFlag effect should exist");
        let serialized_path =
            serde_json::to_string(&inner_write.path).expect("path serialization succeeds");
        assert!(
            serialized_path.contains(r#""name":"MessageSelection","index":0"#),
            "expected first MessageSelection ordinal 0 in {serialized_path}"
        );
        assert!(
            serialized_path.contains(r#""name":"MessageSelection","index":1"#),
            "expected second MessageSelection ordinal 1 in {serialized_path}"
        );
    }

    #[test]
    fn json_shape_matches_ts_flat_effects_null_issues_and_js_numbers() {
        let summary = summarize_script(&fixture_script("puppets"));
        let canonical = to_canonical_json(&summary).expect("canonical JSON succeeds");
        // PuppetProgram.issue must be serialized explicitly as `null`, never omitted.
        assert!(canonical.contains(r#""issue": null"#));
        // ScriptEffect fields must be flattened next to `kind`, `entryPoint`, `instructionIndex`.
        assert!(canonical.contains(r#""kind": "state-change""#));
        assert!(canonical.contains(r#""instructionIndex": 0"#));
        // ExecPuppet uses JS key `"async"`.
        assert!(canonical.contains(r#""async": false"#));

        let round_tripped: super::ScriptSummary =
            serde_json::from_str(&canonical).expect("ScriptSummary round-trips through JSON");
        assert_eq!(round_tripped, summary);
    }
}
