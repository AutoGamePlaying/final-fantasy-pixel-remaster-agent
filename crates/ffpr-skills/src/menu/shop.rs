//! Buying and selling in an open shop, checked against the shop the typed client reads.
//!
//! The known unsolved problem is kept as it was: selling has never succeeded on the real machine.
//! The sell list is inferred to be the same two-column grid as the field item list, so `find_row`
//! uses `steer_grid_list` once the item is on screen, but this was never confirmed on hardware;
//! do not treat a passing fake as proof.
//!
//! Corresponds to TypeScript `src/skills/menu/shop.ts` (`docs/migration-plan.md` §6 M5).

use ffpr_io::client::KeysOptions;
use ffpr_io::replies::{Shop, ShopPartyRow, ShopRow};
use ffpr_io::types::GameIO;
use tokio_util::sync::CancellationToken;

use super::context::{MenuContext, MenuError, menu_context, press};
use super::cursor::{move_cursor, pick};
use super::format::show;
use super::menu::{GridListState, steer_grid_list};

/// Product types worn by someone.
pub const GEAR: &[&str] = &["Weapon", "Armor"];

fn is_gear(kind: Option<&str>) -> bool {
    kind.is_some_and(|value| GEAR.contains(&value))
}

/// Reads the current `query("shop")` reply.
pub async fn shop_state(context: &MenuContext<'_>) -> Result<Shop, MenuError> {
    context.shop().await
}

/// The members' marks for the highlighted product, once the shop has drawn them.
pub async fn wait_party(
    context: &MenuContext<'_>,
    seconds: Option<f64>,
) -> Result<Option<Vec<ShopPartyRow>>, MenuError> {
    let seconds = seconds.unwrap_or(1.0);
    let deadline = context.now() + seconds * 1000.0;
    let mut rows: Option<Vec<ShopPartyRow>> = None;
    while context.now() < deadline {
        let current = shop_state(context).await?.party;
        if !current.is_empty() {
            return Ok(Some(current));
        }
        rows = Some(current);
        context.sleep(150).await?;
    }
    Ok(rows)
}

/// Format who-can-equip summary (e.g. `角色甲 更强、角色乙 已经装着、角色丙 不能装备`) from shop
/// marks.
pub fn who_can(rows: &[ShopPartyRow]) -> String {
    rows.iter()
        .map(|row| {
            let mark = if !row.can_equip {
                "不能装备"
            } else if row.equipped {
                "已经装着"
            } else if row.up {
                "更强"
            } else if row.down {
                "更弱"
            } else {
                "差不多"
            };
            format!("{} {mark}", row.name.as_deref().unwrap_or(""))
        })
        .collect::<Vec<_>>()
        .join("、")
}

/// Every weapon and piece of armour in the open shop, with who can wear it and who would be
/// stronger, read off the shop as each one is highlighted.
pub async fn gear_report(io: &dyn GameIO, cancel: &CancellationToken) -> Result<String, MenuError> {
    let context = menu_context(io, cancel);
    let shop = shop_state(&context).await?;
    if !shop.open {
        return Err(MenuError::failed("商店没有打开:先和店员说话"));
    }
    let Some(shop) = open_products(&context, &shop).await? else {
        return Err(MenuError::failed("没能打开购买列表"));
    };
    let mut lines: Vec<String> = Vec::new();
    let mut at = shop.list_cursor.unwrap_or(0);
    for (i, product) in shop.products.iter().enumerate() {
        if !is_gear(product.r#type.as_deref()) {
            continue;
        }
        move_cursor(&context, at, i as i64).await?;
        at = i as i64;
        let rows = wait_party(&context, None).await?;
        let Some(rows) = rows.filter(|list| !list.is_empty()) else {
            return Err(MenuError::failed("桥插件读不到谁能装备"));
        };
        lines.push(format!(
            "{} {} 金币:{}",
            product.name.as_deref().unwrap_or(""),
            show(&product.buy),
            who_can(&rows)
        ));
    }
    if lines.is_empty() {
        Ok("这家店没有武器和防具".to_owned())
    } else {
        Ok(lines.join("\n"))
    }
}

/// Reads the party's current gil from `sample.user.gil`.
pub async fn gil(context: &MenuContext<'_>) -> Result<Option<i64>, MenuError> {
    Ok(context.sample().await?.user.and_then(|user| user.gil))
}

/// In an open shop: Buy → the product (by name) → quantity → confirm. Every step is checked
/// against the shop state, and the result against the gil.
pub async fn buy(
    io: &dyn GameIO,
    product: &str,
    count: Option<i64>,
    cancel: &CancellationToken,
) -> Result<String, MenuError> {
    let mut count = count.unwrap_or(1);
    let context = menu_context(io, cancel);
    let shop = shop_state(&context).await?;
    if !shop.open {
        return Err(MenuError::failed("商店没有打开:先和店员说话"));
    }
    let products = shop.products.clone();
    let names: Vec<String> = products
        .iter()
        .map(|entry| entry.name.clone().unwrap_or_default())
        .collect();
    let Some(index) = pick(&names, product) else {
        let have = names
            .iter()
            .filter(|name| !name.is_empty())
            .cloned()
            .collect::<Vec<_>>()
            .join("、");
        return Err(MenuError::failed(format!(
            "这家店没有「{product}」,有:{have}"
        )));
    };
    let gear = products
        .get(index)
        .is_some_and(|first| is_gear(first.r#type.as_deref()));
    let Some(shop) = open_products(&context, &shop).await? else {
        return Err(MenuError::failed("没能打开购买列表"));
    };
    move_cursor(&context, shop.list_cursor.unwrap_or(0), index as i64).await?;
    let mut note = String::new();
    if gear {
        // Weapons and armour: as many as members who can wear it and would be stronger
        // (10-21: four of each bought, some for nobody).
        if let Some(rows) = wait_party(&context, None).await?
            && !rows.is_empty()
        {
            let useful: Vec<String> = rows
                .iter()
                .filter(|row| row.can_equip && row.up)
                .map(|row| row.name.clone().unwrap_or_default())
                .collect();
            if useful.is_empty() {
                return Err(MenuError::failed(format!(
                    "不买「{}」:{},没有人用得上",
                    show(&names.get(index)),
                    who_can(&rows)
                )));
            }
            if count > useful.len() as i64 {
                note = format!(
                    "(只买 {} 件:用得上的只有 {})",
                    useful.len(),
                    useful.join("、")
                );
                count = useful.len() as i64;
            }
        }
    }
    let price = products
        .get(index)
        .and_then(|picked| picked.buy)
        .unwrap_or(0)
        * count;
    let before = gil(&context).await?;
    if let Some(before_gil) = before
        && price > before_gil
    {
        return Err(MenuError::failed(format!(
            "钱不够:{product}×{count} 要 {price},只有 {before_gil}"
        )));
    }
    press(
        &context,
        &["Enter"],
        KeysOptions {
            gap: Some(300),
            via: None,
        },
    )
    .await?;
    let after_enter = shop_state(&context).await?;
    let mut trade = after_enter.trade;
    if trade.is_none() && after_enter.state.as_deref() == Some("SelectProduct") {
        // Nothing opened: a spell the party has already learned (or one it cannot afford) takes no
        // quantity (10-20: three spells bought again and again, reported as maybe not bought).
        return Err(MenuError::failed(format!(
            "买不了「{}」:魔法已经学会了(魔法只能买一次),或者钱不够",
            show(&names.get(index))
        )));
    }
    for _ in 0..20 {
        let Some(now) = trade.as_ref().and_then(|t| t.count) else {
            break;
        };
        if now == count {
            break;
        }
        let key = if now < count { "Right" } else { "Left" };
        press(
            &context,
            &[key],
            KeysOptions {
                gap: Some(120),
                via: None,
            },
        )
        .await?;
        trade = shop_state(&context).await?.trade;
    }
    press(
        &context,
        &["Enter"],
        KeysOptions {
            gap: Some(500),
            via: None,
        },
    )
    .await?;
    // A confirmation or "thank you" line may follow; one more Enter clears it.
    let mut after = gil(&context).await?;
    if let (Some(after_gil), Some(before_gil)) = (after, before)
        && after_gil == before_gil
    {
        press(
            &context,
            &["Enter"],
            KeysOptions {
                gap: Some(500),
                via: None,
            },
        )
        .await?;
        after = gil(&context).await?;
    }
    // The shop goes back to its list by itself: stay there, ready for the next purchase.
    if let (Some(after_gil), Some(before_gil)) = (after, before)
        && after_gil < before_gil
    {
        return Ok(format!(
            "买了「{}」×{count},花了 {},剩 {after_gil}{note}",
            show(&names.get(index)),
            before_gil - after_gil
        ));
    }
    Err(MenuError::failed(format!(
        "金钱没有变化({}),可能没买成",
        show(&before)
    )))
}

/// Get the keys onto the product list; returns the shop then, `None` if that fails.
///
/// The list is on screen (with a cursor) while the command menu has the keys too, so the shop's
/// state decides. Older bridges have only the list cursor to go by.
pub async fn open_products(
    context: &MenuContext<'_>,
    shop: &Shop,
) -> Result<Option<Shop>, MenuError> {
    let mut current = shop.clone();
    if current.state.is_none() {
        if current.list_cursor.is_none() {
            enter_buy(context, &current).await?;
            current = shop_state(context).await?;
        }
        return Ok(current.list_cursor.is_some().then_some(current));
    }
    for _ in 0..4 {
        let state = current.state.as_deref();
        if state == Some("SelectProduct") && current.list_cursor.is_some() {
            return Ok(Some(current));
        }
        if state == Some("SelectCommand") {
            enter_buy(context, &current).await?;
        } else {
            press(
                context,
                &["Backspace"],
                KeysOptions {
                    gap: Some(300),
                    via: None,
                },
            )
            .await?;
        }
        current = shop_state(context).await?;
    }
    Ok(None)
}

async fn enter_buy(context: &MenuContext<'_>, shop: &Shop) -> Result<(), MenuError> {
    if let Some(buy_command) = shop.commands.iter().position(|command| command == "Buy") {
        move_cursor(
            context,
            shop.command_cursor.unwrap_or(0),
            buy_command as i64,
        )
        .await?;
        press(
            context,
            &["Enter"],
            KeysOptions {
                gap: Some(300),
                via: None,
            },
        )
        .await?;
    }
    Ok(())
}

/// Back out of a list, quantity window or confirmation until the command menu has the keys.
pub async fn to_command_menu(
    context: &MenuContext<'_>,
    shop: &Shop,
) -> Result<Option<Shop>, MenuError> {
    let mut current = shop.clone();
    for _ in 0..4 {
        if current.state.as_deref() == Some("SelectCommand") {
            return Ok(Some(current));
        }
        press(
            context,
            &["Backspace"],
            KeysOptions {
                gap: Some(300),
                via: None,
            },
        )
        .await?;
        current = shop_state(context).await?;
    }
    Ok(None)
}

/// In an open shop with a Sell command: Sell → the bag's item (by name, scrolling the list as
/// drawn) → quantity → confirm; checked against the gil. For gear nobody wears any more (10-21:
/// surplus helmets and armour bought four at a time).
pub async fn sell(
    io: &dyn GameIO,
    item: &str,
    count: Option<i64>,
    cancel: &CancellationToken,
) -> Result<String, MenuError> {
    let mut count = count.unwrap_or(1);
    let context = menu_context(io, cancel);
    let shop = shop_state(&context).await?;
    if !shop.open {
        return Err(MenuError::failed("商店没有打开:先和店员说话"));
    }
    let shop = to_command_menu(&context, &shop)
        .await?
        .unwrap_or_else(empty_shop);
    let Some(sell_command) = shop.commands.iter().position(|command| command == "Sell") else {
        return Err(MenuError::failed(
            "这家店不收东西(没有「卖出」;魔法店只卖不收)",
        ));
    };
    move_cursor(
        &context,
        shop.command_cursor.unwrap_or(0),
        sell_command as i64,
    )
    .await?;
    press(
        &context,
        &["Enter"],
        KeysOptions {
            gap: Some(300),
            via: None,
        },
    )
    .await?;
    let shop = wait_sell_list(&context, 1.0).await?;
    if shop.state.as_deref() != Some("SelectSellItem") || shop.rows.is_none() {
        return Err(MenuError::failed(
            "卖出列表还没画出来(等了一秒还是读不到 rows)",
        ));
    }
    let Some(row) = find_row(&context, item, None).await? else {
        let held = shop_state(&context)
            .await?
            .rows
            .unwrap_or_default()
            .iter()
            .map(|entry| entry.name.clone().unwrap_or_default())
            .collect::<Vec<_>>()
            .join("、");
        let latest = shop_state(&context).await?;
        to_command_menu(&context, &latest).await?;
        return Err(MenuError::failed(format!(
            "背包里没有「{item}」可卖;卖出列表开头是:{held}"
        )));
    };
    if !row.can_select {
        let latest = shop_state(&context).await?;
        to_command_menu(&context, &latest).await?;
        return Err(MenuError::failed(format!(
            "「{}」不能卖",
            row.name.as_deref().unwrap_or("")
        )));
    }
    let before = gil(&context).await?;
    press(
        &context,
        &["Enter"],
        KeysOptions {
            gap: Some(300),
            via: None,
        },
    )
    .await?;
    let mut trade = shop_state(&context).await?.trade;
    if let Some(most) = trade.as_ref().and_then(|t| t.max) {
        count = count.min(most);
    }
    for _ in 0..60 {
        let Some(now) = trade.as_ref().and_then(|t| t.count) else {
            break;
        };
        if now == count {
            break;
        }
        let key = if now < count { "Right" } else { "Left" };
        press(
            &context,
            &[key],
            KeysOptions {
                gap: Some(110),
                via: None,
            },
        )
        .await?;
        trade = shop_state(&context).await?.trade;
    }
    press(
        &context,
        &["Enter"],
        KeysOptions {
            gap: Some(500),
            via: None,
        },
    )
    .await?;
    let mut after = gil(&context).await?;
    if let (Some(after_gil), Some(before_gil)) = (after, before)
        && after_gil == before_gil
    {
        press(
            &context,
            &["Enter"],
            KeysOptions {
                gap: Some(500),
                via: None,
            },
        )
        .await?; // a "sell this?" confirmation
        after = gil(&context).await?;
    }
    let latest = shop_state(&context).await?;
    to_command_menu(&context, &latest).await?;
    let name = row.name.as_deref().unwrap_or("");
    if let (Some(after_gil), Some(before_gil)) = (after, before)
        && after_gil > before_gil
    {
        return Ok(format!(
            "卖了「{name}」×{count},得到 {},现在 {after_gil}",
            after_gil - before_gil
        ));
    }
    Err(MenuError::failed(format!(
        "金钱没有变化({}),可能没卖成",
        show(&before)
    )))
}

/// Wait for the sell list to be drawn. `rows` is `None` while the list is not up yet (and when the
/// read fails); only after a second does the caller treat it as a real failure (task 38).
async fn wait_sell_list(context: &MenuContext<'_>, seconds: f64) -> Result<Shop, MenuError> {
    let deadline = context.now() + seconds * 1000.0;
    loop {
        let shop = shop_state(context).await?;
        if shop.state.as_deref() == Some("SelectSellItem") && shop.rows.is_some() {
            return Ok(shop);
        }
        if context.now() >= deadline {
            return Ok(shop);
        }
        context.sleep(150).await?;
    }
}

fn empty_shop() -> Shop {
    Shop {
        open: false,
        state: None,
        commands: Vec::new(),
        command_cursor: None,
        products: Vec::new(),
        list_cursor: None,
        party: Vec::new(),
        rows: None,
        cursor: None,
        trade: None,
    }
}

struct SellListState {
    rows: Vec<ShopRow>,
    names: Vec<String>,
    selected: String,
    selected_index: Option<i64>,
    list_cursor: Option<i64>,
}

impl GridListState for SellListState {
    fn names(&self) -> &[String] {
        &self.names
    }

    fn selected(&self) -> &str {
        &self.selected
    }

    fn selected_index(&self) -> Option<i64> {
        self.selected_index
    }

    fn list_cursor(&self) -> Option<i64> {
        self.list_cursor
    }
}

/// The sell list as the shop exposes it: focus first, then the translated cursor.
async fn sell_list_state(context: &MenuContext<'_>) -> Result<SellListState, MenuError> {
    let shop = shop_state(context).await?;
    let rows = shop.rows.unwrap_or_default();
    let names: Vec<String> = rows
        .iter()
        .map(|row| row.name.clone().unwrap_or_default())
        .collect();
    let focus = rows.iter().position(|row| row.focus);
    let cursor = shop.cursor;
    let absolute = shop.list_cursor;
    let index = if let Some(focus_index) = focus {
        Some(focus_index as i64)
    } else if let Some(cursor_index) = cursor {
        Some(cursor_index)
    } else if let Some(abs_index) = absolute
        && abs_index < names.len() as i64
    {
        Some(abs_index)
    } else {
        None
    };
    let selected = index
        .and_then(|idx| usize::try_from(idx).ok())
        .and_then(|idx| names.get(idx))
        .cloned()
        .unwrap_or_default();
    Ok(SellListState {
        rows,
        names,
        selected,
        selected_index: index,
        list_cursor: absolute.or(cursor),
    })
}

/// Move the sell list's cursor onto `item`, scrolling down then up through the list as drawn;
/// returns the row, or `None` when the list does not have it.
///
/// 11-10 (inferred, not yet checked on the real machine): the sell list is the same two-column
/// grid as the field item list, so once the item is on screen this uses `steer_grid_list` instead
/// of walking Down/Up one row at a time. This still has never succeeded on hardware; confirm the
/// grid before trusting it.
pub async fn find_row(
    context: &MenuContext<'_>,
    item: &str,
    tries: Option<usize>,
) -> Result<Option<ShopRow>, MenuError> {
    let tries = tries.unwrap_or(120);
    let mut seen_bottom = false;
    for i in 0..tries {
        let before = sell_list_state(context).await?;
        if let Some(target) = pick(&before.names, item) {
            if before.selected_index == Some(target as i64) {
                return Ok(before.rows.get(target).cloned());
            }
            let target_name = before
                .names
                .get(target)
                .cloned()
                .unwrap_or_else(|| item.to_owned());
            let remaining = tries.saturating_sub(i).max(1);
            let steered = steer_grid_list(
                || sell_list_state(context),
                target,
                &target_name,
                |key| async move {
                    press(
                        context,
                        &[key],
                        KeysOptions {
                            gap: Some(110),
                            via: None,
                        },
                    )
                    .await
                },
                Some(remaining),
                Some(before),
            )
            .await?;
            if !steered.ok {
                return Ok(None);
            }
            let at = steered.state.selected_index.unwrap_or(target as i64);
            return Ok(usize::try_from(at)
                .ok()
                .and_then(|idx| steered.state.rows.get(idx))
                .cloned());
        }
        let key = if seen_bottom { "Up" } else { "Down" };
        press(
            context,
            &[key],
            KeysOptions {
                gap: Some(110),
                via: None,
            },
        )
        .await?;
        let after = sell_list_state(context).await?;
        let same = after.selected_index == before.selected_index && after.names == before.names;
        if same {
            // The cursor did not move: the end of the list.
            if seen_bottom || key == "Up" {
                return Ok(None);
            }
            seen_bottom = true;
        }
    }
    Ok(None)
}
