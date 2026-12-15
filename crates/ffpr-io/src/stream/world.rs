//! Field pushes: `map.change` and `pos.change`. `pos.change` is the `pos` query's bare body plus
//! the stream header, so the reply parser is reused; the bridge only pushes it when the record
//! actually changed.

use serde::Serialize;
use serde_json::Value;

use crate::replies::common::{
    Cell, ReplyError, cell_or_null, number_or_null, serialize_option_js_f64, string_or_null,
};
use crate::replies::{Position, parse_position_body};

use super::common::{StreamHeader, event_of, header_of};

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MapChangeEvent {
    #[serde(flatten)]
    pub header: StreamHeader,
    /// The map left, null on the first map read after startup.
    #[serde(serialize_with = "serialize_option_js_f64")]
    pub from: Option<f64>,
    /// The cell the player left from; null when the bridge had no cell yet.
    pub from_cell: Option<Cell>,
    #[serde(serialize_with = "serialize_option_js_f64")]
    pub to: Option<f64>,
    pub to_cell: Option<Cell>,
    pub state: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PositionChangeEvent {
    #[serde(flatten)]
    pub header: StreamHeader,
    #[serde(flatten)]
    pub position: Position,
}

const MAP: &str = "解析 map.change 事件";
const POS: &str = "解析 pos.change 事件";

pub fn parse_map_change_event(value: &Value) -> Result<MapChangeEvent, ReplyError> {
    let body = event_of(value, MAP)?;
    Ok(MapChangeEvent {
        header: header_of(body, MAP)?,
        from: number_or_null(body.get("from"), "map.change.from", MAP)?,
        from_cell: cell_or_null(body.get("fromCell"), "map.change.fromCell", MAP)?,
        to: number_or_null(body.get("to"), "map.change.to", MAP)?,
        to_cell: cell_or_null(body.get("toCell"), "map.change.toCell", MAP)?,
        state: string_or_null(body.get("state"), "map.change.state", MAP)?,
    })
}

pub fn parse_position_change_event(value: &Value) -> Result<PositionChangeEvent, ReplyError> {
    let body = event_of(value, POS)?;
    Ok(PositionChangeEvent {
        header: header_of(body, POS)?,
        position: parse_position_body(Some(body), "pos.change")?,
    })
}
