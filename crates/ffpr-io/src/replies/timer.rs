//! The FF5 on-screen countdown carried by `pos` and `sample` (bridge 0.14.3). An older bridge
//! has no such object, so `None` means "watch nothing" rather than "no countdown".
//!
//! Corresponds to TypeScript `src/io/replies/timer.ts`.

use serde::Serialize;
use serde_json::Value;

use super::common::{
    ReplyError, boolean_or_false, boolean_or_null, number_or_null, record_or_null,
    serialize_option_js_f64,
};

/// On-screen countdown state.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct GameTimer {
    /// True while the game draws the countdown (`GrobalTimer.IsDisplayUI` and not finished).
    pub active: bool,
    /// Seconds left, two decimals and never negative; `None` while no countdown is shown.
    #[serde(serialize_with = "serialize_option_js_f64")]
    pub seconds: Option<f64>,
    /// True while the game's timer is paused (some menus); `None` while no countdown is shown.
    pub paused: Option<bool>,
}

/// Parses a timer object from a `pos` or `sample` body.
pub fn parse_timer(
    value: Option<&Value>,
    path: &str,
    action: &str,
) -> Result<Option<GameTimer>, ReplyError> {
    let Some(body) = record_or_null(value, path, action)? else {
        return Ok(None);
    };
    let seconds = number_or_null(body.get("seconds"), &format!("{path}.seconds"), action)?;
    Ok(Some(GameTimer {
        active: boolean_or_false(body.get("active"), &format!("{path}.active"), action)?,
        seconds: seconds.filter(|&value| value >= 0.0),
        paused: boolean_or_null(body.get("paused"), &format!("{path}.paused"), action)?,
    }))
}
