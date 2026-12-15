//! Cross-map approach for a station (`docs/game-split.md` §3.5 `walkTo`, §4 `runner/station`,
//! §7 item 2). Only data exits are used; a landing that cannot reach the target cell is a
//! structured failure, never a guessed direction. 11-11 (E:2974): a world-map entrance is
//! reached by travel first; the station never searches world coordinates on an indoor map.
//!
//! Corresponds to TypeScript `src/runner/station/reach.ts`.

use std::collections::HashMap;
use std::error::Error as StdError;
use std::sync::{Mutex, OnceLock, PoisonError};

use ffpr_data::shared::Env;
use ffpr_data::{
    Cell, GameData, MapRegionOptions, ScriptMapEdge, WorldMode, build_map_region,
    load_script_map_edges, map_by_id, objects_at,
};
use ffpr_skills::battle::fight::BattleHooks;
use ffpr_skills::battle::rules::Strategy;
use ffpr_skills::interact::{
    InteractHandoff, InteractHandoffReason, InteractionKind, InteractionTarget,
};
use ffpr_skills::move_::{
    FightFuture, FightHook, MoveMode, MoveSession, NavigateError, ReadPositionOptions,
    ReadPositionResult, SayHook, read_position,
};
use ffpr_skills::story::{ChoiceScene, StoryScene};
use ffpr_skills::travel::{
    DetourResult, TravelOptions, TravelResult, TravelResultKind, TravelStop, TravelToCellOptions,
    current_transport_mode, detour_to_cell, travel_to_cell, travel_to_map,
};
use serde::ser::SerializeMap;
use serde::{Serialize, Serializer};
use tokio_util::sync::CancellationToken;

use super::battle::{BattleRunKind, FightCurrentOptions, battle_hooks_for};
use super::types::{SayFn, StationContext, StationError, StationFailureReason};

// The TS reach module keeps a WeakMap per GameData; the cache key here is the game and the
// resolved export environment. Successful edge loads (including an empty table for fixtures
// without scripts) are cached; a non-missing read error is not cached.
static SCRIPT_EDGE_CACHE: OnceLock<Mutex<HashMap<String, Vec<ScriptMapEdge>>>> = OnceLock::new();

fn script_edge_cache() -> &'static Mutex<HashMap<String, Vec<ScriptMapEdge>>> {
    SCRIPT_EDGE_CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn script_edge_cache_key(game: &str, env: &Env) -> String {
    format!(
        "{game}\0{}\0{}\0{}",
        env.get("FFPR_DEPS").unwrap_or_default(),
        env.get("FFPR_GAME_EXPORT").unwrap_or_default(),
        env.get("AGP_HOME").unwrap_or_default()
    )
}

/// `isMissingFile` walked through the JS `cause` chain (up to five levels). In Rust the
/// equivalent is an `io::Error` with `NotFound` anywhere in the `source()` chain.
fn missing_file_deep(error: &(dyn StdError + 'static)) -> bool {
    let mut current: Option<&(dyn StdError + 'static)> = Some(error);
    for _ in 0..5 {
        let Some(current_error) = current else {
            return false;
        };
        if let Some(io_error) = current_error.downcast_ref::<std::io::Error>()
            && io_error.kind() == std::io::ErrorKind::NotFound
        {
            return true;
        }
        current = current_error.source();
    }
    false
}

async fn script_edges_for(data: &GameData) -> Result<Vec<ScriptMapEdge>, StationError> {
    let env = Env::process();
    let key = script_edge_cache_key(&data.game, &env);
    if let Some(cached) = script_edge_cache()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get(&key)
        .cloned()
    {
        return Ok(cached);
    }
    let edges = match load_script_map_edges(&data.game, &env) {
        Ok(result) => result.edges,
        Err(error) => {
            if !missing_file_deep(&error) {
                return Err(StationError::Message(error.to_string()));
            }
            Vec::new()
        }
    };
    script_edge_cache()
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(key, edges.clone());
    Ok(edges)
}

fn stop_reason(stop: &TravelStop) -> StationFailureReason {
    match stop {
        TravelStop::Arrived => StationFailureReason::MoveFailed,
        TravelStop::PositionUnknown { .. } => StationFailureReason::ReadFailed,
        TravelStop::NoPath { .. } => StationFailureReason::NoPath,
        TravelStop::HopLimit { .. }
        | TravelStop::TimeLimit { .. }
        | TravelStop::RepeatedRoute { .. } => StationFailureReason::MoveFailed,
        TravelStop::Vehicle { .. } | TravelStop::VehicleState { .. } => {
            StationFailureReason::MoveFailed
        }
        TravelStop::Story { .. } => StationFailureReason::StoryFailed,
        TravelStop::InteractHandoff { .. } => StationFailureReason::StoryFailed,
        TravelStop::BattleFailed { .. } => StationFailureReason::BattleFailed,
        TravelStop::WrongLanding { .. } => StationFailureReason::WrongMap,
    }
}

/// Approach result: reached, a scene handed up unchanged, or a structured failure.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReachOutcome {
    Reached {
        map_id: i64,
        cell: Option<Cell>,
        detail: String,
    },
    /// Travel stopped on a script edge that opened a scene; the station hands it up unchanged.
    Handoff {
        handoff: InteractHandoff,
        detail: String,
    },
    Failed {
        reason: StationFailureReason,
        detail: String,
        retryable: bool,
    },
}

impl ReachOutcome {
    /// Discriminant name matching TypeScript `outcome.kind`.
    pub const fn kind(&self) -> &'static str {
        match self {
            Self::Reached { .. } => "reached",
            Self::Handoff { .. } => "handoff",
            Self::Failed { .. } => "failed",
        }
    }
}

impl Serialize for ReachOutcome {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Reached {
                map_id,
                cell,
                detail,
            } => {
                let mut map = serializer.serialize_map(Some(4))?;
                map.serialize_entry("kind", "reached")?;
                map.serialize_entry("mapId", map_id)?;
                map.serialize_entry("cell", cell)?;
                map.serialize_entry("detail", detail)?;
                map.end()
            }
            Self::Handoff { handoff, detail } => {
                #[derive(Serialize)]
                #[serde(tag = "kind", rename_all = "kebab-case")]
                enum Tagged<'a> {
                    Handoff(&'a InteractHandoff),
                }
                let mut map = serializer.serialize_map(Some(3))?;
                map.serialize_entry("kind", "handoff")?;
                map.serialize_entry("handoff", &Tagged::Handoff(handoff))?;
                map.serialize_entry("detail", detail)?;
                map.end()
            }
            Self::Failed {
                reason,
                detail,
                retryable,
            } => {
                let mut map = serializer.serialize_map(Some(4))?;
                map.serialize_entry("kind", "failed")?;
                map.serialize_entry("reason", reason)?;
                map.serialize_entry("detail", detail)?;
                map.serialize_entry("retryable", retryable)?;
                map.end()
            }
        }
    }
}

fn travel_outcome(result: &TravelResult) -> ReachOutcome {
    if result.reached {
        return ReachOutcome::Reached {
            map_id: result.map_id.unwrap_or(0),
            cell: result.cell,
            detail: result.detail.clone(),
        };
    }
    if let TravelStop::InteractHandoff { handoff } = &result.stop {
        return ReachOutcome::Handoff {
            handoff: handoff.clone(),
            detail: result.detail.clone(),
        };
    }
    if let TravelStop::Story {
        state,
        choice: Some(choice),
        ..
    } = &result.stop
        && state == "choice"
    {
        let handoff = InteractHandoff {
            reason: InteractHandoffReason::Choice,
            scene: StoryScene::Choice(ChoiceScene {
                state: Some("Message".to_owned()),
                map: result.map_id,
                choice: choice.clone(),
            }),
            target: InteractionTarget::new(
                InteractionKind::Event,
                result.map_id.unwrap_or(0),
                result.cell.unwrap_or([0, 0]),
            ),
            effects: Vec::new(),
            pages: 0,
            attempts: 0,
            detail: result.detail.clone(),
        };
        return ReachOutcome::Handoff {
            handoff,
            detail: result.detail.clone(),
        };
    }
    ReachOutcome::Failed {
        reason: stop_reason(&result.stop),
        detail: result.detail.clone(),
        retryable: result.kind == TravelResultKind::Unknown
            || matches!(result.stop, TravelStop::BattleFailed { .. }),
    }
}

/// The walking seam used by travel: every battle met on the way uses the plan's table and log,
/// matching TypeScript `planWalk`.
fn plan_walk_fight<'a>(
    context: &StationContext<'a>,
    cancel: &CancellationToken,
    kind: BattleRunKind,
    boss_tables: Option<Vec<Strategy>>,
) -> FightHook<'a> {
    let context = StationContext::clone(context);
    let cancel = cancel.clone();
    FightHook::new(move || {
        let context = context.clone();
        let cancel = cancel.clone();
        let boss_tables = boss_tables.clone();
        Box::pin(async move {
            let result = super::battle::fight_current(
                context.io,
                &cancel,
                &context,
                FightCurrentOptions {
                    kind,
                    boss_tables,
                    ..Default::default()
                },
            )
            .await
            .map_err(|error| NavigateError::Failed(error.to_string()))?;
            Ok(ffpr_skills::move_::BattleStepResult {
                ok: result.ok,
                detail: result.detail,
            })
        }) as FightFuture<'a>
    })
}

fn rebind_fight<'a: 'b, 'b>(hook: &FightHook<'a>) -> FightHook<'b> {
    let original = hook.clone();
    FightHook::new(move || {
        let original = original.clone();
        let future: FightFuture<'b> = Box::pin(async move { original.call().await });
        future
    })
}

#[allow(clippy::too_many_arguments)]
fn build_travel_options<'a: 'b, 'b>(
    data: &'b GameData,
    session: &'b mut MoveSession,
    mode: Option<MoveMode>,
    goal: Option<Cell>,
    battle: BattleHooks,
    fight: &FightHook<'a>,
    say: Option<&SayFn>,
    script_edges: Vec<ScriptMapEdge>,
    step_event_cells: Option<Vec<Cell>>,
) -> TravelOptions<'b> {
    let mut options = TravelOptions::new(data);
    options.session = Some(session);
    options.mode = mode;
    options.goal = goal;
    options.battle = Some(battle);
    options.fight = Some(rebind_fight(fight));
    options.script_edges = script_edges;
    options.step_event_cells = step_event_cells;
    options.say = say.map(|say| {
        let say = say.clone();
        SayHook::new(move |line: &str| say(line))
    });
    options
}

fn take_session(context: &StationContext<'_>) -> MoveSession {
    context
        .session
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
}

fn store_session(context: &StationContext<'_>, session: MoveSession) {
    *context
        .session
        .lock()
        .unwrap_or_else(PoisonError::into_inner) = session;
}

async fn detour_with_plan<'a>(
    context: &StationContext<'a>,
    cancel: &CancellationToken,
    goal: Cell,
    boss_tables: Option<&[Strategy]>,
) -> Result<DetourResult, StationError> {
    let script_edges = script_edges_for(context.data).await?;
    let battle = battle_hooks_for(&context.segment);
    let fight = plan_walk_fight(
        context,
        cancel,
        BattleRunKind::Normal,
        boss_tables.map(<[Strategy]>::to_vec),
    );
    let mut session = take_session(context);
    let options = build_travel_options(
        context.data,
        &mut session,
        None,
        None,
        battle,
        &fight,
        context.say.as_ref(),
        script_edges,
        None,
    );
    let result = detour_to_cell(context.io, cancel, goal, options).await;
    store_session(context, session);
    result.map_err(|error| StationError::Message(error.to_string()))
}

/**
 * A same-map target in another static block is reached by leaving and re-entering the map.
 * `detourToCell` only walks when the data proves the direct route impossible; “unknown” keeps
 * the old behaviour of letting interact try, while “no-entrance” is a real no-path failure.
 */
async fn same_map_reach<'a>(
    context: &StationContext<'a>,
    cancel: &CancellationToken,
    map_id: i64,
    cell: Cell,
    boss_tables: Option<&[Strategy]>,
) -> Result<ReachOutcome, StationError> {
    let Some(map) = map_by_id(context.data, map_id).value else {
        return Ok(ReachOutcome::Reached {
            map_id,
            cell: Some(cell),
            detail: format!("地图 {map_id} 不在数据里"),
        });
    };
    let region = build_map_region(&map, &MapRegionOptions::default());
    let objects = objects_at(context.data, map_id, cell).value;
    let solid = objects.as_ref().is_some_and(|objects| {
        !objects.chests.is_empty()
            || !objects.npcs.is_empty()
            || objects
                .events
                .iter()
                .any(|event| event.solid == Some(Some(true)))
    });
    if let Some(region) = &region
        && (solid || region.blocks_at(cell, None).is_empty())
    {
        // A chest/NPC may sit on a wall or solid cell and be used from a neighbour. Walk to a
        // standable neighbour first so a target in another static block still gets the detour;
        // interact then faces the object from there.
        for (dx, dy) in [(0, -1), (0, 1), (-1, 0), (1, 0)] {
            let stand: Cell = [cell[0] + dx, cell[1] + dy];
            if region.blocks_at(stand, None).is_empty() {
                continue;
            }
            let detour = detour_with_plan(context, cancel, stand, boss_tables).await?;
            match detour {
                DetourResult::Detoured {
                    map_id: detour_map,
                    cell: detour_cell,
                    detail,
                    ..
                } => {
                    return Ok(ReachOutcome::Reached {
                        map_id: detour_map,
                        cell: Some(detour_cell),
                        detail,
                    });
                }
                DetourResult::NotNeeded { .. } => {
                    return Ok(ReachOutcome::Reached {
                        map_id,
                        cell: Some(stand),
                        detail: format!("目标格不是可站格，先到旁边的 {},{}", stand[0], stand[1]),
                    });
                }
                DetourResult::Unknown { detail } => {
                    return Ok(ReachOutcome::Reached {
                        map_id,
                        cell: Some(stand),
                        detail: format!(
                            "绕路判断不了，先到旁边的 {},{}：{}",
                            stand[0], stand[1], detail
                        ),
                    });
                }
                DetourResult::NoEntrance { .. } => {}
            }
        }
        return Ok(ReachOutcome::Reached {
            map_id,
            cell: Some(cell),
            detail: format!(
                "目标格 {},{} 不是可站格，交给交互从旁边处理",
                cell[0], cell[1]
            ),
        });
    }
    let detour = detour_with_plan(context, cancel, cell, boss_tables).await?;
    match detour {
        DetourResult::Detoured {
            map_id: detour_map,
            cell: detour_cell,
            detail,
            ..
        } => Ok(ReachOutcome::Reached {
            map_id: detour_map,
            cell: Some(detour_cell),
            detail,
        }),
        DetourResult::NotNeeded { detail } => Ok(ReachOutcome::Reached {
            map_id,
            cell: Some(cell),
            detail,
        }),
        DetourResult::NoEntrance { detail, .. } => Ok(ReachOutcome::Failed {
            reason: StationFailureReason::NoPath,
            detail,
            retryable: false,
        }),
        DetourResult::Unknown { detail } => Ok(ReachOutcome::Reached {
            map_id,
            cell: Some(cell),
            detail: format!("绕路判断不了，交给交互再试：{detail}"),
        }),
    }
}

/// The world terrain mode for reaching a trigger: the party's current ride, not a guess.
async fn reach_mode(context: &StationContext<'_>, cancel: &CancellationToken) -> MoveMode {
    match current_transport_mode(context.io, cancel).await {
        Some(WorldMode::Ship) => MoveMode::Ship,
        Some(WorldMode::Drake | WorldMode::Airship) => MoveMode::Flying,
        _ => MoveMode::Walk,
    }
}

/// Get onto `mapId` near `cell`. Same-map stations leave the walking to `skills/interact`,
/// which picks a stand side; a map change is executed by `skills/travel` with the target cell as
/// the final-block check.
pub async fn reach_map<'a>(
    context: &StationContext<'a>,
    cancel: &CancellationToken,
    map_id: i64,
    cell: Option<Cell>,
    boss_tables: Option<&[Strategy]>,
) -> Result<ReachOutcome, StationError> {
    let position = read_position(context.io, cancel, ReadPositionOptions::default()).await?;
    match position {
        ReadPositionResult::Unknown { reason, .. } => {
            return Ok(ReachOutcome::Failed {
                reason: StationFailureReason::ReadFailed,
                detail: format!("读位置失败:{}", reason.detail),
                retryable: true,
            });
        }
        ReadPositionResult::Ready { position } => {
            if position.map == Some(map_id) {
                return match cell {
                    None => Ok(ReachOutcome::Reached {
                        map_id,
                        cell: position.cell,
                        detail: format!("已经在地图 {map_id}"),
                    }),
                    Some(cell) => same_map_reach(context, cancel, map_id, cell, boss_tables).await,
                };
            }
        }
    }
    let mode = reach_mode(context, cancel).await;
    let script_edges = script_edges_for(context.data).await?;
    let battle = battle_hooks_for(&context.segment);
    let fight = plan_walk_fight(
        context,
        cancel,
        BattleRunKind::Normal,
        boss_tables.map(<[Strategy]>::to_vec),
    );
    let mut session = take_session(context);
    let options = build_travel_options(
        context.data,
        &mut session,
        Some(mode),
        cell,
        battle,
        &fight,
        context.say.as_ref(),
        script_edges,
        None,
    );
    let result = travel_to_map(context.io, cancel, map_id, options).await;
    store_session(context, session);
    let result = result.map_err(|error| StationError::Message(error.to_string()))?;
    Ok(travel_outcome(&result))
}

/// Options for [`reach_cell`], matching the options object of TypeScript `reachCell`.
pub struct ReachCellOptions<'a> {
    pub kind: BattleRunKind,
    pub boss_tables: Option<Vec<Strategy>>,
    pub fight: Option<FightHook<'a>>,
    /// The cells of the step event; a battle there belongs to its script.
    pub step_event_cells: Option<Vec<Cell>>,
}

impl Default for ReachCellOptions<'_> {
    fn default() -> Self {
        Self {
            kind: BattleRunKind::Normal,
            boss_tables: None,
            fight: None,
            step_event_cells: None,
        }
    }
}

/// Walk onto one exact cell, crossing maps when the caller gave a different map id.
pub async fn reach_cell<'a>(
    context: &StationContext<'a>,
    cancel: &CancellationToken,
    map_id: i64,
    cell: Cell,
    options: ReachCellOptions<'a>,
) -> Result<ReachOutcome, StationError> {
    let mode = reach_mode(context, cancel).await;
    let script_edges = script_edges_for(context.data).await?;
    let battle = battle_hooks_for(&context.segment);
    let fight = match options.fight {
        Some(fight) => fight,
        None => plan_walk_fight(context, cancel, options.kind, options.boss_tables),
    };
    let mut session = take_session(context);
    let options = TravelToCellOptions {
        options: build_travel_options(
            context.data,
            &mut session,
            Some(mode),
            None,
            battle,
            &fight,
            context.say.as_ref(),
            script_edges,
            options.step_event_cells,
        ),
        map_id: Some(map_id),
    };
    let result = travel_to_cell(context.io, cancel, cell, options).await;
    store_session(context, session);
    let result = result.map_err(|error| StationError::Message(error.to_string()))?;
    Ok(travel_outcome(&result))
}

#[cfg(test)]
mod tests {
    use tokio_util::sync::CancellationToken;

    use crate::testing::station_fake_game::{
        FakeGame, FakeGameOptions, FakeGameStart, create_fake_game, empty_behaviors,
    };
    use crate::testing::station_helpers::{MemoryLog, segment, station_context};

    use super::{ReachCellOptions, ReachOutcome, reach_cell, reach_map};

    fn game(map_id: i64, cell: [i64; 2]) -> FakeGame {
        create_fake_game(
            FakeGameStart {
                map_id,
                cell,
                facing: None,
            },
            empty_behaviors(),
            FakeGameOptions::default(),
        )
        .expect("station fake game")
    }

    #[tokio::test]
    async fn reach_map_reports_already_on_the_target_map() {
        let fake = game(10, [1, 1]);
        let log = MemoryLog::new();
        let context = station_context(
            &fake.io,
            fake.data.as_ref(),
            &log,
            segment(Vec::new()),
            Default::default(),
        );
        let cancel = CancellationToken::new();

        let outcome = reach_map(&context, &cancel, 10, None, None)
            .await
            .expect("reach_map");

        assert_eq!(
            outcome,
            ReachOutcome::Reached {
                map_id: 10,
                cell: Some([1, 1]),
                detail: "已经在地图 10".to_owned(),
            }
        );
    }

    #[tokio::test]
    async fn reach_map_walks_to_a_reachable_cell_on_the_same_map() {
        let fake = game(10, [1, 1]);
        let log = MemoryLog::new();
        let context = station_context(
            &fake.io,
            fake.data.as_ref(),
            &log,
            segment(Vec::new()),
            Default::default(),
        );
        let cancel = CancellationToken::new();

        let outcome = reach_map(&context, &cancel, 10, Some([2, 1]), None)
            .await
            .expect("reach_map");

        match outcome {
            ReachOutcome::Reached {
                map_id,
                cell,
                detail,
            } => {
                assert_eq!(map_id, 10);
                assert_eq!(cell, Some([2, 1]));
                assert_eq!(detail, "目标就在当前连通区");
            }
            other => panic!("expected reached, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn reach_map_reports_a_non_standable_cell_without_a_neighbour() {
        let fake = game(10, [1, 1]);
        let log = MemoryLog::new();
        let context = station_context(
            &fake.io,
            fake.data.as_ref(),
            &log,
            segment(Vec::new()),
            Default::default(),
        );
        let cancel = CancellationToken::new();

        let outcome = reach_map(&context, &cancel, 10, Some([0, 0]), None)
            .await
            .expect("reach_map");

        match outcome {
            ReachOutcome::Reached {
                map_id,
                cell,
                detail,
            } => {
                assert_eq!(map_id, 10);
                assert_eq!(cell, Some([0, 0]));
                assert_eq!(detail, "目标格 0,0 不是可站格，交给交互从旁边处理");
            }
            other => panic!("expected reached, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn reach_map_fails_with_no_path_when_the_target_map_is_unreachable() {
        let fake = game(10, [1, 1]);
        let log = MemoryLog::new();
        let context = station_context(
            &fake.io,
            fake.data.as_ref(),
            &log,
            segment(Vec::new()),
            Default::default(),
        );
        let cancel = CancellationToken::new();

        let outcome = reach_map(&context, &cancel, 13, None, None)
            .await
            .expect("reach_map");

        match outcome {
            ReachOutcome::Failed {
                reason,
                detail,
                retryable,
            } => {
                assert_eq!(reason, crate::station::StationFailureReason::NoPath);
                assert!(!retryable);
                assert_eq!(detail, "地图数据里没有从 10 到 13 的出口路线");
            }
            other => panic!("expected failed, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn reach_cell_walks_onto_the_target_cell_on_the_same_map() {
        let fake = game(10, [1, 1]);
        let log = MemoryLog::new();
        let context = station_context(
            &fake.io,
            fake.data.as_ref(),
            &log,
            segment(Vec::new()),
            Default::default(),
        );
        let cancel = CancellationToken::new();

        let outcome = reach_cell(&context, &cancel, 10, [2, 2], ReachCellOptions::default())
            .await
            .expect("reach_cell");

        match outcome {
            ReachOutcome::Reached { map_id, cell, .. } => {
                assert_eq!(map_id, 10);
                assert_eq!(cell, Some([2, 2]));
            }
            other => panic!("expected reached, got {other:?}"),
        }
        let snapshot = fake.state.snapshot();
        assert_eq!(snapshot.position.map_id, 10);
        assert_eq!(snapshot.position.cell, [2, 2]);
    }

    #[tokio::test]
    async fn reach_cell_crosses_maps_to_the_goal_cell() {
        let fake = game(10, [1, 1]);
        let log = MemoryLog::new();
        let context = station_context(
            &fake.io,
            fake.data.as_ref(),
            &log,
            segment(Vec::new()),
            Default::default(),
        );
        let cancel = CancellationToken::new();

        let outcome = reach_cell(&context, &cancel, 14, [3, 1], ReachCellOptions::default())
            .await
            .expect("reach_cell");

        match outcome {
            ReachOutcome::Reached { map_id, cell, .. } => {
                assert_eq!(map_id, 14);
                assert_eq!(cell, Some([3, 1]));
            }
            other => panic!("expected reached, got {other:?}"),
        }
        let snapshot = fake.state.snapshot();
        assert_eq!(snapshot.position.map_id, 14);
        assert_eq!(snapshot.position.cell, [3, 1]);
    }

    #[tokio::test]
    async fn reach_cell_fails_when_the_target_map_cannot_be_reached() {
        let fake = game(10, [1, 1]);
        let log = MemoryLog::new();
        let context = station_context(
            &fake.io,
            fake.data.as_ref(),
            &log,
            segment(Vec::new()),
            Default::default(),
        );
        let cancel = CancellationToken::new();

        let outcome = reach_cell(&context, &cancel, 13, [1, 1], ReachCellOptions::default())
            .await
            .expect("reach_cell");

        match outcome {
            ReachOutcome::Failed {
                reason,
                detail,
                retryable,
            } => {
                assert_eq!(reason, crate::station::StationFailureReason::NoPath);
                assert!(!retryable);
                assert_eq!(detail, "地图数据里没有从 10 到 13 的出口路线");
            }
            other => panic!("expected failed, got {other:?}"),
        }
    }
}
