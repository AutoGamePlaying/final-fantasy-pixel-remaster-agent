//! A self-contained scripted story screen for tests. All text and ids are invented test data.
//!
//! Corresponds to TypeScript `test/fixtures/skills/story/fake-story-io.ts`.

use std::collections::VecDeque;
use std::sync::{Mutex, MutexGuard, PoisonError};

use async_trait::async_trait;
use ffpr_io::{Cell, Fields, GameIO, GameIoError, Reply};
use serde::Serialize;
use serde_json::{Map, Value, json};
use tokio_util::sync::CancellationToken;

use crate::story::ChoiceKind;

/// Enemy row configured on [`FakeStoryState`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FakeStoryEnemy {
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub boss: Option<bool>,
}

impl FakeStoryEnemy {
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            boss: None,
        }
    }

    pub fn with_boss(name: impl Into<String>, boss: bool) -> Self {
        Self {
            name: name.into(),
            boss: Some(boss),
        }
    }
}

/// Recorded `send` or `query` call captured by [`FakeStoryIO`].
#[derive(Debug, Clone, PartialEq)]
pub struct RecordedStoryCall {
    pub op: String,
    pub fields: Fields,
}

/// Scripted transition run when `send("story")` executes one slice.
pub type StoryAction = Box<dyn FnOnce(&mut FakeStoryState) + Send>;

/// Mutable screen state backing [`FakeStoryIO`].
pub struct FakeStoryState {
    pub state: Option<String>,
    pub map: Option<i64>,
    pub scene_name: Option<String>,
    pub cell: Cell,
    pub dialog_open: bool,
    pub dialog_playing: bool,
    pub dialog_closes: bool,
    pub speaker: Option<String>,
    pub lines: Vec<String>,
    pub choice_open: bool,
    pub choice_kind: ChoiceKind,
    pub options: Vec<String>,
    pub labels: Vec<String>,
    pub cursor: Option<i64>,
    pub choice_closes: bool,
    pub battle_active: bool,
    pub boss: bool,
    pub enemies: Vec<FakeStoryEnemy>,
    pub gameover_open: bool,
    pub text_open: bool,
    pub text_name: Option<String>,
    pub text_text: Option<String>,
    pub unsupported_text_input: bool,
    pub field_help_closes: bool,
    pub story_error: Option<String>,
    pub story_actions: VecDeque<StoryAction>,
    pub calls: Vec<RecordedStoryCall>,
    clock: f64,
}

impl Default for FakeStoryState {
    fn default() -> Self {
        Self {
            state: Some("Player".to_owned()),
            map: Some(3),
            scene_name: Some("Field".to_owned()),
            cell: [2, 4],
            dialog_open: false,
            dialog_playing: false,
            dialog_closes: true,
            speaker: None,
            lines: Vec::new(),
            choice_open: false,
            choice_kind: ChoiceKind::Select,
            options: Vec::new(),
            labels: Vec::new(),
            cursor: Some(0),
            choice_closes: true,
            battle_active: false,
            boss: false,
            enemies: Vec::new(),
            gameover_open: false,
            text_open: false,
            text_name: Some("InputField".to_owned()),
            text_text: Some(String::new()),
            unsupported_text_input: false,
            field_help_closes: true,
            story_error: None,
            story_actions: VecDeque::new(),
            calls: Vec::new(),
            clock: 0.0,
        }
    }
}

impl FakeStoryState {
    pub fn push_story_action(&mut self, action: impl FnOnce(&mut FakeStoryState) + Send + 'static) {
        self.story_actions.push_back(Box::new(action));
    }

    fn press(&mut self, key: &str) {
        if key == "PadStart" && self.state.as_deref() == Some("FieldHelp") && self.field_help_closes
        {
            self.state = Some("Player".to_owned());
        }
        if key == "TextEnter" && self.text_open {
            self.text_open = false;
        }
        if key == "Enter"
            && !self.text_open
            && self.state.as_deref() == Some("Event")
            && self.text_text.is_some()
        {
            self.state = Some("Player".to_owned());
        }
        if self.choice_open
            && key == "Down"
            && let Some(cursor) = self.cursor
        {
            let max_index = self.options.len().saturating_sub(1) as i64;
            self.cursor = Some((cursor + 1).min(max_index));
        }
        if self.choice_open
            && key == "Up"
            && let Some(cursor) = self.cursor
        {
            self.cursor = Some((cursor - 1).max(0));
        }
        if self.choice_open && key == "Enter" && self.choice_closes {
            self.choice_open = false;
            self.dialog_open = false;
            self.state = Some("Player".to_owned());
        }
    }

    fn story(&mut self, fields: &Fields) -> Reply {
        let timeout = fields
            .get("timeout")
            .and_then(Value::as_f64)
            .unwrap_or(5_000.0);
        self.clock += timeout;
        if let Some(error) = &self.story_error {
            return reply_map([
                ("ok", json!(false)),
                ("error", json!(error)),
                ("pages", json!(0)),
            ]);
        }
        let mut pages: i64 = 0;
        if self.dialog_open {
            pages = 1;
            if let Some(action) = self.story_actions.pop_front() {
                action(self);
            } else if self.dialog_closes {
                self.dialog_open = false;
                self.state = Some("Player".to_owned());
            }
        } else if let Some(action) = self.story_actions.pop_front() {
            action(self);
        }
        if self.choice_open {
            return reply_map([
                ("ok", json!(true)),
                ("stop", json!("choice")),
                ("kind", json!(self.choice_kind)),
                ("options", json!(self.options)),
                ("pages", json!(pages)),
            ]);
        }
        if self.battle_active {
            return reply_map([
                ("ok", json!(true)),
                ("stop", json!("battle")),
                ("pages", json!(pages)),
            ]);
        }
        if self.state.as_deref() == Some("Player") && !self.dialog_open {
            return reply_map([
                ("ok", json!(true)),
                ("stop", json!("free")),
                ("pages", json!(pages)),
                ("map", json!(self.map)),
                ("cell", json!(self.cell)),
            ]);
        }
        if let Some(state_name) = self.state.as_deref()
            && matches!(state_name, "Shop" | "Menu" | "ChangeName")
        {
            return reply_map([
                ("ok", json!(true)),
                ("stop", json!(format!("state:{state_name}"))),
                ("pages", json!(pages)),
            ]);
        }
        if self.text_open {
            return reply_map([
                ("ok", json!(true)),
                ("stop", json!("textinput")),
                ("pages", json!(pages)),
            ]);
        }
        reply_map([
            ("ok", json!(false)),
            ("error", json!("timeout")),
            ("pages", json!(pages)),
        ])
    }

    fn sample(&self) -> Value {
        let choice = json!({
            "open": self.choice_open,
            "options": self.options,
            "labels": self.labels,
            "cursor": self.cursor,
        });
        let (select, multiple) = match self.choice_kind {
            ChoiceKind::Select => (choice, Value::Null),
            ChoiceKind::Multiple => (Value::Null, choice),
        };
        json!({
            "scene": { "name": self.scene_name, "state": self.state },
            "user": { "mapId": self.map },
            "field": { "cell": self.cell },
            "dialog": {
                "open": self.dialog_open,
                "playing": self.dialog_playing,
                "speaker": self.speaker,
                "lines": self.lines,
            },
            "choice": {
                "select": select,
                "multiple": multiple,
            },
            "battle": {
                "active": self.battle_active,
                "boss": self.boss,
                "notEscape": self.boss,
                "enemies": self.enemies,
            },
            "gameover": {
                "open": self.gameover_open,
                "prompt": if self.gameover_open { Some("continue") } else { None },
                "cursor": if self.gameover_open { Some(0) } else { None },
            },
        })
    }
}

/// Scripted [`GameIO`] double mirroring TypeScript `FakeStoryIO`.
pub struct FakeStoryIO {
    inner: Mutex<FakeStoryState>,
}

impl Default for FakeStoryIO {
    fn default() -> Self {
        Self::new()
    }
}

impl FakeStoryIO {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(FakeStoryState::default()),
        }
    }

    pub fn state(&self) -> MutexGuard<'_, FakeStoryState> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn edit(&self, update: impl FnOnce(&mut FakeStoryState)) {
        let mut guard = self.state();
        update(&mut guard);
    }

    pub fn push_story_action(&self, action: impl FnOnce(&mut FakeStoryState) + Send + 'static) {
        self.state().push_story_action(action);
    }

    pub fn calls(&self) -> Vec<RecordedStoryCall> {
        self.state().calls.clone()
    }

    pub fn keys(&self) -> Vec<Vec<String>> {
        self.state()
            .calls
            .iter()
            .filter(|call| call.op == "keys")
            .map(|call| key_list(&call.fields))
            .collect()
    }

    pub fn story_calls(&self) -> usize {
        self.state()
            .calls
            .iter()
            .filter(|call| call.op == "story")
            .count()
    }
}

fn key_list(fields: &Fields) -> Vec<String> {
    fields
        .get("keys")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|item| item.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

fn reply_map<const N: usize>(entries: [(&str, Value); N]) -> Reply {
    let mut map = Map::with_capacity(N);
    for (key, value) in entries {
        map.insert(key.to_owned(), value);
    }
    map
}

#[async_trait]
impl GameIO for FakeStoryIO {
    async fn send(
        &self,
        op: &str,
        fields: Option<Fields>,
        _wait_ms: Option<u64>,
        cancellation: &CancellationToken,
    ) -> Result<Reply, GameIoError> {
        if cancellation.is_cancelled() {
            return Err(GameIoError::new("已取消"));
        }
        let fields = fields.unwrap_or_default();
        let mut guard = self.state();
        guard.calls.push(RecordedStoryCall {
            op: op.to_owned(),
            fields: fields.clone(),
        });
        match op {
            "pos" => Ok(reply_map([(
                "pos",
                json!({
                    "state": guard.state,
                    "map": guard.map,
                    "cell": guard.cell,
                    "battle": guard.battle_active,
                }),
            )])),
            "keys" => {
                for key in key_list(&fields) {
                    guard.press(&key);
                }
                Ok(reply_map([("ok", json!(true))]))
            }
            "story" => Ok(guard.story(&fields)),
            _ => Err(GameIoError::new(format!("假剧情没有 op「{op}」"))),
        }
    }

    async fn query(
        &self,
        query: &str,
        _fields: Option<Fields>,
        cancellation: &CancellationToken,
    ) -> Result<Reply, GameIoError> {
        if cancellation.is_cancelled() {
            return Err(GameIoError::new("已取消"));
        }
        let mut guard = self.state();
        guard.calls.push(RecordedStoryCall {
            op: format!("query:{query}"),
            fields: Fields::new(),
        });
        match query {
            "sample" => Ok(reply_map([("sample", guard.sample())])),
            "textinput" => {
                if guard.unsupported_text_input {
                    return Err(GameIoError::new("unknown_op:textinput"));
                }
                Ok(reply_map([(
                    "textinput",
                    json!({
                        "open": guard.text_open,
                        "fields": [{
                            "name": guard.text_name,
                            "text": guard.text_text,
                            "focused": guard.text_open,
                        }],
                    }),
                )]))
            }
            _ => Err(GameIoError::new(format!("假剧情没有 query「{query}」"))),
        }
    }

    async fn run_ps(
        &self,
        _script: &str,
        _cancellation: &CancellationToken,
    ) -> Result<String, GameIoError> {
        Err(GameIoError::new("离线不可用"))
    }

    async fn sleep(&self, ms: u64, cancellation: &CancellationToken) -> Result<(), GameIoError> {
        if cancellation.is_cancelled() {
            return Err(GameIoError::new("已取消"));
        }
        self.state().clock += ms as f64;
        Ok(())
    }

    fn now(&self) -> f64 {
        self.state().clock
    }
}
