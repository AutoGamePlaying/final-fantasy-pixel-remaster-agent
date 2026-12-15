//! `send("pos")`: the map, main state and player cell used by every walk and station
//! (`bridge/README.md` `查询通道` pos). The pilot agent's own pos is the same shape.
//!
//! Corresponds to TypeScript `src/io/replies/pos.ts`.

use serde::Serialize;
use serde_json::Value;

use super::common::{
    Cell, JsonMap, ReplyError, boolean_or_false, cell_or_null, int_or_null, name_or_null,
    record_or_null, reply_member, string_or_null,
};
use super::timer::{GameTimer, parse_timer};

/// Current map, main state, player cell, flags, and optional countdown timer.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Position {
    /// Current map id (`UserDataManager.CurrentMapId`); `None` outside a map.
    pub map: Option<i64>,
    /// The game's GpsAreaId; treasure and bestiary rows use it, `0` on the world map.
    pub area: Option<i64>,
    /// `0` on the world map, `1` elsewhere (`CurrentAreaType`).
    pub area_type: Option<i64>,
    /// The area's display text, as the game writes it.
    pub area_text: Option<String>,
    /// Main-game state: `Player`, `Event`, `Battle`, `Menu`, `ChangeMap`, ...; `None` outside the
    /// main game.
    pub state: Option<String>,
    /// Cell (`x` grows right, `y` grows down); `None` while no map/player is readable.
    pub cell: Option<Cell>,
    /// Facing as `Up` / `Down` / `Left` / `Right`; `None` when the direction reads as zero.
    pub dir: Option<String>,
    /// True while the player is between cells.
    pub moving: bool,
    /// True while a message/dialog window is open.
    pub dialog: bool,
    /// True inside a battle (`BattlePlugManager.isBattle`).
    pub battle: bool,
    /// `SaveCompleteCount`: how many times this save has been written.
    pub saves: Option<i64>,
    /// FF5 countdown; `None` on older bridges.
    pub timer: Option<GameTimer>,
}

const ACTION: &str = "查位置";

/// Parses a `send("pos")` reply.
pub fn parse_pos(reply: &Value) -> Result<Position, ReplyError> {
    let member = reply_member(reply, "pos", ACTION)?;
    let body = record_or_null(member, "pos", ACTION)?;
    parse_position_body(body, "pos")
}

/// The same narrowing for a nested `walkpath`/`walk`/`battle`/`leave` result, whose `pos` has no
/// envelope.
pub fn parse_position_body(body: Option<&JsonMap>, path: &str) -> Result<Position, ReplyError> {
    let Some(body) = body else {
        return Ok(Position {
            map: None,
            area: None,
            area_type: None,
            area_text: None,
            state: None,
            cell: None,
            dir: None,
            moving: false,
            dialog: false,
            battle: false,
            saves: None,
            timer: None,
        });
    };
    Ok(Position {
        map: int_or_null(body.get("map"), &format!("{path}.map"), ACTION)?,
        area: int_or_null(body.get("area"), &format!("{path}.area"), ACTION)?,
        area_type: int_or_null(body.get("areaType"), &format!("{path}.areaType"), ACTION)?,
        area_text: name_or_null(body.get("areaText"), &format!("{path}.areaText"), ACTION)?,
        state: string_or_null(body.get("state"), &format!("{path}.state"), ACTION)?,
        cell: cell_or_null(body.get("cell"), &format!("{path}.cell"), ACTION)?,
        dir: string_or_null(body.get("dir"), &format!("{path}.dir"), ACTION)?,
        moving: boolean_or_false(body.get("moving"), &format!("{path}.moving"), ACTION)?,
        dialog: boolean_or_false(body.get("dialog"), &format!("{path}.dialog"), ACTION)?,
        battle: boolean_or_false(body.get("battle"), &format!("{path}.battle"), ACTION)?,
        saves: int_or_null(body.get("saves"), &format!("{path}.saves"), ACTION)?,
        timer: parse_timer(body.get("timer"), &format!("{path}.timer"), ACTION)?,
    })
}
