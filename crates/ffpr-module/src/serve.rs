//! Shared AGP stdio serve entry point and large-stack runtime bootstrap.
//!
//! Used by both `ffpr-module` and `ffpr-agent module <args>` so the two binaries share the exact
//! same 64 MiB thread/runtime stack setup, secret-redacted stderr logging, shutdown-signal
//! handling, and JSON-RPC serve loop.

use std::env;
use std::future::Future;
use std::io::{self, Write as _};
use std::path::Path;
use std::process::ExitCode;
use std::sync::Arc;

use agp_game::serve;
use anyhow::Context;
use ffpr_data::shared::Env;
use ffpr_runner::{
    ChapterProgress, ChapterProgressStatus, ChapterStationStatus, chapter_progress_path,
    read_chapter_progress,
};
use tokio_util::sync::CancellationToken;

use crate::agp_module::{FfprModule, FfprModuleOptions};
use crate::cli::{CliCommand, SERVE_USAGE, ServeArgs, parse_cli_args};
use crate::planning::next_chapter_number;

/// 12-15 R4 agp run: the debug build overflowed the default 2 MiB tokio thread stack while the
/// pre-run drove a whole chapter on a blocking-pool thread (deeply nested async state machines;
/// the same plan passed on the 8 MiB main thread). Worker and blocking-pool threads get a larger
/// stack; it is reserved address space, committed only as it is used.
pub const RUNTIME_THREAD_STACK_BYTES: usize = 64 * 1024 * 1024;

/// Builds a multi-threaded Tokio runtime whose worker and blocking-pool threads each reserve
/// [`RUNTIME_THREAD_STACK_BYTES`] (64 MiB) of stack space.
pub fn build_large_stack_runtime() -> io::Result<tokio::runtime::Runtime> {
    tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .thread_stack_size(RUNTIME_THREAD_STACK_BYTES)
        .build()
}

/// Runs a synchronous top-level closure on a dedicated thread with [`RUNTIME_THREAD_STACK_BYTES`]
/// (64 MiB) of stack space.
///
/// Windows gives the main thread only 1 MiB of stack (Linux 8 MiB), so top-level entry points run
/// on their own thread with the same stack size as the Tokio runtime threads.
pub fn spawn_large_stack_thread<F>(thread_name: &str, f: F) -> ExitCode
where
    F: FnOnce() -> ExitCode + Send + 'static,
{
    let label = thread_name.to_owned();
    let spawned = std::thread::Builder::new()
        .name(label.clone())
        .stack_size(RUNTIME_THREAD_STACK_BYTES)
        .spawn(f);
    match spawned {
        // A panic has already been reported by the panic hook.
        Ok(handle) => handle.join().unwrap_or(ExitCode::FAILURE),
        Err(error) => {
            let _ = writeln!(io::stderr(), "[{label}] 启动主线程失败：{error}");
            ExitCode::FAILURE
        }
    }
}

/// Runs an async top-level entry point on a 64 MiB dedicated thread and a 64 MiB multi-threaded
/// Tokio runtime.
pub fn run_on_large_stack<F, Fut>(thread_name: &str, f: F) -> ExitCode
where
    F: FnOnce() -> Fut + Send + 'static,
    Fut: Future<Output = ExitCode>,
{
    let label = thread_name.to_owned();
    spawn_large_stack_thread(thread_name, move || match build_large_stack_runtime() {
        Ok(runtime) => runtime.block_on(f()),
        Err(error) => {
            let _ = writeln!(io::stderr(), "[{label}] 启动 tokio 运行时失败：{error}");
            ExitCode::FAILURE
        }
    })
}

/// Parses serve-mode CLI arguments (rejecting `parity-dump`) and serves the FFPR AGP game module
/// over stdio, printing Chinese diagnostics to stderr on error.
pub async fn serve_main(args: Vec<String>) -> ExitCode {
    match run_serve_args(args).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            let _ = writeln!(io::stderr(), "[ffpr-module] {error:#}");
            ExitCode::FAILURE
        }
    }
}

async fn run_serve_args(args: Vec<String>) -> anyhow::Result<()> {
    if args.first().map(String::as_str) == Some("parity-dump") {
        anyhow::bail!("不认识的参数「parity-dump」；{SERVE_USAGE}");
    }
    let command = parse_cli_args(args).map_err(|message| anyhow::anyhow!(message))?;
    match command {
        CliCommand::Help(usage) => {
            let _ = writeln!(io::stderr(), "[ffpr-module] {usage}");
            Ok(())
        }
        CliCommand::Serve(serve_args) => run_serve(serve_args).await,
        CliCommand::ParityDump(_) => {
            anyhow::bail!("不认识的参数「parity-dump」；{SERVE_USAGE}")
        }
    }
}

/// Runs the AGP JSON-RPC stdio server for parsed [`ServeArgs`], handling shutdown signals and
/// disposing of the module before returning.
pub async fn run_serve(args: ServeArgs) -> anyhow::Result<()> {
    let secrets = collect_env_secrets();
    let log = Arc::new(move |message: &str| {
        let redacted = redact_secrets(message, &secrets);
        let _ = writeln!(io::stderr(), "[ffpr-module] {redacted}");
    });
    let mut options = FfprModuleOptions::new(args.game, args.execute);
    options.deps = args.deps;
    options.from = args.from;
    options.log = Some(log);
    let module = FfprModule::with_options(options);
    let cancel = CancellationToken::new();
    let signal_cancel = cancel.clone();
    let signal_task = tokio::spawn(async move {
        wait_for_shutdown_signal(signal_cancel).await;
    });
    let serve_result = serve(
        module.clone(),
        tokio::io::stdin(),
        tokio::io::stdout(),
        cancel,
    )
    .await;
    signal_task.abort();
    module.dispose().await;
    serve_result.context("运行 AGP 游戏模块失败")?;
    Ok(())
}

/// Waits for Ctrl+C (and SIGTERM on Unix) and cancels `signal_cancel`.
pub async fn wait_for_shutdown_signal(signal_cancel: CancellationToken) {
    #[cfg(unix)]
    {
        let mut sigterm =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()).ok();
        tokio::select! {
            _ = tokio::signal::ctrl_c() => {
                signal_cancel.cancel();
            }
            _ = async {
                if let Some(stream) = sigterm.as_mut() {
                    stream.recv().await;
                } else {
                    std::future::pending::<()>().await;
                }
            } => {
                signal_cancel.cancel();
            }
        }
    }
    #[cfg(not(unix))]
    {
        // 12-16: `ffpr-agent.exe` uses `#![windows_subsystem = "windows"]`, so spawned module
        // subprocesses have no console and `ctrl_c()` can fail immediately instead of waiting.
        // Only cancel on an actual Ctrl+C (`Ok(())`); on `Err(_)`, stay pending until stdio EOF
        // or task abort ends the server.
        match tokio::signal::ctrl_c().await {
            Ok(()) => signal_cancel.cancel(),
            Err(_) => std::future::pending::<()>().await,
        }
    }
}

fn collect_env_secrets() -> Vec<String> {
    let mut secrets: Vec<String> = env::vars()
        .filter(|(key, value)| {
            !value.is_empty() && {
                let upper = key.to_ascii_uppercase();
                upper.contains("KEY")
                    || upper.contains("TOKEN")
                    || upper.contains("SECRET")
                    || upper.contains("PASSWORD")
            }
        })
        .map(|(_, value)| value)
        .collect();
    secrets.sort_by_key(|item| std::cmp::Reverse(item.len()));
    secrets.dedup();
    secrets
}

fn redact_secrets(message: &str, secrets: &[String]) -> String {
    let mut out = message.to_owned();
    for secret in secrets {
        if out.contains(secret.as_str()) {
            out = out.replace(secret.as_str(), "[REDACTED]");
        }
    }
    out
}

/// Offline snapshot of current chapter progress derived from `<deps>/run/chapter-progress-<game>.json`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChapterProgressSnapshot {
    /// Current chapter to plan or continue executing, or `None` once chapter 23 is completed.
    pub next_chapter: Option<i64>,
    /// Number of finished stations (`done` or `skipped`) in the current in-progress chapter.
    /// Zero before any progress file exists or immediately after a chapter finishes (`Done`).
    pub completed_stations: usize,
}

impl ChapterProgressSnapshot {
    /// Derives a [`ChapterProgressSnapshot`] from an optional [`ChapterProgress`] record using
    /// [`crate::planning::next_chapter_number`].
    ///
    /// Note: passes `end_chapter = None` so a sim preflight snapshot (`chapter-23-end-<game>.json`)
    /// written before live execution finishes chapter 23 never falsely marks the live game complete.
    pub fn from_progress(progress: Option<&ChapterProgress>) -> Self {
        let next_chapter = next_chapter_number(progress, None);
        let completed_stations = match progress {
            Some(record) if record.status != ChapterProgressStatus::Done => record
                .segments
                .iter()
                .flat_map(|segment| segment.stations.iter())
                .filter(|station| {
                    matches!(
                        station.status,
                        ChapterStationStatus::Done | ChapterStationStatus::Skipped
                    )
                })
                .count(),
            _ => 0,
        };
        Self {
            next_chapter,
            completed_stations,
        }
    }

    /// Returns `true` when chapter 23 is finished and no next chapter exists.
    pub const fn is_game_completed(self) -> bool {
        self.next_chapter.is_none()
    }

    /// Returns `true` when `self` advanced beyond `before`: either the chapter number moved
    /// forward (including finishing chapter 23), or completed stations increased in the same chapter.
    pub const fn advanced_from(self, before: Self) -> bool {
        match (before.next_chapter, self.next_chapter) {
            (Some(_), None) => true,
            (None, _) => false,
            (Some(prev_ch), Some(curr_ch)) => {
                curr_ch > prev_ch
                    || (curr_ch == prev_ch && self.completed_stations > before.completed_stations)
            }
        }
    }
}

/// Reads `<deps_dir>/run/chapter-progress-<game>.json` via `ffpr_runner::read_chapter_progress`
/// and computes the current [`ChapterProgressSnapshot`].
pub async fn read_chapter_progress_snapshot(
    game: &str,
    deps_dir: &Path,
    cancel: &CancellationToken,
) -> anyhow::Result<ChapterProgressSnapshot> {
    let env = Env::from_pairs([("FFPR_DEPS", deps_dir.to_string_lossy().into_owned())]);
    let path = chapter_progress_path(game, &env);
    let progress = read_chapter_progress(game, Some(&path), cancel)
        .await
        .map_err(|error| anyhow::anyhow!("读取章进度文件 `{}` 失败：{error}", path.display()))?;
    Ok(ChapterProgressSnapshot::from_progress(progress.as_ref()))
}
