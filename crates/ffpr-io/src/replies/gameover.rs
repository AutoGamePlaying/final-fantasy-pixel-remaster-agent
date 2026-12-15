//! FF5's game-over prompts, shared by `sample.gameover` and the `gameover` query (bridge
//! 0.14.3/0.14.4). `pos.state` stays `Event` while one is open, so callers must read this
//! object instead of dialog/title/saveui (`bridge/README.md` `倒计时和游戏结束`).
//!
//! Corresponds to TypeScript `src/io/replies/gameover.ts`.

use serde::Serialize;
use serde_json::Value;

use super::common::{
    ReplyError, boolean_or_false, int_or_null, name_or_null, record_or_null, reply_member,
    string_or_null,
};

/// Autosave row displayed inside the continue prompt.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GameoverAutosave {
    /// The autosave row's map text as shown, floor included (e.g. `"卡纳克城 1 层"`).
    pub map: Option<String>,
    /// The slot label as shown (`"自动保存"`).
    pub label: Option<String>,
    /// The save timestamp as shown; this is the save's time, not the play time.
    pub time: Option<String>,
}

/// Which game-over prompt is currently open.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
pub enum GameoverPrompt {
    #[serde(rename = "continue")]
    Continue,
    #[serde(rename = "to-title")]
    ToTitle,
}

/// Game-over prompt state.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Gameover {
    /// True while either prompt is open.
    pub open: bool,
    /// `continue` is the "load the latest save?" box; `to-title` asks to return to the title.
    pub prompt: Option<GameoverPrompt>,
    /// The game's popup state name (`SaveLoadPopup`, `BackTitlePopup`, `CommandSelect` ...).
    pub state: Option<String>,
    /// `0` is `是` (Yes) and `1` is `否` (No); `None` when the cursor cannot be read.
    pub cursor: Option<i64>,
    /// The autosave row in the continue box; `None` in the title box or when not drawn.
    pub autosave: Option<GameoverAutosave>,
}

/// Parses a `gameover` object from either `sample.gameover` or `query("gameover")`.
pub fn parse_gameover_value(
    value: Option<&Value>,
    path: &str,
    action: &str,
) -> Result<Option<Gameover>, ReplyError> {
    let Some(body) = record_or_null(value, path, action)? else {
        return Ok(None);
    };
    let prompt_raw = string_or_null(body.get("prompt"), &format!("{path}.prompt"), action)?;
    let prompt = match prompt_raw.as_deref() {
        Some("continue") => Some(GameoverPrompt::Continue),
        Some("to-title") => Some(GameoverPrompt::ToTitle),
        _ => None,
    };
    Ok(Some(Gameover {
        open: boolean_or_false(body.get("open"), &format!("{path}.open"), action)?,
        prompt,
        state: string_or_null(body.get("state"), &format!("{path}.state"), action)?,
        cursor: int_or_null(body.get("cursor"), &format!("{path}.cursor"), action)?,
        autosave: parse_autosave(body.get("autosave"), &format!("{path}.autosave"), action)?,
    }))
}

const ACTION: &str = "查游戏结束";

/// Parses a `query("gameover")` reply.
pub fn parse_gameover(reply: &Value) -> Result<Gameover, ReplyError> {
    let member = reply_member(reply, "gameover", ACTION)?;
    Ok(
        parse_gameover_value(member, "gameover", ACTION)?.unwrap_or(Gameover {
            open: false,
            prompt: None,
            state: None,
            cursor: None,
            autosave: None,
        }),
    )
}

fn parse_autosave(
    value: Option<&Value>,
    path: &str,
    action: &str,
) -> Result<Option<GameoverAutosave>, ReplyError> {
    let Some(body) = record_or_null(value, path, action)? else {
        return Ok(None);
    };
    Ok(Some(GameoverAutosave {
        map: name_or_null(body.get("map"), &format!("{path}.map"), action)?,
        label: name_or_null(body.get("label"), &format!("{path}.label"), action)?,
        time: string_or_null(body.get("time"), &format!("{path}.time"), action)?,
    }))
}
