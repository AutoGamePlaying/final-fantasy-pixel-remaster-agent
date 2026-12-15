//! Executing one planned walking segment through the bridge's `walkpath` (`docs/game-split.md`
//! §3.1 `walkLeg`, `settleWalkEvent` and `afterWalk`, §5 task E). The bridge walks a whole cell
//! route per command; this module turns its stop reason into a structured outcome and keeps
//! only live observations in the caller's [`MoveSession`]. Battles and story are handed back to
//! the caller as outcomes; choosing rules or answers lives above this layer.
//!
//! Corresponds to TypeScript `src/skills/move/walk.ts`.

use std::collections::HashSet;
use std::fmt;

use ffpr_data::{Cell, ObservedMove, cell_key};
use ffpr_io::{GameIO, Position, WalkpathOptions, create_game_client};
use serde::ser::SerializeMap;
use serde::{Deserialize, Serialize, Serializer};
use tokio_util::sync::CancellationToken;

use super::path::walk_path_cells;
use super::read::read_position;
use super::session::record_observed_move;
use super::types::{
    MoveError, MoveSession, MoveStep, MoveStepKind, MoveUnknownReason, PositionUnreadableReason,
    ReadPositionOptions, ReadPositionResult,
};

/// Task 58's defaults; a caller may override each one explicitly.
pub const WALKPATH_TIMEOUT_MS: u64 = 60_000;
pub const WALKPATH_BLOCKED_MS: u64 = 800;
pub const WALKPATH_TURN_LEAD: f64 = 0.6;
pub const WALKPATH_EVENT_POLL_MS: u64 = 200;
pub const WALKPATH_EVENT_WAIT_MS: u64 = 2_500;
/// 11-05: a whole-map route can pass 100 cells; one second a cell, up to the bridge's cap.
pub const WALKPATH_MAX_TIMEOUT_MS: u64 = 300_000;
/// The transport may take five seconds longer than the bridge's own deadline.
pub const WALKPATH_WAIT_MARGIN_MS: u64 = 5_000;

/// A conveyor ride or a fall can move the party for a few seconds; watch until it stops.
pub const RIDE_MS: u64 = 8_000;
pub const RIDE_POLL_MS: u64 = 300;

/// How long an arrival is watched for the map change an entrance makes (10-27).
pub const ARRIVAL_SETTLE_MS: u64 = 1_500;
pub const ARRIVAL_POLL_MS: u64 = 250;

/// Known starting map and cell supplied by a caller that already read the position.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WalkStart {
    pub map_id: i64,
    pub cell: Cell,
}

/// Options controlling [`walk_path`].
#[derive(Default)]
pub struct WalkPathOptions<'a> {
    /// Live cuts and observed moves; omitted means a throwaway session.
    pub session: Option<&'a mut MoveSession>,
    /// Start read by the caller; omitted reads a stable position through the bridge.
    pub from: Option<WalkStart>,
    /// Display-only target and label; they do not change the walked cells.
    pub goal: Option<Cell>,
    pub label: Option<String>,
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

impl fmt::Debug for WalkPathOptions<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WalkPathOptions")
            .field("has_session", &self.session.is_some())
            .field("from", &self.from)
            .field("goal", &self.goal)
            .field("label", &self.label)
            .field("timeout_ms", &self.timeout_ms)
            .field("blocked_ms", &self.blocked_ms)
            .field("turn_lead", &self.turn_lead)
            .field("event_poll_ms", &self.event_poll_ms)
            .field("event_wait_ms", &self.event_wait_ms)
            .field("ride_ms", &self.ride_ms)
            .field("ride_poll_ms", &self.ride_poll_ms)
            .field("dangers", &self.dangers)
            .finish()
    }
}

/// Arrival outcome of [`walk_path`].
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WalkArrived {
    pub map_id: i64,
    pub cell: Cell,
    pub position: Option<Position>,
    /// The requested goal itself was a hazard cell; the carry away is still the arrival.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub goal_reached: Option<bool>,
    /// Chinese display text; control flow never parses it.
    pub detail: String,
}

/// The command stopped short (a partial world window, a short event, a gimmick wait).
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WalkStopped {
    pub map_id: Option<i64>,
    pub cell: Option<Cell>,
    pub position: Option<Position>,
    pub reason: String,
    pub detail: String,
}

/// The walk was refused on one edge.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WalkBlocked {
    pub map_id: Option<i64>,
    pub cell: Option<Cell>,
    pub position: Option<Position>,
    pub next: Option<Cell>,
    pub layer: Option<i32>,
    pub index: Option<usize>,
    pub detail: String,
}

/// A battle began during the walk.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WalkBattle {
    pub map_id: Option<i64>,
    pub cell: Option<Cell>,
    pub position: Option<Position>,
    /// The planned cell whose step started the battle, when the reply names it.
    pub trigger_cell: Option<Cell>,
    pub detail: String,
}

/// Reason a walk was interrupted by a story/dialog/state transition.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum WalkInterruptReason {
    Event,
    Dialog,
    State,
}

/// A story, dialog, or other non-walking main state interrupted the walk.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WalkInterrupted {
    pub map_id: Option<i64>,
    pub cell: Option<Cell>,
    pub position: Option<Position>,
    pub reason: WalkInterruptReason,
    pub state: Option<String>,
    pub dialog: bool,
    /// The planned cell the story started on. A step trigger can change the map before the reply
    /// reports the party position, so `cell` alone no longer proves the goal was reached.
    pub trigger_cell: Option<Cell>,
    pub detail: String,
}

/// How a hazard carried the party away.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum CarryKind {
    Conveyor,
    Fall,
}

impl CarryKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Conveyor => "conveyor",
            Self::Fall => "fall",
        }
    }
}

/// A conveyor belt or fall carried the party off the planned path.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WalkCarried {
    pub map_id: i64,
    pub cell: Cell,
    pub position: Option<Position>,
    pub from: Cell,
    pub to: Cell,
    pub how: CarryKind,
    pub layer: Option<i32>,
    pub detail: String,
}

/// Stepping onto an entrance or hazard moved the party onto another map.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WalkMapChanged {
    pub map_id: Option<i64>,
    pub cell: Option<Cell>,
    pub position: Option<Position>,
    /// The planned cell the party stood on before the map changed, when it can be told.
    pub from: Option<Cell>,
    pub detail: String,
}

/// Narrowed `walkpath-unreadable` reason carried by [`WalkUnknownReason`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WalkpathUnreadableReason {
    pub detail: String,
}

impl WalkpathUnreadableReason {
    pub const KIND: &'static str = "walkpath-unreadable";

    pub fn new(detail: impl Into<String>) -> Self {
        Self {
            detail: detail.into(),
        }
    }

    pub const fn kind(&self) -> &'static str {
        Self::KIND
    }
}

impl Serialize for WalkpathUnreadableReason {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(2))?;
        map.serialize_entry("kind", Self::KIND)?;
        map.serialize_entry("detail", &self.detail)?;
        map.end()
    }
}

/// Why [`walk_path`] could not determine a concrete walking outcome.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum WalkUnknownReason {
    Move(MoveUnknownReason),
    WalkpathUnreadable(WalkpathUnreadableReason),
}

impl From<MoveUnknownReason> for WalkUnknownReason {
    fn from(reason: MoveUnknownReason) -> Self {
        Self::Move(reason)
    }
}

impl From<PositionUnreadableReason> for WalkUnknownReason {
    fn from(reason: PositionUnreadableReason) -> Self {
        Self::Move(reason.into())
    }
}

impl From<WalkpathUnreadableReason> for WalkUnknownReason {
    fn from(reason: WalkpathUnreadableReason) -> Self {
        Self::WalkpathUnreadable(reason)
    }
}

/// Unreadable or invalid walk outcome.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WalkUnknown {
    pub map_id: Option<i64>,
    pub cell: Option<Cell>,
    pub position: Option<Position>,
    pub reason: WalkUnknownReason,
    pub detail: String,
}

/// Structured outcome of executing one walking segment via [`walk_path`].
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum WalkOutcome {
    Arrived(WalkArrived),
    Stopped(WalkStopped),
    Blocked(WalkBlocked),
    Battle(WalkBattle),
    Interrupted(WalkInterrupted),
    Carried(WalkCarried),
    MapChanged(WalkMapChanged),
    Unknown(WalkUnknown),
}

impl WalkOutcome {
    pub const fn kind(&self) -> &'static str {
        match self {
            Self::Arrived(_) => "arrived",
            Self::Stopped(_) => "stopped",
            Self::Blocked(_) => "blocked",
            Self::Battle(_) => "battle",
            Self::Interrupted(_) => "interrupted",
            Self::Carried(_) => "carried",
            Self::MapChanged(_) => "map-changed",
            Self::Unknown(_) => "unknown",
        }
    }

    pub fn map_id(&self) -> Option<i64> {
        match self {
            Self::Arrived(v) => Some(v.map_id),
            Self::Stopped(v) => v.map_id,
            Self::Blocked(v) => v.map_id,
            Self::Battle(v) => v.map_id,
            Self::Interrupted(v) => v.map_id,
            Self::Carried(v) => Some(v.map_id),
            Self::MapChanged(v) => v.map_id,
            Self::Unknown(v) => v.map_id,
        }
    }

    pub fn cell(&self) -> Option<Cell> {
        match self {
            Self::Arrived(v) => Some(v.cell),
            Self::Stopped(v) => v.cell,
            Self::Blocked(v) => v.cell,
            Self::Battle(v) => v.cell,
            Self::Interrupted(v) => v.cell,
            Self::Carried(v) => Some(v.cell),
            Self::MapChanged(v) => v.cell,
            Self::Unknown(v) => v.cell,
        }
    }

    pub fn position(&self) -> Option<&Position> {
        match self {
            Self::Arrived(v) => v.position.as_ref(),
            Self::Stopped(v) => v.position.as_ref(),
            Self::Blocked(v) => v.position.as_ref(),
            Self::Battle(v) => v.position.as_ref(),
            Self::Interrupted(v) => v.position.as_ref(),
            Self::Carried(v) => v.position.as_ref(),
            Self::MapChanged(v) => v.position.as_ref(),
            Self::Unknown(v) => v.position.as_ref(),
        }
    }

    pub fn detail(&self) -> &str {
        match self {
            Self::Arrived(v) => &v.detail,
            Self::Stopped(v) => &v.detail,
            Self::Blocked(v) => &v.detail,
            Self::Battle(v) => &v.detail,
            Self::Interrupted(v) => &v.detail,
            Self::Carried(v) => &v.detail,
            Self::MapChanged(v) => &v.detail,
            Self::Unknown(v) => &v.detail,
        }
    }
}

/// Options controlling [`settle_walk_event`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SettleEventOptions {
    pub poll_ms: Option<u64>,
    pub wait_ms: Option<u64>,
}

/// Classification of a mid-walk `Event` or `dialog` frame after polling `pos`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum EventSettleOutcome {
    Battle,
    Clear,
    Event,
}

/// Result of [`settle_walk_event`].
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EventSettle {
    pub outcome: EventSettleOutcome,
    pub position: Option<Position>,
}

fn cell_of(position: Option<&Position>) -> Option<Cell> {
    position.and_then(|pos| pos.cell)
}

fn map_of(position: Option<&Position>) -> Option<i64> {
    position.and_then(|pos| pos.map)
}

/// Computes the `walkpath` timeout for `cells` steps.
///
/// A whole-map route can run past 100 cells; a fixed 60 s would cut it off (11-05).
pub fn walkpath_timeout(cells: usize, base: Option<u64>) -> u64 {
    let base = base.unwrap_or(WALKPATH_TIMEOUT_MS);
    WALKPATH_MAX_TIMEOUT_MS.min(base.max((cells as u64).saturating_mul(1_000)))
}

/// Watches `pos` after a `state:Event` or `dialog` walk stop to tell battles, short cutscenes,
/// and real story interruptions apart.
///
/// 11-08: an encounter starts on a `MainState=Event` frame before the battle is up. Watch `pos`
/// rather than trust that first frame: a fight takes over, a short cutscene leaves the party in
/// `Player`/`Transport`, and anything still in `Event` or dialog is a real story stop.
pub async fn settle_walk_event(
    io: &dyn GameIO,
    cancel: &CancellationToken,
    options: SettleEventOptions,
) -> Result<EventSettle, MoveError> {
    let client = create_game_client(io, cancel);
    let poll_ms = options.poll_ms.unwrap_or(WALKPATH_EVENT_POLL_MS).max(1);
    let wait_ms = options.wait_ms.unwrap_or(WALKPATH_EVENT_WAIT_MS);
    let deadline = io.now() + wait_ms as f64;
    let mut position: Option<Position> = None;
    loop {
        let left = deadline - io.now();
        if left <= 0.0 {
            return Ok(EventSettle {
                outcome: EventSettleOutcome::Event,
                position,
            });
        }
        let sleep_ms = (poll_ms as f64).min(left).ceil() as u64;
        io.sleep(sleep_ms, cancel).await?;
        let pos = client.pos().await?;
        if pos.battle || pos.state.as_deref() == Some("Battle") {
            return Ok(EventSettle {
                outcome: EventSettleOutcome::Battle,
                position: Some(pos),
            });
        }
        if !pos.dialog && matches!(pos.state.as_deref(), Some("Player" | "Transport")) {
            return Ok(EventSettle {
                outcome: EventSettleOutcome::Clear,
                position: Some(pos),
            });
        }
        position = Some(pos);
    }
}

/// Waits for a belt ride or fall to end at a still position off the hazard cells (10-27: the
/// walk reply can be read while the party still stands on the belt).
async fn ride_end(
    io: &dyn GameIO,
    cancel: &CancellationToken,
    hazard_keys: &HashSet<String>,
    poll_ms: u64,
    wait_ms: u64,
) -> Result<Option<Position>, MoveError> {
    let client = create_game_client(io, cancel);
    let deadline = io.now() + wait_ms as f64;
    let mut position = client.pos().await?;
    while io.now() < deadline
        && (position.moving
            || position
                .cell
                .is_some_and(|cell| hazard_keys.contains(&cell_key(cell[0], cell[1]))))
    {
        io.sleep(poll_ms.max(1), cancel).await?;
        position = client.pos().await?;
    }
    Ok(Some(position))
}

/// 10-27: stepping into an entrance changes the map a moment after the last step; keep the
/// old map until the change settles, then read where the game actually put the party.
async fn settle_map_change(
    io: &dyn GameIO,
    cancel: &CancellationToken,
) -> Result<Option<Position>, MoveError> {
    let client = create_game_client(io, cancel);
    client.wait(Some(30_000), Some(40_000)).await?;
    Ok(Some(client.pos().await?))
}

#[derive(Debug, Clone, Copy)]
struct Hazard {
    cell: Cell,
    how: CarryKind,
}

fn hazards_on_walk(
    steps: &[MoveStep],
    cells: &[Cell],
    session: Option<&MoveSession>,
    map_id: i64,
    dangers: &[Cell],
) -> Vec<Hazard> {
    let on_walk: HashSet<String> = cells
        .iter()
        .map(|cell| cell_key(cell[0], cell[1]))
        .collect();
    let mut found: Vec<Hazard> = Vec::new();
    let mut add = |cell: Cell, how: CarryKind| {
        if !on_walk.contains(&cell_key(cell[0], cell[1])) {
            return;
        }
        if found
            .iter()
            .any(|hazard| hazard.cell == cell && hazard.how == how)
        {
            return;
        }
        found.push(Hazard { cell, how });
    };
    for step in steps {
        if step.kind == MoveStepKind::Conveyor {
            add(step.cell, CarryKind::Conveyor);
        }
        if step.kind == MoveStepKind::Fall {
            add(step.cell, CarryKind::Fall);
        }
    }
    for &danger in dangers {
        add(danger, CarryKind::Conveyor);
    }
    if let Some(moves) = session.and_then(|s| s.observations.get(&map_id)) {
        for observed in moves {
            if observed.kind.as_deref() == Some("conveyor") || observed.how.contains("传送带") {
                add(observed.from, CarryKind::Conveyor);
            }
            if observed.kind.as_deref() == Some("fall") || observed.how.contains("掉下去") {
                add(observed.from, CarryKind::Fall);
            }
        }
    }
    // 10-27: the named conveyor and fall entities are the first-walk evidence; a static damage
    // cell from the map file is a different hazard and must not be called a carry.
    if let Some(entities) = session
        .and_then(|s| s.live_grids.get(&map_id))
        .map(|live| live.entities.as_slice())
    {
        for entity in entities {
            if entity.active == Some(false) {
                continue;
            }
            let Some(cell) = entity.cell else {
                continue;
            };
            let name = entity.name.as_deref().unwrap_or("");
            if name.contains("流される") {
                add(cell, CarryKind::Conveyor);
            }
            if name.contains("落下点") {
                add(cell, CarryKind::Fall);
            }
        }
    }
    found
}

fn walk_index(reply_index: Option<i64>, length: usize) -> Option<usize> {
    let index = reply_index.and_then(|value| usize::try_from(value).ok())?;
    (index < length).then_some(index)
}

/// Truncates `text` to at most `max_units` UTF-16 code units, matching JS `String.prototype.slice`.
fn truncate_utf16(text: &str, max_units: usize) -> String {
    let mut units = 0;
    let mut end = 0;
    for (idx, ch) in text.char_indices() {
        let len = ch.len_utf16();
        if units + len > max_units {
            break;
        }
        units += len;
        end = idx + ch.len_utf8();
    }
    text[..end].to_owned()
}

/// Executes the adjacent prefix of one planned route.
///
/// A jump edge or a non-adjacent cell ends the prefix; the caller uses `take_jump` and replans
/// from the landing. A map change, carry, or event is reported as its own outcome so the caller
/// can apply the matching budget.
pub async fn walk_path(
    io: &dyn GameIO,
    cancel: &CancellationToken,
    steps: &[MoveStep],
    mut options: WalkPathOptions<'_>,
) -> Result<WalkOutcome, MoveError> {
    let client = create_game_client(io, cancel);
    if steps.is_empty() {
        return Ok(WalkOutcome::Unknown(WalkUnknown {
            map_id: None,
            cell: None,
            position: None,
            reason: MoveUnknownReason::PositionUnreadable {
                detail: "没有可走的格子".to_owned(),
            }
            .into(),
            detail: "没有可走的格子".to_owned(),
        }));
    }

    let (start_map, start_cell) = match options.from {
        Some(from) => (from.map_id, from.cell),
        None => match read_position(io, cancel, ReadPositionOptions::default()).await? {
            ReadPositionResult::Unknown { reason, position } => {
                let detail = reason.detail.clone();
                return Ok(WalkOutcome::Unknown(WalkUnknown {
                    map_id: map_of(position.as_ref()),
                    cell: cell_of(position.as_ref()),
                    position,
                    reason: reason.into(),
                    detail,
                }));
            }
            ReadPositionResult::Ready { position } => {
                let (Some(map_id), Some(cell)) = (position.map, position.cell) else {
                    return Ok(WalkOutcome::Unknown(WalkUnknown {
                        map_id: None,
                        cell: None,
                        position: None,
                        reason: MoveUnknownReason::PositionUnreadable {
                            detail: "读不到起点地图或格子".to_owned(),
                        }
                        .into(),
                        detail: "读不到起点地图或格子".to_owned(),
                    }));
                };
                (map_id, cell)
            }
        },
    };

    let raw_cells: Vec<Cell> = steps.iter().map(|step| step.cell).collect();
    let cells = walk_path_cells(&raw_cells);
    let walked_steps = &steps[..cells.len()];
    let timeout_ms = walkpath_timeout(
        cells.len(),
        Some(options.timeout_ms.unwrap_or(WALKPATH_TIMEOUT_MS)),
    );
    let label = options
        .label
        .as_deref()
        .map(|text| truncate_utf16(text, 80))
        .filter(|text| !text.is_empty());
    let reply = client
        .walkpath(
            &cells,
            Some(WalkpathOptions {
                timeout_ms: Some(timeout_ms),
                blocked_ms: Some(options.blocked_ms.unwrap_or(WALKPATH_BLOCKED_MS)),
                turn_lead: Some(options.turn_lead.unwrap_or(WALKPATH_TURN_LEAD)),
                goal: options.goal,
                label,
            }),
        )
        .await?;

    let mut position = reply.pos;
    let mut state = position.as_ref().and_then(|pos| pos.state.clone());
    let reason = reply.reason.unwrap_or_else(|| {
        if reply.ok {
            "arrived".to_owned()
        } else {
            String::new()
        }
    });
    let index = walk_index(reply.index, cells.len());
    let stopped_cell = cell_of(position.as_ref());

    if state.as_deref() == Some("Gimmick")
        || reply
            .error
            .as_deref()
            .is_some_and(|err| err.contains("Gimmick"))
    {
        // 11-10: a moving platform is entity state, not a fixed wall. Keep the map marked for this
        // move, wait for the platform, and let the caller replan from here without cutting a step.
        if let Some(session) = options.session.as_deref_mut() {
            session.moving_gimmicks.insert(start_map);
        }
        client.wait(Some(30_000), Some(40_000)).await?;
        let cell_label = match stopped_cell {
            None => "读不到位置".to_owned(),
            Some([x, y]) => format!("{x},{y}"),
        };
        return Ok(WalkOutcome::Stopped(WalkStopped {
            map_id: map_of(position.as_ref()).or(Some(start_map)),
            cell: stopped_cell.or(Some(start_cell)),
            position,
            reason: "gimmick".to_owned(),
            detail: format!("在移动机关前停下({cell_label})"),
        }));
    }

    if reason == "state:Event" || reason == "dialog" {
        let settled = settle_walk_event(
            io,
            cancel,
            SettleEventOptions {
                poll_ms: options.event_poll_ms,
                wait_ms: options.event_wait_ms,
            },
        )
        .await?;
        match settled.outcome {
            EventSettleOutcome::Battle => {
                return Ok(WalkOutcome::Battle(WalkBattle {
                    map_id: map_of(settled.position.as_ref()).or(Some(start_map)),
                    cell: cell_of(settled.position.as_ref()).or(stopped_cell),
                    position: settled.position,
                    trigger_cell: index.and_then(|i| cells.get(i).copied()).or(stopped_cell),
                    detail: "走路途中遇敌".to_owned(),
                }));
            }
            EventSettleOutcome::Clear => {
                return Ok(WalkOutcome::Stopped(WalkStopped {
                    map_id: map_of(settled.position.as_ref()).or(Some(start_map)),
                    cell: cell_of(settled.position.as_ref()).or(stopped_cell),
                    position: settled.position,
                    reason: "short-event".to_owned(),
                    detail: "短事件结束,继续走路".to_owned(),
                }));
            }
            EventSettleOutcome::Event => {
                position = settled.position.or(position);
                state = position
                    .as_ref()
                    .and_then(|pos| pos.state.clone())
                    .or(state);
                let final_cell = cell_of(position.as_ref()).or(stopped_cell);
                let dialog = position.as_ref().is_none_or(|pos| pos.dialog);
                let trigger_cell = match index {
                    Some(i) => cells.get(i).copied(),
                    None => stopped_cell,
                };
                return Ok(WalkOutcome::Interrupted(WalkInterrupted {
                    map_id: map_of(position.as_ref()).or(Some(start_map)),
                    cell: final_cell,
                    position,
                    reason: if reason == "dialog" {
                        WalkInterruptReason::Dialog
                    } else {
                        WalkInterruptReason::Event
                    },
                    state,
                    dialog,
                    trigger_cell,
                    detail: format!("停在 {}:{reason}", cell_text(final_cell)),
                }));
            }
        }
    }

    let changed_map = position
        .as_ref()
        .and_then(|pos| pos.map)
        .is_some_and(|map| map != start_map)
        || reason == "map_changed"
        || reason == "state:ChangeMap"
        || reason == "state:FieldReady"
        || state.as_deref() == Some("ChangeMap")
        || state.as_deref() == Some("FieldReady")
        || reply
            .error
            .as_deref()
            .is_some_and(|err| err.contains("ChangeMap"));
    if changed_map {
        let settled = settle_map_change(io, cancel).await?;
        let from = match index {
            Some(i) => cells.get(i).copied().unwrap_or(start_cell),
            None => cells.last().copied().unwrap_or(start_cell),
        };
        let map_id = map_of(settled.as_ref()).or_else(|| map_of(position.as_ref()));
        let cell = cell_of(settled.as_ref()).or(stopped_cell);
        let detail = match map_id {
            None => format!("从 {} 换图了,读不到新地图", cell_text(Some(from))),
            Some(id) => format!("从 {} 进入地图 {id}", cell_text(Some(from))),
        };
        return Ok(WalkOutcome::MapChanged(WalkMapChanged {
            map_id,
            cell,
            position: settled.or(position),
            from: Some(from),
            detail,
        }));
    }

    if position.as_ref().is_some_and(|pos| pos.battle)
        || state.as_deref() == Some("Battle")
        || reason == "battle"
    {
        return Ok(WalkOutcome::Battle(WalkBattle {
            map_id: map_of(position.as_ref()).or(Some(start_map)),
            cell: stopped_cell.or(Some(start_cell)),
            position,
            trigger_cell: index.and_then(|i| cells.get(i).copied()).or(stopped_cell),
            detail: "走路途中遇敌".to_owned(),
        }));
    }

    let hazards = hazards_on_walk(
        walked_steps,
        &cells,
        options.session.as_deref(),
        start_map,
        &options.dangers,
    );
    let hazard_keys: HashSet<String> = hazards
        .iter()
        .map(|hazard| cell_key(hazard.cell[0], hazard.cell[1]))
        .collect();
    if map_of(position.as_ref()) == Some(start_map)
        && cell_of(position.as_ref())
            .is_some_and(|cell| hazard_keys.contains(&cell_key(cell[0], cell[1])))
    {
        position = ride_end(
            io,
            cancel,
            &hazard_keys,
            options.ride_poll_ms.unwrap_or(RIDE_POLL_MS),
            options.ride_ms.unwrap_or(RIDE_MS),
        )
        .await?;
        state = position
            .as_ref()
            .and_then(|pos| pos.state.clone())
            .or(state);
    }

    if let Some(pos_map) = map_of(position.as_ref())
        && pos_map != start_map
    {
        let settled = settle_map_change(io, cancel).await?;
        let from = match index {
            Some(i) => cells.get(i).copied().unwrap_or(start_cell),
            None => cells.last().copied().unwrap_or(start_cell),
        };
        let settled_map = map_of(settled.as_ref()).or(Some(pos_map));
        let settled_cell = cell_of(settled.as_ref());
        let final_cell = settled_cell.or_else(|| cell_of(position.as_ref()));
        let map_label = settled_map.map_or_else(|| "null".to_owned(), |id| id.to_string());
        return Ok(WalkOutcome::MapChanged(WalkMapChanged {
            map_id: settled_map,
            cell: final_cell,
            position: settled.or(position),
            from: Some(from),
            detail: format!(
                "被带走后到了地图 {map_label},在 {}",
                cell_text(settled_cell)
            ),
        }));
    }

    let Some(now_cell) = cell_of(position.as_ref()) else {
        return Ok(WalkOutcome::Unknown(WalkUnknown {
            map_id: map_of(position.as_ref()).or(Some(start_map)),
            cell: None,
            position,
            reason: MoveUnknownReason::PositionUnreadable {
                detail: "走路命令之后读不到格子".to_owned(),
            }
            .into(),
            detail: "走路命令之后读不到格子".to_owned(),
        }));
    };

    let on_path = cells.contains(&now_cell);
    let back_to_start = cells.len() > 1
        && cells.first().copied() == Some(now_cell)
        && cells.last().copied() != Some(now_cell);
    if (!on_path || back_to_start) && !hazards.is_empty() {
        let step_at = index.and_then(|i| walked_steps.get(i));
        let from = step_at
            .map(|step| step.cell)
            .or_else(|| {
                hazards
                    .iter()
                    .find(|hazard| hazard.cell != now_cell)
                    .map(|hazard| hazard.cell)
            })
            .unwrap_or(now_cell);
        let hazard = hazards
            .iter()
            .find(|candidate| candidate.cell == from)
            .or_else(|| hazards.first())
            .copied();
        if let Some(hazard) = hazard {
            if options.goal == Some(hazard.cell) {
                // The request was the hazard cell itself: the carry is the arrival, as the old
                // code reported for a belt on the goal.
                return Ok(WalkOutcome::Arrived(WalkArrived {
                    map_id: start_map,
                    cell: now_cell,
                    position,
                    goal_reached: Some(true),
                    detail: format!(
                        "到达 {},踩上去后被带到 {}",
                        cell_text(Some(hazard.cell)),
                        cell_text(Some(now_cell))
                    ),
                }));
            }
            if let Some(session) = options.session.as_deref_mut() {
                record_observed_move(
                    session,
                    start_map,
                    ObservedMove {
                        from: hazard.cell,
                        to: now_cell,
                        how: match hazard.how {
                            CarryKind::Conveyor => "传送带".to_owned(),
                            CarryKind::Fall => "掉下去".to_owned(),
                        },
                        kind: Some(hazard.how.as_str().to_owned()),
                        to_layer: None,
                        layer: None,
                        count: None,
                        at: None,
                    },
                );
            }
            let detail = match hazard.how {
                CarryKind::Conveyor => format!(
                    "在 {} 踩到传送带,被带到 {}",
                    cell_text(Some(hazard.cell)),
                    cell_text(Some(now_cell))
                ),
                CarryKind::Fall => format!(
                    "在 {} 踩到落下点,掉到 {}",
                    cell_text(Some(hazard.cell)),
                    cell_text(Some(now_cell))
                ),
            };
            return Ok(WalkOutcome::Carried(WalkCarried {
                map_id: start_map,
                cell: now_cell,
                position,
                from: hazard.cell,
                to: now_cell,
                how: hazard.how,
                layer: walked_steps.get(index.unwrap_or(0)).and_then(|s| s.layer),
                detail,
            }));
        }
    }

    let target = options.goal.or_else(|| cells.last().copied());
    if let Some(target_cell) = target
        && now_cell == target_cell
    {
        let detail = if options.goal.is_none() {
            format!("走到 {}", cell_text(Some(target_cell)))
        } else {
            format!("到达 {}", cell_text(Some(target_cell)))
        };
        return Ok(WalkOutcome::Arrived(WalkArrived {
            map_id: map_of(position.as_ref()).unwrap_or(start_map),
            cell: now_cell,
            position,
            goal_reached: None,
            detail,
        }));
    }
    if reply.ok || reason == "arrived" {
        return Ok(WalkOutcome::Stopped(WalkStopped {
            map_id: map_of(position.as_ref()).or(Some(start_map)),
            cell: Some(now_cell),
            position,
            reason: "half-way".to_owned(),
            detail: format!(
                "命令停在半路 {},还没到 {}",
                cell_text(Some(now_cell)),
                cell_text(target)
            ),
        }));
    }
    if reason == "state:FieldHelp" || state.as_deref() == Some("FieldHelp") {
        return Ok(WalkOutcome::Stopped(WalkStopped {
            map_id: map_of(position.as_ref()).or(Some(start_map)),
            cell: Some(now_cell),
            position,
            reason: "field-help".to_owned(),
            detail: "走路被首次操作提示挡住".to_owned(),
        }));
    }
    if reason == "blocked" {
        let next = reply
            .next
            .or_else(|| index.and_then(|i| cells.get(i + 1).copied()));
        let layer = walked_steps
            .get(index.unwrap_or(0))
            .or_else(|| walked_steps.first())
            .and_then(|step| step.layer);
        let detail = match next {
            None => format!("在 {} 被挡住", cell_text(Some(now_cell))),
            Some(next_cell) => format!(
                "在 {} 到 {} 被挡住",
                cell_text(Some(now_cell)),
                cell_text(Some(next_cell))
            ),
        };
        return Ok(WalkOutcome::Blocked(WalkBlocked {
            map_id: map_of(position.as_ref()).or(Some(start_map)),
            cell: Some(now_cell),
            position,
            next,
            layer,
            index,
            detail,
        }));
    }
    if reason == "off_path" {
        return Ok(WalkOutcome::Stopped(WalkStopped {
            map_id: map_of(position.as_ref()).or(Some(start_map)),
            cell: Some(now_cell),
            position,
            reason: "off-path".to_owned(),
            detail: format!("偏离了计划路线,现在在 {}", cell_text(Some(now_cell))),
        }));
    }
    if reason == "dialog" || reason.starts_with("state:") {
        let dialog = position.as_ref().is_some_and(|pos| pos.dialog);
        let trigger_cell = match index {
            Some(i) => cells.get(i).copied(),
            None => Some(now_cell),
        };
        return Ok(WalkOutcome::Interrupted(WalkInterrupted {
            map_id: map_of(position.as_ref()).or(Some(start_map)),
            cell: Some(now_cell),
            position,
            reason: if reason == "dialog" {
                WalkInterruptReason::Dialog
            } else {
                WalkInterruptReason::State
            },
            state,
            dialog,
            trigger_cell,
            detail: format!("停在 {}:{reason}", cell_text(Some(now_cell))),
        }));
    }
    if matches!(
        reason.as_str(),
        "timeout" | "stopped" | "no_player" | "bad_path"
    ) {
        return Ok(WalkOutcome::Stopped(WalkStopped {
            map_id: map_of(position.as_ref()).or(Some(start_map)),
            cell: Some(now_cell),
            position,
            reason: reason.clone(),
            detail: format!("停在 {}:{reason}", cell_text(Some(now_cell))),
        }));
    }

    let reason_detail = if reason.is_empty() {
        reply.error.unwrap_or_else(|| "走路回复没有原因".to_owned())
    } else {
        reason.clone()
    };
    let display_reason = if reason.is_empty() {
        "走路回复没有原因"
    } else {
        reason.as_str()
    };
    Ok(WalkOutcome::Unknown(WalkUnknown {
        map_id: map_of(position.as_ref()).or(Some(start_map)),
        cell: Some(now_cell),
        position,
        reason: WalkpathUnreadableReason::new(reason_detail).into(),
        detail: format!("停在 {}:{display_reason}", cell_text(Some(now_cell))),
    }))
}

fn cell_text(cell: Option<Cell>) -> String {
    match cell {
        None => "读不到格子".to_owned(),
        Some([x, y]) => format!("({x}, {y})"),
    }
}

#[cfg(test)]
mod tests {
    use ffpr_data::Cell;
    use serde_json::json;
    use tokio_util::sync::CancellationToken;

    use super::{
        CarryKind, WalkInterruptReason, WalkOutcome, WalkPathOptions, WalkStart, WalkUnknownReason,
        walk_path,
    };
    use crate::move_::session::create_move_session;
    use crate::move_::types::{MoveStep, MoveStepKind};
    use crate::testing::walk_io::{FakeWalkIO, FakeWalkReply};

    fn steps(cells: &[Cell], kind: MoveStepKind) -> Vec<MoveStep> {
        cells
            .iter()
            .copied()
            .map(|cell| MoveStep {
                cell,
                layer: Some(1),
                kind,
            })
            .collect()
    }

    fn straight(count: i64) -> Vec<Cell> {
        (0..count).map(|x| [x, 0]).collect()
    }

    #[tokio::test]
    async fn walk_path_sends_the_whole_adjacent_route_and_reports_the_bridge_arrival() {
        let cancel = CancellationToken::new();
        let io = FakeWalkIO::new();
        let mut session = create_move_session();

        let outcome = walk_path(
            &io,
            &cancel,
            &steps(&straight(4), MoveStepKind::Walk),
            WalkPathOptions {
                session: Some(&mut session),
                from: Some(WalkStart {
                    map_id: 100,
                    cell: [0, 0],
                }),
                goal: Some([3, 0]),
                ..WalkPathOptions::default()
            },
        )
        .await
        .expect("walk_path");

        let WalkOutcome::Arrived(arrived) = outcome else {
            panic!("expected Arrived, got {outcome:?}");
        };
        assert_eq!(arrived.cell, [3, 0]);
        let calls = io.walk_calls();
        assert_eq!(calls[0].path, straight(4));
        assert_eq!(calls[0].fields.get("goal"), Some(&json!([3, 0])));
    }

    #[tokio::test]
    async fn walk_path_reports_the_blocked_edge_and_its_height_from_the_plan() {
        let cancel = CancellationToken::new();
        let io = FakeWalkIO::new();
        io.set_on_walk(|_, _| {
            Some(FakeWalkReply {
                ok: Some(false),
                reason: Some(Some("blocked".to_owned())),
                index: Some(0),
                next: Some([1, 0]),
                ..FakeWalkReply::default()
            })
        });

        let outcome = walk_path(
            &io,
            &cancel,
            &steps(&straight(3), MoveStepKind::Walk),
            WalkPathOptions {
                from: Some(WalkStart {
                    map_id: 100,
                    cell: [0, 0],
                }),
                goal: Some([2, 0]),
                ..WalkPathOptions::default()
            },
        )
        .await
        .expect("walk_path");

        let WalkOutcome::Blocked(blocked) = outcome else {
            panic!("expected Blocked, got {outcome:?}");
        };
        assert_eq!(blocked.cell, Some([0, 0]));
        assert_eq!(blocked.next, Some([1, 0]));
        assert_eq!(blocked.layer, Some(1));
    }

    #[tokio::test]
    async fn an_event_frame_that_turns_back_into_player_is_a_short_event_not_a_story_stop() {
        let cancel = CancellationToken::new();
        let io = FakeWalkIO::new();
        let mut reads = 0;
        io.set_on_walk(|_, state| {
            state.state = Some("Event".to_owned());
            Some(FakeWalkReply {
                ok: Some(false),
                reason: Some(Some("state:Event".to_owned())),
                index: Some(1),
                ..FakeWalkReply::default()
            })
        });
        io.set_on_pos(move |state| {
            if state.state.as_deref() == Some("Event") {
                reads += 1;
                if reads >= 2 {
                    state.state = Some("Player".to_owned());
                }
            }
        });

        let outcome = walk_path(
            &io,
            &cancel,
            &steps(&straight(3), MoveStepKind::Walk),
            WalkPathOptions {
                from: Some(WalkStart {
                    map_id: 100,
                    cell: [0, 0],
                }),
                goal: Some([2, 0]),
                ..WalkPathOptions::default()
            },
        )
        .await
        .expect("walk_path");

        let WalkOutcome::Stopped(stopped) = outcome else {
            panic!("expected Stopped, got {outcome:?}");
        };
        assert_eq!(stopped.reason, "short-event");
    }

    #[tokio::test]
    async fn an_event_frame_that_becomes_a_battle_is_handed_back_for_the_battle_step() {
        let cancel = CancellationToken::new();
        let io = FakeWalkIO::new();
        let mut reads = 0;
        io.set_on_walk(|_, state| {
            state.state = Some("Event".to_owned());
            Some(FakeWalkReply {
                ok: Some(false),
                reason: Some(Some("state:Event".to_owned())),
                index: Some(1),
                ..FakeWalkReply::default()
            })
        });
        io.set_on_pos(move |state| {
            if state.state.as_deref() == Some("Event") {
                reads += 1;
                if reads >= 2 {
                    state.state = Some("Battle".to_owned());
                    state.battle = true;
                }
            }
        });

        let outcome = walk_path(
            &io,
            &cancel,
            &steps(&straight(3), MoveStepKind::Walk),
            WalkPathOptions {
                from: Some(WalkStart {
                    map_id: 100,
                    cell: [0, 0],
                }),
                goal: Some([2, 0]),
                ..WalkPathOptions::default()
            },
        )
        .await
        .expect("walk_path");

        assert!(matches!(outcome, WalkOutcome::Battle(_)));
    }

    #[tokio::test]
    async fn an_unfinished_story_stays_interrupted_instead_of_walking_away_from_it() {
        let cancel = CancellationToken::new();
        let io = FakeWalkIO::new();
        io.set_on_walk(|_, state| {
            state.state = Some("Message".to_owned());
            state.dialog = true;
            Some(FakeWalkReply {
                ok: Some(false),
                reason: Some(Some("dialog".to_owned())),
                index: Some(1),
                ..FakeWalkReply::default()
            })
        });

        let outcome = walk_path(
            &io,
            &cancel,
            &steps(&straight(3), MoveStepKind::Walk),
            WalkPathOptions {
                from: Some(WalkStart {
                    map_id: 100,
                    cell: [0, 0],
                }),
                goal: Some([2, 0]),
                ..WalkPathOptions::default()
            },
        )
        .await
        .expect("walk_path");

        let WalkOutcome::Interrupted(interrupted) = outcome else {
            panic!("expected Interrupted, got {outcome:?}");
        };
        assert_eq!(interrupted.reason, WalkInterruptReason::Dialog);
    }

    #[tokio::test]
    async fn a_story_on_the_goal_cell_keeps_the_trigger_cell_after_the_map_changes() {
        let cancel = CancellationToken::new();
        let io = FakeWalkIO::new();
        io.set_on_walk(|_, state| {
            state.map_id = 102;
            state.cell = [4, 4];
            state.state = Some("Event".to_owned());
            state.dialog = true;
            Some(FakeWalkReply {
                ok: Some(false),
                reason: Some(Some("state:Event".to_owned())),
                index: Some(2),
                ..FakeWalkReply::default()
            })
        });

        let outcome = walk_path(
            &io,
            &cancel,
            &steps(&straight(3), MoveStepKind::Walk),
            WalkPathOptions {
                from: Some(WalkStart {
                    map_id: 100,
                    cell: [0, 0],
                }),
                goal: Some([2, 0]),
                ..WalkPathOptions::default()
            },
        )
        .await
        .expect("walk_path");

        let WalkOutcome::Interrupted(interrupted) = outcome else {
            panic!("expected Interrupted, got {outcome:?}");
        };
        assert_eq!(interrupted.map_id, Some(102));
        assert_eq!(interrupted.cell, Some([4, 4]));
        assert_eq!(interrupted.trigger_cell, Some([2, 0]));
    }

    #[tokio::test]
    async fn a_real_map_change_is_waited_out_and_reported_with_the_cell_before_it() {
        let cancel = CancellationToken::new();
        let io = FakeWalkIO::new();
        io.set_on_walk(|_, state| {
            state.map_id = 102;
            state.cell = [4, 4];
            Some(FakeWalkReply {
                ok: Some(false),
                reason: Some(Some("map_changed".to_owned())),
                index: Some(1),
                ..FakeWalkReply::default()
            })
        });

        let outcome = walk_path(
            &io,
            &cancel,
            &steps(&straight(3), MoveStepKind::Walk),
            WalkPathOptions {
                from: Some(WalkStart {
                    map_id: 100,
                    cell: [0, 0],
                }),
                goal: Some([2, 0]),
                ..WalkPathOptions::default()
            },
        )
        .await
        .expect("walk_path");

        let WalkOutcome::MapChanged(changed) = outcome else {
            panic!("expected MapChanged, got {outcome:?}");
        };
        assert_eq!(changed.map_id, Some(102));
        assert_eq!(changed.cell, Some([4, 4]));
        assert_eq!(changed.from, Some([1, 0]));
    }

    #[tokio::test]
    async fn a_belt_that_lands_off_the_path_is_reported_as_a_carry_from_its_own_cell() {
        let cancel = CancellationToken::new();
        let io = FakeWalkIO::new();
        io.set_on_walk(|_, state| {
            state.cell = [4, 0];
            Some(FakeWalkReply {
                ok: Some(false),
                reason: Some(Some("off_path".to_owned())),
                index: Some(1),
                ..FakeWalkReply::default()
            })
        });
        let route = vec![
            MoveStep {
                cell: [0, 0],
                layer: Some(1),
                kind: MoveStepKind::Walk,
            },
            MoveStep {
                cell: [1, 0],
                layer: Some(1),
                kind: MoveStepKind::Conveyor,
            },
            MoveStep {
                cell: [2, 0],
                layer: Some(1),
                kind: MoveStepKind::Walk,
            },
        ];

        let outcome = walk_path(
            &io,
            &cancel,
            &route,
            WalkPathOptions {
                from: Some(WalkStart {
                    map_id: 100,
                    cell: [0, 0],
                }),
                goal: Some([2, 0]),
                ..WalkPathOptions::default()
            },
        )
        .await
        .expect("walk_path");

        let WalkOutcome::Carried(carried) = outcome else {
            panic!("expected Carried, got {outcome:?}");
        };
        assert_eq!(carried.from, [1, 0]);
        assert_eq!(carried.to, [4, 0]);
        assert_eq!(carried.how, CarryKind::Conveyor);
    }

    #[tokio::test]
    async fn a_carry_that_starts_on_the_requested_goal_still_counts_as_the_arrival() {
        let cancel = CancellationToken::new();
        let io = FakeWalkIO::new();
        io.set_on_walk(|_, state| {
            state.cell = [4, 0];
            Some(FakeWalkReply {
                ok: Some(false),
                reason: Some(Some("off_path".to_owned())),
                index: Some(1),
                ..FakeWalkReply::default()
            })
        });
        let route = vec![
            MoveStep {
                cell: [0, 0],
                layer: Some(1),
                kind: MoveStepKind::Walk,
            },
            MoveStep {
                cell: [1, 0],
                layer: Some(1),
                kind: MoveStepKind::Conveyor,
            },
        ];

        let outcome = walk_path(
            &io,
            &cancel,
            &route,
            WalkPathOptions {
                from: Some(WalkStart {
                    map_id: 100,
                    cell: [0, 0],
                }),
                goal: Some([1, 0]),
                ..WalkPathOptions::default()
            },
        )
        .await
        .expect("walk_path");

        let WalkOutcome::Arrived(arrived) = outcome else {
            panic!("expected Arrived, got {outcome:?}");
        };
        assert_eq!(arrived.goal_reached, Some(true));
        assert_eq!(arrived.cell, [4, 0]);
    }

    #[tokio::test]
    async fn a_planner_danger_cell_is_watched_the_same_way_as_a_typed_conveyor_step() {
        let cancel = CancellationToken::new();
        let io = FakeWalkIO::new();
        io.set_on_walk(|_, state| {
            state.cell = [4, 0];
            Some(FakeWalkReply {
                ok: Some(false),
                reason: Some(Some("off_path".to_owned())),
                index: Some(1),
                ..FakeWalkReply::default()
            })
        });

        let outcome = walk_path(
            &io,
            &cancel,
            &steps(&straight(3), MoveStepKind::Walk),
            WalkPathOptions {
                from: Some(WalkStart {
                    map_id: 100,
                    cell: [0, 0],
                }),
                goal: Some([2, 0]),
                dangers: vec![[1, 0]],
                ..WalkPathOptions::default()
            },
        )
        .await
        .expect("walk_path");

        let WalkOutcome::Carried(carried) = outcome else {
            panic!("expected Carried, got {outcome:?}");
        };
        assert_eq!(carried.from, [1, 0]);
    }

    #[tokio::test]
    async fn an_unreadable_walking_reply_becomes_unknown_not_a_silent_success() {
        let cancel = CancellationToken::new();
        let io = FakeWalkIO::new();
        io.set_on_walk(|_, _| {
            Some(FakeWalkReply {
                ok: Some(false),
                reason: Some(None),
                error: Some("奇怪回复".to_owned()),
                ..FakeWalkReply::default()
            })
        });

        let outcome = walk_path(
            &io,
            &cancel,
            &steps(&straight(3), MoveStepKind::Walk),
            WalkPathOptions {
                from: Some(WalkStart {
                    map_id: 100,
                    cell: [0, 0],
                }),
                goal: Some([2, 0]),
                ..WalkPathOptions::default()
            },
        )
        .await
        .expect("walk_path");

        let WalkOutcome::Unknown(unknown) = outcome else {
            panic!("expected Unknown, got {outcome:?}");
        };
        let WalkUnknownReason::WalkpathUnreadable(reason) = unknown.reason else {
            panic!("expected walkpath-unreadable, got {:?}", unknown.reason);
        };
        assert_eq!(reason.kind(), "walkpath-unreadable");
        assert_eq!(reason.detail, "奇怪回复");
    }
}
