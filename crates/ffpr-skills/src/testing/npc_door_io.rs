//! Self-authored fake IO with directional turning, counter relay talk, dialog/choice state and
//! treasure flags, for testing NPC-scripted door opening without touching real game data.
//!
//! Corresponds to TypeScript `NpcDoorFakeIO` in `test/skills/move/npc-doors.test.ts`.

use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};

use async_trait::async_trait;
use ffpr_data::Cell;
use ffpr_io::{Fields, GameIO, GameIoError, Reply};
use serde_json::{Map, Value, json};
use tokio_util::sync::CancellationToken;

use super::walk_io::{FakeWalkCall, FakeWalkIO, FakeWalkReply, FakeWalkState, WalkCall};

type ConfirmHandler = Box<dyn FnMut(Cell, &str, &mut FakeWalkState) + Send>;
type ChoiceHandler = Box<dyn FnMut(usize, &mut FakeWalkState) + Send>;

/// Fake IO extending [`FakeWalkIO`] with direction, choice selection and story paging.
pub struct NpcDoorFakeIO {
    base: FakeWalkIO,
    dir: Mutex<String>,
    chest_opened: AtomicBool,
    treasure_flag_id: AtomicI64,
    story_pages_after_choice: AtomicI64,
    remaining_post_choice_pages: AtomicI64,
    on_confirm_at: Mutex<Option<ConfirmHandler>>,
    on_choice_confirm: Mutex<Option<ChoiceHandler>>,
}

impl Default for NpcDoorFakeIO {
    fn default() -> Self {
        Self::new()
    }
}

impl NpcDoorFakeIO {
    pub fn new() -> Self {
        Self {
            base: FakeWalkIO::new(),
            dir: Mutex::new("Down".to_owned()),
            chest_opened: AtomicBool::new(false),
            treasure_flag_id: AtomicI64::new(50),
            story_pages_after_choice: AtomicI64::new(1),
            remaining_post_choice_pages: AtomicI64::new(0),
            on_confirm_at: Mutex::new(None),
            on_choice_confirm: Mutex::new(None),
        }
    }

    pub fn state(&self) -> MutexGuard<'_, FakeWalkState> {
        self.base.state()
    }

    pub fn edit(&self, update: impl FnOnce(&mut FakeWalkState)) {
        self.base.edit(update);
    }

    pub fn set_on_walk(
        &self,
        handler: impl FnMut(&[Cell], &mut FakeWalkState) -> Option<FakeWalkReply> + Send + 'static,
    ) {
        self.base.set_on_walk(handler);
    }

    pub fn set_on_pos(&self, handler: impl FnMut(&mut FakeWalkState) + Send + 'static) {
        self.base.set_on_pos(handler);
    }

    pub fn set_on_keys(&self, handler: impl FnMut(&[String], &mut FakeWalkState) + Send + 'static) {
        self.base.set_on_keys(handler);
    }

    pub fn set_on_confirm_at(
        &self,
        handler: impl FnMut(Cell, &str, &mut FakeWalkState) + Send + 'static,
    ) {
        *self
            .on_confirm_at
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(Box::new(handler));
    }

    pub fn set_on_choice_confirm(
        &self,
        handler: impl FnMut(usize, &mut FakeWalkState) + Send + 'static,
    ) {
        *self
            .on_choice_confirm
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = Some(Box::new(handler));
    }

    pub fn set_story_pages_after_choice(&self, pages: i64) {
        self.story_pages_after_choice.store(pages, Ordering::SeqCst);
    }

    pub fn set_treasure_flag_id(&self, id: i64) {
        self.treasure_flag_id.store(id, Ordering::SeqCst);
    }

    pub fn set_chest_opened(&self, opened: bool) {
        self.chest_opened.store(opened, Ordering::SeqCst);
    }

    pub fn advance(&self, ms: f64) {
        self.base.advance(ms);
    }

    pub fn calls(&self) -> Vec<FakeWalkCall> {
        self.base.calls()
    }

    pub fn walk_calls(&self) -> Vec<WalkCall> {
        self.base.walk_calls()
    }

    pub fn keys(&self) -> Vec<Vec<String>> {
        self.base.keys()
    }
}

fn parse_keys(fields: &Fields) -> Vec<String> {
    fields
        .get("keys")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|key| key.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default()
}

fn reply_map(entries: [(&str, Value); 3]) -> Reply {
    let mut map = Map::with_capacity(3);
    for (key, value) in entries {
        map.insert(key.to_owned(), value);
    }
    map
}

fn story_reply(pages: i64, stop: &str) -> Reply {
    reply_map([
        ("ok", json!(true)),
        ("pages", json!(pages)),
        ("stop", json!(stop)),
    ])
}

#[async_trait]
impl GameIO for NpcDoorFakeIO {
    async fn send(
        &self,
        op: &str,
        fields: Option<Fields>,
        wait_ms: Option<u64>,
        cancellation: &CancellationToken,
    ) -> Result<Reply, GameIoError> {
        if cancellation.is_cancelled() {
            return Err(GameIoError::new("操作已取消"));
        }
        match op {
            "pos" => {
                let mut reply = self.base.send(op, fields, wait_ms, cancellation).await?;
                let dir = self
                    .dir
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .clone();
                if let Some(Value::Object(pos)) = reply.get_mut("pos") {
                    pos.insert("dir".to_owned(), json!(dir));
                }
                Ok(reply)
            }
            "keys" => {
                let fields = fields.unwrap_or_default();
                let keys = parse_keys(&fields);
                {
                    let mut state = self.base.state();
                    for key in &keys {
                        let name = key.split(':').next().unwrap_or(key).to_owned();
                        if state.choice_open {
                            match name.as_str() {
                                "Down" => {
                                    let current = state.choice_cursor.unwrap_or(0);
                                    let max = (state.choice_options.len() as i64 - 1).max(0);
                                    state.choice_cursor = Some((current + 1).min(max));
                                }
                                "Up" => {
                                    let current = state.choice_cursor.unwrap_or(0);
                                    state.choice_cursor = Some((current - 1).max(0));
                                }
                                "Enter" => {
                                    let picked = state.choice_cursor.unwrap_or(0).max(0) as usize;
                                    state.choice_open = false;
                                    self.remaining_post_choice_pages.store(
                                        self.story_pages_after_choice.load(Ordering::SeqCst),
                                        Ordering::SeqCst,
                                    );
                                    if let Some(callback) = self
                                        .on_choice_confirm
                                        .lock()
                                        .unwrap_or_else(PoisonError::into_inner)
                                        .as_mut()
                                    {
                                        callback(picked, &mut state);
                                    }
                                }
                                _ => {}
                            }
                            continue;
                        }
                        if matches!(name.as_str(), "Up" | "Down" | "Left" | "Right") {
                            *self.dir.lock().unwrap_or_else(PoisonError::into_inner) = name.clone();
                        } else if name == "Enter" {
                            let cell = state.cell;
                            let dir = self
                                .dir
                                .lock()
                                .unwrap_or_else(PoisonError::into_inner)
                                .clone();
                            if let Some(callback) = self
                                .on_confirm_at
                                .lock()
                                .unwrap_or_else(PoisonError::into_inner)
                                .as_mut()
                            {
                                callback(cell, &dir, &mut state);
                            }
                        }
                    }
                }
                self.base
                    .send(op, Some(fields), wait_ms, cancellation)
                    .await
            }
            "story" => {
                let mut state = self.base.state();
                if state.choice_open {
                    return Ok(story_reply(0, "choice"));
                }
                let remaining = self.remaining_post_choice_pages.load(Ordering::SeqCst);
                if remaining > 0 {
                    self.remaining_post_choice_pages
                        .store(remaining - 1, Ordering::SeqCst);
                    state.dialog = false;
                    state.state = Some("Player".to_owned());
                    return Ok(story_reply(1, "free"));
                }
                if state.dialog {
                    state.dialog = false;
                    state.state = Some("Player".to_owned());
                    return Ok(story_reply(1, "free"));
                }
                Ok(story_reply(0, "free"))
            }
            _ => self.base.send(op, fields, wait_ms, cancellation).await,
        }
    }

    async fn query(
        &self,
        query: &str,
        fields: Option<Fields>,
        cancellation: &CancellationToken,
    ) -> Result<Reply, GameIoError> {
        if cancellation.is_cancelled() {
            return Err(GameIoError::new("操作已取消"));
        }
        if query == "treasureflags" {
            let flag_id = self.treasure_flag_id.load(Ordering::SeqCst).to_string();
            let opened = self.chest_opened.load(Ordering::SeqCst);
            let mut flags = Map::new();
            flags.insert(flag_id, json!(opened));
            let mut body = Map::new();
            body.insert("ready".to_owned(), json!(true));
            body.insert("flags".to_owned(), Value::Object(flags));
            let mut reply = Map::new();
            reply.insert("treasureflags".to_owned(), Value::Object(body));
            return Ok(reply);
        }
        self.base.query(query, fields, cancellation).await
    }

    async fn run_ps(
        &self,
        script: &str,
        cancellation: &CancellationToken,
    ) -> Result<String, GameIoError> {
        self.base.run_ps(script, cancellation).await
    }

    async fn sleep(&self, ms: u64, cancellation: &CancellationToken) -> Result<(), GameIoError> {
        self.base.sleep(ms, cancellation).await
    }

    fn now(&self) -> f64 {
        self.base.now()
    }
}
