//! A stateful, self-authored [`GameIO`] for interaction tests. It answers the walk, entity, bag,
//! treasure-flag, scene and story ops that `skills/interact` reads, and lets a test change the
//! world when Enter is pressed. All entities, items, flags and text are invented.
//!
//! Corresponds to TypeScript `test/fixtures/skills/interact/fake-interact-io.ts`.

use std::collections::BTreeMap;
use std::sync::{Mutex, MutexGuard, PoisonError};

use async_trait::async_trait;
use ffpr_data::Cell;
use ffpr_io::{Fields, GameIO, GameIoError, Point, Reply};
use serde_json::{Map, Value, json};
use tokio_util::sync::CancellationToken;

use crate::story::ChoiceKind;

/// One entity row configured on [`FakeInteractState`].
#[derive(Debug, Clone, PartialEq)]
pub struct FakeInteractEntity {
    pub id: Option<i64>,
    pub kind: Option<String>,
    pub class: Option<String>,
    pub name: Option<String>,
    pub cell: Option<Cell>,
    /// Defaults to `Some(true)` (mirroring TS `active === undefined ? true : active`); set to
    /// `None` to emit JSON `null`.
    pub active: Option<bool>,
    pub opened: Option<bool>,
    pub script: Option<i64>,
    pub is_already_hit: bool,
    pub pos: Option<Point>,
    pub content: Option<i64>,
    pub flag: Option<i64>,
}

impl Default for FakeInteractEntity {
    fn default() -> Self {
        Self {
            id: None,
            kind: None,
            class: None,
            name: None,
            cell: None,
            active: Some(true),
            opened: None,
            script: None,
            is_already_hit: false,
            pos: None,
            content: None,
            flag: None,
        }
    }
}

/// One bag item row configured on [`FakeInteractState`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FakeInteractItem {
    pub name: Option<String>,
    pub count: Option<i64>,
    pub important: bool,
}

/// One collision layer stored on [`FakeInteractState`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FakeInteractLayer {
    pub name: String,
    pub rows: Vec<String>,
}

impl FakeInteractLayer {
    pub fn new(name: impl Into<String>, rows: &[&str]) -> Self {
        Self {
            name: name.into(),
            rows: rows.iter().map(|&row| row.to_owned()).collect(),
        }
    }
}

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

/// Recorded `send` or `query` call on [`FakeInteractIO`].
#[derive(Debug, Clone, PartialEq)]
pub struct FakeInteractCall {
    pub op: String,
    pub fields: Fields,
}

/// Callback invoked on `send("walkpath", ...)`.
pub type FakeWalkHandler =
    Box<dyn FnMut(&[Cell], &mut FakeInteractState) -> Option<FakeWalkReply> + Send>;

/// Callback invoked on `send("keys", ...)`.
pub type FakeKeyHandler = Box<dyn FnMut(&[String], &mut FakeInteractState) + Send>;

/// Mutable simulated game state backing [`FakeInteractIO`].
pub struct FakeInteractState {
    pub map_id: i64,
    pub cell: Cell,
    pub dir: Option<String>,
    pub state: Option<String>,
    pub moving: bool,
    pub dialog: bool,
    pub battle: bool,
    pub scene_name: String,
    pub speaker: Option<String>,
    pub dialog_lines: Vec<String>,
    pub choice_open: bool,
    pub choice_kind: ChoiceKind,
    pub choice_options: Vec<String>,
    pub choice_cursor: Option<i64>,
    pub battle_boss: bool,
    pub battle_enemies: Vec<String>,
    pub layers: Vec<FakeInteractLayer>,
    pub entities: Vec<FakeInteractEntity>,
    pub items: Vec<FakeInteractItem>,
    pub flags: BTreeMap<i64, Option<bool>>,
    pub flags_ready: bool,
    pub flags_unsupported: bool,
    pub story_error: Option<String>,
    pub story_pages: i64,
    pub calls: Vec<FakeInteractCall>,
    clock: f64,
}

impl Default for FakeInteractState {
    fn default() -> Self {
        Self {
            map_id: 100,
            cell: [0, 0],
            dir: Some("Down".to_owned()),
            state: Some("Player".to_owned()),
            moving: false,
            dialog: false,
            battle: false,
            scene_name: "Field".to_owned(),
            speaker: None,
            dialog_lines: Vec::new(),
            choice_open: false,
            choice_kind: ChoiceKind::Select,
            choice_options: Vec::new(),
            choice_cursor: Some(0),
            battle_boss: false,
            battle_enemies: Vec::new(),
            layers: vec![FakeInteractLayer::new(
                "GroundCollision",
                &["00000", "00000", "00000", "00000", "00000"],
            )],
            entities: Vec::new(),
            items: Vec::new(),
            flags: BTreeMap::new(),
            flags_ready: true,
            flags_unsupported: false,
            story_error: None,
            story_pages: 0,
            calls: Vec::new(),
            clock: 0.0,
        }
    }
}

impl FakeInteractState {
    pub fn now(&self) -> f64 {
        self.clock
    }

    pub fn advance(&mut self, ms: f64) {
        self.clock += ms;
    }

    fn position(&self) -> Value {
        json!({
            "map": self.map_id,
            "area": 1,
            "areaType": 1,
            "areaText": "测试地区",
            "state": self.state,
            "cell": self.cell,
            "dir": self.dir,
            "moving": self.moving,
            "dialog": self.dialog,
            "battle": self.battle,
            "saves": 1,
            "timer": null,
        })
    }

    fn cells(&self) -> Value {
        let default_rows = vec!["0".to_owned()];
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

    fn entity_reply(&self, fields: &Fields) -> Reply {
        let kind = fields.get("kind").and_then(Value::as_str).unwrap_or("All");
        let max = fields
            .get("max")
            .and_then(Value::as_u64)
            .map_or(200usize, |value| value as usize);
        let kind_lower = kind.to_lowercase();
        let list: Vec<&FakeInteractEntity> = if kind == "All" {
            self.entities.iter().collect()
        } else {
            self.entities
                .iter()
                .filter(|entity| {
                    let raw = entity.kind.as_deref().unwrap_or("");
                    let stripped = raw.strip_suffix("Property").unwrap_or(raw);
                    stripped.to_lowercase() == kind_lower
                })
                .collect()
        };
        let rows: Vec<Value> = list
            .iter()
            .take(max)
            .map(|entity| {
                json!({
                    "kind": entity.kind,
                    "class": entity.class,
                    "name": entity.name,
                    "cell": entity.cell,
                    "active": entity.active,
                    "id": entity.id,
                    "script": entity.script,
                    "isAlreadyHit": entity.is_already_hit,
                    "opened": entity.opened,
                    "pos": entity.pos,
                    "content": entity.content,
                    "flag": entity.flag,
                })
            })
            .collect();
        reply_map([
            ("ok", json!(true)),
            (
                "entities",
                json!({
                    "total": list.len(),
                    "entities": rows,
                }),
            ),
        ])
    }

    fn story_reply(&mut self, fields: &Fields) -> Reply {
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
        if !self.dialog {
            return reply_map([
                ("ok", json!(true)),
                ("pages", json!(0)),
                ("stop", json!("free")),
            ]);
        }
        self.dialog = false;
        if matches!(self.state.as_deref(), Some("Event" | "Message")) {
            self.state = Some("Player".to_owned());
        }
        self.story_pages += 1;
        reply_map([
            ("ok", json!(true)),
            ("pages", json!(1)),
            ("stop", json!("free")),
        ])
    }

    fn sample(&self) -> Value {
        let open = json!({
            "open": self.choice_open,
            "options": self.choice_options,
            "labels": self.choice_options,
            "cursor": self.choice_cursor,
        });
        let (select, multiple) = match self.choice_kind {
            ChoiceKind::Select => (open, Value::Null),
            ChoiceKind::Multiple => (Value::Null, open),
        };
        let enemies: Vec<Value> = self
            .battle_enemies
            .iter()
            .map(|name| {
                json!({
                    "name": name,
                    "id": null,
                    "book": null,
                    "hp": null,
                    "maxHp": null,
                    "mp": null,
                    "status": [],
                    "boss": self.battle_boss,
                })
            })
            .collect();
        json!({
            "scene": { "name": self.scene_name, "state": self.state },
            "user": {
                "mapId": self.map_id,
                "areaId": 1,
                "area": "MSG_MAP_NAME_TEST",
                "areaType": 1,
                "areaText": "测试地区",
            },
            "field": { "cell": self.cell, "moveState": null },
            "party": [],
            "dialog": {
                "open": self.dialog,
                "playing": false,
                "speaker": self.speaker,
                "lines": self.dialog_lines,
            },
            "choice": {
                "select": select,
                "multiple": multiple,
            },
            "battle": {
                "active": self.battle,
                "atb": null,
                "enemies": enemies,
                "players": [],
                "notEscape": self.battle_boss,
                "boss": self.battle_boss,
            },
            "gameover": { "open": false, "prompt": null, "cursor": null },
            "timer": null,
        })
    }

    fn item_reply(&self) -> Reply {
        let mut normal: Vec<Value> = Vec::new();
        let mut important: Vec<Value> = Vec::new();
        for item in &self.items {
            let row = json!({ "name": item.name, "count": item.count });
            if item.important {
                important.push(row);
            } else {
                normal.push(row);
            }
        }
        reply_map([
            ("ok", json!(true)),
            (
                "items",
                json!({
                    "normal": normal,
                    "important": important,
                }),
            ),
        ])
    }
}

/// Stateful interaction test double mirroring TypeScript `FakeInteractIO`.
pub struct FakeInteractIO {
    inner: Mutex<FakeInteractState>,
    on_walk: Mutex<Option<FakeWalkHandler>>,
    on_keys: Mutex<Option<FakeKeyHandler>>,
}

impl Default for FakeInteractIO {
    fn default() -> Self {
        Self::new()
    }
}

impl FakeInteractIO {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(FakeInteractState::default()),
            on_walk: Mutex::new(None),
            on_keys: Mutex::new(None),
        }
    }

    pub fn state(&self) -> MutexGuard<'_, FakeInteractState> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn edit(&self, update: impl FnOnce(&mut FakeInteractState)) {
        let mut guard = self.state();
        update(&mut guard);
    }

    pub fn set_on_walk(
        &self,
        handler: impl FnMut(&[Cell], &mut FakeInteractState) -> Option<FakeWalkReply> + Send + 'static,
    ) {
        *self.on_walk.lock().unwrap_or_else(PoisonError::into_inner) = Some(Box::new(handler));
    }

    pub fn clear_on_walk(&self) {
        *self.on_walk.lock().unwrap_or_else(PoisonError::into_inner) = None;
    }

    pub fn set_on_keys(
        &self,
        handler: impl FnMut(&[String], &mut FakeInteractState) + Send + 'static,
    ) {
        *self.on_keys.lock().unwrap_or_else(PoisonError::into_inner) = Some(Box::new(handler));
    }

    pub fn clear_on_keys(&self) {
        *self.on_keys.lock().unwrap_or_else(PoisonError::into_inner) = None;
    }

    pub fn advance(&self, ms: f64) {
        self.state().advance(ms);
    }

    pub fn calls(&self) -> Vec<FakeInteractCall> {
        self.state().calls.clone()
    }

    pub fn walk_calls(&self) -> Vec<Vec<Cell>> {
        self.state()
            .calls
            .iter()
            .filter(|call| call.op == "walkpath")
            .map(|call| parse_path(&call.fields))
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

    pub fn flat_keys(&self) -> Vec<String> {
        self.keys().into_iter().flatten().collect()
    }

    pub fn enter_presses(&self) -> usize {
        self.flat_keys()
            .into_iter()
            .filter(|key| key == "Enter")
            .count()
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

/// Parses direction prefix matching `/^(Up|Down|Left|Right)(?::\d+)?$/u`.
fn parse_direction_key(key: &str) -> Option<&'static str> {
    let (head, tail) = match key.split_once(':') {
        Some((head, tail)) => (head, Some(tail)),
        None => (key, None),
    };
    if let Some(duration) = tail
        && (duration.is_empty() || !duration.chars().all(|ch| ch.is_ascii_digit()))
    {
        return None;
    }
    match head {
        "Up" => Some("Up"),
        "Down" => Some("Down"),
        "Left" => Some("Left"),
        "Right" => Some("Right"),
        _ => None,
    }
}

fn reply_map<const N: usize>(entries: [(&str, Value); N]) -> Reply {
    let mut map = Map::with_capacity(N);
    for (key, value) in entries {
        map.insert(key.to_owned(), value);
    }
    map
}

#[async_trait]
impl GameIO for FakeInteractIO {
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
                let mut state = self.state();
                state.calls.push(FakeInteractCall {
                    op: op.to_owned(),
                    fields,
                });
                Ok(reply_map([("ok", json!(true)), ("pos", state.position())]))
            }
            "cells" => {
                let mut state = self.state();
                state.calls.push(FakeInteractCall {
                    op: op.to_owned(),
                    fields,
                });
                Ok(reply_map([("ok", json!(true)), ("cells", state.cells())]))
            }
            "collision" => {
                let mut state = self.state();
                state.calls.push(FakeInteractCall {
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
                            "searchLayer": 1,
                            "playerCell": state.cell,
                            "layers": layers,
                        }),
                    ),
                ]))
            }
            "entities" => {
                let mut state = self.state();
                let reply = state.entity_reply(&fields);
                state.calls.push(FakeInteractCall {
                    op: op.to_owned(),
                    fields,
                });
                Ok(reply)
            }
            "walkpath" => {
                let path = parse_path(&fields);
                let mut handler = self.on_walk.lock().unwrap_or_else(PoisonError::into_inner);
                let mut state = self.state();
                state.calls.push(FakeInteractCall {
                    op: op.to_owned(),
                    fields,
                });
                let reply = handler
                    .as_mut()
                    .and_then(|callback| callback(&path, &mut state));
                if reply.is_none()
                    && let Some(&last) = path.last()
                {
                    state.cell = last;
                }
                let reply = reply.unwrap_or_default();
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
                state.calls.push(FakeInteractCall {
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
                state.calls.push(FakeInteractCall {
                    op: op.to_owned(),
                    fields,
                });
                for key in &keys {
                    if let Some(direction) = parse_direction_key(key) {
                        state.dir = Some(direction.to_owned());
                    }
                }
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
                let reply = state.story_reply(&fields);
                state.calls.push(FakeInteractCall {
                    op: op.to_owned(),
                    fields,
                });
                Ok(reply)
            }
            _ => {
                self.state().calls.push(FakeInteractCall {
                    op: op.to_owned(),
                    fields,
                });
                Err(GameIoError::new(format!("假交互没有 op「{op}」")))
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
        state.calls.push(FakeInteractCall {
            op: format!("query:{query}"),
            fields,
        });
        match query {
            "sample" => Ok(reply_map([("sample", state.sample())])),
            "items" => Ok(state.item_reply()),
            "textinput" => Ok(reply_map([(
                "textinput",
                json!({ "open": false, "fields": [] }),
            )])),
            "treasureflags" => {
                if state.flags_unsupported {
                    return Err(GameIoError::new("unknown_op:treasureflags"));
                }
                if !state.flags_ready {
                    return Ok(reply_map([
                        ("ok", json!(true)),
                        (
                            "treasureflags",
                            json!({ "ready": false, "flags": {}, "total": 0 }),
                        ),
                    ]));
                }
                let mut flags = Map::with_capacity(state.flags.len());
                for (&id, &value) in &state.flags {
                    flags.insert(id.to_string(), json!(value));
                }
                let total = state.flags.len();
                Ok(reply_map([
                    ("ok", json!(true)),
                    (
                        "treasureflags",
                        json!({
                            "ready": true,
                            "flags": flags,
                            "total": total,
                        }),
                    ),
                ]))
            }
            _ => Err(GameIoError::new(format!("假交互没有 query「{query}」"))),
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
