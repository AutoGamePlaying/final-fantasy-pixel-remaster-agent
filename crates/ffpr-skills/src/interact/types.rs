//! Interaction and evidence types (`docs/game-split.md` §2.3, §4 `skills/interact` and §5
//! task G). The caller resolves a plan reference through data and passes the object's cell, kind
//! and game data ids; this module never looks an object up by display name. Results are
//! discriminated unions so control flow never parses Chinese text, and evidence is a structured
//! list of what actually changed between two snapshots.
//!
//! Corresponds to TypeScript `src/skills/interact/types.ts`.

use std::collections::BTreeMap;
use std::fmt;

use ffpr_data::{ActionSide, Cell, GameData, OrderedMap};
use ffpr_io::{GameClientError, GameIoError, Point, ReplyError};
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use thiserror::Error;

use crate::battle::fight::BattleHooks;
use crate::move_::{
    FightHook, MoveBudget, MoveMode, MoveSession, PlanStart, SayHook, StoryHook, WalkFailedEvent,
    WalkFailedHook, WalkTuning,
};
use crate::story::{ChoiceKind, StoryScene};

/// Maximum JavaScript safe integer (`2^53 - 1`), used to emit whole floats as JSON integers.
const MAX_SAFE_INT_F64: f64 = 9_007_199_254_740_991.0;

/// Serializes an `f64` matching JavaScript `JSON.stringify` (integers without `.0`, `-0.0` as `0`).
pub(crate) fn serialize_js_f64<S: Serializer>(
    value: &f64,
    serializer: S,
) -> Result<S::Ok, S::Error> {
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

struct JsF64(f64);

impl Serialize for JsF64 {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serialize_js_f64(&self.0, serializer)
    }
}

/// Serializes an `Option<Point>` matching JavaScript `JSON.stringify` number formatting.
pub(crate) fn serialize_option_js_point<S: Serializer>(
    value: &Option<Point>,
    serializer: S,
) -> Result<S::Ok, S::Error> {
    value
        .map(|point| [JsF64(point[0]), JsF64(point[1])])
        .serialize(serializer)
}

/// Deserializes a JSON field that distinguishes absent (`None`), explicit `null` (`Some(None)`),
/// and a present value (`Some(Some(T))`).
fn deserialize_optional_nullable<'de, T, D>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    T: Deserialize<'de>,
    D: Deserializer<'de>,
{
    Option::<T>::deserialize(deserializer).map(Some)
}

/// Transport, reply-parsing, or logic error propagated by interaction primitives.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum InteractError {
    #[error(transparent)]
    Io(#[from] GameIoError),
    #[error(transparent)]
    Reply(#[from] ReplyError),
    #[error("{0}")]
    Failed(String),
}

impl InteractError {
    pub fn failed(message: impl Into<String>) -> Self {
        Self::Failed(message.into())
    }
}

impl From<GameClientError> for InteractError {
    fn from(error: GameClientError) -> Self {
        match error {
            GameClientError::Io(err) => Self::Io(err),
            GameClientError::Reply(err) => Self::Reply(err),
        }
    }
}

/// Cardinal facing direction used when turning toward an interaction target.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Facing {
    Up,
    Down,
    Left,
    Right,
}

impl Facing {
    /// Returns the canonical wire string matching TypeScript `Facing`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Up => "Up",
            Self::Down => "Down",
            Self::Left => "Left",
            Self::Right => "Right",
        }
    }

    /// Converts this facing direction into the matching `ffpr_data::ActionSide`.
    pub const fn to_action_side(self) -> ActionSide {
        match self {
            Self::Up => ActionSide::Up,
            Self::Down => ActionSide::Down,
            Self::Left => ActionSide::Left,
            Self::Right => ActionSide::Right,
        }
    }
}

impl fmt::Display for Facing {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl From<Facing> for ActionSide {
    fn from(facing: Facing) -> Self {
        facing.to_action_side()
    }
}

impl From<ActionSide> for Facing {
    fn from(side: ActionSide) -> Self {
        match side {
            ActionSide::Up => Self::Up,
            ActionSide::Down => Self::Down,
            ActionSide::Left => Self::Left,
            ActionSide::Right => Self::Right,
        }
    }
}

/// What kind of object the plan points at. The kind decides which live entity proves presence and
/// whether the target is approached from beside it or stepped on. `Trigger` is a step-on script
/// event (a boss trigger or exit event); `HiddenItem` is normally investigated in place. The
/// kind, not whether the target cell looks like a wall, comes from data (E:2640/2661); a solid
/// chest, NPC or mechanism is still interacted with from beside it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum InteractionKind {
    Chest,
    HiddenItem,
    Npc,
    Event,
    Mechanism,
    RestorePoint,
    SavePoint,
    Shop,
    Trigger,
}

/// How an interaction target is approached: beside it (`Adjacent`) or standing on it (`OnTarget`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum InteractApproach {
    Adjacent,
    OnTarget,
}

/// A data-resolved interaction target. `name`/`content` are display text only; `entity_id` and
/// `flag_id` are the game data ids used to find the live object and read its save flag (P:104 /
/// G:9707: a boss or trigger is identified by its script/monster id, never by its display name).
/// Keeping target text out of matching follows `docs/migration-plan.md` §2 items 2 and 4.
///
/// Each optional nullable field distinguishes omitted (`None`, TS `undefined`), explicit `null`
/// (`Some(None)`), and a value (`Some(Some(v))`) for exact JSON parity and for
/// `accept_action_direction` resolution semantics.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InteractionTarget {
    pub kind: InteractionKind,
    pub map_id: i64,
    pub cell: Cell,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_optional_nullable"
    )]
    pub entity_id: Option<Option<i64>>,
    /// `TreasureBox` save flag id, when the data row has one.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_optional_nullable"
    )]
    pub flag_id: Option<Option<i64>>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_optional_nullable"
    )]
    pub name: Option<Option<String>>,
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_optional_nullable"
    )]
    pub content: Option<Option<String>>,
    /// `accept_action_direction` from the map object: 1=player above, 2=right, 4=below, 8=left,
    /// 15=any. `None` means the caller did not resolve it; interact then reads the object from
    /// `options.data`. `Some(None)` means the exported value was unknown.
    #[serde(
        default,
        skip_serializing_if = "Option::is_none",
        deserialize_with = "deserialize_optional_nullable"
    )]
    pub accept_action_direction: Option<Option<i64>>,
}

impl InteractionTarget {
    /// Creates a target with only the required `kind`, `map_id`, and `cell` fields set.
    pub fn new(kind: InteractionKind, map_id: i64, cell: Cell) -> Self {
        Self {
            kind,
            map_id,
            cell,
            entity_id: None,
            flag_id: None,
            name: None,
            content: None,
            accept_action_direction: None,
        }
    }

    /// Returns the concrete entity id, treating both omitted and explicit `null` as `None`.
    pub fn entity_id(&self) -> Option<i64> {
        self.entity_id.flatten()
    }

    /// Returns the concrete treasure flag id, treating both omitted and explicit `null` as `None`.
    pub fn flag_id(&self) -> Option<i64> {
        self.flag_id.flatten()
    }

    /// Returns the display name if present and non-null.
    pub fn name(&self) -> Option<&str> {
        self.name.as_ref().and_then(Option::as_deref)
    }

    /// Returns the display content text if present and non-null.
    pub fn content(&self) -> Option<&str> {
        self.content.as_ref().and_then(Option::as_deref)
    }
}

/// Navigate options a caller may override without repeating `data`/`session`, matching
/// TypeScript `Omit<NavigateOptions, "data" | "session">`.
#[derive(Clone, Default)]
pub struct NavigateOverrides<'a> {
    pub mode: Option<MoveMode>,
    pub start: Option<PlanStart>,
    pub world_radius: Option<i64>,
    pub max_world_windows: Option<i64>,
    pub expected_map_id: Option<i64>,
    pub budget: Option<MoveBudget>,
    pub walk: WalkTuning,
    pub label: Option<String>,
    pub save_slot: Option<i64>,
    pub flee: Option<bool>,
    pub battle: Option<BattleHooks>,
    pub fight: Option<FightHook<'a>>,
    pub story: Option<StoryHook<'a>>,
    pub step_event_cells: Option<&'a [Cell]>,
    pub say: Option<SayHook<'a>>,
    pub on_walk_failed: Option<WalkFailedHook<'a>>,
}

impl fmt::Debug for NavigateOverrides<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("NavigateOverrides")
            .field("mode", &self.mode)
            .field("start", &self.start)
            .field("world_radius", &self.world_radius)
            .field("max_world_windows", &self.max_world_windows)
            .field("expected_map_id", &self.expected_map_id)
            .field("budget", &self.budget)
            .field("walk", &self.walk)
            .field("label", &self.label)
            .field("save_slot", &self.save_slot)
            .field("flee", &self.flee)
            .field("battle", &self.battle)
            .field("fight", &self.fight.as_ref().map(|_| "<fn>"))
            .field("story", &self.story.as_ref().map(|_| "<fn>"))
            .field("step_event_cells", &self.step_event_cells)
            .field("say", &self.say.as_ref().map(|_| "<fn>"))
            .field(
                "on_walk_failed",
                &self.on_walk_failed.as_ref().map(|_| "<fn>"),
            )
            .finish()
    }
}

/// Options for [`crate::interact::interact_at`].
pub struct InteractOptions<'a> {
    /// Static data the move planner reads; the target itself was already resolved from it.
    pub data: &'a GameData,
    /// Adjacent (default) for objects, `OnTarget` for scripts/items investigated in place.
    pub approach: Option<InteractApproach>,
    pub session: Option<&'a mut MoveSession>,
    /// Fields passed through to `move_::navigate` besides `data` and `session`.
    pub move_: Option<NavigateOverrides<'a>>,
    /// Story paging used after the confirm (defaults to `story::advance_story`).
    pub story: Option<StoryHook<'a>>,
    /// Test/host seam for a fight met on the way; passed through to navigate.
    pub fight: Option<FightHook<'a>>,
    /// How many stand cells to try on different sides (default 8 in `interact_at`; TS doc notes 4).
    pub max_stands: Option<usize>,
    /// Display-only progress lines.
    pub say: Option<SayHook<'a>>,
}

impl<'a> InteractOptions<'a> {
    /// Creates default interaction options for the given static game data.
    pub fn new(data: &'a GameData) -> Self {
        Self {
            data,
            approach: None,
            session: None,
            move_: None,
            story: None,
            fight: None,
            max_stands: None,
            say: None,
        }
    }
}

impl fmt::Debug for InteractOptions<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("InteractOptions")
            .field("game", &self.data.game)
            .field("approach", &self.approach)
            .field("has_session", &self.session.is_some())
            .field("move", &self.move_)
            .field("story", &self.story.as_ref().map(|_| "<fn>"))
            .field("fight", &self.fight.as_ref().map(|_| "<fn>"))
            .field("max_stands", &self.max_stands)
            .field("say", &self.say.as_ref().map(|_| "<fn>"))
            .finish()
    }
}

/// Options for [`crate::interact::face_and_confirm`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct FaceAndConfirmOptions {
    /// How long to wait for `pos.dir` to match before refusing to confirm (default 1.5 s).
    pub timeout_ms: Option<u64>,
    pub poll_ms: Option<u64>,
    /// Settle time after the direction before Enter (default 300 ms).
    pub settle_ms: Option<u64>,
    /// Settle time after Enter so the game can open its dialog (default 150 ms).
    pub after_confirm_ms: Option<u64>,
}

/// Failure reason reported by [`crate::interact::face_and_confirm`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum FaceAndConfirmFailureReason {
    KeysFailed,
    FacingTimeout,
    PositionUnreadable,
}

/// Result of [`crate::interact::face_and_confirm`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum FaceAndConfirmResult {
    #[serde(rename_all = "camelCase")]
    Confirmed {
        facing: Facing,
        #[serde(serialize_with = "serialize_js_f64")]
        waited_ms: f64,
        detail: String,
    },
    #[serde(rename_all = "camelCase")]
    Failed {
        facing: Facing,
        reason: FaceAndConfirmFailureReason,
        detail: String,
    },
}

/// Outcome kind of [`crate::interact::confirm_again`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ConfirmAgainKind {
    Pressed,
    Failed,
}

/// Result of [`crate::interact::confirm_again`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConfirmAgainResult {
    pub kind: ConfirmAgainKind,
    pub detail: String,
}

/// Reduced player position stored in an [`ActionSnapshot`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SnapshotPosition {
    pub map: Option<i64>,
    pub cell: Option<Cell>,
    pub state: Option<String>,
    pub dir: Option<String>,
    pub dialog: bool,
    pub battle: bool,
}

/// One live entity reduced to the fields a switch, door or chest can change.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SnapshotEntity {
    pub key: String,
    pub id: Option<i64>,
    pub kind: Option<String>,
    pub name: Option<String>,
    pub cell: Option<Cell>,
    pub active: bool,
    /// Chest save flag read from the entity fallback; `None` when the bridge could not read it.
    pub opened: Option<bool>,
    pub script: Option<i64>,
    pub is_already_hit: bool,
    #[serde(serialize_with = "serialize_option_js_point")]
    pub pos: Option<Point>,
}

/// Everything one action can change. A section is `None` when its read failed, which is unknown,
/// not an empty result (§7 item 8); `issues` keeps the failure text for the caller's diagnostics.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ActionSnapshot {
    pub position: Option<SnapshotPosition>,
    pub entities: Option<OrderedMap<String, SnapshotEntity>>,
    pub items: Option<OrderedMap<String, i64>>,
    pub flags: Option<BTreeMap<i64, Option<bool>>>,
    pub scene: Option<StoryScene>,
    pub issues: Vec<String>,
}

/// Context passed to [`crate::interact::diff_action_snapshots`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EvidenceContext {
    /// Cell that was pressed/investigated; entity changes farther away are ignored.
    pub cell: Cell,
    pub pages: Option<i64>,
    /// Maximum Manhattan distance for entity evidence (default 3).
    pub distance: Option<i64>,
}

impl EvidenceContext {
    /// Creates an evidence context for `cell` with default pages (`None`) and distance (`None`).
    pub const fn new(cell: Cell) -> Self {
        Self {
            cell,
            pages: None,
            distance: None,
        }
    }
}

/// How an entity changed between before and after snapshots.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum EntityChangeKind {
    Changed,
    Appeared,
    Gone,
}

/// One structured change detected between two [`ActionSnapshot`]s.
///
/// Field orders match the object literals constructed in `src/skills/interact/evidence.ts` and
/// `src/skills/interact/interact.ts`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum EvidenceEffect {
    #[serde(rename_all = "camelCase")]
    ChestFlag {
        flag_id: i64,
        before: Option<bool>,
        after: Option<bool>,
        detail: String,
    },
    #[serde(rename_all = "camelCase")]
    ItemGained {
        item: String,
        count: i64,
        detail: String,
    },
    #[serde(rename_all = "camelCase")]
    ItemLost {
        item: String,
        count: i64,
        detail: String,
    },
    #[serde(rename_all = "camelCase")]
    EntityChanged {
        change: EntityChangeKind,
        entity_id: Option<i64>,
        entity_kind: Option<String>,
        name: Option<String>,
        cell: Option<Cell>,
        detail: String,
    },
    #[serde(rename_all = "camelCase")]
    MapChanged {
        from_map: Option<i64>,
        to_map: Option<i64>,
        from_cell: Option<Cell>,
        to_cell: Option<Cell>,
        detail: String,
    },
    #[serde(rename_all = "camelCase")]
    PositionChanged {
        from_cell: Option<Cell>,
        to_cell: Option<Cell>,
        detail: String,
    },
    #[serde(rename_all = "camelCase")]
    Dialog {
        speaker: Option<String>,
        lines: Vec<String>,
        playing: bool,
        detail: String,
    },
    #[serde(rename_all = "camelCase")]
    DialogPages { pages: i64, detail: String },
    #[serde(rename_all = "camelCase")]
    Choice {
        choice_kind: ChoiceKind,
        options: Vec<String>,
        default_index: Option<i64>,
        detail: String,
    },
    #[serde(rename_all = "camelCase")]
    Battle {
        boss: bool,
        enemies: Vec<String>,
        detail: String,
    },
    #[serde(rename_all = "camelCase")]
    Shop { detail: String },
    #[serde(rename_all = "camelCase")]
    Menu { detail: String },
    #[serde(rename_all = "camelCase")]
    SceneChanged {
        from: Option<String>,
        to: Option<String>,
        detail: String,
    },
}

impl EvidenceEffect {
    /// Discriminant name matching TypeScript `effect.kind`.
    pub const fn kind(&self) -> &'static str {
        match self {
            Self::ChestFlag { .. } => "chest-flag",
            Self::ItemGained { .. } => "item-gained",
            Self::ItemLost { .. } => "item-lost",
            Self::EntityChanged { .. } => "entity-changed",
            Self::MapChanged { .. } => "map-changed",
            Self::PositionChanged { .. } => "position-changed",
            Self::Dialog { .. } => "dialog",
            Self::DialogPages { .. } => "dialog-pages",
            Self::Choice { .. } => "choice",
            Self::Battle { .. } => "battle",
            Self::Shop { .. } => "shop",
            Self::Menu { .. } => "menu",
            Self::SceneChanged { .. } => "scene-changed",
        }
    }

    /// Chinese detail text carried by this effect.
    pub fn detail(&self) -> &str {
        match self {
            Self::ChestFlag { detail, .. }
            | Self::ItemGained { detail, .. }
            | Self::ItemLost { detail, .. }
            | Self::EntityChanged { detail, .. }
            | Self::MapChanged { detail, .. }
            | Self::PositionChanged { detail, .. }
            | Self::Dialog { detail, .. }
            | Self::DialogPages { detail, .. }
            | Self::Choice { detail, .. }
            | Self::Battle { detail, .. }
            | Self::Shop { detail }
            | Self::Menu { detail }
            | Self::SceneChanged { detail, .. } => detail,
        }
    }
}

/// A one-step-away interactive, used only to explain an action that changed nothing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct NearbyInteractive {
    pub cell: Cell,
    pub entity_id: Option<i64>,
    pub entity_kind: Option<String>,
    pub name: Option<String>,
    pub detail: String,
}

/// Classification of a chest's open/closed state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ChestStateKind {
    Open,
    Closed,
    Unknown,
}

/// Source that answered a [`ChestState`] query.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ChestStateSource {
    Flag,
    Entity,
}

/// Result of [`crate::interact::read_chest_state`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChestState {
    pub kind: ChestStateKind,
    pub source: ChestStateSource,
    pub detail: String,
}

/// The action did something that its evidence proves (`kind: "done"`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InteractDone {
    pub target: InteractionTarget,
    pub effects: Vec<EvidenceEffect>,
    pub pages: i64,
    pub attempts: i64,
    pub detail: String,
}

/// The object was already in the requested state, e.g. its chest flag was already true
/// (`kind: "already-done"`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InteractAlreadyDone {
    pub target: InteractionTarget,
    pub effects: Vec<EvidenceEffect>,
    pub pages: i64,
    pub attempts: i64,
    pub detail: String,
}

/// Why an interaction was handed off to the runner.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum InteractHandoffReason {
    Choice,
    Shop,
    Battle,
    Menu,
    Naming,
    Gameover,
    Title,
}

/// A scene that only the runner may handle; no answer, purchase or fight is chosen here
/// (`kind: "handoff"`).
///
/// Field order matches the object literal in `src/skills/interact/interact.ts` (`handoffResult`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InteractHandoff {
    pub reason: InteractHandoffReason,
    pub scene: StoryScene,
    pub target: InteractionTarget,
    pub effects: Vec<EvidenceEffect>,
    pub pages: i64,
    pub attempts: i64,
    pub detail: String,
}

/// Why an interaction ended with uncertain evidence.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum InteractUncertainReason {
    NoEffect,
    StoryStuck,
    StoryTimeout,
    UnexpectedScene,
}

/// Interaction whose snapshots did not prove a meaningful change (`kind: "uncertain"`).
///
/// Field order matches the object literal in `src/skills/interact/interact.ts` (`uncertain`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InteractUncertain {
    pub target: InteractionTarget,
    pub effects: Vec<EvidenceEffect>,
    pub pages: i64,
    pub attempts: i64,
    pub nearby: Vec<NearbyInteractive>,
    pub reason: InteractUncertainReason,
    pub detail: String,
}

/// Why an interaction failed before or during execution.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum InteractFailedReason {
    WrongMap,
    Unreachable,
    TargetMissing,
    KeysFailed,
    FacingFailed,
    StoryFailed,
    StoryStuck,
    StoryTimeout,
    FieldHelp,
    UnexpectedScene,
    ReadFailed,
}

/// Failed interaction result (`kind: "failed"`).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InteractFailed {
    pub target: InteractionTarget,
    pub reason: InteractFailedReason,
    pub detail: String,
    /// Structured walk failure diagnostics collected from failed stand approaches, if any.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub walk_failures: Vec<WalkFailedEvent>,
}

/// Outcome of `interact_at`.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum InteractResult {
    Done(InteractDone),
    AlreadyDone(InteractAlreadyDone),
    Handoff(InteractHandoff),
    Uncertain(InteractUncertain),
    Failed(InteractFailed),
}

impl InteractResult {
    /// Discriminant name matching TypeScript `result.kind`.
    pub const fn kind(&self) -> &'static str {
        match self {
            Self::Done(_) => "done",
            Self::AlreadyDone(_) => "already-done",
            Self::Handoff(_) => "handoff",
            Self::Uncertain(_) => "uncertain",
            Self::Failed(_) => "failed",
        }
    }

    /// Chinese detail text carried by this result.
    pub fn detail(&self) -> &str {
        match self {
            Self::Done(value) => &value.detail,
            Self::AlreadyDone(value) => &value.detail,
            Self::Handoff(value) => &value.detail,
            Self::Uncertain(value) => &value.detail,
            Self::Failed(value) => &value.detail,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        ChestState, ChestStateKind, ChestStateSource, ConfirmAgainKind, ConfirmAgainResult,
        EntityChangeKind, EvidenceEffect, FaceAndConfirmFailureReason, FaceAndConfirmResult,
        Facing, InteractAlreadyDone, InteractDone, InteractFailed, InteractFailedReason,
        InteractHandoff, InteractHandoffReason, InteractResult, InteractUncertain,
        InteractUncertainReason, InteractionKind, InteractionTarget, NearbyInteractive,
    };
    use crate::story::{ChoiceKind, ShopScene, StoryScene};

    #[test]
    fn interaction_target_preserves_omitted_vs_null_optional_fields() {
        let minimal = InteractionTarget::new(InteractionKind::Chest, 100, [2, 2]);
        assert_eq!(
            serde_json::to_string(&minimal).expect("serialize minimal target"),
            r#"{"kind":"chest","mapId":100,"cell":[2,2]}"#
        );

        let with_null_dir = InteractionTarget {
            accept_action_direction: Some(None),
            entity_id: Some(Some(11)),
            ..minimal.clone()
        };
        let encoded = serde_json::to_string(&with_null_dir).expect("serialize nullable target");
        assert_eq!(
            encoded,
            r#"{"kind":"chest","mapId":100,"cell":[2,2],"entityId":11,"acceptActionDirection":null}"#
        );
        let decoded: InteractionTarget =
            serde_json::from_str(&encoded).expect("deserialize target");
        assert_eq!(decoded, with_null_dir);
        assert_eq!(decoded.flag_id, None);
        assert_eq!(decoded.accept_action_direction, Some(None));
    }

    #[test]
    fn interact_results_and_effects_match_ts_json_key_order() {
        let target = InteractionTarget::new(InteractionKind::Npc, 100, [2, 2]);

        let handoff = InteractResult::Handoff(InteractHandoff {
            reason: InteractHandoffReason::Shop,
            scene: StoryScene::Shop(ShopScene {
                state: Some("Shop".to_owned()),
                map: Some(100),
            }),
            target: target.clone(),
            effects: vec![EvidenceEffect::Shop {
                detail: "打开了商店".to_owned(),
            }],
            pages: 0,
            attempts: 1,
            detail: "打开商店,交给上层处理".to_owned(),
        });
        assert_eq!(
            serde_json::to_string(&handoff).expect("serialize handoff"),
            r#"{"kind":"handoff","reason":"shop","scene":{"state":"Shop","map":100,"kind":"shop"},"target":{"kind":"npc","mapId":100,"cell":[2,2]},"effects":[{"kind":"shop","detail":"打开了商店"}],"pages":0,"attempts":1,"detail":"打开商店,交给上层处理"}"#
        );

        let uncertain = InteractResult::Uncertain(InteractUncertain {
            target: target.clone(),
            effects: Vec::new(),
            pages: 0,
            attempts: 2,
            nearby: vec![NearbyInteractive {
                cell: [2, 3],
                entity_id: Some(2),
                entity_kind: Some("Npc".to_owned()),
                name: Some("旁边的人".to_owned()),
                detail: "(2, 3) 旁边的人".to_owned(),
            }],
            reason: InteractUncertainReason::NoEffect,
            detail: "无效果".to_owned(),
        });
        assert_eq!(
            serde_json::to_string(&uncertain).expect("serialize uncertain"),
            r#"{"kind":"uncertain","target":{"kind":"npc","mapId":100,"cell":[2,2]},"effects":[],"pages":0,"attempts":2,"nearby":[{"cell":[2,3],"entityId":2,"entityKind":"Npc","name":"旁边的人","detail":"(2, 3) 旁边的人"}],"reason":"no-effect","detail":"无效果"}"#
        );

        let done = InteractResult::Done(InteractDone {
            target: target.clone(),
            effects: vec![
                EvidenceEffect::Choice {
                    choice_kind: ChoiceKind::Multiple,
                    options: vec!["甲".to_owned()],
                    default_index: Some(0),
                    detail: "出现选项:甲".to_owned(),
                },
                EvidenceEffect::EntityChanged {
                    change: EntityChangeKind::Changed,
                    entity_id: Some(1),
                    entity_kind: Some("TresureBox".to_owned()),
                    name: Some("测试宝箱".to_owned()),
                    cell: Some([2, 2]),
                    detail: "测试宝箱 状态变化".to_owned(),
                },
            ],
            pages: 1,
            attempts: 1,
            detail: "完成".to_owned(),
        });
        assert_eq!(
            serde_json::to_string(&done).expect("serialize done"),
            r#"{"kind":"done","target":{"kind":"npc","mapId":100,"cell":[2,2]},"effects":[{"kind":"choice","choiceKind":"multiple","options":["甲"],"defaultIndex":0,"detail":"出现选项:甲"},{"kind":"entity-changed","change":"changed","entityId":1,"entityKind":"TresureBox","name":"测试宝箱","cell":[2,2],"detail":"测试宝箱 状态变化"}],"pages":1,"attempts":1,"detail":"完成"}"#
        );

        let already = InteractResult::AlreadyDone(InteractAlreadyDone {
            target: target.clone(),
            effects: Vec::new(),
            pages: 0,
            attempts: 0,
            detail: "已开".to_owned(),
        });
        assert_eq!(
            serde_json::to_string(&already).expect("serialize already-done"),
            r#"{"kind":"already-done","target":{"kind":"npc","mapId":100,"cell":[2,2]},"effects":[],"pages":0,"attempts":0,"detail":"已开"}"#
        );

        let failed = InteractResult::Failed(InteractFailed {
            target,
            reason: InteractFailedReason::TargetMissing,
            detail: "找不到".to_owned(),
            walk_failures: Vec::new(),
        });
        assert_eq!(
            serde_json::to_string(&failed).expect("serialize failed"),
            r#"{"kind":"failed","target":{"kind":"npc","mapId":100,"cell":[2,2]},"reason":"target-missing","detail":"找不到"}"#
        );

        let confirmed = FaceAndConfirmResult::Confirmed {
            facing: Facing::Up,
            waited_ms: 450.0,
            detail: "朝Up等了 450 毫秒才按确认".to_owned(),
        };
        assert_eq!(
            serde_json::to_string(&confirmed).expect("serialize confirmed"),
            r#"{"kind":"confirmed","facing":"Up","waitedMs":450,"detail":"朝Up等了 450 毫秒才按确认"}"#
        );

        let face_failed = FaceAndConfirmResult::Failed {
            facing: Facing::Down,
            reason: FaceAndConfirmFailureReason::FacingTimeout,
            detail: "超时".to_owned(),
        };
        assert_eq!(
            serde_json::to_string(&face_failed).expect("serialize face failed"),
            r#"{"kind":"failed","facing":"Down","reason":"facing-timeout","detail":"超时"}"#
        );

        let again = ConfirmAgainResult {
            kind: ConfirmAgainKind::Pressed,
            detail: "第 2 次按了确认".to_owned(),
        };
        assert_eq!(
            serde_json::to_string(&again).expect("serialize confirm again"),
            r#"{"kind":"pressed","detail":"第 2 次按了确认"}"#
        );

        let chest = ChestState {
            kind: ChestStateKind::Open,
            source: ChestStateSource::Entity,
            detail: "实体标记为已开".to_owned(),
        };
        assert_eq!(
            serde_json::to_string(&chest).expect("serialize chest state"),
            r#"{"kind":"open","source":"entity","detail":"实体标记为已开"}"#
        );
    }
}
