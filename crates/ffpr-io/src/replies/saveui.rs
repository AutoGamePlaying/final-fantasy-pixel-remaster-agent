//! `query("saveui")`: the save/load slot list (`bridge/README.md` `查询通道` saveui). The game's
//! display order starts with the two autosave slots `[21, 22]` and then `[1..20]`; `slots` keeps
//! that order and `cursor` indexes it, while `current` is the highlighted slot id itself.
//!
//! Corresponds to TypeScript `src/io/replies/saveui.ts`.

use serde::Serialize;
use serde_json::Value;

use super::common::{
    ReplyError, boolean_or_false, int_or_null, nullable_numbers_or_empty, record_or_null,
    reply_member,
};

/// Reply payload of `query("saveui")`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SaveUi {
    pub open: bool,
    /// The slot id the game says is current; `None` when unreadable.
    pub current: Option<i64>,
    /// Cursor index into `slots` (display order); `None` when the list is not open.
    pub cursor: Option<i64>,
    /// Slot ids in display order: `[21, 22, 1..20]`. 11-10: after loading from the title screen
    /// the field save list is another instance; a cached title list read `open:false` while the
    /// save screen was up, so this reply is re-read from the list actually showing.
    pub slots: Vec<i64>,
}

const ACTION: &str = "查存档列表";

/// Parses a `query("saveui")` reply.
pub fn parse_save_ui(reply: &Value) -> Result<SaveUi, ReplyError> {
    let member = reply_member(reply, "saveui", ACTION)?;
    let Some(source) = record_or_null(member, "saveui", ACTION)? else {
        return Ok(SaveUi {
            open: false,
            current: None,
            cursor: None,
            slots: Vec::new(),
        });
    };
    // 0.14.9 can write null for a slot row the game cannot identify; that row is skipped.
    let slots = nullable_numbers_or_empty(source.get("slots"), "saveui.slots", ACTION)?
        .into_iter()
        .flatten()
        .collect();
    Ok(SaveUi {
        open: boolean_or_false(source.get("open"), "saveui.open", ACTION)?,
        current: int_or_null(source.get("current"), "saveui.current", ACTION)?,
        cursor: int_or_null(source.get("cursor"), "saveui.cursor", ACTION)?,
        slots,
    })
}
