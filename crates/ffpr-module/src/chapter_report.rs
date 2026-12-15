//! Developer subcommand `ffpr-module chapter-report` (`src/host/cli/chapter-report.ts`):
//! dump one chapter run's summary from `run-<game>.jsonl`, the plan and the progress file.
//!
//! Arguments, defaulting, Chinese error messages and printed output follow the TypeScript CLI.
//! The report itself is built by [`ffpr_runner::report`].

use ffpr_data::shared::{Env, format_js_number};
use ffpr_runner::log::{RunEvent, read_run_events, run_file};
use ffpr_runner::report::{
    BuildChapterRunReportInput, build_chapter_run_report, format_chapter_run_report,
    load_chapter_report_context,
};

/// Usage line printed for `--help` / `-h`.
pub const CHAPTER_REPORT_USAGE: &str =
    "node src/host/cli/chapter-report.ts [--run <id>|--last] [--chapter N] [--game ff5] [--json]";

/// Parsed options of the `chapter-report` subcommand.
#[derive(Debug, Clone, PartialEq)]
struct ChapterReportOptions {
    game: String,
    deps: Option<String>,
    requested_run: Option<String>,
    chapter: Option<f64>,
    json: bool,
}

fn is_js_whitespace(ch: char) -> bool {
    ch.is_whitespace() || ch == '\u{FEFF}'
}

fn js_trim(input: &str) -> &str {
    input.trim_matches(is_js_whitespace)
}

/// Imitates `Number(value)` for the CLI's `numberArg` conversion.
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
        let mut exponent_digits = false;
        while index < bytes.len() && bytes[index].is_ascii_digit() {
            exponent_digits = true;
            index += 1;
        }
        if !exponent_digits {
            return None;
        }
    }
    if index != bytes.len() {
        return None;
    }
    text.parse::<f64>().ok()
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

/// Mirrors `arg(args, name)` in `chapter-report.ts`.
fn arg(args: &[String], name: &str) -> Option<String> {
    let index = args.iter().position(|item| item == name)?;
    args.get(index + 1).cloned()
}

fn number_arg(args: &[String], name: &str) -> Result<Option<f64>, String> {
    let Some(value) = arg(args, name) else {
        return Ok(None);
    };
    let parsed = parse_js_number(&value).unwrap_or(f64::NAN);
    if !parsed.is_finite() || parsed.fract() != 0.0 || parsed <= 0.0 {
        return Err(format!("{name} 要写正整数，收到「{value}」"));
    }
    Ok(Some(parsed))
}

fn parse_options(args: &[String]) -> Result<ChapterReportOptions, String> {
    let game = arg(args, "--game")
        .unwrap_or_else(|| "ff5".to_owned())
        .to_lowercase();
    if !matches!(game.as_str(), "ff1" | "ff2" | "ff3" | "ff4" | "ff5" | "ff6") {
        return Err(format!("--game 要写 ff1–ff6，收到「{game}」"));
    }
    let deps = arg(args, "--deps");
    let requested_run = arg(args, "--run");
    let last = args.iter().any(|item| item == "--last");
    let chapter = number_arg(args, "--chapter")?;
    if requested_run.is_some() && last {
        return Err("--run 和 --last 只能写一个".to_owned());
    }
    let json = args.iter().any(|item| item == "--json");
    Ok(ChapterReportOptions {
        game,
        deps,
        requested_run,
        chapter,
        json,
    })
}

fn unique_recent_runs(events: &[RunEvent]) -> String {
    let mut runs: Vec<String> = Vec::new();
    for event in events {
        if !runs.iter().any(|run| run == &event.run) {
            runs.push(event.run.clone());
        }
    }
    runs.into_iter()
        .rev()
        .take(5)
        .collect::<Vec<_>>()
        .into_iter()
        .rev()
        .collect::<Vec<_>>()
        .join("、")
}

/// Runs `chapter-report` with arguments after the subcommand name and returns the exact text to
/// print (without the trailing newline added by the CLI).
pub async fn run(args: &[String], base_env: &Env) -> Result<String, String> {
    if args.iter().any(|item| item == "--help" || item == "-h") {
        return Ok(CHAPTER_REPORT_USAGE.to_owned());
    }
    let options = parse_options(args)?;
    let env = match &options.deps {
        Some(deps) => base_env.clone().with_var("FFPR_DEPS", deps.clone()),
        None => base_env.clone(),
    };

    let file = run_file(&options.game, &env);
    let all = read_run_events(&file)
        .await
        .map_err(|error| error.to_string())?;
    if all.is_empty() {
        return Err(format!(
            "没有执行日志 {}（先执行一章，再来看汇总）",
            file.display()
        ));
    }

    let candidates: Vec<RunEvent> = match options.chapter {
        None => all.clone(),
        Some(filter) => all
            .iter()
            .filter(|event| {
                event
                    .chapter
                    .is_some_and(|chapter| chapter as f64 == filter)
            })
            .cloned()
            .collect(),
    };
    if candidates.is_empty() {
        let shown = options
            .chapter
            .map(format_js_number)
            .unwrap_or_else(|| "?".to_owned());
        return Err(format!("执行日志里没有第 {shown} 章的记录"));
    }

    let run = match options.requested_run.clone() {
        Some(run) => run,
        None => candidates
            .last()
            .map(|event| event.run.clone())
            .ok_or_else(|| "执行日志里没有可用的 run id".to_owned())?,
    };
    let mut events: Vec<RunEvent> = candidates
        .into_iter()
        .filter(|event| event.run == run)
        .collect();
    if events.is_empty() {
        let recent = unique_recent_runs(&all);
        return Err(format!("找不到 run「{run}」；最近的 run:{recent}"));
    }
    let chapter: Option<i64> = match options.chapter {
        Some(filter) => Some(filter as i64),
        None => events.iter().find_map(|event| event.chapter),
    };
    if let Some(chapter) = chapter {
        events.retain(|event| event.chapter == Some(chapter));
    }
    let chapter_events: Vec<RunEvent> = match chapter {
        None => events.clone(),
        Some(chapter) => all
            .iter()
            .filter(|event| event.chapter == Some(chapter))
            .cloned()
            .collect(),
    };

    let context = load_chapter_report_context(&options.game, chapter, &env)
        .await
        .map_err(|error| error.to_string())?;
    let report = build_chapter_run_report(BuildChapterRunReportInput {
        game: &options.game,
        run: &run,
        events: &events,
        plan: context.plan.as_ref(),
        progress: context.progress.as_ref(),
        chapter,
        chapter_events: Some(&chapter_events),
    });
    if options.json {
        serde_json::to_string_pretty(&report).map_err(|error| error.to_string())
    } else {
        Ok(format_chapter_run_report(&report))
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::process::Command;
    use std::sync::atomic::{AtomicU64, Ordering};

    use ffpr_data::shared::Env;
    use serde_json::Value;

    use super::{CHAPTER_REPORT_USAGE, parse_js_number, parse_options, run};

    static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new(label: &str) -> Self {
            let id = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "ffpr-chapter-report-{label}-{}-{id}",
                std::process::id()
            ));
            fs::create_dir_all(&path).expect("create temp test directory");
            Self { path }
        }

        fn path(&self) -> &Path {
            &self.path
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn repo_root() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
    }

    fn args(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| (*item).to_owned()).collect()
    }

    const SAMPLE_EVENTS: &str = concat!(
        "{\"at\":\"2026-11-12T10:00:00.000Z\",\"run\":\"r1\",\"chapter\":2,\"segment\":0,\"section\":\"第一节\",\"station\":null,\"type\":\"run.start\",\"note\":\"跑完第二章\"}\n",
        "{\"at\":\"2026-11-12T10:00:00.000Z\",\"run\":\"r1\",\"chapter\":2,\"segment\":0,\"section\":\"第一节\",\"station\":null,\"type\":\"segment.start\"}\n",
        "{\"at\":\"2026-11-12T10:00:00.000Z\",\"run\":\"r1\",\"chapter\":2,\"segment\":0,\"section\":\"第一节\",\"station\":0,\"type\":\"station.start\",\"do\":\"open\",\"to\":\"10:2,2\",\"attempt\":1}\n",
        "{\"at\":\"2026-11-12T10:00:00.000Z\",\"run\":\"r1\",\"chapter\":2,\"segment\":0,\"section\":\"第一节\",\"station\":0,\"type\":\"station.end\",\"do\":\"open\",\"to\":\"10:2,2\",\"result\":\"done\",\"note\":\"开了帐篷\",\"evidence\":[\"对话/剧情\"],\"ms\":1200,\"attempt\":1}\n",
        "{\"at\":\"2026-11-12T10:00:00.000Z\",\"run\":\"r1\",\"chapter\":2,\"segment\":0,\"section\":\"第一节\",\"station\":0,\"type\":\"chest\",\"map\":10,\"cell\":[2,2],\"item\":\"帐篷\",\"opened\":true,\"result\":\"done\"}\n",
        "{\"at\":\"2026-11-12T10:00:00.000Z\",\"run\":\"r1\",\"chapter\":2,\"segment\":0,\"section\":\"第一节\",\"station\":1,\"type\":\"station.start\",\"do\":\"move\",\"to\":\"10:3,3\",\"attempt\":1}\n",
        "{\"at\":\"2026-11-12T10:00:00.000Z\",\"run\":\"r1\",\"chapter\":2,\"segment\":0,\"section\":\"第一节\",\"station\":1,\"type\":\"station.end\",\"do\":\"move\",\"to\":\"10:3,3\",\"result\":\"done\",\"note\":\"走到了\",\"ms\":900,\"attempt\":1}\n",
        "{\"at\":\"2026-11-12T10:00:00.000Z\",\"run\":\"r1\",\"chapter\":2,\"segment\":0,\"section\":\"第一节\",\"station\":2,\"type\":\"battle\",\"kind\":\"boss\",\"enemies\":[\"风之水晶\"],\"won\":true,\"ms\":5000}\n",
        "{\"at\":\"2026-11-12T10:00:00.000Z\",\"run\":\"r1\",\"chapter\":2,\"segment\":0,\"section\":\"第一节\",\"station\":null,\"type\":\"level\",\"member\":\"巴兹\",\"fromLevel\":10,\"toLevel\":11}\n",
        "{\"at\":\"2026-11-12T10:00:00.000Z\",\"run\":\"r1\",\"chapter\":2,\"segment\":0,\"section\":\"第一节\",\"station\":1,\"type\":\"heal\",\"beforeHp\":20,\"afterHp\":100,\"used\":\"恢复药\"}\n",
        "{\"at\":\"2026-11-12T10:00:00.000Z\",\"run\":\"r1\",\"chapter\":2,\"segment\":0,\"section\":\"第一节\",\"station\":null,\"type\":\"segment.end\",\"status\":\"done\",\"ms\":8000}\n",
        "{\"at\":\"2026-11-12T10:00:00.000Z\",\"run\":\"r1\",\"chapter\":2,\"segment\":1,\"section\":\"第二节\",\"station\":null,\"type\":\"segment.start\"}\n",
        "{\"at\":\"2026-11-12T10:00:00.000Z\",\"run\":\"r1\",\"chapter\":2,\"segment\":1,\"section\":\"第二节\",\"station\":null,\"type\":\"resume\",\"from\":0,\"skipped\":[2],\"note\":\"续跑\"}\n",
        "{\"at\":\"2026-11-12T10:00:00.000Z\",\"run\":\"r1\",\"chapter\":2,\"segment\":1,\"section\":\"第二节\",\"station\":0,\"type\":\"station.start\",\"do\":\"open\",\"to\":\"11:4,4\",\"attempt\":1}\n",
        "{\"at\":\"2026-11-12T10:00:00.000Z\",\"run\":\"r1\",\"chapter\":2,\"segment\":1,\"section\":\"第二节\",\"station\":0,\"type\":\"station.end\",\"do\":\"open\",\"to\":\"11:4,4\",\"result\":\"skipped\",\"note\":\"走不到 (4,4)\",\"reason\":\"走不到 (4,4)\",\"ms\":800,\"attempt\":1}\n",
        "{\"at\":\"2026-11-12T10:00:00.000Z\",\"run\":\"r1\",\"chapter\":2,\"segment\":1,\"section\":\"第二节\",\"station\":0,\"type\":\"chest\",\"map\":11,\"cell\":[4,4],\"item\":\"眼药\",\"opened\":false,\"result\":\"skipped\",\"reason\":\"走不到 (4,4)\"}\n",
        "{\"at\":\"2026-11-12T10:00:00.000Z\",\"run\":\"r1\",\"chapter\":2,\"segment\":1,\"section\":\"第二节\",\"station\":0,\"type\":\"fallback\",\"kind\":\"skip\",\"reason\":\"始终到不了，按兜底跳过:走不到 (4,4)\"}\n",
        "{\"at\":\"2026-11-12T10:00:00.000Z\",\"run\":\"r1\",\"chapter\":2,\"segment\":1,\"section\":\"第二节\",\"station\":1,\"type\":\"station.start\",\"do\":\"move\",\"to\":\"11:5,5\",\"attempt\":1}\n",
        "{\"at\":\"2026-11-12T10:00:00.000Z\",\"run\":\"r1\",\"chapter\":2,\"segment\":1,\"section\":\"第二节\",\"station\":1,\"type\":\"station.end\",\"do\":\"move\",\"to\":\"11:5,5\",\"result\":\"failed\",\"note\":\"走不到地图 11\",\"reason\":\"走不到地图 11\",\"ms\":1500,\"attempt\":1}\n",
        "{\"at\":\"2026-11-12T10:00:00.000Z\",\"run\":\"r1\",\"chapter\":2,\"segment\":1,\"section\":\"第二节\",\"station\":1,\"type\":\"fallback\",\"kind\":\"retry\",\"reason\":\"换新路线重试 1/1\"}\n",
        "{\"at\":\"2026-11-12T10:00:00.000Z\",\"run\":\"r1\",\"chapter\":2,\"segment\":1,\"section\":\"第二节\",\"station\":1,\"type\":\"blocked\",\"reason\":\"等待修复：第 2 节第 2 站：走不到地图 11\"}\n",
        "{\"at\":\"2026-11-12T10:00:00.000Z\",\"run\":\"r1\",\"chapter\":2,\"segment\":1,\"section\":\"第二节\",\"station\":1,\"type\":\"run.end\",\"status\":\"exception\",\"ms\":180000,\"fallbacks\":2,\"modelCalls\":0,\"battles\":1,\"note\":\"走不到地图 11\"}\n",
    );

    fn write_sample_deps(dir: &TempDir) {
        let run_dir = dir.path().join("run");
        fs::create_dir_all(&run_dir).expect("create run dir");
        fs::write(run_dir.join("run-ff5.jsonl"), SAMPLE_EVENTS).expect("write sample log");
        let plan = r#"
{
  "game": "ff5",
  "current": {
    "version": 2,
    "chapter": 2,
    "goal": "跑完第二章",
    "endEvent": { "kind": "event", "mapId": 9001, "file": "ev_test.json", "entityId": 7 },
    "segments": [
      {
        "version": 2,
        "index": 0,
        "section": "第一节",
        "goal": "第一节目标",
        "prep": { "jobs": [], "equip": "keep", "buy": [], "rows": [] },
        "stations": [
          { "index": 0, "target": { "kind": "chest", "mapId": 10, "flagId": 12 }, "do": "open", "why": "宝箱 帐篷" },
          { "index": 1, "target": { "kind": "map", "mapId": 10, "name": "测试地图" }, "do": "move" },
          { "index": 2, "target": { "kind": "boss", "groupId": 9, "name": "风之水晶" }, "do": "boss" }
        ],
        "battle": [],
        "bosses": [],
        "turnBack": []
      },
      {
        "version": 2,
        "index": 1,
        "section": "第二节",
        "goal": "第二节目标",
        "prep": { "jobs": [], "equip": "keep", "buy": [], "rows": [] },
        "stations": [
          { "index": 0, "target": { "kind": "hiddenItem", "mapId": 11, "flagId": 8 }, "do": "open" },
          { "index": 1, "target": { "kind": "savePoint", "mapId": 11, "cell": [4, 5] }, "do": "save" }
        ],
        "battle": [],
        "bosses": [],
        "turnBack": []
      }
    ],
    "growth": [],
    "fallback": {
      "retries": 1,
      "bossLost": { "levels": 2, "where": null, "tries": 2 },
      "skipOptional": true,
      "healBelowPct": 30
    }
  },
  "history": {}
}
"#;
        fs::write(run_dir.join("chapter-plan-ff5.json"), plan.trim_start()).expect("write plan");
    }

    #[test]
    fn chapter_report_help_and_argument_errors_match_ts_messages() {
        let help_args = args(&["--help"]);
        let text = tokio::runtime::Runtime::new()
            .expect("runtime")
            .block_on(run(&help_args, &Env::empty()))
            .expect("help output");
        assert_eq!(text, CHAPTER_REPORT_USAGE);

        assert_eq!(
            parse_options(&args(&["--chapter", "0"])).expect_err("zero chapter"),
            "--chapter 要写正整数，收到「0」"
        );
        assert_eq!(
            parse_options(&args(&["--chapter", "abc"])).expect_err("bad chapter"),
            "--chapter 要写正整数，收到「abc」"
        );
        assert_eq!(
            parse_options(&args(&["--game", "FF7"])).expect_err("bad game"),
            "--game 要写 ff1–ff6，收到「ff7」"
        );
        assert_eq!(
            parse_options(&args(&["--run", "r1", "--last"])).expect_err("run and last"),
            "--run 和 --last 只能写一个"
        );
        assert_eq!(
            parse_options(&args(&["--chapter", "2.0"]))
                .expect("2.0")
                .chapter,
            Some(2.0)
        );
        assert_eq!(parse_js_number("0x10"), Some(16.0));
        assert_eq!(parse_js_number("1e3"), Some(1000.0));
        assert_eq!(parse_js_number("abc"), None);
    }

    #[tokio::test]
    async fn chapter_report_command_prints_same_counts_and_metrics_as_json() {
        let dir = TempDir::new("sample");
        write_sample_deps(&dir);
        let deps = dir.path().to_string_lossy().into_owned();
        let env = Env::empty();

        let json_text = run(
            &args(&["--deps", &deps, "--game", "ff5", "--run", "r1", "--json"]),
            &env,
        )
        .await
        .expect("json report output");
        let parsed: Value = serde_json::from_str(&json_text).expect("valid report json");
        assert_eq!(parsed["chests"]["opened"], 1);
        assert_eq!(parsed["fallbacks"]["total"], 2);
        assert_eq!(parsed["metrics"]["blocked"], 1);
        assert_eq!(parsed["metrics"]["modelCalls"], 0);
        assert_eq!(parsed["metrics"]["chestsOpened"], 1);

        let last = run(
            &args(&["--deps", &deps, "--game", "ff5", "--last", "--chapter", "2"]),
            &env,
        )
        .await
        .expect("text report output");
        assert!(last.contains("章 2"));
        assert!(last.contains("指标: 阻塞 1 次（同因重复 0 次）"));
    }

    #[test]
    fn real_run_log_report_matches_ts_chapter_report_byte_for_byte() {
        let root = repo_root();
        let log_path = root.join(".deps/run/run-ff5.jsonl");
        let script = root.join("src/host/cli/chapter-report.ts");
        if !log_path.is_file() || !script.is_file() {
            eprintln!(
                "skipping run-ff5 report parity: .deps/run/run-ff5.jsonl or TS script missing"
            );
            return;
        }
        let deps = root.join(".deps");
        let deps_text = deps.to_string_lossy().into_owned();
        let env = Env::empty();
        let cases: Vec<Vec<String>> = vec![
            args(&["--deps", &deps_text, "--game", "ff5"]),
            args(&["--deps", &deps_text, "--game", "ff5", "--json"]),
            args(&[
                "--deps",
                &deps_text,
                "--game",
                "ff5",
                "--last",
                "--chapter",
                "1",
            ]),
            args(&[
                "--deps",
                &deps_text,
                "--game",
                "ff5",
                "--run",
                "20261124T160234-b9b1",
                "--chapter",
                "1",
                "--json",
            ]),
        ];
        let runtime = tokio::runtime::Runtime::new().expect("tokio runtime");
        for case in cases {
            let rust_text = format!(
                "{}\n",
                runtime
                    .block_on(run(&case, &env))
                    .expect("rust chapter-report succeeds")
            );
            let output = Command::new("node")
                .arg(&script)
                .args(&case)
                .output()
                .expect("run TS chapter-report.ts");
            assert!(
                output.status.success(),
                "TS chapter-report.ts failed for {case:?}: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            assert_eq!(
                rust_text,
                String::from_utf8_lossy(&output.stdout),
                "chapter-report output differed for {case:?}"
            );
        }

        // CLI errors match the TS messages too.
        for case in [
            args(&["--deps", &deps_text, "--game", "ff7"]),
            args(&["--deps", &deps_text, "--chapter", "0"]),
            args(&["--deps", &deps_text, "--run", "r1", "--last"]),
            args(&["--deps", &deps_text, "--chapter", "99"]),
            args(&["--deps", &deps_text, "--run", "nope"]),
            args(&["--deps", &deps_text, "--json", "--run", "nope"]),
        ] {
            let rust_error = runtime
                .block_on(run(&case, &env))
                .expect_err("rust chapter-report should fail");
            let output = Command::new("node")
                .arg(&script)
                .args(&case)
                .output()
                .expect("run TS chapter-report.ts");
            assert!(!output.status.success(), "TS should fail for {case:?}");
            assert_eq!(
                rust_error.trim_end(),
                String::from_utf8_lossy(&output.stderr).trim_end(),
                "chapter-report error differed for {case:?}"
            );
        }
    }
}
