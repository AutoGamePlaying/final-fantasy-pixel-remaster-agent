//! `query("bluemagic")`: FF5 blue magic (bridge 0.14.4). `learned` is what the party knows and
//! is `None` when the character/ability lists could not be read; an empty `Vec` means the save was
//! read and nothing is learned. `all` is every Ability with `TypeId` 504, with a learning note.
//!
//! Corresponds to TypeScript `src/io/replies/bluemagic.ts`.

use serde::Serialize;
use serde_json::Value;

use super::common::{
    ReplyError, int_or_null, list_or_empty, name_or_null, record_or_null, reply_member,
};

/// One learned blue magic spell.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BlueMagicLearned {
    /// Ability id.
    pub id: Option<i64>,
    /// Ability display name.
    pub name: Option<String>,
}

/// One blue magic spell from the master list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BlueMagicAll {
    pub id: Option<i64>,
    pub name: Option<String>,
    /// How the spell is learned: `"Lv… 学会"` / `"魔法石"` / `"剧情"` / ...; `None` when unknown.
    pub learned_by: Option<String>,
}

/// Reply payload of `query("bluemagic")`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BlueMagic {
    /// `None` when the user data/ability lists could not be read.
    pub learned: Option<Vec<BlueMagicLearned>>,
    pub all: Vec<BlueMagicAll>,
}

const ACTION: &str = "查青魔法";

/// Parses a `query("bluemagic")` reply.
pub fn parse_blue_magic(reply: &Value) -> Result<BlueMagic, ReplyError> {
    let member = reply_member(reply, "bluemagic", ACTION)?;
    let Some(body) = record_or_null(member, "bluemagic", ACTION)? else {
        return Ok(BlueMagic {
            learned: None,
            all: Vec::new(),
        });
    };
    let learned = match body.get("learned") {
        None | Some(Value::Null) => None,
        other => {
            let rows = list_or_empty(other, "bluemagic.learned", ACTION)?;
            let mut out = Vec::with_capacity(rows.len());
            for (index, item) in rows.iter().enumerate() {
                let path = format!("bluemagic.learned[{index}]");
                let Some(row) = record_or_null(Some(item), &path, ACTION)? else {
                    return Err(ReplyError::new(format!("{ACTION}失败:{path} 不是对象")));
                };
                out.push(BlueMagicLearned {
                    id: int_or_null(row.get("id"), &format!("{path}.id"), ACTION)?,
                    name: name_or_null(row.get("name"), &format!("{path}.name"), ACTION)?,
                });
            }
            Some(out)
        }
    };
    let raw_all = list_or_empty(body.get("all"), "bluemagic.all", ACTION)?;
    let mut all = Vec::with_capacity(raw_all.len());
    for (index, item) in raw_all.iter().enumerate() {
        let path = format!("bluemagic.all[{index}]");
        let Some(row) = record_or_null(Some(item), &path, ACTION)? else {
            return Err(ReplyError::new(format!("{ACTION}失败:{path} 不是对象")));
        };
        all.push(BlueMagicAll {
            id: int_or_null(row.get("id"), &format!("{path}.id"), ACTION)?,
            name: name_or_null(row.get("name"), &format!("{path}.name"), ACTION)?,
            learned_by: name_or_null(row.get("learnedBy"), &format!("{path}.learnedBy"), ACTION)?,
        });
    }
    Ok(BlueMagic { learned, all })
}
