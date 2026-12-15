//! Stateful fake `GameIO` for the event-map story tests of `travelToMap`/`travelToCell`: world
//! walks, event-map cutscenes, battles, choices and a fake clock. All text and data here are
//! self-authored.
//!
//! Corresponds to the `EventMapIO` test double in TypeScript
//! `test/skills/travel/event-map-story.test.ts`.

use std::sync::{Mutex, MutexGuard, PoisonError};

use async_trait::async_trait;
use ffpr_data::Cell;
use ffpr_io::{Fields, GameIO, GameIoError, Reply};
use serde_json::{Map, Value, json};
use tokio_util::sync::CancellationToken;

/// One scripted `walkpath` reply (`FakeWalkReply` in the TypeScript test).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WalkReply {
    pub ok: bool,
    pub reason: Option<String>,
    pub index: Option<i64>,
}

impl Default for WalkReply {
    fn default() -> Self {
        Self {
            ok: true,
            reason: None,
            index: None,
        }
    }
}

impl WalkReply {
    pub fn arrived() -> Self {
        Self::default()
    }

    pub fn map_changed(index: i64) -> Self {
        Self {
            ok: false,
            reason: Some("map_changed".to_owned()),
            index: Some(index),
        }
    }

    pub fn battle(index: i64) -> Self {
        Self {
            ok: false,
            reason: Some("battle".to_owned()),
            index: Some(index),
        }
    }
}

/// Mutable state of [`TravelEventMapIo`].
#[derive(Debug, Clone, PartialEq)]
pub struct TravelEventMapState {
    pub map_id: i64,
    pub cell: Cell,
    pub state: Option<String>,
    pub dialog: bool,
    pub dialog_lines: Vec<String>,
    pub battle: bool,
    pub choice_open: bool,
    pub choice_options: Vec<String>,
    pub story_calls: i64,
    pub walk_calls: i64,
    pub sent_keys: Vec<Vec<String>>,
    pub clock: f64,
}

impl Default for TravelEventMapState {
    fn default() -> Self {
        Self {
            map_id: 1,
            cell: [0, 0],
            state: Some("Player".to_owned()),
            dialog: false,
            dialog_lines: Vec::new(),
            battle: false,
            choice_open: false,
            choice_options: Vec::new(),
            story_calls: 0,
            walk_calls: 0,
            sent_keys: Vec::new(),
            clock: 0.0,
        }
    }
}

type WalkCallback = Box<dyn FnMut(&[Cell], &mut TravelEventMapState) -> WalkReply + Send>;
type StateCallback = Box<dyn FnMut(&mut TravelEventMapState) + Send>;

/// Stateful fake game I/O from the TypeScript event-map story tests.
pub struct TravelEventMapIo {
    inner: Mutex<TravelEventMapState>,
    on_walk: Mutex<Option<WalkCallback>>,
    on_story: Mutex<Option<StateCallback>>,
    on_pos: Mutex<Option<StateCallback>>,
}

impl Default for TravelEventMapIo {
    fn default() -> Self {
        Self::new()
    }
}

impl TravelEventMapIo {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(TravelEventMapState::default()),
            on_walk: Mutex::new(None),
            on_story: Mutex::new(None),
            on_pos: Mutex::new(None),
        }
    }

    pub fn state(&self) -> MutexGuard<'_, TravelEventMapState> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn edit(&self, update: impl FnOnce(&mut TravelEventMapState)) {
        let mut guard = self.state();
        update(&mut guard);
    }

    pub fn set_on_walk(
        &self,
        callback: impl FnMut(&[Cell], &mut TravelEventMapState) -> WalkReply + Send + 'static,
    ) {
        *self.on_walk.lock().unwrap_or_else(PoisonError::into_inner) = Some(Box::new(callback));
    }

    pub fn set_on_story(&self, callback: impl FnMut(&mut TravelEventMapState) + Send + 'static) {
        *self.on_story.lock().unwrap_or_else(PoisonError::into_inner) = Some(Box::new(callback));
    }

    pub fn set_on_pos(&self, callback: impl FnMut(&mut TravelEventMapState) + Send + 'static) {
        *self.on_pos.lock().unwrap_or_else(PoisonError::into_inner) = Some(Box::new(callback));
    }

    pub fn advance(&self, ms: f64) {
        self.state().clock += ms;
    }

    fn position(state: &TravelEventMapState) -> Value {
        json!({
            "map": state.map_id,
            "cell": state.cell,
            "state": state.state,
            "moving": false,
            "dialog": state.dialog,
            "battle": state.battle,
            "dir": "Right",
            "area": 1,
            "areaType": if state.map_id == 1 { 0 } else { 1 },
            "areaText": "测试地图",
            "saves": 1,
            "timer": null,
        })
    }

    fn sample(state: &TravelEventMapState) -> Value {
        let select = if state.choice_open {
            json!({
                "open": true,
                "options": state.choice_options,
                "labels": state.choice_options,
                "cursor": 0,
            })
        } else {
            Value::Null
        };
        let enemies = if state.battle {
            vec![json!({ "name": "测试怪", "id": 1, "hp": 10, "maxHp": 10 })]
        } else {
            Vec::new()
        };
        json!({
            "scene": { "name": "Field", "state": state.state },
            "user": { "mapId": state.map_id, "areaText": "测试地图", "locationText": "" },
            "field": { "cell": state.cell, "moveState": "" },
            "dialog": {
                "open": state.dialog,
                "playing": false,
                "speaker": if state.dialog { Some("角色甲") } else { None },
                "lines": state.dialog_lines,
            },
            "choice": {
                "select": select,
                "multiple": null,
            },
            "battle": {
                "active": state.battle,
                "atb": null,
                "enemies": enemies,
                "players": [],
                "notEscape": true,
                "boss": false,
            },
            "gameover": { "open": false, "prompt": null, "cursor": null },
            "party": [],
            "timer": null,
        })
    }
}

fn value_reply(value: Value) -> Reply {
    match value {
        Value::Object(map) => map,
        _ => Map::new(),
    }
}

fn parse_path(fields: &Fields) -> Vec<Cell> {
    fields
        .get("path")
        .and_then(Value::as_array)
        .map(|items| {
            items
                .iter()
                .filter_map(|entry| {
                    let pair = entry.as_array()?;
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

#[async_trait]
impl GameIO for TravelEventMapIo {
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
                {
                    let mut callback = self.on_pos.lock().unwrap_or_else(PoisonError::into_inner);
                    if let Some(callback) = callback.as_mut() {
                        let mut state = self.state();
                        callback(&mut state);
                    }
                }
                let state = self.state();
                Ok(value_reply(json!({
                    "ok": true,
                    "pos": Self::position(&state),
                })))
            }
            "cells" => {
                let state = self.state();
                Ok(value_reply(json!({
                    "ok": true,
                    "cells": {
                        "center": state.cell,
                        "at": state.cell,
                        "origin": [0, 0],
                        "attr": [[3, 3, 3, 3, 3, 4]],
                    },
                })))
            }
            "collision" => {
                let state = self.state();
                Ok(value_reply(json!({
                    "ok": true,
                    "collision": {
                        "name": "GroundCollision",
                        "searchLayer": 1,
                        "playerCell": state.cell,
                        "layers": [{ "name": "GroundCollision", "rows": ["000"] }],
                    },
                })))
            }
            "entities" => Ok(value_reply(json!({
                "ok": true,
                "entities": { "total": 0, "entities": [] },
            }))),
            "wait" => {
                let state = self.state();
                drop(state);
                self.state().clock += 100.0;
                let state = self.state();
                Ok(value_reply(json!({
                    "ok": true,
                    "pos": Self::position(&state),
                })))
            }
            "keys" => {
                let keys = parse_keys(&fields);
                let mut state = self.state();
                state.sent_keys.push(keys.clone());
                Ok(value_reply(json!({
                    "ok": true,
                    "sent": keys.len(),
                    "via": "game",
                })))
            }
            "story" => {
                {
                    let mut callback = self.on_story.lock().unwrap_or_else(PoisonError::into_inner);
                    let mut state = self.state();
                    state.story_calls += 1;
                    if let Some(callback) = callback.as_mut() {
                        callback(&mut state);
                    }
                }
                Ok(value_reply(json!({
                    "ok": true,
                    "pages": 1,
                    "stop": "free",
                })))
            }
            "walkpath" => {
                let path = parse_path(&fields);
                let (ok, reason, index) = {
                    let mut callback = self.on_walk.lock().unwrap_or_else(PoisonError::into_inner);
                    let mut state = self.state();
                    state.walk_calls += 1;
                    let reply = callback
                        .as_mut()
                        .map(|callback| callback(&path, &mut state))
                        .unwrap_or_default();
                    (reply.ok, reply.reason, reply.index)
                };
                let state = self.state();
                let reason = reason.unwrap_or_else(|| "arrived".to_owned());
                let index = index.unwrap_or_else(|| 0.max(path.len() as i64 - 1));
                Ok(value_reply(json!({
                    "ok": ok,
                    "reason": reason,
                    "error": null,
                    "index": index,
                    "steps": 0.max(path.len() as i64 - 1),
                    "next": null,
                    "pos": Self::position(&state),
                })))
            }
            _ => Err(GameIoError::new(format!("测试 IO 没有 op「{op}」"))),
        }
    }

    async fn query(
        &self,
        query: &str,
        _fields: Option<Fields>,
        cancellation: &CancellationToken,
    ) -> Result<Reply, GameIoError> {
        if cancellation.is_cancelled() {
            return Err(GameIoError::new("操作已取消"));
        }
        match query {
            "sample" => {
                let state = self.state();
                let mut reply = Self::sample(&state);
                if let Some(object) = reply.as_object_mut() {
                    let sample = Value::Object(object.clone());
                    return Ok(value_reply(json!({ "ok": true, "sample": sample })));
                }
                Ok(Map::new())
            }
            "vehicles" => Ok(value_reply(json!({
                "ok": true,
                "vehicles": { "ready": true, "list": [] },
            }))),
            "textinput" => Ok(value_reply(json!({
                "ok": true,
                "textinput": { "open": false, "fields": [] },
            }))),
            _ => Err(GameIoError::new(format!("测试 IO 没有 query「{query}」"))),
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
