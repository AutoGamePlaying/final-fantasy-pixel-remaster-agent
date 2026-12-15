//! `sample`: the once-a-second whole game snapshot. Its sections are the same shape as the
//! `sample` query, so the reply parser is reused instead of defining a second snapshot; the stream
//! record adds the header and the dropped-line counter. A section the bridge could not read is
//! null or carries its own `error`.

use serde::Serialize;
use serde_json::{Map, Value};

use crate::replies::common::{ReplyError, number_or_null, serialize_option_js_f64};
use crate::replies::{Sample, parse_sample};

use super::common::{StreamHeader, event_of, header_of};

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SampleEvent {
    #[serde(flatten)]
    pub header: StreamHeader,
    #[serde(flatten)]
    pub sample: Sample,
    /// Lines lost because the bridge's outbox queue was full.
    #[serde(serialize_with = "serialize_option_js_f64")]
    pub dropped: Option<f64>,
}

const ACTION: &str = "解析 sample 事件";

pub fn parse_sample_event(value: &Value) -> Result<SampleEvent, ReplyError> {
    let body = event_of(value, ACTION)?;
    let reply = Value::Object(Map::from_iter([
        ("ok".to_owned(), Value::Bool(true)),
        ("sample".to_owned(), Value::Object(body.clone())),
    ]));
    Ok(SampleEvent {
        header: header_of(body, ACTION)?,
        sample: parse_sample(&reply)?,
        dropped: number_or_null(body.get("dropped"), "sample.dropped", ACTION)?,
    })
}
