//! `send("story")`: page the dialog at reading speed until the game needs a decision. The pilot
//! agent (`machine/pilot-agent.ps1` `Invoke-Story`) stops on a choice, a battle, a shop/menu, a
//! naming box or when the player is free again; it never answers a choice. `pages` counts the
//! Enter presses it made.
//!
//! Corresponds to TypeScript `src/io/replies/story.ts`.

use serde::Serialize;
use serde_json::Value;

use super::common::{
    Cell, ReplyError, cell_or_null, direct_reply, error_of, int_or_null, ok_of, string_or_null,
    strings_or_empty,
};

/// Reply of `send("story")`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StoryResult {
    pub ok: bool,
    /// Failure text when `ok` is false (e.g. timeout); `None` otherwise.
    pub error: Option<String>,
    /// Why paging stopped: `choice`, `battle`, `free`, `textinput`, `state:<MainState>` ...;
    /// `None` on failure.
    pub stop: Option<String>,
    /// Choice kind (`select` / `multiple`) when it stopped on a choice.
    pub kind: Option<String>,
    /// Choice labels when it stopped on a choice.
    pub options: Vec<String>,
    /// Dialog pages advanced in this call.
    pub pages: i64,
    /// Map when it stopped on the free field; `None` otherwise.
    pub map: Option<i64>,
    /// Cell when it stopped on the free field; `None` otherwise.
    pub cell: Option<Cell>,
}

const ACTION: &str = "翻剧情";

/// Parses a `send("story")` reply.
pub fn parse_story(reply: &Value) -> Result<StoryResult, ReplyError> {
    let body = direct_reply(reply, ACTION)?;
    Ok(StoryResult {
        ok: ok_of(body, ACTION)?,
        error: error_of(body, ACTION)?,
        stop: string_or_null(body.get("stop"), "stop", ACTION)?,
        kind: string_or_null(body.get("kind"), "kind", ACTION)?,
        options: strings_or_empty(body.get("options"), "options", ACTION)?,
        pages: int_or_null(body.get("pages"), "pages", ACTION)?.unwrap_or(0),
        map: int_or_null(body.get("map"), "map", ACTION)?,
        cell: cell_or_null(body.get("cell"), "cell", ACTION)?,
    })
}
