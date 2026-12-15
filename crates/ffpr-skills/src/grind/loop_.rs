//! The grind loop (docs/game-split.md §3.3 `grind`, §4 `skills/grind/loop` and §5 task I). Walk
//! inside one map/area, fight every encounter with the ordinary battle entry, recover through
//! `skills/recovery`, and stop on a target or an explicit budget. The loop is code: no model call
//! per step.
//!
//! The result distinguishes "target reached", "budget used up", "blocked by the game" and
//! "progress could not be read" (docs/migration-plan.md §7 item 8). A bestiary target that this
//! area's data cannot meet is reported before the first step; a chocobo is left before walking
//! (11-10); a ship is only ground when the live sea region really has formations (11-11/11-12).
//!
//! Corresponds to TypeScript `src/skills/grind/loop.ts`.

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use ffpr_data::shared::{format_js_number, js_round};
use ffpr_data::{Cell, GameData, cell_key};
use ffpr_io::replies::EncounterTable;
use ffpr_io::{GameIO, create_game_client};
use serde::ser::SerializeMap;
use serde::{Deserialize, Serialize, Serializer};
use thiserror::Error;
use tokio_util::sync::CancellationToken;

use super::state::{GrindSnapshot, JsF64, SnapshotRead, SnapshotStage, needs_rest, read_snapshot};
use super::targets::{
    Availability, BestiaryBudgetItem, BestiaryBudgetOptions, GrindTarget, ProgressRead,
    ProgressStage, TargetProgress, availability, bestiary_budget_stop, plan_bestiary_budget,
    read_progress, refresh_bestiary_budget,
};
use super::walk::{GrindPacer, OnFootResult, PaceOutcome, ensure_on_foot};
use crate::battle::fight::{BattleHooks, RegularOptions, regular};
use crate::move_::{
    BattleStepResult, BoxFuture, FightHook, MoveBudget, MoveMode, MoveSession, NavigateError,
    NavigateOptions, NavigateResult, ReadPositionOptions, ReadPositionResult, SayHook,
    create_move_session, navigate, read_position,
};
use crate::recovery::{
    HealPartyOptions, HealPartyResult, InnTarget, SleepAtInnOptions, SleepAtInnResult, heal_party,
    sleep_at_inn,
};
use crate::travel::{TravelOptions, TravelToCellOptions, travel_to_cell};

pub const DEFAULT_GRIND_MINUTES: f64 = 20.0;
pub const DEFAULT_GRIND_REST_HP_PERCENT: f64 = 40.0;
pub const DEFAULT_GRIND_REST_MP_PERCENT: f64 = 25.0;
pub const DEFAULT_GRIND_NO_PROGRESS_BATTLES: i64 = 20;
pub const DEFAULT_GRIND_BLOCKED_STEPS: i64 = 8;

/// Errors thrown by option validation (TypeScript `throw new Error`).
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("{0}")]
pub struct GrindError(pub String);

impl GrindError {
    pub fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

/// One walking step result exposed through the travel seam.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TravelStep {
    pub reached: bool,
    pub detail: String,
}

/// Result of one field recovery pass.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "kebab-case",
    rename_all_fields = "camelCase"
)]
pub enum RecoverStep {
    Recovered { detail: String },
    NeedsRest { detail: String },
    Unknown { detail: String },
}

/// Which read a report could not complete.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum GrindUnknownStage {
    Position,
    Party,
    Encounters,
    Bestiary,
    BlueMagic,
    Level,
    Gil,
    Data,
}

impl GrindUnknownStage {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Position => "position",
            Self::Party => "party",
            Self::Encounters => "encounters",
            Self::Bestiary => "bestiary",
            Self::BlueMagic => "blueMagic",
            Self::Level => "level",
            Self::Gil => "gil",
            Self::Data => "data",
        }
    }
}

/// Why the grind stopped as blocked.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum GrindBlockedReason {
    NotInArea,
    NoEncounters,
    Ride,
    Story,
    MapChanged,
    NoStep,
    BattleFailed,
    Wiped,
    Rest,
    ReturnFailed,
    BestiaryDeferred,
    BestiaryMissable,
    Error,
}

impl GrindBlockedReason {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NotInArea => "not-in-area",
            Self::NoEncounters => "no-encounters",
            Self::Ride => "ride",
            Self::Story => "story",
            Self::MapChanged => "map-changed",
            Self::NoStep => "no-step",
            Self::BattleFailed => "battle-failed",
            Self::Wiped => "wiped",
            Self::Rest => "rest",
            Self::ReturnFailed => "return-failed",
            Self::BestiaryDeferred => "bestiary-deferred",
            Self::BestiaryMissable => "bestiary-missable",
            Self::Error => "error",
        }
    }
}

/// Why the grind stopped at a budget.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum GrindBudgetReason {
    Minutes,
    Battles,
    NoProgress,
}

impl GrindBudgetReason {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Minutes => "minutes",
            Self::Battles => "battles",
            Self::NoProgress => "no-progress",
        }
    }
}

/// Type-specific part of a [`GrindReport`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GrindReportOutcome {
    Done,
    Budget {
        reason: GrindBudgetReason,
    },
    Blocked {
        reason: GrindBlockedReason,
    },
    Unknown {
        stage: GrindUnknownStage,
        error: String,
    },
}

impl GrindReportOutcome {
    pub const fn kind(&self) -> &'static str {
        match self {
            Self::Done => "done",
            Self::Budget { .. } => "budget",
            Self::Blocked { .. } => "blocked",
            Self::Unknown { .. } => "unknown",
        }
    }
}

/// The structured result of one grind call.
#[derive(Debug, Clone, PartialEq)]
pub struct GrindReport {
    pub minutes: f64,
    pub battles: i64,
    pub gold: Option<i64>,
    pub gold_gained: Option<i64>,
    pub min_level: Option<i64>,
    pub level_gained: i64,
    pub bestiary: Vec<String>,
    pub blue_magic: Vec<String>,
    pub rests: i64,
    /// Chinese display text; control flow uses `outcome`.
    pub detail: String,
    pub progress: Option<TargetProgress>,
    pub outcome: GrindReportOutcome,
}

impl GrindReport {
    pub const fn kind(&self) -> &'static str {
        self.outcome.kind()
    }

    pub const fn budget_reason(&self) -> Option<GrindBudgetReason> {
        match &self.outcome {
            GrindReportOutcome::Budget { reason } => Some(*reason),
            _ => None,
        }
    }

    pub const fn blocked_reason(&self) -> Option<GrindBlockedReason> {
        match &self.outcome {
            GrindReportOutcome::Blocked { reason } => Some(*reason),
            _ => None,
        }
    }

    pub const fn unknown_stage(&self) -> Option<GrindUnknownStage> {
        match &self.outcome {
            GrindReportOutcome::Unknown { stage, .. } => Some(*stage),
            _ => None,
        }
    }

    pub fn error(&self) -> Option<&str> {
        match &self.outcome {
            GrindReportOutcome::Unknown { error, .. } => Some(error.as_str()),
            _ => None,
        }
    }
}

impl Serialize for GrindReport {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("minutes", &JsF64(self.minutes))?;
        map.serialize_entry("battles", &self.battles)?;
        map.serialize_entry("gold", &self.gold)?;
        map.serialize_entry("goldGained", &self.gold_gained)?;
        map.serialize_entry("minLevel", &self.min_level)?;
        map.serialize_entry("levelGained", &self.level_gained)?;
        map.serialize_entry("bestiary", &self.bestiary)?;
        map.serialize_entry("blueMagic", &self.blue_magic)?;
        map.serialize_entry("rests", &self.rests)?;
        map.serialize_entry("detail", &self.detail)?;
        map.serialize_entry("progress", &self.progress)?;
        match &self.outcome {
            GrindReportOutcome::Done => {
                map.serialize_entry("kind", "done")?;
                map.serialize_entry("reason", "targets")?;
            }
            GrindReportOutcome::Budget { reason } => {
                map.serialize_entry("kind", "budget")?;
                map.serialize_entry("reason", reason)?;
            }
            GrindReportOutcome::Blocked { reason } => {
                map.serialize_entry("kind", "blocked")?;
                map.serialize_entry("reason", reason)?;
            }
            GrindReportOutcome::Unknown { stage, error } => {
                map.serialize_entry("kind", "unknown")?;
                map.serialize_entry("stage", stage)?;
                map.serialize_entry("error", error)?;
            }
        }
        map.end()
    }
}

/// Options for one grind call.
#[derive(Default)]
pub struct GrindOptions<'a> {
    /// The one map to stay on; a map change stops the grind.
    pub map_id: i64,
    /// The data area id whose encounter rows are the target set; `None` uses the map's own rows.
    pub area_id: Option<i64>,
    pub targets: Vec<GrindTarget>,
    /// Wall-clock cap (default 20 minutes, the old tool's default).
    pub max_minutes: Option<f64>,
    /// Battle cap for this call (default no cap); checked before the next step.
    pub max_battles: Option<i64>,
    /// Consecutive battles without any target progress before stopping (default 20).
    pub max_no_progress_battles: Option<i64>,
    /// Consecutive steps the walker cannot take before stopping (default 8).
    pub max_blocked_steps: Option<i64>,
    pub rest_hp_percent: Option<f64>,
    pub rest_mp_percent: Option<f64>,
    /// An inn near the grind area. 11-04: when short of money or a bestiary entry, farm near a
    /// town with an inn and sleep instead of selling gear in use; without one a hurt party stops.
    pub inn: Option<InnTarget>,
    /// Task 68 cap for an ordinary low-probability monster (default 15 battles).
    pub bestiary_defer_battles: Option<i64>,
    /// Task 68 cap for a missable monster (default 40 minutes).
    pub bestiary_missable_minutes: Option<f64>,
    /// Monsters the caller knows are missable (profile data; optional).
    pub missable_monster_ids: Option<Vec<i64>>,
    pub battle: Option<BattleHooks>,
    pub session: Option<&'a mut MoveSession>,
    pub say: Option<SayHook<'a>>,
}

/// Future returned by the battle seam.
pub type GrindFightFuture<'a> = BoxFuture<'a, Result<BattleStepResult, String>>;
type GrindFightFn<'a> = Box<
    dyn for<'b> FnMut(&'b dyn GameIO, &'b CancellationToken, BattleHooks) -> GrindFightFuture<'b>
        + Send
        + 'a,
>;

/// Test/host seam for `battle.regular`; defaults to a regular battle with the wipe check.
#[derive(Clone)]
pub struct GrindFightHook<'a> {
    inner: Arc<Mutex<GrindFightFn<'a>>>,
}

impl<'a> GrindFightHook<'a> {
    pub fn new<F>(hook: F) -> Self
    where
        F: for<'b> FnMut(
                &'b dyn GameIO,
                &'b CancellationToken,
                BattleHooks,
            ) -> GrindFightFuture<'b>
            + Send
            + 'a,
    {
        Self {
            inner: Arc::new(Mutex::new(Box::new(hook))),
        }
    }

    pub async fn call<'b>(
        &self,
        io: &'b dyn GameIO,
        cancel: &'b CancellationToken,
        hooks: BattleHooks,
    ) -> Result<BattleStepResult, String> {
        let future: GrindFightFuture<'b> = {
            let mut guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            (**guard)(io, cancel, hooks)
        };
        future.await
    }
}

/// Future returned by the walking seam.
pub type GrindMoveFuture<'a> = BoxFuture<'a, Result<NavigateResult, String>>;
type GrindMoveFn<'a> = Box<
    dyn for<'b> FnMut(
            &'b dyn GameIO,
            &'b CancellationToken,
            Cell,
            NavigateOptions<'b>,
        ) -> GrindMoveFuture<'b>
        + Send
        + 'a,
>;

/// Test/host seam for `skills/move.navigate`; defaults to `navigate` limited to this map.
#[derive(Clone)]
pub struct GrindMoveHook<'a> {
    inner: Arc<Mutex<GrindMoveFn<'a>>>,
}

impl<'a> GrindMoveHook<'a> {
    pub fn new<F>(hook: F) -> Self
    where
        F: for<'b> FnMut(
                &'b dyn GameIO,
                &'b CancellationToken,
                Cell,
                NavigateOptions<'b>,
            ) -> GrindMoveFuture<'b>
            + Send
            + 'a,
    {
        Self {
            inner: Arc::new(Mutex::new(Box::new(hook))),
        }
    }

    pub async fn call<'b>(
        &self,
        io: &'b dyn GameIO,
        cancel: &'b CancellationToken,
        goal: Cell,
        options: NavigateOptions<'b>,
    ) -> Result<NavigateResult, String> {
        let future: GrindMoveFuture<'b> = {
            let mut guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            (**guard)(io, cancel, goal, options)
        };
        future.await
    }
}

/// Future returned by the travel seam.
pub type GrindTravelFuture<'a> = BoxFuture<'a, Result<TravelStep, String>>;
type GrindTravelFn<'a> = Box<
    dyn for<'b> FnMut(&'b dyn GameIO, &'b CancellationToken, Cell, i64) -> GrindTravelFuture<'b>
        + Send
        + 'a,
>;

/// Test/host seam for cross-map travel to the inn and back.
#[derive(Clone)]
pub struct GrindTravelHook<'a> {
    inner: Arc<Mutex<GrindTravelFn<'a>>>,
}

impl<'a> GrindTravelHook<'a> {
    pub fn new<F>(hook: F) -> Self
    where
        F: for<'b> FnMut(&'b dyn GameIO, &'b CancellationToken, Cell, i64) -> GrindTravelFuture<'b>
            + Send
            + 'a,
    {
        Self {
            inner: Arc::new(Mutex::new(Box::new(hook))),
        }
    }

    pub async fn call<'b>(
        &self,
        io: &'b dyn GameIO,
        cancel: &'b CancellationToken,
        goal: Cell,
        map_id: i64,
    ) -> Result<TravelStep, String> {
        let future: GrindTravelFuture<'b> = {
            let mut guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            (**guard)(io, cancel, goal, map_id)
        };
        future.await
    }
}

/// Future returned by the field recovery seam.
pub type GrindRecoverFuture<'a> = BoxFuture<'a, RecoverStep>;
type GrindRecoverFn<'a> = Box<
    dyn for<'b> FnMut(&'b dyn GameIO, &'b CancellationToken, f64) -> GrindRecoverFuture<'b>
        + Send
        + 'a,
>;

/// Test/host seam for `skills/recovery.field.healParty`.
#[derive(Clone)]
pub struct GrindRecoverHook<'a> {
    inner: Arc<Mutex<GrindRecoverFn<'a>>>,
}

impl<'a> GrindRecoverHook<'a> {
    pub fn new<F>(hook: F) -> Self
    where
        F: for<'b> FnMut(&'b dyn GameIO, &'b CancellationToken, f64) -> GrindRecoverFuture<'b>
            + Send
            + 'a,
    {
        Self {
            inner: Arc::new(Mutex::new(Box::new(hook))),
        }
    }

    pub async fn call<'b>(
        &self,
        io: &'b dyn GameIO,
        cancel: &'b CancellationToken,
        rest_hp_percent: f64,
    ) -> RecoverStep {
        let future: GrindRecoverFuture<'b> = {
            let mut guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            (**guard)(io, cancel, rest_hp_percent)
        };
        future.await
    }
}

/// Future returned by the inn rest seam.
pub type GrindRestFuture<'a> = BoxFuture<'a, Result<SleepAtInnResult, String>>;
type GrindRestFn<'a> = Box<
    dyn for<'b> FnMut(&'b dyn GameIO, &'b CancellationToken, InnTarget) -> GrindRestFuture<'b>
        + Send
        + 'a,
>;

/// Test/host seam for `skills/recovery/inn.sleepAtInn`.
#[derive(Clone)]
pub struct GrindRestHook<'a> {
    inner: Arc<Mutex<GrindRestFn<'a>>>,
}

impl<'a> GrindRestHook<'a> {
    pub fn new<F>(hook: F) -> Self
    where
        F: for<'b> FnMut(&'b dyn GameIO, &'b CancellationToken, InnTarget) -> GrindRestFuture<'b>
            + Send
            + 'a,
    {
        Self {
            inner: Arc::new(Mutex::new(Box::new(hook))),
        }
    }

    pub async fn call<'b>(
        &self,
        io: &'b dyn GameIO,
        cancel: &'b CancellationToken,
        inn: InnTarget,
    ) -> Result<SleepAtInnResult, String> {
        let future: GrindRestFuture<'b> = {
            let mut guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            (**guard)(io, cancel, inn)
        };
        future.await
    }
}

/// The Game's side of the loop; every dependency is injected explicitly (old `grindContext`).
pub struct GrindContext<'a> {
    pub data: &'a GameData,
    /// Ordinary battle entry; default wraps `battle.fight.regular` with a wipe check.
    pub fight: Option<GrindFightHook<'a>>,
    /// One walking step; default `move.navigate` limited to this map.
    pub move_: Option<GrindMoveHook<'a>>,
    /// Cross-map travel to the inn and back; default `travel.travel_to_cell`.
    pub travel: Option<GrindTravelHook<'a>>,
    /// Field recovery pass; default `recovery.field.heal_party`.
    pub recover: Option<GrindRecoverHook<'a>>,
    /// Sleep at the resolved inn; default `recovery.inn.sleep_at_inn`.
    pub rest: Option<GrindRestHook<'a>>,
    pub say: Option<SayHook<'a>>,
}

impl<'a> GrindContext<'a> {
    pub fn new(data: &'a GameData) -> Self {
        Self {
            data,
            fight: None,
            move_: None,
            travel: None,
            recover: None,
            rest: None,
            say: None,
        }
    }
}

fn is_wipe(detail: &str) -> bool {
    detail.contains("全灭") || detail.contains("全员倒下")
}

fn same_cell(left: Option<Cell>, right: Option<Cell>) -> bool {
    match (left, right) {
        (Some(left), Some(right)) => left[0] == right[0] && left[1] == right[1],
        _ => false,
    }
}

fn positive_f64(value: f64, name: &str, allow_zero: bool) -> Result<f64, GrindError> {
    if !value.is_finite() || value < 0.0 || (!allow_zero && value == 0.0) {
        return Err(GrindError::new(format!(
            "{name} 要是{}:{}",
            if allow_zero {
                "0 以上的数"
            } else {
                "正数"
            },
            format_js_number(value)
        )));
    }
    Ok(value)
}

fn positive_i64(value: i64, name: &str, allow_zero: bool) -> Result<i64, GrindError> {
    if value < 0 || (!allow_zero && value == 0) {
        return Err(GrindError::new(format!(
            "{name} 要是{}:{}",
            if allow_zero {
                "0 以上的数"
            } else {
                "正数"
            },
            value
        )));
    }
    Ok(value)
}

fn validate(options: &GrindOptions<'_>) -> Result<(), GrindError> {
    if options.targets.is_empty() {
        return Err(GrindError::new("刷怪至少要有一个目标"));
    }
    for target in &options.targets {
        match target {
            GrindTarget::Bestiary { monster_ids } => {
                if monster_ids.is_empty() {
                    return Err(GrindError::new("图鉴目标没有怪物编号"));
                }
            }
            GrindTarget::BlueMagic { magic_ids } => {
                if magic_ids.is_empty() {
                    return Err(GrindError::new("青魔法目标没有魔法编号"));
                }
            }
            GrindTarget::Battles { count } => {
                positive_i64(*count, "场数目标", false)?;
            }
            GrindTarget::Level { level } => {
                positive_i64(*level, "等级目标", false)?;
            }
            GrindTarget::Gil { amount } => {
                positive_i64(*amount, "金钱目标", false)?;
            }
        }
    }
    positive_f64(
        options.max_minutes.unwrap_or(DEFAULT_GRIND_MINUTES),
        "maxMinutes",
        false,
    )?;
    positive_i64(options.max_battles.unwrap_or(1), "maxBattles", true)?;
    positive_i64(
        options
            .max_no_progress_battles
            .unwrap_or(DEFAULT_GRIND_NO_PROGRESS_BATTLES),
        "maxNoProgressBattles",
        false,
    )?;
    positive_i64(
        options
            .max_blocked_steps
            .unwrap_or(DEFAULT_GRIND_BLOCKED_STEPS),
        "maxBlockedSteps",
        false,
    )?;
    for (name, value) in [
        (
            "restHpPercent",
            options
                .rest_hp_percent
                .unwrap_or(DEFAULT_GRIND_REST_HP_PERCENT),
        ),
        (
            "restMpPercent",
            options
                .rest_mp_percent
                .unwrap_or(DEFAULT_GRIND_REST_MP_PERCENT),
        ),
    ] {
        if !value.is_finite() || value < 0.0 || value > 100.0 {
            return Err(GrindError::new(format!(
                "{name} 要在 0 到 100 之间:{}",
                format_js_number(value)
            )));
        }
    }
    Ok(())
}

fn has_formations(parties: &[ffpr_io::replies::EncounterParty]) -> bool {
    parties
        .iter()
        .any(|party| party.rate > 0 && !party.monsters.is_empty())
}

async fn default_fight(
    io: &dyn GameIO,
    cancel: &CancellationToken,
    hooks: &BattleHooks,
    say: &SayHook<'_>,
) -> Result<BattleStepResult, String> {
    let say_hook = say.clone();
    let mut lines = move |line: String| say_hook.call(&line);
    let detail = regular(
        io,
        hooks,
        Some(&mut lines),
        Some(20),
        RegularOptions { flee: Some(false) },
        cancel,
    )
    .await
    .map_err(|error| error.to_string())?;
    let ok = !is_wipe(&detail) && !detail.contains("战斗没打完");
    Ok(BattleStepResult { ok, detail })
}

async fn default_travel<'a>(
    io: &'a dyn GameIO,
    cancel: &'a CancellationToken,
    goal: Cell,
    map_id: i64,
    data: &'a GameData,
    say: &SayHook<'a>,
) -> Result<TravelStep, String> {
    let mut travel_options = TravelOptions::new(data);
    travel_options.say = Some(say.clone());
    let result = travel_to_cell(
        io,
        cancel,
        goal,
        TravelToCellOptions {
            options: travel_options,
            map_id: Some(map_id),
        },
    )
    .await
    .map_err(|error| error.to_string())?;
    Ok(TravelStep {
        reached: result.reached,
        detail: result.detail,
    })
}

async fn default_recover(
    io: &dyn GameIO,
    cancel: &CancellationToken,
    rest_hp_percent: f64,
    say: &SayHook<'_>,
) -> RecoverStep {
    let say_hook = say.clone();
    let mut lines = move |line: String| say_hook.call(&line);
    let result = heal_party(
        io,
        HealPartyOptions {
            minimum_hp_percent: Some(js_round(rest_hp_percent) as i64),
            full_hp_percent: Some(95),
            allow_tent: Some(false),
            say: Some(&mut lines),
            ..Default::default()
        },
        cancel,
    )
    .await;
    let result = match result {
        Ok(result) => result,
        Err(error) => {
            return RecoverStep::Unknown {
                detail: format!("野外补血出错:{error}"),
            };
        }
    };
    match &result {
        HealPartyResult::Healed { detail, .. } | HealPartyResult::NotNeeded { detail, .. } => {
            RecoverStep::Recovered {
                detail: detail.clone(),
            }
        }
        HealPartyResult::NoMeans { detail, .. } => RecoverStep::NeedsRest {
            detail: format!("没有道具或魔法补血:{detail}"),
        },
        HealPartyResult::Incomplete { detail, .. } => RecoverStep::NeedsRest {
            detail: format!("野外补血不够:{detail}"),
        },
        HealPartyResult::Unreadable { detail, .. } => RecoverStep::Unknown {
            detail: format!("野外补血读不到队伍:{detail}"),
        },
    }
}

async fn default_rest<'a>(
    io: &'a dyn GameIO,
    cancel: &'a CancellationToken,
    inn: InnTarget,
    data: &'a GameData,
    say: &SayHook<'a>,
) -> Result<SleepAtInnResult, String> {
    let mut options = SleepAtInnOptions::new(data);
    options.say = Some(say.clone());
    sleep_at_inn(io, cancel, inn, options)
        .await
        .map_err(|error| error.to_string())
}

#[derive(Debug, Clone, Copy, Default)]
struct Counters {
    battles: i64,
    blocked_steps: i64,
    no_progress_battles: i64,
    rests: i64,
}

fn new_bestiary_names(
    before: Option<&TargetProgress>,
    after: Option<&TargetProgress>,
) -> Vec<String> {
    let before_bestiary = before.and_then(|progress| progress.bestiary.as_ref());
    let before_missing: HashSet<i64> = before_bestiary
        .map(|bestiary| bestiary.missing_book_ids.iter().copied().collect())
        .unwrap_or_default();
    if before_missing.is_empty() {
        return Vec::new();
    }
    let Some(after_bestiary) = after.and_then(|progress| progress.bestiary.as_ref()) else {
        return Vec::new();
    };
    let still_missing: HashSet<i64> = after_bestiary.missing_book_ids.iter().copied().collect();
    let Some(before_bestiary) = before_bestiary else {
        return Vec::new();
    };
    before_bestiary
        .missing
        .iter()
        .filter(|item| {
            before_missing.contains(&item.book_id) && !still_missing.contains(&item.book_id)
        })
        .map(|item| item.name.clone())
        .collect()
}

fn new_blue_magic_names(
    before: Option<&TargetProgress>,
    after: Option<&TargetProgress>,
) -> Vec<String> {
    let before_blue = before.and_then(|progress| progress.blue_magic.as_ref());
    let before_missing: HashSet<i64> = before_blue
        .map(|blue| blue.missing_magic_ids.iter().copied().collect())
        .unwrap_or_default();
    if before_missing.is_empty() {
        return Vec::new();
    }
    let Some(after_blue) = after.and_then(|progress| progress.blue_magic.as_ref()) else {
        return Vec::new();
    };
    let still_missing: HashSet<i64> = after_blue.missing_magic_ids.iter().copied().collect();
    let Some(before_blue) = before_blue else {
        return Vec::new();
    };
    before_blue
        .missing
        .iter()
        .filter(|item| {
            before_missing.contains(&item.magic_id) && !still_missing.contains(&item.magic_id)
        })
        .map(|item| item.name.clone())
        .collect()
}

fn to_fixed_0(value: f64) -> String {
    if !value.is_finite() || value.abs() >= 1e21 {
        return format_js_number(value);
    }
    let rounded = js_round(value.abs());
    if rounded == 0.0 {
        return if value < 0.0 {
            "-0".to_owned()
        } else {
            "0".to_owned()
        };
    }
    let text = format_js_number(rounded);
    if value < 0.0 {
        format!("-{text}")
    } else {
        text
    }
}

fn to_fixed_1(value: f64) -> String {
    if !value.is_finite() || value.abs() >= 1e21 {
        return format_js_number(value);
    }
    let negative = value < 0.0;
    let abs = value.abs();
    let fraction = abs.fract();
    // Rust formats a binary float's exact value with round-half-to-even; JavaScript's toFixed
    // rounds an exact tie away from zero. A decimal tenth midpoint can only be an exact binary
    // fraction when the fractional part is .25 or .75.
    let rendered = if fraction == 0.25 || fraction == 0.75 {
        let text = format_js_number(js_round(abs * 10.0));
        match text.split_at_checked(text.len().saturating_sub(1)) {
            Some((whole, last)) if !whole.is_empty() => format!("{whole}.{last}"),
            Some((_, last)) => format!("0.{last}"),
            None => "0.0".to_owned(),
        }
    } else {
        format!("{abs:.1}")
    };
    if negative {
        if rendered == "0.0" {
            "-0.0".to_owned()
        } else {
            format!("-{rendered}")
        }
    } else {
        rendered
    }
}

fn minutes_text(minutes: f64) -> String {
    let value = if minutes < 10.0 {
        to_fixed_1(minutes)
    } else {
        format_js_number(js_round(minutes))
    };
    format!("{value} 分钟")
}

fn report_detail(parts: &[String]) -> String {
    parts
        .iter()
        .filter(|part| !part.is_empty())
        .cloned()
        .collect::<Vec<_>>()
        .join(";")
}

struct BaseFields {
    minutes: f64,
    battles: i64,
    gold: Option<i64>,
    gold_gained: Option<i64>,
    min_level: Option<i64>,
    level_gained: i64,
    bestiary: Vec<String>,
    blue_magic: Vec<String>,
    rests: i64,
    progress: Option<TargetProgress>,
}

fn base_fields(
    io: &dyn GameIO,
    started_ms: f64,
    start: Option<&GrindSnapshot>,
    end: Option<&GrindSnapshot>,
    before: Option<&TargetProgress>,
    after: Option<&TargetProgress>,
    counters: Counters,
) -> BaseFields {
    let minutes = ((io.now() - started_ms) / 60_000.0).max(0.0);
    let gold = end
        .and_then(|snapshot| snapshot.gil)
        .or_else(|| start.and_then(|snapshot| snapshot.gil));
    let before_gold = start.and_then(|snapshot| snapshot.gil);
    let min_level = end
        .and_then(|snapshot| snapshot.min_level)
        .or_else(|| start.and_then(|snapshot| snapshot.min_level));
    let before_level = start.and_then(|snapshot| snapshot.min_level);
    BaseFields {
        minutes,
        battles: counters.battles,
        gold,
        gold_gained: match (gold, before_gold) {
            (Some(gold), Some(before_gold)) => Some(gold - before_gold),
            _ => None,
        },
        min_level,
        level_gained: match (min_level, before_level) {
            (Some(level), Some(before_level)) => (level - before_level).max(0),
            _ => 0,
        },
        bestiary: new_bestiary_names(before, after),
        blue_magic: new_blue_magic_names(before, after),
        rests: counters.rests,
        progress: after.cloned(),
    }
}

fn summary(
    report: &GrindReport,
    stop: &str,
    start: Option<&GrindSnapshot>,
    end: Option<&GrindSnapshot>,
) -> String {
    let gold_text = match report.gold {
        None => "钱读不到".to_owned(),
        Some(gold) => {
            let before = start
                .and_then(|snapshot| snapshot.gil)
                .map_or_else(|| "?".to_owned(), |value| value.to_string());
            let gained = match report.gold_gained {
                None => String::new(),
                Some(gained) => format!("({}{})", if gained >= 0 { "+" } else { "" }, gained),
            };
            format!("{before}→{gold}{gained}")
        }
    };
    let level_text = match report.min_level {
        None => "等级读不到".to_owned(),
        Some(level) => {
            let before = start
                .and_then(|snapshot| snapshot.min_level)
                .map_or_else(|| "?".to_owned(), |value| value.to_string());
            let gained = if report.level_gained > 0 {
                format!("(+{})", report.level_gained)
            } else {
                String::new()
            };
            format!("全队最低等级 {before}→{level}{gained}")
        }
    };
    let mut parts = vec![
        format!(
            "刷了 {}:打了 {} 场",
            minutes_text(report.minutes),
            report.battles
        ),
        gold_text,
        level_text,
    ];
    if !report.bestiary.is_empty() {
        parts.push(format!("图鉴新登记 {}", report.bestiary.join("、")));
    }
    if !report.blue_magic.is_empty() {
        parts.push(format!("学会青魔法 {}", report.blue_magic.join("、")));
    }
    if report.rests > 0 {
        parts.push(format!("自动住店 {} 次", report.rests));
    }
    parts.push(format!("停:{stop}"));
    if let Some(end) = end {
        parts.push(format!(
            "结束位置 {} ({}, {})",
            end.map_id, end.cell[0], end.cell[1]
        ));
    } else {
        parts.push(String::new());
    }
    report_detail(&parts)
}

#[derive(Clone, Copy)]
struct ReportContext<'a> {
    io: &'a dyn GameIO,
    started_ms: f64,
}

impl ReportContext<'_> {
    #[allow(clippy::too_many_arguments)]
    fn build(
        self,
        start: Option<&GrindSnapshot>,
        counters: Counters,
        end: Option<&GrindSnapshot>,
        before: Option<&TargetProgress>,
        after: Option<&TargetProgress>,
        outcome: GrindReportOutcome,
        stop: &str,
    ) -> GrindReport {
        let fields = base_fields(
            self.io,
            self.started_ms,
            start,
            end,
            before,
            after,
            counters,
        );
        let mut report = GrindReport {
            minutes: fields.minutes,
            battles: fields.battles,
            gold: fields.gold,
            gold_gained: fields.gold_gained,
            min_level: fields.min_level,
            level_gained: fields.level_gained,
            bestiary: fields.bestiary,
            blue_magic: fields.blue_magic,
            rests: fields.rests,
            detail: String::new(),
            progress: fields.progress,
            outcome,
        };
        report.detail = summary(&report, stop, start, end);
        report
    }

    fn done(
        self,
        start: Option<&GrindSnapshot>,
        counters: Counters,
        end: Option<&GrindSnapshot>,
        before: Option<&TargetProgress>,
        after: Option<&TargetProgress>,
    ) -> GrindReport {
        self.build(
            start,
            counters,
            end,
            before,
            after,
            GrindReportOutcome::Done,
            "目标达成",
        )
    }

    fn budget(
        self,
        start: Option<&GrindSnapshot>,
        counters: Counters,
        end: Option<&GrindSnapshot>,
        progress: Option<&TargetProgress>,
        reason: GrindBudgetReason,
        limit: f64,
    ) -> GrindReport {
        let limit_text = format_js_number(limit);
        let stop = match reason {
            GrindBudgetReason::Minutes => format!("到 {limit_text} 分钟了"),
            GrindBudgetReason::Battles => format!("到 {limit_text} 场预算了"),
            GrindBudgetReason::NoProgress => format!("连续 {limit_text} 场没有进展,先停下"),
        };
        self.build(
            start,
            counters,
            end,
            None,
            progress,
            GrindReportOutcome::Budget { reason },
            &stop,
        )
    }

    fn blocked(
        self,
        start: Option<&GrindSnapshot>,
        counters: Counters,
        end: Option<&GrindSnapshot>,
        reason: GrindBlockedReason,
        text: &str,
        progress: Option<&TargetProgress>,
    ) -> GrindReport {
        self.build(
            start,
            counters,
            end,
            None,
            progress,
            GrindReportOutcome::Blocked { reason },
            text,
        )
    }

    fn unknown(
        self,
        start: Option<&GrindSnapshot>,
        counters: Counters,
        end: Option<&GrindSnapshot>,
        stage: GrindUnknownStage,
        error: &str,
    ) -> GrindReport {
        let stop = format!("读不到({}):{error}", stage.as_str());
        self.build(
            start,
            counters,
            end,
            None,
            None,
            GrindReportOutcome::Unknown {
                stage,
                error: error.to_owned(),
            },
            &stop,
        )
    }
}

async fn ride_state(io: &dyn GameIO, cancel: &CancellationToken) -> String {
    match create_game_client(io, cancel).sample().await {
        Ok(sample) => sample
            .field
            .and_then(|field| field.move_state)
            .unwrap_or_default(),
        Err(_) => String::new(),
    }
}

enum RestOutcome {
    Rested {
        snapshot: GrindSnapshot,
    },
    Blocked {
        reason: GrindBlockedReason,
        detail: String,
    },
    Unknown {
        detail: String,
    },
}

fn sleep_detail(result: &SleepAtInnResult) -> &str {
    match result {
        SleepAtInnResult::Slept { detail, .. }
        | SleepAtInnResult::Incomplete { detail, .. }
        | SleepAtInnResult::Failed { detail, .. }
        | SleepAtInnResult::Unknown { detail, .. } => detail,
    }
}

#[allow(clippy::too_many_arguments)]
async fn rest_at_inn_for_grind<'a>(
    io: &'a dyn GameIO,
    cancel: &'a CancellationToken,
    inn: Option<InnTarget>,
    hurt: &GrindSnapshot,
    home: Cell,
    map_id: i64,
    rest: Option<&GrindRestHook<'_>>,
    travel: Option<&GrindTravelHook<'_>>,
    data: &'a GameData,
    say: &SayHook<'a>,
) -> RestOutcome {
    let Some(inn) = inn else {
        return RestOutcome::Blocked {
            reason: GrindBlockedReason::Rest,
            detail: format!(
                "队伍需要休息(HP {}%,MP {}%),但没有给旅店位置",
                to_fixed_0(hurt.min_hp_percent),
                to_fixed_0(hurt.min_mp_percent)
            ),
        };
    };
    say.call(&format!("  去旅店恢复(地图 {})", inn.map_id));
    let there = match travel {
        Some(hook) => hook.call(io, cancel, inn.cell, inn.map_id).await,
        None => default_travel(io, cancel, inn.cell, inn.map_id, data, say).await,
    };
    let there = match there {
        Ok(step) => step,
        Err(detail) => TravelStep {
            reached: false,
            detail,
        },
    };
    if !there.reached {
        return RestOutcome::Blocked {
            reason: GrindBlockedReason::Rest,
            detail: format!("去旅店失败:{}", there.detail),
        };
    }
    let slept = match rest {
        Some(hook) => hook.call(io, cancel, inn.clone()).await,
        None => default_rest(io, cancel, inn.clone(), data, say).await,
    };
    let slept = match slept {
        Ok(slept) => slept,
        Err(detail) => return RestOutcome::Unknown { detail },
    };
    if matches!(slept, SleepAtInnResult::Unknown { .. }) {
        return RestOutcome::Unknown {
            detail: sleep_detail(&slept).to_owned(),
        };
    }
    if !matches!(slept, SleepAtInnResult::Slept { .. }) {
        return RestOutcome::Blocked {
            reason: GrindBlockedReason::Rest,
            detail: sleep_detail(&slept).to_owned(),
        };
    }
    let slept_detail = sleep_detail(&slept).to_owned();
    say.call(&format!("  {slept_detail}"));
    let back = match travel {
        Some(hook) => hook.call(io, cancel, home, map_id).await,
        None => default_travel(io, cancel, home, map_id, data, say).await,
    };
    let back = match back {
        Ok(step) => step,
        Err(detail) => TravelStep {
            reached: false,
            detail,
        },
    };
    if !back.reached {
        return RestOutcome::Blocked {
            reason: GrindBlockedReason::ReturnFailed,
            detail: format!("住店成功但没能回到刷怪点:{}", back.detail),
        };
    }
    let read = read_snapshot(io, cancel).await;
    match read {
        SnapshotRead::Ok { snapshot } => RestOutcome::Rested { snapshot },
        SnapshotRead::Unknown { detail, .. } => RestOutcome::Unknown { detail },
    }
}

/// The loop itself. Throws only for an invalid option set; every in-game failure is a structured
/// stop. `context` supplies battle, walking, travel and recovery seams (also used by tests).
pub async fn grind<'a>(
    io: &'a dyn GameIO,
    cancel: &'a CancellationToken,
    mut options: GrindOptions<'a>,
    context: GrindContext<'a>,
) -> Result<GrindReport, GrindError> {
    validate(&options)?;
    let say = context
        .say
        .clone()
        .or_else(|| options.say.clone())
        .unwrap_or_else(|| SayHook::new(|_| {}));
    let started_ms = io.now();
    let max_minutes = options.max_minutes.unwrap_or(DEFAULT_GRIND_MINUTES);
    let deadline = started_ms + max_minutes * 60_000.0;
    let rest_hp = options
        .rest_hp_percent
        .unwrap_or(DEFAULT_GRIND_REST_HP_PERCENT);
    let rest_mp = options
        .rest_mp_percent
        .unwrap_or(DEFAULT_GRIND_REST_MP_PERCENT);
    let max_battles = options.max_battles;
    let max_no_progress = options
        .max_no_progress_battles
        .unwrap_or(DEFAULT_GRIND_NO_PROGRESS_BATTLES);
    let max_blocked = options
        .max_blocked_steps
        .unwrap_or(DEFAULT_GRIND_BLOCKED_STEPS);
    let mut counters = Counters::default();
    let mut start: Option<GrindSnapshot> = None;
    let reports = ReportContext { io, started_ms };

    let on_foot = match ensure_on_foot(io, cancel).await {
        Ok(on_foot) => on_foot,
        Err(error) => OnFootResult::Unknown {
            detail: error.to_string(),
        },
    };
    match on_foot {
        OnFootResult::Failed { detail } => {
            return Ok(reports.blocked(
                start.as_ref(),
                counters,
                None,
                GrindBlockedReason::Ride,
                &detail,
                None,
            ));
        }
        OnFootResult::Unknown { detail } => {
            return Ok(reports.unknown(
                start.as_ref(),
                counters,
                None,
                GrindUnknownStage::Party,
                &detail,
            ));
        }
        OnFootResult::OnFoot { dismounted, detail } => {
            if dismounted {
                say.call(&detail);
            }
        }
    }

    let snapshot_read = read_snapshot(io, cancel).await;
    let mut snapshot = match snapshot_read {
        SnapshotRead::Ok { snapshot } => {
            start = Some(snapshot.clone());
            snapshot
        }
        SnapshotRead::Unknown { stage, detail } => {
            let stage = match stage {
                SnapshotStage::Position => GrindUnknownStage::Position,
                SnapshotStage::Party => GrindUnknownStage::Party,
            };
            return Ok(reports.unknown(start.as_ref(), counters, None, stage, &detail));
        }
    };

    let mut live_table: Option<EncounterTable> = None;
    let mut live_error: Option<String> = None;
    match create_game_client(io, cancel).encounters().await {
        Ok(table) => live_table = Some(table),
        Err(error) => live_error = Some(error.to_string()),
    }
    let ride = ride_state(io, cancel).await;
    if ride == "Ship" {
        let Some(table) = live_table.as_ref() else {
            let detail = format!(
                "坐船时读不到这片海的遇敌表({}),不能确认有没有敌人",
                live_error.as_deref().unwrap_or("没有回复")
            );
            return Ok(reports.unknown(
                start.as_ref(),
                counters,
                Some(&snapshot),
                GrindUnknownStage::Encounters,
                &detail,
            ));
        };
        if table.enabled == Some(false)
            || table.vehicle.as_ref().and_then(|vehicle| vehicle.encounter) == Some(false)
        {
            return Ok(reports.blocked(
                start.as_ref(),
                counters,
                Some(&snapshot),
                GrindBlockedReason::NoEncounters,
                "这里坐船遇不到敌人,没有开刷",
                None,
            ));
        }
        if !has_formations(&table.parties) {
            return Ok(reports.blocked(
                start.as_ref(),
                counters,
                Some(&snapshot),
                GrindBlockedReason::NoEncounters,
                "这片海现在没有有效的遇敌组,坐船刷不出战斗",
                None,
            ));
        }
    }
    if live_table
        .as_ref()
        .is_some_and(|table| table.enabled == Some(false))
    {
        return Ok(reports.blocked(
            start.as_ref(),
            counters,
            Some(&snapshot),
            GrindBlockedReason::NoEncounters,
            "游戏现在把遇敌关了(剧情或设置),刷不出战斗",
            None,
        ));
    }
    // 11-12: an empty or failed encounter read is not proof of "no monsters" (G:4367/4389/
    // 4398/4413). Only a ship needs live proof, and `enabled:false` is definitive everywhere.
    let live_unknown = match live_table.as_ref() {
        None => Some(format!(
            "读不到遇敌表({}),按 data 的区域继续",
            live_error.as_deref().unwrap_or("没有回复")
        )),
        Some(table) if table.parties.is_empty() => {
            Some("遇敌表读出来是空的,按 data 的区域继续(空表不等于无怪)".to_owned())
        }
        Some(_) => None,
    };
    if let Some(live_unknown) = &live_unknown {
        say.call(&format!("  {live_unknown}"));
    }

    let first_progress = read_progress(
        io,
        cancel,
        &options.targets,
        context.data,
        &snapshot,
        counters.battles,
    )
    .await;
    let progress = match first_progress {
        ProgressRead::Ok { progress } => progress,
        ProgressRead::Unknown { stage, detail } => {
            let stage = match stage {
                ProgressStage::Bestiary => GrindUnknownStage::Bestiary,
                ProgressStage::BlueMagic => GrindUnknownStage::BlueMagic,
                ProgressStage::Level => GrindUnknownStage::Level,
                ProgressStage::Gil => GrindUnknownStage::Gil,
                ProgressStage::Data => GrindUnknownStage::Data,
            };
            return Ok(reports.unknown(start.as_ref(), counters, Some(&snapshot), stage, &detail));
        }
    };
    let initial_progress = progress.clone();
    let mut progress = progress;
    // C:788: a growth target already met stops before the first step, not after walking out of
    // the area and finding nothing to do.
    if progress.done {
        return Ok(reports.done(
            start.as_ref(),
            counters,
            Some(&snapshot),
            Some(&initial_progress),
            Some(&progress),
        ));
    }
    let area = match availability(
        context.data,
        options.map_id,
        options.area_id,
        &options.targets,
    ) {
        Availability::Ok { area } => area,
        Availability::Unknown { detail } => {
            return Ok(reports.unknown(
                start.as_ref(),
                counters,
                Some(&snapshot),
                GrindUnknownStage::Data,
                &detail,
            ));
        }
        Availability::NoEncounters { detail } => {
            return Ok(reports.blocked(
                start.as_ref(),
                counters,
                Some(&snapshot),
                GrindBlockedReason::NoEncounters,
                &detail,
                Some(&progress),
            ));
        }
        Availability::NotInArea { detail, .. } => {
            return Ok(reports.blocked(
                start.as_ref(),
                counters,
                Some(&snapshot),
                GrindBlockedReason::NotInArea,
                &detail,
                Some(&progress),
            ));
        }
    };
    // A landing can be next to the stair back to the previous floor. Stepping onto that exit
    // changed maps mid-grind (map 192→193), so exits are never chosen as a walking target.
    let exit_cells: HashSet<String> = context
        .data
        .exits
        .iter()
        .filter(|exit| exit.map_id == options.map_id)
        .map(|exit| cell_key(exit.cell[0], exit.cell[1]))
        .collect();

    let bestiary_target: Option<Vec<i64>> =
        options.targets.iter().find_map(|target| match target {
            GrindTarget::Bestiary { monster_ids } => Some(monster_ids.clone()),
            _ => None,
        });
    let budget_options = BestiaryBudgetOptions {
        defer_battles: options.bestiary_defer_battles,
        missable_minutes: options.bestiary_missable_minutes,
        missable_monster_ids: options.missable_monster_ids.clone(),
    };
    let mut budget: Vec<BestiaryBudgetItem> = match &bestiary_target {
        Some(monster_ids) => {
            plan_bestiary_budget(context.data, &area, monster_ids, budget_options.clone())
        }
        None => Vec::new(),
    };
    let mut last_score = progress.score;
    let mut default_session = create_move_session();
    let session: &mut MoveSession = match options.session.as_deref_mut() {
        Some(session) => session,
        None => &mut default_session,
    };
    let move_mode = if ride == "Ship" {
        MoveMode::Ship
    } else {
        MoveMode::Walk
    };
    let mut pacer = GrindPacer::new();
    let home: Cell = snapshot.cell;
    let inn = options.inn.clone();

    loop {
        if io.now() >= deadline {
            return Ok(reports.budget(
                start.as_ref(),
                counters,
                Some(&snapshot),
                Some(&progress),
                GrindBudgetReason::Minutes,
                max_minutes,
            ));
        }
        if let Some(max_battles) = max_battles
            && counters.battles >= max_battles
        {
            return Ok(reports.budget(
                start.as_ref(),
                counters,
                Some(&snapshot),
                Some(&progress),
                GrindBudgetReason::Battles,
                max_battles as f64,
            ));
        }
        if counters.no_progress_battles >= max_no_progress {
            return Ok(reports.budget(
                start.as_ref(),
                counters,
                Some(&snapshot),
                Some(&progress),
                GrindBudgetReason::NoProgress,
                max_no_progress as f64,
            ));
        }

        if needs_rest(&snapshot, rest_hp, rest_mp) {
            let recovered = match &context.recover {
                Some(hook) => hook.call(io, cancel, rest_hp).await,
                None => default_recover(io, cancel, rest_hp, &say).await,
            };
            match recovered {
                RecoverStep::Unknown { detail } => {
                    return Ok(reports.unknown(
                        start.as_ref(),
                        counters,
                        Some(&snapshot),
                        GrindUnknownStage::Party,
                        &detail,
                    ));
                }
                RecoverStep::Recovered { .. } => {
                    let read = read_snapshot(io, cancel).await;
                    let next = match read {
                        SnapshotRead::Ok { snapshot } => snapshot,
                        SnapshotRead::Unknown { stage, detail } => {
                            let stage = match stage {
                                SnapshotStage::Position => GrindUnknownStage::Position,
                                SnapshotStage::Party => GrindUnknownStage::Party,
                            };
                            return Ok(reports.unknown(
                                start.as_ref(),
                                counters,
                                Some(&snapshot),
                                stage,
                                &detail,
                            ));
                        }
                    };
                    snapshot = next;
                    if !needs_rest(&snapshot, rest_hp, rest_mp) {
                        continue;
                    }
                }
                RecoverStep::NeedsRest { .. } => {}
            }
            let rested = rest_at_inn_for_grind(
                io,
                cancel,
                inn.clone(),
                &snapshot,
                home,
                options.map_id,
                context.rest.as_ref(),
                context.travel.as_ref(),
                context.data,
                &say,
            )
            .await;
            match rested {
                RestOutcome::Unknown { detail } => {
                    return Ok(reports.unknown(
                        start.as_ref(),
                        counters,
                        Some(&snapshot),
                        GrindUnknownStage::Party,
                        &detail,
                    ));
                }
                RestOutcome::Blocked { reason, detail } => {
                    // The sleep itself happened even when the walk back failed; the report must
                    // show it.
                    if reason == GrindBlockedReason::ReturnFailed {
                        counters.rests += 1;
                    }
                    return Ok(reports.blocked(
                        start.as_ref(),
                        counters,
                        Some(&snapshot),
                        reason,
                        &detail,
                        Some(&progress),
                    ));
                }
                RestOutcome::Rested { snapshot: next, .. } => {
                    snapshot = next;
                    counters.rests += 1;
                    pacer.reset_line();
                    continue;
                }
            }
        }

        let position = read_position(io, cancel, ReadPositionOptions::default()).await;
        let position = match position {
            Ok(ReadPositionResult::Ready { position }) => position,
            Ok(ReadPositionResult::Unknown { reason, .. }) => {
                return Ok(reports.unknown(
                    start.as_ref(),
                    counters,
                    Some(&snapshot),
                    GrindUnknownStage::Position,
                    &reason.detail,
                ));
            }
            Err(error) => {
                return Ok(reports.unknown(
                    start.as_ref(),
                    counters,
                    Some(&snapshot),
                    GrindUnknownStage::Position,
                    &error.to_string(),
                ));
            }
        };
        if position.map != Some(options.map_id) {
            let map_id = position
                .map
                .map_or_else(|| "null".to_owned(), |value| value.to_string());
            return Ok(reports.blocked(
                start.as_ref(),
                counters,
                Some(&snapshot),
                GrindBlockedReason::MapChanged,
                &format!("走到地图 {map_id},不在刷怪的 {};先停下", options.map_id),
                Some(&progress),
            ));
        }
        let Some(here) = position.cell else {
            return Ok(reports.unknown(
                start.as_ref(),
                counters,
                Some(&snapshot),
                GrindUnknownStage::Position,
                "位置回复里没有格子",
            ));
        };
        let plan = pacer
            .choose_target(
                io,
                cancel,
                crate::grind::walk::ChooseTargetOptions {
                    map_id: options.map_id,
                    here,
                    data: context.data,
                    exit_cells: &exit_cells,
                    region: live_table.as_ref().and_then(|table| table.region.as_ref()),
                    mode: move_mode,
                    session: &mut *session,
                    say: Some(say.clone()),
                },
            )
            .await;
        let Some(plan) = plan else {
            return Ok(reports.blocked(
                start.as_ref(),
                counters,
                Some(&snapshot),
                GrindBlockedReason::NoStep,
                "附近没有能走的格子,走不过去,先停下",
                Some(&progress),
            ));
        };
        let target = plan.target;

        let fight_calls = Arc::new(AtomicUsize::new(0));
        let battle_wiped = Arc::new(AtomicBool::new(false));
        let fight_hook = {
            let context_fight = context.fight.clone();
            let say_fight = say.clone();
            let hooks_for_fight = options.battle.clone().unwrap_or_default();
            let calls = Arc::clone(&fight_calls);
            let wiped = Arc::clone(&battle_wiped);
            let io_for_fight = io;
            let cancel_for_fight = cancel;
            FightHook::new(move || {
                let context_fight = context_fight.clone();
                let say_fight = say_fight.clone();
                let hooks = hooks_for_fight.clone();
                let calls = Arc::clone(&calls);
                let wiped = Arc::clone(&wiped);
                Box::pin(async move {
                    calls.fetch_add(1, Ordering::SeqCst);
                    let result = match &context_fight {
                        Some(hook) => hook.call(io_for_fight, cancel_for_fight, hooks).await,
                        None => {
                            default_fight(io_for_fight, cancel_for_fight, &hooks, &say_fight).await
                        }
                    };
                    match result {
                        Ok(step) => {
                            if !step.ok && is_wipe(&step.detail) {
                                wiped.store(true, Ordering::SeqCst);
                            }
                            Ok(step)
                        }
                        Err(detail) => Err(NavigateError::Failed(detail)),
                    }
                })
            })
        };
        let time_limit = (deadline - io.now()).max(0.0) as u64;
        let world_time_limit = (deadline - io.now()).max(0.0) as u64;
        let mut navigate_options: NavigateOptions<'_> = NavigateOptions::new(context.data);
        navigate_options.expected_map_id = Some(options.map_id);
        navigate_options.session = Some(&mut *session);
        navigate_options.battle = options.battle.clone();
        navigate_options.fight = Some(fight_hook);
        navigate_options.say = Some(crate::interact::rebind_say(&say));
        navigate_options.budget = Some(MoveBudget {
            time_limit_ms: Some(time_limit),
            world_time_limit_ms: Some(world_time_limit),
            ..Default::default()
        });
        let moved = match &context.move_ {
            Some(hook) => hook.call(io, cancel, target, navigate_options).await,
            None => navigate(io, cancel, target, navigate_options)
                .await
                .map_err(|error| error.to_string()),
        };
        let moved = match moved {
            Ok(moved) => moved,
            Err(error) => {
                return Ok(reports.blocked(
                    start.as_ref(),
                    counters,
                    Some(&snapshot),
                    GrindBlockedReason::Error,
                    &format!("刷怪走路出错:{error}"),
                    Some(&progress),
                ));
            }
        };

        let battle_events = moved
            .events()
            .iter()
            .filter(|event| event.kind() == "battle")
            .count() as i64;
        let battles_this_move =
            ((fight_calls.load(Ordering::SeqCst) as i64).max(battle_events)).max(0);
        if battle_wiped.load(Ordering::SeqCst) {
            return Ok(reports.blocked(
                start.as_ref(),
                counters,
                Some(&snapshot),
                GrindBlockedReason::Wiped,
                "战斗里全员倒下,停下",
                Some(&progress),
            ));
        }
        if battles_this_move > 0 {
            pacer.record_outcome(&PaceOutcome {
                mode: plan.mode,
                target,
                reached: moved.kind() == "arrived" && same_cell(moved.cell(), Some(target)),
                blocked: false,
                battles: battles_this_move,
            });
            counters.battles += battles_this_move;
            counters.blocked_steps = 0;
            let read = read_snapshot(io, cancel).await;
            let next = match read {
                SnapshotRead::Ok { snapshot } => snapshot,
                SnapshotRead::Unknown { stage, detail } => {
                    let stage = match stage {
                        SnapshotStage::Position => GrindUnknownStage::Position,
                        SnapshotStage::Party => GrindUnknownStage::Party,
                    };
                    return Ok(reports.unknown(
                        start.as_ref(),
                        counters,
                        Some(&snapshot),
                        stage,
                        &detail,
                    ));
                }
            };
            snapshot = next;
            let refreshed = read_progress(
                io,
                cancel,
                &options.targets,
                context.data,
                &snapshot,
                counters.battles,
            )
            .await;
            let next_progress = match refreshed {
                ProgressRead::Ok { progress } => progress,
                ProgressRead::Unknown { stage, detail } => {
                    let stage = match stage {
                        ProgressStage::Bestiary => GrindUnknownStage::Bestiary,
                        ProgressStage::BlueMagic => GrindUnknownStage::BlueMagic,
                        ProgressStage::Level => GrindUnknownStage::Level,
                        ProgressStage::Gil => GrindUnknownStage::Gil,
                        ProgressStage::Data => GrindUnknownStage::Data,
                    };
                    return Ok(reports.unknown(
                        start.as_ref(),
                        counters,
                        Some(&snapshot),
                        stage,
                        &detail,
                    ));
                }
            };
            progress = next_progress;
            if bestiary_target.is_some() {
                budget = refresh_bestiary_budget(&budget, progress.bestiary.as_ref());
            }
            if progress.done {
                return Ok(reports.done(
                    start.as_ref(),
                    counters,
                    Some(&snapshot),
                    Some(&initial_progress),
                    Some(&progress),
                ));
            }
            if bestiary_target.is_some() {
                let budget_stop = bestiary_budget_stop(
                    &budget,
                    counters.battles,
                    (io.now() - started_ms) / 60_000.0,
                    budget_options.clone(),
                );
                if let Some(stop) = budget_stop {
                    let reason = match stop.kind() {
                        "deferred" => GrindBlockedReason::BestiaryDeferred,
                        _ => GrindBlockedReason::BestiaryMissable,
                    };
                    return Ok(reports.blocked(
                        start.as_ref(),
                        counters,
                        Some(&snapshot),
                        reason,
                        stop.detail(),
                        Some(&progress),
                    ));
                }
            }
            if progress.score > last_score {
                last_score = progress.score;
                counters.no_progress_battles = 0;
            } else {
                counters.no_progress_battles += battles_this_move;
            }
            continue;
        }

        // F:470: walkpath's stop reason is already a discriminated union in NavigateResult; the
        // loop switches on `kind`, never on a missing reason string that could be read as success.
        match moved {
            NavigateResult::Arrived(arrived) => {
                if arrived.map_id != options.map_id {
                    return Ok(reports.blocked(
                        start.as_ref(),
                        counters,
                        Some(&snapshot),
                        GrindBlockedReason::MapChanged,
                        &format!(
                            "走一步后到了地图 {},不在刷怪的 {}",
                            arrived.map_id, options.map_id
                        ),
                        Some(&progress),
                    ));
                }
                pacer.record_outcome(&PaceOutcome {
                    mode: plan.mode,
                    target,
                    reached: same_cell(Some(arrived.cell), Some(target)),
                    blocked: false,
                    battles: 0,
                });
                counters.blocked_steps = 0;
            }
            NavigateResult::Blocked(blocked) => {
                if blocked.reason.as_str() == "battle-failed" {
                    return Ok(reports.blocked(
                        start.as_ref(),
                        counters,
                        Some(&snapshot),
                        GrindBlockedReason::BattleFailed,
                        &blocked.detail,
                        Some(&progress),
                    ));
                }
                pacer.record_outcome(&PaceOutcome {
                    mode: plan.mode,
                    target,
                    reached: false,
                    blocked: true,
                    battles: 0,
                });
                counters.blocked_steps += 1;
                if counters.blocked_steps >= max_blocked {
                    return Ok(reports.blocked(
                        start.as_ref(),
                        counters,
                        Some(&snapshot),
                        GrindBlockedReason::NoStep,
                        &format!(
                            "连续 {} 次走不过去,先停下:{}",
                            counters.blocked_steps, blocked.detail
                        ),
                        Some(&progress),
                    ));
                }
            }
            NavigateResult::Interrupted(interrupted) => {
                return Ok(reports.blocked(
                    start.as_ref(),
                    counters,
                    Some(&snapshot),
                    GrindBlockedReason::Story,
                    &format!("被剧情或对话打断,先停下:{}", interrupted.detail),
                    Some(&progress),
                ));
            }
            NavigateResult::MapChanged(changed) => {
                let map_id = changed
                    .map_id
                    .map_or_else(|| "null".to_owned(), |value| value.to_string());
                return Ok(reports.blocked(
                    start.as_ref(),
                    counters,
                    Some(&snapshot),
                    GrindBlockedReason::MapChanged,
                    &format!("走到了地图 {map_id},不在刷怪的 {};先停下", options.map_id),
                    Some(&progress),
                ));
            }
            NavigateResult::Carried(carried) => {
                return Ok(reports.blocked(
                    start.as_ref(),
                    counters,
                    Some(&snapshot),
                    GrindBlockedReason::NoStep,
                    &format!("被传送带/落下带走后停住,先停下:{}", carried.detail),
                    Some(&progress),
                ));
            }
            NavigateResult::BudgetExhausted(_) => {
                return Ok(reports.budget(
                    start.as_ref(),
                    counters,
                    Some(&snapshot),
                    Some(&progress),
                    GrindBudgetReason::Minutes,
                    max_minutes,
                ));
            }
            NavigateResult::Unknown(unknown) => {
                return Ok(reports.unknown(
                    start.as_ref(),
                    counters,
                    Some(&snapshot),
                    GrindUnknownStage::Position,
                    &unknown.detail,
                ));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex, PoisonError};

    use async_trait::async_trait;
    use ffpr_data::query::MonsterRow;
    use ffpr_data::query::{BuildIndexesExtras, ExportInput, StaticTables, build_indexes};
    use ffpr_data::shared::Env;
    use ffpr_data::{
        Cell, EncounterRow, EncounterScope, GameData, GameDataSummary, GameMapFile, StaticMapRow,
        parse_game_map_file,
    };
    use ffpr_io::sim::{
        Facing, GameRepository, GameState, GameStateInit, PartyMemberState, PositionState,
        SimGameIOOptions, create_sim_game_io,
    };
    use ffpr_io::{Collision, CollisionLayer, Fields, GameIO, GameIoError, Reply};
    use serde_json::{Value, json};
    use tokio_util::sync::CancellationToken;

    use super::{
        GrindContext, GrindMoveHook, GrindOptions, GrindRecoverHook, GrindReport, GrindRestHook,
        GrindTravelHook, RecoverStep, TravelStep, grind,
    };
    use crate::grind::targets::{
        AreaEncounters, BestiaryBudgetOptions, GrindTarget, plan_bestiary_budget,
    };
    use crate::move_::{
        BlockedReason, LiveMapGrid, NavigateArrived, NavigateBlocked, NavigateEvent,
        NavigateResult, NavigateTally, SayHook, create_move_session, navigate,
    };
    use crate::recovery::{InnTarget, PartyVitals, SleepAtInnResult};
    use crate::testing::grind::{
        FakeGrindBlueMagic, FakeGrindBlueMagicAll, FakeGrindEncounter, FakeGrindMember,
        FakeGrindOptions, FakeGrindVehicle, FakeGrindWorld,
    };
    use crate::testing::grind_data::{
        BLUE_MAGIC_ID, GOBLIN_BOOK, GOBLIN_ID, GRIND_AREA, GRIND_MAP, SLIME_BOOK, SLIME_ID,
        grind_game_data,
    };

    use super::{GrindBlockedReason, GrindBudgetReason, GrindUnknownStage};

    fn world() -> Arc<FakeGrindWorld> {
        Arc::new(FakeGrindWorld::new(FakeGrindOptions::default()))
    }

    fn world_with(options: FakeGrindOptions) -> Arc<FakeGrindWorld> {
        Arc::new(FakeGrindWorld::new(options))
    }

    fn options<'a>() -> GrindOptions<'a> {
        GrindOptions {
            map_id: GRIND_MAP,
            targets: vec![GrindTarget::Battles { count: 1 }],
            max_minutes: Some(5.0),
            ..Default::default()
        }
    }

    fn tally() -> NavigateTally {
        NavigateTally {
            plans: 1,
            turns: 1,
            elapsed_ms: 10.0,
            carries: 0,
            story_stops: 0,
            fight_paused_ms: 0.0,
            story_paused_ms: 0.0,
            story_map_stops: 0,
        }
    }

    fn arrived_at(goal: Cell, cell: Cell, battle: bool) -> NavigateResult {
        NavigateResult::Arrived(NavigateArrived {
            goal,
            map_id: GRIND_MAP,
            cell,
            detail: if battle {
                "途中遇敌".to_owned()
            } else {
                "到达".to_owned()
            },
            tally: tally(),
            events: if battle {
                vec![NavigateEvent::Battle {
                    cell: Some(cell),
                    detail: "途中遇敌".to_owned(),
                }]
            } else {
                Vec::new()
            },
            trigger_cell: None,
            entered_map: false,
        })
    }

    fn battle_result(goal: Cell) -> NavigateResult {
        let mut result = arrived_at(goal, goal, true);
        if let NavigateResult::Arrived(arrived) = &mut result {
            arrived.detail = "走一步并打了 1 场".to_owned();
        }
        result
    }

    fn plain_result(goal: Cell) -> NavigateResult {
        let mut result = arrived_at(goal, goal, false);
        if let NavigateResult::Arrived(arrived) = &mut result {
            arrived.detail = "走了一步".to_owned();
        }
        result
    }

    fn blocked_at(goal: Cell, cell: Cell) -> NavigateResult {
        NavigateResult::Blocked(NavigateBlocked {
            goal,
            map_id: Some(GRIND_MAP),
            cell: Some(cell),
            detail: "被挡住".to_owned(),
            tally: tally(),
            events: Vec::new(),
            next: Some(goal),
            reason: BlockedReason::Blocked,
        })
    }

    fn battle_every_step<'a>(game: Arc<FakeGrindWorld>, book: Option<i64>) -> GrindMoveHook<'a> {
        GrindMoveHook::new(move |_io, _cancel, goal, _options| {
            game.win_battle(book);
            let result = battle_result(goal);
            Box::pin(async move { Ok(result) })
        })
    }

    fn assert_done(report: &GrindReport) {
        assert_eq!(
            report.kind(),
            "done",
            "期望 done，实际 {}:{}",
            report.kind(),
            report.detail
        );
    }

    #[tokio::test]
    async fn grind_reaches_a_battle_count_target_and_counts_every_injection() {
        let game = world();
        let data = grind_game_data();
        let cancel = CancellationToken::new();
        let mut opts = options();
        opts.targets = vec![GrindTarget::Battles { count: 2 }];
        let mut context = GrindContext::new(&data);
        context.move_ = Some(battle_every_step(Arc::clone(&game), Some(SLIME_BOOK)));
        let report = grind(game.as_ref(), &cancel, opts, context)
            .await
            .expect("grind");
        assert_done(&report);
        assert_eq!(report.battles, 2);
    }

    #[tokio::test]
    async fn grind_stops_at_the_battle_budget_instead_of_fighting_past_it() {
        let game = world();
        let data = grind_game_data();
        let cancel = CancellationToken::new();
        let mut opts = options();
        opts.targets = vec![GrindTarget::Battles { count: 5 }];
        opts.max_battles = Some(2);
        let mut context = GrindContext::new(&data);
        context.move_ = Some(battle_every_step(Arc::clone(&game), Some(SLIME_BOOK)));
        let report = grind(game.as_ref(), &cancel, opts, context)
            .await
            .expect("grind");
        assert_eq!(report.kind(), "budget");
        assert_eq!(report.budget_reason(), Some(GrindBudgetReason::Battles));
        assert_eq!(report.battles, 2);
    }

    #[tokio::test]
    async fn grind_returns_done_at_once_when_the_bestiary_target_is_already_registered() {
        let game = world_with(FakeGrindOptions {
            bestiary: Some(vec![SLIME_BOOK]),
            ..Default::default()
        });
        let data = grind_game_data();
        let cancel = CancellationToken::new();
        let steps = Arc::new(AtomicUsize::new(0));
        let steps_hook = Arc::clone(&steps);
        let mut opts = options();
        opts.targets = vec![GrindTarget::Bestiary {
            monster_ids: vec![10],
        }];
        let mut context = GrindContext::new(&data);
        context.move_ = Some(GrindMoveHook::new(move |_io, _cancel, goal, _options| {
            steps_hook.fetch_add(1, Ordering::SeqCst);
            let result = plain_result(goal);
            Box::pin(async move { Ok(result) })
        }));
        let report = grind(game.as_ref(), &cancel, opts, context)
            .await
            .expect("grind");
        assert_done(&report);
        assert_eq!(report.battles, 0);
        assert_eq!(steps.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn grind_refuses_a_bestiary_target_this_areas_encounter_rows_cannot_meet() {
        let game = world();
        let data = grind_game_data();
        let cancel = CancellationToken::new();
        let steps = Arc::new(AtomicUsize::new(0));
        let steps_hook = Arc::clone(&steps);
        let mut opts = options();
        opts.targets = vec![GrindTarget::Bestiary {
            monster_ids: vec![12],
        }];
        let mut context = GrindContext::new(&data);
        context.move_ = Some(GrindMoveHook::new(move |_io, _cancel, goal, _options| {
            steps_hook.fetch_add(1, Ordering::SeqCst);
            let result = plain_result(goal);
            Box::pin(async move { Ok(result) })
        }));
        let report = grind(game.as_ref(), &cancel, opts, context)
            .await
            .expect("grind");
        assert_eq!(report.kind(), "blocked");
        assert_eq!(report.blocked_reason(), Some(GrindBlockedReason::NotInArea));
        assert_eq!(report.battles, 0);
        assert_eq!(steps.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn grind_leaves_a_chocobo_before_walking_and_then_grinds() {
        let game = world_with(FakeGrindOptions {
            ride: Some("Chocobo".to_owned()),
            ..Default::default()
        });
        let data = grind_game_data();
        let cancel = CancellationToken::new();
        let saw_walking = Arc::new(AtomicBool::new(false));
        let saw_walking_hook = Arc::clone(&saw_walking);
        let game_hook = Arc::clone(&game);
        let mut opts = options();
        opts.targets = vec![GrindTarget::Battles { count: 1 }];
        let mut context = GrindContext::new(&data);
        context.move_ = Some(GrindMoveHook::new(move |_io, _cancel, goal, _options| {
            saw_walking_hook.store(game_hook.ride() == "Walk", Ordering::SeqCst);
            game_hook.win_battle(Some(SLIME_BOOK));
            let result = battle_result(goal);
            Box::pin(async move { Ok(result) })
        }));
        let report = grind(game.as_ref(), &cancel, opts, context)
            .await
            .expect("grind");
        assert_done(&report);
        assert!(saw_walking.load(Ordering::SeqCst));
        assert!(
            game.keys_sent()
                .iter()
                .any(|keys| keys.iter().any(|key| key == "Backspace"))
        );
    }

    #[tokio::test]
    async fn grind_stops_on_a_ship_when_the_sea_region_has_no_formations() {
        let game = world_with(FakeGrindOptions {
            ride: Some("Ship".to_owned()),
            encounters: Some(FakeGrindEncounter {
                enabled: Some(true),
                vehicle: Some(FakeGrindVehicle {
                    id: Some(2),
                    encounter: Some(true),
                }),
                parties: Some(Vec::new()),
                region: None,
            }),
            ..Default::default()
        });
        let data = grind_game_data();
        let cancel = CancellationToken::new();
        let steps = Arc::new(AtomicUsize::new(0));
        let steps_hook = Arc::clone(&steps);
        let mut opts = options();
        opts.targets = vec![GrindTarget::Battles { count: 1 }];
        let mut context = GrindContext::new(&data);
        context.move_ = Some(GrindMoveHook::new(move |_io, _cancel, goal, _options| {
            steps_hook.fetch_add(1, Ordering::SeqCst);
            let result = plain_result(goal);
            Box::pin(async move { Ok(result) })
        }));
        let report = grind(game.as_ref(), &cancel, opts, context)
            .await
            .expect("grind");
        assert_eq!(report.kind(), "blocked");
        assert_eq!(
            report.blocked_reason(),
            Some(GrindBlockedReason::NoEncounters)
        );
        assert_eq!(report.battles, 0);
        assert_eq!(steps.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn grind_never_treats_blue_magic_all_as_learned_and_stops_on_the_budget() {
        let game = world_with(FakeGrindOptions {
            blue_magic: Some(Vec::new()),
            blue_magic_all: Some(vec![FakeGrindBlueMagicAll {
                id: Some(BLUE_MAGIC_ID),
                name: Some("测试青魔法".to_owned()),
                learned_by: Some("魔法石".to_owned()),
            }]),
            ..Default::default()
        });
        let data = grind_game_data();
        let cancel = CancellationToken::new();
        let mut opts = options();
        opts.targets = vec![GrindTarget::BlueMagic {
            magic_ids: vec![BLUE_MAGIC_ID],
        }];
        opts.max_battles = Some(0);
        let context = GrindContext::new(&data);
        let report = grind(game.as_ref(), &cancel, opts, context)
            .await
            .expect("grind");
        assert_eq!(report.kind(), "budget");
        assert_eq!(report.budget_reason(), Some(GrindBudgetReason::Battles));
        assert!(report.blue_magic.is_empty());
    }

    #[tokio::test]
    async fn grind_finishes_a_blue_magic_target_only_from_the_learned_list() {
        let game = world_with(FakeGrindOptions {
            blue_magic: Some(vec![FakeGrindBlueMagic {
                id: Some(BLUE_MAGIC_ID),
                name: Some("测试青魔法".to_owned()),
            }]),
            ..Default::default()
        });
        let data = grind_game_data();
        let cancel = CancellationToken::new();
        let mut opts = options();
        opts.targets = vec![GrindTarget::BlueMagic {
            magic_ids: vec![BLUE_MAGIC_ID],
        }];
        let context = GrindContext::new(&data);
        let report = grind(game.as_ref(), &cancel, opts, context)
            .await
            .expect("grind");
        assert_done(&report);
        assert_eq!(report.battles, 0);
    }

    #[tokio::test]
    async fn grind_reports_an_unreadable_bestiary_as_unknown_not_as_done() {
        let game = world_with(FakeGrindOptions {
            unreadable_bestiary: true,
            ..Default::default()
        });
        let data = grind_game_data();
        let cancel = CancellationToken::new();
        let mut opts = options();
        opts.targets = vec![GrindTarget::Bestiary {
            monster_ids: vec![10],
        }];
        let context = GrindContext::new(&data);
        let report = grind(game.as_ref(), &cancel, opts, context)
            .await
            .expect("grind");
        assert_eq!(report.kind(), "unknown");
        assert_eq!(report.unknown_stage(), Some(GrindUnknownStage::Bestiary));
    }

    #[tokio::test]
    async fn grind_reports_a_failed_return_from_the_inn_after_sleeping() {
        let game = world_with(FakeGrindOptions {
            party: Some(vec![FakeGrindMember {
                name: "角色甲".to_owned(),
                level: 10,
                hp: 10,
                max_hp: 100,
                mp: 0,
                max_mp: 20,
            }]),
            ..Default::default()
        });
        let data = grind_game_data();
        let cancel = CancellationToken::new();
        let inn = InnTarget::new(600, [2, 2]);
        let travels = Arc::new(Mutex::new(Vec::<String>::new()));
        let travels_state = Arc::clone(&travels);
        let game_rest = Arc::clone(&game);
        let inn_rest = inn.clone();
        let mut opts = options();
        opts.targets = vec![GrindTarget::Battles { count: 5 }];
        opts.inn = Some(inn.clone());
        let mut context = GrindContext::new(&data);
        context.recover = Some(GrindRecoverHook::new(|_io, _cancel, _rest_hp| {
            Box::pin(async {
                RecoverStep::NeedsRest {
                    detail: "血量低".to_owned(),
                }
            })
        }));
        context.rest = Some(GrindRestHook::new(move |_io, _cancel, target| {
            game_rest.edit(|state| {
                if let Some(member) = state.party.first_mut() {
                    member.hp = 100;
                    member.mp = 20;
                }
            });
            let slept = SleepAtInnResult::Slept {
                target,
                before: PartyVitals {
                    members: Vec::new(),
                },
                after: PartyVitals {
                    members: Vec::new(),
                },
                revived: 0,
                detail: "住了一晚".to_owned(),
            };
            Box::pin(async move { Ok(slept) })
        }));
        context.travel = Some(GrindTravelHook::new(move |_io, _cancel, goal, _map_id| {
            let count = {
                let mut guard = travels_state.lock().unwrap_or_else(PoisonError::into_inner);
                guard.push(format!("{},{}", goal[0], goal[1]));
                guard.len()
            };
            let step = if count == 1 {
                TravelStep {
                    reached: true,
                    detail: "到旅店".to_owned(),
                }
            } else {
                TravelStep {
                    reached: false,
                    detail: "回不去".to_owned(),
                }
            };
            Box::pin(async move { Ok(step) })
        }));
        context.move_ = Some(GrindMoveHook::new(|_io, _cancel, goal, _options| {
            panic!("住店失败后不该再走 {},{}", goal[0], goal[1]);
        }));
        let report = grind(game.as_ref(), &cancel, opts, context)
            .await
            .expect("grind");
        assert_eq!(report.kind(), "blocked");
        assert_eq!(
            report.blocked_reason(),
            Some(GrindBlockedReason::ReturnFailed)
        );
        assert_eq!(report.rests, 1);
        assert_eq!(
            travels.lock().unwrap_or_else(PoisonError::into_inner).len(),
            2
        );
        let _ = inn_rest;
    }

    #[tokio::test]
    async fn grind_counts_a_fight_exposed_by_a_move_seam_and_keeps_going() {
        let game = world();
        let data = grind_game_data();
        let cancel = CancellationToken::new();
        let mut opts = options();
        opts.targets = vec![GrindTarget::Battles { count: 1 }];
        let mut context = GrindContext::new(&data);
        context.move_ = Some(battle_every_step(Arc::clone(&game), Some(GOBLIN_BOOK)));
        let report = grind(game.as_ref(), &cancel, opts, context)
            .await
            .expect("grind");
        assert_done(&report);
        assert_eq!(report.battles, 1);
    }

    #[tokio::test]
    async fn grind_stops_when_the_wall_clock_budget_is_used_up() {
        let game = world();
        let data = grind_game_data();
        let cancel = CancellationToken::new();
        let game_hook = Arc::clone(&game);
        let mut opts = options();
        opts.targets = vec![GrindTarget::Battles { count: 5 }];
        opts.max_minutes = Some(1.0);
        let mut context = GrindContext::new(&data);
        context.move_ = Some(GrindMoveHook::new(move |_io, _cancel, goal, _options| {
            game_hook.advance_clock(60_000.0);
            let result = plain_result(goal);
            Box::pin(async move { Ok(result) })
        }));
        let report = grind(game.as_ref(), &cancel, opts, context)
            .await
            .expect("grind");
        assert_eq!(report.kind(), "budget");
        assert_eq!(report.budget_reason(), Some(GrindBudgetReason::Minutes));
        assert_eq!(report.battles, 0);
    }

    #[tokio::test]
    async fn grind_stops_after_consecutive_battles_without_target_progress() {
        let game = world();
        let data = grind_game_data();
        let cancel = CancellationToken::new();
        let mut opts = options();
        opts.targets = vec![GrindTarget::Bestiary {
            monster_ids: vec![10],
        }];
        opts.max_no_progress_battles = Some(2);
        opts.bestiary_defer_battles = Some(100);
        let mut context = GrindContext::new(&data);
        context.move_ = Some(battle_every_step(Arc::clone(&game), None));
        let report = grind(game.as_ref(), &cancel, opts, context)
            .await
            .expect("grind");
        assert_eq!(report.kind(), "budget");
        assert_eq!(report.budget_reason(), Some(GrindBudgetReason::NoProgress));
        assert_eq!(report.battles, 2);
    }

    #[tokio::test]
    async fn grind_defers_an_ordinary_low_probability_bestiary_target_after_its_budget() {
        let game = world();
        let data = grind_game_data();
        let cancel = CancellationToken::new();
        let mut opts = options();
        opts.targets = vec![GrindTarget::Bestiary {
            monster_ids: vec![10],
        }];
        opts.bestiary_defer_battles = Some(3);
        opts.max_no_progress_battles = Some(100);
        let mut context = GrindContext::new(&data);
        context.move_ = Some(battle_every_step(Arc::clone(&game), None));
        let report = grind(game.as_ref(), &cancel, opts, context)
            .await
            .expect("grind");
        assert_eq!(report.kind(), "blocked");
        assert_eq!(
            report.blocked_reason(),
            Some(GrindBlockedReason::BestiaryDeferred)
        );
        assert_eq!(report.battles, 3);
    }

    #[test]
    fn a_high_chance_bestiary_target_is_not_deferred_after_a_few_battles() {
        let rows = vec![
            EncounterRow {
                scope: Some(EncounterScope::Map),
                map_id: Some(GRIND_MAP),
                area_id: Some(GRIND_AREA),
                group_id: 1,
                weight: Some(58),
                monster_ids: vec![SLIME_ID],
            },
            EncounterRow {
                scope: Some(EncounterScope::Map),
                map_id: Some(GRIND_MAP),
                area_id: Some(GRIND_AREA),
                group_id: 2,
                weight: Some(42),
                monster_ids: vec![GOBLIN_ID],
            },
        ];
        let area = AreaEncounters {
            map_id: GRIND_MAP,
            area_id: Some(GRIND_AREA),
            rows,
            monster_ids: vec![SLIME_ID, GOBLIN_ID],
        };
        let budget = plan_bestiary_budget(
            &grind_game_data(),
            &area,
            &[SLIME_ID],
            BestiaryBudgetOptions::default(),
        );
        let item = budget.first().expect("budget item");
        assert_eq!(item.chance, Some(0.58));
        assert_eq!(item.defer_battles, None);
    }

    fn make_live_grid(map_id: i64, rows: &[&str], player_cell: Cell) -> LiveMapGrid {
        LiveMapGrid {
            map_id,
            world: None,
            collision: Some(Collision {
                name: Some(format!("Map_{map_id}")),
                search_layer: Some(1),
                player_cell: Some(player_cell),
                layers: vec![CollisionLayer {
                    name: Some("GroundCollision".to_owned()),
                    rows: rows.iter().map(|row| (*row).to_owned()).collect(),
                }],
            }),
            entities: Vec::new(),
            grid: None,
        }
    }

    fn make_indoor_data(map_id: i64, rows: &[&str], extra: Value) -> GameData {
        let height = rows.len() as i64;
        let width = rows.first().map_or(0, |row| row.chars().count()) as i64;
        let mut base = json!({
            "id": map_id,
            "name": format!("WalkMap_{map_id}"),
            "title": null,
            "packageName": format!("walk_{map_id}"),
            "assetName": format!("walk_{map_id}"),
            "titleKey": null,
            "areaId": GRIND_AREA,
            "saveAvailable": null,
            "width": width,
            "height": height,
            "chests": [],
            "exits": [],
            "events": [],
            "jumps": [],
            "npcs": [],
            "hiddenItems": [],
            "hiddenItemSkipped": 0,
            "savePoints": [],
            "restorePoints": [],
            "moveAreas": [],
            "collision": [{
                "name": "GroundCollision",
                "width": width,
                "height": height,
                "rows": rows,
            }],
            "damage": [],
            "hiddenPassages": [],
            "toLayers": [],
            "unresolved": [],
        });
        if let (Some(target), Some(extra)) = (base.as_object_mut(), extra.as_object()) {
            for (key, value) in extra {
                target.insert(key.clone(), value.clone());
            }
        }
        let parsed: GameMapFile = match parse_game_map_file(&base) {
            Some(parsed) => parsed,
            None => panic!("自编地图 {map_id} 解析失败"),
        };
        let tables = StaticTables {
            maps: vec![StaticMapRow {
                id: map_id,
                name: Some(format!("WalkMap_{map_id}")),
                area_id: Some(GRIND_AREA),
                area_name: Some("测试练级区".to_owned()),
                area_type: Some("field".to_owned()),
            }],
            encounters: vec![EncounterRow {
                scope: Some(EncounterScope::Map),
                map_id: Some(map_id),
                area_id: Some(GRIND_AREA),
                group_id: 1,
                weight: Some(100),
                monster_ids: vec![SLIME_ID],
            }],
            items: Vec::new(),
            magic: Vec::new(),
            monsters: vec![MonsterRow {
                id: SLIME_ID,
                name: Some("测试史莱姆".to_owned()),
                book_id: Some(SLIME_BOOK),
                level: Some(1),
                hp: Some(10),
                mp: Some(0),
                weak: Vec::new(),
                absorb: Vec::new(),
                nullify: Vec::new(),
                status_immune: Vec::new(),
                drops: Vec::new(),
                steal: Vec::new(),
                boss: Some(false),
                script_id: None,
                moves: Some(Vec::new()),
            }],
            shops: Vec::new(),
            treasures: Vec::new(),
        };
        build_indexes(
            "ff1",
            ExportInput {
                maps: vec![parsed],
                items: Vec::new(),
                characters: None,
                summary: GameDataSummary {
                    game: "ff1".to_owned(),
                    maps: 1,
                },
            },
            tables,
            BuildIndexesExtras::default(),
        )
    }

    fn sim_env() -> Env {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("test")
            .join("fixtures")
            .join("io")
            .join("sim")
            .to_string_lossy()
            .into_owned();
        Env::from_pairs([
            ("FFPR_DEPS", root.as_str()),
            ("FFPR_GAME_EXPORT", root.as_str()),
        ])
    }

    #[tokio::test]
    async fn grind_paces_strictly_between_corridor_endpoints_using_cached_session_live_grids() {
        let rows = ["1111111", "1000001", "1111111"];
        let mut session = create_move_session();
        session
            .live_grids
            .insert(GRIND_MAP, make_live_grid(GRIND_MAP, &rows, [1, 1]));
        let game = world_with(FakeGrindOptions {
            map_id: Some(GRIND_MAP),
            cell: Some([1, 1]),
            ..Default::default()
        });
        let data = grind_game_data();
        let cancel = CancellationToken::new();
        let goals = Arc::new(Mutex::new(Vec::<Cell>::new()));
        let says = Arc::new(Mutex::new(Vec::<String>::new()));
        let game_hook = Arc::clone(&game);
        let goals_hook = Arc::clone(&goals);
        let says_hook = Arc::clone(&says);
        let mut opts = options();
        opts.targets = vec![GrindTarget::Battles { count: 1 }];
        opts.session = Some(&mut session);
        opts.say = Some(SayHook::new(move |line| {
            says_hook
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(line.to_owned());
        }));
        let mut context = GrindContext::new(&data);
        context.move_ = Some(GrindMoveHook::new(move |_io, _cancel, goal, _options| {
            let fight_now = {
                let mut guard = goals_hook.lock().unwrap_or_else(PoisonError::into_inner);
                guard.push(goal);
                guard.len() == 4
            };
            game_hook.set_cell(goal);
            if fight_now {
                game_hook.win_battle(Some(SLIME_BOOK));
            }
            let result = arrived_at(goal, goal, fight_now);
            Box::pin(async move { Ok(result) })
        }));
        let report = grind(game.as_ref(), &cancel, opts, context)
            .await
            .expect("grind");
        assert_done(&report);
        assert_eq!(
            *goals.lock().unwrap_or_else(PoisonError::into_inner),
            vec![[5, 1], [1, 1], [5, 1], [1, 1]]
        );
        let says = says.lock().unwrap_or_else(PoisonError::into_inner);
        assert!(!says.iter().any(|line| line.contains("退回")));
    }

    #[tokio::test]
    async fn grind_resumes_toward_the_unfinished_endpoint_after_a_mid_corridor_battle() {
        let rows = ["1111111", "1000001", "1111111"];
        let mut session = create_move_session();
        session
            .live_grids
            .insert(GRIND_MAP, make_live_grid(GRIND_MAP, &rows, [1, 1]));
        let game = world_with(FakeGrindOptions {
            map_id: Some(GRIND_MAP),
            cell: Some([1, 1]),
            ..Default::default()
        });
        let data = grind_game_data();
        let cancel = CancellationToken::new();
        let goals = Arc::new(Mutex::new(Vec::<Cell>::new()));
        let game_hook = Arc::clone(&game);
        let goals_hook = Arc::clone(&goals);
        let mut opts = options();
        opts.targets = vec![GrindTarget::Battles { count: 2 }];
        opts.session = Some(&mut session);
        let mut context = GrindContext::new(&data);
        context.move_ = Some(GrindMoveHook::new(move |_io, _cancel, goal, _options| {
            let index = {
                let mut guard = goals_hook.lock().unwrap_or_else(PoisonError::into_inner);
                guard.push(goal);
                guard.len()
            };
            let result = if index == 1 {
                game_hook.set_cell([3, 1]);
                game_hook.win_battle(Some(SLIME_BOOK));
                arrived_at(goal, [3, 1], true)
            } else {
                game_hook.set_cell(goal);
                let win = index == 3;
                if win {
                    game_hook.win_battle(Some(SLIME_BOOK));
                }
                arrived_at(goal, goal, win)
            };
            Box::pin(async move { Ok(result) })
        }));
        let report = grind(game.as_ref(), &cancel, opts, context)
            .await
            .expect("grind");
        assert_done(&report);
        assert_eq!(
            *goals.lock().unwrap_or_else(PoisonError::into_inner),
            vec![[5, 1], [5, 1], [1, 1]]
        );
    }

    #[tokio::test]
    async fn grind_switches_to_another_straight_line_after_two_consecutive_failures() {
        let rows = ["1111111", "1000001", "1000001", "1111111"];
        let mut session = create_move_session();
        session
            .live_grids
            .insert(GRIND_MAP, make_live_grid(GRIND_MAP, &rows, [1, 1]));
        let game = world_with(FakeGrindOptions {
            map_id: Some(GRIND_MAP),
            cell: Some([1, 1]),
            ..Default::default()
        });
        let data = grind_game_data();
        let cancel = CancellationToken::new();
        let goals = Arc::new(Mutex::new(Vec::<Cell>::new()));
        let game_hook = Arc::clone(&game);
        let goals_hook = Arc::clone(&goals);
        let mut opts = options();
        opts.targets = vec![GrindTarget::Battles { count: 1 }];
        opts.session = Some(&mut session);
        let mut context = GrindContext::new(&data);
        context.move_ = Some(GrindMoveHook::new(move |_io, _cancel, goal, _options| {
            {
                let mut guard = goals_hook.lock().unwrap_or_else(PoisonError::into_inner);
                guard.push(goal);
            }
            let result = if goal == [5, 1] {
                blocked_at(goal, game_hook.cell())
            } else {
                game_hook.set_cell(goal);
                game_hook.win_battle(Some(SLIME_BOOK));
                arrived_at(goal, goal, true)
            };
            Box::pin(async move { Ok(result) })
        }));
        let report = grind(game.as_ref(), &cancel, opts, context)
            .await
            .expect("grind");
        assert_done(&report);
        let goals = goals.lock().unwrap_or_else(PoisonError::into_inner);
        assert_eq!(&goals[..2], &[[5, 1], [5, 1]]);
        let switched = goals[2];
        assert_eq!(switched[1], 2);
        assert!(switched[0] == 1 || switched[0] == 5);
    }

    #[tokio::test]
    async fn grind_falls_back_to_rotating_adjacent_walkable_cells_when_no_line_exists() {
        let rows = ["1111", "1001", "1001", "1111"];
        let mut session = create_move_session();
        session
            .live_grids
            .insert(GRIND_MAP, make_live_grid(GRIND_MAP, &rows, [1, 1]));
        let game = world_with(FakeGrindOptions {
            map_id: Some(GRIND_MAP),
            cell: Some([1, 1]),
            ..Default::default()
        });
        let data = grind_game_data();
        let cancel = CancellationToken::new();
        let goals = Arc::new(Mutex::new(Vec::<Cell>::new()));
        let game_hook = Arc::clone(&game);
        let goals_hook = Arc::clone(&goals);
        let mut opts = options();
        opts.targets = vec![GrindTarget::Battles { count: 1 }];
        opts.session = Some(&mut session);
        let mut context = GrindContext::new(&data);
        context.move_ = Some(GrindMoveHook::new(move |_io, _cancel, goal, _options| {
            let length = {
                let mut guard = goals_hook.lock().unwrap_or_else(PoisonError::into_inner);
                guard.push(goal);
                guard.len()
            };
            game_hook.set_cell(goal);
            let win = length == 4;
            if win {
                game_hook.win_battle(Some(SLIME_BOOK));
            }
            let result = arrived_at(goal, goal, win);
            Box::pin(async move { Ok(result) })
        }));
        let report = grind(game.as_ref(), &cancel, opts, context)
            .await
            .expect("grind");
        assert_done(&report);
        let goals = goals.lock().unwrap_or_else(PoisonError::into_inner);
        assert_eq!(goals.len(), 4);
        for cell in goals.iter() {
            assert_eq!(
                rows[cell[1] as usize].as_bytes()[cell[0] as usize],
                b'0',
                "选中了墙格 ({},{})",
                cell[0],
                cell[1]
            );
        }
    }

    #[tokio::test]
    async fn grind_falls_back_to_nearby_cells_and_explains_once_when_collision_cannot_be_read() {
        let game = world_with(FakeGrindOptions {
            map_id: Some(GRIND_MAP),
            cell: Some([1, 1]),
            ..Default::default()
        });
        let data = grind_game_data();
        let cancel = CancellationToken::new();
        let goals = Arc::new(Mutex::new(Vec::<Cell>::new()));
        let says = Arc::new(Mutex::new(Vec::<String>::new()));
        let game_hook = Arc::clone(&game);
        let goals_hook = Arc::clone(&goals);
        let says_hook = Arc::clone(&says);
        let mut opts = options();
        opts.targets = vec![GrindTarget::Battles { count: 1 }];
        opts.say = Some(SayHook::new(move |line| {
            says_hook
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(line.to_owned());
        }));
        let mut context = GrindContext::new(&data);
        context.move_ = Some(GrindMoveHook::new(move |_io, _cancel, goal, _options| {
            let length = {
                let mut guard = goals_hook.lock().unwrap_or_else(PoisonError::into_inner);
                guard.push(goal);
                guard.len()
            };
            let win = length == 3;
            if win {
                game_hook.win_battle(Some(SLIME_BOOK));
            }
            let result = arrived_at(goal, goal, win);
            Box::pin(async move { Ok(result) })
        }));
        let report = grind(game.as_ref(), &cancel, opts, context)
            .await
            .expect("grind");
        assert_done(&report);
        assert_eq!(
            *goals.lock().unwrap_or_else(PoisonError::into_inner),
            vec![[2, 1], [0, 1], [1, 2]]
        );
        let says = says.lock().unwrap_or_else(PoisonError::into_inner);
        let fallback_notes = says
            .iter()
            .filter(|line| line.contains("读不到") && line.contains("退回"))
            .count();
        assert_eq!(fallback_notes, 1);
    }

    #[tokio::test]
    async fn grind_with_io_sim_and_real_navigate_avoids_walls_chest_npc_and_exit() {
        let rows = ["111111111", "111011111", "100000001", "111111111"];
        let data = make_indoor_data(
            GRIND_MAP,
            &rows,
            json!({
                "exits": [{
                    "cell": [3, 1],
                    "name": "楼梯出口",
                    "toMap": 501,
                    "toPoint": 1,
                    "kind": "goto",
                }],
                "chests": [{
                    "cell": [7, 2],
                    "name": "测试宝箱",
                    "contentId": 1,
                    "contentNum": 1,
                    "flagId": 1,
                    "hidden": false,
                }],
                "npcs": [{
                    "cell": [1, 2],
                    "name": "站岗NPC",
                    "objectType": 5,
                    "file": "npc.json",
                    "entityId": 99,
                    "messageKey": null,
                    "scriptId": 0,
                    "shopId": null,
                }],
            }),
        );
        let repository = GameRepository::new(data.clone(), Some(sim_env()));
        let mut init = GameStateInit::new(PositionState {
            map_id: GRIND_MAP,
            cell: [3, 2],
            layer: Some(1),
            facing: Facing::Down,
        });
        init.party = Some(vec![PartyMemberState {
            character_id: None,
            name: "角色甲".to_owned(),
            job_id: None,
            job: "自由人".to_owned(),
            level: 5,
            hp: 100,
            max_hp: 100,
            mp: 20,
            max_mp: 20,
            statuses: Vec::new(),
            skills: Vec::new(),
            equipment: None,
            experience: None,
            stats: None,
        }]);
        let state = GameState::new(init).expect("state");
        let io = create_sim_game_io(
            state,
            repository,
            SimGameIOOptions {
                encounter_every_steps: Some(4.0),
                milliseconds_per_cell: Some(20.0),
                seed: Some(1.0),
                ..Default::default()
            },
        )
        .expect("sim io");
        let cancel = CancellationToken::new();
        let goals = Arc::new(Mutex::new(Vec::<Cell>::new()));
        let blocked_or_no_path = Arc::new(AtomicUsize::new(0));
        let goals_hook = Arc::clone(&goals);
        let blocked_hook = Arc::clone(&blocked_or_no_path);
        let mut session = create_move_session();
        let mut opts = options();
        opts.targets = vec![GrindTarget::Battles { count: 3 }];
        opts.session = Some(&mut session);
        let mut context = GrindContext::new(&data);
        context.move_ = Some(GrindMoveHook::new(move |io, cancel, goal, nav| {
            let goals = Arc::clone(&goals_hook);
            let blocked = Arc::clone(&blocked_hook);
            Box::pin(async move {
                goals
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push(goal);
                let result = navigate(io, cancel, goal, nav)
                    .await
                    .map_err(|error| error.to_string())?;
                if result.kind() == "blocked" {
                    blocked.fetch_add(1, Ordering::SeqCst);
                }
                if result
                    .events()
                    .iter()
                    .any(|event| event.kind() == "walk-failed")
                {
                    blocked.fetch_add(1, Ordering::SeqCst);
                }
                Ok(result)
            })
        }));
        let report = grind(&io, &cancel, opts, context).await.expect("grind");
        assert_done(&report);
        assert!(report.battles >= 3);
        assert_eq!(blocked_or_no_path.load(Ordering::SeqCst), 0);
        assert!(session.live_grids.contains_key(&GRIND_MAP));
        let goals = goals.lock().unwrap_or_else(PoisonError::into_inner);
        assert!(goals.len() >= 2);
        for cell in goals.iter() {
            assert_eq!(cell[1], 2);
            assert!(
                cell[0] == 2 || cell[0] == 6,
                "期望走廊两端 (2,2)/(6,2)，实际 ({},{})",
                cell[0],
                cell[1]
            );
        }
    }

    struct CountingIo {
        inner: ffpr_io::sim::SimGameIO,
        collision_reads: AtomicUsize,
    }

    #[async_trait]
    impl GameIO for CountingIo {
        async fn send(
            &self,
            op: &str,
            fields: Option<Fields>,
            wait_ms: Option<u64>,
            cancellation: &CancellationToken,
        ) -> Result<Reply, GameIoError> {
            if op == "collision" {
                self.collision_reads.fetch_add(1, Ordering::SeqCst);
            }
            self.inner.send(op, fields, wait_ms, cancellation).await
        }

        async fn query(
            &self,
            query: &str,
            fields: Option<Fields>,
            cancellation: &CancellationToken,
        ) -> Result<Reply, GameIoError> {
            self.inner.query(query, fields, cancellation).await
        }

        async fn run_ps(
            &self,
            script: &str,
            cancellation: &CancellationToken,
        ) -> Result<String, GameIoError> {
            self.inner.run_ps(script, cancellation).await
        }

        async fn sleep(
            &self,
            ms: u64,
            cancellation: &CancellationToken,
        ) -> Result<(), GameIoError> {
            self.inner.sleep(ms, cancellation).await
        }

        fn now(&self) -> f64 {
            self.inner.now()
        }
    }

    #[tokio::test]
    async fn grind_reads_live_collision_once_when_session_live_grids_is_empty_and_caches_it() {
        let rows = ["1111111", "1000001", "1111111"];
        let data = make_indoor_data(GRIND_MAP, &rows, json!({}));
        let repository = GameRepository::new(data.clone(), Some(sim_env()));
        let mut init = GameStateInit::new(PositionState {
            map_id: GRIND_MAP,
            cell: [1, 1],
            layer: Some(1),
            facing: Facing::Right,
        });
        init.party = Some(vec![PartyMemberState {
            character_id: None,
            name: "角色甲".to_owned(),
            job_id: None,
            job: "自由人".to_owned(),
            level: 5,
            hp: 100,
            max_hp: 100,
            mp: 20,
            max_mp: 20,
            statuses: Vec::new(),
            skills: Vec::new(),
            equipment: None,
            experience: None,
            stats: None,
        }]);
        let state = GameState::new(init).expect("state");
        let base_io = create_sim_game_io(
            state.clone(),
            repository,
            SimGameIOOptions {
                encounter_every_steps: Some(0.0),
                ..Default::default()
            },
        )
        .expect("sim io");
        let counted = CountingIo {
            inner: base_io,
            collision_reads: AtomicUsize::new(0),
        };
        let cancel = CancellationToken::new();
        let goals = Arc::new(Mutex::new(Vec::<Cell>::new()));
        let goals_hook = Arc::clone(&goals);
        let mut session = create_move_session();
        let mut opts = options();
        opts.targets = vec![GrindTarget::Battles { count: 1 }];
        opts.session = Some(&mut session);
        let mut context = GrindContext::new(&data);
        context.move_ = Some(GrindMoveHook::new(move |_io, _cancel, goal, _options| {
            let length = {
                let mut guard = goals_hook.lock().unwrap_or_else(PoisonError::into_inner);
                guard.push(goal);
                guard.len()
            };
            state.move_to(goal);
            let win = length == 4;
            let result = arrived_at(goal, goal, win);
            Box::pin(async move { Ok(result) })
        }));
        let report = grind(&counted, &cancel, opts, context)
            .await
            .expect("grind");
        assert_done(&report);
        assert_eq!(counted.collision_reads.load(Ordering::SeqCst), 1);
        assert!(session.live_grids.contains_key(&GRIND_MAP));
        assert_eq!(
            *goals.lock().unwrap_or_else(PoisonError::into_inner),
            vec![[5, 1], [1, 1], [5, 1], [1, 1]]
        );
    }
}
