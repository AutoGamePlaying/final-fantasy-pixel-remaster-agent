//! A stateful, self-authored [`GameIO`] for walking execution tests. It answers `pos`, `cells`,
//! `collision`, `entities`, `walkpath`, `wait`, `keys`, and `story`, and builds the `sample`
//! payload story needs. Every reply is invented test data; no game text or map is copied.
//!
//! Corresponds to TypeScript `test/fixtures/skills/move/fake-walk-io.ts`.

use std::sync::{Mutex, MutexGuard, PoisonError};

use async_trait::async_trait;
use ffpr_data::Cell;
use ffpr_io::{Fields, GameIO, GameIoError, Reply};
use serde_json::{Map, Value, json};
use tokio_util::sync::CancellationToken;

use crate::story::ChoiceKind;

/// Override fields returned from a scripted `walkpath` callback.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FakeWalkReply {
    pub ok: Option<bool>,
    /// `None` uses default `"arrived"`, `Some(None)` emits JSON `null`, `Some(Some(s))` emits `s`.
    pub reason: Option<Option<String>>,
    pub error: Option<String>,
    pub index: Option<i64>,
    pub next: Option<Cell>,
}

/// Callback invoked on `send("walkpath", ...)`.
pub type WalkHandler = Box<dyn FnMut(&[Cell], &mut FakeWalkState) -> Option<FakeWalkReply> + Send>;

/// Callback invoked on `send("keys", ...)`.
pub type KeysHandler = Box<dyn FnMut(&[String], &mut FakeWalkState) + Send>;

/// Callback invoked on `send("pos", ...)` before building the reply.
pub type PosHandler = Box<dyn FnMut(&mut FakeWalkState) + Send>;

/// One collision layer stored on [`FakeWalkState`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FakeCollisionLayer {
    pub name: String,
    pub rows: Vec<String>,
}

impl FakeCollisionLayer {
    pub fn new(name: impl Into<String>, rows: &[&str]) -> Self {
        Self {
            name: name.into(),
            rows: rows.iter().map(|&row| row.to_owned()).collect(),
        }
    }
}

/// One world-map terrain window stored on [`FakeWalkState`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FakeWorldWindow {
    pub origin: Cell,
    pub attr: Vec<Vec<Option<i64>>>,
}

/// Recorded `send` or `query` call on [`FakeWalkIO`].
#[derive(Debug, Clone, PartialEq)]
pub struct FakeWalkCall {
    pub op: String,
    pub fields: Fields,
}

/// Parsed `walkpath` call returned by [`FakeWalkIO::walk_calls`].
#[derive(Debug, Clone, PartialEq)]
pub struct WalkCall {
    pub path: Vec<Cell>,
    pub fields: Fields,
}

/// Mutable simulated game state backing [`FakeWalkIO`].
pub struct FakeWalkState {
    pub map_id: i64,
    pub cell: Cell,
    pub state: Option<String>,
    pub moving: bool,
    pub dialog: bool,
    pub battle: bool,
    pub search_layer: i64,
    pub layers: Vec<FakeCollisionLayer>,
    pub entities: Vec<Value>,
    pub world: Option<FakeWorldWindow>,
    pub dialog_lines: Vec<String>,
    pub dialog_speaker: Option<String>,
    pub choice_open: bool,
    pub choice_kind: ChoiceKind,
    pub choice_options: Vec<String>,
    pub choice_cursor: Option<i64>,
    pub calls: Vec<FakeWalkCall>,
    clock: f64,
}

impl Default for FakeWalkState {
    fn default() -> Self {
        Self {
            map_id: 100,
            cell: [0, 0],
            state: Some("Player".to_owned()),
            moving: false,
            dialog: false,
            battle: false,
            search_layer: 1,
            layers: vec![FakeCollisionLayer::new(
                "GroundCollision",
                &["00000", "00000", "00000"],
            )],
            entities: Vec::new(),
            world: None,
            dialog_lines: Vec::new(),
            dialog_speaker: None,
            choice_open: false,
            choice_kind: ChoiceKind::Select,
            choice_options: Vec::new(),
            choice_cursor: Some(0),
            calls: Vec::new(),
            clock: 0.0,
        }
    }
}

impl FakeWalkState {
    pub fn now(&self) -> f64 {
        self.clock
    }

    pub fn advance(&mut self, ms: f64) {
        self.clock += ms;
    }

    fn position(&self) -> Value {
        json!({
            "map": self.map_id,
            "cell": self.cell,
            "state": self.state,
            "moving": self.moving,
            "dialog": self.dialog,
            "battle": self.battle,
            "dir": "Down",
            "area": 1,
            "areaType": 1,
            "areaText": "测试地区",
            "saves": 1,
            "timer": null,
        })
    }

    fn cells(&self) -> Value {
        if let Some(world) = &self.world {
            return json!({
                "center": self.cell,
                "at": self.cell,
                "origin": world.origin,
                "attr": world.attr,
            });
        }
        let default_rows = vec!["000".to_owned()];
        let rows = self
            .layers
            .first()
            .map_or(&default_rows, |layer| &layer.rows);
        let attr: Vec<Vec<i64>> = rows
            .iter()
            .map(|row| vec![0; row.chars().count()])
            .collect();
        json!({
            "center": self.cell,
            "at": self.cell,
            "origin": [0, 0],
            "attr": attr,
        })
    }

    fn sample(&self) -> Value {
        let choice = json!({
            "open": self.choice_open,
            "options": self.choice_options,
            "labels": self.choice_options,
            "cursor": self.choice_cursor,
        });
        let (select, multiple) = match self.choice_kind {
            ChoiceKind::Select => (choice, Value::Null),
            ChoiceKind::Multiple => (Value::Null, choice),
        };
        json!({
            "scene": { "name": "Field", "state": self.state },
            "user": { "mapId": self.map_id, "areaText": "测试地区", "locationText": "" },
            "field": { "cell": self.cell, "moveState": null },
            "dialog": {
                "open": self.dialog,
                "playing": false,
                "speaker": self.dialog_speaker,
                "lines": self.dialog_lines,
            },
            "choice": {
                "select": select,
                "multiple": multiple,
            },
            "battle": {
                "active": self.battle,
                "atb": null,
                "enemies": [],
                "players": [],
                "notEscape": false,
                "boss": false,
            },
            "gameover": { "open": false, "prompt": null, "cursor": null },
            "party": [],
            "timer": null,
        })
    }
}

/// Stateful walking test double mirroring TypeScript `FakeWalkIO`.
pub struct FakeWalkIO {
    inner: Mutex<FakeWalkState>,
    on_walk: Mutex<Option<WalkHandler>>,
    on_keys: Mutex<Option<KeysHandler>>,
    on_pos: Mutex<Option<PosHandler>>,
}

impl Default for FakeWalkIO {
    fn default() -> Self {
        Self::new()
    }
}

impl FakeWalkIO {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(FakeWalkState::default()),
            on_walk: Mutex::new(None),
            on_keys: Mutex::new(None),
            on_pos: Mutex::new(None),
        }
    }

    pub fn state(&self) -> MutexGuard<'_, FakeWalkState> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn edit(&self, update: impl FnOnce(&mut FakeWalkState)) {
        let mut guard = self.state();
        update(&mut guard);
    }

    pub fn set_on_walk(
        &self,
        handler: impl FnMut(&[Cell], &mut FakeWalkState) -> Option<FakeWalkReply> + Send + 'static,
    ) {
        *self.on_walk.lock().unwrap_or_else(PoisonError::into_inner) = Some(Box::new(handler));
    }

    pub fn clear_on_walk(&self) {
        *self.on_walk.lock().unwrap_or_else(PoisonError::into_inner) = None;
    }

    pub fn set_on_keys(&self, handler: impl FnMut(&[String], &mut FakeWalkState) + Send + 'static) {
        *self.on_keys.lock().unwrap_or_else(PoisonError::into_inner) = Some(Box::new(handler));
    }

    pub fn set_on_pos(&self, handler: impl FnMut(&mut FakeWalkState) + Send + 'static) {
        *self.on_pos.lock().unwrap_or_else(PoisonError::into_inner) = Some(Box::new(handler));
    }

    pub fn advance(&self, ms: f64) {
        self.state().advance(ms);
    }

    pub fn calls(&self) -> Vec<FakeWalkCall> {
        self.state().calls.clone()
    }

    pub fn walk_calls(&self) -> Vec<WalkCall> {
        self.state()
            .calls
            .iter()
            .filter(|call| call.op == "walkpath")
            .map(|call| WalkCall {
                path: parse_path(&call.fields),
                fields: call.fields.clone(),
            })
            .collect()
    }

    pub fn keys(&self) -> Vec<Vec<String>> {
        self.state()
            .calls
            .iter()
            .filter(|call| call.op == "keys")
            .map(|call| parse_keys(&call.fields))
            .collect()
    }
}

fn parse_path(fields: &Fields) -> Vec<Cell> {
    fields
        .get("path")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|cell| {
                    let pair = cell.as_array()?;
                    let x = pair.first()?.as_i64()?;
                    let y = pair.get(1)?.as_i64()?;
                    Some([x, y])
                })
                .collect()
        })
        .unwrap_or_default()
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

fn reply_map<const N: usize>(entries: [(&str, Value); N]) -> Reply {
    let mut map = Map::with_capacity(N);
    for (key, value) in entries {
        map.insert(key.to_owned(), value);
    }
    map
}

#[async_trait]
impl GameIO for FakeWalkIO {
    async fn send(
        &self,
        op: &str,
        fields: Option<Fields>,
        _wait_ms: Option<u64>,
        cancellation: &CancellationToken,
    ) -> Result<Reply, GameIoError> {
        if cancellation.is_cancelled() {
            return Err(GameIoError::new("操作已取消"));
        }
        let fields = fields.unwrap_or_default();
        match op {
            "pos" => {
                let mut handler = self.on_pos.lock().unwrap_or_else(PoisonError::into_inner);
                let mut state = self.state();
                state.calls.push(FakeWalkCall {
                    op: op.to_owned(),
                    fields,
                });
                if let Some(callback) = handler.as_mut() {
                    callback(&mut state);
                }
                Ok(reply_map([("ok", json!(true)), ("pos", state.position())]))
            }
            "cells" => {
                let mut state = self.state();
                state.calls.push(FakeWalkCall {
                    op: op.to_owned(),
                    fields,
                });
                Ok(reply_map([("ok", json!(true)), ("cells", state.cells())]))
            }
            "collision" => {
                let mut state = self.state();
                state.calls.push(FakeWalkCall {
                    op: op.to_owned(),
                    fields,
                });
                let layers: Vec<Value> = state
                    .layers
                    .iter()
                    .map(|layer| json!({ "name": layer.name, "rows": layer.rows }))
                    .collect();
                Ok(reply_map([
                    ("ok", json!(true)),
                    (
                        "collision",
                        json!({
                            "name": "TestCollision",
                            "searchLayer": state.search_layer,
                            "playerCell": state.cell,
                            "layers": layers,
                        }),
                    ),
                ]))
            }
            "entities" => {
                let mut state = self.state();
                state.calls.push(FakeWalkCall {
                    op: op.to_owned(),
                    fields,
                });
                Ok(reply_map([
                    ("ok", json!(true)),
                    (
                        "entities",
                        json!({
                            "total": state.entities.len(),
                            "entities": state.entities,
                        }),
                    ),
                ]))
            }
            "walkpath" => {
                let path = parse_path(&fields);
                let mut handler = self.on_walk.lock().unwrap_or_else(PoisonError::into_inner);
                let mut state = self.state();
                state.calls.push(FakeWalkCall {
                    op: op.to_owned(),
                    fields,
                });
                let reply = match handler.as_mut() {
                    Some(callback) => callback(&path, &mut state).unwrap_or_default(),
                    None => {
                        if let Some(&last) = path.last() {
                            state.cell = last;
                        }
                        FakeWalkReply::default()
                    }
                };
                let steps = (path.len() as i64) - 1;
                let reason = match reply.reason {
                    None => Value::String("arrived".to_owned()),
                    Some(None) => Value::Null,
                    Some(Some(text)) => Value::String(text),
                };
                Ok(reply_map([
                    ("ok", json!(reply.ok.unwrap_or(true))),
                    ("reason", reason),
                    ("error", json!(reply.error)),
                    ("index", json!(reply.index.unwrap_or(steps))),
                    ("steps", json!(steps)),
                    ("next", json!(reply.next)),
                    ("pos", state.position()),
                ]))
            }
            "wait" => {
                let mut state = self.state();
                let timeout = fields.get("timeout").and_then(Value::as_f64).unwrap_or(0.0);
                state.calls.push(FakeWalkCall {
                    op: op.to_owned(),
                    fields,
                });
                state.clock += timeout;
                Ok(reply_map([("ok", json!(true)), ("pos", state.position())]))
            }
            "keys" => {
                let keys = parse_keys(&fields);
                let mut handler = self.on_keys.lock().unwrap_or_else(PoisonError::into_inner);
                let mut state = self.state();
                state.calls.push(FakeWalkCall {
                    op: op.to_owned(),
                    fields,
                });
                if let Some(callback) = handler.as_mut() {
                    callback(&keys, &mut state);
                }
                Ok(reply_map([
                    ("ok", json!(true)),
                    ("sent", json!(keys.len())),
                    ("via", json!("game")),
                ]))
            }
            "story" => {
                let mut state = self.state();
                let timeout = fields.get("timeout").and_then(Value::as_f64).unwrap_or(0.0);
                state.calls.push(FakeWalkCall {
                    op: op.to_owned(),
                    fields,
                });
                state.clock += timeout;
                state.dialog = false;
                Ok(reply_map([
                    ("ok", json!(true)),
                    ("pages", json!(1)),
                    ("stop", json!("free")),
                ]))
            }
            _ => {
                self.state().calls.push(FakeWalkCall {
                    op: op.to_owned(),
                    fields,
                });
                Err(GameIoError::new(format!("假走路没有 op「{op}」")))
            }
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
        let fields = fields.unwrap_or_default();
        let mut state = self.state();
        state.calls.push(FakeWalkCall {
            op: format!("query:{query}"),
            fields,
        });
        match query {
            "sample" => Ok(reply_map([("sample", state.sample())])),
            "textinput" => Ok(reply_map([(
                "textinput",
                json!({ "open": false, "fields": [] }),
            )])),
            "items" => Ok(reply_map([(
                "items",
                json!({ "normal": [], "important": [] }),
            )])),
            "battlemenu" => Ok(reply_map([("battlemenu", json!({ "battle": false }))])),
            _ => Err(GameIoError::new(format!("假走路没有 query「{query}」"))),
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
            return Err(GameIoError::new("操作已取消"));
        }
        self.state().clock += ms as f64;
        Ok(())
    }

    fn now(&self) -> f64 {
        self.state().clock
    }
}
