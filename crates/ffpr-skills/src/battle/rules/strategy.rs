//! Reading and checking strategy 2.0 JSON (battle strategy plan §6). Parsing keeps the
//! expressions as text but validates every one of them, so errors carry the phase, rule and
//! character position where they were found. Static checking adds what needs a party: names,
//! role names and duplicate phase names.
//!
//! Corresponds to `src/skills/battle/rules/strategy.ts` (`docs/migration-plan.md` §6 M5).

use std::collections::HashSet;

use ffpr_data::shared::{Json, is_record, text};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::catalog::default_catalog;
use super::expr::{ValueKind, expression_type, parse_expression};
use super::gambit::is_revive_rule;
use super::types::{Strategy, StrategyPhase, StrategyReaction, StrategyRoles, StrategyRule};

/// Parsed `<command>` or `<command>:<ability>` action from a rule's `do` text.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ParsedAction {
    pub command: String,
    pub ability: String,
}

fn is_js_whitespace(ch: char) -> bool {
    ch.is_whitespace() || ch == '\u{FEFF}'
}

fn js_trim(input: &str) -> &str {
    input.trim_matches(is_js_whitespace)
}

/// Reads `do`: `攻击`/`防御`/`换列`/`逃跑`, `道具:<name>`, or `<command>:<ability>` (the ability may
/// be empty). `X+` and `最强` (strongest) stay as written; expanding them belongs to the executor.
pub fn parse_action(action: &str) -> Option<ParsedAction> {
    let trimmed = js_trim(action);
    if trimmed.is_empty() || trimmed.contains(['\r', '\n']) {
        return None;
    }
    if matches!(trimmed, "攻击" | "防御" | "换列" | "逃跑") {
        return Some(ParsedAction {
            command: trimmed.to_owned(),
            ability: String::new(),
        });
    }
    let Some(separator) = trimmed.find(':') else {
        return if trimmed == "道具" {
            None
        } else {
            Some(ParsedAction {
                command: trimmed.to_owned(),
                ability: String::new(),
            })
        };
    };
    if trimmed[separator + 1..].contains(':') {
        return None;
    }
    let command = js_trim(&trimmed[..separator]);
    let ability = js_trim(&trimmed[separator + 1..]);
    if command.is_empty() {
        return None;
    }
    if command == "道具" && ability.is_empty() {
        return None;
    }
    Some(ParsedAction {
        command: command.to_owned(),
        ability: ability.to_owned(),
    })
}

fn read_input(json: &Value) -> Result<Json, String> {
    match json {
        Value::String(raw) => match serde_json::from_str::<Value>(raw) {
            Ok(Value::Object(map)) => Ok(map),
            Ok(_) => Err("策略要写成 JSON 对象".to_owned()),
            Err(error) => Err(format!("不是合法的 JSON:{error}")),
        },
        Value::Object(map) => Ok(map.clone()),
        _ => Err("策略要写成 JSON 对象".to_owned()),
    }
}

fn read_text(value: Option<&Value>, context: &str, errors: &mut Vec<String>) -> Option<String> {
    match value {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) => Some(s.clone()),
        Some(_) => {
            errors.push(format!("{context}:要写成字符串"));
            None
        }
    }
}

fn read_expression(
    value: Option<&Value>,
    context: &str,
    errors: &mut Vec<String>,
    expects_unit: bool,
) -> Option<String> {
    let source = read_text(value, context, errors)?;
    let trimmed = js_trim(&source);
    if trimmed.is_empty() {
        return None;
    }
    let expression = match parse_expression(trimmed) {
        Ok(expr) => expr,
        Err(error) => {
            errors.push(format!(
                "{context} 第 {} 个字:{}",
                error.position, error.message
            ));
            return None;
        }
    };
    if expects_unit {
        let kind = expression_type(&expression);
        if !matches!(kind, ValueKind::Unit | ValueKind::Set | ValueKind::All) {
            errors.push(format!(
                "{context}:要选一个单位(比如 ally.lowest(hp_pct)),不能是{}",
                type_name(kind)
            ));
            return None;
        }
    }
    Some(trimmed.to_owned())
}

fn type_name(kind: ValueKind) -> &'static str {
    match kind {
        ValueKind::Number => "数字",
        ValueKind::String => "文字",
        ValueKind::Boolean => "真假值",
        ValueKind::Battle => "战斗",
        ValueKind::Unit => "unit",
        ValueKind::Set => "set",
        ValueKind::All => "all",
    }
}

fn exact_non_negative_i64(value: &Value) -> Option<i64> {
    let number = value.as_number()?;
    if let Some(i) = number.as_i64() {
        return (i >= 0).then_some(i);
    }
    if let Some(u) = number.as_u64() {
        return i64::try_from(u).ok();
    }
    let f = number.as_f64()?;
    if f.is_finite() && f.fract() == 0.0 && (0.0..=9_007_199_254_740_991.0).contains(&f) {
        Some(f as i64)
    } else {
        None
    }
}

/// An optional content id on a rule (task 66); absent stays absent, a bad value is an error.
fn read_id(value: Option<&Value>, context: &str, errors: &mut Vec<String>) -> Option<i64> {
    match value {
        None | Some(Value::Null) => None,
        Some(raw) => match exact_non_negative_i64(raw) {
            Some(id) => Some(id),
            None => {
                errors.push(format!("{context}:要写成非负整数"));
                None
            }
        },
    }
}

pub(crate) fn is_version_two(value: Option<&Value>) -> bool {
    let Some(number) = value.and_then(Value::as_number) else {
        return false;
    };
    if let Some(i) = number.as_i64() {
        i == 2
    } else if let Some(u) = number.as_u64() {
        u == 2
    } else {
        number.as_f64() == Some(2.0)
    }
}

fn js_array_index(text: &str) -> Option<u32> {
    if text.is_empty() || (text.len() > 1 && text.starts_with('0')) {
        return None;
    }
    let index = text.parse::<u32>().ok()?;
    if index == u32::MAX || index.to_string() != text {
        None
    } else {
        Some(index)
    }
}

fn js_object_entries(map: &Json) -> Vec<(&str, &Value)> {
    let mut indexed = Vec::new();
    let mut named = Vec::new();
    for (key, value) in map {
        if let Some(index) = js_array_index(key) {
            indexed.push((index, key.as_str(), value));
        } else {
            named.push((key.as_str(), value));
        }
    }
    indexed.sort_by_key(|(index, _, _)| *index);
    indexed
        .into_iter()
        .map(|(_, key, value)| (key, value))
        .chain(named)
        .collect()
}

fn parse_rule(raw: &Value, context: &str, errors: &mut Vec<String>) -> Option<StrategyRule> {
    let Some(obj) = raw.as_object() else {
        errors.push(format!("{context}:规则要写成 JSON 对象"));
        return None;
    };
    let who = read_text(obj.get("who"), &format!("{context}的 who"), errors)
        .map(|s| js_trim(&s).to_owned());
    if who.as_deref().is_none_or(str::is_empty) {
        errors.push(format!("{context}:缺少 who(角色名、定位名、all 或 any)"));
    }
    let do_text = read_text(obj.get("do"), &format!("{context}的 do"), errors)
        .map(|s| js_trim(&s).to_owned());
    match do_text.as_deref() {
        None | Some("") => {
            errors.push(format!(
                "{context}:缺少 do(比如 攻击、白魔法:治疗、道具:不死鸟之尾)"
            ));
        }
        Some(text) if parse_action(text).is_none() => {
            errors.push(format!(
                "{context}的 do:「{text}」看不懂;写成 攻击、防御、换列、逃跑、道具:名字 或 指令:能力"
            ));
        }
        Some(_) => {}
    }
    let if_cond = read_expression(obj.get("if"), &format!("{context}的 if"), errors, false);
    let to = read_expression(obj.get("to"), &format!("{context}的 to"), errors, true);
    let mut once = None;
    if let Some(raw_once) = obj.get("once") {
        match raw_once.as_bool() {
            Some(flag) => once = Some(flag),
            None => errors.push(format!("{context}的 once:只能是 true 或 false")),
        }
    }
    let note = read_text(obj.get("note"), &format!("{context}的 note"), errors);
    let item_id = read_id(obj.get("itemId"), &format!("{context}的 itemId"), errors);
    let magic_id = read_id(obj.get("magicId"), &format!("{context}的 magicId"), errors);

    let who = who.filter(|s| !s.is_empty())?;
    let do_action = do_text.filter(|s| !s.is_empty())?;
    Some(StrategyRule {
        who,
        do_action,
        if_cond,
        to,
        once,
        note,
        item_id,
        magic_id,
    })
}

fn parse_reaction(
    raw: &Value,
    context: &str,
    errors: &mut Vec<String>,
) -> Option<StrategyReaction> {
    let Some(obj) = raw.as_object() else {
        errors.push(format!("{context}:对策要写成 JSON 对象"));
        return None;
    };
    let rule = parse_rule(raw, context, errors);
    let on = read_expression(obj.get("on"), &format!("{context}的 on"), errors, false);
    if on.is_none() {
        errors.push(format!(
            "{context}:缺少 on(什么时候做,比如 ally.any(not alive))"
        ));
    }
    Some(StrategyReaction {
        rule: rule?,
        on: on?,
    })
}

fn parse_phase(raw: &Value, index: usize, errors: &mut Vec<String>) -> Option<StrategyPhase> {
    let Some(obj) = raw.as_object() else {
        errors.push(format!("第 {index} 个阶段:要写成 JSON 对象"));
        return None;
    };
    let name = read_text(
        obj.get("name"),
        &format!("第 {index} 个阶段的 name"),
        errors,
    )
    .map(|s| js_trim(&s).to_owned());
    if name.as_deref().is_none_or(str::is_empty) {
        errors.push(format!("第 {index} 个阶段:缺少 name"));
    }
    let fallback_name = format!("第 {index} 个");
    let label = format!("阶段「{}」", name.as_deref().unwrap_or(&fallback_name));
    let when = read_expression(obj.get("when"), &format!("{label}的 when"), errors, false);
    let note = read_text(obj.get("note"), &format!("{label}的 note"), errors);
    let mut rules = Vec::new();
    match obj.get("rules").and_then(Value::as_array) {
        None => {
            errors.push(format!("{label}:缺少 rules(规则列表)"));
        }
        Some(raw_rules) => {
            for (offset, raw_rule) in raw_rules.iter().enumerate() {
                let rule_index = offset + 1;
                if let Some(rule) =
                    parse_rule(raw_rule, &format!("{label}第 {rule_index} 条规则"), errors)
                {
                    rules.push(rule);
                }
            }
        }
    }
    let name = name.filter(|s| !s.is_empty())?;
    Some(StrategyPhase {
        name,
        rules,
        when,
        note,
    })
}

/// Parses strategy 2.0 JSON (an object, or a JSON string) into a typed [`Strategy`]. On failure
/// returns a Chinese error list instead; every expression is reported with its rule and 1-based
/// character position, and all errors are collected rather than stopping at the first.
pub fn parse_strategy(json: &Value) -> Result<Strategy, Vec<String>> {
    let input = match read_input(json) {
        Ok(map) => map,
        Err(message) => return Err(vec![message]),
    };
    let mut errors = Vec::new();
    if !is_version_two(input.get("version")) {
        errors.push("version 要写成 2".to_owned());
    }
    let summary =
        read_text(input.get("summary"), "summary", &mut errors).map(|s| js_trim(&s).to_owned());
    if summary.as_deref() == Some("") {
        errors.push("summary 不能是空的".to_owned());
    }

    let mut roles = StrategyRoles::new();
    if let Some(raw_roles) = input.get("roles") {
        match raw_roles.as_object() {
            None => errors.push("roles 要写成 {角色名: 定位, ...}".to_owned()),
            Some(role_map) => {
                for (name, value) in js_object_entries(role_map) {
                    let trimmed = value.as_str().map(js_trim).filter(|s| !s.is_empty());
                    match trimmed {
                        Some(role) => {
                            roles.insert(name, role.to_owned());
                        }
                        None => {
                            errors.push(format!("roles 里的「{name}」要写成非空的定位文字"));
                        }
                    }
                }
            }
        }
    }

    let mut reactions = Vec::new();
    if let Some(raw_reactions) = input.get("reactions") {
        match raw_reactions.as_array() {
            None => errors.push("reactions 要写成列表".to_owned()),
            Some(list) => {
                for (offset, item) in list.iter().enumerate() {
                    if let Some(reaction) =
                        parse_reaction(item, &format!("第 {} 条对策", offset + 1), &mut errors)
                    {
                        reactions.push(reaction);
                    }
                }
            }
        }
    }

    let mut phases = Vec::new();
    if let Some(raw_phases) = input.get("phases") {
        match raw_phases.as_array() {
            None => errors.push("phases 要写成列表".to_owned()),
            Some(list) => {
                for (offset, item) in list.iter().enumerate() {
                    if let Some(phase) = parse_phase(item, offset + 1, &mut errors) {
                        phases.push(phase);
                    }
                }
            }
        }
    }

    let mut rules = Vec::new();
    if let Some(raw_rules) = input.get("rules") {
        match raw_rules.as_array() {
            None => errors.push("rules 要写成列表".to_owned()),
            Some(list) => {
                for (offset, item) in list.iter().enumerate() {
                    if let Some(rule) =
                        parse_rule(item, &format!("第 {} 条规则", offset + 1), &mut errors)
                    {
                        rules.push(rule);
                    }
                }
            }
        }
    }

    let has_phases = input
        .get("phases")
        .and_then(Value::as_array)
        .is_some_and(|list| !list.is_empty());
    let has_rules = input
        .get("rules")
        .and_then(Value::as_array)
        .is_some_and(|list| !list.is_empty());
    if has_phases && has_rules {
        errors.push("phases 和 rules 只能二选一:有阶段就把规则放进阶段里".to_owned());
    }
    if !errors.is_empty() {
        return Err(errors);
    }

    Ok(Strategy {
        version: 2,
        summary: summary.filter(|s| !s.is_empty()),
        roles,
        reactions,
        phases,
        rules,
    })
}

/// Convenience wrapper for parsing strategy 2.0 directly from a JSON string.
pub fn parse_strategy_str(json: &str) -> Result<Strategy, Vec<String>> {
    parse_strategy(&Value::String(json.to_owned()))
}

/// Whether `to` picks a fallen ally: the legacy target converted by `from_legacy`
/// (`ally.first(not alive)`), or the same written with `alive`/`hp`. Spaces are ignored, so the
/// common spellings all count; an expression the parser rejected elsewhere never reaches here.
pub fn targets_fallen_ally(to: Option<&str>) -> bool {
    let Some(to) = to else {
        return false;
    };
    let compact: String = to.chars().filter(|ch| !is_js_whitespace(*ch)).collect();
    if compact == "倒下的同伴" {
        return true;
    }
    let Some(inner) = compact
        .strip_prefix("ally.first(")
        .and_then(|rest| rest.strip_suffix(')'))
    else {
        return false;
    };
    matches!(
        inner,
        "notalive" | "alive==false" | "alive==0" | "hp<=0" | "hp==0" | "hp_pct<=0" | "hp_pct==0"
    )
}

fn party_names(party: Option<&[Value]>) -> Option<HashSet<String>> {
    let party = party?;
    let mut names = HashSet::new();
    for member in party {
        if let Some(name) = member.as_str() {
            names.insert(name.to_owned());
            continue;
        }
        if !is_record(member) {
            continue;
        }
        if let Some(name) = member.get("name").and_then(text)
            && !name.is_empty()
        {
            names.insert(name.to_owned());
        }
    }
    Some(names)
}

/// Static checks beyond parsing: `who` names exist in the party (and in roles), phase names are
/// unique, `once` is boolean, and there is at least one rule. Coverage checks (can anyone
/// revive?) belong to a later task and are deliberately absent.
pub fn check_strategy(strategy: &Value, party: Option<&[Value]>) -> Vec<String> {
    match parse_strategy(strategy) {
        Err(errors) => errors,
        Ok(parsed) => check_parsed_strategy(&parsed, party),
    }
}

/// Runs the static checks of [`check_strategy`] on an already-parsed [`Strategy`].
pub fn check_parsed_strategy(parsed: &Strategy, party: Option<&[Value]>) -> Vec<String> {
    let mut problems = Vec::new();
    let names = party_names(party);
    let roles: HashSet<&str> = parsed.roles.values().map(String::as_str).collect();
    let mut phase_names = HashSet::new();
    for phase in &parsed.phases {
        if phase_names.contains(phase.name.as_str()) {
            problems.push(format!("阶段名「{}」重复了", phase.name));
        }
        phase_names.insert(phase.name.as_str());
    }

    let mut all_rules: Vec<(&StrategyRule, String)> = Vec::new();
    for (index, reaction) in parsed.reactions.iter().enumerate() {
        all_rules.push((&reaction.rule, format!("第 {} 条对策", index + 1)));
    }
    for (index, rule) in parsed.rules.iter().enumerate() {
        all_rules.push((rule, format!("第 {} 条规则", index + 1)));
    }
    for phase in &parsed.phases {
        for (index, rule) in phase.rules.iter().enumerate() {
            all_rules.push((
                rule,
                format!("阶段「{}」第 {} 条规则", phase.name, index + 1),
            ));
        }
    }

    if all_rules.is_empty() {
        problems.push("策略里没有规则".to_owned());
    }
    let catalog = default_catalog();
    for (rule, label) in all_rules {
        let group = rule.who == "all" || rule.who == "any" || roles.contains(rule.who.as_str());
        if !group
            && let Some(party_set) = &names
            && !party_set.contains(&rule.who)
        {
            problems.push(format!("{label}:队伍里没有「{}」", rule.who));
        }
        if targets_fallen_ally(rule.to.as_deref()) && !is_revive_rule(rule, catalog) {
            problems.push(format!(
                "{label}:目标是倒下的同伴,但「{}」不是复活类;治疗对倒下的人没用,要用复活魔法(比如 白魔法:复活)或 道具:不死鸟之尾",
                rule.do_action
            ));
        }
    }
    problems
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use serde_json::{Value, json};

    use super::{
        ParsedAction, check_parsed_strategy, check_strategy, parse_action, parse_strategy,
        parse_strategy_str, targets_fallen_ally,
    };
    use crate::battle::rules::types::{Strategy, StrategyRoles};

    fn fixture_value(name: &str) -> Result<Value, Box<dyn std::error::Error>> {
        let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../test/fixtures/skills/battle/rules")
            .join(name);
        let raw = std::fs::read_to_string(path)?;
        Ok(serde_json::from_str(&raw)?)
    }

    fn parsed(value: &Value) -> Strategy {
        match parse_strategy(value) {
            Ok(strategy) => strategy,
            Err(errors) => panic!("unexpected parse errors:\n{}", errors.join("\n")),
        }
    }

    fn errors_of(value: &Value) -> Vec<String> {
        match parse_strategy(value) {
            Ok(strategy) => panic!("expected a Chinese error list, got {strategy:?}"),
            Err(errors) => errors,
        }
    }

    fn party_strs(names: &[&str]) -> Vec<Value> {
        names.iter().map(|name| json!(name)).collect()
    }

    #[test]
    fn a_strategy_with_only_flat_rules_parses() {
        let strategy = parsed(&json!({
            "version": 2,
            "summary": "测试",
            "roles": { "角色甲": "治疗" },
            "rules": [
                {
                    "who": "角色甲",
                    "if": "ally.any(hp_pct < 50)",
                    "do": "白魔法:治疗",
                    "to": "self",
                },
            ],
        }));
        assert_eq!(strategy.version, 2);
        assert_eq!(strategy.summary.as_deref(), Some("测试"));
        let mut expected_roles = StrategyRoles::new();
        expected_roles.insert("角色甲", "治疗".to_owned());
        assert_eq!(strategy.roles, expected_roles);
        assert_eq!(strategy.rules.len(), 1);
        assert_eq!(strategy.rules[0].to.as_deref(), Some("self"));
        assert!(strategy.phases.is_empty());
    }

    #[test]
    fn the_two_invented_strategies_parse_with_reactions_and_phases()
    -> Result<(), Box<dyn std::error::Error>> {
        let phases = parsed(&fixture_value("phases.json")?);
        assert_eq!(phases.phases.len(), 2);
        assert_eq!(phases.phases[0].name, "护盾阶段");
        let reactions = parsed(&fixture_value("reactions.json")?);
        assert_eq!(reactions.reactions.len(), 2);
        assert_eq!(reactions.reactions[1].on, "enemy(测试首领).used(any_magic)");
        assert_eq!(reactions.phases[1].name, "收尾");
        Ok(())
    }

    #[test]
    fn expression_errors_carry_the_phase_rule_and_character_position() {
        let errors = errors_of(&json!({
            "version": 2,
            "phases": [
                {
                    "name": "护盾阶段",
                    "when": "true",
                    "rules": [
                        { "who": "all", "do": "攻击" },
                        { "who": "all", "if": "self.hass(毒)", "do": "攻击" },
                    ],
                },
            ],
        }));
        assert_eq!(
            errors,
            vec!["阶段「护盾阶段」第 2 条规则的 if 第 6 个字:不认识的方法 hass,是不是 has?"]
        );
    }

    #[test]
    fn parse_collects_several_errors_instead_of_stopping_at_the_first() {
        let errors = errors_of(&json!({
            "version": 1,
            "roles": { "角色甲": 3 },
            "rules": [
                { "who": "", "do": "攻击", "once": "yes" },
                { "who": "all", "if": "self.hp <", "do": "不知道:什么", "to": "battle.seconds" },
            ],
        }));
        assert!(errors.iter().any(|e| e.contains("version 要写成 2")));
        assert!(errors.iter().any(|e| e.contains("roles 里的「角色甲」")));
        assert!(errors.iter().any(|e| e.contains("缺少 who")));
        assert!(
            errors
                .iter()
                .any(|e| e.contains("once:只能是 true 或 false"))
        );
        assert!(errors.iter().any(|e| e.contains("的 to:要选一个单位")));
    }

    #[test]
    fn phases_and_rules_are_exclusive() {
        let errors = errors_of(&json!({
            "version": 2,
            "phases": [{ "name": "一", "rules": [{ "who": "all", "do": "攻击" }] }],
            "rules": [{ "who": "all", "do": "防御" }],
        }));
        assert!(
            errors
                .iter()
                .any(|e| e.contains("phases 和 rules 只能二选一"))
        );
    }

    #[test]
    fn a_reaction_needs_on_and_a_phase_needs_a_name_and_rules() {
        let errors = errors_of(&json!({
            "version": 2,
            "reactions": [{ "who": "all", "do": "攻击" }],
            "phases": [{ "when": "true" }],
        }));
        assert!(errors.iter().any(|e| e.contains("缺少 on")));
        assert!(errors.iter().any(|e| e.contains("缺少 name")));
        assert!(errors.iter().any(|e| e.contains("缺少 rules")));
    }

    #[test]
    fn a_json_string_is_accepted_broken_json_is_reported() {
        let strategy = parsed(&json!(
            r#"{"version":2,"rules":[{"who":"all","do":"攻击"}]}"#
        ));
        assert_eq!(strategy.rules.len(), 1);
        let strategy_via_str =
            parse_strategy_str(r#"{"version":2,"rules":[{"who":"all","do":"攻击"}]}"#);
        assert_eq!(strategy_via_str, Ok(strategy));
        let errors = errors_of(&json!("{not json"));
        assert!(errors[0].contains("不是合法的 JSON"));
    }

    #[test]
    fn do_accepts_the_commands_items_and_abilities_with_or_without_an_ability_name() {
        let act = |command: &str, ability: &str| {
            Some(ParsedAction {
                command: command.to_owned(),
                ability: ability.to_owned(),
            })
        };
        assert_eq!(parse_action("攻击"), act("攻击", ""));
        assert_eq!(parse_action("防御"), act("防御", ""));
        assert_eq!(parse_action("换列"), act("换列", ""));
        assert_eq!(parse_action("逃跑"), act("逃跑", ""));
        assert_eq!(parse_action("道具:不死鸟之尾"), act("道具", "不死鸟之尾"));
        assert_eq!(parse_action("白魔法:治疗+"), act("白魔法", "治疗+"));
        assert_eq!(parse_action("召唤"), act("召唤", ""));
        assert_eq!(parse_action("黑魔法:最强"), act("黑魔法", "最强"));
        assert_eq!(parse_action("道具"), None);
        assert_eq!(parse_action("道具:"), None);
        assert_eq!(parse_action(":"), None);
        assert_eq!(parse_action("白魔法:治:疗"), None);
    }

    #[test]
    fn check_strategy_accepts_flee_as_a_rule_action() {
        let strategy = parsed(&json!({
            "version": 2,
            "rules": [
                { "who": "all", "if": "enemy.boss", "do": "逃跑" },
                { "who": "all", "do": "攻击" },
            ],
        }));
        assert_eq!(
            check_parsed_strategy(&strategy, Some(&party_strs(&["角色甲", "角色乙"]))),
            Vec::<String>::new()
        );
    }

    #[test]
    fn check_strategy_accepts_a_party_that_matches_the_names_and_roles()
    -> Result<(), Box<dyn std::error::Error>> {
        let phases = parsed(&fixture_value("phases.json")?);
        assert_eq!(
            check_parsed_strategy(&phases, Some(&party_strs(&["角色甲", "角色乙", "角色丙"]))),
            Vec::<String>::new()
        );
        let reactions = parsed(&fixture_value("reactions.json")?);
        assert_eq!(
            check_parsed_strategy(
                &reactions,
                Some(&party_strs(&["角色甲", "角色乙", "角色丙"]))
            ),
            Vec::<String>::new()
        );
        let party_objs = vec![json!({ "name": "角色甲" }), json!({ "name": "角色乙" })];
        assert_eq!(
            check_parsed_strategy(&reactions, Some(&party_objs)),
            vec!["阶段「收尾」第 1 条规则:队伍里没有「角色丙」"]
        );
        Ok(())
    }

    #[test]
    fn check_strategy_rejects_a_fallen_target_when_the_action_is_not_a_revive() {
        let good = parsed(&json!({
            "version": 2,
            "rules": [
                {
                    "who": "all",
                    "if": "ally.count(not alive) > 0",
                    "do": "白魔法:复活",
                    "to": "ally.first(not alive)",
                },
                { "who": "all", "do": "攻击" },
            ],
        }));
        assert_eq!(
            check_parsed_strategy(&good, Some(&party_strs(&["角色甲", "角色乙"]))),
            Vec::<String>::new()
        );

        let bad = parsed(&json!({
            "version": 2,
            "rules": [
                {
                    "who": "all",
                    "if": "ally.count(not alive) > 0",
                    "do": "白魔法:治疗",
                    "to": "ally.first(not alive)",
                },
                { "who": "all", "do": "攻击" },
            ],
        }));
        let problems = check_parsed_strategy(&bad, Some(&party_strs(&["角色甲", "角色乙"])));
        assert!(problems.iter().any(|problem| {
            problem.contains("第 1 条规则")
                && problem.contains("目标是倒下的同伴")
                && problem.contains("不是复活类")
        }));
        assert!(targets_fallen_ally(Some("倒下的同伴")));
        assert!(targets_fallen_ally(Some("ally.first(alive == false)")));
        assert!(targets_fallen_ally(Some("ally.first(hp <= 0)")));
        assert!(!targets_fallen_ally(Some("ally.lowest(hp_pct)")));
    }

    #[test]
    fn check_strategy_rejects_duplicate_phase_names_and_an_empty_strategy() {
        let duplicate = parsed(&json!({
            "version": 2,
            "phases": [
                { "name": "第一阶段", "rules": [{ "who": "all", "do": "攻击" }] },
                { "name": "第一阶段", "rules": [{ "who": "all", "do": "防御" }] },
            ],
        }));
        assert!(
            check_parsed_strategy(&duplicate, None)
                .iter()
                .any(|problem| problem.contains("阶段名「第一阶段」重复了"))
        );
        assert_eq!(
            check_strategy(&json!({ "version": 2 }), None),
            vec!["策略里没有规则"]
        );
    }

    #[test]
    fn a_table_that_compared_a_unit_with_a_number_fails_check_strategy() {
        let table = json!({
            "version": 2,
            "summary": "测试地下一层",
            "roles": { "角色甲": "治疗" },
            "reactions": [],
            "phases": [
                {
                    "name": "保命",
                    "when": "ally.count(not alive) >= 2 or ally.lowest(hp_pct) < 30",
                    "rules": [{ "who": "all", "do": "防御" }],
                },
            ],
            "rules": [],
        });
        let problems = check_strategy(&table, None);
        assert_eq!(problems.len(), 1);
        assert!(problems[0].starts_with("阶段「保命」的 when 第 "));
        assert!(problems[0].contains(" 个字:"));
        assert!(problems[0].contains("不是数"));
        assert!(problems[0].contains("ally.lowest(hp_pct).hp_pct < 30"));
    }

    #[test]
    fn parse_strategy_edge_cases_match_ts_labels_ids_and_null_handling() {
        let empty_name = errors_of(&json!({
            "version": 2,
            "phases": [{ "name": "", "when": "bad.x", "rules": [] }],
        }));
        assert_eq!(empty_name[0], "第 1 个阶段:缺少 name");
        assert!(empty_name[1].starts_with("阶段「」的 when 第 1 个字:"));

        let missing_name = errors_of(&json!({
            "version": 2,
            "phases": [{ "when": "bad.x", "rules": [] }],
        }));
        assert_eq!(missing_name[0], "第 1 个阶段:缺少 name");
        assert!(missing_name[1].starts_with("阶段「第 1 个」的 when 第 1 个字:"));

        let bad_fields = errors_of(&json!({
            "version": 2,
            "summary": "   ",
            "roles": null,
            "rules": [
                { "who": "all", "do": "道具:不死鸟之尾", "once": null, "itemId": -1, "magicId": 1.5 },
            ],
        }));
        assert!(bad_fields.iter().any(|e| e == "summary 不能是空的"));
        assert!(
            bad_fields
                .iter()
                .any(|e| e == "roles 要写成 {角色名: 定位, ...}")
        );
        assert!(
            bad_fields
                .iter()
                .any(|e| e.contains("once:只能是 true 或 false"))
        );
        assert!(
            bad_fields
                .iter()
                .any(|e| e.contains("itemId:要写成非负整数"))
        );
        assert!(
            bad_fields
                .iter()
                .any(|e| e.contains("magicId:要写成非负整数"))
        );

        // Explicit itemId revive passes check_strategy even with localized Japanese text.
        let id_revive = parsed(&json!({
            "version": 2,
            "rules": [
                { "who": "all", "do": "道具:フェニックスの尾", "to": "ally.first(not alive)", "itemId": 4 },
            ],
        }));
        assert_eq!(
            check_parsed_strategy(&id_revive, None),
            Vec::<String>::new()
        );
    }
}
