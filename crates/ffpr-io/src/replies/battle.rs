//! `send("battle")`: the pilot agent's routine-battle loop (`machine/pilot-agent.ps1`
//! `Invoke-Battle`). While the battle lasts it presses Enter every few hundred milliseconds —
//! "attack the first target" on a command menu, the next page on the result screens — and stops
//! as soon as the player is back on the map. The reply carries how many presses it made and how
//! long the battle took, so the caller never has to re-read the field to know it finished.
//!
//! Corresponds to TypeScript `src/io/replies/battle.ts`.

use serde::Serialize;
use serde_json::Value;

use super::common::{
    ReplyError, direct_reply, error_of, int_or_null, number_or_null, ok_of, record_or_null,
    serialize_option_js_f64,
};
use super::pos::{Position, parse_position_body};

/// Reply of `send("battle")`.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BattleResult {
    pub ok: bool,
    /// Enter presses made during the battle; `None` when the reply omits it.
    pub presses: Option<i64>,
    /// Battle wall-clock seconds; `None` when the reply omits it.
    #[serde(serialize_with = "serialize_option_js_f64")]
    pub seconds: Option<f64>,
    /// The position when the battle ended; `None` on an early failure.
    pub pos: Option<Position>,
    pub error: Option<String>,
}

const ACTION: &str = "打战斗";

/// Parses a `send("battle")` reply.
pub fn parse_battle(reply: &Value) -> Result<BattleResult, ReplyError> {
    let body = direct_reply(reply, ACTION)?;
    let pos = record_or_null(body.get("pos"), "battle.pos", ACTION)?;
    Ok(BattleResult {
        ok: ok_of(body, ACTION)?,
        presses: int_or_null(body.get("presses"), "battle.presses", ACTION)?,
        seconds: number_or_null(body.get("seconds"), "battle.seconds", ACTION)?,
        pos: match pos {
            None => None,
            Some(pos_map) => Some(parse_position_body(Some(pos_map), "battle.pos")?),
        },
        error: error_of(body, ACTION)?,
    })
}
