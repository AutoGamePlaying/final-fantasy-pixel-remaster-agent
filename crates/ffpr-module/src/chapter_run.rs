//! Developer subcommand `ffpr-module chapter-run` (`src/host/cli/chapter-run.ts`, task 47 / M6):
//!
//!   ffpr-module chapter-run <ffN> --sim --plan <v2.json>
//!   ffpr-module chapter-run <ffN> --sim --plan <v2.json> --resume
//!   ffpr-module chapter-run <ffN> --sim --plan <v2.json> --from 2:3 --abandon
//!
//! `--sim` uses `ffpr_io::sim` via `open_sim_game`. `--live` connects directly to the local
//! loopback bridge (`BridgeLink::load` + `LiveGameIO::new`); remote `machine.ts` / SSH /
//! `run-in-session` branches are not migrated (`docs/rust-plan.md` §1). The command never calls a
//! model: it prints the structured run summary and the chapter report.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use ffpr_data::shared::{Env, by_key};
use ffpr_data::{FlagGraph, GameData, load_flag_graph, load_game_data};
use ffpr_io::GameIO;
use ffpr_io::live::{BridgeLink, BridgeLoadOptions, LiveGameIO};
use ffpr_runner::{
    BuildChapterRunReportInput, ChapterOptions, ChapterPlan, ChapterProgress, ChapterRunStatus,
    ResumePosition, RunEvent, RunLogger, RunLoggerOptions, RunnerContextInput, SayFn,
    StationPolicy, build_chapter_run_report, chapter_progress_path, create_runner_context,
    execute_chapter, format_chapter_run_report, is_chapter_plan, parse_resume_position,
    read_chapter_progress, read_run_events, run_file, validate_chapter_plan,
};
use serde_json::Value;
use tokio::fs;
use tokio_util::sync::CancellationToken;

use crate::chapter_exec::{ChapterWarnFn, is_missing_script_error};
use crate::sim_io::{OpenSimGameOptions, SimStartPosition, open_sim_game};

/// Usage text matching `src/host/cli/chapter-run.ts`.
pub const CHAPTER_RUN_USAGE: &str = "用法：node src/host/cli/chapter-run.ts <ffN> (--sim|--live) --plan <v2.json> \
     [--resume] [--from 段:站] [--abandon] [--start 地图:x,y] [--deps <目录>]";

const MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;

/// Parsed arguments for the `chapter-run` developer subcommand.
#[derive(Debug, Clone, PartialEq)]
pub struct ChapterRunArguments {
    pub game: String,
    pub sim: bool,
    pub live: bool,
    pub plan: String,
    pub resume: bool,
    pub abandon: bool,
    pub from: Option<ResumePosition>,
    pub deps: Option<String>,
    pub start: Option<SimStartPosition>,
    pub encounters: Option<f64>,
    pub progress_path: Option<PathBuf>,
}

/// Final text output and terminal status produced by [`run_chapter_run`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChapterRunOutcome {
    pub status: ChapterRunStatus,
    pub detail: String,
    pub report_text: String,
}

fn is_js_whitespace(ch: char) -> bool {
    (ch.is_whitespace() && ch != '\u{0085}') || ch == '\u{FEFF}'
}

fn js_trim(input: &str) -> &str {
    input.trim_matches(is_js_whitespace)
}

fn value_after<'a>(argv: &'a [String], index: usize, name: &str) -> Result<&'a str, String> {
    let Some(value) = argv.get(index + 1) else {
        return Err(format!("{name} 必须跟一个值"));
    };
    if value.starts_with("--") {
        return Err(format!("{name} 必须跟一个值"));
    }
    Ok(value.as_str())
}

fn parse_start(text: &str) -> Result<SimStartPosition, String> {
    let trimmed = js_trim(text);
    let Some((map_raw, rest)) = trimmed.split_once(':') else {
        return Err(format!("--start 要写「地图:x,y」，收到「{text}」"));
    };
    let Some((x_raw, y_raw)) = rest.split_once(',') else {
        return Err(format!("--start 要写「地图:x,y」，收到「{text}」"));
    };
    let map_str = map_raw.trim_end_matches(is_js_whitespace);
    let x_str = js_trim(x_raw);
    let y_str = y_raw.trim_start_matches(is_js_whitespace);
    if map_str.is_empty()
        || x_str.is_empty()
        || y_str.is_empty()
        || !map_str.bytes().all(|b| b.is_ascii_digit())
        || !x_str.bytes().all(|b| b.is_ascii_digit())
        || !y_str.bytes().all(|b| b.is_ascii_digit())
    {
        return Err(format!("--start 要写「地图:x,y」，收到「{text}」"));
    }
    let Some(map_u64) = map_str.parse::<u64>().ok() else {
        return Err(format!("--start 的地图号要从 1 开始，收到「{text}」"));
    };
    if map_u64 == 0 || map_u64 > MAX_SAFE_INTEGER {
        return Err(format!("--start 的地图号要从 1 开始，收到「{text}」"));
    }
    let map_id = i64::try_from(map_u64)
        .map_err(|_| format!("--start 的地图号要从 1 开始，收到「{text}」"))?;
    let x = x_str
        .parse::<i64>()
        .map_err(|_| format!("--start 要写「地图:x,y」，收到「{text}」"))?;
    let y = y_str
        .parse::<i64>()
        .map_err(|_| format!("--start 要写「地图:x,y」，收到「{text}」"))?;
    Ok(SimStartPosition {
        map_id,
        cell: [x, y],
    })
}

fn parse_radix_f64(digits: &str, radix: u32) -> Option<f64> {
    if digits.is_empty() {
        return None;
    }
    let mut value = 0.0_f64;
    for ch in digits.chars() {
        let digit = ch.to_digit(radix)?;
        value = value * f64::from(radix) + f64::from(digit);
        if !value.is_finite() {
            return Some(f64::INFINITY);
        }
    }
    Some(value)
}

fn parse_js_number(raw: &str) -> Option<f64> {
    let text = js_trim(raw);
    if text.is_empty() {
        return Some(0.0);
    }
    match text {
        "Infinity" | "+Infinity" => return Some(f64::INFINITY),
        "-Infinity" => return Some(f64::NEG_INFINITY),
        _ => {}
    }
    if let Some(rest) = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
        return parse_radix_f64(rest, 16);
    }
    if let Some(rest) = text.strip_prefix("0b").or_else(|| text.strip_prefix("0B")) {
        return parse_radix_f64(rest, 2);
    }
    if let Some(rest) = text.strip_prefix("0o").or_else(|| text.strip_prefix("0O")) {
        return parse_radix_f64(rest, 8);
    }
    let bytes = text.as_bytes();
    let mut index = 0;
    if matches!(bytes.first(), Some(b'+') | Some(b'-')) {
        index += 1;
    }
    let mut digits_seen = false;
    while index < bytes.len() && bytes[index].is_ascii_digit() {
        digits_seen = true;
        index += 1;
    }
    if bytes.get(index) == Some(&b'.') {
        index += 1;
        while index < bytes.len() && bytes[index].is_ascii_digit() {
            digits_seen = true;
            index += 1;
        }
    }
    if !digits_seen {
        return None;
    }
    if matches!(bytes.get(index), Some(b'e') | Some(b'E')) {
        index += 1;
        if matches!(bytes.get(index), Some(b'+') | Some(b'-')) {
            index += 1;
        }
        let mut exp_digits = false;
        while index < bytes.len() && bytes[index].is_ascii_digit() {
            exp_digits = true;
            index += 1;
        }
        if !exp_digits {
            return None;
        }
    }
    if index != bytes.len() {
        return None;
    }
    text.parse::<f64>().ok()
}

/// Parses `chapter-run` arguments after the subcommand name, mirroring `parseChapterArguments`
/// in `src/host/cli/chapter-run.ts`.
pub fn parse_chapter_arguments(argv: &[String]) -> Result<ChapterRunArguments, String> {
    let Some(game) = argv.first() else {
        return Err(CHAPTER_RUN_USAGE.to_owned());
    };
    if game.starts_with("--") {
        return Err(CHAPTER_RUN_USAGE.to_owned());
    }
    by_key(game).map_err(|error| error.to_string())?;
    let mut sim = false;
    let mut live = false;
    let mut plan: Option<String> = None;
    let mut resume = false;
    let mut abandon = false;
    let mut from: Option<ResumePosition> = None;
    let mut deps: Option<String> = None;
    let mut start: Option<SimStartPosition> = None;
    let mut encounters: Option<f64> = None;
    let mut progress_path: Option<PathBuf> = None;

    let mut index = 1;
    while index < argv.len() {
        let argument = argv[index].as_str();
        if argument == "--sim" {
            sim = true;
        } else if argument == "--live" {
            live = true;
        } else if argument == "--resume" {
            resume = true;
        } else if argument == "--abandon" {
            abandon = true;
        } else if argument == "--plan" {
            plan = Some(value_after(argv, index, "--plan")?.to_owned());
            index += 1;
        } else if argument == "--from" {
            from = Some(
                parse_resume_position(value_after(argv, index, "--from")?)
                    .map_err(|error| error.to_string())?,
            );
            index += 1;
        } else if argument == "--deps" {
            deps = Some(value_after(argv, index, "--deps")?.to_owned());
            index += 1;
        } else if argument == "--start" {
            start = Some(parse_start(value_after(argv, index, "--start")?)?);
            index += 1;
        } else if argument == "--encounters" {
            let raw = value_after(argv, index, "--encounters")?;
            let parsed = parse_js_number(raw).unwrap_or(f64::NAN);
            if !parsed.is_finite() || parsed.fract() != 0.0 || parsed < 0.0 {
                return Err(format!("--encounters 要写 0 以上的整数，收到「{raw}」"));
            }
            encounters = Some(if parsed == 0.0 { 0.0 } else { parsed });
            index += 1;
        } else if argument == "--progress" {
            progress_path = Some(PathBuf::from(value_after(argv, index, "--progress")?));
            index += 1;
        } else {
            return Err(format!("不认识的参数「{argument}」"));
        }
        index += 1;
    }

    if sim == live {
        return Err("--sim 和 --live 必须且只能写一个".to_owned());
    }
    let Some(plan) = plan else {
        return Err("--plan 必须写一份 v2 章计划".to_owned());
    };
    Ok(ChapterRunArguments {
        game: game.clone(),
        sim,
        live,
        plan,
        resume,
        abandon,
        from,
        deps,
        start,
        encounters,
        progress_path,
    })
}

async fn read_plan(path: &Path, cancel: &CancellationToken) -> Result<ChapterPlan, String> {
    if cancel.is_cancelled() {
        return Err("操作已取消".to_owned());
    }
    let body = fs::read_to_string(path)
        .await
        .map_err(|error| format!("读不了章计划 {}：{error}", path.display()))?;
    let parsed: Value = serde_json::from_str(&body)
        .map_err(|error| format!("读不懂章计划 {}：{error}", path.display()))?;
    if !is_chapter_plan(&parsed) {
        let validation = validate_chapter_plan(&parsed);
        let joined = validation
            .problems
            .iter()
            .take(5)
            .cloned()
            .collect::<Vec<_>>()
            .join("；");
        let reason = if joined.is_empty() {
            "字段不对".to_owned()
        } else {
            joined
        };
        return Err(format!(
            "章计划 {} 不是 v2 章计划：{reason}",
            path.display()
        ));
    }
    serde_json::from_value(parsed)
        .map_err(|error| format!("章计划 {} 不是 v2 章计划：{error}", path.display()))
}

async fn load_graph(
    game: &str,
    env: &Env,
    cancel: &CancellationToken,
) -> Result<Option<FlagGraph>, String> {
    if cancel.is_cancelled() {
        return Err("操作已取消".to_owned());
    }
    let game = game.to_owned();
    let env = env.clone();
    let loaded = tokio::task::spawn_blocking(move || load_flag_graph(&game, &env))
        .await
        .map_err(|error| format!("装载旗标图任务失败：{error}"))?;
    match loaded {
        Ok(graph) => Ok(Some(graph)),
        Err(error) => {
            if cancel.is_cancelled() {
                return Err("操作已取消".to_owned());
            }
            if is_missing_script_error(&error) {
                Ok(None)
            } else {
                Err(error.to_string())
            }
        }
    }
}

async fn open_sim_cli_io(
    args: &ChapterRunArguments,
    env: &Env,
    cancel: &CancellationToken,
    data: Arc<GameData>,
    graph: Option<FlagGraph>,
    warn: &ChapterWarnFn,
) -> Result<Arc<dyn GameIO>, String> {
    if graph.is_none() {
        warn("离线假游戏读不到脚本图，剧情/首领站会在没有脚本事件时停下");
    }
    let opened = open_sim_game(OpenSimGameOptions {
        game: args.game.clone(),
        data,
        graph,
        signal: Some(cancel.clone()),
        state: None,
        start: args.start,
        encounters: args.encounters,
        milliseconds_per_cell: None,
        seed: None,
        env: Some(env.clone()),
    })
    .await
    .map_err(|error| error.to_string())?;
    Ok(Arc::new(opened.io))
}

async fn open_local_live_cli_io(
    game: &str,
    env: &Env,
    cancel: &CancellationToken,
) -> Result<(Arc<dyn GameIO>, Arc<BridgeLink>), String> {
    let link = BridgeLink::load(
        BridgeLoadOptions {
            game: Some(game.to_owned()),
            env: Some(env.clone()),
            ..BridgeLoadOptions::default()
        },
        cancel,
    )
    .await
    .map_err(|error| error.to_string())?;
    let link = Arc::new(link);
    let io = LiveGameIO::new(Arc::clone(&link), game).map_err(|error| error.to_string())?;
    Ok((Arc::new(io), link))
}

struct BridgeLinkGuard(Option<Arc<BridgeLink>>);

impl Drop for BridgeLinkGuard {
    fn drop(&mut self) {
        // 12-13 live: the run logged run.end but the process stayed alive for 25 minutes,
        // because the bridge's kept-open WebSockets were never closed.
        if let Some(link) = self.0.take() {
            link.close();
        }
    }
}

/// Runs `chapter-run` with arguments after the subcommand name.
pub async fn run_chapter_run(
    argv: &[String],
    base_env: &Env,
    cancel: &CancellationToken,
    say: Option<SayFn>,
    warn: Option<ChapterWarnFn>,
) -> Result<ChapterRunOutcome, String> {
    let args = parse_chapter_arguments(argv)?;
    let env = match &args.deps {
        Some(deps) => base_env.clone().with_var("FFPR_DEPS", deps.clone()),
        None => base_env.clone(),
    };
    let warn: ChapterWarnFn = warn.unwrap_or_else(|| Arc::new(|_| {}));
    let mut link_guard = BridgeLinkGuard(None);

    let plan = read_plan(Path::new(&args.plan), cancel).await?;
    if cancel.is_cancelled() {
        return Err("操作已取消".to_owned());
    }
    let data_game = args.game.clone();
    let data_env = env.clone();
    let data = tokio::task::spawn_blocking(move || load_game_data(&data_game, &data_env))
        .await
        .map_err(|error| format!("装载游戏数据任务失败：{error}"))?
        .map_err(|error| error.to_string())?;
    let graph = load_graph(&args.game, &env, cancel).await?;

    let io: Arc<dyn GameIO> = if args.sim {
        open_sim_cli_io(&args, &env, cancel, Arc::clone(&data), graph.clone(), &warn).await?
    } else {
        let (live_io, link) = open_local_live_cli_io(&args.game, &env, cancel).await?;
        link_guard.0 = Some(link);
        live_io
    };

    let progress_path = args
        .progress_path
        .clone()
        .unwrap_or_else(|| chapter_progress_path(&args.game, &env));

    let mut progress: Option<ChapterProgress> = None;
    if args.resume || args.from.is_some() || args.abandon {
        match read_chapter_progress(&args.game, Some(&progress_path), cancel).await {
            Ok(loaded) => progress = loaded,
            Err(error) => {
                if !args.abandon {
                    return Err(error.to_string());
                }
                warn(&format!("放弃旧进度时读到坏文件，按没有进度继续：{error}"));
            }
        }
    }
    if args.resume && progress.is_none() {
        return Err(format!(
            "没有可续跑的章进度 {}；先完整跑一次或去掉 --resume",
            chapter_progress_path(&args.game, &env).display()
        ));
    }

    let logger_warn = Arc::clone(&warn);
    let logger = RunLogger::new(RunLoggerOptions {
        game: args.game.clone(),
        file: Some(run_file(&args.game, &env)),
        env: Some(env.clone()),
        run: None,
        chapter: Some(plan.chapter),
        segment: None,
        section: None,
        now: None,
        warn: Some(Box::new(move |message: &str| logger_warn(message))),
    });

    let mut context_input = RunnerContextInput::new(io.as_ref(), &data, &logger);
    context_input.policy = Some(StationPolicy {
        retries: plan.fallback.retries,
        skip_optional: plan.fallback.skip_optional,
        retry_delay_ms: 500,
        heal_below_pct: plan.fallback.heal_below_pct,
    });
    context_input.chapter = Some(plan.chapter);
    context_input.graph = graph.as_ref();
    let context = create_runner_context(context_input);

    let result = execute_chapter(
        &context,
        &plan,
        progress.as_ref(),
        ChapterOptions {
            from: args.from,
            abandon: args.abandon,
            progress_path: Some(progress_path.clone()),
            say,
            ..ChapterOptions::default()
        },
        cancel,
    )
    .await
    .map_err(|error| error.to_string())?;
    logger.flush().await;

    let events: Vec<RunEvent> = read_run_events(run_file(&args.game, &env))
        .await
        .map_err(|error| error.to_string())?
        .into_iter()
        .filter(|event| event.run == logger.run())
        .collect();
    let saved = read_chapter_progress(&args.game, Some(&progress_path), cancel)
        .await
        .map_err(|error| error.to_string())?;
    let report = build_chapter_run_report(BuildChapterRunReportInput {
        game: &args.game,
        run: logger.run(),
        events: &events,
        plan: Some(&plan),
        progress: saved.as_ref(),
        chapter: None,
        chapter_events: None,
    });
    let report_text = format_chapter_run_report(&report);
    Ok(ChapterRunOutcome {
        status: result.status,
        detail: result.detail,
        report_text,
    })
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex, PoisonError};

    use ffpr_data::shared::Env;
    use ffpr_runner::{
        ChapterRunStatus, ResumePosition, chapter_progress_path, read_chapter_progress,
        read_run_events, run_file,
    };
    use tokio_util::sync::CancellationToken;

    use crate::sim_io::SimStartPosition;

    use super::{CHAPTER_RUN_USAGE, parse_chapter_arguments, run_chapter_run};

    fn args(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| (*item).to_owned()).collect()
    }

    fn repo_root() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
    }

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new(label: &str) -> Self {
            static COUNTER: AtomicUsize = AtomicUsize::new(0);
            let id = COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "ffpr-chapter-run-{label}-{}-{id}",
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

    #[test]
    fn parses_valid_and_invalid_chapter_run_arguments_like_ts() {
        let parsed = parse_chapter_arguments(&args(&[
            "ff5",
            "--sim",
            "--plan",
            "plan.json",
            "--resume",
            "--abandon",
            "--from",
            "2:3",
            "--deps",
            "/tmp/deps",
            "--start",
            "10:4,5",
            "--encounters",
            "0",
            "--progress",
            "/tmp/progress.json",
        ]))
        .expect("valid arguments");
        assert_eq!(parsed.game, "ff5");
        assert!(parsed.sim);
        assert!(!parsed.live);
        assert_eq!(parsed.plan, "plan.json");
        assert!(parsed.resume);
        assert!(parsed.abandon);
        assert_eq!(
            parsed.from,
            Some(ResumePosition {
                segment: 1,
                station: 2
            })
        );
        assert_eq!(parsed.deps.as_deref(), Some("/tmp/deps"));
        assert_eq!(
            parsed.start,
            Some(SimStartPosition {
                map_id: 10,
                cell: [4, 5]
            })
        );
        assert_eq!(parsed.encounters, Some(0.0));
        assert_eq!(
            parsed.progress_path,
            Some(PathBuf::from("/tmp/progress.json"))
        );

        assert_eq!(
            parse_chapter_arguments(&args(&[])).expect_err("empty"),
            CHAPTER_RUN_USAGE
        );
        assert_eq!(
            parse_chapter_arguments(&args(&["--sim"])).expect_err("flag first"),
            CHAPTER_RUN_USAGE
        );
        assert_eq!(
            parse_chapter_arguments(&args(&["ff5", "--plan", "p.json"])).expect_err("neither mode"),
            "--sim 和 --live 必须且只能写一个"
        );
        assert_eq!(
            parse_chapter_arguments(&args(&["ff5", "--sim", "--live", "--plan", "p.json"]))
                .expect_err("both modes"),
            "--sim 和 --live 必须且只能写一个"
        );
        assert_eq!(
            parse_chapter_arguments(&args(&["ff5", "--sim"])).expect_err("missing plan"),
            "--plan 必须写一份 v2 章计划"
        );
        assert_eq!(
            parse_chapter_arguments(&args(&[
                "ff5", "--sim", "--plan", "p.json", "--start", "0:1,2"
            ]))
            .expect_err("zero map"),
            "--start 的地图号要从 1 开始，收到「0:1,2」"
        );
        assert_eq!(
            parse_chapter_arguments(&args(&[
                "ff5", "--sim", "--plan", "p.json", "--start", "bad"
            ]))
            .expect_err("bad start"),
            "--start 要写「地图:x,y」，收到「bad」"
        );
        assert_eq!(
            parse_chapter_arguments(&args(&[
                "ff5",
                "--sim",
                "--plan",
                "p.json",
                "--encounters",
                "-1"
            ]))
            .expect_err("negative encounters"),
            "--encounters 要写 0 以上的整数，收到「-1」"
        );
        assert_eq!(
            parse_chapter_arguments(&args(&["ff5", "--sim", "--plan", "p.json", "--bogus"]))
                .expect_err("unknown arg"),
            "不认识的参数「--bogus」"
        );
    }

    #[tokio::test]
    async fn chapter_run_sim_executes_fixture_plan_writes_run_log_and_supports_resume() {
        let dir = TempDir::new("fixture");
        let fixture_deps = repo_root().join("test/fixtures/planner/gate/deps");
        copy_dir_recursive(&fixture_deps, &dir.path);
        let run_dir = dir.path.join("run");
        if run_dir.exists() {
            fs::remove_dir_all(&run_dir).expect("clear run dir");
        }
        let plan_path = repo_root().join("test/fixtures/host/cli/parity-chapter-plan.json");
        let deps_str = dir.path.to_string_lossy().into_owned();
        let plan_str = plan_path.to_string_lossy().into_owned();
        let env = Env::from_pairs([("FFPR_GAME_EXPORT", deps_str.clone())]);

        let lines: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let say_sink = Arc::clone(&lines);
        let cancel = CancellationToken::new();

        // --resume without existing progress errors with TS message.
        let resume_err = run_chapter_run(
            &args(&[
                "ff5", "--sim", "--plan", &plan_str, "--deps", &deps_str, "--resume",
            ]),
            &env,
            &cancel,
            None,
            None,
        )
        .await
        .expect_err("resume without progress must fail");
        assert!(resume_err.contains("没有可续跑的章进度"), "{resume_err}");

        // Full sim run succeeds and writes run-ff5.jsonl + chapter-progress-ff5.json.
        let outcome = run_chapter_run(
            &args(&["ff5", "--sim", "--plan", &plan_str, "--deps", &deps_str]),
            &env,
            &cancel,
            Some(Arc::new(move |line: &str| {
                say_sink
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .push(line.to_owned());
            })),
            None,
        )
        .await
        .expect("chapter-run sim succeeds");
        assert_eq!(outcome.status, ChapterRunStatus::Done, "{}", outcome.detail);
        assert!(
            outcome.report_text.contains("章 1"),
            "{}",
            outcome.report_text
        );

        let full_env = env.clone().with_var("FFPR_DEPS", deps_str.clone());
        let events = read_run_events(run_file("ff5", &full_env))
            .await
            .expect("read run log");
        assert!(!events.is_empty());
        let saved = read_chapter_progress(
            "ff5",
            Some(&chapter_progress_path("ff5", &full_env)),
            &cancel,
        )
        .await
        .expect("read progress")
        .expect("progress present");
        assert_eq!(saved.chapter, 1);

        // --resume on an already-finished chapter asks for --abandon, and --abandon re-runs cleanly.
        let already_done = run_chapter_run(
            &args(&[
                "ff5", "--sim", "--plan", &plan_str, "--deps", &deps_str, "--resume",
            ]),
            &env,
            &cancel,
            None,
            None,
        )
        .await
        .expect_err("resume on done chapter asks for --abandon");
        assert!(already_done.contains("--abandon"), "{already_done}");

        let rerun = run_chapter_run(
            &args(&[
                "ff5",
                "--sim",
                "--plan",
                &plan_str,
                "--deps",
                &deps_str,
                "--abandon",
            ]),
            &env,
            &cancel,
            None,
            None,
        )
        .await
        .expect("--abandon re-runs chapter");
        assert_eq!(rerun.status, ChapterRunStatus::Done);
    }
}
