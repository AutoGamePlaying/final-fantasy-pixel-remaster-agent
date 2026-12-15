//! `walk.start` / `walk.progress` / `walk.end`: the bridge's own walkpath progress. `walkSeq` is
//! the walkpath's number, while the header's `seq` is the stream's own counter.

use serde::Serialize;
use serde_json::Value;

use crate::replies::Cell;
use crate::replies::common::{
    ReplyError, cell_or_null, number_or_null, record_or_null, serialize_option_js_f64,
    string_or_null,
};

use super::common::{StreamHeader, cells_or_empty, event_of, header_of};

/// The straight segment a walk is in; `n` counts from 1.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WalkSegment {
    #[serde(serialize_with = "serialize_option_js_f64")]
    pub n: Option<f64>,
    #[serde(serialize_with = "serialize_option_js_f64")]
    pub of: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WalkStartEvent {
    #[serde(flatten)]
    pub header: StreamHeader,
    /// The walkpath's number since the bridge started.
    #[serde(serialize_with = "serialize_option_js_f64")]
    pub walk_seq: Option<f64>,
    #[serde(serialize_with = "serialize_option_js_f64")]
    pub map: Option<f64>,
    /// The whole route handed to `walkpath`, in cell order.
    pub path: Vec<Cell>,
    /// Display-only goal cell; null when the command had none.
    pub goal: Option<Cell>,
    /// Display-only label; null when the command had none.
    pub label: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WalkProgressEvent {
    #[serde(flatten)]
    pub header: StreamHeader,
    #[serde(serialize_with = "serialize_option_js_f64")]
    pub walk_seq: Option<f64>,
    /// Current index into the path.
    #[serde(serialize_with = "serialize_option_js_f64")]
    pub index: Option<f64>,
    #[serde(serialize_with = "serialize_option_js_f64")]
    pub steps: Option<f64>,
    pub cell: Option<Cell>,
    /// Current segment; null when the path has no usable segment.
    pub segment: Option<WalkSegment>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WalkEndEvent {
    #[serde(flatten)]
    pub header: StreamHeader,
    #[serde(serialize_with = "serialize_option_js_f64")]
    pub walk_seq: Option<f64>,
    /// `arrived`, `battle`, `dialog`, `blocked`, `timeout` ... .
    pub reason: Option<String>,
    #[serde(serialize_with = "serialize_option_js_f64")]
    pub index: Option<f64>,
    #[serde(serialize_with = "serialize_option_js_f64")]
    pub steps: Option<f64>,
    pub cell: Option<Cell>,
}

const START: &str = "解析 walk.start 事件";
const PROGRESS: &str = "解析 walk.progress 事件";
const END: &str = "解析 walk.end 事件";

pub fn parse_walk_start_event(value: &Value) -> Result<WalkStartEvent, ReplyError> {
    let body = event_of(value, START)?;
    Ok(WalkStartEvent {
        header: header_of(body, START)?,
        walk_seq: number_or_null(body.get("walkSeq"), "walk.start.walkSeq", START)?,
        map: number_or_null(body.get("map"), "walk.start.map", START)?,
        path: cells_or_empty(body.get("path"), "walk.start.path", START)?,
        goal: cell_or_null(body.get("goal"), "walk.start.goal", START)?,
        label: string_or_null(body.get("label"), "walk.start.label", START)?,
    })
}

pub fn parse_walk_progress_event(value: &Value) -> Result<WalkProgressEvent, ReplyError> {
    let body = event_of(value, PROGRESS)?;
    Ok(WalkProgressEvent {
        header: header_of(body, PROGRESS)?,
        walk_seq: number_or_null(body.get("walkSeq"), "walk.progress.walkSeq", PROGRESS)?,
        index: number_or_null(body.get("index"), "walk.progress.index", PROGRESS)?,
        steps: number_or_null(body.get("steps"), "walk.progress.steps", PROGRESS)?,
        cell: cell_or_null(body.get("cell"), "walk.progress.cell", PROGRESS)?,
        segment: segment_or_null(body.get("segment"), "walk.progress.segment", PROGRESS)?,
    })
}

pub fn parse_walk_end_event(value: &Value) -> Result<WalkEndEvent, ReplyError> {
    let body = event_of(value, END)?;
    Ok(WalkEndEvent {
        header: header_of(body, END)?,
        walk_seq: number_or_null(body.get("walkSeq"), "walk.end.walkSeq", END)?,
        reason: string_or_null(body.get("reason"), "walk.end.reason", END)?,
        index: number_or_null(body.get("index"), "walk.end.index", END)?,
        steps: number_or_null(body.get("steps"), "walk.end.steps", END)?,
        cell: cell_or_null(body.get("cell"), "walk.end.cell", END)?,
    })
}

fn segment_or_null(
    value: Option<&Value>,
    path: &str,
    action: &str,
) -> Result<Option<WalkSegment>, ReplyError> {
    let Some(body) = record_or_null(value, path, action)? else {
        return Ok(None);
    };
    Ok(Some(WalkSegment {
        n: number_or_null(body.get("n"), &format!("{path}.n"), action)?,
        of: number_or_null(body.get("of"), &format!("{path}.of"), action)?,
    }))
}
