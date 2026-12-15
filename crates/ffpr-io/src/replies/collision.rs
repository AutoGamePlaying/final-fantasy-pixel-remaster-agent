//! `send("collision")`: the loaded map's collision grid, one string per row per layer
//! (`bridge/README.md` `查询通道` collision). The bridge keeps the Tiled values (`0` open, `1`
//! blocked, stairs `3`/`5`, ...), which the old route code reads instead of folding them to `0`/`1`.
//!
//! Corresponds to TypeScript `src/io/replies/collision.ts`.

use serde::Serialize;
use serde_json::Value;

use super::common::{
    Cell, ReplyError, cell_or_null, int_or_null, list_or_empty, name_or_null, record_or_null,
    reply_member, strings_or_empty,
};

/// One layer of a map's collision grid.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CollisionLayer {
    /// Layer name from the Tiled data (`Ground`, `Upper`, ...); `None` when it is missing.
    pub name: Option<String>,
    /// One character per cell, one string per row; values are the Tiled collision codes
    /// (`0` open, `1` wall, stairs `3`/`5` ...). 10-20: folding `3`/`5` to `1` made the Ship
    /// Graveyard's stairs read as walls, so the raw code is kept.
    pub rows: Vec<String>,
}

/// Collision grid reply for the loaded map.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Collision {
    /// The collision group's name; `None` when the map has no collision data.
    pub name: Option<String>,
    /// The layer the game's route searcher puts the player on; `None` when unreadable.
    pub search_layer: Option<i64>,
    /// The player cell at read time; `None` when it is not readable.
    pub player_cell: Option<Cell>,
    /// Collision layers in bridge order.
    pub layers: Vec<CollisionLayer>,
}

const ACTION: &str = "查碰撞";

/// Parses a `send("collision")` reply.
pub fn parse_collision(reply: &Value) -> Result<Collision, ReplyError> {
    let member = reply_member(reply, "collision", ACTION)?;
    let Some(body) = record_or_null(member, "collision", ACTION)? else {
        return Ok(Collision {
            name: None,
            search_layer: None,
            player_cell: None,
            layers: Vec::new(),
        });
    };
    Ok(Collision {
        name: name_or_null(body.get("name"), "collision.name", ACTION)?,
        search_layer: int_or_null(body.get("searchLayer"), "collision.searchLayer", ACTION)?,
        player_cell: cell_or_null(body.get("playerCell"), "collision.playerCell", ACTION)?,
        layers: records_of_layers(body.get("layers"))?,
    })
}

fn records_of_layers(value: Option<&Value>) -> Result<Vec<CollisionLayer>, ReplyError> {
    let raw = list_or_empty(value, "collision.layers", ACTION)?;
    let mut layers = Vec::with_capacity(raw.len());
    for (index, item) in raw.iter().enumerate() {
        let path = format!("collision.layers[{index}]");
        let Some(layer) = record_or_null(Some(item), &path, ACTION)? else {
            return Err(ReplyError::new(format!("{ACTION}失败:{path} 不是对象")));
        };
        layers.push(CollisionLayer {
            name: name_or_null(layer.get("name"), &format!("{path}.name"), ACTION)?,
            rows: strings_or_empty(layer.get("rows"), &format!("{path}.rows"), ACTION)?,
        });
    }
    Ok(layers)
}
