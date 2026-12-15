//! Battle rule tables (control plan §4.6): each character has rules, checked top down, and the
//! first whose condition holds and that can be done right now is done (FF12's Gambits).
//!
//! Conditions are clauses joined by `"and"` or `且`, each `name op number` or a bare name (true
//! when non-zero), over a fixed vocabulary ([`VOCABULARY`]). A rule that cannot be done is
//! skipped like a false condition so the next rule takes over.
//!
//! Corresponds to `src/skills/battle/rules/gambit.ts` (`docs/migration-plan.md` §6 M5).

use std::collections::{BTreeMap, HashSet};
use std::sync::OnceLock;

use ffpr_data::shared::{
    Json, UnknownGame, by_key, format_js_number, is_record, num, py_round, records, truthy,
};
use serde::{Deserialize, Serialize};
use serde_json::{Number, Value};

use super::catalog::{
    BattleCatalog, CatalogItem, ItemEffect, MagicEffect, default_catalog, display_name,
};
use super::elements::{ELEMENT_NAMES, Element, ElementKnowledge, EnemyResistances, is_element};
use super::types::{OrderedMap, SnapshotUnit, StrategyRule};

/// Supported condition comparison operators in canonical order.
pub const OPS: [&str; 6] = ["<=", ">=", "==", "!=", "<", ">"];

/// Evaluates one comparison operator from [`OPS`].
pub fn apply_op(op: &str, left: f64, right: f64) -> Option<bool> {
    match op {
        "<=" => Some(left <= right),
        ">=" => Some(left >= right),
        "==" => Some(left == right),
        "!=" => Some(left != right),
        "<" => Some(left < right),
        ">" => Some(left > right),
        _ => None,
    }
}

/// Vocabulary in the exact order its help text lists it.
pub const VOCABULARY: [(&str, &str); 17] = [
    ("self.hp", "自己的 HP"),
    ("self.hp_pct", "自己的 HP 百分比"),
    ("self.mp", "自己的 MP"),
    ("ally.hp_pct", "活着的同伴(含自己)里最低的 HP 百分比"),
    ("ally.dead", "倒下的同伴人数"),
    ("party.alive", "活着的人数"),
    ("enemy.count", "活着的敌人数"),
    ("enemy.boss", "是否首领战(1/0)"),
    ("enemy.hp_pct", "活着的敌人里最低的 HP 百分比"),
    (
        "enemy.name.<怪名>",
        "有几只活着的敌人叫这个名字,如 enemy.name.喧嚣鬼",
    ),
    (
        "enemy.id.<编号>",
        "有几只活着的敌人是这个编号,如 enemy.id.282",
    ),
    (
        "enemy.weak.<属性>",
        "有几只活着的敌人弱这个属性,如 enemy.weak.冰",
    ),
    (
        "enemy.absorbs.<属性>",
        "有几只活着的敌人吸收这个属性,如 enemy.absorbs.冰",
    ),
    ("turn", "这个角色第几次行动(从 1 数)"),
    (
        "item.<道具名或编号>",
        "背包里这种道具的数量,如 item.不死鸟之尾 或 item.4",
    ),
    (
        "ally.status.<状态>",
        "有这个状态的同伴人数,如 ally.status.麻痹(桥插件 0.6.3+)",
    ),
    ("self.status.<状态>", "自己有这个状态时为 1"),
];

/// Names that carry a game word after their prefix.
pub const OPEN_ENDED: [&str; 7] = [
    "item.",
    "ally.status.",
    "self.status.",
    "enemy.name.",
    "enemy.id.",
    "enemy.weak.",
    "enemy.absorbs.",
];

const ELEMENT_PREFIXES: [&str; 2] = ["enemy.weak.", "enemy.absorbs."];
const ID_PREFIX: &str = "enemy.id.";

pub const ENEMY: &str = "敌人";
pub const ENEMY_LOWEST: &str = "敌人:hp最低";
pub const ENEMY_NAMED_PREFIX: &str = "敌人:";
pub const ENEMY_WEAK_PREFIX: &str = "敌人:弱";
pub const SELF: &str = "自己";
pub const WEAKEST: &str = "hp最低的同伴";
pub const FALLEN: &str = "倒下的同伴";
pub const AILING: &str = "状态";

/// Actions the bridge can carry out in the five games without a readable magic list (task 21).
pub const SIMPLE_ACTIONS: [&str; 3] = ["攻击", "防御", "道具"];

/// Canonical target strings in display order (written with or without spaces; empty means default).
pub const TARGETS: [(&str, &str); 5] = [
    ("敌人", ENEMY),
    ("", ENEMY),
    ("自己", SELF),
    ("hp最低的同伴", WEAKEST),
    ("倒下的同伴", FALLEN),
];

/// Python's `str()` for values rules carry, so `null`/`None` does not become `"undefined"`.
fn py_string(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => "None".to_owned(),
        Some(Value::String(text)) => text.clone(),
        Some(Value::Bool(true)) => "True".to_owned(),
        Some(Value::Bool(false)) => "False".to_owned(),
        Some(Value::Number(number)) => {
            if let Some(i) = number.as_i64() {
                i.to_string()
            } else if let Some(u) = number.as_u64() {
                u.to_string()
            } else if let Some(f) = number.as_f64() {
                format_js_number(f)
            } else {
                number.to_string()
            }
        }
        Some(other) => serde_json::to_string(other).unwrap_or_default(),
    }
}

fn exact_i64(number: &Number) -> Option<i64> {
    if let Some(i) = number.as_i64() {
        return Some(i);
    }
    if let Some(u) = number.as_u64() {
        return i64::try_from(u).ok();
    }
    let f = number.as_f64()?;
    if f.is_finite() && f.fract() == 0.0 && f.abs() <= 9_007_199_254_740_991.0 {
        Some(f as i64)
    } else {
        None
    }
}

/// Whether a rule's `do` revives. The data id is the truth when the rule carries `itemId` or
/// `magicId`; otherwise the display name is looked up in the catalog.
pub fn is_revive_action(action: &str, rule: Option<&Value>, catalog: &BattleCatalog) -> bool {
    if let Some(map) = rule.and_then(Value::as_object) {
        if let Some(Value::Number(n)) = map.get("itemId") {
            return exact_i64(n)
                .and_then(|id| catalog.item(id))
                .is_some_and(|item| item.effects.contains(&ItemEffect::Revive));
        }
        if let Some(Value::Number(n)) = map.get("magicId") {
            return exact_i64(n)
                .and_then(|id| catalog.magic(id))
                .is_some_and(|spell| spell.effects.contains(&MagicEffect::Revive));
        }
    }
    is_revive_action_by_text(action, catalog)
}

/// Typed helper for [`StrategyRule`] matching [`is_revive_action`].
pub fn is_revive_rule(rule: &StrategyRule, catalog: &BattleCatalog) -> bool {
    if let Some(item_id) = rule.item_id {
        return catalog
            .item(item_id)
            .is_some_and(|item| item.effects.contains(&ItemEffect::Revive));
    }
    if let Some(magic_id) = rule.magic_id {
        return catalog
            .magic(magic_id)
            .is_some_and(|spell| spell.effects.contains(&MagicEffect::Revive));
    }
    is_revive_action_by_text(&rule.do_action, catalog)
}

fn is_revive_action_by_text(action: &str, catalog: &BattleCatalog) -> bool {
    let trimmed = action.trim();
    let Some(separator) = trimmed.find(':') else {
        return false;
    };
    let command = trimmed[..separator].trim();
    let ability = trimmed[separator + 1..].trim();
    let numeric = if !ability.is_empty() && ability.bytes().all(|b| b.is_ascii_digit()) {
        ability.parse::<i64>().ok()
    } else {
        None
    };
    if command == "道具" {
        let found = match numeric {
            Some(id) => catalog.item(id),
            None => catalog.item_by_name(ability),
        };
        found.is_some_and(|item| item.effects.contains(&ItemEffect::Revive))
    } else {
        let found = match numeric {
            Some(id) => catalog.magic(id),
            None => catalog.magic_by_name(ability.strip_suffix('+').unwrap_or(ability)),
        };
        found.is_some_and(|spell| spell.effects.contains(&MagicEffect::Revive))
    }
}

/// Returns `ENEMY`, `SELF`, `WEAKEST`, `FALLEN`, `AILING`, `ENEMY_LOWEST`, `敌人:弱<属性>`,
/// `敌人:<怪名>`, or `None` if unrecognized.
pub fn target_of(rule: &Value) -> Option<String> {
    let raw = rule
        .as_object()
        .and_then(|map| map.get("target"))
        .filter(|val| truthy(val));
    let text = match raw {
        Some(value) => py_string(Some(value)).replace(' ', ""),
        None => String::new(),
    };
    if text.starts_with("状态:") && text.len() > "状态:".len() {
        return Some(AILING.to_owned());
    }
    if text == ENEMY_LOWEST {
        return Some(ENEMY_LOWEST.to_owned());
    }
    if let Some(element) = text.strip_prefix(ENEMY_WEAK_PREFIX) {
        return is_element(element).then_some(text);
    }
    if text.starts_with(ENEMY_NAMED_PREFIX) && text.len() > ENEMY_NAMED_PREFIX.len() {
        return Some(text);
    }
    TARGETS
        .iter()
        .find_map(|&(key, mapped)| (key == text).then(|| mapped.to_owned()))
}

/// Extracts the ailment name from a `状态:<ailment>` target, stripping spaces.
pub fn ailment_of(rule: &Value) -> String {
    let raw = rule
        .as_object()
        .and_then(|map| map.get("target"))
        .filter(|val| truthy(val));
    let text = match raw {
        Some(value) => py_string(Some(value)).replace(' ', ""),
        None => String::new(),
    };
    text.strip_prefix("状态:").unwrap_or(&text).to_owned()
}

// The bridge sends a condition's type when its name reads empty (0.6.6): the game's own words
// for them, as the rules and the player write them.
pub const STATUS_ZH: [(&str, &str); 27] = [
    ("Poison", "毒"),
    ("Silence", "沉默"),
    ("Sleep", "睡眠"),
    ("Paralysis", "麻痹"),
    ("Blind", "黑暗"),
    ("Mineralization", "石化"),
    ("SlowlyMineralization", "渐渐石化"),
    ("Confusion", "混乱"),
    ("Slow", "减速"),
    ("Stop", "停止"),
    ("Zombie", "僵尸"),
    ("Frog", "青蛙"),
    ("Child", "迷你"),
    ("Pig", "猪"),
    ("Aging", "老化"),
    ("Bersak", "狂暴"),
    ("Curse", "诅咒"),
    ("UnableFight", "战斗不能"),
    ("Dying", "濒死"),
    ("Heist", "加速"),
    ("Regeneration", "再生"),
    ("Proteus", "防护"),
    ("Shell", "魔法防护"),
    ("Reflex", "反射"),
    ("Blink", "分身"),
    ("Transparent", "隐身"),
    ("Leviteto", "浮空"),
];

/// Looks up the Chinese status name for a bridge condition enum name.
pub fn status_zh(raw: &str) -> Option<&'static str> {
    STATUS_ZH
        .iter()
        .find_map(|&(en, zh)| (en == raw).then_some(zh))
}

/// A unit's status conditions in Chinese; empty names (older bridges) are dropped.
pub fn statuses(unit: &Value) -> Vec<String> {
    let Some(values) = unit
        .as_object()
        .and_then(|map| map.get("status"))
        .and_then(Value::as_array)
    else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for status in values {
        let Some(raw) = status.as_str() else {
            continue;
        };
        if raw.is_empty() {
            continue;
        }
        out.push(status_zh(raw).unwrap_or(raw).to_owned());
    }
    out
}

fn statuses_record(unit: &Json) -> Vec<String> {
    let Some(values) = unit.get("status").and_then(Value::as_array) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for status in values {
        let Some(raw) = status.as_str() else {
            continue;
        };
        if raw.is_empty() {
            continue;
        }
        out.push(status_zh(raw).unwrap_or(raw).to_owned());
    }
    out
}

/// Error raised while parsing or evaluating a legacy gambit rule condition.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct RuleError {
    pub message: String,
}

impl RuleError {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

fn hp_of(unit: &Json) -> f64 {
    unit.get("hp").and_then(num).unwrap_or(0.0)
}

fn alive_players(players: &[Json]) -> Vec<&Json> {
    players
        .iter()
        .filter(|player| hp_of(player) > 0.0)
        .collect()
}

fn alive_enemies(enemies: &[Json]) -> Vec<&Json> {
    enemies.iter().filter(|enemy| hp_of(enemy) > 0.0).collect()
}

fn pct(unit: &Json) -> f64 {
    let top = unit.get("maxHp").and_then(num).unwrap_or(0.0);
    if top != 0.0 {
        (100.0 * hp_of(unit)) / top
    } else {
        100.0
    }
}

fn is_js_whitespace(ch: char) -> bool {
    ch.is_whitespace() || ch == '\u{FEFF}'
}

/// JavaScript `Number.parseInt(text, 10)` returning a finite `f64` or `None` for `NaN`.
fn js_parse_int_10(raw: &str) -> Option<f64> {
    let trimmed = raw.trim_start_matches(is_js_whitespace);
    let bytes = trimmed.as_bytes();
    let mut index = 0;
    let negative = match bytes.get(index) {
        Some(b'-') => {
            index += 1;
            true
        }
        Some(b'+') => {
            index += 1;
            false
        }
        _ => false,
    };
    let start = index;
    while bytes.get(index).is_some_and(u8::is_ascii_digit) {
        index += 1;
    }
    if index == start {
        return None;
    }
    let mut acc = 0.0_f64;
    for &b in &bytes[start..index] {
        acc = acc * 10.0 + f64::from(b - b'0');
    }
    let result = if negative { -acc } else { acc };
    result.is_finite().then_some(result)
}

fn vocabulary_keys_text() -> String {
    VOCABULARY
        .iter()
        .map(|(k, _)| *k)
        .collect::<Vec<_>>()
        .join("、")
}

/// What the conditions read at one actor's turn.
pub struct Situation<'a> {
    pub actor: String,
    pub players: Vec<Json>,
    pub enemies: Vec<Json>,
    pub turn: i64,
    pub boss: bool,
    /// The game's `MonsterParty.NotEscape`; the strategy skips `逃跑` (Flee) rules when true (11-05).
    pub not_escape: bool,
    pub elements: Option<&'a dyn ElementKnowledge>,
    pub items: BTreeMap<String, i64>,
    /// Item ids for `item.<id>` clauses; names remain display aliases (task 66).
    pub catalog: BattleCatalog,
}

impl<'a> Situation<'a> {
    pub fn new(actor: impl Into<String>, players: Vec<Json>, enemies: Vec<Json>) -> Self {
        Self {
            actor: actor.into(),
            players,
            enemies,
            turn: 1,
            boss: false,
            not_escape: false,
            elements: None,
            items: BTreeMap::new(),
            catalog: default_catalog().clone(),
        }
    }

    pub fn with_turn(mut self, turn: i64) -> Self {
        self.turn = turn;
        self
    }

    pub fn with_boss(mut self, boss: bool) -> Self {
        self.boss = boss;
        self
    }

    pub fn with_items(mut self, items: BTreeMap<String, i64>) -> Self {
        self.items = items;
        self
    }

    pub fn with_elements(mut self, elements: Option<&'a dyn ElementKnowledge>) -> Self {
        self.elements = elements;
        self
    }

    pub fn with_not_escape(mut self, not_escape: bool) -> Self {
        self.not_escape = not_escape;
        self
    }

    pub fn with_catalog(mut self, catalog: BattleCatalog) -> Self {
        self.catalog = catalog;
        self
    }

    pub fn me(&self) -> Json {
        self.players
            .iter()
            .find(|player| player.get("name").and_then(Value::as_str) == Some(self.actor.as_str()))
            .cloned()
            .unwrap_or_default()
    }

    pub fn value(&self, name: &str) -> Result<f64, RuleError> {
        let me = self.me();
        let alive = alive_players(&self.players);
        let foes = alive_enemies(&self.enemies);
        match name {
            "self.hp" => return Ok(hp_of(&me)),
            "self.hp_pct" => return Ok(pct(&me)),
            "self.mp" => return Ok(me.get("mp").and_then(num).unwrap_or(0.0)),
            "ally.hp_pct" => {
                return Ok(if alive.is_empty() {
                    100.0
                } else {
                    alive.iter().map(|u| pct(u)).fold(f64::INFINITY, f64::min)
                });
            }
            "ally.dead" => return Ok((self.players.len() - alive.len()) as f64),
            "party.alive" => return Ok(alive.len() as f64),
            "enemy.count" => return Ok(foes.len() as f64),
            "enemy.boss" => return Ok(if self.boss { 1.0 } else { 0.0 }),
            "enemy.hp_pct" => {
                return Ok(if foes.is_empty() {
                    0.0
                } else {
                    foes.iter().map(|u| pct(u)).fold(f64::INFINITY, f64::min)
                });
            }
            "turn" => return Ok(self.turn as f64),
            _ => {}
        }
        if let Some(wanted) = name.strip_prefix("enemy.name.") {
            let count = foes
                .iter()
                .filter(|enemy| py_string(enemy.get("name")) == wanted)
                .count();
            return Ok(count as f64);
        }
        if let Some(raw_id) = name.strip_prefix(ID_PREFIX) {
            let Some(wanted) = js_parse_int_10(raw_id) else {
                return Err(RuleError::new(format!("编号「{raw_id}」不是数字")));
            };
            let count = foes
                .iter()
                .filter(|enemy| enemy.get("id").and_then(num) == Some(wanted))
                .count();
            return Ok(count as f64);
        }
        if let Some(element_prefix) = ELEMENT_PREFIXES
            .iter()
            .copied()
            .find(|prefix| name.starts_with(prefix))
        {
            let wanted_str = &name[element_prefix.len()..];
            let Some(wanted) = Element::from_zh(wanted_str) else {
                return Err(RuleError::new(format!(
                    "属性「{wanted_str}」不认识;能用:{}",
                    ELEMENT_NAMES.join("、")
                )));
            };
            let count = foes
                .iter()
                .filter(|enemy| {
                    let Some(knowledge) = self.elements else {
                        return false;
                    };
                    let Some(info) = knowledge.lookup(&Value::Object((**enemy).clone())) else {
                        return false;
                    };
                    let list = if element_prefix == "enemy.weak." {
                        &info.weak
                    } else {
                        &info.absorb
                    };
                    list.contains(&wanted)
                })
                .count();
            return Ok(count as f64);
        }
        if let Some(wanted) = name.strip_prefix("item.") {
            let id = if !wanted.is_empty() && wanted.bytes().all(|b| b.is_ascii_digit()) {
                wanted.parse::<i64>().ok()
            } else {
                self.catalog.item_by_name(wanted).map(|item| item.id)
            };
            let mut total = 0_i64;
            if let Some(wanted_id) = id {
                for (item, &count) in &self.items {
                    if self.catalog.item_by_name(item).map(|i| i.id) == Some(wanted_id) {
                        total += count;
                    }
                }
            }
            return Ok(total as f64);
        }
        if name.starts_with("ally.status.") || name.starts_with("self.status.") {
            let wanted = name
                .find('.')
                .and_then(|first| name[first + 1..].find('.').map(|second| first + 1 + second))
                .map_or("", |second| &name[second + 1..]);
            let count = if name.starts_with("self.") {
                usize::from(
                    statuses_record(&me)
                        .iter()
                        .any(|status| status.contains(wanted)),
                )
            } else {
                self.players
                    .iter()
                    .filter(|unit| {
                        statuses_record(unit)
                            .iter()
                            .any(|status| status.contains(wanted))
                    })
                    .count()
            };
            return Ok(count as f64);
        }
        Err(RuleError::new(format!(
            "条件里没有「{name}」这个词;能用的:{}",
            vocabulary_keys_text()
        )))
    }
}

/// One parsed legacy condition clause: `(name, op, number)`.
#[derive(Debug, Clone, PartialEq)]
pub struct Clause {
    pub name: String,
    pub op: Option<String>,
    pub number: Option<f64>,
}

fn match_separator_at(text: &str, start: usize) -> Option<usize> {
    let rest = &text[start..];
    let mut ws1_len = 0;
    for ch in rest.chars() {
        if is_js_whitespace(ch) {
            ws1_len += ch.len_utf8();
        } else {
            break;
        }
    }
    if ws1_len > 0
        && let Some(after_and) = rest[ws1_len..].strip_prefix("and")
    {
        let mut ws2_len = 0;
        for ch in after_and.chars() {
            if is_js_whitespace(ch) {
                ws2_len += ch.len_utf8();
            } else {
                break;
            }
        }
        if ws2_len > 0 {
            return Some(start + ws1_len + "and".len() + ws2_len);
        }
    }
    if let Some(after_qie) = rest[ws1_len..].strip_prefix('且') {
        let mut ws2_len = 0;
        for ch in after_qie.chars() {
            if is_js_whitespace(ch) {
                ws2_len += ch.len_utf8();
            } else {
                break;
            }
        }
        return Some(start + ws1_len + '且'.len_utf8() + ws2_len);
    }
    None
}

fn split_condition_clauses(trimmed: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut last = 0;
    let mut pos = 0;
    while pos < trimmed.len() {
        if let Some(end) = match_separator_at(trimmed, pos) {
            parts.push(&trimmed[last..pos]);
            last = end;
            pos = end;
        } else if let Some(ch) = trimmed[pos..].chars().next() {
            pos += ch.len_utf8();
        } else {
            break;
        }
    }
    parts.push(&trimmed[last..]);
    parts
}

fn is_clause_word_char(ch: char) -> bool {
    matches!(ch, 'a'..='z' | '_' | '.' | '\u{4E00}'..='\u{9FFF}' | '0'..='9')
}

/// Matches `CLAUSE = /^\s*([a-z_.一-鿿0-9]+)\s*(?:(<=|>=|==|!=|<|>)\s*(-?\d+(?:\.\d+)?))?\s*$/u`.
fn parse_clause_part(part: &str) -> Option<(String, Option<String>, Option<f64>)> {
    let trimmed = part.trim_matches(is_js_whitespace);
    let mut index = 0;
    for ch in trimmed.chars() {
        if is_clause_word_char(ch) {
            index += ch.len_utf8();
        } else {
            break;
        }
    }
    if index == 0 {
        return None;
    }
    let name = trimmed[..index].to_owned();
    let rest = trimmed[index..].trim_start_matches(is_js_whitespace);
    if rest.is_empty() {
        return Some((name, None, None));
    }
    let op = OPS
        .iter()
        .copied()
        .find(|candidate| rest.starts_with(candidate))?;
    let num_str = rest[op.len()..].trim_start_matches(is_js_whitespace);
    if !is_clause_number(num_str) {
        return None;
    }
    let number = num_str.parse::<f64>().ok()?;
    Some((name, Some(op.to_owned()), Some(number)))
}

fn is_clause_number(text: &str) -> bool {
    let bytes = text.as_bytes();
    let mut index = 0;
    if bytes.get(index) == Some(&b'-') {
        index += 1;
    }
    let digits_start = index;
    while bytes.get(index).is_some_and(u8::is_ascii_digit) {
        index += 1;
    }
    if index == digits_start {
        return false;
    }
    if bytes.get(index) == Some(&b'.') {
        index += 1;
        let frac_start = index;
        while bytes.get(index).is_some_and(u8::is_ascii_digit) {
            index += 1;
        }
        if index == frac_start {
            return false;
        }
    }
    index == bytes.len()
}

/// Reads a legacy condition into clauses. Reports unknown words or malformed syntax via
/// [`RuleError`].
pub fn parse(condition: &str) -> Result<Vec<Clause>, RuleError> {
    let trimmed = condition.trim_matches(is_js_whitespace);
    let mut clauses = Vec::new();
    for part in split_condition_clauses(trimmed) {
        let Some((name, op, number)) = parse_clause_part(part) else {
            return Err(RuleError::new(format!(
                "看不懂条件「{part}」:写成 名字 比较符 数字,如 ally.hp_pct < 50"
            )));
        };
        let in_vocab = VOCABULARY.iter().any(|(key, _)| *key == name);
        let open_ended = OPEN_ENDED
            .iter()
            .any(|prefix| name.starts_with(prefix) && name.len() > prefix.len());
        if !in_vocab && !open_ended {
            return Err(RuleError::new(format!(
                "条件里没有「{name}」这个词;能用的:{}",
                vocabulary_keys_text()
            )));
        }
        if let Some(raw_id) = name.strip_prefix(ID_PREFIX)
            && (raw_id.is_empty() || !raw_id.bytes().all(|b| b.is_ascii_digit()))
        {
            return Err(RuleError::new(format!(
                "编号「{raw_id}」不是数字,要写成 enemy.id.282"
            )));
        }
        if let Some(element_prefix) = ELEMENT_PREFIXES
            .iter()
            .copied()
            .find(|prefix| name.starts_with(prefix))
        {
            let elem = &name[element_prefix.len()..];
            if !is_element(elem) {
                return Err(RuleError::new(format!(
                    "属性「{elem}」不认识;能用:{}",
                    ELEMENT_NAMES.join("、")
                )));
            }
        }
        clauses.push(Clause { name, op, number });
    }
    Ok(clauses)
}

/// Evaluates whether a legacy condition holds for `situation`. `None` or `""` always holds.
pub fn holds(condition: Option<&str>, situation: &Situation<'_>) -> Result<bool, RuleError> {
    let Some(cond) = condition else {
        return Ok(true);
    };
    if cond.is_empty() {
        return Ok(true);
    }
    for clause in parse(cond)? {
        let value = situation.value(&clause.name)?;
        if clause.op.is_none() && (value == 0.0 || value.is_nan()) {
            return Ok(false);
        }
        if let (Some(op), Some(number)) = (clause.op.as_deref(), clause.number) {
            let Some(passed) = apply_op(op, value, number) else {
                return Err(RuleError::new(format!("不认识的比较符「{op}」")));
            };
            if !passed {
                return Ok(false);
            }
        }
    }
    Ok(true)
}

/// Returns the condition with every word's value filled in, for the battle record:
/// `ally.hp_pct < 50` at 38% reads `ally.hp_pct(38) < 50`. An empty/absent condition reads `""`.
pub fn explain(condition: Option<&str>, situation: &Situation<'_>) -> Result<String, RuleError> {
    let Some(cond) = condition else {
        return Ok(String::new());
    };
    if cond.is_empty() {
        return Ok(String::new());
    }
    let mut parts = Vec::new();
    for clause in parse(cond)? {
        let value = situation.value(&clause.name)?;
        let shown = format_js_number(py_round(value, 1));
        let comparison = match (clause.op.as_deref(), clause.number) {
            (Some(op), Some(number)) => format!(" {op} {}", format_js_number(number)),
            _ => String::new(),
        };
        parts.push(format!("{}({shown}){comparison}", clause.name));
    }
    Ok(parts.join(" and "))
}

/// One resolved legacy rule action.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Action {
    pub command: String,
    pub ability: String,
    pub target: String,
    pub whom: Option<String>,
    /// The chosen enemy's index among living enemies, or `None` for the game's default cursor.
    pub enemy: Option<usize>,
    /// Which rule (1-based) chose it; `0` for the fallback attack.
    pub rule: usize,
    /// Item content id behind the display name (task 66).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub item_id: Option<i64>,
    /// Magic ability id behind the display name (task 66).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub magic_id: Option<i64>,
}

/// The rule's action with its target resolved, or `None` when it has no one to act on.
pub fn action_of(rule: &Json, index: usize, situation: &Situation<'_>) -> Option<Action> {
    let action_text = match rule.get("do").filter(|v| truthy(v)) {
        Some(val) => py_string(Some(val)),
        None => "攻击".to_owned(),
    };
    let (command, ability) = match action_text.find(':') {
        Some(sep) => (&action_text[..sep], &action_text[sep + 1..]),
        None => (action_text.as_str(), ""),
    };
    let rule_value = Value::Object(rule.clone());
    let requested = target_of(&rule_value).unwrap_or_else(|| ENEMY.to_owned());
    let mut target = requested.clone();
    let mut enemy: Option<usize> = None;
    if requested == ENEMY_LOWEST
        || requested.starts_with(ENEMY_WEAK_PREFIX)
        || requested.starts_with(ENEMY_NAMED_PREFIX)
    {
        let foes = alive_enemies(&situation.enemies);
        if requested == ENEMY_LOWEST {
            let mut best: Option<usize> = None;
            for (idx, foe) in foes.iter().enumerate() {
                match best {
                    None => best = Some(idx),
                    Some(best_idx) => {
                        let current = foes[best_idx];
                        let foe_pct = pct(foe);
                        let cur_pct = pct(current);
                        let lower = foe_pct < cur_pct
                            || (foe_pct == cur_pct && hp_of(foe) < hp_of(current));
                        if lower {
                            best = Some(idx);
                        }
                    }
                }
            }
            enemy = best;
        } else if let Some(element_str) = requested.strip_prefix(ENEMY_WEAK_PREFIX) {
            let element = Element::from_zh(element_str)?;
            enemy = foes.iter().position(|foe| {
                let Some(knowledge) = situation.elements else {
                    return false;
                };
                knowledge
                    .lookup(&Value::Object((*foe).clone()))
                    .is_some_and(|info| info.weak.contains(&element))
            });
        } else if let Some(wanted) = requested.strip_prefix(ENEMY_NAMED_PREFIX) {
            enemy = foes
                .iter()
                .position(|foe| py_string(foe.get("name")) == wanted);
        }
        enemy?;
        target = ENEMY.to_owned();
    }

    let alive = alive_players(&situation.players);
    let mut whom: Option<String> = None;
    if target == SELF {
        whom = Some(situation.actor.clone());
    } else if target == WEAKEST {
        let mut iter = alive.iter();
        let mut best = *iter.next()?;
        for &player in iter {
            if pct(player) < pct(best) {
                best = player;
            }
        }
        whom = Some(py_string(best.get("name")));
    } else if target == FALLEN {
        let first = situation
            .players
            .iter()
            .find(|player| hp_of(player) <= 0.0)?;
        whom = Some(py_string(first.get("name")));
    } else if target == AILING {
        let wanted = ailment_of(&rule_value);
        let ailing = alive.iter().find(|player| {
            statuses_record(player)
                .iter()
                .any(|status| status.contains(&wanted))
        })?;
        whom = Some(py_string(ailing.get("name")));
    }

    Some(Action {
        command: command.trim().to_owned(),
        ability: ability.trim().to_owned(),
        target,
        whom,
        enemy,
        rule: index,
        item_id: None,
        magic_id: None,
    })
}

/// Returns the first rule that holds and has someone to act on; 1-based rule indices in `skip`
/// were tried and could not be done. Falls back to attacking (`rule: 0`).
pub fn choose(
    rules: &[Json],
    situation: &Situation<'_>,
    skip: Option<&HashSet<usize>>,
) -> Result<Action, RuleError> {
    for (offset, rule) in rules.iter().enumerate() {
        let index = offset + 1;
        if skip.is_some_and(|set| set.contains(&index)) {
            continue;
        }
        let cond = rule.get("if").and_then(Value::as_str);
        if !holds(cond, situation)? {
            continue;
        }
        if let Some(action) = action_of(rule, index, situation) {
            return Ok(action);
        }
    }
    Ok(Action {
        command: "攻击".to_owned(),
        ability: String::new(),
        target: ENEMY.to_owned(),
        whom: None,
        enemy: None,
        rule: 0,
        item_id: None,
        magic_id: None,
    })
}

/// Checks a legacy rule table before battle and returns a list of Chinese problem descriptions
/// (`[]` when valid). In the five games whose battle magic list the bridge cannot read (task 21),
/// only `攻击`, `防御`, and `道具` are accepted as actions.
pub fn check(table: &Value, game: &str) -> Result<Vec<String>, UnknownGame> {
    let mut problems = Vec::new();
    let simple_actions = by_key(game)?.key != "ff5";
    let rules_by_actor = table.as_object().and_then(|map| {
        if let Some(inner) = map.get("battle") {
            inner.as_object()
        } else {
            Some(map)
        }
    });
    let Some(rules_by_actor) = rules_by_actor.filter(|map| !map.is_empty()) else {
        return Ok(vec!["规则表要写成 {角色名: [规则, ...]}".to_owned()]);
    };

    for (actor, rules) in rules_by_actor {
        let Some(items) = rules.as_array().filter(|list| !list.is_empty()) else {
            problems.push(format!("{actor}:规则要写成列表"));
            continue;
        };
        for (offset, rule) in items.iter().enumerate() {
            let index = offset + 1;
            let Some(rule_obj) = rule
                .as_object()
                .filter(|obj| obj.get("do").is_some_and(truthy))
            else {
                problems.push(format!("{actor} 第 {index} 条:缺少 do"));
                continue;
            };
            if simple_actions {
                let action = py_string(rule_obj.get("do"));
                let command = match action.find(':') {
                    Some(sep) => action[..sep].trim(),
                    None => action.trim(),
                };
                if !SIMPLE_ACTIONS.contains(&command) {
                    problems.push(format!(
                        "{actor} 第 {index} 条:「{action}」不能用;这一作只能用攻击、防御、道具:道具名(桥插件读不到战斗中的魔法列表)"
                    ));
                }
            }
            if let Some(cond_val) = rule_obj.get("if").filter(|val| truthy(val))
                && let Err(error) = parse(&py_string(Some(cond_val)))
            {
                problems.push(format!("{actor} 第 {index} 条:{}", error.message));
            }
            match target_of(rule) {
                None => {
                    problems.push(format!(
                        "{actor} 第 {index} 条:目标「{}」不认识;能用:敌人、自己、hp最低的同伴、倒下的同伴、状态:毒(有这个状态的同伴)",
                        py_string(rule_obj.get("target"))
                    ));
                }
                Some(ref target)
                    if target == FALLEN
                        && !is_revive_action(
                            &py_string(rule_obj.get("do")),
                            Some(rule),
                            default_catalog(),
                        ) =>
                {
                    problems.push(format!(
                        "{actor} 第 {index} 条:目标是倒下的同伴,但「{}」不是复活类;治疗对倒下的人没用,要用复活魔法(比如 白魔法:复活)或 道具:不死鸟之尾",
                        py_string(rule_obj.get("do"))
                    ));
                }
                _ => {}
            }
        }
        if let Some(last) = items.last()
            && last
                .as_object()
                .and_then(|obj| obj.get("if"))
                .is_some_and(truthy)
        {
            problems.push(format!(
                "{actor}:最后一条要不带条件(兜底),比如 {{\"do\": \"攻击\"}}"
            ));
        }
    }
    Ok(problems)
}

/// Old plans (`{<actor>: "<command>"}`) become one-rule tables; tables pass through.
pub fn normalize(plan: &Value) -> OrderedMap<Vec<Value>> {
    let source = plan.as_object().and_then(|outer| {
        if let Some(inner) = outer.get("battle") {
            inner.as_object()
        } else {
            Some(outer)
        }
    });
    let mut out = OrderedMap::new();
    let Some(source) = source else {
        return out;
    };
    for (actor, rules) in source {
        let normalized = match rules.as_array() {
            Some(list) => list.clone(),
            None => {
                let mut rule = Json::new();
                rule.insert("do".to_owned(), Value::String(py_string(Some(rules))));
                vec![Value::Object(rule)]
            }
        };
        out.insert(actor.clone(), normalized);
    }
    out
}

// Jobs by the name the bridge reads (0.6.0+); a party without them gets attack-only rules.
// Spell families, weakest first, as the Pixel Remaster names them in Chinese (shops, 10-21).
// A rule may ask for `治疗+`: the strongest of the family the caster knows and has MP for;
// `最强` asks for the strongest attack spell of all (control plan §4.6).
pub const FAMILIES: [(&str, &[&str]); 4] = [
    ("治疗", &["治疗", "救疗"]),
    ("火炎", &["火炎", "烈炎"]),
    ("冰结", &["冰结", "冰冻"]),
    ("闪雷", &["闪雷", "震雷"]),
];

pub const ATTACKS: [&str; 3] = ["火炎", "冰结", "闪雷"];
pub const BEST: &str = "最强";

/// The element each attack family casts (task 07: `火炎`=`火`, `冰结`=`冰`, `闪雷`=`雷`).
pub const FAMILY_ELEMENTS: [(&str, Element); 3] = [
    ("火炎", Element::Fire),
    ("冰结", Element::Ice),
    ("闪雷", Element::Lightning),
];

// Summons that deal elemental damage, by the game's Chinese names. Non-elemental summons
// (`陆行鸟` Chocobo, `奥丁` Odin, `巴哈姆特` Bahamut, ...) are absent on purpose so `最强` keeps them neutral.
pub const SUMMON_ELEMENTS: [(&str, Element); 11] = [
    ("希瓦", Element::Ice),
    ("湿婆", Element::Ice),
    ("伊弗利特", Element::Fire),
    ("伊夫里特", Element::Fire),
    ("泰坦", Element::Earth),
    ("利维坦", Element::Water),
    ("雷莫拉", Element::Lightning),
    ("西尔芙", Element::Wind),
    ("希儿芙", Element::Wind),
    ("希露芙", Element::Wind),
    ("凤凰", Element::Fire),
];

/// Returns the element a spell name casts, or `None` for anything without one (`治疗`, `解毒`, ...).
pub fn element_of(spell: &str) -> Option<Element> {
    for &(family, element) in &FAMILY_ELEMENTS {
        if let Some(&(_, tiers)) = FAMILIES.iter().find(|&&(name, _)| name == family)
            && tiers.contains(&spell)
        {
            return Some(element);
        }
    }
    SUMMON_ELEMENTS
        .iter()
        .find_map(|&(name, element)| (name == spell).then_some(element))
}

// Ailments: what cures each, white magic first, then items. The pair is found by the catalog:
// the spell and item ids are the truth, the two names are only what the rule shows (10-21:
// Lenna and Faris were blind and the eye drops sat unused, so blindness must have an answer).
const CURABLE_AILMENTS: [&str; 6] = ["毒", "黑暗", "石化", "青蛙", "迷你", "沉默"];

struct CurePair {
    spell_id: Option<i64>,
    spell: Option<String>,
    item_id: Option<i64>,
    item: String,
}

fn cures_ailment(cures: &[String], ailment: &str) -> bool {
    cures.iter().any(|entry| entry == ailment)
}

fn cure_pair(catalog: &BattleCatalog, ailment: &str) -> Option<CurePair> {
    let spells = catalog.magic_with(MagicEffect::Cure);
    let spell = spells
        .into_iter()
        .rfind(|spell| cures_ailment(&spell.cures, ailment));
    let items = catalog.items_with(ItemEffect::Cure);
    let item = items
        .into_iter()
        .rfind(|item| cures_ailment(&item.cures, ailment));
    if spell.is_none() && item.is_none() {
        return None;
    }
    Some(CurePair {
        spell_id: spell.map(|s| s.id),
        spell: spell.map(|s| display_name(&s.names).to_owned()),
        item_id: item.map(|i| i.id),
        item: item.map_or_else(String::new, |i| display_name(&i.names).to_owned()),
    })
}

/// Maps each curable ailment in [`CURABLE_AILMENTS`] to `(spell_name, item_name)`.
pub fn cures_for(catalog: &BattleCatalog) -> OrderedMap<(Option<String>, String)> {
    let mut out = OrderedMap::new();
    for ailment in CURABLE_AILMENTS {
        if let Some(pair) = cure_pair(catalog, ailment) {
            out.insert(ailment, (pair.spell, pair.item));
        }
    }
    out
}

/// Default ailment cure map derived from [`default_catalog`] (corresponds to `CURES`).
pub fn default_cures() -> &'static OrderedMap<(Option<String>, String)> {
    static CURES: OnceLock<OrderedMap<(Option<String>, String)>> = OnceLock::new();
    CURES.get_or_init(|| cures_for(default_catalog()))
}

fn rule_json(
    if_cond: Option<String>,
    do_action: String,
    item_id: Option<i64>,
    magic_id: Option<i64>,
    target: Option<String>,
) -> Json {
    let mut map = Json::new();
    if let Some(cond) = if_cond {
        map.insert("if".to_owned(), Value::String(cond));
    }
    map.insert("do".to_owned(), Value::String(do_action));
    if let Some(id) = item_id {
        map.insert("itemId".to_owned(), Value::Number(id.into()));
    }
    if let Some(id) = magic_id {
        map.insert("magicId".to_owned(), Value::Number(id.into()));
    }
    if let Some(tgt) = target {
        map.insert("target".to_owned(), Value::String(tgt));
    }
    map
}

fn item_action_rule(item: &CatalogItem, if_cond: String, target: &str) -> Json {
    rule_json(
        Some(if_cond),
        format!("道具:{}", display_name(&item.names)),
        Some(item.id),
        None,
        Some(target.to_owned()),
    )
}

fn revive_item_rule(catalog: &BattleCatalog) -> Json {
    let Some(item) = catalog.items_with(ItemEffect::Revive).into_iter().last() else {
        return rule_json(None, "攻击".to_owned(), None, None, None);
    };
    item_action_rule(
        item,
        format!("ally.dead >= 1 and item.{} > 0", item.id),
        "倒下的同伴",
    )
}

/// Rules any member can follow: an item, or a cure spell when no item exists, on the ailing ally.
pub fn cure_rules(catalog: &BattleCatalog) -> Vec<Json> {
    let mut out = Vec::new();
    for ailment in CURABLE_AILMENTS {
        let Some(pair) = cure_pair(catalog, ailment) else {
            continue;
        };
        if let Some(item_id) = pair.item_id {
            out.push(rule_json(
                Some(format!("ally.status.{ailment} >= 1 and item.{item_id} > 0")),
                format!("道具:{}", pair.item),
                Some(item_id),
                None,
                Some(format!("状态:{ailment}")),
            ));
            continue;
        }
        if let (Some(spell_id), Some(spell)) = (pair.spell_id, pair.spell) {
            out.push(rule_json(
                Some(format!("ally.status.{ailment} >= 1")),
                format!("白魔法:{spell}"),
                None,
                Some(spell_id),
                Some(format!("状态:{ailment}")),
            ));
        }
    }
    out
}

/// Default revive-item rule derived from [`default_catalog`] (corresponds to `REVIVE_ITEM`).
pub fn revive_item() -> &'static Json {
    static RULE: OnceLock<Json> = OnceLock::new();
    RULE.get_or_init(|| revive_item_rule(default_catalog()))
}

/// Task 104: the in-battle HP share below which anyone uses a healing item (Config).
pub const DEFAULT_ITEM_HEAL_PERCENT: i64 = 30;

/// Healing item display names from [`default_catalog`], strongest first (corresponds to `HEAL_ITEMS`).
pub fn heal_items() -> &'static [String] {
    static ITEMS: OnceLock<Vec<String>> = OnceLock::new();
    ITEMS.get_or_init(|| {
        default_catalog()
            .items_with(ItemEffect::Heal)
            .into_iter()
            .map(|item| display_name(&item.names).to_owned())
            .collect()
    })
}

// White magic's healing family. A job without the white-magic command cannot cast its learned
// spells, so the job is checked too; blue-magic healing is left for a later task.
const HEALER_JOBS: [&str; 3] = ["白魔法师", "红魔法师", "赤魔法师"];

fn weakest_magic(catalog: &BattleCatalog, effect: MagicEffect) -> Option<(i64, String)> {
    let spell = catalog.magic_with(effect).into_iter().last()?;
    Some((spell.id, display_name(&spell.names).to_owned()))
}

/// The shared opening of the magic/other tables: revive the fallen and cure with items.
fn common_rules(catalog: &BattleCatalog) -> Vec<Json> {
    let mut rules = vec![revive_item_rule(catalog)];
    rules.extend(cure_rules(catalog));
    rules
}

fn white_mage_rules(catalog: &BattleCatalog) -> Vec<Json> {
    let revive = weakest_magic(catalog, MagicEffect::Revive);
    let heal = weakest_magic(catalog, MagicEffect::Heal);
    let poison = cure_pair(catalog, "毒");

    let revive_rule = rule_json(
        Some("ally.dead >= 1".to_owned()),
        format!(
            "白魔法:{}",
            revive.as_ref().map_or("复活", |(_, name)| name.as_str())
        ),
        None,
        revive.map(|(id, _)| id),
        Some("倒下的同伴".to_owned()),
    );
    let heal_rule = rule_json(
        Some("ally.hp_pct < 60".to_owned()),
        format!(
            "白魔法:{}",
            heal.as_ref().map_or("治疗", |(_, name)| name.as_str())
        ),
        None,
        heal.map(|(id, _)| id),
        Some("hp最低的同伴".to_owned()),
    );
    let poison_rule = rule_json(
        Some("ally.status.毒 >= 1".to_owned()),
        format!(
            "白魔法:{}",
            poison
                .as_ref()
                .and_then(|p| p.spell.as_deref())
                .unwrap_or("解毒")
        ),
        None,
        poison.and_then(|p| p.spell_id),
        Some("状态:毒".to_owned()),
    );

    let mut rules = vec![
        revive_rule,
        revive_item_rule(catalog),
        rule_json(
            Some("ally.hp_pct < 35".to_owned()),
            "白魔法:治疗+".to_owned(),
            None,
            None,
            Some("hp最低的同伴".to_owned()),
        ),
        heal_rule,
        poison_rule,
    ];
    rules.extend(cure_rules(catalog));
    rules.push(rule_json(None, "攻击".to_owned(), None, None, None));
    rules
}

// 11-10: before the tactician's first table arrives, road battles must not wait for a white
// mage. These jobs spend MP the way the game's own command lists allow; a spell not learned
// or short of MP is skipped by the executor and the next rule fights (task 104).
fn black_mage_rules(catalog: &BattleCatalog) -> Vec<Json> {
    let mut rules = common_rules(catalog);
    rules.push(rule_json(
        Some("self.mp >= 4".to_owned()),
        format!("黑魔法:{BEST}"),
        None,
        None,
        None,
    ));
    rules.push(rule_json(None, "攻击".to_owned(), None, None, None));
    rules
}

// `召唤:最强` is read against the summon list the game opens, strongest last (task 104).
fn summoner_rules(catalog: &BattleCatalog) -> Vec<Json> {
    let mut rules = common_rules(catalog);
    rules.push(rule_json(
        Some("self.mp > 0".to_owned()),
        "召唤:最强".to_owned(),
        None,
        None,
        None,
    ));
    rules.push(rule_json(None, "攻击".to_owned(), None, None, None));
    rules
}

// FF5's Haste is single-target; the time mage hastes itself on its first turn, then fights.
fn time_mage_rules(catalog: &BattleCatalog) -> Vec<Json> {
    let haste = weakest_magic(catalog, MagicEffect::Haste);
    let mut rules = common_rules(catalog);
    rules.push(rule_json(
        Some("turn == 1 and self.mp > 0".to_owned()),
        format!(
            "时魔法:{}",
            haste.as_ref().map_or("加速", |(_, name)| name.as_str())
        ),
        None,
        haste.map(|(id, _)| id),
        Some("自己".to_owned()),
    ));
    rules.push(rule_json(None, "攻击".to_owned(), None, None, None));
    rules
}

fn red_mage_rules(catalog: &BattleCatalog) -> Vec<Json> {
    let mut rules = common_rules(catalog);
    rules.push(rule_json(
        Some("ally.hp_pct < 50".to_owned()),
        "白魔法:治疗+".to_owned(),
        None,
        None,
        Some("hp最低的同伴".to_owned()),
    ));
    rules.push(rule_json(
        Some("self.mp >= 4".to_owned()),
        format!("黑魔法:{BEST}"),
        None,
        None,
        None,
    ));
    rules.push(rule_json(None, "攻击".to_owned(), None, None, None));
    rules
}

fn default_rules(catalog: &BattleCatalog) -> OrderedMap<Vec<Json>> {
    let mut rules = OrderedMap::new();
    rules.insert("白魔法师", white_mage_rules(catalog));
    rules.insert("黑魔法师", black_mage_rules(catalog));
    // The game's job list says `召唤师`/`赤魔法师`; task 104 wrote `召唤士`/`红魔法师`. Accept both so the
    // table is used whichever spelling the bridge reports.
    let summoner = summoner_rules(catalog);
    rules.insert("召唤师", summoner.clone());
    rules.insert("召唤士", summoner);
    rules.insert("时魔法师", time_mage_rules(catalog));
    let red = red_mage_rules(catalog);
    rules.insert("红魔法师", red.clone());
    rules.insert("赤魔法师", red);
    rules
}

/// Default per-job rules derived from [`default_catalog`] (corresponds to `DEFAULT_RULES`).
pub fn default_rules_table() -> &'static OrderedMap<Vec<Json>> {
    static RULES: OnceLock<OrderedMap<Vec<Json>>> = OnceLock::new();
    RULES.get_or_init(|| default_rules(default_catalog()))
}

/// Default rules for non-caster jobs derived from [`default_catalog`] (corresponds to `OTHERS`).
pub fn others_rules() -> &'static [Json] {
    static RULES: OnceLock<Vec<Json>> = OnceLock::new();
    RULES.get_or_init(|| {
        let mut out = common_rules(default_catalog());
        out.push(rule_json(None, "攻击".to_owned(), None, None, None));
        out
    })
}

/// Rules that spend a healing item on the lowest-HP ally when no healer is left (task 104).
pub fn item_heal_rules(catalog: &BattleCatalog) -> Vec<Json> {
    catalog
        .items_with(ItemEffect::Heal)
        .into_iter()
        .map(|item| {
            item_action_rule(
                item,
                format!(
                    "ally.hp_pct < {DEFAULT_ITEM_HEAL_PERCENT} and item.{} > 0",
                    item.id
                ),
                "hp最低的同伴",
            )
        })
        .collect()
}

/// Whether a party member's current job and MP let it cast a healing spell right now.
pub fn can_heal_member(member: &Value, catalog: &BattleCatalog) -> bool {
    let Some(obj) = member.as_object() else {
        return false;
    };
    if obj.get("hp").and_then(num).unwrap_or(0.0) <= 0.0 {
        return false;
    }
    let job = obj.get("jobName").and_then(Value::as_str).unwrap_or("");
    if !HEALER_JOBS.contains(&job) {
        return false;
    }
    let mp = obj.get("mp").and_then(num).unwrap_or(0.0);
    if mp <= 0.0 {
        return false;
    }
    // A missing/null list means the bridge could not read what the member knows; never assume a
    // spell from the job or MP (task 38). An empty list means it read and found nothing.
    let Some(abilities_val) = obj.get("abilities").filter(|v| v.is_array()) else {
        return false;
    };
    records(abilities_val).into_iter().any(|ability| {
        let name = ability.get("name").and_then(Value::as_str).unwrap_or("");
        let spell = catalog.magic_by_name(name);
        spell.is_some_and(|s| s.effects.contains(&MagicEffect::Heal))
            && ability.get("mp").and_then(num).unwrap_or(0.0) <= mp
    })
}

/// Typed helper mirroring [`can_heal_member`] for a [`SnapshotUnit`].
pub fn can_heal_snapshot_unit(unit: &SnapshotUnit, catalog: &BattleCatalog) -> bool {
    if unit.hp <= 0 {
        return false;
    }
    let job = unit.job_name.as_deref().unwrap_or("");
    if !HEALER_JOBS.contains(&job) {
        return false;
    }
    let mp = unit.mp.unwrap_or(0);
    if mp <= 0 {
        return false;
    }
    let Some(abilities) = unit.abilities.as_deref() else {
        return false;
    };
    abilities.iter().any(|ability| {
        catalog
            .magic_by_name(&ability.name)
            .is_some_and(|s| s.effects.contains(&MagicEffect::Heal))
            && ability.mp.unwrap_or(0) <= mp
    })
}

/// Whether at least one party member can cast a healing spell right now.
pub fn party_has_healer(party: &[Value], catalog: &BattleCatalog) -> bool {
    party.iter().any(|member| can_heal_member(member, catalog))
}

// Inserted right after the revive item, so a low party drinks before an attack spell or a cure.
fn with_item_heal(rules: &[Json], catalog: &BattleCatalog) -> Vec<Json> {
    let revive = rules.iter().position(|rule| {
        rule.get("itemId")
            .and_then(Value::as_number)
            .and_then(exact_i64)
            .and_then(|id| catalog.item(id))
            .is_some_and(|item| item.effects.contains(&ItemEffect::Revive))
    });
    let cut = revive.map_or(0, |idx| idx + 1);
    let mut out = Vec::with_capacity(rules.len() + catalog.items_with(ItemEffect::Heal).len());
    out.extend_from_slice(&rules[..cut]);
    out.extend(item_heal_rules(catalog));
    out.extend_from_slice(&rules[cut..]);
    out
}

/// The spells a rule's ability may be, best first: `治疗+` the family strongest first, `最强` every
/// attack family's tiers strongest first, else just the name. With a target, elements it absorbs
/// or is immune to are dropped and its weaknesses come first (task 07).
pub fn ability_candidates(
    wanted: &str,
    target: Option<&EnemyResistances>,
    command: &str,
) -> Vec<String> {
    let out = raw_candidates(wanted, command);
    let Some(target) = target else {
        return out;
    };
    let usable: Vec<String> = out
        .into_iter()
        .filter(|spell| match element_of(spell) {
            None => true,
            Some(element) => !target.absorb.contains(&element) && !target.immune.contains(&element),
        })
        .collect();
    let mut weak = Vec::new();
    let mut rest = Vec::new();
    for spell in usable {
        if element_of(&spell).is_some_and(|element| target.weak.contains(&element)) {
            weak.push(spell);
        } else {
            rest.push(spell);
        }
    }
    weak.extend(rest);
    weak
}

fn raw_candidates(wanted: &str, command: &str) -> Vec<String> {
    if wanted == BEST {
        // The summon command's own list names its spells; battle.ts reads that list, so `最强`
        // there means the strongest learned summon rather than a black-magic spell (task 104).
        if command == "召唤" {
            return Vec::new();
        }
        let tiers = ATTACKS
            .iter()
            .map(|family| {
                FAMILIES
                    .iter()
                    .find_map(|&(name, list)| (name == *family).then_some(list.len()))
                    .unwrap_or(0)
            })
            .max()
            .unwrap_or(0);
        let mut out = Vec::new();
        for tier in (0..tiers).rev() {
            for family in ATTACKS {
                if let Some(&(_, spells)) = FAMILIES.iter().find(|&&(name, _)| name == family)
                    && let Some(&spell) = spells.get(tier)
                {
                    out.push(spell.to_owned());
                }
            }
        }
        return out;
    }
    if let Some(base) = wanted.strip_suffix('+') {
        if let Some(&(_, family)) = FAMILIES.iter().find(|&&(_, tiers)| tiers.contains(&base)) {
            return family.iter().rev().map(|s| (*s).to_owned()).collect();
        }
        return vec![base.to_owned()];
    }
    vec![wanted.to_owned()]
}

/// The rules used when nobody wrote any (regular battles): healers heal, others attack.
pub fn default_table(party: &[Value], catalog: &BattleCatalog) -> OrderedMap<Vec<Json>> {
    let mut table = OrderedMap::new();
    let healer = party_has_healer(party, catalog);
    let rules = default_rules(catalog);
    let others = common_rules(catalog);
    for member in party {
        if !is_record(member) {
            continue;
        }
        let Some(obj) = member.as_object() else {
            continue;
        };
        if !obj.get("name").is_some_and(truthy) {
            continue;
        }
        let name = py_string(obj.get("name"));
        let job = obj.get("jobName").and_then(Value::as_str).unwrap_or("");
        let base = match rules.get(job) {
            Some(job_rules) => job_rules.clone(),
            None => {
                let mut fallback = others.clone();
                fallback.push(rule_json(None, "攻击".to_owned(), None, None, None));
                fallback
            }
        };
        // Task 104: with no healer in the party, everybody gets the potion rule, including the
        // magic jobs; the executor also inserts it when a healer's MP runs out mid-battle.
        let final_rules = if healer {
            base
        } else {
            with_item_heal(&base, catalog)
        };
        table.insert(name, final_rules);
    }
    table
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeMap, HashSet};

    use ffpr_data::shared::{Json, js_round};
    use serde_json::{Value, json};

    use super::{
        Action, Clause, FAMILIES, RuleError, Situation, TARGETS, VOCABULARY, ability_candidates,
        ailment_of, can_heal_member, check, choose, default_cures, default_table, explain, holds,
        normalize, parse, status_zh, statuses, target_of,
    };
    use crate::battle::rules::catalog::default_catalog;
    use crate::battle::rules::elements::{Element, ElementKnowledge, EnemyResistances};
    use crate::battle::rules::types::OrderedMap;

    struct FixtureElements;

    impl ElementKnowledge for FixtureElements {
        fn lookup(&self, enemy: &Value) -> Option<EnemyResistances> {
            match enemy.get("book").and_then(Value::as_i64) {
                Some(9001) => Some(EnemyResistances {
                    weak: vec![Element::Ice],
                    absorb: vec![Element::Fire],
                    immune: vec![Element::Lightning],
                }),
                Some(9002) => Some(EnemyResistances {
                    weak: vec![Element::Lightning],
                    absorb: vec![],
                    immune: vec![Element::Ice],
                }),
                _ => None,
            }
        }
    }

    static ELEMENTS: FixtureElements = FixtureElements;

    fn obj(value: Value) -> Json {
        match value {
            Value::Object(map) => map,
            _ => Json::new(),
        }
    }

    fn party() -> Vec<Json> {
        vec![
            obj(
                json!({ "name": "角色甲", "hp": 60, "maxHp": 100, "mp": 16, "jobName": "白魔法师", "status": [] }),
            ),
            obj(
                json!({ "name": "角色乙", "hp": 8, "maxHp": 200, "mp": 19, "jobName": "骑士", "status": ["Poison"] }),
            ),
            obj(
                json!({ "name": "角色丙", "hp": 0, "maxHp": 215, "mp": 19, "jobName": "武僧", "status": ["UnableFight"] }),
            ),
            obj(
                json!({ "name": "角色丁", "hp": 140, "maxHp": 140, "mp": 2, "jobName": "黑魔法师", "status": [] }),
            ),
        ]
    }

    fn enemies() -> Vec<Json> {
        vec![
            obj(
                json!({ "name": "测试首领", "id": 9001, "book": 9001, "hp": 500, "maxHp": 650, "boss": 1 }),
            ),
            obj(json!({ "name": "测试随从", "id": 9002, "book": 9002, "hp": 100, "maxHp": 100 })),
            obj(json!({ "name": "测试小怪", "id": 9003, "hp": 0, "maxHp": 100 })),
        ]
    }

    fn default_items() -> BTreeMap<String, i64> {
        BTreeMap::from([("不死鸟之尾".to_owned(), 1), ("恢复药".to_owned(), 3)])
    }

    fn situation() -> Situation<'static> {
        Situation::new("角色甲", party(), enemies())
            .with_turn(1)
            .with_boss(true)
            .with_items(default_items())
            .with_elements(Some(&ELEMENTS))
    }

    #[test]
    fn the_vocabulary_and_status_tables_keep_their_order_and_text() {
        let names: Vec<&str> = VOCABULARY.iter().map(|(k, _)| *k).collect();
        assert_eq!(names.len(), 17);
        assert_eq!(names.first().copied(), Some("self.hp"));
        assert_eq!(names.last().copied(), Some("self.status.<状态>"));
        assert_eq!(
            VOCABULARY
                .iter()
                .find(|(k, _)| *k == "self.hp")
                .map(|(_, v)| *v),
            Some("自己的 HP")
        );
        assert!(
            VOCABULARY
                .iter()
                .find(|(k, _)| *k == "enemy.name.<怪名>")
                .is_some_and(|(_, v)| v.contains("enemy.name."))
        );
        assert!(
            VOCABULARY
                .iter()
                .find(|(k, _)| *k == "enemy.id.<编号>")
                .is_some_and(|(_, v)| v.contains("enemy.id."))
        );
        assert_eq!(
            TARGETS,
            [
                ("敌人", "敌人"),
                ("", "敌人"),
                ("自己", "自己"),
                ("hp最低的同伴", "hp最低的同伴"),
                ("倒下的同伴", "倒下的同伴"),
            ]
        );
        assert_eq!(status_zh("Poison"), Some("毒"));
        assert_eq!(status_zh("UnableFight"), Some("战斗不能"));
        assert_eq!(
            default_cures().get("毒"),
            Some(&(Some("解毒".to_owned()), "解毒药".to_owned()))
        );
        assert_eq!(
            FAMILIES.iter().find(|(k, _)| *k == "治疗").map(|(_, v)| *v),
            Some(&["治疗", "救疗"][..])
        );
    }

    #[test]
    fn the_vocabulary_reads_the_situation() -> Result<(), Box<dyn std::error::Error>> {
        let s = situation();
        assert_eq!(s.value("self.hp")?, 60.0);
        assert_eq!(s.value("self.hp_pct")?, 60.0);
        assert_eq!(s.value("self.mp")?, 16.0);
        assert_eq!(s.value("ally.hp_pct")?, 4.0);
        assert_eq!(s.value("ally.dead")?, 1.0);
        assert_eq!(s.value("party.alive")?, 3.0);
        assert_eq!(s.value("enemy.count")?, 2.0);
        assert_eq!(s.value("enemy.boss")?, 1.0);
        assert_eq!(js_round(s.value("enemy.hp_pct")? * 10.0) / 10.0, 76.9);
        assert_eq!(s.value("enemy.name.测试随从")?, 1.0);
        assert_eq!(s.value("enemy.name.测试小怪")?, 0.0);
        assert_eq!(s.value("enemy.id.9001")?, 1.0);
        assert_eq!(s.value("enemy.id.9003")?, 0.0);
        assert_eq!(s.value("enemy.weak.冰")?, 1.0);
        assert_eq!(s.value("enemy.weak.雷")?, 1.0);
        assert_eq!(s.value("enemy.absorbs.火")?, 1.0);
        assert_eq!(s.value("item.不死鸟之尾")?, 1.0);
        assert_eq!(s.value("item.恢复药")?, 3.0);
        assert_eq!(s.value("ally.status.毒")?, 1.0);
        assert_eq!(s.value("self.status.毒")?, 0.0);
        assert_eq!(s.value("turn")?, 1.0);
        assert!(holds(Some("ally.hp_pct < 50 and self.mp >= 4"), &s)?);
        assert!(!holds(Some("ally.dead == 0"), &s)?);
        assert!(holds(Some("enemy.boss"), &s)?);
        assert!(holds(None, &s)?);
        Ok(())
    }

    #[test]
    fn condition_parsing_reports_unknown_words_and_malformed_clauses()
    -> Result<(), Box<dyn std::error::Error>> {
        assert_eq!(
            parse("ally.hp_pct < 50 and self.status.毒")?,
            vec![
                Clause {
                    name: "ally.hp_pct".to_owned(),
                    op: Some("<".to_owned()),
                    number: Some(50.0),
                },
                Clause {
                    name: "self.status.毒".to_owned(),
                    op: None,
                    number: None,
                },
            ]
        );
        assert!(matches!(parse("ally.hp < 50"), Err(RuleError { .. })));
        assert!(matches!(parse("ally.hp_pct << 50"), Err(RuleError { .. })));
        assert!(matches!(parse("enemy.id.wing"), Err(RuleError { .. })));
        assert!(matches!(parse("enemy.weak.岩浆"), Err(RuleError { .. })));
        Ok(())
    }

    #[test]
    fn status_types_read_in_chinese() -> Result<(), Box<dyn std::error::Error>> {
        assert_eq!(
            statuses(&json!({ "status": ["Poison", "未知状态", ""] })),
            vec!["毒", "未知状态"]
        );
        assert_eq!(statuses(&Value::Null), Vec::<String>::new());
        let s = Situation::new(
            "角色甲",
            vec![obj(
                json!({ "name": "角色甲", "hp": 10, "maxHp": 10, "status": ["Poison"] }),
            )],
            vec![],
        );
        assert!(holds(Some("ally.status.毒 >= 1 and self.status.毒"), &s)?);
        Ok(())
    }

    #[test]
    fn the_first_rule_that_holds_and_has_a_target_wins() -> Result<(), Box<dyn std::error::Error>> {
        let rules = vec![
            obj(json!({ "if": "ally.dead >= 1", "do": "白魔法:复活", "target": "倒下的同伴" })),
            obj(json!({ "if": "ally.hp_pct < 50", "do": "白魔法:治疗", "target": "hp最低的同伴" })),
            obj(
                json!({ "if": "item.不死鸟之尾 > 0", "do": "道具:不死鸟之尾", "target": "倒下的同伴" }),
            ),
            obj(json!({ "do": "攻击" })),
        ];
        let s = situation();
        let first = choose(&rules, &s, None)?;
        assert_eq!(
            first,
            Action {
                command: "白魔法".to_owned(),
                ability: "复活".to_owned(),
                target: "倒下的同伴".to_owned(),
                whom: Some("角色丙".to_owned()),
                enemy: None,
                rule: 1,
                item_id: None,
                magic_id: None,
            }
        );
        let skip = HashSet::from([1]);
        let second = choose(&rules, &s, Some(&skip))?;
        assert_eq!(second.ability, "治疗");
        assert_eq!(second.target, "hp最低的同伴");
        assert_eq!(second.whom.as_deref(), Some("角色乙"));
        Ok(())
    }

    #[test]
    fn no_rule_left_means_attack() -> Result<(), Box<dyn std::error::Error>> {
        let action = choose(
            &[obj(json!({ "if": "turn > 3", "do": "黑魔法:测试闪雷术" }))],
            &situation(),
            None,
        )?;
        assert_eq!(action.command, "攻击");
        assert_eq!(action.rule, 0);
        Ok(())
    }

    #[test]
    fn the_check_sends_bad_tables_back_with_reasons() -> Result<(), Box<dyn std::error::Error>> {
        let problems = check(
            &json!({
                "角色甲": [{ "if": "ally.hp < 50", "do": "白魔法:治疗" }],
                "角色乙": [{ "do": "黑魔法:测试冰结术", "target": "最强的敌人" }],
                "角色丙": "攻击",
            }),
            "ff5",
        )?;
        assert!(
            problems
                .iter()
                .any(|p| p.contains("角色甲 第 1 条") && p.contains("ally.hp"))
        );
        assert!(problems.iter().any(|p| p.starts_with("角色甲:最后一条")));
        assert!(problems.iter().any(|p| p.contains("最强的敌人")));
        assert!(problems.iter().any(|p| p.starts_with("角色丙:")));
        Ok(())
    }

    #[test]
    fn the_check_rejects_healing_a_fallen_ally_instead_of_reviving()
    -> Result<(), Box<dyn std::error::Error>> {
        assert_eq!(
            check(
                &json!({
                    "角色甲": [
                        { "if": "ally.dead >= 1", "do": "白魔法:复活", "target": "倒下的同伴" },
                        { "do": "攻击" }
                    ]
                }),
                "ff5",
            )?,
            Vec::<String>::new()
        );
        assert_eq!(
            check(
                &json!({
                    "角色甲": [
                        { "if": "ally.dead >= 1", "do": "道具:不死鸟之尾", "target": "倒下的同伴" },
                        { "do": "攻击" }
                    ]
                }),
                "ff5",
            )?,
            Vec::<String>::new()
        );
        let problems = check(
            &json!({
                "角色甲": [
                    { "do": "白魔法:治疗", "target": "倒下的同伴" },
                    { "do": "攻击" }
                ]
            }),
            "ff5",
        )?;
        assert!(problems.iter().any(|p| {
            p.contains("角色甲 第 1 条")
                && p.contains("目标是倒下的同伴")
                && p.contains("不是复活类")
        }));
        Ok(())
    }

    #[test]
    fn old_plans_and_default_rules() -> Result<(), Box<dyn std::error::Error>> {
        let mut expected_one = OrderedMap::new();
        expected_one.insert("角色甲", vec![json!({ "do": "攻击" })]);
        assert_eq!(normalize(&json!({ "角色甲": "攻击" })), expected_one);

        let mut expected_wrapped = OrderedMap::new();
        expected_wrapped.insert("角色甲", vec![json!({ "do": "防御" })]);
        assert_eq!(
            normalize(&json!({ "battle": { "角色甲": [{ "do": "防御" }] } })),
            expected_wrapped
        );

        let table = default_table(
            &[
                json!({
                    "name": "角色甲",
                    "hp": 100,
                    "maxHp": 100,
                    "mp": 20,
                    "jobName": "白魔法师",
                    "abilities": [{ "name": "治疗", "mp": 4 }],
                }),
                json!({ "name": "角色乙", "hp": 100, "maxHp": 100, "mp": 10, "jobName": "骑士" }),
            ],
            default_catalog(),
        );
        assert!(table.get("角色甲").is_some_and(|rules| {
            rules
                .iter()
                .any(|r| r.get("do").and_then(Value::as_str) == Some("白魔法:治疗+"))
        }));
        assert_eq!(
            table.get("角色乙").and_then(|rules| rules.last()),
            Some(&obj(json!({ "do": "攻击" })))
        );
        assert_eq!(
            check(&serde_json::to_value(&table)?, "ff5")?,
            Vec::<String>::new()
        );
        Ok(())
    }

    #[test]
    fn a_party_member_can_heal_with_the_right_job_mp_and_spell() {
        let catalog = default_catalog();
        assert!(can_heal_member(
            &json!({
                "name": "角色甲",
                "hp": 60,
                "maxHp": 100,
                "mp": 16,
                "jobName": "白魔法师",
                "status": [],
                "abilities": [{ "name": "治疗", "mp": 4 }],
            }),
            catalog
        ));
        assert!(!can_heal_member(
            &json!({ "name": "角色丙", "hp": 100, "maxHp": 100, "mp": 10, "jobName": "骑士" }),
            catalog
        ));
        // 38: a missing/null learned list is not evidence that a white mage knows `治疗` (Cure).
        assert!(!can_heal_member(
            &json!({ "name": "角色丁", "hp": 100, "maxHp": 100, "mp": 4, "jobName": "白魔法师" }),
            catalog
        ));
        assert!(!can_heal_member(
            &json!({ "name": "角色丁", "hp": 100, "maxHp": 100, "mp": 4, "jobName": "白魔法师", "abilities": null }),
            catalog
        ));
        assert!(!can_heal_member(
            &json!({ "name": "角色丁", "hp": 100, "maxHp": 100, "mp": 4, "jobName": "白魔法师", "abilities": [] }),
            catalog
        ));
        assert!(can_heal_member(
            &json!({ "name": "角色丁", "hp": 100, "maxHp": 100, "mp": 10, "jobName": "白魔法师", "abilities": [{ "name": "治疗", "mp": 4 }] }),
            catalog
        ));
        assert!(!can_heal_member(
            &json!({ "name": "角色戊", "hp": 100, "maxHp": 100, "mp": 2, "jobName": "白魔法师" }),
            catalog
        ));
    }

    #[test]
    fn items_in_conditions() -> Result<(), Box<dyn std::error::Error>> {
        let s = Situation::new("角色甲", party(), enemies())
            .with_turn(1)
            .with_boss(true)
            .with_items(BTreeMap::from([
                ("不死鸟之尾".to_owned(), 1),
                ("恢复药".to_owned(), 3),
            ]))
            .with_elements(Some(&ELEMENTS));
        assert!(holds(Some("ally.dead >= 1 and item.不死鸟之尾 > 0"), &s)?);
        assert!(!holds(Some("item.测试以太 > 0"), &s)?);
        let revive = choose(
            &[
                obj(
                    json!({ "if": "ally.dead >= 1", "do": "道具:不死鸟之尾", "target": "倒下的同伴" }),
                ),
                obj(json!({ "do": "攻击" })),
            ],
            &s,
            None,
        )?;
        assert_eq!(revive.command, "道具");
        assert_eq!(revive.ability, "不死鸟之尾");
        assert_eq!(revive.whom.as_deref(), Some("角色丙"));
        assert_eq!(
            check(
                &json!({
                    "角色甲": [{ "if": "item.恢复药 > 0", "do": "道具:恢复药" }, { "do": "攻击" }]
                }),
                "ff5",
            )?,
            Vec::<String>::new()
        );
        Ok(())
    }

    #[test]
    fn a_status_target_picks_the_ailing_ally() -> Result<(), Box<dyn std::error::Error>> {
        let players = vec![
            obj(json!({ "name": "角色乙", "hp": 197, "maxHp": 197, "mp": 19, "status": ["毒"] })),
            obj(json!({ "name": "角色甲", "hp": 142, "maxHp": 142, "mp": 16 })),
            obj(json!({ "name": "角色丙", "hp": 0, "maxHp": 215, "mp": 19 })),
        ];
        let s = Situation::new("角色甲", players, vec![])
            .with_boss(true)
            .with_items(default_items())
            .with_elements(Some(&ELEMENTS));
        let action = choose(
            &[
                obj(json!({ "do": "白魔法:解毒", "target": "状态:毒" })),
                obj(json!({ "do": "攻击" })),
            ],
            &s,
            None,
        )?;
        assert_eq!(action.ability, "解毒");
        assert_eq!(action.target, "状态");
        assert_eq!(action.whom.as_deref(), Some("角色乙"));
        assert_eq!(
            check(
                &json!({ "角色甲": [{ "do": "白魔法:解毒", "target": "状态:毒" }, { "do": "攻击" }] }),
                "ff5",
            )?,
            Vec::<String>::new()
        );
        assert!(
            !check(
                &json!({ "角色甲": [{ "do": "白魔法:解毒", "target": "状态:" }, { "do": "攻击" }] }),
                "ff5",
            )?
            .is_empty()
        );
        Ok(())
    }

    #[test]
    fn best_spell_candidates() {
        assert_eq!(ability_candidates("治疗+", None, ""), vec!["救疗", "治疗"]);
        assert_eq!(ability_candidates("冰冻+", None, ""), vec!["冰冻", "冰结"]);
        assert_eq!(
            &ability_candidates("最强", None, "")[..3],
            &["烈炎", "冰冻", "震雷"]
        );
        assert_eq!(ability_candidates("解毒", None, ""), vec!["解毒"]);
    }

    #[test]
    fn a_blindness_cure_item_is_used_by_anyone() -> Result<(), Box<dyn std::error::Error>> {
        let players = vec![
            obj(json!({ "name": "角色乙", "hp": 197, "maxHp": 197, "mp": 19, "jobName": "骑士" })),
            obj(json!({
                "name": "角色甲",
                "hp": 142,
                "maxHp": 142,
                "mp": 16,
                "jobName": "白魔法师",
                "status": ["Blind"],
            })),
        ];
        let mut s = Situation::new("角色乙", players, vec![])
            .with_items(BTreeMap::from([("眼药".to_owned(), 2)]));
        let action = choose(
            &[
                obj(json!({
                    "if": "ally.status.黑暗 >= 1 and item.眼药 > 0",
                    "do": "道具:眼药",
                    "target": "状态:黑暗",
                })),
                obj(json!({ "do": "攻击" })),
            ],
            &s,
            None,
        )?;
        assert_eq!(action.command, "道具");
        assert_eq!(action.ability, "眼药");
        assert_eq!(action.whom.as_deref(), Some("角色甲"));

        s.items = BTreeMap::new();
        let fallback = choose(
            &[
                obj(json!({ "if": "item.眼药 > 0", "do": "道具:眼药", "target": "状态:黑暗" })),
                obj(json!({ "do": "攻击" })),
            ],
            &s,
            None,
        )?;
        assert_eq!(fallback.command, "攻击");
        Ok(())
    }

    #[test]
    fn targets_and_ailments_strip_spaces() {
        assert_eq!(
            target_of(&json!({ "target": "hp 最低的同伴" })).as_deref(),
            Some("hp最低的同伴")
        );
        assert_eq!(target_of(&json!({})).as_deref(), Some("敌人"));
        assert_eq!(
            target_of(&json!({ "target": "状态: 毒" })).as_deref(),
            Some("状态")
        );
        assert_eq!(ailment_of(&json!({ "target": "状态: 毒" })), "毒");
    }

    #[test]
    fn element_vocabulary_counts_weaknesses_and_absorbs() -> Result<(), Box<dyn std::error::Error>>
    {
        let s = Situation::new("角色丁", vec![], enemies()).with_elements(Some(&ELEMENTS));
        assert_eq!(s.value("enemy.weak.冰")?, 1.0);
        assert_eq!(s.value("enemy.weak.雷")?, 1.0);
        assert_eq!(s.value("enemy.absorbs.火")?, 1.0);
        assert_eq!(s.value("enemy.absorbs.冰")?, 0.0);
        assert!(holds(Some("enemy.weak.冰 >= 1"), &s)?);
        assert!(!holds(Some("enemy.absorbs.冰"), &s)?);
        assert_eq!(
            check(
                &json!({
                    "角色丁": [
                        { "if": "enemy.weak.冰 >= 1", "do": "黑魔法:测试冰结术" },
                        { "if": "enemy.absorbs.火 >= 1", "do": "黑魔法:测试冰结术" },
                        { "do": "攻击" }
                    ]
                }),
                "ff5",
            )?,
            Vec::<String>::new()
        );
        assert!(matches!(parse("enemy.weak.岩浆"), Err(RuleError { .. })));
        Ok(())
    }

    #[test]
    fn the_best_spell_skips_absorbed_elements_and_prefers_weaknesses() {
        assert_eq!(
            &ability_candidates(
                "最强",
                Some(&EnemyResistances {
                    weak: vec![],
                    absorb: vec![],
                    immune: vec![],
                }),
                ""
            )[..3],
            &["烈炎", "冰冻", "震雷"]
        );
        assert_eq!(
            ability_candidates(
                "最强",
                Some(&EnemyResistances {
                    weak: vec![Element::Lightning],
                    absorb: vec![Element::Ice],
                    immune: vec![],
                }),
                ""
            ),
            vec!["震雷", "闪雷", "烈炎", "火炎"]
        );
        assert_eq!(
            ability_candidates(
                "最强",
                Some(&EnemyResistances {
                    weak: vec![],
                    absorb: vec![Element::Fire],
                    immune: vec![Element::Ice],
                }),
                ""
            ),
            vec!["震雷", "闪雷"]
        );
        assert_eq!(
            ability_candidates(
                "冰结",
                Some(&EnemyResistances {
                    weak: vec![],
                    absorb: vec![Element::Ice],
                    immune: vec![],
                }),
                ""
            ),
            Vec::<String>::new()
        );
        assert_eq!(
            ability_candidates(
                "冰结",
                Some(&EnemyResistances {
                    weak: vec![],
                    absorb: vec![],
                    immune: vec![Element::Ice],
                }),
                ""
            ),
            Vec::<String>::new()
        );
    }

    #[test]
    fn action_of_resolves_every_kind_of_target() -> Result<(), Box<dyn std::error::Error>> {
        let s = Situation::new(
            "角色甲",
            vec![
                obj(json!({ "name": "角色乙", "hp": 8, "maxHp": 197 })),
                obj(json!({ "name": "角色甲", "hp": 60, "maxHp": 142 })),
                obj(json!({ "name": "角色丙", "hp": 0, "maxHp": 215 })),
            ],
            vec![],
        );
        let self_action = choose(&[obj(json!({ "do": "防御", "target": "自己" }))], &s, None)?;
        assert_eq!(self_action.command, "防御");
        assert_eq!(self_action.whom.as_deref(), Some("角色甲"));

        let fallen = choose(
            &[obj(
                json!({ "do": "道具:不死鸟之尾", "target": "倒下的同伴" }),
            )],
            &s,
            None,
        )?;
        assert_eq!(fallen.whom.as_deref(), Some("角色丙"));

        let none = choose(
            &[obj(
                json!({ "do": "道具:不死鸟之尾", "target": "倒下的同伴" }),
            )],
            &Situation::new("角色甲", vec![], vec![]),
            None,
        )?;
        assert_eq!(none.rule, 0);
        Ok(())
    }

    #[test]
    fn enemy_name_counts_only_living_enemies_with_exactly_that_name()
    -> Result<(), Box<dyn std::error::Error>> {
        let s = Situation::new(
            "角色乙",
            vec![obj(json!({ "name": "角色乙", "hp": 100, "maxHp": 100 }))],
            vec![
                obj(json!({ "name": "测试小怪", "hp": 240, "maxHp": 240 })),
                obj(json!({ "name": "测试小怪", "hp": 0, "maxHp": 240 })),
                obj(json!({ "name": "测试随从", "hp": 100, "maxHp": 100 })),
            ],
        );
        assert_eq!(s.value("enemy.name.测试小怪")?, 1.0);
        assert_eq!(s.value("enemy.name.测试随从")?, 1.0);
        assert_eq!(s.value("enemy.name.幽灵")?, 0.0);
        assert!(holds(Some("enemy.name.测试小怪 >= 1"), &s)?);
        Ok(())
    }

    #[test]
    fn enemy_id_counts_living_enemies_by_battle_form_and_picks_the_forms_rule()
    -> Result<(), Box<dyn std::error::Error>> {
        let players = vec![obj(json!({ "name": "角色乙", "hp": 100, "maxHp": 100 }))];
        let wings_open = Situation::new(
            "角色乙",
            players.clone(),
            vec![obj(
                json!({ "name": "测试首领", "id": 9001, "hp": 250, "maxHp": 250 }),
            )],
        );
        let wings_closed = Situation::new(
            "角色乙",
            players,
            vec![
                obj(json!({ "name": "测试首领", "id": 9002, "hp": 127, "maxHp": 250 })),
                obj(json!({ "name": "测试首领", "id": 9002, "hp": 0, "maxHp": 250 })),
            ],
        );
        assert_eq!(wings_open.value("enemy.id.9001")?, 1.0);
        assert_eq!(wings_closed.value("enemy.id.9002")?, 1.0);
        assert_eq!(wings_closed.value("enemy.id.9999")?, 0.0);
        let rules = vec![
            obj(json!({ "if": "enemy.id.9002 >= 1", "do": "防御" })),
            obj(json!({ "do": "攻击" })),
        ];
        assert_eq!(choose(&rules, &wings_closed, None)?.command, "防御");
        assert_eq!(choose(&rules, &wings_open, None)?.command, "攻击");
        assert_eq!(
            check(&json!({ "角色乙": rules }), "ff5")?,
            Vec::<String>::new()
        );
        assert!(matches!(parse("enemy.id.wing"), Err(RuleError { .. })));
        Ok(())
    }

    #[test]
    fn the_new_enemy_targets_choose_the_living_index_and_fail_over()
    -> Result<(), Box<dyn std::error::Error>> {
        let s = Situation::new(
            "角色乙",
            vec![obj(json!({ "name": "角色乙", "hp": 100, "maxHp": 100 }))],
            vec![
                obj(json!({ "name": "测试首领", "id": 9001, "book": 9001, "hp": 200, "maxHp": 200 })),
                obj(json!({ "name": "测试随从", "id": 9002, "book": 9002, "hp": 50, "maxHp": 100 })),
                obj(json!({ "name": "测试小怪", "id": 9003, "hp": 0, "maxHp": 100 })),
            ],
        )
        .with_elements(Some(&ELEMENTS));
        assert_eq!(
            choose(
                &[obj(json!({ "do": "攻击", "target": "敌人:测试首领" }))],
                &s,
                None
            )?
            .enemy,
            Some(0)
        );
        assert_eq!(
            choose(
                &[obj(json!({ "do": "攻击", "target": "敌人:hp最低" }))],
                &s,
                None
            )?
            .enemy,
            Some(1)
        );
        assert_eq!(
            choose(
                &[obj(json!({ "do": "攻击", "target": "敌人:弱冰" }))],
                &s,
                None
            )?
            .enemy,
            Some(0)
        );
        assert_eq!(
            choose(&[obj(json!({ "do": "攻击", "target": "敌人" }))], &s, None)?.enemy,
            None
        );
        let fallback = choose(
            &[
                obj(json!({ "do": "攻击", "target": "敌人:幽灵" })),
                obj(json!({ "do": "防御" })),
            ],
            &s,
            None,
        )?;
        assert_eq!(fallback.rule, 2);
        assert_eq!(fallback.command, "防御");
        assert_eq!(fallback.enemy, None);
        Ok(())
    }

    #[test]
    fn check_accepts_the_new_enemy_targets_and_rejects_empty_names_or_bad_elements()
    -> Result<(), Box<dyn std::error::Error>> {
        assert_eq!(
            check(
                &json!({
                    "角色乙": [
                        { "if": "enemy.name.测试首领 >= 1", "do": "攻击", "target": "敌人:测试首领" },
                        { "do": "攻击" }
                    ]
                }),
                "ff5",
            )?,
            Vec::<String>::new()
        );
        assert!(
            !check(
                &json!({ "角色乙": [{ "do": "攻击", "target": "敌人:" }, { "do": "攻击" }] }),
                "ff5",
            )?
            .is_empty()
        );
        assert!(
            !check(
                &json!({ "角色乙": [{ "do": "攻击", "target": "敌人:弱光" }, { "do": "攻击" }] }),
                "ff5",
            )?
            .is_empty()
        );
        Ok(())
    }

    #[test]
    fn the_five_new_games_only_allow_attack_defend_and_items_in_a_rule_table()
    -> Result<(), Box<dyn std::error::Error>> {
        let magic = check(
            &json!({ "角色甲": [{ "do": "白魔法:治疗" }, { "do": "攻击" }] }),
            "ff6",
        )?;
        assert_eq!(magic.len(), 1);
        assert!(magic[0].contains("白魔法:治疗"));
        assert!(magic[0].contains("只能用攻击、防御、道具"));
        assert_eq!(
            check(
                &json!({ "角色甲": [{ "do": "道具:恢复药" }, { "do": "攻击" }] }),
                "ff6",
            )?,
            Vec::<String>::new()
        );
        assert_eq!(
            check(&json!({ "角色甲": [{ "do": "防御" }] }), "ff6")?,
            Vec::<String>::new()
        );
        assert_eq!(
            check(
                &json!({ "角色甲": [{ "do": "白魔法:治疗" }, { "do": "攻击" }] }),
                "ff5",
            )?,
            Vec::<String>::new()
        );
        Ok(())
    }

    #[test]
    fn explain_fills_each_condition_word_with_the_value_it_read_that_turn()
    -> Result<(), Box<dyn std::error::Error>> {
        let s = Situation::new(
            "角色甲",
            vec![
                obj(json!({ "name": "角色甲", "hp": 38, "maxHp": 100, "mp": 7, "status": ["Poison"] })),
                obj(json!({ "name": "角色乙", "hp": 0, "maxHp": 100 })),
            ],
            vec![
                obj(json!({ "name": "测试小怪", "hp": 20, "maxHp": 100 })),
                obj(json!({ "name": "测试小怪", "hp": 0, "maxHp": 100 })),
            ],
        )
        .with_turn(3)
        .with_boss(false)
        .with_items(BTreeMap::from([("解毒药".to_owned(), 2)]));
        assert_eq!(
            explain(Some("ally.hp_pct < 50"), &s)?,
            "ally.hp_pct(38) < 50"
        );
        assert_eq!(
            explain(Some("self.mp >= 4 and enemy.count >= 1"), &s)?,
            "self.mp(7) >= 4 and enemy.count(1) >= 1"
        );
        assert_eq!(explain(Some("ally.dead >= 1"), &s)?, "ally.dead(1) >= 1");
        assert_eq!(
            explain(Some("enemy.hp_pct < 25"), &s)?,
            "enemy.hp_pct(20) < 25"
        );
        assert_eq!(explain(Some("item.解毒药 > 0"), &s)?, "item.解毒药(2) > 0");
        assert_eq!(explain(Some("self.status.毒"), &s)?, "self.status.毒(1)");
        assert_eq!(explain(Some(""), &s)?, "");
        Ok(())
    }

    #[test]
    fn chinese_conjunction_and_default_table_without_healer_work_as_in_ts()
    -> Result<(), Box<dyn std::error::Error>> {
        let clauses = parse("ally.hp_pct < 50且self.mp >= 4 and turn == 1")?;
        assert_eq!(clauses.len(), 3);
        assert_eq!(clauses[0].name, "ally.hp_pct");
        assert_eq!(clauses[1].name, "self.mp");
        assert_eq!(clauses[2].name, "turn");

        // No healer -> healing items are inserted right after the revive item rule.
        let table = default_table(
            &[json!({ "name": "角色乙", "hp": 100, "maxHp": 100, "mp": 10, "jobName": "骑士" })],
            default_catalog(),
        );
        let rules = table.get("角色乙").map(Vec::as_slice).unwrap_or(&[]);
        assert_eq!(
            rules
                .first()
                .and_then(|r| r.get("itemId"))
                .and_then(Value::as_i64),
            Some(4)
        );
        assert_eq!(
            rules
                .get(1)
                .and_then(|r| r.get("itemId"))
                .and_then(Value::as_i64),
            Some(3)
        );
        assert_eq!(
            rules
                .get(2)
                .and_then(|r| r.get("itemId"))
                .and_then(Value::as_i64),
            Some(2)
        );
        assert_eq!(
            ability_candidates("最强", None, "召唤"),
            Vec::<String>::new()
        );
        assert_eq!(
            check(&json!({ "battle": null }), "ff5")?,
            vec!["规则表要写成 {角色名: [规则, ...]}"]
        );
        Ok(())
    }
}
