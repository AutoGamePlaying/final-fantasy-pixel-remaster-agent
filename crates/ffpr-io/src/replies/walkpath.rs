//! The result of `walkpath` and the older `walk` / `wait` ops. `walkpath` walks a whole cell
//! route in the bridge (0.14.0); `walk` and `wait` are the pilot agent's closed-loop fallbacks
//! and share `ok`/`error`/`pos`. The reason words are the bridge's own (`arrived`, `battle`,
//! `dialog`, `state:<MainState>`, `map_changed`, `blocked`, `off_path`, `timeout`, `stopped`,
//! `closed`, `no_player`, `bad_path`).
//!
//! Corresponds to TypeScript `src/io/replies/walkpath.ts`.

use serde::Serialize;
use serde_json::Value;

use super::common::{
    Cell, ReplyError, cell_or_null, direct_reply, error_of, int_or_null, ok_of, record_or_null,
    string_or_null,
};
use super::pos::{Position, parse_position_body};

/// Reply of `walkpath`, `walk`, or `wait`.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WalkResult {
    /// True only when the party reached the last cell of the route.
    pub ok: bool,
    /// Bridge or agent error text; `None` on success.
    pub error: Option<String>,
    /// Why the walk stopped; `None` for the older `walk`/`wait` replies.
    pub reason: Option<String>,
    /// Index in `path` of the cell the party stands on/last reached; `-1` when off the path.
    pub index: Option<i64>,
    /// Cells walked in this command.
    pub steps: Option<i64>,
    /// The cell the walk could not enter; only set for `blocked`.
    pub next: Option<Cell>,
    /// Position when the walk stopped; `None` when the game thread could not read it.
    pub pos: Option<Position>,
}

const ACTION: &str = "走路";

/// Parses a `walkpath` / `walk` / `wait` reply.
pub fn parse_walk_result(reply: &Value) -> Result<WalkResult, ReplyError> {
    let body = direct_reply(reply, ACTION)?;
    let pos = record_or_null(body.get("pos"), "pos", ACTION)?;
    Ok(WalkResult {
        ok: ok_of(body, ACTION)?,
        error: error_of(body, ACTION)?,
        reason: string_or_null(body.get("reason"), "reason", ACTION)?,
        index: int_or_null(body.get("index"), "index", ACTION)?,
        steps: int_or_null(body.get("steps"), "steps", ACTION)?,
        next: cell_or_null(body.get("next"), "next", ACTION)?,
        pos: match pos {
            None => None,
            Some(pos_map) => Some(parse_position_body(Some(pos_map), "pos")?),
        },
    })
}
