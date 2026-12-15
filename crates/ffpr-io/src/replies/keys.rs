//! Replies to `keys`, `hold` and `stop` (`bridge/README.md` `虚拟手柄`). `keys` returns `sent`
//! and `via`; `hold` and `stop` only confirm the action. A failed command still has `ok:false`
//! and a Chinese `error`, so callers must look at `ok` before trusting the action.
//!
//! Corresponds to TypeScript `src/io/replies/keys.ts`.

use serde::Serialize;
use serde_json::Value;

use super::common::{ReplyError, direct_reply, error_of, int_or_null, ok_of, string_or_null};

/// Reply of `send("keys")`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KeysReply {
    /// True when every key was pressed.
    pub ok: bool,
    /// Number of key presses delivered; `None` for an older agent that omits it.
    pub sent: Option<i64>,
    /// `game` for the virtual gamepad, `sendinput` for the real keyboard; `None` when omitted.
    pub via: Option<String>,
    /// Failure text; `None` on success.
    pub error: Option<String>,
}

/// Reply of `send("hold")` or `send("stop")`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ActionResult {
    /// True when the hold/stop request was accepted.
    pub ok: bool,
    /// Failure text; `None` on success.
    pub error: Option<String>,
}

/// Parses a `send("keys")` reply.
pub fn parse_keys(reply: &Value) -> Result<KeysReply, ReplyError> {
    let body = direct_reply(reply, "按键")?;
    Ok(KeysReply {
        ok: ok_of(body, "按键")?,
        sent: int_or_null(body.get("sent"), "sent", "按键")?,
        via: string_or_null(body.get("via"), "via", "按键")?,
        error: error_of(body, "按键")?,
    })
}

/// Parses a direct `{ok, error}` action reply with the given Chinese action label.
pub fn parse_action_result(reply: &Value, action: &str) -> Result<ActionResult, ReplyError> {
    let body = direct_reply(reply, action)?;
    Ok(ActionResult {
        ok: ok_of(body, action)?,
        error: error_of(body, action)?,
    })
}

/// Parses a `send("hold")` reply.
pub fn parse_hold(reply: &Value) -> Result<ActionResult, ReplyError> {
    parse_action_result(reply, "按住按键")
}

/// Parses a `send("stop")` reply.
pub fn parse_stop(reply: &Value) -> Result<ActionResult, ReplyError> {
    parse_action_result(reply, "停止按键")
}
