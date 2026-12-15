//! Polling and key helpers shared by the battle loop, `act` and `flee` (task 14): read the battle
//! menu until a window has the keys, press a key until a reading shows its effect, cancel back
//! to the command list, and wait for the turn to pass. The old functions narrowed replies and
//! read raw fields; these use the typed client only.
//!
//! Corresponds to TypeScript `src/skills/battle/fight/poll.ts` (`docs/migration-plan.md` §3 and
//! §6 M5).

use ffpr_io::client::KeysOptions;
use ffpr_io::replies::BattleMenu;

use crate::menu::{MenuContext, MenuError};

use super::state::{command_ready, list_open, read_menu, target_open};

/// Press one key through the bridge; callers that need the reply use the client directly.
pub async fn press_key(
    context: &MenuContext<'_>,
    key: &str,
    gap: Option<u64>,
) -> Result<(), MenuError> {
    context
        .keys(
            &[key],
            KeysOptions {
                gap: Some(gap.unwrap_or(120)),
                via: None,
            },
        )
        .await?;
    Ok(())
}

/// Poll the battle menu until `test` holds; returns the last reading either way.
pub async fn wait_for<F>(
    context: &MenuContext<'_>,
    test: F,
    seconds: Option<f64>,
) -> Result<BattleMenu, MenuError>
where
    F: Fn(&BattleMenu) -> bool,
{
    let end = context.now() + seconds.unwrap_or(1.5) * 1000.0;
    let mut menu = read_menu(context).await?;
    while !test(&menu) && context.now() < end {
        context.sleep(80).await?;
        menu = read_menu(context).await?;
    }
    Ok(menu)
}

/// Press `key` until the reading shows `done`: a window that just opened ignores keys for
/// a moment (its `inputWait`), so a press can be lost (10-20, the target confirm).
pub async fn press_until<F>(
    context: &MenuContext<'_>,
    key: &str,
    done: F,
    tries: Option<usize>,
) -> Result<BattleMenu, MenuError>
where
    F: Fn(&BattleMenu) -> bool,
{
    let mut menu = read_menu(context).await?;
    // A killing blow can end the fight before the next command needs a key. Every later Enter
    // would land on the field; the fake game toggled a parked chocobo with it (11-23, 577).
    if !menu.battle {
        return Ok(menu);
    }
    for _ in 0..tries.unwrap_or(3) {
        context
            .keys(
                &[key],
                KeysOptions {
                    gap: Some(100),
                    via: None,
                },
            )
            .await?;
        menu = wait_for(context, &done, Some(0.7)).await?;
        if !menu.battle || done(&menu) {
            break;
        }
    }
    Ok(menu)
}

/// Cancel out of a magic list or target cursor until the command list has the keys. Only while
/// one is open: on the command list itself the cancel key passes the turn to the next character
/// (10-20).
pub async fn back_to_commands(context: &MenuContext<'_>) -> Result<(), MenuError> {
    for _ in 0..4 {
        let menu = wait_for(
            context,
            |reading| command_ready(reading) || list_open(reading) || target_open(reading),
            Some(1.0),
        )
        .await?;
        if command_ready(&menu) {
            return Ok(());
        }
        if !(list_open(&menu) || target_open(&menu)) {
            return Ok(());
        }
        context
            .keys(
                &["Backspace"],
                KeysOptions {
                    gap: Some(150),
                    via: None,
                },
            )
            .await?;
    }
    Ok(())
}

/// Wait until this actor's command is in, so the next reading is someone else's turn.
pub async fn turn_over(context: &MenuContext<'_>, actor: &str) -> Result<(), MenuError> {
    wait_for(
        context,
        |menu| !command_ready(menu) || menu.actor.as_deref() != Some(actor),
        Some(3.0),
    )
    .await?;
    Ok(())
}
