//! Planning, walking and replanning until a cell is reached, blocked or one of the move's
//! budgets runs out (`docs/game-split.md` §2.2 `goCell`, §3.1 `navigate`/`afterWalk`, §4
//! `skills/move` and §5 task E). Static geometry comes from data/world; every live deviation
//! stays in one `MoveSession`. Battles use the caller's rule table and story pages through
//! `skills/story`; a visible choice stops the move without answering it.
//!
//! Corresponds to TypeScript `src/skills/move/navigate.ts`.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, PoisonError};

use ffpr_data::{Cell, GameData, NavError, cell_key};
use ffpr_io::{GameClientError, GameIO, GameIoError, Position, create_game_client};
use serde::ser::SerializeMap;
use serde::{Serialize, Serializer};
use thiserror::Error;
use tokio_util::sync::CancellationToken;

use super::gimmicks::{
    BoxFuture, JumpOnPath, JumpOutcome, NpcDoorOpenedEvent, OpenCounterOptions, OpenNpcDoorOptions,
    OpenNpcDoorResult, SayHook, SharedSession, StoryHook, TakeJumpOptions, TriedSet, WalkToHook,
    jump_on_path, open_counter_block, open_npc_door_block, take_jump,
};
use super::plan::plan_cell;
use super::read::read_position;
use super::session::record_blocked_step;
use super::types::{
    BlockedStep, BlockedTarget, MoveError, MoveMode, MoveOptions, MoveResult, MoveSession,
    MoveStep, MoveUnknownReason, PlanStart, PlannedMove, UnreachableMove,
};
use super::walk::{
    CarryKind, WalkOutcome, WalkPathOptions, WalkStart, WalkUnknownReason, walk_path,
};
use crate::battle::fight::{BattleHooks, FightError, RegularOptions, regular};
use crate::interact::InteractError;
use crate::story::{
    AdvanceStoryOptions, FieldHelpResult, StoryChoice, StoryError, StoryOutcome, advance_story,
    dismiss_field_help,
};

/// Task 112 defaults: eight plans is the old callers' `legs`, 200 turns bound a fight loop.
pub const NAVIGATE_MAX_PLANS: i64 = 8;
pub const NAVIGATE_MAX_TURNS: i64 = 200;
pub const NAVIGATE_TIME_MS: u64 = 120_000;
pub const NAVIGATE_WORLD_TIME_MS: u64 = 240_000;
pub const NAVIGATE_STALL_LIMIT: i64 = 6;
/// Task 84: one carry twice, or four carries in one go, stops instead of riding forever.
pub const CARRY_REPEAT_LIMIT: i64 = 2;
pub const CARRY_TOTAL_LIMIT: i64 = 4;
/// Task 129: a story may interrupt the same walk three times before handing back.
pub const STORY_INTERRUPT_LIMIT: i64 = 3;
/// 11-24 live (task 99): mid-walk cutscene moved the party onto event map 578 (`Map_40002`)
/// while walking on the world map. Settle and replan at most this many event-map pulls per move.
pub const STORY_MAP_REDIRECT_LIMIT: i64 = 3;
pub const MAP_STORY_LOADING_WAIT_MS: u64 = 30_000;
pub const MAP_STORY_LOADING_POLL_MS: u64 = 500;
pub const MAP_STORY_MAX_STEPS: i64 = 8;
/// Task 83: a refused event step is timing, tried from each side this many times.
pub const EVENT_TRY_COUNT: i64 = 3;
pub const EVENT_TRY_WAIT_MS: u64 = 1_000;
/// Task 170 (11-12): an NPC blocking a corridor walks away; wait this long, this many times.
pub const NPC_WAIT_MS: u64 = 2_500;
pub const NPC_WAIT_LIMIT: i64 = 3;

/// Errors propagated by navigation and its gimmick helpers.
#[derive(Debug, Error)]
pub enum NavigateError {
    #[error(transparent)]
    Move(#[from] MoveError),
    #[error(transparent)]
    Story(#[from] StoryError),
    #[error(transparent)]
    Interact(#[from] InteractError),
    #[error(transparent)]
    Fight(#[from] FightError),
    #[error("{0}")]
    Failed(String),
}

impl From<GameClientError> for NavigateError {
    fn from(error: GameClientError) -> Self {
        Self::Move(MoveError::from(error))
    }
}

impl From<GameIoError> for NavigateError {
    fn from(error: GameIoError) -> Self {
        Self::Move(MoveError::from(error))
    }
}

impl From<NavError> for NavigateError {
    fn from(error: NavError) -> Self {
        Self::Move(MoveError::from(error))
    }
}

/// Overrides for the move's budgets.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MoveBudget {
    /// Plans that actually walk; a battle, carry or story interruption does not spend one.
    pub max_plans: Option<i64>,
    /// Hard loop cap, including free replans after battles and carries.
    pub max_turns: Option<i64>,
    pub time_limit_ms: Option<u64>,
    pub world_time_limit_ms: Option<u64>,
    pub stall_limit: Option<i64>,
    pub carry_repeat_limit: Option<i64>,
    pub carry_total_limit: Option<i64>,
    pub story_interrupt_limit: Option<i64>,
    /// Max mid-walk event-map story redirects settled in this move; 0 disables settling more.
    pub story_map_limit: Option<i64>,
    pub event_try_count: Option<i64>,
    pub event_try_wait_ms: Option<u64>,
    pub npc_wait_count: Option<i64>,
    pub npc_wait_ms: Option<u64>,
}

/// Result of the caller's fight seam.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BattleStepResult {
    pub ok: bool,
    pub detail: String,
}

/// Walk execution tuning passed through to [`walk_path`].
#[derive(Debug, Clone, Default, PartialEq)]
pub struct WalkTuning {
    pub timeout_ms: Option<u64>,
    pub blocked_ms: Option<u64>,
    pub turn_lead: Option<f64>,
    pub event_poll_ms: Option<u64>,
    pub event_wait_ms: Option<u64>,
    pub ride_ms: Option<u64>,
    pub ride_poll_ms: Option<u64>,
    /// Cells on this route the planner marked as conveyor/current hazards.
    pub dangers: Vec<Cell>,
}

/// Future returned by the fight seam.
pub type FightFuture<'a> = BoxFuture<'a, Result<BattleStepResult, NavigateError>>;

/// Test/host seam for the battle step; defaults to `skills/battle/fight.regular`.
#[derive(Clone)]
pub struct FightHook<'a> {
    inner: Arc<Mutex<Box<dyn FnMut() -> FightFuture<'a> + Send + 'a>>>,
}

impl<'a> FightHook<'a> {
    pub fn new<F>(hook: F) -> Self
    where
        F: FnMut() -> FightFuture<'a> + Send + 'a,
    {
        Self {
            inner: Arc::new(Mutex::new(Box::new(hook))),
        }
    }

    pub async fn call(&self) -> Result<BattleStepResult, NavigateError> {
        let future = {
            let mut guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            (**guard)()
        };
        future.await
    }
}

type WalkFailedFn<'a> = Box<dyn FnMut(&WalkFailedEvent) + Send + 'a>;

/// Diagnostic hook called once when a walk fails.
#[derive(Clone)]
pub struct WalkFailedHook<'a> {
    inner: Arc<Mutex<WalkFailedFn<'a>>>,
}

impl<'a> WalkFailedHook<'a> {
    pub fn new<F>(hook: F) -> Self
    where
        F: FnMut(&WalkFailedEvent) + Send + 'a,
    {
        Self {
            inner: Arc::new(Mutex::new(Box::new(hook))),
        }
    }

    pub fn call(&self, event: &WalkFailedEvent) {
        let mut guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        (**guard)(event);
    }
}

/// Options for [`navigate`].
pub struct NavigateOptions<'a> {
    pub data: &'a GameData,
    pub mode: Option<MoveMode>,
    pub start: Option<PlanStart>,
    pub world_radius: Option<i64>,
    pub max_world_windows: Option<i64>,
    pub session: Option<&'a mut MoveSession>,
    pub expected_map_id: Option<i64>,
    pub budget: Option<MoveBudget>,
    pub walk: WalkTuning,
    pub label: Option<String>,
    /// Save slot only a wipe would load; kept explicit for the battle hook.
    pub save_slot: Option<i64>,
    pub flee: Option<bool>,
    /// The caller's battle rules; this module never chooses a table.
    pub battle: Option<BattleHooks>,
    /// Test/host seam for the battle step; defaults to `skills/battle/fight.regular`.
    pub fight: Option<FightHook<'a>>,
    /// Test/host seam for story paging; defaults to `skills/story.advance_story`.
    pub story: Option<StoryHook<'a>>,
    /// The cells of the step event being reached. A battle that starts on one of them belongs to
    /// that event's script (11-23, 189 sc_e_0003), so it is handed to the story layer instead of
    /// being fought as a random encounter that moved the cutscene puppet away from the goal.
    pub step_event_cells: Option<&'a [Cell]>,
    pub say: Option<SayHook<'a>>,
    /// Diagnostic hook called once when a walk fails.
    pub on_walk_failed: Option<WalkFailedHook<'a>>,
}

impl<'a> NavigateOptions<'a> {
    pub fn new(data: &'a GameData) -> Self {
        Self {
            data,
            mode: None,
            start: None,
            world_radius: None,
            max_world_windows: None,
            session: None,
            expected_map_id: None,
            budget: None,
            walk: WalkTuning::default(),
            label: None,
            save_slot: None,
            flee: None,
            battle: None,
            fight: None,
            story: None,
            step_event_cells: None,
            say: None,
            on_walk_failed: None,
        }
    }
}

/// One recorded `walkpath` attempt.
#[derive(Debug, Clone, PartialEq)]
pub struct WalkAttemptLog {
    pub target: Option<Cell>,
    pub reply_cell: Option<Cell>,
    pub reply_map: Option<i64>,
    pub kind: String,
    pub next: Option<Cell>,
    pub reason: Option<String>,
}

impl Serialize for WalkAttemptLog {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        map.serialize_entry("target", &self.target)?;
        map.serialize_entry("replyCell", &self.reply_cell)?;
        map.serialize_entry("replyMap", &self.reply_map)?;
        map.serialize_entry("kind", &self.kind)?;
        if self.kind == "blocked" {
            map.serialize_entry("next", &self.next)?;
        }
        if self.kind == "stopped" {
            map.serialize_entry("reason", &self.reason)?;
        }
        map.end()
    }
}

/// One walk failure trace with the last route and every walkpath reply.
#[derive(Debug, Clone, PartialEq)]
pub struct WalkFailedEvent {
    pub map_id: Option<i64>,
    pub goal: Cell,
    pub reason: String,
    pub last_route: Vec<Cell>,
    pub attempts: Vec<WalkAttemptLog>,
    pub detail: String,
}

impl WalkFailedEvent {
    pub const fn kind(&self) -> &'static str {
        "walk-failed"
    }
}

impl Serialize for WalkFailedEvent {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(7))?;
        map.serialize_entry("kind", "walk-failed")?;
        map.serialize_entry("mapId", &self.map_id)?;
        map.serialize_entry("goal", &self.goal)?;
        map.serialize_entry("reason", &self.reason)?;
        map.serialize_entry("lastRoute", &self.last_route)?;
        map.serialize_entry("attempts", &self.attempts)?;
        map.serialize_entry("detail", &self.detail)?;
        map.end()
    }
}

/// Event emitted while navigating.
#[derive(Debug, Clone, PartialEq)]
pub enum NavigateEvent {
    Battle {
        cell: Option<Cell>,
        detail: String,
    },
    Story {
        cell: Option<Cell>,
        stop: String,
    },
    Carried {
        from: Cell,
        to: Cell,
        how: CarryKind,
    },
    Jumped {
        from: Cell,
        to: Cell,
    },
    NpcWait {
        cell: Cell,
        next: Cell,
        name: String,
        attempt: i64,
        limit: i64,
        detail: String,
    },
    MapChanged {
        from_map_id: i64,
        to_map: Option<i64>,
    },
    Replan {
        reason: String,
    },
    NpcDoorOpened(NpcDoorOpenedEvent),
    WalkFailed(WalkFailedEvent),
}

impl NavigateEvent {
    pub const fn kind(&self) -> &'static str {
        match self {
            Self::Battle { .. } => "battle",
            Self::Story { .. } => "story",
            Self::Carried { .. } => "carried",
            Self::Jumped { .. } => "jumped",
            Self::NpcWait { .. } => "npc-wait",
            Self::MapChanged { .. } => "map-changed",
            Self::Replan { .. } => "replan",
            Self::NpcDoorOpened(_) => "npc-door-opened",
            Self::WalkFailed(_) => "walk-failed",
        }
    }
}

impl Serialize for NavigateEvent {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Battle { cell, detail } => {
                let mut map = serializer.serialize_map(Some(3))?;
                map.serialize_entry("kind", "battle")?;
                map.serialize_entry("cell", cell)?;
                map.serialize_entry("detail", detail)?;
                map.end()
            }
            Self::Story { cell, stop } => {
                let mut map = serializer.serialize_map(Some(3))?;
                map.serialize_entry("kind", "story")?;
                map.serialize_entry("cell", cell)?;
                map.serialize_entry("stop", stop)?;
                map.end()
            }
            Self::Carried { from, to, how } => {
                let mut map = serializer.serialize_map(Some(4))?;
                map.serialize_entry("kind", "carried")?;
                map.serialize_entry("from", from)?;
                map.serialize_entry("to", to)?;
                map.serialize_entry("how", how)?;
                map.end()
            }
            Self::Jumped { from, to } => {
                let mut map = serializer.serialize_map(Some(3))?;
                map.serialize_entry("kind", "jumped")?;
                map.serialize_entry("from", from)?;
                map.serialize_entry("to", to)?;
                map.end()
            }
            Self::NpcWait {
                cell,
                next,
                name,
                attempt,
                limit,
                detail,
            } => {
                let mut map = serializer.serialize_map(Some(7))?;
                map.serialize_entry("kind", "npc-wait")?;
                map.serialize_entry("cell", cell)?;
                map.serialize_entry("next", next)?;
                map.serialize_entry("name", name)?;
                map.serialize_entry("attempt", attempt)?;
                map.serialize_entry("limit", limit)?;
                map.serialize_entry("detail", detail)?;
                map.end()
            }
            Self::MapChanged {
                from_map_id,
                to_map,
            } => {
                let mut map = serializer.serialize_map(Some(3))?;
                map.serialize_entry("kind", "map-changed")?;
                map.serialize_entry("fromMapId", from_map_id)?;
                map.serialize_entry("toMapId", to_map)?;
                map.end()
            }
            Self::Replan { reason } => {
                let mut map = serializer.serialize_map(Some(2))?;
                map.serialize_entry("kind", "replan")?;
                map.serialize_entry("reason", reason)?;
                map.end()
            }
            Self::NpcDoorOpened(event) => event.serialize(serializer),
            Self::WalkFailed(event) => event.serialize(serializer),
        }
    }
}

/// Counter/door cell outcome reason in a blocked result.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum BlockedReason {
    Blocked,
    NoPath,
    BattleFailed,
    WalkFailed,
}

impl BlockedReason {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Blocked => "blocked",
            Self::NoPath => "no-path",
            Self::BattleFailed => "battle-failed",
            Self::WalkFailed => "walk-failed",
        }
    }
}

/// How a carry stopped the move.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum CarriedStop {
    Repeat,
    Total,
}

/// Which budget ended the move.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum BudgetKind {
    Time,
    Stalls,
    Plans,
    Turns,
}

/// Counters reported with every navigation result.
#[derive(Debug, Clone, PartialEq)]
pub struct NavigateTally {
    pub plans: i64,
    pub turns: i64,
    pub elapsed_ms: f64,
    pub carries: i64,
    pub story_stops: i64,
    pub fight_paused_ms: f64,
    pub story_paused_ms: f64,
    pub story_map_stops: i64,
}

struct JsF64(f64);

impl Serialize for JsF64 {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serialize_js_f64(&self.0, serializer)
    }
}

pub(crate) fn serialize_js_f64<S: Serializer>(
    value: &f64,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    const MAX_SAFE_INT_F64: f64 = 9_007_199_254_740_991.0;
    if *value == 0.0 {
        return serializer.serialize_i64(0);
    }
    if value.is_finite()
        && value.fract() == 0.0
        && (-MAX_SAFE_INT_F64..=MAX_SAFE_INT_F64).contains(value)
    {
        return serializer.serialize_i64(*value as i64);
    }
    serializer.serialize_f64(*value)
}

impl Serialize for NavigateTally {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(8))?;
        map.serialize_entry("plans", &self.plans)?;
        map.serialize_entry("turns", &self.turns)?;
        map.serialize_entry("elapsedMs", &JsF64(self.elapsed_ms))?;
        map.serialize_entry("carries", &self.carries)?;
        map.serialize_entry("storyStops", &self.story_stops)?;
        map.serialize_entry("fightPausedMs", &JsF64(self.fight_paused_ms))?;
        map.serialize_entry("storyPausedMs", &JsF64(self.story_paused_ms))?;
        map.serialize_entry("storyMapStops", &self.story_map_stops)?;
        map.end()
    }
}

macro_rules! base_entries {
    ($map:expr, $goal:expr, $map_id:expr, $cell:expr, $detail:expr, $tally:expr, $events:expr) => {{
        $map.serialize_entry("goal", &$goal)?;
        $map.serialize_entry("mapId", &$map_id)?;
        $map.serialize_entry("cell", &$cell)?;
        $map.serialize_entry("detail", &$detail)?;
        $map.serialize_entry("tally", &$tally)?;
        $map.serialize_entry("events", &$events)?;
    }};
}

/// Reached the goal.
#[derive(Debug, Clone, PartialEq)]
pub struct NavigateArrived {
    pub goal: Cell,
    pub map_id: i64,
    pub cell: Cell,
    pub detail: String,
    pub tally: NavigateTally,
    pub events: Vec<NavigateEvent>,
    /// The goal cell whose step trigger started the arrival story, when it moved the party.
    pub trigger_cell: Option<Cell>,
    /// The goal cell was an entrance and the real map change is the arrival (G:7013).
    pub entered_map: bool,
}

impl Serialize for NavigateArrived {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        base_entries!(
            map,
            self.goal,
            Some(self.map_id),
            Some(self.cell),
            self.detail,
            self.tally,
            self.events
        );
        map.serialize_entry("kind", "arrived")?;
        map.serialize_entry("enteredMap", &self.entered_map)?;
        if let Some(trigger_cell) = &self.trigger_cell {
            map.serialize_entry("triggerCell", trigger_cell)?;
        }
        map.end()
    }
}

/// Blocked before reaching the goal.
#[derive(Debug, Clone, PartialEq)]
pub struct NavigateBlocked {
    pub goal: Cell,
    pub map_id: Option<i64>,
    pub cell: Option<Cell>,
    pub detail: String,
    pub tally: NavigateTally,
    pub events: Vec<NavigateEvent>,
    pub next: Option<Cell>,
    pub reason: BlockedReason,
}

impl Serialize for NavigateBlocked {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        base_entries!(
            map,
            self.goal,
            self.map_id,
            self.cell,
            self.detail,
            self.tally,
            self.events
        );
        map.serialize_entry("kind", "blocked")?;
        map.serialize_entry("next", &self.next)?;
        map.serialize_entry("reason", &self.reason)?;
        map.end()
    }
}

/// A story/dialog/what's-this interrupted the move.
#[derive(Debug, Clone, PartialEq)]
pub struct NavigateInterrupted {
    pub goal: Cell,
    pub map_id: Option<i64>,
    pub cell: Option<Cell>,
    pub detail: String,
    pub tally: NavigateTally,
    pub events: Vec<NavigateEvent>,
    pub stop: String,
    pub choice: Option<StoryChoice>,
}

impl Serialize for NavigateInterrupted {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        base_entries!(
            map,
            self.goal,
            self.map_id,
            self.cell,
            self.detail,
            self.tally,
            self.events
        );
        map.serialize_entry("kind", "interrupted")?;
        map.serialize_entry("stop", &self.stop)?;
        if let Some(choice) = &self.choice {
            map.serialize_entry("choice", choice)?;
        }
        map.end()
    }
}

/// A conveyor or fall carried the party and repeated too often or too many times.
#[derive(Debug, Clone, PartialEq)]
pub struct NavigateCarried {
    pub goal: Cell,
    pub map_id: Option<i64>,
    pub cell: Option<Cell>,
    pub detail: String,
    pub tally: NavigateTally,
    pub events: Vec<NavigateEvent>,
    pub from: Cell,
    pub to: Cell,
    pub how: CarryKind,
    pub stop: CarriedStop,
}

impl Serialize for NavigateCarried {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        base_entries!(
            map,
            self.goal,
            self.map_id,
            self.cell,
            self.detail,
            self.tally,
            self.events
        );
        map.serialize_entry("kind", "carried")?;
        map.serialize_entry("from", &self.from)?;
        map.serialize_entry("to", &self.to)?;
        map.serialize_entry("how", &self.how)?;
        map.serialize_entry("stop", &self.stop)?;
        map.end()
    }
}

/// A real map change ended this move.
#[derive(Debug, Clone, PartialEq)]
pub struct NavigateMapChanged {
    pub goal: Cell,
    pub map_id: Option<i64>,
    pub cell: Option<Cell>,
    pub detail: String,
    pub tally: NavigateTally,
    pub events: Vec<NavigateEvent>,
    pub from_map_id: i64,
    pub from_cell: Option<Cell>,
    pub by_entrance: bool,
    pub by_story: Option<bool>,
}

impl Serialize for NavigateMapChanged {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        base_entries!(
            map,
            self.goal,
            self.map_id,
            self.cell,
            self.detail,
            self.tally,
            self.events
        );
        map.serialize_entry("kind", "map-changed")?;
        map.serialize_entry("fromMapId", &self.from_map_id)?;
        map.serialize_entry("fromCell", &self.from_cell)?;
        map.serialize_entry("byEntrance", &self.by_entrance)?;
        if let Some(by_story) = self.by_story {
            map.serialize_entry("byStory", &by_story)?;
        }
        map.end()
    }
}

/// A budget stopped the move.
#[derive(Debug, Clone, PartialEq)]
pub struct NavigateBudgetExhausted {
    pub goal: Cell,
    pub map_id: Option<i64>,
    pub cell: Option<Cell>,
    pub detail: String,
    pub tally: NavigateTally,
    pub events: Vec<NavigateEvent>,
    pub budget: BudgetKind,
}

impl Serialize for NavigateBudgetExhausted {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        base_entries!(
            map,
            self.goal,
            self.map_id,
            self.cell,
            self.detail,
            self.tally,
            self.events
        );
        map.serialize_entry("kind", "budget-exhausted")?;
        map.serialize_entry("budget", &self.budget)?;
        map.end()
    }
}

/// The map could not be read or planned.
#[derive(Debug, Clone, PartialEq)]
pub struct NavigateUnknown {
    pub goal: Cell,
    pub map_id: Option<i64>,
    pub cell: Option<Cell>,
    pub detail: String,
    pub tally: NavigateTally,
    pub events: Vec<NavigateEvent>,
    pub reason: WalkUnknownReason,
    early: bool,
}

impl Serialize for NavigateUnknown {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        if self.early {
            map.serialize_entry("kind", "unknown")?;
            map.serialize_entry("goal", &self.goal)?;
            map.serialize_entry("mapId", &self.map_id)?;
            map.serialize_entry("cell", &self.cell)?;
            map.serialize_entry("reason", &self.reason)?;
            map.serialize_entry("detail", &self.detail)?;
            map.serialize_entry("tally", &self.tally)?;
            map.serialize_entry("events", &self.events)?;
        } else {
            base_entries!(
                map,
                self.goal,
                self.map_id,
                self.cell,
                self.detail,
                self.tally,
                self.events
            );
            map.serialize_entry("kind", "unknown")?;
            map.serialize_entry("reason", &self.reason)?;
        }
        map.end()
    }
}

/// Result of [`navigate`].
#[derive(Debug, Clone, PartialEq)]
pub enum NavigateResult {
    Arrived(NavigateArrived),
    Blocked(NavigateBlocked),
    Interrupted(NavigateInterrupted),
    Carried(NavigateCarried),
    MapChanged(NavigateMapChanged),
    BudgetExhausted(NavigateBudgetExhausted),
    Unknown(NavigateUnknown),
}

impl NavigateResult {
    pub const fn kind(&self) -> &'static str {
        match self {
            Self::Arrived(_) => "arrived",
            Self::Blocked(_) => "blocked",
            Self::Interrupted(_) => "interrupted",
            Self::Carried(_) => "carried",
            Self::MapChanged(_) => "map-changed",
            Self::BudgetExhausted(_) => "budget-exhausted",
            Self::Unknown(_) => "unknown",
        }
    }

    pub fn detail(&self) -> &str {
        match self {
            Self::Arrived(v) => &v.detail,
            Self::Blocked(v) => &v.detail,
            Self::Interrupted(v) => &v.detail,
            Self::Carried(v) => &v.detail,
            Self::MapChanged(v) => &v.detail,
            Self::BudgetExhausted(v) => &v.detail,
            Self::Unknown(v) => &v.detail,
        }
    }

    pub fn tally(&self) -> &NavigateTally {
        match self {
            Self::Arrived(v) => &v.tally,
            Self::Blocked(v) => &v.tally,
            Self::Interrupted(v) => &v.tally,
            Self::Carried(v) => &v.tally,
            Self::MapChanged(v) => &v.tally,
            Self::BudgetExhausted(v) => &v.tally,
            Self::Unknown(v) => &v.tally,
        }
    }

    pub fn events(&self) -> &[NavigateEvent] {
        match self {
            Self::Arrived(v) => &v.events,
            Self::Blocked(v) => &v.events,
            Self::Interrupted(v) => &v.events,
            Self::Carried(v) => &v.events,
            Self::MapChanged(v) => &v.events,
            Self::BudgetExhausted(v) => &v.events,
            Self::Unknown(v) => &v.events,
        }
    }

    pub fn map_id(&self) -> Option<i64> {
        match self {
            Self::Arrived(v) => Some(v.map_id),
            Self::Blocked(v) => v.map_id,
            Self::Interrupted(v) => v.map_id,
            Self::Carried(v) => v.map_id,
            Self::MapChanged(v) => v.map_id,
            Self::BudgetExhausted(v) => v.map_id,
            Self::Unknown(v) => v.map_id,
        }
    }

    pub fn cell(&self) -> Option<Cell> {
        match self {
            Self::Arrived(v) => Some(v.cell),
            Self::Blocked(v) => v.cell,
            Self::Interrupted(v) => v.cell,
            Self::Carried(v) => v.cell,
            Self::MapChanged(v) => v.cell,
            Self::BudgetExhausted(v) => v.cell,
            Self::Unknown(v) => v.cell,
        }
    }
}

impl Serialize for NavigateResult {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Arrived(value) => value.serialize(serializer),
            Self::Blocked(value) => value.serialize(serializer),
            Self::Interrupted(value) => value.serialize(serializer),
            Self::Carried(value) => value.serialize(serializer),
            Self::MapChanged(value) => value.serialize(serializer),
            Self::BudgetExhausted(value) => value.serialize(serializer),
            Self::Unknown(value) => value.serialize(serializer),
        }
    }
}

#[derive(Debug, Clone, Copy)]
struct Limits {
    max_plans: i64,
    max_turns: i64,
    time_limit_ms: u64,
    world_time_limit_ms: u64,
    stall_limit: i64,
    carry_repeat_limit: i64,
    carry_total_limit: i64,
    story_interrupt_limit: i64,
    story_map_limit: i64,
    event_try_count: i64,
    event_try_wait_ms: u64,
    npc_wait_count: i64,
    npc_wait_ms: u64,
}

fn positive(value: Option<i64>, fallback: i64) -> i64 {
    value.map_or(fallback, |value| value.max(1))
}

fn non_negative(value: Option<i64>, fallback: i64) -> i64 {
    value.map_or(fallback, |value| value.max(0))
}

fn positive_u64(value: Option<u64>, fallback: u64) -> u64 {
    value.map_or(fallback, |value| value.max(1))
}

fn non_negative_u64(value: Option<u64>, fallback: u64) -> u64 {
    value.unwrap_or(fallback)
}

fn limits_of(budget: Option<&MoveBudget>) -> Limits {
    let budget = budget.copied().unwrap_or_default();
    Limits {
        max_plans: positive(budget.max_plans, NAVIGATE_MAX_PLANS),
        max_turns: positive(budget.max_turns, NAVIGATE_MAX_TURNS),
        time_limit_ms: positive_u64(budget.time_limit_ms, NAVIGATE_TIME_MS),
        world_time_limit_ms: positive_u64(budget.world_time_limit_ms, NAVIGATE_WORLD_TIME_MS),
        stall_limit: positive(budget.stall_limit, NAVIGATE_STALL_LIMIT),
        carry_repeat_limit: positive(budget.carry_repeat_limit, CARRY_REPEAT_LIMIT),
        carry_total_limit: positive(budget.carry_total_limit, CARRY_TOTAL_LIMIT),
        story_interrupt_limit: positive(budget.story_interrupt_limit, STORY_INTERRUPT_LIMIT),
        story_map_limit: non_negative(budget.story_map_limit, STORY_MAP_REDIRECT_LIMIT),
        event_try_count: positive(budget.event_try_count, EVENT_TRY_COUNT),
        event_try_wait_ms: non_negative_u64(budget.event_try_wait_ms, EVENT_TRY_WAIT_MS),
        npc_wait_count: positive(budget.npc_wait_count, NPC_WAIT_LIMIT),
        npc_wait_ms: non_negative_u64(budget.npc_wait_ms, NPC_WAIT_MS),
    }
}

fn same_cell(left: Option<Cell>, right: Option<Cell>) -> bool {
    matches!((left, right), (Some(l), Some(r)) if l == r)
}

fn cell_text(cell: Option<Cell>) -> String {
    match cell {
        None => "读不到格子".to_owned(),
        Some([x, y]) => format!("({x}, {y})"),
    }
}

fn manhattan(left: Cell, right: Cell) -> i64 {
    (left[0] - right[0]).abs() + (left[1] - right[1]).abs()
}

fn format_js_number(value: f64) -> String {
    ffpr_data::shared::format_js_number(value)
}

fn js_round(value: f64) -> f64 {
    ffpr_data::shared::js_round(value)
}

fn human_ms(ms: f64) -> String {
    if ms < 1_000.0 {
        format!("{} 毫秒", format_js_number(ms))
    } else {
        format!("{} 秒", format_js_number(js_round(ms / 100.0) / 10.0))
    }
}

fn map_label(map: Option<i64>) -> String {
    map.map_or_else(|| "未知".to_owned(), |map| map.to_string())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum StepTarget {
    Floor,
    Event,
    Entrance,
}

fn target_of(plan: &PlannedMove, next: Option<Cell>) -> StepTarget {
    let Some(next) = next else {
        return StepTarget::Floor;
    };
    let key = cell_key(next[0], next[1]);
    if plan.entrances.contains(&key) {
        return StepTarget::Entrance;
    }
    if plan.events.contains(&key) {
        return StepTarget::Event;
    }
    StepTarget::Floor
}

/// 11-12 (task 170): read the live entity on a blocked cell. As in the old executor, try the
/// NPC-only query first and fall back to `All` for a bridge that does not know the narrower kind.
/// A reply that cannot be read is not evidence of an NPC.
async fn entity_at(
    io: &dyn GameIO,
    cancel: &CancellationToken,
    cell: Cell,
) -> Result<Option<(String, String)>, NavigateError> {
    let client = create_game_client(io, cancel);
    for kind in ["Npc", "All"] {
        let Ok(reply) = client.entities(kind, Some(200)).await else {
            continue;
        };
        for entity in &reply.entities {
            if entity.active == Some(false) {
                continue;
            }
            if entity.cell != Some(cell) {
                continue;
            }
            let name = entity.name.clone().unwrap_or_default();
            if name.is_empty() {
                continue;
            }
            let entity_kind = entity
                .kind
                .clone()
                .or_else(|| entity.class.clone())
                .unwrap_or_default();
            return Ok(Some((name, entity_kind)));
        }
    }
    Ok(None)
}

/// Characters move away; walls, chests and counters do not.
fn is_character_kind(kind: &str) -> bool {
    let lower = kind.to_lowercase();
    lower.contains("npc") || lower.contains("person") || lower.contains("people")
}

struct ArrivalSettle {
    entered: bool,
    position: Option<Position>,
}

/// 10-27: standing on the goal does not mean staying on the map; an entrance swaps it a
/// moment later. Watch briefly and report the real change as an arrival at the entrance.
async fn entered_after_arriving(
    io: &dyn GameIO,
    cancel: &CancellationToken,
    start_map: i64,
) -> Result<ArrivalSettle, NavigateError> {
    let client = create_game_client(io, cancel);
    let deadline = io.now() + 1_500.0;
    let mut position: Option<Position> = None;
    while io.now() < deadline {
        io.sleep(250, cancel).await?;
        let current = client.pos().await?;
        if current.map.is_some_and(|map| map != start_map) {
            client.wait(Some(30_000), Some(40_000)).await?;
            let settled = client.pos().await?;
            return Ok(ArrivalSettle {
                entered: true,
                position: Some(settled),
            });
        }
        position = Some(current);
    }
    Ok(ArrivalSettle {
        entered: false,
        position,
    })
}

/// Whether `position` reports a playable field map with no dialog, battle or transition running.
pub fn is_free_position(position: Option<&Position>) -> bool {
    position.is_some_and(|position| {
        position.map.is_some_and(|map| map > 0)
            && position.state.as_deref() == Some("Player")
            && !position.dialog
            && !position.battle
    })
}

/// Whether `position` is still inside a map transition / load (excluding Title, dialog and battle).
pub fn is_loading_position(position: Option<&Position>) -> bool {
    let Some(position) = position else {
        return true;
    };
    if position.dialog || position.battle {
        return false;
    }
    if matches!(position.state.as_deref(), Some("Title" | "GotoTitle")) {
        return false;
    }
    if !position.map.is_some_and(|map| map > 0) {
        return true;
    }
    matches!(
        position.state.as_deref(),
        None | Some("ChangeMap" | "FieldReady")
    )
}

/// Result of [`wait_loading_position`].
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WaitLoadingPositionResult {
    pub ok: bool,
    pub position: Option<Position>,
    #[serde(serialize_with = "serialize_js_f64")]
    pub elapsed_ms: f64,
}

/// Poll `pos` until a map transition / load ends or `wait_ms` runs out.
pub async fn wait_loading_position(
    io: &dyn GameIO,
    cancel: &CancellationToken,
    initial: Option<Position>,
    wait_ms: Option<u64>,
    poll_ms: Option<u64>,
) -> Result<WaitLoadingPositionResult, NavigateError> {
    let client = create_game_client(io, cancel);
    let began = io.now();
    let deadline = began + wait_ms.unwrap_or(MAP_STORY_LOADING_WAIT_MS) as f64;
    let step_ms = poll_ms.unwrap_or(MAP_STORY_LOADING_POLL_MS).max(1);
    let mut position = initial;
    while is_loading_position(position.as_ref()) {
        if io.now() >= deadline {
            return Ok(WaitLoadingPositionResult {
                ok: false,
                position,
                elapsed_ms: (io.now() - began).max(0.0),
            });
        }
        let remaining = (deadline - io.now()).max(1.0);
        let sleep_ms = (step_ms as f64).min(remaining).max(1.0) as u64;
        io.sleep(sleep_ms, cancel).await?;
        position = Some(client.pos().await?);
    }
    Ok(WaitLoadingPositionResult {
        ok: true,
        position,
        elapsed_ms: (io.now() - began).max(0.0),
    })
}

type SettleListener = Box<dyn FnMut(Option<Cell>, &str) + Send>;

/// Options for [`settle_map_story`].
pub struct SettleMapStoryOptions<'a> {
    pub fight: FightHook<'a>,
    pub story: StoryHook<'a>,
    pub loading_wait_ms: Option<u64>,
    pub loading_poll_ms: Option<u64>,
    pub max_steps: Option<i64>,
    pub on_battle: Option<SettleListener>,
    pub on_story: Option<SettleListener>,
}

/// Outcome of [`settle_map_story`].
#[derive(Debug, Clone, PartialEq)]
pub enum SettleMapStoryOutcome {
    Free {
        position: Position,
        story_paused_ms: f64,
        fight_paused_ms: f64,
    },
    BattleFailed {
        position: Option<Position>,
        detail: String,
        story_paused_ms: f64,
        fight_paused_ms: f64,
    },
    Interrupted {
        position: Option<Position>,
        stop: String,
        detail: String,
        choice: Option<StoryChoice>,
        story_paused_ms: f64,
        fight_paused_ms: f64,
    },
}

impl Serialize for SettleMapStoryOutcome {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Free {
                position,
                story_paused_ms,
                fight_paused_ms,
            } => {
                let mut map = serializer.serialize_map(Some(4))?;
                map.serialize_entry("kind", "free")?;
                map.serialize_entry("position", position)?;
                map.serialize_entry("storyPausedMs", &JsF64(*story_paused_ms))?;
                map.serialize_entry("fightPausedMs", &JsF64(*fight_paused_ms))?;
                map.end()
            }
            Self::BattleFailed {
                position,
                detail,
                story_paused_ms,
                fight_paused_ms,
            } => {
                let mut map = serializer.serialize_map(Some(5))?;
                map.serialize_entry("kind", "battle-failed")?;
                map.serialize_entry("position", position)?;
                map.serialize_entry("detail", detail)?;
                map.serialize_entry("storyPausedMs", &JsF64(*story_paused_ms))?;
                map.serialize_entry("fightPausedMs", &JsF64(*fight_paused_ms))?;
                map.end()
            }
            Self::Interrupted {
                position,
                stop,
                detail,
                choice,
                story_paused_ms,
                fight_paused_ms,
            } => {
                let mut map = serializer.serialize_map(None)?;
                map.serialize_entry("kind", "interrupted")?;
                map.serialize_entry("position", position)?;
                map.serialize_entry("stop", stop)?;
                if let Some(choice) = choice {
                    map.serialize_entry("choice", choice)?;
                }
                map.serialize_entry("detail", detail)?;
                map.serialize_entry("storyPausedMs", &JsF64(*story_paused_ms))?;
                map.serialize_entry("fightPausedMs", &JsF64(*fight_paused_ms))?;
                map.end()
            }
        }
    }
}

fn story_detail(outcome: &StoryOutcome) -> Option<&str> {
    match outcome {
        StoryOutcome::Stuck { detail, .. }
        | StoryOutcome::Timeout { detail, .. }
        | StoryOutcome::FieldHelp { detail, .. } => Some(detail),
        _ => None,
    }
}

/// 11-24 live (task 99): settle loading, story dialogs and scripted battles after a mid-walk
/// cutscene moves the party to an event map (e.g. map 578). Choices are handed back without
/// answering; all loading/story/battle durations are returned separately so callers exclude them
/// from walking budgets.
pub async fn settle_map_story(
    io: &dyn GameIO,
    cancel: &CancellationToken,
    initial: Option<Position>,
    mut options: SettleMapStoryOptions<'_>,
) -> Result<SettleMapStoryOutcome, NavigateError> {
    let client = create_game_client(io, cancel);
    let loading_wait_ms = options.loading_wait_ms.unwrap_or(MAP_STORY_LOADING_WAIT_MS);
    let loading_poll_ms = options.loading_poll_ms.unwrap_or(MAP_STORY_LOADING_POLL_MS);
    let max_steps = options.max_steps.unwrap_or(MAP_STORY_MAX_STEPS).max(1);
    let mut story_paused_ms = 0.0;
    let mut fight_paused_ms = 0.0;

    let mut current: Option<Position> = match initial {
        Some(position) => Some(position),
        None => Some(client.pos().await?),
    };
    for _ in 0..max_steps {
        if is_loading_position(current.as_ref()) {
            let loaded = wait_loading_position(
                io,
                cancel,
                current.clone(),
                Some(loading_wait_ms),
                Some(loading_poll_ms),
            )
            .await?;
            story_paused_ms += loaded.elapsed_ms;
            current = loaded.position;
            if !loaded.ok || current.is_none() {
                let detail = format!(
                    "换到地图 {} 后画面载入超过 {} 秒还没结束",
                    map_label(current.as_ref().and_then(|position| position.map)),
                    format_js_number(js_round(loading_wait_ms as f64 / 1000.0))
                );
                return Ok(SettleMapStoryOutcome::Interrupted {
                    position: current,
                    stop: "loading".to_owned(),
                    detail,
                    choice: None,
                    story_paused_ms,
                    fight_paused_ms,
                });
            }
        }
        if let Some(position) = current.clone()
            && is_free_position(Some(&position))
        {
            return Ok(SettleMapStoryOutcome::Free {
                position,
                story_paused_ms,
                fight_paused_ms,
            });
        }
        let Some(position) = current.clone() else {
            continue;
        };
        if position.battle || position.state.as_deref() == Some("Battle") {
            if let Some(on_battle) = options.on_battle.as_deref_mut() {
                on_battle(position.cell, "事件地图进入战斗");
            }
            let began = io.now();
            let fought = options.fight.call().await;
            fight_paused_ms += (io.now() - began).max(0.0);
            let fought = fought?;
            if !fought.ok {
                return Ok(SettleMapStoryOutcome::BattleFailed {
                    position: current,
                    detail: fought.detail,
                    story_paused_ms,
                    fight_paused_ms,
                });
            }
            let after = client.pos().await?;
            if after.battle || after.state.as_deref() == Some("Battle") {
                return Ok(SettleMapStoryOutcome::BattleFailed {
                    position: Some(after),
                    detail: "战斗结束以后还停在战斗画面".to_owned(),
                    story_paused_ms,
                    fight_paused_ms,
                });
            }
            current = Some(after);
            continue;
        }
        let began = io.now();
        let story = options.story.call().await;
        story_paused_ms += (io.now() - began).max(0.0);
        let story = story?;
        if let Some(on_story) = options.on_story.as_deref_mut() {
            on_story(position.cell, story.stop());
        }
        if story.stop() == "free" {
            let after = client.pos().await?;
            if is_free_position(Some(&after)) {
                return Ok(SettleMapStoryOutcome::Free {
                    position: after,
                    story_paused_ms,
                    fight_paused_ms,
                });
            }
            current = Some(after);
            continue;
        }
        if story.stop() == "battle" {
            if let Some(on_battle) = options.on_battle.as_deref_mut() {
                on_battle(position.cell, "剧情进入战斗");
            }
            let began = io.now();
            let fought = options.fight.call().await;
            fight_paused_ms += (io.now() - began).max(0.0);
            let fought = fought?;
            if !fought.ok {
                return Ok(SettleMapStoryOutcome::BattleFailed {
                    position: current,
                    detail: fought.detail,
                    story_paused_ms,
                    fight_paused_ms,
                });
            }
            let after = client.pos().await?;
            if after.battle || after.state.as_deref() == Some("Battle") {
                return Ok(SettleMapStoryOutcome::BattleFailed {
                    position: Some(after),
                    detail: "战斗结束以后还停在战斗画面".to_owned(),
                    story_paused_ms,
                    fight_paused_ms,
                });
            }
            current = Some(after);
            continue;
        }
        if story.stop() == "choice" {
            let choice = match &story {
                StoryOutcome::Choice { choice, .. } => Some(choice.clone()),
                _ => None,
            };
            return Ok(SettleMapStoryOutcome::Interrupted {
                detail: format!(
                    "停在地图 {} {}:剧情出现选项,由上层回答",
                    map_label(position.map),
                    cell_text(position.cell)
                ),
                position: current,
                stop: "choice".to_owned(),
                choice,
                story_paused_ms,
                fight_paused_ms,
            });
        }
        let extra = story_detail(&story)
            .map(|detail| format!("({detail})"))
            .unwrap_or_default();
        return Ok(SettleMapStoryOutcome::Interrupted {
            position: current,
            detail: format!(
                "停在地图 {} {}:剧情停在 {}{extra}",
                map_label(position.map),
                cell_text(position.cell),
                story.stop()
            ),
            stop: story.stop().to_owned(),
            choice: None,
            story_paused_ms,
            fight_paused_ms,
        });
    }
    Ok(SettleMapStoryOutcome::Interrupted {
        detail: format!(
            "换到地图 {} 后场面在 {max_steps} 步内没有稳定下来",
            map_label(current.as_ref().and_then(|position| position.map))
        ),
        position: current,
        stop: "stuck".to_owned(),
        choice: None,
        story_paused_ms,
        fight_paused_ms,
    })
}

#[derive(Clone)]
struct NavContext<'a> {
    io: &'a dyn GameIO,
    cancel: &'a CancellationToken,
    data: &'a GameData,
    mode: Option<MoveMode>,
    world_radius: Option<i64>,
    max_world_windows: Option<i64>,
    walk: WalkTuning,
    label: Option<String>,
    save_slot: i64,
    flee: bool,
    battle: BattleHooks,
    fight: Option<FightHook<'a>>,
    story: Option<StoryHook<'a>>,
    step_event_cells: Option<&'a [Cell]>,
    say: Option<SayHook<'a>>,
    on_walk_failed: Option<WalkFailedHook<'a>>,
    limits: Limits,
    share_session: bool,
}

impl<'a> NavContext<'a> {
    fn say(&self, line: impl AsRef<str>) {
        if let Some(say) = &self.say {
            say.call(line.as_ref());
        }
    }

    async fn raw_fight(&self) -> Result<BattleStepResult, NavigateError> {
        match &self.fight {
            Some(hook) => hook.call().await,
            None => {
                let say_hook = self.say.clone();
                let mut adapter = move |line: String| {
                    if let Some(say) = &say_hook {
                        say.call(&line);
                    }
                };
                let detail = regular(
                    self.io,
                    &self.battle,
                    Some(&mut adapter),
                    Some(self.save_slot),
                    RegularOptions {
                        flee: Some(self.flee),
                    },
                    self.cancel,
                )
                .await?;
                Ok(BattleStepResult { ok: true, detail })
            }
        }
    }

    async fn raw_story(&self) -> Result<StoryOutcome, NavigateError> {
        match &self.story {
            Some(hook) => hook.call().await,
            None => advance_story(self.io, AdvanceStoryOptions::default(), self.cancel)
                .await
                .map_err(NavigateError::from),
        }
    }
}

struct NavRun<'a> {
    ctx: NavContext<'a>,
    session: SharedSession,
    goal: Cell,
    start_map: i64,
    depth: usize,
    allow_counter: bool,
    events: Vec<NavigateEvent>,
    plans: i64,
    turns: i64,
    stall: i64,
    best_distance: f64,
    best_cell: Option<Cell>,
    free_plan: bool,
    story_stops: i64,
    story_map_stops: i64,
    carry_total: i64,
    on_world: bool,
    time_limit: Option<f64>,
    last_known: Arc<Mutex<Cell>>,
    carry_seen: HashMap<String, i64>,
    tried_counters: TriedSet,
    event_refusals: HashMap<String, i64>,
    last_planned_route: Vec<Cell>,
    walk_attempts: Vec<WalkAttemptLog>,
    npc_wait_key: String,
    npc_waits: i64,
    // 11-24 live: in the pirate cave three or four encounters fit into one 120-second walk, and
    // the walk gave up two cells from the exit. Battle time is not walking time.
    fight_paused_ms: Arc<Mutex<f64>>,
    // 11-24 live (task 98): a step event on map 189 wrapped a 16.7-second fight and a long cutscene
    // into a 140.6-second walk, so the walk hit the 120-second budget although it took 6 seconds.
    // Story time, including the remainder paged after a scripted battle, is not walking time either.
    story_paused_ms: Arc<Mutex<f64>>,
    started_at: f64,
}

impl<'a> NavRun<'a> {
    #[allow(clippy::too_many_arguments)]
    fn new(
        ctx: NavContext<'a>,
        session: SharedSession,
        goal: Cell,
        start_map: i64,
        start_cell: Cell,
        depth: usize,
        allow_counter: bool,
        started_at: f64,
    ) -> Self {
        Self {
            ctx,
            session,
            goal,
            start_map,
            depth,
            allow_counter,
            events: Vec::new(),
            plans: 0,
            turns: 0,
            stall: 0,
            best_distance: f64::INFINITY,
            best_cell: None,
            free_plan: false,
            story_stops: 0,
            story_map_stops: 0,
            carry_total: 0,
            on_world: false,
            time_limit: None,
            last_known: Arc::new(Mutex::new(start_cell)),
            carry_seen: HashMap::new(),
            tried_counters: TriedSet::new(),
            event_refusals: HashMap::new(),
            last_planned_route: Vec::new(),
            walk_attempts: Vec::new(),
            npc_wait_key: String::new(),
            npc_waits: 0,
            fight_paused_ms: Arc::new(Mutex::new(0.0)),
            story_paused_ms: Arc::new(Mutex::new(0.0)),
            started_at,
        }
    }

    fn last_known(&self) -> Cell {
        *self
            .last_known
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    fn set_last_known(&self, cell: Cell) {
        *self
            .last_known
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = cell;
    }

    fn fight_paused(&self) -> f64 {
        *self
            .fight_paused_ms
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    fn story_paused(&self) -> f64 {
        *self
            .story_paused_ms
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    fn add_fight_paused(&self, ms: f64) {
        *self
            .fight_paused_ms
            .lock()
            .unwrap_or_else(PoisonError::into_inner) += ms;
    }

    fn add_story_paused(&self, ms: f64) {
        *self
            .story_paused_ms
            .lock()
            .unwrap_or_else(PoisonError::into_inner) += ms;
    }

    fn tally(&self) -> NavigateTally {
        NavigateTally {
            plans: self.plans,
            turns: self.turns,
            elapsed_ms: (self.ctx.io.now() - self.started_at).max(0.0),
            carries: self.carry_total,
            story_stops: self.story_stops,
            fight_paused_ms: self.fight_paused(),
            story_paused_ms: self.story_paused(),
            story_map_stops: self.story_map_stops,
        }
    }

    fn base(&self, detail: String, map_id: Option<i64>, cell: Option<Cell>) -> NavBase {
        NavBase {
            goal: self.goal,
            map_id,
            cell,
            detail,
            tally: self.tally(),
            events: self.events.clone(),
        }
    }

    async fn fight(&mut self) -> Result<BattleStepResult, NavigateError> {
        let began = self.ctx.io.now();
        let result = self.ctx.raw_fight().await;
        self.add_fight_paused((self.ctx.io.now() - began).max(0.0));
        result
    }

    async fn page_story(&mut self) -> Result<StoryOutcome, NavigateError> {
        let began = self.ctx.io.now();
        let result = self.ctx.raw_story().await;
        self.add_story_paused((self.ctx.io.now() - began).max(0.0));
        result
    }

    async fn arrived(
        &mut self,
        map_id: i64,
        cell: Cell,
        detail: String,
        watch: bool,
        already_entered: bool,
    ) -> Result<NavigateArrived, NavigateError> {
        let mut entered = already_entered;
        let mut final_map = map_id;
        let mut final_cell = cell;
        if watch && !already_entered {
            let settled =
                entered_after_arriving(self.ctx.io, self.ctx.cancel, self.start_map).await?;
            if settled.entered {
                entered = true;
                final_map = settled
                    .position
                    .as_ref()
                    .and_then(|position| position.map)
                    .unwrap_or(map_id);
                final_cell = settled
                    .position
                    .as_ref()
                    .and_then(|position| position.cell)
                    .unwrap_or(cell);
            }
        }
        let base = self.base(detail, Some(final_map), Some(final_cell));
        Ok(NavigateArrived {
            goal: base.goal,
            map_id: final_map,
            cell: final_cell,
            detail: base.detail,
            tally: base.tally,
            events: base.events,
            entered_map: entered,
            trigger_cell: None,
        })
    }

    fn record_walk_failure(&mut self, reason: &str, detail: String, map_id: Option<i64>) -> String {
        let trace = build_walk_failed_event(
            map_id,
            self.goal,
            reason,
            &self.last_planned_route,
            &self.walk_attempts,
        );
        let trace_detail = trace.detail.clone();
        let has_route = !self.last_planned_route.is_empty() || !self.walk_attempts.is_empty();
        self.events.push(NavigateEvent::WalkFailed(trace.clone()));
        self.ctx.say(format!("  {trace_detail}"));
        if self.depth == 0
            && let Some(hook) = &self.ctx.on_walk_failed
        {
            hook.call(&trace);
        }
        if has_route {
            format!("{detail}；{trace_detail}")
        } else {
            detail
        }
    }

    fn blocked(
        &mut self,
        detail: String,
        reason: BlockedReason,
        next: Option<Cell>,
    ) -> NavigateBlocked {
        let full_detail = self.record_walk_failure(reason.as_str(), detail, Some(self.start_map));
        let base = self.base(full_detail, Some(self.start_map), Some(self.last_known()));
        NavigateBlocked {
            goal: base.goal,
            map_id: base.map_id,
            cell: base.cell,
            detail: base.detail,
            tally: base.tally,
            events: base.events,
            next,
            reason,
        }
    }

    fn map_changed(
        &mut self,
        from_cell: Option<Cell>,
        by_entrance: bool,
        position: Option<&Position>,
        detail: String,
        by_story: bool,
    ) -> NavigateMapChanged {
        let to_map = position.and_then(|position| position.map);
        let cell = position
            .and_then(|position| position.cell)
            .or(Some(self.last_known()));
        self.events.push(NavigateEvent::MapChanged {
            from_map_id: self.start_map,
            to_map,
        });
        let base = self.base(detail, to_map, cell);
        NavigateMapChanged {
            goal: base.goal,
            map_id: base.map_id,
            cell: base.cell,
            detail: base.detail,
            tally: base.tally,
            events: base.events,
            from_map_id: self.start_map,
            from_cell,
            by_entrance,
            by_story: by_story.then_some(true),
        }
    }

    /// 11-24 live (task 99): a mid-walk cutscene can pull the party onto an event map (e.g. map 578)
    /// with an open dialog or loading screen. Settle it first (excluding story/battle time from the
    /// walk budget), then replan if back on `startMap` or report `map-changed` if left elsewhere.
    async fn handle_mid_walk_map_change(
        &mut self,
        from_cell: Option<Cell>,
        by_entrance: bool,
        initial_position: Option<Position>,
        detail: String,
    ) -> Result<Option<NavigateResult>, NavigateError> {
        let client = create_game_client(self.ctx.io, self.ctx.cancel);
        let mut pos = match initial_position {
            Some(position) => position,
            None => client.pos().await?,
        };
        if is_free_position(Some(&pos)) {
            if pos.map == Some(self.start_map) {
                if let Some(cell) = pos.cell {
                    self.set_last_known(cell);
                }
                return Ok(None);
            }
            let changed = self.map_changed(from_cell, by_entrance, Some(&pos), detail, false);
            return Ok(Some(NavigateResult::MapChanged(changed)));
        }
        if is_loading_position(Some(&pos)) {
            let loaded =
                wait_loading_position(self.ctx.io, self.ctx.cancel, Some(pos.clone()), None, None)
                    .await?;
            self.add_story_paused(loaded.elapsed_ms);
            if !loaded.ok || loaded.position.is_none() {
                let detail = format!(
                    "换到地图 {} 后画面载入超过 {} 秒还没结束",
                    map_label(loaded.position.as_ref().and_then(|pos| pos.map)),
                    format_js_number(js_round(MAP_STORY_LOADING_WAIT_MS as f64 / 1000.0))
                );
                let map_id = loaded.position.as_ref().and_then(|pos| pos.map).or(pos.map);
                let cell = loaded
                    .position
                    .as_ref()
                    .and_then(|pos| pos.cell)
                    .or(Some(self.last_known()));
                let base = self.base(detail, map_id, cell);
                return Ok(Some(NavigateResult::Interrupted(NavigateInterrupted {
                    goal: base.goal,
                    map_id: base.map_id,
                    cell: base.cell,
                    detail: base.detail,
                    tally: base.tally,
                    events: base.events,
                    stop: "loading".to_owned(),
                    choice: None,
                })));
            }
            if let Some(loaded_pos) = loaded.position {
                pos = loaded_pos;
            }
            if is_free_position(Some(&pos)) && pos.map != Some(self.start_map) {
                let changed = self.map_changed(from_cell, by_entrance, Some(&pos), detail, false);
                return Ok(Some(NavigateResult::MapChanged(changed)));
            }
        }
        if self.story_map_stops >= self.ctx.limits.story_map_limit {
            let label = map_label(pos.map);
            let limit_detail = if self.ctx.limits.story_map_limit == 0 {
                format!(
                    "停在地图 {label} {}:走路途中被剧情换图次数已到上限",
                    cell_text(pos.cell)
                )
            } else {
                format!(
                    "停在地图 {label} {}:这次移动里走路途中被剧情换图已经处理了 {} 次,到上限({} 次)了",
                    cell_text(pos.cell),
                    self.story_map_stops,
                    self.ctx.limits.story_map_limit
                )
            };
            let base = self.base(limit_detail, pos.map, pos.cell.or(Some(self.last_known())));
            return Ok(Some(NavigateResult::Interrupted(NavigateInterrupted {
                goal: base.goal,
                map_id: base.map_id,
                cell: base.cell,
                detail: base.detail,
                tally: base.tally,
                events: base.events,
                stop: "story-map-limit".to_owned(),
                choice: None,
            })));
        }
        self.story_map_stops += 1;
        if is_free_position(Some(&pos)) && pos.map == Some(self.start_map) {
            if let Some(cell) = pos.cell {
                self.set_last_known(cell);
            }
            self.stall = 0;
            self.best_distance = f64::INFINITY;
            self.best_cell = None;
            self.events.push(NavigateEvent::Replan {
                reason: "换图载入后回到原地图,重新规划".to_owned(),
            });
            self.free_plan = true;
            return Ok(None);
        }
        self.ctx.say(format!(
            "  走路途中被剧情换到地图 {},先翻剧情(第 {}/{} 次)",
            map_label(pos.map),
            self.story_map_stops,
            self.ctx.limits.story_map_limit
        ));
        let context_fight = self.ctx.clone();
        let fight_hook = FightHook::new(move || {
            let context = context_fight.clone();
            Box::pin(async move { context.raw_fight().await })
        });
        let context_story = self.ctx.clone();
        let story_hook = StoryHook::new(move || {
            let context = context_story.clone();
            Box::pin(async move { context.raw_story().await })
        });
        let pending: Arc<Mutex<Vec<NavigateEvent>>> = Arc::new(Mutex::new(Vec::new()));
        let pending_battle = pending.clone();
        let pending_story = pending.clone();
        let settled = settle_map_story(
            self.ctx.io,
            self.ctx.cancel,
            Some(pos.clone()),
            SettleMapStoryOptions {
                fight: fight_hook,
                story: story_hook,
                loading_wait_ms: None,
                loading_poll_ms: None,
                max_steps: None,
                on_battle: Some(Box::new(move |cell, detail| {
                    pending_battle
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .push(NavigateEvent::Battle {
                            cell,
                            detail: detail.to_owned(),
                        });
                })),
                on_story: Some(Box::new(move |cell, stop| {
                    pending_story
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .push(NavigateEvent::Story {
                            cell,
                            stop: stop.to_owned(),
                        });
                })),
            },
        )
        .await?;
        let pending_events = {
            let mut guard = pending.lock().unwrap_or_else(PoisonError::into_inner);
            std::mem::take(&mut *guard)
        };
        self.events.extend(pending_events);
        match &settled {
            SettleMapStoryOutcome::Free {
                story_paused_ms,
                fight_paused_ms,
                ..
            }
            | SettleMapStoryOutcome::BattleFailed {
                story_paused_ms,
                fight_paused_ms,
                ..
            }
            | SettleMapStoryOutcome::Interrupted {
                story_paused_ms,
                fight_paused_ms,
                ..
            } => {
                self.add_story_paused(*story_paused_ms);
                self.add_fight_paused(*fight_paused_ms);
            }
        }
        match settled {
            SettleMapStoryOutcome::BattleFailed { detail, .. } => {
                let blocked = self.blocked(detail, BlockedReason::BattleFailed, None);
                Ok(Some(NavigateResult::Blocked(blocked)))
            }
            SettleMapStoryOutcome::Interrupted {
                position,
                stop,
                detail,
                choice,
                ..
            } => {
                let map_id = position
                    .as_ref()
                    .and_then(|position| position.map)
                    .or(pos.map);
                let cell = position
                    .as_ref()
                    .and_then(|position| position.cell)
                    .or(Some(self.last_known()));
                let base = self.base(detail, map_id, cell);
                Ok(Some(NavigateResult::Interrupted(NavigateInterrupted {
                    goal: base.goal,
                    map_id: base.map_id,
                    cell: base.cell,
                    detail: base.detail,
                    tally: base.tally,
                    events: base.events,
                    stop,
                    choice,
                })))
            }
            SettleMapStoryOutcome::Free { position, .. } => {
                if position.map == Some(self.start_map) {
                    if let Some(cell) = position.cell {
                        self.set_last_known(cell);
                    }
                    self.stall = 0;
                    self.best_distance = f64::INFINITY;
                    self.best_cell = None;
                    self.events.push(NavigateEvent::Replan {
                        reason: "事件地图剧情结束,回到原地图重新规划".to_owned(),
                    });
                    self.free_plan = true;
                    return Ok(None);
                }
                let map_text = position
                    .map
                    .map_or_else(|| "null".to_owned(), |map| map.to_string());
                let changed = self.map_changed(
                    from_cell,
                    by_entrance,
                    Some(&position),
                    format!("被剧情换到地图 {map_text},剧情结束后仍在这张图"),
                    true,
                );
                Ok(Some(NavigateResult::MapChanged(changed)))
            }
        }
    }

    /// Page a story that stopped the walk, then let the loop replan from where it left. 11-11:
    /// a story already playing while the planned route is temporarily unreachable must be handled
    /// before the walk is called blocked. A visible choice is handed back, never answered here.
    async fn resume_story(
        &mut self,
        at: Cell,
        count: bool,
    ) -> Result<Option<NavigateResult>, NavigateError> {
        let mut at = at;
        let mut count = count;
        loop {
            if count && self.story_stops >= self.ctx.limits.story_interrupt_limit {
                let detail = format!(
                    "停在 {}:这次移动里剧情已经打断了 {} 次,到上限了",
                    cell_text(Some(at)),
                    self.story_stops
                );
                let base = self.base(detail, Some(self.start_map), Some(at));
                return Ok(Some(NavigateResult::Interrupted(NavigateInterrupted {
                    goal: base.goal,
                    map_id: base.map_id,
                    cell: base.cell,
                    detail: base.detail,
                    tally: base.tally,
                    events: base.events,
                    stop: "story-limit".to_owned(),
                    choice: None,
                })));
            }
            if count {
                self.story_stops += 1;
                self.ctx.say(format!(
                    "  在 {} 剧情打断走路,先翻剧情(第 {}/{} 次)",
                    cell_text(Some(at)),
                    self.story_stops,
                    self.ctx.limits.story_interrupt_limit
                ));
            }
            let story = self.page_story().await?;
            let stop = story.stop().to_owned();
            self.events.push(NavigateEvent::Story {
                cell: Some(at),
                stop: stop.clone(),
            });
            if stop == "free" {
                self.events.push(NavigateEvent::Replan {
                    reason: "剧情翻完,从当前位置重新规划".to_owned(),
                });
                self.free_plan = true;
                return Ok(None);
            }
            if stop == "battle" {
                self.events.push(NavigateEvent::Battle {
                    cell: Some(at),
                    detail: "剧情进入战斗".to_owned(),
                });
                let fought = self.fight().await?;
                if !fought.ok {
                    let blocked = self.blocked(fought.detail, BlockedReason::BattleFailed, None);
                    return Ok(Some(NavigateResult::Blocked(blocked)));
                }
                let after = create_game_client(self.ctx.io, self.ctx.cancel)
                    .pos()
                    .await?;
                let mut after = Some(after);
                if after
                    .as_ref()
                    .is_some_and(|pos| pos.battle || pos.state.as_deref() == Some("Battle"))
                {
                    let blocked = self.blocked(
                        "战斗结束以后还停在战斗画面".to_owned(),
                        BlockedReason::BattleFailed,
                        None,
                    );
                    return Ok(Some(NavigateResult::Blocked(blocked)));
                }
                if is_loading_position(after.as_ref()) {
                    let loaded = wait_loading_position(
                        self.ctx.io,
                        self.ctx.cancel,
                        after.clone(),
                        None,
                        None,
                    )
                    .await?;
                    self.add_story_paused(loaded.elapsed_ms);
                    after = loaded.position;
                }
                if let Some(pos) = &after
                    && pos.map.is_some()
                    && pos.map != Some(self.start_map)
                    && is_free_position(Some(pos))
                {
                    let map_text = pos
                        .map
                        .map_or_else(|| "null".to_owned(), |map| map.to_string());
                    let changed = self.map_changed(
                        Some(self.last_known()),
                        false,
                        Some(pos),
                        format!("剧情战斗后到了地图 {map_text}"),
                        true,
                    );
                    return Ok(Some(NavigateResult::MapChanged(changed)));
                }
                if let Some(pos) = &after
                    && pos.map == Some(self.start_map)
                    && let Some(cell) = pos.cell
                {
                    self.set_last_known(cell);
                }
                at = after.as_ref().and_then(|pos| pos.cell).unwrap_or(at);
                count = false;
                continue;
            }
            if stop == "choice" {
                let choice = match &story {
                    StoryOutcome::Choice { choice, .. } => Some(choice.clone()),
                    _ => None,
                };
                let base = self.base(
                    format!("停在 {}:剧情出现选项,由上层回答", cell_text(Some(at))),
                    Some(self.start_map),
                    Some(at),
                );
                return Ok(Some(NavigateResult::Interrupted(NavigateInterrupted {
                    goal: base.goal,
                    map_id: base.map_id,
                    cell: base.cell,
                    detail: base.detail,
                    tally: base.tally,
                    events: base.events,
                    stop: "choice".to_owned(),
                    choice,
                })));
            }
            let extra = story_detail(&story)
                .map(|detail| format!("({detail})"))
                .unwrap_or_default();
            let base = self.base(
                format!("停在 {}:剧情停在 {stop}{extra}", cell_text(Some(at))),
                Some(self.start_map),
                Some(at),
            );
            return Ok(Some(NavigateResult::Interrupted(NavigateInterrupted {
                goal: base.goal,
                map_id: base.map_id,
                cell: base.cell,
                detail: base.detail,
                tally: base.tally,
                events: base.events,
                stop,
                choice: None,
            })));
        }
    }

    async fn try_open_blocked_door(
        &mut self,
        here_cell: Cell,
        closest_cell: Option<Cell>,
    ) -> Result<TryOpenOutcome, NavigateError> {
        let context = self.ctx.clone();
        let last_known = self.last_known.clone();
        let current_session = self.session.clone();
        let depth = self.depth;
        let walk_to = WalkToHook::new(move |spot: Cell| {
            let context = context.clone();
            let last_known = last_known.clone();
            let current_session = current_session.clone();
            Box::pin(async move {
                let session = if context.share_session {
                    current_session
                } else {
                    SharedSession::default()
                };
                let inner = navigate_internal(context, spot, depth + 1, false, session).await?;
                if let NavigateResult::Arrived(arrived) = &inner {
                    *last_known.lock().unwrap_or_else(PoisonError::into_inner) = arrived.cell;
                    Ok(true)
                } else {
                    Ok(false)
                }
            })
        });
        let story_paused = self.story_paused_ms.clone();
        let story_context = self.ctx.clone();
        let story_hook = StoryHook::new(move || {
            let context = story_context.clone();
            let story_paused = story_paused.clone();
            Box::pin(async move {
                let began = context.io.now();
                let result = context.raw_story().await;
                *story_paused.lock().unwrap_or_else(PoisonError::into_inner) +=
                    (context.io.now() - began).max(0.0);
                result
            })
        });
        let io = self.ctx.io;
        let cancel = self.ctx.cancel;
        let goal = self.goal;
        let start_map = self.start_map;
        let session = self.session.clone();
        let tried = self.tried_counters.clone();
        let say = self.ctx.say.clone();
        let npc_door = open_npc_door_block(
            io,
            cancel,
            OpenNpcDoorOptions {
                data: self.ctx.data,
                session: session.clone(),
                map_id: start_map,
                goal,
                here: here_cell,
                tried: Some(tried.clone()),
                walk_to: Some(walk_to.clone()),
                say: say.clone(),
                closest: closest_cell,
                story: Some(story_hook),
                choose: None,
            },
        )
        .await?;
        match npc_door {
            OpenNpcDoorResult::Opened { event, .. } => {
                self.events.push(NavigateEvent::NpcDoorOpened(event));
                self.events.push(NavigateEvent::Replan {
                    reason: "已通过开门 NPC 对话开门,重新规划".to_owned(),
                });
                return Ok(TryOpenOutcome::Opened);
            }
            OpenNpcDoorResult::Interrupted {
                stop,
                detail,
                choice,
            } => {
                let base = self.base(detail, Some(self.start_map), Some(self.last_known()));
                return Ok(TryOpenOutcome::Result(Box::new(
                    NavigateResult::Interrupted(NavigateInterrupted {
                        goal: base.goal,
                        map_id: base.map_id,
                        cell: base.cell,
                        detail: base.detail,
                        tally: base.tally,
                        events: base.events,
                        stop,
                        choice,
                    }),
                )));
            }
            OpenNpcDoorResult::Failed { .. } | OpenNpcDoorResult::None => {}
        }
        let counter = open_counter_block(
            io,
            cancel,
            OpenCounterOptions {
                data: self.ctx.data,
                session,
                map_id: start_map,
                goal,
                here: here_cell,
                tried: Some(tried),
                walk_to: Some(walk_to),
                say,
            },
        )
        .await?;
        if counter.is_some() {
            self.events.push(NavigateEvent::Replan {
                reason: "柜台按开了,重新规划".to_owned(),
            });
            return Ok(TryOpenOutcome::Opened);
        }
        Ok(TryOpenOutcome::None)
    }
}

enum TryOpenOutcome {
    Opened,
    None,
    Result(Box<NavigateResult>),
}

struct NavBase {
    goal: Cell,
    map_id: Option<i64>,
    cell: Option<Cell>,
    detail: String,
    tally: NavigateTally,
    events: Vec<NavigateEvent>,
}

fn unknown_reason_kind(reason: &WalkUnknownReason) -> &'static str {
    match reason {
        WalkUnknownReason::Move(reason) => match reason {
            MoveUnknownReason::PositionUnreadable { .. } => "position-unreadable",
            MoveUnknownReason::MapMismatch { .. } => "map-mismatch",
            MoveUnknownReason::CellsUnreadable { .. } => "cells-unreadable",
            MoveUnknownReason::CollisionUnreadable { .. } => "collision-unreadable",
            MoveUnknownReason::EntitiesUnreadable { .. } => "entities-unreadable",
            MoveUnknownReason::StaticMapMissing { .. } => "static-map-missing",
            MoveUnknownReason::StartOutsideGrid { .. } => "start-outside-grid",
            MoveUnknownReason::WorldWindowLimit { .. } => "world-window-limit",
            MoveUnknownReason::IncompleteTerrain { .. } => "incomplete-terrain",
        },
        WalkUnknownReason::WalkpathUnreadable(_) => "walkpath-unreadable",
    }
}

fn unknown_text(reason: &WalkUnknownReason) -> String {
    match reason {
        WalkUnknownReason::WalkpathUnreadable(reason) => {
            format!("走路回复读不懂:{}", reason.detail)
        }
        WalkUnknownReason::Move(reason) => match reason {
            MoveUnknownReason::PositionUnreadable { detail } => format!("读不到位置:{detail}"),
            MoveUnknownReason::CellsUnreadable { detail } => format!("读不到地形:{detail}"),
            MoveUnknownReason::CollisionUnreadable { detail } => format!("读不到碰撞:{detail}"),
            MoveUnknownReason::EntitiesUnreadable { detail } => format!("读不到实体:{detail}"),
            MoveUnknownReason::StaticMapMissing { map_id, detail } => {
                format!("没有地图 {map_id} 的静态数据:{detail}")
            }
            MoveUnknownReason::MapMismatch { expected, actual } => format!(
                "地图对不上:以为在 {expected},实际在 {}",
                actual.map_or_else(|| "读不到".to_owned(), |actual| actual.to_string())
            ),
            MoveUnknownReason::StartOutsideGrid { start, .. } => {
                format!("起点 {} 不在读到的网格里", cell_text(Some(*start)))
            }
            MoveUnknownReason::WorldWindowLimit { windows } => {
                format!("读了 {windows} 个世界窗口还没读完地形")
            }
            MoveUnknownReason::IncompleteTerrain { goal, detail } => format!(
                "目标 {} 的地形不完整{}",
                cell_text(Some(*goal)),
                detail
                    .as_ref()
                    .map(|detail| format!(":{detail}"))
                    .unwrap_or_default()
            ),
        },
    }
}

fn compact_cell(cell: Option<Cell>) -> String {
    match cell {
        None => "无".to_owned(),
        Some([x, y]) => format!("({x},{y})"),
    }
}

fn format_route_preview(route: &[Cell]) -> String {
    if route.is_empty() {
        return "无".to_owned();
    }
    if route.len() <= 16 {
        return route
            .iter()
            .map(|cell| compact_cell(Some(*cell)))
            .collect::<Vec<_>>()
            .join("→");
    }
    let head = route[..8]
        .iter()
        .map(|cell| compact_cell(Some(*cell)))
        .collect::<Vec<_>>()
        .join("→");
    let tail = route[route.len() - 4..]
        .iter()
        .map(|cell| compact_cell(Some(*cell)))
        .collect::<Vec<_>>()
        .join("→");
    format!("{head}→…({}格)…→{tail}", route.len() - 12)
}

fn format_attempt(attempt: &WalkAttemptLog, index: usize) -> String {
    let extra = if attempt.kind == "blocked" && attempt.next.is_some() {
        format!("→{}", compact_cell(attempt.next))
    } else if let Some(reason) = &attempt.reason
        && !reason.is_empty()
    {
        format!(":{reason}")
    } else {
        String::new()
    };
    format!(
        "#{} 目标{}→回{}[{}]",
        index + 1,
        compact_cell(attempt.target),
        compact_cell(attempt.reply_cell),
        format_args!("{}{}", attempt.kind, extra)
    )
}

fn format_walk_attempts(attempts: &[WalkAttemptLog]) -> String {
    if attempts.is_empty() {
        return "无".to_owned();
    }
    if attempts.len() <= 10 {
        return attempts
            .iter()
            .enumerate()
            .map(|(index, attempt)| format_attempt(attempt, index))
            .collect::<Vec<_>>()
            .join("，");
    }
    let head = attempts[..4]
        .iter()
        .enumerate()
        .map(|(index, attempt)| format_attempt(attempt, index))
        .collect::<Vec<_>>()
        .join("，");
    let start = attempts.len() - 4;
    let tail = attempts[start..]
        .iter()
        .enumerate()
        .map(|(offset, attempt)| format_attempt(attempt, start + offset))
        .collect::<Vec<_>>()
        .join("，");
    format!("{head}，…({}次)…，{tail}", attempts.len() - 8)
}

fn build_walk_failed_event(
    map_id: Option<i64>,
    goal: Cell,
    reason: &str,
    last_route: &[Cell],
    attempts: &[WalkAttemptLog],
) -> WalkFailedEvent {
    let copied_route = last_route.to_vec();
    let copied_attempts = attempts.to_vec();
    let detail = format!(
        "最后规划路线:{};walkpath({}次):{}",
        format_route_preview(&copied_route),
        copied_attempts.len(),
        format_walk_attempts(&copied_attempts)
    );
    WalkFailedEvent {
        map_id,
        goal,
        reason: reason.to_owned(),
        last_route: copied_route,
        attempts: copied_attempts,
        detail,
    }
}

/// Walk to goal, replanning after blocks, carries, fights and story stops. The result is a
/// discriminated union; Chinese text in `detail` is for display only. A goal that could not be
/// read is `unknown`, never `unreachable` (§7 item 8).
pub async fn navigate<'a>(
    io: &'a dyn GameIO,
    cancel: &'a CancellationToken,
    goal: Cell,
    options: NavigateOptions<'a>,
) -> Result<NavigateResult, NavigateError> {
    let NavigateOptions {
        data,
        mode,
        start: _,
        world_radius,
        max_world_windows,
        session,
        expected_map_id: _,
        budget,
        walk,
        label,
        save_slot,
        flee,
        battle,
        fight,
        story,
        step_event_cells,
        say,
        on_walk_failed,
    } = options;
    let share_session = session.is_some();
    let session_ref = session;
    let working = session_ref
        .as_ref()
        .map(|session| (**session).clone())
        .unwrap_or_default();
    let shared = SharedSession::new(working);
    let context = NavContext {
        io,
        cancel,
        data,
        mode,
        world_radius,
        max_world_windows,
        walk,
        label,
        save_slot: save_slot.unwrap_or(20),
        flee: flee.unwrap_or(false),
        battle: battle.unwrap_or_default(),
        fight,
        story,
        step_event_cells,
        say,
        on_walk_failed,
        limits: limits_of(budget.as_ref()),
        share_session,
    };
    let result = navigate_internal(context, goal, 0, true, shared.clone()).await;
    if let Some(slot) = session_ref {
        *slot = shared.snapshot().await;
    }
    result
}

async fn navigate_internal(
    ctx: NavContext<'_>,
    goal: Cell,
    depth: usize,
    allow_counter: bool,
    session: SharedSession,
) -> Result<NavigateResult, NavigateError> {
    let client = create_game_client(ctx.io, ctx.cancel);
    let started_at = ctx.io.now();
    let events: Vec<NavigateEvent> = Vec::new();
    let start = read_position(ctx.io, ctx.cancel, Default::default()).await?;
    let (start_map, start_cell) = match start {
        super::types::ReadPositionResult::Unknown { reason, position } => {
            let detail = reason.detail.clone();
            let reason: MoveUnknownReason = reason.into();
            let tally = NavigateTally {
                plans: 0,
                turns: 0,
                elapsed_ms: (ctx.io.now() - started_at).max(0.0),
                carries: 0,
                story_stops: 0,
                fight_paused_ms: 0.0,
                story_paused_ms: 0.0,
                story_map_stops: 0,
            };
            return Ok(NavigateResult::Unknown(NavigateUnknown {
                goal,
                map_id: position.as_ref().and_then(|position| position.map),
                cell: position.as_ref().and_then(|position| position.cell),
                detail,
                tally,
                events,
                reason: WalkUnknownReason::Move(reason),
                early: true,
            }));
        }
        super::types::ReadPositionResult::Ready { position } => {
            let (Some(map), Some(cell)) = (position.map, position.cell) else {
                let detail = "起点没有地图号或格子".to_owned();
                let tally = NavigateTally {
                    plans: 0,
                    turns: 0,
                    elapsed_ms: (ctx.io.now() - started_at).max(0.0),
                    carries: 0,
                    story_stops: 0,
                    fight_paused_ms: 0.0,
                    story_paused_ms: 0.0,
                    story_map_stops: 0,
                };
                return Ok(NavigateResult::Unknown(NavigateUnknown {
                    goal,
                    map_id: position.map,
                    cell: position.cell,
                    detail: detail.clone(),
                    tally,
                    events,
                    reason: WalkUnknownReason::Move(MoveUnknownReason::PositionUnreadable {
                        detail,
                    }),
                    early: true,
                }));
            };
            (map, cell)
        }
    };

    let mut run = NavRun::new(
        ctx,
        session,
        goal,
        start_map,
        start_cell,
        depth,
        allow_counter,
        started_at,
    );

    loop {
        let io = run.ctx.io;
        let cancel = run.ctx.cancel;
        let elapsed = io.now() - run.started_at - run.fight_paused() - run.story_paused();
        if let Some(time_limit) = run.time_limit
            && elapsed >= time_limit
        {
            let detail = run.record_walk_failure(
                "budget:time",
                format!(
                    "走了 {}（不含战斗 {}、剧情 {}），超过{}的 {}上限,停下",
                    human_ms(elapsed),
                    human_ms(run.fight_paused()),
                    human_ms(run.story_paused()),
                    if run.on_world {
                        "世界地图"
                    } else {
                        "这张地图"
                    },
                    human_ms(time_limit)
                ),
                Some(run.start_map),
            );
            let last_known = run.last_known();
            let base = run.base(detail, Some(run.start_map), Some(last_known));
            return Ok(NavigateResult::BudgetExhausted(NavigateBudgetExhausted {
                goal: base.goal,
                map_id: base.map_id,
                cell: base.cell,
                detail: base.detail,
                tally: base.tally,
                events: base.events,
                budget: BudgetKind::Time,
            }));
        }
        if run.stall >= run.ctx.limits.stall_limit {
            let detail = run.record_walk_failure(
                "budget:stalls",
                format!(
                    "连续 {} 次重新规划,离目标的距离都没有比之前最好的一次更近,停下{}",
                    run.ctx.limits.stall_limit,
                    run.best_cell
                        .map(|cell| format!("(最近到过 {})", cell_text(Some(cell))))
                        .unwrap_or_default()
                ),
                Some(run.start_map),
            );
            let last_known = run.last_known();
            let base = run.base(detail, Some(run.start_map), Some(last_known));
            return Ok(NavigateResult::BudgetExhausted(NavigateBudgetExhausted {
                goal: base.goal,
                map_id: base.map_id,
                cell: base.cell,
                detail: base.detail,
                tally: base.tally,
                events: base.events,
                budget: BudgetKind::Stalls,
            }));
        }
        if run.turns >= run.ctx.limits.max_turns {
            let detail = run.record_walk_failure(
                "budget:turns",
                format!(
                    "循环了 {} 次还没到 {},停下",
                    run.turns,
                    cell_text(Some(run.goal))
                ),
                Some(run.start_map),
            );
            let last_known = run.last_known();
            let base = run.base(detail, Some(run.start_map), Some(last_known));
            return Ok(NavigateResult::BudgetExhausted(NavigateBudgetExhausted {
                goal: base.goal,
                map_id: base.map_id,
                cell: base.cell,
                detail: base.detail,
                tally: base.tally,
                events: base.events,
                budget: BudgetKind::Turns,
            }));
        }
        if !run.free_plan && run.plans >= run.ctx.limits.max_plans {
            let detail = run.record_walk_failure(
                "budget:plans",
                format!(
                    "重新规划了 {} 次还没到 {},停下{}",
                    run.plans,
                    cell_text(Some(run.goal)),
                    run.best_cell
                        .map(|cell| format!("(最近到过 {})", cell_text(Some(cell))))
                        .unwrap_or_default()
                ),
                Some(run.start_map),
            );
            let last_known = run.last_known();
            let base = run.base(detail, Some(run.start_map), Some(last_known));
            return Ok(NavigateResult::BudgetExhausted(NavigateBudgetExhausted {
                goal: base.goal,
                map_id: base.map_id,
                cell: base.cell,
                detail: base.detail,
                tally: base.tally,
                events: base.events,
                budget: BudgetKind::Plans,
            }));
        }
        run.turns += 1;
        if run.free_plan {
            run.free_plan = false;
        } else {
            run.plans += 1;
        }

        let position = client.pos().await?;
        if position.map.is_some_and(|map| map != run.start_map)
            || matches!(position.state.as_deref(), Some("ChangeMap" | "FieldReady"))
        {
            let last_known = run.last_known();
            if position.map.is_some_and(|map| map != run.start_map) && last_known == run.goal {
                let final_map = position.map.unwrap_or(run.start_map);
                let arrived = run
                    .arrived(
                        final_map,
                        position.cell.unwrap_or(last_known),
                        format!(
                            "进入了地图 {final_map},目标 {} 本身是入口",
                            cell_text(Some(run.goal))
                        ),
                        false,
                        true,
                    )
                    .await?;
                return Ok(NavigateResult::Arrived(arrived));
            }
            let detail = format!(
                "原目标在地图 {} {},中途被带到地图 {} {}",
                run.start_map,
                cell_text(Some(run.goal)),
                map_label(position.map),
                cell_text(position.cell)
            );
            let handled = run
                .handle_mid_walk_map_change(Some(last_known), false, Some(position), detail)
                .await?;
            if let Some(result) = handled {
                return Ok(result);
            }
            continue;
        }
        if let Some(cell) = position.cell {
            run.set_last_known(cell);
        }
        if position.state.as_deref() == Some("Gimmick")
            && let Some(map) = position.map
        {
            run.session.lock().await.moving_gimmicks.insert(map);
        }
        let plan = {
            let mut guard = run.session.lock().await;
            let mut move_options = MoveOptions::new(run.ctx.data);
            move_options.mode = run.ctx.mode;
            move_options.world_radius = run.ctx.world_radius;
            move_options.max_world_windows = run.ctx.max_world_windows;
            move_options.session = Some(&mut *guard);
            plan_cell(io, cancel, run.goal, move_options).await?
        };
        let plan_map_id = match &plan {
            MoveResult::Planned(plan) => plan.map_id,
            MoveResult::Unreachable(plan) => plan.map_id,
            MoveResult::Unknown(plan) => plan.map_id,
        };
        if let MoveResult::Unknown(plan) = &plan {
            let reason = WalkUnknownReason::Move(plan.reason.clone());
            let detail = run.record_walk_failure(
                &format!("unknown:{}", unknown_reason_kind(&reason)),
                unknown_text(&reason),
                plan.map_id,
            );
            let base = run.base(detail, plan.map_id, Some(run.last_known()));
            return Ok(NavigateResult::Unknown(NavigateUnknown {
                goal: base.goal,
                map_id: base.map_id,
                cell: base.cell,
                detail: base.detail,
                tally: base.tally,
                events: base.events,
                reason,
                early: false,
            }));
        }
        if let Some(map_id) = plan_map_id
            && map_id != run.start_map
        {
            let current = client.pos().await?;
            let initial = if current.map == Some(map_id) {
                current
            } else {
                let mut previous = position.clone();
                previous.map = Some(map_id);
                previous
            };
            let detail = format!(
                "规划时已经到了地图 {map_id},原目标是 {}",
                cell_text(Some(run.goal))
            );
            let handled = run
                .handle_mid_walk_map_change(Some(run.last_known()), false, Some(initial), detail)
                .await?;
            if let Some(result) = handled {
                return Ok(result);
            }
            continue;
        }
        let (on_world, plan) = match plan {
            MoveResult::Planned(plan) => (plan.world, PlanKind::Planned(plan)),
            MoveResult::Unreachable(plan) => (plan.world, PlanKind::Unreachable(plan)),
            MoveResult::Unknown(_) => continue,
        };
        run.on_world = on_world;
        if run.time_limit.is_none() {
            run.time_limit = Some(if run.on_world {
                run.ctx.limits.world_time_limit_ms as f64
            } else {
                run.ctx.limits.time_limit_ms as f64
            });
        }
        match plan {
            PlanKind::Unreachable(plan) => {
                // 11-11: the route can look unreachable while a story is already playing. Page it
                // first; walking away from a playing scene or reporting no side would be wrong.
                if position.state.as_deref() == Some("Event") || position.dialog {
                    let story = run.resume_story(run.last_known(), true).await?;
                    if let Some(result) = story {
                        return Ok(result);
                    }
                    continue;
                }
                if run.allow_counter && run.depth == 0 {
                    let door_outcome = run
                        .try_open_blocked_door(run.last_known(), Some(plan.reason.closest))
                        .await?;
                    match door_outcome {
                        TryOpenOutcome::Opened => {
                            run.free_plan = true;
                            continue;
                        }
                        TryOpenOutcome::None => {}
                        TryOpenOutcome::Result(result) => return Ok(*result),
                    }
                }
                let closest = plan.reason.closest;
                let detail = format!(
                    "在 {} 走不过去,这里已是离 {} 最近的地方",
                    cell_text(Some(closest)),
                    cell_text(Some(run.goal))
                );
                let full_detail = run.record_walk_failure("no-path", detail, Some(run.start_map));
                let last_known = run.last_known();
                let base = run.base(full_detail, Some(run.start_map), Some(last_known));
                return Ok(NavigateResult::Blocked(NavigateBlocked {
                    goal: base.goal,
                    map_id: base.map_id,
                    cell: base.cell,
                    detail: base.detail,
                    tally: base.tally,
                    events: base.events,
                    next: None,
                    reason: BlockedReason::NoPath,
                }));
            }
            PlanKind::Planned(plan) => {
                let path = plan.path.clone();
                run.last_planned_route = plan.cells.clone();
                if path.is_empty() {
                    let last_known = run.last_known();
                    let blocked = run.blocked(
                        format!("在 {} 没有可走的格子", cell_text(Some(last_known))),
                        BlockedReason::NoPath,
                        None,
                    );
                    return Ok(NavigateResult::Blocked(blocked));
                }
                let here = path
                    .first()
                    .map(|step| step.cell)
                    .unwrap_or_else(|| run.last_known());
                run.set_last_known(here);
                let end = path.last().map(|step| step.cell).unwrap_or(here);
                let steps = path.len().saturating_sub(1);
                let distance = if end == run.goal {
                    steps as f64
                } else {
                    steps as f64 + manhattan(end, run.goal) as f64
                };
                if distance < run.best_distance {
                    run.best_distance = distance;
                    run.best_cell = Some(here);
                    run.stall = 0;
                } else {
                    run.stall += 1;
                }
                if here == run.goal {
                    let arrived = run
                        .arrived(
                            run.start_map,
                            here,
                            format!("到达 {}", cell_text(Some(run.goal))),
                            true,
                            false,
                        )
                        .await?;
                    return Ok(NavigateResult::Arrived(arrived));
                }
                let jump = jump_on_path(&path, &plan.jumps);
                let mut walk_steps: &[MoveStep] = &path;
                if let Some(JumpOnPath { index: 0, jump }) = &jump {
                    let outcome = take_jump(io, cancel, jump, TakeJumpOptions::default()).await?;
                    match outcome {
                        JumpOutcome::Failed { detail, .. } => {
                            let blocked = run.blocked(detail, BlockedReason::WalkFailed, None);
                            return Ok(NavigateResult::Blocked(blocked));
                        }
                        JumpOutcome::Landed { from, cell, .. } => {
                            run.events.push(NavigateEvent::Jumped { from, to: cell });
                            run.set_last_known(cell);
                            run.free_plan = true;
                            continue;
                        }
                    }
                }
                if let Some(JumpOnPath { index, .. }) = &jump {
                    walk_steps = &path[..=*index];
                }
                if walk_steps.len() < 2 {
                    if run.allow_counter && run.depth == 0 {
                        let door_outcome = run.try_open_blocked_door(here, Some(here)).await?;
                        match door_outcome {
                            TryOpenOutcome::Opened => {
                                run.free_plan = true;
                                continue;
                            }
                            TryOpenOutcome::None => {}
                            TryOpenOutcome::Result(result) => return Ok(*result),
                        }
                    }
                    let blocked = run.blocked(
                        format!(
                            "在 {} 走不过去,这里已是离 {} 最近的地方",
                            cell_text(Some(here)),
                            cell_text(Some(run.goal))
                        ),
                        BlockedReason::NoPath,
                        None,
                    );
                    return Ok(NavigateResult::Blocked(blocked));
                }
                let walk_target = walk_steps.last().map(|step| step.cell);
                run.ctx.say(format!(
                    "  {} → {}:{} 格",
                    cell_text(Some(here)),
                    cell_text(walk_target),
                    walk_steps.len() - 1
                ));
                let label = run.ctx.label.clone().unwrap_or_default();
                let dangers = run.ctx.walk.dangers.clone();
                let walk = {
                    let mut guard = run.session.lock().await;
                    walk_path(
                        io,
                        cancel,
                        walk_steps,
                        WalkPathOptions {
                            session: Some(&mut *guard),
                            from: Some(WalkStart {
                                map_id: run.start_map,
                                cell: here,
                            }),
                            goal: Some(run.goal),
                            label: Some(label),
                            timeout_ms: run.ctx.walk.timeout_ms,
                            blocked_ms: run.ctx.walk.blocked_ms,
                            turn_lead: run.ctx.walk.turn_lead,
                            event_poll_ms: run.ctx.walk.event_poll_ms,
                            event_wait_ms: run.ctx.walk.event_wait_ms,
                            ride_ms: run.ctx.walk.ride_ms,
                            ride_poll_ms: run.ctx.walk.ride_poll_ms,
                            dangers,
                        },
                    )
                    .await?
                };
                let attempt = WalkAttemptLog {
                    target: walk_target,
                    reply_cell: walk.cell(),
                    reply_map: walk.map_id(),
                    kind: walk.kind().to_owned(),
                    next: match &walk {
                        WalkOutcome::Blocked(blocked) => blocked.next,
                        _ => None,
                    },
                    reason: match &walk {
                        WalkOutcome::Stopped(stopped) => Some(stopped.reason.clone()),
                        _ => None,
                    },
                };
                run.walk_attempts.push(attempt);
                if let Some(cell) = walk.cell() {
                    run.set_last_known(cell);
                }
                match walk {
                    WalkOutcome::Arrived(arrived) => {
                        if arrived.goal_reached == Some(true)
                            || same_cell(Some(arrived.cell), Some(run.goal))
                        {
                            let watch = arrived.goal_reached != Some(true);
                            let result = run
                                .arrived(run.start_map, arrived.cell, arrived.detail, watch, false)
                                .await?;
                            return Ok(NavigateResult::Arrived(result));
                        }
                        run.events.push(NavigateEvent::Replan {
                            reason: "命令停在半路".to_owned(),
                        });
                    }
                    WalkOutcome::Blocked(blocked) => {
                        let target = target_of(&plan, blocked.next);
                        if let (Some(blocked_cell), Some(ahead)) = (blocked.cell, blocked.next) {
                            let blocker = entity_at(io, cancel, ahead).await?;
                            if let Some((name, kind)) = blocker
                                && is_character_kind(&kind)
                            {
                                let key = format!(
                                    "{}>{}",
                                    cell_key(blocked_cell[0], blocked_cell[1]),
                                    cell_key(ahead[0], ahead[1])
                                );
                                run.npc_waits = if run.npc_wait_key == key {
                                    run.npc_waits + 1
                                } else {
                                    1
                                };
                                run.npc_wait_key = key;
                                if run.npc_waits <= run.ctx.limits.npc_wait_count {
                                    let detail = format!(
                                        "等 NPC 走开(第 {}/{} 次)",
                                        run.npc_waits, run.ctx.limits.npc_wait_count
                                    );
                                    run.ctx.say(format!(
                                        "  在 {} 被 {} 挡在 {} 前面,{}",
                                        cell_text(Some(blocked_cell)),
                                        name,
                                        cell_text(Some(ahead)),
                                        detail
                                    ));
                                    run.events.push(NavigateEvent::NpcWait {
                                        cell: blocked_cell,
                                        next: ahead,
                                        name,
                                        attempt: run.npc_waits,
                                        limit: run.ctx.limits.npc_wait_count,
                                        detail,
                                    });
                                    io.sleep(run.ctx.limits.npc_wait_ms, cancel).await?;
                                    run.free_plan = true;
                                    continue;
                                }
                            }
                        }
                        let mut cut_target = target;
                        if let (Some(from), Some(to)) = (blocked.cell, blocked.next) {
                            if target != StepTarget::Floor {
                                let key = format!(
                                    "{}>{}",
                                    cell_key(from[0], from[1]),
                                    cell_key(to[0], to[1])
                                );
                                let tries = run.event_refusals.get(&key).copied().unwrap_or(0) + 1;
                                run.event_refusals.insert(key, tries);
                                if tries >= run.ctx.limits.event_try_count {
                                    cut_target = StepTarget::Floor;
                                }
                            }
                            let new_cut = {
                                let mut guard = run.session.lock().await;
                                record_blocked_step(
                                    &mut guard,
                                    BlockedStep {
                                        map_id: run.start_map,
                                        from,
                                        to,
                                        layer: blocked.layer,
                                        confidence: None,
                                        target: Some(match cut_target {
                                            StepTarget::Floor => BlockedTarget::Floor,
                                            StepTarget::Event => BlockedTarget::Event,
                                            StepTarget::Entrance => BlockedTarget::Entrance,
                                        }),
                                    },
                                )
                            };
                            // A novel obstacle opens a different route. Reset both `stall` and
                            // `bestDistance` so a longer detour around the newly cut edge still
                            // tracks step progress (11-24).
                            if new_cut {
                                run.stall = 0;
                                run.best_distance = f64::INFINITY;
                            }
                        }
                        let suffix = if blocked.next.is_none() {
                            String::new()
                        } else if cut_target == StepTarget::Event {
                            format!(
                                "(到 {} 是事件格,这次没进去,不记成走不过去)",
                                cell_text(blocked.next)
                            )
                        } else if cut_target == StepTarget::Entrance {
                            format!(
                                "(到 {} 是入口格,这次没进去,不记成走不过去)",
                                cell_text(blocked.next)
                            )
                        } else {
                            format!("(到 {} 这一步走不过去)", cell_text(blocked.next))
                        };
                        run.ctx
                            .say(format!("  在 {} 被挡住{}", cell_text(blocked.cell), suffix));
                        if cut_target != StepTarget::Floor {
                            io.sleep(run.ctx.limits.event_try_wait_ms, cancel).await?;
                        }
                        run.events.push(NavigateEvent::Replan {
                            reason: blocked.detail,
                        });
                    }
                    WalkOutcome::Carried(carried) => {
                        run.events.push(NavigateEvent::Carried {
                            from: carried.from,
                            to: carried.to,
                            how: carried.how,
                        });
                        let key = format!(
                            "{}>{}",
                            cell_key(carried.from[0], carried.from[1]),
                            cell_key(carried.to[0], carried.to[1])
                        );
                        let count = run.carry_seen.get(&key).copied().unwrap_or(0) + 1;
                        run.carry_seen.insert(key, count);
                        run.carry_total += 1;
                        if count >= run.ctx.limits.carry_repeat_limit {
                            let detail = run.record_walk_failure(
                                "carried:repeat",
                                format!(
                                    "同一处 {} → {} 被带走了 {count} 次,停下",
                                    cell_text(Some(carried.from)),
                                    cell_text(Some(carried.to))
                                ),
                                Some(run.start_map),
                            );
                            let base = run.base(detail, Some(run.start_map), Some(carried.to));
                            return Ok(NavigateResult::Carried(NavigateCarried {
                                goal: base.goal,
                                map_id: base.map_id,
                                cell: base.cell,
                                detail: base.detail,
                                tally: base.tally,
                                events: base.events,
                                from: carried.from,
                                to: carried.to,
                                how: carried.how,
                                stop: CarriedStop::Repeat,
                            }));
                        }
                        if run.carry_total >= run.ctx.limits.carry_total_limit {
                            let detail = run.record_walk_failure(
                                "carried:total",
                                format!(
                                    "这次移动里已经被带走了 {} 次,到上限了,停下",
                                    run.carry_total
                                ),
                                Some(run.start_map),
                            );
                            let base = run.base(detail, Some(run.start_map), Some(carried.to));
                            return Ok(NavigateResult::Carried(NavigateCarried {
                                goal: base.goal,
                                map_id: base.map_id,
                                cell: base.cell,
                                detail: base.detail,
                                tally: base.tally,
                                events: base.events,
                                from: carried.from,
                                to: carried.to,
                                how: carried.how,
                                stop: CarriedStop::Total,
                            }));
                        }
                        run.ctx.say(format!("  {},从这里接着走", carried.detail));
                        run.events.push(NavigateEvent::Replan {
                            reason: "被带走,从落点重新规划".to_owned(),
                        });
                        run.free_plan = true;
                    }
                    WalkOutcome::MapChanged(changed) => {
                        if same_cell(changed.from, Some(run.goal)) {
                            let result = run
                                .arrived(
                                    changed.map_id.unwrap_or(run.start_map),
                                    changed.cell.unwrap_or(run.goal),
                                    format!(
                                        "目标 {} 本身是入口,真实换图就是到达",
                                        cell_text(Some(run.goal))
                                    ),
                                    false,
                                    true,
                                )
                                .await?;
                            return Ok(NavigateResult::Arrived(result));
                        }
                        let by_entrance = target_of(&plan, changed.from) == StepTarget::Entrance;
                        let handled = run
                            .handle_mid_walk_map_change(
                                changed.from,
                                by_entrance,
                                changed.position,
                                changed.detail,
                            )
                            .await?;
                        if let Some(result) = handled {
                            return Ok(result);
                        }
                    }
                    WalkOutcome::Battle(battle) => {
                        // 11-23: a step event's script battle is reported by walkpath as an
                        // ordinary battle. Fighting it here loses the paused script and the
                        // cutscene puppet's position; hand it to the story layer, which resumes the
                        // script after the win.
                        let is_step_event = battle.trigger_cell.is_some_and(|trigger| {
                            run.ctx.step_event_cells.is_some_and(|cells| {
                                cells
                                    .iter()
                                    .any(|cell| same_cell(Some(*cell), Some(trigger)))
                            })
                        });
                        if is_step_event {
                            run.events.push(NavigateEvent::Story {
                                cell: battle.cell,
                                stop: "battle".to_owned(),
                            });
                            let story = run
                                .resume_story(battle.cell.unwrap_or_else(|| run.last_known()), true)
                                .await?;
                            if let Some(result) = story {
                                return Ok(result);
                            }
                            continue;
                        }
                        // 11-08: the walk stops on the frame a fight starts; fight it before
                        // continuing the same route, and do not spend one of the caller's plans on it.
                        run.events.push(NavigateEvent::Battle {
                            cell: battle.cell,
                            detail: battle.detail,
                        });
                        run.ctx.say("  途中遇敌,先打这一场");
                        let fought = run.fight().await?;
                        if !fought.ok {
                            let blocked =
                                run.blocked(fought.detail, BlockedReason::BattleFailed, None);
                            return Ok(NavigateResult::Blocked(blocked));
                        }
                        run.ctx.say(format!("  {}", fought.detail));
                        let after = client.pos().await?;
                        if after.battle || after.state.as_deref() == Some("Battle") {
                            let blocked = run.blocked(
                                "战斗结束以后还停在战斗画面".to_owned(),
                                BlockedReason::BattleFailed,
                                None,
                            );
                            return Ok(NavigateResult::Blocked(blocked));
                        }
                        if after.map.is_some_and(|map| map != run.start_map)
                            || matches!(after.state.as_deref(), Some("ChangeMap" | "FieldReady"))
                        {
                            let detail = format!(
                                "打完这场以后到了地图 {},原目标是 {}",
                                map_label(after.map),
                                cell_text(Some(run.goal))
                            );
                            let handled = run
                                .handle_mid_walk_map_change(
                                    Some(run.last_known()),
                                    false,
                                    Some(after),
                                    detail,
                                )
                                .await?;
                            if let Some(result) = handled {
                                return Ok(result);
                            }
                            continue;
                        }
                        if let Some(cell) = after.cell {
                            run.set_last_known(cell);
                        }
                        run.events.push(NavigateEvent::Replan {
                            reason: "途中遇敌,打完继续".to_owned(),
                        });
                        run.free_plan = true;
                    }
                    WalkOutcome::Interrupted(interrupted) => {
                        // 11-24 live: stepping onto the destination itself is meant to open its
                        // dialog (the map 192 restore spring). Page it as the arrival, not as an
                        // unexpected interruption.
                        let expected_at_goal = interrupted
                            .trigger_cell
                            .is_some_and(|trigger| same_cell(Some(trigger), Some(run.goal)));
                        let story = run
                            .resume_story(
                                interrupted.cell.unwrap_or_else(|| run.last_known()),
                                !expected_at_goal,
                            )
                            .await?;
                        if let Some(result) = story {
                            return Ok(result);
                        }
                        if expected_at_goal {
                            let mut arrived = run
                                .arrived(
                                    interrupted.map_id.unwrap_or(run.start_map),
                                    interrupted.cell.unwrap_or(run.goal),
                                    format!(
                                        "目标 {} 触发剧情,现在在地图 {}",
                                        cell_text(Some(run.goal)),
                                        interrupted.map_id.unwrap_or(run.start_map)
                                    ),
                                    false,
                                    true,
                                )
                                .await?;
                            arrived.trigger_cell = interrupted.trigger_cell;
                            return Ok(NavigateResult::Arrived(arrived));
                        }
                    }
                    WalkOutcome::Stopped(stopped) => {
                        if stopped.reason == "short-event" || stopped.reason == "gimmick" {
                            run.events.push(NavigateEvent::Replan {
                                reason: stopped.detail,
                            });
                            run.free_plan = true;
                        } else if stopped.reason == "field-help" {
                            let help = dismiss_field_help(io, cancel).await?;
                            if help == FieldHelpResult::Stuck {
                                let blocked = run.blocked(
                                    "操作提示关不掉".to_owned(),
                                    BlockedReason::WalkFailed,
                                    None,
                                );
                                return Ok(NavigateResult::Blocked(blocked));
                            }
                            run.events.push(NavigateEvent::Replan {
                                reason: "关掉操作提示后继续".to_owned(),
                            });
                            run.free_plan = true;
                        } else if stopped.reason == "half-way" || stopped.reason == "off-path" {
                            run.events.push(NavigateEvent::Replan {
                                reason: stopped.detail,
                            });
                        } else {
                            let blocked =
                                run.blocked(stopped.detail, BlockedReason::WalkFailed, None);
                            return Ok(NavigateResult::Blocked(blocked));
                        }
                    }
                    WalkOutcome::Unknown(unknown) => {
                        let reason = unknown.reason;
                        let detail = run.record_walk_failure(
                            &format!("unknown:{}", unknown_reason_kind(&reason)),
                            unknown_text(&reason),
                            unknown.map_id,
                        );
                        let base = run.base(detail, unknown.map_id, unknown.cell);
                        return Ok(NavigateResult::Unknown(NavigateUnknown {
                            goal: base.goal,
                            map_id: base.map_id,
                            cell: base.cell,
                            detail: base.detail,
                            tally: base.tally,
                            events: base.events,
                            reason,
                            early: false,
                        }));
                    }
                }
            }
        }
    }
}

enum PlanKind {
    Planned(PlannedMove),
    Unreachable(UnreachableMove),
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex as StdMutex};

    use ffpr_data::query::{BuildIndexesExtras, ExportInput, StaticTables, build_indexes};
    use ffpr_data::{
        Cell, CellTuple, DoorOpenerDoor, DoorOpenerFlag, DoorOpenerNpc, GameDataSummary,
        NpcDoorOpener,
    };
    use ffpr_io::GameIO;
    use serde_json::{Value, json};
    use tokio_util::sync::CancellationToken;

    use super::{
        BattleStepResult, BlockedReason, BudgetKind, FightHook, MoveBudget, NavigateEvent,
        NavigateOptions, NavigateResult, StoryHook, WalkFailedEvent, WalkFailedHook, WalkTuning,
        navigate,
    };
    use crate::move_::session::create_move_session;
    use crate::story::{BattleScene, FreeScene, StoryOutcome};
    use crate::testing::move_maps::{make_map, move_game_data};
    use crate::testing::move_replies::entity;
    use crate::testing::npc_door_io::NpcDoorFakeIO;
    use crate::testing::walk_io::{FakeCollisionLayer, FakeWalkIO, FakeWalkReply, FakeWalkState};

    fn set_cell_at_last_path(state: &mut FakeWalkState, path: &[Cell]) {
        if let Some(last) = path.last() {
            state.cell = *last;
        }
    }

    fn arrived_reply(path_len: usize) -> Option<FakeWalkReply> {
        Some(FakeWalkReply {
            ok: Some(true),
            reason: Some(Some("arrived".to_owned())),
            index: Some(path_len as i64 - 1),
            ..FakeWalkReply::default()
        })
    }

    fn free_outcome(cell: Option<Cell>) -> StoryOutcome {
        StoryOutcome::Free {
            pages: 1,
            notes: Vec::new(),
            scene: FreeScene {
                state: Some("Player".to_owned()),
                map: 100,
                cell,
            },
        }
    }

    fn battle_outcome() -> StoryOutcome {
        StoryOutcome::Battle {
            pages: 1,
            notes: Vec::new(),
            scene: BattleScene {
                state: Some("Battle".to_owned()),
                map: Some(100),
                boss: false,
                not_escape: true,
                enemies: Vec::new(),
            },
        }
    }

    #[tokio::test]
    async fn a_blocked_step_is_cut_once_and_the_next_plan_walks_around_it() {
        let game = move_game_data();
        let cancel = CancellationToken::new();
        let io = FakeWalkIO::new();
        io.edit(|state| {
            state.layers = vec![FakeCollisionLayer::new("GroundCollision", &["000", "000"])];
        });
        let walks = Arc::new(AtomicUsize::new(0));
        let walks_handler = walks.clone();
        io.set_on_walk(move |path, state| {
            let walk = walks_handler.fetch_add(1, Ordering::SeqCst) + 1;
            if walk == 1 {
                return Some(FakeWalkReply {
                    ok: Some(false),
                    reason: Some(Some("blocked".to_owned())),
                    index: Some(0),
                    next: Some([1, 0]),
                    ..FakeWalkReply::default()
                });
            }
            set_cell_at_last_path(state, path);
            arrived_reply(path.len())
        });

        let result = navigate(&io, &cancel, [2, 0], NavigateOptions::new(&game))
            .await
            .expect("navigate");

        assert_eq!(result.kind(), "arrived");
        assert_eq!(io.walk_calls().len(), 2);
        let second = &io.walk_calls()[1].path;
        assert!(second.contains(&[0, 1]));
        assert!(!second.contains(&[1, 0]));
    }

    #[tokio::test]
    async fn a_belt_carry_is_kept_in_the_move_session_and_walking_resumes_from_its_landing() {
        let game = move_game_data();
        let cancel = CancellationToken::new();
        let io = FakeWalkIO::new();
        io.edit(|state| {
            state.layers = vec![FakeCollisionLayer::new(
                "GroundCollision",
                &["0000", "1110", "0000"],
            )];
            state.entities = vec![entity(json!({
                "active": true,
                "kind": "Event",
                "name": "测试流される床",
                "cell": [1, 0],
                "myLayer": 10,
            }))];
        });
        let walks = Arc::new(AtomicUsize::new(0));
        let walks_handler = walks.clone();
        io.set_on_walk(move |path, state| {
            let walk = walks_handler.fetch_add(1, Ordering::SeqCst) + 1;
            if walk == 1 {
                state.cell = [1, 2];
                return Some(FakeWalkReply {
                    ok: Some(false),
                    reason: Some(Some("off_path".to_owned())),
                    index: Some(1),
                    ..FakeWalkReply::default()
                });
            }
            set_cell_at_last_path(state, path);
            arrived_reply(path.len())
        });

        let result = navigate(&io, &cancel, [3, 0], NavigateOptions::new(&game))
            .await
            .expect("navigate");

        assert_eq!(result.kind(), "arrived");
        assert_eq!(io.walk_calls().len(), 2);
        let carried = result
            .events()
            .iter()
            .find_map(|event| match event {
                NavigateEvent::Carried { from, to, .. } => Some((*from, *to)),
                _ => None,
            })
            .expect("carried event");
        assert_eq!(carried, ([1, 0], [1, 2]));
    }

    #[tokio::test]
    async fn an_encounters_event_frame_is_waited_out_then_the_walk_continues() {
        let game = move_game_data();
        let cancel = CancellationToken::new();
        let io = FakeWalkIO::new();
        io.edit(|state| {
            state.layers = vec![FakeCollisionLayer::new("GroundCollision", &["0000"])];
        });
        let walks = Arc::new(AtomicUsize::new(0));
        let walks_handler = walks.clone();
        io.set_on_walk(move |path, state| {
            let walk = walks_handler.fetch_add(1, Ordering::SeqCst) + 1;
            if walk == 1 {
                state.state = Some("Event".to_owned());
                return Some(FakeWalkReply {
                    ok: Some(false),
                    reason: Some(Some("state:Event".to_owned())),
                    index: Some(1),
                    ..FakeWalkReply::default()
                });
            }
            set_cell_at_last_path(state, path);
            arrived_reply(path.len())
        });
        let reads = Arc::new(AtomicUsize::new(0));
        let reads_handler = reads.clone();
        io.set_on_pos(move |state| {
            if state.state.as_deref() == Some("Event") {
                let read = reads_handler.fetch_add(1, Ordering::SeqCst) + 1;
                if read >= 2 {
                    state.state = Some("Player".to_owned());
                }
            }
        });

        let result = navigate(&io, &cancel, [3, 0], NavigateOptions::new(&game))
            .await
            .expect("navigate");

        assert_eq!(result.kind(), "arrived");
        assert_eq!(io.walk_calls().len(), 2);
        assert!(io.keys().is_empty());
    }

    #[tokio::test]
    async fn a_story_choice_stops_the_move_and_is_not_answered_by_this_layer() {
        let game = move_game_data();
        let cancel = CancellationToken::new();
        let io = FakeWalkIO::new();
        io.edit(|state| {
            state.layers = vec![FakeCollisionLayer::new("GroundCollision", &["0000"])];
        });
        io.set_on_walk(|_, state| {
            state.state = Some("Message".to_owned());
            state.dialog = true;
            state.choice_open = true;
            state.choice_options = vec!["选项甲".to_owned(), "选项乙".to_owned()];
            Some(FakeWalkReply {
                ok: Some(false),
                reason: Some(Some("dialog".to_owned())),
                index: Some(0),
                ..FakeWalkReply::default()
            })
        });

        let result = navigate(&io, &cancel, [3, 0], NavigateOptions::new(&game))
            .await
            .expect("navigate");

        let NavigateResult::Interrupted(interrupted) = &result else {
            panic!("expected interrupted, got {result:?}");
        };
        assert_eq!(interrupted.stop, "choice");
        assert_eq!(
            interrupted
                .choice
                .as_ref()
                .map(|choice| choice.options.clone()),
            Some(vec!["选项甲".to_owned(), "选项乙".to_owned()])
        );
        assert!(io.keys().is_empty());
    }

    #[tokio::test]
    async fn a_dialog_opened_on_the_goal_cell_is_the_expected_arrival_not_a_story_interruption() {
        let game = move_game_data();
        let cancel = CancellationToken::new();
        let io = FakeWalkIO::new();
        io.edit(|state| {
            state.layers = vec![FakeCollisionLayer::new("GroundCollision", &["0000"])];
        });
        io.set_on_walk(|_, state| {
            state.cell = [3, 0];
            state.state = Some("Event".to_owned());
            state.dialog = true;
            Some(FakeWalkReply {
                ok: Some(false),
                reason: Some(Some("state:Event".to_owned())),
                index: Some(3),
                ..FakeWalkReply::default()
            })
        });
        let stories = Arc::new(AtomicUsize::new(0));
        let stories_hook = stories.clone();
        let io_hook = &io;
        let mut options = NavigateOptions::new(&game);
        options.story = Some(StoryHook::new(move || {
            stories_hook.fetch_add(1, Ordering::SeqCst);
            io_hook.edit(|state| {
                state.state = Some("Player".to_owned());
                state.dialog = false;
            });
            Box::pin(async move { Ok(free_outcome(Some([3, 0]))) })
        }));

        let result = navigate(&io, &cancel, [3, 0], options)
            .await
            .expect("navigate");

        let NavigateResult::Arrived(arrived) = &result else {
            panic!("expected arrived, got {result:?}");
        };
        assert_eq!(stories.load(Ordering::SeqCst), 1);
        assert_eq!(arrived.trigger_cell, Some([3, 0]));
        assert_eq!(arrived.tally.story_stops, 0);
    }

    #[tokio::test]
    async fn a_jump_on_the_planned_path_is_used_then_the_landing_is_replanned() {
        let game = move_game_data();
        let cancel = CancellationToken::new();
        let io = FakeWalkIO::new();
        io.edit(|state| {
            state.map_id = 104;
            state.layers = vec![FakeCollisionLayer::new("GroundCollision", &["010"])];
        });
        io.set_on_keys(|keys, state| {
            if keys.iter().any(|key| key == "Enter") {
                state.cell = [2, 0];
            }
        });

        let result = navigate(&io, &cancel, [2, 0], NavigateOptions::new(&game))
            .await
            .expect("navigate");

        assert_eq!(result.kind(), "arrived");
        assert!(result.events().iter().any(|event| event.kind() == "jumped"));
        assert_eq!(
            io.keys()[0],
            vec!["Right:60".to_owned(), "Enter".to_owned()]
        );
    }

    #[tokio::test]
    async fn a_counter_that_does_not_open_leaves_the_goal_blocked_not_magically_reached() {
        let game = move_game_data();
        let cancel = CancellationToken::new();
        let io = FakeWalkIO::new();
        io.edit(|state| {
            state.layers = vec![FakeCollisionLayer::new(
                "GroundCollision",
                &["010", "010", "010"],
            )];
            state.entities = vec![entity(json!({
                "active": true,
                "kind": "Collider",
                "name": "カウンター開閉",
                "cell": [1, 0],
            }))];
        });

        let result = navigate(&io, &cancel, [2, 0], NavigateOptions::new(&game))
            .await
            .expect("navigate");

        assert_eq!(result.kind(), "blocked");
        assert_eq!(
            io.keys()[0],
            vec!["Right:60".to_owned(), "Enter".to_owned()]
        );
    }

    #[tokio::test]
    async fn a_story_already_playing_wins_over_an_unreachable_plan() {
        let game = move_game_data();
        let cancel = CancellationToken::new();
        let io = FakeWalkIO::new();
        io.edit(|state| {
            state.layers = vec![FakeCollisionLayer::new(
                "GroundCollision",
                &["010", "111", "111"],
            )];
            state.state = Some("Event".to_owned());
            state.dialog = true;
            state.choice_open = true;
            state.choice_options = vec!["选项甲".to_owned(), "选项乙".to_owned()];
        });

        let result = navigate(&io, &cancel, [2, 0], NavigateOptions::new(&game))
            .await
            .expect("navigate");

        let NavigateResult::Interrupted(interrupted) = &result else {
            panic!("expected interrupted, got {result:?}");
        };
        assert_eq!(interrupted.stop, "choice");
        assert!(io.walk_calls().is_empty());
    }

    #[tokio::test]
    async fn a_real_map_change_ends_this_move_as_map_changed_not_as_a_wrong_arrival() {
        let game = move_game_data();
        let cancel = CancellationToken::new();
        let io = FakeWalkIO::new();
        io.edit(|state| {
            state.layers = vec![FakeCollisionLayer::new("GroundCollision", &["0000"])];
        });
        io.set_on_walk(|_, state| {
            state.map_id = 102;
            state.cell = [4, 4];
            Some(FakeWalkReply {
                ok: Some(false),
                reason: Some(Some("map_changed".to_owned())),
                index: Some(0),
                ..FakeWalkReply::default()
            })
        });

        let result = navigate(&io, &cancel, [3, 0], NavigateOptions::new(&game))
            .await
            .expect("navigate");

        let NavigateResult::MapChanged(changed) = &result else {
            panic!("expected map-changed, got {result:?}");
        };
        assert_eq!(changed.map_id, Some(102));
        assert_eq!(changed.from_map_id, 100);
    }

    #[tokio::test]
    async fn a_closed_counter_is_pressed_then_the_route_behind_it_is_planned_again() {
        let game = move_game_data();
        let cancel = CancellationToken::new();
        let io = FakeWalkIO::new();
        io.edit(|state| {
            state.layers = vec![FakeCollisionLayer::new(
                "GroundCollision",
                &["010", "010", "010"],
            )];
            state.entities = vec![entity(json!({
                "active": true,
                "kind": "Collider",
                "name": "カウンター開閉",
                "cell": [1, 0],
            }))];
        });
        io.set_on_keys(|keys, state| {
            if keys.iter().any(|key| key == "Enter") {
                state.layers = vec![FakeCollisionLayer::new(
                    "GroundCollision",
                    &["000", "010", "010"],
                )];
            }
        });

        let result = navigate(&io, &cancel, [2, 0], NavigateOptions::new(&game))
            .await
            .expect("navigate");

        assert_eq!(result.kind(), "arrived");
        assert_eq!(
            io.keys()[0],
            vec!["Right:60".to_owned(), "Enter".to_owned()]
        );
        assert_eq!(io.walk_calls().len(), 1);
    }

    #[tokio::test]
    async fn the_plan_budget_stops_a_walk_that_keeps_stopping_short_of_the_goal() {
        let game = move_game_data();
        let cancel = CancellationToken::new();
        let io = FakeWalkIO::new();
        io.edit(|state| {
            state.layers = vec![FakeCollisionLayer::new("GroundCollision", &["0000"])];
        });
        io.set_on_walk(|_, _| {
            Some(FakeWalkReply {
                ok: Some(true),
                reason: Some(Some("arrived".to_owned())),
                index: Some(0),
                ..FakeWalkReply::default()
            })
        });
        let mut options = NavigateOptions::new(&game);
        options.budget = Some(MoveBudget {
            max_plans: Some(1),
            ..MoveBudget::default()
        });

        let result = navigate(&io, &cancel, [3, 0], options)
            .await
            .expect("navigate");

        let NavigateResult::BudgetExhausted(budget) = &result else {
            panic!("expected budget-exhausted, got {result:?}");
        };
        assert_eq!(budget.budget, BudgetKind::Plans);
        assert_eq!(io.walk_calls().len(), 1);
    }

    #[tokio::test]
    async fn a_battle_met_on_the_way_is_fought_with_the_callers_hook_then_the_walk_continues() {
        let game = move_game_data();
        let cancel = CancellationToken::new();
        let io = FakeWalkIO::new();
        io.edit(|state| {
            state.layers = vec![FakeCollisionLayer::new("GroundCollision", &["0000"])];
        });
        let walks = Arc::new(AtomicUsize::new(0));
        let walks_handler = walks.clone();
        io.set_on_walk(move |path, state| {
            let walk = walks_handler.fetch_add(1, Ordering::SeqCst) + 1;
            if walk == 1 {
                state.state = Some("Battle".to_owned());
                state.battle = true;
                return Some(FakeWalkReply {
                    ok: Some(false),
                    reason: Some(Some("battle".to_owned())),
                    index: Some(0),
                    ..FakeWalkReply::default()
                });
            }
            set_cell_at_last_path(state, path);
            arrived_reply(path.len())
        });
        let fights = Arc::new(AtomicUsize::new(0));
        let fights_hook = fights.clone();
        let io_hook = &io;
        let mut options = NavigateOptions::new(&game);
        options.fight = Some(FightHook::new(move || {
            fights_hook.fetch_add(1, Ordering::SeqCst);
            io_hook.edit(|state| {
                state.state = Some("Player".to_owned());
                state.battle = false;
            });
            Box::pin(async move {
                Ok(BattleStepResult {
                    ok: true,
                    detail: "测试战斗结束".to_owned(),
                })
            })
        }));

        let result = navigate(&io, &cancel, [3, 0], options)
            .await
            .expect("navigate");

        assert_eq!(fights.load(Ordering::SeqCst), 1);
        assert_eq!(result.kind(), "arrived");
        assert!(result.events().iter().any(|event| event.kind() == "battle"));
    }

    #[tokio::test]
    async fn a_battle_on_a_step_events_cell_is_resumed_as_that_event_not_as_a_random_encounter() {
        let game = move_game_data();
        let cancel = CancellationToken::new();
        let io = FakeWalkIO::new();
        io.edit(|state| {
            state.layers = vec![FakeCollisionLayer::new("GroundCollision", &["0000"])];
        });
        let walks = Arc::new(AtomicUsize::new(0));
        let walks_handler = walks.clone();
        io.set_on_walk(move |path, state| {
            let walk = walks_handler.fetch_add(1, Ordering::SeqCst) + 1;
            if walk == 1 {
                state.state = Some("Battle".to_owned());
                state.battle = true;
                return Some(FakeWalkReply {
                    ok: Some(false),
                    reason: Some(Some("battle".to_owned())),
                    index: Some(1),
                    ..FakeWalkReply::default()
                });
            }
            set_cell_at_last_path(state, path);
            arrived_reply(path.len())
        });
        let fights = Arc::new(AtomicUsize::new(0));
        let fights_hook = fights.clone();
        let io_hook = &io;
        let step_cells = [[1, 0]];
        let mut options = NavigateOptions::new(&game);
        options.step_event_cells = Some(&step_cells);
        options.fight = Some(FightHook::new(move || {
            fights_hook.fetch_add(1, Ordering::SeqCst);
            io_hook.edit(|state| {
                state.state = Some("Player".to_owned());
                state.battle = false;
                state.cell = [2, 0];
            });
            Box::pin(async move {
                Ok(BattleStepResult {
                    ok: true,
                    detail: "测试剧情战结束".to_owned(),
                })
            })
        }));

        let result = navigate(&io, &cancel, [3, 0], options)
            .await
            .expect("navigate");

        assert_eq!(fights.load(Ordering::SeqCst), 1);
        assert_eq!(result.kind(), "arrived");
        assert!(result.events().iter().any(|event| event.kind() == "story"));
    }

    #[tokio::test]
    async fn a_walled_off_goal_is_blocked_not_unknown() {
        let game = move_game_data();
        let cancel = CancellationToken::new();
        let io = FakeWalkIO::new();
        io.edit(|state| {
            state.layers = vec![FakeCollisionLayer::new(
                "GroundCollision",
                &["010", "111", "111"],
            )];
        });

        let result = navigate(&io, &cancel, [2, 0], NavigateOptions::new(&game))
            .await
            .expect("navigate");

        let NavigateResult::Blocked(blocked) = &result else {
            panic!("expected blocked, got {result:?}");
        };
        assert_eq!(blocked.reason, BlockedReason::NoPath);
    }

    #[tokio::test]
    async fn unreadable_collision_is_unknown_never_a_claim_that_the_goal_is_disconnected() {
        let game = move_game_data();
        let cancel = CancellationToken::new();
        let io = FakeWalkIO::new();
        io.edit(|state| state.layers.clear());

        let result = navigate(&io, &cancel, [2, 0], NavigateOptions::new(&game))
            .await
            .expect("navigate");

        assert_eq!(result.kind(), "unknown");
        let value = serde_json::to_value(&result).expect("serialize result");
        assert_eq!(value["reason"]["kind"], json!("collision-unreadable"));
    }

    #[tokio::test]
    async fn an_npc_blocking_once_is_waited_for_then_the_same_route_goes_through() {
        let game = move_game_data();
        let cancel = CancellationToken::new();
        let io = FakeWalkIO::new();
        io.edit(|state| {
            state.layers = vec![FakeCollisionLayer::new("GroundCollision", &["000", "000"])];
            state.entities = vec![entity(json!({
                "active": true,
                "kind": "Npc",
                "name": "测试路人",
                "cell": [1, 0],
            }))];
        });
        let walks = Arc::new(AtomicUsize::new(0));
        let walks_handler = walks.clone();
        io.set_on_walk(move |path, state| {
            let walk = walks_handler.fetch_add(1, Ordering::SeqCst) + 1;
            if walk == 1 {
                return Some(FakeWalkReply {
                    ok: Some(false),
                    reason: Some(Some("blocked".to_owned())),
                    index: Some(0),
                    next: Some([1, 0]),
                    ..FakeWalkReply::default()
                });
            }
            set_cell_at_last_path(state, path);
            arrived_reply(path.len())
        });
        io.set_on_pos(|state| {
            if state.now() >= 2_500.0 {
                state.entities.clear();
            }
        });

        let result = navigate(&io, &cancel, [2, 0], NavigateOptions::new(&game))
            .await
            .expect("navigate");

        assert_eq!(result.kind(), "arrived");
        assert_eq!(io.walk_calls().len(), 2);
        let waits: Vec<_> = result
            .events()
            .iter()
            .filter_map(|event| match event {
                NavigateEvent::NpcWait { detail, .. } => Some(detail.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(waits.len(), 1);
        assert_eq!(waits[0], "等 NPC 走开(第 1/3 次)");
        assert!(io.now() >= 2_500.0);
    }

    #[tokio::test]
    async fn an_npc_that_never_moves_is_cut_as_a_temporary_block_after_three_waits() {
        let game = move_game_data();
        let cancel = CancellationToken::new();
        let io = FakeWalkIO::new();
        io.edit(|state| {
            state.layers = vec![FakeCollisionLayer::new(
                "GroundCollision",
                &["0000", "0000"],
            )];
            state.entities = vec![entity(json!({
                "active": true,
                "kind": "Npc",
                "name": "测试守卫",
                "cell": [1, 0],
            }))];
        });
        let mut session = create_move_session();
        let walks = Arc::new(AtomicUsize::new(0));
        let walks_handler = walks.clone();
        io.set_on_walk(move |path, state| {
            let walk = walks_handler.fetch_add(1, Ordering::SeqCst) + 1;
            if walk <= 4 {
                return Some(FakeWalkReply {
                    ok: Some(false),
                    reason: Some(Some("blocked".to_owned())),
                    index: Some(0),
                    next: Some([1, 0]),
                    ..FakeWalkReply::default()
                });
            }
            set_cell_at_last_path(state, path);
            arrived_reply(path.len())
        });
        let mut options = NavigateOptions::new(&game);
        options.session = Some(&mut session);

        let result = navigate(&io, &cancel, [3, 0], options)
            .await
            .expect("navigate");

        assert_eq!(result.kind(), "arrived");
        let waits: Vec<_> = result
            .events()
            .iter()
            .filter_map(|event| match event {
                NavigateEvent::NpcWait { detail, .. } => Some(detail.clone()),
                _ => None,
            })
            .collect();
        assert_eq!(
            waits,
            vec![
                "等 NPC 走开(第 1/3 次)".to_owned(),
                "等 NPC 走开(第 2/3 次)".to_owned(),
                "等 NPC 走开(第 3/3 次)".to_owned(),
            ]
        );
        assert_eq!(session.cuts.len(), 1);
        assert_eq!(
            session.cuts.first().map(|cut| (cut.from, cut.to)),
            Some(([0, 0], [1, 0]))
        );
        assert_eq!(io.walk_calls().len(), 5);
        assert!(io.walk_calls()[4].path.iter().any(|cell| cell[1] == 1));
    }

    fn entity_cell(entity: &Value) -> Option<Cell> {
        let pair = entity.get("cell")?.as_array()?;
        Some([pair.first()?.as_i64()?, pair.get(1)?.as_i64()?])
    }

    #[tokio::test]
    async fn each_new_stationary_npc_edge_allows_another_detour_until_a_route_is_found() {
        let game = move_game_data();
        let cancel = CancellationToken::new();
        let io = FakeWalkIO::new();
        io.edit(|state| {
            state.cell = [0, 1];
            state.layers = vec![FakeCollisionLayer::new(
                "GroundCollision",
                &["0000", "0000", "0000", "0000"],
            )];
            state.entities = vec![
                entity(
                    json!({"active": true, "kind": "Npc", "name": "测试守卫甲", "cell": [1, 1]}),
                ),
                entity(
                    json!({"active": true, "kind": "Npc", "name": "测试守卫乙", "cell": [2, 1]}),
                ),
                entity(
                    json!({"active": true, "kind": "Npc", "name": "测试守卫丙", "cell": [1, 2]}),
                ),
            ];
        });
        io.set_on_walk(|path, state| {
            let blocked = path.iter().enumerate().skip(1).find_map(|(index, cell)| {
                state
                    .entities
                    .iter()
                    .any(|entity| entity_cell(entity) == Some(*cell))
                    .then_some(index)
            });
            if let Some(index) = blocked
                && let Some(&next) = path.get(index)
            {
                if let Some(&previous) = path.get(index - 1) {
                    state.cell = previous;
                }
                return Some(FakeWalkReply {
                    ok: Some(false),
                    reason: Some(Some("blocked".to_owned())),
                    index: Some(index as i64 - 1),
                    next: Some(next),
                    ..FakeWalkReply::default()
                });
            }
            set_cell_at_last_path(state, path);
            arrived_reply(path.len())
        });
        let mut session = create_move_session();
        let mut options = NavigateOptions::new(&game);
        options.session = Some(&mut session);

        let result = navigate(&io, &cancel, [3, 1], options)
            .await
            .expect("navigate");

        assert_eq!(result.kind(), "arrived");
        assert_eq!(
            session.cuts.len(),
            2,
            "{}",
            json!({
                "paths": io.walk_calls().iter().map(|call| call.path.clone()).collect::<Vec<_>>(),
                "cuts": session.cuts.iter().map(|cut| (cut.from, cut.to)).collect::<Vec<_>>(),
            })
        );
        assert!(
            io.walk_calls()
                .last()
                .is_some_and(|call| call.path.iter().any(|cell| cell[1] == 2))
        );
    }

    #[tokio::test]
    async fn a_treasure_box_in_the_way_blocks_immediately_without_an_npc_wait() {
        let game = move_game_data();
        let cancel = CancellationToken::new();
        let io = FakeWalkIO::new();
        io.edit(|state| {
            state.layers = vec![FakeCollisionLayer::new(
                "GroundCollision",
                &["0000", "0000"],
            )];
            state.entities = vec![entity(json!({
                "active": true,
                "kind": "TresureBox",
                "name": "测试宝箱",
                "cell": [1, 0],
            }))];
        });
        let walks = Arc::new(AtomicUsize::new(0));
        let walks_handler = walks.clone();
        io.set_on_walk(move |path, state| {
            let walk = walks_handler.fetch_add(1, Ordering::SeqCst) + 1;
            if walk == 1 {
                return Some(FakeWalkReply {
                    ok: Some(false),
                    reason: Some(Some("blocked".to_owned())),
                    index: Some(0),
                    next: Some([1, 0]),
                    ..FakeWalkReply::default()
                });
            }
            set_cell_at_last_path(state, path);
            arrived_reply(path.len())
        });

        let result = navigate(&io, &cancel, [3, 0], NavigateOptions::new(&game))
            .await
            .expect("navigate");

        assert_eq!(result.kind(), "arrived");
        assert!(
            !result
                .events()
                .iter()
                .any(|event| event.kind() == "npc-wait")
        );
        assert_eq!(io.walk_calls().len(), 2);
        assert!(io.now() < 2_500.0);
    }

    #[tokio::test]
    async fn detouring_around_an_obstacle_directly_in_front_of_the_goal_tracks_path_steps_rather_than_straight_line_distance()
     {
        let game = move_game_data();
        let cancel = CancellationToken::new();
        let io = FakeWalkIO::new();
        io.edit(|state| {
            state.cell = [2, 3];
            state.layers = vec![FakeCollisionLayer::new(
                "GroundCollision",
                &["11111", "10001", "10101", "10001", "11111"],
            )];
        });
        io.set_on_walk(|path, state| {
            if let Some(step) = path.get(1) {
                state.cell = *step;
            }
            if state.cell == [2, 1] {
                return arrived_reply(path.len());
            }
            Some(FakeWalkReply {
                ok: Some(true),
                reason: Some(Some("arrived".to_owned())),
                index: Some(1),
                ..FakeWalkReply::default()
            })
        });
        let mut options = NavigateOptions::new(&game);
        options.budget = Some(MoveBudget {
            stall_limit: Some(2),
            ..MoveBudget::default()
        });

        let result = navigate(&io, &cancel, [2, 1], options)
            .await
            .expect("navigate");

        assert_eq!(result.kind(), "arrived", "{}", result.detail());
        assert_eq!(result.cell(), Some([2, 1]));
        assert_eq!(io.walk_calls().len(), 4);
        assert!(
            io.walk_calls()
                .iter()
                .all(|call| !call.path.contains(&[2, 2]))
        );
    }

    #[tokio::test]
    async fn discovering_an_unmapped_barrier_resets_best_path_distance_so_a_longer_detour_does_not_stall()
     {
        let game = move_game_data();
        let cancel = CancellationToken::new();
        let io = FakeWalkIO::new();
        io.edit(|state| {
            state.cell = [3, 2];
            state.layers = vec![FakeCollisionLayer::new(
                "GroundCollision",
                &["0000000", "0110111", "0000000"],
            )];
        });
        io.set_on_walk(|path, state| {
            let Some(next) = path.get(1).copied() else {
                return arrived_reply(path.len());
            };
            if next == [3, 1] {
                return Some(FakeWalkReply {
                    ok: Some(false),
                    reason: Some(Some("blocked".to_owned())),
                    index: Some(0),
                    next: Some(next),
                    ..FakeWalkReply::default()
                });
            }
            state.cell = next;
            if state.cell == [3, 0] {
                return arrived_reply(path.len());
            }
            Some(FakeWalkReply {
                ok: Some(true),
                reason: Some(Some("arrived".to_owned())),
                index: Some(1),
                ..FakeWalkReply::default()
            })
        });
        let mut options = NavigateOptions::new(&game);
        options.budget = Some(MoveBudget {
            max_plans: Some(12),
            stall_limit: Some(2),
            ..MoveBudget::default()
        });

        let result = navigate(&io, &cancel, [3, 0], options)
            .await
            .expect("navigate");

        assert_eq!(result.kind(), "arrived", "{}", result.detail());
        assert_eq!(result.cell(), Some([3, 0]));
        assert_eq!(io.walk_calls().len(), 9);
    }

    #[tokio::test]
    async fn an_unexpectedly_blocking_event_cell_is_cut_after_event_try_count_refusals_and_detoured_around()
     {
        let game = move_game_data();
        let cancel = CancellationToken::new();
        let io = FakeWalkIO::new();
        io.edit(|state| {
            state.cell = [2, 3];
            state.layers = vec![FakeCollisionLayer::new(
                "GroundCollision",
                &["11111", "10001", "10001", "10001", "11111"],
            )];
            state.entities = vec![entity(json!({
                "active": true,
                "kind": "Event",
                "id": 99,
                "name": "意外挡路事件",
                "cell": [2, 2],
            }))];
        });
        io.set_on_walk(|path, state| {
            if let Some(index) = path
                .iter()
                .enumerate()
                .position(|(index, cell)| index > 0 && *cell == [2, 2])
            {
                if let Some(&before) = path.get(index - 1) {
                    state.cell = before;
                }
                return Some(FakeWalkReply {
                    ok: Some(false),
                    reason: Some(Some("blocked".to_owned())),
                    index: Some(index as i64 - 1),
                    next: Some([2, 2]),
                    ..FakeWalkReply::default()
                });
            }
            set_cell_at_last_path(state, path);
            arrived_reply(path.len())
        });
        let mut options = NavigateOptions::new(&game);
        options.budget = Some(MoveBudget {
            event_try_count: Some(2),
            event_try_wait_ms: Some(0),
            ..MoveBudget::default()
        });

        let result = navigate(&io, &cancel, [2, 1], options)
            .await
            .expect("navigate");

        assert_eq!(result.kind(), "arrived", "{}", result.detail());
        assert_eq!(result.cell(), Some([2, 1]));
        assert_eq!(
            io.walk_calls().len(),
            5,
            "{}",
            json!(
                io.walk_calls()
                    .iter()
                    .map(|call| call.path.clone())
                    .collect::<Vec<_>>()
            )
        );
        assert!(
            io.walk_calls()
                .last()
                .is_some_and(|call| !call.path.contains(&[2, 2]))
        );
    }

    #[tokio::test]
    async fn a_failed_walk_records_one_walk_failed_event_with_the_last_planned_route_and_every_walkpath_reply()
     {
        let game = move_game_data();
        let cancel = CancellationToken::new();
        let io = FakeWalkIO::new();
        io.edit(|state| {
            state.cell = [0, 0];
            state.layers = vec![FakeCollisionLayer::new("GroundCollision", &["0000"])];
        });
        let calls = Arc::new(AtomicUsize::new(0));
        let calls_handler = calls.clone();
        io.set_on_walk(move |_, state| {
            calls_handler.fetch_add(1, Ordering::SeqCst);
            state.cell = [1, 0];
            Some(FakeWalkReply {
                ok: Some(true),
                reason: Some(Some("arrived".to_owned())),
                index: Some(1),
                ..FakeWalkReply::default()
            })
        });
        let hooked: Arc<StdMutex<Vec<WalkFailedEvent>>> = Arc::new(StdMutex::new(Vec::new()));
        let hooked_handler = hooked.clone();
        let mut options = NavigateOptions::new(&game);
        options.budget = Some(MoveBudget {
            max_plans: Some(2),
            ..MoveBudget::default()
        });
        options.on_walk_failed = Some(WalkFailedHook::new(move |event| {
            hooked_handler
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(event.clone());
        }));

        let result = navigate(&io, &cancel, [3, 0], options)
            .await
            .expect("navigate");

        assert_eq!(result.kind(), "budget-exhausted");
        let failed_events: Vec<_> = result
            .events()
            .iter()
            .filter_map(|event| match event {
                NavigateEvent::WalkFailed(trace) => Some(trace),
                _ => None,
            })
            .collect();
        assert_eq!(failed_events.len(), 1);
        let trace = failed_events[0];
        assert_eq!(trace.last_route, vec![[1, 0], [2, 0], [3, 0]]);
        assert_eq!(trace.attempts.len(), 2);
        assert_eq!(trace.attempts[0].target, Some([3, 0]));
        assert_eq!(trace.attempts[0].reply_cell, Some([1, 0]));
        assert_eq!(trace.attempts[1].target, Some([3, 0]));
        assert_eq!(trace.attempts[1].reply_cell, Some([1, 0]));
        assert_eq!(
            hooked
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .len(),
            1
        );
        assert!(result.detail().contains("最后规划路线:"));
        assert!(result.detail().contains("walkpath(2次)"));
    }

    #[tokio::test]
    async fn a_battle_taking_100_seconds_while_walking_takes_30_does_not_stop_at_the_120_second_budget()
     {
        let game = move_game_data();
        let cancel = CancellationToken::new();
        let io = FakeWalkIO::new();
        io.edit(|state| {
            state.layers = vec![FakeCollisionLayer::new("GroundCollision", &["0000"])];
        });
        let walks = Arc::new(AtomicUsize::new(0));
        let walks_handler = walks.clone();
        io.set_on_walk(move |path, state| {
            let walk = walks_handler.fetch_add(1, Ordering::SeqCst) + 1;
            if walk == 1 {
                state.advance(30_000.0);
                state.state = Some("Battle".to_owned());
                state.battle = true;
                return Some(FakeWalkReply {
                    ok: Some(false),
                    reason: Some(Some("battle".to_owned())),
                    index: Some(0),
                    ..FakeWalkReply::default()
                });
            }
            set_cell_at_last_path(state, path);
            arrived_reply(path.len())
        });
        let io_hook = &io;
        let mut options = NavigateOptions::new(&game);
        options.fight = Some(FightHook::new(move || {
            io_hook.advance(100_000.0);
            io_hook.edit(|state| {
                state.state = Some("Player".to_owned());
                state.battle = false;
            });
            Box::pin(async {
                Ok(BattleStepResult {
                    ok: true,
                    detail: "测试长战斗结束".to_owned(),
                })
            })
        }));

        let result = navigate(&io, &cancel, [3, 0], options)
            .await
            .expect("navigate");

        assert_eq!(result.kind(), "arrived");
        assert_eq!(walks.load(Ordering::SeqCst), 2);
        assert!(io.now() >= 130_000.0);
        assert_eq!(result.tally().elapsed_ms, io.now());
    }

    #[tokio::test]
    async fn a_mid_walk_story_taking_100_seconds_while_walking_takes_30_does_not_stop_at_the_120_second_budget()
     {
        let game = move_game_data();
        let cancel = CancellationToken::new();
        let io = FakeWalkIO::new();
        io.edit(|state| {
            state.layers = vec![FakeCollisionLayer::new("GroundCollision", &["0000"])];
        });
        let walks = Arc::new(AtomicUsize::new(0));
        let walks_handler = walks.clone();
        io.set_on_walk(move |path, state| {
            let walk = walks_handler.fetch_add(1, Ordering::SeqCst) + 1;
            if walk == 1 {
                state.advance(30_000.0);
                state.state = Some("Message".to_owned());
                state.dialog = true;
                return Some(FakeWalkReply {
                    ok: Some(false),
                    reason: Some(Some("dialog".to_owned())),
                    index: Some(0),
                    ..FakeWalkReply::default()
                });
            }
            set_cell_at_last_path(state, path);
            arrived_reply(path.len())
        });
        let io_hook = &io;
        let mut options = NavigateOptions::new(&game);
        options.walk = WalkTuning {
            event_wait_ms: Some(0),
            ..WalkTuning::default()
        };
        options.story = Some(StoryHook::new(move || {
            io_hook.advance(100_000.0);
            io_hook.edit(|state| {
                state.state = Some("Player".to_owned());
                state.dialog = false;
            });
            Box::pin(async move { Ok(free_outcome(Some([0, 0]))) })
        }));

        let result = navigate(&io, &cancel, [3, 0], options)
            .await
            .expect("navigate");

        assert_eq!(result.kind(), "arrived");
        assert_eq!(walks.load(Ordering::SeqCst), 2);
        assert!(io.now() >= 130_000.0);
    }

    #[tokio::test]
    async fn a_real_walk_over_120_seconds_still_stops_and_reports_walk_battle_and_story_times_separately()
     {
        let game = move_game_data();
        let cancel = CancellationToken::new();
        let io = FakeWalkIO::new();
        io.edit(|state| {
            state.layers = vec![FakeCollisionLayer::new("GroundCollision", &["0000"])];
        });
        let walks = Arc::new(AtomicUsize::new(0));
        let walks_handler = walks.clone();
        io.set_on_walk(move |_, state| {
            let walk = walks_handler.fetch_add(1, Ordering::SeqCst) + 1;
            if walk == 1 {
                state.advance(110_000.0);
                state.state = Some("Message".to_owned());
                state.dialog = true;
                return Some(FakeWalkReply {
                    ok: Some(false),
                    reason: Some(Some("dialog".to_owned())),
                    index: Some(0),
                    ..FakeWalkReply::default()
                });
            }
            state.advance(20_000.0);
            state.state = Some("Battle".to_owned());
            state.battle = true;
            Some(FakeWalkReply {
                ok: Some(false),
                reason: Some(Some("battle".to_owned())),
                index: Some(0),
                ..FakeWalkReply::default()
            })
        });
        let io_story = &io;
        let io_fight = &io;
        let mut options = NavigateOptions::new(&game);
        options.walk = WalkTuning {
            event_wait_ms: Some(0),
            ..WalkTuning::default()
        };
        options.story = Some(StoryHook::new(move || {
            io_story.advance(5_000.0);
            io_story.edit(|state| {
                state.state = Some("Player".to_owned());
                state.dialog = false;
            });
            Box::pin(async move { Ok(free_outcome(Some([0, 0]))) })
        }));
        options.fight = Some(FightHook::new(move || {
            io_fight.advance(10_000.0);
            io_fight.edit(|state| {
                state.state = Some("Player".to_owned());
                state.battle = false;
            });
            Box::pin(async {
                Ok(BattleStepResult {
                    ok: true,
                    detail: "测试战斗结束".to_owned(),
                })
            })
        }));

        let result = navigate(&io, &cancel, [3, 0], options)
            .await
            .expect("navigate");

        let NavigateResult::BudgetExhausted(budget) = &result else {
            panic!("expected budget-exhausted, got {result:?}");
        };
        assert_eq!(budget.budget, BudgetKind::Time);
        let detail = result.detail();
        assert!(
            detail.contains("不含战斗 10 秒、剧情 5 秒"),
            "detail: {detail}"
        );
        let walked_ms = result.tally().elapsed_ms - 15_000.0;
        let expected_walked = ffpr_data::shared::format_js_number(
            ffpr_data::shared::js_round(walked_ms / 100.0) / 10.0,
        );
        assert!(
            detail.contains(&format!("走了 {expected_walked} 秒")),
            "detail: {detail}, expected walked {expected_walked}"
        );
        assert!(detail.contains("这张地图的 120 秒上限"), "detail: {detail}");
        assert_eq!(walks.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn a_story_battle_and_the_remaining_story_are_not_counted_as_walking_time() {
        let game = move_game_data();
        let cancel = CancellationToken::new();
        let io = FakeWalkIO::new();
        io.edit(|state| {
            state.layers = vec![FakeCollisionLayer::new("GroundCollision", &["0000"])];
        });
        let walks = Arc::new(AtomicUsize::new(0));
        let walks_handler = walks.clone();
        io.set_on_walk(move |path, state| {
            let walk = walks_handler.fetch_add(1, Ordering::SeqCst) + 1;
            if walk == 1 {
                state.advance(30_000.0);
                state.state = Some("Message".to_owned());
                state.dialog = true;
                return Some(FakeWalkReply {
                    ok: Some(false),
                    reason: Some(Some("dialog".to_owned())),
                    index: Some(0),
                    ..FakeWalkReply::default()
                });
            }
            set_cell_at_last_path(state, path);
            arrived_reply(path.len())
        });
        let stories = Arc::new(AtomicUsize::new(0));
        let stories_hook = stories.clone();
        let io_story = &io;
        let fights = Arc::new(AtomicUsize::new(0));
        let fights_hook = fights.clone();
        let io_fight = &io;
        let mut options = NavigateOptions::new(&game);
        options.walk = WalkTuning {
            event_wait_ms: Some(0),
            ..WalkTuning::default()
        };
        options.story = Some(StoryHook::new(move || {
            let story = stories_hook.fetch_add(1, Ordering::SeqCst) + 1;
            io_story.advance(if story == 1 { 100_000.0 } else { 10_000.0 });
            if story == 1 {
                io_story.edit(|state| {
                    state.state = Some("Battle".to_owned());
                    state.battle = true;
                });
                Box::pin(async move { Ok(battle_outcome()) })
            } else {
                io_story.edit(|state| {
                    state.state = Some("Player".to_owned());
                    state.dialog = false;
                });
                Box::pin(async move { Ok(free_outcome(Some([0, 0]))) })
            }
        }));
        options.fight = Some(FightHook::new(move || {
            fights_hook.fetch_add(1, Ordering::SeqCst);
            io_fight.advance(100_000.0);
            io_fight.edit(|state| {
                state.state = Some("Player".to_owned());
                state.battle = false;
            });
            Box::pin(async {
                Ok(BattleStepResult {
                    ok: true,
                    detail: "测试剧情战斗结束".to_owned(),
                })
            })
        }));

        let result = navigate(&io, &cancel, [3, 0], options)
            .await
            .expect("navigate");

        assert_eq!(result.kind(), "arrived");
        assert_eq!(stories.load(Ordering::SeqCst), 2);
        assert_eq!(fights.load(Ordering::SeqCst), 1);
        assert_eq!(walks.load(Ordering::SeqCst), 2);
    }

    const ALCOVE_ROWS: [&str; 6] = [
        "11111111", "10000001", "11111001", "10000001", "10000001", "11111111",
    ];

    fn make_opener(
        door_entity_id: i64,
        door_cell: CellTuple,
        door_name: &str,
        choice_index: Option<i64>,
        choice_count: Option<i64>,
    ) -> NpcDoorOpener {
        NpcDoorOpener {
            map_id: 200,
            door: DoorOpenerDoor {
                entity_id: door_entity_id,
                cell: door_cell,
                name: door_name.to_owned(),
            },
            npc: DoorOpenerNpc {
                entity_id: 8,
                cell: [2, 1],
                name: "测试柜台员".to_owned(),
                file: "entity_default.json".to_owned(),
                accept_action_direction: Some(Some(15)),
            },
            script_id: 901,
            script_name: "sc_npc_test_gate".to_owned(),
            choice_index,
            choice_count,
            sets_flags: vec![DoorOpenerFlag {
                flag: "ScenarioFlag3".to_owned(),
                index: 1,
            }],
        }
    }

    fn alcove_game_data(openers: Vec<NpcDoorOpener>) -> ffpr_data::GameData {
        let map = make_map(
            200,
            json!({
                "width": 8,
                "height": 6,
                "solids": [
                    {
                        "entityId": 40,
                        "cell": [4, 3],
                        "name": "测试柜台门上",
                        "objectType": 5,
                        "scriptId": 0,
                        "file": "entity_default.json",
                        "layer": "entity_default",
                    },
                    {
                        "entityId": 41,
                        "cell": [4, 4],
                        "name": "测试柜台门下",
                        "objectType": 5,
                        "scriptId": 0,
                        "file": "entity_default.json",
                        "layer": "entity_default",
                    },
                ],
                "chests": [
                    {
                        "cell": [6, 1],
                        "name": "测试宝箱",
                        "file": "entity_default.json",
                        "entityId": 60,
                        "flagId": 50,
                        "content": "测试药水",
                        "contentId": 1,
                        "count": 1,
                        "hidden": false,
                    },
                ],
            }),
        );
        build_indexes(
            "ff5",
            ExportInput {
                maps: vec![map],
                items: Vec::new(),
                characters: None,
                summary: GameDataSummary {
                    game: "ff5".to_owned(),
                    maps: 1,
                },
            },
            StaticTables::default(),
            BuildIndexesExtras {
                npc_door_openers: openers,
                ..BuildIndexesExtras::default()
            },
        )
    }

    fn setup_alcove_io() -> NpcDoorFakeIO {
        let io = NpcDoorFakeIO::new();
        io.edit(|state| {
            state.map_id = 200;
            state.cell = [2, 4];
            state.layers = vec![FakeCollisionLayer::new(
                "GroundCollision",
                &ALCOVE_ROWS,
            )];
            state.entities = vec![
                entity(json!({"id": 8, "active": true, "kind": "Npc", "name": "测试柜台员", "cell": [2, 1]})),
                entity(json!({"id": 9, "active": true, "kind": "RelayInteraction", "name": "RelayInteraction", "cell": [2, 2]})),
                entity(json!({"id": 40, "active": true, "kind": "DefaultEntity", "name": "测试柜台门上", "cell": [4, 3]})),
                entity(json!({"id": 41, "active": true, "kind": "DefaultEntity", "name": "测试柜台门下", "cell": [4, 4]})),
                entity(json!({"id": 60, "active": true, "kind": "TreasureBox", "name": "测试宝箱", "cell": [6, 1], "opened": false})),
            ];
        });
        io
    }

    fn set_entities_active(state: &mut FakeWalkState, ids: &[i64], active: bool) {
        for entity in &mut state.entities {
            let id = entity.get("id").and_then(Value::as_i64);
            if id.is_some_and(|id| ids.contains(&id))
                && let Some(object) = entity.as_object_mut()
            {
                object.insert("active".to_owned(), json!(active));
            }
        }
    }

    #[tokio::test]
    async fn an_npc_scripted_door_talks_across_the_counter_and_selects_the_data_choice_before_replanning()
     {
        let data = alcove_game_data(vec![
            make_opener(40, [4, 3], "测试柜台门上", Some(0), Some(2)),
            make_opener(41, [4, 4], "测试柜台门下", Some(0), Some(2)),
        ]);
        let cancel = CancellationToken::new();
        let io = setup_alcove_io();
        let confirms: Arc<StdMutex<Vec<(Cell, String)>>> = Arc::new(StdMutex::new(Vec::new()));
        let confirms_handler = confirms.clone();
        io.set_on_confirm_at(move |cell, dir, state| {
            confirms_handler
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push((cell, dir.to_owned()));
            if cell == [2, 3] && dir == "Up" {
                state.state = Some("Message".to_owned());
                state.dialog = true;
                state.dialog_lines = vec!["请问要进去吗？".to_owned()];
                state.choice_open = true;
                state.choice_options = vec!["继续".to_owned(), "离开".to_owned()];
                state.choice_cursor = Some(0);
            }
        });
        let chosen_indices = Arc::new(StdMutex::new(Vec::new()));
        let chosen_handler = chosen_indices.clone();
        io.set_on_choice_confirm(move |index, state| {
            chosen_handler
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(index);
            if index == 0 {
                set_entities_active(state, &[40, 41], false);
                state.dialog = true;
                state.dialog_lines = vec!["请进。".to_owned()];
            }
        });
        let logs: Arc<StdMutex<Vec<String>>> = Arc::new(StdMutex::new(Vec::new()));
        let logs_handler = logs.clone();
        let mut options = NavigateOptions::new(&data);
        options.say = Some(super::SayHook::new(move |line| {
            logs_handler
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(line.to_owned());
        }));

        let result = navigate(&io, &cancel, [6, 1], options)
            .await
            .expect("navigate");

        assert_eq!(result.kind(), "arrived");
        assert_eq!(result.cell(), Some([6, 1]));
        assert_eq!(
            *confirms
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
            vec![([2, 3], "Up".to_owned())]
        );
        assert_eq!(
            *chosen_indices
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
            vec![0]
        );
        let opened = result
            .events()
            .iter()
            .find_map(|event| match event {
                NavigateEvent::NpcDoorOpened(event) => Some(event),
                _ => None,
            })
            .expect("npc-door-opened event");
        assert_eq!(opened.npc.entity_id, 8);
        assert_eq!(opened.choice_index, Some(0));
        assert_eq!(opened.choice_text.as_deref(), Some("继续"));
        assert!(opened.detail.contains("测试柜台门"));
        assert!(opened.detail.contains("测试柜台员"));
        assert!(opened.detail.contains("第 0 项「继续」"));
        assert!(
            logs.lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .iter()
                .any(|line| line.contains("测试柜台门")
                    && line.contains("测试柜台员")
                    && line.contains("第 0 项「继续」"))
        );
    }

    #[tokio::test]
    async fn a_null_choice_index_with_no_choice_dialog_opens_the_door_and_replans_to_the_goal() {
        let data = alcove_game_data(vec![
            make_opener(40, [4, 3], "测试柜台门上", None, None),
            make_opener(41, [4, 4], "测试柜台门下", None, None),
        ]);
        let cancel = CancellationToken::new();
        let io = setup_alcove_io();
        io.set_on_confirm_at(|cell, dir, state| {
            if cell == [2, 3] && dir == "Up" {
                state.state = Some("Message".to_owned());
                state.dialog = true;
                state.dialog_lines = vec!["这就开门。".to_owned()];
                set_entities_active(state, &[40, 41], false);
            }
        });

        let result = navigate(&io, &cancel, [6, 1], NavigateOptions::new(&data))
            .await
            .expect("navigate");

        assert_eq!(result.kind(), "arrived");
        assert_eq!(result.cell(), Some([6, 1]));
        let opened = result
            .events()
            .iter()
            .find_map(|event| match event {
                NavigateEvent::NpcDoorOpened(event) => Some(event),
                _ => None,
            })
            .expect("npc-door-opened event");
        assert_eq!(opened.choice_index, None);
    }

    #[tokio::test]
    async fn a_null_choice_index_that_shows_a_choice_stops_without_selecting() {
        let data = alcove_game_data(vec![
            make_opener(40, [4, 3], "测试柜台上门", None, None),
            make_opener(41, [4, 4], "测试柜台门下", None, None),
        ]);
        let cancel = CancellationToken::new();
        let io = setup_alcove_io();
        let picked = Arc::new(AtomicBool::new(false));
        let picked_handler = picked.clone();
        io.set_on_confirm_at(|cell, dir, state| {
            if cell == [2, 3] && dir == "Up" {
                state.state = Some("Message".to_owned());
                state.dialog = true;
                state.choice_open = true;
                state.choice_options = vec!["是".to_owned(), "否".to_owned()];
                state.choice_cursor = Some(0);
            }
        });
        io.set_on_choice_confirm(move |_, _| {
            picked_handler.store(true, Ordering::SeqCst);
        });

        let result = navigate(&io, &cancel, [6, 1], NavigateOptions::new(&data))
            .await
            .expect("navigate");

        let NavigateResult::Interrupted(interrupted) = &result else {
            panic!("expected interrupted, got {result:?}");
        };
        assert_eq!(interrupted.stop, "choice");
        assert_eq!(
            interrupted
                .choice
                .as_ref()
                .map(|choice| choice.options.clone()),
            Some(vec!["是".to_owned(), "否".to_owned()])
        );
        assert!(!picked.load(Ordering::SeqCst));
        assert!(io.state().choice_open);
    }

    #[tokio::test]
    async fn a_script_choice_count_mismatch_stops_without_selecting() {
        let data = alcove_game_data(vec![
            make_opener(40, [4, 3], "测试柜台门上", Some(0), Some(2)),
            make_opener(41, [4, 4], "测试柜台门下", Some(0), Some(2)),
        ]);
        let cancel = CancellationToken::new();
        let io = setup_alcove_io();
        let picked = Arc::new(AtomicBool::new(false));
        let picked_handler = picked.clone();
        io.set_on_confirm_at(|cell, dir, state| {
            if cell == [2, 3] && dir == "Up" {
                state.state = Some("Message".to_owned());
                state.dialog = true;
                state.choice_open = true;
                state.choice_options = vec!["甲".to_owned(), "乙".to_owned(), "丙".to_owned()];
                state.choice_cursor = Some(0);
            }
        });
        io.set_on_choice_confirm(move |_, _| {
            picked_handler.store(true, Ordering::SeqCst);
        });

        let result = navigate(&io, &cancel, [6, 1], NavigateOptions::new(&data))
            .await
            .expect("navigate");

        let NavigateResult::Interrupted(interrupted) = &result else {
            panic!("expected interrupted, got {result:?}");
        };
        assert_eq!(interrupted.stop, "choice");
        assert!(interrupted.detail.contains("对不上"));
        assert!(!picked.load(Ordering::SeqCst));
        assert!(io.state().choice_open);
    }

    #[tokio::test]
    async fn each_door_is_tried_only_once_per_move_and_falls_back_to_no_blind_counter_press() {
        let data = alcove_game_data(vec![
            make_opener(40, [4, 3], "测试柜台门上", Some(0), Some(2)),
            make_opener(41, [4, 4], "测试柜台门下", Some(0), Some(2)),
        ]);
        let cancel = CancellationToken::new();
        let io = setup_alcove_io();
        io.edit(|state| {
            for entity in &mut state.entities {
                let id = entity.get("id").and_then(Value::as_i64);
                let is_target = id == Some(40) || id == Some(41);
                if is_target && let Some(object) = entity.as_object_mut() {
                    object.insert("kind".to_owned(), json!("Collider"));
                    object.insert("name".to_owned(), json!("カウンター開閉"));
                }
            }
        });
        let confirms: Arc<StdMutex<Vec<(Cell, String)>>> = Arc::new(StdMutex::new(Vec::new()));
        let confirms_handler = confirms.clone();
        io.set_on_confirm_at(move |cell, dir, state| {
            confirms_handler
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push((cell, dir.to_owned()));
            if cell == [2, 3] && dir == "Up" {
                state.state = Some("Message".to_owned());
                state.dialog = true;
                state.choice_open = true;
                state.choice_options = vec!["继续".to_owned(), "离开".to_owned()];
                state.choice_cursor = Some(0);
            }
        });
        io.set_on_choice_confirm(|_, state| {
            state.dialog = true;
        });

        let result = navigate(&io, &cancel, [6, 1], NavigateOptions::new(&data))
            .await
            .expect("navigate");

        assert_eq!(result.kind(), "blocked");
        assert_eq!(
            *confirms
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
            vec![([2, 3], "Up".to_owned())]
        );
    }

    #[tokio::test]
    async fn a_counter_without_an_opener_npc_still_uses_the_legacy_stand_and_press() {
        let cancel = CancellationToken::new();
        let io = FakeWalkIO::new();
        io.edit(|state| {
            state.layers = vec![FakeCollisionLayer::new(
                "GroundCollision",
                &["010", "010", "010"],
            )];
            state.entities = vec![entity(json!({
                "active": true,
                "kind": "Collider",
                "name": "カウンター開閉",
                "cell": [1, 0],
            }))];
        });
        io.set_on_keys(|keys, state| {
            if keys.iter().any(|key| key == "Enter") {
                state.layers = vec![FakeCollisionLayer::new(
                    "GroundCollision",
                    &["000", "010", "010"],
                )];
            }
        });

        let result = navigate(
            &io,
            &cancel,
            [2, 0],
            NavigateOptions::new(&move_game_data()),
        )
        .await
        .expect("navigate");

        assert_eq!(result.kind(), "arrived");
        assert_eq!(
            io.keys()[0],
            vec!["Right:60".to_owned(), "Enter".to_owned()]
        );
    }

    #[test]
    fn navigate_results_serialize_with_ts_json_shapes() {
        let result = NavigateResult::Blocked(super::NavigateBlocked {
            goal: [2, 0],
            map_id: Some(100),
            cell: Some([1, 0]),
            detail: "挡住".to_owned(),
            tally: super::NavigateTally {
                plans: 1,
                turns: 2,
                elapsed_ms: 130_000.0,
                carries: 0,
                story_stops: 0,
                fight_paused_ms: 0.0,
                story_paused_ms: 0.0,
                story_map_stops: 0,
            },
            events: vec![NavigateEvent::Replan {
                reason: "继续".to_owned(),
            }],
            next: None,
            reason: BlockedReason::NoPath,
        });
        let text = serde_json::to_string(&result).expect("serialize result");
        assert_eq!(
            text,
            r#"{"goal":[2,0],"mapId":100,"cell":[1,0],"detail":"挡住","tally":{"plans":1,"turns":2,"elapsedMs":130000,"carries":0,"storyStops":0,"fightPausedMs":0,"storyPausedMs":0,"storyMapStops":0},"events":[{"kind":"replan","reason":"继续"}],"kind":"blocked","next":null,"reason":"no-path"}"#
        );
    }
}
