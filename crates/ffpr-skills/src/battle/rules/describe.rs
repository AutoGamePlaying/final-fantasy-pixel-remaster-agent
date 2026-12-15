//! Chinese for the sidebar (battle strategy plan §6): expressions, rules, reactions and whole
//! strategies. Pure formatting; the expressions are parsed with the same parser the evaluator
//! uses, so a phrase and its meaning cannot drift apart.
//!
//! ```text
//! describe("ally.any(hp_pct < 50)")   // `有同伴 HP 低于 50%`
//! describe("enemy(9001).alive")        // `编号 9001 的敌人还在`
//! ```
//!
//! Corresponds to `src/skills/battle/rules/describe.ts` (`docs/migration-plan.md` §6 M5).

use ffpr_data::shared::format_js_number;

use super::expr::{
    CompareOp, Expression, ExpressionError, NumericAttribute, PathExpression, PathHead, PathMember,
    PredicateKind, RankKind, UnitMethodKind, UnitSelector, ValueKind, parse_expression,
};
use super::strategy::parse_action;
use super::types::{Side, Strategy, StrategyPhase, StrategyReaction, StrategyRule};

fn is_js_whitespace(ch: char) -> bool {
    ch.is_whitespace() || ch == '\u{FEFF}'
}

fn js_trim(input: &str) -> &str {
    input.trim_matches(is_js_whitespace)
}

fn starts_with_ascii_alnum(text: &str) -> bool {
    text.chars()
        .next()
        .is_some_and(|ch| ch.is_ascii_alphanumeric())
}

fn ends_with_ascii_alnum(text: &str) -> bool {
    text.chars()
        .next_back()
        .is_some_and(|ch| ch.is_ascii_alphanumeric())
}

fn operator_word(op: CompareOp) -> &'static str {
    match op {
        CompareOp::Lt => "低于",
        CompareOp::Le => "不高于",
        CompareOp::Eq => "等于",
        CompareOp::Ne => "不等于",
        CompareOp::Gt => "高于",
        CompareOp::Ge => "不低于",
    }
}

fn counting_operator_word(op: CompareOp) -> &'static str {
    match op {
        CompareOp::Lt => "小于",
        CompareOp::Le => "不多于",
        CompareOp::Eq => "等于",
        CompareOp::Ne => "不等于",
        CompareOp::Gt => "大于",
        CompareOp::Ge => "不少于",
    }
}

fn property_text(property: &str) -> &str {
    match property {
        "hp" => "HP",
        "max_hp" => "最大 HP",
        "hp_pct" => "HP 百分比",
        "mp" => "MP",
        "max_mp" => "最大 MP",
        "mp_pct" => "MP 百分比",
        "id" => "编号",
        "name" => "名字",
        _ => property,
    }
}

fn attribute_text(attribute: NumericAttribute) -> &'static str {
    match attribute {
        NumericAttribute::Hp => "HP",
        NumericAttribute::MaxHp => "最大 HP",
        NumericAttribute::HpPct => "HP 百分比",
        NumericAttribute::Mp => "MP",
        NumericAttribute::MaxMp => "最大 MP",
        NumericAttribute::MpPct => "MP 百分比",
        NumericAttribute::Id => "编号",
    }
}

fn status_text(status: &str) -> &str {
    match status {
        "毒" => "中毒",
        _ => status,
    }
}

/// Adds a space only when the next word is empty or starts with a Latin letter or digit (`HP`, `MP`).
fn join_left(left: &str, right: &str) -> String {
    let sep = if right.is_empty() || starts_with_ascii_alnum(right) {
        " "
    } else {
        ""
    };
    format!("{left}{sep}{right}")
}

fn possessive(label: &str, property: &str) -> String {
    if label.is_empty() {
        return property.to_owned();
    }
    if label == "自己" || label == "首领" {
        return format!("{label} {property}");
    }
    format!("{label}的{property}")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SubjectKind {
    Unit,
    Set,
    All,
}

#[derive(Debug, Clone)]
struct Subject {
    label: String,
    noun: String,
    side: Side,
    kind: SubjectKind,
}

fn head_subject(head: &PathHead) -> Option<Subject> {
    match head {
        PathHead::SelfUnit => Some(Subject {
            label: "自己".to_owned(),
            noun: "自己".to_owned(),
            side: Side::Ally,
            kind: SubjectKind::Unit,
        }),
        PathHead::Side(Side::Ally) => Some(Subject {
            label: "同伴".to_owned(),
            noun: "同伴".to_owned(),
            side: Side::Ally,
            kind: SubjectKind::Set,
        }),
        PathHead::Side(Side::Enemy) => Some(Subject {
            label: "敌人".to_owned(),
            noun: "敌人".to_owned(),
            side: Side::Enemy,
            kind: SubjectKind::Set,
        }),
        PathHead::Unit { side, selector } => {
            let noun = match side {
                Side::Ally => "同伴",
                Side::Enemy => "敌人",
            };
            let label = match selector {
                UnitSelector::Name(name) => name.clone(),
                UnitSelector::Id(id) => format!("编号 {id} 的{noun}"),
            };
            Some(Subject {
                label,
                noun: noun.to_owned(),
                side: *side,
                kind: SubjectKind::Unit,
            })
        }
        PathHead::Predicate => Some(Subject {
            label: String::new(),
            noun: String::new(),
            side: Side::Ally,
            kind: SubjectKind::Unit,
        }),
        PathHead::Item { .. } | PathHead::Turn | PathHead::Battle => None,
    }
}

fn produces_unit(member: &PathMember) -> bool {
    match member {
        PathMember::Rank { .. } => true,
        PathMember::Predicate {
            name: PredicateKind::First,
            ..
        } => true,
        PathMember::Property { name } => name == "boss" || name == "all",
        _ => false,
    }
}

fn bare_property(expression: &Expression, name: &str) -> bool {
    matches!(
        expression,
        Expression::Path(path)
            if path.head == PathHead::Predicate
                && path.members.len() == 1
                && matches!(&path.members[0], PathMember::Property { name: prop } if prop == name)
    )
}

fn first_label(predicate: &Expression, noun: &str) -> String {
    let suffix = if noun.is_empty() { "单位" } else { noun };
    if let Expression::Not(operand) = predicate
        && bare_property(operand, "alive")
    {
        return format!("倒下的{suffix}");
    }
    if let Expression::Path(path) = predicate
        && path.head == PathHead::Predicate
        && path.members.len() == 1
        && let PathMember::UnitMethod { name, argument } = &path.members[0]
    {
        match name {
            UnitMethodKind::Has => return format!("{}的{suffix}", status_text(argument)),
            UnitMethodKind::Weak => return format!("弱{argument}的{suffix}"),
            UnitMethodKind::Absorbs | UnitMethodKind::Immune => {}
        }
    }
    format!("第一个{}的{suffix}", describe_expression(predicate))
}

fn subject_of(path: &PathExpression) -> Subject {
    let mut subject = head_subject(&path.head).unwrap_or(Subject {
        label: String::new(),
        noun: String::new(),
        side: Side::Ally,
        kind: SubjectKind::Unit,
    });
    for member in &path.members {
        if !produces_unit(member) {
            break;
        }
        match member {
            PathMember::Rank { name, attribute } => {
                let attribute = attribute_text(*attribute);
                let spaced = if ends_with_ascii_alnum(attribute) {
                    format!("{attribute} ")
                } else {
                    attribute.to_owned()
                };
                let extreme = match name {
                    RankKind::Lowest => "最低",
                    RankKind::Highest => "最高",
                };
                subject.label = format!("{spaced}{extreme}的{}", subject.noun);
                subject.kind = SubjectKind::Unit;
            }
            PathMember::Predicate {
                name: PredicateKind::First,
                predicate,
            } => {
                subject.label = first_label(predicate, &subject.noun);
                subject.kind = SubjectKind::Unit;
            }
            PathMember::Property { name } if name == "boss" => {
                subject.label = "首领".to_owned();
                subject.noun = "首领".to_owned();
                subject.kind = SubjectKind::Unit;
            }
            PathMember::Property { name } if name == "all" => {
                subject.label = format!("所有{}", subject.noun);
                subject.kind = SubjectKind::All;
            }
            _ => {}
        }
    }
    subject
}

fn method_text(label: &str, member: &PathMember) -> String {
    match member {
        PathMember::UnitMethod { name, argument } => match name {
            UnitMethodKind::Has => join_left(label, &format!("有{}状态", status_text(argument))),
            UnitMethodKind::Weak => join_left(label, &format!("弱{argument}")),
            UnitMethodKind::Absorbs => join_left(label, &format!("吸收{argument}")),
            UnitMethodKind::Immune => join_left(label, &format!("对{argument}免疫")),
        },
        PathMember::Used { argument, window } => {
            let ability = if argument == "any_magic" {
                "魔法"
            } else {
                argument.as_str()
            };
            let window_text = match window {
                None => String::new(),
                Some(seconds) => format!(",{} 秒内", format_js_number(*seconds)),
            };
            join_left(label, &format!("用过{ability}{window_text}"))
        }
        PathMember::Property { name } if name == "countered" => join_left(label, "反击过"),
        _ => label.to_owned(),
    }
}

fn unit_property_text(label: &str, property: &str) -> String {
    if property == "alive" {
        return if label.is_empty() {
            "活着".to_owned()
        } else {
            format!("{label}还在")
        };
    }
    possessive(label, property_text(property))
}

fn describe_path(path: &PathExpression) -> String {
    if matches!(
        path.value_type,
        ValueKind::Unit | ValueKind::All | ValueKind::Set
    ) {
        return subject_of(path).label;
    }
    if let PathHead::Item { name } = &path.head {
        return format!("{name}的数量");
    }
    if path.head == PathHead::Turn {
        return "行动次数".to_owned();
    }
    if path.head == PathHead::Battle {
        return match path.members.last() {
            Some(PathMember::Property { name }) if name == "boss" => "首领战".to_owned(),
            Some(PathMember::Property { name }) if name == "seconds" => "战斗时间".to_owned(),
            _ => "战斗".to_owned(),
        };
    }
    let Some(last) = path.members.last() else {
        return String::new();
    };
    let subject = subject_of(path);
    if let PathMember::Property { name } = last
        && name == "alive"
    {
        if subject.kind == SubjectKind::Set {
            let counter = match subject.side {
                Side::Ally => "人数",
                Side::Enemy => "数",
            };
            return format!("活着的{}{counter}", subject.noun);
        }
        return unit_property_text(&subject.label, "alive");
    }
    if let PathMember::Predicate { name, predicate } = last {
        let predicate_text = describe_expression(predicate);
        return match name {
            PredicateKind::Any => format!("有{}", join_left(&subject.noun, &predicate_text)),
            PredicateKind::All => {
                format!("所有{}都{}", subject.noun, join_left("", &predicate_text))
            }
            PredicateKind::Count => {
                let counter = match subject.side {
                    Side::Ally => "人数",
                    Side::Enemy => "数量",
                };
                format!("{predicate_text}的{}{counter}", subject.noun)
            }
            PredicateKind::First => first_label(predicate, &subject.noun),
        };
    }
    if matches!(last, PathMember::Rank { .. }) {
        return subject.label;
    }
    // Mirrors TS `describe.ts` line 262: `property` is handled before `methodText`, so
    // `countered` falls through `unit_property_text` instead of `method_text`.
    if let PathMember::Property { name } = last {
        return unit_property_text(&subject.label, name);
    }
    method_text(&subject.label, last)
}

fn is_counting(expression: &Expression) -> bool {
    let Expression::Path(path) = expression else {
        return false;
    };
    if matches!(path.head, PathHead::Item { .. }) {
        return true;
    }
    let Some(last) = path.members.last() else {
        return false;
    };
    if matches!(
        last,
        PathMember::Predicate {
            name: PredicateKind::Count,
            ..
        }
    ) {
        return true;
    }
    matches!(last, PathMember::Property { name } if name == "alive")
        && subject_of(path).kind == SubjectKind::Set
}

fn operator_text(op: CompareOp, left: &Expression) -> &'static str {
    if is_counting(left) {
        counting_operator_word(op)
    } else {
        operator_word(op)
    }
}

fn last_property(path: &PathExpression) -> Option<&str> {
    match path.members.last() {
        Some(PathMember::Property { name }) => Some(name.as_str()),
        _ => None,
    }
}

fn describe_compare(op: CompareOp, left: &Expression, right: &Expression) -> String {
    let operator = operator_text(op, left);
    let property = match left {
        Expression::Path(path) => last_property(path),
        _ => None,
    };
    if matches!(property, Some("hp_pct" | "mp_pct"))
        && let Expression::Number(value) = right
    {
        let label = match left {
            Expression::Path(path) => subject_of(path).label,
            _ => String::new(),
        };
        let metric = if property == Some("hp_pct") {
            "HP"
        } else {
            "MP"
        };
        let base = if label.is_empty() {
            metric.to_owned()
        } else {
            possessive(&label, metric)
        };
        return format!("{base} {operator} {}%", format_js_number(*value));
    }
    if property == Some("name")
        && let Expression::String(value) = right
        && matches!(op, CompareOp::Eq | CompareOp::Ne)
    {
        let label = match left {
            Expression::Path(path) => subject_of(path).label,
            _ => String::new(),
        };
        let prefix = if label.is_empty() {
            "名字".to_owned()
        } else {
            format!("{label}的名字")
        };
        let verb = if op == CompareOp::Eq { "是" } else { "不是" };
        return format!("{prefix}{verb}「{value}」");
    }
    if let Expression::Boolean(value) = right
        && matches!(op, CompareOp::Eq | CompareOp::Ne)
    {
        let positive = *value == (op == CompareOp::Eq);
        if !positive {
            return describe_not(left);
        }
        return describe_expression(left);
    }
    let left_text = describe_expression(left);
    let right_text = describe_expression(right);
    let spaced = if ends_with_ascii_alnum(&left_text) {
        format!("{left_text} ")
    } else {
        left_text
    };
    format!("{spaced}{operator} {right_text}")
}

fn describe_not(operand: &Expression) -> String {
    if let Expression::Boolean(value) = operand {
        return if *value { "从不" } else { "总是" }.to_owned();
    }
    if let Expression::Path(path) = operand {
        let subject = subject_of(path);
        match path.members.last() {
            Some(PathMember::Property { name }) if name == "alive" => {
                return if subject.label.is_empty() {
                    "倒下".to_owned()
                } else {
                    format!("{}不在了", subject.label)
                };
            }
            Some(PathMember::UnitMethod {
                name: UnitMethodKind::Has,
                argument,
            }) => {
                return join_left(
                    &subject.label,
                    &format!("没有{}状态", status_text(argument)),
                );
            }
            Some(PathMember::UnitMethod {
                name: UnitMethodKind::Weak,
                argument,
            }) => return join_left(&subject.label, &format!("不弱{argument}")),
            Some(PathMember::UnitMethod {
                name: UnitMethodKind::Absorbs,
                argument,
            }) => return join_left(&subject.label, &format!("不吸收{argument}")),
            Some(PathMember::UnitMethod {
                name: UnitMethodKind::Immune,
                argument,
            }) => return join_left(&subject.label, &format!("不对{argument}免疫")),
            Some(PathMember::Used { argument, .. }) => {
                let ability = if argument == "any_magic" {
                    "魔法"
                } else {
                    argument.as_str()
                };
                return join_left(&subject.label, &format!("没用过{ability}"));
            }
            Some(PathMember::Property { name }) if name == "countered" => {
                return join_left(&subject.label, "没反击过");
            }
            _ => {}
        }
    }
    format!("并非({})", describe_expression(operand))
}

fn describe_logical(is_and: bool, left: &Expression, right: &Expression) -> String {
    let separator = if is_and { " 并且 " } else { " 或者 " };
    let wrap = |operand: &Expression| -> String {
        if is_and && matches!(operand, Expression::Or { .. }) {
            format!("({})", describe_expression(operand))
        } else {
            describe_expression(operand)
        }
    };
    format!("{}{separator}{}", wrap(left), wrap(right))
}

/// Formats a parsed [`Expression`] into Chinese.
pub fn describe_expression(expression: &Expression) -> String {
    match expression {
        Expression::Number(value) => format_js_number(*value),
        Expression::String(value) => format!("「{value}」"),
        Expression::Boolean(value) => if *value { "总是" } else { "从不" }.to_owned(),
        Expression::Not(operand) => describe_not(operand),
        Expression::And { left, right } => describe_logical(true, left, right),
        Expression::Or { left, right } => describe_logical(false, left, right),
        Expression::Compare { op, left, right } => describe_compare(*op, left, right),
        Expression::Path(path) => describe_path(path),
    }
}

/// Trait implemented by expressions (`str`/`String`) and strategy nodes so [`describe`] matches
/// TypeScript's overloaded `describe(value)`.
pub trait Describable {
    fn describe_zh(&self) -> Result<String, ExpressionError>;
}

impl Describable for str {
    fn describe_zh(&self) -> Result<String, ExpressionError> {
        Ok(describe_expression(&parse_expression(self)?))
    }
}

impl Describable for String {
    fn describe_zh(&self) -> Result<String, ExpressionError> {
        self.as_str().describe_zh()
    }
}

impl Describable for Strategy {
    fn describe_zh(&self) -> Result<String, ExpressionError> {
        describe_strategy(self)
    }
}

impl Describable for StrategyPhase {
    fn describe_zh(&self) -> Result<String, ExpressionError> {
        describe_phase(self)
    }
}

impl Describable for StrategyReaction {
    fn describe_zh(&self) -> Result<String, ExpressionError> {
        describe_reaction(self)
    }
}

impl Describable for StrategyRule {
    fn describe_zh(&self) -> Result<String, ExpressionError> {
        describe_rule(self)
    }
}

impl<T: Describable + ?Sized> Describable for &T {
    fn describe_zh(&self) -> Result<String, ExpressionError> {
        (*self).describe_zh()
    }
}

/// Chinese for one expression, rule, reaction, phase or whole strategy. A string is parsed as an
/// expression and returns [`ExpressionError`] when it cannot.
pub fn describe<T: Describable + ?Sized>(value: &T) -> Result<String, ExpressionError> {
    value.describe_zh()
}

/// Translates `do`: `攻击`, `防御`, `换列`, `逃跑`, `道具:...`, or `<command>:<ability>`.
pub fn describe_action(action: &str) -> String {
    let Some(parsed) = parse_action(action) else {
        return action.to_owned();
    };
    if parsed.ability.is_empty() {
        return if matches!(parsed.command.as_str(), "攻击" | "防御" | "换列" | "逃跑") {
            parsed.command
        } else {
            format!("用{}", parsed.command)
        };
    }
    if parsed.command == "道具" {
        return format!("用道具「{}」", parsed.ability);
    }
    format!("用{}「{}」", parsed.command, parsed.ability)
}

fn who_text(who: &str) -> &str {
    match who {
        "all" => "全员",
        "any" => "任意一人",
        _ => who,
    }
}

fn describe_target(rule: &StrategyRule, action: String) -> Result<String, ExpressionError> {
    let Some(to) = rule.to.as_deref() else {
        return Ok(action);
    };
    if js_trim(to).is_empty() {
        return Ok(action);
    }
    Ok(format!("对{}{action}", join_left("", &describe(to)?)))
}

/// Translates one [`StrategyRule`] into Chinese.
pub fn describe_rule(rule: &StrategyRule) -> Result<String, ExpressionError> {
    let condition = match rule.if_cond.as_deref() {
        Some(cond) if !js_trim(cond).is_empty() => Some(describe(cond)?),
        _ => None,
    };
    let prefix = match condition.as_deref() {
        None | Some("总是") => "其他情况".to_owned(),
        Some(text) => format!("{text}时"),
    };
    let once = if rule.once == Some(true) {
        "(只做一次)"
    } else {
        ""
    };
    let body = describe_target(rule, describe_action(&rule.do_action))?;
    Ok(format!("{}:{prefix}{once},{body}", who_text(&rule.who)))
}

/// Translates one [`StrategyReaction`] into Chinese.
pub fn describe_reaction(reaction: &StrategyReaction) -> Result<String, ExpressionError> {
    let on = describe(&reaction.on)?;
    let extra = match reaction.rule.if_cond.as_deref() {
        Some(cond) if !js_trim(cond).is_empty() => format!(" 并且 {}", describe(cond)?),
        _ => String::new(),
    };
    let condition = if on == "总是" {
        "总是".to_owned()
    } else {
        format!("{on}{extra}时")
    };
    let body = describe_target(&reaction.rule, describe_action(&reaction.rule.do_action))?;
    Ok(format!(
        "{}:{condition},{body}",
        who_text(&reaction.rule.who)
    ))
}

/// Translates one [`StrategyPhase`] into Chinese.
pub fn describe_phase(phase: &StrategyPhase) -> Result<String, ExpressionError> {
    let when = match phase.when.as_deref() {
        Some(cond) if !js_trim(cond).is_empty() => describe(cond)?,
        _ => "总是".to_owned(),
    };
    let note = match phase.note.as_deref() {
        Some(note) if !note.is_empty() => format!("({note})"),
        _ => String::new(),
    };
    let mut lines = vec![format!("阶段「{}」:{when}{note}", phase.name)];
    for rule in &phase.rules {
        lines.push(format!("  {}", describe_rule(rule)?));
    }
    Ok(lines.join("\n"))
}

/// Translates a whole [`Strategy`]; the sidebar shows this text as-is.
pub fn describe_strategy(strategy: &Strategy) -> Result<String, ExpressionError> {
    let mut lines = vec![strategy.summary.as_deref().unwrap_or("战斗策略").to_owned()];
    let roles = strategy.roles.entries();
    if !roles.is_empty() {
        let joined = roles
            .iter()
            .map(|(name, role)| format!("{name}={role}"))
            .collect::<Vec<_>>()
            .join(",");
        lines.push(format!("定位:{joined}"));
    }
    if !strategy.reactions.is_empty() {
        lines.push("对策:".to_owned());
        for reaction in &strategy.reactions {
            lines.push(format!("  {}", describe_reaction(reaction)?));
        }
    }
    if !strategy.phases.is_empty() {
        for phase in &strategy.phases {
            lines.push(describe_phase(phase)?);
        }
    } else if !strategy.rules.is_empty() {
        lines.push("规则:".to_owned());
        for rule in &strategy.rules {
            lines.push(format!("  {}", describe_rule(rule)?));
        }
    }
    Ok(lines.join("\n"))
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use serde_json::Value;

    use super::{describe, describe_action, describe_strategy};
    use crate::battle::rules::strategy::parse_strategy;
    use crate::battle::rules::types::Strategy;

    fn fixture_dir() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../test/fixtures/skills/battle/rules")
    }

    fn parsed(value: &Value) -> Strategy {
        match parse_strategy(value) {
            Ok(strategy) => strategy,
            Err(errors) => panic!("unexpected parse errors:\n{}", errors.join("\n")),
        }
    }

    fn check_snapshot(name: &str) -> Result<(), Box<dyn std::error::Error>> {
        let dir = fixture_dir();
        let raw = std::fs::read_to_string(dir.join(format!("{name}.json")))?;
        let expected = std::fs::read_to_string(dir.join(format!("{name}.txt")))?;
        let expected = expected.trim_end();
        let value: Value = serde_json::from_str(&raw)?;
        assert_eq!(describe_strategy(&parsed(&value))?, expected);
        Ok(())
    }

    #[test]
    fn the_two_invented_examples_translate_to_the_same_chinese_every_run()
    -> Result<(), Box<dyn std::error::Error>> {
        check_snapshot("phases")?;
        check_snapshot("reactions")?;
        Ok(())
    }

    #[test]
    fn condition_examples_translate_as_the_task_describes() -> Result<(), Box<dyn std::error::Error>>
    {
        assert_eq!(describe("ally.any(hp_pct < 50)")?, "有同伴 HP 低于 50%");
        assert_eq!(describe("enemy(9001).alive")?, "编号 9001 的敌人还在");
        assert_eq!(describe("not enemy(9001).alive")?, "编号 9001 的敌人不在了");
        assert_eq!(describe("ally.any(not alive)")?, "有同伴倒下");
        assert_eq!(describe("ally.count(not alive)")?, "倒下的同伴人数");
        assert_eq!(describe("ally.first(not alive)")?, "倒下的同伴");
        assert_eq!(describe("ally.first(has(毒))")?, "中毒的同伴");
        assert_eq!(describe("enemy.first(weak(冰))")?, "弱冰的敌人");
        assert_eq!(
            describe("ally.first(alive and not has(测试护盾))")?,
            "第一个活着 并且 没有测试护盾状态的同伴"
        );
        Ok(())
    }

    #[test]
    fn unit_item_battle_and_action_phrases_are_chinese() -> Result<(), Box<dyn std::error::Error>> {
        assert_eq!(describe("self.hp")?, "自己 HP");
        assert_eq!(describe("self.hp_pct < 60")?, "自己 HP 低于 60%");
        assert_eq!(describe("self.has(毒)")?, "自己有中毒状态");
        assert_eq!(
            describe("enemy(测试首领).used(any_magic)")?,
            "测试首领用过魔法"
        );
        assert_eq!(describe("enemy.alive > 0")?, "活着的敌人数大于 0");
        assert_eq!(describe("item(测试凤凰药) > 0")?, "测试凤凰药的数量大于 0");
        assert_eq!(describe("turn >= 3")?, "行动次数不低于 3");
        assert_eq!(describe("battle.boss")?, "首领战");
        assert_eq!(describe("battle.seconds")?, "战斗时间");
        assert_eq!(
            describe("enemy(测试随从).alive and enemy(测试首领).alive")?,
            "测试随从还在 并且 测试首领还在"
        );
        Ok(())
    }

    #[test]
    fn and_or_keep_their_grouping_visible_in_the_chinese() -> Result<(), Box<dyn std::error::Error>>
    {
        assert_eq!(
            describe("true or false and false")?,
            "总是 或者 从不 并且 从不"
        );
        assert_eq!(
            describe("(true or false) and false")?,
            "(总是 或者 从不) 并且 从不"
        );
        Ok(())
    }

    #[test]
    fn actions_translate_into_commands_items_and_abilities() {
        assert_eq!(describe_action("攻击"), "攻击");
        assert_eq!(describe_action("防御"), "防御");
        assert_eq!(describe_action("换列"), "换列");
        assert_eq!(describe_action("逃跑"), "逃跑");
        assert_eq!(describe_action("道具:测试凤凰药"), "用道具「测试凤凰药」");
        assert_eq!(
            describe_action("白魔法:测试治疗术"),
            "用白魔法「测试治疗术」"
        );
        assert_eq!(describe_action("叫唤:最强"), "用叫唤「最强」");
        assert_eq!(describe_action("召唤"), "用召唤");
    }

    #[test]
    fn edge_cases_match_ts_formatting_including_countered_windows_and_reactions()
    -> Result<(), Box<dyn std::error::Error>> {
        use super::{describe_phase, describe_reaction, describe_rule};
        use crate::battle::rules::types::{
            StrategyPhase, StrategyReaction, StrategyRoles, StrategyRule,
        };

        assert_eq!(
            describe("enemy(测试首领).countered")?,
            "测试首领的countered"
        );
        assert_eq!(
            describe("not enemy(测试首领).countered")?,
            "测试首领没反击过"
        );
        assert_eq!(
            describe("enemy(测试首领).used(火球, 10)")?,
            "测试首领用过火球,10 秒内"
        );
        assert_eq!(
            describe("not enemy(测试首领).used(火球, 10)")?,
            "测试首领没用过火球"
        );
        assert_eq!(describe("ally.all(hp_pct > 50)")?, "所有同伴都 HP 高于 50%");
        assert_eq!(describe("enemy.boss.hp_pct < 50")?, "首领 HP 低于 50%");
        assert_eq!(
            describe(r#"ally(角色甲).name == "角色甲""#)?,
            "角色甲的名字是「角色甲」"
        );
        assert_eq!(describe("ally(角色甲).alive == false")?, "角色甲不在了");
        assert_eq!(
            describe_reaction(&StrategyReaction {
                rule: StrategyRule {
                    who: "any".to_owned(),
                    do_action: "防御".to_owned(),
                    if_cond: Some("self.hp > 10".to_owned()),
                    once: Some(true),
                    ..StrategyRule::default()
                },
                on: "true".to_owned(),
            })?,
            "任意一人:总是,防御"
        );
        assert_eq!(
            describe_rule(&StrategyRule {
                who: "any".to_owned(),
                do_action: "防御".to_owned(),
                if_cond: Some("true".to_owned()),
                once: Some(true),
                ..StrategyRule::default()
            })?,
            "任意一人:其他情况(只做一次),防御"
        );
        assert_eq!(
            describe_phase(&StrategyPhase {
                name: "甲".to_owned(),
                when: None,
                note: Some("备注".to_owned()),
                rules: vec![StrategyRule {
                    who: "all".to_owned(),
                    do_action: "攻击".to_owned(),
                    ..StrategyRule::default()
                }],
            })?,
            "阶段「甲」:总是(备注)\n  全员:其他情况,攻击"
        );
        assert_eq!(
            describe_strategy(&Strategy {
                version: 2,
                summary: None,
                roles: StrategyRoles::new(),
                reactions: vec![],
                phases: vec![],
                rules: vec![StrategyRule {
                    who: "all".to_owned(),
                    do_action: "攻击".to_owned(),
                    ..StrategyRule::default()
                }],
            })?,
            "战斗策略\n规则:\n  全员:其他情况,攻击"
        );
        Ok(())
    }
}
