//! Offline shop screen (`docs/migration-plan.md` §2 principle 1 and §4; `docs/rust-plan.md` §2 R2).
//!
//! Corresponds to TypeScript `src/io/sim/shop.ts`. Reply fields and cursor states follow
//! `bridge/src/GameState.Menus.cs`: command and product lists stay visible together, `state` says
//! which one owns the keys, and the quantity window reports count/max/total price. Ordinary items,
//! weapons and armour are bought into the one [`super::GameState`] bag. Selling deliberately
//! reports that it is unimplemented because the real-machine sell flow was never confirmed.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use ffpr_data::{GameItemDetails, ItemKind, ShopDetails, ShopProductRow, item_by_id, shop_by_id};
use serde_json::{Map, Value, json};
use thiserror::Error;

use crate::types::Reply;

use super::repository::{GameRepository, SimRepositoryError};
use super::state::{GameState, SimStateError};
use super::types::{EquipmentSlot, GameScene, PartyMemberState};

const MAX_STACK: i64 = 99;

/// Errors returned by [`SimShop`] operations.
///
/// Chinese error messages match `src/io/sim/shop.ts` verbatim.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("{0}")]
pub struct SimShopError(pub String);

impl SimShopError {
    fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

impl From<SimStateError> for SimShopError {
    fn from(error: SimStateError) -> Self {
        Self(error.0)
    }
}

impl From<SimRepositoryError> for SimShopError {
    fn from(error: SimRepositoryError) -> Self {
        Self(error.0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ShopStage {
    Closed,
    Command,
    Products,
    Quantity,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ProductType {
    Item,
    Weapon,
    Armor,
    Magic,
    Ability,
}

impl ProductType {
    const fn as_str(self) -> &'static str {
        match self {
            Self::Item => "Item",
            Self::Weapon => "Weapon",
            Self::Armor => "Armor",
            Self::Magic => "Magic",
            Self::Ability => "Ability",
        }
    }
}

#[derive(Debug, Clone)]
struct Product {
    item: GameItemDetails,
    name: String,
    price: i64,
    product_type: ProductType,
}

type OnCloseCallback = Arc<dyn Fn() -> Result<(), String> + Send + Sync>;

struct SimShopInner {
    stage: ShopStage,
    shop: Option<ShopDetails>,
    products: Vec<Product>,
    command_cursor: usize,
    list_cursor: usize,
    count: i64,
}

impl SimShopInner {
    fn commands(&self) -> &'static [&'static str] {
        let kind = self
            .shop
            .as_ref()
            .and_then(|shop| shop.kind.as_deref())
            .unwrap_or("");
        if kind.contains("Magic") {
            &["Buy", "Back"]
        } else {
            &["Buy", "Sell", "Equipment", "Back"]
        }
    }

    fn close_locked(&mut self, state: &GameState) -> bool {
        if self.stage == ShopStage::Closed {
            return false;
        }
        self.stage = ShopStage::Closed;
        self.shop = None;
        self.products.clear();
        if state.snapshot().scene == GameScene::Shop {
            state.set_scene(GameScene::Free);
        }
        true
    }
}

/// Thread-safe handle to the offline shop screen.
///
/// Cloning shares the underlying mutable shop state (via `Arc<Mutex<_>>`). The mutex guard is
/// always released before invoking the `on_close` callback so `SimStory::after_shop` can safely
/// inspect or re-open the shop without deadlocking.
#[derive(Clone)]
pub struct SimShop {
    state: GameState,
    repository: GameRepository,
    on_close: OnCloseCallback,
    inner: Arc<Mutex<SimShopInner>>,
}

impl std::fmt::Debug for SimShop {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let inner = self.lock();
        formatter
            .debug_struct("SimShop")
            .field("stage", &inner.stage)
            .field("shop_id", &inner.shop.as_ref().map(|shop| shop.shop_id))
            .field("command_cursor", &inner.command_cursor)
            .field("list_cursor", &inner.list_cursor)
            .field("count", &inner.count)
            .finish()
    }
}

impl SimShop {
    /// Creates a closed shop bound to `state`, `repository`, and an infallible close callback.
    pub fn new<F>(state: GameState, repository: GameRepository, on_close: F) -> Self
    where
        F: Fn() + Send + Sync + 'static,
    {
        Self::with_fallible_on_close(state, repository, move || {
            on_close();
            Ok(())
        })
    }

    /// Creates a closed shop whose `on_close` callback may report a Chinese error (for example
    /// when `SimStory::after_shop` resumes a paused script that fails).
    pub fn with_fallible_on_close<F>(
        state: GameState,
        repository: GameRepository,
        on_close: F,
    ) -> Self
    where
        F: Fn() -> Result<(), String> + Send + Sync + 'static,
    {
        Self {
            state,
            repository,
            on_close: Arc::new(on_close),
            inner: Arc::new(Mutex::new(SimShopInner {
                stage: ShopStage::Closed,
                shop: None,
                products: Vec::new(),
                command_cursor: 0,
                list_cursor: 0,
                count: 1,
            })),
        }
    }

    fn lock(&self) -> MutexGuard<'_, SimShopInner> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    #[cfg(test)]
    pub(crate) fn release_probe(&self) -> impl Fn() -> bool + Send + Sync + use<> {
        let inner = Arc::downgrade(&self.inner);
        move || inner.upgrade().is_none()
    }

    /// Opens shop `shop_id` from offline game data and switches the scene to `GameScene::Shop`.
    pub fn open(&self, shop_id: i64) -> Result<(), SimShopError> {
        let found = shop_by_id(self.repository.game_data(), shop_id);
        let Some(shop) = found.value else {
            return Err(SimShopError::new(format!(
                "假游戏打不开商店：{}",
                found
                    .reason
                    .unwrap_or_else(|| format!("商店 {shop_id} 没有数据"))
            )));
        };
        let mut products = Vec::with_capacity(shop.products.len());
        for row in &shop.products {
            products.push(self.build_product(shop.shop_id, row)?);
        }
        let mut inner = self.lock();
        inner.shop = Some(shop);
        inner.products = products;
        inner.stage = ShopStage::Command;
        inner.command_cursor = 0;
        inner.list_cursor = 0;
        inner.count = 1;
        drop(inner);
        self.state.set_scene(GameScene::Shop);
        Ok(())
    }

    /// Processes key specs when the shop is open; returns `Ok(None)` while closed.
    pub fn keys_reply<S: AsRef<str>>(&self, keys: &[S]) -> Result<Option<Reply>, SimShopError> {
        if self.lock().stage == ShopStage::Closed {
            return Ok(None);
        }
        let expanded = expand_keys(keys)?;
        for key in expanded {
            let closed_now = self.apply_key(&key)?;
            if closed_now {
                (self.on_close)().map_err(SimShopError::new)?;
            }
        }
        Ok(Some(make_object([
            ("ok", json!(true)),
            ("sent", json!(keys.len())),
            ("via", json!("game")),
            ("error", Value::Null),
        ])))
    }

    /// Closes the shop and fires `on_close` when open; returns `Ok(None)` while closed.
    pub fn leave_reply(&self) -> Result<Option<Reply>, SimShopError> {
        let closed_now = {
            let mut inner = self.lock();
            if inner.stage == ShopStage::Closed {
                return Ok(None);
            }
            inner.close_locked(&self.state)
        };
        if closed_now {
            (self.on_close)().map_err(SimShopError::new)?;
        }
        Ok(Some(make_object([
            ("ok", json!(true)),
            ("presses", json!(1)),
            ("error", Value::Null),
        ])))
    }

    /// Builds the `query("shop")` reply payload matching `bridge/src/GameState.Menus.cs`.
    pub fn reply(&self) -> Result<Reply, SimShopError> {
        let inner = self.lock();
        if inner.stage == ShopStage::Closed || inner.shop.is_none() {
            return Ok(closed_shop());
        }
        let state_label = match inner.stage {
            ShopStage::Command => "SelectCommand",
            ShopStage::Products => "SelectProduct",
            ShopStage::Quantity => "SelectCount",
            ShopStage::Closed => return Ok(closed_shop()),
        };
        let commands: Vec<Value> = inner
            .commands()
            .iter()
            .map(|&command| json!(command))
            .collect();
        let command_cursor = if inner.stage == ShopStage::Command {
            json!(inner.command_cursor)
        } else {
            Value::Null
        };
        let products: Vec<Value> = inner
            .products
            .iter()
            .map(|entry| {
                Value::Object(make_object([
                    ("name", json!(entry.name)),
                    ("id", json!(entry.item.id)),
                    ("buy", json!(entry.price)),
                    ("type", json!(entry.product_type.as_str())),
                ]))
            })
            .collect();
        let highlighted = inner.products.get(inner.list_cursor);
        let party = match highlighted {
            None => Vec::new(),
            Some(product) => self.party_rows(product)?,
        };
        let rows: Vec<Value> = inner
            .products
            .iter()
            .enumerate()
            .map(|(index, entry)| {
                Value::Object(make_object([
                    ("name", json!(entry.name)),
                    ("price", json!(entry.price.to_string())),
                    ("have", json!(self.held(entry.item.id).to_string())),
                    ("canSelect", json!(self.maximum(entry) > 0)),
                    ("focus", json!(index == inner.list_cursor)),
                ]))
            })
            .collect();
        let trade = match highlighted {
            Some(product) if inner.stage == ShopStage::Quantity => Value::Object(make_object([
                ("count", json!(inner.count)),
                ("max", json!(self.maximum(product))),
                ("price", json!(product.price * inner.count)),
            ])),
            _ => Value::Null,
        };
        let shop = Value::Object(make_object([
            ("open", json!(true)),
            ("state", json!(state_label)),
            ("commands", Value::Array(commands)),
            ("commandCursor", command_cursor),
            ("products", Value::Array(products)),
            ("listCursor", json!(inner.list_cursor)),
            ("party", Value::Array(party)),
            ("rows", Value::Array(rows)),
            ("cursor", json!(inner.list_cursor)),
            ("trade", trade),
        ]));
        Ok(make_object([("ok", json!(true)), ("shop", shop)]))
    }

    fn build_product(&self, shop_id: i64, row: &ShopProductRow) -> Result<Product, SimShopError> {
        let (Some(item_id), Some(price)) = (row.item_id, row.price) else {
            return Err(SimShopError::new(format!(
                "假游戏商店 {shop_id} 有缺少道具号或价格的商品"
            )));
        };
        if price < 0 {
            return Err(SimShopError::new(format!(
                "假游戏商店 {shop_id} 有缺少道具号或价格的商品"
            )));
        }
        let found = item_by_id(self.repository.game_data(), item_id);
        let Some(item) = found.value else {
            return Err(SimShopError::new(format!(
                "假游戏商店商品读不到：{}",
                found.reason.unwrap_or_else(|| format!("道具 {item_id}"))
            )));
        };
        let Some(kind) = product_type(&item) else {
            return Err(SimShopError::new(format!(
                "假游戏商店不能出售非商品道具 {}",
                item.id
            )));
        };
        let name = row
            .name
            .clone()
            .or_else(|| item.names.zhc.clone())
            .or_else(|| item.names.en.clone())
            .or_else(|| item.names.ja.clone())
            .unwrap_or_else(|| format!("道具 {}", item.id));
        Ok(Product {
            item,
            name,
            price,
            product_type: kind,
        })
    }

    /// Applies one expanded key under the lock; returns `true` if the shop just closed.
    fn apply_key(&self, key: &str) -> Result<bool, SimShopError> {
        let mut inner = self.lock();
        if is_cancel_key(key) {
            return Ok(self.back_locked(&mut inner));
        }
        if is_direction_key(key) {
            self.direction_locked(&mut inner, key);
            return Ok(false);
        }
        if is_confirm_key(key) {
            return self.confirm_locked(&mut inner);
        }
        Err(SimShopError::new(format!("假游戏商店还不支持按键 {key}")))
    }

    fn direction_locked(&self, inner: &mut SimShopInner, key: &str) {
        let delta: isize = if key == "Down" || key == "Right" {
            1
        } else {
            -1
        };
        match inner.stage {
            ShopStage::Command => {
                inner.command_cursor =
                    move_cursor(inner.command_cursor, delta, inner.commands().len());
            }
            ShopStage::Products => {
                inner.list_cursor = move_cursor(inner.list_cursor, delta, inner.products.len());
            }
            ShopStage::Quantity => {
                let Some(product) = inner.products.get(inner.list_cursor) else {
                    return;
                };
                if key != "Left" && key != "Right" {
                    return;
                }
                let max = self.maximum(product);
                inner.count = move_cursor_i64(inner.count, delta as i64, max + 1).max(1);
            }
            ShopStage::Closed => {}
        }
    }

    fn confirm_locked(&self, inner: &mut SimShopInner) -> Result<bool, SimShopError> {
        match inner.stage {
            ShopStage::Command => self.confirm_command_locked(inner),
            ShopStage::Products => {
                let Some(product) = inner.products.get(inner.list_cursor) else {
                    return Ok(false);
                };
                if self.maximum(product) == 0 {
                    return Ok(false);
                }
                inner.count = 1;
                inner.stage = ShopStage::Quantity;
                Ok(false)
            }
            ShopStage::Quantity => {
                self.buy_locked(inner)?;
                Ok(false)
            }
            ShopStage::Closed => Ok(false),
        }
    }

    fn confirm_command_locked(&self, inner: &mut SimShopInner) -> Result<bool, SimShopError> {
        let command = inner.commands().get(inner.command_cursor).copied();
        match command {
            Some("Buy") => {
                inner.stage = ShopStage::Products;
                Ok(false)
            }
            Some("Sell") => Err(SimShopError::new("假游戏还没实现卖")),
            Some("Equipment") => Err(SimShopError::new("假游戏还没实现商店里的「Equipment」")),
            Some("Back") => Ok(inner.close_locked(&self.state)),
            _ => Err(SimShopError::new("假游戏商店命令光标越界")),
        }
    }

    fn buy_locked(&self, inner: &mut SimShopInner) -> Result<(), SimShopError> {
        let Some(product) = inner.products.get(inner.list_cursor) else {
            return Ok(());
        };
        let maximum = self.maximum(product);
        if maximum == 0 {
            inner.stage = ShopStage::Products;
            return Ok(());
        }
        let count = inner.count.min(maximum);
        self.state.remove_money(product.price * count)?;
        self.state.add_item(product.item.id, count)?;
        inner.count = 1;
        inner.stage = ShopStage::Products;
        Ok(())
    }

    fn back_locked(&self, inner: &mut SimShopInner) -> bool {
        match inner.stage {
            ShopStage::Command => inner.close_locked(&self.state),
            ShopStage::Products => {
                inner.stage = ShopStage::Command;
                false
            }
            ShopStage::Quantity => {
                inner.stage = ShopStage::Products;
                false
            }
            ShopStage::Closed => false,
        }
    }

    fn maximum(&self, product: &Product) -> i64 {
        if matches!(
            product.product_type,
            ProductType::Magic | ProductType::Ability
        ) {
            return 0;
        }
        let capacity = (MAX_STACK - self.held(product.item.id)).max(0);
        let affordable = if product.price == 0 {
            capacity
        } else {
            self.state.snapshot().money / product.price
        };
        capacity.min(affordable)
    }

    fn held(&self, item_id: i64) -> i64 {
        self.state
            .snapshot()
            .items
            .iter()
            .find(|stack| stack.item_id == item_id)
            .map_or(0, |stack| stack.count)
    }

    fn party_rows(&self, product: &Product) -> Result<Vec<Value>, SimShopError> {
        if !matches!(
            product.product_type,
            ProductType::Weapon | ProductType::Armor
        ) {
            return Ok(Vec::new());
        }
        let definition = self.repository.equipment_definition(product.item.id)?;
        let snapshot = self.state.snapshot();
        let mut rows = Vec::with_capacity(snapshot.party.len());
        for member in &snapshot.party {
            let can_equip = self.repository.can_equip(member, &definition)?;
            let equipped = is_equipped(member, product.item.id);
            let current_power = equipped_power(&self.repository, member, &definition.slots)?;
            rows.push(Value::Object(make_object([
                ("name", json!(member.name)),
                ("canEquip", json!(can_equip)),
                (
                    "up",
                    json!(can_equip && !equipped && definition.power > current_power),
                ),
                (
                    "down",
                    json!(can_equip && !equipped && definition.power < current_power),
                ),
                ("equipped", json!(equipped)),
            ])));
        }
        Ok(rows)
    }
}

fn is_confirm_key(key: &str) -> bool {
    matches!(key, "Enter" | "TextEnter")
}

fn is_cancel_key(key: &str) -> bool {
    matches!(key, "Backspace" | "Escape" | "Cancel")
}

fn is_direction_key(key: &str) -> bool {
    matches!(key, "Up" | "Down" | "Left" | "Right")
}

const fn product_type(item: &GameItemDetails) -> Option<ProductType> {
    match item.kind {
        ItemKind::Item => Some(ProductType::Item),
        ItemKind::Weapon => Some(ProductType::Weapon),
        ItemKind::Armor => Some(ProductType::Armor),
        ItemKind::Magic => Some(ProductType::Magic),
        ItemKind::Command => Some(ProductType::Ability),
        ItemKind::Gil | ItemKind::Other => None,
    }
}

fn is_equipped(member: &PartyMemberState, item_id: i64) -> bool {
    member
        .equipment
        .as_deref()
        .is_some_and(|equipment| equipment.iter().any(|item| item.item_id == item_id))
}

fn equipped_power(
    repository: &GameRepository,
    member: &PartyMemberState,
    slots: &[EquipmentSlot],
) -> Result<i64, SimRepositoryError> {
    let mut power = 0;
    for equipped in member.equipment.as_deref().unwrap_or(&[]) {
        if !slots.contains(&equipped.slot) {
            continue;
        }
        power = power.max(repository.equipment_definition(equipped.item_id)?.power);
    }
    Ok(power)
}

fn expand_keys<S: AsRef<str>>(keys: &[S]) -> Result<Vec<String>, SimShopError> {
    let mut expanded = Vec::new();
    for raw in keys {
        let spec = raw.as_ref();
        let (name, count) = parse_key_spec(spec)?;
        for _ in 0..count {
            expanded.push(name.to_owned());
        }
    }
    Ok(expanded)
}

/// Mirrors `/^([^:*]+)(?::\d+)?(?:\*(\d+))?$/` from `src/io/sim/shop.ts`.
fn parse_key_spec(spec: &str) -> Result<(&str, usize), SimShopError> {
    let bad_format = || SimShopError::new(format!("假游戏商店读不懂按键 {spec}"));
    let split_at = spec.find([':', '*']).unwrap_or(spec.len());
    let name = &spec[..split_at];
    if name.is_empty() {
        return Err(bad_format());
    }
    let mut rest = &spec[split_at..];
    if let Some(after_colon) = rest.strip_prefix(':') {
        let digits = after_colon.bytes().take_while(u8::is_ascii_digit).count();
        if digits == 0 {
            return Err(bad_format());
        }
        rest = &after_colon[digits..];
    }
    let count = if let Some(after_star) = rest.strip_prefix('*') {
        let digits = after_star.bytes().take_while(u8::is_ascii_digit).count();
        if digits == 0 || digits != after_star.len() {
            return Err(bad_format());
        }
        let parsed = after_star
            .parse::<usize>()
            .map_err(|_| SimShopError::new(format!("假游戏商店按键次数不对：{spec}")))?;
        if parsed < 1 {
            return Err(SimShopError::new(format!("假游戏商店按键次数不对：{spec}")));
        }
        parsed
    } else if !rest.is_empty() {
        return Err(bad_format());
    } else {
        1
    };
    Ok((name, count))
}

fn move_cursor(current: usize, delta: isize, length: usize) -> usize {
    if length == 0 {
        return current;
    }
    let next = (current as isize + delta).clamp(0, (length - 1) as isize);
    next as usize
}

fn move_cursor_i64(current: i64, delta: i64, length: i64) -> i64 {
    if length <= 0 {
        return current;
    }
    (current + delta).clamp(0, length - 1)
}

fn make_object<const N: usize>(entries: [(&'static str, Value); N]) -> Map<String, Value> {
    let mut map = Map::with_capacity(N);
    for (key, value) in entries {
        map.insert(key.to_owned(), value);
    }
    map
}

fn closed_shop() -> Reply {
    let shop = Value::Object(make_object([
        ("open", json!(false)),
        ("state", Value::Null),
        ("commands", json!([])),
        ("commandCursor", Value::Null),
        ("products", json!([])),
        ("listCursor", Value::Null),
        ("party", json!([])),
        ("rows", Value::Null),
        ("cursor", Value::Null),
        ("trade", Value::Null),
    ]));
    make_object([("ok", json!(true)), ("shop", shop)])
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use serde_json::Value;

    use crate::replies::parse_shop;
    use crate::sim::testing::{FieldStateOptions, repository_and_data, state_at};
    use crate::sim::types::GameScene;

    use super::SimShop;

    // --- Ported from test/io/sim/menus.test.ts (SimShop unit portion) ---

    #[test]
    fn closed_shop_reports_real_closed_shape_and_ignores_keys() {
        let (repository, _) = repository_and_data();
        let state = state_at(5, [1, 1], FieldStateOptions::default());
        let shop = SimShop::new(state, repository, || {});

        let reply = shop.reply().expect("closed reply");
        let shop_keys: Vec<&str> = reply["shop"]
            .as_object()
            .expect("shop object")
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(
            shop_keys,
            vec![
                "open",
                "state",
                "commands",
                "commandCursor",
                "products",
                "listCursor",
                "party",
                "rows",
                "cursor",
                "trade",
            ]
        );
        let parsed = parse_shop(&Value::Object(reply)).expect("parse closed shop");
        assert!(!parsed.open);
        assert_eq!(shop.keys_reply(&["Enter"]).expect("closed keys"), None);
        assert_eq!(shop.leave_reply().expect("closed leave"), None);
    }

    #[test]
    fn buying_two_items_spends_gil_fills_bag_and_returns_to_product_list() {
        let (repository, _) = repository_and_data();
        let state = state_at(2, [3, 2], FieldStateOptions::default());
        let shop = SimShop::new(state.clone(), repository, || {});

        shop.open(100).expect("open shop 100");
        assert_eq!(state.snapshot().scene, GameScene::Shop);

        let opened_raw = shop.reply().expect("open reply");
        let opened = parse_shop(&Value::Object(opened_raw)).expect("parse open shop");
        assert!(opened.open);
        assert_eq!(opened.state.as_deref(), Some("SelectCommand"));
        assert_eq!(opened.commands, vec!["Buy", "Sell", "Equipment", "Back"]);
        assert_eq!(opened.products.len(), 1);
        assert_eq!(opened.products[0].id, Some(10));
        assert_eq!(opened.products[0].name.as_deref(), Some("测试药水"));
        assert_eq!(opened.products[0].buy, Some(30));
        assert_eq!(opened.products[0].r#type.as_deref(), Some("Item"));

        // Enter Buy -> Enter product -> Right to count 2 -> check quantity window -> Enter to buy.
        shop.keys_reply(&["Enter", "Enter", "Right"])
            .expect("select count 2");
        let quantity = parse_shop(&Value::Object(shop.reply().expect("quantity reply")))
            .expect("parse quantity");
        assert_eq!(quantity.state.as_deref(), Some("SelectCount"));
        let trade = quantity.trade.expect("trade window");
        assert_eq!(trade.count, Some(2));
        assert_eq!(trade.max, Some(3));
        assert_eq!(trade.price, Some(60));

        shop.keys_reply(&["Enter"]).expect("confirm purchase");
        assert_eq!(state.snapshot().money, 40);
        assert_eq!(
            state
                .snapshot()
                .items
                .iter()
                .find(|item| item.item_id == 10)
                .map(|item| item.count),
            Some(2)
        );
        let after = parse_shop(&Value::Object(shop.reply().expect("after reply")))
            .expect("parse after shop");
        assert_eq!(after.state.as_deref(), Some("SelectProduct"));
        assert_eq!(after.trade, None);
    }

    #[test]
    fn a_full_stack_cannot_open_the_quantity_window_or_take_more_money() {
        let (repository, _) = repository_and_data();
        let state = state_at(2, [3, 2], FieldStateOptions::default());
        let shop = SimShop::new(state.clone(), repository, || {});

        shop.open(100).expect("open shop 100");
        state.add_item(10, 99).expect("fill stack");
        shop.keys_reply(&["Enter", "Enter"])
            .expect("try open count");

        assert_eq!(state.snapshot().money, 100);
        assert_eq!(
            state
                .snapshot()
                .items
                .iter()
                .find(|item| item.item_id == 10)
                .map(|item| item.count),
            Some(99)
        );
        let parsed = parse_shop(&Value::Object(shop.reply().expect("reply"))).expect("parse");
        assert_eq!(parsed.state.as_deref(), Some("SelectProduct"));
        assert_eq!(parsed.trade, None);
        assert_eq!(
            parsed.rows.as_ref().map(|rows| rows[0].can_select),
            Some(false)
        );
    }

    #[test]
    fn selling_reports_unimplemented_error_without_changing_money_or_items() {
        let (repository, _) = repository_and_data();
        let state = state_at(2, [3, 2], FieldStateOptions::default());
        state.add_item(10, 1).expect("add item");
        let shop = SimShop::new(state.clone(), repository, || {});

        shop.open(100).expect("open shop 100");
        let err = shop
            .keys_reply(&["Down", "Enter"])
            .expect_err("sell should fail");
        assert!(err.to_string().contains("假游戏还没实现卖"), "{err}");
        assert_eq!(state.snapshot().money, 100);
        assert_eq!(
            state
                .snapshot()
                .items
                .iter()
                .find(|item| item.item_id == 10)
                .map(|item| item.count),
            Some(1)
        );
    }

    #[test]
    fn leaving_or_closing_shop_resets_scene_and_invokes_on_close_after_releasing_lock() {
        let (repository, _) = repository_and_data();
        let state = state_at(2, [3, 2], FieldStateOptions::default());
        let closes = Arc::new(AtomicUsize::new(0));
        let closes_clone = Arc::clone(&closes);
        let shop = SimShop::new(state.clone(), repository, move || {
            closes_clone.fetch_add(1, Ordering::SeqCst);
        });

        shop.open(100).expect("open shop");
        let leave = shop
            .leave_reply()
            .expect("leave ok")
            .expect("leave reply when open");
        assert_eq!(leave["presses"], 1);
        assert_eq!(state.snapshot().scene, GameScene::Free);
        assert_eq!(closes.load(Ordering::SeqCst), 1);
        assert!(
            !parse_shop(&Value::Object(shop.reply().expect("reply")))
                .expect("parse")
                .open
        );
    }

    #[test]
    fn open_shop_reply_preserves_ts_key_orders_and_rejects_bad_key_specs() {
        let (repository, _) = repository_and_data();
        let state = state_at(2, [3, 2], FieldStateOptions::default());
        let shop = SimShop::new(state, repository, || {});

        shop.open(100).expect("open shop 100");
        shop.keys_reply(&["Enter", "Enter:120"])
            .expect("open quantity window with duration spec");
        let raw = shop.reply().expect("reply");
        let product_keys: Vec<&str> = raw["shop"]["products"][0]
            .as_object()
            .expect("product obj")
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(product_keys, vec!["name", "id", "buy", "type"]);
        let row_keys: Vec<&str> = raw["shop"]["rows"][0]
            .as_object()
            .expect("row obj")
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(
            row_keys,
            vec!["name", "price", "have", "canSelect", "focus"]
        );
        let trade_keys: Vec<&str> = raw["shop"]["trade"]
            .as_object()
            .expect("trade obj")
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(trade_keys, vec!["count", "max", "price"]);

        let bad_count = shop
            .keys_reply(&["Right*0"])
            .expect_err("zero count rejected");
        assert!(
            bad_count.to_string().contains("按键次数不对"),
            "{bad_count}"
        );
        let bad_spec = shop
            .keys_reply(&["Right*"])
            .expect_err("malformed spec rejected");
        assert!(bad_spec.to_string().contains("读不懂按键"), "{bad_spec}");
    }
}
