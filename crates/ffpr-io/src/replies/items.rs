//! `query("items")`: normal and important items with their counts (bridge 0.3.0). Rows come in
//! the order the game keeps them; the old code reads only names and counts, because the ids
//! change between games and the tools match the displayed names.
//!
//! Corresponds to TypeScript `src/io/replies/items.ts`.

use serde::Serialize;
use serde_json::Value;

use super::common::{
    ReplyError, int_or_null, list_or_empty, name_or_null, record_or_null, reply_member,
};

/// One item row in the bag.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ItemRow {
    /// The game's display name for the item.
    pub name: Option<String>,
    /// How many are held; `None` when the count cannot be read.
    pub count: Option<i64>,
}

/// Reply payload of `query("items")`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Items {
    /// Ordinary bag items.
    pub normal: Vec<ItemRow>,
    /// Key items and other non-consumables.
    pub important: Vec<ItemRow>,
}

const ACTION: &str = "查道具";

/// Parses a `query("items")` reply.
pub fn parse_items(reply: &Value) -> Result<Items, ReplyError> {
    let member = reply_member(reply, "items", ACTION)?;
    let Some(body) = record_or_null(member, "items", ACTION)? else {
        return Ok(Items {
            normal: Vec::new(),
            important: Vec::new(),
        });
    };
    Ok(Items {
        normal: parse_rows(body.get("normal"), "items.normal")?,
        important: parse_rows(body.get("important"), "items.important")?,
    })
}

fn parse_rows(value: Option<&Value>, path: &str) -> Result<Vec<ItemRow>, ReplyError> {
    let raw = list_or_empty(value, path, ACTION)?;
    let mut rows = Vec::with_capacity(raw.len());
    for (index, item) in raw.iter().enumerate() {
        let item_path = format!("{path}[{index}]");
        let Some(row) = record_or_null(Some(item), &item_path, ACTION)? else {
            return Err(ReplyError::new(format!(
                "{ACTION}失败:{item_path} 不是对象"
            )));
        };
        rows.push(ItemRow {
            name: name_or_null(row.get("name"), &format!("{item_path}.name"), ACTION)?,
            count: int_or_null(row.get("count"), &format!("{item_path}.count"), ACTION)?,
        });
    }
    Ok(rows)
}
