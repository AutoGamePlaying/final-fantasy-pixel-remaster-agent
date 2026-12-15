//! Running from a battle: hold L1+R1 until the battle scene is gone (task 14, 11-05). The
//! caller decides whether this encounter can be fled at all; a boss or a NotEscape formation
//! never reaches here from a rule table, because the executor skips its `逃跑` (Flee) rule.
//!
//! Corresponds to TypeScript `src/skills/battle/fight/flee.ts` (`docs/migration-plan.md` §3 and
//! §6 M5).

use ffpr_data::shared::{format_js_number, py_round};
use ffpr_io::types::GameIO;
use tokio_util::sync::CancellationToken;

use crate::menu::{MenuContext, MenuError, menu_context, show};

use super::poll::back_to_commands;
use super::state::{is_abort_error, list_open, read_menu, target_open};
use super::types::{FleeOptions, FleeResult};

/// 11-05: FF5 escapes with L1+R1 held down for a moment. The bridge's `hold` keeps a virtual
/// gamepad button down for at most 5 s; renewing before that keeps both held. How long the game
/// needs, and whether an open command window swallows the keys, is not verified on the real
/// game yet (11-05 was already a game-over screen), so both are constants to tune there.
pub const FLEE_HOLD_MS: u64 = 2500;
pub const FLEE_TIMEOUT_MS: u64 = 20_000;
pub const FLEE_POLL_MS: u64 = 250;
/// Renew the hold this long before it lapses, so L1+R1 never let go (11-05 live: 8 s held).
pub const FLEE_RENEW_MARGIN_MS: u64 = 1000;
/// Close an open magic/item list or target cursor before holding L1+R1. Never press cancel on
/// the command list itself: that passes the turn to the next character (10-20).
pub const FLEE_CLOSE_MENU: bool = false;

fn seconds_text(seconds: f64) -> String {
    format_js_number(py_round(seconds, 1))
}

/// Let go of both shoulders; the hold's own deadline would release them anyway.
async fn release_flee(context: &MenuContext<'_>) -> Result<(), MenuError> {
    if let Err(error) = context.stop().await {
        // Cancellation belongs to the host, not to a failed release: let the tool boundary see it.
        if is_abort_error(context.cancel) {
            return Err(error);
        }
        // A failed release is harmless: the bridge drops a held button when its ms runs out.
    }
    Ok(())
}

/// Hold L1+R1 until the battle scene is gone or `timeout_ms` runs out. Returns what happened;
/// the caller decides whether the encounter could be fled at all.
pub async fn flee(
    io: &dyn GameIO,
    timeout_ms: Option<u64>,
    options: FleeOptions,
    cancel: &CancellationToken,
) -> Result<FleeResult, MenuError> {
    flee_with(&menu_context(io, cancel), timeout_ms, options).await
}

/// The same loop with an already built typed client (the battle loop reads the menu often).
pub async fn flee_with(
    context: &MenuContext<'_>,
    timeout_ms: Option<u64>,
    options: FleeOptions,
) -> Result<FleeResult, MenuError> {
    let timeout_ms = timeout_ms.unwrap_or(FLEE_TIMEOUT_MS) as f64;
    let started = context.now();
    let before = read_menu(context).await?;
    if !before.battle {
        return Ok(FleeResult {
            fled: false,
            seconds: 0.0,
            reason: "战斗已经结束".to_owned(),
        });
    }
    if options.close_menu == Some(true) && (list_open(&before) || target_open(&before)) {
        back_to_commands(context).await?;
    }
    let mut reason = String::new();
    while context.now() - started < timeout_ms {
        let remaining = timeout_ms - (context.now() - started);
        let hold_ms = (FLEE_HOLD_MS as f64).min(remaining);
        let hold_ms_u64 = hold_ms.max(0.0).round() as u64;
        let left = context.hold("PadL1", true, Some(hold_ms_u64)).await?;
        let right = context.hold("PadR1", true, Some(hold_ms_u64)).await?;
        if !left.ok || !right.ok {
            let err = left.error.as_deref().or(right.error.as_deref());
            reason = format!("按住 L1/R1 失败:{}", show(&err));
            break;
        }
        let renew_at =
            context.now() + (FLEE_POLL_MS as f64).max(hold_ms - FLEE_RENEW_MARGIN_MS as f64);
        while context.now() < renew_at && context.now() - started < timeout_ms {
            context.sleep(FLEE_POLL_MS).await?;
            if !read_menu(context).await?.battle {
                let seconds = (context.now() - started) / 1000.0;
                release_flee(context).await?;
                return Ok(FleeResult {
                    fled: true,
                    seconds,
                    reason: String::new(),
                });
            }
        }
    }
    let seconds = (context.now() - started) / 1000.0;
    release_flee(context).await?;
    Ok(FleeResult {
        fled: false,
        seconds,
        reason: if reason.is_empty() {
            format!("按了 {} 秒还没逃掉", seconds_text(seconds))
        } else {
            reason
        },
    })
}
