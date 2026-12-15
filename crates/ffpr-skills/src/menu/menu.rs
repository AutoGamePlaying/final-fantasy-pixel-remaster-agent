//! The field menu: reading it, using an item, casting a spell from it, and leaving it.
//!
//! The bridge replies are read through `ffpr_io::replies` only (`docs/migration-plan.md` §3,
//! task M5). The two cursor traps from the old code are kept: the field item list is a two-column
//! grid, so Down/Up move two entries and Right/Left move one cell; the magic list is a grid of
//! every slot of the magic type, so the cursor goal is the slot holding the spell, not the
//! learned-ability index.
//!
//! Corresponds to TypeScript `src/skills/menu/menu.ts`.

use std::future::Future;
use std::sync::Mutex;

use ffpr_io::client::KeysOptions;
use ffpr_io::replies::{ItemWindow, ItemWindowRow, MagicAbility, Menu, PartyMember};
use ffpr_io::types::GameIO;
use tokio_util::sync::CancellationToken;

use crate::battle::rules::gambit::status_zh;

use super::context::{MenuContext, MenuError, menu_context, press};
use super::cursor::{pick, steer};
use super::format::{key_runs, show};

/// Default inter-key gap in milliseconds while navigating the field item menu.
pub const DEFAULT_ITEM_GAP_MS: u64 = 120;

/// A unit's status conditions in Chinese; empty names (older bridges) are dropped.
///
/// Same as `battle::rules::gambit::statuses`, over the typed party member.
fn statuses(unit: &PartyMember) -> Vec<String> {
    unit.status
        .iter()
        .filter(|status| !status.is_empty())
        .map(|status| status_zh(status).unwrap_or(status.as_str()).to_owned())
        .collect()
}

/// Poll the field menu until `ok(&menu)` holds or the time is up; returns the last read.
pub async fn wait_menu<F>(
    context: &MenuContext<'_>,
    mut ok: F,
    timeout: Option<f64>,
) -> Result<Menu, MenuError>
where
    F: FnMut(&Menu) -> bool,
{
    let timeout = timeout.unwrap_or(3.0);
    let deadline = context.now() + timeout * 1000.0;
    loop {
        let menu = context.menu().await?;
        if ok(&menu) || context.now() > deadline {
            return Ok(menu);
        }
        context.sleep(200).await?;
    }
}

/// Reads the current party list from `query("sample")`.
pub async fn party_state(context: &MenuContext<'_>) -> Result<Vec<PartyMember>, MenuError> {
    Ok(context.sample().await?.party)
}

/// Leave the field menu through the pilot agent's composite `leave` op (Invoke-Leave): up to
/// eight Backspace presses, 450 ms apart, stopping on the button blocker. The report keeps the
/// old wording (how many returns were pressed, and the last state on failure).
pub async fn leave_menu(io: &dyn GameIO, cancel: &CancellationToken) -> Result<String, MenuError> {
    let context = menu_context(io, cancel);
    let result = context.leave().await?;
    if result.ok {
        return Ok(format!("已回到地图(按了 {} 次返回)", show(&result.presses)));
    }
    let state = result.pos.as_ref().and_then(|pos| pos.state.as_deref());
    Ok(format!(
        "没能退出:{}(状态 {})",
        show(&result.error),
        show(&state)
    ))
}

/// The cursor and names any grid list exposes, whichever window the bridge reads.
pub trait GridListState {
    fn names(&self) -> &[String];
    fn selected(&self) -> &str;
    fn selected_index(&self) -> Option<i64>;
    fn list_cursor(&self) -> Option<i64>;
}

/// Outcome of [`steer_grid_list`]: whether the target was reached and the last observed state.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SteerGridResult<S> {
    pub ok: bool,
    pub state: S,
}

struct ItemListState {
    rows: Vec<ItemWindowRow>,
    names: Vec<String>,
    selected: String,
    selected_index: Option<i64>,
    list_cursor: Option<i64>,
}

impl GridListState for ItemListState {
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

/// The item window's list as the bridge reads it. `rows` is the whole list and `list_cursor` is
/// the item's index in it (11-10: the field list is a two-column grid, and Down/Up move two
/// entries at a time). `selected` names the highlighted item and is the reliable position.
async fn item_list_state(context: &MenuContext<'_>) -> Result<ItemListState, MenuError> {
    let Some(item) = context.menu().await?.item else {
        return Err(MenuError::failed("道具窗口没有打开"));
    };
    Ok(item_list_from_window(item))
}

fn item_list_from_window(item: ItemWindow) -> ItemListState {
    let names: Vec<String> = item
        .rows
        .iter()
        .map(|row| row.name.clone().unwrap_or_default())
        .collect();
    let selected = item.selected.unwrap_or_default();
    let selected_index = if selected.is_empty() {
        None
    } else {
        pick(&names, &selected).map(|index| index as i64)
    };
    ItemListState {
        rows: item.rows,
        names,
        selected,
        selected_index,
        list_cursor: item.list_cursor,
    }
}

/// Move a menu list's cursor onto `target_index`. 11-10: the field item list is a two-column
/// grid, so Down/Up jump two rows (wrapping at the bottom) and Right/Left move one cell;
/// pressing Down only reached the left column and the right column was never reached (the eye
/// drops failure after battle). Read the position again after every key and pick the next key
/// from the new difference, so a wrap cannot leave the loop pressing in the old direction.
///
/// The column count is inferred from the first Down/Up (default 2), for lists that lay out
/// differently. Stuck when both `selected` and `list_cursor` stay put three reads in a row.
pub async fn steer_grid_list<S, R, RFut, P, PFut, E>(
    mut read: R,
    target_index: usize,
    target_name: &str,
    mut press_key: P,
    tries: Option<usize>,
    initial: Option<S>,
) -> Result<SteerGridResult<S>, E>
where
    S: GridListState,
    R: FnMut() -> RFut,
    RFut: Future<Output = Result<S, E>>,
    P: FnMut(&'static str) -> PFut,
    PFut: Future<Output = Result<(), E>>,
{
    let tries = tries.unwrap_or(120);
    let target = target_index as i64;
    let mut state = match initial {
        Some(value) => value,
        None => read().await?,
    };
    let mut columns: i64 = 2;
    let mut stuck: usize = 0;
    for _ in 0..tries {
        let at = state.selected_index().or_else(|| state.list_cursor());
        if (!target_name.is_empty() && state.selected() == target_name) || at == Some(target) {
            return Ok(SteerGridResult { ok: true, state });
        }
        let Some(at) = at else {
            return Ok(SteerGridResult { ok: false, state });
        };
        let difference = target - at;
        let vertical = difference.abs() >= columns;
        let key = if vertical {
            if difference > 0 { "Down" } else { "Up" }
        } else if difference > 0 {
            "Right"
        } else {
            "Left"
        };
        press_key(key).await?;
        let after = read().await?;
        let position = after.selected_index().or_else(|| after.list_cursor());
        if vertical {
            // A wrap (bottom to top) has the wrong sign for the key and is not a column count.
            let step = position.map(|pos| if key == "Down" { pos - at } else { at - pos });
            if let Some(step) = step
                && step > 0
                && step < state.names().len() as i64
            {
                columns = step;
            }
        }
        if (!target_name.is_empty() && after.selected() == target_name) || position == Some(target)
        {
            return Ok(SteerGridResult {
                ok: true,
                state: after,
            });
        }
        stuck =
            if after.selected() == state.selected() && after.list_cursor() == state.list_cursor() {
                stuck + 1
            } else {
                0
            };
        if stuck >= 3 {
            return Ok(SteerGridResult {
                ok: false,
                state: after,
            });
        }
        state = after;
    }
    Ok(SteerGridResult { ok: false, state })
}

async fn steer_item_list<P, PFut>(
    context: &MenuContext<'_>,
    target: usize,
    target_name: &str,
    press_key: P,
    tries: Option<usize>,
) -> Result<SteerGridResult<ItemListState>, MenuError>
where
    P: FnMut(&'static str) -> PFut,
    PFut: Future<Output = Result<(), MenuError>>,
{
    steer_grid_list(
        || item_list_state(context),
        target,
        target_name,
        press_key,
        tries,
        None,
    )
    .await
}

/// Write the failed item-cursor read to the activity log. The io layer's item rows have no
/// focus column, so the report says so instead of guessing; `selected` and the rows around it
/// still show where the game's cursor actually was.
fn report_item_failure(
    mut report: Option<&mut (dyn FnMut(String) + Send)>,
    target: &str,
    target_index: usize,
    state: &ItemListState,
    pressed: &[String],
) {
    let selected_at = state.selected_index;
    let selected_text = if state.selected.is_empty() {
        "读不到"
    } else {
        state.selected.as_str()
    };
    let selected_pos = match selected_at {
        None => String::new(),
        Some(index) => format!("第 {index} 行"),
    };
    let list_cursor_text = match state.list_cursor {
        None => "读不到".to_owned(),
        Some(cursor) => cursor.to_string(),
    };
    if let Some(callback) = report.as_deref_mut() {
        callback(format!(
            "use_item 定位失败:目标「{target}」第 {target_index} 行;\
             选中「{selected_text}」{selected_pos};\
             listCursor={list_cursor_text};focus=无;键={}",
            key_runs(pressed)
        ));
    }
    let parts: Vec<String> = state
        .rows
        .iter()
        .enumerate()
        .map(|(index, row)| {
            let name = match row.name.as_deref() {
                Some(text) if !text.is_empty() => text,
                _ => "?",
            };
            let count = match row.count {
                Some(count) => count.to_string(),
                None => "?".to_owned(),
            };
            format!("{index}:{name}×{count}")
        })
        .collect();
    let mut chunk = String::new();
    let mut number: usize = 0;
    for part in parts {
        if !chunk.is_empty() && format!("{chunk},{part}").encode_utf16().count() > 140 {
            number += 1;
            if let Some(callback) = report.as_deref_mut() {
                callback(format!("道具行 {number}:{chunk}"));
            }
            chunk = part;
        } else if chunk.is_empty() {
            chunk = part;
        } else {
            chunk.push(',');
            chunk.push_str(&part);
        }
    }
    if !chunk.is_empty() {
        number += 1;
        if let Some(callback) = report {
            callback(format!("道具行 {number}:{chunk}"));
        }
    }
}

/// How many of an item the bag holds, and what it does hold (names already without tags).
async fn bag_count(context: &MenuContext<'_>, item: &str) -> Result<(i64, Vec<String>), MenuError> {
    let rows = context.items().await?.normal;
    let names: Vec<String> = rows
        .iter()
        .map(|row| row.name.clone().unwrap_or_default())
        .collect();
    let count = pick(&names, item)
        .and_then(|at| rows.get(at))
        .and_then(|row| row.count)
        .unwrap_or(0);
    Ok((count, names))
}

fn member_names(party: &[PartyMember]) -> Vec<String> {
    party
        .iter()
        .map(|member| member.name.clone().unwrap_or_default())
        .collect()
}

fn join_non_empty(names: &[String]) -> String {
    names
        .iter()
        .filter(|name| !name.is_empty())
        .cloned()
        .collect::<Vec<_>>()
        .join("、")
}

/// Use an item from the field menu on a party member: Item → Use → the list holding it → target.
/// Each step is checked against the item window the bridge reads, and the result against the
/// bag, HP and statuses. Leaves the menu afterwards, whatever happened.
pub async fn use_item(
    io: &dyn GameIO,
    item: &str,
    target: &str,
    report: Option<&mut (dyn FnMut(String) + Send)>,
    cancel: &CancellationToken,
) -> Result<String, MenuError> {
    let context = menu_context(io, cancel);
    let pos = context.pos().await?;
    if pos.state.as_deref() != Some("Player") {
        return Err(MenuError::failed(format!(
            "现在不能打开菜单(状态 {})",
            show(&pos.state)
        )));
    }
    let party = party_state(&context).await?;
    let names = member_names(&party);
    let Some(whom) = pick(&names, target) else {
        return Err(MenuError::failed(format!(
            "队伍里没有「{target}」,有:{}",
            join_non_empty(&names)
        )));
    };
    let (before_count, held) = bag_count(&context, item).await?;
    if before_count <= 0 {
        let held_text = join_non_empty(&held);
        let display = if held_text.is_empty() {
            "(空)"
        } else {
            held_text.as_str()
        };
        return Err(MenuError::failed(format!(
            "包里没有「{item}」,有:{display}"
        )));
    }
    let result = use_from_menu(&context, &party, whom, item, before_count, report).await;
    leave_menu(io, cancel).await?;
    result
}

async fn use_from_menu(
    context: &MenuContext<'_>,
    party: &[PartyMember],
    whom: usize,
    item: &str,
    before_count: i64,
    report: Option<&mut (dyn FnMut(String) + Send)>,
) -> Result<String, MenuError> {
    let pressed = Mutex::new(Vec::<String>::new());
    let press_key_gap = |key: &'static str, gap: u64| {
        let pressed = &pressed;
        async move {
            if let Ok(mut list) = pressed.lock() {
                list.push(key.to_owned());
            }
            press(
                context,
                &[key],
                KeysOptions {
                    gap: Some(gap),
                    via: None,
                },
            )
            .await
        }
    };
    let press_key = |key: &'static str| press_key_gap(key, DEFAULT_ITEM_GAP_MS);

    let Some(patient) = party.get(whom) else {
        return Err(MenuError::failed(format!("读不到第 {whom} 名队员")));
    };
    let name = show(&patient.name);
    let before_statuses = statuses(patient);
    let before_hp = patient.hp.unwrap_or(0);

    press_key_gap("Tab", 100).await?;
    let mut menu = wait_menu(
        context,
        |value| value.open && !value.commands.is_empty(),
        None,
    )
    .await?;
    let item_command = menu
        .commands
        .iter()
        .position(|command| command.id.as_deref() == Some("Item"));
    let Some(item_command) = item_command else {
        return Err(MenuError::failed(format!(
            "菜单没有打开或没有「道具」:{}",
            show(&menu)
        )));
    };
    if !steer(
        || menu_cursor(context),
        press_key,
        item_command as i64,
        None,
    )
    .await?
    {
        return Err(MenuError::failed("光标没能移到「道具」"));
    }
    press_key("Enter").await?;
    menu = wait_menu(
        context,
        |value| value.item.is_some() || value.state.as_deref() == Some("Item"),
        None,
    )
    .await?;
    let Some(mut window) = menu.item.clone() else {
        return Err(MenuError::failed(format!(
            "道具窗口没有打开:{}",
            show(&menu)
        )));
    };
    if window.state.as_deref() == Some("CommandSelect") {
        // `使用` (Use) / `整理` (Sort) / `贵重物品` (Key Items): Use is the first command.
        if !steer(|| command_cursor(context), press_key, 0, None).await? {
            return Err(MenuError::failed("光标没能移到「使用」"));
        }
        press_key("Enter").await?;
        menu = wait_menu(
            context,
            |value| {
                value
                    .item
                    .as_ref()
                    .is_some_and(|w| w.state.as_deref() == Some("UseSelect") && !w.rows.is_empty())
            },
            None,
        )
        .await?;
        let Some(next_window) = menu.item.clone() else {
            return Err(MenuError::failed(format!(
                "道具列表没有打开:{}",
                show(&menu)
            )));
        };
        window = next_window;
    }
    if window.state.as_deref() != Some("UseSelect") || window.rows.is_empty() {
        return Err(MenuError::failed(format!(
            "道具列表没有打开:{}",
            show(&window)
        )));
    }
    let item_names: Vec<String> = window
        .rows
        .iter()
        .map(|row| row.name.clone().unwrap_or_default())
        .collect();
    let found = pick(&item_names, item);
    let Some(found) =
        found.filter(|&idx| window.rows.get(idx).and_then(|row| row.count).unwrap_or(0) > 0)
    else {
        return Err(MenuError::failed(format!(
            "包里没有「{item}」,有:{}",
            join_non_empty(&item_names)
        )));
    };
    let found_name = item_names.get(found).map(String::as_str).unwrap_or(item);
    let steered = steer_item_list(context, found, found_name, press_key, None).await?;
    if !steered.ok {
        let log_keys = pressed.lock().map(|list| list.clone()).unwrap_or_default();
        report_item_failure(report, found_name, found, &steered.state, &log_keys);
        return Err(MenuError::failed(format!(
            "光标没能移到「{}」",
            show(&item_names.get(found))
        )));
    }
    press_key("Enter").await?;
    menu = wait_menu(
        context,
        |value| value.item.as_ref().is_some_and(|w| !w.targets.is_empty()),
        None,
    )
    .await?;
    let Some(use_window) = menu.item.clone() else {
        return Err(MenuError::failed(format!(
            "没有出现选择对象:{}",
            show(&menu)
        )));
    };
    if use_window.targets.is_empty() {
        return Err(MenuError::failed(format!(
            "没有出现选择对象:{}",
            show(&use_window)
        )));
    }
    if use_window.target_mode.as_deref() != Some("All") {
        let target_names: Vec<String> = use_window
            .targets
            .iter()
            .map(|entry| entry.name.clone().unwrap_or_default())
            .collect();
        let Some(row) = pick(&target_names, &name) else {
            let can = join_non_empty(&target_names);
            return Err(MenuError::failed(format!(
                "「{item}」不能对 {name} 用(能选:{can})"
            )));
        };
        if !steer(|| target_cursor(context), press_key, row as i64, None).await? {
            return Err(MenuError::failed(format!("没能选中 {name}")));
        }
    }
    press_key("Enter").await?;
    context.sleep(1500).await?; // the effect animation
    let after_party = party_state(context).await?;
    let Some(after) = after_party.get(whom) else {
        return Err(MenuError::failed(format!("用了「{item}」后读不到 {name}")));
    };
    let after_statuses = statuses(after);
    let cured: Vec<String> = before_statuses
        .into_iter()
        .filter(|status| {
            !after_statuses
                .iter()
                .any(|left| left.contains(status.as_str()) || status.contains(left.as_str()))
        })
        .collect();
    let after_hp = after.hp.unwrap_or(before_hp);
    let (after_count, _) = bag_count(context, item).await?;
    let used = item_names.get(found).map(String::as_str).unwrap_or(item);
    if !cured.is_empty() {
        return Ok(format!(
            "给 {name} 用了「{used}」:{} 治好了",
            cured.join("、")
        ));
    }
    if after_hp > before_hp {
        return Ok(format!(
            "给 {name} 用了「{used}」:HP {before_hp}→{after_hp}"
        ));
    }
    if after_count < before_count {
        return Ok(format!("给 {name} 用了「{used}」"));
    }
    Err(MenuError::failed(format!(
        "「{used}」的数量没有减少({before_count}),可能没用出去"
    )))
}

async fn menu_cursor(context: &MenuContext<'_>) -> Result<Option<i64>, MenuError> {
    Ok(context.menu().await?.cursor)
}

async fn command_cursor(context: &MenuContext<'_>) -> Result<Option<i64>, MenuError> {
    Ok(context
        .menu()
        .await?
        .item
        .and_then(|item| item.command_cursor))
}

async fn target_cursor(context: &MenuContext<'_>) -> Result<Option<i64>, MenuError> {
    Ok(context
        .menu()
        .await?
        .item
        .and_then(|item| item.target_cursor))
}

async fn magic_command_cursor(context: &MenuContext<'_>) -> Result<Option<i64>, MenuError> {
    Ok(context
        .menu()
        .await?
        .magic
        .and_then(|magic| magic.command_cursor))
}

async fn magic_ability_cursor(context: &MenuContext<'_>) -> Result<Option<i64>, MenuError> {
    Ok(context
        .menu()
        .await?
        .magic
        .and_then(|magic| magic.ability_cursor))
}

async fn magic_target_cursor(context: &MenuContext<'_>) -> Result<Option<i64>, MenuError> {
    Ok(context
        .menu()
        .await?
        .magic
        .and_then(|magic| magic.target_cursor))
}

async fn party_cursor(context: &MenuContext<'_>) -> Result<Option<i64>, MenuError> {
    Ok(context.menu().await?.party_cursor)
}

/// Cast a spell from the field menu: Magic → caster → the list holding `spell` → target
/// (the caster when not given). Each step is checked against the menu the bridge reads, and the
/// result against HP and MP. Leaves the menu afterwards, whatever happened.
pub async fn cast(
    io: &dyn GameIO,
    caster: &str,
    spell: &str,
    target: Option<&str>,
    cancel: &CancellationToken,
) -> Result<String, MenuError> {
    let context = menu_context(io, cancel);
    let pos = context.pos().await?;
    if pos.state.as_deref() != Some("Player") {
        return Err(MenuError::failed(format!(
            "现在不能打开菜单(状态 {})",
            show(&pos.state)
        )));
    }
    let party = party_state(&context).await?;
    let names = member_names(&party);
    let Some(who) = pick(&names, caster) else {
        return Err(MenuError::failed(format!(
            "队伍里没有「{caster}」,有:{}",
            join_non_empty(&names)
        )));
    };
    let Some(whom) = pick(&names, target.unwrap_or(caster)) else {
        return Err(MenuError::failed(format!(
            "队伍里没有「{}」",
            show(&target)
        )));
    };
    let result = cast_from_menu(&context, &party, who, whom, spell).await;
    leave_menu(io, cancel).await?;
    result
}

async fn cast_from_menu(
    context: &MenuContext<'_>,
    party: &[PartyMember],
    who: usize,
    whom: usize,
    spell: &str,
) -> Result<String, MenuError> {
    let press_key = |key: &'static str| async move {
        press(
            context,
            &[key],
            KeysOptions {
                gap: Some(120),
                via: None,
            },
        )
        .await
    };
    let (Some(caster), Some(patient)) = (party.get(who), party.get(whom)) else {
        return Err(MenuError::failed("读不到施法者或对象"));
    };
    press(
        context,
        &["Tab"],
        KeysOptions {
            gap: Some(100),
            via: None,
        },
    )
    .await?;
    let mut menu = wait_menu(
        context,
        |value| value.open && !value.commands.is_empty(),
        None,
    )
    .await?;
    let magic_command = menu
        .commands
        .iter()
        .position(|command| command.id.as_deref() == Some("Magic"));
    let Some(magic_command) = magic_command else {
        return Err(MenuError::failed(format!(
            "菜单没有打开或没有「魔法」:{}",
            show(&menu)
        )));
    };
    if !steer(
        || menu_cursor(context),
        press_key,
        magic_command as i64,
        None,
    )
    .await?
    {
        return Err(MenuError::failed("光标没能移到「魔法」"));
    }
    press_key("Enter").await?;
    // partyCursor is there on the top menu too; the state tells the party list has opened.
    menu = wait_menu(
        context,
        |value| value.magic.is_some() || value.state.as_deref() == Some("Magic"),
        None,
    )
    .await?;
    if menu.magic.is_none() {
        // The game first asks whose magic.
        if !steer(|| party_cursor(context), press_key, who as i64, None).await? {
            return Err(MenuError::failed(format!(
                "没能选中 {}:{}",
                show(&caster.name),
                show(&menu)
            )));
        }
        press_key("Enter").await?;
        menu = wait_menu(context, |value| value.magic.is_some(), None).await?;
    }
    let Some(magic) = menu.magic.clone() else {
        return Err(MenuError::failed(format!(
            "魔法窗口没有打开:{}",
            show(&menu)
        )));
    };
    if magic.character.is_some() && magic.character != caster.name {
        return Err(MenuError::failed(format!(
            "打开的是 {} 的魔法",
            show(&magic.character)
        )));
    }

    let in_list = |value: &Menu| {
        value
            .magic
            .as_ref()
            .and_then(|window| window.state.as_deref())
            == Some("MagicList")
    };

    // Try each magic command (White, Black, ...) until a list holds the spell.
    let mut found: Option<usize> = None;
    let mut seen: Vec<String> = Vec::new();
    let commands = magic.commands;
    if !commands.iter().any(|command| command.enabled) {
        // Spells are bought in magic shops; a new party knows none.
        return Err(MenuError::failed(format!(
            "{} 还没有学会任何魔法(魔法要在魔法店买)",
            show(&caster.name)
        )));
    }
    for (i, command) in commands.iter().enumerate() {
        if !in_list(&menu) {
            if !command.enabled {
                continue;
            }
            if !steer(|| magic_command_cursor(context), press_key, i as i64, None).await? {
                continue;
            }
            press_key("Enter").await?;
            menu = wait_menu(context, in_list, None).await?;
        }
        let entries = magic_abilities(&menu);
        let names: Vec<String> = entries
            .iter()
            .map(|entry| entry.name.clone().unwrap_or_default())
            .collect();
        seen.extend(names.iter().filter(|name| !name.is_empty()).cloned());
        found = pick(&names, spell);
        if found.is_some() {
            break;
        }
        if in_list(&menu) {
            press_key("Backspace").await?;
            menu = wait_menu(context, |value| !in_list(value), None).await?;
        }
    }
    let Some(found) = found else {
        let known = if seen.is_empty() {
            "(一个也没读到)".to_owned()
        } else {
            seen.join("、")
        };
        return Err(MenuError::failed(format!(
            "{} 的魔法里没有「{spell}」,有:{known}",
            show(&caster.name)
        )));
    };
    let entries = magic_abilities(&menu);
    let Some(entry) = entries.get(found) else {
        return Err(MenuError::failed(format!("读不到「{spell}」这一项")));
    };
    let spell_name = entry.name.clone().unwrap_or_else(|| show(&entry.name));
    let cost = entry.mp;
    let caster_mp = caster.mp;
    if entry.usable == Some(false) {
        // 11-09: at MP 0 the menu greys out a field spell too. `usable: false` only says "grey";
        // the old code guessed "battle only" and the model thought it could not heal on the map.
        if let (Some(cost), Some(caster_mp)) = (cost, caster_mp)
            && caster_mp < cost
        {
            return Err(MenuError::failed(format!(
                "{} MP {caster_mp},不够放「{spell_name}」(要 {cost})",
                show(&caster.name)
            )));
        }
        return Err(MenuError::failed(format!(
            "菜单里「{spell_name}」是灰的,原因读不到(可能是 MP 不够或这里不能用)"
        )));
    }
    if let (Some(cost), Some(caster_mp)) = (cost, caster_mp)
        && caster_mp < cost
    {
        return Err(MenuError::failed(format!(
            "{} MP {caster_mp},不够放「{spell_name}」(要 {cost})",
            show(&caster.name)
        )));
    }
    // The list is a grid of every slot of the magic type, three a row, unlearned ones blank,
    // and the cursor moves over all of them; `abilities` holds the learned ones only (10-20:
    // `解毒` (Poisona) is at 2, behind an unlearned `侦测` (Libra)). contentIds gives each slot's
    // spell, so the cursor's goal is the slot of this spell. abilityIndex does not follow the cursor.
    let slots = magic_slots(&menu);
    let goal = entry
        .id
        .and_then(|id| slots.iter().position(|slot| *slot == Some(id)))
        .unwrap_or(found);
    if !steer(
        || magic_ability_cursor(context),
        press_key,
        goal as i64,
        None,
    )
    .await?
    {
        return Err(MenuError::failed(format!("光标没能移到「{spell_name}」")));
    }
    press_key("Enter").await?;
    menu = wait_menu(
        context,
        |value| value.magic.as_ref().is_some_and(|w| !w.targets.is_empty()),
        None,
    )
    .await?;
    let Some(targeted) = menu.magic.clone() else {
        return Err(MenuError::failed(format!(
            "没有出现选择对象:{}",
            show(&menu.magic)
        )));
    };
    if targeted.targets.is_empty() {
        return Err(MenuError::failed(format!(
            "没有出现选择对象:{}",
            show(&targeted)
        )));
    }
    if targeted.target_mode.as_deref() != Some("All") {
        let target_names: Vec<String> = targeted
            .targets
            .iter()
            .map(|entry| entry.name.clone().unwrap_or_default())
            .collect();
        let row = pick(&target_names, patient.name.as_deref().unwrap_or(""));
        let Some(row) = row else {
            return Err(MenuError::failed(format!(
                "没能选中 {}",
                show(&patient.name)
            )));
        };
        if !steer(|| magic_target_cursor(context), press_key, row as i64, None).await? {
            return Err(MenuError::failed(format!(
                "没能选中 {}",
                show(&patient.name)
            )));
        }
    }
    press_key("Enter").await?;
    context.sleep(1500).await?; // the effect animation
    let after = party_state(context).await?;
    let (Some(after_patient), Some(after_caster)) = (after.get(whom), after.get(who)) else {
        return Err(MenuError::failed(format!(
            "用了「{spell_name}」后读不到队伍"
        )));
    };
    let hp = format!("{}→{}", show(&patient.hp), show(&after_patient.hp));
    if let (Some(after_mp), Some(before_mp)) = (after_caster.mp, caster.mp)
        && after_mp < before_mp
    {
        return Ok(format!(
            "{} 用了「{spell_name}」:{} HP {hp},MP {}→{}",
            show(&caster.name),
            show(&patient.name),
            show(&caster.mp),
            show(&after_caster.mp),
        ));
    }
    Err(MenuError::failed(format!(
        "MP 没有减少({}),可能没用出去",
        show(&caster.mp)
    )))
}

fn magic_abilities(menu: &Menu) -> &[MagicAbility] {
    menu.magic
        .as_ref()
        .map_or(&[], |window| window.abilities.as_slice())
}

fn magic_slots(menu: &Menu) -> &[Option<i64>] {
    menu.magic
        .as_ref()
        .map_or(&[], |window| window.content_ids.as_slice())
}
