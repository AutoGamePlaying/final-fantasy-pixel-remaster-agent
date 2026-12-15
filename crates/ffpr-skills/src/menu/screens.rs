//! Free-form virtual-pad presses for menu screens no other skill understands. Story paging,
//! FieldHelp and naming live in `skills/story`; this module contains no second story loop.
//!
//! Corresponds to TypeScript `src/skills/menu/screens.ts` (`docs/migration-plan.md` §6 M5).

use ffpr_io::client::KeysOptions;
use ffpr_io::types::GameIO;
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use super::context::{MenuError, menu_context, press};

/// Keys `press` accepts: the gamepad's buttons as bridge 0.10.0 names them.
pub const PRESS_KEYS: &[&str] = &[
    "Enter",
    "Backspace",
    "Up",
    "Down",
    "Left",
    "Right",
    "Tab",
    "PadStart",
    "PadWest",
];

/// Validates the `press` argument: 1–6 keys, all from [`PRESS_KEYS`].
pub fn press_keys(value: &Value) -> Result<Vec<String>, MenuError> {
    let keys: Vec<String> = match value.as_array() {
        Some(raw) => raw
            .iter()
            .map(|item| item.as_str().unwrap_or("").to_owned())
            .collect(),
        None => Vec::new(),
    };
    if keys.is_empty() {
        return Err(MenuError::failed("press 至少要 1 个按键"));
    }
    if keys.len() > 6 {
        return Err(MenuError::failed(format!(
            "press 一次最多按 6 个键,这次给了 {} 个",
            keys.len()
        )));
    }
    let invalid: Vec<&str> = keys
        .iter()
        .map(String::as_str)
        .filter(|key| !PRESS_KEYS.contains(key))
        .collect();
    if !invalid.is_empty() {
        let bad: Vec<&str> = invalid
            .into_iter()
            .map(|key| if key.is_empty() { "?" } else { key })
            .collect();
        return Err(MenuError::failed(format!(
            "press 不接受这些键:{};可选:{}",
            bad.join("、"),
            PRESS_KEYS.join("、")
        )));
    }
    Ok(keys)
}

/// Press the keys through the game's virtual pad and give the screen a moment to change.
pub async fn press_on_screen<S: AsRef<str>>(
    io: &dyn GameIO,
    keys: &[S],
    cancel: &CancellationToken,
) -> Result<(), MenuError> {
    let context = menu_context(io, cancel);
    press(
        &context,
        keys,
        KeysOptions {
            gap: Some(250),
            via: Some("game".to_owned()),
        },
    )
    .await?;
    context.sleep(500).await?;
    Ok(())
}
