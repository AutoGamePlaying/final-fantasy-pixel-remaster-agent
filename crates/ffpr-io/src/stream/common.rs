//! Shared narrowing for the bridge's pushed stream records. Every record is external data: a
//! missing field becomes null or empty, while a field of the wrong type returns a Chinese error
//! naming the event and the field. The stream records share the `seq` / `t` / `frame` / `type`
//! header with the probe file.
//!
//! Corresponds to TypeScript `src/io/stream/common.ts` (`docs/migration-plan.md` §3 L2 and §4).

use serde::Serialize;
use serde_json::Value;

use crate::replies::common::{
    Cell, JsonMap, ReplyError, cell_of, is_reply, list_or_empty, number_or_null,
    serialize_option_js_f64, string_or_null,
};

/// The fields every pushed record carries. `seq` is the stream's own counter.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StreamHeader {
    #[serde(serialize_with = "serialize_option_js_f64")]
    pub seq: Option<f64>,
    /// UTC time as the bridge wrote it; null when the record has none.
    pub t: Option<String>,
    #[serde(serialize_with = "serialize_option_js_f64")]
    pub frame: Option<f64>,
    /// The bridge's own failure text for this record, if filling it threw.
    pub error: Option<String>,
}

/// Narrows one pushed event to its JSON object.
pub fn event_of<'a>(value: &'a Value, action: &str) -> Result<&'a JsonMap, ReplyError> {
    if !is_reply(value) {
        return Err(ReplyError::new(format!("{action}失败:推流事件不是对象")));
    }
    value
        .as_object()
        .ok_or_else(|| ReplyError::new(format!("{action}失败:推流事件不是对象")))
}

/// Narrows the common header; a missing member is null.
pub fn header_of(body: &JsonMap, action: &str) -> Result<StreamHeader, ReplyError> {
    Ok(StreamHeader {
        seq: number_or_null(body.get("seq"), "seq", action)?,
        t: string_or_null(body.get("t"), "t", action)?,
        frame: number_or_null(body.get("frame"), "frame", action)?,
        error: string_or_null(body.get("error"), "error", action)?,
    })
}

/// A walk path / list of cells in draw order; missing is empty, a wrong element returns an error.
pub fn cells_or_empty(
    value: Option<&Value>,
    path: &str,
    action: &str,
) -> Result<Vec<Cell>, ReplyError> {
    let items = list_or_empty(value, path, action)?;
    let mut cells = Vec::with_capacity(items.len());
    for (index, item) in items.iter().enumerate() {
        cells.push(cell_of(item, &format!("{path}[{index}]"), action)?);
    }
    Ok(cells)
}

/// A nullable cell list: null when the bridge did not send it.
pub fn cells_or_null(
    value: Option<&Value>,
    path: &str,
    action: &str,
) -> Result<Option<Vec<Cell>>, ReplyError> {
    match value {
        None | Some(Value::Null) => Ok(None),
        other => cells_or_empty(other, path, action).map(Some),
    }
}
