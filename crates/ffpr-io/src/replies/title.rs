//! `query("title")`: the title-screen menu (`bridge/README.md` `查询通道` title,
//! `bridge/src/GameState.Menus.cs` `Title`). Commands are the menu entries as drawn; `defaultColor`
//! false is how the game greys a command out (10-28: the other five games had no other way to
//! tell, minimized, whether Continue was there to pick). The game-over recovery uses this to
//! move onto LoadGame instead of pressing blindly.
//!
//! Corresponds to TypeScript `src/io/replies/title.ts`.

use serde::Serialize;
use serde_json::Value;

use super::common::{
    ReplyError, boolean_or_false, boolean_or_null, int_or_null, list_or_empty, name_or_null,
    record_or_null, reply_member, string_or_null,
};

/// One entry in the title-screen command list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TitleCommand {
    /// Command id as text (`NewGame`, `Continue`, `LoadGame`, ...).
    pub id: Option<String>,
    pub name: Option<String>,
    /// False when the game draws the command greyed out.
    pub default_color: Option<bool>,
}

/// Reply payload of `query("title")`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Title {
    pub open: bool,
    pub commands: Vec<TitleCommand>,
    pub cursor: Option<i64>,
}

const ACTION: &str = "查标题";

/// Parses a `query("title")` reply.
pub fn parse_title(reply: &Value) -> Result<Title, ReplyError> {
    let member = reply_member(reply, "title", ACTION)?;
    let Some(body) = record_or_null(member, "title", ACTION)? else {
        return Ok(Title {
            open: false,
            commands: Vec::new(),
            cursor: None,
        });
    };
    let raw_commands = list_or_empty(body.get("commands"), "title.commands", ACTION)?;
    let mut commands = Vec::with_capacity(raw_commands.len());
    for (index, item) in raw_commands.iter().enumerate() {
        let path = format!("title.commands[{index}]");
        let Some(row) = record_or_null(Some(item), &path, ACTION)? else {
            return Err(ReplyError::new(format!("{ACTION}失败:{path} 不是对象")));
        };
        commands.push(TitleCommand {
            id: string_or_null(row.get("id"), &format!("{path}.id"), ACTION)?,
            name: name_or_null(row.get("name"), &format!("{path}.name"), ACTION)?,
            default_color: boolean_or_null(
                row.get("defaultColor"),
                &format!("{path}.defaultColor"),
                ACTION,
            )?,
        });
    }
    Ok(Title {
        open: boolean_or_false(body.get("open"), "title.open", ACTION)?,
        commands,
        cursor: int_or_null(body.get("cursor"), "title.cursor", ACTION)?,
    })
}
