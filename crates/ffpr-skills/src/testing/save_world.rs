//! A scripted save/load world for the menu skills: the field menu, the save list, the overwrite
//! and load confirmations, the title screen's Enter-to-open-list loop and the loading wait. It
//! implements `GameIO`, so tests exercise the typed client and the real key flow.
//!
//! The display order is the bridge's `[21, 22, 1..20]`; `slots` can be overridden to model a
//! list that stops early (10-29: a list that stops at 19 must not confirm on slot 20).
//!
//! Corresponds to TypeScript `test/fixtures/skills/menu/fake-save-world.ts`.

use std::sync::Mutex;

use async_trait::async_trait;
use ffpr_io::types::{Fields, GameIO, GameIoError, Reply};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use super::menu_io::{FakeCall, MenuIoRecorder, expand_keys, reply_object};

const DEFAULT_COMMANDS: &[&str] = &[
    "Item",
    "Magic",
    "Equipment",
    "Job",
    "Ability",
    "Status",
    "Sort",
    "Config",
    "Interruption",
    "Save",
    "Load",
];

fn full_slots() -> Vec<i64> {
    let mut slots = Vec::with_capacity(22);
    slots.push(21);
    slots.push(22);
    for slot in 1..=20 {
        slots.push(slot);
    }
    slots
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SaveMode {
    Save,
    Load,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SaveStage {
    Field,
    Menu,
    List,
    Confirm,
    Saved,
    Title,
    Loading,
    Loaded,
}

#[derive(Debug, Clone, PartialEq)]
pub struct FakeTimer {
    pub active: bool,
    pub seconds: Option<f64>,
}

#[derive(Debug, Clone)]
pub struct FakeSaveWorldOptions {
    pub mode: Option<SaveMode>,
    pub slots: Option<Vec<i64>>,
    pub commands: Option<Vec<String>>,
    /// Defaults to `Some(0)`; set to `None` to model an unreadable menu cursor.
    pub menu_cursor: Option<i64>,
    /// False keeps the menu cursor where it is, to test a stuck reading.
    pub menu_moves: bool,
    /// Start on the title screen; this many Enter presses open the load list.
    pub title_presses: Option<usize>,
    /// Slot 20 is already written, so saving asks the overwrite question (cursor on No).
    pub occupied: bool,
    pub timer: Option<FakeTimer>,
    pub saves: i64,
}

impl Default for FakeSaveWorldOptions {
    fn default() -> Self {
        Self {
            mode: None,
            slots: None,
            commands: None,
            menu_cursor: Some(0),
            menu_moves: true,
            title_presses: None,
            occupied: false,
            timer: None,
            saves: 0,
        }
    }
}

struct SaveWorldState {
    stage: SaveStage,
    menu_cursor: Option<i64>,
    list_cursor: usize,
    confirm_yes: bool,
    saves: i64,
    title_enters: usize,
    loaded_at: f64,
}

pub struct FakeSaveWorld {
    recorder: MenuIoRecorder,
    mode: SaveMode,
    slots: Vec<i64>,
    commands: Vec<String>,
    title_presses: usize,
    occupied: bool,
    timer: Option<FakeTimer>,
    menu_moves: bool,
    state: Mutex<SaveWorldState>,
}

impl FakeSaveWorld {
    pub fn new(options: FakeSaveWorldOptions) -> Self {
        let mode = options.mode.unwrap_or(if options.title_presses.is_none() {
            SaveMode::Save
        } else {
            SaveMode::Load
        });
        let slots = options.slots.unwrap_or_else(full_slots);
        let commands = options
            .commands
            .unwrap_or_else(|| DEFAULT_COMMANDS.iter().map(|&s| s.to_owned()).collect());
        let title_presses = options.title_presses.unwrap_or(0);
        let stage = if title_presses > 0 {
            SaveStage::Title
        } else {
            SaveStage::Field
        };
        Self {
            recorder: MenuIoRecorder::new(),
            mode,
            slots,
            commands,
            title_presses,
            occupied: options.occupied,
            timer: options.timer,
            menu_moves: options.menu_moves,
            state: Mutex::new(SaveWorldState {
                stage,
                menu_cursor: options.menu_cursor,
                list_cursor: 0,
                confirm_yes: false,
                saves: options.saves,
                title_enters: 0,
                loaded_at: 0.0,
            }),
        }
    }

    pub fn calls(&self) -> Vec<FakeCall> {
        self.recorder.calls()
    }

    pub fn keys(&self) -> Vec<Vec<String>> {
        self.recorder.keys()
    }

    pub fn all_keys(&self) -> Vec<String> {
        self.recorder.all_keys()
    }

    pub fn saves(&self) -> i64 {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).saves
    }

    pub fn stage(&self) -> SaveStage {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).stage
    }

    fn command_ids(&self) -> Vec<Value> {
        self.commands
            .iter()
            .map(|id| {
                if id == "Save" || id == "Load" {
                    json!({ "id": id, "enabled": true })
                } else {
                    json!({ "id": id })
                }
            })
            .collect()
    }

    fn step(&self, state: &mut SaveWorldState, key: &str) {
        if state.stage == SaveStage::Title {
            if key != "Enter" {
                return;
            }
            state.title_enters += 1;
            if state.title_enters >= self.title_presses {
                state.stage = SaveStage::List;
                state.list_cursor = 0;
            }
            return;
        }
        if state.stage == SaveStage::Field {
            if key == "Tab" {
                state.stage = SaveStage::Menu;
                if state.menu_cursor.is_some() {
                    state.menu_cursor = Some(0);
                }
            }
            return;
        }
        if state.stage == SaveStage::Menu {
            if !self.menu_moves {
                return;
            }
            let max_idx = self.commands.len().saturating_sub(1) as i64;
            if key == "Down" {
                state.menu_cursor = Some(max_idx.min(state.menu_cursor.unwrap_or(0) + 1));
            } else if key == "Up" {
                state.menu_cursor = Some(0_i64.max(state.menu_cursor.unwrap_or(0) - 1));
            } else if key == "Enter" {
                let idx = usize::try_from(state.menu_cursor.unwrap_or(0)).ok();
                let command = idx.and_then(|i| self.commands.get(i)).map(String::as_str);
                if (command == Some("Save") && self.mode == SaveMode::Save)
                    || (command == Some("Load") && self.mode == SaveMode::Load)
                {
                    state.stage = SaveStage::List;
                    state.list_cursor = 0;
                }
            }
            return;
        }
        if state.stage == SaveStage::Saved {
            if key == "Enter" {
                state.stage = SaveStage::Field;
            }
            return;
        }
        if state.stage == SaveStage::List || state.stage == SaveStage::Confirm {
            let last = self.slots.len().saturating_sub(1);
            if key == "Down" {
                state.list_cursor = last.min(state.list_cursor + 1);
            } else if key == "Up" {
                state.list_cursor = state.list_cursor.saturating_sub(1);
            } else if key == "Left" && state.stage == SaveStage::Confirm {
                state.confirm_yes = true;
            } else if key == "Enter" {
                self.enter_list(state);
            }
        }
    }

    fn enter_list(&self, state: &mut SaveWorldState) {
        if self.slots.get(state.list_cursor).copied() != Some(20) {
            return;
        }
        if state.stage == SaveStage::List {
            if self.mode == SaveMode::Load || self.occupied {
                state.stage = SaveStage::Confirm;
                state.confirm_yes = false;
            } else {
                state.saves += 1;
                state.stage = SaveStage::Saved;
            }
            return;
        }
        if !state.confirm_yes {
            return;
        }
        if self.mode == SaveMode::Save {
            state.saves += 1;
            state.stage = SaveStage::Saved;
        } else {
            state.stage = SaveStage::Loading;
            state.loaded_at = self.recorder.now();
        }
    }
}

#[async_trait]
impl GameIO for FakeSaveWorld {
    async fn send(
        &self,
        op: &str,
        fields: Option<Fields>,
        _wait_ms: Option<u64>,
        _cancellation: &CancellationToken,
    ) -> Result<Reply, GameIoError> {
        let fields = fields.unwrap_or_default();
        self.recorder.record_send(op, &fields);
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        match op {
            "leave" => {
                state.stage = SaveStage::Field;
                Ok(reply_object(
                    json!({ "ok": true, "presses": 1, "pos": { "state": "Player" } }),
                ))
            }
            "pos" => {
                if state.stage == SaveStage::Loading
                    && self.recorder.now() >= state.loaded_at + 500.0
                {
                    state.stage = SaveStage::Loaded;
                }
                let main_state = match state.stage {
                    SaveStage::Field | SaveStage::Saved | SaveStage::Loaded => "Player",
                    SaveStage::Title => "Event",
                    _ => "Menu",
                };
                let (map, cell) = if state.stage == SaveStage::Loaded {
                    (30, [12, 8])
                } else {
                    (1, [0, 0])
                };
                Ok(reply_object(json!({
                    "pos": {
                        "state": main_state,
                        "map": map,
                        "cell": cell,
                        "saves": state.saves,
                    }
                })))
            }
            "keys" => {
                for key in expand_keys(&fields) {
                    self.step(&mut state, &key);
                }
                Ok(reply_object(json!({ "ok": true })))
            }
            _ => Err(GameIoError::new(format!("假存档世界没有 op「{op}」"))),
        }
    }

    async fn query(
        &self,
        query: &str,
        fields: Option<Fields>,
        _cancellation: &CancellationToken,
    ) -> Result<Reply, GameIoError> {
        let fields = fields.unwrap_or_default();
        self.recorder.record_query(query, &fields);
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        match query {
            "menu" => {
                let body = if state.stage == SaveStage::Menu {
                    json!({
                        "open": true,
                        "commands": self.command_ids(),
                        "cursor": state.menu_cursor,
                    })
                } else {
                    json!({ "open": false })
                };
                Ok(reply_object(json!({ "menu": body })))
            }
            "saveui" => {
                let open = state.stage == SaveStage::List || state.stage == SaveStage::Confirm;
                let cursor = open.then_some(state.list_cursor as i64);
                let current = open
                    .then(|| self.slots.get(state.list_cursor).copied())
                    .flatten();
                let slots: &[i64] = if open { &self.slots } else { &[] };
                Ok(reply_object(json!({
                    "saveui": {
                        "open": open,
                        "cursor": cursor,
                        "current": current,
                        "slots": slots,
                    }
                })))
            }
            "sample" => {
                let mut sample = serde_json::Map::new();
                sample.insert("user".to_owned(), json!({ "gil": 5000 }));
                if let Some(timer) = &self.timer {
                    sample.insert(
                        "timer".to_owned(),
                        json!({ "active": timer.active, "seconds": timer.seconds }),
                    );
                }
                Ok(reply_object(json!({ "sample": Value::Object(sample) })))
            }
            "textinput" => Ok(reply_object(
                json!({ "textinput": { "open": false, "fields": [] } }),
            )),
            _ => Err(GameIoError::new(format!("假存档世界没有 query「{query}」"))),
        }
    }

    async fn run_ps(
        &self,
        _script: &str,
        _cancellation: &CancellationToken,
    ) -> Result<String, GameIoError> {
        Err(GameIoError::new("离线不可用"))
    }

    async fn sleep(&self, ms: u64, _cancellation: &CancellationToken) -> Result<(), GameIoError> {
        self.recorder.sleep(ms);
        Ok(())
    }

    fn now(&self) -> f64 {
        self.recorder.now()
    }
}
