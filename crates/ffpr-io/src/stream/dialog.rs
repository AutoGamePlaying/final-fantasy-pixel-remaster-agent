//! Dialog and choice pushes. They arrive while the main state is `Message` / `Event`, so the
//! state is carried along for the key log. Speaker names leave this layer cleaned of icon markers.

use serde::Serialize;
use serde_json::Value;

use crate::replies::ReplyError;
use crate::replies::common::{
    boolean_or_false, name_or_null, number_or_null, serialize_option_js_f64, string_or_null,
    strings_or_empty,
};

use super::common::{StreamHeader, event_of, header_of};

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DialogPlayEvent {
    #[serde(flatten)]
    pub header: StreamHeader,
    /// Main-game state when the window opened (`Message`, `Event` ...).
    pub state: Option<String>,
    /// True for the field window, false for a battle/menu window.
    pub field: bool,
    /// True when the game is advancing pages by itself.
    pub auto: bool,
    /// Speaker name, icon markers removed; null when the box has none.
    pub speaker: Option<String>,
    /// The lines currently shown, one per drawn line.
    pub lines: Vec<String>,
    /// Message IDs matched to these lines by the bridge's lookups.
    pub ids: Vec<String>,
    /// IDs looked up since the previous dialog, for offline analysis.
    pub lookups: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DialogCloseEvent {
    #[serde(flatten)]
    pub header: StreamHeader,
    pub state: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChoiceOpenEvent {
    #[serde(flatten)]
    pub header: StreamHeader,
    /// `select` for the two-option window, `multiple` for the multi-option one.
    pub kind: Option<String>,
    pub state: Option<String>,
    /// Highlighted option for `select`; null for `multiple` or when unreadable.
    #[serde(serialize_with = "serialize_option_js_f64")]
    pub default: Option<f64>,
    /// Option texts from the message list; empty for a system yes/no prompt.
    pub options: Vec<String>,
    /// Labels drawn on screen, used when the message list is empty.
    pub labels: Vec<String>,
}

const PLAY: &str = "解析 dialog.play 事件";
const CLOSE: &str = "解析 dialog.close 事件";
const CHOICE: &str = "解析 choice.open 事件";

pub fn parse_dialog_play_event(value: &Value) -> Result<DialogPlayEvent, ReplyError> {
    let body = event_of(value, PLAY)?;
    Ok(DialogPlayEvent {
        header: header_of(body, PLAY)?,
        state: string_or_null(body.get("state"), "dialog.play.state", PLAY)?,
        field: boolean_or_false(body.get("field"), "dialog.play.field", PLAY)?,
        auto: boolean_or_false(body.get("auto"), "dialog.play.auto", PLAY)?,
        speaker: name_or_null(body.get("speaker"), "dialog.play.speaker", PLAY)?,
        lines: strings_or_empty(body.get("lines"), "dialog.play.lines", PLAY)?,
        ids: strings_or_empty(body.get("ids"), "dialog.play.ids", PLAY)?,
        lookups: strings_or_empty(body.get("lookups"), "dialog.play.lookups", PLAY)?,
    })
}

pub fn parse_dialog_close_event(value: &Value) -> Result<DialogCloseEvent, ReplyError> {
    let body = event_of(value, CLOSE)?;
    Ok(DialogCloseEvent {
        header: header_of(body, CLOSE)?,
        state: string_or_null(body.get("state"), "dialog.close.state", CLOSE)?,
    })
}

pub fn parse_choice_open_event(value: &Value) -> Result<ChoiceOpenEvent, ReplyError> {
    let body = event_of(value, CHOICE)?;
    Ok(ChoiceOpenEvent {
        header: header_of(body, CHOICE)?,
        kind: string_or_null(body.get("kind"), "choice.open.kind", CHOICE)?,
        state: string_or_null(body.get("state"), "choice.open.state", CHOICE)?,
        default: number_or_null(body.get("default"), "choice.open.default", CHOICE)?,
        options: strings_or_empty(body.get("options"), "choice.open.options", CHOICE)?,
        labels: strings_or_empty(body.get("labels"), "choice.open.labels", CHOICE)?,
    })
}
