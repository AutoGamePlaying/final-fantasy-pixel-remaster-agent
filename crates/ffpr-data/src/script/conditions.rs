//! Three-valued flag conditions and formatting helpers used by flag-graph queries.
//!
//! Corresponds to `src/data/script/conditions.ts`.

use std::collections::HashMap;

use indexmap::IndexMap;
use serde::{Deserialize, Serialize};

use crate::export::EntityCondition;

use super::cfg::{Condition, PathCondition, PathNode, StateKind, ValueOperand, atom};
use super::files::locale_compare;

/// Mapping from canonical flag key (`"{flag}[{index}]"`) to its integer value.
pub type FlagState = IndexMap<String, i64>;

/// Three-valued evaluation result for a [`PathCondition`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Truth {
    True,
    False,
    Unknown,
}

/// One flag read reference extracted from a [`PathCondition`].
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FlagRead {
    pub flag: String,
    pub index: i64,
}

/// Formats a canonical flag key (`"{flag}[{index}]"`).
pub fn flag_key(flag: &str, index: i64) -> String {
    format!("{flag}[{index}]")
}

/// Converts one map-export [`EntityCondition`] into an atomic [`PathCondition`].
pub fn condition_of_entity(condition: &EntityCondition) -> PathCondition {
    atom(Condition::Comparison {
        left: ValueOperand::State {
            state_kind: StateKind::Flag,
            name: condition.flag.clone(),
            index: condition.index,
        },
        operator: "＝".to_owned(),
        right: ValueOperand::Immediate {
            value: condition.value,
        },
    })
}

/// Evaluates `path` under three-valued logic against `flags`, memoizing shared [`PathNode`]
/// subgraphs by pointer identity.
pub fn evaluate_path(path: &PathCondition, flags: &FlagState) -> Truth {
    let mut memo = HashMap::new();
    evaluate_path_memo(path, flags, &mut memo)
}

fn evaluate_path_memo(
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
        PathNode::Not { value } => invert(evaluate_path_memo(value, flags, memo)),
        PathNode::All { values } => evaluate_all(values, flags, memo),
        PathNode::Any { values } => evaluate_any(values, flags, memo),
        PathNode::Atom { condition } => evaluate_condition(condition, flags),
    };
    if matches!(
        path.node(),
        PathNode::Not { .. } | PathNode::All { .. } | PathNode::Any { .. }
    ) {
        memo.insert(path.as_ptr(), result);
    }
    result
}

/// Collects every flag comparison operand referenced by `path` in traversal order (preserving
/// duplicates, matching `flagReads` in TS).
pub fn flag_reads(path: &PathCondition) -> Vec<FlagRead> {
    let mut reads = Vec::new();
    collect_flag_reads(path, &mut reads);
    reads
}

fn collect_flag_reads(path: &PathCondition, reads: &mut Vec<FlagRead>) {
    match path.node() {
        PathNode::Always | PathNode::Unknown { .. } => {}
        PathNode::Not { value } => collect_flag_reads(value, reads),
        PathNode::All { values } | PathNode::Any { values } => {
            for value in values {
                collect_flag_reads(value, reads);
            }
        }
        PathNode::Atom { condition } => {
            if let Condition::Comparison { left, right, .. } = condition {
                push_flag_operand(left, reads);
                push_flag_operand(right, reads);
            }
        }
    }
}

/// Formats `flags` as a `localeCompare`-sorted Chinese comma-separated list (`key=value`).
pub fn format_flag_state(flags: &FlagState) -> String {
    let mut entries: Vec<(&str, i64)> = flags
        .iter()
        .map(|(key, &value)| (key.as_str(), value))
        .collect();
    entries.sort_by(|(left, _), (right, _)| locale_compare(left, right));
    entries
        .into_iter()
        .map(|(key, value)| format!("{key}={value}"))
        .collect::<Vec<_>>()
        .join("，")
}

/// Renders a [`PathCondition`] into a human-readable Chinese formula.
pub fn format_path(path: &PathCondition) -> String {
    match path.node() {
        PathNode::Always => "无条件".to_owned(),
        PathNode::Unknown { reason } => format!("未知（{reason}）"),
        PathNode::Not { value } => format!("非（{}）", format_path(value)),
        PathNode::All { values } => values
            .iter()
            .map(|value| format!("（{}）", format_path(value)))
            .collect::<Vec<_>>()
            .join(" 且 "),
        PathNode::Any { values } => values
            .iter()
            .map(|value| format!("（{}）", format_path(value)))
            .collect::<Vec<_>>()
            .join(" 或 "),
        PathNode::Atom { condition } => format_condition(condition),
    }
}

fn evaluate_condition(condition: &Condition, flags: &FlagState) -> Truth {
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

fn format_condition(condition: &Condition) -> String {
    match condition {
        Condition::Comparison {
            left,
            operator,
            right,
        } => format!(
            "{} {operator} {}",
            format_operand(left),
            format_operand(right)
        ),
        Condition::PlayerDirection { target_slot } => format!("玩家朝向分支 {target_slot}"),
        Condition::EntityActive { entity_id, active } => {
            format!("实体 {entity_id} 活动状态={active}")
        }
        Condition::Leader { leader_id } => format!("队长={leader_id}"),
        Condition::OriginalAudioType => "原声音频分支".to_owned(),
        Condition::Unknown { reason } => format!("未知条件（{reason}）"),
    }
}

fn format_operand(operand: &ValueOperand) -> String {
    match operand {
        ValueOperand::Immediate { value } => value.to_string(),
        ValueOperand::State { name, index, .. } => flag_key(name, *index),
        ValueOperand::Unknown { name } => format!("未知操作数 {name}"),
    }
}

fn operand_value(operand: &ValueOperand, flags: &FlagState) -> Option<i64> {
    match operand {
        ValueOperand::Immediate { value } => Some(*value),
        ValueOperand::State {
            state_kind: StateKind::Flag,
            name,
            index,
        } => flags.get(&flag_key(name, *index)).copied(),
        _ => None,
    }
}

fn push_flag_operand(operand: &ValueOperand, reads: &mut Vec<FlagRead>) {
    if let ValueOperand::State {
        state_kind: StateKind::Flag,
        name,
        index,
    } = operand
    {
        reads.push(FlagRead {
            flag: name.clone(),
            index: *index,
        });
    }
}

fn evaluate_all(
    values: &[PathCondition],
    flags: &FlagState,
    memo: &mut HashMap<*const PathNode, Truth>,
) -> Truth {
    let mut unknown = false;
    for value in values {
        match evaluate_path_memo(value, flags, memo) {
            Truth::False => return Truth::False,
            Truth::Unknown => unknown = true,
            Truth::True => {}
        }
    }
    if unknown { Truth::Unknown } else { Truth::True }
}

fn evaluate_any(
    values: &[PathCondition],
    flags: &FlagState,
    memo: &mut HashMap<*const PathNode, Truth>,
) -> Truth {
    let mut unknown = false;
    for value in values {
        match evaluate_path_memo(value, flags, memo) {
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

#[cfg(test)]
mod tests {
    use indexmap::IndexMap;

    use crate::export::EntityCondition;
    use crate::script::cfg::{
        Condition, PathCondition, all_conditions, always, any_conditions, atom, negate,
    };

    use super::{
        FlagRead, FlagState, Truth, condition_of_entity, evaluate_path, flag_key, flag_reads,
        format_flag_state, format_path,
    };

    fn flags(entries: &[(&str, i64)]) -> FlagState {
        entries
            .iter()
            .map(|&(key, value)| (key.to_owned(), value))
            .collect()
    }

    #[test]
    fn evaluates_and_formats_three_valued_flag_conditions() {
        let cond_a = condition_of_entity(&EntityCondition {
            flag: "ScenarioFlag1".to_owned(),
            index: 10,
            value: 1,
        });
        let cond_b = condition_of_entity(&EntityCondition {
            flag: "ScenarioFlag1".to_owned(),
            index: 20,
            value: 0,
        });
        let both = all_conditions([cond_a.clone(), negate(cond_b.clone())]);

        assert_eq!(flag_key("ScenarioFlag1", 10), "ScenarioFlag1[10]");
        assert_eq!(evaluate_path(&always(), &IndexMap::new()), Truth::True);
        assert_eq!(
            evaluate_path(&both, &flags(&[("ScenarioFlag1[10]", 1)])),
            Truth::Unknown
        );
        assert_eq!(
            evaluate_path(&both, &flags(&[("ScenarioFlag1[10]", 0)])),
            Truth::False
        );
        assert_eq!(
            evaluate_path(
                &both,
                &flags(&[("ScenarioFlag1[10]", 1), ("ScenarioFlag1[20]", 1)])
            ),
            Truth::True
        );
        assert_eq!(
            evaluate_path(
                &any_conditions([cond_a.clone(), PathCondition::unknown("x")]),
                &flags(&[("ScenarioFlag1[10]", 1)])
            ),
            Truth::True
        );

        assert_eq!(
            flag_reads(&both),
            vec![
                FlagRead {
                    flag: "ScenarioFlag1".to_owned(),
                    index: 10
                },
                FlagRead {
                    flag: "ScenarioFlag1".to_owned(),
                    index: 20
                },
            ]
        );
        assert_eq!(
            format_flag_state(&flags(
                &[("ScenarioFlag2[1]", 0), ("ScenarioFlag1[10]", 1),]
            )),
            "ScenarioFlag1[10]=1，ScenarioFlag2[1]=0"
        );
        assert_eq!(format_path(&always()), "无条件");
        assert_eq!(
            format_path(&both),
            "（ScenarioFlag1[10] ＝ 1） 且 （非（ScenarioFlag1[20] ＝ 0））"
        );
        assert_eq!(
            format_path(&atom(Condition::OriginalAudioType)),
            "原声音频分支"
        );
    }
}
