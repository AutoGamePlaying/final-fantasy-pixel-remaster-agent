//! `send("status")`: whether the game window can receive keys. The bridge's virtual gamepad
//! needs no foreground window, so `gameButtons:true` means "ready" even when `focused` is false
//! (10-27: the game host stays usable while the game plays).
//!
//! Corresponds to TypeScript `src/io/replies/status.ts`.

use serde::Serialize;
use serde_json::Value;

use super::common::{ReplyError, boolean_or_false, direct_reply, error_of, ok_of, string_or_null};

/// Reply of `send("status")`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GameStatus {
    pub ok: bool,
    /// The game's window is in front and is the Unity window.
    pub focused: bool,
    /// The lock screen (`LockApp`/`LogonUI`) is in front; never press keys then.
    pub locked: bool,
    /// The foreground window's name, for a readable failure message.
    pub foreground: Option<String>,
    /// True when keys go through the in-game virtual gamepad, which needs no focus.
    pub game_buttons: bool,
    pub error: Option<String>,
}

const ACTION: &str = "查按键状态";

/// Parses a `send("status")` reply.
pub fn parse_status(reply: &Value) -> Result<GameStatus, ReplyError> {
    let body = direct_reply(reply, ACTION)?;
    Ok(GameStatus {
        ok: ok_of(body, ACTION)?,
        focused: boolean_or_false(body.get("focused"), "focused", ACTION)?,
        locked: boolean_or_false(body.get("locked"), "locked", ACTION)?,
        foreground: string_or_null(body.get("foreground"), "foreground", ACTION)?,
        game_buttons: boolean_or_false(body.get("gameButtons"), "gameButtons", ACTION)?,
        error: error_of(body, ACTION)?,
    })
}
