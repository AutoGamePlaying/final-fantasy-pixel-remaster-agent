//! Parity dump for the `chapter-sim` layer (`docs/rust-plan.md` §3, R4): execute one whole
//! chapter on the fake game through [`run_chapter_execution`] (`execute=sim`) and output the
//! run log events, the final progress file, and the final fake-game state snapshot.
//!
//! Corresponds to TypeScript `src/host/cli/parity/chapter-sim.ts` and `support.ts`.
//!
//! Normalization:
//! - Log events omit `at`, `run` and `ms` (wall-clock timestamp, per-process run id, elapsed
//!   time). No other time-varying field appears in the run log.
//! - The runner's clock is pinned to [`PARITY_FIXED_NOW_ISO`], so progress `startedAt` /
//!   `updatedAt` / `finishedAt` are deterministic and included as stored on disk.
//! - Run-directory writes go to a temporary isolated deps tree; the caller's `.deps/` is only
//!   read (data, start state and previous-chapter end snapshots).

use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{anyhow, bail};
use ffpr_data::parity::canonical_json;
use ffpr_data::shared::{Env, deps_dir};
use ffpr_io::sim::GameState;
use ffpr_runner::{
    ChapterPlan, ResumePosition, RunEvent, chapter_progress_path, is_chapter_plan,
    read_chapter_progress, read_run_events, validate_chapter_plan,
};
use serde_json::{Map, Value};
use time::OffsetDateTime;
use tokio::fs;
use tokio_util::sync::CancellationToken;

use crate::chapter_exec::{
    ActiveExecuteMode, ChapterExecutionOptions, ChapterRuntimeFactory, chapter_run_log_file,
    open_sim_runtime, run_chapter_execution,
};
use crate::cli::{GameKey, ResumePosition as CliResumePosition};

/// Fixed timestamp injected by parity runs; matches `PARITY_FIXED_NOW_ISO` in TS `support.ts`.
pub const PARITY_FIXED_NOW_ISO: &str = "2000-01-01T00:00:00.000Z";

/// Unix timestamp in seconds corresponding to `2000-01-01T00:00:00.000Z`.
const PARITY_FIXED_NOW_UNIX_SECONDS: i64 = 946_684_800;

static ISOLATED_SEQ: AtomicU64 = AtomicU64::new(0);

/// Returns `2000-01-01T00:00:00.000Z` as an [`OffsetDateTime`].
pub fn parity_fixed_now() -> OffsetDateTime {
    // 946_684_800 is 2000-01-01T00:00:00Z, well inside `OffsetDateTime`'s supported range.
    OffsetDateTime::from_unix_timestamp(PARITY_FIXED_NOW_UNIX_SECONDS)
        .expect("fixed parity timestamp is valid")
}

/// Reads and validates a chapter plan JSON file, matching `readParityChapterPlan` in TS.
pub async fn read_parity_chapter_plan(path: &Path) -> anyhow::Result<ChapterPlan> {
    let body = fs::read_to_string(path)
        .await
        .map_err(|error| anyhow!("读不了章计划 {}：{error}", path.display()))?;
    let value: Value = serde_json::from_str(&body)
        .map_err(|error| anyhow!("读不懂章计划 {}：{error}", path.display()))?;
    if is_chapter_plan(&value) {
        return serde_json::from_value(value)
            .map_err(|error| anyhow!("章计划 {} 不是 v2 章计划：{error}", path.display()));
    }
    if !value.is_object() {
        bail!(
            "章计划 {} 不是 v2 章计划：章计划要是 JSON 对象",
            path.display()
        );
    }
    let validation = validate_chapter_plan(&value);
    let joined = validation
        .problems
        .iter()
        .take(5)
        .cloned()
        .collect::<Vec<_>>()
        .join("；");
    let detail = if joined.is_empty() {
        "字段不对".to_owned()
    } else {
        joined
    };
    bail!("章计划 {} 不是 v2 章计划：{detail}", path.display());
}

/// Isolated temporary `<deps>` directory whose `run/` stays separate from the caller's `.deps/`.
pub struct IsolatedDeps {
    pub env: Env,
    pub root_dir: PathBuf,
}

impl Drop for IsolatedDeps {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.root_dir);
    }
}

fn is_chapter_end_snapshot_name(name: &str) -> bool {
    let Some(rest) = name.strip_prefix("chapter-") else {
        return false;
    };
    let digit_len = rest.bytes().take_while(u8::is_ascii_digit).count();
    if digit_len == 0 {
        return false;
    }
    let Some(tail) = rest[digit_len..].strip_prefix("-end-") else {
        return false;
    };
    let Some(middle) = tail.strip_suffix(".json") else {
        return false;
    };
    !middle.contains(['\n', '\r', '\u{2028}', '\u{2029}'])
}

async fn list_directory_names(path: &Path) -> anyhow::Result<Vec<String>> {
    let mut entries = match fs::read_dir(path).await {
        Ok(entries) => entries,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => bail!("列不出目录 {}：{error}", path.display()),
    };
    let mut names = Vec::new();
    while let Some(entry) = entries
        .next_entry()
        .await
        .map_err(|error| anyhow!("列不出目录 {}：{error}", path.display()))?
    {
        if let Some(name) = entry.file_name().to_str() {
            names.push(name.to_owned());
        }
    }
    Ok(names)
}

#[cfg(unix)]
fn create_symlink(target: &Path, link: &Path) -> std::io::Result<()> {
    std::os::unix::fs::symlink(target, link)
}

#[cfg(windows)]
fn create_symlink(target: &Path, link: &Path) -> std::io::Result<()> {
    if target.is_dir() {
        std::os::windows::fs::symlink_dir(target, link)
    } else {
        std::os::windows::fs::symlink_file(target, link)
    }
}

/// Copies the shape of `<deps>` into a temporary directory, symlinking every entry except `run/`.
/// Previous chapter end snapshots (`run/chapter-<n>-end-<game>.json`) are symlinked read-only so
/// later chapters can start from them; progress, logs and the current end snapshot go to the
/// temporary run directory and never touch the caller's `.deps/`.
pub async fn isolate_run_dir(env: &Env) -> anyhow::Result<IsolatedDeps> {
    let raw_source = deps_dir(env);
    let source = if raw_source.is_absolute() {
        raw_source
    } else {
        std::env::current_dir()
            .map_err(|error| anyhow!("隔离对拍运行目录失败：{error}"))?
            .join(raw_source)
    };
    let pid = std::process::id();
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let seq = ISOLATED_SEQ.fetch_add(1, Ordering::Relaxed);
    let root_dir = std::env::temp_dir().join(format!("ffpr-parity-{pid}-{nanos}-{seq}"));
    fs::create_dir_all(&root_dir)
        .await
        .map_err(|error| anyhow!("隔离对拍运行目录失败：{error}"))?;

    let isolated = IsolatedDeps {
        env: env
            .clone()
            .with_var("FFPR_DEPS", root_dir.to_string_lossy().into_owned()),
        root_dir: root_dir.clone(),
    };

    let setup: anyhow::Result<()> = async {
        for name in list_directory_names(&source).await? {
            if name == "run" {
                continue;
            }
            create_symlink(&source.join(&name), &root_dir.join(&name))?;
        }
        let run_directory = root_dir.join("run");
        fs::create_dir_all(&run_directory).await?;
        let source_run = source.join("run");
        for name in list_directory_names(&source_run).await? {
            if !is_chapter_end_snapshot_name(&name) {
                continue;
            }
            create_symlink(&source_run.join(&name), &run_directory.join(&name))?;
        }
        Ok(())
    }
    .await;

    if let Err(error) = setup {
        drop(isolated);
        bail!("隔离对拍运行目录失败：{error}");
    }
    Ok(isolated)
}

fn strip_run_event(event: &RunEvent) -> anyhow::Result<Value> {
    // Round-trip through JSON text so `RawValue`-backed JS number formatting resolves cleanly.
    let raw = serde_json::to_string(event)?;
    let mut value: Value = serde_json::from_str(&raw)?;
    if let Some(obj) = value.as_object_mut() {
        obj.remove("at");
        obj.remove("run");
        obj.remove("ms");
    }
    Ok(value)
}

/// Runs the `chapter-sim` parity layer and returns the unformatted JSON payload `{ events,
/// progress, state }`.
pub async fn run_chapter_sim_layer(
    game: &str,
    plan_file: &Path,
    from: Option<ResumePosition>,
    env: &Env,
) -> anyhow::Result<Value> {
    let plan = read_parity_chapter_plan(plan_file).await?;
    let isolated = isolate_run_dir(env).await?;
    let final_state: Arc<Mutex<Option<GameState>>> = Arc::new(Mutex::new(None));

    let runtime_game = game.to_owned();
    let runtime_env = isolated.env.clone();
    let state_slot = Arc::clone(&final_state);
    let runtime: ChapterRuntimeFactory = Arc::new(move |ctx| {
        let game = runtime_game.clone();
        let env = runtime_env.clone();
        let chapter = ctx.plan.chapter;
        let signal = ctx.signal.clone();
        let slot = Arc::clone(&state_slot);
        Box::pin(async move {
            let assembled = open_sim_runtime(&game, chapter, &env, &signal).await?;
            let Some(state) = assembled.state.clone() else {
                bail!("第 {chapter} 章的假游戏起始状态不是 GameState");
            };
            *slot.lock().unwrap_or_else(PoisonError::into_inner) = Some(state);
            Ok(assembled)
        })
    });

    let progress_path = chapter_progress_path(game, &isolated.env);
    let log_file = chapter_run_log_file(game, ActiveExecuteMode::Sim, &isolated.env);
    let cancel = CancellationToken::new();
    let result = run_chapter_execution(ChapterExecutionOptions {
        game: game.to_owned(),
        execute: ActiveExecuteMode::Sim,
        plan: &plan,
        progress: None,
        signal: &cancel,
        env: Some(isolated.env.clone()),
        progress_path: Some(progress_path.clone()),
        log_file: Some(log_file.clone()),
        runtime: Some(runtime),
        assembly: None,
        before_station: None,
        from,
        on_event: None,
        now: Some(Arc::new(parity_fixed_now)),
        warn: None,
    })
    .await?;

    let raw_events = read_run_events(&log_file)
        .await
        .map_err(|error| anyhow!(error.to_string()))?;
    let mut events = Vec::with_capacity(raw_events.len());
    for event in &raw_events {
        events.push(strip_run_event(event)?);
    }

    let progress = read_chapter_progress(game, Some(&progress_path), &cancel)
        .await
        .map_err(|error| anyhow!(error.to_string()))?;
    let Some(progress) = progress else {
        bail!("章执行结束却没写出进度文件：{}", progress_path.display());
    };
    let captured_state = final_state
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone();
    let Some(final_state) = captured_state else {
        bail!("章执行没有装配假游戏状态");
    };
    if result.progress.status != progress.status {
        bail!(
            "章进度文件状态「{}」和返回结果「{}」不一致",
            progress.status.as_str(),
            result.progress.status.as_str()
        );
    }

    let mut payload = Map::new();
    payload.insert("events".to_owned(), Value::Array(events));
    payload.insert("progress".to_owned(), serde_json::to_value(&progress)?);
    payload.insert(
        "state".to_owned(),
        serde_json::to_value(final_state.snapshot())?,
    );
    Ok(Value::Object(payload))
}

/// Dumps one `chapter-sim` layer result as canonical parity JSON.
pub async fn parity_dump_chapter_sim(
    game: GameKey,
    plan_file: &Path,
    from: Option<CliResumePosition>,
    env: &Env,
) -> anyhow::Result<String> {
    let runner_from = from.map(|pos| ResumePosition {
        segment: pos.segment,
        station: pos.station,
    });
    let payload = run_chapter_sim_layer(game.as_str(), plan_file, runner_from, env).await?;
    Ok(canonical_json(&payload))
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use ffpr_data::shared::Env;
    use serde_json::Value;

    use crate::cli::{CliCommand, GameKey, ParityDumpCommand, ResumePosition, parse_cli_args};

    use super::parity_dump_chapter_sim;

    fn repo_root() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
    }

    #[tokio::test]
    async fn chapter_sim_parity_layer_runs_fixture_chapter_deterministically_without_time_fields() {
        let root = repo_root();
        let fixture_deps = root.join("test/fixtures/planner/gate/deps");
        let plan = root.join("test/fixtures/host/cli/parity-chapter-plan.json");

        assert_eq!(
            parse_cli_args([
                "parity-dump",
                "chapter-sim",
                "ff5",
                plan.to_string_lossy().as_ref(),
                "--from",
                "1:1",
            ]),
            Ok(CliCommand::ParityDump(ParityDumpCommand::ChapterSim {
                game: GameKey::Ff5,
                plan_file: plan.clone(),
                from: Some(ResumePosition {
                    segment: 0,
                    station: 0,
                }),
            }))
        );

        let env = Env::from_pairs([
            ("FFPR_DEPS", fixture_deps.to_string_lossy().into_owned()),
            (
                "FFPR_GAME_EXPORT",
                fixture_deps.to_string_lossy().into_owned(),
            ),
        ]);

        let first = parity_dump_chapter_sim(GameKey::Ff5, &plan, None, &env)
            .await
            .expect("first chapter-sim dump");
        let second = parity_dump_chapter_sim(GameKey::Ff5, &plan, None, &env)
            .await
            .expect("second chapter-sim dump");
        assert_eq!(first, second);

        let parsed: Value = serde_json::from_str(&first).expect("valid JSON");
        let events = parsed["events"].as_array().expect("events array");
        assert!(!events.is_empty());
        for event in events {
            let obj = event.as_object().expect("event object");
            assert!(!obj.contains_key("at"));
            assert!(!obj.contains_key("run"));
            assert!(!obj.contains_key("ms"));
        }
        assert!(events.iter().any(|event| event["type"] == "run.start"));
        let end = events
            .iter()
            .find(|event| event["type"] == "run.end")
            .expect("run.end present");
        assert_eq!(end["status"], "done", "{end}");
        assert_eq!(parsed["progress"]["chapter"], 1);
        assert_eq!(parsed["progress"]["status"], "done");
        assert_eq!(
            parsed["progress"]["segments"][0]["stations"][0]["status"],
            "done"
        );
        assert_eq!(parsed["state"]["position"]["mapId"], 501);
    }
}
