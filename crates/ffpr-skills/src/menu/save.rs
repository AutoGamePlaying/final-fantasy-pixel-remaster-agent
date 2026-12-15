//! Saving from the field menu, checked against the save list the bridge reads. Hard rule: this
//! project writes slot 20 only. The highlighted slot is read before the confirming Enter; if it
//! is not 20, nothing is confirmed and a Chinese error is returned. The countdown guard is kept
//! from 11-10's Karnak escape (18/19 seconds left, each save froze half a minute into slot 20).
//!
//! Corresponds to TypeScript `src/skills/menu/save.ts` (`docs/migration-plan.md` §6 M5).

use ffpr_io::client::KeysOptions;
use ffpr_io::replies::SaveUi;
use ffpr_io::types::GameIO;
use tokio_util::sync::CancellationToken;

use super::context::{MenuContext, MenuError, menu_context, press};
use super::cursor::steer;
use super::format::show;
use super::menu::{leave_menu, wait_menu};
use super::slots::{SAVE_SLOT, highlighted_slot};

/// Under a running countdown this close to zero, saving would trap that time in slot 20.
pub const DEFAULT_SAVE_TIMER_MIN_SECONDS: u64 = 300;

/// Poll the save list until `ok(&ui)` holds or the time is up; returns the last read.
pub async fn save_ui<F>(
    context: &MenuContext<'_>,
    mut ok: F,
    timeout: Option<f64>,
) -> Result<SaveUi, MenuError>
where
    F: FnMut(&SaveUi) -> bool,
{
    let timeout = timeout.unwrap_or(3.0);
    let deadline = context.now() + timeout * 1000.0;
    loop {
        let ui = context.saveui().await?;
        if ok(&ui) || context.now() > deadline {
            return Ok(ui);
        }
        context.sleep(150).await?;
    }
}

/// Move the list cursor onto `slot` by display position. The old save helper sends the whole run
/// in one key command and then reads the list, which is enough because the slot is checked again
/// immediately before the confirming Enter.
pub async fn move_to_slot(
    context: &MenuContext<'_>,
    ui: &SaveUi,
    slot: i64,
) -> Result<Option<SaveUi>, MenuError> {
    let Some(target_idx) = ui.slots.iter().position(|&entry| entry == slot) else {
        return Ok(None);
    };
    let target = target_idx as i64;
    let mut current = ui.clone();
    for _ in 0..(ui.slots.len() + 2) {
        if highlighted_slot(&current) == Some(slot) {
            return Ok(Some(current));
        }
        let at = current.cursor.unwrap_or(0);
        let key = if target > at { "Down" } else { "Up" };
        let spec = format!("{key}*{}", target.abs_diff(at));
        press(
            context,
            &[spec.as_str()],
            KeysOptions {
                gap: Some(150),
                via: None,
            },
        )
        .await?;
        current = context.saveui().await?;
    }
    if highlighted_slot(&current) == Some(slot) {
        Ok(Some(current))
    } else {
        Ok(None)
    }
}

/// Save to slot 20 from the main menu, checking every step through the typed client: the Save
/// command and whether it is enabled, the highlighted slot id before confirming, and the save
/// counter afterwards. Waits for each screen to open: on the LAN link the readings come faster
/// than the menus open (10-20: a world-map save read as greyed).
pub async fn save_game(
    io: &dyn GameIO,
    timer_min_seconds: Option<u64>,
    cancel: &CancellationToken,
) -> Result<String, MenuError> {
    let timer_min_seconds = timer_min_seconds.unwrap_or(DEFAULT_SAVE_TIMER_MIN_SECONDS);
    let context = menu_context(io, cancel);
    let before = context.pos().await?;
    if before.state.as_deref() != Some("Player") {
        return Err(MenuError::failed(format!(
            "现在不能打开菜单(状态 {})",
            show(&before.state)
        )));
    }
    let sample = context.sample().await?;
    if sample
        .gameover
        .as_ref()
        .is_some_and(|gameover| gameover.open)
    {
        return Err(MenuError::failed("游戏结束弹窗开着，不能存档"));
    }
    // 11-10: a save with a minute left is a dead end because the countdown is frozen into the
    // save. An older bridge has no timer field at all, so this guard does nothing there.
    if let Some(timer) = sample.timer.as_ref()
        && timer.active
        && let Some(seconds) = timer.seconds
        && seconds < timer_min_seconds as f64
    {
        let left = seconds.floor().max(0.0) as i64;
        return Err(MenuError::failed(format!(
            "倒计时只剩 {left} 秒，存档会把这段时间固定在 {SAVE_SLOT} 号位;\
             剩不到 {timer_min_seconds} 秒不存"
        )));
    }
    let result = save_from_menu(&context, before.saves.unwrap_or(0)).await;
    leave_menu(io, cancel).await?;
    result
}

async fn save_from_menu(context: &MenuContext<'_>, saves: i64) -> Result<String, MenuError> {
    press(
        context,
        &["Tab"],
        KeysOptions {
            gap: Some(100),
            via: None,
        },
    )
    .await?;
    let menu = wait_menu(
        context,
        |value| value.open && !value.commands.is_empty(),
        None,
    )
    .await?;
    let save_command = menu
        .commands
        .iter()
        .position(|command| command.id.as_deref() == Some("Save"));
    let Some(save_command) = save_command else {
        return Err(MenuError::failed(format!("菜单没有打开:{}", show(&menu))));
    };
    if !menu.commands[save_command].enabled {
        return Err(MenuError::failed(
            "这里不能存档(「保存」是灰的),要到世界地图或存档点",
        ));
    }

    if !steer(
        || async { Ok(context.menu().await?.cursor) },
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
        save_command as i64,
        None,
    )
    .await?
    {
        return Err(MenuError::failed("光标没能移到「保存」"));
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
    let opened = save_ui(context, |value| value.open && !value.slots.is_empty(), None).await?;
    if !opened.open {
        return Err(MenuError::failed("存档列表没有打开"));
    }
    if move_to_slot(context, &opened, SAVE_SLOT).await?.is_none() {
        return Err(MenuError::failed(format!("光标没能移到存档位 {SAVE_SLOT}")));
    }

    // Hard rule: read the highlighted slot again immediately before the confirming Enter. A
    // confirmation popup follows this Enter, so this is the last readable position.
    let checked = context.saveui().await?;
    let highlighted = highlighted_slot(&checked);
    if !checked.open
        || highlighted != Some(SAVE_SLOT)
        || checked.current.unwrap_or(SAVE_SLOT) != SAVE_SLOT
    {
        return Err(MenuError::failed(format!(
            "存档前光标不在 {SAVE_SLOT} 号位(读到 {}),没有按确认",
            show(&highlighted)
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

    // An occupied slot asks "overwrite?" with the cursor on No; an empty one saves at once.
    for confirm in [&[][..], &["Left", "Enter"][..]] {
        if !confirm.is_empty() {
            let still = context.saveui().await?;
            if still.open && highlighted_slot(&still) != Some(SAVE_SLOT) {
                return Err(MenuError::failed(format!(
                    "覆盖确认前光标不在 {SAVE_SLOT} 号位(读到 {}),没有按确认",
                    show(&highlighted_slot(&still))
                )));
            }
            press(
                context,
                confirm,
                KeysOptions {
                    gap: Some(300),
                    via: None,
                },
            )
            .await?;
        }
        let deadline = context.now() + 2000.0;
        while context.now() < deadline {
            let after = context.pos().await?;
            if after.saves.unwrap_or(0) > saves {
                press(
                    context,
                    &["Enter"],
                    KeysOptions {
                        gap: Some(300),
                        via: None,
                    },
                )
                .await?; // the "saved" message
                return Ok(format!(
                    "已存到 {SAVE_SLOT} 号位(第 {} 次存档)",
                    show(&after.saves)
                ));
            }
            context.sleep(200).await?;
        }
    }
    Err(MenuError::failed("存档计数没有增加,可能没存上"))
}
