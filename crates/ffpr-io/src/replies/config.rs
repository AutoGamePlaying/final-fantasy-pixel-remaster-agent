//! `query("config")`: the game's saved settings and the running battle's auto switch (bridge
//! 0.14.2). Indices are the raw values in `ConfigSaveData`; `battleMode` is the game's own
//! wait/active mapping. `battleAuto` is the current battle's switch, `None` outside battle;
//! `isKeepAutoBattle` only says whether to carry it across battles.
//!
//! Corresponds to TypeScript `src/io/replies/config.ts`.

use serde::Serialize;
use serde_json::Value;

use super::common::{
    ReplyError, boolean_or_null, int_or_null, name_or_null, record_or_null, reply_member,
    string_or_null,
};

/// Mapped ATB battle mode (`wait` / `active`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum BattleMode {
    Wait,
    Active,
}

/// Reply payload of `query("config")`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GameConfig {
    pub is_keep_auto_battle: Option<bool>,
    pub battle_mode_index: Option<i64>,
    /// `wait` / `active` from the game's own mapping; `None` when it cannot be mapped.
    pub battle_mode: Option<BattleMode>,
    pub battle_speed_index: Option<i64>,
    pub battle_message_speed_index: Option<i64>,
    pub message_speed: Option<i64>,
    /// Raw `IsAutoDash` value (`0`/`1` on FF5).
    pub is_auto_dash: Option<i64>,
    pub reequip_index: Option<i64>,
    pub is_cursor_memory: Option<bool>,
    /// Raw `BattleModeButton` enum value.
    pub battle_mode_button: Option<i64>,
    pub battle_mode_button_name: Option<String>,
    /// Current battle's auto switch; `None` outside battle.
    pub battle_auto: Option<bool>,
}

const ACTION: &str = "查设置";

/// Parses a `query("config")` reply; returns `Ok(None)` when the `config` member is absent or
/// `null`.
pub fn parse_config(reply: &Value) -> Result<Option<GameConfig>, ReplyError> {
    let member = reply_member(reply, "config", ACTION)?;
    let Some(body) = record_or_null(member, "config", ACTION)? else {
        return Ok(None);
    };
    let mode_raw = string_or_null(body.get("battleMode"), "config.battleMode", ACTION)?;
    let battle_mode = match mode_raw.as_deref() {
        Some("wait") => Some(BattleMode::Wait),
        Some("active") => Some(BattleMode::Active),
        _ => None,
    };
    Ok(Some(GameConfig {
        is_keep_auto_battle: boolean_or_null(
            body.get("isKeepAutoBattle"),
            "config.isKeepAutoBattle",
            ACTION,
        )?,
        battle_mode_index: int_or_null(
            body.get("battleModeIndex"),
            "config.battleModeIndex",
            ACTION,
        )?,
        battle_mode,
        battle_speed_index: int_or_null(
            body.get("battleSpeedIndex"),
            "config.battleSpeedIndex",
            ACTION,
        )?,
        battle_message_speed_index: int_or_null(
            body.get("battleMessageSpeedIndex"),
            "config.battleMessageSpeedIndex",
            ACTION,
        )?,
        message_speed: int_or_null(body.get("messageSpeed"), "config.messageSpeed", ACTION)?,
        is_auto_dash: int_or_null(body.get("isAutoDash"), "config.isAutoDash", ACTION)?,
        reequip_index: int_or_null(body.get("reequipIndex"), "config.reequipIndex", ACTION)?,
        is_cursor_memory: boolean_or_null(
            body.get("isCursorMemory"),
            "config.isCursorMemory",
            ACTION,
        )?,
        battle_mode_button: int_or_null(
            body.get("battleModeButton"),
            "config.battleModeButton",
            ACTION,
        )?,
        battle_mode_button_name: name_or_null(
            body.get("battleModeButtonName"),
            "config.battleModeButtonName",
            ACTION,
        )?,
        battle_auto: boolean_or_null(body.get("battleAuto"), "config.battleAuto", ACTION)?,
    }))
}
