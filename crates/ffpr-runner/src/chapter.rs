//! Chapter execution: one plan, segments in order, chapter-level fallbacks, a durable
//! checkpoint after every station, and resuming from the same plan (`docs/game-split.md` §3.6
//! `executeChapterPlan`, §4 `runner/chapter`, §5 task K and §7 item 1; `docs/rust-plan.md` §2).
//! The tree is chapter → segment → station; this module only adds what lives above one segment:
//! growth targets before a segment, the pre-segment checkpoint, boss retries, segment tails after
//! a failure, and the one chapter/abort/blocked decision.
//!
//! `run_segment` logs `station.start`/`station.end` synchronously. The tracker below listens to
//! those lines and writes progress atomically after each one, so a crash after a station keeps
//! that station's completion (`C:788`, old resume walked out of the area when a met growth target
//! was re-run). No model interface is reachable from here.
//!
//! Corresponds to TypeScript `src/runner/chapter.ts`.

use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};

use ffpr_skills::create_move_session;
use serde::{Deserialize, Serialize};
use thiserror::Error;
use time::OffsetDateTime;
use tokio::sync::Mutex as AsyncMutex;
use tokio_util::sync::CancellationToken;

use crate::fallback::{
    BossGrindResult, ChapterLimits, ChapterLimitsOverrides, CheckpointResult, FallbackError,
    GameoverRecover, GameoverRecovery, StopPosition, chapter_limits, checkpoint, grind_for_boss,
    recover_gameover, return_to_stop,
};
use crate::goal::{ChapterGoalStatus, verify_chapter_goal};
use crate::log::{RunEventInput, RunEventType, RunLogSink, RunStationResult, format_iso_millis};
use crate::plan::validate::js_trim;
use crate::plan::{
    ChapterGrowthTarget, ChapterPlan, ChapterProgress, ChapterStationStatus, PlanStationAction,
    SegmentPlan, validate_chapter_plan,
};
use crate::progress::{
    ProgressStartOptions, ProgressStationStatus, abort_chapter, add_fallback, block_chapter,
    finish_chapter, mark_resumed, mark_station, new_chapter_progress, save_chapter_progress,
    trusted_station,
};
use crate::resume::{ResumeError, ResumeOptions, ResumePosition, resume_chapter};
use crate::station::{
    BeforeStationHook, RunnerContext, SayFn, SegmentOutcome, SegmentRunOptions, StationError,
    StationFailureReason, StationHandlingNeed, StationOutcome, observe, policy_from_fallback,
    run_growth, run_segment, settle_battle_before_stop,
};

fn is_retryable_reason(reason: StationFailureReason) -> bool {
    matches!(
        reason,
        StationFailureReason::Unreachable
            | StationFailureReason::NoPath
            | StationFailureReason::MoveFailed
            | StationFailureReason::StationError
            | StationFailureReason::ReadFailed
    )
}

/// Zero-based segment/station position passed to [`ChapterOptions::before_station`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StationGateAt {
    pub segment: usize,
    pub station: usize,
}

/// Future returned by [`ChapterBeforeStationHook`].
pub type ChapterBeforeStationFuture<'a> =
    Pin<Box<dyn Future<Output = Result<(), StationError>> + Send + 'a>>;

/// Pre-station gate callback awaited before every station starts.
pub type ChapterBeforeStationHook = Arc<
    dyn for<'a> Fn(StationGateAt, &'a CancellationToken) -> ChapterBeforeStationFuture<'a>
        + Send
        + Sync,
>;

/// Clock callback used by [`execute_chapter`] to timestamp progress rows.
pub type ChapterNowFn = Arc<dyn Fn() -> OffsetDateTime + Send + Sync>;

/// Options controlling [`execute_chapter`].
#[derive(Default)]
pub struct ChapterOptions {
    pub from: Option<ResumePosition>,
    pub abandon: bool,
    /// Test/host alternate progress file; omitted uses `run_dir()/chapter-progress-<game>.json`.
    pub progress_path: Option<PathBuf>,
    pub limits: ChapterLimitsOverrides,
    pub now: Option<ChapterNowFn>,
    /// Test seam; production loads slot 20 through `skills/menu/gameover`.
    pub recover_gameover: Option<GameoverRecover>,
    pub say: Option<SayFn>,
    /// Optional pre-station gate awaited before every station starts (including the first station
    /// and the first station of a resumed run). Cancelling `cancel` while waiting ends the chapter
    /// as `aborted` without marking that station failed, so the next resume starts at the same
    /// station.
    pub before_station: Option<ChapterBeforeStationHook>,
}

/// Position and reason when a chapter stops blocked or aborted.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChapterBlocked {
    pub segment: usize,
    pub station: Option<usize>,
    pub reason: String,
}

/// Terminal status of [`execute_chapter`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ChapterRunStatus {
    Done,
    Blocked,
    Aborted,
}

impl ChapterRunStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Done => "done",
            Self::Blocked => "blocked",
            Self::Aborted => "aborted",
        }
    }
}

impl fmt::Display for ChapterRunStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Structured result of running one chapter plan.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChapterRunResult {
    pub status: ChapterRunStatus,
    pub progress: ChapterProgress,
    pub blocked: Option<ChapterBlocked>,
    pub detail: String,
    pub resumed: bool,
}

/// Pre-execution errors rejected before the chapter starts running.
#[derive(Debug, Error)]
pub enum ChapterError {
    #[error("{0}")]
    InvalidPlan(String),
    #[error(transparent)]
    Fallback(#[from] FallbackError),
    #[error(transparent)]
    Resume(#[from] ResumeError),
}

#[derive(Debug, Error)]
enum LoopError {
    #[error(transparent)]
    Station(#[from] StationError),
    #[error(transparent)]
    Fallback(#[from] FallbackError),
}

fn is_abort(error: &dyn fmt::Display, cancel: &CancellationToken) -> bool {
    if cancel.is_cancelled() {
        return true;
    }
    let text = error.to_string();
    text == "操作已取消" || text.contains("操作已取消")
}

fn tail_segment(segment: &SegmentPlan, from: usize) -> SegmentPlan {
    if from == 0 {
        return segment.clone();
    }
    let mut next = segment.clone();
    next.stations = segment.stations.get(from..).unwrap_or(&[]).to_vec();
    next
}

fn section_at(plan: &ChapterPlan, segment: usize) -> Option<String> {
    plan.segments.get(segment).map(|row| row.section.clone())
}

/// Maps a logged station result to the one progress status a resumed run trusts.
fn result_status(result: Option<RunStationResult>) -> ProgressStationStatus {
    match result {
        Some(RunStationResult::Done) => ProgressStationStatus::Done,
        Some(RunStationResult::Skipped) => ProgressStationStatus::Skipped,
        _ => ProgressStationStatus::Failed,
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

struct PendingSave {
    snapshot: ChapterProgress,
    ignore_signal: bool,
}

struct PersistQueue {
    items: VecDeque<PendingSave>,
    draining: bool,
}

struct TrackerPersistence {
    game: String,
    path: Option<PathBuf>,
    cancel: CancellationToken,
    queue: Mutex<PersistQueue>,
    io_lock: AsyncMutex<()>,
    warnings: Mutex<Vec<String>>,
}

impl TrackerPersistence {
    fn enqueue(&self, snapshot: ChapterProgress, ignore_signal: bool) {
        if !ignore_signal && self.cancel.is_cancelled() {
            return;
        }
        self.queue
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .items
            .push_back(PendingSave {
                snapshot,
                ignore_signal,
            });
    }

    fn spawn_drain(self: &Arc<Self>) {
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            return;
        };
        let should_spawn = {
            let mut queue = self.queue.lock().unwrap_or_else(PoisonError::into_inner);
            if !queue.items.is_empty() && !queue.draining {
                queue.draining = true;
                true
            } else {
                false
            }
        };
        if should_spawn {
            let persistence = Arc::clone(self);
            handle.spawn(async move {
                drain_pending(&persistence).await;
            });
        }
    }
}

async fn drain_pending(persistence: &TrackerPersistence) {
    let _guard = persistence.io_lock.lock().await;
    loop {
        let next = {
            let mut queue = persistence
                .queue
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            match queue.items.pop_front() {
                Some(item) => Some(item),
                None => {
                    queue.draining = false;
                    None
                }
            }
        };
        let Some(item) = next else {
            break;
        };
        if !item.ignore_signal && persistence.cancel.is_cancelled() {
            continue;
        }
        let uncanceled = CancellationToken::new();
        let write_cancel = if item.ignore_signal {
            &uncanceled
        } else {
            &persistence.cancel
        };
        if let Err(error) = save_chapter_progress(
            &persistence.game,
            &item.snapshot,
            persistence.path.as_deref(),
            write_cancel,
        )
        .await
        {
            persistence
                .warnings
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(format!("章进度没写成：{error}"));
        }
    }
}

struct TrackerState {
    current: ChapterProgress,
    active_segment: Option<i64>,
    active_station: Option<i64>,
}

/// Progress written from the station events themselves. `record` is synchronous, so the status
/// is updated before the event goes to the real sink; the atomic file write is queued and
/// flushed before the chapter returns.
struct ChapterTracker<'a> {
    sink: &'a dyn RunLogSink,
    now: ChapterNowFn,
    state: Mutex<TrackerState>,
    persistence: Arc<TrackerPersistence>,
}

impl<'a> ChapterTracker<'a> {
    fn new(
        sink: &'a dyn RunLogSink,
        game: String,
        path: Option<PathBuf>,
        cancel: CancellationToken,
        now: ChapterNowFn,
        progress: ChapterProgress,
    ) -> Self {
        Self {
            sink,
            now,
            state: Mutex::new(TrackerState {
                current: progress,
                active_segment: None,
                active_station: None,
            }),
            persistence: Arc::new(TrackerPersistence {
                game,
                path,
                cancel,
                queue: Mutex::new(PersistQueue {
                    items: VecDeque::new(),
                    draining: false,
                }),
                io_lock: AsyncMutex::new(()),
                warnings: Mutex::new(Vec::new()),
            }),
        }
    }

    fn progress(&self) -> ChapterProgress {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .current
            .clone()
    }

    fn warnings(&self) -> Vec<String> {
        self.persistence
            .warnings
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn stamp(&self) -> String {
        format_iso_millis((self.now)())
    }

    fn set_progress(&self, progress: ChapterProgress) {
        let snapshot = {
            let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            state.current = progress;
            state.current.clone()
        };
        self.persistence.enqueue(snapshot, false);
        self.persistence.spawn_drain();
    }

    /// Commit the terminal progress in `finish()` even when the run signal is already cancelled,
    /// so the on-disk file reflects `aborted`/`blocked`/`done` instead of failing with cancel.
    fn set_final_progress(&self, progress: ChapterProgress) {
        let snapshot = {
            let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            state.current = progress;
            state.current.clone()
        };
        self.persistence.enqueue(snapshot, true);
        self.persistence.spawn_drain();
    }

    fn apply_and_enqueue(&self, event: &RunEventInput) {
        let Some(segment) = event.segment else {
            return;
        };
        let snapshot = {
            let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            if event.event_type == RunEventType::SegmentStart {
                state.active_segment = Some(segment);
                state.active_station = None;
                state.current.segment = segment;
                Some(state.current.clone())
            } else if let Some(station) = event.station {
                let seg_idx = usize::try_from(segment);
                let sta_idx = usize::try_from(station);
                match event.event_type {
                    RunEventType::StationStart => {
                        state.active_segment = Some(segment);
                        state.active_station = Some(station);
                        let now = self.stamp();
                        if let (Ok(seg), Ok(sta)) = (seg_idx, sta_idx) {
                            state.current = mark_station(
                                &state.current,
                                seg,
                                sta,
                                ChapterStationStatus::Current,
                                "",
                                now,
                            );
                        } else {
                            state.current.updated_at = now;
                        }
                        Some(state.current.clone())
                    }
                    RunEventType::StationEnd => {
                        let note = event
                            .note
                            .as_deref()
                            .or(event.reason.as_deref())
                            .unwrap_or("");
                        let now = self.stamp();
                        if let (Ok(seg), Ok(sta)) = (seg_idx, sta_idx) {
                            state.current = mark_station(
                                &state.current,
                                seg,
                                sta,
                                result_status(event.result),
                                note,
                                now,
                            );
                        } else {
                            state.current.updated_at = now;
                        }
                        Some(state.current.clone())
                    }
                    RunEventType::Fallback => {
                        if event.kind.as_deref() == Some("skip") {
                            let note = event
                                .note
                                .as_deref()
                                .or(event.reason.as_deref())
                                .unwrap_or("按兜底跳过");
                            let now = self.stamp();
                            if let (Ok(seg), Ok(sta)) = (seg_idx, sta_idx) {
                                state.current = mark_station(
                                    &state.current,
                                    seg,
                                    sta,
                                    ChapterStationStatus::Skipped,
                                    note,
                                    now,
                                );
                            } else {
                                state.current.updated_at = now;
                            }
                        }
                        let line = js_trim(
                            event
                                .note
                                .as_deref()
                                .or(event.reason.as_deref())
                                .unwrap_or(""),
                        );
                        if !line.is_empty() {
                            state.current = add_fallback(&state.current, line);
                        }
                        Some(state.current.clone())
                    }
                    _ => None,
                }
            } else {
                None
            }
        };
        if let Some(snapshot) = snapshot {
            self.persistence.enqueue(snapshot, false);
        }
    }

    /// Record a station status the segment loop did not log itself (forced `from`, blocks).
    fn mark(&self, segment: usize, station: usize, status: ChapterStationStatus, note: &str) {
        let now = self.stamp();
        let snapshot = {
            let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            state.current = mark_station(&state.current, segment, station, status, note, now);
            state.current.clone()
        };
        self.persistence.enqueue(snapshot, false);
        self.persistence.spawn_drain();
    }

    /// Stations the forced `from` skipped; a normal resume leaves trusted rows alone.
    fn mark_skipped_before(&self, start_segment: usize, start_station: usize, reason: &str) {
        let snapshot = {
            let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            let segment_count = state.current.segments.len();
            for segment in 0..segment_count {
                let station_count = state.current.segments[segment].stations.len();
                for station in 0..station_count {
                    if segment > start_segment
                        || (segment == start_segment && station >= start_station)
                    {
                        continue;
                    }
                    let trusted = state
                        .current
                        .segments
                        .get(segment)
                        .and_then(|row| row.stations.get(station))
                        .is_none_or(trusted_station);
                    if trusted {
                        continue;
                    }
                    let now = self.stamp();
                    state.current = mark_station(
                        &state.current,
                        segment,
                        station,
                        ChapterStationStatus::Skipped,
                        reason,
                        now,
                    );
                }
            }
            state.current.clone()
        };
        self.persistence.enqueue(snapshot, false);
        self.persistence.spawn_drain();
    }

    async fn flush(&self) {
        drain_pending(&self.persistence).await;
    }

    async fn persist(&self) {
        let snapshot = self.progress();
        self.persistence.enqueue(snapshot, false);
        self.persistence.spawn_drain();
        self.flush().await;
    }
}

impl RunLogSink for ChapterTracker<'_> {
    fn record(&self, input: RunEventInput) {
        // Station helpers log chest/battle/heal/buy/level lines without the surrounding
        // segment/station; the report keys such a line by "?:?" and then counts it a second time.
        // Fill the context here, where the current station is known.
        let mut event = input;
        if matches!(
            event.event_type,
            RunEventType::Chest
                | RunEventType::Battle
                | RunEventType::Heal
                | RunEventType::Buy
                | RunEventType::Level
        ) && event.segment.is_none()
        {
            let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            event.segment = state.active_segment;
            if event.station.is_none() {
                event.station = state.active_station;
            }
        }
        self.apply_and_enqueue(&event);
        self.sink.record(event);
        // Spawn the disk drain after `sink.record` returns, matching JS microtask ordering where
        // a queued promise never runs before the synchronous sink call finishes.
        self.persistence.spawn_drain();
    }
}

#[derive(Clone)]
struct GrowthAttempt {
    growth: ChapterGrowthTarget,
    index: usize,
    attempts: i64,
    reason: String,
}

fn pending_growth_targets(
    plan: &ChapterPlan,
    segment: usize,
    start_segment: usize,
    start_station: usize,
) -> Vec<(usize, ChapterGrowthTarget)> {
    let mut out = Vec::new();
    for (index, growth) in plan.growth.iter().enumerate() {
        if growth.before != segment as i64 {
            continue;
        }
        // A resumed run has already passed this boundary unless it stopped before the segment's
        // first station. Re-running a met target made the old run walk out of the cave (C:788).
        if segment < start_segment {
            continue;
        }
        if segment == start_segment && start_station > 0 {
            continue;
        }
        out.push((index, growth.clone()));
    }
    out
}

async fn run_growth_entry(
    context: &RunnerContext<'_>,
    plan: &ChapterPlan,
    growth: &ChapterGrowthTarget,
    segment_index: usize,
    cancel: &CancellationToken,
) -> Result<Option<String>, LoopError> {
    let Some(segment) = plan.segments.get(segment_index) else {
        return Ok(Some("成长目标找不到所在段".to_owned()));
    };
    match Box::pin(run_growth(context, segment, growth, cancel)).await {
        Ok(StationOutcome::Done(_) | StationOutcome::AlreadyDone(_)) => Ok(None),
        Ok(other) => Ok(Some(outcome_detail(&other).to_owned())),
        Err(error) => {
            if is_abort(&error, cancel) {
                return Err(LoopError::Station(error));
            }
            Ok(Some(error.to_string()))
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn try_growth_at(
    context: &RunnerContext<'_>,
    tracker: &ChapterTracker<'_>,
    plan: &ChapterPlan,
    limits: &ChapterLimits,
    segment: usize,
    start_segment: usize,
    start_station: usize,
    deferred: &mut Vec<GrowthAttempt>,
    cancel: &CancellationToken,
) -> Result<(), LoopError> {
    // Deferred growth from an earlier segment gets another bounded chance at each boundary.
    let snapshot: Vec<GrowthAttempt> = deferred.clone();
    for entry in snapshot {
        if entry.attempts >= limits.growth_retries {
            continue;
        }
        let reason = run_growth_entry(context, plan, &entry.growth, segment, cancel).await?;
        let Some(reason) = reason else {
            deferred.retain(|item| item.index != entry.index);
            let message = format!("成长目标 {} 后面能刷了，已完成", entry.index + 1);
            let mut event = RunEventInput::new(RunEventType::Fallback);
            event.chapter = Some(plan.chapter);
            event.segment = Some(segment as i64);
            event.section = section_at(plan, segment);
            event.station = None;
            event.kind = Some("growth".to_owned());
            event.reason = Some(message.clone());
            event.note = Some(message);
            tracker.record(event);
            continue;
        };
        let next_attempts = entry.attempts + 1;
        if let Some(existing) = deferred.iter_mut().find(|item| item.index == entry.index) {
            existing.attempts = next_attempts;
            existing.reason = reason.clone();
        }
        let mut event = RunEventInput::new(RunEventType::Fallback);
        event.chapter = Some(plan.chapter);
        event.segment = Some(segment as i64);
        event.section = section_at(plan, segment);
        event.station = None;
        event.kind = Some("defer-growth".to_owned());
        event.attempt = Some(next_attempts);
        event.reason = Some(reason.clone());
        event.note = Some(format!(
            "成长目标 {} 再试还是不成：{reason}",
            entry.index + 1
        ));
        tracker.record(event);
    }
    for (index, growth) in pending_growth_targets(plan, segment, start_segment, start_station) {
        if deferred.iter().any(|item| item.index == index) {
            continue;
        }
        let Some(reason) = run_growth_entry(context, plan, &growth, segment, cancel).await? else {
            continue;
        };
        deferred.push(GrowthAttempt {
            growth,
            index,
            attempts: 1,
            reason: reason.clone(),
        });
        let mut event = RunEventInput::new(RunEventType::Fallback);
        event.chapter = Some(plan.chapter);
        event.segment = Some(segment as i64);
        event.section = section_at(plan, segment);
        event.station = None;
        event.kind = Some("defer-growth".to_owned());
        event.attempt = Some(1);
        event.reason = Some(reason.clone());
        event.note = Some(format!(
            "成长目标 {} 没刷成，往后挪到下一段再试：{reason}",
            index + 1
        ));
        tracker.record(event);
    }
    Ok(())
}

struct FinishContext<'a> {
    chapter_context: &'a RunnerContext<'a>,
    tracker: &'a ChapterTracker<'a>,
    plan: &'a ChapterPlan,
    start_segment: usize,
    resumed: bool,
    started_ms: f64,
    now: &'a ChapterNowFn,
    cancel: &'a CancellationToken,
}

impl FinishContext<'_> {
    fn stamp(&self) -> String {
        format_iso_millis((self.now)())
    }

    async fn finish(
        &self,
        status: ChapterRunStatus,
        detail: String,
        blocked: Option<ChapterBlocked>,
    ) -> ChapterRunResult {
        // 11-24 live: a state read failed while a battle was still running. Every blocked/failed
        // stop and every non-cancel abort comes through here, so this is the one place that
        // settles the battle before the chapter freezes. A user cancellation does not start a new
        // fight.
        let mut final_detail = detail;
        let mut final_blocked = blocked;
        if status != ChapterRunStatus::Done
            && !(status == ChapterRunStatus::Aborted && self.cancel.is_cancelled())
        {
            // Use the segment the tracker last entered; a catch may still carry `start.segment`.
            let current = self.tracker.progress().segment;
            let segment_index = usize::try_from(current)
                .ok()
                .filter(|&idx| idx < self.plan.segments.len())
                .unwrap_or_else(|| {
                    final_blocked
                        .as_ref()
                        .map_or(self.start_segment, |value| value.segment)
                });
            let settled = Box::pin(settle_battle_before_stop(
                self.chapter_context,
                self.plan.segments.get(segment_index),
                self.cancel,
            ))
            .await;
            if !settled.detail.is_empty() {
                final_detail = format!("{final_detail}{}", settled.detail);
                if let Some(ref mut blocked_row) = final_blocked {
                    blocked_row.reason = format!("{}{}", blocked_row.reason, settled.detail);
                }
            }
        }
        let result = self.tracker.progress();
        match status {
            ChapterRunStatus::Done => {
                self.tracker
                    .set_final_progress(finish_chapter(&result, self.stamp()));
            }
            ChapterRunStatus::Aborted => {
                self.tracker.set_final_progress(abort_chapter(
                    &result,
                    &final_detail,
                    self.stamp(),
                ));
            }
            ChapterRunStatus::Blocked => {
                let tried = if result.fallbacks.is_empty() {
                    String::new()
                } else {
                    format!("；已试兜底：{}", result.fallbacks.join("；"))
                };
                self.tracker.set_final_progress(block_chapter(
                    &result,
                    format!("{final_detail}{tried}"),
                    self.stamp(),
                ));
            }
        }
        if status == ChapterRunStatus::Blocked
            && let Some(ref blocked_row) = final_blocked
        {
            let failure_state =
                Box::pin(self.chapter_context.capture_failure_state(self.cancel)).await;
            let mut event = RunEventInput::new(RunEventType::Blocked);
            event.chapter = Some(self.plan.chapter);
            event.segment = Some(blocked_row.segment as i64);
            event.section = section_at(self.plan, blocked_row.segment);
            event.station = blocked_row.station.map(|value| value as i64);
            event.reason = Some(blocked_row.reason.clone());
            event.note = Some(final_detail.clone());
            event.state = failure_state;
            self.tracker.record(event);
        }
        let end_segment = final_blocked
            .as_ref()
            .map_or(self.start_segment, |value| value.segment);
        let mut end_event = RunEventInput::new(RunEventType::RunEnd);
        end_event.chapter = Some(self.plan.chapter);
        end_event.segment = Some(end_segment as i64);
        end_event.section = section_at(self.plan, end_segment);
        end_event.station = final_blocked
            .as_ref()
            .and_then(|value| value.station)
            .map(|value| value as i64);
        end_event.status = Some(status.as_str().to_owned());
        end_event.ms = Some(Some(
            (self.chapter_context.io.now() - self.started_ms).max(0.0),
        ));
        end_event.fallbacks = Some(self.tracker.progress().fallbacks.len() as i64);
        end_event.model_calls = Some(0);
        end_event.note = Some(final_detail.clone());
        self.tracker.record(end_event);
        self.tracker.flush().await;
        let warnings = self.tracker.warnings();
        if !warnings.is_empty() {
            let mut warn_event = RunEventInput::new(RunEventType::Warn);
            warn_event.chapter = Some(self.plan.chapter);
            warn_event.note = Some(warnings.join("；"));
            self.tracker.record(warn_event);
            self.tracker.flush().await;
        }
        ChapterRunResult {
            status,
            progress: self.tracker.progress(),
            blocked: final_blocked,
            detail: final_detail,
            resumed: self.resumed,
        }
    }

    async fn block(
        &self,
        segment: usize,
        station: Option<usize>,
        reason: String,
    ) -> ChapterRunResult {
        if let Some(sta) = station {
            self.tracker
                .mark(segment, sta, ChapterStationStatus::Failed, &reason);
        }
        self.finish(
            ChapterRunStatus::Blocked,
            reason.clone(),
            Some(ChapterBlocked {
                segment,
                station,
                reason,
            }),
        )
        .await
    }

    async fn finish_with_goal(&self) -> ChapterRunResult {
        let goal = verify_chapter_goal(self.chapter_context, self.plan, self.cancel).await;
        if goal.status == ChapterGoalStatus::Met {
            return self
                .finish(
                    ChapterRunStatus::Done,
                    format!(
                        "整章完成（{} 段；章目标已核对：{}）",
                        self.plan.segments.len(),
                        goal.detail
                    ),
                    None,
                )
                .await;
        }
        let segment = self.plan.segments.len().saturating_sub(1);
        let prefix = if goal.status == ChapterGoalStatus::Unmet {
            "章目标没达成"
        } else {
            "章目标无法核对"
        };
        self.block(segment, None, format!("{prefix}：{}", goal.detail))
            .await
    }
}

enum LoopStop {
    Aborted {
        detail: String,
        blocked: ChapterBlocked,
    },
    Blocked {
        segment: usize,
        station: Option<usize>,
        reason: String,
    },
    FinishWithGoal,
}

fn make_segment_gate(
    before_station: &ChapterBeforeStationHook,
    active_gate_at: &Arc<Mutex<Option<StationGateAt>>>,
    persistence: &Arc<TrackerPersistence>,
) -> BeforeStationHook {
    let hook = Arc::clone(before_station);
    let active_gate = Arc::clone(active_gate_at);
    let persistence = Arc::clone(persistence);
    Arc::new(move |seg: i64, sta: i64, gate_cancel: &CancellationToken| {
        let hook = Arc::clone(&hook);
        let active_gate = Arc::clone(&active_gate);
        let persistence = Arc::clone(&persistence);
        let at = StationGateAt {
            segment: usize::try_from(seg).unwrap_or(0),
            station: usize::try_from(sta).unwrap_or(0),
        };
        Box::pin(async move {
            *active_gate.lock().unwrap_or_else(PoisonError::into_inner) = Some(at);
            drain_pending(&persistence).await;
            hook(at, gate_cancel).await?;
            if !gate_cancel.is_cancelled() {
                *active_gate.lock().unwrap_or_else(PoisonError::into_inner) = None;
            }
            Ok(())
        })
    })
}

/// Run one chapter from `progress` (or from scratch). `progress` is the file's decoded value,
/// already tied to the same game; this function never re-plans and never calls a model.
pub async fn execute_chapter(
    context: &RunnerContext<'_>,
    plan: &ChapterPlan,
    progress: Option<&ChapterProgress>,
    options: ChapterOptions,
    cancel: &CancellationToken,
) -> Result<ChapterRunResult, ChapterError> {
    let plan_value = serde_json::to_value(plan)
        .map_err(|error| ChapterError::InvalidPlan(format!("序列化章计划失败：{error}")))?;
    let validation = validate_chapter_plan(&plan_value);
    if !validation.ok {
        return Err(ChapterError::InvalidPlan(format!(
            "章计划没通过结构校验，不能执行：{}",
            validation.problems.join(";")
        )));
    }
    let now: ChapterNowFn = options
        .now
        .unwrap_or_else(|| Arc::new(OffsetDateTime::now_utc));
    let stamp = || format_iso_millis(now());
    let game = context.data.game.clone();
    let limits = chapter_limits(plan, options.limits)?;
    let start = resume_chapter(
        plan,
        progress,
        ResumeOptions {
            from: options.from,
            abandon: options.abandon,
        },
    )?;
    let revision = progress.map_or(0, |value| value.revision) + 1;
    let mut base = match progress {
        None => new_chapter_progress(
            plan,
            &ProgressStartOptions {
                game: game.clone(),
                now: stamp(),
                revision: Some(revision),
            },
        ),
        Some(_) if options.abandon => new_chapter_progress(
            plan,
            &ProgressStartOptions {
                game: game.clone(),
                now: stamp(),
                revision: Some(revision),
            },
        ),
        Some(existing) => mark_resumed(existing, stamp()),
    };
    base.segment = start.segment.min(plan.segments.len().saturating_sub(1)) as i64;
    let tracker = ChapterTracker::new(
        context.log,
        game,
        options.progress_path,
        cancel.clone(),
        Arc::clone(&now),
        base,
    );
    if start.forced {
        tracker.mark_skipped_before(
            start.segment,
            start.station,
            &format!(
                "用 --from 从 {}:{} 开始，这站没有执行",
                start.segment + 1,
                start.station + 1
            ),
        );
    }
    let mut policy = policy_from_fallback(&plan.fallback);
    policy.retry_delay_ms = context.policy.retry_delay_ms;
    let mut chapter_context = RunnerContext {
        io: context.io,
        data: context.data,
        graph: context.graph,
        battles: context.battles,
        log: &tracker,
        policy,
        session: Arc::clone(&context.session),
        chapter: Some(plan.chapter),
        say: options.say.or_else(|| context.say.clone()),
        failure_state: context.failure_state.clone(),
    };
    let started_ms = context.io.now();
    let mut start_event = RunEventInput::new(RunEventType::RunStart);
    start_event.chapter = Some(plan.chapter);
    start_event.segment = Some(start.segment as i64);
    start_event.section = section_at(plan, start.segment);
    start_event.note = Some(plan.goal.clone());
    start_event.count = Some(plan.segments.len() as i64);
    start_event.model_calls = Some(0);
    start_event.fallbacks = Some(tracker.progress().fallbacks.len() as i64);
    tracker.record(start_event);
    if start.resumed || start.forced {
        let mut resume_event = RunEventInput::new(RunEventType::Resume);
        resume_event.chapter = Some(plan.chapter);
        resume_event.segment = Some(start.segment as i64);
        resume_event.section = section_at(plan, start.segment);
        resume_event.from = Some(Some(start.station as i64));
        resume_event.skipped = Some(
            start
                .skipped_before
                .iter()
                .map(|&index| index as i64)
                .collect(),
        );
        resume_event.note = Some(start.note.clone());
        tracker.record(resume_event);
    }

    let active_gate_at: Arc<Mutex<Option<StationGateAt>>> = Arc::new(Mutex::new(None));
    let before_station = options.before_station;
    let recover_hook = options.recover_gameover;

    let loop_outcome: Result<LoopStop, LoopError> = async {
        tracker.persist().await;
        if start.segment >= plan.segments.len() {
            return Ok(LoopStop::FinishWithGoal);
        }
        let mut segment_index = start.segment;
        let mut station_cursor = start.station;
        let mut route_retries = 0_i64;
        let mut boss_tries = 0_i64;
        let mut deferred: Vec<GrowthAttempt> = Vec::new();
        let mut gameover_recoveries: HashMap<(usize, usize), i64> = HashMap::new();

        while segment_index < plan.segments.len() {
            if cancel.is_cancelled() {
                return Ok(LoopStop::Aborted {
                    detail: "收到取消，停在最后完成的站".to_owned(),
                    blocked: ChapterBlocked {
                        segment: segment_index,
                        station: Some(station_cursor),
                        reason: "已取消".to_owned(),
                    },
                });
            }
            let Some(segment) = plan.segments.get(segment_index) else {
                break;
            };
            let first_station = segment.stations.get(station_cursor);
            if let (Some(gate), Some(first)) = (before_station.as_ref(), first_station) {
                let at = StationGateAt {
                    segment: segment_index,
                    station: usize::try_from(first.index).unwrap_or(station_cursor),
                };
                *active_gate_at
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner) = Some(at);
                tracker.flush().await;
                gate(at, cancel).await?;
                if cancel.is_cancelled() {
                    return Ok(LoopStop::Aborted {
                        detail: "收到取消，停在最后完成的站".to_owned(),
                        blocked: ChapterBlocked {
                            segment: at.segment,
                            station: Some(at.station),
                            reason: "已取消".to_owned(),
                        },
                    });
                }
                *active_gate_at
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner) = None;
            }
            let mut next_progress = tracker.progress();
            next_progress.segment = segment_index as i64;
            tracker.set_progress(next_progress);
            try_growth_at(
                &chapter_context,
                &tracker,
                plan,
                &limits,
                segment_index,
                start.segment,
                start.station,
                &mut deferred,
                cancel,
            )
            .await?;
            let ready = Box::pin(checkpoint(&chapter_context, plan, &limits, None, cancel)).await?;
            match ready {
                CheckpointResult::Blocked { detail } => {
                    return Ok(LoopStop::Blocked {
                        segment: segment_index,
                        station: Some(station_cursor),
                        reason: detail,
                    });
                }
                CheckpointResult::Ok { healed, detail } => {
                    if healed {
                        let mut event = RunEventInput::new(RunEventType::Fallback);
                        event.chapter = Some(plan.chapter);
                        event.segment = Some(segment_index as i64);
                        event.section = Some(segment.section.clone());
                        event.station = Some(station_cursor as i64);
                        event.kind = Some("heal".to_owned());
                        event.reason = Some(detail.clone());
                        event.note = Some(detail);
                        tracker.record(event);
                    }
                }
            }
            let tail = tail_segment(segment, station_cursor);
            let segment_options = match before_station.as_ref() {
                None => SegmentRunOptions::default(),
                Some(gate) => SegmentRunOptions {
                    before_station: Some(make_segment_gate(
                        gate,
                        &active_gate_at,
                        &tracker.persistence,
                    )),
                    first_station_gated: first_station.is_some(),
                },
            };
            let outcome = Box::pin(run_segment(
                &chapter_context,
                &tail,
                segment_options,
                cancel,
            ))
            .await?;
            match outcome {
                SegmentOutcome::Done { .. } => {
                    segment_index += 1;
                    station_cursor = 0;
                    route_retries = 0;
                    boss_tries = 0;
                    continue;
                }
                SegmentOutcome::NeedsHandling { needs, .. } => {
                    let station = usize::try_from(needs.station.index).unwrap_or(0);
                    if let StationOutcome::NeedsHandling(ref value) = needs.result
                        && value.need == StationHandlingNeed::Gameover
                    {
                        let key = (segment_index, station);
                        let recoveries = gameover_recoveries.get(&key).copied().unwrap_or(0) + 1;
                        gameover_recoveries.insert(key, recoveries);
                        if recoveries > limits.max_gameover_recoveries {
                            return Ok(LoopStop::Blocked {
                                segment: segment_index,
                                station: Some(station),
                                reason: "游戏结束后连续读档仍没有恢复".to_owned(),
                            });
                        }
                        let mut event = RunEventInput::new(RunEventType::Fallback);
                        event.chapter = Some(plan.chapter);
                        event.segment = Some(segment_index as i64);
                        event.section = Some(segment.section.clone());
                        event.station = Some(station as i64);
                        event.kind = Some("gameover".to_owned());
                        event.reason = Some(value.detail.clone());
                        event.note = Some(format!(
                            "游戏结束，按 11-10 的规矩回到标题读 20 号档：{}",
                            value.detail
                        ));
                        tracker.record(event);
                        let recovered = Box::pin(recover_gameover(
                            chapter_context.io,
                            recover_hook.as_ref(),
                            cancel,
                        ))
                        .await?;
                        if let GameoverRecovery::Blocked { detail } = recovered {
                            return Ok(LoopStop::Blocked {
                                segment: segment_index,
                                station: Some(station),
                                reason: detail,
                            });
                        }
                        tracker.mark(
                            segment_index,
                            station,
                            ChapterStationStatus::Pending,
                            "游戏结束读档后从这里重跑",
                        );
                        chapter_context.session = Arc::new(Mutex::new(create_move_session()));
                        station_cursor = station;
                        continue;
                    }
                    let reason = match &needs.result {
                        StationOutcome::NeedsHandling(value) => format!(
                            "站停在需要人处理的场面（{}）：{}",
                            value.need.as_str(),
                            value.detail
                        ),
                        other => outcome_detail(other).to_owned(),
                    };
                    return Ok(LoopStop::Blocked {
                        segment: segment_index,
                        station: Some(station),
                        reason,
                    });
                }
                SegmentOutcome::Failed { failed, .. } => {
                    let plan_station = &failed.station;
                    let station_index = usize::try_from(plan_station.index).unwrap_or(0);
                    let failure_detail = outcome_detail(&failed.result).to_owned();
                    let failure_reason = match &failed.result {
                        StationOutcome::Failed(value) => value.reason,
                        _ => StationFailureReason::StationError,
                    };
                    if plan_station.do_action == PlanStationAction::Boss {
                        if limits.boss_tries <= boss_tries {
                            return Ok(LoopStop::Blocked {
                                segment: segment_index,
                                station: Some(station_index),
                                reason: format!(
                                    "首领站失败，兜底 {boss_tries} 次都没打赢：{failure_detail}"
                                ),
                            });
                        }
                        let mut event = RunEventInput::new(RunEventType::Fallback);
                        event.chapter = Some(plan.chapter);
                        event.segment = Some(segment_index as i64);
                        event.section = Some(segment.section.clone());
                        event.station = Some(station_index as i64);
                        event.kind = Some("boss-retry".to_owned());
                        event.attempt = Some(boss_tries + 1);
                        event.reason = Some(failure_detail.clone());
                        event.note = Some(format!(
                            "第 {} 段第 {} 站首领没打赢，按兜底刷级再打（第 {}/{} 次）",
                            segment_index + 1,
                            station_index + 1,
                            boss_tries + 1,
                            limits.boss_tries
                        ));
                        tracker.record(event);
                        let stopped = observe(chapter_context.io, cancel).await?;
                        let boss_stop = if stopped.position_known {
                            match (stopped.map_id, stopped.cell) {
                                (Some(map_id), Some(cell)) => Some(StopPosition { map_id, cell }),
                                _ => None,
                            }
                        } else {
                            None
                        };
                        let first_heal =
                            Box::pin(checkpoint(&chapter_context, plan, &limits, None, cancel))
                                .await?;
                        if let CheckpointResult::Blocked { detail } = first_heal {
                            return Ok(LoopStop::Blocked {
                                segment: segment_index,
                                station: Some(station_index),
                                reason: detail,
                            });
                        }
                        let ground = Box::pin(grind_for_boss(
                            &chapter_context,
                            plan,
                            segment,
                            &failed,
                            &limits,
                            cancel,
                        ))
                        .await?;
                        if let BossGrindResult::Blocked { detail } = ground {
                            return Ok(LoopStop::Blocked {
                                segment: segment_index,
                                station: Some(station_index),
                                reason: detail,
                            });
                        }
                        let second_heal =
                            Box::pin(checkpoint(&chapter_context, plan, &limits, None, cancel))
                                .await?;
                        if let CheckpointResult::Blocked { detail } = second_heal {
                            return Ok(LoopStop::Blocked {
                                segment: segment_index,
                                station: Some(station_index),
                                reason: detail,
                            });
                        }
                        let back = Box::pin(return_to_stop(
                            chapter_context.io,
                            &chapter_context,
                            boss_stop,
                            cancel,
                        ))
                        .await?;
                        if let Some(detail) = back {
                            return Ok(LoopStop::Blocked {
                                segment: segment_index,
                                station: Some(station_index),
                                reason: detail,
                            });
                        }
                        boss_tries += 1;
                        station_cursor = station_index;
                        chapter_context.session = Arc::new(Mutex::new(create_move_session()));
                        continue;
                    }
                    if is_retryable_reason(failure_reason) && route_retries < limits.retries {
                        route_retries += 1;
                        let mut event = RunEventInput::new(RunEventType::Fallback);
                        event.chapter = Some(plan.chapter);
                        event.segment = Some(segment_index as i64);
                        event.section = Some(segment.section.clone());
                        event.station = Some(station_index as i64);
                        event.kind = Some("retry".to_owned());
                        event.attempt = Some(route_retries);
                        event.reason = Some(failure_detail.clone());
                        event.note = Some(format!(
                            "第 {} 段第 {} 站失败，换新路线重试 {route_retries}/{}",
                            segment_index + 1,
                            station_index + 1,
                            limits.retries
                        ));
                        tracker.record(event);
                        station_cursor = station_index;
                        chapter_context.session = Arc::new(Mutex::new(create_move_session()));
                        continue;
                    }
                    if plan_station.optional == Some(true) && plan.fallback.skip_optional {
                        tracker.mark(
                            segment_index,
                            station_index,
                            ChapterStationStatus::Skipped,
                            &format!("可选站做不成：{failure_detail}"),
                        );
                        let mut event = RunEventInput::new(RunEventType::Fallback);
                        event.chapter = Some(plan.chapter);
                        event.segment = Some(segment_index as i64);
                        event.section = Some(segment.section.clone());
                        event.station = Some(station_index as i64);
                        event.kind = Some("skip".to_owned());
                        event.reason = Some(failure_detail.clone());
                        event.note = Some(format!(
                            "第 {} 段第 {} 站可选，跳过：{failure_detail}",
                            segment_index + 1,
                            station_index + 1
                        ));
                        tracker.record(event);
                        station_cursor = station_index + 1;
                        continue;
                    }
                    return Ok(LoopStop::Blocked {
                        segment: segment_index,
                        station: Some(station_index),
                        reason: failure_detail,
                    });
                }
            }
        }
        for entry in &deferred {
            let mut event = RunEventInput::new(RunEventType::Warn);
            event.chapter = Some(plan.chapter);
            event.segment = Some(segment_index as i64);
            event.section = section_at(plan, segment_index);
            event.note = Some(format!(
                "成长目标 {} 到章末还没刷成，跳过：{}",
                entry.index + 1,
                entry.reason
            ));
            tracker.record(event);
        }
        let mut unfinished = Vec::new();
        let current = tracker.progress();
        for (segment, row) in current.segments.iter().enumerate() {
            for station in &row.stations {
                if !trusted_station(station) && station.status != ChapterStationStatus::Skipped {
                    unfinished.push(format!("第 {} 段第 {} 站", segment + 1, station.index + 1));
                }
            }
        }
        if !unfinished.is_empty() {
            let joined = unfinished
                .iter()
                .take(5)
                .map(String::as_str)
                .collect::<Vec<_>>()
                .join("、");
            return Ok(LoopStop::Blocked {
                segment: segment_index.min(plan.segments.len().saturating_sub(1)),
                station: None,
                reason: format!("章末还有没完成的站：{joined}"),
            });
        }
        Ok(LoopStop::FinishWithGoal)
    }
    .await;

    let finisher = FinishContext {
        chapter_context: &chapter_context,
        tracker: &tracker,
        plan,
        start_segment: start.segment,
        resumed: start.resumed || start.forced,
        started_ms,
        now: &now,
        cancel,
    };

    let result = match loop_outcome {
        Ok(LoopStop::Aborted { detail, blocked }) => {
            finisher
                .finish(ChapterRunStatus::Aborted, detail, Some(blocked))
                .await
        }
        Ok(LoopStop::Blocked {
            segment,
            station,
            reason,
        }) => finisher.block(segment, station, reason).await,
        Ok(LoopStop::FinishWithGoal) => finisher.finish_with_goal().await,
        Err(error) => {
            let text = error.to_string();
            if is_abort(&error, cancel) {
                let at = active_gate_at
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .unwrap_or(StationGateAt {
                        segment: start.segment,
                        station: start.station,
                    });
                finisher
                    .finish(
                        ChapterRunStatus::Aborted,
                        format!("执行被打断：{text}"),
                        Some(ChapterBlocked {
                            segment: at.segment,
                            station: Some(at.station),
                            reason: text,
                        }),
                    )
                    .await
            } else {
                finisher
                    .block(
                        start.segment,
                        Some(start.station),
                        format!("执行器出错：{text}"),
                    )
                    .await
            }
        }
    };
    Ok(result)
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::sync::{Arc, Mutex, PoisonError};

    use async_trait::async_trait;
    use ffpr_io::sim::{Facing, GameScene};
    use ffpr_io::{Fields, GameIO, GameIoError, Reply};
    use serde_json::{Map, json};
    use tokio_util::sync::CancellationToken;

    use crate::log::RunEventType;
    use crate::plan::{
        BossReference, ChapterBossLostFallback, ChapterFallback, ChapterProgressStatus,
        MapReference, PlanStationAction, StationTarget,
    };
    use crate::report::{BuildChapterRunReportInput, build_chapter_run_report};
    use crate::resume::{ResumeOptions, ResumePosition, resume_chapter};
    use crate::station::StationError;
    use crate::testing::chapter_fake_game::{
        ChapterFakeIo, ChapterGameOptions, ChapterStart, create_chapter_game,
    };
    use crate::testing::chapter_harness::{
        FailAt, chapter_one, ensure_chapter_process_env, harness,
    };
    use crate::testing::chapter_helpers::{read_progress, station_status};
    use crate::testing::plan::{chapter, chest_target, fallback, road_target, segment, station};

    use super::{ChapterOptions, ChapterRunStatus, StationGateAt};

    struct ScenarioFlagsQueryIo<'a> {
        inner: &'a ChapterFakeIo,
        reply: Reply,
    }

    #[async_trait]
    impl GameIO for ScenarioFlagsQueryIo<'_> {
        async fn send(
            &self,
            op: &str,
            fields: Option<Fields>,
            wait_ms: Option<u64>,
            cancellation: &CancellationToken,
        ) -> Result<Reply, GameIoError> {
            self.inner.send(op, fields, wait_ms, cancellation).await
        }

        async fn query(
            &self,
            query: &str,
            fields: Option<Fields>,
            cancellation: &CancellationToken,
        ) -> Result<Reply, GameIoError> {
            if query == "scenarioflags" {
                return Ok(self.reply.clone());
            }
            self.inner.query(query, fields, cancellation).await
        }

        async fn run_ps(
            &self,
            script: &str,
            cancellation: &CancellationToken,
        ) -> Result<String, GameIoError> {
            self.inner.run_ps(script, cancellation).await
        }

        async fn sleep(
            &self,
            ms: u64,
            cancellation: &CancellationToken,
        ) -> Result<(), GameIoError> {
            self.inner.sleep(ms, cancellation).await
        }

        fn now(&self) -> f64 {
            self.inner.now()
        }
    }

    #[tokio::test]
    async fn whole_chapter_finishes_in_fake_game_with_zero_model_calls() {
        ensure_chapter_process_env();
        let cancel = CancellationToken::new();
        let game = create_chapter_game(ChapterGameOptions {
            encounter_every_steps: Some(1.0),
            ..Default::default()
        })
        .expect("chapter game");
        let h = harness(&game.io, game.data.as_ref(), &game.graph);
        let plan = chapter_one();
        let result = h
            .run(&plan, None, ChapterOptions::default(), None)
            .await
            .expect("chapter run");

        assert_eq!(result.status, ChapterRunStatus::Done);
        let progress = read_progress("ff1", h.progress_path(), &cancel)
            .await
            .expect("read progress")
            .expect("progress present");
        assert_eq!(progress.status, ChapterProgressStatus::Done);
        assert_eq!(station_status(&progress, 0, 0), "done");
        assert_eq!(station_status(&progress, 0, 1), "done");
        assert_eq!(station_status(&progress, 0, 2), "done");
        assert_eq!(station_status(&progress, 1, 0), "done");
        assert_eq!(station_status(&progress, 1, 1), "done");
        let end_events = h.log.by_type(RunEventType::RunEnd);
        let end = end_events.last().expect("run.end");
        assert_eq!(end.status.as_deref(), Some("done"));
        assert_eq!(end.model_calls, Some(0));
        assert_eq!(h.log.by_type(RunEventType::Resume).len(), 0);
    }

    #[tokio::test]
    async fn unset_ending_flag_blocks_chapter_as_goal_unmet() {
        ensure_chapter_process_env();
        let cancel = CancellationToken::new();
        let game = create_chapter_game(ChapterGameOptions {
            encounter_every_steps: Some(0.0),
            ..Default::default()
        })
        .expect("chapter game");
        let io = ScenarioFlagsQueryIo {
            inner: &game.io,
            reply: Map::from_iter([
                ("ok".to_owned(), json!(true)),
                (
                    "scenarioflags".to_owned(),
                    json!({
                        "ready": true,
                        "flags": { "ScenarioFlag1[1]": 0 },
                        "total": 1
                    }),
                ),
            ]),
        };
        let h = harness(&io, game.data.as_ref(), &game.graph);
        let result = h
            .run(&chapter_one(), None, ChapterOptions::default(), None)
            .await
            .expect("chapter run");

        assert_eq!(result.status, ChapterRunStatus::Blocked);
        assert!(result.detail.contains("章目标没达成"), "{}", result.detail);
        let progress = read_progress("ff1", h.progress_path(), &cancel)
            .await
            .expect("read progress")
            .expect("progress present");
        assert_eq!(progress.status, ChapterProgressStatus::Blocked);
        assert!(
            progress
                .blocked_text
                .as_deref()
                .unwrap_or("")
                .contains("ScenarioFlag1[1]"),
            "{:?}",
            progress.blocked_text
        );
    }

    #[tokio::test]
    async fn unready_scenarioflags_blocks_chapter_as_goal_unavailable() {
        ensure_chapter_process_env();
        let cancel = CancellationToken::new();
        let game = create_chapter_game(ChapterGameOptions {
            encounter_every_steps: Some(0.0),
            ..Default::default()
        })
        .expect("chapter game");
        let io = ScenarioFlagsQueryIo {
            inner: &game.io,
            reply: Map::from_iter([
                ("ok".to_owned(), json!(true)),
                (
                    "scenarioflags".to_owned(),
                    json!({ "ready": false, "flags": {}, "total": 0 }),
                ),
            ]),
        };
        let h = harness(&io, game.data.as_ref(), &game.graph);
        let result = h
            .run(&chapter_one(), None, ChapterOptions::default(), None)
            .await
            .expect("chapter run");

        assert_eq!(result.status, ChapterRunStatus::Blocked);
        assert!(
            result.detail.contains("章目标无法核对"),
            "{}",
            result.detail
        );
        let progress = read_progress("ff1", h.progress_path(), &cancel)
            .await
            .expect("read progress")
            .expect("progress present");
        assert_eq!(progress.status, ChapterProgressStatus::Blocked);
    }

    #[tokio::test]
    async fn missing_scenarioflags_on_old_bridge_blocks_chapter_as_goal_unavailable() {
        ensure_chapter_process_env();
        let cancel = CancellationToken::new();
        let game = create_chapter_game(ChapterGameOptions {
            encounter_every_steps: Some(0.0),
            ..Default::default()
        })
        .expect("chapter game");
        // The live query turns an old bridge's "未知的 op" into {}, so no member arrives.
        let io = ScenarioFlagsQueryIo {
            inner: &game.io,
            reply: Map::new(),
        };
        let h = harness(&io, game.data.as_ref(), &game.graph);
        let result = h
            .run(&chapter_one(), None, ChapterOptions::default(), None)
            .await
            .expect("chapter run");

        assert_eq!(result.status, ChapterRunStatus::Blocked);
        assert!(
            result.detail.contains("章目标无法核对"),
            "{}",
            result.detail
        );
        let progress = read_progress("ff1", h.progress_path(), &cancel)
            .await
            .expect("read progress")
            .expect("progress present");
        assert_eq!(progress.status, ChapterProgressStatus::Blocked);
    }

    #[tokio::test]
    async fn failed_optional_station_is_skipped_and_recorded_while_later_stations_run() {
        ensure_chapter_process_env();
        let cancel = CancellationToken::new();
        let game = create_chapter_game(ChapterGameOptions {
            encounter_every_steps: Some(1.0),
            ..Default::default()
        })
        .expect("chapter game");
        let h = harness(&game.io, game.data.as_ref(), &game.graph);
        let mut plan = chapter_one();
        let mut bad_optional = station(
            0,
            PlanStationAction::Move,
            StationTarget::Map(MapReference {
                map_id: 999,
                name: None,
            }),
        );
        bad_optional.optional = Some(true);
        plan.segments[1].stations = vec![
            bad_optional,
            station(1, PlanStationAction::Move, road_target()),
        ];
        let result = h
            .run(&plan, None, ChapterOptions::default(), None)
            .await
            .expect("chapter run");

        assert_eq!(result.status, ChapterRunStatus::Done);
        let progress = read_progress("ff1", h.progress_path(), &cancel)
            .await
            .expect("read progress")
            .expect("progress present");
        assert_eq!(station_status(&progress, 1, 0), "skipped");
        let note = &progress.segments[1].stations[0].note;
        assert!(note.contains("999") || note.contains("没有地图"), "{note}");
        assert!(
            h.log
                .by_type(RunEventType::Fallback)
                .iter()
                .any(|event| event.kind.as_deref() == Some("skip"))
        );
    }

    #[tokio::test]
    async fn resuming_after_mid_chapter_crash_skips_previously_completed_stations() {
        ensure_chapter_process_env();
        let cancel = CancellationToken::new();
        let game = create_chapter_game(ChapterGameOptions {
            encounter_every_steps: Some(1.0),
            ..Default::default()
        })
        .expect("chapter game");
        let h = harness(&game.io, game.data.as_ref(), &game.graph);
        let plan = chapter_one();
        h.log.set_fail_at(Some(FailAt {
            event_type: RunEventType::StationStart,
            segment: 0,
            station: 2,
        }));
        let crashed = h
            .run(&plan, None, ChapterOptions::default(), None)
            .await
            .expect("crashed run");
        assert_eq!(crashed.status, ChapterRunStatus::Aborted);

        let progress = read_progress("ff1", h.progress_path(), &cancel)
            .await
            .expect("read progress")
            .expect("progress present");
        assert_eq!(station_status(&progress, 0, 0), "done");
        assert_eq!(station_status(&progress, 0, 1), "done");
        assert_eq!(station_status(&progress, 0, 2), "current");
        let before_resume = h.log.events().len();

        let resumed = h
            .run(&plan, Some(&progress), ChapterOptions::default(), None)
            .await
            .expect("resumed run");
        assert_eq!(resumed.status, ChapterRunStatus::Done);
        let events = h.log.events();
        let starts: Vec<_> = events[before_resume..]
            .iter()
            .filter(|event| event.event_type == RunEventType::StationStart)
            .collect();
        assert_eq!(starts.first().and_then(|e| e.segment), Some(0));
        assert_eq!(starts.first().and_then(|e| e.station), Some(2));
        assert!(
            !starts
                .iter()
                .any(|event| event.segment == Some(0) && event.station == Some(0))
        );
        assert_eq!(h.log.by_type(RunEventType::Resume).len(), 1);
        let saved = read_progress("ff1", h.progress_path(), &cancel)
            .await
            .expect("read saved")
            .expect("saved present");
        assert_eq!(saved.status, ChapterProgressStatus::Done);
    }

    #[tokio::test]
    async fn from_starts_at_requested_station_and_marks_earlier_unfinished_stations_skipped() {
        ensure_chapter_process_env();
        let cancel = CancellationToken::new();
        let game = create_chapter_game(ChapterGameOptions {
            encounter_every_steps: Some(1.0),
            ..Default::default()
        })
        .expect("chapter game");
        let h = harness(&game.io, game.data.as_ref(), &game.graph);
        let plan = chapter_one();
        h.log.set_fail_at(Some(FailAt {
            event_type: RunEventType::StationStart,
            segment: 0,
            station: 2,
        }));
        let crashed = h
            .run(&plan, None, ChapterOptions::default(), None)
            .await
            .expect("crashed run");
        assert_eq!(crashed.status, ChapterRunStatus::Aborted);
        let progress = read_progress("ff1", h.progress_path(), &cancel)
            .await
            .expect("read progress")
            .expect("progress present");
        let before = h.log.events().len();

        let resumed = h
            .run(
                &plan,
                Some(&progress),
                ChapterOptions {
                    from: Some(ResumePosition {
                        segment: 1,
                        station: 0,
                    }),
                    ..Default::default()
                },
                None,
            )
            .await
            .expect("resumed with --from");
        assert_eq!(resumed.status, ChapterRunStatus::Done);
        let events = h.log.events();
        let starts: Vec<_> = events[before..]
            .iter()
            .filter(|event| event.event_type == RunEventType::StationStart)
            .collect();
        assert_eq!(starts.first().and_then(|e| e.segment), Some(1));
        assert_eq!(starts.first().and_then(|e| e.station), Some(0));
        let saved = read_progress("ff1", h.progress_path(), &cancel)
            .await
            .expect("read saved")
            .expect("saved present");
        assert_eq!(station_status(&saved, 0, 2), "skipped");
        assert!(
            saved.segments[0].stations[2].note.contains("--from"),
            "{}",
            saved.segments[0].stations[2].note
        );
    }

    #[tokio::test]
    async fn changed_plan_rejects_resume_while_abandon_starts_over() {
        ensure_chapter_process_env();
        let cancel = CancellationToken::new();
        let game = create_chapter_game(ChapterGameOptions {
            encounter_every_steps: Some(1.0),
            ..Default::default()
        })
        .expect("chapter game");
        let h = harness(&game.io, game.data.as_ref(), &game.graph);
        let plan = chapter_one();
        h.log.set_fail_at(Some(FailAt {
            event_type: RunEventType::StationStart,
            segment: 0,
            station: 2,
        }));
        let _ = h
            .run(&plan, None, ChapterOptions::default(), None)
            .await
            .expect("first run");
        let progress = read_progress("ff1", h.progress_path(), &cancel)
            .await
            .expect("read progress")
            .expect("progress present");

        let mut changed_plan = plan.clone();
        changed_plan.goal = "换了一份计划".to_owned();
        let err = h
            .run(
                &changed_plan,
                Some(&progress),
                ChapterOptions::default(),
                None,
            )
            .await
            .expect_err("changed plan must fail resume");
        assert!(err.to_string().contains("章进度和当前计划对不上"), "{err}");

        let mut fresh_plan = chapter(vec![segment(
            0,
            "重来",
            vec![station(0, PlanStationAction::Open, chest_target())],
        )]);
        fresh_plan.goal = "换了一份计划".to_owned();
        let before = h.log.events().len();
        let abandoned = h
            .run(
                &fresh_plan,
                Some(&progress),
                ChapterOptions {
                    abandon: true,
                    ..Default::default()
                },
                None,
            )
            .await
            .expect("abandon run");
        assert_eq!(abandoned.status, ChapterRunStatus::Done);
        let events = h.log.events();
        let starts: Vec<_> = events[before..]
            .iter()
            .filter(|event| event.event_type == RunEventType::StationStart)
            .collect();
        assert_eq!(starts.first().and_then(|e| e.segment), Some(0));
        assert_eq!(starts.first().and_then(|e| e.station), Some(0));
        let saved = read_progress("ff1", h.progress_path(), &cancel)
            .await
            .expect("read saved")
            .expect("saved present");
        assert_eq!(saved.revision, progress.revision + 1);
    }

    #[tokio::test]
    async fn boss_loss_with_zero_fallback_tries_blocks_chapter_with_reason_in_progress_and_log() {
        ensure_chapter_process_env();
        let cancel = CancellationToken::new();
        let game = create_chapter_game(ChapterGameOptions {
            encounter_every_steps: Some(1.0),
            fail_next_battles: Some(1),
            ..Default::default()
        })
        .expect("chapter game");
        let h = harness(&game.io, game.data.as_ref(), &game.graph);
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
                tries: 0,
            },
            ..fallback(None)
        }));
        let result = h
            .run(&plan, None, ChapterOptions::default(), None)
            .await
            .expect("chapter run");

        assert_eq!(result.status, ChapterRunStatus::Blocked);
        let blocked_info = result.blocked.as_ref().expect("blocked detail");
        assert!(
            blocked_info.reason.contains("首领"),
            "{}",
            blocked_info.reason
        );
        let progress = read_progress("ff1", h.progress_path(), &cancel)
            .await
            .expect("read progress")
            .expect("progress present");
        assert_eq!(progress.status, ChapterProgressStatus::Blocked);
        assert!(
            progress
                .blocked_text
                .as_deref()
                .unwrap_or("")
                .contains("首领"),
            "{:?}",
            progress.blocked_text
        );
        assert_eq!(station_status(&progress, 0, 0), "failed");
        let blocked_events = h.log.by_type(RunEventType::Blocked);
        let blocked_event = blocked_events.last().expect("blocked event");
        assert!(
            blocked_event
                .reason
                .as_deref()
                .unwrap_or("")
                .contains("首领"),
            "{:?}",
            blocked_event.reason
        );
    }

    #[tokio::test]
    async fn exhausted_route_retries_block_chapter_and_record_each_attempt() {
        ensure_chapter_process_env();
        let cancel = CancellationToken::new();
        let game = create_chapter_game(ChapterGameOptions {
            encounter_every_steps: Some(0.0),
            ..Default::default()
        })
        .expect("chapter game");
        let h = harness(&game.io, game.data.as_ref(), &game.graph);
        let mut plan = chapter(vec![segment(
            0,
            "走不到",
            vec![station(
                0,
                PlanStationAction::Move,
                StationTarget::Map(MapReference {
                    map_id: 11,
                    name: None,
                }),
            )],
        )]);
        plan.fallback = fallback(Some(ChapterFallback {
            retries: 1,
            ..fallback(None)
        }));
        let result = h
            .run(&plan, None, ChapterOptions::default(), None)
            .await
            .expect("chapter run");

        assert_eq!(result.status, ChapterRunStatus::Blocked);
        let retries: Vec<_> = h
            .log
            .by_type(RunEventType::Fallback)
            .into_iter()
            .filter(|event| event.kind.as_deref() == Some("retry"))
            .collect();
        assert_eq!(retries.len(), 1);
        let progress = read_progress("ff1", h.progress_path(), &cancel)
            .await
            .expect("read progress")
            .expect("progress present");
        assert_eq!(progress.status, ChapterProgressStatus::Blocked);
        let blocked_text = progress.blocked_text.as_deref().unwrap_or("");
        assert!(
            blocked_text.contains("走不到")
                || blocked_text.contains("没有")
                || blocked_text.contains("路"),
            "{blocked_text}"
        );
    }

    #[tokio::test]
    async fn resumed_chapter_report_does_not_double_count_stations_chests_or_battles() {
        ensure_chapter_process_env();
        let cancel = CancellationToken::new();
        let game = create_chapter_game(ChapterGameOptions {
            encounter_every_steps: Some(1.0),
            ..Default::default()
        })
        .expect("chapter game");
        let h = harness(&game.io, game.data.as_ref(), &game.graph);
        let plan = chapter_one();
        h.log.set_fail_at(Some(FailAt {
            event_type: RunEventType::StationStart,
            segment: 0,
            station: 2,
        }));
        let _ = h
            .run(&plan, None, ChapterOptions::default(), None)
            .await
            .expect("first run");
        let progress = read_progress("ff1", h.progress_path(), &cancel)
            .await
            .expect("read progress")
            .expect("progress present");
        let _ = h
            .run(&plan, Some(&progress), ChapterOptions::default(), None)
            .await
            .expect("resumed run");
        let saved = read_progress("ff1", h.progress_path(), &cancel)
            .await
            .expect("read saved")
            .expect("saved present");

        let events = h.log.events();
        let report = build_chapter_run_report(BuildChapterRunReportInput {
            game: "ff1",
            run: h.log.run(),
            events: &events,
            plan: Some(&plan),
            progress: Some(&saved),
            chapter: None,
            chapter_events: Some(&events),
        });
        let stations: Vec<_> = report
            .segments
            .iter()
            .flat_map(|row| row.stations.iter())
            .collect();
        assert_eq!(stations.len(), 5);
        let keys: HashSet<String> = stations
            .iter()
            .map(|row| format!("{}:{}", row.segment, row.station))
            .collect();
        assert_eq!(keys.len(), 5);
        assert_eq!(report.chests.opened, 1);
        assert_eq!(report.metrics.chests_opened, 1);
        assert_eq!(report.battles.total, 1);
        assert_eq!(report.model_calls, Some(0));
    }

    #[tokio::test]
    async fn before_station_gate_runs_before_every_station_including_first_and_cross_segment() {
        ensure_chapter_process_env();
        let game = create_chapter_game(ChapterGameOptions {
            encounter_every_steps: Some(0.0),
            ..Default::default()
        })
        .expect("chapter game");
        let h = harness(&game.io, game.data.as_ref(), &game.graph);
        let plan = chapter_one();
        let run_cancel = CancellationToken::new();
        let seen: Arc<Mutex<Vec<StationGateAt>>> = Arc::new(Mutex::new(Vec::new()));
        let tokens: Arc<Mutex<Vec<CancellationToken>>> = Arc::new(Mutex::new(Vec::new()));
        let seen_hook = Arc::clone(&seen);
        let tokens_hook = Arc::clone(&tokens);

        let result = h
            .run(
                &plan,
                None,
                ChapterOptions {
                    before_station: Some(Arc::new(move |at, signal| {
                        seen_hook
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner)
                            .push(at);
                        tokens_hook
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner)
                            .push(signal.clone());
                        Box::pin(async { Ok(()) })
                    })),
                    ..Default::default()
                },
                Some(run_cancel.clone()),
            )
            .await
            .expect("chapter run");

        assert_eq!(result.status, ChapterRunStatus::Done);
        assert_eq!(
            *seen.lock().unwrap_or_else(PoisonError::into_inner),
            vec![
                StationGateAt {
                    segment: 0,
                    station: 0
                },
                StationGateAt {
                    segment: 0,
                    station: 1
                },
                StationGateAt {
                    segment: 0,
                    station: 2
                },
                StationGateAt {
                    segment: 1,
                    station: 0
                },
                StationGateAt {
                    segment: 1,
                    station: 1
                },
            ]
        );
        // Cancelling the passed token must cancel every token handed to `before_station`.
        let recorded_tokens = tokens.lock().unwrap_or_else(PoisonError::into_inner);
        assert!(recorded_tokens.iter().all(|token| !token.is_cancelled()));
        run_cancel.cancel();
        assert!(recorded_tokens.iter().all(CancellationToken::is_cancelled));
    }

    #[tokio::test]
    async fn cancelling_during_before_station_gate_aborts_without_failing_and_resumes_at_same_station()
     {
        ensure_chapter_process_env();
        let read_cancel = CancellationToken::new();
        let game = create_chapter_game(ChapterGameOptions {
            encounter_every_steps: Some(0.0),
            ..Default::default()
        })
        .expect("chapter game");
        let h = harness(&game.io, game.data.as_ref(), &game.graph);
        let plan = chapter_one();
        let run_cancel = CancellationToken::new();
        let first_run_seen: Arc<Mutex<Vec<StationGateAt>>> = Arc::new(Mutex::new(Vec::new()));
        let seen_hook = Arc::clone(&first_run_seen);
        let trigger_cancel = run_cancel.clone();

        let aborted = h
            .run(
                &plan,
                None,
                ChapterOptions {
                    before_station: Some(Arc::new(move |at, signal| {
                        seen_hook
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner)
                            .push(at);
                        let trigger = trigger_cancel.clone();
                        Box::pin(async move {
                            if at.segment == 0 && at.station == 2 {
                                trigger.cancel();
                                signal.cancelled().await;
                                return Err(StationError::Message("闸门收到取消".to_owned()));
                            }
                            Ok(())
                        })
                    })),
                    ..Default::default()
                },
                Some(run_cancel),
            )
            .await
            .expect("aborted run");

        assert_eq!(aborted.status, ChapterRunStatus::Aborted);
        assert_eq!(
            *first_run_seen
                .lock()
                .unwrap_or_else(PoisonError::into_inner),
            vec![
                StationGateAt {
                    segment: 0,
                    station: 0
                },
                StationGateAt {
                    segment: 0,
                    station: 1
                },
                StationGateAt {
                    segment: 0,
                    station: 2
                },
            ]
        );
        let saved_after_abort = read_progress("ff1", h.progress_path(), &read_cancel)
            .await
            .expect("read progress")
            .expect("progress present");
        assert_eq!(saved_after_abort.status, ChapterProgressStatus::Aborted);
        assert_eq!(station_status(&saved_after_abort, 0, 0), "done");
        assert_eq!(station_status(&saved_after_abort, 0, 1), "done");
        assert_eq!(station_status(&saved_after_abort, 0, 2), "pending");
        assert_eq!(h.log.by_type(RunEventType::Warn).len(), 0);

        let resume_pos = resume_chapter(&plan, Some(&saved_after_abort), ResumeOptions::default())
            .expect("resume_chapter");
        assert_eq!(resume_pos.segment, 0);
        assert_eq!(resume_pos.station, 2);
        assert!(resume_pos.resumed);

        // Resume with a new gate: must also call before_station before the resumed first station (0:2).
        let resumed_seen: Arc<Mutex<Vec<StationGateAt>>> = Arc::new(Mutex::new(Vec::new()));
        let resumed_hook = Arc::clone(&resumed_seen);
        let before_resume_events = h.log.events().len();
        let resumed = h
            .run(
                &plan,
                Some(&saved_after_abort),
                ChapterOptions {
                    before_station: Some(Arc::new(move |at, _| {
                        resumed_hook
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner)
                            .push(at);
                        Box::pin(async { Ok(()) })
                    })),
                    ..Default::default()
                },
                None,
            )
            .await
            .expect("resumed run");

        assert_eq!(resumed.status, ChapterRunStatus::Done);
        assert_eq!(
            *resumed_seen.lock().unwrap_or_else(PoisonError::into_inner),
            vec![
                StationGateAt {
                    segment: 0,
                    station: 2
                },
                StationGateAt {
                    segment: 1,
                    station: 0
                },
                StationGateAt {
                    segment: 1,
                    station: 1
                },
            ]
        );
        let events = h.log.events();
        let starts: Vec<(Option<i64>, Option<i64>)> = events[before_resume_events..]
            .iter()
            .filter(|event| event.event_type == RunEventType::StationStart)
            .map(|event| (event.segment, event.station))
            .collect();
        assert_eq!(
            starts,
            vec![(Some(0), Some(2)), (Some(1), Some(0)), (Some(1), Some(1))]
        );
        let final_progress = read_progress("ff1", h.progress_path(), &read_cancel)
            .await
            .expect("read final")
            .expect("final present");
        assert_eq!(final_progress.status, ChapterProgressStatus::Done);
    }

    #[tokio::test]
    async fn cancelling_before_cross_segment_first_station_leaves_new_segment_pending_and_resumes_there()
     {
        ensure_chapter_process_env();
        let read_cancel = CancellationToken::new();
        let game = create_chapter_game(ChapterGameOptions {
            encounter_every_steps: Some(0.0),
            ..Default::default()
        })
        .expect("chapter game");
        let h = harness(&game.io, game.data.as_ref(), &game.graph);
        let plan = chapter_one();
        let run_cancel = CancellationToken::new();
        let trigger_cancel = run_cancel.clone();

        let aborted = h
            .run(
                &plan,
                None,
                ChapterOptions {
                    before_station: Some(Arc::new(move |at, signal| {
                        let trigger = trigger_cancel.clone();
                        Box::pin(async move {
                            if at.segment == 1 && at.station == 0 {
                                trigger.cancel();
                                signal.cancelled().await;
                            }
                            Ok(())
                        })
                    })),
                    ..Default::default()
                },
                Some(run_cancel),
            )
            .await
            .expect("aborted run");

        assert_eq!(aborted.status, ChapterRunStatus::Aborted);
        let saved = read_progress("ff1", h.progress_path(), &read_cancel)
            .await
            .expect("read saved")
            .expect("saved present");
        assert_eq!(saved.status, ChapterProgressStatus::Aborted);
        assert_eq!(station_status(&saved, 0, 2), "done");
        assert_eq!(station_status(&saved, 1, 0), "pending");

        let next =
            resume_chapter(&plan, Some(&saved), ResumeOptions::default()).expect("resume_chapter");
        assert_eq!(next.segment, 1);
        assert_eq!(next.station, 0);

        let resumed_seen: Arc<Mutex<Vec<StationGateAt>>> = Arc::new(Mutex::new(Vec::new()));
        let resumed_hook = Arc::clone(&resumed_seen);
        let resumed = h
            .run(
                &plan,
                Some(&saved),
                ChapterOptions {
                    before_station: Some(Arc::new(move |at, _| {
                        resumed_hook
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner)
                            .push(at);
                        Box::pin(async { Ok(()) })
                    })),
                    ..Default::default()
                },
                None,
            )
            .await
            .expect("resumed run");
        assert_eq!(resumed.status, ChapterRunStatus::Done);
        assert_eq!(
            *resumed_seen.lock().unwrap_or_else(PoisonError::into_inner),
            vec![
                StationGateAt {
                    segment: 1,
                    station: 0
                },
                StationGateAt {
                    segment: 1,
                    station: 1
                },
            ]
        );
    }

    // Ported from `test/runner/chapter/stop-battle.test.ts` test #1
    // (test #2 already lives in `crates/ffpr-runner/src/station/stop.rs`).
    #[tokio::test]
    async fn stop_settles_active_battle_with_current_segment_rules_before_blocking() {
        ensure_chapter_process_env();
        let cancel = CancellationToken::new();
        let game = create_chapter_game(ChapterGameOptions {
            start: Some(ChapterStart {
                map_id: 12,
                cell: [3, 1],
                facing: Some(Facing::Right),
            }),
            encounter_every_steps: Some(1.0),
            ..Default::default()
        })
        .expect("chapter game");
        let mut fields = Fields::new();
        fields.insert("path".to_owned(), json!([[4, 1]]));
        game.io
            .send("walkpath", Some(fields), None, &cancel)
            .await
            .expect("walkpath");
        assert_eq!(game.state.snapshot().scene, GameScene::Battle);

        let h = harness(&game.io, game.data.as_ref(), &game.graph);
        let mut plan = chapter(vec![segment(
            0,
            "停下",
            vec![station(
                0,
                PlanStationAction::Move,
                StationTarget::Map(MapReference {
                    map_id: 999,
                    name: None,
                }),
            )],
        )]);
        plan.fallback = fallback(Some(ChapterFallback {
            retries: 0,
            ..fallback(None)
        }));

        let result = h
            .run(&plan, None, ChapterOptions::default(), None)
            .await
            .expect("chapter run");

        assert_eq!(result.status, ChapterRunStatus::Blocked);
        assert_eq!(game.state.snapshot().scene, GameScene::Free);
        assert!(result.detail.contains("战斗"), "{}", result.detail);
        let battles = h.log.by_type(RunEventType::Battle);
        let battle = battles.last().expect("battle event");
        assert_eq!(battle.won, Some(true));
        let events = h.log.events();
        let battle_at = events
            .iter()
            .position(|event| event.event_type == RunEventType::Battle && event.won == Some(true));
        let blocked_at = events
            .iter()
            .position(|event| event.event_type == RunEventType::Blocked);
        assert!(battle_at.is_some());
        assert!(
            blocked_at > battle_at,
            "battle_at={battle_at:?}, blocked_at={blocked_at:?}"
        );
    }

    #[tokio::test]
    async fn live_failure_state_is_recorded_on_failed_station_end_and_blocked_events() {
        ensure_chapter_process_env();
        let cancel = CancellationToken::new();
        let game = create_chapter_game(ChapterGameOptions {
            start: Some(ChapterStart {
                map_id: 12,
                cell: [3, 1],
                facing: Some(Facing::Right),
            }),
            ..Default::default()
        })
        .expect("chapter game");

        let mut plan = chapter(vec![segment(
            0,
            "失败态测试",
            vec![station(
                0,
                PlanStationAction::Move,
                StationTarget::Map(MapReference {
                    map_id: 999,
                    name: None,
                }),
            )],
        )]);
        plan.fallback = fallback(Some(ChapterFallback {
            retries: 0,
            ..fallback(None)
        }));

        let log = crate::testing::station_helpers::MemoryLog::new();
        let graph = game
            .graph
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let mut input = crate::station::RunnerContextInput::new(&game.io, game.data.as_ref(), &log);
        input.chapter = Some(1);
        input.graph = Some(&graph);
        input.failure_state = Some(crate::station::FailureStateCapture {
            timeout: std::time::Duration::from_secs(3),
            recent_inputs: Some(Arc::new(|| {
                vec![crate::log::RecentInputRecord {
                    key: "Right".to_owned(),
                    at: "2026-12-16T12:00:00.000Z".to_owned(),
                }]
            })),
        });
        let context = crate::station::create_runner_context(input);
        let dir =
            std::env::temp_dir().join(format!("ffpr-chapter-failure-state-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let progress_path = dir.join("chapter-progress.json");

        let result = super::execute_chapter(
            &context,
            &plan,
            None,
            ChapterOptions {
                progress_path: Some(progress_path),
                ..ChapterOptions::default()
            },
            &cancel,
        )
        .await
        .expect("chapter run");
        let _ = std::fs::remove_dir_all(&dir);

        assert_eq!(result.status, ChapterRunStatus::Blocked);
        let station_ends = log.by_type(RunEventType::StationEnd);
        assert_eq!(station_ends.len(), 1);
        assert_eq!(
            station_ends[0].result,
            Some(crate::log::RunStationResult::Failed)
        );
        let station_state = station_ends[0].state.as_ref().expect("station.end state");
        assert_eq!(station_state.screen.as_deref(), Some("free"));
        assert_eq!(station_state.map.as_ref().and_then(|m| m.id), Some(12));
        assert_eq!(
            station_state.map.as_ref().and_then(|m| m.cell),
            Some([3, 1])
        );
        assert_eq!(
            station_state.map.as_ref().and_then(|m| m.facing.as_deref()),
            Some("Right")
        );
        assert!(station_state.party.is_some());
        assert!(station_state.items.is_some());
        assert_eq!(station_state.recent_inputs.as_ref().map(Vec::len), Some(1));
        assert_eq!(station_state.error, None);

        let blocked = log.by_type(RunEventType::Blocked);
        assert_eq!(blocked.len(), 1);
        let blocked_state = blocked[0].state.as_ref().expect("blocked state");
        assert_eq!(blocked_state.screen.as_deref(), Some("free"));
        assert_eq!(blocked_state.map.as_ref().and_then(|m| m.id), Some(12));
        assert!(blocked_state.party.is_some());
        assert!(blocked_state.items.is_some());
        assert_eq!(blocked_state.recent_inputs.as_ref().map(Vec::len), Some(1));
    }

    #[tokio::test]
    async fn failure_state_read_error_or_timeout_preserves_station_result_and_records_error() {
        struct FailingReadIo<'a> {
            inner: &'a ChapterFakeIo,
            delay_sample: std::time::Duration,
        }

        #[async_trait]
        impl GameIO for FailingReadIo<'_> {
            async fn send(
                &self,
                op: &str,
                fields: Option<Fields>,
                wait_ms: Option<u64>,
                cancel: &CancellationToken,
            ) -> Result<Reply, GameIoError> {
                if op == "pos" {
                    return Err(GameIoError::new("桥插件离线"));
                }
                self.inner.send(op, fields, wait_ms, cancel).await
            }

            async fn query(
                &self,
                query: &str,
                fields: Option<Fields>,
                cancel: &CancellationToken,
            ) -> Result<Reply, GameIoError> {
                if query == "sample" && !self.delay_sample.is_zero() {
                    tokio::select! {
                        _ = cancel.cancelled() => return Err(GameIoError::new("操作已取消")),
                        _ = tokio::time::sleep(self.delay_sample) => {}
                    }
                }
                if query == "items" {
                    return Err(GameIoError::new("背包不可读"));
                }
                self.inner.query(query, fields, cancel).await
            }

            async fn run_ps(
                &self,
                script: &str,
                cancel: &CancellationToken,
            ) -> Result<String, GameIoError> {
                self.inner.run_ps(script, cancel).await
            }

            async fn sleep(&self, ms: u64, cancel: &CancellationToken) -> Result<(), GameIoError> {
                self.inner.sleep(ms, cancel).await
            }

            fn now(&self) -> f64 {
                self.inner.now()
            }
        }

        ensure_chapter_process_env();
        let cancel = CancellationToken::new();
        let game = create_chapter_game(ChapterGameOptions::default()).expect("chapter game");
        let bad_io = FailingReadIo {
            inner: &game.io,
            delay_sample: std::time::Duration::from_secs(5),
        };
        let log = crate::testing::station_helpers::MemoryLog::new();
        let graph = game
            .graph
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let mut input = crate::station::RunnerContextInput::new(&bad_io, game.data.as_ref(), &log);
        input.chapter = Some(1);
        input.graph = Some(&graph);
        input.failure_state = Some(crate::station::FailureStateCapture {
            timeout: std::time::Duration::from_millis(80),
            recent_inputs: None,
        });
        let context = crate::station::create_runner_context(input);
        let station_ctx = crate::station::with_segment(
            &context,
            segment(
                0,
                "超时测试",
                vec![station(
                    0,
                    PlanStationAction::Move,
                    StationTarget::Map(MapReference {
                        map_id: 999,
                        name: None,
                    }),
                )],
            ),
        );
        let plan_station = station_ctx.segment.stations[0].clone();
        let outcome = crate::station::run_station(
            &station_ctx,
            &plan_station,
            crate::station::StationRunOptions::default(),
            &cancel,
        )
        .await
        .expect("run_station must not fail when state capture fails");
        match outcome {
            crate::station::StationOutcome::Failed(ref failed) => {
                assert_eq!(
                    failed.reason,
                    crate::station::StationFailureReason::TargetUnresolved
                );
            }
            other => panic!("expected TargetUnresolved failure, got {other:?}"),
        }
        let ends = log.by_type(RunEventType::StationEnd);
        assert_eq!(ends.len(), 1);
        let state = ends[0].state.as_ref().expect("state must still be written");
        let err = state.error.as_deref().expect("state.error must be set");
        assert!(err.contains("桥插件离线"), "{err}");
        assert!(err.contains("超时"), "{err}");
    }
}
