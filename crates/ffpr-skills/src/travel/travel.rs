//! Cross-map travel execution (docs/game-split.md §1 `travelMaxHops`/`travelMaxMinutes`, §2.2
//! `goCell`/`planTravelOptions`, §3.2 `travelToMap`, §4 `skills/travel/travel` and §5 task H).
//! The route comes from `graph.findMapPath` (data only); this module executes it, boards and
//! sails vehicles, and keeps failed exits and observed landings in this trip only.
//! 10-27, the Fire-Powered Ship: a multi-map maze is searched by code, never remembered by the
//! model (old T:3).
//!
//! Corresponds to TypeScript `src/skills/travel/travel.ts`.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use ffpr_data::shared::{Env, format_js_number, js_round};
use ffpr_data::{
    Cell, CellGrid, CellValue, FlagState, GameData, GameMapFile, TransportKind, WorldMode,
    load_vehicle_mount_events, map_layer_at,
};
use ffpr_io::{GameIO, GameIoError, KeysOptions, Position, create_game_client};
use serde::Serialize;
use tokio_util::sync::CancellationToken;

use super::doors::{DoorOpenResult, open_door_beside};
use super::events::attribute_cell_events;
use super::gimmicks::take_ride;
use super::graph::{
    MapPathOptions, MapPathResult, MapWorld, StaticReach, create_graph_cache, exit_edge_key,
    find_map_path, is_world_map, map_edge_key, map_world, script_edge_key, static_reach,
    world_mode_of_transport,
};
use super::types::{
    Boarding, DEFAULT_TRAVEL_LIMITS, DEFAULT_TRAVEL_MAX_STORY_REDIRECTS, DismountOutcome, HopKind,
    LandFailureReason, LandOutcome, MapHop, ObservedLanding, TravelBlocked, TravelBlockedReason,
    TravelError, TravelHop, TravelLimits, TravelOptions, TravelResult, TravelResultKind,
    TravelStop, TravelToCellOptions, TravelWalk, VehicleTable,
};
use super::vehicles::{
    boarding_candidate, current_transport_mode, dismount, flying, landing_spots, read_vehicles,
    ride_state, route_world_modes, ship_approach, vehicle_mode_text, vehicle_world_mode,
    world_ride,
};
use crate::battle::fight::{RegularOptions, regular};
use crate::interact::{
    InteractApproach, InteractOptions, InteractResult, InteractionKind, InteractionTarget,
    NavigateOverrides, interact_at, rebind_fight, rebind_say, rebind_story,
};
use crate::move_::{
    BattleStepResult, FightHook, MAP_STORY_LOADING_WAIT_MS, MoveBudget, MoveMode, MoveSession,
    NavigateError, NavigateOptions, NavigateResult, ReadPositionOptions, ReadPositionResult,
    RideKind, SayHook, SettleMapStoryOptions, SettleMapStoryOutcome, StoryHook,
    create_move_session, is_free_position, is_loading_position, navigate, read_position,
    settle_map_story, wait_loading_position,
};
use crate::story::{AdvanceStoryOptions, StoryChoice, advance_story};

/// A stepped-on exit reports the old map while the screen fades (old task 168 follow-up).
pub const EXIT_WAIT_MS: u64 = 3_000;
pub const EXIT_POLL_MS: u64 = 150;
const LANDING_LAYER_TRIES: usize = 2;
const LANDING_LAYER_WAIT_MS: u64 = 200;
const RIDE_WAIT_MS: u64 = 2_000;
const RIDE_POLL_MS: u64 = 200;
const LANDING_TIMEOUT_MS: u64 = 4_000;
const LANDING_POLL_MS: u64 = 300;
const LANDING_TRIES: usize = 4;

/// State of one travel trip across mid-walk story redirects (`TripStoryTracker`).
#[derive(Debug, Clone, PartialEq)]
pub struct TripStoryTracker {
    pub paused_ms: f64,
    pub story_map_stops: i64,
    pub max_story_redirects: i64,
}

/// Only stops this helper reports: a missing/unreadable ride or an unrepresentable list.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum EntryTransportStop {
    #[serde(rename_all = "camelCase")]
    Vehicle {
        mode: Option<WorldMode>,
        detail: String,
    },
    #[serde(rename_all = "camelCase")]
    VehicleState { detail: String },
}

impl EntryTransportStop {
    pub fn detail(&self) -> &str {
        match self {
            Self::Vehicle { detail, .. } | Self::VehicleState { detail } => detail,
        }
    }
}

impl From<EntryTransportStop> for TravelStop {
    fn from(stop: EntryTransportStop) -> Self {
        match stop {
            EntryTransportStop::Vehicle { mode, detail } => Self::Vehicle { mode, detail },
            EntryTransportStop::VehicleState { detail } => Self::VehicleState { detail },
        }
    }
}

/// Result of settling an unexpected non-free map change during travel.
#[derive(Debug, Clone, PartialEq)]
pub enum TravelStoryChangeOutcome {
    NotStory {
        position: Position,
    },
    Settled {
        position: Position,
    },
    BattleFailed {
        detail: String,
    },
    StoryStop {
        state: String,
        detail: String,
        choice: Option<StoryChoice>,
    },
}

struct ResolvedTravelLimits {
    max_hops: i64,
    max_minutes: f64,
    max_story_redirects: i64,
}

/// Resolves the mid-walk story redirect limit (`resolveStoryRedirectLimit`).
pub fn resolve_story_redirect_limit(limits: Option<&TravelLimits>) -> i64 {
    let raw = limits
        .and_then(|limits| limits.max_story_redirects)
        .unwrap_or(DEFAULT_TRAVEL_MAX_STORY_REDIRECTS);
    raw.max(0)
}

fn limits_of(limits: Option<&TravelLimits>) -> ResolvedTravelLimits {
    let max_hops = limits
        .and_then(|limits| limits.max_hops)
        .unwrap_or(DEFAULT_TRAVEL_LIMITS.max_hops.unwrap_or(12))
        .max(1);
    let max_minutes = limits
        .and_then(|limits| limits.max_minutes)
        .filter(|value| value.is_finite())
        .unwrap_or(DEFAULT_TRAVEL_LIMITS.max_minutes.unwrap_or(10.0));
    let max_story_redirects = resolve_story_redirect_limit(limits);
    ResolvedTravelLimits {
        max_hops,
        max_minutes,
        max_story_redirects,
    }
}

fn same_cell(left: Option<Cell>, right: Option<Cell>) -> bool {
    matches!((left, right), (Some(a), Some(b)) if a == b)
}

fn cell_text(cell: Option<Cell>) -> String {
    match cell {
        None => "读不到格子".to_owned(),
        Some([x, y]) => format!("({x}, {y})"),
    }
}

fn map_label(map: Option<i64>) -> String {
    map.map_or_else(|| "未知".to_owned(), |map| map.to_string())
}

/// Wait for a stepped-on exit's real map change. A single read after the walk still shows the
/// old map during the fade, so require two consistent reads on the new map (old task 168).
async fn wait_for_map_change(
    io: &dyn GameIO,
    cancel: &CancellationToken,
    from_map: i64,
    initial: Position,
    max_ms: u64,
) -> Result<Position, TravelError> {
    let client = create_game_client(io, cancel);
    let mut last = initial;
    let mut stable = 0_i64;
    let deadline = io.now() + max_ms as f64;
    while io.now() < deadline {
        io.sleep(EXIT_POLL_MS, cancel).await?;
        let now = client.pos().await?;
        if now.map.is_some_and(|map| map != from_map) {
            let same = now.map == last.map && same_cell(now.cell, last.cell);
            stable = if same { stable + 1 } else { 0 };
            last = now.clone();
            if stable >= 1 {
                return Ok(now);
            }
        } else {
            stable = 0;
            last = now;
        }
    }
    Ok(last)
}

struct LandingRead {
    cell: Option<Cell>,
    layer: Option<i32>,
}

/// Whether a live collision reply is the map the caller just changed to.
fn collision_matches_map(file: &GameMapFile, collision: &ffpr_io::Collision) -> bool {
    if file.collision.len() != collision.layers.len() {
        return false;
    }
    file.collision.iter().enumerate().all(|(index, layer)| {
        let Some(live) = collision.layers.get(index) else {
            return false;
        };
        if live.name.as_deref() != Some(layer.name.as_str()) {
            return false;
        }
        if live.rows.len() != layer.rows.len() {
            return false;
        }
        live.rows
            .iter()
            .enumerate()
            .all(|(y, row)| layer.rows.get(y) == Some(row))
    })
}

/// The landing cell and floor after a map change. The bridge's `pos` can still report the old
/// map's cell for a moment while its map id already changed (11-24, map 192→193: the start
/// stayed at 192's exit (15,2), a wall island on 193, and `findMapPath` said no route). The
/// collision reply carries the player cell and the new map's rows; use it when the rows match
/// the map we arrived on, or when the cell is open on that map. A layer the reply cannot name
/// stays null instead of being invented (T:2086). The caller's fallback is the position it
/// already read.
async fn read_landing(
    io: &dyn GameIO,
    cancel: &CancellationToken,
    world_map: bool,
    file: Option<&GameMapFile>,
    fallback: Option<Cell>,
) -> Result<LandingRead, TravelError> {
    if world_map {
        return Ok(LandingRead {
            cell: fallback,
            layer: None,
        });
    }
    let client = create_game_client(io, cancel);
    for attempt in 0..LANDING_LAYER_TRIES {
        if let Ok(collision) = client.collision().await {
            let player = collision.player_cell;
            let same_map = file.is_some_and(|file| collision_matches_map(file, &collision));
            let open = match player {
                Some(cell) => {
                    same_map || file.is_some_and(|file| map_layer_at(file, cell).is_some())
                }
                None => false,
            };
            if !collision.layers.is_empty()
                && let Some(cell) = player
                && open
            {
                return Ok(LandingRead {
                    cell: Some(cell),
                    layer: collision
                        .search_layer
                        .and_then(|value| i32::try_from(value).ok()),
                });
            }
        }
        // A map still loading: the layer stays unknown and the next plan reads any height.
        if attempt + 1 < LANDING_LAYER_TRIES {
            io.sleep(LANDING_LAYER_WAIT_MS, cancel).await?;
        }
    }
    Ok(LandingRead {
        cell: fallback,
        layer: None,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ExitKind {
    Changed,
    Same,
    Interrupted,
    Unknown,
    Blocked,
    BattleFailed,
    Vehicle,
    Handoff,
    DoorFailed,
}

#[derive(Debug, Clone)]
struct ExitOutcome {
    kind: ExitKind,
    position: Option<Position>,
    detail: String,
    stop: Option<String>,
    choice: Option<StoryChoice>,
    handoff: Option<crate::interact::InteractHandoff>,
    /// True when navigate already settled an event-map cutscene before returning `map-changed`.
    by_story: bool,
}

impl ExitOutcome {
    fn new(kind: ExitKind, detail: impl Into<String>) -> Self {
        Self {
            kind,
            position: None,
            detail: detail.into(),
            stop: None,
            choice: None,
            handoff: None,
            by_story: false,
        }
    }

    fn with_position(mut self, position: Option<Position>) -> Self {
        self.position = position;
        self
    }

    fn with_story(mut self, by_story: bool) -> Self {
        self.by_story = by_story;
        self
    }

    fn with_stop(mut self, stop: String) -> Self {
        self.stop = Some(stop);
        self
    }

    fn with_choice(mut self, choice: Option<StoryChoice>) -> Self {
        self.choice = choice;
        self
    }

    fn with_handoff(mut self, handoff: crate::interact::InteractHandoff) -> Self {
        self.handoff = Some(handoff);
        self
    }
}

fn requested_mode(options: &TravelOptions<'_>, mode: Option<WorldMode>) -> Option<MoveMode> {
    match mode {
        Some(mode) => Some(match mode {
            WorldMode::Drake | WorldMode::Airship => MoveMode::Flying,
            WorldMode::Ship => MoveMode::Ship,
            _ => MoveMode::Walk,
        }),
        None => options.mode,
    }
}

fn nav_options<'a, 'b>(
    options: &'b TravelOptions<'a>,
    session: &'b mut MoveSession,
    say: &SayHook<'a>,
    mode: Option<WorldMode>,
    trip: Option<&TripStoryTracker>,
) -> NavigateOptions<'b>
where
    'a: 'b,
{
    let mut nav = NavigateOptions::new(options.data);
    nav.session = Some(session);
    nav.mode = requested_mode(options, mode);
    nav.battle = options.battle.clone();
    nav.save_slot = options.save_slot;
    nav.flee = options.flee;
    nav.fight = options.fight.as_ref().map(rebind_fight);
    nav.story = options.story.as_ref().map(rebind_story);
    nav.step_event_cells = options.step_event_cells.as_deref();
    if let Some(trip) = trip {
        nav.budget = Some(MoveBudget {
            story_map_limit: Some((trip.max_story_redirects - trip.story_map_stops).max(0)),
            ..Default::default()
        });
    }
    nav.say = Some(rebind_say(say));
    nav
}

/// The last few cells to a goal: a sea-only goal is sailed to; a land goal is reached by
/// docking beside it and stepping ashore (the step changes Ship to walk). Other goals walk.
/// Keeping this here (not in reachCell) preserves the caller's fight/boss hooks.
#[allow(clippy::too_many_arguments)]
pub async fn walk_to_terrain<'a>(
    io: &'a dyn GameIO,
    cancel: &'a CancellationToken,
    goal: Cell,
    options: &TravelOptions<'a>,
    session: &mut MoveSession,
    say: &SayHook<'a>,
    mut trip: Option<&mut TripStoryTracker>,
) -> Result<NavigateResult, TravelError> {
    let here = read_position(io, cancel, ReadPositionOptions::default()).await?;
    let (here_map, here_cell) = match here {
        ReadPositionResult::Ready { position } => (position.map, position.cell),
        ReadPositionResult::Unknown { .. } => (None, None),
    };
    let (Some(here_map), Some(here_cell)) = (here_map, here_cell) else {
        return walk_to(
            io,
            cancel,
            goal,
            options,
            session,
            say,
            None,
            trip.as_deref_mut(),
        )
        .await;
    };
    let world = map_world(options.data, &options.rides, &options.script_edges);
    if !is_world_map(&world, here_map) {
        return walk_to(
            io,
            cancel,
            goal,
            options,
            session,
            say,
            None,
            trip.as_deref_mut(),
        )
        .await;
    }
    let mode = current_transport_mode(io, cancel).await;
    if mode != Some(WorldMode::Ship) {
        return walk_to(
            io,
            cancel,
            goal,
            options,
            session,
            say,
            None,
            trip.as_deref_mut(),
        )
        .await;
    }
    let approach = ship_approach(&world, here_map, goal, here_cell);
    let Some(approach) = approach else {
        // A sea-only goal has no walk zone, so shipApproach cannot name a shore; sail to it.
        return walk_to(
            io,
            cancel,
            goal,
            options,
            session,
            say,
            Some(WorldMode::Ship),
            trip.as_deref_mut(),
        )
        .await;
    };
    if approach != here_cell {
        let sailed = walk_to(
            io,
            cancel,
            approach,
            options,
            session,
            say,
            Some(WorldMode::Ship),
            trip.as_deref_mut(),
        )
        .await?;
        if sailed.kind() != "arrived" {
            return Ok(sailed);
        }
    }
    walk_to(
        io,
        cancel,
        goal,
        options,
        session,
        say,
        Some(WorldMode::Walk),
        trip,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn walk_to<'a>(
    io: &'a dyn GameIO,
    cancel: &'a CancellationToken,
    goal: Cell,
    options: &TravelOptions<'a>,
    session: &mut MoveSession,
    say: &SayHook<'a>,
    mode: Option<WorldMode>,
    trip: Option<&mut TripStoryTracker>,
) -> Result<NavigateResult, TravelError> {
    let nav = nav_options(options, session, say, mode, trip.as_deref());
    let walked = match options.walk.as_ref() {
        Some(walk) => walk.call(io, cancel, goal, nav).await?,
        None => navigate(io, cancel, goal, nav).await?,
    };
    if let Some(trip) = trip {
        trip.paused_ms += walked.tally().story_paused_ms + walked.tally().fight_paused_ms;
        trip.story_map_stops += walked.tally().story_map_stops;
    }
    Ok(walked)
}

/// 11-24 live (task 99): settle loading, story dialogs and scripted battles when a walk seam
/// returned an unexpected non-free map change (e.g. map 578 `Map_40002` with Event/dialog).
/// Loading/story/battle time is accumulated on `trip.pausedMs`, and redirect count is bounded by
/// `trip.maxStoryRedirects`.
#[allow(clippy::too_many_arguments)]
pub async fn settle_travel_story_change<'a>(
    io: &'a dyn GameIO,
    cancel: &'a CancellationToken,
    options: &TravelOptions<'a>,
    say: &SayHook<'a>,
    from_map: i64,
    initial: Position,
    trip: &mut TripStoryTracker,
) -> Result<TravelStoryChangeOutcome, TravelError> {
    let mut pos = initial;
    if is_free_position(Some(&pos)) {
        return Ok(TravelStoryChangeOutcome::NotStory { position: pos });
    }
    if is_loading_position(Some(&pos)) {
        let loaded = wait_loading_position(io, cancel, Some(pos.clone()), None, None).await?;
        trip.paused_ms += loaded.elapsed_ms;
        if !loaded.ok || loaded.position.is_none() {
            let map_text = map_label(loaded.position.as_ref().and_then(|position| position.map));
            let seconds = format_js_number(js_round(MAP_STORY_LOADING_WAIT_MS as f64 / 1000.0));
            return Ok(TravelStoryChangeOutcome::StoryStop {
                state: "loading".to_owned(),
                detail: format!("换到地图 {map_text} 后画面载入超过 {seconds} 秒还没结束"),
                choice: None,
            });
        }
        let Some(position) = loaded.position else {
            return Ok(TravelStoryChangeOutcome::StoryStop {
                state: "loading".to_owned(),
                detail: format!(
                    "换到地图 未知 后画面载入超过 {} 秒还没结束",
                    format_js_number(js_round(MAP_STORY_LOADING_WAIT_MS as f64 / 1000.0))
                ),
                choice: None,
            });
        };
        pos = position;
        if is_free_position(Some(&pos)) && pos.map != Some(from_map) {
            return Ok(TravelStoryChangeOutcome::NotStory { position: pos });
        }
    }
    if trip.story_map_stops >= trip.max_story_redirects {
        return Ok(TravelStoryChangeOutcome::StoryStop {
            state: "story-map-limit".to_owned(),
            detail: format!(
                "这次出行里走路途中被剧情换图已经处理了 {} 次,到上限({} 次)了(现在在地图 {})",
                trip.story_map_stops,
                trip.max_story_redirects,
                map_label(pos.map)
            ),
            choice: None,
        });
    }
    trip.story_map_stops += 1;
    if is_free_position(Some(&pos)) && pos.map == Some(from_map) {
        return Ok(TravelStoryChangeOutcome::Settled { position: pos });
    }
    say.call(&format!(
        "  出行途中被剧情换到地图 {},先翻剧情(第 {}/{} 次)",
        map_label(pos.map),
        trip.story_map_stops,
        trip.max_story_redirects
    ));
    let fight_hook: FightHook<'_> = match &options.fight {
        Some(hook) => rebind_fight(hook),
        None => {
            let battle = options.battle.clone().unwrap_or_default();
            let save_slot = options.save_slot.unwrap_or(20);
            let flee = options.flee == Some(true);
            let say_for_fight = say.clone();
            FightHook::new(move || {
                let battle = battle.clone();
                let say_for_fight = say_for_fight.clone();
                Box::pin(async move {
                    let mut lines = |line: String| say_for_fight.call(&line);
                    let detail = regular(
                        io,
                        &battle,
                        Some(&mut lines),
                        Some(save_slot),
                        RegularOptions { flee: Some(flee) },
                        cancel,
                    )
                    .await?;
                    Ok(BattleStepResult { ok: true, detail })
                })
            })
        }
    };
    let story_hook: StoryHook<'_> = match &options.story {
        Some(hook) => rebind_story(hook),
        None => StoryHook::new(move || {
            Box::pin(async move {
                advance_story(io, AdvanceStoryOptions::default(), cancel)
                    .await
                    .map_err(NavigateError::from)
            })
        }),
    };
    let settled = settle_map_story(
        io,
        cancel,
        Some(pos.clone()),
        SettleMapStoryOptions {
            fight: fight_hook,
            story: story_hook,
            loading_wait_ms: None,
            loading_poll_ms: None,
            max_steps: None,
            on_battle: None,
            on_story: None,
        },
    )
    .await?;
    match settled {
        SettleMapStoryOutcome::Free {
            position,
            story_paused_ms,
            fight_paused_ms,
        } => {
            trip.paused_ms += story_paused_ms + fight_paused_ms;
            Ok(TravelStoryChangeOutcome::Settled { position })
        }
        SettleMapStoryOutcome::BattleFailed {
            detail,
            story_paused_ms,
            fight_paused_ms,
            ..
        } => {
            trip.paused_ms += story_paused_ms + fight_paused_ms;
            Ok(TravelStoryChangeOutcome::BattleFailed { detail })
        }
        SettleMapStoryOutcome::Interrupted {
            stop,
            detail,
            choice,
            story_paused_ms,
            fight_paused_ms,
            ..
        } => {
            trip.paused_ms += story_paused_ms + fight_paused_ms;
            Ok(TravelStoryChangeOutcome::StoryStop {
                state: stop,
                detail,
                choice,
            })
        }
    }
}

async fn reached_cell(
    io: &dyn GameIO,
    cancel: &CancellationToken,
    current_map: i64,
    current_cell: Option<Cell>,
) -> Result<ExitOutcome, TravelError> {
    let position = create_game_client(io, cancel).pos().await?;
    if position.map.is_some_and(|map| map != current_map) {
        return Ok(ExitOutcome::new(ExitKind::Changed, "换图了").with_position(Some(position)));
    }
    let settled = wait_for_map_change(io, cancel, current_map, position, EXIT_WAIT_MS).await?;
    if settled.map.is_some_and(|map| map != current_map) {
        return Ok(ExitOutcome::new(ExitKind::Changed, "换图了").with_position(Some(settled)));
    }
    Ok(ExitOutcome::new(
        ExitKind::Same,
        format!("走到 {} 却没有换图", cell_text(current_cell)),
    )
    .with_position(Some(settled)))
}

fn navigate_outcome(result: &NavigateResult) -> ExitOutcome {
    match result {
        NavigateResult::Arrived(arrived) => {
            ExitOutcome::new(ExitKind::Same, arrived.detail.clone())
        }
        NavigateResult::MapChanged(changed) => {
            ExitOutcome::new(ExitKind::Changed, changed.detail.clone())
                .with_story(changed.by_story == Some(true))
        }
        NavigateResult::Blocked(blocked) => {
            if blocked.reason == crate::move_::BlockedReason::BattleFailed {
                ExitOutcome::new(ExitKind::BattleFailed, blocked.detail.clone())
            } else {
                ExitOutcome::new(ExitKind::Blocked, blocked.detail.clone())
            }
        }
        NavigateResult::Interrupted(interrupted) => {
            ExitOutcome::new(ExitKind::Interrupted, interrupted.detail.clone())
                .with_stop(interrupted.stop.clone())
                .with_choice(interrupted.choice.clone())
        }
        NavigateResult::Unknown(unknown) => {
            ExitOutcome::new(ExitKind::Unknown, unknown.detail.clone())
        }
        NavigateResult::Carried(carried) => {
            ExitOutcome::new(ExitKind::Blocked, carried.detail.clone())
        }
        NavigateResult::BudgetExhausted(exhausted) => {
            ExitOutcome::new(ExitKind::Blocked, exhausted.detail.clone())
        }
    }
}

struct LiveFlags {
    flags: Option<FlagState>,
    detail: Option<String>,
}

/// Read the live scenario flags for event attribution; a failed read keeps conditions unknown.
async fn read_scenario_flags(io: &dyn GameIO, cancel: &CancellationToken) -> LiveFlags {
    match create_game_client(io, cancel).scenarioflags().await {
        Ok(current) => {
            if !current.ready {
                return LiveFlags {
                    flags: None,
                    detail: Some("scenarioflags 尚未就绪或旧版桥插件不支持".to_owned()),
                };
            }
            let flags = current.flags.into_iter().collect::<FlagState>();
            LiveFlags {
                flags: Some(flags),
                detail: None,
            }
        }
        Err(error) => LiveFlags {
            flags: None,
            detail: Some(format!("读 scenarioflags 失败：{error}")),
        },
    }
}

/// A cell next to a town/dungeon entrance to fly to before landing. Flying onto the entrance
/// itself changes the map while still airborne, so the drake would enter the town (11-23:
/// Carwen then had no route at all). The cell must not be another exit; the landing search still
/// uses the real entrance as `near`, so the window only has to be close enough.
fn landing_approach(world: &MapWorld<'_>, map_id: i64, entrance: Cell, from: Cell) -> Option<Cell> {
    let terrain = world.maps.get(&map_id).and_then(|map| map.world.as_ref())?;
    let exit_keys: HashSet<String> = super::graph::exits_of(world, map_id)
        .iter()
        .map(|exit| format!("{},{}", exit.cell[0], exit.cell[1]))
        .collect();
    let candidates: [Cell; 4] = [
        [entrance[0] + 1, entrance[1]],
        [entrance[0] - 1, entrance[1]],
        [entrance[0], entrance[1] + 1],
        [entrance[0], entrance[1] - 1],
    ];
    let mut valid: Vec<Cell> = candidates
        .into_iter()
        .filter(|cell| {
            let [x, y] = *cell;
            if x < 0 || y < 0 || x >= terrain.width || y >= terrain.height {
                return false;
            }
            if exit_keys.contains(&format!("{x},{y}")) {
                return false;
            }
            let (Ok(ux), Ok(uy)) = (usize::try_from(x), usize::try_from(y)) else {
                return false;
            };
            terrain
                .modes
                .get(&WorldMode::Drake)
                .and_then(|rows| rows.get(uy))
                .and_then(|row| row_char(row, ux))
                == Some('1')
        })
        .collect();
    valid.sort_by_key(|cell| (cell[0] - from[0]).abs() + (cell[1] - from[1]).abs());
    valid.first().copied()
}

fn row_char(row: &str, x: usize) -> Option<char> {
    if row.is_ascii() {
        row.as_bytes().get(x).map(|&byte| char::from(byte))
    } else {
        row.encode_utf16()
            .nth(x)
            .and_then(|unit| char::from_u32(u32::from(unit)))
    }
}

fn expected_rides(mode: WorldMode) -> &'static [&'static str] {
    match mode {
        WorldMode::Ship => &["Ship"],
        WorldMode::BlackChocobo => &["BlackChocobo", "YellowChocobo", "Chocobo"],
        WorldMode::Chocobo => &["YellowChocobo", "Chocobo"],
        WorldMode::Drake => &["LowFlying", "HighFlying", "Flying"],
        WorldMode::Airship => &["HighFlying", "Flying"],
        WorldMode::Submarine => &["Submarine"],
        WorldMode::Walk => &["Walk"],
    }
}

fn needs_confirm(mode: WorldMode) -> bool {
    matches!(
        mode,
        WorldMode::Drake | WorldMode::Airship | WorldMode::Submarine
    )
}

async fn wait_for_ride(
    io: &dyn GameIO,
    cancel: &CancellationToken,
    expected: &[&str],
) -> Result<String, TravelError> {
    let deadline = io.now() + RIDE_WAIT_MS as f64;
    loop {
        let state = ride_state(io, cancel).await;
        if expected.contains(&state.as_str()) {
            return Ok(state);
        }
        if io.now() >= deadline {
            return Ok(state);
        }
        io.sleep(RIDE_POLL_MS, cancel).await?;
    }
}

#[allow(clippy::too_many_arguments)]
async fn raw_walk<'a>(
    io: &'a dyn GameIO,
    cancel: &'a CancellationToken,
    goal: Cell,
    data: &'a GameData,
    session: &mut MoveSession,
    say: &SayHook<'_>,
    mode: Option<MoveMode>,
    walk: Option<&TravelWalk<'a>>,
) -> Result<NavigateResult, TravelError> {
    let mut nav = NavigateOptions::new(data);
    nav.session = Some(session);
    nav.mode = mode;
    nav.say = Some(rebind_say(say));
    match walk {
        Some(walk) => Ok(walk.call(io, cancel, goal, nav).await?),
        None => Ok(navigate(io, cancel, goal, nav).await?),
    }
}

enum BoardCallResult {
    Boarded { cell: Cell },
    Failed { detail: String },
}

#[allow(clippy::too_many_arguments)]
async fn board_on<'a>(
    io: &'a dyn GameIO,
    cancel: &'a CancellationToken,
    options: &TravelOptions<'a>,
    session: &mut MoveSession,
    say: &SayHook<'a>,
    boarding: Boarding,
) -> Result<BoardCallResult, TravelError> {
    let walked = raw_walk(
        io,
        cancel,
        boarding.cell,
        options.data,
        session,
        say,
        None,
        options.walk.as_ref(),
    )
    .await?;
    if walked.kind() == "unknown" || walked.kind() != "arrived" {
        return Ok(BoardCallResult::Failed {
            detail: walked.detail().to_owned(),
        });
    }
    let mode = boarding.mode;
    if needs_confirm(mode) {
        let pressed = create_game_client(io, cancel)
            .keys(
                &["Enter".to_owned()],
                Some(KeysOptions {
                    gap: Some(200),
                    via: None,
                }),
            )
            .await?;
        if !pressed.ok {
            return Ok(BoardCallResult::Failed {
                detail: format!(
                    "在 {} 按确认没成功:{}",
                    cell_text(Some(boarding.cell)),
                    pressed.error.as_deref().unwrap_or("桥插件没有说明原因")
                ),
            });
        }
    }
    let expected = expected_rides(mode);
    let mut state = wait_for_ride(io, cancel, expected).await?;
    if !expected.contains(&state.as_str()) && !needs_confirm(mode) {
        // Walking zero cells onto a bird that was left under the party triggers no step, so the
        // auto-mount does not happen; confirm mounts it (the fake game toggles on Enter too).
        let mounted = create_game_client(io, cancel)
            .keys(
                &["Enter".to_owned()],
                Some(KeysOptions {
                    gap: Some(200),
                    via: None,
                }),
            )
            .await?;
        if mounted.ok {
            state = wait_for_ride(io, cancel, expected).await?;
        }
    }
    if !expected.contains(&state.as_str()) {
        return Ok(BoardCallResult::Failed {
            detail: format!(
                "走到了 {},但没有骑上{}(现在是 {})",
                cell_text(Some(boarding.cell)),
                vehicle_mode_text(mode),
                if state.is_empty() { "步行" } else { &state }
            ),
        });
    }
    let after = create_game_client(io, cancel).pos().await?;
    let cell = if after.map.is_none() {
        boarding.cell
    } else {
        after.cell.unwrap_or(boarding.cell)
    };
    Ok(BoardCallResult::Boarded { cell })
}

fn same_cell_value(left: Cell, right: Cell) -> bool {
    left == right
}

/// Bring the wind drake down (same behaviour as `vehicles::land`, with the travel lifetime).
#[allow(clippy::too_many_arguments)]
async fn land_on<'a>(
    io: &'a dyn GameIO,
    cancel: &'a CancellationToken,
    options: &TravelOptions<'a>,
    session: &mut MoveSession,
    say: &SayHook<'a>,
    near: Option<Cell>,
) -> Result<LandOutcome, TravelError> {
    if !flying(io, cancel).await {
        let position = create_game_client(io, cancel).pos().await?;
        return Ok(LandOutcome::Failed {
            reason: LandFailureReason::NotFlying,
            cell: position.cell,
            detail: "现在没有在飞,不用降落".to_owned(),
        });
    }
    let client = create_game_client(io, cancel);
    let cells = match client.cells(Some(8), None).await {
        Ok(cells) => cells,
        Err(error) => {
            return Ok(LandOutcome::Failed {
                reason: LandFailureReason::Unreadable,
                cell: None,
                detail: error.to_string(),
            });
        }
    };
    let (Some(origin), Some(center)) = (cells.origin, cells.center) else {
        return Ok(LandOutcome::Failed {
            reason: LandFailureReason::Unreadable,
            cell: cells.center,
            detail: "读不到降落用的地形".to_owned(),
        });
    };
    if cells.attr.is_empty() {
        return Ok(LandOutcome::Failed {
            reason: LandFailureReason::Unreadable,
            cell: cells.center,
            detail: "读不到降落用的地形".to_owned(),
        });
    }
    let attr: Vec<Vec<CellValue>> = cells
        .attr
        .iter()
        .map(|row| {
            row.iter()
                .map(|value| value.and_then(|number| i32::try_from(number).ok()))
                .collect()
        })
        .collect();
    let grid = CellGrid {
        origin,
        center,
        attr,
        stairs: None,
    };
    let here = center;
    let position = client.pos().await?;
    let entrances: HashSet<String> = match position.map {
        None => HashSet::new(),
        Some(map_id) => options
            .data
            .exits
            .iter()
            .filter(|exit| exit.map_id == map_id)
            .map(|exit| ffpr_data::cell_key(exit.cell[0], exit.cell[1]))
            .collect(),
    };
    let walk_rows = position
        .map
        .and_then(|map_id| {
            options
                .data
                .maps
                .iter()
                .find(|map| map.id == map_id)
                .map(|map| &map.file)
        })
        .and_then(|file| file.world.as_ref())
        .and_then(|world| world.modes.get(&WorldMode::Walk))
        .map(Vec::as_slice);
    let mut spots: Vec<Cell> = landing_spots(&grid, near)
        .into_iter()
        .filter(|spot| {
            !entrances.contains(&ffpr_data::cell_key(spot[0], spot[1]))
                && walkable_landing(walk_rows, *spot)
        })
        .collect();
    if near.is_none() && spots.iter().any(|spot| same_cell_value(*spot, here)) {
        let mut reordered = vec![here];
        reordered.extend(
            spots
                .into_iter()
                .filter(|spot| !same_cell_value(*spot, here)),
        );
        spots = reordered;
    }
    for spot in spots.into_iter().take(LANDING_TRIES) {
        if !same_cell_value(spot, here) {
            let reached = raw_walk(
                io,
                cancel,
                spot,
                options.data,
                session,
                say,
                Some(MoveMode::Flying),
                options.walk.as_ref(),
            )
            .await?;
            if reached.kind() != "arrived" {
                continue;
            }
        }
        let pressed = client
            .keys(
                &["Enter".to_owned()],
                Some(KeysOptions {
                    gap: Some(200),
                    via: None,
                }),
            )
            .await?;
        if !pressed.ok {
            continue;
        }
        let deadline = io.now() + LANDING_TIMEOUT_MS as f64;
        while io.now() < deadline && flying(io, cancel).await {
            io.sleep(LANDING_POLL_MS, cancel).await?;
        }
        if flying(io, cancel).await {
            continue;
        }
        let position: Position = client.pos().await?;
        return Ok(LandOutcome::Landed {
            cell: position.cell,
            detail: format!("降落了,在 {}", cell_text(position.cell)),
        });
    }
    let detail = match near {
        None => "附近 8 格内找不到能降落的地形,飞到开阔的平地上再试".to_owned(),
        Some(near) => format!("附近 8 格内找不到能走到 {} 的降落点", cell_text(Some(near))),
    };
    Ok(LandOutcome::Failed {
        reason: LandFailureReason::NoSpot,
        cell: Some(here),
        detail,
    })
}

fn walkable_landing(rows: Option<&[String]>, spot: Cell) -> bool {
    let Some(rows) = rows else {
        return true;
    };
    let (Ok(y), Ok(x)) = (usize::try_from(spot[1]), usize::try_from(spot[0])) else {
        return false;
    };
    let Some(row) = rows.get(y) else {
        return false;
    };
    row_char(row, x) == Some('1')
}

/// Execute one exit hop: sail/board/fly if needed, walk onto the exit, then watch for the real
/// map change. A ride that stop the route or a ride state that never changes is a structured
/// failure, never a silent walk on foot.
#[allow(clippy::too_many_arguments)]
async fn take_exit<'a>(
    io: &'a dyn GameIO,
    cancel: &'a CancellationToken,
    options: &TravelOptions<'a>,
    session: &mut MoveSession,
    say: &SayHook<'a>,
    world: &MapWorld<'_>,
    vehicles: &VehicleTable,
    current_map: i64,
    current_cell: Option<Cell>,
    hop: &MapHop,
    door_tried: &mut HashSet<String>,
    trip: &mut TripStoryTracker,
) -> Result<ExitOutcome, TravelError> {
    let Some(current_cell) = current_cell else {
        return Ok(ExitOutcome::new(
            ExitKind::Unknown,
            "读不到起点格子,没法走出入口",
        ));
    };
    let mut from = current_cell;
    let mut mode = WorldMode::Walk;
    let on_world = is_world_map(world, current_map);
    let allowed = hop.allowed_modes.as_deref();
    if let Some(allowed) = allowed {
        let Some(current) = current_transport_mode(io, cancel).await else {
            return Ok(ExitOutcome::new(
                ExitKind::Vehicle,
                format!("读不到现在的交通方式，不能确认地图 {current_map} 这个入口要什么"),
            ));
        };
        let uses_world_landing = on_world
            && matches!(
                current,
                WorldMode::Ship | WorldMode::Drake | WorldMode::Airship
            );
        if !allowed.contains(&current) && allowed.contains(&WorldMode::Walk) && !uses_world_landing
        {
            let off = dismount(io, cancel).await?;
            if let DismountOutcome::Failed { detail } = off {
                return Ok(ExitOutcome::new(ExitKind::Vehicle, detail));
            }
        }
    }
    if on_world {
        let ride = world_ride(io, cancel).await;
        if let Some(stop) = ride.stop {
            return Ok(ExitOutcome::new(ExitKind::Vehicle, stop));
        }
        let required = hop.required_mode;
        let airborne = matches!(required, Some(WorldMode::Drake) | Some(WorldMode::Airship));
        if ride.flying && airborne {
            // The entrance is "while flying": stay in the air and fly onto it; landing first
            // would change the entrance condition (the airship-only world exits).
            if let Some(required) = required {
                mode = required;
            }
        } else if ride.flying {
            // 10-21: fly near the entrance, land on terrain that can walk to it, then walk in.
            // 11-23: stop next to a town/dungeon, never on its exit cell, or the map changes
            // while still flying and the drake is carried inside (Carwen then had no route at
            // all).
            let indoor = world
                .maps
                .get(&hop.to)
                .is_none_or(|map| map.world.is_none());
            let approach = if indoor {
                landing_approach(world, current_map, hop.cell, from)
            } else {
                None
            };
            walk_to(
                io,
                cancel,
                approach.unwrap_or(hop.cell),
                options,
                session,
                say,
                Some(WorldMode::Drake),
                Some(trip),
            )
            .await?;
            if flying(io, cancel).await {
                let landed = land_on(io, cancel, options, session, say, Some(hop.cell)).await?;
                match landed {
                    LandOutcome::Failed { detail, .. } => {
                        return Ok(ExitOutcome::new(ExitKind::Vehicle, detail));
                    }
                    LandOutcome::Landed { cell, .. } => {
                        if let Some(cell) = cell {
                            from = cell;
                        }
                    }
                }
            }
        } else if ride.mode == WorldMode::Ship {
            mode = WorldMode::Ship;
        } else if matches!(ride.mode, WorldMode::Chocobo | WorldMode::BlackChocobo) {
            mode = ride.mode;
        }
        let already_riding = required.is_none()
            || required == Some(WorldMode::Walk)
            || (airborne && ride.flying)
            || Some(mode) == required;
        if !already_riding {
            let required_mode = required.unwrap_or(WorldMode::Walk);
            let boarding = boarding_candidate(
                world,
                current_map,
                from,
                hop.cell,
                vehicles,
                required == Some(WorldMode::Ship),
            );
            let Some(boarding) = boarding else {
                return Ok(ExitOutcome::new(
                    ExitKind::Vehicle,
                    format!(
                        "地图 {current_map} 的入口 ({}, {}) 要求坐{}，但没有能开到那里的{}",
                        hop.cell[0],
                        hop.cell[1],
                        vehicle_mode_text(required_mode),
                        vehicle_mode_text(required_mode)
                    ),
                ));
            };
            match board_on(io, cancel, options, session, say, boarding.clone()).await? {
                BoardCallResult::Failed { detail } => {
                    return Ok(ExitOutcome::new(ExitKind::Blocked, detail));
                }
                BoardCallResult::Boarded { cell } => {
                    from = cell;
                    mode = boarding.mode;
                }
            }
        } else if required.is_none() && ride.mode == WorldMode::Walk {
            let boarding = boarding_candidate(world, current_map, from, hop.cell, vehicles, false);
            if let Some(boarding) = boarding {
                let boarding_mode = boarding.mode;
                match board_on(io, cancel, options, session, say, boarding).await? {
                    BoardCallResult::Failed { detail } => {
                        return Ok(ExitOutcome::new(ExitKind::Blocked, detail));
                    }
                    BoardCallResult::Boarded { cell } => {
                        from = cell;
                        mode = match boarding_mode {
                            WorldMode::Ship | WorldMode::Drake | WorldMode::Airship => {
                                boarding_mode
                            }
                            _ => WorldMode::Walk,
                        };
                        // A boarded drake/airship must come down before walking into a
                        // town/dungeon: flying onto the entrance changes the map while still
                        // airborne (11-23 Carwen).
                        if matches!(mode, WorldMode::Drake | WorldMode::Airship)
                            && world
                                .maps
                                .get(&hop.to)
                                .is_none_or(|map| map.world.is_none())
                        {
                            let approach = landing_approach(world, current_map, hop.cell, from);
                            let flown = walk_to(
                                io,
                                cancel,
                                approach.unwrap_or(hop.cell),
                                options,
                                session,
                                say,
                                Some(mode),
                                Some(trip),
                            )
                            .await?;
                            if flown.kind() != "arrived" {
                                if flown.kind() == "interrupted"
                                    || matches!(
                                        &flown,
                                        NavigateResult::Blocked(blocked)
                                            if blocked.reason == crate::move_::BlockedReason::BattleFailed
                                    )
                                {
                                    return Ok(navigate_outcome(&flown));
                                }
                                if flown.kind() == "map-changed" {
                                    let position = create_game_client(io, cancel).pos().await?;
                                    let by_story = matches!(
                                        &flown,
                                        NavigateResult::MapChanged(changed)
                                            if changed.by_story == Some(true)
                                    );
                                    return Ok(ExitOutcome::new(
                                        ExitKind::Changed,
                                        flown.detail().to_owned(),
                                    )
                                    .with_position(Some(position))
                                    .with_story(by_story));
                                }
                                return Ok(ExitOutcome::new(
                                    ExitKind::Blocked,
                                    format!(
                                        "飞到地图 {current_map} {} 附近时没到降落位置",
                                        cell_text(Some(hop.cell))
                                    ),
                                ));
                            }
                            if flying(io, cancel).await {
                                let landed =
                                    land_on(io, cancel, options, session, say, Some(hop.cell))
                                        .await?;
                                match landed {
                                    LandOutcome::Failed { detail, .. } => {
                                        return Ok(ExitOutcome::new(ExitKind::Vehicle, detail));
                                    }
                                    LandOutcome::Landed { cell, .. } => {
                                        if let Some(cell) = cell {
                                            from = cell;
                                        }
                                    }
                                }
                            }
                            mode = WorldMode::Walk;
                        }
                    }
                }
            }
        }
        // 11-11, Tule: the ship cannot walk onto land. Sail to a sea cell beside the exit, then
        // let the ordinary walk take the last cells; the game dismounts when it steps ashore.
        if mode == WorldMode::Ship && hop.required_mode != Some(WorldMode::Ship) {
            let approach = ship_approach(world, current_map, hop.cell, from);
            if let Some(approach) = approach
                && !same_cell_value(approach, from)
            {
                let sailed = walk_to(
                    io,
                    cancel,
                    approach,
                    options,
                    session,
                    say,
                    Some(WorldMode::Ship),
                    Some(trip),
                )
                .await?;
                if sailed.kind() != "arrived" {
                    if sailed.kind() == "interrupted"
                        || matches!(
                            &sailed,
                            NavigateResult::Blocked(blocked)
                                if blocked.reason == crate::move_::BlockedReason::BattleFailed
                        )
                    {
                        return Ok(navigate_outcome(&sailed));
                    }
                    if sailed.kind() == "map-changed" {
                        let position = create_game_client(io, cancel).pos().await?;
                        let by_story = matches!(
                            &sailed,
                            NavigateResult::MapChanged(changed) if changed.by_story == Some(true)
                        );
                        return Ok(
                            ExitOutcome::new(ExitKind::Changed, sailed.detail().to_owned())
                                .with_position(Some(position))
                                .with_story(by_story),
                        );
                    }
                    return Ok(ExitOutcome::new(
                        ExitKind::Blocked,
                        format!(
                            "在地图 {current_map} 开不到 {} 靠岸(去地图 {})",
                            cell_text(Some(approach)),
                            hop.to
                        ),
                    ));
                }
                // The ship stays on the sea cell; the land step itself changes Ship to walk.
                // Plan the last cells as walking, never press confirm to dismount (the old
                // 11-11 Tule rule).
                mode = WorldMode::Walk;
            }
        }
    }
    // A real parked vehicle can be boarded before an entrance. A script-only waiting NPC is
    // not in the vehicle table; ensureTransportForModes hands that case back to the chapter
    // plan.
    if let Some(allowed) = allowed {
        let stop = ensure_transport_for_modes(
            io,
            cancel,
            options,
            session,
            say,
            current_map,
            allowed,
            &format!(
                "地图 {current_map} ({}, {}) 的入口",
                hop.cell[0], hop.cell[1]
            ),
            None,
        )
        .await?;
        if let Some(stop) = stop {
            return Ok(ExitOutcome::new(
                ExitKind::Vehicle,
                stop.detail().to_owned(),
            ));
        }
    } else if !on_world && let Some(required_mode) = hop.required_mode {
        let parked = vehicles.list.iter().find(|vehicle| {
            vehicle.riding == Some(false)
                && vehicle.cell.is_some()
                && vehicle.map == Some(current_map)
                && vehicle_world_mode(vehicle) == Some(required_mode)
        });
        if let Some(parked) = parked
            && let Some(cell) = parked.cell
        {
            let boarding = Boarding {
                vehicle: parked.clone(),
                mode: required_mode,
                cell,
            };
            if let BoardCallResult::Failed { detail } =
                board_on(io, cancel, options, session, say, boarding).await?
            {
                return Ok(ExitOutcome::new(ExitKind::Blocked, detail));
            }
        }
    }
    if let Some(allowed) = allowed {
        let Some(now) = current_transport_mode(io, cancel).await else {
            return Ok(ExitOutcome::new(
                ExitKind::Vehicle,
                format!("读不到现在的交通方式，不能确认地图 {current_map} 这个入口要什么"),
            ));
        };
        let steps_ashore = on_world
            && now == WorldMode::Ship
            && allowed.contains(&WorldMode::Walk)
            && !allowed.contains(&WorldMode::Ship);
        if !allowed.contains(&now) && !steps_ashore {
            return Ok(ExitOutcome::new(
                ExitKind::Vehicle,
                format!(
                    "地图 {current_map} ({}, {}) 只允许 {}，现在是{}",
                    hop.cell[0],
                    hop.cell[1],
                    allowed
                        .iter()
                        .map(|entry| vehicle_mode_text(*entry))
                        .collect::<Vec<_>>()
                        .join("、"),
                    vehicle_mode_text(now)
                ),
            ));
        }
        mode = if steps_ashore { WorldMode::Walk } else { now };
    }
    let mut walked = walk_to(
        io,
        cancel,
        hop.cell,
        options,
        session,
        say,
        Some(mode),
        Some(trip),
    )
    .await?;
    if (walked.kind() == "blocked"
        && !matches!(
            &walked,
            NavigateResult::Blocked(blocked)
                if blocked.reason == crate::move_::BlockedReason::BattleFailed
        ))
        || walked.kind() == "budget-exhausted"
    {
        // 11-11/11-12/11-24: the live bridge lists a door collision as a solid entity while the
        // collision grid stays open, so the walk stops one cell before the exit. The exported
        // script link names the one switch; open it, clear the failed step, and retry this exit.
        let at = walked.cell().unwrap_or(from);
        let door = open_door_beside(
            io,
            cancel,
            options,
            session,
            say,
            current_map,
            at,
            door_tried,
        )
        .await?;
        match door {
            DoorOpenResult::Failed { detail } => {
                return Ok(ExitOutcome::new(ExitKind::DoorFailed, detail));
            }
            DoorOpenResult::Opened { detail } => {
                say.call(&detail);
                walked = walk_to(
                    io,
                    cancel,
                    hop.cell,
                    options,
                    session,
                    say,
                    Some(mode),
                    Some(trip),
                )
                .await?;
            }
            DoorOpenResult::None => {}
        }
    }
    if walked.kind() == "map-changed" {
        // 11-24 live: walking onto the exit next to an event cell (191 (32,34) beside (32,35))
        // changed to the planned map, and the event found on the last cell was reported as an
        // off-plan story stop. Arriving on the hop's own target map is the planned exit.
        let position = create_game_client(io, cancel).pos().await?;
        let by_story = matches!(
            &walked,
            NavigateResult::MapChanged(changed) if changed.by_story == Some(true)
        );
        if by_story {
            return Ok(
                ExitOutcome::new(ExitKind::Changed, walked.detail().to_owned())
                    .with_position(Some(position))
                    .with_story(true),
            );
        }
        if position.map == Some(hop.to) {
            return Ok(
                ExitOutcome::new(ExitKind::Changed, walked.detail().to_owned())
                    .with_position(Some(position)),
            );
        }
        // 11-24 live (task 99): a mid-walk cutscene moved the party onto a non-free event map
        // (e.g. map 578) before reaching this exit. Let travelToMap settle the story first.
        if !is_free_position(Some(&position)) {
            return Ok(
                ExitOutcome::new(ExitKind::Changed, walked.detail().to_owned())
                    .with_position(Some(position)),
            );
        }
    }
    if walked.kind() == "interrupted"
        && (matches!(&walked, NavigateResult::Interrupted(interrupted) if interrupted.stop == "story-map-limit")
            || walked.map_id() != Some(current_map))
    {
        return Ok(navigate_outcome(&walked));
    }
    if walked.kind() == "interrupted" || walked.kind() == "map-changed" {
        let at = match &walked {
            NavigateResult::MapChanged(changed) => changed.from_cell,
            NavigateResult::Interrupted(interrupted) => interrupted.cell,
            _ => None,
        };
        let events: Vec<ffpr_data::MapEvent> = match at {
            None => Vec::new(),
            Some(at) => options
                .data
                .events
                .iter()
                .filter(|row| {
                    row.map_id == current_map && row.cell.is_some() && same_cell(row.cell, Some(at))
                })
                .cloned()
                .collect(),
        };
        if !events.is_empty() {
            let live = read_scenario_flags(io, cancel).await;
            let attribution = attribute_cell_events(&events, live.flags.as_ref());
            let choice = match &walked {
                NavigateResult::Interrupted(interrupted)
                    if interrupted.stop == "choice" && interrupted.choice.is_some() =>
                {
                    let options_text = interrupted
                        .choice
                        .as_ref()
                        .map(|choice| choice.options.join(" / "))
                        .unwrap_or_default();
                    format!("；选项:{options_text}")
                }
                _ => String::new(),
            };
            let choice_field = match &walked {
                NavigateResult::Interrupted(interrupted) => interrupted.choice.clone(),
                _ => None,
            };
            if let Some(text) = attribution.text {
                let flag_note = live
                    .detail
                    .as_deref()
                    .map(|detail| format!("（{detail}）"))
                    .unwrap_or_default();
                let detail = format!(
                    "路上 {} {}；计划里没有这一站{}{}",
                    cell_text(at),
                    text,
                    choice,
                    flag_note
                );
                let stop = match &walked {
                    NavigateResult::Interrupted(interrupted) => interrupted.stop.clone(),
                    _ => "event".to_owned(),
                };
                return Ok(ExitOutcome::new(ExitKind::Interrupted, detail)
                    .with_stop(stop)
                    .with_choice(choice_field));
            }
            if let NavigateResult::Interrupted(interrupted) = &walked {
                // The cell has events, but none of their conditions hold live: do not name one
                // as the cause (11-24, the old `sc_e_0008` report), just say the interruption
                // came from something else.
                return Ok(ExitOutcome::new(
                    ExitKind::Interrupted,
                    format!(
                        "路上 {} 这一格的事件条件都不成立，可能是别的原因打断{}",
                        cell_text(at),
                        choice
                    ),
                )
                .with_stop(interrupted.stop.clone())
                .with_choice(choice_field));
            }
        }
        if walked.kind() == "map-changed" {
            let position = create_game_client(io, cancel).pos().await?;
            return Ok(
                ExitOutcome::new(ExitKind::Changed, walked.detail().to_owned())
                    .with_position(Some(position)),
            );
        }
        return Ok(navigate_outcome(&walked));
    }
    if let NavigateResult::Arrived(arrived) = &walked {
        if arrived.entered_map || arrived.map_id != current_map {
            let position = create_game_client(io, cancel).pos().await?;
            return Ok(
                ExitOutcome::new(ExitKind::Changed, walked.detail().to_owned())
                    .with_position(Some(position)),
            );
        }
        return reached_cell(io, cancel, current_map, Some(arrived.cell)).await;
    }
    if let NavigateResult::Blocked(blocked) = &walked
        && same_cell(blocked.cell, Some(hop.cell))
    {
        return reached_cell(io, cancel, current_map, blocked.cell).await;
    }
    Ok(navigate_outcome(&walked))
}

/// Execute one script-driven map change: walk onto a step plate, or stand beside a switch and
/// confirm. The trigger kind comes from data/script; an interact edge never tries to walk onto
/// a solid object's cell.
#[allow(clippy::too_many_arguments)]
async fn take_script_edge<'a>(
    io: &'a dyn GameIO,
    cancel: &'a CancellationToken,
    options: &TravelOptions<'a>,
    session: &mut MoveSession,
    say: &SayHook<'a>,
    current_map: i64,
    current_cell: Option<Cell>,
    hop: &MapHop,
    trip: &mut TripStoryTracker,
) -> Result<ExitOutcome, TravelError> {
    let Some(_current_cell) = current_cell else {
        return Ok(ExitOutcome::new(
            ExitKind::Unknown,
            "读不到起点格子,没法用脚本换图",
        ));
    };
    if hop.trigger != Some(ffpr_data::ScriptMapEdgeTrigger::Interact) {
        let walked = walk_to(
            io,
            cancel,
            hop.cell,
            options,
            session,
            say,
            None,
            Some(trip),
        )
        .await?;
        if walked.kind() == "map-changed" {
            let position = create_game_client(io, cancel).pos().await?;
            let by_story = matches!(
                &walked,
                NavigateResult::MapChanged(changed) if changed.by_story == Some(true)
            );
            return Ok(
                ExitOutcome::new(ExitKind::Changed, walked.detail().to_owned())
                    .with_position(Some(position))
                    .with_story(by_story),
            );
        }
        if let NavigateResult::Arrived(arrived) = &walked {
            if arrived.entered_map || arrived.map_id != current_map {
                let position = create_game_client(io, cancel).pos().await?;
                return Ok(
                    ExitOutcome::new(ExitKind::Changed, walked.detail().to_owned())
                        .with_position(Some(position)),
                );
            }
            return reached_cell(io, cancel, current_map, Some(arrived.cell)).await;
        }
        if let NavigateResult::Blocked(blocked) = &walked
            && same_cell(blocked.cell, Some(hop.cell))
        {
            return reached_cell(io, cancel, current_map, blocked.cell).await;
        }
        return Ok(navigate_outcome(&walked));
    }
    let target = InteractionTarget {
        kind: InteractionKind::Mechanism,
        map_id: current_map,
        cell: hop.cell,
        name: Some(Some(hop.name.clone())),
        ..InteractionTarget::new(InteractionKind::Mechanism, current_map, hop.cell)
    };
    let move_overrides =
        if options.battle.is_none() && options.save_slot.is_none() && options.flee.is_none() {
            None
        } else {
            Some(NavigateOverrides {
                save_slot: options.save_slot,
                flee: options.flee,
                battle: options.battle.clone(),
                ..Default::default()
            })
        };
    let mut interact_options = InteractOptions::new(options.data);
    interact_options.approach = Some(InteractApproach::Adjacent);
    interact_options.session = Some(session);
    interact_options.move_ = move_overrides;
    interact_options.say = Some(rebind_say(say));
    let result = interact_at(io, cancel, target, interact_options).await?;
    match &result {
        InteractResult::Handoff(handoff) => {
            let detail = handoff.detail.clone();
            return Ok(ExitOutcome::new(ExitKind::Handoff, detail).with_handoff(handoff.clone()));
        }
        InteractResult::Failed(_) | InteractResult::Uncertain(_) => {
            return Ok(ExitOutcome::new(
                ExitKind::Blocked,
                result.detail().to_owned(),
            ));
        }
        _ => {}
    }
    let position = create_game_client(io, cancel).pos().await?;
    if position.map.is_some_and(|map| map != current_map) {
        return Ok(
            ExitOutcome::new(ExitKind::Changed, "调查后换图了").with_position(Some(position))
        );
    }
    let settled = wait_for_map_change(io, cancel, current_map, position, EXIT_WAIT_MS).await?;
    if settled.map.is_some_and(|map| map != current_map) {
        return Ok(ExitOutcome::new(ExitKind::Changed, "调查后换图了").with_position(Some(settled)));
    }
    Ok(ExitOutcome::new(
        ExitKind::Blocked,
        format!("{}但没有换图", result.detail()),
    ))
}

fn modes_of_transport(allowed: &[TransportKind]) -> Vec<WorldMode> {
    let mut modes: Vec<WorldMode> = Vec::new();
    for kind in allowed {
        if let Some(mode) = world_mode_of_transport(*kind)
            && !modes.contains(&mode)
        {
            modes.push(mode);
        }
    }
    modes
}

/// An entrance/trigger cell's allow-list, or null when no object there sets one.
fn entry_transport_at(data: &GameData, map_id: i64, cell: Cell) -> Option<Vec<WorldMode>> {
    for event in &data.events {
        if event.map_id != map_id || event.cell.is_none() || !same_cell(event.cell, Some(cell)) {
            continue;
        }
        if let Some(allowed) = &event.allowed_transport {
            return Some(modes_of_transport(allowed));
        }
    }
    for exit in &data.exits {
        if exit.map_id != map_id || !same_cell(Some(exit.cell), Some(cell)) {
            continue;
        }
        if let Some(allowed) = &exit.allowed_transport {
            return Some(modes_of_transport(allowed));
        }
    }
    None
}

fn is_missing_file_error(error: &(dyn std::error::Error + 'static)) -> bool {
    if let Some(io_error) = error.downcast_ref::<std::io::Error>()
        && io_error.kind() == std::io::ErrorKind::NotFound
    {
        return true;
    }
    error.source().is_some_and(is_missing_file_error)
}

/// Mount lists already loaded per game, like TS `MOUNT_EVENTS_CACHE`. Loading builds the whole
/// flag graph and game data, so every entry-transport check would take seconds without it.
/// Failed loads (including missing files) are not cached, matching the TS `catch` that deletes
/// the entry.
type MountEventsCache = Mutex<HashMap<String, Arc<Vec<ffpr_data::VehicleMountEvent>>>>;
static MOUNT_EVENTS_CACHE: OnceLock<MountEventsCache> = OnceLock::new();

async fn mount_events_for(
    data: &GameData,
) -> Result<Arc<Vec<ffpr_data::VehicleMountEvent>>, TravelError> {
    let cache = MOUNT_EVENTS_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    if let Some(cached) = cache
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(&data.game)
    {
        return Ok(Arc::clone(cached));
    }
    match load_vehicle_mount_events(&data.game, &Env::process()) {
        Ok(events) => {
            let events = Arc::new(events);
            cache
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .insert(data.game.clone(), Arc::clone(&events));
            Ok(events)
        }
        Err(error) => {
            if is_missing_file_error(&error) {
                Ok(Arc::new(Vec::new()))
            } else {
                Err(TravelError::Io(GameIoError::new(error.to_string())))
            }
        }
    }
}

enum MountStationCheck {
    Allow,
    Stop(EntryTransportStop),
    None,
}

#[allow(clippy::too_many_arguments)]
async fn missing_mount_station<'a>(
    io: &'a dyn GameIO,
    cancel: &'a CancellationToken,
    options: &TravelOptions<'a>,
    map_id: i64,
    modes: &[WorldMode],
    where_text: &str,
    allow_cell: Option<Cell>,
) -> Result<MountStationCheck, TravelError> {
    let mounts: Vec<ffpr_data::VehicleMountEvent> = mount_events_for(options.data)
        .await?
        .iter()
        .filter(|event| {
            event.map_id == map_id
                && world_mode_of_transport(event.vehicle).is_some_and(|mode| modes.contains(&mode))
        })
        .cloned()
        .collect();
    if mounts.is_empty() {
        return Ok(MountStationCheck::None);
    }
    let entities = create_game_client(io, cancel).entities("All", None).await?;
    for mount in mounts {
        let Some(entity_id) = mount.entity_id else {
            continue;
        };
        let entity = entities.entities.iter().find(|candidate| {
            candidate.id == Some(entity_id) && candidate.kind.as_deref() == Some("Npc")
        });
        let Some(entity) = entity else {
            continue;
        };
        if entity.active != Some(true) {
            continue;
        }
        if let Some(allow_cell) = allow_cell
            && same_cell(entity.cell, Some(allow_cell))
        {
            return Ok(MountStationCheck::Allow);
        }
        let Some(mode) = world_mode_of_transport(mount.vehicle) else {
            continue;
        };
        let file = mount.file.clone().unwrap_or_else(|| "未知".to_owned());
        let cell_note = match entity.cell {
            None => String::new(),
            Some([x, y]) => format!("，当前在 ({x}, {y})"),
        };
        let detail = format!(
            "{where_text}需要{}，但本图没有停着的交通工具；图上有主动骑乘 NPC「{}」（kind:\"npc\", mapId:{map_id}, file:\"{file}\", entityId:{entity_id}）{cell_note}。计划里缺少调查它的 talk/story 站，不能改成踩空气上车",
            vehicle_mode_text(mode),
            mount.object_name
        );
        return Ok(MountStationCheck::Stop(EntryTransportStop::Vehicle {
            mode: Some(mode),
            detail,
        }));
    }
    Ok(MountStationCheck::None)
}

/// Make the party's ride satisfy an entrance allow-list before walking in. A walking-only list
/// dismounts first; a one-vehicle list walks to that vehicle and boards it. Multiple vehicles
/// without walking, an unreadable vehicle table and a missing vehicle are reported, never
/// guessed.
///
/// 11-23: a target on another map is not this helper's job. A vehicle parked there has a cell
/// from that map, and walking to it on the current map chased a world coordinate inside map 189
/// ("目标 (164, 149) 的地形不完整"). The caller travels first, then calls this again on arrival.
#[allow(clippy::too_many_arguments)]
async fn ensure_transport_for_modes<'a>(
    io: &'a dyn GameIO,
    cancel: &'a CancellationToken,
    options: &TravelOptions<'a>,
    session: &mut MoveSession,
    say: &SayHook<'a>,
    map_id: i64,
    modes: &[WorldMode],
    where_text: &str,
    allow_cell: Option<Cell>,
) -> Result<Option<EntryTransportStop>, TravelError> {
    let here = read_position(io, cancel, ReadPositionOptions::default()).await?;
    if let ReadPositionResult::Ready { position } = &here
        && position.map != Some(map_id)
    {
        return Ok(None);
    }
    let Some(current) = current_transport_mode(io, cancel).await else {
        return Ok(Some(EntryTransportStop::VehicleState {
            detail: format!("读不到现在的交通方式，不能确认{where_text}要什么"),
        }));
    };
    // A list that also allows a land vehicle should use a real parked bird even while walking:
    // the next world-map hop may need it. If only a mount NPC exists, stop for a planned talk.
    if current == WorldMode::Walk && modes.contains(&WorldMode::Walk) {
        let vehicles = read_vehicles(io, cancel).await;
        let parked = if vehicles.available && vehicles.ready {
            vehicles.list.iter().find(|vehicle| {
                vehicle.riding == Some(false)
                    && vehicle.cell.is_some()
                    && vehicle.map == Some(map_id)
                    && match vehicle_world_mode(vehicle) {
                        Some(mode @ WorldMode::Chocobo) => modes.contains(&mode),
                        Some(mode @ WorldMode::BlackChocobo) => modes.contains(&mode),
                        _ => false,
                    }
            })
        } else {
            None
        };
        if let Some(parked) = parked
            && let Some(cell) = parked.cell
            && let Some(mode) = vehicle_world_mode(parked)
            && matches!(mode, WorldMode::Chocobo | WorldMode::BlackChocobo)
        {
            let boarding = Boarding {
                vehicle: parked.clone(),
                mode,
                cell,
            };
            if let BoardCallResult::Boarded { .. } =
                board_on(io, cancel, options, session, say, boarding).await?
            {
                return Ok(None);
            }
        }
        let scripted =
            missing_mount_station(io, cancel, options, map_id, modes, where_text, allow_cell)
                .await?;
        match scripted {
            MountStationCheck::Allow => return Ok(None),
            MountStationCheck::Stop(stop) => return Ok(Some(stop)),
            MountStationCheck::None => {}
        }
    }
    if modes.contains(&current) {
        return Ok(None);
    }
    if modes.contains(&WorldMode::Walk) {
        // 11-11: a ship is left by stepping onto land, not by pressing confirm at sea.
        let world = map_world(options.data, &options.rides, &options.script_edges);
        if current == WorldMode::Ship && is_world_map(&world, map_id) {
            return Ok(None);
        }
        let off = dismount(io, cancel).await?;
        if let DismountOutcome::Failed { detail } = off {
            return Ok(Some(EntryTransportStop::VehicleState { detail }));
        }
        return Ok(None);
    }
    if modes.len() != 1 {
        return Ok(Some(EntryTransportStop::Vehicle {
            mode: None,
            detail: format!(
                "{where_text}允许 {}，名单里有多种交通工具，出行不替你选",
                modes
                    .iter()
                    .map(|mode| vehicle_mode_text(*mode))
                    .collect::<Vec<_>>()
                    .join("、")
            ),
        }));
    }
    let Some(&mode) = modes.first() else {
        return Ok(None);
    };
    let vehicles = read_vehicles(io, cancel).await;
    if !vehicles.available || !vehicles.ready {
        return Ok(Some(EntryTransportStop::VehicleState {
            detail: vehicles
                .detail
                .clone()
                .unwrap_or_else(|| "交通工具状态还没准备好(标题画面或存档载入中)".to_owned()),
        }));
    }
    if current != WorldMode::Walk {
        let off = dismount(io, cancel).await?;
        if let DismountOutcome::Failed { detail } = off {
            return Ok(Some(EntryTransportStop::VehicleState { detail }));
        }
    }
    let parked = vehicles.list.iter().find(|vehicle| {
        vehicle.riding == Some(false)
            && vehicle.cell.is_some()
            && vehicle.map == Some(map_id)
            && vehicle_world_mode(vehicle) == Some(mode)
    });
    let Some(parked) = parked else {
        let scripted =
            missing_mount_station(io, cancel, options, map_id, modes, where_text, allow_cell)
                .await?;
        match scripted {
            MountStationCheck::Allow => return Ok(None),
            MountStationCheck::Stop(stop) => return Ok(Some(stop)),
            MountStationCheck::None => {}
        }
        return Ok(Some(EntryTransportStop::Vehicle {
            mode: Some(mode),
            detail: format!(
                "{where_text}要求坐{}，但地图 {map_id} 上没有停着的{}",
                vehicle_mode_text(mode),
                vehicle_mode_text(mode)
            ),
        }));
    };
    let Some(cell) = parked.cell else {
        return Ok(Some(EntryTransportStop::Vehicle {
            mode: Some(mode),
            detail: format!(
                "{where_text}要求坐{}，但地图 {map_id} 上没有停着的{}",
                vehicle_mode_text(mode),
                vehicle_mode_text(mode)
            ),
        }));
    };
    let boarding = Boarding {
        vehicle: parked.clone(),
        mode,
        cell,
    };
    if let BoardCallResult::Failed { detail } =
        board_on(io, cancel, options, session, say, boarding).await?
    {
        return Ok(Some(EntryTransportStop::Vehicle {
            mode: Some(mode),
            detail,
        }));
    }
    Ok(None)
}

/// Board/dismount for an event trigger or exit at one target cell (the goblin scene needs the
/// waiting chocobo before its step trigger fires). Null means the cell has no allow-list.
pub async fn ensure_entry_transport<'a>(
    io: &'a dyn GameIO,
    cancel: &'a CancellationToken,
    options: &TravelOptions<'a>,
    session: &mut MoveSession,
    say: &SayHook<'a>,
    map_id: i64,
    cell: Cell,
) -> Result<Option<EntryTransportStop>, TravelError> {
    let modes = entry_transport_at(options.data, map_id, cell);
    let Some(modes) = modes else {
        return Ok(None);
    };
    ensure_transport_for_modes(
        io,
        cancel,
        options,
        session,
        say,
        map_id,
        &modes,
        &format!("地图 {map_id} ({}, {}) 的入口", cell[0], cell[1]),
        Some(cell),
    )
    .await
}

#[allow(clippy::too_many_arguments)]
fn result_of(
    kind: TravelResultKind,
    stop: TravelStop,
    detail: String,
    map_id: Option<i64>,
    cell: Option<Cell>,
    hops: &[TravelHop],
    blocked: &[TravelBlocked],
    notes: &[String],
) -> TravelResult {
    TravelResult {
        kind,
        reached: kind == TravelResultKind::Arrived,
        map_id,
        cell,
        hops: hops.to_vec(),
        blocked: blocked.to_vec(),
        stop,
        detail,
        notes: if notes.is_empty() {
            None
        } else {
            Some(notes.to_vec())
        },
    }
}

enum ChangedResolution {
    Stop(Box<TravelResult>),
    Replan { actual: i64, landed: LandingRead },
    Normal(Option<Position>),
}

#[allow(clippy::too_many_arguments)]
async fn resolve_changed_outcome<'a>(
    io: &'a dyn GameIO,
    cancel: &'a CancellationToken,
    options: &TravelOptions<'a>,
    say: &SayHook<'a>,
    world: &MapWorld<'_>,
    trip: &mut TripStoryTracker,
    planned_paths: &mut HashMap<String, i64>,
    outcome: &ExitOutcome,
    expected_to: i64,
    path_key: &str,
    current_map: i64,
    current_cell: Option<Cell>,
    hops: &[TravelHop],
    blocked: &[TravelBlocked],
    notes: &[String],
) -> Result<ChangedResolution, TravelError> {
    let mut position = outcome.position.clone();
    let mut story_redirected = outcome.by_story;
    if !story_redirected
        && let Some(pos) = &position
        && pos.map != Some(expected_to)
        && !is_free_position(Some(pos))
    {
        let settled =
            settle_travel_story_change(io, cancel, options, say, current_map, pos.clone(), trip)
                .await?;
        match settled {
            TravelStoryChangeOutcome::BattleFailed { detail } => {
                return Ok(ChangedResolution::Stop(Box::new(result_of(
                    TravelResultKind::Blocked,
                    TravelStop::BattleFailed {
                        detail: detail.clone(),
                    },
                    detail,
                    Some(current_map),
                    current_cell,
                    hops,
                    blocked,
                    notes,
                ))));
            }
            TravelStoryChangeOutcome::StoryStop {
                state,
                detail,
                choice,
            } => {
                return Ok(ChangedResolution::Stop(Box::new(result_of(
                    TravelResultKind::Blocked,
                    TravelStop::Story {
                        state,
                        detail: detail.clone(),
                        choice,
                    },
                    detail,
                    pos.map,
                    pos.cell,
                    hops,
                    blocked,
                    notes,
                ))));
            }
            TravelStoryChangeOutcome::NotStory { position: next } => {
                position = Some(next);
                story_redirected = false;
            }
            TravelStoryChangeOutcome::Settled { position: next } => {
                position = Some(next);
                story_redirected = true;
            }
        }
    }
    if !story_redirected {
        return Ok(ChangedResolution::Normal(position));
    }
    let with_map = position.as_ref().and_then(|position| position.map);
    let Some(actual) = with_map else {
        let detail = "事件地图剧情结束后读不到当前地图".to_owned();
        return Ok(ChangedResolution::Stop(Box::new(result_of(
            TravelResultKind::Unknown,
            TravelStop::PositionUnknown {
                detail: detail.clone(),
            },
            detail,
            None,
            position.as_ref().and_then(|position| position.cell),
            hops,
            blocked,
            notes,
        ))));
    };
    let landed = read_landing(
        io,
        cancel,
        is_world_map(world, actual),
        world.maps.get(&actual).copied(),
        position.as_ref().and_then(|position| position.cell),
    )
    .await?;
    let prior = planned_paths.get(path_key).copied().unwrap_or(1) - 1;
    if prior <= 0 {
        planned_paths.remove(path_key);
    } else {
        planned_paths.insert(path_key.to_owned(), prior);
    }
    Ok(ChangedResolution::Replan { actual, landed })
}

fn interrupted_result(
    outcome: &ExitOutcome,
    at_map: Option<i64>,
    at_cell: Option<Cell>,
    trip: &TripStoryTracker,
    hops: &[TravelHop],
    blocked: &[TravelBlocked],
    notes: &[String],
) -> TravelResult {
    let state = outcome
        .stop
        .clone()
        .unwrap_or_else(|| "interrupted".to_owned());
    let detail = if state == "story-map-limit" && trip.story_map_stops >= trip.max_story_redirects {
        format!(
            "这次出行里走路途中被剧情换图已经处理了 {} 次,到上限({} 次)了",
            trip.story_map_stops, trip.max_story_redirects
        )
    } else {
        outcome.detail.clone()
    };
    result_of(
        TravelResultKind::Blocked,
        TravelStop::Story {
            state,
            detail: detail.clone(),
            choice: outcome.choice.clone(),
        },
        detail,
        at_map,
        at_cell,
        hops,
        blocked,
        notes,
    )
}

/// Travel from the current map to `target` one data exit at a time. An exit that fails is
/// closed for this trip only; an unexpected destination is reported and the route replanned
/// from where the party actually is. No leave guard, no atlas, no persistent blocked list.
pub async fn travel_to_map<'a>(
    io: &'a dyn GameIO,
    cancel: &'a CancellationToken,
    target: i64,
    mut options: TravelOptions<'a>,
) -> Result<TravelResult, TravelError> {
    let mut default_session = create_move_session();
    let session: &mut MoveSession = match options.session.take() {
        Some(session) => session,
        None => &mut default_session,
    };
    let say = options.say.clone().unwrap_or_else(|| SayHook::new(|_| {}));
    travel_to_map_inner(io, cancel, target, &options, session, &say).await
}

pub(crate) async fn travel_to_map_inner<'a>(
    io: &'a dyn GameIO,
    cancel: &'a CancellationToken,
    target: i64,
    options: &TravelOptions<'a>,
    session: &mut MoveSession,
    say: &SayHook<'a>,
) -> Result<TravelResult, TravelError> {
    let limits = limits_of(options.limits.as_ref());
    let world = map_world(options.data, &options.rides, &options.script_edges);
    let mut hops: Vec<TravelHop> = Vec::new();
    let mut blocked: Vec<TravelBlocked> = Vec::new();
    let mut notes: Vec<String> = Vec::new();
    let mut unavailable: HashSet<String> = HashSet::new();
    let mut landings: HashMap<String, ObservedLanding> = HashMap::new();
    let mut riding: Option<WorldMode> = None;
    let mut planned_paths: HashMap<String, i64> = HashMap::new();
    let mut blocked_exit_tried: HashSet<String> = HashSet::new();
    let mut door_tried: HashSet<String> = HashSet::new();
    let started_ms = io.now();
    let mut trip = TripStoryTracker {
        paused_ms: 0.0,
        story_map_stops: 0,
        max_story_redirects: limits.max_story_redirects,
    };
    let start = read_position(io, cancel, ReadPositionOptions::default()).await?;
    let start_position = match start {
        ReadPositionResult::Ready { position } => position,
        ReadPositionResult::Unknown { reason, position } => {
            let detail = reason.detail.clone();
            return Ok(result_of(
                TravelResultKind::Unknown,
                TravelStop::PositionUnknown {
                    detail: detail.clone(),
                },
                detail,
                position.as_ref().and_then(|position| position.map),
                position.as_ref().and_then(|position| position.cell),
                &hops,
                &blocked,
                &notes,
            ));
        }
    };
    let Some(start_map) = start_position.map else {
        return Ok(result_of(
            TravelResultKind::Unknown,
            TravelStop::PositionUnknown {
                detail: "读不到当前地图".to_owned(),
            },
            "读不到当前地图".to_owned(),
            None,
            start_position.cell,
            &hops,
            &blocked,
            &notes,
        ));
    };
    let mut map_id = start_map;
    let mut cell = start_position.cell;
    let start_landing = read_landing(
        io,
        cancel,
        is_world_map(&world, map_id),
        world.maps.get(&map_id).copied(),
        cell,
    )
    .await?;
    cell = start_landing.cell.or(cell);
    let mut landing = cell;
    let mut layer = start_landing.layer;

    let total_attempts = limits.max_hops * 4 + 8 + limits.max_story_redirects;
    for _attempt in 0..total_attempts {
        if hops.len() as i64 >= limits.max_hops {
            return Ok(result_of(
                TravelResultKind::Blocked,
                TravelStop::HopLimit {
                    max_hops: limits.max_hops,
                },
                format!("到 {} 跳上限了", limits.max_hops),
                Some(map_id),
                cell,
                &hops,
                &blocked,
                &notes,
            ));
        }
        if limits.max_minutes.is_finite()
            && io.now() - started_ms - trip.paused_ms >= limits.max_minutes * 60_000.0
        {
            return Ok(result_of(
                TravelResultKind::Blocked,
                TravelStop::TimeLimit {
                    max_minutes: limits.max_minutes,
                },
                format!("到 {} 分钟上限了", format_js_number(limits.max_minutes)),
                Some(map_id),
                cell,
                &hops,
                &blocked,
                &notes,
            ));
        }

        let vehicles = read_vehicles(io, cancel).await;
        if !vehicles.available || !vehicles.ready {
            let detail = vehicles
                .detail
                .clone()
                .unwrap_or_else(|| "交通工具状态还没准备好(标题画面或存档载入中)".to_owned());
            return Ok(result_of(
                TravelResultKind::Unknown,
                TravelStop::VehicleState {
                    detail: detail.clone(),
                },
                detail,
                Some(map_id),
                cell,
                &hops,
                &blocked,
                &notes,
            ));
        }
        let Some(world_modes) =
            route_world_modes(io, cancel, options.data, &vehicles, Some(map_id)).await
        else {
            return Ok(result_of(
                TravelResultKind::Unknown,
                TravelStop::VehicleState {
                    detail: "读不到交通工具能走的模式".to_owned(),
                },
                "读不到交通工具能走的模式".to_owned(),
                Some(map_id),
                cell,
                &hops,
                &blocked,
                &notes,
            ));
        };
        let mut path_options = MapPathOptions::new(options.data, map_id, target, &world_modes);
        path_options.start = cell;
        path_options.start_layer = layer;
        path_options.goal = options.goal;
        path_options.goal_layer = options.goal_layer;
        path_options.unavailable = Some(&unavailable);
        path_options.landings = Some(&landings);
        path_options.rides = Some(&options.rides);
        path_options.script_edges = Some(&options.script_edges);
        path_options.flags = options.flags.as_ref();
        path_options.start_ride = riding;
        let path = find_map_path(&path_options);
        let path_hops = match path {
            MapPathResult::Failed { reason } => {
                return Ok(result_of(
                    TravelResultKind::Blocked,
                    TravelStop::NoPath {
                        detail: reason.detail.clone(),
                        gaps: reason.gaps.iter().map(|gap| gap.detail.clone()).collect(),
                    },
                    reason.detail,
                    Some(map_id),
                    cell,
                    &hops,
                    &blocked,
                    &notes,
                ));
            }
            MapPathResult::Found {
                hops,
                notes: path_notes,
                ..
            } => {
                for note in path_notes {
                    if !notes.contains(&note) {
                        notes.push(note);
                    }
                }
                hops
            }
        };
        let Some(first) = path_hops.first().cloned() else {
            return Ok(result_of(
                TravelResultKind::Arrived,
                TravelStop::Arrived,
                format!("到了地图 {target}"),
                Some(map_id),
                cell,
                &hops,
                &blocked,
                &notes,
            ));
        };
        let path_key = path_hops
            .iter()
            .map(|hop| {
                format!(
                    "{}>{}@{},{}:{}",
                    hop.from,
                    hop.to,
                    hop.cell[0],
                    hop.cell[1],
                    hop.kind.as_str()
                )
            })
            .collect::<Vec<_>>()
            .join("|");
        let path_count = planned_paths.get(&path_key).copied().unwrap_or(0) + 1;
        planned_paths.insert(path_key.clone(), path_count);
        if is_world_map(&world, map_id) && hops.len() >= 2 && path_count > 1 {
            let at = landing.or(cell);
            unavailable.insert(map_edge_key(map_id, at, first.cell, first.to, first.kind));
            blocked.push(TravelBlocked {
                from: map_id,
                cell: first.cell,
                to: first.to,
                kind: first.kind,
                reason: TravelBlockedReason::Repeated,
                detail: format!("同一条绕远路线 {path_key} 已经走过一次没到,不再走"),
            });
            continue;
        }

        if first.kind == HopKind::Script {
            let outcome = take_script_edge(
                io, cancel, options, session, say, map_id, cell, &first, &mut trip,
            )
            .await?;
            if outcome.kind == ExitKind::Interrupted {
                return Ok(interrupted_result(
                    &outcome,
                    Some(map_id),
                    cell,
                    &trip,
                    &hops,
                    &blocked,
                    &notes,
                ));
            }
            if outcome.kind == ExitKind::BattleFailed {
                return Ok(result_of(
                    TravelResultKind::Blocked,
                    TravelStop::BattleFailed {
                        detail: outcome.detail.clone(),
                    },
                    outcome.detail,
                    Some(map_id),
                    cell,
                    &hops,
                    &blocked,
                    &notes,
                ));
            }
            if outcome.kind == ExitKind::Unknown {
                return Ok(result_of(
                    TravelResultKind::Unknown,
                    TravelStop::PositionUnknown {
                        detail: outcome.detail.clone(),
                    },
                    outcome.detail,
                    Some(map_id),
                    cell,
                    &hops,
                    &blocked,
                    &notes,
                ));
            }
            if outcome.kind == ExitKind::Handoff {
                let Some(handoff) = outcome.handoff.clone() else {
                    return Ok(result_of(
                        TravelResultKind::Unknown,
                        TravelStop::PositionUnknown {
                            detail: outcome.detail.clone(),
                        },
                        outcome.detail,
                        Some(map_id),
                        cell,
                        &hops,
                        &blocked,
                        &notes,
                    ));
                };
                return Ok(result_of(
                    TravelResultKind::Blocked,
                    TravelStop::InteractHandoff { handoff },
                    outcome.detail,
                    Some(map_id),
                    cell,
                    &hops,
                    &blocked,
                    &notes,
                ));
            }
            if outcome.kind != ExitKind::Changed {
                unavailable.insert(map_edge_key(
                    map_id,
                    landing,
                    first.cell,
                    first.to,
                    HopKind::Script,
                ));
                blocked.push(TravelBlocked {
                    from: map_id,
                    cell: first.cell,
                    to: first.to,
                    kind: HopKind::Script,
                    reason: if outcome.kind == ExitKind::Blocked {
                        TravelBlockedReason::WalkFailed
                    } else {
                        TravelBlockedReason::NoMapChange
                    },
                    detail: outcome.detail.clone(),
                });
                continue;
            }
            let changed = resolve_changed_outcome(
                io,
                cancel,
                options,
                say,
                &world,
                &mut trip,
                &mut planned_paths,
                &outcome,
                first.to,
                &path_key,
                map_id,
                cell,
                &hops,
                &blocked,
                &notes,
            )
            .await?;
            let position = match changed {
                ChangedResolution::Stop(result) => return Ok(*result),
                ChangedResolution::Replan { actual, landed } => {
                    map_id = actual;
                    cell = landed.cell;
                    landing = landed.cell;
                    layer = landed.layer;
                    riding = None;
                    continue;
                }
                ChangedResolution::Normal(position) => position,
            };
            let Some(actual) = position.as_ref().and_then(|position| position.map) else {
                return Ok(result_of(
                    TravelResultKind::Unknown,
                    TravelStop::PositionUnknown {
                        detail: "用了脚本换图却没读到新地图".to_owned(),
                    },
                    "用了脚本换图却没读到新地图".to_owned(),
                    None,
                    position.as_ref().and_then(|position| position.cell),
                    &hops,
                    &blocked,
                    &notes,
                ));
            };
            let landed = read_landing(
                io,
                cancel,
                is_world_map(&world, actual),
                world.maps.get(&actual).copied(),
                position.as_ref().and_then(|position| position.cell),
            )
            .await?;
            let actual_cell = landed.cell;
            let landed_layer = landed.layer;
            if actual != first.to {
                unavailable.insert(map_edge_key(
                    map_id,
                    landing,
                    first.cell,
                    first.to,
                    HopKind::Script,
                ));
                blocked.push(TravelBlocked {
                    from: map_id,
                    cell: first.cell,
                    to: first.to,
                    kind: HopKind::Script,
                    reason: TravelBlockedReason::WrongLanding,
                    detail: format!("脚本边记录里写的是去 {},这次到了 {actual}", first.to),
                });
            } else if let Some(actual_cell) = actual_cell {
                landings.insert(
                    script_edge_key(map_id, first.cell, first.to, first.script_id.unwrap_or(0)),
                    ObservedLanding {
                        cell: actual_cell,
                        layer: landed_layer,
                    },
                );
            }
            hops.push(TravelHop {
                from: map_id,
                to: first.to,
                actual,
                cell: first.cell,
                kind: HopKind::Script,
                landing: actual_cell,
                landing_layer: landed_layer,
                changed: actual != first.to,
                direction: None,
                press: None,
                trigger: first.trigger,
            });
            map_id = actual;
            cell = actual_cell;
            landing = actual_cell;
            layer = landed_layer;
            riding = None;
            continue;
        }

        if first.kind == HopKind::Ride {
            let direction = first.direction.clone().unwrap_or_else(|| "Up".to_owned());
            let ride = match &options.ride {
                Some(action) => action.call(io, cancel, first.cell, &direction).await?,
                None => take_ride(io, cancel, first.cell, &direction).await?,
            };
            let (actual, ride_cell) = match (ride.kind, ride.map_id, ride.cell) {
                (RideKind::Rode, Some(actual), Some(ride_cell)) => (actual, ride_cell),
                _ => {
                    unavailable.insert(map_edge_key(
                        map_id,
                        landing,
                        first.cell,
                        first.to,
                        HopKind::Ride,
                    ));
                    blocked.push(TravelBlocked {
                        from: map_id,
                        cell: first.cell,
                        to: first.to,
                        kind: HopKind::Ride,
                        reason: TravelBlockedReason::RideFailed,
                        detail: ride.detail.clone(),
                    });
                    continue;
                }
            };
            let landed = read_landing(
                io,
                cancel,
                is_world_map(&world, actual),
                world.maps.get(&actual).copied(),
                Some(ride_cell),
            )
            .await?;
            let actual_cell = landed.cell;
            let landed_layer = landed.layer;
            if actual != first.to {
                unavailable.insert(map_edge_key(
                    map_id,
                    landing,
                    first.cell,
                    first.to,
                    HopKind::Ride,
                ));
            }
            hops.push(TravelHop {
                from: map_id,
                to: first.to,
                actual,
                cell: first.cell,
                kind: HopKind::Ride,
                landing: actual_cell,
                landing_layer: landed_layer,
                changed: actual != first.to,
                direction: first.direction.clone(),
                press: first.press,
                trigger: None,
            });
            map_id = actual;
            cell = actual_cell;
            landing = actual_cell;
            layer = landed_layer;
            riding = None;
            continue;
        }

        let outcome = take_exit(
            io,
            cancel,
            options,
            session,
            say,
            &world,
            &vehicles,
            map_id,
            cell,
            &first,
            &mut door_tried,
            &mut trip,
        )
        .await?;
        if outcome.kind == ExitKind::Interrupted {
            return Ok(interrupted_result(
                &outcome,
                Some(map_id),
                cell,
                &trip,
                &hops,
                &blocked,
                &notes,
            ));
        }
        if outcome.kind == ExitKind::Unknown {
            return Ok(result_of(
                TravelResultKind::Unknown,
                TravelStop::PositionUnknown {
                    detail: outcome.detail.clone(),
                },
                outcome.detail,
                Some(map_id),
                cell,
                &hops,
                &blocked,
                &notes,
            ));
        }
        if outcome.kind == ExitKind::BattleFailed {
            return Ok(result_of(
                TravelResultKind::Blocked,
                TravelStop::BattleFailed {
                    detail: outcome.detail.clone(),
                },
                outcome.detail,
                Some(map_id),
                cell,
                &hops,
                &blocked,
                &notes,
            ));
        }
        if outcome.kind == ExitKind::DoorFailed {
            // Do not turn an unknown/ambiguous door switch into a generic failed exit and
            // replan: that would replace the real reason with "no route" (task 89's report
            // requirement).
            blocked.push(TravelBlocked {
                from: map_id,
                cell: first.cell,
                to: first.to,
                kind: HopKind::Exit,
                reason: TravelBlockedReason::WalkFailed,
                detail: outcome.detail.clone(),
            });
            return Ok(result_of(
                TravelResultKind::Blocked,
                TravelStop::NoPath {
                    detail: outcome.detail.clone(),
                    gaps: Vec::new(),
                },
                outcome.detail,
                Some(map_id),
                cell,
                &hops,
                &blocked,
                &notes,
            ));
        }
        if outcome.kind == ExitKind::Vehicle {
            return Ok(result_of(
                TravelResultKind::Blocked,
                TravelStop::Vehicle {
                    mode: first.required_mode,
                    detail: outcome.detail.clone(),
                },
                outcome.detail,
                Some(map_id),
                cell,
                &hops,
                &blocked,
                &notes,
            ));
        }
        if outcome.kind == ExitKind::Handoff {
            let Some(handoff) = outcome.handoff.clone() else {
                return Ok(result_of(
                    TravelResultKind::Unknown,
                    TravelStop::PositionUnknown {
                        detail: outcome.detail.clone(),
                    },
                    outcome.detail,
                    Some(map_id),
                    cell,
                    &hops,
                    &blocked,
                    &notes,
                ));
            };
            return Ok(result_of(
                TravelResultKind::Blocked,
                TravelStop::InteractHandoff { handoff },
                outcome.detail,
                Some(map_id),
                cell,
                &hops,
                &blocked,
                &notes,
            ));
        }
        if outcome.kind != ExitKind::Changed {
            let at = landing.or(cell);
            let key = map_edge_key(map_id, at, first.cell, first.to, HopKind::Exit);
            if let Some(handler) = &options.on_blocked_exit
                && !blocked_exit_tried.contains(&key)
            {
                blocked_exit_tried.insert(key.clone());
                if handler.call(map_id, first.cell, first.to, cell).await {
                    continue;
                }
            }
            unavailable.insert(key);
            blocked.push(TravelBlocked {
                from: map_id,
                cell: first.cell,
                to: first.to,
                kind: HopKind::Exit,
                reason: if outcome.kind == ExitKind::Blocked {
                    TravelBlockedReason::WalkFailed
                } else {
                    TravelBlockedReason::NoMapChange
                },
                detail: outcome.detail.clone(),
            });
            continue;
        }
        let changed = resolve_changed_outcome(
            io,
            cancel,
            options,
            say,
            &world,
            &mut trip,
            &mut planned_paths,
            &outcome,
            first.to,
            &path_key,
            map_id,
            cell,
            &hops,
            &blocked,
            &notes,
        )
        .await?;
        let position = match changed {
            ChangedResolution::Stop(result) => return Ok(*result),
            ChangedResolution::Replan { actual, landed } => {
                map_id = actual;
                cell = landed.cell;
                landing = landed.cell;
                layer = landed.layer;
                riding = None;
                continue;
            }
            ChangedResolution::Normal(position) => position,
        };
        let Some(actual) = position.as_ref().and_then(|position| position.map) else {
            return Ok(result_of(
                TravelResultKind::Unknown,
                TravelStop::PositionUnknown {
                    detail: "到了入口却没读到新地图".to_owned(),
                },
                "到了入口却没读到新地图".to_owned(),
                None,
                position.as_ref().and_then(|position| position.cell),
                &hops,
                &blocked,
                &notes,
            ));
        };
        let landed = read_landing(
            io,
            cancel,
            is_world_map(&world, actual),
            world.maps.get(&actual).copied(),
            position.as_ref().and_then(|position| position.cell),
        )
        .await?;
        let actual_cell = landed.cell;
        let landed_layer = landed.layer;
        if actual != first.to {
            unavailable.insert(map_edge_key(
                map_id,
                landing,
                first.cell,
                first.to,
                HopKind::Exit,
            ));
            blocked.push(TravelBlocked {
                from: map_id,
                cell: first.cell,
                to: first.to,
                kind: HopKind::Exit,
                reason: TravelBlockedReason::WrongLanding,
                detail: format!("地图记录里写的是去 {},这次到了 {actual}", first.to),
            });
        } else if let Some(actual_cell) = actual_cell {
            landings.insert(
                exit_edge_key(map_id, first.cell, first.to),
                ObservedLanding {
                    cell: actual_cell,
                    layer: landed_layer,
                },
            );
        }
        hops.push(TravelHop {
            from: map_id,
            to: first.to,
            actual,
            cell: first.cell,
            kind: HopKind::Exit,
            landing: actual_cell,
            landing_layer: landed_layer,
            changed: actual != first.to,
            direction: None,
            press: None,
            trigger: None,
        });
        map_id = actual;
        cell = actual_cell;
        landing = actual_cell;
        layer = landed_layer;
        riding = if actual == first.to {
            first.after_mode
        } else {
            None
        };

        if map_id == target {
            let Some(goal) = options.goal else {
                return Ok(result_of(
                    TravelResultKind::Arrived,
                    TravelStop::Arrived,
                    format!("到了地图 {target}"),
                    Some(map_id),
                    cell,
                    &hops,
                    &blocked,
                    &notes,
                ));
            };
            let Some(cell_value) = cell else {
                return Ok(result_of(
                    TravelResultKind::Unknown,
                    TravelStop::PositionUnknown {
                        detail: "到了目标地图却没读到落点".to_owned(),
                    },
                    "到了目标地图却没读到落点".to_owned(),
                    Some(map_id),
                    cell,
                    &hops,
                    &blocked,
                    &notes,
                ));
            };
            let mut cache = create_graph_cache();
            let reach = static_reach(
                &world,
                target,
                ObservedLanding {
                    cell: cell_value,
                    layer,
                },
                goal,
                options.goal_layer,
                &mut cache,
            );
            if matches!(reach, StaticReach::Unreachable) {
                blocked.push(TravelBlocked {
                    from: map_id,
                    cell: cell_value,
                    to: map_id,
                    kind: HopKind::Exit,
                    reason: TravelBlockedReason::WrongLanding,
                    detail: format!(
                        "这次落在 {},到不了目标 {}",
                        cell_text(Some(cell_value)),
                        cell_text(Some(goal))
                    ),
                });
                continue;
            }
            return Ok(result_of(
                TravelResultKind::Arrived,
                TravelStop::Arrived,
                format!("到了地图 {target}"),
                Some(map_id),
                cell,
                &hops,
                &blocked,
                &notes,
            ));
        }
    }
    Ok(result_of(
        TravelResultKind::Blocked,
        TravelStop::RepeatedRoute {
            detail: "换了几次地图还没到,而且路线开始重复".to_owned(),
        },
        "换了几次地图还没到,而且路线开始重复".to_owned(),
        Some(map_id),
        cell,
        &hops,
        &blocked,
        &notes,
    ))
}

/// A short display line for one vehicle mode.
pub fn vehicle_text(mode: WorldMode) -> String {
    vehicle_mode_text(mode).to_owned()
}

/// Walk to one cell, leaving and re-entering the map when the target is in another block.
/// `mapId` lets a caller ask for a cell on another map; otherwise the current map is used.
pub async fn travel_to_cell<'a>(
    io: &'a dyn GameIO,
    cancel: &'a CancellationToken,
    goal: Cell,
    mut options: TravelToCellOptions<'a>,
) -> Result<TravelResult, TravelError> {
    let mut default_session = create_move_session();
    let session: &mut MoveSession = match options.options.session.take() {
        Some(session) => session,
        None => &mut default_session,
    };
    let say = options
        .options
        .say
        .clone()
        .unwrap_or_else(|| SayHook::new(|_| {}));
    let mut map_id = options.map_id;
    if let Some(wanted) = map_id {
        let here = read_position(io, cancel, ReadPositionOptions::default()).await?;
        match here {
            ReadPositionResult::Unknown { reason, position } => {
                let detail = reason.detail.clone();
                return Ok(TravelResult {
                    kind: TravelResultKind::Unknown,
                    reached: false,
                    map_id: position.as_ref().and_then(|position| position.map),
                    cell: position.as_ref().and_then(|position| position.cell),
                    hops: Vec::new(),
                    blocked: Vec::new(),
                    stop: TravelStop::PositionUnknown {
                        detail: detail.clone(),
                    },
                    detail,
                    notes: None,
                });
            }
            ReadPositionResult::Ready { position } => {
                if position.map != Some(wanted) {
                    let saved_goal = options.options.goal;
                    options.options.goal = Some(goal);
                    let out =
                        travel_to_map_inner(io, cancel, wanted, &options.options, session, &say)
                            .await;
                    options.options.goal = saved_goal;
                    let out = out?;
                    if !out.reached {
                        return Ok(out);
                    }
                    map_id = out.map_id;
                }
            }
        }
    }
    let detour =
        detour_to_cell_inner(io, cancel, goal, &mut options.options, session, &say).await?;
    match detour {
        super::types::DetourResult::Detoured {
            map_id: detour_map,
            cell,
            hops,
            detail,
        } => {
            return Ok(TravelResult {
                kind: TravelResultKind::Arrived,
                reached: true,
                map_id: Some(detour_map),
                cell: Some(cell),
                hops,
                blocked: Vec::new(),
                stop: TravelStop::Arrived,
                detail,
                notes: None,
            });
        }
        super::types::DetourResult::Unknown { detail } => {
            return Ok(TravelResult {
                kind: TravelResultKind::Unknown,
                reached: false,
                map_id,
                cell: None,
                hops: Vec::new(),
                blocked: Vec::new(),
                stop: TravelStop::PositionUnknown {
                    detail: detail.clone(),
                },
                detail,
                notes: None,
            });
        }
        super::types::DetourResult::NoEntrance { detail, .. } => {
            return Ok(TravelResult {
                kind: TravelResultKind::Blocked,
                reached: false,
                map_id,
                cell: None,
                hops: Vec::new(),
                blocked: Vec::new(),
                stop: TravelStop::NoPath {
                    detail: detail.clone(),
                    gaps: Vec::new(),
                },
                detail,
                notes: None,
            });
        }
        super::types::DetourResult::NotNeeded { .. } => {}
    }
    if map_id.is_none() {
        let here = read_position(io, cancel, ReadPositionOptions::default()).await?;
        if let ReadPositionResult::Ready { position } = here {
            map_id = position.map;
        }
    }
    if let Some(current_map) = map_id {
        let stop = ensure_entry_transport(
            io,
            cancel,
            &options.options,
            session,
            &say,
            current_map,
            goal,
        )
        .await?;
        if let Some(stop) = stop {
            let kind = if matches!(stop, EntryTransportStop::VehicleState { .. }) {
                TravelResultKind::Unknown
            } else {
                TravelResultKind::Blocked
            };
            let stop_detail = stop.detail().to_owned();
            let travel_stop: TravelStop = stop.into();
            return Ok(TravelResult {
                kind,
                reached: false,
                map_id: Some(current_map),
                cell: None,
                hops: Vec::new(),
                blocked: Vec::new(),
                stop: travel_stop,
                detail: stop_detail,
                notes: None,
            });
        }
    }
    let mut trip = TripStoryTracker {
        paused_ms: 0.0,
        story_map_stops: 0,
        max_story_redirects: resolve_story_redirect_limit(options.options.limits.as_ref()),
    };
    let mut hops: Vec<TravelHop> = Vec::new();
    let mut round = 0_i64;
    while round <= trip.max_story_redirects + 1 {
        round += 1;
        let walked = walk_to_terrain(
            io,
            cancel,
            goal,
            &options.options,
            session,
            &say,
            Some(&mut trip),
        )
        .await?;
        if walked.kind() == "interrupted"
            && matches!(
                &walked,
                NavigateResult::Interrupted(interrupted) if interrupted.stop == "story-map-limit"
            )
            && trip.story_map_stops >= trip.max_story_redirects
        {
            let detail = format!(
                "这次出行里走路途中被剧情换图已经处理了 {} 次,到上限({} 次)了",
                trip.story_map_stops, trip.max_story_redirects
            );
            return Ok(TravelResult {
                kind: TravelResultKind::Blocked,
                reached: false,
                map_id: walked.map_id().or(map_id),
                cell: walked.cell(),
                hops,
                blocked: Vec::new(),
                stop: TravelStop::Story {
                    state: "story-map-limit".to_owned(),
                    detail: detail.clone(),
                    choice: None,
                },
                detail,
                notes: None,
            });
        }
        if walked.kind() != "map-changed" {
            return Ok(detour_travel_result_of(
                &walked,
                map_id,
                walked.cell(),
                &hops,
                &[],
            ));
        }
        let mut pos = create_game_client(io, cancel).pos().await?;
        let mut by_story = matches!(
            &walked,
            NavigateResult::MapChanged(changed) if changed.by_story == Some(true)
        );
        if !by_story && !is_free_position(Some(&pos)) {
            let from_map = map_id.unwrap_or(match &walked {
                NavigateResult::MapChanged(changed) => changed.from_map_id,
                _ => 0,
            });
            let settled = settle_travel_story_change(
                io,
                cancel,
                &options.options,
                &say,
                from_map,
                pos.clone(),
                &mut trip,
            )
            .await?;
            match settled {
                TravelStoryChangeOutcome::BattleFailed { detail } => {
                    return Ok(TravelResult {
                        kind: TravelResultKind::Blocked,
                        reached: false,
                        map_id: pos.map.or(map_id),
                        cell: pos.cell,
                        hops,
                        blocked: Vec::new(),
                        stop: TravelStop::BattleFailed {
                            detail: detail.clone(),
                        },
                        detail,
                        notes: None,
                    });
                }
                TravelStoryChangeOutcome::StoryStop {
                    state,
                    detail,
                    choice,
                } => {
                    return Ok(TravelResult {
                        kind: TravelResultKind::Blocked,
                        reached: false,
                        map_id: pos.map.or(map_id),
                        cell: pos.cell,
                        hops,
                        blocked: Vec::new(),
                        stop: TravelStop::Story {
                            state,
                            detail: detail.clone(),
                            choice,
                        },
                        detail,
                        notes: None,
                    });
                }
                TravelStoryChangeOutcome::NotStory { position } => {
                    pos = position;
                    by_story = false;
                }
                TravelStoryChangeOutcome::Settled { position } => {
                    pos = position;
                    by_story = true;
                }
            }
        }
        if !by_story || map_id.is_none() {
            return Ok(detour_travel_result_of(
                &walked,
                map_id,
                pos.cell.or(walked.cell()),
                &hops,
                &[],
            ));
        }
        if pos.map == map_id {
            continue;
        }
        if pos.map.is_none() {
            return Ok(detour_travel_result_of(
                &walked,
                map_id,
                pos.cell.or(walked.cell()),
                &hops,
                &[],
            ));
        }
        let Some(current_map) = map_id else {
            return Ok(detour_travel_result_of(
                &walked,
                map_id,
                pos.cell.or(walked.cell()),
                &hops,
                &[],
            ));
        };
        let saved_goal = options.options.goal;
        let saved_limits = options.options.limits;
        options.options.goal = Some(goal);
        let mut limits = options.options.limits.unwrap_or(TravelLimits {
            max_hops: None,
            max_minutes: None,
            max_story_redirects: None,
        });
        limits.max_story_redirects = Some((trip.max_story_redirects - trip.story_map_stops).max(0));
        options.options.limits = Some(limits);
        let back =
            travel_to_map_inner(io, cancel, current_map, &options.options, session, &say).await;
        options.options.goal = saved_goal;
        options.options.limits = saved_limits;
        let back = back?;
        if !back.reached {
            return Ok(back);
        }
        hops.extend(back.hops);
    }
    let detail = format!(
        "这次出行里走路途中被剧情换图已经处理了 {} 次,到上限({} 次)了",
        trip.story_map_stops, trip.max_story_redirects
    );
    Ok(TravelResult {
        kind: TravelResultKind::Blocked,
        reached: false,
        map_id,
        cell: None,
        hops,
        blocked: Vec::new(),
        stop: TravelStop::Story {
            state: "story-map-limit".to_owned(),
            detail: detail.clone(),
            choice: None,
        },
        detail,
        notes: None,
    })
}

/// Detour result conversion used by `travelToCell` (`travelResultOf` in detour.ts).
pub(crate) fn detour_travel_result_of(
    result: &NavigateResult,
    map_id: Option<i64>,
    cell: Option<Cell>,
    hops: &[TravelHop],
    blocked: &[TravelBlocked],
) -> TravelResult {
    let mut kind = TravelResultKind::Blocked;
    let mut end_map = map_id;
    let stop = match result {
        NavigateResult::Arrived(arrived) => {
            kind = TravelResultKind::Arrived;
            end_map = Some(arrived.map_id);
            TravelStop::Arrived
        }
        NavigateResult::Unknown(unknown) => {
            kind = TravelResultKind::Unknown;
            TravelStop::PositionUnknown {
                detail: unknown.detail.clone(),
            }
        }
        NavigateResult::Interrupted(interrupted) => TravelStop::Story {
            state: interrupted.stop.clone(),
            detail: interrupted.detail.clone(),
            choice: interrupted.choice.clone(),
        },
        NavigateResult::Blocked(blocked_result) => {
            if blocked_result.reason == crate::move_::BlockedReason::BattleFailed {
                TravelStop::BattleFailed {
                    detail: blocked_result.detail.clone(),
                }
            } else {
                TravelStop::NoPath {
                    detail: blocked_result.detail.clone(),
                    gaps: Vec::new(),
                }
            }
        }
        NavigateResult::BudgetExhausted(exhausted) => TravelStop::NoPath {
            detail: exhausted.detail.clone(),
            gaps: Vec::new(),
        },
        NavigateResult::MapChanged(changed) => {
            end_map = changed.map_id.or(map_id);
            TravelStop::NoPath {
                detail: changed.detail.clone(),
                gaps: Vec::new(),
            }
        }
        NavigateResult::Carried(carried) => TravelStop::NoPath {
            detail: carried.detail.clone(),
            gaps: Vec::new(),
        },
    };
    TravelResult {
        kind,
        reached: kind == TravelResultKind::Arrived,
        map_id: end_map,
        cell,
        hops: hops.to_vec(),
        blocked: blocked.to_vec(),
        stop,
        detail: result.detail().to_owned(),
        notes: None,
    }
}

/// Same-map detour helper used by `travelToCell` (defined in `detour.rs`).
async fn detour_to_cell_inner<'a>(
    io: &'a dyn GameIO,
    cancel: &'a CancellationToken,
    goal: Cell,
    options: &mut TravelOptions<'a>,
    session: &mut MoveSession,
    say: &SayHook<'a>,
) -> Result<super::types::DetourResult, TravelError> {
    super::detour::detour_to_cell_inner(io, cancel, goal, options, session, say).await
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::path::PathBuf;
    use std::sync::Arc;

    use ffpr_data::GameDataSummary;
    use ffpr_data::query::{BuildIndexesExtras, ExportInput, StaticTables, build_indexes};
    use ffpr_data::shared::Env;
    use ffpr_data::{
        Cell, CellRect, EntityCondition, EventTrigger, GameData, MapEvent, PathCondition,
        ScriptMapEdge, ScriptMapEdgeTrigger, condition_of_entity, load_flag_graph, load_game_data,
    };
    use ffpr_io::sim::{
        Facing, GameRepository, GameState, GameStateInit, PartyMemberState, PositionState,
        SimGameIOOptions, VehicleKind, VehicleState, create_sim_game_io,
    };
    use ffpr_io::{GameIO, GameIoError};
    use serde_json::{Value, json};
    use tokio_util::sync::CancellationToken;

    use super::{
        EntryTransportStop, TravelOptions, TravelStop, ensure_entry_transport, travel_to_cell,
        travel_to_map, walk_to_terrain,
    };
    use crate::move_::{
        MoveMode, NavigateArrived, NavigateEvent, NavigateInterrupted, NavigateResult,
        NavigateTally, SayHook, create_move_session,
    };
    use crate::story::StoryScene;
    use crate::testing::pilot::FakeReply;
    use crate::testing::travel_event_map::{TravelEventMapIo, WalkReply};
    use crate::testing::travel_interact_world::{InteractChoice, InteractScript, interact_world};
    use crate::testing::travel_maps::{make_map, travel_game_data};
    use crate::testing::travel_world::{
        RouteStep, TravelState, add_route, chocobo, pos_reply, route_key, ship, travel_pilot,
    };
    use crate::travel::detour::detour_to_cell;

    fn cancel() -> CancellationToken {
        CancellationToken::new()
    }

    fn arrived(goal: Cell, map_id: i64, cell: Cell, entered_map: bool) -> NavigateResult {
        NavigateResult::Arrived(NavigateArrived {
            goal,
            map_id,
            cell,
            detail: "到了".to_owned(),
            tally: NavigateTally {
                plans: 1,
                turns: 1,
                elapsed_ms: 0.0,
                carries: 0,
                story_stops: 0,
                fight_paused_ms: 0.0,
                story_paused_ms: 0.0,
                story_map_stops: 0,
            },
            events: Vec::new(),
            trigger_cell: None,
            entered_map,
        })
    }

    fn story_flag_condition() -> PathCondition {
        condition_of_entity(&EntityCondition {
            flag: "story".to_owned(),
            index: 1,
            value: 1,
        })
    }

    fn script_edge(map_id: i64, cell: Cell, to_map: i64, landing: Cell) -> ScriptMapEdge {
        ScriptMapEdge {
            map_id,
            map_name: format!("TravelMap_{map_id}"),
            cell: Some(cell),
            trigger: ScriptMapEdgeTrigger::Step,
            object_name: "脚本换图_1".to_owned(),
            script_name: "sc_travel_1".to_owned(),
            script_id: 1,
            layer: None,
            to_map: Some(to_map),
            to_point: Some(1),
            landing: Some(landing),
            landing_layer: Some(1),
            condition: PathCondition::always(),
            entity_condition: Some(Vec::new()),
            uncertain: false,
            reason: None,
        }
    }

    #[tokio::test]
    async fn travel_to_map_leaves_a_split_map_and_comes_back_through_a_landing_in_the_goal_block() {
        let game = travel_game_data();
        let mut routes = HashMap::new();
        add_route(&mut routes, 10, [0, 0], 11, [0, 0], None, None);
        add_route(&mut routes, 11, [0, 0], 10, [4, 0], None, None);
        let script = travel_pilot(TravelState::new(10, [0, 0]), routes);
        let mut options = TravelOptions::new(&game);
        options.goal = Some([4, 0]);
        options.walk = Some(script.walk());
        let result = travel_to_map(&script.pilot, &cancel(), 10, options)
            .await
            .expect("travel_to_map");
        assert_eq!(result.kind, super::TravelResultKind::Arrived);
        assert_eq!(result.cell, Some([4, 0]));
        assert_eq!(
            result
                .hops
                .iter()
                .map(|hop| (hop.from, hop.actual))
                .collect::<Vec<_>>(),
            vec![(10, 11), (11, 10)]
        );
    }

    #[tokio::test]
    async fn a_stale_pos_cell_after_a_map_change_is_corrected_from_the_collision_reply() {
        let game = travel_game_data();
        let mut routes = HashMap::new();
        // The bridge can report the old map's exit cell with the new map id for a moment.
        add_route(&mut routes, 30, [0, 0], 31, [0, 0], None, Some([4, 0]));
        let script = travel_pilot(TravelState::new(30, [0, 0]), routes);
        {
            let state = script.state.clone();
            script.pilot.set_on(
                "pos",
                FakeReply::func(move |_fields| {
                    let guard = state.lock().unwrap_or_else(|e| e.into_inner());
                    Ok(pos_reply(
                        guard.map,
                        guard.pos_lag.unwrap_or(guard.cell),
                        Value::Object(Default::default()),
                    ))
                }),
            );
        }
        let mut options = TravelOptions::new(&game);
        options.walk = Some(script.walk());
        let result = travel_to_map(&script.pilot, &cancel(), 31, options)
            .await
            .expect("travel_to_map");
        assert_eq!(result.kind, super::TravelResultKind::Arrived);
        assert_eq!(result.cell, Some([0, 0]));
        let hop = result.hops.first().expect("hop");
        assert_eq!(hop.landing, Some([0, 0]));
    }

    #[tokio::test]
    async fn an_unexpected_landing_is_reported_and_the_route_is_replanned_from_where_the_party_is()
    {
        let game = travel_game_data();
        let mut routes = HashMap::new();
        add_route(&mut routes, 30, [0, 0], 32, [0, 0], None, None);
        add_route(&mut routes, 32, [0, 0], 33, [0, 0], None, None);
        let script = travel_pilot(TravelState::new(30, [0, 0]), routes);
        let mut options = TravelOptions::new(&game);
        options.walk = Some(script.walk());
        let result = travel_to_map(&script.pilot, &cancel(), 33, options)
            .await
            .expect("travel_to_map");
        assert_eq!(result.kind, super::TravelResultKind::Arrived);
        assert_eq!(
            result
                .hops
                .iter()
                .map(|hop| (hop.from, hop.actual, hop.changed))
                .collect::<Vec<_>>(),
            vec![(30, 32, true), (32, 33, false)]
        );
        assert!(
            result
                .blocked
                .iter()
                .any(|entry| entry.reason == super::TravelBlockedReason::WrongLanding)
        );
    }

    #[tokio::test]
    async fn an_exit_that_reaches_its_cell_but_changes_no_map_is_closed_for_this_trip() {
        let game = travel_game_data();
        let mut routes = HashMap::new();
        routes.insert(
            route_key(30, [0, 0]),
            RouteStep {
                map: 30,
                cell: [0, 0],
                entered: Some(false),
                riding: None,
                stale_pos: None,
            },
        );
        let script = travel_pilot(TravelState::new(30, [0, 0]), routes);
        let mut options = TravelOptions::new(&game);
        options.walk = Some(script.walk());
        let result = travel_to_map(&script.pilot, &cancel(), 33, options)
            .await
            .expect("travel_to_map");
        assert_eq!(result.kind, super::TravelResultKind::Blocked);
        assert!(matches!(result.stop, TravelStop::NoPath { .. }));
        assert!(
            result
                .blocked
                .iter()
                .any(|entry| entry.reason == super::TravelBlockedReason::NoMapChange)
        );
    }

    #[tokio::test]
    async fn travel_on_the_world_map_boards_a_parked_ship_sails_to_the_shore_and_walks_in() {
        let game = travel_game_data();
        let mut routes = HashMap::new();
        add_route(&mut routes, 23, [0, 0], 1, [0, 0], None, None);
        add_route(&mut routes, 1, [4, 0], 1, [4, 0], Some("Ship"), None);
        add_route(&mut routes, 1, [5, 0], 20, [1, 0], Some("Ship"), None);
        let mut state = TravelState::new(23, [0, 0]);
        state.vehicles = vec![ship(1, [2, 0], false)];
        let script = travel_pilot(state, routes);
        let mut options = TravelOptions::new(&game);
        options.goal = Some([1, 0]);
        options.walk = Some(script.walk());
        let result = travel_to_map(&script.pilot, &cancel(), 20, options)
            .await
            .expect("travel_to_map");
        assert_eq!(result.kind, super::TravelResultKind::Arrived);
        assert_eq!(
            result
                .hops
                .iter()
                .map(|hop| (hop.from, hop.actual))
                .collect::<Vec<_>>(),
            vec![(23, 1), (1, 20)]
        );
        assert!(
            script
                .calls()
                .iter()
                .any(|call| call.map == 1 && call.goal == [2, 0])
        );
        assert!(
            script
                .calls()
                .iter()
                .any(|call| call.map == 1 && call.mode == MoveMode::Ship)
        );
    }

    #[tokio::test]
    async fn a_riding_ship_steps_ashore_for_a_walk_only_world_exit_without_pressing_enter() {
        let game = travel_game_data();
        let mut routes = HashMap::new();
        add_route(&mut routes, 1, [5, 0], 20, [1, 0], Some(""), None);
        let mut state = TravelState::new(1, [4, 0]);
        state.move_state = "Ship".to_owned();
        state.vehicles = vec![ship(1, [4, 0], false)];
        let script = travel_pilot(state, routes);
        script.pilot.set_on(
            "keys",
            FakeReply::func(|_| Err(GameIoError::new("船靠岸前不应按确认"))),
        );
        let mut options = TravelOptions::new(&game);
        options.goal = Some([1, 0]);
        options.walk = Some(script.walk());
        let result = travel_to_map(&script.pilot, &cancel(), 20, options)
            .await
            .expect("travel_to_map");
        assert_eq!(result.kind, super::TravelResultKind::Arrived);
        assert_eq!(script.state().move_state, "");
        assert!(
            script
                .calls()
                .iter()
                .any(|call| call.map == 1 && call.mode == MoveMode::Walk)
        );
    }

    #[tokio::test]
    async fn a_mixed_walk_and_ship_entrance_keeps_sailing_instead_of_dismounting() {
        let game = travel_game_data();
        let mut routes = HashMap::new();
        add_route(&mut routes, 1, [5, 0], 22, [1, 0], Some("Ship"), None);
        let mut state = TravelState::new(1, [4, 0]);
        state.move_state = "Ship".to_owned();
        state.vehicles = vec![ship(1, [4, 0], false)];
        let script = travel_pilot(state, routes);
        let mut options = TravelOptions::new(&game);
        options.goal = Some([1, 0]);
        options.walk = Some(script.walk());
        let result = travel_to_map(&script.pilot, &cancel(), 22, options)
            .await
            .expect("travel_to_map");
        assert_eq!(result.kind, super::TravelResultKind::Arrived);
        assert_eq!(
            script.calls().last().map(|call| call.mode),
            Some(MoveMode::Ship)
        );
    }

    #[tokio::test]
    async fn a_ship_only_world_entrance_stops_when_the_ship_table_is_not_ready() {
        let game = travel_game_data();
        let mut routes = HashMap::new();
        add_route(&mut routes, 23, [0, 0], 1, [0, 0], None, None);
        let mut state = TravelState::new(23, [0, 0]);
        state.ready = false;
        state.vehicles = vec![ship(1, [2, 0], false)];
        let script = travel_pilot(state, routes);
        let mut options = TravelOptions::new(&game);
        options.goal = Some([1, 0]);
        options.walk = Some(script.walk());
        let result = travel_to_map(&script.pilot, &cancel(), 20, options)
            .await
            .expect("travel_to_map");
        assert_eq!(result.kind, super::TravelResultKind::Unknown);
        assert!(matches!(result.stop, TravelStop::VehicleState { .. }));
        assert_eq!(result.hops.len(), 0);
        assert_eq!(script.calls().len(), 0);
    }

    #[tokio::test]
    async fn a_flying_party_flies_over_the_sea_and_lands_before_walking_to_the_exit() {
        let game = travel_game_data();
        let mut routes = HashMap::new();
        add_route(&mut routes, 1, [5, 0], 20, [1, 0], None, None);
        let mut state = TravelState::new(1, [0, 0]);
        state.move_state = "LowFlying".to_owned();
        let script = travel_pilot(state, routes);
        let mut options = TravelOptions::new(&game);
        options.goal = Some([1, 0]);
        options.walk = Some(script.walk());
        let result = travel_to_map(&script.pilot, &cancel(), 20, options)
            .await
            .expect("travel_to_map");
        assert_eq!(result.kind, super::TravelResultKind::Arrived);
        let flying = script
            .calls()
            .into_iter()
            .find(|call| call.mode == MoveMode::Flying);
        assert_eq!(
            flying.map(|call| call.goal),
            Some([4, 0]),
            "fly beside the entrance, never onto its exit cell"
        );
    }

    #[tokio::test]
    async fn a_split_map_with_no_entrance_into_the_goal_half_reports_a_data_gap_not_a_route() {
        let game = travel_game_data();
        let script = travel_pilot(TravelState::new(35, [0, 0]), HashMap::new());
        let mut options = TravelOptions::new(&game);
        options.walk = Some(script.walk());
        let detour = detour_to_cell(&script.pilot, &cancel(), [4, 0], options)
            .await
            .expect("detour");
        match detour {
            super::super::types::DetourResult::NoEntrance { reachable, .. } => {
                assert!(reachable.iter().any(|landing| landing.cell == [4, 0]));
            }
            other => panic!("expected no-entrance, got {other:?}"),
        }
        let mut options = TravelOptions::new(&game);
        options.walk = Some(script.walk());
        let result = travel_to_cell(
            &script.pilot,
            &cancel(),
            [4, 0],
            super::TravelToCellOptions {
                options,
                map_id: Some(35),
            },
        )
        .await
        .expect("travel_to_cell");
        assert_eq!(result.kind, super::TravelResultKind::Blocked);
        assert!(matches!(result.stop, TravelStop::NoPath { .. }));
    }

    #[tokio::test]
    async fn unreadable_vehicle_state_is_unknown_and_never_plans_a_sea_route() {
        let game = travel_game_data();
        let mut state = TravelState::new(23, [0, 0]);
        state.vehicles = vec![ship(1, [2, 0], false)];
        let script = travel_pilot(state, HashMap::new());
        script.pilot.set_on_query(
            "vehicles",
            FakeReply::func(|_| Err(GameIoError::new("vehicles 读不到"))),
        );
        let mut options = TravelOptions::new(&game);
        options.goal = Some([1, 0]);
        options.walk = Some(script.walk());
        let result = travel_to_map(&script.pilot, &cancel(), 20, options)
            .await
            .expect("travel_to_map");
        assert_eq!(result.kind, super::TravelResultKind::Unknown);
        assert!(matches!(result.stop, TravelStop::VehicleState { .. }));
        assert_eq!(result.hops.len(), 0);
        assert_eq!(script.calls().len(), 0);
    }

    #[tokio::test]
    async fn travel_to_cell_walks_normally_when_the_goal_is_already_in_the_same_block() {
        let game = travel_game_data();
        let script = travel_pilot(TravelState::new(33, [0, 0]), HashMap::new());
        let mut options = TravelOptions::new(&game);
        options.walk = Some(script.walk());
        let result = travel_to_cell(
            &script.pilot,
            &cancel(),
            [0, 0],
            super::TravelToCellOptions {
                options,
                map_id: None,
            },
        )
        .await
        .expect("travel_to_cell");
        assert_eq!(result.kind, super::TravelResultKind::Arrived);
        assert!(result.reached);
    }

    #[tokio::test]
    async fn travel_executes_a_step_script_edge_by_walking_onto_its_trigger_cell() {
        let game = travel_game_data();
        let mut routes = HashMap::new();
        add_route(&mut routes, 50, [1, 0], 51, [0, 0], None, None);
        let script = travel_pilot(TravelState::new(50, [0, 0]), routes);
        let edge = script_edge(50, [1, 0], 51, [0, 0]);
        let mut options = TravelOptions::new(&game);
        options.walk = Some(script.walk());
        options.script_edges = vec![edge];
        let result = travel_to_map(&script.pilot, &cancel(), 51, options)
            .await
            .expect("travel_to_map");
        assert_eq!(result.kind, super::TravelResultKind::Arrived);
        let hop = result.hops.first().expect("hop");
        assert_eq!(hop.kind, super::HopKind::Script);
        assert_eq!(hop.trigger, Some(ScriptMapEdgeTrigger::Step));
        assert!(script.calls().iter().any(|call| call.goal == [1, 0]));
    }

    #[tokio::test]
    async fn an_examined_script_edge_pages_two_dialogs_before_its_map_change() {
        let game = travel_game_data();
        let mut script = InteractScript::new(51, [0, 0]);
        script.pages = vec!["第一页".to_owned(), "第二页".to_owned()];
        let world = interact_world(50, [0, 0], script);
        let mut edge = script_edge(50, [1, 0], 51, [0, 0]);
        edge.trigger = ScriptMapEdgeTrigger::Interact;
        let mut options = TravelOptions::new(&game);
        options.script_edges = vec![edge];
        let result = travel_to_map(&world.io, &cancel(), 51, options)
            .await
            .expect("travel_to_map");
        assert_eq!(result.kind, super::TravelResultKind::Arrived);
        let hop = result.hops.first().expect("hop");
        assert_eq!(hop.trigger, Some(ScriptMapEdgeTrigger::Interact));
        assert_eq!(world.base.state().story_pages, 2);
        assert!(world.base.flat_keys().iter().any(|key| key == "Right:60"));
    }

    #[tokio::test]
    async fn an_examined_script_edge_that_opens_a_choice_stops_travel_and_carries_the_choice() {
        let game = travel_game_data();
        let mut script = InteractScript::new(52, [0, 0]);
        script.choice = Some(InteractChoice {
            question: "要走吗?".to_owned(),
            options: vec!["是".to_owned(), "否".to_owned()],
        });
        let world = interact_world(51, [0, 0], script);
        let mut edge = script_edge(51, [1, 0], 52, [0, 0]);
        edge.trigger = ScriptMapEdgeTrigger::Interact;
        let mut options = TravelOptions::new(&game);
        options.script_edges = vec![edge];
        let result = travel_to_map(&world.io, &cancel(), 52, options)
            .await
            .expect("travel_to_map");
        assert_eq!(result.kind, super::TravelResultKind::Blocked);
        let TravelStop::InteractHandoff { handoff } = &result.stop else {
            panic!("期望交给上层处理选项");
        };
        match &handoff.scene {
            StoryScene::Choice(scene) => {
                assert_eq!(scene.choice.options, vec!["是", "否"]);
            }
            other => panic!("expected choice scene, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn travel_does_not_use_a_conditional_script_edge_without_readable_flags() {
        let game = travel_game_data();
        let script = travel_pilot(TravelState::new(50, [0, 0]), HashMap::new());
        let mut edge = script_edge(50, [1, 0], 51, [0, 0]);
        edge.condition = story_flag_condition();
        let mut options = TravelOptions::new(&game);
        options.walk = Some(script.walk());
        options.script_edges = vec![edge];
        options.flags = None;
        let result = travel_to_map(&script.pilot, &cancel(), 51, options)
            .await
            .expect("travel_to_map");
        assert_eq!(result.kind, super::TravelResultKind::Blocked);
        let TravelStop::NoPath { gaps, .. } = &result.stop else {
            panic!("期望 no-path");
        };
        assert!(gaps.iter().any(|gap| gap.contains("旗标")));
        assert_eq!(script.calls().len(), 0);
    }

    #[tokio::test]
    async fn travel_does_not_use_uncertain_script_edges_by_default() {
        let game = travel_game_data();
        let script = travel_pilot(TravelState::new(50, [0, 0]), HashMap::new());
        let mut edge = script_edge(50, [1, 0], 51, [0, 0]);
        edge.uncertain = true;
        edge.reason = Some("条件不完整".to_owned());
        let mut options = TravelOptions::new(&game);
        options.walk = Some(script.walk());
        options.script_edges = vec![edge];
        let result = travel_to_map(&script.pilot, &cancel(), 51, options)
            .await
            .expect("travel_to_map");
        assert_eq!(result.kind, super::TravelResultKind::Blocked);
        let TravelStop::NoPath { gaps, .. } = &result.stop else {
            panic!("期望 no-path");
        };
        assert!(gaps.iter().any(|gap| gap.contains("不确定")));
    }

    #[tokio::test]
    async fn a_vehicle_only_exit_walks_to_the_waiting_bird_and_boards_it_before_the_exit() {
        let game = travel_game_data();
        let mut routes = HashMap::new();
        add_route(&mut routes, 60, [4, 0], 61, [0, 0], None, None);
        let mut state = TravelState::new(60, [0, 0]);
        state.vehicles = vec![chocobo(60, [2, 0])];
        let script = travel_pilot(state, routes);
        let mut options = TravelOptions::new(&game);
        options.walk = Some(script.walk());
        let result = travel_to_map(&script.pilot, &cancel(), 61, options)
            .await
            .expect("travel_to_map");
        assert_eq!(result.kind, super::TravelResultKind::Arrived);
        assert_eq!(
            script
                .calls()
                .iter()
                .map(|call| call.goal)
                .collect::<Vec<_>>(),
            vec![[2, 0], [4, 0]]
        );
        assert_eq!(script.state().move_state, "Chocobo");
    }

    #[tokio::test]
    async fn a_walking_only_exit_dismounts_a_riding_party_before_walking_in() {
        let game = travel_game_data();
        let mut routes = HashMap::new();
        add_route(&mut routes, 62, [4, 0], 63, [0, 0], None, None);
        let mut state = TravelState::new(62, [0, 0]);
        state.move_state = "Chocobo".to_owned();
        state.vehicles = vec![chocobo(62, [0, 0])];
        let script = travel_pilot(state, routes);
        let mut options = TravelOptions::new(&game);
        options.walk = Some(script.walk());
        let result = travel_to_map(&script.pilot, &cancel(), 63, options)
            .await
            .expect("travel_to_map");
        assert_eq!(result.kind, super::TravelResultKind::Arrived);
        assert_eq!(
            script.state().move_state,
            "",
            "confirm leaves the bird before the walking-only exit"
        );
        assert_eq!(
            script
                .calls()
                .iter()
                .map(|call| call.goal)
                .collect::<Vec<_>>(),
            vec![[4, 0]]
        );
    }

    #[tokio::test]
    async fn an_exit_whose_required_vehicle_is_parked_on_another_map_reports_it_never_walks() {
        let game = travel_game_data();
        let mut state = TravelState::new(60, [0, 0]);
        state.vehicles = vec![chocobo(1, [2, 0])];
        let script = travel_pilot(state, HashMap::new());
        let mut options = TravelOptions::new(&game);
        options.walk = Some(script.walk());
        let result = travel_to_map(&script.pilot, &cancel(), 61, options)
            .await
            .expect("travel_to_map");
        assert_eq!(result.kind, super::TravelResultKind::Blocked);
        let TravelStop::Vehicle { mode, detail } = &result.stop else {
            panic!("期望 vehicle");
        };
        assert_eq!(*mode, Some(ffpr_data::WorldMode::Chocobo));
        assert!(detail.contains("没有停着的陆行鸟"), "{detail}");
    }

    #[tokio::test]
    async fn a_step_trigger_that_only_allows_the_bird_is_boarded_before_walking_onto_it() {
        let game = travel_game_data();
        let mut state = TravelState::new(64, [0, 0]);
        state.vehicles = vec![chocobo(64, [2, 0])];
        let script = travel_pilot(state, HashMap::new());
        let mut options = TravelOptions::new(&game);
        options.walk = Some(script.walk());
        let result = travel_to_cell(
            &script.pilot,
            &cancel(),
            [4, 0],
            super::TravelToCellOptions {
                options,
                map_id: Some(64),
            },
        )
        .await
        .expect("travel_to_cell");
        assert_eq!(result.kind, super::TravelResultKind::Arrived);
        assert_eq!(
            script
                .calls()
                .iter()
                .map(|call| call.goal)
                .collect::<Vec<_>>(),
            vec![[2, 0], [4, 0]]
        );
        assert_eq!(script.state().move_state, "Chocobo");
    }

    #[tokio::test]
    async fn boarding_for_a_trigger_on_another_map_is_deferred_instead_of_walking_to_its_cell_here()
    {
        let token = cancel();
        let game = travel_game_data();
        let mut state = TravelState::new(60, [0, 0]);
        state.vehicles = vec![chocobo(64, [2, 0])];
        let script = travel_pilot(state, HashMap::new());
        let mut options = TravelOptions::new(&game);
        options.walk = Some(script.walk());
        let say = SayHook::new(|_| {});
        let mut session = create_move_session();
        let stop = ensure_entry_transport(
            &script.pilot,
            &token,
            &options,
            &mut session,
            &say,
            64,
            [4, 0],
        )
        .await
        .expect("ensure_entry_transport");
        assert!(stop.is_none());
        assert!(script.calls().is_empty());
        assert_eq!(script.state().move_state, "");
        let _ = EntryTransportStop::VehicleState {
            detail: String::new(),
        };
    }

    fn interrupted_result(cell: Cell) -> NavigateResult {
        NavigateResult::Interrupted(NavigateInterrupted {
            goal: cell,
            map_id: Some(30),
            cell: Some(cell),
            detail: "剧情打断".to_owned(),
            tally: NavigateTally {
                plans: 1,
                turns: 1,
                elapsed_ms: 0.0,
                carries: 0,
                story_stops: 1,
                fight_paused_ms: 0.0,
                story_paused_ms: 0.0,
                story_map_stops: 0,
            },
            events: vec![NavigateEvent::Story {
                cell: Some(cell),
                stop: "story".to_owned(),
            }],
            stop: "story".to_owned(),
            choice: None,
        })
    }

    fn interrupted_walk<'a>() -> crate::travel::TravelWalk<'a> {
        crate::travel::TravelWalk::new(|_io, _cancel, _goal, _nav| {
            Box::pin(async move { Ok(interrupted_result([0, 0])) })
        })
    }

    fn cell_event(
        name: &str,
        file: &str,
        entity_id: i64,
        condition: Vec<EntityCondition>,
    ) -> MapEvent {
        MapEvent {
            map_id: 30,
            event: EventTrigger {
                file: file.to_owned(),
                name: name.to_owned(),
                cell: Some([0, 0]),
                rect: Some(CellRect {
                    x1: 0,
                    y1: 0,
                    x2: 0,
                    y2: 0,
                }),
                script_id: Some(1),
                object_type: Some(2),
                entity_id: Some(entity_id),
                solid: Some(None),
                encounter_group_id: None,
                monster_ids: None,
                layer: Some(file.to_owned()),
                condition: Some(condition),
                inline: false,
                allowed_transport: None,
                requires_vehicle: None,
                accept_action_direction: None,
            },
        }
    }

    fn off_event() -> MapEvent {
        cell_event(
            "sc_e_a:甲",
            "ev_a.json",
            8,
            vec![EntityCondition {
                flag: "ScenarioFlag1".to_owned(),
                index: 7,
                value: 0,
            }],
        )
    }

    fn on_event() -> MapEvent {
        cell_event(
            "sc_e_b:乙",
            "ev_b.json",
            7,
            vec![EntityCondition {
                flag: "ScenarioFlag1".to_owned(),
                index: 7,
                value: 1,
            }],
        )
    }

    fn other_event() -> MapEvent {
        cell_event(
            "sc_e_c:丙",
            "ev_c.json",
            14,
            vec![EntityCondition {
                flag: "ScenarioFlag1".to_owned(),
                index: 8,
                value: 1,
            }],
        )
    }

    fn data_with_events(events: &[MapEvent]) -> GameData {
        let mut base = travel_game_data();
        base.events.extend(events.iter().cloned());
        base
    }

    #[tokio::test]
    async fn an_exit_to_this_hops_target_map_is_success_even_when_the_last_cell_has_an_event() {
        let data = data_with_events(&[MapEvent {
            map_id: 30,
            event: EventTrigger {
                file: "ev_exit.json".to_owned(),
                name: "测试出口旁事件".to_owned(),
                cell: Some([0, 0]),
                rect: Some(CellRect {
                    x1: 0,
                    y1: 0,
                    x2: 0,
                    y2: 0,
                }),
                script_id: None,
                object_type: Some(2),
                entity_id: Some(300),
                solid: Some(None),
                encounter_group_id: None,
                monster_ids: None,
                layer: None,
                condition: Some(Vec::new()),
                inline: false,
                allowed_transport: None,
                requires_vehicle: None,
                accept_action_direction: None,
            },
        }]);
        let script = travel_pilot(TravelState::new(30, [0, 0]), HashMap::new());
        let state = script.state.clone();
        let walk = crate::travel::TravelWalk::new(move |_io, _cancel, _goal, _nav| {
            let state = state.clone();
            Box::pin(async move {
                {
                    let mut guard = state.lock().unwrap_or_else(|e| e.into_inner());
                    guard.map = 31;
                    guard.cell = [0, 0];
                }
                Ok(NavigateResult::MapChanged(
                    crate::move_::NavigateMapChanged {
                        goal: [0, 0],
                        map_id: Some(31),
                        cell: Some([0, 0]),
                        detail: "测试出口换图".to_owned(),
                        tally: NavigateTally {
                            plans: 1,
                            turns: 1,
                            elapsed_ms: 0.0,
                            carries: 0,
                            story_stops: 0,
                            fight_paused_ms: 0.0,
                            story_paused_ms: 0.0,
                            story_map_stops: 0,
                        },
                        events: Vec::new(),
                        from_map_id: 30,
                        from_cell: Some([0, 0]),
                        by_entrance: true,
                        by_story: None,
                    },
                ))
            })
        });
        let mut options = TravelOptions::new(&data);
        options.walk = Some(walk);
        let result = travel_to_map(&script.pilot, &cancel(), 31, options)
            .await
            .expect("travel_to_map");
        assert_eq!(
            result.kind,
            super::TravelResultKind::Arrived,
            "{}",
            result.detail
        );
        assert_eq!(result.map_id, Some(31));
        assert_eq!(result.hops.len(), 1);
        assert!(!result.detail.contains("路上触发了事件"));
    }

    #[tokio::test]
    async fn travel_names_the_one_event_whose_live_condition_holds_on_a_multi_event_cell() {
        let script = travel_pilot(TravelState::new(30, [0, 0]), HashMap::new());
        script.pilot.set_on_query(
            "scenarioflags",
            FakeReply::value(json!({
                "ok": true,
                "scenarioflags": {
                    "ready": true,
                    "flags": { "ScenarioFlag1[7]": 1, "ScenarioFlag1[8]": 0 },
                    "total": 2,
                },
            })),
        );
        let data = data_with_events(&[off_event(), on_event(), other_event()]);
        let mut options = TravelOptions::new(&data);
        options.walk = Some(interrupted_walk());
        let result = travel_to_map(&script.pilot, &cancel(), 31, options)
            .await
            .expect("travel_to_map");
        assert_eq!(result.kind, super::TravelResultKind::Blocked);
        assert!(
            result.detail.contains("路上 (0, 0) 触发了事件 sc_e_b:乙"),
            "{}",
            result.detail
        );
        assert!(!result.detail.contains("sc_e_a"));
        assert!(!result.detail.contains("sc_e_c"));
    }

    #[tokio::test]
    async fn travel_lists_the_cells_events_when_live_flags_cannot_be_read() {
        let script = travel_pilot(TravelState::new(30, [0, 0]), HashMap::new());
        script.pilot.set_on_query(
            "scenarioflags",
            FakeReply::value(json!({ "ok": false, "error": "旧版桥插件不支持" })),
        );
        let data = data_with_events(&[off_event(), on_event()]);
        let mut options = TravelOptions::new(&data);
        options.walk = Some(interrupted_walk());
        let result = travel_to_map(&script.pilot, &cancel(), 31, options)
            .await
            .expect("travel_to_map");
        assert_eq!(result.kind, super::TravelResultKind::Blocked);
        assert!(result.detail.contains("2 个候选事件"), "{}", result.detail);
        assert!(result.detail.contains("条件读不到"), "{}", result.detail);
        assert!(
            result.detail.contains("读 scenarioflags 失败"),
            "{}",
            result.detail
        );
    }

    #[tokio::test]
    async fn travel_says_the_cells_event_conditions_all_fail_instead_of_naming_one() {
        let script = travel_pilot(TravelState::new(30, [0, 0]), HashMap::new());
        script.pilot.set_on_query(
            "scenarioflags",
            FakeReply::value(json!({
                "ok": true,
                "scenarioflags": {
                    "ready": true,
                    "flags": { "ScenarioFlag1[7]": 1, "ScenarioFlag1[8]": 0 },
                    "total": 2,
                },
            })),
        );
        let data = data_with_events(&[off_event(), other_event()]);
        let mut options = TravelOptions::new(&data);
        options.walk = Some(interrupted_walk());
        let result = travel_to_map(&script.pilot, &cancel(), 31, options)
            .await
            .expect("travel_to_map");
        assert_eq!(result.kind, super::TravelResultKind::Blocked);
        assert!(
            result
                .detail
                .contains("(0, 0) 这一格的事件条件都不成立，可能是别的原因打断"),
            "{}",
            result.detail
        );
        assert!(!result.detail.contains("sc_e_a"));
        assert!(!result.detail.contains("sc_e_c"));
    }

    fn event_map_game_data() -> GameData {
        let maps = vec![
            make_map(
                1,
                json!({
                    "world": {
                        "width": 6,
                        "height": 1,
                        "terrain": ["3,3,3,3,3,4"],
                        "modes": { "walk": ["111111"] },
                        "points": [{ "point": 1, "cell": [0, 0], "name": "world start" }],
                    },
                    "exits": [{ "cell": [5, 0], "name": "洞窟入口", "toMap": 191, "toPoint": 1, "kind": "goto" }],
                }),
            ),
            make_map(
                191,
                json!({
                    "collision": [{ "name": "GroundCollision", "width": 3, "height": 1, "rows": ["000"] }],
                    "points": [{ "id": 1, "cell": [1, 0], "layer": 1 }],
                }),
            ),
            // Mirrors an event map like Map_40002: has worldExits only, no static exits.
            make_map(
                578,
                json!({
                    "collision": [{ "name": "GroundCollision", "width": 3, "height": 1, "rows": ["000"] }],
                    "exits": [],
                    "worldExits": [{ "to": 1, "point": 1 }],
                }),
            ),
        ];
        let count = maps.len() as i64;
        build_indexes(
            "travel-event-map-fixture",
            ExportInput {
                maps,
                items: Vec::new(),
                characters: None,
                summary: GameDataSummary {
                    game: "travel-event-map-fixture".to_owned(),
                    maps: count,
                },
            },
            StaticTables::default(),
            BuildIndexesExtras::default(),
        )
    }

    #[tokio::test]
    async fn a_mid_walk_event_map_dialog_is_settled_and_travel_continues_after_returning_to_the_world_map()
     {
        let data = event_map_game_data();
        let io = TravelEventMapIo::new();
        io.set_on_walk(|path, state| {
            if state.walk_calls == 1 {
                state.map_id = 578;
                state.cell = [1, 0];
                state.state = Some("Event".to_owned());
                state.dialog = true;
                state.dialog_lines = vec!["夜营过场第一页".to_owned()];
                return WalkReply {
                    ok: false,
                    reason: Some("map_changed".to_owned()),
                    index: Some(2),
                };
            }
            let last = path.last().copied();
            if last == Some([5, 0]) {
                state.map_id = 191;
                state.cell = [1, 0];
                return WalkReply {
                    ok: false,
                    reason: Some("map_changed".to_owned()),
                    index: Some(path.len() as i64 - 1),
                };
            }
            WalkReply::arrived()
        });
        io.set_on_story(|state| {
            if state.story_calls == 1 {
                state.dialog_lines = vec!["夜营过场第二页".to_owned()];
                return;
            }
            state.map_id = 1;
            state.cell = [2, 0];
            state.state = Some("Player".to_owned());
            state.dialog = false;
            state.dialog_lines.clear();
        });
        let result = travel_to_map(&io, &cancel(), 191, TravelOptions::new(&data))
            .await
            .expect("travel_to_map");
        assert_eq!(
            result.kind,
            super::TravelResultKind::Arrived,
            "{}",
            result.detail
        );
        assert!(result.reached);
        assert_eq!(result.map_id, Some(191));
        assert_eq!(io.state().story_calls, 2);
        assert_eq!(io.state().walk_calls, 2);
        assert!(result.blocked.is_empty());
    }

    #[tokio::test]
    async fn a_custom_walk_stub_returning_an_event_map_change_settles_the_story_and_replans_to_arrival()
     {
        let data = event_map_game_data();
        let io = Arc::new(TravelEventMapIo::new());
        io.set_on_story(|state| {
            state.map_id = 1;
            state.cell = [2, 0];
            state.state = Some("Player".to_owned());
            state.dialog = false;
            state.dialog_lines.clear();
        });
        let calls = Arc::new(std::sync::atomic::AtomicI64::new(0));
        let calls_for_walk = calls.clone();
        let io_for_walk = io.clone();
        let walk = crate::travel::TravelWalk::new(move |_io, _cancel, goal, _nav| {
            let count = calls_for_walk.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
            if count == 1 {
                io_for_walk.edit(|state| {
                    state.map_id = 578;
                    state.cell = [1, 0];
                    state.state = Some("Event".to_owned());
                    state.dialog = true;
                    state.dialog_lines = vec!["事件地图对话".to_owned()];
                });
                let changed = NavigateResult::MapChanged(crate::move_::NavigateMapChanged {
                    goal,
                    map_id: Some(578),
                    cell: Some([1, 0]),
                    detail: "中途换到地图 578".to_owned(),
                    tally: NavigateTally {
                        plans: 1,
                        turns: 1,
                        elapsed_ms: 0.0,
                        carries: 0,
                        story_stops: 0,
                        fight_paused_ms: 0.0,
                        story_paused_ms: 0.0,
                        story_map_stops: 0,
                    },
                    events: Vec::new(),
                    from_map_id: 1,
                    from_cell: Some([2, 0]),
                    by_entrance: false,
                    by_story: None,
                });
                Box::pin(async move { Ok(changed) })
            } else {
                io_for_walk.edit(|state| {
                    state.map_id = 191;
                    state.cell = [1, 0];
                    state.state = Some("Player".to_owned());
                    state.dialog = false;
                    state.dialog_lines.clear();
                });
                let arrived_result = arrived(goal, 191, [1, 0], true);
                Box::pin(async move { Ok(arrived_result) })
            }
        });
        let mut options = TravelOptions::new(&data);
        options.walk = Some(walk);
        let result = travel_to_map(io.as_ref(), &cancel(), 191, options)
            .await
            .expect("travel_to_map");
        assert_eq!(
            result.kind,
            super::TravelResultKind::Arrived,
            "{}",
            result.detail
        );
        assert_eq!(result.map_id, Some(191));
        assert_eq!(io.state().story_calls, 1);
        assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 2);
        assert!(result.blocked.is_empty());
    }

    #[tokio::test]
    async fn a_battle_inside_an_event_map_cutscene_is_fought_and_travel_continues_after_the_rest_of_the_story()
     {
        let data = event_map_game_data();
        let io = Arc::new(TravelEventMapIo::new());
        io.set_on_walk(|path, state| {
            if state.walk_calls == 1 {
                state.map_id = 578;
                state.cell = [1, 0];
                state.state = Some("Event".to_owned());
                state.dialog = true;
                state.dialog_lines = vec!["战前对话".to_owned()];
                return WalkReply {
                    ok: false,
                    reason: Some("map_changed".to_owned()),
                    index: Some(1),
                };
            }
            let last = path.last().copied();
            if last == Some([5, 0]) {
                state.map_id = 191;
                state.cell = [1, 0];
                return WalkReply {
                    ok: false,
                    reason: Some("map_changed".to_owned()),
                    index: Some(path.len() as i64 - 1),
                };
            }
            WalkReply::arrived()
        });
        io.set_on_story(|state| {
            if state.story_calls == 1 {
                state.dialog = false;
                state.dialog_lines.clear();
                state.state = Some("Battle".to_owned());
                state.battle = true;
                return;
            }
            state.map_id = 1;
            state.cell = [3, 0];
            state.state = Some("Player".to_owned());
            state.dialog = false;
            state.dialog_lines.clear();
        });
        let fights = Arc::new(std::sync::atomic::AtomicI64::new(0));
        let fights_for_hook = fights.clone();
        let io_for_fight = io.clone();
        let fight = crate::move_::FightHook::new(move || {
            let fights_for_hook = fights_for_hook.clone();
            let io_for_fight = io_for_fight.clone();
            Box::pin(async move {
                fights_for_hook.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                io_for_fight.edit(|state| {
                    state.battle = false;
                    state.state = Some("Event".to_owned());
                    state.dialog = true;
                    state.dialog_lines = vec!["战后收尾对话".to_owned()];
                });
                Ok(crate::move_::BattleStepResult {
                    ok: true,
                    detail: "测试事件战打赢".to_owned(),
                })
            })
        });
        let mut options = TravelOptions::new(&data);
        options.fight = Some(fight);
        let result = travel_to_map(io.as_ref(), &cancel(), 191, options)
            .await
            .expect("travel_to_map");
        assert_eq!(
            result.kind,
            super::TravelResultKind::Arrived,
            "{}",
            result.detail
        );
        assert_eq!(result.map_id, Some(191));
        assert_eq!(fights.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert_eq!(io.state().story_calls, 2);
        assert_eq!(io.state().walk_calls, 2);
    }

    #[tokio::test]
    async fn an_event_map_that_stays_free_with_no_exits_reports_no_route_as_usual() {
        let data = event_map_game_data();
        let io = TravelEventMapIo::new();
        io.set_on_walk(|_path, state| {
            state.map_id = 578;
            state.cell = [1, 0];
            state.state = Some("Event".to_owned());
            state.dialog = true;
            state.dialog_lines = vec!["留在事件地图的对话".to_owned()];
            WalkReply {
                ok: false,
                reason: Some("map_changed".to_owned()),
                index: Some(1),
            }
        });
        io.set_on_story(|state| {
            // Story ends free, but party remains on event map 578 which has no exits.
            state.state = Some("Player".to_owned());
            state.dialog = false;
            state.dialog_lines.clear();
        });
        let result = travel_to_map(&io, &cancel(), 191, TravelOptions::new(&data))
            .await
            .expect("travel_to_map");
        assert_eq!(result.kind, super::TravelResultKind::Blocked);
        assert!(matches!(result.stop, TravelStop::NoPath { .. }));
        assert_eq!(result.map_id, Some(578));
        assert_eq!(io.state().story_calls, 1);
        assert!(
            result.detail.contains("没有从 578 到 191 的出口路线"),
            "{}",
            result.detail
        );
    }

    #[tokio::test]
    async fn an_event_map_choice_is_handed_back_without_choosing() {
        let data = event_map_game_data();
        let io = TravelEventMapIo::new();
        io.set_on_walk(|_path, state| {
            state.map_id = 578;
            state.cell = [1, 0];
            state.state = Some("Event".to_owned());
            state.dialog = true;
            state.dialog_lines = vec!["要留在营地吗？".to_owned()];
            state.choice_open = true;
            state.choice_options = vec!["继续".to_owned(), "休息".to_owned()];
            WalkReply {
                ok: false,
                reason: Some("map_changed".to_owned()),
                index: Some(1),
            }
        });
        let result = travel_to_map(&io, &cancel(), 191, TravelOptions::new(&data))
            .await
            .expect("travel_to_map");
        assert_eq!(result.kind, super::TravelResultKind::Blocked);
        let TravelStop::Story { state, choice, .. } = &result.stop else {
            panic!("期望 story 停止");
        };
        assert_eq!(state, "choice");
        assert_eq!(
            choice.as_ref().map(|choice| choice.options.clone()),
            Some(vec!["继续".to_owned(), "休息".to_owned()])
        );
        assert!(io.state().sent_keys.is_empty());
    }

    #[tokio::test]
    async fn an_event_map_that_loads_before_its_dialog_waits_for_loading_and_continues() {
        let data = event_map_game_data();
        let io = TravelEventMapIo::new();
        let loading_polls = Arc::new(std::sync::atomic::AtomicI64::new(0));
        let polls_for_pos = loading_polls.clone();
        io.set_on_walk(|path, state| {
            if state.walk_calls == 1 {
                state.map_id = 578;
                state.cell = [1, 0];
                state.state = Some("ChangeMap".to_owned());
                state.dialog = false;
                return WalkReply {
                    ok: false,
                    reason: Some("map_changed".to_owned()),
                    index: Some(1),
                };
            }
            let last = path.last().copied();
            if last == Some([5, 0]) {
                state.map_id = 191;
                state.cell = [1, 0];
                return WalkReply {
                    ok: false,
                    reason: Some("map_changed".to_owned()),
                    index: Some(path.len() as i64 - 1),
                };
            }
            WalkReply::arrived()
        });
        io.set_on_pos(move |state| {
            if state.state.as_deref() == Some("ChangeMap") {
                let polls = polls_for_pos.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
                if polls >= 3 {
                    state.state = Some("Event".to_owned());
                    state.dialog = true;
                    state.dialog_lines = vec!["载入后的对话".to_owned()];
                }
            }
        });
        io.set_on_story(|state| {
            state.map_id = 1;
            state.cell = [2, 0];
            state.state = Some("Player".to_owned());
            state.dialog = false;
            state.dialog_lines.clear();
        });
        let result = travel_to_map(&io, &cancel(), 191, TravelOptions::new(&data))
            .await
            .expect("travel_to_map");
        assert_eq!(
            result.kind,
            super::TravelResultKind::Arrived,
            "{}",
            result.detail
        );
        assert_eq!(result.map_id, Some(191));
        assert!(loading_polls.load(std::sync::atomic::Ordering::SeqCst) >= 3);
        assert_eq!(io.state().story_calls, 1);
    }

    #[tokio::test]
    async fn a_mid_walk_story_map_limit_of_three_stops_with_a_clear_reason() {
        let data = event_map_game_data();
        let io = TravelEventMapIo::new();
        io.set_on_walk(|_path, state| {
            state.map_id = 578;
            state.cell = [1, 0];
            state.state = Some("Event".to_owned());
            state.dialog = true;
            state.dialog_lines = vec!["反复拉走".to_owned()];
            WalkReply {
                ok: false,
                reason: Some("map_changed".to_owned()),
                index: Some(1),
            }
        });
        io.set_on_story(|state| {
            state.map_id = 1;
            state.cell = [1, 0];
            state.state = Some("Player".to_owned());
            state.dialog = false;
            state.dialog_lines.clear();
        });
        let result = travel_to_map(&io, &cancel(), 191, TravelOptions::new(&data))
            .await
            .expect("travel_to_map");
        assert_eq!(result.kind, super::TravelResultKind::Blocked);
        let TravelStop::Story { state, .. } = &result.stop else {
            panic!("期望 story 停止");
        };
        assert_eq!(state, "story-map-limit");
        assert_eq!(io.state().story_calls, 3);
        assert_eq!(io.state().walk_calls, 4);
        assert!(result.detail.contains("3 次"), "{}", result.detail);
        assert!(result.detail.contains("上限"), "{}", result.detail);
    }

    #[tokio::test]
    async fn event_map_story_time_does_not_count_against_the_walk_time_limit() {
        let data = event_map_game_data();
        let io = TravelEventMapIo::new();
        io.set_on_walk(|path, state| {
            if state.walk_calls == 1 {
                state.clock += 20_000.0;
                state.map_id = 578;
                state.cell = [1, 0];
                state.state = Some("Event".to_owned());
                state.dialog = true;
                state.dialog_lines = vec!["超长夜营过场".to_owned()];
                return WalkReply {
                    ok: false,
                    reason: Some("map_changed".to_owned()),
                    index: Some(2),
                };
            }
            state.clock += 10_000.0;
            let last = path.last().copied();
            if last == Some([5, 0]) {
                state.map_id = 191;
                state.cell = [1, 0];
                return WalkReply {
                    ok: false,
                    reason: Some("map_changed".to_owned()),
                    index: Some(path.len() as i64 - 1),
                };
            }
            WalkReply::arrived()
        });
        io.set_on_story(|state| {
            // 250s exceeds both navigate's 240s world walk budget and travelToMap's 1-minute
            // limit.
            state.clock += 250_000.0;
            state.map_id = 1;
            state.cell = [2, 0];
            state.state = Some("Player".to_owned());
            state.dialog = false;
            state.dialog_lines.clear();
        });
        let mut options = TravelOptions::new(&data);
        options.limits = Some(super::TravelLimits {
            max_minutes: Some(1.0),
            ..Default::default()
        });
        let result = travel_to_map(&io, &cancel(), 191, options)
            .await
            .expect("travel_to_map");
        assert_eq!(
            result.kind,
            super::TravelResultKind::Arrived,
            "{}",
            result.detail
        );
        assert_eq!(result.map_id, Some(191));
        assert!(io.now() >= 280_000.0);
    }

    #[tokio::test]
    async fn travel_to_cell_settles_an_event_map_and_continues_or_reports_no_route_when_it_stays_there()
     {
        let data = event_map_game_data();
        let back = TravelEventMapIo::new();
        back.set_on_walk(|path, state| {
            if state.walk_calls == 1 {
                state.map_id = 578;
                state.cell = [1, 0];
                state.state = Some("Event".to_owned());
                state.dialog = true;
                state.dialog_lines = vec!["同图出行时的事件地图过场".to_owned()];
                return WalkReply {
                    ok: false,
                    reason: Some("map_changed".to_owned()),
                    index: Some(1),
                };
            }
            if let Some(last) = path.last() {
                state.cell = *last;
            }
            WalkReply::arrived()
        });
        back.set_on_story(|state| {
            state.map_id = 1;
            state.cell = [2, 0];
            state.state = Some("Player".to_owned());
            state.dialog = false;
            state.dialog_lines.clear();
        });
        let arrived_result = travel_to_cell(
            &back,
            &cancel(),
            [4, 0],
            super::TravelToCellOptions {
                options: TravelOptions::new(&data),
                map_id: Some(1),
            },
        )
        .await
        .expect("travel_to_cell");
        assert_eq!(
            arrived_result.kind,
            super::TravelResultKind::Arrived,
            "{}",
            arrived_result.detail
        );
        assert_eq!(arrived_result.map_id, Some(1));
        assert_eq!(arrived_result.cell, Some([4, 0]));

        let stuck = TravelEventMapIo::new();
        stuck.set_on_walk(|_path, state| {
            state.map_id = 578;
            state.cell = [1, 0];
            state.state = Some("Event".to_owned());
            state.dialog = true;
            state.dialog_lines = vec!["留在事件地图".to_owned()];
            WalkReply {
                ok: false,
                reason: Some("map_changed".to_owned()),
                index: Some(1),
            }
        });
        stuck.set_on_story(|state| {
            state.state = Some("Player".to_owned());
            state.dialog = false;
            state.dialog_lines.clear();
        });
        let blocked = travel_to_cell(
            &stuck,
            &cancel(),
            [4, 0],
            super::TravelToCellOptions {
                options: TravelOptions::new(&data),
                map_id: Some(1),
            },
        )
        .await
        .expect("travel_to_cell");
        assert_eq!(blocked.kind, super::TravelResultKind::Blocked);
        assert!(matches!(blocked.stop, TravelStop::NoPath { .. }));
        assert!(
            blocked.detail.contains("没有从 578 到 1 的出口路线"),
            "{}",
            blocked.detail
        );
    }

    #[tokio::test]
    async fn a_battle_on_the_way_that_drags_the_party_into_an_event_map_story_continues_to_arrival()
    {
        let data = event_map_game_data();
        let io = Arc::new(TravelEventMapIo::new());
        io.set_on_walk(|path, state| {
            if state.walk_calls == 1 {
                state.cell = [2, 0];
                state.state = Some("Battle".to_owned());
                state.battle = true;
                return WalkReply {
                    ok: false,
                    reason: Some("battle".to_owned()),
                    index: Some(2),
                };
            }
            let last = path.last().copied();
            if last == Some([5, 0]) {
                state.map_id = 191;
                state.cell = [1, 0];
                return WalkReply {
                    ok: false,
                    reason: Some("map_changed".to_owned()),
                    index: Some(path.len() as i64 - 1),
                };
            }
            WalkReply::arrived()
        });
        io.set_on_story(|state| {
            state.map_id = 1;
            state.cell = [2, 0];
            state.state = Some("Player".to_owned());
            state.dialog = false;
            state.dialog_lines.clear();
        });
        let fights = Arc::new(std::sync::atomic::AtomicI64::new(0));
        let fights_for_hook = fights.clone();
        let io_for_fight = io.clone();
        let fight = crate::move_::FightHook::new(move || {
            let fights_for_hook = fights_for_hook.clone();
            let io_for_fight = io_for_fight.clone();
            Box::pin(async move {
                fights_for_hook.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                io_for_fight.edit(|state| {
                    state.battle = false;
                    state.map_id = 578;
                    state.cell = [1, 0];
                    state.state = Some("Event".to_owned());
                    state.dialog = true;
                    state.dialog_lines = vec!["战后触发夜营过场".to_owned()];
                });
                Ok(crate::move_::BattleStepResult {
                    ok: true,
                    detail: "测试遇敌打赢".to_owned(),
                })
            })
        });
        let mut options = TravelOptions::new(&data);
        options.fight = Some(fight);
        let result = travel_to_map(io.as_ref(), &cancel(), 191, options)
            .await
            .expect("travel_to_map");
        assert_eq!(
            result.kind,
            super::TravelResultKind::Arrived,
            "{}",
            result.detail
        );
        assert_eq!(result.map_id, Some(191));
        assert_eq!(fights.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert_eq!(io.state().story_calls, 1);
    }

    #[tokio::test]
    async fn a_lost_battle_inside_an_event_map_story_reports_battle_failed() {
        let data = event_map_game_data();
        let io = TravelEventMapIo::new();
        io.set_on_walk(|_path, state| {
            state.map_id = 578;
            state.cell = [1, 0];
            state.state = Some("Event".to_owned());
            state.dialog = true;
            state.dialog_lines = vec!["战前对话".to_owned()];
            WalkReply {
                ok: false,
                reason: Some("map_changed".to_owned()),
                index: Some(1),
            }
        });
        io.set_on_story(|state| {
            state.dialog = false;
            state.dialog_lines.clear();
            state.state = Some("Battle".to_owned());
            state.battle = true;
        });
        let fight = crate::move_::FightHook::new(|| {
            Box::pin(async move {
                Ok(crate::move_::BattleStepResult {
                    ok: false,
                    detail: "测试事件战全灭".to_owned(),
                })
            })
        });
        let mut options = TravelOptions::new(&data);
        options.fight = Some(fight);
        let result = travel_to_map(&io, &cancel(), 191, options)
            .await
            .expect("travel_to_map");
        assert_eq!(result.kind, super::TravelResultKind::Blocked);
        assert!(matches!(result.stop, TravelStop::BattleFailed { .. }));
        assert!(
            result.detail.contains("测试事件战全灭"),
            "{}",
            result.detail
        );
    }

    #[tokio::test]
    async fn event_map_loading_that_does_not_finish_in_thirty_seconds_reports_a_loading_stop() {
        let data = event_map_game_data();
        let io = TravelEventMapIo::new();
        io.set_on_walk(|_path, state| {
            state.map_id = 578;
            state.cell = [1, 0];
            state.state = Some("ChangeMap".to_owned());
            state.dialog = false;
            WalkReply {
                ok: false,
                reason: Some("map_changed".to_owned()),
                index: Some(1),
            }
        });
        let result = travel_to_map(&io, &cancel(), 191, TravelOptions::new(&data))
            .await
            .expect("travel_to_map");
        assert_eq!(result.kind, super::TravelResultKind::Blocked);
        let TravelStop::Story { state, .. } = &result.stop else {
            panic!("期望 story 停止");
        };
        assert_eq!(state, "loading");
        assert!(
            result.detail.contains("载入超过 30 秒"),
            "{}",
            result.detail
        );
        assert!(io.now() >= 30_000.0);
    }

    fn sim_fixture_env() -> Env {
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

    fn sim_group_env(group: &str) -> Env {
        let root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("test")
            .join("fixtures")
            .join("io")
            .join("sim")
            .join(group)
            .to_string_lossy()
            .into_owned();
        Env::from_pairs([
            ("FFPR_DEPS", root.as_str()),
            ("FFPR_GAME_EXPORT", root.as_str()),
        ])
    }

    fn test_party() -> Vec<PartyMemberState> {
        vec![PartyMemberState {
            character_id: Some(1),
            name: "测试勇者".to_owned(),
            job_id: Some(1),
            job: "自由人".to_owned(),
            level: 1,
            hp: 30,
            max_hp: 30,
            mp: 5,
            max_mp: 5,
            statuses: Vec::new(),
            skills: Vec::new(),
            equipment: None,
            experience: None,
            stats: None,
        }]
    }

    async fn walk_terrain_setup() -> (Arc<GameData>, ffpr_io::sim::SimGameIO, GameState) {
        let env = sim_fixture_env();
        let data = load_game_data("ff1", &env).expect("fixture data");
        let repository = GameRepository::new(data.clone(), Some(env));
        let mut init = GameStateInit::new(PositionState {
            map_id: 6,
            cell: [1, 1],
            layer: Some(0),
            facing: Facing::Right,
        });
        init.party = Some(vec![PartyMemberState {
            character_id: None,
            name: "测试".to_owned(),
            job_id: None,
            job: "自由人".to_owned(),
            level: 1,
            hp: 30,
            max_hp: 30,
            mp: 0,
            max_mp: 0,
            statuses: Vec::new(),
            skills: Vec::new(),
            equipment: None,
            experience: None,
            stats: None,
        }]);
        init.vehicle = Some(VehicleState {
            kind: VehicleKind::Ship,
            map_id: 6,
            cell: [1, 1],
            riding: true,
            enabled: None,
            transportation_id: None,
        });
        let state = GameState::new(init).expect("state");
        let io = create_sim_game_io(
            state.clone(),
            repository,
            SimGameIOOptions {
                encounter_every_steps: Some(0.0),
                ..Default::default()
            },
        )
        .expect("sim io");
        (data, io, state)
    }

    #[tokio::test]
    async fn a_ship_reaches_a_sea_goal_directly_and_keeps_its_battle_hooks() {
        let token = cancel();
        let (data, io, state) = walk_terrain_setup().await;
        let seen_modes = Arc::new(std::sync::Mutex::new(Vec::<Option<MoveMode>>::new()));
        let seen_battle = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let seen_modes_hook = seen_modes.clone();
        let seen_battle_hook = seen_battle.clone();
        let state_for_walk = state.clone();
        let walk = crate::travel::TravelWalk::new(move |_inner, _cancel, goal, options| {
            seen_modes_hook
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .push(options.mode);
            seen_battle_hook.store(
                options.battle.is_some(),
                std::sync::atomic::Ordering::SeqCst,
            );
            state_for_walk.move_to(goal);
            let walked = arrived(goal, 6, goal, false);
            Box::pin(async move { Ok(walked) })
        });
        let mut options = TravelOptions::new(data.as_ref());
        options.walk = Some(walk);
        options.battle = Some(crate::battle::fight::BattleHooks::default());
        let say = SayHook::new(|_| {});
        let mut session = create_move_session();
        let walked = walk_to_terrain(&io, &token, [2, 1], &options, &mut session, &say, None)
            .await
            .expect("walk_to_terrain");
        assert_eq!(walked.kind(), "arrived");
        assert!(
            seen_modes
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .contains(&Some(MoveMode::Ship))
        );
        assert!(seen_battle.load(std::sync::atomic::Ordering::SeqCst));
        assert_eq!(state.snapshot().position.cell, [2, 1]);
        assert!(
            state
                .snapshot()
                .vehicle
                .as_ref()
                .is_some_and(|vehicle| vehicle.riding)
        );
    }

    #[tokio::test]
    async fn a_ship_docks_beside_a_land_goal_and_walks_the_last_cells() {
        let token = cancel();
        let (data, io, state) = walk_terrain_setup().await;
        state.move_to([3, 1]);
        state.set_vehicle(Some(VehicleState {
            kind: VehicleKind::Ship,
            map_id: 6,
            cell: [3, 1],
            riding: true,
            enabled: None,
            transportation_id: None,
        }));
        let options = TravelOptions::new(data.as_ref());
        let say = SayHook::new(|_| {});
        let mut session = create_move_session();
        let walked = walk_to_terrain(&io, &token, [4, 1], &options, &mut session, &say, None)
            .await
            .expect("walk_to_terrain");
        assert_eq!(walked.kind(), "arrived");
        assert_eq!(state.snapshot().position.cell, [4, 1]);
        let vehicle = state.snapshot().vehicle.expect("vehicle");
        assert!(!vehicle.riding);
        assert_ne!(vehicle.cell, [4, 1]);
    }

    async fn doors_setup() -> (
        Arc<GameData>,
        GameRepository,
        GameState,
        ffpr_io::sim::SimGameIO,
    ) {
        let env = sim_group_env("events");
        let data = load_game_data("ff1", &env).expect("fixture data");
        let graph = load_flag_graph("ff1", &env).expect("fixture graph");
        let repository = GameRepository::new(data.clone(), Some(env));
        repository.prepare(None).await.expect("repository prepare");
        let mut init = GameStateInit::new(PositionState {
            map_id: 13,
            cell: [1, 2],
            layer: Some(1),
            facing: Facing::Right,
        });
        init.party = Some(test_party());
        init.money = Some(100);
        let state = GameState::new(init).expect("state");
        let io = create_sim_game_io(
            state.clone(),
            repository.clone(),
            SimGameIOOptions {
                graph: Some(graph),
                encounter_every_steps: Some(0.0),
                ..Default::default()
            },
        )
        .expect("sim io");
        (data, repository, state, io)
    }

    #[tokio::test]
    async fn a_unique_switch_opens_the_door_collision_and_travel_continues_through_the_exit() {
        let token = cancel();
        let (data, repository, state, io) = doors_setup().await;
        assert!(
            !repository
                .can_walk(13, [2, 2], Some(1), Some(&state))
                .walkable
        );
        let mut options = TravelOptions::new(data.as_ref());
        options.say = Some(SayHook::new(|_| {}));
        let result = travel_to_map(&io, &token, 10, options)
            .await
            .expect("travel_to_map");
        assert!(result.reached, "{}", result.detail);
        assert_eq!(result.map_id, Some(10));
        assert_eq!(
            state.entity_state(13, 200).map(|entity| entity.active),
            Some(false)
        );
        assert_eq!(
            state.entity_state(13, 201).map(|entity| entity.active),
            Some(false)
        );
        assert!(
            repository
                .can_walk(13, [2, 2], Some(1), Some(&state))
                .walkable
        );
    }

    #[tokio::test]
    async fn an_unknown_switch_reports_the_blocked_door_instead_of_guessing() {
        let token = cancel();
        let (data, _repository, _state, io) = doors_setup().await;
        let mut unknown = (*data).clone();
        for map in &mut unknown.maps {
            if map.id == 13
                && let Some(doors) = map.file.doors.as_mut()
            {
                for door in doors {
                    door.switch = None;
                }
            }
        }
        for rows in unknown.indexes.maps.values_mut() {
            for map in rows {
                if map.id == 13
                    && let Some(doors) = map.file.doors.as_mut()
                {
                    for door in doors {
                        door.switch = None;
                    }
                }
            }
        }
        let options = TravelOptions::new(&unknown);
        let result = travel_to_map(&io, &token, 10, options)
            .await
            .expect("travel_to_map");
        assert!(!result.reached);
        assert!(result.detail.contains("被门"), "{}", result.detail);
        assert!(
            result.detail.contains("开关不唯一或未知"),
            "{}",
            result.detail
        );
    }
}
