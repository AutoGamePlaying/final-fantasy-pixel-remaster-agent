//! Story scene reading, paging, interrupt screens, and plan-directed choice execution.
//!
//! Corresponds to TypeScript directory `src/skills/story/` (`docs/rust-plan.md` §2).

use ffpr_io::{
    GameIO, GameIoError, KeysReply, Position, ReplyError, Sample, StoryResult, TextInput,
    parse_keys, parse_pos, parse_sample, parse_story, parse_text_input,
};
use serde_json::{Map, Value, json};
use thiserror::Error;
use tokio_util::sync::CancellationToken;

pub mod advance;
pub mod choice;
pub mod scene;
pub mod screens;

pub use advance::{AdvanceStoryOptions, StoryOutcome, advance_story};
pub use choice::{ChoiceOption, ChoiceResult, choose_option, read_choice};
pub use scene::{
    BattleScene, ChoiceKind, ChoiceScene, DialogContent, DialogScene, FreeScene, GameoverScene,
    LoadingScene, MenuScene, NamingScene, ShopScene, StoryChoice, StoryScene, TitleScene,
    choice_from_sample, dialog_content, read_scene,
};
pub use screens::{
    FIELD_HELP_STUCK, FieldHelpResult, confirm_default_name, dismiss_field_help,
    name_focused_field, read_optional_text_input,
};

/// Errors returned by story reading, paging, interrupt screen handling, and choice selection.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum StoryError {
    #[error(transparent)]
    Io(#[from] GameIoError),
    #[error(transparent)]
    Reply(#[from] ReplyError),
    #[error("{0}")]
    Failed(String),
}

impl StoryError {
    pub fn new(message: impl Into<String>) -> Self {
        Self::Failed(message.into())
    }
}

pub(super) async fn read_pos(
    io: &dyn GameIO,
    cancel: &CancellationToken,
) -> Result<Position, StoryError> {
    let reply = io.send("pos", None, None, cancel).await?;
    Ok(parse_pos(&Value::Object(reply))?)
}

pub(super) async fn read_sample(
    io: &dyn GameIO,
    cancel: &CancellationToken,
) -> Result<Sample, StoryError> {
    let reply = io.query("sample", None, cancel).await?;
    Ok(parse_sample(&Value::Object(reply))?)
}

pub(super) async fn read_text_input(
    io: &dyn GameIO,
    cancel: &CancellationToken,
) -> Result<TextInput, StoryError> {
    let reply = io.query("textinput", None, cancel).await?;
    Ok(parse_text_input(&Value::Object(reply))?)
}

pub(super) async fn send_keys(
    io: &dyn GameIO,
    keys: &[&str],
    gap: u64,
    via: &str,
    cancel: &CancellationToken,
) -> Result<KeysReply, StoryError> {
    let mut fields = Map::with_capacity(3);
    fields.insert("keys".to_owned(), json!(keys));
    fields.insert("gap".to_owned(), json!(gap));
    fields.insert("via".to_owned(), json!(via));
    let reply = io.send("keys", Some(fields), None, cancel).await?;
    Ok(parse_keys(&Value::Object(reply))?)
}

pub(super) async fn send_story(
    io: &dyn GameIO,
    page_ms: u64,
    timeout: f64,
    cancel: &CancellationToken,
) -> Result<StoryResult, StoryError> {
    let mut fields = Map::with_capacity(2);
    fields.insert("pageMs".to_owned(), json!(page_ms));
    fields.insert("timeout".to_owned(), js_number_value(timeout));
    let reply = io.send("story", Some(fields), None, cancel).await?;
    Ok(parse_story(&Value::Object(reply))?)
}

fn js_number_value(value: f64) -> Value {
    if value.is_finite() && value.fract() == 0.0 && value >= 0.0 && value <= u64::MAX as f64 {
        json!(value as u64)
    } else {
        json!(value)
    }
}
