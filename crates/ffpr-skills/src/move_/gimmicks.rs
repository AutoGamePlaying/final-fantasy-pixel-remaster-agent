//! Interaction with map gimmicks met while walking (`docs/game-split.md` §3.1 `jumpOnPath`,
//! `takeJump`, `openAt`'s counter detour, §5 task E). Jumps and lifts are state changes in the
//! game, not plain walking; each waits for the final position instead of assuming the first
//! read is the landing. Only live observations belong in [`MoveSession`]; no atlas is touched.
//!
//! Corresponds to TypeScript `src/skills/move/gimmicks.ts`.

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};

use ffpr_data::{
    Cell, DoorOpenerDoor, GameData, JumpFacing, JumpKind, LayeredGrid, MapJump, NpcDoorOpener,
    cell_key, jump_moves, jump_stand, layered_grid, layered_route_avoiding,
    npc_door_openers_for_map,
};
use ffpr_io::{Collision, GameEntity, GameIO, KeysOptions, Position, create_game_client};
use serde::ser::SerializeMap;
use serde::{Serialize, Serializer};
use tokio_util::sync::CancellationToken;

use super::navigate::NavigateError;
use super::plan::plan_cell;
use super::session::{clear_blocked_steps, layered_cuts};
use super::types::{MoveError, MoveOptions, MoveResult, MoveSession, MoveStep, MoveStepKind};
use crate::interact::stands::{
    CONFIRM_AFTER_MS, confirm_again, face_and_confirm, press_confirm, stand_candidates,
};
use crate::interact::types::{
    ConfirmAgainKind, FaceAndConfirmOptions, FaceAndConfirmResult, InteractApproach,
};
use crate::story::{
    AdvanceStoryOptions, ChoiceResult, StoryChoice, StoryError, StoryOutcome, advance_story,
    choose_option,
};

/// 149: a timer-start chain waits for a SetTimer plus several chained jump stones; 8 s was tight.
pub const JUMP_TIMEOUT_MS: u64 = 20_000;
pub const JUMP_POLL_MS: u64 = 250;
/// Turn without moving, then press confirm on a touch stone.
pub const JUMP_FACE_MS: u64 = 60;
/// A short direction press that enters a `step` stone.
pub const JUMP_STEP_MS: u64 = 90;
/// 71: the Fire-Powered Ship lift takes about 15 s to change maps.
pub const LIFT_WAIT_MS: u64 = 30_000;
pub const LIFT_POLL_MS: u64 = 500;

/// Future returned by an asynchronous hook.
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + 'a>>;

/// Shared mutable [`MoveSession`] handle used by recursive navigation and its gimmick helpers.
#[derive(Clone, Default)]
pub struct SharedSession {
    inner: Arc<tokio::sync::Mutex<MoveSession>>,
}

impl SharedSession {
    pub fn new(session: MoveSession) -> Self {
        Self {
            inner: Arc::new(tokio::sync::Mutex::new(session)),
        }
    }

    pub async fn lock(&self) -> tokio::sync::MutexGuard<'_, MoveSession> {
        self.inner.lock().await
    }

    pub async fn snapshot(&self) -> MoveSession {
        self.lock().await.clone()
    }
}

/// Set of counter/door cells already tried in one navigation call.
#[derive(Clone, Default)]
pub struct TriedSet {
    inner: Arc<Mutex<HashSet<String>>>,
}

impl TriedSet {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn contains(&self, key: &str) -> bool {
        self.inner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .contains(key)
    }

    pub fn insert(&self, key: impl Into<String>) {
        self.inner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(key.into());
    }

    pub fn len(&self) -> usize {
        self.inner
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

type SayFn<'a> = Box<dyn FnMut(&str) + Send + 'a>;

/// Synchronous `say` callback shared across reborrows and recursive calls.
#[derive(Clone)]
pub struct SayHook<'a> {
    inner: Arc<Mutex<SayFn<'a>>>,
}

impl<'a> SayHook<'a> {
    pub fn new<F>(hook: F) -> Self
    where
        F: FnMut(&str) + Send + 'a,
    {
        Self {
            inner: Arc::new(Mutex::new(Box::new(hook))),
        }
    }

    pub fn call(&self, line: &str) {
        let mut guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        (**guard)(line);
    }
}

type StoryFn<'a> =
    Box<dyn FnMut() -> BoxFuture<'a, Result<StoryOutcome, NavigateError>> + Send + 'a>;

/// Asynchronous story hook shared across navigation and door opening.
#[derive(Clone)]
pub struct StoryHook<'a> {
    inner: Arc<Mutex<StoryFn<'a>>>,
}

impl<'a> StoryHook<'a> {
    pub fn new<F>(hook: F) -> Self
    where
        F: FnMut() -> BoxFuture<'a, Result<StoryOutcome, NavigateError>> + Send + 'a,
    {
        Self {
            inner: Arc::new(Mutex::new(Box::new(hook))),
        }
    }

    pub async fn call(&self) -> Result<StoryOutcome, NavigateError> {
        let future = {
            let mut guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            (**guard)()
        };
        future.await
    }
}

type WalkToFn<'a> = Box<dyn FnMut(Cell) -> BoxFuture<'a, Result<bool, NavigateError>> + Send + 'a>;

/// Callback walking to one stand cell before a counter/door is pressed.
#[derive(Clone)]
pub struct WalkToHook<'a> {
    inner: Arc<Mutex<WalkToFn<'a>>>,
}

impl<'a> WalkToHook<'a> {
    pub fn new<F>(hook: F) -> Self
    where
        F: FnMut(Cell) -> BoxFuture<'a, Result<bool, NavigateError>> + Send + 'a,
    {
        Self {
            inner: Arc::new(Mutex::new(Box::new(hook))),
        }
    }

    pub async fn call(&self, spot: Cell) -> Result<bool, NavigateError> {
        let future = {
            let mut guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            (**guard)(spot)
        };
        future.await
    }
}

type ChooseFn<'a> =
    Box<dyn FnMut(i64) -> BoxFuture<'a, Result<ChoiceResult, StoryError>> + Send + 'a>;

/// Choice-selection seam used by [`open_npc_door_block`].
#[derive(Clone)]
pub struct ChooseHook<'a> {
    inner: Arc<Mutex<ChooseFn<'a>>>,
}

impl<'a> ChooseHook<'a> {
    pub fn new<F>(hook: F) -> Self
    where
        F: FnMut(i64) -> BoxFuture<'a, Result<ChoiceResult, StoryError>> + Send + 'a,
    {
        Self {
            inner: Arc::new(Mutex::new(Box::new(hook))),
        }
    }

    pub async fn call(&self, option: i64) -> Result<ChoiceResult, StoryError> {
        let future = {
            let mut guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
            (**guard)(option)
        };
        future.await
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TakeJumpOptions {
    pub timeout_ms: Option<u64>,
    pub poll_ms: Option<u64>,
}

/// Why [`take_jump`] failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum JumpFailureReason {
    NotAtStand,
    KeysFailed,
    Unreadable,
    WrongLanding,
}

impl JumpFailureReason {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NotAtStand => "not-at-stand",
            Self::KeysFailed => "keys-failed",
            Self::Unreadable => "unreadable",
            Self::WrongLanding => "wrong-landing",
        }
    }
}

/// Outcome of [`take_jump`].
#[derive(Debug, Clone, PartialEq)]
pub enum JumpOutcome {
    Landed {
        map_id: i64,
        cell: Cell,
        from: Cell,
        detail: String,
    },
    Failed {
        map_id: Option<i64>,
        cell: Option<Cell>,
        reason: JumpFailureReason,
        detail: String,
    },
}

impl JumpOutcome {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Landed { .. } => "landed",
            Self::Failed { .. } => "failed",
        }
    }

    pub fn detail(&self) -> &str {
        match self {
            Self::Landed { detail, .. } | Self::Failed { detail, .. } => detail,
        }
    }

    pub fn cell(&self) -> Option<Cell> {
        match self {
            Self::Landed { cell, .. } => Some(*cell),
            Self::Failed { cell, .. } => *cell,
        }
    }
}

impl Serialize for JumpOutcome {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Landed {
                map_id,
                cell,
                from,
                detail,
            } => {
                let mut map = serializer.serialize_map(Some(5))?;
                map.serialize_entry("kind", "landed")?;
                map.serialize_entry("mapId", map_id)?;
                map.serialize_entry("cell", cell)?;
                map.serialize_entry("from", from)?;
                map.serialize_entry("detail", detail)?;
                map.end()
            }
            Self::Failed {
                map_id,
                cell,
                reason,
                detail,
            } => {
                let mut map = serializer.serialize_map(Some(5))?;
                map.serialize_entry("kind", "failed")?;
                map.serialize_entry("mapId", map_id)?;
                map.serialize_entry("cell", cell)?;
                map.serialize_entry("reason", reason.as_str())?;
                map.serialize_entry("detail", detail)?;
                map.end()
            }
        }
    }
}

/// Outcome kind of [`ride_at`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum RideKind {
    Rode,
    Unchanged,
    Failed,
}

/// Outcome of [`ride_at`].
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RideOutcome {
    pub kind: RideKind,
    pub map_id: Option<i64>,
    pub cell: Option<Cell>,
    pub detail: String,
}

/// Options for [`open_counter_block`].
pub struct OpenCounterOptions<'a> {
    pub data: &'a GameData,
    pub session: SharedSession,
    pub map_id: i64,
    pub goal: Cell,
    pub here: Cell,
    /// Counters already pressed in this navigate call.
    pub tried: Option<TriedSet>,
    /// Walk to one stand cell before pressing.
    pub walk_to: Option<WalkToHook<'a>>,
    pub say: Option<SayHook<'a>>,
}

/// Door/NPC pair recorded by an opened NPC-scripted door.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NpcDoorNpc {
    pub entity_id: i64,
    pub cell: Cell,
    pub name: String,
}

/// Event emitted when an NPC script opens a door.
#[derive(Debug, Clone, PartialEq)]
pub struct NpcDoorOpenedEvent {
    pub map_id: i64,
    pub door: DoorOpenerDoor,
    pub npc: NpcDoorNpc,
    pub script_name: String,
    pub choice_index: Option<i64>,
    pub choice_text: Option<String>,
    pub detail: String,
}

impl NpcDoorOpenedEvent {
    pub const fn kind(&self) -> &'static str {
        "npc-door-opened"
    }
}

impl Serialize for NpcDoorOpenedEvent {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(8))?;
        map.serialize_entry("kind", "npc-door-opened")?;
        map.serialize_entry("mapId", &self.map_id)?;
        map.serialize_entry("door", &self.door)?;
        map.serialize_entry("npc", &self.npc)?;
        map.serialize_entry("scriptName", &self.script_name)?;
        map.serialize_entry("choiceIndex", &self.choice_index)?;
        map.serialize_entry("choiceText", &self.choice_text)?;
        map.serialize_entry("detail", &self.detail)?;
        map.end()
    }
}

/// Options for [`open_npc_door_block`].
pub struct OpenNpcDoorOptions<'a> {
    pub data: &'a GameData,
    pub session: SharedSession,
    pub map_id: i64,
    pub goal: Cell,
    pub here: Cell,
    pub tried: Option<TriedSet>,
    pub walk_to: Option<WalkToHook<'a>>,
    pub say: Option<SayHook<'a>>,
    /// Closest reachable cell from the blocked plan, to confirm the door blocks progress.
    pub closest: Option<Cell>,
    /// Story paging seam; defaults to `skills/story.advance_story`.
    pub story: Option<StoryHook<'a>>,
    /// Choice selection seam; defaults to `skills/story.choose_option`.
    pub choose: Option<ChooseHook<'a>>,
}

/// Outcome of [`open_npc_door_block`].
#[derive(Debug, Clone, PartialEq)]
pub enum OpenNpcDoorResult {
    None,
    Opened {
        door: Cell,
        event: NpcDoorOpenedEvent,
        detail: String,
    },
    Interrupted {
        stop: String,
        detail: String,
        choice: Option<StoryChoice>,
    },
    Failed {
        door: Cell,
        detail: String,
    },
}

impl OpenNpcDoorResult {
    pub fn kind(&self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Opened { .. } => "opened",
            Self::Interrupted { .. } => "interrupted",
            Self::Failed { .. } => "failed",
        }
    }
}

impl Serialize for OpenNpcDoorResult {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::None => {
                let mut map = serializer.serialize_map(Some(1))?;
                map.serialize_entry("kind", "none")?;
                map.end()
            }
            Self::Opened {
                door,
                event,
                detail,
            } => {
                let mut map = serializer.serialize_map(Some(4))?;
                map.serialize_entry("kind", "opened")?;
                map.serialize_entry("door", door)?;
                map.serialize_entry("detail", detail)?;
                map.serialize_entry("event", event)?;
                map.end()
            }
            Self::Interrupted {
                stop,
                detail,
                choice,
            } => {
                let mut map = serializer.serialize_map(Some(4))?;
                map.serialize_entry("kind", "interrupted")?;
                map.serialize_entry("stop", stop)?;
                if let Some(choice) = choice {
                    map.serialize_entry("choice", choice)?;
                }
                map.serialize_entry("detail", detail)?;
                map.end()
            }
            Self::Failed { door, detail } => {
                let mut map = serializer.serialize_map(Some(3))?;
                map.serialize_entry("kind", "failed")?;
                map.serialize_entry("door", door)?;
                map.serialize_entry("detail", detail)?;
                map.end()
            }
        }
    }
}

const FACING: [(i64, i64, &str); 4] = [
    (0, -1, "Up"),
    (0, 1, "Down"),
    (-1, 0, "Left"),
    (1, 0, "Right"),
];

fn cell_text(cell: Option<Cell>) -> String {
    match cell {
        None => "读不到格子".to_owned(),
        Some([x, y]) => format!("({x}, {y})"),
    }
}

fn facing_text(facing: JumpFacing) -> &'static str {
    match facing {
        JumpFacing::Up => "Up",
        JumpFacing::Right => "Right",
        JumpFacing::Down => "Down",
        JumpFacing::Left => "Left",
    }
}

fn jump_text(jump: &MapJump) -> String {
    format!(
        "{} 的跳石({})",
        cell_text(Some(jump.cell)),
        if jump.kind == JumpKind::Step {
            "走上去"
        } else {
            "按确认"
        }
    )
}

fn jump_starts_at(jump: &MapJump, cell: Cell) -> bool {
    jump_stand(jump) == cell || (jump.kind == JumpKind::Step && jump.cell == cell)
}

/// The jump edge a planned path uses, if any.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JumpOnPath {
    pub index: usize,
    pub jump: MapJump,
}

/// The jump edge a planned path uses, if any; the walk must stop before it and take it.
pub fn jump_on_path(steps: &[MoveStep], jumps: &[MapJump]) -> Option<JumpOnPath> {
    let edges = jump_moves(jumps);
    for index in 0..steps.len().saturating_sub(1) {
        let from = steps.get(index)?;
        let to = steps.get(index + 1)?;
        if from.kind == MoveStepKind::Jump
            && let Some(exact) = jumps
                .iter()
                .find(|jump| jump_starts_at(jump, from.cell) && jump.land == to.cell)
        {
            return Some(JumpOnPath {
                index,
                jump: exact.clone(),
            });
        }
        if let Some(linked) = edges
            .iter()
            .find(|edge| edge.from == from.cell && edge.to == to.cell)
            && let Some(jump) = jumps.iter().find(|candidate| {
                jump_starts_at(candidate, linked.from) && candidate.land == linked.to
            })
        {
            return Some(JumpOnPath {
                index,
                jump: jump.clone(),
            });
        }
    }
    None
}

/// 149: use one exported jump. The party stands on the cell in front of the object. A `step`
/// stone is entered by walking onto it; a `touch` one by turning to it and pressing confirm.
/// Wait for the script to stop moving the party, then require the documented landing.
pub async fn take_jump(
    io: &dyn GameIO,
    cancel: &CancellationToken,
    jump: &MapJump,
    options: TakeJumpOptions,
) -> Result<JumpOutcome, MoveError> {
    let client = create_game_client(io, cancel);
    let before = client.pos().await?;
    let here = before.cell;
    let map_id = before.map;
    let (Some(map_id), Some(here)) = (map_id, here) else {
        return Ok(JumpOutcome::Failed {
            map_id,
            cell: here,
            reason: JumpFailureReason::Unreadable,
            detail: format!("读不到位置,没法用 {}", jump_text(jump)),
        });
    };
    let stand = jump_stand(jump);
    let on_step_trigger = jump.kind == JumpKind::Step && here == jump.cell;
    if !on_step_trigger && here != stand {
        return Ok(JumpOutcome::Failed {
            map_id: Some(map_id),
            cell: Some(here),
            reason: JumpFailureReason::NotAtStand,
            detail: format!(
                "没能在 {} 起跳(现在在 {}),跳石 {} 没用上",
                cell_text(Some(stand)),
                cell_text(Some(here)),
                jump_text(jump)
            ),
        });
    }
    let keys: Vec<String> = if on_step_trigger {
        Vec::new()
    } else if jump.kind == JumpKind::Step {
        vec![format!("{}:{JUMP_STEP_MS}", facing_text(jump.facing))]
    } else {
        vec![
            format!("{}:{JUMP_FACE_MS}", facing_text(jump.facing)),
            "Enter".to_owned(),
        ]
    };
    if !keys.is_empty() {
        let pressed = client
            .keys(
                &keys,
                Some(KeysOptions {
                    gap: Some(250),
                    via: None,
                }),
            )
            .await?;
        if !pressed.ok {
            return Ok(JumpOutcome::Failed {
                map_id: Some(map_id),
                cell: Some(here),
                reason: JumpFailureReason::KeysFailed,
                detail: format!(
                    "在 {} 用跳石时按键没成功:{}",
                    cell_text(Some(stand)),
                    pressed.error.as_deref().unwrap_or("桥插件没有说明原因")
                ),
            });
        }
    }
    let deadline = io.now() + options.timeout_ms.unwrap_or(JUMP_TIMEOUT_MS) as f64;
    let poll_ms = options.poll_ms.unwrap_or(JUMP_POLL_MS).max(1);
    let mut position: Position = before;
    let mut stable = 0u32;
    while io.now() < deadline {
        let state = position.state.clone().unwrap_or_default();
        let moving = position.moving;
        // 149: a touch jump may land on a step stone and continue. Do not stop at that
        // intermediate cell; wait for the exported final landing.
        if !moving && state != "Event" && state != "ChangeMap" && position.cell == Some(jump.land) {
            stable += 1;
            if stable >= 2 {
                break;
            }
        } else {
            stable = 0;
        }
        io.sleep(poll_ms, cancel).await?;
        position = client.pos().await?;
    }
    if position.cell == Some(jump.land) {
        return Ok(JumpOutcome::Landed {
            map_id: position.map.unwrap_or(map_id),
            cell: jump.land,
            from: stand,
            detail: format!(
                "用跳石从 {} 到 {}",
                cell_text(Some(stand)),
                cell_text(Some(jump.land))
            ),
        });
    }
    Ok(JumpOutcome::Failed {
        map_id: Some(position.map.unwrap_or(map_id)),
        cell: position.cell,
        reason: JumpFailureReason::WrongLanding,
        detail: match position.cell {
            None => format!("跳石 {} 之后没读到位置", jump_text(jump)),
            Some(cell) => format!(
                "跳石 {} 之后停在 {},不是落点 {}",
                jump_text(jump),
                cell_text(Some(cell)),
                cell_text(Some(jump.land))
            ),
        },
    })
}

/// Take a lift or platform: face `direction`, press confirm, then wait for the map id to
/// change. The map id is the only arrival signal (257 → 634, 635 → 260); the platform animates
/// first, so one position read right after the key is not enough (task 71).
pub async fn ride_at(
    io: &dyn GameIO,
    cancel: &CancellationToken,
    from: Cell,
    direction: &str,
    wait_ms: Option<u64>,
) -> Result<RideOutcome, MoveError> {
    let client = create_game_client(io, cancel);
    let start = client.pos().await?;
    let start_map = start.map;
    let Some(start_map) = start_map else {
        return Ok(RideOutcome {
            kind: RideKind::Failed,
            map_id: None,
            cell: start.cell,
            detail: "读不到当前地图,没坐电梯".to_owned(),
        });
    };
    if start.cell != Some(from) {
        return Ok(RideOutcome {
            kind: RideKind::Failed,
            map_id: Some(start_map),
            cell: start.cell,
            detail: format!(
                "不在电梯格 {}(现在在 {}),没坐",
                cell_text(Some(from)),
                cell_text(start.cell)
            ),
        });
    }
    let pressed = client
        .keys(
            &[format!("{direction}:60"), "Enter".to_owned()],
            Some(KeysOptions {
                gap: Some(250),
                via: None,
            }),
        )
        .await?;
    if !pressed.ok {
        return Ok(RideOutcome {
            kind: RideKind::Failed,
            map_id: Some(start_map),
            cell: start.cell,
            detail: format!(
                "没按成:{}",
                pressed.error.as_deref().unwrap_or("桥插件没有说明原因")
            ),
        });
    }
    let deadline = io.now() + wait_ms.unwrap_or(LIFT_WAIT_MS) as f64;
    let mut position = client.pos().await?;
    while io.now() < deadline {
        if position.map.is_some_and(|map| map != start_map) {
            client.wait(Some(30_000), Some(40_000)).await?;
            let settled = client.pos().await?;
            let final_map = settled.map.or(position.map).unwrap_or(start_map);
            let final_cell = settled.cell.or(position.cell);
            return Ok(RideOutcome {
                kind: RideKind::Rode,
                map_id: Some(final_map),
                cell: final_cell,
                detail: format!("坐了一趟到地图 {final_map},在 {}", cell_text(final_cell)),
            });
        }
        io.sleep(LIFT_POLL_MS, cancel).await?;
        position = client.pos().await?;
    }
    Ok(RideOutcome {
        kind: RideKind::Unchanged,
        map_id: position.map,
        cell: position.cell,
        detail: format!("按了{direction}的确认,地图号没变"),
    })
}

/// 134: active counter/collider cells read with the map's `kind: All` entities. A closed shop
/// counter is a collider, not a collision row (11-11, Beginner's Hall 31: (11,12)/(11,13)
/// sealed the only way into the chest room); the bridge names it "カウンター開閉".
pub fn counter_cells(session: &MoveSession, map_id: i64) -> Vec<Cell> {
    let entities = session
        .live_grids
        .get(&map_id)
        .map(|live| live.entities.as_slice())
        .unwrap_or(&[]);
    let mut found: Vec<Cell> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for entity in entities {
        if entity.active != Some(true) {
            continue;
        }
        let Some(cell) = entity.cell else {
            continue;
        };
        let kind = entity
            .kind
            .as_deref()
            .or(entity.class.as_deref())
            .unwrap_or("")
            .to_lowercase();
        let name = entity.name.as_deref().unwrap_or("").to_lowercase();
        if !(name.contains("カウンター") || name.contains("counter")) && !kind.contains("collider")
        {
            continue;
        }
        if seen.insert(cell_key(cell[0], cell[1])) {
            found.push(cell);
        }
    }
    found
}

fn manhattan(left: Cell, right: Cell) -> i64 {
    (left[0] - right[0]).abs() + (left[1] - right[1]).abs()
}

fn door_entity_matches(entity: &GameEntity, door: &DoorOpenerDoor) -> bool {
    if entity.active == Some(false) || entity.cell != Some(door.cell) {
        return false;
    }
    if let Some(id) = entity.id {
        return id == door.entity_id;
    }
    entity.name.is_none() || entity.name.as_deref() == Some(door.name.as_str())
}

fn unique_npc_door_openers(openers: &[NpcDoorOpener]) -> Vec<NpcDoorOpener> {
    let mut order: Vec<String> = Vec::new();
    let mut groups: HashMap<String, Vec<&NpcDoorOpener>> = HashMap::new();
    for opener in openers {
        let key = format!(
            "{}:{}",
            opener.door.entity_id,
            cell_key(opener.door.cell[0], opener.door.cell[1])
        );
        if !groups.contains_key(&key) {
            order.push(key.clone());
        }
        groups.entry(key).or_default().push(opener);
    }
    let mut unique = Vec::new();
    for key in order {
        let Some(group) = groups.get(&key) else {
            continue;
        };
        let Some(first) = group.first().copied() else {
            continue;
        };
        let agrees = group.iter().all(|entry| {
            entry.npc.entity_id == first.npc.entity_id
                && entry.script_id == first.script_id
                && entry.choice_index == first.choice_index
                && entry.choice_count == first.choice_count
        });
        if agrees {
            unique.push(first.clone());
        }
    }
    unique
}

fn grid_with_open_doors(
    base: &LayeredGrid,
    here: Cell,
    open_doors: &HashSet<String>,
) -> LayeredGrid {
    let mut by_row: HashMap<i64, HashSet<i64>> = HashMap::new();
    for key in open_doors {
        let Some((x_text, y_text)) = key.split_once(',') else {
            continue;
        };
        let (Ok(x), Ok(y)) = (x_text.parse::<i64>(), y_text.parse::<i64>()) else {
            continue;
        };
        by_row.entry(y).or_default().insert(x);
    }
    let mut heights = ffpr_data::OrderedMap::new();
    for (z, rows) in base.heights.iter() {
        let mapped: Vec<String> = rows
            .iter()
            .enumerate()
            .map(|(y, row)| {
                let Some(cols) = by_row.get(&(y as i64)) else {
                    return row.clone();
                };
                row.chars()
                    .enumerate()
                    .map(|(x, ch)| if cols.contains(&(x as i64)) { '0' } else { ch })
                    .collect()
            })
            .collect();
        heights.insert(*z, mapped);
    }
    let blocked: HashSet<String> = base
        .blocked
        .iter()
        .filter(|key| !open_doors.contains(*key))
        .cloned()
        .collect();
    let mut grid = base.clone();
    grid.center = here;
    grid.heights = heights;
    grid.blocked = blocked;
    grid
}

fn cuts_excluding_doors(
    cuts: &HashMap<i32, HashSet<String>>,
    open_doors: &HashSet<String>,
) -> HashMap<i32, HashSet<String>> {
    let mut filtered = HashMap::new();
    for (layer, edges) in cuts {
        let mut kept = HashSet::new();
        for edge in edges {
            let to_key = edge.find('>').map(|arrow| &edge[arrow + 1..]).unwrap_or("");
            if !open_doors.contains(to_key) {
                kept.insert(edge.clone());
            }
        }
        if !kept.is_empty() {
            filtered.insert(*layer, kept);
        }
    }
    filtered
}

fn collision_json(collision: &Collision) -> serde_json::Value {
    serde_json::json!({
        "name": collision.name,
        "searchLayer": collision.search_layer,
        "playerCell": collision.player_cell,
        "layers": collision.layers.iter().map(|layer| serde_json::json!({
            "name": layer.name,
            "rows": layer.rows,
        })).collect::<Vec<_>>(),
    })
}

async fn blocking_npc_door_opener(
    options: &OpenNpcDoorOptions<'_>,
) -> Result<Option<NpcDoorOpener>, NavigateError> {
    let openers = unique_npc_door_openers(&npc_door_openers_for_map(options.data, options.map_id));
    if openers.is_empty() {
        return Ok(None);
    }
    let guard = options.session.lock().await;
    let session: &MoveSession = &guard;
    let Some(live) = session.live_grids.get(&options.map_id) else {
        return Ok(None);
    };
    let active_untried: Vec<NpcDoorOpener> = openers
        .into_iter()
        .filter(|opener| {
            let key = cell_key(opener.door.cell[0], opener.door.cell[1]);
            let tried = options.tried.as_ref().is_some_and(|set| set.contains(&key));
            !tried
                && live
                    .entities
                    .iter()
                    .any(|entity| door_entity_matches(entity, &opener.door))
        })
        .collect();
    if active_untried.is_empty() {
        return Ok(None);
    }
    let base_grid = match &live.grid {
        Some(grid) => Some(grid.clone()),
        None => match &live.collision {
            Some(collision) => {
                let value = collision_json(collision);
                layered_grid(&value, &[], &[], &[], &[], &HashSet::new())
                    .map_err(MoveError::from)?
            }
            None => None,
        },
    };
    let Some(base_grid) = base_grid else {
        return Ok(None);
    };
    let mut opener_by_cell: HashMap<String, NpcDoorOpener> = HashMap::new();
    for opener in active_untried {
        let key = cell_key(opener.door.cell[0], opener.door.cell[1]);
        opener_by_cell.entry(key).or_insert(opener);
    }
    let open_keys: HashSet<String> = opener_by_cell.keys().cloned().collect();
    let unblocked = grid_with_open_doors(&base_grid, options.here, &open_keys);
    let cuts = cuts_excluding_doors(&layered_cuts(session, options.map_id), &open_keys);
    let route = layered_route_avoiding(&unblocked, options.goal, &HashSet::new(), &cuts)
        .map_err(MoveError::from)?;
    let Some(last) = route.path.last() else {
        return Ok(None);
    };
    let end: Cell = [last[0], last[1]];
    let reaches_goal = end == options.goal;
    let improves_closest = options
        .closest
        .is_some_and(|closest| manhattan(end, options.goal) < manhattan(closest, options.goal));
    if !reaches_goal && !improves_closest {
        return Ok(None);
    }
    for node in &route.path {
        if let Some(hit) = opener_by_cell.get(&cell_key(node[0], node[1])) {
            return Ok(Some(hit.clone()));
        }
    }
    Ok(None)
}

async fn read_live_entities(
    io: &dyn GameIO,
    cancel: &CancellationToken,
    fallback: &[GameEntity],
) -> Vec<GameEntity> {
    match create_game_client(io, cancel)
        .entities("All", Some(600))
        .await
    {
        Ok(reply) => reply.entities,
        Err(_) => fallback.to_vec(),
    }
}

async fn is_door_still_active(
    io: &dyn GameIO,
    cancel: &CancellationToken,
    door: &DoorOpenerDoor,
) -> bool {
    match create_game_client(io, cancel)
        .entities("All", Some(600))
        .await
    {
        Ok(reply) => reply
            .entities
            .iter()
            .any(|entity| door_entity_matches(entity, door)),
        Err(_) => true,
    }
}

fn npc_door_summary(map_id: i64, opener: &NpcDoorOpener, choice_text: Option<&str>) -> String {
    let head = format!(
        "开地图 {} 门「{}」{}：与 {}（实体 {}，{}）对话",
        map_id,
        opener.door.name,
        cell_text(Some(opener.door.cell)),
        opener.npc.name,
        opener.npc.entity_id,
        cell_text(Some(opener.npc.cell))
    );
    if let (Some(choice_index), Some(choice_text)) = (opener.choice_index, choice_text) {
        return format!(
            "{head}，按脚本 {} 选第 {choice_index} 项「{choice_text}」",
            opener.script_name
        );
    }
    format!("{head}（脚本 {}，无选项）", opener.script_name)
}

fn say_line(say: &Option<SayHook<'_>>, line: String) {
    if let Some(say) = say {
        say.call(&line);
    }
}

async fn call_page_story(
    io: &dyn GameIO,
    cancel: &CancellationToken,
    story: Option<&StoryHook<'_>>,
) -> Result<StoryOutcome, NavigateError> {
    match story {
        Some(hook) => hook.call().await,
        None => advance_story(io, AdvanceStoryOptions::default(), cancel)
            .await
            .map_err(NavigateError::from),
    }
}

async fn finish_npc_door_choice(
    io: &dyn GameIO,
    cancel: &CancellationToken,
    opener: &NpcDoorOpener,
    choice: &StoryChoice,
    options: &OpenNpcDoorOptions<'_>,
) -> Result<OpenNpcDoorResult, NavigateError> {
    let options_text = if choice.options.is_empty() {
        "(空)".to_owned()
    } else {
        choice.options.join("、")
    };
    let Some(choice_index) = opener.choice_index else {
        let detail = format!(
            "找 {}（实体 {}）开门「{}」{} 时脚本 {} 没有选项，却出现选项（{options_text}），停下",
            opener.npc.name,
            opener.npc.entity_id,
            opener.door.name,
            cell_text(Some(opener.door.cell)),
            opener.script_name
        );
        say_line(&options.say, format!("  {detail}"));
        return Ok(OpenNpcDoorResult::Interrupted {
            stop: "choice".to_owned(),
            detail,
            choice: Some(choice.clone()),
        });
    };
    if (opener
        .choice_count
        .is_some_and(|count| count != choice.options.len() as i64))
        || choice_index < 0
        || choice_index >= choice.options.len() as i64
    {
        let expected = opener
            .choice_count
            .map(|count| count.to_string())
            .unwrap_or_else(|| "?".to_owned());
        let detail = format!(
            "找 {}（实体 {}）开门「{}」{} 时选项个数与脚本 {} 对不上（脚本预期 {expected} 项，实际 {} 项：{options_text}），停下",
            opener.npc.name,
            opener.npc.entity_id,
            opener.door.name,
            cell_text(Some(opener.door.cell)),
            opener.script_name,
            choice.options.len()
        );
        say_line(&options.say, format!("  {detail}"));
        return Ok(OpenNpcDoorResult::Interrupted {
            stop: "choice".to_owned(),
            detail,
            choice: Some(choice.clone()),
        });
    }
    let chosen: ChoiceResult = match &options.choose {
        Some(choose) => match choose.call(choice_index).await {
            Ok(chosen) => chosen,
            Err(error) => {
                let detail = format!(
                    "找 {} 开门「{}」按数据选第 {choice_index} 项失败：{error}",
                    opener.npc.name, opener.door.name
                );
                say_line(&options.say, format!("  {detail}"));
                return Ok(OpenNpcDoorResult::Interrupted {
                    stop: "choice".to_owned(),
                    detail,
                    choice: Some(choice.clone()),
                });
            }
        },
        None => match choose_option(io, choice_index, cancel).await {
            Ok(chosen) => chosen,
            Err(error) => {
                let detail = format!(
                    "找 {} 开门「{}」按数据选第 {choice_index} 项失败：{error}",
                    opener.npc.name, opener.door.name
                );
                say_line(&options.say, format!("  {detail}"));
                return Ok(OpenNpcDoorResult::Interrupted {
                    stop: "choice".to_owned(),
                    detail,
                    choice: Some(choice.clone()),
                });
            }
        },
    };
    let detail = npc_door_summary(options.map_id, opener, Some(&chosen.option));
    say_line(&options.say, format!("  {detail}"));
    let after = call_page_story(io, cancel, options.story.as_ref()).await?;
    if let StoryOutcome::Choice { choice, .. } = &after {
        let second_options = if choice.options.is_empty() {
            "(空)".to_owned()
        } else {
            choice.options.join("、")
        };
        let second_detail = format!("{detail}；之后又出现选项（{second_options}），停下");
        say_line(&options.say, format!("  {second_detail}"));
        return Ok(OpenNpcDoorResult::Interrupted {
            stop: "choice".to_owned(),
            detail: second_detail,
            choice: Some(choice.clone()),
        });
    }
    let after_stop = after.stop();
    if after_stop != "free" {
        return Ok(OpenNpcDoorResult::Interrupted {
            stop: after_stop.to_owned(),
            detail: format!("{detail}；后续对话停在 {after_stop}"),
            choice: None,
        });
    }
    // A newly hidden counter/door can keep keys briefly while animating; let it settle before replan.
    io.sleep(350, cancel).await?;
    {
        let mut guard = options.session.lock().await;
        clear_blocked_steps(&mut guard, Some(options.map_id));
    }
    Ok(OpenNpcDoorResult::Opened {
        door: opener.door.cell,
        detail: detail.clone(),
        event: NpcDoorOpenedEvent {
            map_id: options.map_id,
            door: opener.door.clone(),
            npc: NpcDoorNpc {
                entity_id: opener.npc.entity_id,
                cell: opener.npc.cell,
                name: opener.npc.name.clone(),
            },
            script_name: opener.script_name.clone(),
            choice_index: Some(choice_index),
            choice_text: Some(chosen.option),
            detail,
        },
    })
}

/// 12-13 (task 107, live FF5 map 31 Beginner's Hall): when a route is blocked by a solid door
/// whose unique same-map NPC opener is known from script data, talk to that NPC (reusing
/// `skills/interact`'s `RelayInteraction` stand-cell and `faceAndConfirm` logic) and select the
/// script-derived option instead of pressing the counter blindly. Unexpected or mismatched choices
/// are handed back unanswered.
pub async fn open_npc_door_block(
    io: &dyn GameIO,
    cancel: &CancellationToken,
    options: OpenNpcDoorOptions<'_>,
) -> Result<OpenNpcDoorResult, NavigateError> {
    let Some(opener) = blocking_npc_door_opener(&options).await? else {
        return Ok(OpenNpcDoorResult::None);
    };

    // Mark every door cell opened by this NPC script as tried so each door is attempted once per
    // move and the legacy counter-press fallback does not press these doors afterwards.
    for row in npc_door_openers_for_map(options.data, options.map_id) {
        if row.npc.entity_id == opener.npc.entity_id
            && row.script_id == opener.script_id
            && let Some(tried) = &options.tried
        {
            tried.insert(cell_key(row.door.cell[0], row.door.cell[1]));
        }
    }
    if let Some(tried) = &options.tried {
        tried.insert(cell_key(opener.door.cell[0], opener.door.cell[1]));
    }

    let fallback = {
        let guard = options.session.lock().await;
        guard
            .live_grids
            .get(&options.map_id)
            .map(|live| live.entities.clone())
            .unwrap_or_default()
    };
    let live_entities = read_live_entities(io, cancel, &fallback).await;
    let exits: HashSet<String> = options
        .data
        .exits
        .iter()
        .filter(|exit| exit.map_id == options.map_id)
        .map(|exit| cell_key(exit.exit.cell[0], exit.exit.cell[1]))
        .collect();
    let candidates = stand_candidates(
        opener.npc.cell,
        options.here,
        &live_entities,
        InteractApproach::Adjacent,
        opener.npc.accept_action_direction,
        &exits,
    );
    let mut current_here = options.here;

    for candidate in &candidates {
        if candidate.spot != current_here {
            let Some(walk_to) = &options.walk_to else {
                continue;
            };
            if !walk_to.call(candidate.spot).await? {
                continue;
            }
            current_here = candidate.spot;
        }
        let facing = candidate
            .facing
            .map(|facing| facing.to_string())
            .unwrap_or_else(|| "原方向".to_owned());
        say_line(
            &options.say,
            format!(
                "  被门「{}」{} 挡住，按数据找 {}（实体 {}，{}，脚本 {}）对话（{} {}朝{}）",
                opener.door.name,
                cell_text(Some(opener.door.cell)),
                opener.npc.name,
                opener.npc.entity_id,
                cell_text(Some(opener.npc.cell)),
                opener.script_name,
                cell_text(Some(candidate.spot)),
                candidate.note,
                facing
            ),
        );

        for attempt in 1..=2 {
            if attempt == 1 && candidate.facing.is_some() {
                let Some(facing) = candidate.facing else {
                    break;
                };
                let faced =
                    face_and_confirm(io, facing, FaceAndConfirmOptions::default(), cancel).await?;
                if matches!(faced, FaceAndConfirmResult::Failed { .. }) {
                    break;
                }
            } else if attempt == 2 {
                let again = confirm_again(io, cancel).await?;
                if again.kind == ConfirmAgainKind::Failed {
                    break;
                }
            } else {
                let pressed = press_confirm(io, cancel).await?;
                if !pressed.ok {
                    break;
                }
                io.sleep(CONFIRM_AFTER_MS, cancel).await?;
            }

            let outcome = call_page_story(io, cancel, options.story.as_ref()).await?;
            if let StoryOutcome::Choice { choice, .. } = &outcome {
                return finish_npc_door_choice(io, cancel, &opener, choice, &options).await;
            }
            if outcome.stop() != "free" {
                return Ok(OpenNpcDoorResult::Interrupted {
                    stop: outcome.stop().to_owned(),
                    detail: format!(
                        "找 {}（实体 {}）开门「{}」时对话停在 {}",
                        opener.npc.name,
                        opener.npc.entity_id,
                        opener.door.name,
                        outcome.stop()
                    ),
                    choice: None,
                });
            }
            if outcome.pages() > 0 || !is_door_still_active(io, cancel, &opener.door).await {
                let detail = npc_door_summary(options.map_id, &opener, None);
                say_line(&options.say, format!("  {detail}"));
                io.sleep(350, cancel).await?;
                {
                    let mut guard = options.session.lock().await;
                    clear_blocked_steps(&mut guard, Some(options.map_id));
                }
                return Ok(OpenNpcDoorResult::Opened {
                    door: opener.door.cell,
                    detail: detail.clone(),
                    event: NpcDoorOpenedEvent {
                        map_id: options.map_id,
                        door: opener.door.clone(),
                        npc: NpcDoorNpc {
                            entity_id: opener.npc.entity_id,
                            cell: opener.npc.cell,
                            name: opener.npc.name.clone(),
                        },
                        script_name: opener.script_name.clone(),
                        choice_index: None,
                        choice_text: None,
                        detail,
                    },
                });
            }
        }
    }

    let detail = format!(
        "门「{}」{} 的开门 NPC {}（实体 {}，{}）没有能对话的站位",
        opener.door.name,
        cell_text(Some(opener.door.cell)),
        opener.npc.name,
        opener.npc.entity_id,
        cell_text(Some(opener.npc.cell))
    );
    say_line(&options.say, format!("  {detail}"));
    Ok(OpenNpcDoorResult::Failed {
        door: opener.door.cell,
        detail,
    })
}

/// 134: walk to a closed counter and press it when no route reaches the goal. 11-11,
/// Beginner's Hall 31: the two `カウンター開閉` colliders at (11,12)/(11,13) are not in the
/// collision rows, so the party could not reach the chest room. The manual run got through
/// after standing at (10,12) and pressing Right+Enter; this repeats that input and replans.
///
/// `walk_to` is supplied by navigate and must not re-enter this function, which is the guard
/// against recursion the old state flag provided.
pub async fn open_counter_block(
    io: &dyn GameIO,
    cancel: &CancellationToken,
    options: OpenCounterOptions<'_>,
) -> Result<Option<Cell>, NavigateError> {
    let mut counters: Vec<Cell> = {
        let guard = options.session.lock().await;
        let session: &MoveSession = &guard;
        counter_cells(session, options.map_id)
    };
    counters.retain(|cell| {
        let key = cell_key(cell[0], cell[1]);
        options.tried.as_ref().is_none_or(|set| !set.contains(&key))
    });
    counters.sort_by(|left, right| {
        manhattan(*left, options.goal).cmp(&manhattan(*right, options.goal))
    });
    if counters.is_empty() {
        return Ok(None);
    }
    let client = create_game_client(io, cancel);
    for counter in counters {
        if let Some(tried) = &options.tried {
            tried.insert(cell_key(counter[0], counter[1]));
        }
        let mut spots: Vec<(Cell, &'static str)> = FACING
            .iter()
            .map(|(dx, dy, direction)| ([counter[0] - dx, counter[1] - dy], *direction))
            .collect();
        spots.sort_by(|left, right| {
            manhattan(left.0, options.here).cmp(&manhattan(right.0, options.here))
        });
        for (spot, direction) in spots {
            if spot != options.here {
                let Some(walk_to) = &options.walk_to else {
                    continue;
                };
                let planned = {
                    let mut guard = options.session.lock().await;
                    let mut move_options = MoveOptions::new(options.data);
                    move_options.session = Some(&mut guard);
                    plan_cell(io, cancel, spot, move_options).await?
                };
                let ok = match &planned {
                    MoveResult::Planned(planned) => {
                        planned.complete && planned.cells.last().copied() == Some(spot)
                    }
                    _ => false,
                };
                if !ok {
                    continue;
                }
                if !walk_to.call(spot).await? {
                    continue;
                }
            }
            let pressed = client
                .keys(
                    &[format!("{direction}:60"), "Enter".to_owned()],
                    Some(KeysOptions {
                        gap: Some(250),
                        via: None,
                    }),
                )
                .await?;
            if !pressed.ok {
                continue;
            }
            // A just-opened counter may keep the keys for a moment; let the game settle first.
            io.sleep(350, cancel).await?;
            // The next plan rereads live collision, so a stale wall into the counter is not kept as
            // an atlas-like truth; only this move's directed cuts are reused.
            say_line(
                &options.say,
                format!(
                    "  被柜台挡住,在 {} 面朝{direction}按了确认,重新规划",
                    cell_text(Some(spot))
                ),
            );
            return Ok(Some(counter));
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use ffpr_data::{JumpFacing, JumpKind, MapJump};
    use tokio_util::sync::CancellationToken;

    use super::{
        JumpFailureReason, JumpOutcome, RideKind, TakeJumpOptions, jump_on_path, ride_at, take_jump,
    };
    use crate::move_::types::{MoveStep, MoveStepKind};
    use crate::testing::walk_io::FakeWalkIO;

    fn jump() -> MapJump {
        MapJump {
            cell: [2, 0],
            kind: JumpKind::Touch,
            facing: JumpFacing::Right,
            land: [3, 1],
            script: "test-jump".to_owned(),
        }
    }

    #[test]
    fn jump_on_path_recognizes_a_step_jump_from_its_stand_and_trigger_cells() {
        let mut stone = jump();
        stone.kind = JumpKind::Step;
        stone.land = [3, 0];
        for from in [[1, 0], [2, 0]] {
            let steps = vec![
                MoveStep {
                    cell: from,
                    layer: Some(0),
                    kind: MoveStepKind::Walk,
                },
                MoveStep {
                    cell: [3, 0],
                    layer: Some(0),
                    kind: MoveStepKind::Jump,
                },
            ];
            let found = jump_on_path(&steps, std::slice::from_ref(&stone)).expect("jump on path");
            assert_eq!(found.index, 0);
            assert_eq!(found.jump, stone);
        }
    }

    #[tokio::test]
    async fn a_touch_jump_turns_confirms_and_waits_for_the_exported_landing() {
        let cancel = CancellationToken::new();
        let io = FakeWalkIO::new();
        io.edit(|state| state.cell = [1, 0]);
        io.set_on_keys(|keys, state| {
            if keys.iter().any(|key| key == "Enter") {
                state.cell = [3, 1];
            }
        });

        let outcome = take_jump(&io, &cancel, &jump(), TakeJumpOptions::default())
            .await
            .expect("take_jump");

        let JumpOutcome::Landed { cell, .. } = outcome else {
            panic!("expected landed, got {outcome:?}");
        };
        assert_eq!(cell, [3, 1]);
        assert_eq!(
            io.keys()[0],
            vec!["Right:60".to_owned(), "Enter".to_owned()]
        );
    }

    #[tokio::test]
    async fn a_step_stone_needs_no_key_and_still_waits_for_the_scripts_landing() {
        let cancel = CancellationToken::new();
        let io = FakeWalkIO::new();
        io.edit(|state| state.cell = [1, 0]);
        let reads = Arc::new(AtomicUsize::new(0));
        let reads_for_pos = reads.clone();
        io.set_on_pos(move |state| {
            let read = reads_for_pos.fetch_add(1, Ordering::SeqCst) + 1;
            if read >= 3 {
                state.cell = [3, 0];
            }
        });
        let mut stone = jump();
        stone.cell = [1, 0];
        stone.kind = JumpKind::Step;
        stone.land = [3, 0];

        let outcome = take_jump(&io, &cancel, &stone, TakeJumpOptions::default())
            .await
            .expect("take_jump");

        assert_eq!(outcome.kind(), "landed");
        assert!(io.keys().is_empty());
        assert_eq!(outcome.cell(), Some([3, 0]));
    }

    #[tokio::test]
    async fn a_jump_used_from_the_wrong_cell_fails_without_pressing_anything() {
        let cancel = CancellationToken::new();
        let io = FakeWalkIO::new();
        io.edit(|state| state.cell = [0, 0]);

        let outcome = take_jump(&io, &cancel, &jump(), TakeJumpOptions::default())
            .await
            .expect("take_jump");

        let JumpOutcome::Failed { reason, .. } = outcome else {
            panic!("expected failed, got {outcome:?}");
        };
        assert_eq!(reason, JumpFailureReason::NotAtStand);
        assert!(io.keys().is_empty());
    }

    #[tokio::test]
    async fn a_jump_that_stops_on_another_cell_reports_the_wrong_landing() {
        let cancel = CancellationToken::new();
        let io = FakeWalkIO::new();
        io.edit(|state| state.cell = [1, 0]);
        io.set_on_keys(|_keys, state| {
            state.cell = [2, 1];
        });

        let outcome = take_jump(
            &io,
            &cancel,
            &jump(),
            TakeJumpOptions {
                timeout_ms: Some(300),
                poll_ms: Some(50),
            },
        )
        .await
        .expect("take_jump");

        let JumpOutcome::Failed { reason, cell, .. } = outcome else {
            panic!("expected failed, got {outcome:?}");
        };
        assert_eq!(reason, JumpFailureReason::WrongLanding);
        assert_eq!(cell, Some([2, 1]));
    }

    #[tokio::test]
    async fn ride_at_presses_confirm_on_the_lift_cell_and_waits_for_the_real_map_change() {
        let cancel = CancellationToken::new();
        let io = FakeWalkIO::new();
        io.edit(|state| state.cell = [0, 0]);
        io.set_on_keys(|keys, state| {
            if keys.iter().any(|key| key == "Enter") {
                state.map_id = 101;
                state.cell = [5, 5];
            }
        });

        let outcome = ride_at(&io, &cancel, [0, 0], "Up", None)
            .await
            .expect("ride_at");

        assert_eq!(outcome.kind, RideKind::Rode);
        assert_eq!(outcome.map_id, Some(101));
        assert_eq!(outcome.cell, Some([5, 5]));
        assert_eq!(io.keys()[0], vec!["Up:60".to_owned(), "Enter".to_owned()]);
    }

    #[tokio::test]
    async fn ride_at_refuses_to_press_from_another_cell() {
        let cancel = CancellationToken::new();
        let io = FakeWalkIO::new();
        io.edit(|state| state.cell = [1, 1]);

        let outcome = ride_at(&io, &cancel, [0, 0], "Up", None)
            .await
            .expect("ride_at");

        assert_eq!(outcome.kind, RideKind::Failed);
        assert!(io.keys().is_empty());
    }
}
