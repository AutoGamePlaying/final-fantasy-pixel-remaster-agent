//! Loading slot 20, either from the field menu or from the title screen. Hard rule: only slot 20
//! is read; any other slot is refused before a key is pressed.
//!
//! 11-10 real-machine menu ids:
//!   `['Item','Magic','Equipment','Job','Ability','Status','Sort','Config','Interruption','Save','Load']`
//! and the load confirmation starts on `否` (No), so it takes Left then Enter. Every position that
//! can be read is checked through the typed client before the next key: the menu's commands/cursor,
//! the save list's slots/cursor, and the highlighted slot before confirming. If a reading does not
//! match, the function stops and reports what it saw; it never presses Enter on an unchecked
//! cursor. A half-opened menu is not closed with guessed keys ("stop, do not press blindly").
//!
//! Corresponds to TypeScript `src/skills/menu/load.ts` (`docs/migration-plan.md` §6 M5).

use ffpr_io::client::KeysOptions;
use ffpr_io::replies::{Cell, SaveUi};
use ffpr_io::types::GameIO;
use tokio_util::sync::CancellationToken;

use super::context::{MenuContext, MenuError, menu_context, press};
use super::cursor::steer;
use super::format::show;
use super::menu::wait_menu;
use super::save::{move_to_slot, save_ui};
use super::slots::{SAVE_SLOT, highlighted_slot};

fn cell_text(cell: Option<Cell>) -> String {
    match cell {
        None => "?".to_owned(),
        Some([x, y]) => format!("({x},{y})"),
    }
}

fn join_slots(slots: &[i64]) -> String {
    slots
        .iter()
        .map(i64::to_string)
        .collect::<Vec<_>>()
        .join("、")
}

async fn read_save_ui(context: &MenuContext<'_>) -> Result<Option<SaveUi>, MenuError> {
    let ui = context.saveui().await?;
    Ok(ui.open.then_some(ui))
}

/// Move the load list's cursor one key at a time, reading the highlighted slot after each press.
/// The save helper sends `Down*19` in one command; loading checks before every key, and a list
/// cursor that does not match stops rather than confirming.
async fn steer_save_list(
    context: &MenuContext<'_>,
    slot: i64,
) -> Result<Option<SaveUi>, MenuError> {
    let Some(first) = read_save_ui(context).await? else {
        return Ok(None);
    };
    let slots = first.slots.clone();
    let Some(target_idx) = slots.iter().position(|&entry| entry == slot) else {
        return Ok(None);
    };
    let target = target_idx as i64;
    let mut ui = first;
    for _ in 0..(slots.len() + 2) {
        if highlighted_slot(&ui) == Some(slot) {
            return Ok(Some(ui));
        }
        let Some(at) = ui.cursor else {
            return Ok(None);
        };
        if at < 0 || at >= slots.len() as i64 {
            return Ok(None);
        }
        let key = if target > at { "Down" } else { "Up" };
        press(
            context,
            &[key],
            KeysOptions {
                gap: Some(110),
                via: None,
            },
        )
        .await?;
        let Some(next) = read_save_ui(context).await? else {
            return Ok(None);
        };
        ui = next;
    }
    Ok((highlighted_slot(&ui) == Some(slot)).then_some(ui))
}

/// Confirm an open list whose cursor is already checked onto `slot`, then wait for Player.
async fn confirm_list(
    context: &MenuContext<'_>,
    ui: &SaveUi,
    slot: i64,
    timeout: f64,
) -> Result<String, MenuError> {
    if move_to_slot(context, ui, slot).await?.is_none() {
        return Err(MenuError::failed(format!(
            "光标没能落到 {slot} 号位,没有按 Enter"
        )));
    }
    let Some(before_slot) = read_save_ui(context).await? else {
        return Err(MenuError::failed("读档列表没有打开,没有按 Enter"));
    };
    if highlighted_slot(&before_slot) != Some(slot) {
        return Err(MenuError::failed(format!(
            "读档列表的光标读数不对(读到 {}),没有按 Enter",
            show(&highlighted_slot(&before_slot))
        )));
    }
    press(
        context,
        &["Enter"],
        KeysOptions {
            gap: Some(100),
            via: None,
        },
    )
    .await?;
    context.sleep(250).await?;
    // The confirmation is a common popup with no bridge reader. 11-10's real machine starts it on
    // `否` (No), so Left then Enter is the known choice; the highlighted slot was checked just
    // before this Enter, and there is no readable confirmation state to check in between.
    press(
        context,
        &["Left", "Enter"],
        KeysOptions {
            gap: Some(300),
            via: None,
        },
    )
    .await?;

    let deadline = context.now() + timeout * 1000.0;
    loop {
        let current = context.pos().await?;
        if current.state.as_deref() == Some("Player") && read_save_ui(context).await?.is_none() {
            let saves_text = match current.saves {
                None => String::new(),
                Some(saves) => format!("(第 {} 次存档)", show(&saves)),
            };
            return Ok(format!(
                "已读取 {slot} 号位{saves_text}:地图 {} {}",
                show(&current.map),
                cell_text(current.cell)
            ));
        }
        if context.now() > deadline {
            return Err(MenuError::failed(format!(
                "读档后没有回到可操作状态(状态 {})",
                show(&current.state)
            )));
        }
        context.sleep(200).await?;
    }
}

/// Load slot 20 from the field main menu, checking the Load command and the slot cursor.
pub async fn load_slot_from_menu(
    io: &dyn GameIO,
    slot: Option<i64>,
    timeout: Option<f64>,
    cancel: &CancellationToken,
) -> Result<String, MenuError> {
    let slot = slot.unwrap_or(SAVE_SLOT);
    let timeout = timeout.unwrap_or(150.0);
    if slot != SAVE_SLOT {
        return Err(MenuError::failed(format!(
            "只允许读取 {SAVE_SLOT} 号位,收到的是 {};没有按键",
            show(&slot)
        )));
    }
    let context = menu_context(io, cancel);
    let before = context.pos().await?;
    if before.state.as_deref() != Some("Player") {
        return Err(MenuError::failed(format!(
            "现在不能打开菜单(状态 {});没有按键",
            show(&before.state)
        )));
    }

    press(
        &context,
        &["Tab"],
        KeysOptions {
            gap: Some(100),
            via: None,
        },
    )
    .await?;
    let menu = wait_menu(
        &context,
        |value| value.open && !value.commands.is_empty(),
        None,
    )
    .await?;
    if !menu.open {
        return Err(MenuError::failed(format!("菜单没有打开:{}", show(&menu))));
    }
    let ids: Vec<&str> = menu
        .commands
        .iter()
        .map(|command| command.id.as_deref().unwrap_or(""))
        .collect();
    let Some(target) = ids.iter().position(|&id| id == "Load") else {
        let seen = ids
            .into_iter()
            .filter(|id| !id.is_empty())
            .collect::<Vec<_>>()
            .join("、");
        return Err(MenuError::failed(format!(
            "菜单里没有「读取」(Load);看到的是 {seen}"
        )));
    };
    if !menu.commands[target].enabled {
        return Err(MenuError::failed("菜单里的「读取」是灰的,这里不能读档"));
    }
    if !steer(
        || async { Ok(context.menu().await?.cursor) },
        |key| async move {
            press(
                &context,
                &[key],
                KeysOptions {
                    gap: Some(110),
                    via: None,
                },
            )
            .await
        },
        target as i64,
        None,
    )
    .await?
    {
        return Err(MenuError::failed("光标没能移到「读取」,没有按 Enter"));
    }
    let chosen_menu = context.menu().await?;
    if !chosen_menu.open || chosen_menu.cursor != Some(target as i64) {
        return Err(MenuError::failed(format!(
            "光标读数不对(期望 {target},读到 {}),没有按 Enter",
            show(&chosen_menu.cursor)
        )));
    }

    press(
        &context,
        &["Enter"],
        KeysOptions {
            gap: Some(100),
            via: None,
        },
    )
    .await?;
    let opened = save_ui(
        &context,
        |value| value.open && !value.slots.is_empty(),
        None,
    )
    .await?;
    if !opened.open {
        return Err(MenuError::failed("读档列表没有打开"));
    }
    if !opened.slots.contains(&slot) {
        return Err(MenuError::failed(format!(
            "读档列表里没有 {slot} 号位,有 {}",
            join_slots(&opened.slots)
        )));
    }
    let Some(moved) = steer_save_list(&context, slot).await? else {
        return Err(MenuError::failed(format!(
            "光标没能落到 {slot} 号位,没有按 Enter"
        )));
    };
    confirm_list(&context, &moved, slot, timeout).await
}

/// From the title screen: press Enter until the load list opens (the title menu starts on Load
/// Game when saves exist), highlight slot 20, confirm, and wait until the player moves.
pub async fn load_game(
    io: &dyn GameIO,
    slot: Option<i64>,
    timeout: Option<f64>,
    cancel: &CancellationToken,
) -> Result<String, MenuError> {
    let slot = slot.unwrap_or(SAVE_SLOT);
    let timeout = timeout.unwrap_or(150.0);
    if slot != SAVE_SLOT {
        return Err(MenuError::failed(format!(
            "只允许读取 {SAVE_SLOT} 号位,收到的是 {};没有按键",
            show(&slot)
        )));
    }
    let context = menu_context(io, cancel);
    let deadline = context.now() + timeout * 1000.0;
    loop {
        let candidate = context.saveui().await?;
        if candidate.open {
            if !candidate.slots.contains(&slot) {
                return Err(MenuError::failed(format!(
                    "读档列表里没有 {slot} 号位,有 {}",
                    join_slots(&candidate.slots)
                )));
            }
            return confirm_list(&context, &candidate, slot, timeout).await;
        }
        if context.now() > deadline {
            return Err(MenuError::failed("等不到读档列表"));
        }
        let pos = context.pos().await?;
        if pos.state.as_deref() == Some("Player") {
            return Err(MenuError::failed("等不到读档列表"));
        }
        press(
            &context,
            &["Enter"],
            KeysOptions {
                gap: Some(100),
                via: None,
            },
        )
        .await?;
        context.sleep(2000).await?;
    }
}
