//! Host-neutral chapter execution assembly shared by the AGP external game module and parity/CLI
//! runners (task 105, `docs/migration-plan.md` §3 L6; `docs/rust-plan.md` §2 R4).
//!
//! Corresponds to TypeScript `src/host/chapter-exec.ts` in local-only mode:
//! - loads the current approved plan from `chapter-plan-<game>.json` and matching progress;
//! - assembles `ffpr_io::sim` from the previous chapter's end snapshot (`load_preflight_start`),
//!   writes structured logs to `preflight-<game>.jsonl`, and refreshes the chapter end snapshot
//!   on completion;
//! - assembles local `ffpr_io::live` (`BridgeLink::load` + `LiveGameIO::new`), writes to
//!   `run-<game>.jsonl` and `chapter-progress-<game>.json` (remote `machine.ts` / SSH /
//!   `run-in-session` branches are intentionally not migrated);
//! - invokes `ffpr_runner::execute_chapter` with optional `before_station` gate and event
//!   observer.

use std::fmt;
use std::future::Future;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;

use anyhow::{anyhow, bail};
use ffpr_data::shared::Env;
use ffpr_data::{
    FlagGraph, GameData, LoadGameDataError, LoadScriptError, ManifestError, ScriptFileError,
    load_flag_graph, load_game_data,
};
use ffpr_io::GameIO;
use ffpr_io::live::{BridgeLink, BridgeLoadOptions, LiveGameIO};
use ffpr_io::sim::GameState;
use ffpr_runner::{
    ChapterBeforeStationHook, ChapterBlocked, ChapterNowFn, ChapterOptions, ChapterPlan,
    ChapterProgress, ChapterRunResult, ChapterRunStatus, DEFAULT_FAILURE_STATE_TIMEOUT,
    FailureStateCapture, ProgressStartOptions, RecentInputRecord, RecentInputsFn, ResumePosition,
    RunEventInput, RunLogSink, RunLogger, RunLoggerOptions, RunnerContextInput, StationPolicy,
    abort_chapter, block_chapter, chapter_plan_path, chapter_progress_path,
    compare_progress_to_plan, create_runner_context, execute_chapter, format_iso_millis,
    new_chapter_progress, read_chapter_plan, read_chapter_progress, run_file,
    save_chapter_progress,
};
use time::OffsetDateTime;
use tokio_util::sync::CancellationToken;

pub use crate::cli::ExecuteMode;
use crate::preflight::{
    LoadPreflightStartOptions, SaveChapterEndStateOptions, game_state_from_preflight_value,
    load_preflight_start, preflight_run_file, save_chapter_end_state,
};
use crate::sim_io::{OpenSimGameOptions, open_sim_game};

/// All valid execution mode strings, mirroring `EXECUTE_MODES` in `src/host/chapter-exec.ts`.
pub const EXECUTE_MODES: [&str; 3] = ["none", "sim", "live"];

/// Active execution mode (`sim` or `live`; excludes `none`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ActiveExecuteMode {
    Sim,
    Live,
}

impl ActiveExecuteMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Sim => "sim",
            Self::Live => "live",
        }
    }
}

impl fmt::Display for ActiveExecuteMode {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl TryFrom<ExecuteMode> for ActiveExecuteMode {
    type Error = &'static str;

    fn try_from(mode: ExecuteMode) -> Result<Self, Self::Error> {
        match mode {
            ExecuteMode::None => Err("execute=none 不启动章执行器"),
            ExecuteMode::Sim => Ok(Self::Sim),
            ExecuteMode::Live => Ok(Self::Live),
        }
    }
}

/// Static game data and optional event flag graph loaded for one chapter run.
pub struct RuntimeData {
    pub data: Arc<GameData>,
    pub graph: Option<FlagGraph>,
}

/// What `execute_chapter` needs from the game: the IO, loaded data, and script flags.
pub struct ChapterRuntime {
    pub io: Arc<dyn GameIO>,
    pub data: Arc<GameData>,
    pub graph: Option<FlagGraph>,
    /// Present for a fake-game run; the executor writes it as the chapter's end snapshot.
    pub state: Option<GameState>,
    /// Local loopback bridge link in `live` mode so kept-open sockets can be closed on exit.
    pub bridge_link: Option<Arc<BridgeLink>>,
}

impl ChapterRuntime {
    /// Closes any kept-open local bridge sockets (12-13 live: unclosed WebSockets kept the
    /// process alive after `run.end`).
    pub fn close(&self) {
        if let Some(link) = &self.bridge_link {
            link.close();
        }
    }
}

/// Context passed into a [`ChapterRuntimeFactory`].
pub struct ChapterRuntimeContext<'a> {
    pub plan: &'a ChapterPlan,
    pub signal: &'a CancellationToken,
}

/// Future returned by a [`ChapterRuntimeFactory`].
pub type ChapterRuntimeFuture<'a> =
    Pin<Box<dyn Future<Output = anyhow::Result<ChapterRuntime>> + Send + 'a>>;

/// One IO assembly per run; production uses local `ffpr_io::live` or `sim_io`, tests may inject
/// either.
pub type ChapterRuntimeFactory =
    Arc<dyn for<'a> Fn(ChapterRuntimeContext<'a>) -> ChapterRuntimeFuture<'a> + Send + Sync>;

/// The two IO assemblies; `execute=none` uses neither.
#[derive(Clone)]
pub struct ChapterRuntimeAssembly {
    pub sim: ChapterRuntimeFactory,
    pub live: ChapterRuntimeFactory,
}

/// Callback receiving each structured run event recorded during execution.
pub type OnRunEventFn = Arc<dyn Fn(&RunEventInput) + Send + Sync>;

/// Warning callback matching TS `warn?: (message: string) => void`.
pub type ChapterWarnFn = Arc<dyn Fn(&str) + Send + Sync>;

/// Options accepted by [`run_chapter_execution`].
pub struct ChapterExecutionOptions<'a> {
    pub game: String,
    pub execute: ActiveExecuteMode,
    pub plan: &'a ChapterPlan,
    pub progress: Option<&'a ChapterProgress>,
    pub signal: &'a CancellationToken,
    pub env: Option<Env>,
    pub progress_path: Option<PathBuf>,
    pub log_file: Option<PathBuf>,
    /// Test seam: one factory for every mode, replacing both assemblies.
    pub runtime: Option<ChapterRuntimeFactory>,
    /// Test seam: replace only the mode-specific assembly; production never connects in tests.
    pub assembly: Option<ChapterRuntimeAssembly>,
    pub before_station: Option<ChapterBeforeStationHook>,
    /// Forced resume position (zero-based), as `chapter-run --from`.
    pub from: Option<ResumePosition>,
    pub on_event: Option<OnRunEventFn>,
    pub now: Option<ChapterNowFn>,
    pub warn: Option<ChapterWarnFn>,
}

/// Options accepted by [`record_chapter_execution_failure`].
pub struct RecordExecutionFailureOptions<'a> {
    pub game: String,
    pub plan: &'a ChapterPlan,
    pub prior: Option<&'a ChapterProgress>,
    pub progress_path: PathBuf,
    pub signal: &'a CancellationToken,
    pub error: String,
    /// Optional explicit abort reason mirroring JS `signal.reason.message`.
    pub abort_reason: Option<String>,
    pub now: Option<ChapterNowFn>,
    pub warn: Option<ChapterWarnFn>,
}

/// Options accepted by [`load_current_chapter_plan`].
#[derive(Default)]
pub struct LoadCurrentChapterPlanOptions<'a> {
    pub env: Option<&'a Env>,
    pub plan_path: Option<&'a Path>,
    pub signal: Option<&'a CancellationToken>,
}

pub(crate) fn is_missing_manifest(error: &ManifestError) -> bool {
    match error {
        ManifestError::MissingDirectory { .. } | ManifestError::MissingManifest { .. } => true,
        ManifestError::ReadDirectory { source, .. }
        | ManifestError::ReadManifest { source, .. } => source.kind() == ErrorKind::NotFound,
        _ => false,
    }
}

pub(crate) fn is_missing_game_data(error: &LoadGameDataError) -> bool {
    match error {
        LoadGameDataError::MissingGameData { .. } | LoadGameDataError::MissingMapsDir { .. } => {
            true
        }
        LoadGameDataError::ReadGameData { source, .. }
        | LoadGameDataError::ReadMapsDir { source, .. } => source.kind() == ErrorKind::NotFound,
        LoadGameDataError::Manifest(error) => is_missing_manifest(error),
        _ => false,
    }
}

pub(crate) fn is_missing_script_error(error: &LoadScriptError) -> bool {
    match error {
        LoadScriptError::ReadScriptNames { source, .. } => source.kind() == ErrorKind::NotFound,
        LoadScriptError::Manifest(error) => is_missing_manifest(error),
        LoadScriptError::GameData(error) => is_missing_game_data(error),
        LoadScriptError::ScriptFiles(error) => match error {
            ScriptFileError::Manifest(error) => is_missing_manifest(error),
            ScriptFileError::ReadDirectory { source, .. }
            | ScriptFileError::ReadFile { source, .. } => source.kind() == ErrorKind::NotFound,
            _ => false,
        },
        _ => false,
    }
}

/// Structured run log path: `sim` stays in `preflight-<game>.jsonl`, `live` in `run-<game>.jsonl`.
pub fn chapter_run_log_file(game: &str, execute: ActiveExecuteMode, env: &Env) -> PathBuf {
    match execute {
        ActiveExecuteMode::Sim => preflight_run_file(game, env),
        ActiveExecuteMode::Live => run_file(game, env),
    }
}

/// Load the static game data and optional flag graph for one chapter run.
pub async fn load_runtime_data(
    game: &str,
    env: &Env,
    signal: &CancellationToken,
) -> anyhow::Result<RuntimeData> {
    if signal.is_cancelled() {
        bail!("操作已取消");
    }
    let data_game = game.to_owned();
    let data_env = env.clone();
    let data_task = async move {
        tokio::task::spawn_blocking(move || load_game_data(&data_game, &data_env))
            .await
            .map_err(|error| anyhow!("装载游戏数据任务失败：{error}"))?
            .map_err(|error| anyhow!(error.to_string()))
    };

    let graph_game = game.to_owned();
    let graph_env = env.clone();
    let graph_signal = signal.clone();
    let graph_task = async move {
        let loaded = tokio::task::spawn_blocking(move || load_flag_graph(&graph_game, &graph_env))
            .await
            .map_err(|error| anyhow!("装载旗标图任务失败：{error}"))?;
        match loaded {
            Ok(graph) => Ok(Some(graph)),
            Err(error) => {
                if graph_signal.is_cancelled() {
                    bail!("操作已取消");
                }
                if is_missing_script_error(&error) {
                    Ok(None)
                } else {
                    Err(anyhow!(error.to_string()))
                }
            }
        }
    };

    let (data, graph) = tokio::try_join!(data_task, graph_task)?;
    if signal.is_cancelled() {
        bail!("操作已取消");
    }
    Ok(RuntimeData { data, graph })
}

/// Assemble local live `GameIO` (`BridgeLink::load` + `LiveGameIO::new`).
///
/// Unlike TS `openLiveRuntime`, remote `machine.ts` / SSH / `run-in-session` branches are not
/// migrated in Rust (`docs/rust-plan.md` §1).
pub async fn open_live_runtime(
    game: &str,
    env: &Env,
    signal: &CancellationToken,
) -> anyhow::Result<ChapterRuntime> {
    let link_options = BridgeLoadOptions {
        game: Some(game.to_owned()),
        env: Some(env.clone()),
        ..BridgeLoadOptions::default()
    };
    let (runtime_data, link) = tokio::try_join!(load_runtime_data(game, env, signal), async {
        BridgeLink::load(link_options, signal)
            .await
            .map_err(|error| anyhow!(error.to_string()))
    })?;
    if signal.is_cancelled() {
        link.close();
        bail!("操作已取消");
    }
    let link = Arc::new(link);
    let io =
        LiveGameIO::new(Arc::clone(&link), game).map_err(|error| anyhow!(error.to_string()))?;
    Ok(ChapterRuntime {
        io: Arc::new(io),
        data: runtime_data.data,
        graph: runtime_data.graph,
        state: None,
        bridge_link: Some(link),
    })
}

/// A fake-game run starts where the previous chapter ended: chapter 1 from the new-game file,
/// later chapters from `<deps>/run/chapter-<n-1>-end-<game>.json`. There is no new-game fallback
/// for a later chapter, so a missing snapshot fails instead of running the wrong world.
pub async fn open_sim_runtime(
    game: &str,
    chapter: i64,
    env: &Env,
    signal: &CancellationToken,
) -> anyhow::Result<ChapterRuntime> {
    let runtime_data = load_runtime_data(game, env, signal).await?;
    let start = load_preflight_start(LoadPreflightStartOptions {
        game: game.to_owned(),
        chapter,
        data: Arc::clone(&runtime_data.data),
        env: Some(env.clone()),
        signal: Some(signal.clone()),
    })
    .await?;
    let state = game_state_from_preflight_value(&start.state).map_err(|_| {
        anyhow!(
            "第 {chapter} 章的假游戏起始状态不是 GameState：{}",
            start.label
        )
    })?;
    let opened = open_sim_game(OpenSimGameOptions {
        game: game.to_owned(),
        data: Arc::clone(&runtime_data.data),
        graph: runtime_data.graph.clone(),
        signal: Some(signal.clone()),
        state: Some(state),
        start: None,
        encounters: None,
        milliseconds_per_cell: None,
        seed: None,
        env: Some(env.clone()),
    })
    .await?;
    Ok(ChapterRuntime {
        io: Arc::new(opened.io),
        data: runtime_data.data,
        graph: runtime_data.graph,
        state: Some(opened.state),
        bridge_link: None,
    })
}

/// Default sim/live runtime assembly for one game.
pub fn default_chapter_runtime_assembly(game: &str, env: &Env) -> ChapterRuntimeAssembly {
    let sim_game = game.to_owned();
    let sim_env = env.clone();
    let sim: ChapterRuntimeFactory = Arc::new(move |ctx| {
        let game = sim_game.clone();
        let env = sim_env.clone();
        let chapter = ctx.plan.chapter;
        let signal = ctx.signal.clone();
        Box::pin(async move { open_sim_runtime(&game, chapter, &env, &signal).await })
    });

    let live_game = game.to_owned();
    let live_env = env.clone();
    let live: ChapterRuntimeFactory = Arc::new(move |ctx| {
        let game = live_game.clone();
        let env = live_env.clone();
        let signal = ctx.signal.clone();
        Box::pin(async move { open_live_runtime(&game, &env, &signal).await })
    });

    ChapterRuntimeAssembly { sim, live }
}

/// Read the current approved plan from `chapter-plan-<game>.json` (or `plan_path`).
pub async fn load_current_chapter_plan(
    game: &str,
    options: LoadCurrentChapterPlanOptions<'_>,
) -> anyhow::Result<Option<ChapterPlan>> {
    let owned_env;
    let env = match options.env {
        Some(env) => env,
        None => {
            owned_env = Env::process();
            &owned_env
        }
    };
    let path = options
        .plan_path
        .map(Path::to_path_buf)
        .unwrap_or_else(|| chapter_plan_path(game, env));
    let owned_cancel;
    let cancel = match options.signal {
        Some(signal) => signal,
        None => {
            owned_cancel = CancellationToken::new();
            &owned_cancel
        }
    };
    read_chapter_plan(game, Some(&path), cancel)
        .await
        .map_err(|error| anyhow!(error.to_string()))
}

/// Return `progress` only when it belongs to `plan`; progress from an earlier chapter or a
/// replaced plan is ignored so the caller starts `plan` from scratch.
pub fn resumable_progress_for_plan<'a>(
    plan: &ChapterPlan,
    progress: Option<&'a ChapterProgress>,
) -> Option<&'a ChapterProgress> {
    let progress = progress?;
    compare_progress_to_plan(progress, plan)
        .ok
        .then_some(progress)
}

struct ForwardingLogSink<'a> {
    logger: &'a RunLogger,
    on_event: &'a OnRunEventFn,
}

impl RunLogSink for ForwardingLogSink<'_> {
    fn record(&self, event: RunEventInput) {
        self.logger.record(event.clone());
        (self.on_event)(&event);
    }
}

/// Assemble the IO runtime, wire the structured run log, execute `plan` through `execute_chapter`,
/// flush the log, and (in `sim` mode) refresh the chapter end-state snapshot on completion.
pub async fn run_chapter_execution(
    options: ChapterExecutionOptions<'_>,
) -> anyhow::Result<ChapterRunResult> {
    run_chapter_execution_with_agp_run(options, None).await
}

/// Same as [`run_chapter_execution`], attaching an optional AGP session run ID (`agpRun`) to
/// every line written to the structured execution log.
pub async fn run_chapter_execution_with_agp_run(
    options: ChapterExecutionOptions<'_>,
    agp_run: Option<String>,
) -> anyhow::Result<ChapterRunResult> {
    let env = options.env.unwrap_or_else(Env::process);
    let assembly = options
        .assembly
        .unwrap_or_else(|| default_chapter_runtime_assembly(&options.game, &env));
    let progress_path = options
        .progress_path
        .unwrap_or_else(|| chapter_progress_path(&options.game, &env));
    let now: ChapterNowFn = options
        .now
        .unwrap_or_else(|| Arc::new(OffsetDateTime::now_utc));
    let warn: ChapterWarnFn = options.warn.unwrap_or_else(|| Arc::new(|_| {}));

    let runtime_ctx = ChapterRuntimeContext {
        plan: options.plan,
        signal: options.signal,
    };
    let runtime = match &options.runtime {
        Some(factory) => factory(runtime_ctx).await?,
        None => match options.execute {
            ActiveExecuteMode::Live => (assembly.live)(runtime_ctx).await?,
            ActiveExecuteMode::Sim => (assembly.sim)(runtime_ctx).await?,
        },
    };
    if options.signal.is_cancelled() {
        runtime.close();
        bail!("操作已取消");
    }

    let logger_now = Arc::clone(&now);
    let logger_warn = Arc::clone(&warn);
    let logger = RunLogger::new(RunLoggerOptions {
        game: options.game.clone(),
        file: Some(
            options
                .log_file
                .unwrap_or_else(|| chapter_run_log_file(&options.game, options.execute, &env)),
        ),
        env: Some(env.clone()),
        run: None,
        chapter: Some(options.plan.chapter),
        segment: None,
        section: None,
        now: Some(Box::new(move || logger_now())),
        warn: Some(Box::new(move |message: &str| logger_warn(message))),
    })
    .with_agp_run(agp_run);

    let exec_result = {
        let forwarding = options.on_event.as_ref().map(|on_event| ForwardingLogSink {
            logger: &logger,
            on_event,
        });
        let sink: &dyn RunLogSink = match &forwarding {
            Some(wrapped) => wrapped,
            None => &logger,
        };
        let mut context_input = RunnerContextInput::new(runtime.io.as_ref(), &runtime.data, sink);
        context_input.policy = Some(StationPolicy {
            retries: options.plan.fallback.retries,
            skip_optional: options.plan.fallback.skip_optional,
            retry_delay_ms: 500,
            heal_below_pct: options.plan.fallback.heal_below_pct,
        });
        context_input.chapter = Some(options.plan.chapter);
        context_input.graph = runtime.graph.as_ref();
        // 12-16 (task 182): only live execution attaches read-only game state snapshots on
        // failed/blocked events; simulated execution omits `state` to keep sim logs clean.
        if options.execute == ActiveExecuteMode::Live {
            let recent_inputs = runtime.bridge_link.as_ref().map(|link| {
                let link = Arc::clone(link);
                Arc::new(move || {
                    link.recent_inputs()
                        .into_iter()
                        .map(|entry| RecentInputRecord {
                            key: entry.key,
                            at: entry.at,
                        })
                        .collect()
                }) as RecentInputsFn
            });
            context_input.failure_state = Some(FailureStateCapture {
                timeout: DEFAULT_FAILURE_STATE_TIMEOUT,
                recent_inputs,
            });
        }
        let context = create_runner_context(context_input);

        execute_chapter(
            &context,
            options.plan,
            options.progress,
            ChapterOptions {
                from: options.from,
                progress_path: Some(progress_path),
                now: Some(Arc::clone(&now)),
                before_station: options.before_station,
                ..ChapterOptions::default()
            },
            options.signal,
        )
        .await
    };
    logger.flush().await;
    runtime.close();

    let result = exec_result.map_err(|error| anyhow!(error.to_string()))?;

    // The pre-run already saved a snapshot when the plan passed, so offline planning can advance
    // with execute=none. A fake-game execution refreshes it with the state the whole chapter
    // really ended in; `live` has no serializable fake-game state.
    if result.status == ChapterRunStatus::Done
        && options.execute == ActiveExecuteMode::Sim
        && let Some(state) = &runtime.state
        && let Err(error) = save_chapter_end_state(SaveChapterEndStateOptions {
            game: &options.game,
            chapter: options.plan.chapter,
            state,
            env: Some(&env),
            signal: Some(options.signal),
            now: Some(now),
        })
        .await
    {
        warn(&format!(
            "第 {} 章跑完，但终局快照没写成：{error}",
            options.plan.chapter
        ));
    }
    Ok(result)
}

/// Persist an aborted/blocked progress record when runtime setup or `execute_chapter` throws
/// unexpectedly before writing its own final state.
pub async fn record_chapter_execution_failure(
    options: RecordExecutionFailureOptions<'_>,
) -> ChapterRunResult {
    let now: ChapterNowFn = options
        .now
        .unwrap_or_else(|| Arc::new(OffsetDateTime::now_utc));
    let warn: ChapterWarnFn = options.warn.unwrap_or_else(|| Arc::new(|_| {}));
    let stamp = format_iso_millis(now());
    let fresh_cancel = CancellationToken::new();
    let mut persisted = options.prior.cloned();
    match read_chapter_progress(&options.game, Some(&options.progress_path), &fresh_cancel).await {
        Ok(loaded) => persisted = loaded,
        Err(read_error) => {
            warn(&format!(
                "读章进度失败，按内存状态记录中止/阻塞：{read_error}"
            ));
        }
    }
    let base = persisted.unwrap_or_else(|| {
        new_chapter_progress(
            options.plan,
            &ProgressStartOptions::new(&options.game, &stamp),
        )
    });
    let aborted = options.signal.is_cancelled();
    let detail = if aborted {
        let reason = options
            .abort_reason
            .as_deref()
            .filter(|text| !text.is_empty())
            .unwrap_or(&options.error);
        format!("执行被打断：{reason}")
    } else {
        format!("执行器出错：{}", options.error)
    };
    let next = if aborted {
        abort_chapter(&base, &detail, &stamp)
    } else {
        block_chapter(&base, &detail, &stamp)
    };
    // The run signal is already aborted here; a final local write without it is the only way
    // to leave the on-disk state truthful. The write stays atomic in the plan store.
    if let Err(write_error) = save_chapter_progress(
        &options.game,
        &next,
        Some(&options.progress_path),
        &fresh_cancel,
    )
    .await
    {
        warn(&format!("章进度没写成：{write_error}"));
    }
    let blocked = if aborted {
        None
    } else {
        Some(ChapterBlocked {
            segment: usize::try_from(base.segment).unwrap_or(0),
            station: None,
            reason: detail.clone(),
        })
    };
    ChapterRunResult {
        status: if aborted {
            ChapterRunStatus::Aborted
        } else {
            ChapterRunStatus::Blocked
        },
        progress: next,
        blocked,
        detail,
        resumed: options.prior.is_some(),
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex, PoisonError};

    use ffpr_data::shared::Env;
    use ffpr_data::{load_flag_graph, load_game_data};
    use ffpr_planner::gate::PreflightStartKind;
    use ffpr_runner::{
        ChapterBossLostFallback, ChapterFallback, ChapterPlan, ChapterPlanStore,
        ChapterProgressStatus, ChapterRunStatus, ChestReference, EventReference, PlanEquipMode,
        PlanPrep, PlanStation, PlanStationAction, ProgressStartOptions, ResumePosition,
        RunEventType, SegmentPlan, StationTarget, chapter_plan_path, chapter_progress_path,
        new_chapter_progress, read_chapter_progress, read_run_events, run_file,
    };
    use time::OffsetDateTime;
    use tokio_util::sync::CancellationToken;

    use crate::preflight::{LoadPreflightStartOptions, load_preflight_start, preflight_run_file};
    use crate::sim_io::{OpenSimGameOptions, open_sim_game};

    use super::{
        ActiveExecuteMode, ChapterExecutionOptions, ChapterRuntime, ChapterRuntimeAssembly,
        LoadCurrentChapterPlanOptions, RecordExecutionFailureOptions, chapter_run_log_file,
        load_current_chapter_plan, load_runtime_data, record_chapter_execution_failure,
        resumable_progress_for_plan, run_chapter_execution,
    };

    fn repo_root() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
    }

    fn gate_fixture_deps() -> PathBuf {
        repo_root().join("test/fixtures/planner/gate/deps")
    }

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new(label: &str) -> Self {
            static COUNTER: AtomicUsize = AtomicUsize::new(0);
            let id = COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "ffpr-chapter-exec-{label}-{}-{id}",
                std::process::id()
            ));
            fs::create_dir_all(&path).expect("create temp dir");
            Self { path }
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn copy_dir_recursive(src: &Path, dst: &Path) {
        fs::create_dir_all(dst).expect("create dst");
        for entry in fs::read_dir(src).expect("read src") {
            let entry = entry.expect("dir entry");
            let target = dst.join(entry.file_name());
            if entry.file_type().expect("file type").is_dir() {
                copy_dir_recursive(&entry.path(), &target);
            } else {
                fs::copy(entry.path(), target).expect("copy file");
            }
        }
    }

    fn make_deps_env(label: &str) -> (TempDir, Env) {
        let dir = TempDir::new(label);
        copy_dir_recursive(&gate_fixture_deps(), &dir.path);
        let run = dir.path.join("run");
        if run.exists() {
            fs::remove_dir_all(&run).expect("clear run dir");
        }
        let env = Env::from_pairs([
            ("FFPR_DEPS", dir.path.to_string_lossy().into_owned()),
            ("FFPR_GAME_EXPORT", dir.path.to_string_lossy().into_owned()),
        ]);
        (dir, env)
    }

    fn event_ref(entity_id: i64) -> EventReference {
        EventReference {
            map_id: 501,
            file: "ev_gate.json".to_owned(),
            entity_id,
            name: None,
        }
    }

    fn two_segment_plan() -> ChapterPlan {
        ChapterPlan {
            version: 2,
            chapter: 1,
            goal: "章执行测试章".to_owned(),
            end_event: Some(event_ref(15)),
            segments: vec![
                SegmentPlan {
                    version: 2,
                    index: 0,
                    section: "收集宝箱".to_owned(),
                    goal: "打开两个测试宝箱".to_owned(),
                    prep: PlanPrep {
                        jobs: Vec::new(),
                        equip: PlanEquipMode::Optimize,
                        buy: Vec::new(),
                        rows: Vec::new(),
                    },
                    stations: vec![
                        PlanStation {
                            index: 0,
                            target: StationTarget::Chest(ChestReference {
                                map_id: 501,
                                flag_id: 11,
                                name: Some("药水宝箱".to_owned()),
                            }),
                            do_action: PlanStationAction::Open,
                            why: None,
                            choose: None,
                            until: None,
                            items: None,
                            optional: None,
                            book: None,
                        },
                        PlanStation {
                            index: 1,
                            target: StationTarget::Chest(ChestReference {
                                map_id: 501,
                                flag_id: 16,
                                name: Some("解毒宝箱".to_owned()),
                            }),
                            do_action: PlanStationAction::Open,
                            why: None,
                            choose: None,
                            until: None,
                            items: None,
                            optional: None,
                            book: None,
                        },
                    ],
                    battle: Vec::new(),
                    bosses: Vec::new(),
                    turn_back: Vec::new(),
                    notes: None,
                    dropped: None,
                },
                SegmentPlan {
                    version: 2,
                    index: 1,
                    section: "收尾剧情".to_owned(),
                    goal: "触发终局剧情".to_owned(),
                    prep: PlanPrep {
                        jobs: Vec::new(),
                        equip: PlanEquipMode::Optimize,
                        buy: Vec::new(),
                        rows: Vec::new(),
                    },
                    stations: vec![PlanStation {
                        index: 0,
                        target: StationTarget::Event(EventReference {
                            name: Some("预跑剧情".to_owned()),
                            ..event_ref(15)
                        }),
                        do_action: PlanStationAction::Story,
                        why: None,
                        choose: None,
                        until: None,
                        items: None,
                        optional: None,
                        book: None,
                    }],
                    battle: Vec::new(),
                    bosses: Vec::new(),
                    turn_back: Vec::new(),
                    notes: None,
                    dropped: None,
                },
            ],
            growth: Vec::new(),
            fallback: ChapterFallback {
                retries: 0,
                boss_lost: ChapterBossLostFallback {
                    levels: 1,
                    where_map: None,
                    tries: 1,
                },
                skip_optional: true,
                heal_below_pct: 30.0,
            },
            skipped: None,
            notes: None,
        }
    }

    #[tokio::test]
    async fn sim_execution_runs_plan_writes_preflight_log_and_saves_chapter_end_snapshot() {
        let (_dir, env) = make_deps_env("sim-done");
        let plan = two_segment_plan();
        let cancel = CancellationToken::new();

        assert_eq!(
            chapter_run_log_file("ff5", ActiveExecuteMode::Sim, &env),
            preflight_run_file("ff5", &env)
        );
        assert_eq!(
            chapter_run_log_file("ff5", ActiveExecuteMode::Live, &env),
            run_file("ff5", &env)
        );

        let observed_types: Arc<Mutex<Vec<RunEventType>>> = Arc::new(Mutex::new(Vec::new()));
        let observed_sink = Arc::clone(&observed_types);
        let gate_visits: Arc<Mutex<Vec<(usize, usize)>>> = Arc::new(Mutex::new(Vec::new()));
        let gate_sink = Arc::clone(&gate_visits);

        let result = run_chapter_execution(ChapterExecutionOptions {
            game: "ff5".to_owned(),
            execute: ActiveExecuteMode::Sim,
            plan: &plan,
            progress: None,
            signal: &cancel,
            env: Some(env.clone()),
            progress_path: None,
            log_file: None,
            runtime: None,
            assembly: None,
            before_station: Some(Arc::new(move |at, _cancel| {
                let sink = Arc::clone(&gate_sink);
                Box::pin(async move {
                    sink.lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .push((at.segment, at.station));
                    Ok(())
                })
            })),
            from: None,
            on_event: Some(Arc::new(move |event| {
                observed_sink
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push(event.event_type);
            })),
            now: None,
            warn: None,
        })
        .await
        .expect("sim execution succeeds");

        assert_eq!(result.status, ChapterRunStatus::Done, "{}", result.detail);
        assert_eq!(
            *gate_visits.lock().unwrap_or_else(PoisonError::into_inner),
            vec![(0, 0), (0, 1), (1, 0)]
        );
        assert!(
            observed_types
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .contains(&RunEventType::RunEnd)
        );
        assert!(
            !read_run_events(preflight_run_file("ff5", &env))
                .await
                .expect("read preflight log")
                .is_empty()
        );
        assert!(
            read_run_events(run_file("ff5", &env))
                .await
                .expect("read live log")
                .is_empty()
        );

        let data = load_game_data("ff5", &env).expect("load fixture data");
        let next_start = load_preflight_start(LoadPreflightStartOptions {
            game: "ff5".to_owned(),
            chapter: 2,
            data,
            env: Some(env),
            signal: None,
        })
        .await
        .expect("chapter 2 can read saved chapter 1 snapshot");
        assert_eq!(next_start.kind, PreflightStartKind::Snapshot);
    }

    #[tokio::test]
    async fn live_mode_uses_live_assembly_without_touching_sim_and_writes_run_log() {
        let (_dir, env) = make_deps_env("live-seam");
        let plan = two_segment_plan();
        let data = load_game_data("ff5", &env).expect("data");
        let graph = load_flag_graph("ff5", &env).expect("graph");
        let opened = open_sim_game(OpenSimGameOptions {
            game: "ff5".to_owned(),
            data: Arc::clone(&data),
            graph: Some(graph.clone()),
            signal: None,
            state: None,
            start: None,
            encounters: Some(0.0),
            milliseconds_per_cell: None,
            seed: None,
            env: Some(env.clone()),
        })
        .await
        .expect("open sim io as fake live seam");
        let shared_io: Arc<dyn ffpr_io::GameIO> = Arc::new(opened.io);

        let sim_calls = Arc::new(AtomicUsize::new(0));
        let live_calls = Arc::new(AtomicUsize::new(0));
        let sim_counter = Arc::clone(&sim_calls);
        let live_counter = Arc::clone(&live_calls);
        let live_data = Arc::clone(&data);
        let live_graph = graph;
        let assembly = ChapterRuntimeAssembly {
            sim: Arc::new(move |_| {
                sim_counter.fetch_add(1, Ordering::Relaxed);
                Box::pin(async { anyhow::bail!("live 模式不该调 sim 组装") })
            }),
            live: Arc::new(move |_| {
                live_counter.fetch_add(1, Ordering::Relaxed);
                let io = Arc::clone(&shared_io);
                let data = Arc::clone(&live_data);
                let graph = live_graph.clone();
                Box::pin(async move {
                    Ok(ChapterRuntime {
                        io,
                        data,
                        graph: Some(graph),
                        state: None,
                        bridge_link: None,
                    })
                })
            }),
        };

        let cancel = CancellationToken::new();
        let result = run_chapter_execution(ChapterExecutionOptions {
            game: "ff5".to_owned(),
            execute: ActiveExecuteMode::Live,
            plan: &plan,
            progress: None,
            signal: &cancel,
            env: Some(env.clone()),
            progress_path: None,
            log_file: None,
            runtime: None,
            assembly: Some(assembly),
            before_station: None,
            from: Some(ResumePosition {
                segment: 1,
                station: 0,
            }),
            on_event: None,
            now: None,
            warn: None,
        })
        .await
        .expect("live seam execution");

        assert_eq!(result.status, ChapterRunStatus::Done);
        assert_eq!(live_calls.load(Ordering::Relaxed), 1);
        assert_eq!(sim_calls.load(Ordering::Relaxed), 0);
        assert!(
            !read_run_events(run_file("ff5", &env))
                .await
                .expect("read live run log")
                .is_empty()
        );
    }

    #[tokio::test]
    async fn load_plan_resumable_progress_and_missing_flag_graph_behave_like_ts() {
        let (dir, env) = make_deps_env("plan-store");
        let plan = two_segment_plan();
        let cancel = CancellationToken::new();

        // Missing plan file returns None.
        let missing = load_current_chapter_plan(
            "ff5",
            LoadCurrentChapterPlanOptions {
                env: Some(&env),
                plan_path: None,
                signal: Some(&cancel),
            },
        )
        .await
        .expect("missing plan");
        assert!(missing.is_none());

        // Saving a plan lets load_current_chapter_plan load it back.
        let plan_path = chapter_plan_path("ff5", &env);
        let mut store = ChapterPlanStore::load("ff5", Some(&plan_path), &cancel)
            .await
            .expect("load store");
        store.save(&plan, &cancel).await.expect("save plan");
        let loaded = load_current_chapter_plan(
            "ff5",
            LoadCurrentChapterPlanOptions {
                env: Some(&env),
                plan_path: None,
                signal: Some(&cancel),
            },
        )
        .await
        .expect("load plan");
        assert_eq!(loaded.as_ref(), Some(&plan));

        let matching = new_chapter_progress(
            &plan,
            &ProgressStartOptions::new("ff5", "2026-01-01T00:00:00.000Z"),
        );
        assert!(resumable_progress_for_plan(&plan, Some(&matching)).is_some());
        let mut other_plan = plan.clone();
        other_plan.goal = "不同的目标".to_owned();
        assert!(resumable_progress_for_plan(&other_plan, Some(&matching)).is_none());

        // Removing script.csv leaves the export valid for load_game_data while making
        // load_flag_graph hit a missing file, so load_runtime_data returns graph=None.
        fs::remove_file(dir.path.join("ff5/export/Data/Master/script.csv"))
            .expect("remove script.csv");
        let runtime_data = load_runtime_data("ff5", &env, &cancel)
            .await
            .expect("load_runtime_data tolerates missing script.csv");
        assert!(runtime_data.graph.is_none());
    }

    #[tokio::test]
    async fn record_chapter_execution_failure_persists_blocked_and_aborted_progress() {
        let (_dir, env) = make_deps_env("failure");
        let plan = two_segment_plan();
        let progress_path = chapter_progress_path("ff5", &env);
        let fixed_now: ffpr_runner::ChapterNowFn = Arc::new(|| {
            OffsetDateTime::from_unix_timestamp(946_684_800).expect("2000-01-01T00:00:00Z")
        });

        let active_signal = CancellationToken::new();
        let blocked = record_chapter_execution_failure(RecordExecutionFailureOptions {
            game: "ff5".to_owned(),
            plan: &plan,
            prior: None,
            progress_path: progress_path.clone(),
            signal: &active_signal,
            error: "模拟装配崩溃".to_owned(),
            abort_reason: None,
            now: Some(Arc::clone(&fixed_now)),
            warn: None,
        })
        .await;
        assert_eq!(blocked.status, ChapterRunStatus::Blocked);
        assert_eq!(blocked.detail, "执行器出错：模拟装配崩溃");
        assert_eq!(blocked.progress.status, ChapterProgressStatus::Blocked);
        assert_eq!(blocked.blocked.as_ref().map(|b| b.segment), Some(0));
        assert!(!blocked.resumed);

        let on_disk = read_chapter_progress("ff5", Some(&progress_path), &CancellationToken::new())
            .await
            .expect("read saved blocked progress")
            .expect("progress written");
        assert_eq!(on_disk.status, ChapterProgressStatus::Blocked);
        assert_eq!(
            on_disk.blocked_text.as_deref(),
            Some("执行器出错：模拟装配崩溃")
        );

        let aborted_signal = CancellationToken::new();
        aborted_signal.cancel();
        let aborted = record_chapter_execution_failure(RecordExecutionFailureOptions {
            game: "ff5".to_owned(),
            plan: &plan,
            prior: Some(&on_disk),
            progress_path: progress_path.clone(),
            signal: &aborted_signal,
            error: "ignored".to_owned(),
            abort_reason: Some("会话结束，中止章执行".to_owned()),
            now: Some(fixed_now),
            warn: None,
        })
        .await;
        assert_eq!(aborted.status, ChapterRunStatus::Aborted);
        assert_eq!(aborted.detail, "执行被打断：会话结束，中止章执行");
        assert!(aborted.blocked.is_none());
        assert!(aborted.resumed);
        assert_eq!(aborted.progress.status, ChapterProgressStatus::Aborted);
    }

    #[tokio::test]
    async fn live_failure_writes_state_and_agp_run_while_sim_failure_omits_state() {
        let (_dir, env) = make_deps_env("live-vs-sim-state");
        let data = load_game_data("ff5", &env).expect("fixture game data");
        let graph = load_flag_graph("ff5", &env).expect("fixture flag graph");
        let mut broken_plan = two_segment_plan();
        broken_plan.segments[0].stations = vec![PlanStation {
            index: 0,
            target: StationTarget::Map(ffpr_runner::MapReference {
                map_id: 9999,
                name: Some("不存在的地图".to_owned()),
            }),
            do_action: PlanStationAction::Move,
            why: None,
            choose: None,
            until: None,
            items: None,
            optional: None,
            book: None,
        }];
        broken_plan.segments.truncate(1);
        broken_plan.fallback.retries = 0;

        let cancel = CancellationToken::new();
        let opened = open_sim_game(OpenSimGameOptions {
            game: "ff5".to_owned(),
            data: Arc::clone(&data),
            graph: Some(graph.clone()),
            signal: Some(cancel.clone()),
            state: None,
            start: None,
            encounters: Some(0.0),
            milliseconds_per_cell: Some(0.0),
            seed: Some(1.0),
            env: Some(env.clone()),
        })
        .await
        .expect("open sim game");
        let shared_io: Arc<dyn ffpr_io::GameIO> = Arc::new(opened.io);

        // 1. Live mode with agp_run -> writes `agpRun` on every line AND `state` on failed
        //    `station.end` and `blocked`.
        let live_io = Arc::clone(&shared_io);
        let live_data = Arc::clone(&data);
        let live_graph = graph.clone();
        let live_res = super::run_chapter_execution_with_agp_run(
            ChapterExecutionOptions {
                game: "ff5".to_owned(),
                execute: ActiveExecuteMode::Live,
                plan: &broken_plan,
                progress: None,
                signal: &cancel,
                env: Some(env.clone()),
                progress_path: Some(
                    env.get("FFPR_DEPS")
                        .map(PathBuf::from)
                        .expect("deps")
                        .join("run/live-prog.json"),
                ),
                log_file: None,
                runtime: Some(Arc::new(move |_| {
                    let io = Arc::clone(&live_io);
                    let data = Arc::clone(&live_data);
                    let graph = live_graph.clone();
                    Box::pin(async move {
                        Ok(ChapterRuntime {
                            io,
                            data,
                            graph: Some(graph),
                            state: None,
                            bridge_link: None,
                        })
                    })
                })),
                assembly: None,
                before_station: None,
                from: None,
                on_event: None,
                now: None,
                warn: None,
            },
            Some("agp-live-run-99".to_owned()),
        )
        .await
        .expect("live failure run");
        assert_eq!(live_res.status, ChapterRunStatus::Blocked);
        let live_events = read_run_events(run_file("ff5", &env))
            .await
            .expect("read live run log");
        assert!(!live_events.is_empty());
        assert!(
            live_events
                .iter()
                .all(|event| event.agp_run.as_deref() == Some("agp-live-run-99"))
        );
        let live_end = live_events
            .iter()
            .find(|event| event.event_type == RunEventType::StationEnd)
            .expect("live station.end");
        assert!(
            live_end.state.is_some(),
            "live failed station.end must include state"
        );
        let live_blocked = live_events
            .iter()
            .find(|event| event.event_type == RunEventType::Blocked)
            .expect("live blocked");
        assert!(
            live_blocked.state.is_some(),
            "live blocked must include state"
        );

        // 2. Sim mode without agp_run -> omits both `agpRun` and `state`.
        let sim_io = Arc::clone(&shared_io);
        let sim_data = Arc::clone(&data);
        let sim_graph = graph;
        let sim_res = run_chapter_execution(ChapterExecutionOptions {
            game: "ff5".to_owned(),
            execute: ActiveExecuteMode::Sim,
            plan: &broken_plan,
            progress: None,
            signal: &cancel,
            env: Some(env.clone()),
            progress_path: Some(
                env.get("FFPR_DEPS")
                    .map(PathBuf::from)
                    .expect("deps")
                    .join("run/sim-prog.json"),
            ),
            log_file: None,
            runtime: Some(Arc::new(move |_| {
                let io = Arc::clone(&sim_io);
                let data = Arc::clone(&sim_data);
                let graph = sim_graph.clone();
                Box::pin(async move {
                    Ok(ChapterRuntime {
                        io,
                        data,
                        graph: Some(graph),
                        state: None,
                        bridge_link: None,
                    })
                })
            })),
            assembly: None,
            before_station: None,
            from: None,
            on_event: None,
            now: None,
            warn: None,
        })
        .await
        .expect("sim failure run");
        assert_eq!(sim_res.status, ChapterRunStatus::Blocked);
        let sim_events = read_run_events(preflight_run_file("ff5", &env))
            .await
            .expect("read sim log");
        assert!(!sim_events.is_empty());
        assert!(sim_events.iter().all(|event| event.agp_run.is_none()));
        assert!(sim_events.iter().all(|event| event.state.is_none()));
    }
}
