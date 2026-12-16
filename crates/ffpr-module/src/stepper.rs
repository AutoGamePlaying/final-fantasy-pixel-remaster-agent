//! Station-by-station chapter executor backing the AGP `run_chapter_step` tool (`docs/rust-plan.md` §2).
//!
//! Corresponds to TypeScript `src/host/agp/stepper.ts` (task 105, agp task 48 contract).
//!
//! A single background `run_chapter_execution` call runs per session on a dedicated single-threaded
//! Tokio runtime (via [`crate::local_exec::run_local_future`]) and pauses at `before_station`
//! before each station. Each `run_chapter_step` call releases one station, waits until either the
//! executor parks before the next station or the chapter settles (`done`, `blocked`, or `failed`),
//! and returns an AGP [`ToolOutput`] carrying both a structured `json` block and a human-readable
//! Chinese `text` summary. Only genuine unexpected exceptions set `is_error = true`; chapter blocks
//! return `is_error = false` with `state = "blocked"`.

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use agp_game::{Content, ToolOutput};
use ffpr_data::shared::Env;
use ffpr_runner::{
    ChapterBeforeStationHook, ChapterNowFn, ChapterPlan, ChapterProgress, ChapterProgressStatus,
    ChapterRunResult, ChapterRunStatus, ChapterStationStatus, PlanStation, ResumePosition,
    RunEventInput, RunEventType, StationError, StationTarget, chapter_progress_path,
    read_chapter_progress,
};
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use tokio::sync::{Mutex as AsyncMutex, oneshot};
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

use crate::chapter_exec::{
    ActiveExecuteMode, ChapterExecutionOptions, ChapterRuntimeAssembly, ChapterRuntimeFactory,
    ChapterWarnFn, LoadCurrentChapterPlanOptions, OnRunEventFn, load_current_chapter_plan,
    resumable_progress_for_plan, run_chapter_execution_with_agp_run,
};
use crate::local_exec::run_local_future;
use crate::planning::js_trim;

/// Wire name of the framework-driven execution tool.
pub const RUN_CHAPTER_STEP_TOOL_NAME: &str = "run_chapter_step";

/// 45 minutes: grinding stations can take a long time in live mode.
pub const RUN_CHAPTER_STEP_TIMEOUT_MS: u64 = 2_700_000;

static NEXT_GATE_ID: AtomicU64 = AtomicU64::new(1);

/// Returned by [`ChapterStepper::step`] when the caller's cancellation token was cancelled.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StepCancelled;

/// Execution phase returned in the JSON payload of `run_chapter_step`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ChapterStepState {
    Running,
    Done,
    Blocked,
    Failed,
}

/// Structured JSON payload returned as the first content block of `run_chapter_step`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChapterStepValue {
    pub state: ChapterStepState,
    pub summary: String,
    pub chapter: Option<i64>,
    pub segment: Option<usize>,
    pub station: Option<usize>,
    pub status: String,
    pub note: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    #[serde(rename = "do", default, skip_serializing_if = "Option::is_none")]
    pub do_action: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub to: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stations_done: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stations_total: Option<usize>,
}

/// Execution summary merged into AGP's `session/end` report when `run_chapter_step` was invoked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExecutionSessionSummary {
    pub chapter: Option<i64>,
    pub done: bool,
    pub blocked: bool,
    pub summary: String,
    pub stations_done: usize,
    pub stations_total: usize,
    pub segments_done: usize,
    /// Number of distinct stations executed during this session (0 when the stepper only observed
    /// an earlier already-completed chapter).
    pub stations_executed: usize,
}

/// Configuration options for [`ChapterStepper`].
pub struct ChapterStepperOptions {
    pub game: String,
    pub execute: ActiveExecuteMode,
    pub env: Option<Env>,
    pub plan_path: Option<PathBuf>,
    pub progress_path: Option<PathBuf>,
    /// Test seam: one factory replacing both sim and live assemblies.
    pub runtime: Option<ChapterRuntimeFactory>,
    /// Test seam: replace mode-specific assemblies without touching real machines.
    pub assembly: Option<ChapterRuntimeAssembly>,
    /// Resume at this zero-based station even when progress says done (like `--from`).
    pub from: Option<ResumePosition>,
    /// Optional AGP session run ID forwarded to `run-<game>.jsonl` as `agpRun`.
    pub agp_run: Option<String>,
    pub now: Option<ChapterNowFn>,
    pub warn: Option<ChapterWarnFn>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct GatePosition {
    segment: usize,
    station: usize,
}

struct ParkedGate {
    id: u64,
    release: oneshot::Sender<()>,
}

#[derive(Debug, Clone)]
struct ObservedStation {
    segment: usize,
    station: usize,
    do_action: Option<String>,
    to: Option<String>,
    status: String,
    note: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ProgressMetrics {
    stations_done: usize,
    stations_total: usize,
    segments_done: usize,
}

struct StationDescriptor {
    prefix: String,
    do_action: Option<String>,
    to: Option<String>,
}

#[derive(Default)]
struct StepperState {
    invoked: bool,
    started: bool,
    stopping: bool,
    step_in_flight: bool,
    initial_release_pending: bool,
    plan: Option<ChapterPlan>,
    latest_progress: Option<ChapterProgress>,
    terminal: Option<ChapterStepValue>,
    session_abort: Option<CancellationToken>,
    parked_gate: Option<ParkedGate>,
    step_waiter: Option<oneshot::Sender<()>>,
    current_at: Option<GatePosition>,
    last_observed: Option<ObservedStation>,
    done_keys: HashSet<String>,
    executed_stations: HashSet<(usize, usize)>,
}

fn action_label(action: &str) -> &str {
    match action {
        "story" => "剧情",
        "open" => "开箱",
        "move" => "移动",
        "grind" => "练级",
        "heal" => "回复",
        "save" => "存档",
        "talk" => "对话",
        "buy" => "购买",
        "choose" => "选项",
        "boss" => "首领",
        other => other,
    }
}

fn status_label(status: &str) -> &str {
    match status {
        "done" => "完成",
        "skipped" => "跳过",
        "failed" => "失败",
        "blocked" => "阻塞",
        other => other,
    }
}

fn target_name(target: &StationTarget) -> Option<&str> {
    match target {
        StationTarget::Map(r) => r.name.as_deref(),
        StationTarget::Event(r) => r.name.as_deref(),
        StationTarget::Npc(r) => r.name.as_deref(),
        StationTarget::Chest(r) => r.name.as_deref(),
        StationTarget::HiddenItem(r) => r.name.as_deref(),
        StationTarget::Shop(r) => r.name.as_deref(),
        StationTarget::Boss(r) => r.name.as_deref(),
        StationTarget::Exit(r) => r.name.as_deref(),
        StationTarget::SavePoint(r) => r.name.as_deref(),
        StationTarget::RestorePoint(r) => r.name.as_deref(),
    }
}

fn target_summary(target: &StationTarget) -> String {
    if let Some(name) = target_name(target) {
        let trimmed = js_trim(name);
        if !trimmed.is_empty() {
            return trimmed.to_owned();
        }
    }
    match target {
        StationTarget::Map(r) => format!("地图 {}", r.map_id),
        StationTarget::Event(r) => format!("事件 {}:{}", r.map_id, r.entity_id),
        StationTarget::Npc(r) => format!("NPC {}:{}", r.map_id, r.entity_id),
        StationTarget::Chest(r) => format!("宝箱 {}:{}", r.map_id, r.flag_id),
        StationTarget::HiddenItem(r) => format!("隐藏道具 {}", r.map_id),
        StationTarget::Shop(r) => format!("商店 {}", r.shop_id),
        StationTarget::Boss(r) => format!("首领 {}", r.group_id),
        StationTarget::Exit(r) => format!("出口 {}", r.map_id),
        StationTarget::SavePoint(r) => format!("存档点 {}", r.map_id),
        StationTarget::RestorePoint(r) => format!("回复点 {}", r.map_id),
    }
}

fn plan_station_at(
    plan: Option<&ChapterPlan>,
    segment: Option<usize>,
    station: Option<usize>,
) -> Option<&PlanStation> {
    let plan = plan?;
    let segment = segment?;
    let station = station?;
    plan.segments.get(segment)?.stations.get(station)
}

fn station_descriptor(
    plan: Option<&ChapterPlan>,
    segment: usize,
    station: usize,
    fallback_do: Option<&str>,
    fallback_to: Option<&str>,
) -> StationDescriptor {
    let planned = plan_station_at(plan, Some(segment), Some(station));
    let action = planned.map(|row| row.do_action.as_str()).or(fallback_do);
    let action_lbl = action.map(action_label).unwrap_or("");
    let target_lbl = match planned {
        Some(row) => target_summary(&row.target),
        None => fallback_to.unwrap_or("").to_owned(),
    };
    let mut parts = vec![format!("第 {} 段第 {} 站", segment + 1, station + 1)];
    if !action_lbl.is_empty() {
        parts.push(action_lbl.to_owned());
    }
    if !target_lbl.is_empty() {
        parts.push(target_lbl.clone());
    }
    StationDescriptor {
        prefix: parts.join(" "),
        do_action: action.map(str::to_owned),
        to: (!target_lbl.is_empty()).then_some(target_lbl),
    }
}

fn plan_station_total(plan: Option<&ChapterPlan>) -> usize {
    plan.map_or(0, |p| p.segments.iter().map(|seg| seg.stations.len()).sum())
}

fn metrics_of_progress(
    progress: Option<&ChapterProgress>,
    plan: Option<&ChapterPlan>,
) -> ProgressMetrics {
    let Some(progress) = progress else {
        return ProgressMetrics {
            stations_done: 0,
            stations_total: plan_station_total(plan),
            segments_done: 0,
        };
    };
    let mut stations_done = 0;
    let mut stations_total = 0;
    let mut segments_done = 0;
    for segment in &progress.segments {
        let mut segment_finished = !segment.stations.is_empty();
        for station in &segment.stations {
            stations_total += 1;
            if station.status == ChapterStationStatus::Done {
                stations_done += 1;
            } else if station.status != ChapterStationStatus::Skipped {
                segment_finished = false;
            }
        }
        if segment_finished {
            segments_done += 1;
        }
    }
    ProgressMetrics {
        stations_done,
        stations_total,
        segments_done,
    }
}

fn step_result(value: &ChapterStepValue) -> ToolOutput {
    // `ChapterStepValue` only holds strings, integers, and enums; serialization is infallible.
    let json_val = serde_json::to_value(value).expect("ChapterStepValue serializes to JSON");
    let mut output = ToolOutput::new(vec![
        Content::json(json_val),
        Content::text(value.summary.clone()),
    ]);
    output.is_error = value.state == ChapterStepState::Failed;
    output
}

fn no_plan_value() -> ChapterStepValue {
    let reason = "没有通过检查的计划".to_owned();
    ChapterStepValue {
        state: ChapterStepState::Blocked,
        summary: reason.clone(),
        chapter: None,
        segment: None,
        station: None,
        status: "blocked".to_owned(),
        note: reason.clone(),
        reason: Some(reason),
        do_action: None,
        to: None,
        stations_done: None,
        stations_total: None,
    }
}

fn fail_value_from_state(state: &StepperState, reason: &str) -> ChapterStepValue {
    ChapterStepValue {
        state: ChapterStepState::Failed,
        summary: format!("章执行出错：{reason}"),
        chapter: state.plan.as_ref().map(|p| p.chapter),
        segment: state.current_at.map(|pos| pos.segment),
        station: state.current_at.map(|pos| pos.station),
        status: "failed".to_owned(),
        note: reason.to_owned(),
        reason: Some(reason.to_owned()),
        do_action: None,
        to: None,
        stations_done: None,
        stations_total: None,
    }
}

fn seed_done_keys(done_keys: &mut HashSet<String>, progress: Option<&ChapterProgress>) {
    done_keys.clear();
    let Some(progress) = progress else {
        return;
    };
    for (segment, row) in progress.segments.iter().enumerate() {
        for station in &row.stations {
            if station.status == ChapterStationStatus::Done {
                done_keys.insert(format!("{segment}:{}", station.index));
            }
        }
    }
}

fn observe_event(state: &mut StepperState, event: &RunEventInput) {
    let (Some(seg), Some(sta)) = (event.segment, event.station) else {
        return;
    };
    let (Ok(segment), Ok(station)) = (usize::try_from(seg), usize::try_from(sta)) else {
        return;
    };
    if event.event_type == RunEventType::StationEnd {
        let status = event
            .status
            .clone()
            .or_else(|| event.result.map(|res| res.as_str().to_owned()))
            .unwrap_or_else(|| "done".to_owned());
        state.executed_stations.insert((segment, station));
        if status == "done" {
            state.done_keys.insert(format!("{segment}:{station}"));
        }
        state.last_observed = Some(ObservedStation {
            segment,
            station,
            do_action: event.action.clone(),
            to: event.to.clone(),
            status,
            note: event
                .note
                .clone()
                .or_else(|| event.reason.clone())
                .unwrap_or_default(),
        });
        return;
    }
    if event.event_type == RunEventType::Fallback && event.kind.as_deref() == Some("skip") {
        state.executed_stations.insert((segment, station));
        let prev_do = state
            .last_observed
            .as_ref()
            .and_then(|item| item.do_action.clone());
        let prev_to = state
            .last_observed
            .as_ref()
            .and_then(|item| item.to.clone());
        let prev_note = state.last_observed.as_ref().map(|item| item.note.clone());
        state.last_observed = Some(ObservedStation {
            segment,
            station,
            do_action: prev_do.or_else(|| event.action.clone()),
            to: prev_to.or_else(|| event.to.clone()),
            status: "skipped".to_owned(),
            note: event
                .note
                .clone()
                .or_else(|| event.reason.clone())
                .or(prev_note)
                .unwrap_or_else(|| "可选站已跳过".to_owned()),
        });
    }
}

fn finalize_result(state: &mut StepperState, plan: &ChapterPlan, result: &ChapterRunResult) {
    let metrics = metrics_of_progress(Some(&result.progress), Some(plan));
    match result.status {
        ChapterRunStatus::Done => {
            if let Some(observed) = state.last_observed.as_ref() {
                let info = station_descriptor(
                    Some(plan),
                    observed.segment,
                    observed.station,
                    observed.do_action.as_deref(),
                    observed.to.as_deref(),
                );
                let status_lbl = status_label(&observed.status);
                state.terminal = Some(ChapterStepValue {
                    state: ChapterStepState::Done,
                    summary: format!(
                        "{}：{status_lbl}（第 {} 章已完成）",
                        info.prefix, plan.chapter
                    ),
                    chapter: Some(plan.chapter),
                    segment: Some(observed.segment),
                    station: Some(observed.station),
                    status: observed.status.clone(),
                    note: result.detail.clone(),
                    reason: None,
                    do_action: info.do_action,
                    to: info.to,
                    stations_done: Some(metrics.stations_done),
                    stations_total: Some(metrics.stations_total),
                });
                return;
            }
            state.terminal = Some(ChapterStepValue {
                state: ChapterStepState::Done,
                summary: format!(
                    "第 {} 章已完成（{}/{} 站）",
                    plan.chapter, metrics.stations_done, metrics.stations_total
                ),
                chapter: Some(plan.chapter),
                segment: Some(plan.segments.len().saturating_sub(1)),
                station: None,
                status: "done".to_owned(),
                note: result.detail.clone(),
                reason: None,
                do_action: None,
                to: None,
                stations_done: Some(metrics.stations_done),
                stations_total: Some(metrics.stations_total),
            });
        }
        ChapterRunStatus::Blocked => {
            let segment = result
                .blocked
                .as_ref()
                .map(|item| item.segment)
                .or_else(|| state.last_observed.as_ref().map(|item| item.segment));
            let station = result
                .blocked
                .as_ref()
                .and_then(|item| item.station)
                .or_else(|| state.last_observed.as_ref().map(|item| item.station));
            let reason = result
                .blocked
                .as_ref()
                .map(|item| item.reason.clone())
                .unwrap_or_else(|| result.detail.clone());
            if let (Some(segment), Some(station)) = (segment, station) {
                let info = station_descriptor(
                    Some(plan),
                    segment,
                    station,
                    state
                        .last_observed
                        .as_ref()
                        .and_then(|item| item.do_action.as_deref()),
                    state
                        .last_observed
                        .as_ref()
                        .and_then(|item| item.to.as_deref()),
                );
                state.terminal = Some(ChapterStepValue {
                    state: ChapterStepState::Blocked,
                    summary: format!("{}：阻塞（{reason}）", info.prefix),
                    chapter: Some(plan.chapter),
                    segment: Some(segment),
                    station: Some(station),
                    status: "blocked".to_owned(),
                    note: result.detail.clone(),
                    reason: Some(reason),
                    do_action: info.do_action,
                    to: info.to,
                    stations_done: Some(metrics.stations_done),
                    stations_total: Some(metrics.stations_total),
                });
                return;
            }
            state.terminal = Some(ChapterStepValue {
                state: ChapterStepState::Blocked,
                summary: format!("第 {} 章：阻塞（{reason}）", plan.chapter),
                chapter: Some(plan.chapter),
                segment,
                station,
                status: "blocked".to_owned(),
                note: result.detail.clone(),
                reason: Some(reason),
                do_action: None,
                to: None,
                stations_done: Some(metrics.stations_done),
                stations_total: Some(metrics.stations_total),
            });
        }
        ChapterRunStatus::Aborted => {
            // `aborted`: expected when `stop()` tore down a paused session; unexpected otherwise.
            if !state.stopping {
                state.terminal = Some(fail_value_from_state(state, &result.detail));
            }
        }
    }
}

struct StepInFlightGuard {
    shared: Arc<Mutex<StepperState>>,
}

impl Drop for StepInFlightGuard {
    fn drop(&mut self) {
        let mut state = self.shared.lock().unwrap_or_else(PoisonError::into_inner);
        state.step_in_flight = false;
    }
}

/// Station-by-station chapter executor for one AGP session.
pub struct ChapterStepper {
    game: String,
    execute: ActiveExecuteMode,
    env: Env,
    plan_path: Option<PathBuf>,
    progress_path: PathBuf,
    runtime: Option<ChapterRuntimeFactory>,
    assembly: Option<ChapterRuntimeAssembly>,
    from: Option<ResumePosition>,
    agp_run: Option<String>,
    now: ChapterNowFn,
    warn: Option<ChapterWarnFn>,
    shared: Arc<Mutex<StepperState>>,
    bg_handle: AsyncMutex<Option<JoinHandle<()>>>,
}

impl ChapterStepper {
    /// Creates a new stepper ready for its first `run_chapter_step` call.
    pub fn new(options: ChapterStepperOptions) -> Self {
        let env = options.env.unwrap_or_else(Env::process);
        let progress_path = options
            .progress_path
            .unwrap_or_else(|| chapter_progress_path(&options.game, &env));
        Self {
            game: options.game,
            execute: options.execute,
            env,
            plan_path: options.plan_path,
            progress_path,
            runtime: options.runtime,
            assembly: options.assembly,
            from: options.from,
            agp_run: options.agp_run,
            now: options
                .now
                .unwrap_or_else(|| Arc::new(OffsetDateTime::now_utc)),
            warn: options.warn,
            shared: Arc::new(Mutex::new(StepperState::default())),
            bg_handle: AsyncMutex::new(None),
        }
    }

    /// Returns whether `step()` has been called at least once in this session.
    pub fn was_invoked(&self) -> bool {
        self.shared
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .invoked
    }

    /// Executes the next station of the current approved chapter plan.
    pub async fn step(
        &self,
        call_cancel: &CancellationToken,
    ) -> std::result::Result<ToolOutput, StepCancelled> {
        if call_cancel.is_cancelled() {
            return Err(StepCancelled);
        }
        let already_started = {
            let mut state = self.shared.lock().unwrap_or_else(PoisonError::into_inner);
            state.invoked = true;
            if let Some(terminal) = state.terminal.as_ref() {
                return Ok(step_result(terminal));
            }
            if state.step_in_flight {
                let fail = fail_value_from_state(
                    &state,
                    "上一步执行尚未结束，不能并发调用 run_chapter_step",
                );
                return Ok(step_result(&fail));
            }
            state.step_in_flight = true;
            state.started
        };

        let _in_flight_guard = StepInFlightGuard {
            shared: Arc::clone(&self.shared),
        };
        if !already_started {
            self.start_and_run_first_step(call_cancel).await
        } else {
            self.release_and_wait_step(call_cancel).await
        }
    }

    /// Aborts any paused or running background chapter execution and waits for clean teardown.
    pub async fn stop(&self) {
        {
            let mut state = self.shared.lock().unwrap_or_else(PoisonError::into_inner);
            state.stopping = true;
            if let Some(abort) = &state.session_abort {
                abort.cancel();
            }
        }
        let handle = self.bg_handle.lock().await.take();
        if let Some(handle) = handle {
            let _ = handle.await;
        }
    }

    /// Builds the execution summary merged into AGP's `session/end` report.
    pub fn session_summary(&self) -> ExecutionSessionSummary {
        let state = self.shared.lock().unwrap_or_else(PoisonError::into_inner);
        let metrics = metrics_of_progress(state.latest_progress.as_ref(), state.plan.as_ref());
        let stations_executed = state.executed_stations.len();
        let chapter = state
            .plan
            .as_ref()
            .map(|p| p.chapter)
            .or_else(|| state.latest_progress.as_ref().map(|p| p.chapter));
        if let Some(terminal) = state.terminal.as_ref() {
            match terminal.state {
                ChapterStepState::Done => {
                    let summary = match chapter {
                        None => format!(
                            "章执行完成（{}/{} 站，{} 段）",
                            metrics.stations_done, metrics.stations_total, metrics.segments_done
                        ),
                        Some(ch) => format!(
                            "第 {ch} 章执行完成（{}/{} 站，{} 段）",
                            metrics.stations_done, metrics.stations_total, metrics.segments_done
                        ),
                    };
                    return ExecutionSessionSummary {
                        chapter,
                        done: true,
                        blocked: false,
                        summary,
                        stations_done: metrics.stations_done,
                        stations_total: metrics.stations_total,
                        segments_done: metrics.segments_done,
                        stations_executed,
                    };
                }
                ChapterStepState::Blocked => {
                    return ExecutionSessionSummary {
                        chapter,
                        done: false,
                        blocked: true,
                        summary: terminal.summary.clone(),
                        stations_done: metrics.stations_done,
                        stations_total: metrics.stations_total,
                        segments_done: metrics.segments_done,
                        stations_executed,
                    };
                }
                ChapterStepState::Failed => {
                    return ExecutionSessionSummary {
                        chapter,
                        done: false,
                        blocked: false,
                        summary: terminal.summary.clone(),
                        stations_done: metrics.stations_done,
                        stations_total: metrics.stations_total,
                        segments_done: metrics.segments_done,
                        stations_executed,
                    };
                }
                ChapterStepState::Running => {}
            }
        }
        let summary = match chapter {
            None => "章执行已中止".to_owned(),
            Some(ch) => format!(
                "第 {ch} 章执行已中止（已完成 {}/{} 站）",
                metrics.stations_done, metrics.stations_total
            ),
        };
        ExecutionSessionSummary {
            chapter,
            done: false,
            blocked: false,
            summary,
            stations_done: metrics.stations_done,
            stations_total: metrics.stations_total,
            segments_done: metrics.segments_done,
            stations_executed,
        }
    }

    async fn start_and_run_first_step(
        &self,
        call_cancel: &CancellationToken,
    ) -> std::result::Result<ToolOutput, StepCancelled> {
        let loaded_plan = load_current_chapter_plan(
            &self.game,
            LoadCurrentChapterPlanOptions {
                env: Some(&self.env),
                plan_path: self.plan_path.as_deref(),
                signal: Some(call_cancel),
            },
        )
        .await;
        let plan = match loaded_plan {
            Ok(Some(plan)) => plan,
            Ok(None) => {
                let mut state = self.shared.lock().unwrap_or_else(PoisonError::into_inner);
                let terminal = no_plan_value();
                state.terminal = Some(terminal.clone());
                return Ok(step_result(&terminal));
            }
            Err(error) => {
                if call_cancel.is_cancelled() {
                    return Err(StepCancelled);
                }
                let mut state = self.shared.lock().unwrap_or_else(PoisonError::into_inner);
                let terminal = fail_value_from_state(&state, &error.to_string());
                state.terminal = Some(terminal.clone());
                return Ok(step_result(&terminal));
            }
        };

        let raw_progress =
            match read_chapter_progress(&self.game, Some(&self.progress_path), call_cancel).await {
                Ok(progress) => progress,
                Err(error) => {
                    if call_cancel.is_cancelled() {
                        return Err(StepCancelled);
                    }
                    let mut state = self.shared.lock().unwrap_or_else(PoisonError::into_inner);
                    let terminal = fail_value_from_state(&state, &error.to_string());
                    state.terminal = Some(terminal.clone());
                    return Ok(step_result(&terminal));
                }
            };

        let resumable = resumable_progress_for_plan(&plan, raw_progress.as_ref()).cloned();
        let (session_abort, wait_rx) = {
            let mut state = self.shared.lock().unwrap_or_else(PoisonError::into_inner);
            state.plan = Some(plan.clone());
            state.latest_progress = resumable.clone();
            seed_done_keys(&mut state.done_keys, resumable.as_ref());

            if let Some(progress) = resumable.as_ref()
                && progress.status == ChapterProgressStatus::Done
                && self.from.is_none()
            {
                let metrics = metrics_of_progress(Some(progress), Some(&plan));
                let summary = format!(
                    "第 {} 章已完成（{}/{} 站）",
                    plan.chapter, metrics.stations_done, metrics.stations_total
                );
                let terminal = ChapterStepValue {
                    state: ChapterStepState::Done,
                    summary: summary.clone(),
                    chapter: Some(plan.chapter),
                    segment: Some(plan.segments.len().saturating_sub(1)),
                    station: None,
                    status: "done".to_owned(),
                    note: summary,
                    reason: None,
                    do_action: None,
                    to: None,
                    stations_done: Some(metrics.stations_done),
                    stations_total: Some(metrics.stations_total),
                };
                state.terminal = Some(terminal.clone());
                return Ok(step_result(&terminal));
            }

            state.started = true;
            state.initial_release_pending = true;
            let session_abort = CancellationToken::new();
            state.session_abort = Some(session_abort.clone());
            let (wait_tx, wait_rx) = oneshot::channel();
            state.step_waiter = Some(wait_tx);
            (session_abort, wait_rx)
        };

        {
            let mut bg = self.bg_handle.lock().await;
            *bg = Some(self.spawn_background(plan, resumable, session_abort));
        }
        self.wait_for_step(wait_rx, call_cancel).await?;
        Ok(self.current_step_result())
    }

    async fn release_and_wait_step(
        &self,
        call_cancel: &CancellationToken,
    ) -> std::result::Result<ToolOutput, StepCancelled> {
        let next_wait = {
            let mut state = self.shared.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(terminal) = state.terminal.as_ref() {
                return Ok(step_result(terminal));
            }
            if call_cancel.is_cancelled() {
                state.stopping = true;
                if let Some(abort) = &state.session_abort {
                    abort.cancel();
                }
                return Err(StepCancelled);
            }
            match state.parked_gate.take() {
                None => None,
                Some(gate) => {
                    let (wait_tx, wait_rx) = oneshot::channel();
                    state.step_waiter = Some(wait_tx);
                    Some((gate, wait_rx))
                }
            }
        };

        let Some((gate, wait_rx)) = next_wait else {
            let handle = self.bg_handle.lock().await.take();
            if let Some(handle) = handle {
                let _ = handle.await;
            }
            return Ok(self.current_step_result());
        };

        let _ = gate.release.send(());
        self.wait_for_step(wait_rx, call_cancel).await?;
        Ok(self.current_step_result())
    }

    async fn wait_for_step(
        &self,
        wait_rx: oneshot::Receiver<()>,
        call_cancel: &CancellationToken,
    ) -> std::result::Result<(), StepCancelled> {
        tokio::select! {
            biased;
            _ = call_cancel.cancelled() => {
                let mut state = self.shared.lock().unwrap_or_else(PoisonError::into_inner);
                state.step_waiter = None;
                state.stopping = true;
                if let Some(abort) = &state.session_abort {
                    abort.cancel();
                }
                Err(StepCancelled)
            }
            _ = wait_rx => Ok(()),
        }
    }

    fn spawn_background(
        &self,
        plan: ChapterPlan,
        progress: Option<ChapterProgress>,
        session_abort: CancellationToken,
    ) -> JoinHandle<()> {
        let game = self.game.clone();
        let execute = self.execute;
        let env = self.env.clone();
        let progress_path = self.progress_path.clone();
        let runtime = self.runtime.clone();
        let assembly = self.assembly.clone();
        let from = self.from;
        let agp_run = self.agp_run.clone();
        let now = Arc::clone(&self.now);
        let warn = self.warn.clone();
        let shared = Arc::clone(&self.shared);

        tokio::spawn(async move {
            let gate_shared = Arc::clone(&shared);
            let before_station: ChapterBeforeStationHook = Arc::new(move |at, gate_signal| {
                let gate_shared = Arc::clone(&gate_shared);
                let gate_signal = gate_signal.clone();
                Box::pin(async move {
                    if gate_signal.is_cancelled() {
                        return Err(StationError::Message("会话已中止".to_owned()));
                    }
                    let (gate_id, release_rx) = {
                        let mut state = gate_shared.lock().unwrap_or_else(PoisonError::into_inner);
                        if state.initial_release_pending {
                            state.initial_release_pending = false;
                            state.current_at = Some(GatePosition {
                                segment: at.segment,
                                station: at.station,
                            });
                            state.last_observed = None;
                            return Ok(());
                        }
                        let (release_tx, release_rx) = oneshot::channel();
                        let gate_id = NEXT_GATE_ID.fetch_add(1, Ordering::Relaxed);
                        state.parked_gate = Some(ParkedGate {
                            id: gate_id,
                            release: release_tx,
                        });
                        if let Some(waiter) = state.step_waiter.take() {
                            let _ = waiter.send(());
                        }
                        (gate_id, release_rx)
                    };

                    tokio::select! {
                        biased;
                        _ = gate_signal.cancelled() => {
                            let mut state = gate_shared
                                .lock()
                                .unwrap_or_else(PoisonError::into_inner);
                            if state.parked_gate.as_ref().is_some_and(|g| g.id == gate_id) {
                                state.parked_gate = None;
                            }
                            Err(StationError::Message("会话已中止".to_owned()))
                        }
                        res = release_rx => match res {
                            Ok(()) => {
                                let mut state = gate_shared
                                    .lock()
                                    .unwrap_or_else(PoisonError::into_inner);
                                if state.parked_gate.as_ref().is_some_and(|g| g.id == gate_id) {
                                    state.parked_gate = None;
                                }
                                state.current_at = Some(GatePosition {
                                    segment: at.segment,
                                    station: at.station,
                                });
                                state.last_observed = None;
                                Ok(())
                            }
                            Err(_) => Err(StationError::Message("会话已中止".to_owned())),
                        },
                    }
                })
            });

            let event_shared = Arc::clone(&shared);
            let on_event: OnRunEventFn = Arc::new(move |event: &RunEventInput| {
                let mut state = event_shared.lock().unwrap_or_else(PoisonError::into_inner);
                observe_event(&mut state, event);
            });

            let plan_for_exec = plan.clone();
            let outcome = run_local_future(session_abort, "章执行", move |cancel| async move {
                run_chapter_execution_with_agp_run(
                    ChapterExecutionOptions {
                        game,
                        execute,
                        plan: &plan_for_exec,
                        progress: progress.as_ref(),
                        signal: &cancel,
                        env: Some(env),
                        progress_path: Some(progress_path),
                        log_file: None,
                        runtime,
                        assembly,
                        before_station: Some(before_station),
                        from,
                        on_event: Some(on_event),
                        now: Some(now),
                        warn,
                    },
                    agp_run,
                )
                .await
                .map_err(|error| error.to_string())
            })
            .await;

            let mut state = shared.lock().unwrap_or_else(PoisonError::into_inner);
            match outcome {
                Ok(Ok(result)) => {
                    state.latest_progress = Some(result.progress.clone());
                    seed_done_keys(&mut state.done_keys, Some(&result.progress));
                    finalize_result(&mut state, &plan, &result);
                }
                Ok(Err(error)) | Err(error) => {
                    if !state.stopping {
                        state.terminal = Some(fail_value_from_state(&state, &error));
                    }
                }
            }
            state.parked_gate = None;
            if let Some(waiter) = state.step_waiter.take() {
                let _ = waiter.send(());
            }
        })
    }

    fn current_step_result(&self) -> ToolOutput {
        let state = self.shared.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(terminal) = state.terminal.as_ref() {
            return step_result(terminal);
        }
        let plan = state.plan.as_ref();
        let observed = state.last_observed.as_ref();
        let segment = observed
            .map(|item| item.segment)
            .or_else(|| state.current_at.map(|pos| pos.segment));
        let station = observed
            .map(|item| item.station)
            .or_else(|| state.current_at.map(|pos| pos.station));
        let status = observed
            .map(|item| item.status.clone())
            .unwrap_or_else(|| "done".to_owned());
        let note = observed.map(|item| item.note.clone()).unwrap_or_default();
        let status_lbl = status_label(&status);
        let stations_total = plan_station_total(plan);
        let stations_done = state.done_keys.len();

        if let (Some(segment), Some(station)) = (segment, station) {
            let info = station_descriptor(
                plan,
                segment,
                station,
                observed.and_then(|item| item.do_action.as_deref()),
                observed.and_then(|item| item.to.as_deref()),
            );
            return step_result(&ChapterStepValue {
                state: ChapterStepState::Running,
                summary: format!("{}：{status_lbl}", info.prefix),
                chapter: plan.map(|p| p.chapter),
                segment: Some(segment),
                station: Some(station),
                status,
                note,
                reason: None,
                do_action: info.do_action,
                to: info.to,
                stations_done: Some(stations_done),
                stations_total: Some(stations_total),
            });
        }

        let summary = match plan {
            None => "章执行进行中".to_owned(),
            Some(p) => format!("第 {} 章执行进行中", p.chapter),
        };
        step_result(&ChapterStepValue {
            state: ChapterStepState::Running,
            summary,
            chapter: plan.map(|p| p.chapter),
            segment,
            station,
            status,
            note,
            reason: None,
            do_action: None,
            to: None,
            stations_done: Some(stations_done),
            stations_total: Some(stations_total),
        })
    }
}
