//! Save points, restore points and the "rest at a place" entry (`docs/game-split.md` §2.2
//! `planUsePoint`/`planRestAt`, §2.3 `planUsePoint`, §4 `skills/recovery/points` and §5 task I).
//! The caller resolves the point from data and passes its map and cell; this module walks there
//! and verifies the result from the game, never by the name of the map or an NPC.
//!
//! 11-12 live: FF5's save point is a floor cell. The party must stand *on* it and then open the
//! field menu; pressing confirm from the side is the restore-point path and leaves the menu
//! closed. Saves go to slot 20 only (`skills/menu/save` re-checks the highlighted slot).
//!
//! 11-24 live (map 192 (9,11)): a restore point can be an object_type 2 event region. The party
//! steps onto its cell, the script opens its dialog, and the reply heals HP/MP. A solid restore
//! object (object_type 5) is still examined from a neighbouring cell. The data layer resolves the
//! mode from the same-cell event; `unknown` is not guessed into either path.
//!
//! Corresponds to TypeScript `src/skills/recovery/points.ts`.

use std::sync::{Arc, Mutex, PoisonError};

use ffpr_data::{
    Cell, FlagGraph, GameData, TriggerMode, map_by_id, restore_behavior_of_point, restore_point_at,
};
use ffpr_io::GameIO;
use serde::{Deserialize, Deserializer, Serialize};
use tokio_util::sync::CancellationToken;

use super::field::{HealPartyOptions, HealPartyResult, RecoveryBlocker, RecoveryNeed, heal_party};
use super::inn::{
    ChooseHook, InnTarget, InteractHook, PartyVitals, RecoveryError, SleepAtInnOptions,
    SleepAtInnResult, SleepFailure, handoff_reason_text, read_party_vitals, sleep_at_inn,
    unmet_members,
};
use crate::interact::types::InteractHandoffReason;
use crate::interact::{
    InteractOptions, InteractResult, InteractionKind, InteractionTarget, NavigateOverrides,
};
use crate::menu::MenuError;
use crate::menu::save::save_game;
use crate::move_::{
    BlockedReason, BoxFuture, MoveSession, NavigateError, NavigateOptions, NavigateResult, SayHook,
    StoryHook, navigate as default_navigate,
};
use crate::story::{AdvanceStoryOptions, ChoiceOption, advance_story, choose_option};

fn deserialize_optional_nullable<'de, T, D>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    T: Deserialize<'de>,
    D: Deserializer<'de>,
{
    Option::<T>::deserialize(deserializer).map(Some)
}

/// Save point target resolved from data.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum RecoveryPointTarget {
    #[serde(rename_all = "camelCase")]
    Save {
        map_id: i64,
        cell: Cell,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "deserialize_optional_nullable"
        )]
        name: Option<Option<String>>,
    },
    #[serde(rename_all = "camelCase")]
    Restore {
        map_id: i64,
        cell: Cell,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "deserialize_optional_nullable"
        )]
        entity_id: Option<Option<i64>>,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "deserialize_optional_nullable"
        )]
        name: Option<Option<String>>,
        /// Optional plan-supplied option index or exact label when the restore script prompts a
        /// choice.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        choice: Option<ChoiceOption>,
    },
}

impl RecoveryPointTarget {
    pub fn save(map_id: i64, cell: Cell) -> Self {
        Self::Save {
            map_id,
            cell,
            name: None,
        }
    }

    pub fn restore(map_id: i64, cell: Cell) -> Self {
        Self::Restore {
            map_id,
            cell,
            entity_id: None,
            name: None,
            choice: None,
        }
    }

    pub fn kind_str(&self) -> &'static str {
        match self {
            Self::Save { .. } => "save",
            Self::Restore { .. } => "restore",
        }
    }

    pub fn map_id(&self) -> i64 {
        match self {
            Self::Save { map_id, .. } | Self::Restore { map_id, .. } => *map_id,
        }
    }

    pub fn cell(&self) -> Cell {
        match self {
            Self::Save { cell, .. } | Self::Restore { cell, .. } => *cell,
        }
    }

    pub fn name(&self) -> Option<&str> {
        match self {
            Self::Save { name, .. } | Self::Restore { name, .. } => {
                name.as_ref().and_then(Option::as_deref)
            }
        }
    }

    pub fn entity_id(&self) -> Option<i64> {
        match self {
            Self::Save { .. } => None,
            Self::Restore { entity_id, .. } => entity_id.flatten(),
        }
    }

    pub fn choice(&self) -> Option<&ChoiceOption> {
        match self {
            Self::Save { .. } => None,
            Self::Restore { choice, .. } => choice.as_ref(),
        }
    }
}

/// Inn point as part of the rest-target union.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum RestTarget {
    #[serde(rename_all = "camelCase")]
    Inn {
        map_id: i64,
        cell: Cell,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "deserialize_optional_nullable"
        )]
        entity_id: Option<Option<i64>>,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "deserialize_optional_nullable"
        )]
        name: Option<Option<String>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        choice: Option<ChoiceOption>,
    },
    #[serde(rename_all = "camelCase")]
    Save {
        map_id: i64,
        cell: Cell,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "deserialize_optional_nullable"
        )]
        name: Option<Option<String>>,
    },
    #[serde(rename_all = "camelCase")]
    Restore {
        map_id: i64,
        cell: Cell,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "deserialize_optional_nullable"
        )]
        entity_id: Option<Option<i64>>,
        #[serde(
            default,
            skip_serializing_if = "Option::is_none",
            deserialize_with = "deserialize_optional_nullable"
        )]
        name: Option<Option<String>>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        choice: Option<ChoiceOption>,
    },
}

impl RestTarget {
    pub fn inn(map_id: i64, cell: Cell) -> Self {
        Self::Inn {
            map_id,
            cell,
            entity_id: None,
            name: None,
            choice: None,
        }
    }

    pub fn save(map_id: i64, cell: Cell) -> Self {
        Self::Save {
            map_id,
            cell,
            name: None,
        }
    }

    pub fn restore(map_id: i64, cell: Cell) -> Self {
        Self::Restore {
            map_id,
            cell,
            entity_id: None,
            name: None,
            choice: None,
        }
    }

    pub fn kind_str(&self) -> &'static str {
        match self {
            Self::Inn { .. } => "inn",
            Self::Save { .. } => "save",
            Self::Restore { .. } => "restore",
        }
    }
}

impl From<RecoveryPointTarget> for RestTarget {
    fn from(target: RecoveryPointTarget) -> Self {
        match target {
            RecoveryPointTarget::Save { map_id, cell, name } => Self::Save { map_id, cell, name },
            RecoveryPointTarget::Restore {
                map_id,
                cell,
                entity_id,
                name,
                choice,
            } => Self::Restore {
                map_id,
                cell,
                entity_id,
                name,
                choice,
            },
        }
    }
}

fn inn_target_of(target: &RestTarget) -> InnTarget {
    match target {
        RestTarget::Inn {
            map_id,
            cell,
            entity_id,
            name,
            choice,
        } => InnTarget {
            map_id: *map_id,
            cell: *cell,
            entity_id: *entity_id,
            name: name.clone(),
            choice: choice.clone(),
        },
        _ => InnTarget::new(0, [0, 0]),
    }
}

fn point_target_of(target: &RestTarget) -> RecoveryPointTarget {
    match target {
        RestTarget::Save { map_id, cell, name } => RecoveryPointTarget::Save {
            map_id: *map_id,
            cell: *cell,
            name: name.clone(),
        },
        RestTarget::Restore {
            map_id,
            cell,
            entity_id,
            name,
            choice,
        } => RecoveryPointTarget::Restore {
            map_id: *map_id,
            cell: *cell,
            entity_id: *entity_id,
            name: name.clone(),
            choice: choice.clone(),
        },
        RestTarget::Inn { .. } => RecoveryPointTarget::restore(0, [0, 0]),
    }
}

/// Why [`use_point`] failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum UsePointFailure {
    WrongMap,
    Unreachable,
    Position,
    Save,
    Interact,
    Story,
    Trigger,
}

/// Which step left the result unknown.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum UsePointUnknownStage {
    Move,
    Interact,
    PartyBefore,
    PartyAfter,
}

/// Result of [`use_point`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum UsePointResult {
    #[serde(rename_all = "camelCase")]
    Saved {
        target: RecoveryPointTarget,
        cell: Cell,
        save_text: String,
        detail: String,
    },
    #[serde(rename_all = "camelCase")]
    Restored {
        target: RecoveryPointTarget,
        before: Option<PartyVitals>,
        after: PartyVitals,
        detail: String,
    },
    #[serde(rename_all = "camelCase")]
    Incomplete {
        target: RecoveryPointTarget,
        before: Option<PartyVitals>,
        after: PartyVitals,
        blockers: Vec<String>,
        detail: String,
    },
    #[serde(rename_all = "camelCase")]
    Failed {
        target: RecoveryPointTarget,
        reason: UsePointFailure,
        detail: String,
    },
    #[serde(rename_all = "camelCase")]
    Unknown {
        target: RecoveryPointTarget,
        stage: UsePointUnknownStage,
        error: String,
        detail: String,
    },
}

/// Failure reason carried by [`RestResult::Failed`], covering point and inn failures.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum RestFailure {
    WrongMap,
    Unreachable,
    Position,
    Save,
    Interact,
    Story,
    Trigger,
    NotFound,
    NoChoice,
    Choice,
    Battle,
    Shop,
    Gameover,
}

impl From<UsePointFailure> for RestFailure {
    fn from(reason: UsePointFailure) -> Self {
        match reason {
            UsePointFailure::WrongMap => Self::WrongMap,
            UsePointFailure::Unreachable => Self::Unreachable,
            UsePointFailure::Position => Self::Position,
            UsePointFailure::Save => Self::Save,
            UsePointFailure::Interact => Self::Interact,
            UsePointFailure::Story => Self::Story,
            UsePointFailure::Trigger => Self::Trigger,
        }
    }
}

impl From<SleepFailure> for RestFailure {
    fn from(reason: SleepFailure) -> Self {
        match reason {
            SleepFailure::NotFound => Self::NotFound,
            SleepFailure::Interact => Self::Interact,
            SleepFailure::NoChoice => Self::NoChoice,
            SleepFailure::Choice => Self::Choice,
            SleepFailure::Story => Self::Story,
            SleepFailure::Battle => Self::Battle,
            SleepFailure::Shop => Self::Shop,
            SleepFailure::Gameover => Self::Gameover,
        }
    }
}

/// Result of [`rest_at`].
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum RestResult {
    #[serde(rename_all = "camelCase")]
    Rested {
        target: RestTarget,
        detail: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        sleep: Option<SleepAtInnResult>,
    },
    #[serde(rename_all = "camelCase")]
    Incomplete {
        target: RestTarget,
        blockers: Vec<String>,
        detail: String,
    },
    #[serde(rename_all = "camelCase")]
    Failed {
        target: RestTarget,
        reason: RestFailure,
        detail: String,
    },
    #[serde(rename_all = "camelCase")]
    Unknown { target: RestTarget, detail: String },
}

/// Future returned by the navigate seam.
pub type NavigateFuture<'a> = BoxFuture<'a, Result<NavigateResult, NavigateError>>;

type NavigateFn<'a> = Box<
    dyn for<'b> FnMut(
            &'a dyn GameIO,
            &'a CancellationToken,
            Cell,
            NavigateOptions<'b>,
        ) -> NavigateFuture<'a>
        + Send
        + 'a,
>;

/// Test/host seam for [`crate::move_::navigate`].
#[derive(Clone)]
pub struct NavigateHook<'a> {
    inner: Arc<Mutex<NavigateFn<'a>>>,
}

impl<'a> NavigateHook<'a> {
    pub fn new<F>(hook: F) -> Self
    where
        F: for<'b> FnMut(
                &'a dyn GameIO,
                &'a CancellationToken,
                Cell,
                NavigateOptions<'b>,
            ) -> NavigateFuture<'a>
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

/// Future returned by the field-heal seam.
pub type HealFuture<'a> = BoxFuture<'a, Result<HealPartyResult, MenuError>>;

type HealFn<'a> =
    Box<dyn FnMut(&'a dyn GameIO, &'a CancellationToken, bool) -> HealFuture<'a> + Send + 'a>;

/// Test/host seam for field recovery after a rest point.
#[derive(Clone)]
pub struct HealHook<'a> {
    inner: Arc<Mutex<HealFn<'a>>>,
}

impl<'a> HealHook<'a> {
    pub fn new<F>(hook: F) -> Self
    where
        F: FnMut(&'a dyn GameIO, &'a CancellationToken, bool) -> HealFuture<'a> + Send + 'a,
    {
        Self {
            inner: Arc::new(Mutex::new(Box::new(hook))),
        }
    }

    pub async fn call(
        &self,
        io: &'a dyn GameIO,
        cancel: &'a CancellationToken,
        allow_tent: bool,
    ) -> Result<HealPartyResult, MenuError> {
        let future = {
            let mut guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            (**guard)(io, cancel, allow_tent)
        };
        future.await
    }
}

/// Options for [`use_point`].
pub struct UsePointOptions<'a> {
    /// Static data the walk and interaction planners read.
    pub data: &'a GameData,
    /// Script flag graph used to derive a restore point's choice option from data without guessing.
    pub graph: Option<&'a FlagGraph>,
    pub session: Option<&'a mut MoveSession>,
    pub move_: Option<NavigateOverrides<'a>>,
    /// Display-only progress lines.
    pub say: Option<SayHook<'a>>,
    /// Test/host seam for walking; defaults to `move_::navigate`.
    pub navigate: Option<NavigateHook<'a>>,
    /// Test/host seam for the interaction; defaults to `interact::interact_at`.
    pub interact: Option<InteractHook<'a>>,
    /// Test/host seam for a restore point's choice; defaults to `story::choose_option`.
    pub choose: Option<ChooseHook<'a>>,
    /// Test/host seam for the remaining story pages; defaults to `story::advance_story`.
    pub advance: Option<StoryHook<'a>>,
}

impl<'a> UsePointOptions<'a> {
    pub fn new(data: &'a GameData) -> Self {
        Self {
            data,
            graph: None,
            session: None,
            move_: None,
            say: None,
            navigate: None,
            interact: None,
            choose: None,
            advance: None,
        }
    }
}

impl std::fmt::Debug for UsePointOptions<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("UsePointOptions")
            .field("game", &self.data.game)
            .field("has_graph", &self.graph.is_some())
            .field("has_session", &self.session.is_some())
            .field("move", &self.move_)
            .field("say", &self.say.as_ref().map(|_| "<fn>"))
            .field("navigate", &self.navigate.as_ref().map(|_| "<fn>"))
            .field("interact", &self.interact.as_ref().map(|_| "<fn>"))
            .field("choose", &self.choose.as_ref().map(|_| "<fn>"))
            .field("advance", &self.advance.as_ref().map(|_| "<fn>"))
            .finish()
    }
}

/// Options for [`rest_at`].
pub struct RestAtOptions<'a> {
    pub data: &'a GameData,
    pub graph: Option<&'a FlagGraph>,
    pub session: Option<&'a mut MoveSession>,
    pub move_: Option<NavigateOverrides<'a>>,
    pub say: Option<SayHook<'a>>,
    pub navigate: Option<NavigateHook<'a>>,
    pub interact: Option<InteractHook<'a>>,
    pub choose: Option<ChooseHook<'a>>,
    pub advance: Option<StoryHook<'a>>,
    /// Extra field recovery after a restore point/save circle, so a point that only refills HP
    /// still leaves the party ready. Defaults to `recovery::field::heal_party`.
    pub heal: Option<HealHook<'a>>,
}

impl<'a> RestAtOptions<'a> {
    pub fn new(data: &'a GameData) -> Self {
        Self {
            data,
            graph: None,
            session: None,
            move_: None,
            say: None,
            navigate: None,
            interact: None,
            choose: None,
            advance: None,
            heal: None,
        }
    }
}

impl std::fmt::Debug for RestAtOptions<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RestAtOptions")
            .field("game", &self.data.game)
            .field("has_graph", &self.graph.is_some())
            .field("has_session", &self.session.is_some())
            .field("move", &self.move_)
            .field("say", &self.say.as_ref().map(|_| "<fn>"))
            .field("navigate", &self.navigate.as_ref().map(|_| "<fn>"))
            .field("interact", &self.interact.as_ref().map(|_| "<fn>"))
            .field("choose", &self.choose.as_ref().map(|_| "<fn>"))
            .field("advance", &self.advance.as_ref().map(|_| "<fn>"))
            .field("heal", &self.heal.as_ref().map(|_| "<fn>"))
            .finish()
    }
}

fn same_cell(left: Option<Cell>, right: Cell) -> bool {
    matches!(left, Some(cell) if cell == right)
}

fn cell_text(cell: Cell) -> String {
    format!("({}, {})", cell[0], cell[1])
}

fn restore_target(target: &RecoveryPointTarget) -> InteractionTarget {
    let (entity_id, name) = match target {
        RecoveryPointTarget::Save { .. } => (None, None),
        RecoveryPointTarget::Restore {
            entity_id, name, ..
        } => (*entity_id, name.clone()),
    };
    InteractionTarget {
        kind: InteractionKind::RestorePoint,
        map_id: target.map_id(),
        cell: target.cell(),
        entity_id,
        flag_id: None,
        name,
        content: None,
        accept_action_direction: None,
    }
}

/// Every living member at full HP and MP; a missing max is not proof of a full bar.
fn fully_restored(party: &PartyVitals) -> bool {
    if party.members.is_empty() {
        return false;
    }
    party.members.iter().all(|member| {
        if member.hp.is_none() || member.max_hp.is_none() {
            return false;
        }
        if member.hp.unwrap_or(0) <= 0 || member.hp.unwrap_or(0) < member.max_hp.unwrap_or(0) {
            return false;
        }
        if let Some(max_mp) = member.max_mp
            && max_mp > 0
        {
            return member.mp.is_some() && member.mp.unwrap_or(0) >= max_mp;
        }
        true
    })
}

fn unmet_members_text(party: &PartyVitals) -> Vec<String> {
    unmet_members(party)
}

struct RestoreAccess {
    mode: TriggerMode,
    basis: String,
}

/// The restore marker's own trigger answer, from the same-cell event in the loaded data.
fn restore_access(data: &GameData, target: &RecoveryPointTarget) -> RestoreAccess {
    let found = restore_point_at(data, target.map_id(), target.cell());
    match found.value {
        None => RestoreAccess {
            mode: TriggerMode::Unknown,
            basis: found
                .reason
                .unwrap_or_else(|| "回复点不在数据里".to_owned()),
        },
        Some(value) => RestoreAccess {
            mode: value.trigger_mode,
            basis: value.trigger_basis,
        },
    }
}

struct ResolvedRestoreChoice {
    option: Option<ChoiceOption>,
    basis: String,
}

/// Determine which choice option runs recovery from the caller's target or the script graph's
/// `MessageSelection` branch; never blindly presses 0 when neither source supplies an answer.
fn resolve_restore_choice(
    target: &RecoveryPointTarget,
    options: &UsePointOptions<'_>,
) -> ResolvedRestoreChoice {
    if let Some(choice) = target.choice() {
        return ResolvedRestoreChoice {
            option: Some(choice.clone()),
            basis: "目标指定选项".to_owned(),
        };
    }
    let Some(graph) = options.graph else {
        return ResolvedRestoreChoice {
            option: None,
            basis: "未提供脚本旗标图且未指定回复选项，不能盲按".to_owned(),
        };
    };
    let point = restore_point_at(options.data, target.map_id(), target.cell()).value;
    let map = map_by_id(options.data, target.map_id()).value;
    let (Some(point), Some(map)) = (point, map) else {
        return ResolvedRestoreChoice {
            option: None,
            basis: "数据里找不到该回复点或地图，不能确定选项".to_owned(),
        };
    };
    let Some(behavior) =
        restore_behavior_of_point(target.map_id(), point.marker, map.events.as_slice(), graph)
    else {
        return ResolvedRestoreChoice {
            option: None,
            basis: "旗标图里找不到该回复点唯一的脚本节点，不能盲按".to_owned(),
        };
    };
    if behavior.choice_index.is_none() {
        return ResolvedRestoreChoice {
            option: None,
            basis: behavior.basis,
        };
    }
    ResolvedRestoreChoice {
        option: Some(ChoiceOption::Index(
            behavior.choice_index.unwrap_or_default(),
        )),
        basis: behavior.basis,
    }
}

fn failed_point(
    target: &RecoveryPointTarget,
    reason: UsePointFailure,
    detail: String,
) -> UsePointResult {
    UsePointResult::Failed {
        target: target.clone(),
        reason,
        detail,
    }
}

fn unknown_point(
    target: &RecoveryPointTarget,
    stage: UsePointUnknownStage,
    error: String,
    detail: String,
) -> UsePointResult {
    UsePointResult::Unknown {
        target: target.clone(),
        stage,
        error,
        detail,
    }
}

async fn use_save_point<'a>(
    io: &'a dyn GameIO,
    cancel: &'a CancellationToken,
    target: RecoveryPointTarget,
    options: UsePointOptions<'a>,
) -> Result<UsePointResult, RecoveryError> {
    let mut options = options;
    let navigate_hook = options.navigate.clone();
    let save_cell = target.cell();
    let map_id = target.map_id();
    let mut nav = NavigateOptions::new(options.data);
    nav.expected_map_id = Some(map_id);
    // TS passes `{ move: options.move }`, an extra property navigate ignores; keep the same
    // behavior and do not spread the overrides here.
    nav.session = options.session.take();
    nav.say = options.say.clone();
    let result = match navigate_hook.as_ref() {
        Some(hook) => hook.call(io, cancel, save_cell, nav).await?,
        None => default_navigate(io, cancel, save_cell, nav).await?,
    };
    match result {
        NavigateResult::Arrived(arrived) => {
            if arrived.map_id != map_id || !same_cell(Some(arrived.cell), save_cell) {
                return Ok(failed_point(
                    &target,
                    UsePointFailure::WrongMap,
                    format!(
                        "没走到存档点 {}:停在地图 {} {}",
                        cell_text(save_cell),
                        arrived.map_id,
                        cell_text(arrived.cell)
                    ),
                ));
            }
        }
        NavigateResult::Unknown(unknown) => {
            return Ok(unknown_point(
                &target,
                UsePointUnknownStage::Move,
                unknown.detail.clone(),
                format!(
                    "去存档点 {} 时读不到位置:{}",
                    cell_text(save_cell),
                    unknown.detail
                ),
            ));
        }
        NavigateResult::MapChanged(changed) => {
            let map_text = changed
                .map_id
                .map_or_else(|| "null".to_owned(), |id| id.to_string());
            return Ok(failed_point(
                &target,
                UsePointFailure::WrongMap,
                format!("去存档点的途中到了地图 {map_text}"),
            ));
        }
        other => {
            let reason = if matches!(
                &other,
                NavigateResult::Blocked(blocked) if blocked.reason == BlockedReason::NoPath
            ) {
                UsePointFailure::Unreachable
            } else {
                UsePointFailure::Position
            };
            return Ok(failed_point(
                &target,
                reason,
                format!("没走到存档点 {}:{}", cell_text(save_cell), other.detail()),
            ));
        }
    }

    match save_game(io, None, cancel).await {
        Ok(save_text) => {
            let detail = format!(
                "踩上存档点 {},打开菜单存档;{save_text}",
                cell_text(save_cell)
            );
            Ok(UsePointResult::Saved {
                target,
                cell: save_cell,
                save_text,
                detail,
            })
        }
        Err(error) => Ok(failed_point(
            &target,
            UsePointFailure::Save,
            format!("存档失败:{error}"),
        )),
    }
}

async fn answer_restore_choice<'a>(
    io: &'a dyn GameIO,
    cancel: &'a CancellationToken,
    target: &RecoveryPointTarget,
    options: &UsePointOptions<'a>,
) -> Option<UsePointResult> {
    let resolved = resolve_restore_choice(target, options);
    let Some(option) = resolved.option else {
        return Some(failed_point(
            target,
            UsePointFailure::Story,
            format!("回复点出现选项，但数据给不出回复选项:{}", resolved.basis),
        ));
    };
    let chosen = match options.choose.as_ref() {
        Some(hook) => hook.call(io, cancel, option.clone()).await,
        None => choose_option(io, option, cancel).await.map(|_| ()),
    };
    if let Err(error) = chosen {
        return Some(failed_point(
            target,
            UsePointFailure::Story,
            format!("回复点对话失败:{error}"),
        ));
    }
    let outcome = match options.advance.as_ref() {
        Some(hook) => hook.call().await.map_err(|error| error.to_string()),
        None => advance_story(io, AdvanceStoryOptions::default(), cancel)
            .await
            .map_err(|error| error.to_string()),
    };
    match outcome {
        Ok(outcome) => {
            if outcome.stop() != "free" {
                return Some(failed_point(
                    target,
                    UsePointFailure::Story,
                    format!("回复点的对话没有结束(停在 {})", outcome.stop()),
                ));
            }
            None
        }
        Err(error) => Some(failed_point(
            target,
            UsePointFailure::Story,
            format!("回复点对话失败:{error}"),
        )),
    }
}

async fn walk_onto_restore_point<'a>(
    io: &'a dyn GameIO,
    cancel: &'a CancellationToken,
    target: &RecoveryPointTarget,
    options: &mut UsePointOptions<'a>,
) -> Result<Option<UsePointResult>, RecoveryError> {
    let navigate_hook = options.navigate.clone();
    let target_cell = target.cell();
    let map_id = target.map_id();
    let step_cells = [target_cell];
    let mut nav = NavigateOptions::new(options.data);
    nav.expected_map_id = Some(map_id);
    nav.step_event_cells = Some(&step_cells);
    // TS passes `{ move: options.move }`, an extra property navigate ignores; keep the same
    // behavior and do not spread the overrides here.
    nav.session = options.session.take();
    nav.say = options
        .say
        .as_ref()
        .map(crate::interact::interact::rebind_say);
    let result = match navigate_hook.as_ref() {
        Some(hook) => hook.call(io, cancel, target_cell, nav).await?,
        None => default_navigate(io, cancel, target_cell, nav).await?,
    };
    match result {
        NavigateResult::Arrived(arrived) => {
            let reached = same_cell(Some(arrived.cell), target_cell)
                || arrived.trigger_cell.is_some_and(|cell| cell == target_cell);
            if arrived.map_id != map_id || !reached {
                return Ok(Some(failed_point(
                    target,
                    UsePointFailure::WrongMap,
                    format!(
                        "没走到回复点 {}:停在地图 {} {}",
                        cell_text(target_cell),
                        arrived.map_id,
                        cell_text(arrived.cell)
                    ),
                )));
            }
            Ok(None)
        }
        NavigateResult::Interrupted(interrupted) => {
            if interrupted.stop == "choice" {
                return Ok(answer_restore_choice(io, cancel, target, options).await);
            }
            Ok(Some(failed_point(
                target,
                UsePointFailure::Story,
                format!("回复点的剧情没有翻完:{}", interrupted.detail),
            )))
        }
        NavigateResult::Unknown(unknown) => Ok(Some(unknown_point(
            target,
            UsePointUnknownStage::Move,
            unknown.detail.clone(),
            format!(
                "去回复点 {} 时读不到位置:{}",
                cell_text(target_cell),
                unknown.detail
            ),
        ))),
        NavigateResult::MapChanged(changed) => {
            let map_text = changed
                .map_id
                .map_or_else(|| "null".to_owned(), |id| id.to_string());
            Ok(Some(failed_point(
                target,
                UsePointFailure::WrongMap,
                format!("去回复点的途中到了地图 {map_text}"),
            )))
        }
        other => {
            let reason = if matches!(
                &other,
                NavigateResult::Blocked(blocked) if blocked.reason == BlockedReason::NoPath
            ) {
                UsePointFailure::Unreachable
            } else {
                UsePointFailure::Position
            };
            Ok(Some(failed_point(
                target,
                reason,
                format!("没走到回复点 {}:{}", cell_text(target_cell), other.detail()),
            )))
        }
    }
}

async fn use_restore_point<'a>(
    io: &'a dyn GameIO,
    cancel: &'a CancellationToken,
    target: RecoveryPointTarget,
    options: UsePointOptions<'a>,
) -> Result<UsePointResult, RecoveryError> {
    let mut options = options;
    let say = options.say.clone();
    let access = restore_access(options.data, &target);
    if access.mode != TriggerMode::Step && access.mode != TriggerMode::Confirm {
        return Ok(failed_point(
            &target,
            UsePointFailure::Trigger,
            format!(
                "回复点 {} 的触发方式数据层判不了:{}",
                cell_text(target.cell()),
                access.basis
            ),
        ));
    }

    let mut before: Option<PartyVitals> = None;
    match read_party_vitals(io, cancel).await {
        Ok(vitals) => before = Some(vitals),
        Err(error) => {
            // The restore action can still be tried, but without a before reading the caller only
            // gets the after check; a failed before read is not a failed restore.
            if let Some(hook) = say.as_ref() {
                hook.call(&format!("  回复前读不到队伍:{error}"));
            }
        }
    }

    if access.mode == TriggerMode::Step {
        if let Some(walked) = walk_onto_restore_point(io, cancel, &target, &mut options).await? {
            return Ok(walked);
        }
    } else {
        let interact_hook = options.interact.clone();
        let interact_options = InteractOptions {
            data: options.data,
            approach: None,
            session: options.session.take(),
            move_: options.move_.take(),
            story: None,
            fight: None,
            max_stands: None,
            say: options.say.clone(),
        };
        let acted = match interact_hook.as_ref() {
            Some(hook) => {
                hook.call(io, cancel, restore_target(&target), interact_options)
                    .await?
            }
            None => {
                crate::interact::interact_at(io, cancel, restore_target(&target), interact_options)
                    .await?
            }
        };
        match acted {
            InteractResult::Failed(failed) => {
                return Ok(failed_point(
                    &target,
                    UsePointFailure::Interact,
                    format!("调查回复点失败:{}", failed.detail),
                ));
            }
            InteractResult::Handoff(handoff) => {
                if handoff.reason != InteractHandoffReason::Choice {
                    return Ok(failed_point(
                        &target,
                        UsePointFailure::Interact,
                        format!(
                            "回复点没有打开恢复选项(场面:{})",
                            handoff_reason_text(handoff.reason)
                        ),
                    ));
                }
                if let Some(chosen) = answer_restore_choice(io, cancel, &target, &options).await {
                    return Ok(chosen);
                }
            }
            InteractResult::Done(_)
            | InteractResult::AlreadyDone(_)
            | InteractResult::Uncertain(_) => {}
        }
    }

    let verb = if access.mode == TriggerMode::Step {
        "踩上"
    } else {
        "调查"
    };
    let after = match read_party_vitals(io, cancel).await {
        Ok(after) => after,
        Err(error) => {
            let error = error.to_string();
            return Ok(unknown_point(
                &target,
                UsePointUnknownStage::PartyAfter,
                error.clone(),
                format!("{verb}回复点后读不到队伍:{error}"),
            ));
        }
    };
    if !fully_restored(&after) {
        let blockers = unmet_members_text(&after);
        let detail = format!(
            "{verb}了回复点 {},但没有回满:{}",
            cell_text(target.cell()),
            if blockers.is_empty() {
                "队伍仍是空的".to_owned()
            } else {
                blockers.join("、")
            }
        );
        return Ok(UsePointResult::Incomplete {
            target,
            before,
            after,
            blockers,
            detail,
        });
    }
    let revived = before.as_ref().is_some_and(|party| {
        party
            .members
            .iter()
            .any(|member| member.hp.unwrap_or(0) <= 0)
    });
    let detail = format!(
        "{verb}回复点 {},HP/MP 回满{}",
        cell_text(target.cell()),
        if revived {
            ",倒下的人复活了"
        } else {
            ""
        }
    );
    Ok(UsePointResult::Restored {
        target,
        before,
        after,
        detail,
    })
}

/// Stand on a save point and save to slot 20, or investigate a restore point and verify it.
pub async fn use_point<'a>(
    io: &'a dyn GameIO,
    cancel: &'a CancellationToken,
    target: RecoveryPointTarget,
    options: UsePointOptions<'a>,
) -> Result<UsePointResult, RecoveryError> {
    match target {
        RecoveryPointTarget::Save { .. } => use_save_point(io, cancel, target, options).await,
        RecoveryPointTarget::Restore { .. } => use_restore_point(io, cancel, target, options).await,
    }
}

fn recovery_need_text(need: RecoveryNeed) -> &'static str {
    match need {
        RecoveryNeed::Revive => "revive",
        RecoveryNeed::Heal => "heal",
        RecoveryNeed::Cure => "cure",
        RecoveryNeed::Tent => "tent",
    }
}

fn recovery_blocker_text(blocker: &RecoveryBlocker) -> &'static str {
    match blocker {
        RecoveryBlocker::Unverified { .. } => "unverified",
        RecoveryBlocker::Fallen { .. } => "fallen",
        RecoveryBlocker::BelowFloor { .. } => "below-floor",
        RecoveryBlocker::Ailment { .. } => "ailment",
    }
}

fn rest_of_sleep(target: RestTarget, result: SleepAtInnResult) -> RestResult {
    let sleep_copy = result.clone();
    match result {
        SleepAtInnResult::Slept { detail, .. } => RestResult::Rested {
            target,
            detail,
            sleep: Some(sleep_copy),
        },
        SleepAtInnResult::Incomplete {
            blockers, detail, ..
        } => RestResult::Incomplete {
            target,
            blockers,
            detail,
        },
        SleepAtInnResult::Failed { reason, detail, .. } => RestResult::Failed {
            target,
            reason: RestFailure::from(reason),
            detail,
        },
        SleepAtInnResult::Unknown { detail, .. } => RestResult::Unknown { target, detail },
    }
}

async fn heal_at<'a>(
    io: &'a dyn GameIO,
    cancel: &'a CancellationToken,
    target: RestTarget,
    options: &RestAtOptions<'a>,
) -> Result<RestResult, RecoveryError> {
    let allow_tent = matches!(target, RestTarget::Save { .. } | RestTarget::Restore { .. });
    let healed = match options.heal.as_ref() {
        Some(hook) => hook.call(io, cancel, allow_tent).await?,
        None => {
            let say_hook = options.say.clone();
            let mut forwarding = move |line: String| {
                if let Some(hook) = say_hook.as_ref() {
                    hook.call(&line);
                }
            };
            let heal_options = HealPartyOptions {
                minimum_hp_percent: Some(100),
                full_hp_percent: Some(100),
                allow_tent: Some(allow_tent),
                say: Some(&mut forwarding),
                ..HealPartyOptions::default()
            };
            heal_party(io, heal_options, cancel).await?
        }
    };
    match healed {
        HealPartyResult::Healed { detail, .. } | HealPartyResult::NotNeeded { detail, .. } => {
            Ok(RestResult::Rested {
                target,
                detail,
                sleep: None,
            })
        }
        HealPartyResult::NoMeans {
            missing, detail, ..
        } => Ok(RestResult::Incomplete {
            target,
            blockers: missing
                .iter()
                .map(|need| recovery_need_text(*need).to_owned())
                .collect(),
            detail: format!("没有能补满队伍的道具或魔法:{detail}"),
        }),
        HealPartyResult::Incomplete {
            blockers, detail, ..
        } => Ok(RestResult::Incomplete {
            target,
            blockers: blockers
                .iter()
                .map(|blocker| recovery_blocker_text(blocker).to_owned())
                .collect(),
            detail,
        }),
        HealPartyResult::Unreadable { detail, .. } => Ok(RestResult::Unknown { target, detail }),
    }
}

/// Rest at an inn, a restore point or a save circle. Inns sleep directly (the old `planRestAt`
/// passed `revive: true` for them); restore points are investigated first and then topped up
/// with field recovery; a save circle only allows a tent/cottage.
pub async fn rest_at<'a>(
    io: &'a dyn GameIO,
    cancel: &'a CancellationToken,
    target: RestTarget,
    options: RestAtOptions<'a>,
) -> Result<RestResult, RecoveryError> {
    let mut options = options;
    match target {
        RestTarget::Inn { .. } => {
            let inn_target = inn_target_of(&target);
            let sleep_options = SleepAtInnOptions {
                data: options.data,
                session: options.session.take(),
                move_: options.move_.take(),
                say: options.say.clone(),
                wait_ms: None,
                interact: options.interact.clone(),
                choose: options.choose.clone(),
                advance: options.advance.clone(),
            };
            let slept = sleep_at_inn(io, cancel, inn_target, sleep_options).await?;
            Ok(rest_of_sleep(target, slept))
        }
        RestTarget::Restore { .. } => {
            let point_target = point_target_of(&target);
            let point_options = UsePointOptions {
                data: options.data,
                graph: options.graph,
                session: options.session.take(),
                move_: options.move_.take(),
                say: options.say.clone(),
                navigate: options.navigate.clone(),
                interact: options.interact.clone(),
                choose: options.choose.clone(),
                advance: options.advance.clone(),
            };
            let used = use_point(io, cancel, point_target, point_options).await?;
            match used {
                UsePointResult::Restored { detail, .. } | UsePointResult::Saved { detail, .. } => {
                    return Ok(RestResult::Rested {
                        target,
                        detail,
                        sleep: None,
                    });
                }
                UsePointResult::Failed { reason, detail, .. } => {
                    return Ok(RestResult::Failed {
                        target,
                        reason: RestFailure::from(reason),
                        detail,
                    });
                }
                UsePointResult::Unknown { detail, .. } => {
                    return Ok(RestResult::Unknown { target, detail });
                }
                UsePointResult::Incomplete { ref detail, .. } => {
                    if let Some(hook) = options.say.as_ref() {
                        hook.call(&format!("  {detail}"));
                    }
                }
            }
            heal_at(io, cancel, target, &options).await
        }
        RestTarget::Save { .. } => heal_at(io, cancel, target, &options).await,
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, Mutex as StdMutex};

    use ffpr_data::{
        BoundObjectKind, Cell, Condition, EffectOccurrence, EventEffect, EventNode, FlagGraph,
        PathCondition, ScriptEffect, ScriptEffectPayload, ScriptOperands, StateKind, ValueOperand,
    };
    use tokio_util::sync::CancellationToken;

    use super::{
        ChooseHook, InteractHook, NavigateHook, RecoveryPointTarget, UsePointFailure,
        UsePointOptions, UsePointResult, use_point,
    };
    use crate::interact::types::{
        InteractDone, InteractHandoff, InteractHandoffReason, InteractResult, InteractionKind,
        InteractionTarget,
    };
    use crate::move_::{
        NavigateArrived, NavigateInterrupted, NavigateResult, NavigateTally, StoryHook,
    };
    use crate::story::{
        ChoiceKind, ChoiceOption, ChoiceScene, DialogContent, FreeScene, StoryChoice, StoryOutcome,
        StoryScene,
    };
    use crate::testing::point_world::{
        FakePointMember, FakePointOptions, FakePointWorld, POINT_CONFIRM_CELL, POINT_MAP,
        POINT_STEP_CELL, grind_game_data,
    };

    fn arrived(goal: Cell, map_id: i64) -> NavigateResult {
        NavigateResult::Arrived(NavigateArrived {
            goal,
            map_id,
            cell: goal,
            detail: "到了".to_owned(),
            tally: NavigateTally {
                plans: 1,
                turns: 1,
                elapsed_ms: 10.0,
                carries: 0,
                story_stops: 0,
                fight_paused_ms: 0.0,
                story_paused_ms: 0.0,
                story_map_stops: 0,
            },
            events: Vec::new(),
            trigger_cell: None,
            entered_map: false,
        })
    }

    fn save_target(cell: Cell) -> RecoveryPointTarget {
        RecoveryPointTarget::Save {
            map_id: 5,
            cell,
            name: Some(Some("测试存档点".to_owned())),
        }
    }

    fn restore_target(cell: Cell) -> RecoveryPointTarget {
        RecoveryPointTarget::Restore {
            map_id: POINT_MAP,
            cell,
            entity_id: None,
            name: Some(Some("测试回复点".to_owned())),
            choice: None,
        }
    }

    fn done_interact(target: &RecoveryPointTarget) -> InteractResult {
        InteractResult::Done(InteractDone {
            target: InteractionTarget {
                entity_id: None,
                flag_id: None,
                name: None,
                content: None,
                accept_action_direction: None,
                ..InteractionTarget::new(
                    if matches!(target, RecoveryPointTarget::Restore { .. }) {
                        InteractionKind::RestorePoint
                    } else {
                        InteractionKind::SavePoint
                    },
                    target.map_id(),
                    target.cell(),
                )
            },
            effects: Vec::new(),
            pages: 1,
            attempts: 1,
            detail: "调查了回复点".to_owned(),
        })
    }

    fn choice_handoff(target: &RecoveryPointTarget) -> InteractResult {
        InteractResult::Handoff(InteractHandoff {
            reason: InteractHandoffReason::Choice,
            scene: StoryScene::Choice(ChoiceScene {
                state: Some("Message".to_owned()),
                map: Some(target.map_id()),
                choice: StoryChoice {
                    kind: ChoiceKind::Select,
                    options: vec!["是".to_owned(), "否".to_owned()],
                    default_index: Some(1),
                    question: Some(DialogContent {
                        speaker: None,
                        lines: vec!["要睡一会儿吗？".to_owned()],
                        playing: false,
                    }),
                },
            }),
            target: InteractionTarget {
                entity_id: None,
                flag_id: None,
                name: None,
                content: None,
                accept_action_direction: None,
                ..InteractionTarget::new(
                    InteractionKind::RestorePoint,
                    target.map_id(),
                    target.cell(),
                )
            },
            effects: Vec::new(),
            pages: 1,
            attempts: 1,
            detail: "出现休息选项".to_owned(),
        })
    }

    fn free_outcome() -> StoryOutcome {
        StoryOutcome::Free {
            pages: 1,
            notes: Vec::new(),
            scene: FreeScene {
                state: Some("Player".to_owned()),
                map: POINT_MAP,
                cell: Some([1, 1]),
            },
        }
    }

    fn member(name: &str, hp: i64, max_hp: i64, mp: i64, max_mp: i64) -> FakePointMember {
        FakePointMember::with_vitals(name, hp, max_hp, mp, max_mp)
    }

    fn choice_bed_graph(cell: Cell, script_id: i64, yes_index: i64) -> FlagGraph {
        let yes_path = PathCondition::atom(Condition::Comparison {
            left: ValueOperand::State {
                state_kind: StateKind::Selection,
                name: "MessageSelection".to_owned(),
                index: 0,
            },
            operator: "＝".to_owned(),
            right: ValueOperand::Immediate { value: yes_index },
        });
        let always = PathCondition::always();
        let effect_at = |instruction_index: usize,
                         path: PathCondition,
                         occurrence: EffectOccurrence,
                         payload: ScriptEffectPayload| EventEffect {
            script_name: "sc_test_bed".to_owned(),
            script_location: "test/sc_test_bed.json".to_owned(),
            instruction_index,
            path: path.clone(),
            after_battle: false,
            effect: ScriptEffect {
                instruction_index,
                entry_point: 0,
                segment: "Main".to_owned(),
                path,
                occurrence,
                payload,
            },
        };
        FlagGraph {
            nodes: vec![EventNode {
                id: format!("{POINT_MAP}:bed:{script_id}"),
                map_id: POINT_MAP,
                map_name: "测试旅社".to_owned(),
                object_kind: BoundObjectKind::Event,
                object_name: "测试床".to_owned(),
                cell: Some(cell),
                entity_id: Some(script_id),
                script_id,
                script_name: "sc_test_bed".to_owned(),
                script_location: "test/sc_test_bed.json".to_owned(),
                layer: None,
                availability: always.clone(),
                effects: vec![
                    effect_at(
                        1,
                        always,
                        EffectOccurrence::Unconditional,
                        ScriptEffectPayload::Choice {
                            mode: Some(2),
                            default_choice: Some(1),
                        },
                    ),
                    effect_at(
                        2,
                        yes_path.clone(),
                        EffectOccurrence::Conditional,
                        ScriptEffectPayload::StateChange {
                            operation: "RecoveryHP".to_owned(),
                            operands: ScriptOperands {
                                i_values: vec![0, 1, 1],
                                r_values: Vec::new(),
                                s_values: Vec::new(),
                            },
                            puppet: None,
                        },
                    ),
                    effect_at(
                        3,
                        yes_path,
                        EffectOccurrence::Conditional,
                        ScriptEffectPayload::StateChange {
                            operation: "RecoveryMP".to_owned(),
                            operands: ScriptOperands {
                                i_values: vec![0, 1, 1, 1],
                                r_values: Vec::new(),
                                s_values: Vec::new(),
                            },
                            puppet: None,
                        },
                    ),
                ],
                writes: Vec::new(),
                reads: Vec::new(),
            }],
            edges: Vec::new(),
            bindings: Vec::new(),
            issues: Vec::new(),
            layer_stats: Vec::new(),
        }
    }

    #[tokio::test]
    async fn use_point_stands_on_the_save_point_and_writes_slot_20_once() {
        let game = Arc::new(FakePointWorld::new(FakePointOptions::default()));
        let data = grind_game_data();
        let cancel = CancellationToken::new();
        let mut options = UsePointOptions::new(&data);
        let game_nav = game.clone();
        options.navigate = Some(NavigateHook::new(move |_io, _cancel, goal, _nav| {
            game_nav.set_cell(goal);
            Box::pin(async move { Ok(arrived(goal, 5)) })
        }));
        let result = use_point(game.as_ref(), &cancel, save_target([2, 1]), options)
            .await
            .expect("use_point");
        match result {
            UsePointResult::Saved { cell, .. } => {
                assert_eq!(game.saves(), 1);
                assert_eq!(cell[0], 2);
            }
            other => panic!("unexpected result: {other:?}"),
        }
    }

    #[tokio::test]
    async fn use_point_refuses_to_save_when_the_list_has_no_slot_20() {
        let mut slots = vec![21, 22];
        slots.extend(1..=19);
        let game = Arc::new(FakePointWorld::new(FakePointOptions {
            save: crate::testing::save_world::FakeSaveWorldOptions {
                slots: Some(slots),
                ..Default::default()
            },
            ..FakePointOptions::default()
        }));
        let data = grind_game_data();
        let cancel = CancellationToken::new();
        let mut options = UsePointOptions::new(&data);
        let game_nav = game.clone();
        options.navigate = Some(NavigateHook::new(move |_io, _cancel, goal, _nav| {
            game_nav.set_cell(goal);
            Box::pin(async move { Ok(arrived(goal, 5)) })
        }));
        let result = use_point(game.as_ref(), &cancel, save_target([2, 1]), options)
            .await
            .expect("use_point");
        match result {
            UsePointResult::Failed { reason, .. } => {
                assert_eq!(reason, UsePointFailure::Save);
            }
            other => panic!("unexpected result: {other:?}"),
        }
        assert_eq!(game.saves(), 0);
    }

    #[tokio::test]
    async fn use_point_rejects_a_save_point_reached_on_the_wrong_map() {
        let game = Arc::new(FakePointWorld::new(FakePointOptions {
            map_id: Some(9),
            ..FakePointOptions::default()
        }));
        let data = grind_game_data();
        let cancel = CancellationToken::new();
        let mut options = UsePointOptions::new(&data);
        options.navigate = Some(NavigateHook::new(|_io, _cancel, goal, _nav| {
            Box::pin(async move { Ok(arrived(goal, 9)) })
        }));
        let result = use_point(game.as_ref(), &cancel, save_target([2, 1]), options)
            .await
            .expect("use_point");
        match result {
            UsePointResult::Failed { reason, .. } => {
                assert_eq!(reason, UsePointFailure::WrongMap);
            }
            other => panic!("unexpected result: {other:?}"),
        }
        assert_eq!(game.saves(), 0);
    }

    #[tokio::test]
    async fn use_point_walks_onto_a_step_triggered_restore_point_and_verifies_full_hp_mp() {
        let game = Arc::new(FakePointWorld::new(FakePointOptions {
            map_id: Some(POINT_MAP),
            party: Some(vec![member("角色甲", 40, 100, 3, 20)]),
            ..FakePointOptions::default()
        }));
        let data = grind_game_data();
        let cancel = CancellationToken::new();
        let target = restore_target(POINT_STEP_CELL);
        let moves = Arc::new(StdMutex::new(0_usize));
        let interacts = Arc::new(StdMutex::new(0_usize));
        let mut options = UsePointOptions::new(&data);
        let game_nav = game.clone();
        let moves_handler = moves.clone();
        options.navigate = Some(NavigateHook::new(move |_io, _cancel, goal, nav| {
            *moves_handler.lock().unwrap_or_else(|e| e.into_inner()) += 1;
            assert_eq!(nav.expected_map_id, Some(POINT_MAP));
            assert_eq!(
                nav.step_event_cells.map(|cells| cells.to_vec()),
                Some(vec![POINT_STEP_CELL])
            );
            game_nav.set_cell([2, 1]);
            game_nav.set_party(vec![member("角色甲", 100, 100, 20, 20)]);
            let detail = "目标回复格触发剧情后把队伍放到了 (2, 1)".to_owned();
            Box::pin(async move {
                Ok(NavigateResult::Arrived(NavigateArrived {
                    goal,
                    map_id: POINT_MAP,
                    cell: [2, 1],
                    detail,
                    tally: NavigateTally {
                        plans: 1,
                        turns: 1,
                        elapsed_ms: 10.0,
                        carries: 0,
                        story_stops: 0,
                        fight_paused_ms: 0.0,
                        story_paused_ms: 0.0,
                        story_map_stops: 0,
                    },
                    events: Vec::new(),
                    trigger_cell: Some(goal),
                    entered_map: false,
                }))
            })
        }));
        let target_for_interact = target.clone();
        let interacts_handler = interacts.clone();
        options.interact = Some(InteractHook::new(move |_io, _cancel, _target, _options| {
            *interacts_handler.lock().unwrap_or_else(|e| e.into_inner()) += 1;
            let target = target_for_interact.clone();
            Box::pin(async move { Ok(done_interact(&target)) })
        }));
        let result = use_point(game.as_ref(), &cancel, target, options)
            .await
            .expect("use_point");
        match result {
            UsePointResult::Restored { detail, .. } => {
                assert!(detail.contains("踩上回复点"));
            }
            other => panic!("unexpected result: {other:?}"),
        }
        assert_eq!(*moves.lock().unwrap_or_else(|e| e.into_inner()), 1);
        assert_eq!(*interacts.lock().unwrap_or_else(|e| e.into_inner()), 0);
    }

    #[tokio::test]
    async fn use_point_investigates_a_confirm_triggered_restore_point_and_verifies_full_hp_mp() {
        let game = Arc::new(FakePointWorld::new(FakePointOptions {
            map_id: Some(POINT_MAP),
            party: Some(vec![member("角色甲", 40, 100, 3, 20)]),
            ..FakePointOptions::default()
        }));
        let data = grind_game_data();
        let cancel = CancellationToken::new();
        let target = restore_target(POINT_CONFIRM_CELL);
        let moves = Arc::new(StdMutex::new(0_usize));
        let mut options = UsePointOptions::new(&data);
        let moves_handler = moves.clone();
        options.navigate = Some(NavigateHook::new(move |_io, _cancel, goal, _nav| {
            *moves_handler.lock().unwrap_or_else(|e| e.into_inner()) += 1;
            Box::pin(async move { Ok(arrived(goal, 5)) })
        }));
        let game_interact = game.clone();
        let target_for_interact = target.clone();
        options.interact = Some(InteractHook::new(move |_io, _cancel, _target, _options| {
            game_interact.set_party(vec![member("角色甲", 100, 100, 20, 20)]);
            let target = target_for_interact.clone();
            Box::pin(async move { Ok(done_interact(&target)) })
        }));
        let result = use_point(game.as_ref(), &cancel, target, options)
            .await
            .expect("use_point");
        match result {
            UsePointResult::Restored { detail, after, .. } => {
                assert!(detail.contains("调查回复点"));
                assert_eq!(after.members[0].hp, Some(100));
                assert_eq!(after.members[0].mp, Some(20));
            }
            other => panic!("unexpected result: {other:?}"),
        }
        assert_eq!(*moves.lock().unwrap_or_else(|e| e.into_inner()), 0);
    }

    #[tokio::test]
    async fn use_point_reports_an_incomplete_restore_when_hp_mp_did_not_refill() {
        let game = Arc::new(FakePointWorld::new(FakePointOptions {
            map_id: Some(POINT_MAP),
            party: Some(vec![member("角色甲", 40, 100, 3, 20)]),
            ..FakePointOptions::default()
        }));
        let data = grind_game_data();
        let cancel = CancellationToken::new();
        let target = restore_target(POINT_CONFIRM_CELL);
        let mut options = UsePointOptions::new(&data);
        let game_interact = game.clone();
        let target_for_interact = target.clone();
        options.interact = Some(InteractHook::new(move |_io, _cancel, _target, _options| {
            game_interact.set_party(vec![member("角色甲", 60, 100, 3, 20)]);
            let target = target_for_interact.clone();
            Box::pin(async move { Ok(done_interact(&target)) })
        }));
        let result = use_point(game.as_ref(), &cancel, target, options)
            .await
            .expect("use_point");
        match result {
            UsePointResult::Incomplete { blockers, .. } => {
                assert!(!blockers.is_empty());
            }
            other => panic!("unexpected result: {other:?}"),
        }
    }

    #[tokio::test]
    async fn use_point_answers_a_confirm_bed_choice_using_the_flag_graph_message_selection_index() {
        let game = Arc::new(FakePointWorld::new(FakePointOptions {
            map_id: Some(POINT_MAP),
            party: Some(vec![member("角色甲", 20, 100, 1, 20)]),
            ..FakePointOptions::default()
        }));
        let data = grind_game_data();
        let cancel = CancellationToken::new();
        let target = restore_target(POINT_CONFIRM_CELL);
        let graph = choice_bed_graph(POINT_CONFIRM_CELL, 9002, 0);
        let chosen = Arc::new(StdMutex::new(Vec::<ChoiceOption>::new()));
        let mut options = UsePointOptions::new(&data);
        options.graph = Some(&graph);
        let target_for_interact = target.clone();
        options.interact = Some(InteractHook::new(move |_io, _cancel, _target, _options| {
            let target = target_for_interact.clone();
            Box::pin(async move { Ok(choice_handoff(&target)) })
        }));
        let game_choose = game.clone();
        let chosen_handler = chosen.clone();
        options.choose = Some(ChooseHook::new(move |_io, _cancel, option| {
            chosen_handler
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(option);
            game_choose.set_party(vec![member("角色甲", 100, 100, 20, 20)]);
            Box::pin(async { Ok(()) })
        }));
        options.advance = Some(StoryHook::new(|| {
            let outcome = free_outcome();
            Box::pin(async move { Ok(outcome) })
        }));
        let result = use_point(game.as_ref(), &cancel, target, options)
            .await
            .expect("use_point");
        match result {
            UsePointResult::Restored { .. } => {}
            other => panic!("unexpected result: {other:?}"),
        }
        assert_eq!(
            *chosen.lock().unwrap_or_else(|e| e.into_inner()),
            vec![ChoiceOption::Index(0)]
        );
    }

    #[tokio::test]
    async fn use_point_refuses_to_blindly_guess_a_bed_choice_without_a_graph_or_target_choice() {
        let game = Arc::new(FakePointWorld::new(FakePointOptions {
            map_id: Some(POINT_MAP),
            party: Some(vec![member("角色甲", 20, 100, 1, 20)]),
            ..FakePointOptions::default()
        }));
        let data = grind_game_data();
        let cancel = CancellationToken::new();
        let target = restore_target(POINT_CONFIRM_CELL);
        let chose = Arc::new(StdMutex::new(0_usize));
        let mut options = UsePointOptions::new(&data);
        let target_for_interact = target.clone();
        options.interact = Some(InteractHook::new(move |_io, _cancel, _target, _options| {
            let target = target_for_interact.clone();
            Box::pin(async move { Ok(choice_handoff(&target)) })
        }));
        let chose_handler = chose.clone();
        options.choose = Some(ChooseHook::new(move |_io, _cancel, _option| {
            *chose_handler.lock().unwrap_or_else(|e| e.into_inner()) += 1;
            Box::pin(async { Ok(()) })
        }));
        let result = use_point(game.as_ref(), &cancel, target, options)
            .await
            .expect("use_point");
        match result {
            UsePointResult::Failed { reason, detail, .. } => {
                assert_eq!(reason, UsePointFailure::Story);
                assert!(detail.contains("不能盲按"));
            }
            other => panic!("expected failure without data-backed choice, got {other:?}"),
        }
        assert_eq!(*chose.lock().unwrap_or_else(|e| e.into_inner()), 0);
    }

    #[tokio::test]
    async fn use_point_answers_a_step_triggered_bed_choice_when_navigation_stops_on_choice() {
        let game = Arc::new(FakePointWorld::new(FakePointOptions {
            map_id: Some(POINT_MAP),
            party: Some(vec![member("角色甲", 20, 100, 1, 20)]),
            ..FakePointOptions::default()
        }));
        let data = grind_game_data();
        let cancel = CancellationToken::new();
        let target = restore_target(POINT_STEP_CELL);
        let graph = choice_bed_graph(POINT_STEP_CELL, 9001, 0);
        let chosen = Arc::new(StdMutex::new(Vec::<ChoiceOption>::new()));
        let mut options = UsePointOptions::new(&data);
        options.graph = Some(&graph);
        options.navigate = Some(NavigateHook::new(|_io, _cancel, goal, _nav| {
            Box::pin(async move {
                Ok(NavigateResult::Interrupted(NavigateInterrupted {
                    goal,
                    map_id: Some(POINT_MAP),
                    cell: Some(goal),
                    detail: "停在休息选项".to_owned(),
                    tally: NavigateTally {
                        plans: 1,
                        turns: 1,
                        elapsed_ms: 10.0,
                        carries: 0,
                        story_stops: 1,
                        fight_paused_ms: 0.0,
                        story_paused_ms: 0.0,
                        story_map_stops: 0,
                    },
                    events: Vec::new(),
                    stop: "choice".to_owned(),
                    choice: None,
                }))
            })
        }));
        let game_choose = game.clone();
        let chosen_handler = chosen.clone();
        options.choose = Some(ChooseHook::new(move |_io, _cancel, option| {
            chosen_handler
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(option);
            game_choose.set_party(vec![member("角色甲", 100, 100, 20, 20)]);
            Box::pin(async { Ok(()) })
        }));
        options.advance = Some(StoryHook::new(|| {
            let outcome = free_outcome();
            Box::pin(async move { Ok(outcome) })
        }));
        let result = use_point(game.as_ref(), &cancel, target, options)
            .await
            .expect("use_point");
        match result {
            UsePointResult::Restored { .. } => {}
            other => panic!("unexpected result: {other:?}"),
        }
        assert_eq!(
            *chosen.lock().unwrap_or_else(|e| e.into_inner()),
            vec![ChoiceOption::Index(0)]
        );
    }

    #[tokio::test]
    async fn use_point_walks_to_the_accept_action_direction_side_of_a_scripted_bed_chooses_yes_from_data_and_heals()
     {
        use std::path::PathBuf;

        use ffpr_data::shared::Env;
        use ffpr_data::{load_flag_graph, load_game_data};
        use ffpr_io::sim::{
            Facing, GameRepository, GameState, GameStateInit, PartyMemberState, PositionState,
            SimGameIOOptions, create_sim_game_io,
        };

        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("test")
            .join("fixtures")
            .join("io")
            .join("sim")
            .join("events")
            .to_string_lossy()
            .into_owned();
        let env = Env::from_pairs([
            ("FFPR_DEPS", root.as_str()),
            ("FFPR_GAME_EXPORT", root.as_str()),
        ]);
        let data = load_game_data("ff1", &env).expect("fixture data");
        let graph = load_flag_graph("ff1", &env).expect("fixture graph");
        let repository = GameRepository::new(data.clone(), Some(env));
        repository.prepare(None).await.expect("repository prepare");
        let mut init = GameStateInit::new(PositionState {
            map_id: 11,
            cell: [0, 1],
            layer: Some(1),
            facing: Facing::Right,
        });
        init.party = Some(vec![PartyMemberState {
            character_id: Some(1),
            name: "测试勇者".to_owned(),
            job_id: Some(1),
            job: "自由人".to_owned(),
            level: 1,
            hp: 9,
            max_hp: 30,
            mp: 1,
            max_mp: 5,
            statuses: vec!["无法战斗".to_owned()],
            skills: Vec::new(),
            equipment: None,
            experience: None,
            stats: None,
        }]);
        init.money = Some(50);
        let state = GameState::new(init).expect("state");
        let io = create_sim_game_io(
            state.clone(),
            repository,
            SimGameIOOptions {
                graph: Some(graph.clone()),
                ..Default::default()
            },
        )
        .expect("sim io");
        let cancel = CancellationToken::new();
        let target = RecoveryPointTarget::Restore {
            map_id: 11,
            cell: [1, 1],
            entity_id: None,
            name: Some(Some("测试旅社床".to_owned())),
            choice: None,
        };
        let mut options = UsePointOptions::new(&data);
        options.graph = Some(&graph);
        let result = use_point(&io, &cancel, target, options)
            .await
            .expect("use_point");
        let UsePointResult::Restored { detail, .. } = result else {
            panic!("expected restored: {result:?}");
        };
        let _ = detail;
        let snapshot = state.snapshot();
        assert_eq!(
            snapshot.position.cell,
            [1, 2],
            "must stand on allowed South side"
        );
        assert_eq!(snapshot.position.facing, Facing::Up);
        assert_eq!(snapshot.party[0].hp, 30);
        assert_eq!(snapshot.party[0].mp, 5);
        assert!(snapshot.party[0].statuses.is_empty());
        assert_eq!(snapshot.money, 40);

        let bogus_target = RecoveryPointTarget::Restore {
            map_id: 11,
            cell: [3, 1],
            entity_id: None,
            name: Some(Some("装饰床头".to_owned())),
            choice: None,
        };
        let mut bogus_options = UsePointOptions::new(&data);
        bogus_options.graph = Some(&graph);
        let bogus = use_point(&io, &cancel, bogus_target, bogus_options)
            .await
            .expect("use_point");
        let UsePointResult::Failed { reason, detail, .. } = bogus else {
            panic!("unscripted object_type 10 must fail");
        };
        assert_eq!(reason, UsePointFailure::Trigger);
        assert!(detail.contains("AnimEntity"), "{detail}");
    }
}
