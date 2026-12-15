//! `query("monsters")`: static monster data for the bestiary, one row per bestiary number
//! (bridge 0.7.9). `number` is the book number guides use; `monster` is the master monster id.
//! `type` on attributes is the game's resistance type (`1` weak, `3` nullify, `4` absorb ...).
//!
//! Corresponds to TypeScript `src/io/replies/monsters.ts`.

use serde::Serialize;
use serde_json::Value;

use super::common::{
    ReplyError, boolean_or_null, clean_name, int_or_null, list_or_empty, list_or_null,
    name_or_null, record_or_null, reply_member,
};

/// One elemental resistance row for a monster.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MonsterAttribute {
    pub id: Option<i64>,
    /// The bridge's sentence for the row (`"对冰属性抵抗力低"`) or the attribute's name.
    pub name: Option<String>,
    /// Resistance type: `1` weak, `3` nullify, `4` absorb, `401` double weak ...
    #[serde(rename = "type")]
    pub r#type: Option<i64>,
}

/// Static bestiary monster info row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MonsterInfo {
    /// Bestiary number the book shows.
    pub number: Option<i64>,
    /// Monster master id.
    pub monster: Option<i64>,
    pub name: Option<String>,
    pub lv: Option<i64>,
    pub hp: Option<i64>,
    pub mp: Option<i64>,
    /// Experience awarded.
    pub exp: Option<i64>,
    /// Gil awarded.
    pub gil: Option<i64>,
    /// The master's boss flag; `None` when unreadable.
    pub boss: Option<bool>,
    /// Species id.
    pub species: Option<i64>,
    /// `ResistanceAttribute` group id.
    pub resistance_attribute: Option<i64>,
    /// `ResistanceCondition` group id.
    pub resistance_condition: Option<i64>,
    /// `None` when the attribute group could not be read; empty `Vec` means it has no attributes.
    pub attributes: Option<Vec<MonsterAttribute>>,
    /// Status names it is immune to; `None` when the group could not be read.
    pub conditions: Option<Vec<String>>,
    /// Drop item names; `None` when the drops could not be read.
    pub drops: Option<Vec<String>>,
    /// Steal item names; `None` when the steals could not be read.
    pub steals: Option<Vec<String>>,
}

const ACTION: &str = "查怪物";

/// Parses a `query("monsters")` reply.
pub fn parse_monsters(reply: &Value) -> Result<Vec<MonsterInfo>, ReplyError> {
    let value = reply_member(reply, "monsters", ACTION)?;
    let raw = list_or_empty(value, "monsters", ACTION)?;
    let mut monsters = Vec::with_capacity(raw.len());
    for (index, item) in raw.iter().enumerate() {
        let path = format!("monsters[{index}]");
        let Some(row) = record_or_null(Some(item), &path, ACTION)? else {
            return Err(ReplyError::new(format!("{ACTION}失败:{path} 不是对象")));
        };
        monsters.push(MonsterInfo {
            number: int_or_null(row.get("number"), &format!("{path}.number"), ACTION)?,
            monster: int_or_null(row.get("monster"), &format!("{path}.monster"), ACTION)?,
            name: name_or_null(row.get("name"), &format!("{path}.name"), ACTION)?,
            lv: int_or_null(row.get("lv"), &format!("{path}.lv"), ACTION)?,
            hp: int_or_null(row.get("hp"), &format!("{path}.hp"), ACTION)?,
            mp: int_or_null(row.get("mp"), &format!("{path}.mp"), ACTION)?,
            exp: int_or_null(row.get("exp"), &format!("{path}.exp"), ACTION)?,
            gil: int_or_null(row.get("gil"), &format!("{path}.gil"), ACTION)?,
            boss: boolean_or_null(row.get("boss"), &format!("{path}.boss"), ACTION)?,
            species: int_or_null(row.get("species"), &format!("{path}.species"), ACTION)?,
            resistance_attribute: int_or_null(
                row.get("resistanceAttribute"),
                &format!("{path}.resistanceAttribute"),
                ACTION,
            )?,
            resistance_condition: int_or_null(
                row.get("resistanceCondition"),
                &format!("{path}.resistanceCondition"),
                ACTION,
            )?,
            attributes: parse_attributes(row.get("attributes"), &format!("{path}.attributes"))?,
            conditions: nullable_names(row.get("conditions"), &format!("{path}.conditions"))?,
            drops: nullable_names(row.get("drops"), &format!("{path}.drops"))?,
            steals: nullable_names(row.get("steals"), &format!("{path}.steals"))?,
        });
    }
    Ok(monsters)
}

fn parse_attributes(
    value: Option<&Value>,
    path: &str,
) -> Result<Option<Vec<MonsterAttribute>>, ReplyError> {
    let Some(rows) = list_or_null(value, path, ACTION)? else {
        return Ok(None);
    };
    let mut out = Vec::with_capacity(rows.len());
    for (at, attribute) in rows.iter().enumerate() {
        let item_path = format!("{path}[{at}]");
        let Some(parsed) = record_or_null(Some(attribute), &item_path, ACTION)? else {
            return Err(ReplyError::new(format!(
                "{ACTION}失败:{item_path} 不是对象"
            )));
        };
        out.push(MonsterAttribute {
            id: int_or_null(parsed.get("id"), &format!("{item_path}.id"), ACTION)?,
            name: name_or_null(parsed.get("name"), &format!("{item_path}.name"), ACTION)?,
            r#type: int_or_null(parsed.get("type"), &format!("{item_path}.type"), ACTION)?,
        });
    }
    Ok(Some(out))
}

fn nullable_names(value: Option<&Value>, path: &str) -> Result<Option<Vec<String>>, ReplyError> {
    let Some(rows) = list_or_null(value, path, ACTION)? else {
        return Ok(None);
    };
    let mut out = Vec::with_capacity(rows.len());
    for (index, item) in rows.iter().enumerate() {
        let Some(text) = item.as_str() else {
            return Err(ReplyError::new(format!(
                "{ACTION}失败:{path}[{index}] 不是字符串"
            )));
        };
        out.push(clean_name(text));
    }
    Ok(Some(out))
}
