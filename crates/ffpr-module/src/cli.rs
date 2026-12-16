//! Command-line parsing and validation for `ffpr-module` (`docs/rust-plan.md` §1 and §3).
//!
//! Validation rules and Chinese error messages mirror `src/host/cli/agp-module.ts`,
//! `src/shared/games.ts`, `src/host/agp/module.ts`, and `src/runner/resume.ts`.

use std::fmt::Write as _;
use std::path::PathBuf;

/// Usage text for normal AGP module stdio mode.
pub const SERVE_USAGE: &str =
    "用法：ffpr-module <ffN> [--execute none|sim|live] [--deps <目录>] [--from 段:站]";

/// Usage text for the `parity-dump` developer subcommand.
pub const PARITY_DUMP_USAGE: &str = "用法：ffpr-module parity-dump <tools|data-manifest|data-messages|data-gamedata|script-summaries|flag-graph|chapter-facts|plan-gate|plan-gate-data|chapter-sim|sim-replay|skill-run> <ffN> [--execute none|sim|live] [--part <名字>]";

/// Maximum JavaScript safe integer (`2^53 - 1`), matching `Number.isSafeInteger` in TS.
const MAX_SAFE_INTEGER: u64 = 9_007_199_254_740_991;

/// Supported Pixel Remaster game keys (`ff1` through `ff6`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum GameKey {
    Ff1,
    Ff2,
    Ff3,
    Ff4,
    Ff5,
    Ff6,
}

impl GameKey {
    const ALL_KEYS: &str = "ff1, ff2, ff3, ff4, ff5, ff6";

    /// Parses a case-insensitive game key, matching `byKey` in `src/shared/games.ts`.
    pub fn parse(raw: &str) -> Result<Self, String> {
        match raw.to_ascii_lowercase().as_str() {
            "ff1" => Ok(Self::Ff1),
            "ff2" => Ok(Self::Ff2),
            "ff3" => Ok(Self::Ff3),
            "ff4" => Ok(Self::Ff4),
            "ff5" => Ok(Self::Ff5),
            "ff6" => Ok(Self::Ff6),
            _ => Err(format!(
                "未知的作品 {},可选:{}",
                python_repr(raw),
                Self::ALL_KEYS
            )),
        }
    }

    /// Returns the lowercase canonical game key (`"ff1"`..`"ff6"`).
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Ff1 => "ff1",
            Self::Ff2 => "ff2",
            Self::Ff3 => "ff3",
            Self::Ff4 => "ff4",
            Self::Ff5 => "ff5",
            Self::Ff6 => "ff6",
        }
    }
}

/// Execution switch accepted by `--execute`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ExecuteMode {
    None,
    Sim,
    Live,
}

impl ExecuteMode {
    /// Canonical lowercase CLI string (`none`, `sim`, or `live`).
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Sim => "sim",
            Self::Live => "live",
        }
    }

    /// Validates the `--execute` option, mirroring `assertAgpExecuteMode` in
    /// `src/host/agp/module.ts`.
    pub fn parse(raw: Option<&str>) -> Result<Self, String> {
        match raw {
            None | Some("none") => Ok(Self::None),
            Some("sim") => Ok(Self::Sim),
            Some("live") => Ok(Self::Live),
            Some(other) => Err(format!(
                "不认识的 execute 模式「{other}」，AGP 模块只支持 none、sim、live。"
            )),
        }
    }
}

/// Zero-based chapter resume position parsed from 1-based `"段:站"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct ResumePosition {
    /// Zero-based segment index.
    pub segment: usize,
    /// Zero-based station index.
    pub station: usize,
}

/// Parses `"段:站"` with 1-based integers, mirroring `parseResumePosition` in
/// `src/runner/resume.ts`.
pub fn parse_resume_position(text: &str) -> Result<ResumePosition, String> {
    let trimmed = text.trim();
    let Some((left, right)) = trimmed.split_once(':') else {
        return Err(format!(
            "--from 要写「段:站」两个从 1 开始的整数，收到「{text}」"
        ));
    };
    let seg_str = left.trim_end();
    let sta_str = right.trim_start();
    if seg_str.is_empty()
        || sta_str.is_empty()
        || !seg_str.bytes().all(|b| b.is_ascii_digit())
        || !sta_str.bytes().all(|b| b.is_ascii_digit())
    {
        return Err(format!(
            "--from 要写「段:站」两个从 1 开始的整数，收到「{text}」"
        ));
    }

    let segment = seg_str.parse::<u64>().ok();
    let station = sta_str.parse::<u64>().ok();
    let (Some(segment), Some(station)) = (segment, station) else {
        return Err(format!("--from 的段和站都要从 1 开始，收到「{text}」"));
    };
    if segment < 1 || station < 1 || segment > MAX_SAFE_INTEGER || station > MAX_SAFE_INTEGER {
        return Err(format!("--from 的段和站都要从 1 开始，收到「{text}」"));
    }
    let (Ok(segment), Ok(station)) = (usize::try_from(segment - 1), usize::try_from(station - 1))
    else {
        return Err(format!("--from 的段和站都要从 1 开始，收到「{text}」"));
    };
    Ok(ResumePosition { segment, station })
}

/// Arguments for serving the AGP JSON-RPC game module over stdio.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ServeArgs {
    pub game: GameKey,
    pub execute: ExecuteMode,
    pub deps: Option<PathBuf>,
    pub from: Option<ResumePosition>,
}

/// Subcommands under `ffpr-module parity-dump`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParityDumpCommand {
    Tools {
        game: GameKey,
        execute: ExecuteMode,
    },
    DataManifest {
        game: GameKey,
    },
    DataMessages {
        game: GameKey,
    },
    DataGameData {
        game: GameKey,
        part: Option<String>,
    },
    ScriptSummaries {
        game: GameKey,
        part: Option<String>,
    },
    FlagGraph {
        game: GameKey,
        part: Option<String>,
    },
    PlanGate {
        game: GameKey,
        plan_file: PathBuf,
    },
    PlanGateData {
        game: GameKey,
        plan_file: PathBuf,
    },
    ChapterSim {
        game: GameKey,
        plan_file: PathBuf,
        from: Option<ResumePosition>,
    },
    SimReplay {
        recording: PathBuf,
    },
    SkillRun {
        scenario_file: PathBuf,
    },
    ChapterFacts {
        game: GameKey,
        chapter: i64,
    },
}

/// Top-level parsed CLI command for `ffpr-module`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CliCommand {
    Serve(ServeArgs),
    ParityDump(ParityDumpCommand),
    Help(&'static str),
}

/// Parses `ffpr-module` CLI arguments (without `argv[0]`).
pub fn parse_cli_args<I, S>(args: I) -> Result<CliCommand, String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let argv: Vec<String> = args.into_iter().map(|s| s.as_ref().to_owned()).collect();
    if argv.first().map(String::as_str) == Some("parity-dump") {
        return parse_parity_dump_args(&argv[1..]);
    }
    parse_serve_args(&argv)
}

fn value_after<'a>(argv: &'a [String], index: usize, flag: &str) -> Result<&'a str, String> {
    let Some(next) = argv.get(index + 1) else {
        return Err(format!("{flag} 必须跟一个值"));
    };
    if next.starts_with("--") {
        return Err(format!("{flag} 必须跟一个值"));
    }
    Ok(next.as_str())
}

fn parse_serve_args(argv: &[String]) -> Result<CliCommand, String> {
    if argv.iter().any(|arg| arg == "--help" || arg == "-h") {
        return Ok(CliCommand::Help(SERVE_USAGE));
    }
    let Some(raw_game) = argv.first() else {
        return Err(SERVE_USAGE.to_owned());
    };
    if raw_game.starts_with('-') {
        return Err(SERVE_USAGE.to_owned());
    }
    let game = GameKey::parse(raw_game)?;
    let mut raw_execute: Option<String> = None;
    let mut deps: Option<PathBuf> = None;
    let mut from: Option<ResumePosition> = None;

    let mut index = 1;
    while index < argv.len() {
        let arg = argv[index].as_str();
        if arg == "--execute" {
            raw_execute = Some(value_after(argv, index, "--execute")?.to_owned());
            index += 2;
        } else if let Some(value) = arg.strip_prefix("--execute=") {
            raw_execute = Some(value.to_owned());
            index += 1;
        } else if arg == "--deps" {
            deps = Some(PathBuf::from(value_after(argv, index, "--deps")?));
            index += 2;
        } else if let Some(value) = arg.strip_prefix("--deps=") {
            deps = Some(PathBuf::from(value));
            index += 1;
        } else if arg == "--from" {
            from = Some(parse_resume_position(value_after(argv, index, "--from")?)?);
            index += 2;
        } else if let Some(value) = arg.strip_prefix("--from=") {
            from = Some(parse_resume_position(value)?);
            index += 1;
        } else {
            return Err(format!("不认识的参数「{arg}」；{SERVE_USAGE}"));
        }
    }

    let execute = ExecuteMode::parse(raw_execute.as_deref())?;
    if from.is_some() && execute == ExecuteMode::None {
        return Err("--from 只用于执行（--execute sim 或 live）".to_owned());
    }

    Ok(CliCommand::Serve(ServeArgs {
        game,
        execute,
        deps,
        from,
    }))
}

fn parse_parity_dump_args(argv: &[String]) -> Result<CliCommand, String> {
    if argv.iter().any(|arg| arg == "--help" || arg == "-h") {
        return Ok(CliCommand::Help(PARITY_DUMP_USAGE));
    }
    let Some(layer) = argv.first().map(String::as_str) else {
        return Err(PARITY_DUMP_USAGE.to_owned());
    };
    let rest = &argv[1..];
    match layer {
        "tools" => parse_parity_tools_args(rest),
        "data-manifest" => parse_parity_data_manifest_args(rest),
        "data-messages" => parse_parity_data_messages_args(rest),
        "data-gamedata" => parse_parity_data_gamedata_args(rest),
        "script-summaries" => parse_parity_script_summaries_args(rest),
        "flag-graph" => parse_parity_flag_graph_args(rest),
        "chapter-facts" => parse_parity_chapter_facts_args(rest),
        "plan-gate" => parse_parity_plan_gate_args(rest),
        "plan-gate-data" => parse_parity_plan_gate_data_args(rest),
        "chapter-sim" => parse_parity_chapter_sim_args(rest),
        "sim-replay" => parse_parity_sim_replay_args(rest),
        "skill-run" => parse_parity_skill_run_args(rest),
        _ => Err(format!(
            "不支持的对拍层「{layer}」，当前支持：tools、data-manifest、data-messages、data-gamedata、script-summaries、flag-graph、chapter-facts、plan-gate、plan-gate-data、chapter-sim、sim-replay、skill-run"
        )),
    }
}

fn parse_parity_sim_replay_args(rest: &[String]) -> Result<CliCommand, String> {
    let Some(recording) = rest.first() else {
        return Err(PARITY_DUMP_USAGE.to_owned());
    };
    if recording.starts_with('-') || rest.len() != 1 {
        return Err(PARITY_DUMP_USAGE.to_owned());
    }
    Ok(CliCommand::ParityDump(ParityDumpCommand::SimReplay {
        recording: PathBuf::from(recording),
    }))
}

fn parse_parity_skill_run_args(rest: &[String]) -> Result<CliCommand, String> {
    let Some(scenario_file) = rest.first() else {
        return Err(format!("场景文件 必须写一个值；{PARITY_DUMP_USAGE}"));
    };
    if scenario_file.starts_with("--") {
        return Err(format!("场景文件 必须写一个值；{PARITY_DUMP_USAGE}"));
    }
    if let Some(extra) = rest.get(1) {
        return Err(format!("不认识的参数「{extra}」；{PARITY_DUMP_USAGE}"));
    }
    Ok(CliCommand::ParityDump(ParityDumpCommand::SkillRun {
        scenario_file: PathBuf::from(scenario_file),
    }))
}

fn parse_parity_plan_gate_args(rest: &[String]) -> Result<CliCommand, String> {
    let Some(raw_game) = rest.first() else {
        return Err(PARITY_DUMP_USAGE.to_owned());
    };
    if raw_game.starts_with('-') {
        return Err(PARITY_DUMP_USAGE.to_owned());
    }
    let game = GameKey::parse(raw_game)?;
    let Some(plan_file) = rest.get(1) else {
        return Err(format!("计划文件 必须写一个值；{PARITY_DUMP_USAGE}"));
    };
    if plan_file.starts_with("--") {
        return Err(format!("计划文件 必须写一个值；{PARITY_DUMP_USAGE}"));
    }
    if let Some(extra) = rest.get(2) {
        return Err(format!("不认识的参数「{extra}」；{PARITY_DUMP_USAGE}"));
    }
    Ok(CliCommand::ParityDump(ParityDumpCommand::PlanGate {
        game,
        plan_file: PathBuf::from(plan_file),
    }))
}

fn parse_parity_plan_gate_data_args(rest: &[String]) -> Result<CliCommand, String> {
    let Some(raw_game) = rest.first() else {
        return Err(PARITY_DUMP_USAGE.to_owned());
    };
    if raw_game.starts_with('-') {
        return Err(PARITY_DUMP_USAGE.to_owned());
    }
    let game = GameKey::parse(raw_game)?;
    let Some(plan_file) = rest.get(1) else {
        return Err(PARITY_DUMP_USAGE.to_owned());
    };
    if plan_file.starts_with("--") {
        return Err(PARITY_DUMP_USAGE.to_owned());
    }
    if let Some(extra) = rest.get(2) {
        return Err(format!("不认识的参数「{extra}」；{PARITY_DUMP_USAGE}"));
    }
    Ok(CliCommand::ParityDump(ParityDumpCommand::PlanGateData {
        game,
        plan_file: PathBuf::from(plan_file),
    }))
}

fn parse_parity_chapter_sim_args(rest: &[String]) -> Result<CliCommand, String> {
    let Some(raw_game) = rest.first() else {
        return Err(PARITY_DUMP_USAGE.to_owned());
    };
    if raw_game.starts_with('-') {
        return Err(PARITY_DUMP_USAGE.to_owned());
    }
    let game = GameKey::parse(raw_game)?;
    let Some(plan_file) = rest.get(1) else {
        return Err(format!("计划文件 必须写一个值；{PARITY_DUMP_USAGE}"));
    };
    if plan_file.starts_with("--") {
        return Err(format!("计划文件 必须写一个值；{PARITY_DUMP_USAGE}"));
    }
    let mut from: Option<ResumePosition> = None;
    let mut index = 2;
    while index < rest.len() {
        let arg = rest[index].as_str();
        if arg == "--from" {
            from = Some(parse_resume_position(value_after(rest, index, "--from")?)?);
            index += 2;
        } else if let Some(value) = arg.strip_prefix("--from=") {
            from = Some(parse_resume_position(value)?);
            index += 1;
        } else {
            return Err(format!("不认识的参数「{arg}」；{PARITY_DUMP_USAGE}"));
        }
    }
    Ok(CliCommand::ParityDump(ParityDumpCommand::ChapterSim {
        game,
        plan_file: PathBuf::from(plan_file),
        from,
    }))
}

fn parse_parity_tools_args(rest: &[String]) -> Result<CliCommand, String> {
    let Some(raw_game) = rest.first() else {
        return Err(PARITY_DUMP_USAGE.to_owned());
    };
    if raw_game.starts_with('-') {
        return Err(PARITY_DUMP_USAGE.to_owned());
    }
    let game = GameKey::parse(raw_game)?;
    let mut raw_execute: Option<String> = None;

    let mut index = 1;
    while index < rest.len() {
        let arg = rest[index].as_str();
        if arg == "--execute" {
            raw_execute = Some(value_after(rest, index, "--execute")?.to_owned());
            index += 2;
        } else if let Some(value) = arg.strip_prefix("--execute=") {
            raw_execute = Some(value.to_owned());
            index += 1;
        } else {
            return Err(format!("不认识的参数「{arg}」；{PARITY_DUMP_USAGE}"));
        }
    }

    let execute = ExecuteMode::parse(raw_execute.as_deref())?;
    Ok(CliCommand::ParityDump(ParityDumpCommand::Tools {
        game,
        execute,
    }))
}

fn parse_parity_data_manifest_args(rest: &[String]) -> Result<CliCommand, String> {
    let Some(raw_game) = rest.first() else {
        return Err(PARITY_DUMP_USAGE.to_owned());
    };
    if raw_game.starts_with('-') {
        return Err(PARITY_DUMP_USAGE.to_owned());
    }
    let game = GameKey::parse(raw_game)?;
    if let Some(extra) = rest.get(1) {
        return Err(format!("不认识的参数「{extra}」；{PARITY_DUMP_USAGE}"));
    }
    Ok(CliCommand::ParityDump(ParityDumpCommand::DataManifest {
        game,
    }))
}

fn parse_parity_data_messages_args(rest: &[String]) -> Result<CliCommand, String> {
    let Some(raw_game) = rest.first() else {
        return Err(PARITY_DUMP_USAGE.to_owned());
    };
    if raw_game.starts_with('-') {
        return Err(PARITY_DUMP_USAGE.to_owned());
    }
    let game = GameKey::parse(raw_game)?;
    if let Some(extra) = rest.get(1) {
        return Err(format!("不认识的参数「{extra}」；{PARITY_DUMP_USAGE}"));
    }
    Ok(CliCommand::ParityDump(ParityDumpCommand::DataMessages {
        game,
    }))
}

/// Mirrors `pythonRepr` in `src/shared/games.ts` for unknown-game error parity.
fn python_repr(value: &str) -> String {
    let mut quoted = String::from("'");
    for ch in value.chars() {
        let code = ch as u32;
        match ch {
            '\\' => quoted.push_str("\\\\"),
            '\'' => quoted.push_str("\\'"),
            '\n' => quoted.push_str("\\n"),
            '\r' => quoted.push_str("\\r"),
            '\t' => quoted.push_str("\\t"),
            _ if code < 0x20 || code == 0x7f => {
                let _ = write!(quoted, "\\x{code:02x}");
            }
            _ => quoted.push(ch),
        }
    }
    quoted.push('\'');
    quoted
}

fn parse_parity_data_gamedata_args(rest: &[String]) -> Result<CliCommand, String> {
    let Some(raw_game) = rest.first() else {
        return Err(PARITY_DUMP_USAGE.to_owned());
    };
    if raw_game.starts_with('-') {
        return Err(PARITY_DUMP_USAGE.to_owned());
    }
    let game = GameKey::parse(raw_game)?;
    let mut part: Option<String> = None;

    let mut index = 1;
    while index < rest.len() {
        let arg = rest[index].as_str();
        if arg == "--part" {
            part = Some(value_after(rest, index, "--part")?.to_owned());
            index += 2;
        } else if let Some(value) = arg.strip_prefix("--part=") {
            part = Some(value.to_owned());
            index += 1;
        } else {
            return Err(format!("不认识的参数「{arg}」；{PARITY_DUMP_USAGE}"));
        }
    }

    Ok(CliCommand::ParityDump(ParityDumpCommand::DataGameData {
        game,
        part,
    }))
}

fn parse_parity_script_summaries_args(rest: &[String]) -> Result<CliCommand, String> {
    let Some(raw_game) = rest.first() else {
        return Err(PARITY_DUMP_USAGE.to_owned());
    };
    if raw_game.starts_with('-') {
        return Err(PARITY_DUMP_USAGE.to_owned());
    }
    let game = GameKey::parse(raw_game)?;
    let mut part: Option<String> = None;

    let mut index = 1;
    while index < rest.len() {
        let arg = rest[index].as_str();
        if arg == "--part" {
            part = Some(value_after(rest, index, "--part")?.to_owned());
            index += 2;
        } else if let Some(value) = arg.strip_prefix("--part=") {
            part = Some(value.to_owned());
            index += 1;
        } else {
            return Err(format!("不认识的参数「{arg}」；{PARITY_DUMP_USAGE}"));
        }
    }

    Ok(CliCommand::ParityDump(ParityDumpCommand::ScriptSummaries {
        game,
        part,
    }))
}

fn parse_parity_chapter_facts_args(rest: &[String]) -> Result<CliCommand, String> {
    let Some(raw_game) = rest.first() else {
        return Err(PARITY_DUMP_USAGE.to_owned());
    };
    if raw_game.starts_with('-') {
        return Err(PARITY_DUMP_USAGE.to_owned());
    }
    let game = GameKey::parse(raw_game)?;
    let Some(raw_chapter) = rest.get(1) else {
        return Err(format!("章号 必须写一个值；{PARITY_DUMP_USAGE}"));
    };
    if raw_chapter.starts_with("--") {
        return Err(format!("章号 必须写一个值；{PARITY_DUMP_USAGE}"));
    }
    if let Some(extra) = rest.get(2) {
        return Err(format!("不认识的参数「{extra}」；{PARITY_DUMP_USAGE}"));
    }
    let chapter = parse_positive_js_integer(raw_chapter)
        .ok_or_else(|| format!("章号要写正整数，收到「{raw_chapter}」"))?;
    Ok(CliCommand::ParityDump(ParityDumpCommand::ChapterFacts {
        game,
        chapter,
    }))
}

/// Parses a JavaScript `Number(raw)` that passes `Number.isInteger` and is positive.
fn parse_positive_js_integer(raw: &str) -> Option<i64> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let (radix, digits) = if let Some(hex) = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
    {
        (16, hex)
    } else if let Some(oct) = trimmed
        .strip_prefix("0o")
        .or_else(|| trimmed.strip_prefix("0O"))
    {
        (8, oct)
    } else if let Some(bin) = trimmed
        .strip_prefix("0b")
        .or_else(|| trimmed.strip_prefix("0B"))
    {
        (2, bin)
    } else {
        let value: f64 = trimmed.parse().ok()?;
        if !value.is_finite() || value.fract() != 0.0 || value <= 0.0 {
            return None;
        }
        if value > i64::MAX as f64 {
            return None;
        }
        return Some(value as i64);
    };
    if digits.is_empty() {
        return None;
    }
    let value = i64::from_str_radix(digits, radix).ok()?;
    (value > 0).then_some(value)
}

fn parse_parity_flag_graph_args(rest: &[String]) -> Result<CliCommand, String> {
    let Some(raw_game) = rest.first() else {
        return Err(PARITY_DUMP_USAGE.to_owned());
    };
    if raw_game.starts_with('-') {
        return Err(PARITY_DUMP_USAGE.to_owned());
    }
    let game = GameKey::parse(raw_game)?;
    let mut part: Option<String> = None;

    let mut index = 1;
    while index < rest.len() {
        let arg = rest[index].as_str();
        if arg == "--part" {
            part = Some(value_after(rest, index, "--part")?.to_owned());
            index += 2;
        } else if let Some(value) = arg.strip_prefix("--part=") {
            part = Some(value.to_owned());
            index += 1;
        } else {
            return Err(format!("不认识的参数「{arg}」；{PARITY_DUMP_USAGE}"));
        }
    }

    Ok(CliCommand::ParityDump(ParityDumpCommand::FlagGraph {
        game,
        part,
    }))
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::{
        CliCommand, ExecuteMode, GameKey, PARITY_DUMP_USAGE, ParityDumpCommand, ResumePosition,
        SERVE_USAGE, ServeArgs, parse_cli_args,
    };

    #[test]
    fn parses_valid_serve_arguments_across_modes_and_flags() {
        assert_eq!(
            parse_cli_args(["ff5"]),
            Ok(CliCommand::Serve(ServeArgs {
                game: GameKey::Ff5,
                execute: ExecuteMode::None,
                deps: None,
                from: None,
            }))
        );

        assert_eq!(
            parse_cli_args([
                "FF1",
                "--execute",
                "sim",
                "--deps",
                "/tmp/deps",
                "--from",
                "10:9",
            ]),
            Ok(CliCommand::Serve(ServeArgs {
                game: GameKey::Ff1,
                execute: ExecuteMode::Sim,
                deps: Some(PathBuf::from("/tmp/deps")),
                from: Some(ResumePosition {
                    segment: 9,
                    station: 8,
                }),
            }))
        );

        assert_eq!(
            parse_cli_args([
                "ff6",
                "--execute=live",
                "--deps=/var/ffpr",
                "--from= 2 : 3 ",
            ]),
            Ok(CliCommand::Serve(ServeArgs {
                game: GameKey::Ff6,
                execute: ExecuteMode::Live,
                deps: Some(PathBuf::from("/var/ffpr")),
                from: Some(ResumePosition {
                    segment: 1,
                    station: 2,
                }),
            }))
        );

        assert_eq!(
            parse_cli_args(["--help"]),
            Ok(CliCommand::Help(SERVE_USAGE))
        );
        assert_eq!(
            parse_cli_args(["ff5", "-h"]),
            Ok(CliCommand::Help(SERVE_USAGE))
        );
    }

    #[test]
    fn parses_valid_parity_dump_arguments() {
        assert_eq!(
            parse_cli_args(["parity-dump", "tools", "ff5", "--execute", "sim"]),
            Ok(CliCommand::ParityDump(ParityDumpCommand::Tools {
                game: GameKey::Ff5,
                execute: ExecuteMode::Sim,
            }))
        );
        assert_eq!(
            parse_cli_args(["parity-dump", "tools", "FF5", "--execute=live"]),
            Ok(CliCommand::ParityDump(ParityDumpCommand::Tools {
                game: GameKey::Ff5,
                execute: ExecuteMode::Live,
            }))
        );
        assert_eq!(
            parse_cli_args(["parity-dump", "tools", "ff5"]),
            Ok(CliCommand::ParityDump(ParityDumpCommand::Tools {
                game: GameKey::Ff5,
                execute: ExecuteMode::None,
            }))
        );
        assert_eq!(
            parse_cli_args(["parity-dump", "data-manifest", "ff5"]),
            Ok(CliCommand::ParityDump(ParityDumpCommand::DataManifest {
                game: GameKey::Ff5,
            }))
        );
        assert_eq!(
            parse_cli_args(["parity-dump", "data-manifest", "FF1"]),
            Ok(CliCommand::ParityDump(ParityDumpCommand::DataManifest {
                game: GameKey::Ff1,
            }))
        );
        assert_eq!(
            parse_cli_args(["parity-dump", "data-messages", "ff5"]),
            Ok(CliCommand::ParityDump(ParityDumpCommand::DataMessages {
                game: GameKey::Ff5,
            }))
        );
        assert_eq!(
            parse_cli_args(["parity-dump", "data-messages", "FF1"]),
            Ok(CliCommand::ParityDump(ParityDumpCommand::DataMessages {
                game: GameKey::Ff1,
            }))
        );
        assert_eq!(
            parse_cli_args(["parity-dump", "--help"]),
            Ok(CliCommand::Help(PARITY_DUMP_USAGE))
        );
    }

    #[test]
    fn rejects_invalid_serve_arguments_with_ts_chinese_messages() {
        assert_eq!(
            parse_cli_args::<[&str; 0], &str>([]),
            Err(SERVE_USAGE.to_owned())
        );
        assert_eq!(
            parse_cli_args(["--execute", "sim"]),
            Err(SERVE_USAGE.to_owned())
        );

        assert_eq!(
            parse_cli_args(["ff7"]),
            Err("未知的作品 'ff7',可选:ff1, ff2, ff3, ff4, ff5, ff6".to_owned())
        );
        assert_eq!(
            parse_cli_args(["a'b\n"]),
            Err("未知的作品 'a\\'b\\n',可选:ff1, ff2, ff3, ff4, ff5, ff6".to_owned())
        );

        assert_eq!(
            parse_cli_args(["ff5", "--execute"]),
            Err("--execute 必须跟一个值".to_owned())
        );
        assert_eq!(
            parse_cli_args(["ff5", "--execute", "--deps", "/tmp"]),
            Err("--execute 必须跟一个值".to_owned())
        );
        assert_eq!(
            parse_cli_args(["ff5", "--deps"]),
            Err("--deps 必须跟一个值".to_owned())
        );
        assert_eq!(
            parse_cli_args(["ff5", "--from"]),
            Err("--from 必须跟一个值".to_owned())
        );

        assert_eq!(
            parse_cli_args(["ff5", "--execute", "auto"]),
            Err("不认识的 execute 模式「auto」，AGP 模块只支持 none、sim、live。".to_owned())
        );
        assert_eq!(
            parse_cli_args(["ff5", "--execute="]),
            Err("不认识的 execute 模式「」，AGP 模块只支持 none、sim、live。".to_owned())
        );

        assert_eq!(
            parse_cli_args(["ff5", "--execute", "sim", "--from", "bad"]),
            Err("--from 要写「段:站」两个从 1 开始的整数，收到「bad」".to_owned())
        );
        assert_eq!(
            parse_cli_args(["ff5", "--execute", "sim", "--from", "1:2:3"]),
            Err("--from 要写「段:站」两个从 1 开始的整数，收到「1:2:3」".to_owned())
        );
        assert_eq!(
            parse_cli_args(["ff5", "--execute", "sim", "--from", "0:1"]),
            Err("--from 的段和站都要从 1 开始，收到「0:1」".to_owned())
        );
        assert_eq!(
            parse_cli_args(["ff5", "--execute", "sim", "--from", "1:0"]),
            Err("--from 的段和站都要从 1 开始，收到「1:0」".to_owned())
        );
        assert_eq!(
            parse_cli_args([
                "ff5",
                "--execute",
                "sim",
                "--from",
                "99999999999999999999:1"
            ]),
            Err("--from 的段和站都要从 1 开始，收到「99999999999999999999:1」".to_owned())
        );

        assert_eq!(
            parse_cli_args(["ff5", "--from", "10:9"]),
            Err("--from 只用于执行（--execute sim 或 live）".to_owned())
        );
        assert_eq!(
            parse_cli_args(["ff5", "--execute", "none", "--from", "1:1"]),
            Err("--from 只用于执行（--execute sim 或 live）".to_owned())
        );

        assert_eq!(
            parse_cli_args(["ff5", "--unknown"]),
            Err(format!("不认识的参数「--unknown」；{SERVE_USAGE}"))
        );
    }

    #[test]
    fn rejects_invalid_parity_dump_arguments() {
        assert_eq!(
            parse_cli_args(["parity-dump"]),
            Err(PARITY_DUMP_USAGE.to_owned())
        );
        assert_eq!(
            parse_cli_args(["parity-dump", "data", "ff5"]),
            Err("不支持的对拍层「data」，当前支持：tools、data-manifest、data-messages、data-gamedata、script-summaries、flag-graph、chapter-facts、plan-gate、plan-gate-data、chapter-sim、sim-replay、skill-run".to_owned())
        );
        assert_eq!(
            parse_cli_args(["parity-dump", "plan-gate", "ff5", "plan.json"]),
            Ok(CliCommand::ParityDump(ParityDumpCommand::PlanGate {
                game: GameKey::Ff5,
                plan_file: PathBuf::from("plan.json"),
            }))
        );
        assert_eq!(
            parse_cli_args(["parity-dump", "plan-gate", "ff5"]),
            Err(format!("计划文件 必须写一个值；{PARITY_DUMP_USAGE}"))
        );
        assert_eq!(
            parse_cli_args(["parity-dump", "sim-replay", "recording.json"]),
            Ok(CliCommand::ParityDump(ParityDumpCommand::SimReplay {
                recording: PathBuf::from("recording.json")
            }))
        );
        assert_eq!(
            parse_cli_args(["parity-dump", "sim-replay"]),
            Err(PARITY_DUMP_USAGE.to_owned())
        );
        assert_eq!(
            parse_cli_args(["parity-dump", "data-manifest"]),
            Err(PARITY_DUMP_USAGE.to_owned())
        );
        assert_eq!(
            parse_cli_args(["parity-dump", "data-manifest", "ff5", "--extra"]),
            Err(format!("不认识的参数「--extra」；{PARITY_DUMP_USAGE}"))
        );
        assert_eq!(
            parse_cli_args(["parity-dump", "data-messages"]),
            Err(PARITY_DUMP_USAGE.to_owned())
        );
        assert_eq!(
            parse_cli_args(["parity-dump", "data-messages", "ff5", "--extra"]),
            Err(format!("不认识的参数「--extra」；{PARITY_DUMP_USAGE}"))
        );
        assert_eq!(
            parse_cli_args(["parity-dump", "tools"]),
            Err(PARITY_DUMP_USAGE.to_owned())
        );
        assert_eq!(
            parse_cli_args(["parity-dump", "tools", "ff5", "--execute", "auto"]),
            Err("不认识的 execute 模式「auto」，AGP 模块只支持 none、sim、live。".to_owned())
        );
        assert_eq!(
            parse_cli_args(["parity-dump", "tools", "ff5", "--extra"]),
            Err(format!("不认识的参数「--extra」；{PARITY_DUMP_USAGE}"))
        );
    }

    #[test]
    fn parses_script_summaries_parity_args() {
        assert_eq!(
            parse_cli_args(["parity-dump", "script-summaries", "ff5"]),
            Ok(CliCommand::ParityDump(ParityDumpCommand::ScriptSummaries {
                game: GameKey::Ff5,
                part: None,
            }))
        );
        assert_eq!(
            parse_cli_args([
                "parity-dump",
                "script-summaries",
                "ff5",
                "--part",
                "sc_e_0001"
            ]),
            Ok(CliCommand::ParityDump(ParityDumpCommand::ScriptSummaries {
                game: GameKey::Ff5,
                part: Some("sc_e_0001".to_owned()),
            }))
        );
        assert_eq!(
            parse_cli_args(["parity-dump", "script-summaries", "FF5", "--part=sc_e_0001"]),
            Ok(CliCommand::ParityDump(ParityDumpCommand::ScriptSummaries {
                game: GameKey::Ff5,
                part: Some("sc_e_0001".to_owned()),
            }))
        );
        assert_eq!(
            parse_cli_args(["parity-dump", "script-summaries"]),
            Err(PARITY_DUMP_USAGE.to_owned())
        );
        assert_eq!(
            parse_cli_args(["parity-dump", "script-summaries", "ff5", "--part"]),
            Err("--part 必须跟一个值".to_owned())
        );
        assert_eq!(
            parse_cli_args(["parity-dump", "script-summaries", "ff5", "--extra"]),
            Err(format!("不认识的参数「--extra」；{PARITY_DUMP_USAGE}"))
        );
    }

    #[test]
    fn parses_data_gamedata_parity_args() {
        assert_eq!(
            parse_cli_args(["parity-dump", "data-gamedata", "ff5"]),
            Ok(CliCommand::ParityDump(ParityDumpCommand::DataGameData {
                game: GameKey::Ff5,
                part: None,
            }))
        );
        assert_eq!(
            parse_cli_args(["parity-dump", "data-gamedata", "ff5", "--part", "maps"]),
            Ok(CliCommand::ParityDump(ParityDumpCommand::DataGameData {
                game: GameKey::Ff5,
                part: Some("maps".to_owned()),
            }))
        );
        assert_eq!(
            parse_cli_args(["parity-dump", "data-gamedata", "FF5", "--part=indexes"]),
            Ok(CliCommand::ParityDump(ParityDumpCommand::DataGameData {
                game: GameKey::Ff5,
                part: Some("indexes".to_owned()),
            }))
        );
        assert_eq!(
            parse_cli_args(["parity-dump", "data-gamedata"]),
            Err(PARITY_DUMP_USAGE.to_owned())
        );
        assert_eq!(
            parse_cli_args(["parity-dump", "data-gamedata", "ff5", "--part"]),
            Err("--part 必须跟一个值".to_owned())
        );
        assert_eq!(
            parse_cli_args(["parity-dump", "data-gamedata", "ff5", "--extra"]),
            Err(format!("不认识的参数「--extra」；{PARITY_DUMP_USAGE}"))
        );
    }

    #[test]
    fn parses_flag_graph_parity_args() {
        assert_eq!(
            parse_cli_args(["parity-dump", "flag-graph", "ff5"]),
            Ok(CliCommand::ParityDump(ParityDumpCommand::FlagGraph {
                game: GameKey::Ff5,
                part: None,
            }))
        );
        assert_eq!(
            parse_cli_args(["parity-dump", "flag-graph", "ff5", "--part", "paths"]),
            Ok(CliCommand::ParityDump(ParityDumpCommand::FlagGraph {
                game: GameKey::Ff5,
                part: Some("paths".to_owned()),
            }))
        );
        assert_eq!(
            parse_cli_args(["parity-dump", "flag-graph", "FF5", "--part=nodes"]),
            Ok(CliCommand::ParityDump(ParityDumpCommand::FlagGraph {
                game: GameKey::Ff5,
                part: Some("nodes".to_owned()),
            }))
        );
        assert_eq!(
            parse_cli_args(["parity-dump", "flag-graph"]),
            Err(PARITY_DUMP_USAGE.to_owned())
        );
        assert_eq!(
            parse_cli_args(["parity-dump", "flag-graph", "ff5", "--part"]),
            Err("--part 必须跟一个值".to_owned())
        );
        assert_eq!(
            parse_cli_args(["parity-dump", "flag-graph", "ff5", "--extra"]),
            Err(format!("不认识的参数「--extra」；{PARITY_DUMP_USAGE}"))
        );
    }

    #[test]
    fn parses_chapter_sim_parity_args() {
        assert_eq!(
            parse_cli_args(["parity-dump", "chapter-sim", "ff5", "plan.json"]),
            Ok(CliCommand::ParityDump(ParityDumpCommand::ChapterSim {
                game: GameKey::Ff5,
                plan_file: PathBuf::from("plan.json"),
                from: None,
            }))
        );
        assert_eq!(
            parse_cli_args([
                "parity-dump",
                "chapter-sim",
                "FF5",
                "plan.json",
                "--from",
                "2:3",
            ]),
            Ok(CliCommand::ParityDump(ParityDumpCommand::ChapterSim {
                game: GameKey::Ff5,
                plan_file: PathBuf::from("plan.json"),
                from: Some(ResumePosition {
                    segment: 1,
                    station: 2,
                }),
            }))
        );
        assert_eq!(
            parse_cli_args([
                "parity-dump",
                "chapter-sim",
                "ff5",
                "plan.json",
                "--from=1:4"
            ]),
            Ok(CliCommand::ParityDump(ParityDumpCommand::ChapterSim {
                game: GameKey::Ff5,
                plan_file: PathBuf::from("plan.json"),
                from: Some(ResumePosition {
                    segment: 0,
                    station: 3,
                }),
            }))
        );
        assert_eq!(
            parse_cli_args(["parity-dump", "chapter-sim", "ff5"]),
            Err(format!("计划文件 必须写一个值；{PARITY_DUMP_USAGE}"))
        );
        assert_eq!(
            parse_cli_args(["parity-dump", "chapter-sim", "ff5", "plan.json", "--extra"]),
            Err(format!("不认识的参数「--extra」；{PARITY_DUMP_USAGE}"))
        );
    }
}
