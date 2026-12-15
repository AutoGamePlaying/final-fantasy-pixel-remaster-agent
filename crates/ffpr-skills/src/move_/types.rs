//! Walking model shared by the reader, session and planner (`docs/game-split.md` §1, §3.1 and §5
//! task B). Static geometry comes from `ffpr-data`; every mutable value here belongs to one move.
//! Execution budgets, battle/story hooks and vehicle state belong to later modules (`gimmicks`,
//! `navigate`).
//!
//! Corresponds to TypeScript `src/skills/move/types.ts`.

use std::collections::{HashMap, HashSet};
use std::fmt;

use ffpr_data::{
    Cell, CellGrid, CellValue, GameData, LayeredGrid, MapJump, NavError, ObservedMove,
};
use ffpr_io::{Collision, GameClientError, GameEntity, GameIoError, Position, ReplyError};
use serde::ser::SerializeMap;
use serde::{Deserialize, Serialize, Serializer};
use thiserror::Error;

/// Transport / parsing / navigation error propagated by walking primitives.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum MoveError {
    #[error(transparent)]
    Io(#[from] GameIoError),
    #[error(transparent)]
    Reply(#[from] ReplyError),
    #[error(transparent)]
    Nav(#[from] NavError),
}

impl From<GameClientError> for MoveError {
    fn from(error: GameClientError) -> Self {
        match error {
            GameClientError::Io(err) => Self::Io(err),
            GameClientError::Reply(err) => Self::Reply(err),
        }
    }
}

/// Travel mode for world-map terrain rules.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum MoveMode {
    Walk,
    Ship,
    Flying,
}

/// Starting cell and optional collision height for planning.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanStart {
    pub cell: Cell,
    /// `None` asks the planner to use the collision reply's current layer.
    #[serde(default)]
    pub layer: Option<i32>,
}

/// Common options for cell planning and reachability checks.
pub struct MoveOptions<'a> {
    /// Static game data the host loaded; the current map is looked up in it by id.
    pub data: &'a GameData,
    pub mode: Option<MoveMode>,
    /// A hypothetical landing, used by reachability checks; defaults to the live position.
    pub start: Option<PlanStart>,
    /// Bridge cells radius, at most 24 (default 24).
    pub world_radius: Option<i64>,
    /// Total world windows read by one plan, including the player's (default 40).
    pub max_world_windows: Option<i64>,
    /// Live deviations and cuts for this move; omitted means a throwaway session.
    pub session: Option<&'a mut MoveSession>,
    /// Expected map id; a position elsewhere becomes `map-mismatch` instead of a route.
    pub expected_map_id: Option<i64>,
}

impl<'a> MoveOptions<'a> {
    /// Creates default planning options for the given static game data.
    pub fn new(data: &'a GameData) -> Self {
        Self {
            data,
            mode: None,
            start: None,
            world_radius: None,
            max_world_windows: None,
            session: None,
            expected_map_id: None,
        }
    }
}

impl fmt::Debug for MoveOptions<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MoveOptions")
            .field("game", &self.data.game)
            .field("mode", &self.mode)
            .field("start", &self.start)
            .field("world_radius", &self.world_radius)
            .field("max_world_windows", &self.max_world_windows)
            .field("has_session", &self.session.is_some())
            .field("expected_map_id", &self.expected_map_id)
            .finish()
    }
}

/// Options for reading the current map's live features.
pub struct ReadFeaturesOptions<'a> {
    /// Static game data the host loaded; the current map is looked up in it by id.
    pub data: &'a GameData,
    pub mode: Option<MoveMode>,
    /// A hypothetical landing, used by reachability checks; defaults to the live position.
    pub start: Option<PlanStart>,
    /// Bridge cells radius, at most 24 (default 24).
    pub world_radius: Option<i64>,
    /// Total world windows read by one plan, including the player's (default 40).
    pub max_world_windows: Option<i64>,
    /// Live deviations and cuts for this move; omitted means a throwaway session.
    pub session: Option<&'a mut MoveSession>,
    /// Expected map id; a position elsewhere becomes `map-mismatch` instead of a route.
    pub expected_map_id: Option<i64>,
    /// World terrain is read toward this goal; omitted reads only the player's window.
    pub goal: Option<Cell>,
}

impl<'a> ReadFeaturesOptions<'a> {
    /// Creates default map-feature read options for the given static game data.
    pub fn new(data: &'a GameData) -> Self {
        Self {
            data,
            mode: None,
            start: None,
            world_radius: None,
            max_world_windows: None,
            session: None,
            expected_map_id: None,
            goal: None,
        }
    }
}

impl fmt::Debug for ReadFeaturesOptions<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ReadFeaturesOptions")
            .field("game", &self.data.game)
            .field("mode", &self.mode)
            .field("start", &self.start)
            .field("world_radius", &self.world_radius)
            .field("max_world_windows", &self.max_world_windows)
            .field("has_session", &self.session.is_some())
            .field("expected_map_id", &self.expected_map_id)
            .field("goal", &self.goal)
            .finish()
    }
}

/// Options for polling a stable live player position.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ReadPositionOptions {
    pub timeout_ms: Option<u64>,
    pub poll_ms: Option<u64>,
    /// Identical, stationary reads required before a position is stable (default 2).
    pub stable_reads: Option<usize>,
}

/// Narrowed `position-unreadable` reason carried by [`ReadPositionResult::Unknown`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PositionUnreadableReason {
    pub detail: String,
}

impl PositionUnreadableReason {
    pub const KIND: &'static str = "position-unreadable";

    pub fn new(detail: impl Into<String>) -> Self {
        Self {
            detail: detail.into(),
        }
    }

    pub const fn kind(&self) -> &'static str {
        Self::KIND
    }
}

impl Serialize for PositionUnreadableReason {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(2))?;
        map.serialize_entry("kind", Self::KIND)?;
        map.serialize_entry("detail", &self.detail)?;
        map.end()
    }
}

impl From<PositionUnreadableReason> for MoveUnknownReason {
    fn from(reason: PositionUnreadableReason) -> Self {
        Self::PositionUnreadable {
            detail: reason.detail,
        }
    }
}

/// Result of [`crate::move_::read_position`].
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum ReadPositionResult {
    #[serde(rename_all = "camelCase")]
    Ready { position: Position },
    #[serde(rename_all = "camelCase")]
    Unknown {
        reason: PositionUnreadableReason,
        position: Option<Position>,
    },
}

/// Confidence level of one directed cut recorded in a [`MoveSession`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CutConfidence {
    Confirmed,
    Unverified,
}

/// One directed step blocked during this move.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SessionCut {
    pub map_id: i64,
    pub from: Cell,
    pub to: Cell,
    /// `None` is used only by unlayered world search; an unknown indoor layer never cuts every floor.
    pub layer: Option<i32>,
    /// Confirmed cuts survive replans; unverified ones may be checked against a fresh live grid.
    pub confidence: CutConfidence,
}

/// Bounds of one actually-read world terrain window.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorldWindowBounds {
    pub min_x: i64,
    pub max_x: i64,
    pub min_y: i64,
    pub max_y: i64,
}

/// Merged live world-map terrain windows read during this move.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveWorldGrid {
    pub cells: HashMap<String, CellValue>,
    pub min_x: i64,
    pub max_x: i64,
    pub min_y: i64,
    pub max_y: i64,
    /// The windows actually read. Bounds alone are not proof of coverage: after a far window the
    /// rectangle between it and the first one is still unread (11-23: the drake plan stopped at
    /// the south edge of the start window and a later window expanded the bounds over the gap).
    pub known: Vec<WorldWindowBounds>,
}

/// The latest live observations, never an atlas or a second persistent world model.
#[derive(Debug, Clone, PartialEq)]
pub struct LiveMapGrid {
    pub map_id: i64,
    pub world: Option<LiveWorldGrid>,
    pub collision: Option<Collision>,
    pub entities: Vec<GameEntity>,
    /// Latest indoor layered grid built from `collision` and `entities` for door-block checks.
    pub grid: Option<LayeredGrid>,
}

/// Mutable state scoped to a single move.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct MoveSession {
    pub live_grids: HashMap<i64, LiveMapGrid>,
    pub cuts: Vec<SessionCut>,
    pub observations: HashMap<i64, Vec<ObservedMove>>,
    pub moving_gimmicks: HashSet<i64>,
}

/// Target category for [`BlockedStep`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum BlockedTarget {
    Floor,
    Event,
    Entrance,
}

/// Input to [`crate::move_::record_blocked_step`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlockedStep {
    pub map_id: i64,
    pub from: Cell,
    pub to: Cell,
    pub layer: Option<i32>,
    pub confidence: Option<CutConfidence>,
    /// Event/entrance refusals are timing information and are never converted into walls.
    pub target: Option<BlockedTarget>,
}

/// One live `PointIn` landing cell and its height.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MapLanding {
    pub cell: Cell,
    pub layer: Option<i32>,
}

/// World-map features read for one planning step.
#[derive(Debug, Clone, PartialEq)]
pub struct WorldMapFeatures {
    pub map_id: i64,
    pub position: Position,
    pub start: PlanStart,
    pub grid: CellGrid,
    pub blocked: Vec<Cell>,
    pub entrances: Vec<Cell>,
    pub events: HashSet<String>,
    pub landings: Vec<MapLanding>,
    pub moving_gimmick: bool,
    pub windows_read: usize,
}

/// Indoor-map features read for one planning step.
#[derive(Debug, Clone, PartialEq)]
pub struct IndoorMapFeatures {
    pub map_id: i64,
    pub position: Position,
    pub start: PlanStart,
    pub grid: LayeredGrid,
    pub jumps: Vec<MapJump>,
    pub blocked: Vec<Cell>,
    pub entrances: Vec<Cell>,
    pub events: HashSet<String>,
    pub landings: Vec<MapLanding>,
    pub moving_gimmick: bool,
    pub windows_read: usize,
}

/// Live map features read by [`crate::move_::read_map_features`].
#[derive(Debug, Clone, PartialEq)]
pub enum MoveMapFeatures {
    World(Box<WorldMapFeatures>),
    Indoor(Box<IndoorMapFeatures>),
}

/// Result of [`crate::move_::read_map_features`].
#[derive(Debug, Clone, PartialEq)]
pub enum ReadMapFeaturesResult {
    Features(MoveMapFeatures),
    Unknown {
        map_id: Option<i64>,
        reason: MoveUnknownReason,
    },
}

/// Why reading or planning could not decide reachability.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum MoveUnknownReason {
    #[serde(rename_all = "camelCase")]
    PositionUnreadable { detail: String },
    #[serde(rename_all = "camelCase")]
    MapMismatch { expected: i64, actual: Option<i64> },
    #[serde(rename_all = "camelCase")]
    CellsUnreadable { detail: String },
    #[serde(rename_all = "camelCase")]
    CollisionUnreadable { detail: String },
    #[serde(rename_all = "camelCase")]
    EntitiesUnreadable { detail: String },
    #[serde(rename_all = "camelCase")]
    StaticMapMissing { map_id: i64, detail: String },
    #[serde(rename_all = "camelCase")]
    StartOutsideGrid { start: Cell, layer: Option<i32> },
    #[serde(rename_all = "camelCase")]
    WorldWindowLimit { windows: usize },
    #[serde(rename_all = "camelCase")]
    IncompleteTerrain {
        goal: Cell,
        #[serde(skip_serializing_if = "Option::is_none")]
        detail: Option<String>,
    },
}

/// Reason attached to [`UnreachableMove`]: the search ran and could not reach `goal`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NoPathReason {
    pub goal: Cell,
    pub closest: Cell,
}

impl NoPathReason {
    pub const KIND: &'static str = "no-path";

    pub const fn kind(&self) -> &'static str {
        Self::KIND
    }
}

impl Serialize for NoPathReason {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(3))?;
        map.serialize_entry("kind", Self::KIND)?;
        map.serialize_entry("goal", &self.goal)?;
        map.serialize_entry("closest", &self.closest)?;
        map.end()
    }
}

/// Union of planning failure reasons.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum MoveFailure {
    Unknown(MoveUnknownReason),
    NoPath(NoPathReason),
}

impl From<MoveUnknownReason> for MoveFailure {
    fn from(reason: MoveUnknownReason) -> Self {
        Self::Unknown(reason)
    }
}

impl From<NoPathReason> for MoveFailure {
    fn from(reason: NoPathReason) -> Self {
        Self::NoPath(reason)
    }
}

/// Classification of one step along a planned route.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum MoveStepKind {
    Walk,
    Jump,
    Conveyor,
    Fall,
    Layer,
}

/// One step along a planned route.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MoveStep {
    pub cell: Cell,
    pub layer: Option<i32>,
    pub kind: MoveStepKind,
}

/// A planned route toward `goal` (complete, or partial when world terrain has not reached `goal`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedMove {
    pub map_id: Option<i64>,
    pub goal: Cell,
    pub windows_read: usize,
    /// Whether this map uses world terrain; walk execution uses the larger world time budget.
    pub world: bool,
    /// Live event cells, so a refused step onto one stays timing evidence, not a wall.
    pub events: HashSet<String>,
    /// Live `GotoMap` cells, for the same reason as `events`.
    pub entrances: HashSet<String>,
    /// False for a partial world route toward a goal outside the terrain read so far.
    pub complete: bool,
    pub path: Vec<MoveStep>,
    pub cells: Vec<Cell>,
    pub dangers: Vec<Cell>,
    pub passages: Vec<Cell>,
    pub jumps: Vec<MapJump>,
}

/// A searched map where `goal` is provably disconnected from the start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnreachableMove {
    pub map_id: Option<i64>,
    pub goal: Cell,
    pub windows_read: usize,
    pub world: bool,
    pub events: HashSet<String>,
    pub entrances: HashSet<String>,
    pub reason: NoPathReason,
}

/// A map whose live or static data could not decide reachability.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnknownMove {
    pub map_id: Option<i64>,
    pub goal: Cell,
    pub windows_read: usize,
    pub reason: MoveUnknownReason,
}

/// Result of [`crate::move_::plan_cell`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MoveResult {
    Planned(PlannedMove),
    Unreachable(UnreachableMove),
    Unknown(UnknownMove),
}

/// Three-valued reachability result of [`crate::move_::can_reach`], matching TS `boolean | "unknown"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Reachability {
    Reachable,
    Unreachable,
    Unknown,
}

impl Serialize for Reachability {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Reachable => serializer.serialize_bool(true),
            Self::Unreachable => serializer.serialize_bool(false),
            Self::Unknown => serializer.serialize_str("unknown"),
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{
        MoveFailure, MoveUnknownReason, NoPathReason, PositionUnreadableReason, Reachability,
    };

    #[test]
    fn move_types_serialize_with_ts_json_shapes_and_key_order() {
        assert_eq!(
            serde_json::to_string(&Reachability::Reachable).ok(),
            Some("true".to_owned())
        );
        assert_eq!(
            serde_json::to_string(&Reachability::Unreachable).ok(),
            Some("false".to_owned())
        );
        assert_eq!(
            serde_json::to_string(&Reachability::Unknown).ok(),
            Some("\"unknown\"".to_owned()),
        );
        assert_eq!(
            serde_json::to_string(&PositionUnreadableReason::new("没位置")).ok(),
            Some(r#"{"kind":"position-unreadable","detail":"没位置"}"#.to_owned()),
        );
        assert_eq!(
            serde_json::to_string(&NoPathReason {
                goal: [2, 3],
                closest: [1, 3],
            })
            .ok(),
            Some(r#"{"kind":"no-path","goal":[2,3],"closest":[1,3]}"#.to_owned()),
        );
        assert_eq!(
            serde_json::to_value(MoveFailure::Unknown(MoveUnknownReason::IncompleteTerrain {
                goal: [4, 5],
                detail: None,
            }))
            .ok(),
            Some(json!({ "kind": "incomplete-terrain", "goal": [4, 5] })),
        );
        assert_eq!(
            serde_json::to_value(MoveFailure::Unknown(MoveUnknownReason::MapMismatch {
                expected: 101,
                actual: Some(100),
            }))
            .ok(),
            Some(json!({ "kind": "map-mismatch", "expected": 101, "actual": 100 })),
        );
    }
}
