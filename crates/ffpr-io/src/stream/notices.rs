//! One-off notices: system messages, save writes, bestiary registrations, Steam / in-game
//! achievement progress and the FF5 countdown. Each is pushed when it happens, not sampled.

use serde::Serialize;
use serde_json::Value;

use crate::replies::common::{
    ReplyError, boolean_or_false, boolean_or_null, number_or_null, serialize_option_js_f64,
    string_or_null,
};

use super::common::{StreamHeader, event_of, header_of};

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SystemMessageEvent {
    #[serde(flatten)]
    pub header: StreamHeader,
    pub state: Option<String>,
    /// Message key (`MSG_...`); null when the game did not provide one.
    pub id: Option<String>,
    pub text: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SaveWriteEvent {
    #[serde(flatten)]
    pub header: StreamHeader,
    /// Save slot written; null when the list controller had no slot.
    #[serde(serialize_with = "serialize_option_js_f64")]
    pub slot: Option<f64>,
    /// The game's `FileOperationUtility.ResultCode` name (`Success` ...).
    pub result: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BestiaryRegisterEvent {
    #[serde(flatten)]
    pub header: StreamHeader,
    /// Monster id the picture book registered.
    #[serde(serialize_with = "serialize_option_js_f64")]
    pub monster: Option<f64>,
    /// The count the game passed to `Registration`.
    #[serde(serialize_with = "serialize_option_js_f64")]
    pub count: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SteamSetAchievementEvent {
    #[serde(flatten)]
    pub header: StreamHeader,
    /// Steam API name.
    pub api: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SteamSetProgressEvent {
    #[serde(flatten)]
    pub header: StreamHeader,
    /// Steam API name.
    pub api: Option<String>,
    #[serde(serialize_with = "serialize_option_js_f64")]
    pub value: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AchievementProgressEvent {
    #[serde(flatten)]
    pub header: StreamHeader,
    /// `AchievementManager.Type` name.
    pub kind: Option<String>,
    #[serde(serialize_with = "serialize_option_js_f64")]
    pub value: Option<f64>,
    #[serde(serialize_with = "serialize_option_js_f64")]
    pub condition: Option<f64>,
    /// True when the game reports this as an addition.
    pub additional: bool,
    /// The progress after the change (`GetProgress`).
    #[serde(serialize_with = "serialize_option_js_f64")]
    pub now: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TimerStartEvent {
    #[serde(flatten)]
    pub header: StreamHeader,
    /// Remaining seconds, one decimal place.
    #[serde(serialize_with = "serialize_option_js_f64")]
    pub seconds: Option<f64>,
    pub paused: Option<bool>,
    /// Total length in seconds, one decimal place.
    #[serde(serialize_with = "serialize_option_js_f64")]
    pub required: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TimerEndEvent {
    #[serde(flatten)]
    pub header: StreamHeader,
    /// `finished`, `cleared` or `restarted`.
    pub reason: Option<String>,
}

const SYSTEM: &str = "解析 sysmsg 事件";
const SAVE: &str = "解析 save.write 事件";
const BESTIARY: &str = "解析 bestiary.register 事件";
const SET_ACHIEVEMENT: &str = "解析 steam.setAchievement 事件";
const SET_PROGRESS: &str = "解析 steam.setProgress 事件";
const ACHIEVEMENT: &str = "解析 achievement.progress 事件";
const TIMER_START: &str = "解析 timer.start 事件";
const TIMER_END: &str = "解析 timer.end 事件";

pub fn parse_system_message_event(value: &Value) -> Result<SystemMessageEvent, ReplyError> {
    let body = event_of(value, SYSTEM)?;
    Ok(SystemMessageEvent {
        header: header_of(body, SYSTEM)?,
        state: string_or_null(body.get("state"), "sysmsg.state", SYSTEM)?,
        id: string_or_null(body.get("id"), "sysmsg.id", SYSTEM)?,
        text: string_or_null(body.get("text"), "sysmsg.text", SYSTEM)?,
    })
}

pub fn parse_save_write_event(value: &Value) -> Result<SaveWriteEvent, ReplyError> {
    let body = event_of(value, SAVE)?;
    Ok(SaveWriteEvent {
        header: header_of(body, SAVE)?,
        slot: number_or_null(body.get("slot"), "save.write.slot", SAVE)?,
        result: string_or_null(body.get("result"), "save.write.result", SAVE)?,
    })
}

pub fn parse_bestiary_register_event(value: &Value) -> Result<BestiaryRegisterEvent, ReplyError> {
    let body = event_of(value, BESTIARY)?;
    Ok(BestiaryRegisterEvent {
        header: header_of(body, BESTIARY)?,
        monster: number_or_null(body.get("monster"), "bestiary.register.monster", BESTIARY)?,
        count: number_or_null(body.get("count"), "bestiary.register.count", BESTIARY)?,
    })
}

pub fn parse_steam_set_achievement_event(
    value: &Value,
) -> Result<SteamSetAchievementEvent, ReplyError> {
    let body = event_of(value, SET_ACHIEVEMENT)?;
    Ok(SteamSetAchievementEvent {
        header: header_of(body, SET_ACHIEVEMENT)?,
        api: string_or_null(body.get("api"), "steam.setAchievement.api", SET_ACHIEVEMENT)?,
    })
}

pub fn parse_steam_set_progress_event(value: &Value) -> Result<SteamSetProgressEvent, ReplyError> {
    let body = event_of(value, SET_PROGRESS)?;
    Ok(SteamSetProgressEvent {
        header: header_of(body, SET_PROGRESS)?,
        api: string_or_null(body.get("api"), "steam.setProgress.api", SET_PROGRESS)?,
        value: number_or_null(body.get("value"), "steam.setProgress.value", SET_PROGRESS)?,
    })
}

pub fn parse_achievement_progress_event(
    value: &Value,
) -> Result<AchievementProgressEvent, ReplyError> {
    let body = event_of(value, ACHIEVEMENT)?;
    Ok(AchievementProgressEvent {
        header: header_of(body, ACHIEVEMENT)?,
        kind: string_or_null(body.get("kind"), "achievement.progress.kind", ACHIEVEMENT)?,
        value: number_or_null(body.get("value"), "achievement.progress.value", ACHIEVEMENT)?,
        condition: number_or_null(
            body.get("condition"),
            "achievement.progress.condition",
            ACHIEVEMENT,
        )?,
        additional: boolean_or_false(
            body.get("additional"),
            "achievement.progress.additional",
            ACHIEVEMENT,
        )?,
        now: number_or_null(body.get("now"), "achievement.progress.now", ACHIEVEMENT)?,
    })
}

pub fn parse_timer_start_event(value: &Value) -> Result<TimerStartEvent, ReplyError> {
    let body = event_of(value, TIMER_START)?;
    Ok(TimerStartEvent {
        header: header_of(body, TIMER_START)?,
        seconds: number_or_null(body.get("seconds"), "timer.start.seconds", TIMER_START)?,
        paused: boolean_or_null(body.get("paused"), "timer.start.paused", TIMER_START)?,
        required: number_or_null(body.get("required"), "timer.start.required", TIMER_START)?,
    })
}

pub fn parse_timer_end_event(value: &Value) -> Result<TimerEndEvent, ReplyError> {
    let body = event_of(value, TIMER_END)?;
    Ok(TimerEndEvent {
        header: header_of(body, TIMER_END)?,
        reason: string_or_null(body.get("reason"), "timer.end.reason", TIMER_END)?,
    })
}
