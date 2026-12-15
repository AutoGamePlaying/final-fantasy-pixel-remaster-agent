//! `send("leave")`: the pilot agent's composite "back out of shops and menus" op
//! (`machine/pilot-agent.ps1` `Invoke-Leave`). It presses Backspace up to 8 times, waits 450 ms
//! after each press, stops when the player can move again, and stops on the game window's
//! button blocker. The reply carries how many returns it pressed and the last position, so a
//! failure can say what screen it stopped on.
//!
//! Corresponds to TypeScript `src/io/replies/leave.ts`.

use serde::Serialize;
use serde_json::Value;

use super::common::{ReplyError, direct_reply, error_of, int_or_null, ok_of, record_or_null};
use super::pos::{Position, parse_position_body};

/// Reply of `send("leave")`.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LeaveResult {
    pub ok: bool,
    /// Backspace presses made before the player was free; `None` when the reply omits it.
    pub presses: Option<i64>,
    /// The position after leaving (or where the blocker stopped it); `None` when omitted.
    pub pos: Option<Position>,
    pub error: Option<String>,
}

const ACTION: &str = "退出菜单";

/// Parses a `send("leave")` reply.
pub fn parse_leave(reply: &Value) -> Result<LeaveResult, ReplyError> {
    let body = direct_reply(reply, ACTION)?;
    let pos = record_or_null(body.get("pos"), "leave.pos", ACTION)?;
    Ok(LeaveResult {
        ok: ok_of(body, ACTION)?,
        presses: int_or_null(body.get("presses"), "leave.presses", ACTION)?,
        pos: match pos {
            None => None,
            Some(pos_map) => Some(parse_position_body(Some(pos_map), "leave.pos")?),
        },
        error: error_of(body, ACTION)?,
    })
}
