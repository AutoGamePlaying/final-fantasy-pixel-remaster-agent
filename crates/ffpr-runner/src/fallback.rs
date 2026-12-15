//! Chapter-level fallback (`docs/game-split.md` §3.6 `walkTo`/`runGrowth`/`grindForBoss`/
//! `goRestore`/`checkpoint`, §4 `runner/fallback`, §5 task K and §7 item 5; `docs/rust-plan.md`
//! §2). The station and segment layers already retry one retryable station and skip optional ones;
//! this module handles what one segment cannot: walk to a planned growth spot, grind until a
//! level, sleep or investigate the exact planned restore point, return to where the run stopped,
//! and recover from the game-over prompt by loading slot 20.
//!
//! Every attempt is bounded (attempt count in the plan, minutes for walking/grinding). A failed
//! chapter-level recovery is a chapter block, never the next station's failure (C:912). The
//! caller only gets structured outcomes; it writes the `fallback`/`blocked` log events and the
//! chapter progress itself.
//!
//! Corresponds to TypeScript `src/runner/fallback.ts`.

use std::collections::HashSet;
use std::fmt;
use std::future::Future;
use std::pin::Pin;
use std::sync::{Arc, PoisonError};

use ffpr_data::{Cell, FlagGraph, GameData};
use ffpr_io::GameIO;
use ffpr_skills::menu::MenuError;
use ffpr_skills::{
    HealPartyOptions, MoveSession, RecoveryError, RestAtOptions, RestResult, RestTarget, SayHook,
    SnapshotRead, TravelError, TravelLimits, TravelOptions, TravelToCellOptions, heal_party,
    read_snapshot, recover_from_gameover, rest_at, travel_to_cell,
};
use serde::Serialize;
use thiserror::Error;
use tokio_util::sync::CancellationToken;

use crate::plan::types::serialize_js_f64;
use crate::plan::{ChapterGrowthTarget, ChapterPlan, MapReference, SegmentPlan, StationTarget};
use crate::station::{
    ResolveOutcome, RunnerContext, SayFn, StationError, StationOutcome, StationRun, observe,
    read_party_health, resolve_target, run_growth,
};

/// Old `GROWTH_WALK_BUDGET_MS` / `RESTORE_WALK_BUDGET_MS` and `BOSS_GRIND_MINUTES`.
pub const DEFAULT_CHAPTER_LIMITS: ChapterLimits = ChapterLimits {
    retries: 2,
    boss_tries: 1,
    boss_levels: 1,
    growth_retries: 2,
    growth_walk_minutes: 15.0,
    restore_walk_minutes: 15.0,
    boss_grind_minutes: 30.0,
    max_restore_tries: 4,
    max_gameover_recoveries: 2,
};

/// Chapter-level fallback budgets.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ChapterLimits {
    /// Route retries after a whole segment failed at a station.
    pub retries: i64,
    /// `fallback.bossLost.tries`: how many grind-and-retry rounds a boss gets.
    pub boss_tries: i64,
    /// `fallback.bossLost.levels`: levels gained before a boss retry.
    pub boss_levels: i64,
    /// Deferred growth targets are retried at this many later segment boundaries.
    pub growth_retries: i64,
    #[serde(serialize_with = "serialize_js_f64")]
    pub growth_walk_minutes: f64,
    #[serde(serialize_with = "serialize_js_f64")]
    pub restore_walk_minutes: f64,
    #[serde(serialize_with = "serialize_js_f64")]
    pub boss_grind_minutes: f64,
    /// Restore/inn candidates tried before the chapter blocks.
    pub max_restore_tries: i64,
    pub max_gameover_recoveries: i64,
}

/// Optional per-field overrides passed to [`chapter_limits`].
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ChapterLimitsOverrides {
    pub retries: Option<i64>,
    pub boss_tries: Option<i64>,
    pub boss_levels: Option<i64>,
    pub growth_retries: Option<i64>,
    pub growth_walk_minutes: Option<f64>,
    pub restore_walk_minutes: Option<f64>,
    pub boss_grind_minutes: Option<f64>,
    pub max_restore_tries: Option<i64>,
    pub max_gameover_recoveries: Option<i64>,
}

/// Errors propagated by chapter-level fallback helpers.
#[derive(Debug, Error)]
pub enum FallbackError {
    #[error("{label} 不能是负数，收到 {value}")]
    NegativeLimit { label: &'static str, value: i64 },
    #[error(transparent)]
    Station(#[from] StationError),
    #[error(transparent)]
    Travel(#[from] TravelError),
    #[error(transparent)]
    Recovery(#[from] RecoveryError),
    #[error(transparent)]
    Menu(#[from] MenuError),
}

fn is_abort_error(error: &dyn fmt::Display, cancel: &CancellationToken) -> bool {
    if cancel.is_cancelled() {
        return true;
    }
    let text = error.to_string();
    text == "操作已取消" || text.contains("操作已取消")
}

fn non_negative(value: i64, label: &'static str) -> Result<i64, FallbackError> {
    if value < 0 {
        return Err(FallbackError::NegativeLimit { label, value });
    }
    Ok(value)
}

/// Plan fallback values win; test/host overrides only replace named bounds.
pub fn chapter_limits(
    plan: &ChapterPlan,
    overrides: ChapterLimitsOverrides,
) -> Result<ChapterLimits, FallbackError> {
    let base = ChapterLimits {
        retries: non_negative(plan.fallback.retries, "fallback.retries")?,
        boss_tries: non_negative(plan.fallback.boss_lost.tries, "fallback.bossLost.tries")?,
        boss_levels: non_negative(plan.fallback.boss_lost.levels, "fallback.bossLost.levels")?,
        ..DEFAULT_CHAPTER_LIMITS
    };
    Ok(ChapterLimits {
        retries: overrides.retries.unwrap_or(base.retries),
        boss_tries: overrides.boss_tries.unwrap_or(base.boss_tries),
        boss_levels: overrides.boss_levels.unwrap_or(base.boss_levels),
        growth_retries: overrides.growth_retries.unwrap_or(base.growth_retries),
        growth_walk_minutes: overrides
            .growth_walk_minutes
            .unwrap_or(base.growth_walk_minutes),
        restore_walk_minutes: overrides
            .restore_walk_minutes
            .unwrap_or(base.restore_walk_minutes),
        boss_grind_minutes: overrides
            .boss_grind_minutes
            .unwrap_or(base.boss_grind_minutes),
        max_restore_tries: overrides
            .max_restore_tries
            .unwrap_or(base.max_restore_tries),
        max_gameover_recoveries: overrides
            .max_gameover_recoveries
            .unwrap_or(base.max_gameover_recoveries),
    })
}

/// Outcome of [`checkpoint`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum CheckpointResult {
    Ok { healed: bool, detail: String },
    Blocked { detail: String },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum PointCandidateKind {
    Save,
    Restore,
}

struct RestCandidate {
    target: RestTarget,
    map_id: i64,
    cell: Cell,
    label: String,
}

fn same_cell(left: Cell, right: Cell) -> bool {
    left[0] == right[0] && left[1] == right[1]
}

fn target_map_id(target: &StationTarget) -> Option<i64> {
    match target {
        StationTarget::Map(reference) => Some(reference.map_id),
        StationTarget::Event(reference) => Some(reference.map_id),
        StationTarget::Npc(reference) => Some(reference.map_id),
        StationTarget::Chest(reference) => Some(reference.map_id),
        StationTarget::HiddenItem(reference) => Some(reference.map_id),
        StationTarget::Exit(reference) => Some(reference.map_id),
        StationTarget::SavePoint(reference) => Some(reference.map_id),
        StationTarget::RestorePoint(reference) => Some(reference.map_id),
        StationTarget::Shop(_) | StationTarget::Boss(_) => None,
    }
}

fn planned_maps(plan: &ChapterPlan) -> HashSet<i64> {
    let mut maps = HashSet::new();
    for segment in &plan.segments {
        for station in &segment.stations {
            if let Some(map_id) = target_map_id(&station.target) {
                maps.insert(map_id);
            }
        }
    }
    for growth in &plan.growth {
        maps.insert(growth.where_map.map_id);
    }
    if let Some(boss_where) = plan.fallback.boss_lost.where_map.as_ref() {
        maps.insert(boss_where.map_id);
    }
    maps
}

fn point_candidate(
    data: &GameData,
    kind: PointCandidateKind,
    map_id: i64,
    cell: Cell,
    label: String,
) -> Option<RestCandidate> {
    match kind {
        PointCandidateKind::Restore => {
            let point = data
                .restore_points
                .iter()
                .find(|row| row.map_id == map_id && same_cell(row.cell, cell))?;
            Some(RestCandidate {
                target: RestTarget::Restore {
                    map_id,
                    cell: point.cell,
                    entity_id: Some(point.object_type),
                    name: Some(Some(point.name.clone())),
                    choice: None,
                },
                map_id,
                cell: point.cell,
                label,
            })
        }
        PointCandidateKind::Save => {
            let point = data
                .save_points
                .iter()
                .find(|row| row.map_id == map_id && same_cell(row.cell, cell))?;
            Some(RestCandidate {
                target: RestTarget::Save {
                    map_id,
                    cell: point.cell,
                    name: Some(Some(point.name.clone())),
                },
                map_id,
                cell: point.cell,
                label,
            })
        }
    }
}

/// Restore points the plan names come first; static restore points on a map this chapter already
/// uses are the fallback. 11-12 (C:964): a restore point must be the planned exact point, so a
/// save point is never silently used for a restore-point requirement.
fn rest_candidates(
    data: &GameData,
    plan: &ChapterPlan,
    current_map: Option<i64>,
) -> Vec<RestCandidate> {
    let mut found: Vec<RestCandidate> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut add = |candidate: Option<RestCandidate>| {
        let Some(candidate) = candidate else {
            return;
        };
        let key = format!(
            "{}:{}:{},{}",
            candidate.target.kind_str(),
            candidate.map_id,
            candidate.cell[0],
            candidate.cell[1]
        );
        if seen.insert(key) {
            found.push(candidate);
        }
    };
    for segment in &plan.segments {
        for station in &segment.stations {
            match &station.target {
                StationTarget::RestorePoint(reference) => {
                    add(point_candidate(
                        data,
                        PointCandidateKind::Restore,
                        reference.map_id,
                        reference.cell,
                        reference
                            .name
                            .clone()
                            .unwrap_or_else(|| "计划回复点".to_owned()),
                    ));
                }
                StationTarget::SavePoint(reference) => {
                    add(point_candidate(
                        data,
                        PointCandidateKind::Save,
                        reference.map_id,
                        reference.cell,
                        reference
                            .name
                            .clone()
                            .unwrap_or_else(|| "计划存档点".to_owned()),
                    ));
                }
                _ => {}
            }
        }
    }
    let planned = planned_maps(plan);
    for point in &data.restore_points {
        if planned.contains(&point.map_id) {
            add(point_candidate(
                data,
                PointCandidateKind::Restore,
                point.map_id,
                point.cell,
                point.name.clone(),
            ));
        }
    }
    for point in &data.save_points {
        if planned.contains(&point.map_id) {
            add(point_candidate(
                data,
                PointCandidateKind::Save,
                point.map_id,
                point.cell,
                point.name.clone(),
            ));
        }
    }
    found.sort_by_key(|candidate| {
        let here = u8::from(Some(candidate.map_id) != current_map);
        let kind = u8::from(!matches!(candidate.target, RestTarget::Restore { .. }));
        here * 2 + kind
    });
    found
}

/// Recorded map and cell to return to after recovery or boss grinding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StopPosition {
    pub map_id: i64,
    pub cell: Cell,
}

fn say_hook<'a>(say: Option<&SayFn>) -> Option<SayHook<'a>> {
    say.map(|say| {
        let say = Arc::clone(say);
        SayHook::new(move |line: &str| say(line))
    })
}

fn take_session(context: &RunnerContext<'_>) -> MoveSession {
    context
        .session
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
}

fn store_session(context: &RunnerContext<'_>, session: MoveSession) {
    *context
        .session
        .lock()
        .unwrap_or_else(PoisonError::into_inner) = session;
}

async fn current_stop(
    io: &dyn GameIO,
    cancel: &CancellationToken,
) -> Result<Option<StopPosition>, FallbackError> {
    let here = observe(io, cancel).await?;
    if !here.position_known {
        return Ok(None);
    }
    let (Some(map_id), Some(cell)) = (here.map_id, here.cell) else {
        return Ok(None);
    };
    Ok(Some(StopPosition { map_id, cell }))
}

/// Walk back to the recorded stop cell after a recovery detour. Returns `None` on success or a
/// Chinese blocking reason if the cell could not be reached.
pub async fn return_to_stop(
    io: &dyn GameIO,
    context: &RunnerContext<'_>,
    stop: Option<StopPosition>,
    cancel: &CancellationToken,
) -> Result<Option<String>, FallbackError> {
    let Some(stop) = stop else {
        return Ok(None);
    };
    let here = observe(io, cancel).await?;
    if here.position_known
        && here.map_id == Some(stop.map_id)
        && here.cell.is_some_and(|cell| same_cell(cell, stop.cell))
    {
        return Ok(None);
    }
    let mut session = take_session(context);
    let mut travel_options = TravelOptions::new(context.data);
    travel_options.session = Some(&mut session);
    travel_options.goal = Some(stop.cell);
    travel_options.say = say_hook(context.say.as_ref());
    let back_result = Box::pin(travel_to_cell(
        io,
        cancel,
        stop.cell,
        TravelToCellOptions {
            options: travel_options,
            map_id: Some(stop.map_id),
        },
    ))
    .await;
    store_session(context, session);
    let back = back_result?;
    if back.reached {
        return Ok(None);
    }
    Ok(Some(format!(
        "回复后回不到停下的地方 {}:{},{}：{}",
        stop.map_id, stop.cell[0], stop.cell[1], back.detail
    )))
}

fn low_health(percent: Option<i64>, floor: i64) -> bool {
    percent.is_none_or(|value| value < floor)
}

/// Make the party ready before a segment or a retry. Field recovery is tried first; if it cannot
/// reach the plan's threshold, the runner walks to an exact restore point and sleeps or
/// investigates it, then walks back to the recorded stop (11-11 live: the old resume went back
/// to the world map instead of the stopped cell). A failed recovery blocks the chapter.
pub async fn checkpoint(
    context: &RunnerContext<'_>,
    plan: &ChapterPlan,
    limits: &ChapterLimits,
    stop_override: Option<StopPosition>,
    cancel: &CancellationToken,
) -> Result<CheckpointResult, FallbackError> {
    let before = read_party_health(context.io, cancel).await;
    // Matches TS `Math.max(1, Math.min(100, Math.trunc(plan.fallback.healBelowPct)))`.
    let floor: i64 = if plan.fallback.heal_below_pct.is_nan() {
        30
    } else {
        plan.fallback.heal_below_pct.trunc().clamp(1.0, 100.0) as i64
    };
    let lowest = before.as_ref().and_then(|health| health.lowest_hp_percent);
    if let Some(lowest_val) = lowest
        && lowest_val >= floor
    {
        return Ok(CheckpointResult::Ok {
            healed: false,
            detail: format!("队伍最低 HP {lowest_val}%，不用回复"),
        });
    }
    let Some(lowest) = lowest else {
        return Ok(CheckpointResult::Ok {
            healed: false,
            detail: "读不到队伍最低 HP，跳过站前回复".to_owned(),
        });
    };
    let stop = match stop_override {
        Some(stop) => Some(stop),
        None => current_stop(context.io, cancel).await?,
    };
    let say_fn = context.say.clone();
    let mut forwarding = move |line: String| {
        if let Some(say) = &say_fn {
            say(&line);
        }
    };
    let say_cb = if context.say.is_some() {
        Some(&mut forwarding as &mut (dyn FnMut(String) + Send))
    } else {
        None
    };
    let field_detail = match Box::pin(heal_party(
        context.io,
        HealPartyOptions {
            minimum_hp_percent: Some(floor),
            full_hp_percent: Some(100),
            allow_tent: Some(false),
            say: say_cb,
            ..Default::default()
        },
        cancel,
    ))
    .await
    {
        Ok(healed) => healed.detail().to_owned(),
        Err(error) => {
            if is_abort_error(&error, cancel) {
                return Err(FallbackError::Menu(error));
            }
            format!("野外回复出错：{error}")
        }
    };
    let after_field = read_party_health(context.io, cancel).await;
    if let Some(after) = after_field
        && !low_health(after.lowest_hp_percent, floor)
    {
        let after_pct = after.lowest_hp_percent;
        let pct_text = after_pct
            .map(|value| value.to_string())
            .unwrap_or_else(|| "null".to_owned());
        return Ok(CheckpointResult::Ok {
            healed: after_pct != Some(lowest),
            detail: format!("野外回复后最低 HP {pct_text}%：{field_detail}"),
        });
    }
    let here = observe(context.io, cancel).await.ok();
    let current_map = here
        .as_ref()
        .and_then(|value| value.map_id)
        .or_else(|| stop.map(|value| value.map_id));
    let candidates = rest_candidates(context.data, plan, current_map);
    if candidates.is_empty() {
        return Ok(CheckpointResult::Blocked {
            detail: format!(
                "队伍最低 HP {lowest}% 需要回复，野外回复没解决（{field_detail}），计划路线附近也没有回复点"
            ),
        });
    }
    let mut reasons: Vec<String> = Vec::new();
    let max_tries = usize::try_from(limits.max_restore_tries.max(0)).unwrap_or(0);
    for candidate in candidates.into_iter().take(max_tries) {
        let mut session = take_session(context);
        let mut travel_options = TravelOptions::new(context.data);
        travel_options.session = Some(&mut session);
        travel_options.goal = Some(candidate.cell);
        travel_options.limits = Some(TravelLimits {
            max_hops: None,
            max_minutes: Some(limits.restore_walk_minutes),
            max_story_redirects: None,
        });
        travel_options.say = say_hook(context.say.as_ref());
        let reached_result = Box::pin(travel_to_cell(
            context.io,
            cancel,
            candidate.cell,
            TravelToCellOptions {
                options: travel_options,
                map_id: Some(candidate.map_id),
            },
        ))
        .await;
        store_session(context, session);
        let reached = reached_result?;
        if !reached.reached {
            reasons.push(format!("走不到「{}」：{}", candidate.label, reached.detail));
            continue;
        }
        let mut session = take_session(context);
        let mut rest_options = RestAtOptions::new(context.data);
        rest_options.session = Some(&mut session);
        rest_options.say = say_hook(context.say.as_ref());
        let rested_result =
            Box::pin(rest_at(context.io, cancel, candidate.target, rest_options)).await;
        store_session(context, session);
        let rested = rested_result?;
        let rested_detail = match rested {
            RestResult::Rested { detail, .. } => detail,
            RestResult::Incomplete { detail, .. }
            | RestResult::Failed { detail, .. }
            | RestResult::Unknown { detail, .. } => {
                reasons.push(format!("「{}」没回复成：{detail}", candidate.label));
                continue;
            }
        };
        let after = read_party_health(context.io, cancel).await;
        let after_pct = after.as_ref().and_then(|value| value.lowest_hp_percent);
        if after.is_none() || low_health(after_pct, floor) {
            let pct_text = after_pct
                .map(|value| value.to_string())
                .unwrap_or_else(|| "读不到".to_owned());
            reasons.push(format!("「{}」回复后最低 HP {pct_text}%", candidate.label));
            continue;
        }
        if let Some(back) = return_to_stop(context.io, context, stop, cancel).await? {
            return Ok(CheckpointResult::Blocked { detail: back });
        }
        let pct_text = after_pct
            .map(|value| value.to_string())
            .unwrap_or_else(|| "null".to_owned());
        return Ok(CheckpointResult::Ok {
            healed: true,
            detail: format!("最低 HP {lowest}% → {pct_text}%：{rested_detail}"),
        });
    }
    let joined = reasons
        .iter()
        .take(3)
        .map(String::as_str)
        .collect::<Vec<_>>()
        .join("；");
    let suffix = if joined.is_empty() {
        "计划路线附近没有回复点"
    } else {
        joined.as_str()
    };
    Ok(CheckpointResult::Blocked {
        detail: format!("队伍最低 HP {lowest}% 需要回复，没有可用的回复点：{suffix}"),
    })
}

/// Outcome of [`grind_for_boss`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum BossGrindResult {
    #[serde(rename_all = "camelCase")]
    Ok {
        detail: String,
        target_level: i64,
    },
    Blocked {
        detail: String,
    },
}

fn boss_where(
    data: &GameData,
    graph: Option<&FlagGraph>,
    plan: &ChapterPlan,
    segment: &SegmentPlan,
    failed: &StationRun,
) -> Option<MapReference> {
    if let Some(configured) = plan.fallback.boss_lost.where_map.as_ref() {
        return Some(configured.clone());
    }
    match resolve_target(data, &failed.station.target, graph) {
        ResolveOutcome::Resolved { target } => Some(MapReference {
            map_id: target.map_id(),
            name: Some(segment.section.clone()),
        }),
        ResolveOutcome::Failed { .. } => None,
    }
}

fn outcome_detail(outcome: &StationOutcome) -> &str {
    match outcome {
        StationOutcome::Done(value) => &value.detail,
        StationOutcome::AlreadyDone(value) => &value.detail,
        StationOutcome::Skipped(value) => &value.detail,
        StationOutcome::Failed(value) => &value.detail,
        StationOutcome::NeedsHandling(value) => &value.detail,
    }
}

/// `fallback.bossLost`: grind `levels` levels at the configured map (or where the boss lives) and
/// return. A plan without any boss growth target blocks instead of retrying blindly. C:788: the
/// growth check happens in `run_growth` before walking, so a met target does not walk out again.
pub async fn grind_for_boss(
    context: &RunnerContext<'_>,
    plan: &ChapterPlan,
    segment: &SegmentPlan,
    failed: &StationRun,
    limits: &ChapterLimits,
    cancel: &CancellationToken,
) -> Result<BossGrindResult, FallbackError> {
    let configured = &plan.fallback.boss_lost;
    let growth_levels: Vec<&ChapterGrowthTarget> = plan
        .growth
        .iter()
        .filter(|growth| growth.level.is_some() && growth.before >= segment.index)
        .collect();
    if configured.levels <= 0 && growth_levels.is_empty() {
        return Ok(BossGrindResult::Blocked {
            detail: "首领打不过，但计划没有写首领失败后的成长目标".to_owned(),
        });
    }
    let Some(where_map) = boss_where(context.data, context.graph, plan, segment, failed) else {
        return Ok(BossGrindResult::Blocked {
            detail: "首领打不过，也找不到可以刷级的地图".to_owned(),
        });
    };
    let snapshot = read_snapshot(context.io, cancel).await;
    let current = match snapshot {
        SnapshotRead::Ok { snapshot } => snapshot.min_level,
        SnapshotRead::Unknown { .. } => None,
    };
    let Some(current) = current else {
        return Ok(BossGrindResult::Blocked {
            detail: "首领打不过，但读不到队伍等级，不能定刷级目标".to_owned(),
        });
    };
    let planned_level = growth_levels.first().and_then(|growth| growth.level);
    let target_level = if configured.levels > 0 {
        current + configured.levels.max(1)
    } else {
        (current + 1).max(planned_level.unwrap_or(current + 1))
    };
    let extra = target_level - current;
    let growth = ChapterGrowthTarget {
        before: segment.index,
        level: Some(target_level),
        gil: None,
        where_map,
        why: format!("首领「{}」失败后刷级", segment.section),
        max_minutes: limits.boss_grind_minutes,
    };
    let outcome = match Box::pin(run_growth(context, segment, &growth, cancel)).await {
        Ok(outcome) => outcome,
        Err(error) => {
            if is_abort_error(&error, cancel) {
                return Err(FallbackError::Station(error));
            }
            return Ok(BossGrindResult::Blocked {
                detail: format!("首领失败后刷到 Lv{target_level}（加 {extra} 级）出错：{error}"),
            });
        }
    };
    match outcome {
        StationOutcome::Done(value) => Ok(BossGrindResult::Ok {
            detail: value.detail,
            target_level,
        }),
        StationOutcome::AlreadyDone(value) => Ok(BossGrindResult::Ok {
            detail: value.detail,
            target_level,
        }),
        other => Ok(BossGrindResult::Blocked {
            detail: format!(
                "首领失败后刷到 Lv{target_level}（加 {extra} 级）没成功：{}",
                outcome_detail(&other)
            ),
        }),
    }
}

/// Outcome of [`recover_gameover`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum GameoverRecovery {
    Recovered { detail: String },
    Blocked { detail: String },
}

/// Future returned by a [`GameoverRecover`] hook.
pub type GameoverRecoverFuture<'a> =
    Pin<Box<dyn Future<Output = Result<Option<String>, MenuError>> + Send + 'a>>;

/// Test/host seam for game-over recovery; production defaults to [`recover_from_gameover`].
pub type GameoverRecover = Arc<
    dyn for<'a> Fn(&'a dyn GameIO, &'a CancellationToken) -> GameoverRecoverFuture<'a>
        + Send
        + Sync,
>;

/// 11-10 rule: never load the automatic save. The game-over prompts go back to the title and load
/// slot 20, then the chapter resumes at the station that stopped. Anything the recovery cannot
/// prove is a block with the actual prompt text.
pub async fn recover_gameover(
    io: &dyn GameIO,
    recover: Option<&GameoverRecover>,
    cancel: &CancellationToken,
) -> Result<GameoverRecovery, FallbackError> {
    let result = match recover {
        Some(hook) => hook(io, cancel).await,
        None => recover_from_gameover(io, None, cancel).await,
    };
    match result {
        Ok(None) => Ok(GameoverRecovery::Recovered {
            detail: "游戏结束弹窗已经不在，按原进度继续".to_owned(),
        }),
        Ok(Some(detail)) => Ok(GameoverRecovery::Recovered { detail }),
        Err(error) => {
            if is_abort_error(&error, cancel) {
                return Err(FallbackError::Menu(error));
            }
            Ok(GameoverRecovery::Blocked {
                detail: format!("游戏结束后读 20 号档失败：{error}"),
            })
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, PoisonError};

    use ffpr_data::FlagGraph;
    use ffpr_io::sim::PartyMemberPatch;
    use ffpr_skills::menu::MenuError;
    use tokio_util::sync::CancellationToken;

    use crate::plan::{
        BossReference, ChapterBossLostFallback, ChapterFallback, MapReference, PlanStationAction,
        RestorePointReference, StationTarget,
    };
    use crate::station::{
        RunnerContext, RunnerContextInput, StationFailureReason, StationOutcome, StationRun,
        create_runner_context, failure,
    };
    use crate::testing::chapter_fake_game::{ChapterGame, ChapterGameOptions, create_chapter_game};
    use crate::testing::chapter_harness::{boss_start, ensure_chapter_process_env};
    use crate::testing::chapter_helpers::TestLog;
    use crate::testing::plan::{boss, chapter, fallback, segment, station};

    use super::{
        BossGrindResult, ChapterLimitsOverrides, CheckpointResult, GameoverRecover,
        GameoverRecovery, chapter_limits, checkpoint, grind_for_boss, recover_gameover,
    };

    fn context_of<'a>(
        game: &'a ChapterGame,
        graph: &'a FlagGraph,
        log: &'a TestLog,
    ) -> RunnerContext<'a> {
        let mut input = RunnerContextInput::new(&game.io, game.data.as_ref(), log);
        input.chapter = Some(1);
        input.graph = Some(graph);
        create_runner_context(input)
    }

    #[tokio::test]
    async fn checkpoint_walks_to_planned_restore_point_heals_and_returns_to_stopped_cell() {
        ensure_chapter_process_env();
        let cancel = CancellationToken::new();
        let game = create_chapter_game(ChapterGameOptions {
            encounter_every_steps: Some(0.0),
            start: Some(boss_start()),
            ..Default::default()
        })
        .expect("chapter game");
        let _ = game.state.update_party_member(
            "测试勇者",
            PartyMemberPatch {
                hp: Some(1),
                ..Default::default()
            },
        );
        let plan = chapter(vec![segment(
            0,
            "营地",
            vec![station(
                0,
                PlanStationAction::Heal,
                StationTarget::RestorePoint(RestorePointReference {
                    map_id: 10,
                    cell: [3, 3],
                    name: None,
                }),
            )],
        )]);
        let graph = game
            .graph
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let log = TestLog::new();
        let limits = chapter_limits(&plan, ChapterLimitsOverrides::default()).expect("limits");
        let result = checkpoint(
            &context_of(&game, &graph, &log),
            &plan,
            &limits,
            None,
            &cancel,
        )
        .await
        .expect("checkpoint");

        assert!(matches!(result, CheckpointResult::Ok { healed: true, .. }));
        let snapshot = game.state.snapshot();
        let member = snapshot.party.first().expect("party member");
        assert_eq!(member.hp, member.max_hp);
        assert_eq!(snapshot.position.cell, [2, 2]);
    }

    #[tokio::test]
    async fn boss_fallback_grinds_at_planned_map_to_higher_level() {
        ensure_chapter_process_env();
        let cancel = CancellationToken::new();
        let game = create_chapter_game(ChapterGameOptions {
            encounter_every_steps: Some(1.0),
            start: Some(boss_start()),
            seed: Some(2.0),
            ..Default::default()
        })
        .expect("chapter game");
        let mut plan = chapter(vec![segment(
            0,
            "首领",
            vec![station(
                0,
                PlanStationAction::Boss,
                StationTarget::Boss(BossReference {
                    group_id: 900,
                    name: None,
                }),
            )],
        )]);
        plan.fallback = fallback(Some(ChapterFallback {
            boss_lost: ChapterBossLostFallback {
                levels: 1,
                where_map: Some(MapReference {
                    map_id: 12,
                    name: None,
                }),
                tries: 1,
            },
            ..fallback(None)
        }));
        let segment_plan = plan.segments.first().expect("segment 0");
        let failed = StationRun {
            station: station(
                0,
                PlanStationAction::Boss,
                StationTarget::Boss(BossReference {
                    group_id: 900,
                    name: None,
                }),
            ),
            result: StationOutcome::Failed(failure(
                StationFailureReason::BossLost,
                "测试首领没打赢",
                false,
            )),
            attempts: 1,
        };
        let graph = game
            .graph
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let log = TestLog::new();
        let limits = chapter_limits(&plan, ChapterLimitsOverrides::default()).expect("limits");
        let result = grind_for_boss(
            &context_of(&game, &graph, &log),
            &plan,
            segment_plan,
            &failed,
            &limits,
            &cancel,
        )
        .await
        .expect("grind_for_boss");

        assert!(matches!(result, BossGrindResult::Ok { .. }), "{result:?}");
        let level = game
            .state
            .snapshot()
            .party
            .first()
            .map_or(0, |member| member.level);
        assert!(level >= 2, "expected level >= 2, got {level}");
    }

    #[tokio::test]
    async fn boss_fallback_blocks_when_plan_has_no_growth_target() {
        ensure_chapter_process_env();
        let cancel = CancellationToken::new();
        let game = create_chapter_game(ChapterGameOptions {
            encounter_every_steps: Some(0.0),
            start: Some(boss_start()),
            ..Default::default()
        })
        .expect("chapter game");
        let mut plan = chapter(vec![segment(
            0,
            "首领",
            vec![station(
                0,
                PlanStationAction::Boss,
                StationTarget::Boss(BossReference {
                    group_id: 900,
                    name: None,
                }),
            )],
        )]);
        plan.fallback = fallback(Some(ChapterFallback {
            boss_lost: ChapterBossLostFallback {
                levels: 0,
                where_map: None,
                tries: 1,
            },
            ..fallback(None)
        }));
        let segment_plan = plan.segments.first().expect("segment 0");
        let failed = StationRun {
            station: station(
                0,
                PlanStationAction::Boss,
                StationTarget::Boss(BossReference {
                    group_id: 900,
                    name: None,
                }),
            ),
            result: StationOutcome::Failed(failure(
                StationFailureReason::BossLost,
                "测试首领没打赢",
                false,
            )),
            attempts: 1,
        };
        let graph = game
            .graph
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let log = TestLog::new();
        let limits = chapter_limits(&plan, ChapterLimitsOverrides::default()).expect("limits");
        let result = grind_for_boss(
            &context_of(&game, &graph, &log),
            &plan,
            segment_plan,
            &failed,
            &limits,
            &cancel,
        )
        .await
        .expect("grind_for_boss");

        match result {
            BossGrindResult::Blocked { detail } => {
                assert!(detail.contains("没有写首领失败后的成长目标"), "{detail}");
            }
            other => panic!("expected blocked, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn gameover_recovery_returns_structured_result_on_success_and_failure() {
        let cancel = CancellationToken::new();
        let game = create_chapter_game(ChapterGameOptions {
            encounter_every_steps: Some(0.0),
            ..Default::default()
        })
        .expect("chapter game");
        let ok: GameoverRecover =
            Arc::new(|_, _| Box::pin(async { Ok(Some("已读 20 号位".to_owned())) }));
        assert_eq!(
            recover_gameover(&game.io, Some(&ok), &cancel)
                .await
                .expect("ok recovery"),
            GameoverRecovery::Recovered {
                detail: "已读 20 号位".to_owned(),
            }
        );
        let failed: GameoverRecover =
            Arc::new(|_, _| Box::pin(async { Err(MenuError::failed("读档列表没有打开")) }));
        let result = recover_gameover(&game.io, Some(&failed), &cancel)
            .await
            .expect("blocked recovery");
        match result {
            GameoverRecovery::Blocked { detail } => {
                assert!(detail.contains("20 号档"), "{detail}");
            }
            other => panic!("expected blocked, got {other:?}"),
        }
    }

    #[test]
    fn chapter_limits_come_from_plan_and_allow_test_overrides() {
        let mut plan = chapter(vec![segment(
            0,
            "首领",
            vec![station(
                0,
                PlanStationAction::Boss,
                StationTarget::Boss(BossReference {
                    group_id: 900,
                    name: None,
                }),
            )],
        )]);
        plan.fallback = fallback(Some(ChapterFallback {
            retries: 3,
            boss_lost: ChapterBossLostFallback {
                levels: 2,
                where_map: Some(MapReference {
                    map_id: 12,
                    name: None,
                }),
                tries: 4,
            },
            ..fallback(None)
        }));
        let limits = chapter_limits(&plan, ChapterLimitsOverrides::default()).expect("limits");
        assert_eq!(limits.retries, 3);
        assert_eq!(limits.boss_tries, 4);
        assert_eq!(limits.boss_levels, 2);
        assert_eq!(limits.boss_grind_minutes, 30.0);
        let overridden = chapter_limits(
            &plan,
            ChapterLimitsOverrides {
                max_restore_tries: Some(1),
                ..Default::default()
            },
        )
        .expect("overridden limits");
        assert_eq!(overridden.max_restore_tries, 1);
        assert_eq!(boss(None).tables.len(), 1);
    }
}
