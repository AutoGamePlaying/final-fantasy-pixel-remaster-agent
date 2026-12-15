//! Converting the old per-character rule tables (`gambit.rs`) to strategy 2.0 (battle strategy
//! plan §6). Every old vocabulary word is mapped explicitly; unknown words or targets fail loudly
//! instead of being carried into a strategy that cannot run.
//!
//! ```text
//! from_legacy({"角色甲": [{if: "ally.hp_pct < 50", do: "白魔法:测试治疗术",
//!                          target: "hp最低的同伴"}]})
//! // -> rules: [{who: "角色甲", if: "ally.lowest(hp_pct).hp_pct < 50", ...}]
//! ```
//!
//! `enemy.name.X` becomes `enemy.count(name == "X")` (rather than `enemy(X).alive`) so that an
//! old comparison such as `enemy.name.测试小怪 >= 2` keeps its count meaning.
//!
//! Corresponds to `src/skills/battle/rules/legacy.ts` (`docs/migration-plan.md` §6 M5).

use ffpr_data::shared::format_js_number;
use serde_json::Value;

use super::gambit::{
    AILING, ENEMY, ENEMY_LOWEST, ENEMY_NAMED_PREFIX, ENEMY_WEAK_PREFIX, FALLEN, SELF, WEAKEST,
    ailment_of, normalize, parse as parse_legacy, target_of,
};
use super::types::{Strategy, StrategyError, StrategyRoles, StrategyRule};

fn is_js_whitespace(ch: char) -> bool {
    ch.is_whitespace() || ch == '\u{FEFF}'
}

fn js_trim(input: &str) -> &str {
    input.trim_matches(is_js_whitespace)
}

struct LegacyTerm {
    expr: String,
    /// The old value was 0/1, so common count comparisons become a plain truth value.
    is_boolean: bool,
}

fn json_quote_string(value: &str) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| format!("\"{value}\""))
}

fn legacy_term(name: &str) -> Result<LegacyTerm, StrategyError> {
    match name {
        "self.hp" | "self.hp_pct" | "self.mp" => {
            return Ok(LegacyTerm {
                expr: name.to_owned(),
                is_boolean: false,
            });
        }
        "ally.hp_pct" => {
            return Ok(LegacyTerm {
                expr: "ally.lowest(hp_pct).hp_pct".to_owned(),
                is_boolean: false,
            });
        }
        "ally.dead" => {
            return Ok(LegacyTerm {
                expr: "ally.count(not alive)".to_owned(),
                is_boolean: false,
            });
        }
        "party.alive" => {
            return Ok(LegacyTerm {
                expr: "ally.alive".to_owned(),
                is_boolean: false,
            });
        }
        "enemy.count" => {
            return Ok(LegacyTerm {
                expr: "enemy.alive".to_owned(),
                is_boolean: false,
            });
        }
        "enemy.boss" => {
            return Ok(LegacyTerm {
                expr: "battle.boss".to_owned(),
                is_boolean: true,
            });
        }
        "enemy.hp_pct" => {
            return Ok(LegacyTerm {
                expr: "enemy.lowest(hp_pct).hp_pct".to_owned(),
                is_boolean: false,
            });
        }
        "turn" => {
            return Ok(LegacyTerm {
                expr: "turn".to_owned(),
                is_boolean: false,
            });
        }
        _ => {}
    }

    if let Some(wanted) = name.strip_prefix("enemy.name.") {
        return Ok(LegacyTerm {
            expr: format!("enemy.count(name == {})", json_quote_string(wanted)),
            is_boolean: false,
        });
    }
    if let Some(id) = name.strip_prefix("enemy.id.") {
        return Ok(LegacyTerm {
            expr: format!("enemy({id}).alive"),
            is_boolean: true,
        });
    }
    if let Some(element) = name.strip_prefix("enemy.weak.") {
        return Ok(LegacyTerm {
            expr: format!("enemy.count(weak({element}))"),
            is_boolean: false,
        });
    }
    if let Some(element) = name.strip_prefix("enemy.absorbs.") {
        return Ok(LegacyTerm {
            expr: format!("enemy.count(absorbs({element}))"),
            is_boolean: false,
        });
    }
    if let Some(item) = name.strip_prefix("item.") {
        return Ok(LegacyTerm {
            expr: format!("item({item})"),
            is_boolean: false,
        });
    }
    if let Some(status) = name.strip_prefix("ally.status.") {
        return Ok(LegacyTerm {
            expr: format!("ally.count(has({status}))"),
            is_boolean: false,
        });
    }
    if let Some(status) = name.strip_prefix("self.status.") {
        return Ok(LegacyTerm {
            expr: format!("self.has({status})"),
            is_boolean: true,
        });
    }
    Err(StrategyError::new(format!("旧条件里没有「{name}」这个词")))
}

fn simplifies_to(term: &LegacyTerm, op: &str, number: f64) -> Option<bool> {
    if !term.is_boolean {
        return None;
    }
    if (op == ">=" && number == 1.0)
        || (op == ">" && number == 0.0)
        || (op == "==" && number == 1.0)
        || (op == "!=" && number == 0.0)
    {
        return Some(true);
    }
    if (op == "==" && number == 0.0)
        || (op == "<" && number == 1.0)
        || (op == "<=" && number == 0.0)
        || (op == "!=" && number == 1.0)
    {
        return Some(false);
    }
    None
}

fn convert_condition(condition: &str) -> Result<String, StrategyError> {
    let parsed = parse_legacy(condition).map_err(|err| StrategyError::new(err.message))?;
    let mut clauses = Vec::with_capacity(parsed.len());
    for clause in parsed {
        let term = legacy_term(&clause.name)?;
        let (Some(op), Some(number)) = (clause.op.as_deref(), clause.number) else {
            clauses.push(term.expr);
            continue;
        };
        match simplifies_to(&term, op, number) {
            Some(true) => clauses.push(term.expr),
            Some(false) => clauses.push(format!("not ({})", term.expr)),
            None => clauses.push(format!("{} {op} {}", term.expr, format_js_number(number))),
        }
    }
    Ok(clauses.join(" and "))
}

fn convert_target(rule: &Value) -> Result<Option<String>, StrategyError> {
    let target = target_of(rule);
    let Some(target) = target else {
        let raw = rule.as_object().and_then(|obj| obj.get("target"));
        match raw {
            None | Some(Value::Null) => return Ok(None),
            Some(Value::String(s)) if s.is_empty() => return Ok(None),
            Some(Value::String(s)) => {
                return Err(StrategyError::new(format!("旧目标「{s}」不认识")));
            }
            Some(other) => {
                let label = serde_json::to_string(other).unwrap_or_default();
                return Err(StrategyError::new(format!("旧目标「{label}」不认识")));
            }
        }
    };
    if target == ENEMY {
        return Ok(None);
    }
    if target == SELF {
        return Ok(Some("self".to_owned()));
    }
    if target == WEAKEST {
        return Ok(Some("ally.lowest(hp_pct)".to_owned()));
    }
    if target == FALLEN {
        return Ok(Some("ally.first(not alive)".to_owned()));
    }
    if target == AILING {
        return Ok(Some(format!("ally.first(has({}))", ailment_of(rule))));
    }
    if target == ENEMY_LOWEST {
        return Ok(Some("enemy.lowest(hp_pct)".to_owned()));
    }
    if let Some(element) = target.strip_prefix(ENEMY_WEAK_PREFIX) {
        return Ok(Some(format!("enemy.first(weak({element}))")));
    }
    if let Some(name) = target.strip_prefix(ENEMY_NAMED_PREFIX) {
        return Ok(Some(format!("enemy({name})")));
    }
    Err(StrategyError::new(format!("旧目标「{target}」不认识")))
}

/// Converts one old table (`{角色: [{if, do, target}]}`, or its `{battle: ...}` wrapper) to a
/// strategy 2.0 object with flat rules. Returns [`StrategyError`] when the table is malformed.
pub fn from_legacy(v1_table: &Value) -> Result<Strategy, StrategyError> {
    let table = normalize(v1_table);
    let entries = table.entries();
    if entries.is_empty() {
        return Err(StrategyError::new(
            "旧规则表是空的,要写成 {角色名: [规则, ...]}",
        ));
    }
    let mut rules = Vec::new();
    for (actor, source) in entries {
        if source.is_empty() {
            return Err(StrategyError::new(format!("旧规则表里「{actor}」没有规则")));
        }
        for (index, raw) in source.iter().enumerate() {
            let Some(obj) = raw.as_object() else {
                return Err(StrategyError::new(format!(
                    "旧规则表里「{actor}」第 {} 条不是 JSON 对象",
                    index + 1
                )));
            };
            let do_action = obj
                .get("do")
                .and_then(Value::as_str)
                .map(js_trim)
                .filter(|s| !s.is_empty())
                .unwrap_or("攻击")
                .to_owned();
            let if_cond = match obj.get("if").and_then(Value::as_str) {
                Some(raw_if) if !js_trim(raw_if).is_empty() => Some(convert_condition(raw_if)?),
                _ => None,
            };
            let to = convert_target(raw)?;
            let note = obj
                .get("note")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            rules.push(StrategyRule {
                who: actor.to_owned(),
                do_action,
                if_cond,
                to,
                once: None,
                note,
                item_id: None,
                magic_id: None,
            });
        }
    }
    Ok(Strategy {
        version: 2,
        summary: None,
        roles: StrategyRoles::new(),
        reactions: Vec::new(),
        phases: Vec::new(),
        rules,
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::from_legacy;
    use crate::battle::rules::strategy::{check_parsed_strategy, parse_strategy};
    use crate::battle::rules::types::{Strategy, StrategyRoles};

    fn legacy_fixture() -> serde_json::Value {
        json!({
            "角色甲": [
                { "if": "ally.hp_pct < 50", "do": "白魔法:测试治疗术", "target": "hp最低的同伴" },
                {
                    "if": "ally.dead >= 1 and item.不死鸟之尾 > 0",
                    "do": "道具:不死鸟之尾",
                    "target": "倒下的同伴",
                },
                { "if": "enemy.name.测试小怪 >= 2", "do": "攻击", "target": "敌人:测试小怪" },
                { "if": "enemy.id.9001 >= 1", "do": "防御" },
                { "if": "ally.status.毒 >= 1", "do": "白魔法:测试解毒术", "target": "状态:毒" },
                { "if": "party.alive > 0 and enemy.count > 0 and self.hp < 30", "do": "攻击" },
                { "if": "enemy.weak.冰 > 0", "do": "黑魔法:测试冰结术", "target": "敌人:弱冰" },
                {
                    "if": "enemy.absorbs.火 > 0 and self.status.沉默 >= 1 and turn >= 2",
                    "do": "攻击",
                },
                {
                    "if": "enemy.hp_pct < 20 and enemy.boss",
                    "do": "攻击",
                    "target": "敌人:hp最低",
                },
                { "do": "攻击", "target": "自己" },
            ],
        })
    }

    fn reparsed(strategy: &Strategy) -> Result<Strategy, Box<dyn std::error::Error>> {
        let value = serde_json::to_value(strategy)?;
        match parse_strategy(&value) {
            Ok(parsed) => Ok(parsed),
            Err(errors) => Err(errors.join("\n").into()),
        }
    }

    #[test]
    fn every_old_vocabulary_word_and_target_converts() -> Result<(), Box<dyn std::error::Error>> {
        let strategy = from_legacy(&legacy_fixture())?;
        assert_eq!(strategy.version, 2);
        assert_eq!(strategy.roles, StrategyRoles::new());
        assert!(strategy.reactions.is_empty());
        assert!(strategy.phases.is_empty());
        assert_eq!(strategy.rules.len(), 10);
        assert_eq!(strategy.rules[0].who, "角色甲");
        assert_eq!(
            strategy.rules[0].if_cond.as_deref(),
            Some("ally.lowest(hp_pct).hp_pct < 50")
        );
        assert_eq!(strategy.rules[0].to.as_deref(), Some("ally.lowest(hp_pct)"));
        assert_eq!(
            strategy.rules[1].if_cond.as_deref(),
            Some("ally.count(not alive) >= 1 and item(不死鸟之尾) > 0")
        );
        assert_eq!(
            strategy.rules[1].to.as_deref(),
            Some("ally.first(not alive)")
        );
        assert_eq!(
            strategy.rules[2].if_cond.as_deref(),
            Some(r#"enemy.count(name == "测试小怪") >= 2"#)
        );
        assert_eq!(strategy.rules[2].to.as_deref(), Some("enemy(测试小怪)"));
        assert_eq!(
            strategy.rules[3].if_cond.as_deref(),
            Some("enemy(9001).alive")
        );
        assert_eq!(strategy.rules[3].to, None);
        assert_eq!(
            strategy.rules[4].if_cond.as_deref(),
            Some("ally.count(has(毒)) >= 1")
        );
        assert_eq!(strategy.rules[4].to.as_deref(), Some("ally.first(has(毒))"));
        assert_eq!(
            strategy.rules[5].if_cond.as_deref(),
            Some("ally.alive > 0 and enemy.alive > 0 and self.hp < 30")
        );
        assert_eq!(
            strategy.rules[6].if_cond.as_deref(),
            Some("enemy.count(weak(冰)) > 0")
        );
        assert_eq!(
            strategy.rules[6].to.as_deref(),
            Some("enemy.first(weak(冰))")
        );
        assert_eq!(
            strategy.rules[7].if_cond.as_deref(),
            Some("enemy.count(absorbs(火)) > 0 and self.has(沉默) and turn >= 2")
        );
        assert_eq!(
            strategy.rules[8].if_cond.as_deref(),
            Some("enemy.lowest(hp_pct).hp_pct < 20 and battle.boss")
        );
        assert_eq!(
            strategy.rules[8].to.as_deref(),
            Some("enemy.lowest(hp_pct)")
        );
        assert_eq!(strategy.rules[9].to.as_deref(), Some("self"));
        assert_eq!(reparsed(&strategy)?, strategy);
        assert_eq!(check_parsed_strategy(&strategy, None), Vec::<String>::new());
        Ok(())
    }

    #[test]
    fn the_old_battle_wrapper_and_one_command_plans_still_convert()
    -> Result<(), Box<dyn std::error::Error>> {
        let wrapped = from_legacy(&json!({
            "battle": { "角色甲": [{ "if": "self.mp >= 4", "do": "黑魔法:测试闪雷术" }] },
        }))?;
        assert_eq!(wrapped.rules.len(), 1);
        let plan = from_legacy(&json!({ "角色甲": "攻击" }))?;
        assert_eq!(plan.rules.len(), 1);
        assert_eq!(plan.rules[0].do_action, "攻击");
        Ok(())
    }

    #[test]
    fn a_malformed_old_table_fails_with_a_chinese_message() {
        assert!(from_legacy(&json!({})).is_err());
        assert!(from_legacy(&json!({ "角色甲": [] })).is_err());
        assert!(
            from_legacy(&json!({ "角色甲": [{ "if": "self.hp", "target": "不存在" }] })).is_err()
        );
    }

    #[test]
    fn legacy_boolean_simplifications_notes_and_json_shape_match_ts()
    -> Result<(), Box<dyn std::error::Error>> {
        let strategy = from_legacy(&json!({
            "角色甲": [
                {
                    "if": "enemy.id.9001 == 0 and enemy.id.9002 >= 2 and self.status.毒 < 1",
                    "do": "防御",
                    "note": "备忘",
                },
            ],
        }))?;
        let serialized = serde_json::to_string(&strategy)?;
        assert_eq!(
            serialized,
            r#"{"version":2,"roles":{},"reactions":[],"phases":[],"rules":[{"who":"角色甲","do":"防御","if":"not (enemy(9001).alive) and enemy(9002).alive >= 2 and not (self.has(毒))","note":"备忘"}]}"#
        );
        Ok(())
    }
}
