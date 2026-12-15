//! A scripted shop sell list shaped like the bridge's shop reply: Sell command → the bag's item
//! grid → quantity. It implements `GameIO` and reuses the 11-10 item-grid movement, because the
//! sell list is inferred to be the same two-column grid. That inference has never been confirmed
//! on hardware (the old code's known unsolved problem), so this fake is not evidence either.
//!
//! Corresponds to TypeScript `test/fixtures/skills/menu/fake-sell-menu.ts`.

use std::sync::Mutex;

use async_trait::async_trait;
use ffpr_io::types::{Fields, GameIO, GameIoError, Reply};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use super::item_menu::move_grid_cursor;
use super::menu_io::{FakeCall, MenuIoRecorder, expand_keys, reply_object};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FakeSellItem {
    pub name: String,
    pub count: i64,
    pub price: i64,
}

#[derive(Debug, Clone)]
pub struct FakeSellMenuOptions {
    pub items: Vec<FakeSellItem>,
    pub gil: i64,
    pub columns: usize,
}

impl Default for FakeSellMenuOptions {
    fn default() -> Self {
        Self {
            items: Vec::new(),
            gil: 1000,
            columns: 2,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SellStage {
    Command,
    List,
    Trade,
}

struct SellMenuState {
    items: Vec<FakeSellItem>,
    gil: i64,
    stage: SellStage,
    command_cursor: usize,
    list_cursor: usize,
    trade_count: i64,
}

pub struct FakeSellMenu {
    recorder: MenuIoRecorder,
    columns: usize,
    state: Mutex<SellMenuState>,
}

impl FakeSellMenu {
    pub fn new(options: FakeSellMenuOptions) -> Self {
        Self {
            recorder: MenuIoRecorder::new(),
            columns: options.columns,
            state: Mutex::new(SellMenuState {
                items: options.items,
                gil: options.gil,
                stage: SellStage::Command,
                command_cursor: 0,
                list_cursor: 0,
                trade_count: 1,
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

    pub fn items(&self) -> Vec<FakeSellItem> {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .items
            .clone()
    }

    pub fn gil(&self) -> i64 {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).gil
    }

    pub fn stage(&self) -> SellStage {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).stage
    }

    fn step(&self, state: &mut SellMenuState, key: &str) {
        if key == "Backspace" {
            state.stage = SellStage::Command;
            return;
        }
        match state.stage {
            SellStage::Command => {
                if key == "Down" {
                    state.command_cursor = 1.min(state.command_cursor + 1);
                }
                if key == "Up" {
                    state.command_cursor = state.command_cursor.saturating_sub(1);
                }
                if key == "Enter" && state.command_cursor == 1 {
                    state.stage = SellStage::List;
                }
            }
            SellStage::List => {
                state.list_cursor =
                    move_grid_cursor(state.list_cursor, key, state.items.len(), self.columns);
                if key == "Enter" {
                    state.trade_count = 1;
                    state.stage = SellStage::Trade;
                }
            }
            SellStage::Trade => {
                let most = state
                    .items
                    .get(state.list_cursor)
                    .map_or(1, |item| item.count);
                if key == "Right" {
                    state.trade_count = most.min(state.trade_count + 1);
                }
                if key == "Left" {
                    state.trade_count = 1.max(state.trade_count - 1);
                }
                if key == "Enter"
                    && let Some(item) = state.items.get_mut(state.list_cursor)
                {
                    let sold = state.trade_count.min(item.count);
                    item.count -= sold;
                    state.gil += sold * item.price;
                    state.stage = SellStage::Command;
                }
            }
        }
    }

    fn shop(&self, state: &SellMenuState) -> Value {
        let rows = if state.stage == SellStage::Command {
            Value::Null
        } else {
            Value::Array(self.rows(state))
        };
        let cursor = if rows.is_null() {
            Value::Null
        } else {
            json!(state.list_cursor)
        };
        let trade = if state.stage == SellStage::Trade {
            let item = state.items.get(state.list_cursor);
            json!({
                "count": state.trade_count,
                "max": item.map_or(1, |entry| entry.count),
                "price": item.map_or(0, |entry| entry.price),
            })
        } else {
            Value::Null
        };
        json!({
            "open": true,
            "state": if state.stage == SellStage::Command { "SelectCommand" } else { "SelectSellItem" },
            "commands": ["Buy", "Sell"],
            "commandCursor": state.command_cursor,
            "rows": rows,
            "cursor": cursor,
            "listCursor": cursor,
            "trade": trade,
        })
    }

    fn rows(&self, state: &SellMenuState) -> Vec<Value> {
        state
            .items
            .iter()
            .enumerate()
            .map(|(index, item)| {
                json!({
                    "name": format!("<IC_ITEM>{}", item.name),
                    "price": item.price.to_string(),
                    "have": item.count.to_string(),
                    "canSelect": item.count > 0,
                    "focus": index == state.list_cursor,
                })
            })
            .collect()
    }
}

#[async_trait]
impl GameIO for FakeSellMenu {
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
            "pos" => Ok(reply_object(json!({ "pos": { "state": "Player" } }))),
            "keys" => {
                for key in expand_keys(&fields) {
                    self.step(&mut state, &key);
                }
                Ok(reply_object(json!({ "ok": true })))
            }
            _ => Err(GameIoError::new(format!("假卖出菜单没有 op「{op}」"))),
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
            "shop" => Ok(reply_object(json!({ "shop": self.shop(&state) }))),
            "sample" => Ok(reply_object(
                json!({ "sample": { "user": { "gil": state.gil } } }),
            )),
            _ => Err(GameIoError::new(format!("假卖出菜单没有 query「{query}」"))),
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
