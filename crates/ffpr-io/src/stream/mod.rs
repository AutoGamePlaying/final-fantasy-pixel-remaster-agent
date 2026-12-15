//! The one definition of every event the bridge plugin pushes, plus the dispatcher the live layer
//! and the future simulated game share. Known types are narrowed by their own parser; an unknown
//! type becomes `UnknownStreamEvent` with the original record, so a newer bridge adding an event
//! cannot break the stream (the key log still receives the raw record).
//!
//! Corresponds to TypeScript `src/io/stream/index.ts` (`docs/migration-plan.md` §3 L2 and §4).

mod battle;
mod common;
mod dialog;
mod hello;
mod notices;
mod sample;
mod walk;
mod world;

use serde::Serialize;
use serde_json::Value;

use crate::replies::ReplyError;

pub use battle::{
    BattleAbilityRef, BattleActBrief, BattleActEvent, BattleAiEvent, BattleCommandRef,
    BattleConditionRef, BattleHitEvent, BattleItemRef, BattleUnitRef, parse_battle_act_event,
    parse_battle_ai_event, parse_battle_hit_event,
};
pub use common::{StreamHeader, cells_or_null};
pub use dialog::{
    ChoiceOpenEvent, DialogCloseEvent, DialogPlayEvent, parse_choice_open_event,
    parse_dialog_close_event, parse_dialog_play_event,
};
pub use hello::{HelloEvent, parse_hello_event};
pub use notices::{
    AchievementProgressEvent, BestiaryRegisterEvent, SaveWriteEvent, SteamSetAchievementEvent,
    SteamSetProgressEvent, SystemMessageEvent, TimerEndEvent, TimerStartEvent,
    parse_achievement_progress_event, parse_bestiary_register_event, parse_save_write_event,
    parse_steam_set_achievement_event, parse_steam_set_progress_event, parse_system_message_event,
    parse_timer_end_event, parse_timer_start_event,
};
pub use sample::{SampleEvent, parse_sample_event};
pub use walk::{
    WalkEndEvent, WalkProgressEvent, WalkSegment, WalkStartEvent, parse_walk_end_event,
    parse_walk_progress_event, parse_walk_start_event,
};
pub use world::{
    MapChangeEvent, PositionChangeEvent, parse_map_change_event, parse_position_change_event,
};

use common::event_of;

/// An event type this version does not know; the raw record is kept for the key log.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct UnknownStreamEvent {
    /// The `type` string the bridge sent.
    pub raw_type: String,
    /// The whole record, as it arrived.
    pub raw: Value,
}

/// Every pushed event: the known bridge types plus the forward-compatible fallback.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "type")]
pub enum StreamEvent {
    #[serde(rename = "hello")]
    Hello(HelloEvent),
    #[serde(rename = "sample")]
    Sample(Box<SampleEvent>),
    #[serde(rename = "dialog.play")]
    DialogPlay(DialogPlayEvent),
    #[serde(rename = "dialog.close")]
    DialogClose(DialogCloseEvent),
    #[serde(rename = "choice.open")]
    ChoiceOpen(ChoiceOpenEvent),
    #[serde(rename = "sysmsg")]
    SystemMessage(SystemMessageEvent),
    #[serde(rename = "save.write")]
    SaveWrite(SaveWriteEvent),
    #[serde(rename = "bestiary.register")]
    BestiaryRegister(BestiaryRegisterEvent),
    #[serde(rename = "steam.setAchievement")]
    SteamSetAchievement(SteamSetAchievementEvent),
    #[serde(rename = "steam.setProgress")]
    SteamSetProgress(SteamSetProgressEvent),
    #[serde(rename = "achievement.progress")]
    AchievementProgress(AchievementProgressEvent),
    #[serde(rename = "timer.start")]
    TimerStart(TimerStartEvent),
    #[serde(rename = "timer.end")]
    TimerEnd(TimerEndEvent),
    #[serde(rename = "map.change")]
    MapChange(MapChangeEvent),
    #[serde(rename = "pos.change")]
    PositionChange(PositionChangeEvent),
    #[serde(rename = "battle.act")]
    BattleAct(BattleActEvent),
    #[serde(rename = "battle.hit")]
    BattleHit(BattleHitEvent),
    #[serde(rename = "battle.ai")]
    BattleAi(BattleAiEvent),
    #[serde(rename = "walk.start")]
    WalkStart(WalkStartEvent),
    #[serde(rename = "walk.progress")]
    WalkProgress(WalkProgressEvent),
    #[serde(rename = "walk.end")]
    WalkEnd(WalkEndEvent),
    #[serde(rename = "unknown")]
    Unknown(UnknownStreamEvent),
}

/// Narrows one record by its `type`. A known event with a field of the wrong type returns a
/// Chinese error; an unknown type is returned as `UnknownStreamEvent`, never an error.
pub fn parse_stream_event(value: &Value) -> Result<StreamEvent, ReplyError> {
    let body = event_of(value, "解析推流事件")?;
    let Some(event_type) = body
        .get("type")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
    else {
        return Err(ReplyError::new("解析推流事件失败:type 不是字符串"));
    };
    match event_type {
        "hello" => parse_hello_event(value).map(StreamEvent::Hello),
        "sample" => parse_sample_event(value).map(|event| StreamEvent::Sample(Box::new(event))),
        "dialog.play" => parse_dialog_play_event(value).map(StreamEvent::DialogPlay),
        "dialog.close" => parse_dialog_close_event(value).map(StreamEvent::DialogClose),
        "choice.open" => parse_choice_open_event(value).map(StreamEvent::ChoiceOpen),
        "sysmsg" => parse_system_message_event(value).map(StreamEvent::SystemMessage),
        "save.write" => parse_save_write_event(value).map(StreamEvent::SaveWrite),
        "bestiary.register" => {
            parse_bestiary_register_event(value).map(StreamEvent::BestiaryRegister)
        }
        "steam.setAchievement" => {
            parse_steam_set_achievement_event(value).map(StreamEvent::SteamSetAchievement)
        }
        "steam.setProgress" => {
            parse_steam_set_progress_event(value).map(StreamEvent::SteamSetProgress)
        }
        "achievement.progress" => {
            parse_achievement_progress_event(value).map(StreamEvent::AchievementProgress)
        }
        "timer.start" => parse_timer_start_event(value).map(StreamEvent::TimerStart),
        "timer.end" => parse_timer_end_event(value).map(StreamEvent::TimerEnd),
        "map.change" => parse_map_change_event(value).map(StreamEvent::MapChange),
        "pos.change" => parse_position_change_event(value).map(StreamEvent::PositionChange),
        "battle.act" => parse_battle_act_event(value).map(StreamEvent::BattleAct),
        "battle.hit" => parse_battle_hit_event(value).map(StreamEvent::BattleHit),
        "battle.ai" => parse_battle_ai_event(value).map(StreamEvent::BattleAi),
        "walk.start" => parse_walk_start_event(value).map(StreamEvent::WalkStart),
        "walk.progress" => parse_walk_progress_event(value).map(StreamEvent::WalkProgress),
        "walk.end" => parse_walk_end_event(value).map(StreamEvent::WalkEnd),
        _ => Ok(StreamEvent::Unknown(UnknownStreamEvent {
            raw_type: event_type.to_owned(),
            raw: value.clone(),
        })),
    }
}

#[cfg(test)]
mod tests;
