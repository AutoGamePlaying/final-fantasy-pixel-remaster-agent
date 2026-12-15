//! Unit tests ported from `test/skills/menu/shop.test.ts`.

use std::sync::Mutex;

use async_trait::async_trait;
use ffpr_io::replies::ShopPartyRow;
use ffpr_io::types::{Fields, GameIO, GameIoError, Reply};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use crate::menu::context::menu_context;
use crate::menu::shop::{buy, find_row, gear_report, sell, who_can};
use crate::testing::menu_io::{MenuIoRecorder, expand_keys, key_list, reply_object};
use crate::testing::sell_menu::{FakeSellItem, FakeSellMenu, FakeSellMenuOptions, SellStage};

#[test]
fn who_can_wear_it_from_the_shops_marks() {
    let rows = vec![
        ShopPartyRow {
            name: Some("角色甲".to_owned()),
            can_equip: true,
            up: true,
            down: false,
            equipped: false,
        },
        ShopPartyRow {
            name: Some("角色乙".to_owned()),
            can_equip: true,
            up: false,
            down: false,
            equipped: true,
        },
        ShopPartyRow {
            name: Some("角色丙".to_owned()),
            can_equip: false,
            up: false,
            down: false,
            equipped: false,
        },
        ShopPartyRow {
            name: Some("角色丁".to_owned()),
            can_equip: true,
            up: false,
            down: true,
            equipped: false,
        },
        ShopPartyRow {
            name: Some("角色戊".to_owned()),
            can_equip: true,
            up: false,
            down: false,
            equipped: false,
        },
    ];
    assert_eq!(
        who_can(&rows),
        "角色甲 更强、角色乙 已经装着、角色丙 不能装备、角色丁 更弱、角色戊 差不多"
    );
}

#[tokio::test]
async fn sell_reaches_a_right_column_item_on_the_two_column_sell_grid() {
    let world = FakeSellMenu::new(FakeSellMenuOptions {
        items: vec![
            FakeSellItem {
                name: "测试回复药".to_owned(),
                count: 2,
                price: 10,
            },
            FakeSellItem {
                name: "测试斗篷".to_owned(),
                count: 1,
                price: 100,
            },
            FakeSellItem {
                name: "测试皮帽".to_owned(),
                count: 1,
                price: 50,
            },
            FakeSellItem {
                name: "测试铠甲".to_owned(),
                count: 1,
                price: 400,
            },
        ],
        gil: 1000,
        columns: 2,
    });
    let cancel = CancellationToken::new();
    assert_eq!(
        sell(&world, "测试铠甲", Some(1), &cancel)
            .await
            .expect("sell"),
        "卖了「测试铠甲」×1,得到 400,现在 1400"
    );
    assert_eq!(world.items()[3].count, 0);
    assert_eq!(
        world.keys(),
        vec![
            vec!["Down*1"],
            vec!["Enter"],
            vec!["Down"],
            vec!["Right"],
            vec!["Enter"],
            vec!["Enter"],
        ]
    );
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum BuyStage {
    Command,
    Product,
    Trade,
}

struct BuyShopState {
    party: Vec<ShopPartyRow>,
    gil: i64,
    stage: BuyStage,
    command_cursor: usize,
    trade_count: i64,
}

struct FakeBuyShop {
    recorder: MenuIoRecorder,
    state: Mutex<BuyShopState>,
}

impl FakeBuyShop {
    fn new() -> Self {
        Self {
            recorder: MenuIoRecorder::new(),
            state: Mutex::new(BuyShopState {
                party: vec![
                    ShopPartyRow {
                        name: Some("角色甲".to_owned()),
                        can_equip: true,
                        up: true,
                        down: false,
                        equipped: false,
                    },
                    ShopPartyRow {
                        name: Some("角色乙".to_owned()),
                        can_equip: true,
                        up: false,
                        down: false,
                        equipped: true,
                    },
                    ShopPartyRow {
                        name: Some("角色丙".to_owned()),
                        can_equip: false,
                        up: false,
                        down: false,
                        equipped: false,
                    },
                    ShopPartyRow {
                        name: Some("角色丁".to_owned()),
                        can_equip: true,
                        up: true,
                        down: false,
                        equipped: false,
                    },
                ],
                gil: 5000,
                stage: BuyStage::Command,
                command_cursor: 0,
                trade_count: 1,
            }),
        }
    }

    fn gil(&self) -> i64 {
        self.state.lock().expect("lock").gil
    }

    fn step(state: &mut BuyShopState, key: &str) {
        if key == "Backspace" {
            state.stage = BuyStage::Command;
            return;
        }
        match state.stage {
            BuyStage::Command => {
                if key == "Down" {
                    state.command_cursor = 1.min(state.command_cursor + 1);
                }
                if key == "Up" {
                    state.command_cursor = state.command_cursor.saturating_sub(1);
                }
                if key == "Enter" && state.command_cursor == 0 {
                    state.stage = BuyStage::Product;
                }
            }
            BuyStage::Product => {
                if key == "Enter" {
                    state.trade_count = 1;
                    state.stage = BuyStage::Trade;
                }
            }
            BuyStage::Trade => {
                if key == "Right" {
                    state.trade_count = 4.min(state.trade_count + 1);
                }
                if key == "Left" {
                    state.trade_count = 1.max(state.trade_count - 1);
                }
                if key == "Enter" {
                    state.gil -= state.trade_count * 350;
                    state.stage = BuyStage::Product;
                }
            }
        }
    }

    fn products() -> Value {
        json!([{ "name": "<IC_HEAD>测试头盔", "buy": 350, "type": "Armor" }])
    }

    fn shop(&self, state: &BuyShopState) -> Value {
        json!({
            "open": true,
            "state": if state.stage == BuyStage::Command { "SelectCommand" } else { "SelectProduct" },
            "commands": ["Buy", "Sell"],
            "commandCursor": state.command_cursor,
            "products": Self::products(),
            "party": state.party,
            "rows": if state.stage == BuyStage::Command { Value::Null } else { json!([]) },
            "cursor": Value::Null,
            "listCursor": if state.stage == BuyStage::Command { Value::Null } else { json!(0) },
            "trade": if state.stage == BuyStage::Trade {
                json!({ "count": state.trade_count, "max": 4, "price": 350 })
            } else {
                Value::Null
            },
        })
    }
}

#[async_trait]
impl GameIO for FakeBuyShop {
    async fn send(
        &self,
        op: &str,
        fields: Option<Fields>,
        _wait_ms: Option<u64>,
        _cancellation: &CancellationToken,
    ) -> Result<Reply, GameIoError> {
        let fields = fields.unwrap_or_default();
        self.recorder.record_send(op, &fields);
        let mut state = self.state.lock().expect("lock");
        match op {
            "pos" => Ok(reply_object(json!({ "pos": { "state": "Player" } }))),
            "keys" => {
                for key in key_list(&fields) {
                    Self::step(&mut state, &key);
                }
                Ok(reply_object(json!({ "ok": true })))
            }
            _ => Err(GameIoError::new(format!("假商店没有 op「{op}」"))),
        }
    }

    async fn query(
        &self,
        query: &str,
        fields: Option<Fields>,
        _cancellation: &CancellationToken,
    ) -> Result<Reply, GameIoError> {
        self.recorder
            .record_query(query, &fields.unwrap_or_default());
        let state = self.state.lock().expect("lock");
        match query {
            "shop" => Ok(reply_object(json!({ "shop": self.shop(&state) }))),
            "sample" => Ok(reply_object(
                json!({ "sample": { "user": { "gil": state.gil } } }),
            )),
            _ => Err(GameIoError::new(format!("假商店没有 query「{query}」"))),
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

#[tokio::test]
async fn buy_only_takes_as_many_pieces_as_members_it_helps() {
    let world = FakeBuyShop::new();
    let cancel = CancellationToken::new();
    assert_eq!(
        buy(&world, "测试头盔", Some(4), &cancel)
            .await
            .expect("buy"),
        "买了「测试头盔」×2,花了 700,剩 4300(只买 2 件:用得上的只有 角色甲、角色丁)"
    );
    assert_eq!(world.gil(), 4300);
}

#[tokio::test]
async fn buy_refuses_gear_nobody_can_use() {
    let world = FakeBuyShop::new();
    {
        let mut state = world.state.lock().expect("lock");
        state.party[0].up = false;
        state.party[3].up = false;
    }
    let cancel = CancellationToken::new();
    let error = buy(&world, "测试头盔", Some(4), &cancel)
        .await
        .expect_err("must reject");
    assert!(
        error.to_string().contains("没有人用得上"),
        "unexpected error: {error}"
    );
    assert_eq!(world.gil(), 5000);
}

#[tokio::test]
async fn buy_refuses_when_the_money_is_short() {
    let world = FakeBuyShop::new();
    world.state.lock().expect("lock").gil = 100;
    let cancel = CancellationToken::new();
    let error = buy(&world, "测试头盔", Some(1), &cancel)
        .await
        .expect_err("must reject");
    assert!(
        error.to_string().contains("钱不够"),
        "unexpected error: {error}"
    );
}

#[tokio::test]
async fn gear_report_lists_every_weapon_and_armour_with_the_shops_marks() {
    let world = FakeBuyShop::new();
    let cancel = CancellationToken::new();
    assert_eq!(
        gear_report(&world, &cancel).await.expect("gear_report"),
        "测试头盔 350 金币:角色甲 更强、角色乙 已经装着、角色丙 不能装备、角色丁 更强"
    );
}

struct NoSell {
    inner: FakeBuyShop,
}

#[async_trait]
impl GameIO for NoSell {
    async fn send(
        &self,
        op: &str,
        fields: Option<Fields>,
        wait_ms: Option<u64>,
        cancellation: &CancellationToken,
    ) -> Result<Reply, GameIoError> {
        self.inner.send(op, fields, wait_ms, cancellation).await
    }

    async fn query(
        &self,
        query: &str,
        fields: Option<Fields>,
        cancellation: &CancellationToken,
    ) -> Result<Reply, GameIoError> {
        if query != "shop" {
            return self.inner.query(query, fields, cancellation).await;
        }
        self.inner
            .recorder
            .record_query(query, &fields.unwrap_or_default());
        Ok(reply_object(json!({
            "shop": {
                "open": true,
                "state": "SelectCommand",
                "commands": ["Buy"],
                "commandCursor": 0,
                "products": FakeBuyShop::products(),
            }
        })))
    }

    async fn run_ps(
        &self,
        script: &str,
        cancellation: &CancellationToken,
    ) -> Result<String, GameIoError> {
        self.inner.run_ps(script, cancellation).await
    }

    async fn sleep(&self, ms: u64, cancellation: &CancellationToken) -> Result<(), GameIoError> {
        self.inner.sleep(ms, cancellation).await
    }

    fn now(&self) -> f64 {
        self.inner.now()
    }
}

#[tokio::test]
async fn sell_says_a_shop_without_a_sell_command_does_not_buy() {
    let world = NoSell {
        inner: FakeBuyShop::new(),
    };
    let cancel = CancellationToken::new();
    let error = sell(&world, "测试铠甲", Some(1), &cancel)
        .await
        .expect_err("must reject");
    assert!(
        error.to_string().contains("没有「卖出」"),
        "unexpected error: {error}"
    );
}

struct ScrollShopState {
    cursor_at: usize,
    window_start: usize,
}

/// A four-row scrolling window over eight items, for the sell-list search path.
struct FakeScrollShop {
    recorder: MenuIoRecorder,
    names: Vec<&'static str>,
    state: Mutex<ScrollShopState>,
}

impl FakeScrollShop {
    fn new() -> Self {
        Self {
            recorder: MenuIoRecorder::new(),
            names: vec![
                "测试短剑",
                "测试长剑",
                "测试盾",
                "测试斗篷",
                "测试皮帽",
                "测试头盔",
                "测试铠甲",
                "测试戒指",
            ],
            state: Mutex::new(ScrollShopState {
                cursor_at: 0,
                window_start: 0,
            }),
        }
    }

    fn press(&self, state: &mut ScrollShopState, key: &str) {
        if key == "Down" {
            state.cursor_at = (self.names.len() - 1).min(state.cursor_at + 1);
        }
        if key == "Up" {
            state.cursor_at = state.cursor_at.saturating_sub(1);
        }
        if state.cursor_at < state.window_start {
            state.window_start = state.cursor_at;
        }
        if state.cursor_at >= state.window_start + 4 {
            state.window_start = state.cursor_at - 3;
        }
    }
}

#[async_trait]
impl GameIO for FakeScrollShop {
    async fn send(
        &self,
        op: &str,
        fields: Option<Fields>,
        _wait_ms: Option<u64>,
        _cancellation: &CancellationToken,
    ) -> Result<Reply, GameIoError> {
        let fields = fields.unwrap_or_default();
        self.recorder.record_send(op, &fields);
        if op == "keys" {
            let mut state = self.state.lock().expect("lock");
            for key in expand_keys(&fields) {
                self.press(&mut state, &key);
            }
            return Ok(reply_object(json!({ "ok": true })));
        }
        Err(GameIoError::new(format!("滚动假商店没有 op「{op}」")))
    }

    async fn query(
        &self,
        query: &str,
        fields: Option<Fields>,
        _cancellation: &CancellationToken,
    ) -> Result<Reply, GameIoError> {
        self.recorder
            .record_query(query, &fields.unwrap_or_default());
        if query != "shop" {
            return Err(GameIoError::new(format!("滚动假商店没有 query「{query}」")));
        }
        let state = self.state.lock().expect("lock");
        let end = self.names.len().min(state.window_start + 4);
        let rows: Vec<Value> = self.names[state.window_start..end]
            .iter()
            .enumerate()
            .map(|(index, name)| {
                json!({
                    "name": format!("<IC_ITEM>{name}"),
                    "canSelect": true,
                    "focus": state.window_start + index == state.cursor_at,
                })
            })
            .collect();
        Ok(reply_object(json!({
            "shop": {
                "open": true,
                "state": "SelectSellItem",
                "rows": rows,
                "cursor": state.cursor_at - state.window_start,
                "listCursor": state.cursor_at,
            }
        })))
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

#[tokio::test]
async fn find_row_scrolls_the_drawn_sell_list_to_a_late_item() {
    let world = FakeScrollShop::new();
    let cancel = CancellationToken::new();
    let row = find_row(&menu_context(&world, &cancel), "测试铠甲", Some(40))
        .await
        .expect("find_row");
    assert_eq!(row.and_then(|r| r.name).as_deref(), Some("测试铠甲"));
}

#[tokio::test]
async fn find_row_returns_null_when_the_bag_has_no_such_item() {
    let world = FakeScrollShop::new();
    let cancel = CancellationToken::new();
    assert_eq!(
        find_row(&menu_context(&world, &cancel), "没有的东西", Some(80))
            .await
            .expect("find_row"),
        None
    );
}

/// A sell list that reports `rows: null` for the first frames after Sell is pressed.
struct SlowSellMenu {
    inner: FakeSellMenu,
    null_frames: Mutex<usize>,
}

impl SlowSellMenu {
    fn new(options: FakeSellMenuOptions, null_frames: usize) -> Self {
        Self {
            inner: FakeSellMenu::new(options),
            null_frames: Mutex::new(null_frames),
        }
    }
}

#[async_trait]
impl GameIO for SlowSellMenu {
    async fn send(
        &self,
        op: &str,
        fields: Option<Fields>,
        wait_ms: Option<u64>,
        cancellation: &CancellationToken,
    ) -> Result<Reply, GameIoError> {
        self.inner.send(op, fields, wait_ms, cancellation).await
    }

    async fn query(
        &self,
        query: &str,
        fields: Option<Fields>,
        cancellation: &CancellationToken,
    ) -> Result<Reply, GameIoError> {
        let mut reply = self.inner.query(query, fields, cancellation).await?;
        let mut frames = self.null_frames.lock().expect("lock");
        if query != "shop" || self.inner.stage() != SellStage::List || *frames == 0 {
            return Ok(reply);
        }
        *frames -= 1;
        if let Some(Value::Object(shop)) = reply.get_mut("shop") {
            shop.insert("rows".to_owned(), Value::Null);
            shop.insert("cursor".to_owned(), Value::Null);
            shop.insert("listCursor".to_owned(), Value::Null);
        }
        Ok(reply)
    }

    async fn run_ps(
        &self,
        script: &str,
        cancellation: &CancellationToken,
    ) -> Result<String, GameIoError> {
        self.inner.run_ps(script, cancellation).await
    }

    async fn sleep(&self, ms: u64, cancellation: &CancellationToken) -> Result<(), GameIoError> {
        self.inner.sleep(ms, cancellation).await
    }

    fn now(&self) -> f64 {
        self.inner.now()
    }
}

#[tokio::test]
async fn sell_waits_for_the_drawn_rows_instead_of_calling_an_old_bridge() {
    let world = SlowSellMenu::new(
        FakeSellMenuOptions {
            items: vec![FakeSellItem {
                name: "测试铠甲".to_owned(),
                count: 1,
                price: 400,
            }],
            gil: 1000,
            columns: 2,
        },
        1,
    );
    let cancel = CancellationToken::new();
    assert_eq!(
        sell(&world, "测试铠甲", Some(1), &cancel)
            .await
            .expect("sell"),
        "卖了「测试铠甲」×1,得到 400,现在 1400"
    );
    assert_eq!(world.inner.items()[0].count, 0);
}

#[tokio::test]
async fn sell_reports_a_list_that_never_gets_rows_without_guessing_a_version() {
    let world = SlowSellMenu::new(
        FakeSellMenuOptions {
            items: vec![FakeSellItem {
                name: "测试铠甲".to_owned(),
                count: 1,
                price: 400,
            }],
            gil: 1000,
            columns: 2,
        },
        999,
    );
    let cancel = CancellationToken::new();
    let error = sell(&world, "测试铠甲", Some(1), &cancel)
        .await
        .expect_err("must reject");
    let message = error.to_string();
    assert!(
        message.contains("卖出列表还没画出来") && !message.contains("0.7.3"),
        "unexpected error: {message}"
    );
}
