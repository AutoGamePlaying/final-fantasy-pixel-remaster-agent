//! Cross-map travel types (`docs/game-split.md` §1 `travelMaxHops`/`travelMaxMinutes`, §2.2
//! `goCell`/`isExitCell`/`worldEntrance`/`planTravelOptions`, §3.2 `skills/travel.ts`, §4
//! `skills/travel` and §5 task H). Static connectivity always comes from data; only the
//! observations of one trip are mutable.
//!
//! Corresponds to TypeScript `src/skills/travel/types.ts`.

use std::sync::{Arc, Mutex, PoisonError};

use ffpr_data::{Cell, FlagState, GameData, ScriptMapEdge, WorldMode};
use ffpr_io::{GameClientError, GameIO, GameIoError, ReplyError, Vehicle};
use serde::{Deserialize, Serialize, Serializer};
use thiserror::Error;
use tokio_util::sync::CancellationToken;

use crate::battle::fight::BattleHooks;
use crate::interact::{InteractError, InteractHandoff};
use crate::move_::{
    BoxFuture, FightHook, MoveError, MoveSession, NavigateError, NavigateOptions, NavigateResult,
    RideOutcome, SayHook, StoryHook,
};
use crate::story::StoryChoice;

/// The old `travelMaxHops` default: a route longer than this is not a maze any more.
pub const DEFAULT_TRAVEL_MAX_HOPS: i64 = 12;
/// The old `travelMaxMinutes` default: one map-travel call's wall-clock budget.
pub const DEFAULT_TRAVEL_MAX_MINUTES: f64 = 10.0;
/// 11-24 live (task 99): max mid-walk event-map cutscenes (e.g. map 578 camp scene) settled and
/// replanned within one travel trip before failing explicitly.
pub const DEFAULT_TRAVEL_MAX_STORY_REDIRECTS: i64 = 3;

/// One explicit default, instead of the old Game fields.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TravelLimits {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_hops: Option<i64>,
    #[serde(
        skip_serializing_if = "Option::is_none",
        serialize_with = "serialize_option_js_f64"
    )]
    pub max_minutes: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_story_redirects: Option<i64>,
}

/// One explicit default, matching TypeScript `DEFAULT_TRAVEL_LIMITS`.
pub const DEFAULT_TRAVEL_LIMITS: TravelLimits = TravelLimits {
    max_hops: Some(DEFAULT_TRAVEL_MAX_HOPS),
    max_minutes: Some(DEFAULT_TRAVEL_MAX_MINUTES),
    max_story_redirects: Some(DEFAULT_TRAVEL_MAX_STORY_REDIRECTS),
};

impl Default for TravelLimits {
    fn default() -> Self {
        Self {
            max_hops: DEFAULT_TRAVEL_LIMITS.max_hops,
            max_minutes: DEFAULT_TRAVEL_LIMITS.max_minutes,
            max_story_redirects: DEFAULT_TRAVEL_LIMITS.max_story_redirects,
        }
    }
}

/// Serializes an `f64` matching JavaScript `JSON.stringify` (integers without `.0`).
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

/// Serializes an optional `f64` matching JavaScript `JSON.stringify`.
pub(crate) fn serialize_option_js_f64<S: Serializer>(
    value: &Option<f64>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    match value {
        Some(number) => serialize_js_f64(number, serializer),
        None => serializer.serialize_none(),
    }
}

/// Where an exit or lift actually put the party, on which floor (old task 75).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ObservedLanding {
    pub cell: Cell,
    pub layer: Option<i32>,
}

/// A caller-supplied lift/lift-like map change. Script-driven ChangeMap edges now come from
/// data/script and travel through `TravelOptions.scriptEdges`; this type stays for gimmicks the
/// data layer does not export.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TravelRide {
    pub from: i64,
    pub to: i64,
    pub cell: Cell,
    pub direction: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub press: Option<Cell>,
    pub landing: Option<Cell>,
    pub landing_layer: Option<i32>,
}

/// Kind of one map hop (`exit`, `ride` or `script`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HopKind {
    Exit,
    Ride,
    Script,
}

impl HopKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Exit => "exit",
            Self::Ride => "ride",
            Self::Script => "script",
        }
    }
}

/// One edge of a planned map path, before it is executed.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MapHop {
    pub from: i64,
    /// Where the data says this exit or lift leads.
    pub to: i64,
    pub cell: Cell,
    pub kind: HopKind,
    pub name: String,
    /// The single vehicle the entrance requires; null when walking is allowed or unrepresentable.
    pub required_mode: Option<WorldMode>,
    /// The exit object's full `target_transportation_ids` allow-list, mapped to travel modes.
    /// Absent for an object without a list. `["walk"]` means the party must be on foot.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub allowed_modes: Option<Vec<WorldMode>>,
    /// The vehicle the exit script puts the party on before `ChangeMap` (`vehicleAfterExit`).
    /// It predicts how the next hop travels, not whether this one can be entered.
    pub after_mode: Option<WorldMode>,
    /// The static landing, or null when the data could not resolve one.
    pub landing: Option<Cell>,
    pub landing_layer: Option<i32>,
    /// False when the data could not prove the last landing reaches the goal.
    pub verified: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub direction: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub press: Option<Cell>,
    /// How a script edge starts: walk onto the object, or stand beside it and confirm.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trigger: Option<ffpr_data::ScriptMapEdgeTrigger>,
    /// The data/script edge id, used to key the landing observed on this trip.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub script_id: Option<i64>,
}

/// One map change that really happened.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TravelHop {
    pub from: i64,
    /// Where the data said it would lead.
    pub to: i64,
    /// Where the game actually put the party.
    pub actual: i64,
    pub cell: Cell,
    pub kind: HopKind,
    pub landing: Option<Cell>,
    pub landing_layer: Option<i32>,
    pub changed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub direction: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub press: Option<Cell>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub trigger: Option<ffpr_data::ScriptMapEdgeTrigger>,
}

/// Why an edge failed in this trip.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum TravelBlockedReason {
    Unreachable,
    NoMapChange,
    WalkFailed,
    RideFailed,
    WrongLanding,
    NoVehicle,
    Repeated,
}

/// An edge that failed in this trip only; never written to a persistent file (§7 item 3).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TravelBlocked {
    pub from: i64,
    pub cell: Cell,
    pub to: i64,
    pub kind: HopKind,
    pub reason: TravelBlockedReason,
    pub detail: String,
}

/// How one travel trip stopped.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum TravelStop {
    Arrived,
    #[serde(rename_all = "camelCase")]
    PositionUnknown {
        detail: String,
    },
    #[serde(rename_all = "camelCase")]
    NoPath {
        detail: String,
        gaps: Vec<String>,
    },
    #[serde(rename_all = "camelCase")]
    HopLimit {
        max_hops: i64,
    },
    #[serde(rename_all = "camelCase")]
    TimeLimit {
        #[serde(serialize_with = "serialize_js_f64")]
        max_minutes: f64,
    },
    #[serde(rename_all = "camelCase")]
    Vehicle {
        mode: Option<WorldMode>,
        detail: String,
    },
    #[serde(rename_all = "camelCase")]
    VehicleState {
        detail: String,
    },
    #[serde(rename_all = "camelCase")]
    Story {
        state: String,
        detail: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        choice: Option<StoryChoice>,
    },
    /// An examined script edge opened a choice/shop/battle; the caller handles it, not travel.
    #[serde(rename_all = "camelCase")]
    InteractHandoff {
        /// TS embeds the whole `interactAt` result, so the JSON keeps its `kind: "handoff"`.
        #[serde(serialize_with = "serialize_tagged_handoff")]
        handoff: InteractHandoff,
    },
    #[serde(rename_all = "camelCase")]
    BattleFailed {
        detail: String,
    },
    #[serde(rename_all = "camelCase")]
    WrongLanding {
        map_id: i64,
        cell: Cell,
        goal: Cell,
        detail: String,
    },
    #[serde(rename_all = "camelCase")]
    RepeatedRoute {
        detail: String,
    },
}

/// Serializes a bare [`InteractHandoff`] the way TS writes the `interactAt` result object:
/// with its `kind: "handoff"` discriminant first.
fn serialize_tagged_handoff<S: Serializer>(
    handoff: &InteractHandoff,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    #[derive(Serialize)]
    #[serde(tag = "kind", rename_all = "kebab-case")]
    enum Tagged<'a> {
        Handoff(&'a InteractHandoff),
    }
    Tagged::Handoff(handoff).serialize(serializer)
}

impl TravelStop {
    pub const fn kind(&self) -> &'static str {
        match self {
            Self::Arrived => "arrived",
            Self::PositionUnknown { .. } => "position-unknown",
            Self::NoPath { .. } => "no-path",
            Self::HopLimit { .. } => "hop-limit",
            Self::TimeLimit { .. } => "time-limit",
            Self::Vehicle { .. } => "vehicle",
            Self::VehicleState { .. } => "vehicle-state",
            Self::Story { .. } => "story",
            Self::InteractHandoff { .. } => "interact-handoff",
            Self::BattleFailed { .. } => "battle-failed",
            Self::WrongLanding { .. } => "wrong-landing",
            Self::RepeatedRoute { .. } => "repeated-route",
        }
    }
}

/// Result kind of one travel trip.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TravelResultKind {
    Arrived,
    Blocked,
    Unknown,
}

/// Result of one travel trip.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TravelResult {
    pub kind: TravelResultKind,
    pub reached: bool,
    pub map_id: Option<i64>,
    pub cell: Option<Cell>,
    pub hops: Vec<TravelHop>,
    pub blocked: Vec<TravelBlocked>,
    pub stop: TravelStop,
    /// Chinese display text; control flow uses `kind`/`stop`, never this line.
    pub detail: String,
    /// Data notes from planning, e.g. conditional script edges skipped without flags.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub notes: Option<Vec<String>>,
}

/// The vehicle reply plus whether this bridge can answer it at all.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VehicleTable {
    /// False at the title screen or while a save is loading.
    pub ready: bool,
    /// False when the bridge has no `vehicles` op; callers keep the walking default.
    pub available: bool,
    pub list: Vec<Vehicle>,
    /// Why the query failed, for the report; null when it succeeded.
    pub detail: Option<String>,
}

/// Errors propagated by travel helpers.
#[derive(Debug, Error)]
pub enum TravelError {
    #[error(transparent)]
    Io(#[from] GameIoError),
    #[error(transparent)]
    Reply(#[from] ReplyError),
    #[error(transparent)]
    Client(#[from] GameClientError),
    #[error(transparent)]
    Move(#[from] MoveError),
    #[error(transparent)]
    Navigate(#[from] NavigateError),
    #[error(transparent)]
    Interact(#[from] InteractError),
}

/// Future returned by the walking seam.
pub type TravelWalkFuture<'a> = BoxFuture<'a, Result<NavigateResult, NavigateError>>;

type TravelWalkFn<'a> = Box<
    dyn for<'b> FnMut(
            &'a dyn GameIO,
            &'a CancellationToken,
            Cell,
            NavigateOptions<'b>,
        ) -> TravelWalkFuture<'a>
        + Send
        + 'a,
>;

/// Test/host seam for [`crate::move_::navigate`].
#[derive(Clone)]
pub struct TravelWalk<'a> {
    inner: Arc<Mutex<TravelWalkFn<'a>>>,
}

impl<'a> TravelWalk<'a> {
    pub fn new<F>(hook: F) -> Self
    where
        F: for<'b> FnMut(
                &'a dyn GameIO,
                &'a CancellationToken,
                Cell,
                NavigateOptions<'b>,
            ) -> TravelWalkFuture<'a>
            + Send
            + 'a,
    {
        Self {
            inner: Arc::new(Mutex::new(Box::new(hook))),
        }
    }

    pub async fn call(
        &self,
        io: &'a dyn GameIO,
        cancel: &'a CancellationToken,
        goal: Cell,
        options: NavigateOptions<'_>,
    ) -> Result<NavigateResult, NavigateError> {
        let future = {
            let mut guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            (**guard)(io, cancel, goal, options)
        };
        future.await
    }
}

/// Future returned by the lift seam.
pub type TravelRideFuture<'a> = BoxFuture<'a, Result<RideOutcome, MoveError>>;

type TravelRideFn<'a> = Box<
    dyn FnMut(&'a dyn GameIO, &'a CancellationToken, Cell, String) -> TravelRideFuture<'a>
        + Send
        + 'a,
>;

/// Test/host seam for a lift/lift-like map change; defaults to `gimmicks::take_ride`.
#[derive(Clone)]
pub struct TravelRideAction<'a> {
    inner: Arc<Mutex<TravelRideFn<'a>>>,
}

impl<'a> TravelRideAction<'a> {
    pub fn new<F>(hook: F) -> Self
    where
        F: FnMut(&'a dyn GameIO, &'a CancellationToken, Cell, String) -> TravelRideFuture<'a>
            + Send
            + 'a,
    {
        Self {
            inner: Arc::new(Mutex::new(Box::new(hook))),
        }
    }

    pub async fn call(
        &self,
        io: &'a dyn GameIO,
        cancel: &'a CancellationToken,
        cell: Cell,
        direction: &str,
    ) -> Result<RideOutcome, MoveError> {
        let direction = direction.to_owned();
        let future = {
            let mut guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            (**guard)(io, cancel, cell, direction)
        };
        future.await
    }
}

/// Future returned by the blocked-exit seam.
pub type BlockedExitFuture<'a> = BoxFuture<'a, bool>;

type BlockedExitFn<'a> =
    Box<dyn FnMut(i64, Cell, i64, Option<Cell>) -> BlockedExitFuture<'a> + Send + 'a>;

/// Caller hook tried once before closing an exit that did not work.
pub struct BlockedExitHandler<'a> {
    inner: Arc<Mutex<BlockedExitFn<'a>>>,
}

impl<'a> BlockedExitHandler<'a> {
    pub fn new<F>(hook: F) -> Self
    where
        F: FnMut(i64, Cell, i64, Option<Cell>) -> BlockedExitFuture<'a> + Send + 'a,
    {
        Self {
            inner: Arc::new(Mutex::new(Box::new(hook))),
        }
    }

    pub async fn call(&self, from: i64, cell: Cell, to: i64, at: Option<Cell>) -> bool {
        let future = {
            let mut guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            (**guard)(from, cell, to, at)
        };
        future.await
    }
}

/// Options for one cross-map travel call.
pub struct TravelOptions<'a> {
    pub data: &'a GameData,
    /// Live cuts and observations of this move; omitted means a throwaway session.
    pub session: Option<&'a mut MoveSession>,
    pub limits: Option<TravelLimits>,
    /// The cell the caller walks to after arriving; the last hop must land in its block.
    pub goal: Option<Cell>,
    pub goal_layer: Option<i32>,
    /// World terrain mode the caller knows (a ship-only trigger); omitted means walking.
    pub mode: Option<crate::move_::MoveMode>,
    pub battle: Option<BattleHooks>,
    pub save_slot: Option<i64>,
    pub flee: Option<bool>,
    /// Display-only progress lines.
    pub say: Option<SayHook<'a>>,
    /// Test/host seam for walking; defaults to `skills/move/navigate.navigate`.
    pub walk: Option<TravelWalk<'a>>,
    /// Test/host seam for a battle met during travel; defaults to `skills/battle/fight.regular`.
    pub fight: Option<FightHook<'a>>,
    /// Test/host seam for story paging during travel; defaults to `skills/story.advanceStory`.
    pub story: Option<StoryHook<'a>>,
    /// Test/host seam for lifts; defaults to `skills/move/gimmicks.rideAt`.
    pub ride: Option<TravelRideAction<'a>>,
    /// Caller-supplied lifts the data layer does not export.
    pub rides: Vec<TravelRide>,
    /// Script-driven map changes from `data/script.loadScriptMapEdges`.
    pub script_edges: Vec<ScriptMapEdge>,
    /// Story flags the caller read before planning, keyed like `data/script.flagKey`
    /// (`flag[1]`). Absent means unreadable: conditional script edges are not used.
    pub flags: Option<FlagState>,
    /// Try a switch/mechanism once before closing an exit that did not work.
    pub on_blocked_exit: Option<BlockedExitHandler<'a>>,
    /// The cells of the final step event; a battle there belongs to its script.
    pub step_event_cells: Option<Vec<Cell>>,
}

impl<'a> TravelOptions<'a> {
    pub fn new(data: &'a GameData) -> Self {
        Self {
            data,
            session: None,
            limits: None,
            goal: None,
            goal_layer: None,
            mode: None,
            battle: None,
            save_slot: None,
            flee: None,
            say: None,
            walk: None,
            fight: None,
            story: None,
            ride: None,
            rides: Vec::new(),
            script_edges: Vec::new(),
            flags: None,
            on_blocked_exit: None,
            step_event_cells: None,
        }
    }
}

/// Options for `travel_to_cell`.
pub struct TravelToCellOptions<'a> {
    pub options: TravelOptions<'a>,
    /// The map the cell is on; omitted means the current map.
    pub map_id: Option<i64>,
}

/// One map entrance that can be used for a same-map detour.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DetourEntrance {
    pub map_id: i64,
    pub exits: Vec<DetourEntranceExit>,
}

/// One exit cell and landing of a [`DetourEntrance`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DetourEntranceExit {
    pub cell: Cell,
    pub landing: Option<Cell>,
}

/// Result of a same-map detour.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum DetourResult {
    #[serde(rename_all = "camelCase")]
    NotNeeded { detail: String },
    #[serde(rename_all = "camelCase")]
    Detoured {
        map_id: i64,
        cell: Cell,
        hops: Vec<TravelHop>,
        detail: String,
    },
    #[serde(rename_all = "camelCase")]
    NoEntrance {
        reachable: Vec<ObservedLanding>,
        sources: Vec<DetourEntrance>,
        detail: String,
    },
    #[serde(rename_all = "camelCase")]
    Unknown { detail: String },
}

/// How a dismount ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum DismountOutcome {
    #[serde(rename_all = "camelCase")]
    Walking { detail: String },
    #[serde(rename_all = "camelCase")]
    NotRiding { detail: String },
    #[serde(rename_all = "camelCase")]
    Failed { detail: String },
}

/// Why boarding failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum BoardFailureReason {
    WalkFailed,
    NoRide,
    Unreadable,
}

/// Result of boarding one vehicle.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum BoardOutcome {
    #[serde(rename_all = "camelCase")]
    Boarded {
        mode: WorldMode,
        cell: Cell,
        ride_state: String,
        detail: String,
    },
    #[serde(rename_all = "camelCase")]
    Failed {
        reason: BoardFailureReason,
        cell: Option<Cell>,
        detail: String,
    },
}

/// Options for `board`.
pub struct BoardOptions<'a> {
    pub data: &'a GameData,
    pub session: Option<&'a mut MoveSession>,
    pub cell: Cell,
    pub mode: WorldMode,
    pub say: Option<SayHook<'a>>,
    pub walk: Option<TravelWalk<'a>>,
}

/// Why landing failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum LandFailureReason {
    NotFlying,
    NoSpot,
    WalkFailed,
    NoLanding,
    Unreadable,
}

/// Result of landing the wind drake.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum LandOutcome {
    #[serde(rename_all = "camelCase")]
    Landed { cell: Option<Cell>, detail: String },
    #[serde(rename_all = "camelCase")]
    Failed {
        reason: LandFailureReason,
        cell: Option<Cell>,
        detail: String,
    },
}

/// Options for `land`.
pub struct LandOptions<'a> {
    pub data: &'a GameData,
    pub session: Option<&'a mut MoveSession>,
    /// An entrance to walk into after landing; only cells connected to it on foot count.
    pub near: Option<Cell>,
    pub say: Option<SayHook<'a>>,
    pub walk: Option<TravelWalk<'a>>,
}

/// What the party is riding on the world map.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WorldRide {
    pub flying: bool,
    pub mode: WorldMode,
    /// Non-null when this ride cannot continue the route and the caller must stop.
    pub stop: Option<String>,
}

/// One vehicle chosen to board.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Boarding {
    pub vehicle: Vehicle,
    pub mode: WorldMode,
    pub cell: Cell,
}

impl std::fmt::Debug for TravelOptions<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("TravelOptions")
            .field("game", &self.data.game)
            .field("has_session", &self.session.is_some())
            .field("limits", &self.limits)
            .field("goal", &self.goal)
            .field("mode", &self.mode)
            .field("say", &self.say.as_ref().map(|_| "<fn>"))
            .field("walk", &self.walk.as_ref().map(|_| "<fn>"))
            .field("ride", &self.ride.as_ref().map(|_| "<fn>"))
            .field("rides", &self.rides.len())
            .field("script_edges", &self.script_edges.len())
            .field("flags", &self.flags.is_some())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::TravelStop;
    use crate::interact::{
        EvidenceEffect, InteractHandoff, InteractHandoffReason, InteractionKind, InteractionTarget,
    };
    use crate::story::{ShopScene, StoryScene};

    #[test]
    fn interact_handoff_stop_keeps_the_handoff_kind_like_ts() {
        let stop = TravelStop::InteractHandoff {
            handoff: InteractHandoff {
                reason: InteractHandoffReason::Shop,
                scene: StoryScene::Shop(ShopScene {
                    state: Some("Shop".to_owned()),
                    map: Some(100),
                }),
                target: InteractionTarget::new(InteractionKind::Npc, 100, [2, 2]),
                effects: vec![EvidenceEffect::Shop {
                    detail: "打开了商店".to_owned(),
                }],
                pages: 0,
                attempts: 1,
                detail: "打开商店,交给上层处理".to_owned(),
            },
        };
        assert_eq!(
            serde_json::to_string(&stop).expect("serialize stop"),
            r#"{"kind":"interact-handoff","handoff":{"kind":"handoff","reason":"shop","scene":{"state":"Shop","map":100,"kind":"shop"},"target":{"kind":"npc","mapId":100,"cell":[2,2]},"effects":[{"kind":"shop","detail":"打开了商店"}],"pages":0,"attempts":1,"detail":"打开商店,交给上层处理"}}"#
        );
    }
}
