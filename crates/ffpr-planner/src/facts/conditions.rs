//! Condition simplification for the chapter fact sheet.
//!
//! Corresponds to `src/planner/facts/conditions.ts` (`docs/migration-plan.md` §2 principle 4;
//! `docs/rust-plan.md` §2). The data layer keeps the script's exact condition tree; the model only
//! needs a short, equivalent form. This module folds duplicate terms (including `flag != 1` versus
//! `not(flag = 1)`), drops a term implied by another one in the same all/any, flattens nested
//! groups and renders operators without the original spacing.

use std::collections::{HashMap, HashSet};

use ffpr_data::{
    Condition, PathCondition, PathNode, StateKind, ValueOperand, always, atom, format_path,
};

fn canonical_operator(operator: &str) -> &str {
    match operator {
        "=" | "＝" => "＝",
        "!=" | "≠" => "≠",
        "<" | "＜" => "＜",
        ">" | "＞" => "＞",
        "<=" | "≤" => "≤",
        ">=" | "≥" => "≥",
        other => other,
    }
}

/// Mirrors `invertOperator` in `src/planner/facts/conditions.ts` verbatim.
///
/// Note: in TypeScript, `＝` and `≠` are swapped here (likely a bug when flipping
/// `immediate = flag` to `flag op immediate`), preserved for exact parity until reviewed.
fn invert_operator(operator: &str) -> &str {
    match canonical_operator(operator) {
        "＝" => "≠",
        "≠" => "＝",
        "＜" => "＞",
        "＞" => "＜",
        "≤" => "≥",
        "≥" => "≤",
        _ => operator,
    }
}

fn flag_operand(operand: &ValueOperand) -> Option<(&str, i64)> {
    match operand {
        ValueOperand::State {
            state_kind: StateKind::Flag,
            name,
            index,
        } => Some((name.as_str(), *index)),
        _ => None,
    }
}

struct FlagComparison {
    flag: String,
    operator: String,
    value: i64,
}

/// A comparison of one flag with an immediate, with the flag always on the left.
fn comparison_of(condition: &Condition) -> Option<FlagComparison> {
    let Condition::Comparison {
        left,
        operator,
        right,
    } = condition
    else {
        return None;
    };
    if let (Some((name, index)), ValueOperand::Immediate { value }) = (flag_operand(left), right) {
        return Some(FlagComparison {
            flag: format!("{name}[{index}]"),
            operator: canonical_operator(operator).to_owned(),
            value: *value,
        });
    }
    if let (ValueOperand::Immediate { value }, Some((name, index))) = (left, flag_operand(right)) {
        return Some(FlagComparison {
            flag: format!("{name}[{index}]"),
            operator: invert_operator(operator).to_owned(),
            value: *value,
        });
    }
    None
}

fn comparison_key(comparison: &FlagComparison) -> String {
    // `x != v` means exactly `not(x = v)`, so both spellings share one key.
    if comparison.operator == "≠" {
        format!("not({}＝{})", comparison.flag, comparison.value)
    } else {
        format!(
            "{}{}{}",
            comparison.flag, comparison.operator, comparison.value
        )
    }
}

/// A canonical key: `flag[1]≠1` and `not(flag[1]＝1)` get the same key.
fn path_key(path: &PathCondition) -> String {
    match path.node() {
        PathNode::Always => "true".to_owned(),
        PathNode::Unknown { reason } => format!("unknown:{reason}"),
        PathNode::Atom { condition } => match comparison_of(condition) {
            Some(comparison) => comparison_key(&comparison),
            None => {
                let encoded = serde_json::to_string(condition).unwrap_or_default();
                format!("atom:{encoded}")
            }
        },
        PathNode::Not { value } => format!("not({})", path_key(value)),
        PathNode::All { values } => {
            let mut keys: Vec<String> = values.iter().map(path_key).collect();
            keys.sort_by(|left, right| left.encode_utf16().cmp(right.encode_utf16()));
            format!("all({})", keys.join(","))
        }
        PathNode::Any { values } => {
            let mut keys: Vec<String> = values.iter().map(path_key).collect();
            keys.sort_by(|left, right| left.encode_utf16().cmp(right.encode_utf16()));
            format!("any({})", keys.join(","))
        }
    }
}

struct AtomInfo {
    flag: String,
    value: i64,
    /// True for `flag != value` / `not(flag = value)`.
    negative: bool,
}

fn atom_info(path: &PathCondition) -> Option<AtomInfo> {
    match path.node() {
        PathNode::Atom { condition } => {
            let comparison = comparison_of(condition)?;
            if comparison.operator == "＝" {
                Some(AtomInfo {
                    flag: comparison.flag,
                    value: comparison.value,
                    negative: false,
                })
            } else if comparison.operator == "≠" {
                Some(AtomInfo {
                    flag: comparison.flag,
                    value: comparison.value,
                    negative: true,
                })
            } else {
                None
            }
        }
        PathNode::Not { value } => {
            let PathNode::Atom { condition } = value.node() else {
                return None;
            };
            let comparison = comparison_of(condition)?;
            if comparison.operator == "＝" {
                Some(AtomInfo {
                    flag: comparison.flag,
                    value: comparison.value,
                    negative: true,
                })
            } else if comparison.operator == "≠" {
                Some(AtomInfo {
                    flag: comparison.flag,
                    value: comparison.value,
                    negative: false,
                })
            } else {
                None
            }
        }
        _ => None,
    }
}

/// `left` logically implies `right` for two comparisons of the same flag.
fn implies(left: &AtomInfo, right: &AtomInfo) -> bool {
    if left.flag != right.flag {
        return false;
    }
    if left.negative {
        return right.negative && left.value == right.value;
    }
    if right.negative {
        return left.value != right.value;
    }
    left.value == right.value
}

fn dedupe(values: Vec<PathCondition>) -> Vec<PathCondition> {
    let mut seen = HashSet::new();
    values
        .into_iter()
        .filter(|value| seen.insert(path_key(value)))
        .collect()
}

#[derive(Clone, Copy)]
enum ReduceKind {
    All,
    Any,
}

/// In an `all`, a term implied by another is redundant; in an `any`, a term that implies another
/// is redundant because the weaker one already covers it.
fn reduce(values: Vec<PathCondition>, kind: ReduceKind) -> Vec<PathCondition> {
    let unique = dedupe(values);
    let infos: Vec<Option<AtomInfo>> = unique.iter().map(atom_info).collect();
    let mut kept = Vec::with_capacity(unique.len());
    for (index, value) in unique.into_iter().enumerate() {
        let Some(own) = infos[index].as_ref() else {
            kept.push(value);
            continue;
        };
        let redundant = infos.iter().enumerate().any(|(other_index, other)| {
            if index == other_index {
                return false;
            }
            let Some(info) = other.as_ref() else {
                return false;
            };
            match kind {
                ReduceKind::All => implies(info, own),
                ReduceKind::Any => implies(own, info),
            }
        });
        if !redundant {
            kept.push(value);
        }
    }
    kept
}

fn simplify_all(
    values: &[PathCondition],
    memo: &mut HashMap<*const PathNode, PathCondition>,
) -> PathCondition {
    let mut flat = Vec::new();
    for value in values {
        let simplified = simplify_path_memo(value, memo);
        match simplified.node() {
            PathNode::Always => continue,
            PathNode::All { values: inner } => flat.extend(inner.iter().cloned()),
            _ => flat.push(simplified),
        }
    }
    let mut unique = reduce(flat, ReduceKind::All);
    match unique.len() {
        0 => always(),
        1 => unique.pop().unwrap_or_else(always),
        _ => PathCondition::all(unique),
    }
}

fn simplify_any(
    values: &[PathCondition],
    memo: &mut HashMap<*const PathNode, PathCondition>,
) -> PathCondition {
    let mut flat = Vec::new();
    for value in values {
        let simplified = simplify_path_memo(value, memo);
        match simplified.node() {
            PathNode::Always => return always(),
            PathNode::Any { values: inner } => flat.extend(inner.iter().cloned()),
            _ => flat.push(simplified),
        }
    }
    let mut unique = reduce(flat, ReduceKind::Any);
    match unique.len() {
        0 => PathCondition::unknown("条件为空"),
        1 => unique
            .pop()
            .unwrap_or_else(|| PathCondition::unknown("条件为空")),
        _ => PathCondition::any(unique),
    }
}

fn simplify_path_memo(
    path: &PathCondition,
    memo: &mut HashMap<*const PathNode, PathCondition>,
) -> PathCondition {
    let ptr = path.as_ptr();
    if let Some(cached) = memo.get(&ptr) {
        return cached.clone();
    }
    let result = match path.node() {
        PathNode::Always | PathNode::Unknown { .. } | PathNode::Atom { .. } => path.clone(),
        PathNode::Not { value } => {
            let simplified = simplify_path_memo(value, memo);
            match simplified.node() {
                PathNode::Not { value: inner } => inner.clone(),
                _ => PathCondition::not(simplified),
            }
        }
        PathNode::All { values } => simplify_all(values, memo),
        PathNode::Any { values } => simplify_any(values, memo),
    };
    if matches!(
        path.node(),
        PathNode::Not { .. } | PathNode::All { .. } | PathNode::Any { .. }
    ) {
        memo.insert(ptr, result.clone());
    }
    result
}

/// Flatten, drop repeated or implied terms and collapse one-element groups.
pub fn simplify_path(path: &PathCondition) -> PathCondition {
    let mut memo = HashMap::new();
    simplify_path_memo(path, &mut memo)
}

fn operand_text(operand: &ValueOperand) -> String {
    match operand {
        ValueOperand::Immediate { value } => value.to_string(),
        ValueOperand::State { name, index, .. } => format!("{name}[{index}]"),
        ValueOperand::Unknown { name } => name.clone(),
    }
}

fn atom_text(condition: &Condition) -> String {
    match condition {
        Condition::Comparison {
            left,
            operator,
            right,
        } => format!(
            "{}{}{}",
            operand_text(left),
            canonical_operator(operator),
            operand_text(right)
        ),
        _ => format_path(&atom(condition.clone())),
    }
}

/// Short Chinese text: no spaces around operators and only necessary parentheses per term.
pub fn format_path_short(path: &PathCondition) -> String {
    match path.node() {
        PathNode::Always => "无条件".to_owned(),
        PathNode::Unknown { reason } => format!("未知（{reason}）"),
        PathNode::Atom { condition } => atom_text(condition),
        PathNode::Not { value } => {
            let inner = format_path_short(value);
            if matches!(value.node(), PathNode::Atom { .. }) {
                format!("非{inner}")
            } else {
                format!("非（{inner}）")
            }
        }
        PathNode::All { values } => values
            .iter()
            .map(|value| {
                let text = format_path_short(value);
                if matches!(value.node(), PathNode::Any { .. }) {
                    format!("（{text}）")
                } else {
                    text
                }
            })
            .collect::<Vec<_>>()
            .join(" 且 "),
        PathNode::Any { values } => values
            .iter()
            .map(|value| {
                let text = format_path_short(value);
                if matches!(value.node(), PathNode::All { .. }) {
                    format!("（{text}）")
                } else {
                    text
                }
            })
            .collect::<Vec<_>>()
            .join(" 或 "),
    }
}

#[cfg(test)]
mod tests {
    use ffpr_data::{
        Condition, FlagState, PathCondition, PathNode, StateKind, ValueOperand, atom, evaluate_path,
    };

    use super::{format_path_short, simplify_path};

    fn flag(index: i64) -> ValueOperand {
        ValueOperand::State {
            state_kind: StateKind::Flag,
            name: "ScenarioFlag1".to_owned(),
            index,
        }
    }

    fn equals(index: i64, value: i64) -> PathCondition {
        atom(Condition::Comparison {
            left: flag(index),
            operator: "＝".to_owned(),
            right: ValueOperand::Immediate { value },
        })
    }

    fn not_equals(index: i64, value: i64) -> PathCondition {
        atom(Condition::Comparison {
            left: flag(index),
            operator: "≠".to_owned(),
            right: ValueOperand::Immediate { value },
        })
    }

    fn not(value: PathCondition) -> PathCondition {
        PathCondition::not(value)
    }

    fn flag_state(entries: &[(&str, i64)]) -> FlagState {
        entries
            .iter()
            .map(|&(key, value)| (key.to_owned(), value))
            .collect()
    }

    #[test]
    fn dedupes_equals_zero_and_not_equals_one_preserving_evaluation() {
        let states = [
            flag_state(&[("ScenarioFlag1[24]", 0)]),
            flag_state(&[("ScenarioFlag1[24]", 1)]),
            flag_state(&[("ScenarioFlag1[24]", 2)]),
        ];
        let original =
            PathCondition::all(vec![equals(24, 0), not(equals(24, 1)), not_equals(24, 1)]);
        let simplified = simplify_path(&original);
        assert!(matches!(simplified.node(), PathNode::Atom { .. }));
        for flags in &states {
            assert_eq!(
                evaluate_path(&simplified, flags),
                evaluate_path(&original, flags)
            );
        }
        assert!(format_path_short(&simplified).len() < format_path_short(&original).len());
    }

    #[test]
    fn merges_equals_one_and_not_equals_zero_into_one_atom() {
        let states = [
            flag_state(&[("ScenarioFlag1[24]", 0)]),
            flag_state(&[("ScenarioFlag1[24]", 1)]),
            flag_state(&[("ScenarioFlag1[24]", 2)]),
        ];
        let original = PathCondition::any(vec![equals(24, 1), not_equals(24, 0), equals(24, 1)]);
        let simplified = simplify_path(&original);
        assert!(matches!(simplified.node(), PathNode::Atom { .. }));
        for flags in &states {
            assert_eq!(
                evaluate_path(&simplified, flags),
                evaluate_path(&original, flags)
            );
        }
    }

    #[test]
    fn flattens_nested_all_any_and_drops_double_negation_preserving_evaluation() {
        let original = PathCondition::all(vec![
            PathCondition::all(vec![equals(1, 1), not(not(equals(2, 1)))]),
            PathCondition::any(vec![equals(1, 1), equals(3, 1)]),
        ]);
        let simplified = simplify_path(&original);
        let samples = [
            flag_state(&[
                ("ScenarioFlag1[1]", 1),
                ("ScenarioFlag1[2]", 1),
                ("ScenarioFlag1[3]", 0),
            ]),
            flag_state(&[
                ("ScenarioFlag1[1]", 1),
                ("ScenarioFlag1[2]", 0),
                ("ScenarioFlag1[3]", 1),
            ]),
            flag_state(&[
                ("ScenarioFlag1[1]", 0),
                ("ScenarioFlag1[2]", 1),
                ("ScenarioFlag1[3]", 1),
            ]),
        ];
        for flags in &samples {
            assert_eq!(
                evaluate_path(&simplified, flags),
                evaluate_path(&original, flags)
            );
        }
    }

    #[test]
    fn short_text_omits_operator_spaces_and_keeps_only_necessary_parens() {
        let path = PathCondition::all(vec![
            equals(24, 0),
            PathCondition::any(vec![equals(1, 1), equals(2, 1)]),
        ]);
        assert_eq!(
            format_path_short(&path),
            "ScenarioFlag1[24]＝0 且 （ScenarioFlag1[1]＝1 或 ScenarioFlag1[2]＝1）"
        );
    }
}
