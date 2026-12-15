//! `query("bestiary")`: the bestiary master rows as stored (`bridge/README.md` `查询通道`
//! bestiary). `group` is the number the book shows (forms/variants share one), while `id` is
//! the master row id; the old engine read `achievements.bestiary` for progress and this table for
//! static row details.
//!
//! Corresponds to TypeScript `src/io/replies/bestiary.ts`.

use serde::Serialize;
use serde_json::Value;

use super::common::{
    ReplyError, int_or_null, list_or_empty, name_or_null, record_or_null, reply_member,
};

/// One master row from `PictureBook`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BestiaryEntry {
    /// `PictureBook` master row id.
    pub id: Option<i64>,
    /// Monster master id behind the row.
    pub monster: Option<i64>,
    /// Monster display name.
    pub name: Option<String>,
    /// `ScenarioNumber`: which game/scenario the entry belongs to.
    pub scenario: Option<i64>,
    /// `StatusDisplay`: the game's display grouping.
    pub display: Option<i64>,
    /// `HabitatPointGroupId`: the habitat group behind the row.
    pub habitat: Option<i64>,
    /// Bestiary number the book shows (`PictureBookGroup.Group`).
    pub group: Option<i64>,
    /// `PictureBookGroup.GroupType`.
    pub group_type: Option<i64>,
}

const ACTION: &str = "查图鉴";

/// Parses a `query("bestiary")` reply.
pub fn parse_bestiary(reply: &Value) -> Result<Vec<BestiaryEntry>, ReplyError> {
    let value = reply_member(reply, "bestiary", ACTION)?;
    let raw = list_or_empty(value, "bestiary", ACTION)?;
    let mut entries = Vec::with_capacity(raw.len());
    for (index, item) in raw.iter().enumerate() {
        let path = format!("bestiary[{index}]");
        let Some(row) = record_or_null(Some(item), &path, ACTION)? else {
            return Err(ReplyError::new(format!("{ACTION}失败:{path} 不是对象")));
        };
        entries.push(BestiaryEntry {
            id: int_or_null(row.get("id"), &format!("{path}.id"), ACTION)?,
            monster: int_or_null(row.get("monster"), &format!("{path}.monster"), ACTION)?,
            name: name_or_null(row.get("name"), &format!("{path}.name"), ACTION)?,
            scenario: int_or_null(row.get("scenario"), &format!("{path}.scenario"), ACTION)?,
            display: int_or_null(row.get("display"), &format!("{path}.display"), ACTION)?,
            habitat: int_or_null(row.get("habitat"), &format!("{path}.habitat"), ACTION)?,
            group: int_or_null(row.get("group"), &format!("{path}.group"), ACTION)?,
            group_type: int_or_null(row.get("groupType"), &format!("{path}.groupType"), ACTION)?,
        });
    }
    Ok(entries)
}
