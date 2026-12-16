//! One-station execution results and the station context (`docs/game-split.md` §4 `runner`,
//! §5 task J, §7 items 1, 4, 5, 6 and 8). The runner owns the verse of the chapter tree:
//! `run_station` dispatches one plan station to the existing skills, `run_segment` walks the
//! stations in plan order, and `prepare_segment` does the departure preparation. Results are
//! discriminated unions, never Chinese text that another layer parses, and every "done" carries
//! evidence read from the game.
//!
//! Corresponds to TypeScript `src/runner/station/types.ts`.

use std::fmt;
use std::sync::{Arc, Mutex};

use ffpr_data::shared::format_js_number;
use ffpr_data::{Cell, FlagGraph, GameData};
use ffpr_io::{GameClientError, GameIO, GameIoError, ReplyError};
use ffpr_skills::battle::fight::{BattleHooks, FightError};
use ffpr_skills::battle::record::{BattleLog, BattleLogError};
use ffpr_skills::battle::rules::Strategy;
use ffpr_skills::menu::MenuError;
use ffpr_skills::move_::{MoveError, MoveSession, NavigateError};
use ffpr_skills::story::{StoryChoice, StoryError};
use serde::ser::SerializeMap;
use serde::{Serialize, Serializer};
use serde_json::value::RawValue;
use thiserror::Error;

use crate::log::{FailureGameState, RunLogSink};
use crate::plan::{ChapterFallback, PlanStation, SegmentPlan};

use super::observe::{FailureStateCapture, capture_failure_state};

pub(crate) fn serialize_js_f64<S: Serializer>(
    value: &f64,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    let number = *value;
    if !number.is_finite() {
        return serializer.serialize_none();
    }
    let formatted = format_js_number(number);
    match RawValue::from_string(formatted) {
        Ok(raw) => raw.serialize(serializer),
        Err(_) => serializer.serialize_f64(number),
    }
}

/// Errors raised by station helpers that wait on a skill. The Chinese display text is the
/// message station callers catch and report.
#[derive(Debug, Error)]
pub enum StationError {
    #[error(transparent)]
    Io(#[from] GameIoError),
    #[error(transparent)]
    Reply(#[from] ReplyError),
    #[error(transparent)]
    GameClient(#[from] GameClientError),
    #[error(transparent)]
    Story(#[from] StoryError),
    #[error(transparent)]
    Move(#[from] MoveError),
    #[error(transparent)]
    Navigate(#[from] NavigateError),
    #[error(transparent)]
    Menu(#[from] MenuError),
    #[error(transparent)]
    Fight(#[from] FightError),
    #[error(transparent)]
    BattleLog(#[from] BattleLogError),
    #[error("{0}")]
    Message(String),
}

/// Why a station could not be executed. The strings are stable; details are display text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum StationFailureReason {
    TargetUnresolved,
    WrongMap,
    Unreachable,
    NoPath,
    MoveFailed,
    InteractFailed,
    NoEffect,
    BattleFailed,
    BossLost,
    StoryFailed,
    ChoiceFailed,
    SaveFailed,
    HealFailed,
    BuyFailed,
    GrindFailed,
    GrowthIncomplete,
    InvalidStation,
    ReadFailed,
    StationError,
}

impl StationFailureReason {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::TargetUnresolved => "target-unresolved",
            Self::WrongMap => "wrong-map",
            Self::Unreachable => "unreachable",
            Self::NoPath => "no-path",
            Self::MoveFailed => "move-failed",
            Self::InteractFailed => "interact-failed",
            Self::NoEffect => "no-effect",
            Self::BattleFailed => "battle-failed",
            Self::BossLost => "boss-lost",
            Self::StoryFailed => "story-failed",
            Self::ChoiceFailed => "choice-failed",
            Self::SaveFailed => "save-failed",
            Self::HealFailed => "heal-failed",
            Self::BuyFailed => "buy-failed",
            Self::GrindFailed => "grind-failed",
            Self::GrowthIncomplete => "growth-incomplete",
            Self::InvalidStation => "invalid-station",
            Self::ReadFailed => "read-failed",
            Self::StationError => "station-error",
        }
    }
}

impl fmt::Display for StationFailureReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// A scene the station must hand back instead of deciding it (game over, plan gap, menu).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum StationHandlingNeed {
    Gameover,
    Title,
    Loading,
    Menu,
    Shop,
    UnansweredChoice,
    OffPlan,
}

impl StationHandlingNeed {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Gameover => "gameover",
            Self::Title => "title",
            Self::Loading => "loading",
            Self::Menu => "menu",
            Self::Shop => "shop",
            Self::UnansweredChoice => "unanswered-choice",
            Self::OffPlan => "off-plan",
        }
    }
}

impl fmt::Display for StationHandlingNeed {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum StationEvidenceKind {
    Chest,
    Item,
    Battle,
    Position,
    Map,
    Dialog,
    Choice,
    Save,
    Heal,
    Buy,
    Job,
    Equipment,
    Menu,
}

impl StationEvidenceKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Chest => "chest",
            Self::Item => "item",
            Self::Battle => "battle",
            Self::Position => "position",
            Self::Map => "map",
            Self::Dialog => "dialog",
            Self::Choice => "choice",
            Self::Save => "save",
            Self::Heal => "heal",
            Self::Buy => "buy",
            Self::Job => "job",
            Self::Equipment => "equipment",
            Self::Menu => "menu",
        }
    }
}

impl fmt::Display for StationEvidenceKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// One fact read from the game that proves the station reached its goal.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StationEvidence {
    pub kind: StationEvidenceKind,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StationDone {
    pub evidence: Vec<StationEvidence>,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StationAlreadyDone {
    pub evidence: Vec<StationEvidence>,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StationSkipped {
    pub reason: StationFailureReason,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StationFailed {
    pub reason: StationFailureReason,
    pub detail: String,
    pub retryable: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StationNeedsHandling {
    pub need: StationHandlingNeed,
    pub detail: String,
    pub evidence: Vec<StationEvidence>,
    pub choice: Option<StoryChoice>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StationOutcome {
    Done(StationDone),
    AlreadyDone(StationAlreadyDone),
    Skipped(StationSkipped),
    Failed(StationFailed),
    NeedsHandling(StationNeedsHandling),
}

impl StationOutcome {
    pub const fn kind(&self) -> &'static str {
        match self {
            Self::Done(_) => "done",
            Self::AlreadyDone(_) => "already-done",
            Self::Skipped(_) => "skipped",
            Self::Failed(_) => "failed",
            Self::NeedsHandling(_) => "needs-handling",
        }
    }
}

impl Serialize for StationOutcome {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Done(value) => {
                let mut map = serializer.serialize_map(Some(3))?;
                map.serialize_entry("kind", "done")?;
                map.serialize_entry("evidence", &value.evidence)?;
                map.serialize_entry("detail", &value.detail)?;
                map.end()
            }
            Self::AlreadyDone(value) => {
                let mut map = serializer.serialize_map(Some(3))?;
                map.serialize_entry("kind", "already-done")?;
                map.serialize_entry("evidence", &value.evidence)?;
                map.serialize_entry("detail", &value.detail)?;
                map.end()
            }
            Self::Skipped(value) => {
                let mut map = serializer.serialize_map(Some(3))?;
                map.serialize_entry("kind", "skipped")?;
                map.serialize_entry("reason", &value.reason)?;
                map.serialize_entry("detail", &value.detail)?;
                map.end()
            }
            Self::Failed(value) => {
                let mut map = serializer.serialize_map(Some(4))?;
                map.serialize_entry("kind", "failed")?;
                map.serialize_entry("reason", &value.reason)?;
                map.serialize_entry("detail", &value.detail)?;
                map.serialize_entry("retryable", &value.retryable)?;
                map.end()
            }
            Self::NeedsHandling(value) => {
                let count = if value.choice.is_some() { 6 } else { 5 };
                let mut map = serializer.serialize_map(Some(count))?;
                map.serialize_entry("kind", "needs-handling")?;
                map.serialize_entry("need", &value.need)?;
                map.serialize_entry("detail", &value.detail)?;
                map.serialize_entry("evidence", &value.evidence)?;
                if let Some(choice) = &value.choice {
                    map.serialize_entry("choice", choice)?;
                }
                map.end()
            }
        }
    }
}

pub struct StationPolicy {
    /// Retries for a required station whose failure says it is retryable (default 2).
    pub retries: i64,
    /// Skip an optional station after its first failure instead of retrying it.
    pub skip_optional: bool,
    /// Fake-clock pause before a retry.
    pub retry_delay_ms: i64,
    /// Below this party HP percentage the chapter layer should consider healing.
    pub heal_below_pct: f64,
}

impl Clone for StationPolicy {
    fn clone(&self) -> Self {
        Self {
            retries: self.retries,
            skip_optional: self.skip_optional,
            retry_delay_ms: self.retry_delay_ms,
            heal_below_pct: self.heal_below_pct,
        }
    }
}

impl fmt::Debug for StationPolicy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StationPolicy")
            .field("retries", &self.retries)
            .field("skip_optional", &self.skip_optional)
            .field("retry_delay_ms", &self.retry_delay_ms)
            .field("heal_below_pct", &self.heal_below_pct)
            .finish()
    }
}

impl PartialEq for StationPolicy {
    fn eq(&self, other: &Self) -> bool {
        self.retries == other.retries
            && self.skip_optional == other.skip_optional
            && self.retry_delay_ms == other.retry_delay_ms
            && self.heal_below_pct == other.heal_below_pct
    }
}

impl Serialize for StationPolicy {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        struct HealBelowPct(f64);
        impl Serialize for HealBelowPct {
            fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serialize_js_f64(&self.0, serializer)
            }
        }
        #[derive(Serialize)]
        #[serde(rename_all = "camelCase")]
        struct Wire<'a> {
            retries: i64,
            skip_optional: bool,
            retry_delay_ms: i64,
            heal_below_pct: &'a HealBelowPct,
        }
        let heal = HealBelowPct(self.heal_below_pct);
        Wire {
            retries: self.retries,
            skip_optional: self.skip_optional,
            retry_delay_ms: self.retry_delay_ms,
            heal_below_pct: &heal,
        }
        .serialize(serializer)
    }
}

/// One map row of a segment's battle rules.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BattleTableRow {
    pub maps: Vec<i64>,
    pub tables: Vec<Strategy>,
}

/// One boss rule row of a segment's battle rules.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BossTableRow {
    pub group_id: i64,
    pub tables: Vec<Strategy>,
}

/// A segment's battle rules for the walking/battle steps.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BattleRules {
    pub tables: Vec<BattleTableRow>,
    pub boss_tables: Vec<BossTableRow>,
}

/// Display-only progress line sink.
pub type SayFn = Arc<dyn Fn(&str) + Send + Sync>;

/// Shared station execution context; `with_segment` adds the segment and never rebuilds the
/// session (the session handle is shared, matching TypeScript's mutable object).
#[derive(Clone)]
pub struct RunnerContext<'a> {
    pub io: &'a dyn GameIO,
    pub data: &'a GameData,
    pub graph: Option<&'a FlagGraph>,
    pub battles: Option<&'a BattleLog>,
    pub log: &'a dyn RunLogSink,
    pub policy: StationPolicy,
    pub session: Arc<Mutex<MoveSession>>,
    pub chapter: Option<i64>,
    pub say: Option<SayFn>,
    /// Live-only failure-state capture configuration (`None` in sim mode).
    pub failure_state: Option<FailureStateCapture>,
}

impl RunnerContext<'_> {
    /// Captures a read-only live game state snapshot when failure-state capture is enabled.
    /// Returns `None` in simulated runs and never fails or alters station outcomes.
    pub async fn capture_failure_state(
        &self,
        cancel: &tokio_util::sync::CancellationToken,
    ) -> Option<FailureGameState> {
        let config = self.failure_state.as_ref()?;
        Some(capture_failure_state(self.io, config, cancel).await)
    }
}

#[derive(Clone)]
pub struct StationContext<'a> {
    pub runner: RunnerContext<'a>,
    pub segment: SegmentPlan,
}

impl<'a> std::ops::Deref for StationContext<'a> {
    type Target = RunnerContext<'a>;

    fn deref(&self) -> &Self::Target {
        &self.runner
    }
}

impl<'a> std::ops::DerefMut for StationContext<'a> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.runner
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct StationRun {
    pub station: PlanStation,
    pub result: StationOutcome,
    pub attempts: i64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum PrepareActionKind {
    Menu,
    Job,
    Equipment,
    Buy,
    Rows,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PrepareAction {
    pub kind: PrepareActionKind,
    pub ok: bool,
    pub detail: String,
    pub evidence: Vec<StationEvidence>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum PrepareOutcomeKind {
    Done,
    Partial,
    Skipped,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PrepareOutcome {
    pub kind: PrepareOutcomeKind,
    pub actions: Vec<PrepareAction>,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum SegmentOutcome {
    Done {
        prep: PrepareOutcome,
        stations: Vec<StationRun>,
    },
    Failed {
        prep: PrepareOutcome,
        stations: Vec<StationRun>,
        failed: StationRun,
    },
    NeedsHandling {
        prep: PrepareOutcome,
        stations: Vec<StationRun>,
        needs: StationRun,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ApproachKind {
    Normal,
    Boss,
}

/// What an approaching action needs from the station layer.
pub struct ApproachOptions {
    pub kind: ApproachKind,
    pub battle: Option<BattleHooks>,
    pub boss_tables: Option<Vec<Strategy>>,
}

/// Evidence helper shared by the station modules.
pub fn evidence(kind: StationEvidenceKind, detail: impl Into<String>) -> StationEvidence {
    StationEvidence {
        kind,
        detail: detail.into(),
    }
}

pub fn failure(
    reason: StationFailureReason,
    detail: impl Into<String>,
    retryable: bool,
) -> StationFailed {
    StationFailed {
        reason,
        detail: detail.into(),
        retryable,
    }
}

pub fn skipped(reason: StationFailureReason, detail: impl Into<String>) -> StationSkipped {
    StationSkipped {
        reason,
        detail: detail.into(),
    }
}

pub fn done(evidence: Vec<StationEvidence>, detail: impl Into<String>) -> StationDone {
    StationDone {
        evidence,
        detail: detail.into(),
    }
}

pub fn already_done(
    evidence: Vec<StationEvidence>,
    detail: impl Into<String>,
) -> StationAlreadyDone {
    StationAlreadyDone {
        evidence,
        detail: detail.into(),
    }
}

pub fn needs_handling(
    need: StationHandlingNeed,
    detail: impl Into<String>,
    evidence: Vec<StationEvidence>,
    choice: Option<StoryChoice>,
) -> StationNeedsHandling {
    StationNeedsHandling {
        need,
        detail: detail.into(),
        evidence,
        choice,
    }
}

/// Build the segment's map tables from the plan; no model, no second rule syntax.
pub fn battle_rules_of(segment: &SegmentPlan) -> BattleRules {
    BattleRules {
        tables: segment
            .battle
            .iter()
            .map(|row| BattleTableRow {
                maps: row.maps.clone(),
                tables: row.tables.clone(),
            })
            .collect(),
        boss_tables: segment
            .bosses
            .iter()
            .map(|row| BossTableRow {
                group_id: row.target.group_id,
                tables: row.tables.clone(),
            })
            .collect(),
    }
}

/// The fallback block is the only source of retry/skip policy. The chapter layer may override
/// it, but the station layer never invents a second default in a different place.
pub fn policy_from_fallback(fallback: &ChapterFallback) -> StationPolicy {
    StationPolicy {
        retries: fallback.retries.max(0),
        skip_optional: fallback.skip_optional,
        retry_delay_ms: 500,
        heal_below_pct: fallback.heal_below_pct,
    }
}

/// Resolved object plus the cell the plan referenced; used by logging and approach code.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ResolvedLocation {
    pub map_id: i64,
    pub cell: Option<Cell>,
}
