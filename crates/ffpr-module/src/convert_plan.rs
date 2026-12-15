//! Convert an old v1 chapter plan into chapter plan v2 (docs/migration-plan.md §2 principle 4 and
//! §4 chapter plan):
//!
//!   ffpr-module convert-plan <v1.json> [--chapter N | --current] --out <dir>
//!
//! The old file is read-only. `--out` receives `plan.json`, `issues.json` and `stats.json`; the
//! screen shows per-segment station counts and the issue classification. Offline only.
//!
//! Corresponds to `src/host/cli/convert-plan.ts` (`docs/rust-plan.md` §2).

use std::fmt::Write as _;
use std::path::{Component, Path, PathBuf};

use ffpr_data::csv_integer_str;
use ffpr_data::query::load_game_data;
use ffpr_data::shared::{Env, format_js_number};
use ffpr_runner::plan::{CONVERSION_ISSUE_KINDS, conversion_issue_label, convert_v1_plan};
use serde_json::Value;
use tokio::fs;

/// Usage text for the `convert-plan` developer subcommand, matching the TS CLI.
pub const CONVERT_PLAN_USAGE: &str =
    "用法：node src/host/cli/convert-plan.ts <v1.json> [--chapter N | --current] --out <目录>";

/// Parsed `convert-plan` arguments.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConvertPlanArguments {
    pub input: String,
    pub chapter: Option<i64>,
    pub current: bool,
    pub output: String,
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

/// Parses `convert-plan` arguments after the subcommand name.
pub fn parse_convert_arguments(argv: &[String]) -> Result<ConvertPlanArguments, String> {
    let Some(input) = argv.first() else {
        return Err(CONVERT_PLAN_USAGE.to_owned());
    };
    if input.starts_with("--") {
        return Err(CONVERT_PLAN_USAGE.to_owned());
    }
    let mut chapter: Option<i64> = None;
    let mut current = false;
    let mut output: Option<String> = None;
    let mut index = 1;
    while index < argv.len() {
        let argument = &argv[index];
        if argument == "--chapter" {
            let raw = value_after(argv, index, "--chapter")?;
            let parsed = csv_integer_str(raw).filter(|value| *value > 0);
            let Some(parsed) = parsed else {
                return Err(format!("--chapter 要写正整数，收到「{raw}」"));
            };
            chapter = Some(parsed);
            index += 2;
        } else if argument == "--current" {
            current = true;
            index += 1;
        } else if argument == "--out" {
            output = Some(value_after(argv, index, "--out")?.to_owned());
            index += 2;
        } else {
            return Err(format!("不认识的参数 {argument}"));
        }
    }
    if chapter.is_some() == current {
        return Err("--chapter 和 --current 必须且只能写一个".to_owned());
    }
    let Some(output) = output else {
        return Err("--out 是必填参数".to_owned());
    };
    Ok(ConvertPlanArguments {
        input: input.clone(),
        chapter,
        current,
        output,
    })
}

fn chapter_of(value: Option<&Value>) -> Option<f64> {
    let record = value?.as_object()?;
    let number = record.get("chapter")?.as_f64()?;
    (number.is_finite() && number.fract() == 0.0).then_some(number)
}

fn is_version_one(value: &Value) -> bool {
    matches!(
        value.get("version").and_then(|version| match version {
            Value::Number(number) => number.as_f64(),
            _ => None,
        }),
        Some(version) if version == 1.0
    )
}

/// Select the requested plan from the old store (`{game, current, history}`) or from a bare v1
/// chapter plan. `--chapter N` takes the first history revision, matching `history["N"][0]`.
pub fn select_v1_plan(value: &Value, chapter: Option<i64>, current: bool) -> Result<Value, String> {
    let Some(root) = value.as_object() else {
        return Err("旧计划文件不是 JSON 对象。".to_owned());
    };
    let current_is_record = root.get("current").is_some_and(Value::is_object);
    let history_is_record = root.get("history").is_some_and(Value::is_object);
    if current_is_record || history_is_record {
        if current {
            let Some(current_plan) = root.get("current").filter(|entry| entry.is_object()) else {
                return Err("旧计划文件没有 current。".to_owned());
            };
            return Ok(current_plan.clone());
        }
        let wanted = chapter.unwrap_or(0);
        let history = root
            .get("history")
            .and_then(Value::as_object)
            .and_then(|entries| entries.get(&wanted.to_string()));
        if let Some(first) = history
            .and_then(Value::as_array)
            .and_then(|list| list.first())
        {
            return Ok(first.clone());
        }
        if let Some(current_plan) = root.get("current")
            && current_plan.is_object()
            && chapter_of(Some(current_plan)) == Some(wanted as f64)
        {
            return Ok(current_plan.clone());
        }
        return Err(format!("旧计划文件里没有第 {wanted} 章。"));
    }
    if !is_version_one(value) {
        return Err("旧计划文件既不是章计划仓库，也不是 version 1 的章计划。".to_owned());
    }
    if let Some(wanted) = chapter {
        let actual = chapter_of(Some(value));
        if actual != Some(wanted as f64) {
            let actual_text = actual
                .map(format_js_number)
                .unwrap_or_else(|| "null".to_owned());
            return Err(format!(
                "旧计划文件里写的是第 {actual_text} 章，不是第 {wanted} 章。"
            ));
        }
    }
    Ok(value.clone())
}

fn game_of(value: &Value) -> String {
    let game = value
        .as_object()
        .and_then(|record| record.get("game"))
        .and_then(Value::as_str)
        .map(str::to_lowercase);
    match game {
        Some(text)
            if text.len() == 3
                && text.starts_with("ff")
                && matches!(text.as_bytes()[2], b'1'..=b'6') =>
        {
            text
        }
        _ => "ff5".to_owned(),
    }
}

fn normalize_lexical(path: &Path) -> PathBuf {
    let mut result = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Prefix(prefix) => result.push(prefix.as_os_str()),
            Component::RootDir => result.push(Component::RootDir.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                let _ = result.pop();
            }
            Component::Normal(part) => result.push(part),
        }
    }
    result
}

fn resolve_path(raw: &str) -> Result<PathBuf, String> {
    let path = Path::new(raw);
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        let current = std::env::current_dir().map_err(|error| error.to_string())?;
        current.join(path)
    };
    Ok(normalize_lexical(&absolute))
}

/// Runs the `convert-plan` subcommand, returning its stdout text or a Chinese error message.
pub async fn run_convert_plan(argv: &[String], env: &Env) -> Result<String, String> {
    if argv
        .iter()
        .any(|argument| argument == "--help" || argument == "-h")
    {
        return Ok(format!("{CONVERT_PLAN_USAGE}\n"));
    }
    let parsed = parse_convert_arguments(argv)?;
    let source = fs::read_to_string(&parsed.input)
        .await
        .map_err(|error| format!("读不了旧计划 {}：{}", parsed.input, error))?;
    let root: Value = serde_json::from_str(&source)
        .map_err(|error| format!("读不了旧计划 {}：{}", parsed.input, error))?;
    let selected = select_v1_plan(&root, parsed.chapter, parsed.current)?;
    let game = game_of(&root);
    let data = load_game_data(&game, env).map_err(|error| error.to_string())?;
    let conversion = convert_v1_plan(&selected, &data).map_err(|error| error.message)?;

    let output = resolve_path(&parsed.output)?;
    let plan_path = output.join("plan.json");
    let issues_path = output.join("issues.json");
    let stats_path = output.join("stats.json");
    let input_path = resolve_path(&parsed.input)?;
    if plan_path == input_path || issues_path == input_path || stats_path == input_path {
        return Err("输出会覆盖旧计划文件；--out 换一个目录".to_owned());
    }
    fs::create_dir_all(&output)
        .await
        .map_err(|error| error.to_string())?;
    let plan_text =
        serde_json::to_string_pretty(&conversion.plan).map_err(|error| error.to_string())?;
    let issues_text =
        serde_json::to_string_pretty(&conversion.issues).map_err(|error| error.to_string())?;
    let stats_text =
        serde_json::to_string_pretty(&conversion.stats).map_err(|error| error.to_string())?;
    fs::write(&plan_path, format!("{plan_text}\n"))
        .await
        .map_err(|error| error.to_string())?;
    fs::write(&issues_path, format!("{issues_text}\n"))
        .await
        .map_err(|error| error.to_string())?;
    fs::write(&stats_path, format!("{stats_text}\n"))
        .await
        .map_err(|error| error.to_string())?;

    let mut stdout = String::new();
    let _ = writeln!(
        stdout,
        "第 {} 章：{} 站，转成 {} 站，问题 {} 条",
        conversion.plan.chapter,
        conversion.stats.stations,
        conversion.stats.converted,
        conversion.issues.len()
    );
    for segment in &conversion.stats.segments {
        let _ = writeln!(
            stdout,
            "  第 {} 段「{}」：{} 站，转成 {} 站，问题 {} 条",
            segment.index + 1,
            segment.section,
            segment.stations,
            segment.converted,
            segment.issues
        );
    }
    let counts: Vec<String> = CONVERSION_ISSUE_KINDS
        .iter()
        .filter_map(|kind| {
            let count = conversion.stats.issues.count(*kind);
            (count != 0).then(|| format!("{} {}", conversion_issue_label(*kind), count))
        })
        .collect();
    let issue_line = if counts.is_empty() {
        "问题：无".to_owned()
    } else {
        format!("问题：{}", counts.join("、"))
    };
    let _ = writeln!(stdout, "{issue_line}");
    let _ = writeln!(
        stdout,
        "输出：{}、{}、{}",
        plan_path.display(),
        issues_path.display(),
        stats_path.display()
    );
    Ok(stdout)
}

#[cfg(test)]
mod tests {
    use std::fs as std_fs;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU64, Ordering};

    use ffpr_data::shared::Env;
    use serde_json::{Value, json};

    use super::{run_convert_plan, select_v1_plan};

    fn fixture_root() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("test")
            .join("fixtures")
            .join("runner")
            .join("plan")
            .join("convert")
    }

    fn temp_dir(prefix: &str) -> PathBuf {
        static COUNTER: AtomicU64 = AtomicU64::new(0);
        let id = COUNTER.fetch_add(1, Ordering::Relaxed);
        std::env::temp_dir().join(format!("{prefix}-{}-{id}", std::process::id()))
    }

    #[test]
    fn chapter_flag_takes_first_history_revision_and_current_flag_takes_current() {
        let plan = json!({ "version": 1, "chapter": 1, "segments": [] });
        let other = json!({ "version": 1, "chapter": 2, "segments": [] });
        let store = json!({
            "game": "ff5",
            "current": other,
            "history": {
                "1": [
                    plan.clone(),
                    { "version": 1, "chapter": 1, "segments": [], "notes": "第二版" },
                ],
            },
        });
        assert_eq!(select_v1_plan(&store, Some(1), false), Ok(plan));
        assert_eq!(select_v1_plan(&store, None, true), Ok(other));
    }

    #[tokio::test]
    async fn command_line_converts_v1_file_into_v2_plan_issues_and_stats_under_out() {
        let root = fixture_root();
        let fixture_text = root.to_string_lossy().into_owned();
        let directory = temp_dir("ffpr-convert-plan-test");
        std_fs::create_dir_all(&directory).expect("create temp directory");
        let input = directory.join("chapter-plan-ff1.json");
        let output = directory.join("out");
        let plan_text = std_fs::read_to_string(root.join("v1-plan.json")).expect("read v1 plan");
        let plan: Value = serde_json::from_str(&plan_text).expect("parse v1 plan");
        let store = json!({
            "game": "ff1",
            "current": plan.clone(),
            "history": { "1": [plan] },
        });
        let store_text = serde_json::to_string_pretty(&store).expect("serialize store");
        std_fs::write(&input, store_text).expect("write input plan");
        let env = Env::from_pairs([
            ("FFPR_DEPS", fixture_text.as_str()),
            ("FFPR_GAME_EXPORT", fixture_text.as_str()),
        ]);
        let args: Vec<String> = vec![
            input.to_string_lossy().into_owned(),
            "--chapter".to_owned(),
            "1".to_owned(),
            "--out".to_owned(),
            output.to_string_lossy().into_owned(),
        ];
        let stdout = run_convert_plan(&args, &env)
            .await
            .expect("conversion runs");
        assert!(stdout.contains("第 1 章：25 站，转成 16 站"));
        assert!(stdout.contains("格子是墙 1"));
        let written_text =
            std_fs::read_to_string(output.join("plan.json")).expect("read plan.json");
        let written: Value = serde_json::from_str(&written_text).expect("parse plan.json");
        assert_eq!(written["version"], json!(2));
        assert_eq!(written["chapter"], json!(1));
        let issues_text =
            std_fs::read_to_string(output.join("issues.json")).expect("read issues.json");
        let issues: Value = serde_json::from_str(&issues_text).expect("parse issues.json");
        assert!(issues.as_array().is_some_and(|entries| !entries.is_empty()));
        let stats_text =
            std_fs::read_to_string(output.join("stats.json")).expect("read stats.json");
        let stats: Value = serde_json::from_str(&stats_text).expect("parse stats.json");
        assert_eq!(stats["converted"], json!(16));
        let _ = std_fs::remove_dir_all(&directory);
    }
}
