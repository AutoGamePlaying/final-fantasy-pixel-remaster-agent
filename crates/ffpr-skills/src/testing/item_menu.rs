//! A scripted field item menu shaped like the bridge's `menu.item` reply: command → item list
//! → target. It implements `GameIO`, so a test presses through the real skill flow and the typed
//! client parses the same replies the real bridge sends. 11-10's grid movement is simulated:
//! Down/Up move a whole row and wrap, Right/Left move one cell.
//!
//! Corresponds to TypeScript `test/fixtures/skills/menu/fake-item-menu.ts`.

use std::sync::Mutex;

use async_trait::async_trait;
use ffpr_io::types::{Fields, GameIO, GameIoError, Reply};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use super::menu_io::{FakeCall, MenuIoRecorder, expand_keys, reply_object};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FakeItem {
    pub name: String,
    pub count: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FakeMember {
    pub name: String,
    pub hp: i64,
    pub max_hp: i64,
    pub mp: Option<i64>,
    pub max_mp: Option<i64>,
    pub status: Vec<String>,
    pub job_name: Option<String>,
}

#[derive(Debug, Clone)]
pub struct FakeItemMenuOptions {
    pub items: Vec<FakeItem>,
    pub members: Vec<FakeMember>,
    pub target: String,
    pub target_status: Option<String>,
    pub target_mode: String,
    /// Cells per row (11-10: the field item list is two columns).
    pub columns: usize,
    /// Where the cursor starts; the end, to test steering back and wrapping.
    pub cursor: usize,
    /// Keep the list cursor where it is, to test the failure diagnostic.
    pub stuck: bool,
    /// HP restored to the target when the item is used.
    pub heal: Option<i64>,
}

impl Default for FakeItemMenuOptions {
    fn default() -> Self {
        Self {
            items: Vec::new(),
            members: Vec::new(),
            target: String::new(),
            target_status: None,
            target_mode: "Single".to_owned(),
            columns: 2,
            cursor: 0,
            stuck: false,
            heal: None,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stage {
    Closed,
    Top,
    Command,
    List,
    Target,
    Done,
}

/// 11-10's real-machine rules: Down/Up move a whole row (`+/- columns`) and wrap at the bottom,
/// Right/Left move one cell and change row when they cross an edge. The last row may be short,
/// so a vertical move skips past rows that have no cell in that column.
pub fn move_grid_cursor(index: usize, key: &str, count: usize, columns: usize) -> usize {
    if count == 0 || columns == 0 {
        return index;
    }
    if key == "Right" {
        return (index + 1) % count;
    }
    if key == "Left" {
        return (index + count - 1) % count;
    }
    if key != "Down" && key != "Up" {
        return index;
    }
    let rows = count.div_ceil(columns) as isize;
    let col = index % columns;
    let step: isize = if key == "Down" { 1 } else { -1 };
    let mut row = (index / columns) as isize + step;
    if row < 0 {
        row = rows - 1;
    }
    if row >= rows {
        row = 0;
    }
    for _ in 0..rows {
        let row_usize = row as usize;
        let width = columns.min(count.saturating_sub(row_usize * columns));
        if col < width {
            return row_usize * columns + col;
        }
        row += step;
        if row < 0 {
            row = rows - 1;
        }
        if row >= rows {
            row = 0;
        }
    }
    index
}

struct ItemMenuState {
    items: Vec<FakeItem>,
    members: Vec<FakeMember>,
    stage: Stage,
    top_cursor: usize,
    command_cursor: usize,
    list_cursor: usize,
    target_cursor: usize,
}

pub struct FakeItemMenu {
    recorder: MenuIoRecorder,
    target: String,
    target_status: Option<String>,
    target_mode: String,
    columns: usize,
    stuck: bool,
    heal: Option<i64>,
    state: Mutex<ItemMenuState>,
}

impl FakeItemMenu {
    pub fn new(options: FakeItemMenuOptions) -> Self {
        Self {
            recorder: MenuIoRecorder::new(),
            target: options.target,
            target_status: options.target_status,
            target_mode: options.target_mode,
            columns: options.columns,
            stuck: options.stuck,
            heal: options.heal,
            state: Mutex::new(ItemMenuState {
                items: options.items,
                members: options.members,
                stage: Stage::Closed,
                top_cursor: 0,
                command_cursor: 0,
                list_cursor: options.cursor,
                target_cursor: 0,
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

    pub fn items(&self) -> Vec<FakeItem> {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .items
            .clone()
    }

    pub fn members(&self) -> Vec<FakeMember> {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .members
            .clone()
    }

    fn step(&self, state: &mut ItemMenuState, key: &str) {
        if key == "Tab" {
            state.stage = Stage::Top;
            return;
        }
        if key == "Backspace" {
            state.stage = match state.stage {
                Stage::Target | Stage::Done => Stage::List,
                Stage::List => Stage::Command,
                Stage::Command => Stage::Top,
                Stage::Top | Stage::Closed => Stage::Closed,
            };
            return;
        }
        match state.stage {
            Stage::Top => {
                if key == "Down" {
                    state.top_cursor = 1.min(state.top_cursor + 1);
                }
                if key == "Up" {
                    state.top_cursor = state.top_cursor.saturating_sub(1);
                }
                if key == "Enter" && state.top_cursor == 1 {
                    state.stage = Stage::Command;
                }
            }
            Stage::Command => {
                if key == "Down" {
                    state.command_cursor = 2.min(state.command_cursor + 1);
                }
                if key == "Up" {
                    state.command_cursor = state.command_cursor.saturating_sub(1);
                }
                if key == "Enter" && state.command_cursor == 0 {
                    state.stage = Stage::List;
                }
            }
            Stage::List => {
                if !self.stuck {
                    state.list_cursor =
                        move_grid_cursor(state.list_cursor, key, state.items.len(), self.columns);
                }
                if key == "Enter" {
                    state.stage = Stage::Target;
                }
            }
            Stage::Target => {
                let last = state.members.len().saturating_sub(1);
                if key == "Down" {
                    state.target_cursor = last.min(state.target_cursor + 1);
                }
                if key == "Up" {
                    state.target_cursor = state.target_cursor.saturating_sub(1);
                }
                if key == "Enter" {
                    self.consume(state);
                }
            }
            Stage::Closed | Stage::Done => {}
        }
    }

    fn consume(&self, state: &mut ItemMenuState) {
        if let Some(item) = state.items.get_mut(state.list_cursor)
            && item.count > 0
        {
            item.count -= 1;
        }
        for member in &mut state.members {
            if self.target_mode == "All" || member.name == self.target {
                if let Some(status) = &self.target_status {
                    member.status.retain(|entry| entry != status);
                }
                if let Some(heal) = self.heal {
                    member.hp = member.max_hp.min(member.hp + heal);
                }
            }
        }
        state.stage = Stage::Done;
    }

    fn selected_name(state: &ItemMenuState) -> &str {
        state
            .items
            .get(state.list_cursor)
            .map_or("", |item| item.name.as_str())
    }

    fn item_rows(state: &ItemMenuState) -> Vec<Value> {
        state
            .items
            .iter()
            .map(|item| {
                json!({
                    "name": format!("<IC_ITEM>{}", item.name),
                    "count": item.count,
                })
            })
            .collect()
    }

    fn menu(&self, state: &ItemMenuState) -> Value {
        let commands = json!([
            { "id": "Magic", "name": "魔法" },
            { "id": "Item", "name": "道具" },
        ]);
        match state.stage {
            Stage::Closed => json!({ "open": false }),
            Stage::Top => json!({
                "open": true,
                "state": "Command",
                "commands": commands,
                "cursor": state.top_cursor,
            }),
            Stage::Command => json!({
                "open": true,
                "state": "Command",
                "commands": commands,
                "cursor": state.top_cursor,
                "item": {
                    "state": "CommandSelect",
                    "commandCursor": state.command_cursor,
                    "rows": [],
                }
            }),
            Stage::List => json!({
                "open": true,
                "state": "Item",
                "item": {
                    "state": "UseSelect",
                    "commandCursor": state.command_cursor,
                    "rows": Self::item_rows(state),
                    "listCursor": state.list_cursor,
                    "selected": Self::selected_name(state),
                }
            }),
            Stage::Target | Stage::Done => {
                let targets: Vec<Value> = state
                    .members
                    .iter()
                    .map(|member| {
                        json!({
                            "name": member.name,
                            "hp": member.hp,
                            "maxHp": member.max_hp,
                            "mp": member.mp.unwrap_or(0),
                        })
                    })
                    .collect();
                json!({
                    "open": true,
                    "state": "Item",
                    "item": {
                        "state": "TargetSelect",
                        "commandCursor": state.command_cursor,
                        "rows": Self::item_rows(state),
                        "listCursor": state.list_cursor,
                        "selected": Self::selected_name(state),
                        "targets": targets,
                        "targetCursor": state.target_cursor,
                        "targetMode": self.target_mode,
                    }
                })
            }
        }
    }
}

#[async_trait]
impl GameIO for FakeItemMenu {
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
                state.stage = Stage::Closed;
                Ok(reply_object(
                    json!({ "ok": true, "presses": 1, "pos": { "state": "Player" } }),
                ))
            }
            "pos" => Ok(reply_object(json!({
                "pos": { "state": if state.stage == Stage::Closed { "Player" } else { "Menu" } }
            }))),
            "keys" => {
                for key in expand_keys(&fields) {
                    self.step(&mut state, &key);
                }
                Ok(reply_object(json!({ "ok": true })))
            }
            _ => Err(GameIoError::new(format!("假道具菜单没有 op「{op}」"))),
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
            "menu" => Ok(reply_object(json!({ "menu": self.menu(&state) }))),
            "sample" => {
                let party: Vec<Value> = state
                    .members
                    .iter()
                    .map(|member| {
                        json!({
                            "name": member.name,
                            "jobName": member.job_name,
                            "hp": member.hp,
                            "maxHp": member.max_hp,
                            "mp": member.mp.unwrap_or(0),
                            "maxMp": member.max_mp.unwrap_or(0),
                            "status": member.status,
                        })
                    })
                    .collect();
                Ok(reply_object(json!({ "sample": { "party": party } })))
            }
            "items" => {
                let normal: Vec<Value> = state
                    .items
                    .iter()
                    .map(|item| {
                        json!({
                            "name": format!("<IC_ITEM>{}", item.name),
                            "count": item.count,
                        })
                    })
                    .collect();
                Ok(reply_object(json!({
                    "items": { "normal": normal, "important": [] }
                })))
            }
            "textinput" => Ok(reply_object(
                json!({ "textinput": { "open": false, "fields": [] } }),
            )),
            _ => Err(GameIoError::new(format!("假道具菜单没有 query「{query}」"))),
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
