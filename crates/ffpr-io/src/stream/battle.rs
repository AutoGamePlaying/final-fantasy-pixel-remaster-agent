//! Battle pushes: `battle.act` when one action starts, one `battle.hit` per target after its
//! effect is calculated, and `battle.ai` when the game first loads a monster's AI script. Unit,
//! command, ability and item names leave this layer cleaned of icon markers.

use serde::Serialize;
use serde_json::Value;

use crate::replies::common::{
    ReplyError, boolean_or_false, boolean_or_null, list_or_empty, name_or_null, number_or_null,
    record_or_null, serialize_option_js_f64, string_or_null,
};

use super::common::{StreamHeader, event_of, header_of};

/// An enemy or party unit as the battle events show it.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BattleUnitRef {
    /// `enemy` or `player`.
    pub side: Option<String>,
    /// Display name, icon markers removed.
    pub name: Option<String>,
    /// Monster id for an enemy, character id for a player.
    #[serde(serialize_with = "serialize_option_js_f64")]
    pub id: Option<f64>,
    /// Bestiary number; enemies only, null for players and old bridges.
    #[serde(serialize_with = "serialize_option_js_f64")]
    pub book: Option<f64>,
    #[serde(serialize_with = "serialize_option_js_f64")]
    pub hp: Option<f64>,
    #[serde(serialize_with = "serialize_option_js_f64")]
    pub max_hp: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BattleCommandRef {
    #[serde(serialize_with = "serialize_option_js_f64")]
    pub id: Option<f64>,
    /// Command name, icon markers removed.
    pub name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BattleAbilityRef {
    #[serde(serialize_with = "serialize_option_js_f64")]
    pub id: Option<f64>,
    /// Ability name, icon markers removed; null when the text table has none.
    pub name: Option<String>,
    /// Raw text key when the name could not be resolved.
    pub name_key: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BattleItemRef {
    #[serde(serialize_with = "serialize_option_js_f64")]
    pub id: Option<f64>,
    /// Item name, icon markers removed.
    pub name: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BattleConditionRef {
    /// Status name, icon markers removed.
    pub name: Option<String>,
    /// `add` or `remove`.
    pub change: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BattleActEvent {
    #[serde(flatten)]
    pub header: StreamHeader,
    pub actor: Option<BattleUnitRef>,
    pub command: Option<BattleCommandRef>,
    /// Null when the action has no ability list (an item or a plain attack).
    pub abilities: Option<Vec<BattleAbilityRef>>,
    pub items: Option<Vec<BattleItemRef>>,
    /// Intended targets; null when the action has none.
    pub targets: Option<Vec<BattleUnitRef>>,
    /// `BattleActData.ActType` (`Normal`, `Interrupt`, `Event` ...).
    pub act: Option<String>,
    /// `BattleActData.UseType` (`Ability`, `Item`, `Non`).
    pub r#use: Option<String>,
    /// `BattleActData.TargetType`.
    pub target_type: Option<String>,
    /// Whether the game chose this action for the player; null on FF1-FF4.
    pub auto: Option<bool>,
    /// Whether this action is a counter; null on FF1-FF4.
    pub counter: Option<bool>,
    /// FF5 counter index; null on the other games.
    #[serde(serialize_with = "serialize_option_js_f64")]
    pub counter_count: Option<f64>,
}

/// The short action summary repeated on every `battle.hit`.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BattleActBrief {
    pub actor: Option<BattleUnitRef>,
    pub command: Option<BattleCommandRef>,
    pub abilities: Option<Vec<BattleAbilityRef>>,
    /// Null on FF1-FF4.
    pub counter: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BattleHitEvent {
    #[serde(flatten)]
    pub header: StreamHeader,
    pub act: Option<BattleActBrief>,
    pub target: Option<BattleUnitRef>,
    /// Positive; damage or healing is told by `hit` / `heal`.
    #[serde(serialize_with = "serialize_option_js_f64")]
    pub value: Option<f64>,
    /// `BattleActData` hit type (`Hit`, `Critical`, `Miss`, `Recovery` ...).
    pub hit: Option<String>,
    #[serde(serialize_with = "serialize_option_js_f64")]
    pub hit_count: Option<f64>,
    pub miss: bool,
    pub heal: bool,
    /// Statuses added or removed by this hit; empty when there are none.
    pub conditions: Vec<BattleConditionRef>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BattleAiEvent {
    #[serde(flatten)]
    pub header: StreamHeader,
    /// Monster id; 0 or null when the bridge could not resolve it.
    #[serde(serialize_with = "serialize_option_js_f64")]
    pub monster: Option<f64>,
    #[serde(serialize_with = "serialize_option_js_f64")]
    pub script_id: Option<f64>,
    pub script_name: Option<String>,
    /// Script length in characters.
    #[serde(serialize_with = "serialize_option_js_f64")]
    pub length: Option<f64>,
}

const ACT: &str = "解析 battle.act 事件";
const HIT: &str = "解析 battle.hit 事件";
const AI: &str = "解析 battle.ai 事件";

pub fn parse_battle_act_event(value: &Value) -> Result<BattleActEvent, ReplyError> {
    let body = event_of(value, ACT)?;
    Ok(BattleActEvent {
        header: header_of(body, ACT)?,
        actor: unit_or_null(body.get("actor"), "battle.act.actor", ACT)?,
        command: command_or_null(body.get("command"), "battle.act.command", ACT)?,
        abilities: abilities_or_null(body.get("abilities"), "battle.act.abilities", ACT)?,
        items: items_or_null(body.get("items"), "battle.act.items", ACT)?,
        targets: units_or_null(body.get("targets"), "battle.act.targets", ACT)?,
        act: string_or_null(body.get("act"), "battle.act.act", ACT)?,
        r#use: string_or_null(body.get("use"), "battle.act.use", ACT)?,
        target_type: string_or_null(body.get("targetType"), "battle.act.targetType", ACT)?,
        auto: boolean_or_null(body.get("auto"), "battle.act.auto", ACT)?,
        counter: boolean_or_null(body.get("counter"), "battle.act.counter", ACT)?,
        counter_count: number_or_null(body.get("counterCount"), "battle.act.counterCount", ACT)?,
    })
}

pub fn parse_battle_hit_event(value: &Value) -> Result<BattleHitEvent, ReplyError> {
    let body = event_of(value, HIT)?;
    Ok(BattleHitEvent {
        header: header_of(body, HIT)?,
        act: act_brief_or_null(body.get("act"), "battle.hit.act", HIT)?,
        target: unit_or_null(body.get("target"), "battle.hit.target", HIT)?,
        value: number_or_null(body.get("value"), "battle.hit.value", HIT)?,
        hit: string_or_null(body.get("hit"), "battle.hit.hit", HIT)?,
        hit_count: number_or_null(body.get("hitCount"), "battle.hit.hitCount", HIT)?,
        miss: boolean_or_false(body.get("miss"), "battle.hit.miss", HIT)?,
        heal: boolean_or_false(body.get("heal"), "battle.hit.heal", HIT)?,
        conditions: conditions_or_empty(body.get("conditions"), "battle.hit.conditions", HIT)?,
    })
}

pub fn parse_battle_ai_event(value: &Value) -> Result<BattleAiEvent, ReplyError> {
    let body = event_of(value, AI)?;
    Ok(BattleAiEvent {
        header: header_of(body, AI)?,
        monster: number_or_null(body.get("monster"), "battle.ai.monster", AI)?,
        script_id: number_or_null(body.get("scriptId"), "battle.ai.scriptId", AI)?,
        script_name: name_or_null(body.get("scriptName"), "battle.ai.scriptName", AI)?,
        length: number_or_null(body.get("length"), "battle.ai.length", AI)?,
    })
}

fn unit_or_null(
    value: Option<&Value>,
    path: &str,
    action: &str,
) -> Result<Option<BattleUnitRef>, ReplyError> {
    let Some(body) = record_or_null(value, path, action)? else {
        return Ok(None);
    };
    Ok(Some(BattleUnitRef {
        side: string_or_null(body.get("side"), &format!("{path}.side"), action)?,
        name: name_or_null(body.get("name"), &format!("{path}.name"), action)?,
        id: number_or_null(body.get("id"), &format!("{path}.id"), action)?,
        book: number_or_null(body.get("book"), &format!("{path}.book"), action)?,
        hp: number_or_null(body.get("hp"), &format!("{path}.hp"), action)?,
        max_hp: number_or_null(body.get("maxHp"), &format!("{path}.maxHp"), action)?,
    }))
}

fn units_or_null(
    value: Option<&Value>,
    path: &str,
    action: &str,
) -> Result<Option<Vec<BattleUnitRef>>, ReplyError> {
    if matches!(value, None | Some(Value::Null)) {
        return Ok(None);
    }
    let items = list_or_empty(value, path, action)?;
    let mut units = Vec::with_capacity(items.len());
    for (index, item) in items.iter().enumerate() {
        let item_path = format!("{path}[{index}]");
        let Some(unit) = unit_or_null(Some(item), &item_path, action)? else {
            return Err(ReplyError::new(format!(
                "{action}失败:{item_path} 不是对象"
            )));
        };
        units.push(unit);
    }
    Ok(Some(units))
}

fn command_or_null(
    value: Option<&Value>,
    path: &str,
    action: &str,
) -> Result<Option<BattleCommandRef>, ReplyError> {
    let Some(body) = record_or_null(value, path, action)? else {
        return Ok(None);
    };
    Ok(Some(BattleCommandRef {
        id: number_or_null(body.get("id"), &format!("{path}.id"), action)?,
        name: name_or_null(body.get("name"), &format!("{path}.name"), action)?,
    }))
}

fn abilities_or_null(
    value: Option<&Value>,
    path: &str,
    action: &str,
) -> Result<Option<Vec<BattleAbilityRef>>, ReplyError> {
    if matches!(value, None | Some(Value::Null)) {
        return Ok(None);
    }
    let items = list_or_empty(value, path, action)?;
    let mut abilities = Vec::with_capacity(items.len());
    for (index, item) in items.iter().enumerate() {
        let item_path = format!("{path}[{index}]");
        let Some(body) = record_or_null(Some(item), &item_path, action)? else {
            return Err(ReplyError::new(format!(
                "{action}失败:{item_path} 不是对象"
            )));
        };
        abilities.push(BattleAbilityRef {
            id: number_or_null(body.get("id"), &format!("{item_path}.id"), action)?,
            name: name_or_null(body.get("name"), &format!("{item_path}.name"), action)?,
            name_key: string_or_null(body.get("nameKey"), &format!("{item_path}.nameKey"), action)?,
        });
    }
    Ok(Some(abilities))
}

fn items_or_null(
    value: Option<&Value>,
    path: &str,
    action: &str,
) -> Result<Option<Vec<BattleItemRef>>, ReplyError> {
    if matches!(value, None | Some(Value::Null)) {
        return Ok(None);
    }
    let items = list_or_empty(value, path, action)?;
    let mut parsed = Vec::with_capacity(items.len());
    for (index, item) in items.iter().enumerate() {
        let item_path = format!("{path}[{index}]");
        let Some(body) = record_or_null(Some(item), &item_path, action)? else {
            return Err(ReplyError::new(format!(
                "{action}失败:{item_path} 不是对象"
            )));
        };
        parsed.push(BattleItemRef {
            id: number_or_null(body.get("id"), &format!("{item_path}.id"), action)?,
            name: name_or_null(body.get("name"), &format!("{item_path}.name"), action)?,
        });
    }
    Ok(Some(parsed))
}

fn act_brief_or_null(
    value: Option<&Value>,
    path: &str,
    action: &str,
) -> Result<Option<BattleActBrief>, ReplyError> {
    let Some(body) = record_or_null(value, path, action)? else {
        return Ok(None);
    };
    Ok(Some(BattleActBrief {
        actor: unit_or_null(body.get("actor"), &format!("{path}.actor"), action)?,
        command: command_or_null(body.get("command"), &format!("{path}.command"), action)?,
        abilities: abilities_or_null(body.get("abilities"), &format!("{path}.abilities"), action)?,
        counter: boolean_or_null(body.get("counter"), &format!("{path}.counter"), action)?,
    }))
}

fn conditions_or_empty(
    value: Option<&Value>,
    path: &str,
    action: &str,
) -> Result<Vec<BattleConditionRef>, ReplyError> {
    let items = list_or_empty(value, path, action)?;
    let mut conditions = Vec::with_capacity(items.len());
    for (index, item) in items.iter().enumerate() {
        let item_path = format!("{path}[{index}]");
        let Some(body) = record_or_null(Some(item), &item_path, action)? else {
            return Err(ReplyError::new(format!(
                "{action}失败:{item_path} 不是对象"
            )));
        };
        conditions.push(BattleConditionRef {
            name: name_or_null(body.get("name"), &format!("{item_path}.name"), action)?,
            change: string_or_null(body.get("change"), &format!("{item_path}.change"), action)?,
        });
    }
    Ok(conditions)
}
