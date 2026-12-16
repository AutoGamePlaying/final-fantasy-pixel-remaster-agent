//! AGP game-module implementation for FFPR (`docs/rust-plan.md` §1 and §2).
//!
//! Corresponds to TypeScript `src/host/agp/module.ts`: exposes the four planning tools
//! (`read_chapter_facts`, `read_guide`, `submit_chapter_plan`, `chapter_status`) and, when
//! started with `--execute sim|live`, the framework-only `run_chapter_step` tool over AGP's
//! JSON-RPC 2.0 stdio surface (`agp_game::GameModule`).

use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use agp_core::GameId;
use agp_game::{
    CallContext, Content, GameError, GameModule, LaunchReport, ModuleCapabilities, ModuleInfo,
    ResourceDescriptor, ResourcePage, ResourceRange, Result, SessionReport, SessionStart,
    ToolDescriptor, ToolOutput,
};
use async_trait::async_trait;
use ffpr_data::shared::Env;
use ffpr_runner::{ChapterNowFn, ResumePosition as RunnerResumePosition};
use serde_json::Value;
use tokio::sync::Mutex as AsyncMutex;
use tokio_util::sync::CancellationToken;

use crate::chapter_exec::{
    ActiveExecuteMode, ChapterRuntimeAssembly, ChapterRuntimeFactory, ChapterWarnFn,
};
use crate::cli::{ExecuteMode, GameKey, ResumePosition};
use crate::gate::{ChapterGate, check_chapter_tool_guard};
use crate::launch::{LaunchBackend, LocalLaunchBackend, execute_launch};
use crate::planning::{PlanningBackend, PlanningService, PlanningServiceOptions};
use crate::stepper::{
    ChapterStepper, ChapterStepperOptions, ExecutionSessionSummary, RUN_CHAPTER_STEP_TOOL_NAME,
};
use crate::tools::{PlanningToolName, TOOLSET_VERSION, execute_planning_tool, tool_descriptors};

/// Full configuration for constructing an [`FfprModule`] (used by CLI startup and tests).
pub struct FfprModuleOptions {
    pub game: GameKey,
    pub execute: ExecuteMode,
    pub deps: Option<PathBuf>,
    pub from: Option<ResumePosition>,
    pub env: Option<Env>,
    pub module_version: Option<String>,
    /// Test seam: override the underlying [`PlanningService`].
    pub service: Option<Arc<dyn PlanningBackend>>,
    /// Test seam: share a [`ChapterGate`] with the default [`PlanningService`].
    pub gate: Option<ChapterGate>,
    /// Test seam: alternate chapter plan file path.
    pub plan_path: Option<PathBuf>,
    /// Test seam: alternate chapter progress file path.
    pub progress_path: Option<PathBuf>,
    /// Test seam: single runtime factory replacing both sim and live IO assembly.
    pub runtime: Option<ChapterRuntimeFactory>,
    /// Test seam: mode-specific runtime assemblies.
    pub assembly: Option<ChapterRuntimeAssembly>,
    /// Test seam: override the live game-launch driver used by `GameModule::launch_game`.
    pub launcher: Option<Arc<dyn LaunchBackend>>,
    pub now: Option<ChapterNowFn>,
    /// Diagnostic sink (written to stderr in the CLI; never receives protocol payloads).
    pub log: Option<ChapterWarnFn>,
}

impl FfprModuleOptions {
    /// Creates default options for `(game, execute)` matching `FfprModule::new`.
    pub fn new(game: GameKey, execute: ExecuteMode) -> Self {
        Self {
            game,
            execute,
            deps: None,
            from: None,
            env: None,
            module_version: None,
            service: None,
            gate: None,
            plan_path: None,
            progress_path: None,
            runtime: None,
            assembly: None,
            launcher: None,
            now: None,
            log: None,
        }
    }
}

#[derive(Debug, Clone, Default)]
struct SessionSubmissionStats {
    submissions: u64,
    rejections: u64,
    accepted: u64,
    accepted_chapter: Option<i64>,
    accepted_chapters: Vec<i64>,
}

fn format_session_summary(stats: &SessionSubmissionStats) -> String {
    if stats.submissions == 0 {
        return "本会话未提交章计划".to_owned();
    }
    if stats.accepted == 0 {
        return format!(
            "章计划未通过（提交 {} 次，退回 {} 次）",
            stats.submissions, stats.rejections
        );
    }
    if stats.accepted == 1 {
        let prefix = match stats.accepted_chapter {
            None => "章计划".to_owned(),
            Some(ch) => format!("第 {ch} 章计划"),
        };
        return format!(
            "{prefix}已通过并保存（提交 {} 次，退回 {} 次）",
            stats.submissions, stats.rejections
        );
    }
    let mut seen = HashSet::new();
    let mut unique = Vec::new();
    for &ch in &stats.accepted_chapters {
        if seen.insert(ch) {
            unique.push(ch.to_string());
        }
    }
    let prefix = if unique.is_empty() {
        "章计划".to_owned()
    } else {
        format!("第 {} 章计划", unique.join("、"))
    };
    format!(
        "{prefix}已通过并保存（提交 {} 次，通过 {} 次，退回 {} 次）",
        stats.submissions, stats.accepted, stats.rejections
    )
}

fn format_stale_done_summary(
    stats: &SessionSubmissionStats,
    exec: &ExecutionSessionSummary,
) -> String {
    let plan_part = if stats.submissions == 0 {
        "本轮未提交新章计划".to_owned()
    } else {
        format!(
            "本轮没有通过的新章计划（提交 {} 次，退回 {} 次）",
            stats.submissions, stats.rejections
        )
    };
    let exec_part = match exec.chapter {
        Some(ch) => format!("第 {ch} 章此前已完成，执行器没有可执行的站"),
        None => "当前章此前已完成，执行器没有可执行的站".to_owned(),
    };
    format!("{plan_part}；{exec_part}")
}

fn build_session_report(
    stats: &SessionSubmissionStats,
    execution: Option<&ExecutionSessionSummary>,
) -> SessionReport {
    let mut metrics = BTreeMap::new();
    metrics.insert("submissions".to_owned(), stats.submissions as f64);
    metrics.insert("rejections".to_owned(), stats.rejections as f64);
    metrics.insert("accepted".to_owned(), stats.accepted as f64);
    if stats.accepted > 0
        && let Some(chapter) = stats.accepted_chapter
    {
        metrics.insert("accepted_chapter".to_owned(), chapter as f64);
    }

    if let Some(exec) = execution {
        metrics.insert("stations_done".to_owned(), exec.stations_done as f64);
        metrics.insert("stations_total".to_owned(), exec.stations_total as f64);
        metrics.insert("segments_done".to_owned(), exec.segments_done as f64);
        metrics.insert("blocked".to_owned(), if exec.blocked { 1.0 } else { 0.0 });
        // 12-16 dev-box end-to-end run: when planning accepted no new chapter in this session and
        // the stepper only reported an earlier already-completed chapter without executing any
        // station, do not report `goal_met = true` for a no-progress round.
        if stats.accepted == 0 && exec.done && exec.stations_executed == 0 {
            return SessionReport {
                goal_met: Some(false),
                summary: Some(format_stale_done_summary(stats, exec)),
                metrics,
            };
        }
        return SessionReport {
            goal_met: Some(exec.done),
            summary: Some(exec.summary.clone()),
            metrics,
        };
    }

    let goal_met = if stats.submissions == 0 {
        None
    } else {
        Some(stats.accepted > 0)
    };
    SessionReport {
        goal_met,
        summary: Some(format_session_summary(stats)),
        metrics,
    }
}

struct StepperConfig {
    game: String,
    execute: ActiveExecuteMode,
    env: Env,
    plan_path: Option<PathBuf>,
    progress_path: Option<PathBuf>,
    runtime: Option<ChapterRuntimeFactory>,
    assembly: Option<ChapterRuntimeAssembly>,
    from: Option<RunnerResumePosition>,
    now: Option<ChapterNowFn>,
    warn: Option<ChapterWarnFn>,
}

impl StepperConfig {
    fn build(&self, agp_run: Option<String>) -> Arc<ChapterStepper> {
        Arc::new(ChapterStepper::new(ChapterStepperOptions {
            game: self.game.clone(),
            execute: self.execute,
            env: Some(self.env.clone()),
            plan_path: self.plan_path.clone(),
            progress_path: self.progress_path.clone(),
            runtime: self.runtime.clone(),
            assembly: self.assembly.clone(),
            from: self.from,
            agp_run,
            now: self.now.clone(),
            warn: self.warn.clone(),
        }))
    }
}

struct SessionState {
    active_run_id: Option<String>,
    stats: SessionSubmissionStats,
}

struct FfprModuleInner {
    game: GameKey,
    execute: ExecuteMode,
    deps: Option<PathBuf>,
    from: Option<ResumePosition>,
    env: Env,
    module_version: String,
    service: Arc<dyn PlanningBackend>,
    launcher: Arc<dyn LaunchBackend>,
    stepper_config: Option<StepperConfig>,
    stepper: AsyncMutex<Option<Arc<ChapterStepper>>>,
    session: Mutex<SessionState>,
    owner_refreshed: AtomicBool,
    log: Option<ChapterWarnFn>,
}

/// External AGP game module for FFPR exposing planning tools and optional chapter execution.
#[derive(Clone)]
pub struct FfprModule {
    inner: Arc<FfprModuleInner>,
}

impl FfprModule {
    /// Creates a new module instance for the given game key, execution mode, and optional CLI
    /// overrides.
    pub fn new(
        game: GameKey,
        execute: ExecuteMode,
        deps: Option<PathBuf>,
        from: Option<ResumePosition>,
    ) -> Self {
        let mut options = FfprModuleOptions::new(game, execute);
        options.deps = deps;
        options.from = from;
        Self::with_options(options)
    }

    /// Creates a new module instance from full [`FfprModuleOptions`].
    pub fn with_options(options: FfprModuleOptions) -> Self {
        let game = options.game;
        let execute = options.execute;
        let deps = options.deps;
        let from = options.from;

        let mut env = options.env.unwrap_or_else(Env::process);
        if let Some(ref deps_dir) = deps {
            env = env.with_var("FFPR_DEPS", deps_dir.to_string_lossy().into_owned());
        }

        let service: Arc<dyn PlanningBackend> = match options.service {
            Some(service) => service,
            None => {
                let gate = options.gate.unwrap_or_default();
                Arc::new(PlanningService::new(PlanningServiceOptions {
                    game: game.as_str().to_owned(),
                    gate,
                    execute,
                    env: Some(env.clone()),
                    plan_path: options.plan_path.clone(),
                    progress_path: options.progress_path.clone(),
                    facts_limit: None,
                    guide_limit: None,
                    handoff: None,
                    warn: options.log.clone(),
                }))
            }
        };

        let stepper_config =
            ActiveExecuteMode::try_from(execute)
                .ok()
                .map(|active| StepperConfig {
                    game: game.as_str().to_owned(),
                    execute: active,
                    env: env.clone(),
                    plan_path: options.plan_path,
                    progress_path: options.progress_path,
                    runtime: options.runtime,
                    assembly: options.assembly,
                    from: from.map(|pos| RunnerResumePosition {
                        segment: pos.segment,
                        station: pos.station,
                    }),
                    now: options.now,
                    warn: options.log.clone(),
                });
        let initial_stepper = stepper_config.as_ref().map(|cfg| cfg.build(None));

        let launcher: Arc<dyn LaunchBackend> = options
            .launcher
            .unwrap_or_else(|| Arc::new(LocalLaunchBackend));

        Self {
            inner: Arc::new(FfprModuleInner {
                game,
                execute,
                deps,
                from,
                env,
                module_version: options
                    .module_version
                    .unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_owned()),
                service,
                launcher,
                stepper_config,
                stepper: AsyncMutex::new(initial_stepper),
                session: Mutex::new(SessionState {
                    active_run_id: None,
                    stats: SessionSubmissionStats::default(),
                }),
                owner_refreshed: AtomicBool::new(false),
                log: options.log,
            }),
        }
    }

    /// Returns the configured game key.
    pub fn game(&self) -> GameKey {
        self.inner.game
    }

    /// Returns the configured execution mode.
    pub fn execute(&self) -> ExecuteMode {
        self.inner.execute
    }

    /// Returns the optional `--deps` override directory.
    pub fn deps(&self) -> Option<&Path> {
        self.inner.deps.as_deref()
    }

    /// Returns the optional `--from` zero-based resume position.
    pub fn from(&self) -> Option<ResumePosition> {
        self.inner.from
    }

    /// Returns the active AGP session run id, if a session is open.
    pub fn current_run_id(&self) -> Option<String> {
        self.inner
            .session
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .active_run_id
            .clone()
    }

    /// Refreshes the chapter ownership gate from disk (used on session start or process startup).
    pub async fn refresh_owner(&self, cancel: &CancellationToken) -> anyhow::Result<()> {
        self.inner.owner_refreshed.store(true, Ordering::Release);
        self.inner.service.refresh_owner(cancel).await
    }

    /// Aborts and waits for any active background chapter execution on process exit.
    pub async fn dispose(&self) {
        let stepper = self.inner.stepper.lock().await.clone();
        if let Some(stepper) = stepper {
            stepper.stop().await;
        }
    }

    fn record_submission(&self, accepted: bool, chapter: Option<i64>) {
        let mut session = self
            .inner
            .session
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        session.stats.submissions += 1;
        if accepted {
            session.stats.accepted += 1;
            if let Some(ch) = chapter {
                session.stats.accepted_chapter = Some(ch);
                session.stats.accepted_chapters.push(ch);
            }
        } else {
            session.stats.rejections += 1;
        }
    }

    fn log(&self, message: &str) {
        if let Some(log) = &self.inner.log {
            log(message);
        }
    }
}

#[async_trait]
impl GameModule for FfprModule {
    fn info(&self) -> ModuleInfo {
        ModuleInfo {
            // `GameKey::as_str()` is always one of the non-empty static strings "ff1".."ff6".
            game_id: GameId::new(self.inner.game.as_str()).expect("static game key is non-empty"),
            module_version: self.inner.module_version.clone(),
            toolset_version: TOOLSET_VERSION.to_owned(),
            capabilities: ModuleCapabilities { launch: true },
        }
    }

    async fn launch_game(&self, cancel: &CancellationToken) -> Result<LaunchReport> {
        let result = execute_launch(
            self.inner.game,
            self.inner.execute,
            &self.inner.env,
            self.inner.launcher.as_ref(),
            self.inner.log.as_ref(),
            cancel,
        )
        .await
        .map_err(crate::launch::GameLaunchError::into_game_error);
        match &result {
            Ok(report) => {
                let summary = report.summary.as_deref().unwrap_or("");
                self.log(&format!(
                    "打开游戏：game={} execute={} status={} {summary}",
                    self.inner.game.as_str(),
                    self.inner.execute.as_str(),
                    report.status.as_str()
                ));
            }
            Err(error) => {
                self.log(&format!(
                    "打开游戏失败：game={} execute={} error={error}",
                    self.inner.game.as_str(),
                    self.inner.execute.as_str()
                ));
            }
        }
        result
    }

    async fn list_tools(&self) -> Result<Vec<ToolDescriptor>> {
        Ok(tool_descriptors(self.inner.execute))
    }

    async fn call_tool(&self, name: &str, args: Value, ctx: &CallContext) -> Result<ToolOutput> {
        // `agp_game::serve` invokes `info()` synchronously on `initialize`; refresh the durable
        // on-disk chapter owner before the first tool call if `start_session` has not already done
        // so.
        if !self.inner.owner_refreshed.swap(true, Ordering::AcqRel)
            && self
                .inner
                .service
                .refresh_owner(&ctx.cancellation)
                .await
                .is_err()
            && ctx.cancellation.is_cancelled()
        {
            return Err(GameError::Cancelled {
                operation: name.to_owned(),
            });
        }

        if name == RUN_CHAPTER_STEP_TOOL_NAME && self.inner.execute != ExecuteMode::None {
            if !args.as_object().is_some_and(|map| map.is_empty()) {
                return Err(GameError::InvalidMessage {
                    operation: "调用工具".to_owned(),
                    message: "run_chapter_step 不接受参数，args 必须是空对象 {}".to_owned(),
                });
            }
            let stepper = self.inner.stepper.lock().await.clone();
            let Some(stepper) = stepper else {
                return Err(GameError::InvalidMessage {
                    operation: "调用工具".to_owned(),
                    message: format!("未知工具：{name}"),
                });
            };
            let output =
                stepper
                    .step(&ctx.cancellation)
                    .await
                    .map_err(|_| GameError::Cancelled {
                        operation: name.to_owned(),
                    })?;
            if self
                .inner
                .service
                .refresh_owner(&ctx.cancellation)
                .await
                .is_err()
                && ctx.cancellation.is_cancelled()
            {
                return Err(GameError::Cancelled {
                    operation: name.to_owned(),
                });
            }
            return Ok(output);
        }

        let Some(tool) = PlanningToolName::parse(name) else {
            return Err(GameError::InvalidMessage {
                operation: "调用工具".to_owned(),
                message: format!("未知工具：{name}"),
            });
        };

        let is_submit = tool == PlanningToolName::SubmitChapterPlan;
        if let Some(refused) = check_chapter_tool_guard(tool.as_str(), self.inner.service.owner()) {
            if is_submit {
                self.record_submission(false, None);
            }
            let mut output = ToolOutput::new(vec![Content::text(refused)]);
            output.is_error = true;
            return Ok(output);
        }

        match execute_planning_tool(tool, &args, self.inner.service.as_ref(), &ctx.cancellation)
            .await
        {
            Ok(exec) => {
                if let Some(attempt) = exec.submission {
                    self.record_submission(attempt.accepted, attempt.chapter);
                }
                Ok(ToolOutput::new(vec![Content::text(exec.text)]))
            }
            Err(error) => {
                if ctx.cancellation.is_cancelled() {
                    return Err(GameError::Cancelled {
                        operation: name.to_owned(),
                    });
                }
                if is_submit {
                    self.record_submission(false, None);
                }
                let mut output = ToolOutput::new(vec![Content::text(format!("工具出错：{error}"))]);
                output.is_error = true;
                Ok(output)
            }
        }
    }

    async fn list_resources(&self) -> Result<Vec<ResourceDescriptor>> {
        Ok(Vec::new())
    }

    async fn read_resource(&self, uri: &str, _range: ResourceRange) -> Result<ResourcePage> {
        Err(GameError::InvalidMessage {
            operation: "读取资源".to_owned(),
            message: format!("没有这个资源：{uri}"),
        })
    }

    async fn start_session(&self, session: SessionStart) -> Result<()> {
        let prev_stepper = self.inner.stepper.lock().await.clone();
        if let Some(stepper) = prev_stepper {
            stepper.stop().await;
        }
        let run_id = session.run_id.to_string();
        {
            let mut guard = self.inner.stepper.lock().await;
            *guard = self
                .inner
                .stepper_config
                .as_ref()
                .map(|cfg| cfg.build(Some(run_id.clone())));
        }
        {
            let mut state = self
                .inner
                .session
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            state.active_run_id = Some(run_id.clone());
            state.stats = SessionSubmissionStats::default();
        }
        let _ = self.refresh_owner(&CancellationToken::new()).await;
        let save_note = match session.start_save.as_deref() {
            None => String::new(),
            Some(save) => format!(" start_save={save}"),
        };
        self.log(&format!(
            "会话开始：game={} run_id={run_id}{save_note}",
            self.inner.game.as_str()
        ));
        Ok(())
    }

    async fn end_session(&self) -> Result<Option<SessionReport>> {
        let stepper = self.inner.stepper.lock().await.clone();
        let mut execution: Option<ExecutionSessionSummary> = None;
        if let Some(stepper) = stepper {
            stepper.stop().await;
            if stepper.was_invoked() {
                execution = Some(stepper.session_summary());
            }
            let _ = self.refresh_owner(&CancellationToken::new()).await;
        }
        let (stats, active_run_id) = {
            let mut state = self
                .inner
                .session
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            (state.stats.clone(), state.active_run_id.take())
        };
        let report = build_session_report(&stats, execution.as_ref());
        if let Some(run_id) = active_run_id {
            let goal_met = match report.goal_met {
                None => "null",
                Some(true) => "true",
                Some(false) => "false",
            };
            self.log(&format!(
                "会话结束：game={} run_id={run_id} goal_met={goal_met}",
                self.inner.game.as_str()
            ));
        }
        Ok(Some(report))
    }
}
