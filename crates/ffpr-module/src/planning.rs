//! Offline planning service backing the four model-facing planning tools (`docs/rust-plan.md` §2).
//!
//! Corresponds to TypeScript `src/host/dsh/planning.ts`: turns the planner's offline loaders into
//! `read_chapter_facts`, `read_guide`, `submit_chapter_plan`, and `chapter_status`, and maintains
//! the durable chapter ownership gate. Structural validation (`validate_chapter_plan`), static
//! data gate (`check_plan_against_data`), and fake-game preflight (`SimChapterPreflight`) must all
//! pass before a plan is atomically written to `chapter-plan-<game>.json`.
//!
//! Offline progress comes solely from the runner's progress file and saved chapter end snapshots,
//! never from a game host (task 72).
//!
//! 11-11: the AI plans once and then leaves; execution never calls a model. The old step-by-step
//! game tools are not migrated (`docs/migration-plan.md` §5).

use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::Arc;

use anyhow::{anyhow, bail};
use async_trait::async_trait;
use ffpr_data::shared::{Env, deps_dir};
use ffpr_data::{FlagGraph, FlagState, GameData, flag_key, load_flag_graph, load_game_data};
use ffpr_planner::chapters::{chapter_by_number, current_chapter};
use ffpr_planner::facts::{
    ChapterFacts, ChapterFlagRange, LoadChapterFactsOptions, chapter_facts_text_with_limit,
    chapter_flag_range, load_chapter_facts,
};
use ffpr_planner::gate::{
    ChapterPreflight, DEFAULT_PREFLIGHT_TIMEOUT_MS, GateOptions, GateProblem, GateSeverity,
    PreflightRequest, PreflightResult, PreflightSignal, check_plan_against_data,
    format_gate_problem,
};
use ffpr_planner::guide::{load_guide, read_guide_aliases};
use ffpr_runner::{
    ChapterPlan, ChapterPlanStore, ChapterProgress, ChapterProgressStatus, ChapterStationStatus,
    chapter_plan_path, chapter_progress_path, is_chapter_plan, read_chapter_plan,
    read_chapter_progress, validate_chapter_plan,
};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::chapter_exec::ChapterWarnFn;
use crate::cli::ExecuteMode;
use crate::gate::{ChapterGate, ChapterOwner, ChapterOwnerPhase, chapter_busy_text, owner_of};
use crate::preflight::{
    LoadPreflightStartOptions, SimChapterPreflight, SimChapterPreflightOptions,
    latest_chapter_end_number, load_preflight_start,
};

const STORY_FLAG: &str = "ScenarioFlag1";

/// Default character limit for `read_chapter_facts` text output.
pub const DEFAULT_FACTS_LIMIT: usize = 32_000;

/// Default character limit for `read_guide` text output.
pub const DEFAULT_GUIDE_LIMIT: usize = 20_000;

/// The AI-facing name of each execution mode; the text always says which one is active.
pub const fn execute_label(execute: ExecuteMode) -> &'static str {
    match execute {
        ExecuteMode::None => "execute=none，只保存不执行",
        ExecuteMode::Sim => "execute=sim，假游戏",
        ExecuteMode::Live => "execute=live，真机",
    }
}

/// Argument passed to `read_guide`: either a zero-based walkthrough section index or a section
/// title query.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GuideSectionArg {
    Index(i64),
    Title(String),
}

/// Result of one `submit_chapter_plan` check/save attempt.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SubmitOutcome {
    pub text: String,
    pub accepted: bool,
    pub problems: Option<Vec<String>>,
}

/// Loaded game data and optional flag graph passed to a host preflight factory.
pub struct HostPreflightInput {
    pub data: Arc<GameData>,
    pub graph: Option<FlagGraph>,
}

/// Host factory constructing a [`ChapterPreflight`] after the static data gate succeeds.
pub type HostPreflightFactory =
    Arc<dyn Fn(HostPreflightInput) -> Box<dyn ChapterPreflight> + Send + Sync>;

/// Optional post-save execution handoff hook (kept for unit-test parity with `dsh/planning.ts`;
/// AGP itself runs `run_chapter_step` in a separate framework execution phase).
pub type ChapterHandoffFn = Arc<
    dyn for<'a> Fn(
            &'a ChapterPlan,
            &'a CancellationToken,
        ) -> Pin<Box<dyn Future<Output = Result<(), String>> + Send + 'a>>
        + Send
        + Sync,
>;

/// Configuration options for [`PlanningService`].
pub struct PlanningServiceOptions {
    pub game: String,
    pub gate: ChapterGate,
    /// Execution switch; defaults to `ExecuteMode::None`, which never starts an executor.
    pub execute: ExecuteMode,
    pub env: Option<Env>,
    /// Test seam; production uses `chapter_plan_path(game, env)`.
    pub plan_path: Option<PathBuf>,
    /// Test seam; production uses `chapter_progress_path(game, env)`.
    pub progress_path: Option<PathBuf>,
    pub facts_limit: Option<usize>,
    pub guide_limit: Option<usize>,
    /// Optional handoff callback (used by unit tests; `None` in AGP production mode).
    pub handoff: Option<ChapterHandoffFn>,
    /// Fake-game pre-run assembled by host. Without it a submission is refused, never silently
    /// saved after only the static gate.
    pub preflight: Option<HostPreflightFactory>,
    /// Wall-clock cap for the whole pre-run; defaults to [`DEFAULT_PREFLIGHT_TIMEOUT_MS`].
    pub preflight_timeout_ms: Option<i64>,
    /// Warnings that must not end a turn, for example a corrupt progress file on refresh.
    pub warn: Option<ChapterWarnFn>,
}

/// Minimal planning backend consumed by the AGP module and tool dispatcher. [`PlanningService`]
/// implements it in production; unit tests may supply a lightweight fake.
#[async_trait]
pub trait PlanningBackend: Send + Sync {
    fn owner(&self) -> Option<ChapterOwner>;

    async fn refresh_owner(&self, cancel: &CancellationToken) -> anyhow::Result<()>;

    async fn facts(
        &self,
        chapter: Option<i64>,
        cancel: &CancellationToken,
    ) -> anyhow::Result<String>;

    async fn guide(
        &self,
        section: GuideSectionArg,
        cancel: &CancellationToken,
    ) -> anyhow::Result<String>;

    async fn submit(
        &self,
        value: &Value,
        cancel: &CancellationToken,
    ) -> anyhow::Result<SubmitOutcome>;

    async fn status(&self, cancel: &CancellationToken) -> anyhow::Result<String>;
}

/// ECMAScript whitespace (`WhiteSpace` + `LineTerminator`), matching JS `String.prototype.trim`.
pub(crate) fn is_js_whitespace(ch: char) -> bool {
    (ch.is_whitespace() && ch != '\u{0085}') || ch == '\u{FEFF}'
}

/// Trims ECMAScript whitespace from both ends, matching JS `String.prototype.trim`.
pub(crate) fn js_trim(value: &str) -> &str {
    value.trim_matches(is_js_whitespace)
}

/// Converts whole JSON floats within JS safe-integer range into JSON integers so validated JS
/// plans (e.g. `version: 2.0`) deserialize cleanly into `ChapterPlan`.
pub(crate) fn normalize_whole_floats(value: &Value) -> Value {
    match value {
        Value::Number(number) => {
            if number.as_i64().is_some() || number.as_u64().is_some() {
                return value.clone();
            }
            if let Some(float) = number.as_f64()
                && float.is_finite()
                && float.fract() == 0.0
                && (-9_007_199_254_740_991.0..=9_007_199_254_740_991.0).contains(&float)
            {
                return Value::Number(serde_json::Number::from(float as i64));
            }
            value.clone()
        }
        Value::Array(items) => Value::Array(items.iter().map(normalize_whole_floats).collect()),
        Value::Object(map) => Value::Object(
            map.iter()
                .map(|(key, val)| (key.clone(), normalize_whole_floats(val)))
                .collect(),
        ),
        _ => value.clone(),
    }
}

/// Deserializes a `ChapterPlan` that has already passed `validate_chapter_plan` / `is_chapter_plan`.
pub(crate) fn deserialize_chapter_plan(value: &Value) -> Option<ChapterPlan> {
    serde_json::from_value(value.clone())
        .or_else(|_| serde_json::from_value(normalize_whole_floats(value)))
        .ok()
}

/// The chapter's approximate starting flags from a story flag range. Every earlier `ScenarioFlag1`
/// before `flag_range.start` is taken as set (`1`).
pub fn chapter_start_flags_from_range(flag_range: Option<ChapterFlagRange>) -> FlagState {
    let Some(range) = flag_range else {
        return FlagState::new();
    };
    let mut flags = FlagState::new();
    for index in 1..range.start {
        flags.insert(flag_key(STORY_FLAG, index), 1);
    }
    flags
}

/// The chapter's approximate starting flags from a [`ChapterFacts`] sheet (`chapterStartFlags`).
pub fn chapter_start_flags(facts: &ChapterFacts) -> FlagState {
    chapter_start_flags_from_range(facts.flag_range)
}

pub(crate) fn problem_lines(problems: &[&GateProblem]) -> String {
    problems
        .iter()
        .map(|problem| format!("- {}", format_gate_problem(problem)))
        .collect::<Vec<_>>()
        .join("\n")
}

pub(crate) fn warning_section(lines: &[String]) -> String {
    if lines.is_empty() {
        return String::new();
    }
    let joined = lines
        .iter()
        .map(|line| format!("- {line}"))
        .collect::<Vec<_>>()
        .join("\n");
    format!("\n提醒（不影响提交）：\n{joined}")
}

fn truncate(text: &str, limit: usize) -> String {
    let count = text.chars().count();
    if count <= limit {
        return text.to_owned();
    }
    let suffix = "\n…(太长，后面省略)";
    let tail_len = suffix.chars().count();
    if limit <= tail_len {
        return suffix.chars().take(limit).collect();
    }
    let prefix: String = text.chars().take(limit - tail_len).collect();
    format!("{prefix}{suffix}")
}

struct StationCounts {
    total: usize,
    done: usize,
    skipped: usize,
    current: Option<i64>,
}

fn station_counts(progress: &ChapterProgress) -> StationCounts {
    let mut total = 0;
    let mut done = 0;
    let mut skipped = 0;
    let mut current = None;
    for segment in &progress.segments {
        for station in &segment.stations {
            total += 1;
            match station.status {
                ChapterStationStatus::Done => done += 1,
                ChapterStationStatus::Skipped => skipped += 1,
                ChapterStationStatus::Current => current = Some(station.index),
                ChapterStationStatus::Pending | ChapterStationStatus::Failed => {}
            }
        }
    }
    StationCounts {
        total,
        done,
        skipped,
        current,
    }
}

fn plan_station_count(plan: &ChapterPlan) -> usize {
    plan.segments
        .iter()
        .map(|segment| segment.stations.len())
        .sum()
}

fn done_line(progress: &ChapterProgress) -> String {
    let counts = station_counts(progress);
    let skipped = if counts.skipped == 0 {
        String::new()
    } else {
        format!("，跳过 {} 站", counts.skipped)
    };
    format!("{}/{} 站完成{skipped}", counts.done, counts.total)
}

fn status_text(
    plan: Option<&ChapterPlan>,
    progress: Option<&ChapterProgress>,
    plan_problem: Option<&str>,
    progress_problem: Option<&str>,
    execute: ExecuteMode,
) -> String {
    let mut problems = Vec::new();
    if let Some(problem) = plan_problem {
        problems.push(format!("读章计划失败：{problem}"));
    }
    if let Some(problem) = progress_problem {
        problems.push(format!("读章进度失败：{problem}"));
    }
    let suffix = if problems.is_empty() {
        String::new()
    } else {
        format!("\n{}", problems.join("\n"))
    };
    let mode = execute_label(execute);
    if let Some(progress) = progress {
        let counts = station_counts(progress);
        let chapter = progress.chapter;
        let done = done_line(progress);
        return match progress.status {
            ChapterProgressStatus::Running => {
                let total_segments = if plan.is_some_and(|p| p.chapter == chapter) {
                    plan.map_or(progress.segments.len(), |p| p.segments.len())
                } else {
                    progress.segments.len()
                };
                let ongoing = match counts.current {
                    None => String::new(),
                    Some(index) => format!("，正在第 {} 站", index + 1),
                };
                format!(
                    "第 {chapter} 章：执行中（{mode}）。第 {}/{total_segments} 段，{done}{ongoing}。{suffix}",
                    progress.segment + 1
                )
            }
            ChapterProgressStatus::Blocked => {
                let reason = progress
                    .blocked_text
                    .as_deref()
                    .or_else(|| {
                        progress
                            .previous_exception
                            .as_ref()
                            .map(|ex| ex.detail.as_str())
                    })
                    .unwrap_or("执行器停下来等修复");
                format!("第 {chapter} 章：阻塞（{mode}）。{reason}（{done}）。{suffix}")
            }
            ChapterProgressStatus::Done => {
                format!("第 {chapter} 章：完成（{mode}）。{done}。{suffix}")
            }
            ChapterProgressStatus::Aborted => {
                let reason = progress.blocked_text.as_deref().unwrap_or("执行被主动中止");
                format!("第 {chapter} 章：已中止（{mode}）。{reason}（{done}）。{suffix}")
            }
            ChapterProgressStatus::Exception => {
                let reason = progress
                    .blocked_text
                    .as_deref()
                    .or_else(|| {
                        progress
                            .previous_exception
                            .as_ref()
                            .map(|ex| ex.detail.as_str())
                    })
                    .unwrap_or("执行器异常停止");
                format!("第 {chapter} 章：异常停止（{mode}）。{reason}（{done}）。{suffix}")
            }
        };
    }
    if let Some(plan) = plan {
        if execute == ExecuteMode::None {
            return format!(
                "第 {} 章：计划已通过，未执行（execute=none）。计划已保存（{} 段、{} 站）；没有执行器会接手，可以继续规划下一章。{suffix}",
                plan.chapter,
                plan.segments.len(),
                plan_station_count(plan)
            );
        }
        return format!(
            "第 {} 章：等待执行（{mode}）。计划已提交（{} 段、{} 站），执行器还没开始；这期间不要改计划。{suffix}",
            plan.chapter,
            plan.segments.len(),
            plan_station_count(plan)
        );
    }
    format!("还没有提交任何章计划。先用 read_chapter_facts 取当前章的事实单。{suffix}")
}

/// The chapter to plan now from offline facts only. A finished progress record or a saved end
/// snapshot both mean that chapter is behind us, so the next one starts after whichever is
/// further along. `None` means chapter 23 is done or the recorded number is outside the table.
pub fn next_chapter_number(
    progress: Option<&ChapterProgress>,
    end_chapter: Option<i64>,
) -> Option<i64> {
    let from_progress = current_chapter(progress).map(|range| range.chapter);
    let from_snapshot = end_chapter.map(|chapter| chapter + 1);
    let next = from_progress.unwrap_or(0).max(from_snapshot.unwrap_or(0));
    chapter_by_number(next).map(|range| range.chapter)
}

struct TokenPreflightSignal<'a>(&'a CancellationToken);

impl PreflightSignal for TokenPreflightSignal<'_> {
    fn is_cancelled(&self) -> bool {
        self.0.is_cancelled()
    }
}

/// Builds the default [`SimChapterPreflight`] factory for `(game, env)`.
pub fn default_sim_preflight_factory(game: String, env: Env) -> HostPreflightFactory {
    Arc::new(move |input: HostPreflightInput| {
        Box::new(SimChapterPreflight::new(SimChapterPreflightOptions {
            game: game.clone(),
            data: input.data,
            graph: input.graph,
            env: Some(env.clone()),
            now: None,
        }))
    })
}

/// Offline planning service implementing the four planning tools and chapter ownership tracking.
pub struct PlanningService {
    game: String,
    execute: ExecuteMode,
    gate: ChapterGate,
    env: Env,
    plan_path: PathBuf,
    progress_path: PathBuf,
    facts_limit: usize,
    guide_limit: usize,
    handoff: Option<ChapterHandoffFn>,
    preflight: Option<HostPreflightFactory>,
    preflight_timeout_ms: i64,
    warn: Option<ChapterWarnFn>,
}

impl PlanningService {
    /// Creates a new planning service.
    pub fn new(options: PlanningServiceOptions) -> Self {
        let env = options.env.unwrap_or_else(Env::process);
        let plan_path = options
            .plan_path
            .unwrap_or_else(|| chapter_plan_path(&options.game, &env));
        let progress_path = options
            .progress_path
            .unwrap_or_else(|| chapter_progress_path(&options.game, &env));
        Self {
            game: options.game,
            execute: options.execute,
            gate: options.gate,
            env,
            plan_path,
            progress_path,
            facts_limit: options.facts_limit.unwrap_or(DEFAULT_FACTS_LIMIT),
            guide_limit: options.guide_limit.unwrap_or(DEFAULT_GUIDE_LIMIT),
            handoff: options.handoff,
            preflight: options.preflight,
            preflight_timeout_ms: options
                .preflight_timeout_ms
                .unwrap_or(DEFAULT_PREFLIGHT_TIMEOUT_MS),
            warn: options.warn,
        }
    }

    /// Returns the configured game key.
    pub fn game(&self) -> &str {
        &self.game
    }

    /// Returns the configured execution mode.
    pub const fn execute(&self) -> ExecuteMode {
        self.execute
    }

    /// Returns the current in-memory chapter owner.
    pub fn owner(&self) -> Option<ChapterOwner> {
        self.gate.current()
    }

    /// The chapter to plan now, or `None` after chapter 23 is done. Both the progress file and the
    /// pre-run's end snapshots are local files, so this works with no game host connected.
    pub async fn current_chapter_number(
        &self,
        cancel: &CancellationToken,
    ) -> anyhow::Result<Option<i64>> {
        let (progress, end_chapter) = tokio::try_join!(
            async {
                read_chapter_progress(&self.game, Some(&self.progress_path), cancel)
                    .await
                    .map_err(|error| anyhow!(error.to_string()))
            },
            latest_chapter_end_number(&self.game, &self.env, Some(cancel)),
        )?;
        Ok(next_chapter_number(progress.as_ref(), end_chapter))
    }

    /// `read_chapter_facts`: the current chapter's sheet, or a requested one.
    pub async fn facts(
        &self,
        chapter: Option<i64>,
        cancel: &CancellationToken,
    ) -> anyhow::Result<String> {
        let target = match chapter {
            Some(ch) => Some(ch),
            None => self.current_chapter_number(cancel).await?,
        };
        let Some(target) = target else {
            return Ok("第 23 章已经完成，没有下一章可规划。".to_owned());
        };
        let facts = load_chapter_facts(&LoadChapterFactsOptions {
            game: &self.game,
            chapter: target,
            env: Some(&self.env),
            cancel: Some(cancel),
            opened_treasure_flags: None,
        })
        .await
        .map_err(|error| anyhow!(error.to_string()))?;
        Ok(chapter_facts_text_with_limit(&facts, self.facts_limit))
    }

    /// `read_guide`: one section of the cached walkthrough, by zero-based index or title.
    pub async fn guide(
        &self,
        section: GuideSectionArg,
        cancel: &CancellationToken,
    ) -> anyhow::Result<String> {
        if cancel.is_cancelled() {
            bail!("操作已取消");
        }
        let game = self.game.clone();
        let deps = deps_dir(&self.env);
        let loaded = tokio::task::spawn_blocking(move || load_guide(&game, Some(&deps)))
            .await
            .map_err(|error| anyhow!("读取攻略缓存任务失败：{error}"))?
            .map_err(|error| anyhow!(error.to_string()))?;
        if cancel.is_cancelled() {
            bail!("操作已取消");
        }
        let Some(guide) = loaded.guide else {
            return Ok(loaded.message);
        };
        match section {
            GuideSectionArg::Index(index) => {
                let Some(idx) = usize::try_from(index)
                    .ok()
                    .filter(|&i| i < guide.walkthrough.len())
                else {
                    return Ok(format!(
                        "攻略里没有第 {index} 节；缓存里共 {} 节，序章是 0，正文从 1 开始。",
                        guide.walkthrough.len()
                    ));
                };
                let entry = &guide.walkthrough[idx];
                Ok(truncate(
                    &format!("【{}】\n{}", entry.title, entry.text),
                    self.guide_limit,
                ))
            }
            GuideSectionArg::Title(raw) => {
                let wanted = js_trim(&raw);
                if wanted.is_empty() {
                    return Ok("read_guide 要写小节标题或它在攻略里的节号（序章是 0）。".to_owned());
                }
                let wanted_lower = wanted.to_lowercase();
                let exact = guide
                    .walkthrough
                    .iter()
                    .find(|entry| entry.title.to_lowercase() == wanted_lower);
                let entry = exact.or_else(|| guide.sections_for(wanted).into_iter().next());
                let Some(entry) = entry else {
                    return Ok(format!(
                        "攻略缓存里没有「{wanted}」这一节；先用 read_chapter_facts 看本章的节名。"
                    ));
                };
                Ok(truncate(
                    &format!("【{}】\n{}", entry.title, entry.text),
                    self.guide_limit,
                ))
            }
        }
    }

    /// `submit_chapter_plan`: structural check, data gate, fake-game pre-run, save, handoff.
    pub async fn submit(
        &self,
        value: &Value,
        cancel: &CancellationToken,
    ) -> anyhow::Result<SubmitOutcome> {
        if let Some(owner) = self.gate.current() {
            return Ok(SubmitOutcome {
                text: chapter_busy_text(owner),
                accepted: false,
                problems: None,
            });
        }

        let validation = validate_chapter_plan(value);
        if !validation.ok {
            let problems = validation
                .problems
                .iter()
                .map(|problem| format!("- {problem}"))
                .collect::<Vec<_>>()
                .join("\n");
            return Ok(SubmitOutcome {
                text: format!("章计划没有通过结构校验，请改好再交：\n{problems}"),
                accepted: false,
                problems: Some(validation.problems),
            });
        }
        if !is_chapter_plan(value) {
            return Ok(SubmitOutcome {
                text: "章计划没有通过结构校验，请改好再交。".to_owned(),
                accepted: false,
                problems: None,
            });
        }
        let Some(plan) = deserialize_chapter_plan(value) else {
            return Ok(SubmitOutcome {
                text: "章计划没有通过结构校验，请改好再交。".to_owned(),
                accepted: false,
                problems: None,
            });
        };

        let load_game = self.game.clone();
        let load_env = self.env.clone();
        let load_chapter = plan.chapter;
        let loaded = tokio::task::spawn_blocking(
            move || -> anyhow::Result<(Arc<GameData>, FlagGraph, Option<ChapterFlagRange>)> {
                if chapter_by_number(load_chapter).is_none() {
                    bail!("没有第 {load_chapter} 章，只有 1–23 章");
                }
                let data =
                    load_game_data(&load_game, &load_env).map_err(|error| anyhow!("{error}"))?;
                let graph =
                    load_flag_graph(&load_game, &load_env).map_err(|error| anyhow!("{error}"))?;
                let deps = deps_dir(&load_env);
                let guide =
                    load_guide(&load_game, Some(&deps)).map_err(|error| anyhow!("{error}"))?;
                let aliases = read_guide_aliases(&load_game, Some(&deps))
                    .map_err(|error| anyhow!("{error}"))?;
                let flag_range = chapter_flag_range(
                    load_chapter,
                    &data,
                    guide.guide.as_ref(),
                    &aliases.aliases,
                    &graph.nodes,
                );
                Ok((data, graph, flag_range))
            },
        )
        .await;
        let (data, graph, flag_range) = match loaded {
            Ok(Ok(parts)) => parts,
            Ok(Err(error)) => {
                return Ok(SubmitOutcome {
                    text: format!("取游戏数据做关口失败，计划没有保存：{error}"),
                    accepted: false,
                    problems: None,
                });
            }
            Err(error) => {
                return Ok(SubmitOutcome {
                    text: format!("取游戏数据做关口失败，计划没有保存：{error}"),
                    accepted: false,
                    problems: None,
                });
            }
        };
        if cancel.is_cancelled() {
            bail!("操作已取消");
        }

        let initial_flags = chapter_start_flags_from_range(flag_range);
        let result = check_plan_against_data(
            &plan,
            &data,
            GateOptions {
                flag_graph: Some(&graph),
                initial_flags: Some(&initial_flags),
            },
        );
        let blocking: Vec<&GateProblem> = result
            .problems
            .iter()
            .filter(|problem| problem.severity == GateSeverity::Reject)
            .collect();
        let static_warnings: Vec<String> = result
            .problems
            .iter()
            .filter(|problem| problem.severity == GateSeverity::Warning)
            .map(format_gate_problem)
            .collect();
        if !result.ok {
            let formatted_blocking: Vec<String> = blocking
                .iter()
                .map(|problem| format_gate_problem(problem))
                .collect();
            return Ok(SubmitOutcome {
                text: format!(
                    "章计划被退回，按下面的问题改好再交：\n{}{}",
                    problem_lines(&blocking),
                    warning_section(&static_warnings)
                ),
                accepted: false,
                problems: Some(formatted_blocking),
            });
        }

        let Some(factory) = &self.preflight else {
            return Ok(SubmitOutcome {
                text: "没有配置假游戏预跑，计划没有保存。".to_owned(),
                accepted: false,
                problems: None,
            });
        };

        let start = match load_preflight_start(LoadPreflightStartOptions {
            game: self.game.clone(),
            chapter: plan.chapter,
            data: Arc::clone(&data),
            env: Some(self.env.clone()),
            signal: Some(cancel.clone()),
        })
        .await
        {
            Ok(start) => start,
            Err(error) => {
                if cancel.is_cancelled() {
                    bail!("操作已取消");
                }
                return Ok(SubmitOutcome {
                    text: format!("章计划没有通过假游戏预跑，计划没有保存：{error}"),
                    accepted: false,
                    problems: None,
                });
            }
        };

        let preflight_runner = factory(HostPreflightInput {
            data: Arc::clone(&data),
            graph: Some(graph),
        });
        let request = PreflightRequest {
            plan: plan.clone(),
            start,
            timeout_ms: Some(self.preflight_timeout_ms),
        };
        let preflight_signal = TokenPreflightSignal(cancel);
        let preflight: PreflightResult = match tokio::select! {
            biased;
            _ = cancel.cancelled() => Err("操作已取消".to_owned()),
            res = preflight_runner.run(&request, Some(&preflight_signal)) => res,
        } {
            Ok(res) => res,
            Err(error) => {
                if cancel.is_cancelled() {
                    bail!("操作已取消");
                }
                return Ok(SubmitOutcome {
                    text: format!("章计划没有通过假游戏预跑，计划没有保存：{error}"),
                    accepted: false,
                    problems: None,
                });
            }
        };

        let mut all_warnings = static_warnings;
        all_warnings.extend(preflight.warnings);
        let warning_text = warning_section(&all_warnings);
        if !preflight.ok {
            let lines = preflight
                .problems
                .iter()
                .map(|problem| format!("- {problem}"))
                .collect::<Vec<_>>()
                .join("\n");
            return Ok(SubmitOutcome {
                text: format!(
                    "章计划被退回：假游戏预跑没通过，按下面的问题改好再交：\n{lines}{warning_text}"
                ),
                accepted: false,
                problems: Some(preflight.problems),
            });
        }

        let save_result: Result<(), String> = async {
            let mut store = ChapterPlanStore::load(&self.game, Some(&self.plan_path), cancel)
                .await
                .map_err(|error| error.to_string())?;
            store
                .save(&plan, cancel)
                .await
                .map_err(|error| error.to_string())
        }
        .await;
        if let Err(error) = save_result {
            return Ok(SubmitOutcome {
                text: format!("章计划通过了检查，但保存失败：{error}"),
                accepted: false,
                problems: None,
            });
        }

        if self.execute == ExecuteMode::None {
            self.gate.clear();
            return Ok(SubmitOutcome {
                text: format!(
                    "第 {} 章计划已通过并保存：未执行（{}）。没有执行器会接手；可以接着读下一章的事实单，继续规划。{warning_text}",
                    plan.chapter,
                    execute_label(self.execute)
                ),
                accepted: true,
                problems: None,
            });
        }
        self.gate.submitted(&plan);

        let mut handoff_note = String::new();
        if let Some(handoff) = &self.handoff
            && let Err(error) = handoff(&plan, cancel).await
        {
            handoff_note =
                format!("\n计划已经保存，但启动执行器失败：{error}；章状态保持等待执行。");
        }
        Ok(SubmitOutcome {
            text: format!(
                "已提交，执行器将接手第 {} 章（{}）。这一轮到此结束，不要再调用任何工具；执行期间只有 chapter_status 可用。{handoff_note}{warning_text}",
                plan.chapter,
                execute_label(self.execute)
            ),
            accepted: true,
            problems: None,
        })
    }

    /// `chapter_status`: the Chinese phase summary, and the refresh point for the guard.
    pub async fn status(&self, cancel: &CancellationToken) -> String {
        let mut plan = None;
        let mut progress = None;
        let mut plan_problem = None;
        let mut progress_problem = None;
        match read_chapter_plan(&self.game, Some(&self.plan_path), cancel).await {
            Ok(loaded) => plan = loaded,
            Err(error) => plan_problem = Some(error.to_string()),
        }
        match read_chapter_progress(&self.game, Some(&self.progress_path), cancel).await {
            Ok(loaded) => progress = loaded,
            Err(error) => progress_problem = Some(error.to_string()),
        }
        if plan_problem.is_none() && progress_problem.is_none() {
            self.adopt(plan.as_ref(), progress.as_ref());
        }
        status_text(
            plan.as_ref(),
            progress.as_ref(),
            plan_problem.as_deref(),
            progress_problem.as_deref(),
            self.execute,
        )
    }

    /// Adopt the durable owner, except that `execute=none` has no executor to wait for: a saved
    /// plan alone must not keep the model out of the next chapter. A real `running`/`blocked`
    /// progress record still owns its chapter.
    fn adopt(&self, plan: Option<&ChapterPlan>, progress: Option<&ChapterProgress>) {
        let owner = owner_of(plan, progress);
        if self.execute == ExecuteMode::None
            && owner.is_some_and(|item| item.phase == ChapterOwnerPhase::Waiting)
        {
            self.gate.clear();
            return;
        }
        self.gate.adopt(plan, progress);
    }

    /// Adopt the durable owner at the first step of a session/turn. A corrupt file is logged
    /// instead of ending the turn: the previous in-memory owner stays, which is the safe direction.
    pub async fn refresh_owner(&self, cancel: &CancellationToken) -> anyhow::Result<()> {
        let joined = tokio::try_join!(
            read_chapter_plan(&self.game, Some(&self.plan_path), cancel),
            read_chapter_progress(&self.game, Some(&self.progress_path), cancel),
        );
        match joined {
            Ok((plan, progress)) => {
                self.adopt(plan.as_ref(), progress.as_ref());
                Ok(())
            }
            Err(error) => {
                if cancel.is_cancelled() {
                    bail!("操作已取消");
                }
                if let Some(warn) = &self.warn {
                    warn(&format!("读章状态失败，沿用上一轮的所有权：{error}"));
                }
                Ok(())
            }
        }
    }
}

#[async_trait]
impl PlanningBackend for PlanningService {
    fn owner(&self) -> Option<ChapterOwner> {
        PlanningService::owner(self)
    }

    async fn refresh_owner(&self, cancel: &CancellationToken) -> anyhow::Result<()> {
        PlanningService::refresh_owner(self, cancel).await
    }

    async fn facts(
        &self,
        chapter: Option<i64>,
        cancel: &CancellationToken,
    ) -> anyhow::Result<String> {
        PlanningService::facts(self, chapter, cancel).await
    }

    async fn guide(
        &self,
        section: GuideSectionArg,
        cancel: &CancellationToken,
    ) -> anyhow::Result<String> {
        PlanningService::guide(self, section, cancel).await
    }

    async fn submit(
        &self,
        value: &Value,
        cancel: &CancellationToken,
    ) -> anyhow::Result<SubmitOutcome> {
        PlanningService::submit(self, value, cancel).await
    }

    async fn status(&self, cancel: &CancellationToken) -> anyhow::Result<String> {
        Ok(PlanningService::status(self, cancel).await)
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::future::Future;
    use std::path::{Path, PathBuf};
    use std::pin::Pin;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use ffpr_data::FlagState;
    use ffpr_data::shared::Env;
    use ffpr_planner::facts::{ChapterFacts, ChapterFlagRange};
    use ffpr_planner::gate::{
        ChapterPreflight, PreflightGoalResult, PreflightGoalStatus, PreflightRequest,
        PreflightResult, PreflightSignal,
    };
    use ffpr_runner::{
        ChapterBossLostFallback, ChapterFallback, ChapterPlan, ChestReference, EventReference,
        MapReference, PlanEquipMode, PlanPrep, PlanStation, PlanStationAction,
        ProgressStartOptions, SegmentPlan, StationTarget, block_chapter, finish_chapter,
        new_chapter_progress, write_chapter_progress,
    };
    use tokio_util::sync::CancellationToken;

    use crate::cli::ExecuteMode;
    use crate::gate::{ChapterGate, ChapterOwner, ChapterOwnerPhase, check_chapter_tool_guard};

    use super::{
        GuideSectionArg, HostPreflightFactory, PlanningService, PlanningServiceOptions,
        chapter_start_flags, next_chapter_number,
    };

    fn repo_root() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
    }

    fn gate_deps() -> PathBuf {
        repo_root().join("test/fixtures/planner/gate/deps")
    }

    fn guide_deps() -> PathBuf {
        repo_root().join("test/fixtures/host/dsh/guide/deps")
    }

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new(label: &str) -> Self {
            static COUNTER: AtomicUsize = AtomicUsize::new(0);
            let id = COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir()
                .join(format!("ffpr-planning-{label}-{}-{id}", std::process::id()));
            fs::create_dir_all(&path).expect("create temp dir");
            Self { path }
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn gate_env() -> Env {
        let dir = gate_deps().to_string_lossy().into_owned();
        Env::from_pairs([
            ("FFPR_DEPS", dir.as_str()),
            ("FFPR_GAME_EXPORT", dir.as_str()),
        ])
    }

    fn make_plan(chapter: i64) -> ChapterPlan {
        ChapterPlan {
            version: 2,
            chapter,
            goal: "测试章".to_owned(),
            end_event: Some(EventReference {
                map_id: 501,
                file: "ev_gate.json".to_owned(),
                entity_id: 2,
                name: None,
            }),
            segments: vec![SegmentPlan {
                version: 2,
                index: 0,
                section: "测试段".to_owned(),
                goal: "测试段目标".to_owned(),
                prep: PlanPrep {
                    jobs: Vec::new(),
                    equip: PlanEquipMode::Optimize,
                    buy: Vec::new(),
                    rows: Vec::new(),
                },
                stations: vec![
                    PlanStation {
                        index: 0,
                        target: StationTarget::Map(MapReference {
                            map_id: 501,
                            name: None,
                        }),
                        do_action: PlanStationAction::Move,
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
                            flag_id: 11,
                            name: None,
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
            }],
            growth: Vec::new(),
            fallback: ChapterFallback {
                retries: 1,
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

    struct StubPreflight {
        result: PreflightResult,
        calls: Option<Arc<AtomicUsize>>,
    }

    impl ChapterPreflight for StubPreflight {
        fn run<'a>(
            &'a self,
            _request: &'a PreflightRequest,
            _signal: Option<&'a dyn PreflightSignal>,
        ) -> Pin<Box<dyn Future<Output = Result<PreflightResult, String>> + Send + 'a>> {
            if let Some(calls) = &self.calls {
                calls.fetch_add(1, Ordering::SeqCst);
            }
            let result = self.result.clone();
            Box::pin(async move { Ok(result) })
        }
    }

    fn passed_preflight_factory() -> HostPreflightFactory {
        Arc::new(|_| {
            Box::new(StubPreflight {
                result: PreflightResult {
                    ok: true,
                    stations: Vec::new(),
                    goal: PreflightGoalResult {
                        status: PreflightGoalStatus::Met,
                        detail: "测试章目标已核对".to_owned(),
                    },
                    problems: Vec::new(),
                    warnings: Vec::new(),
                    timeout: false,
                    duration_ms: 0,
                },
                calls: None,
            })
        })
    }

    fn service_with(
        temp: &TempDir,
        name: &str,
        gate: ChapterGate,
        preflight: HostPreflightFactory,
    ) -> PlanningService {
        PlanningService::new(PlanningServiceOptions {
            game: "ff5".to_owned(),
            gate,
            execute: ExecuteMode::Sim,
            env: Some(gate_env()),
            plan_path: Some(temp.path.join(format!("{name}-plan.json"))),
            progress_path: Some(temp.path.join(format!("{name}-progress.json"))),
            facts_limit: None,
            guide_limit: None,
            handoff: None,
            preflight: Some(preflight),
            preflight_timeout_ms: None,
            warn: None,
        })
    }

    #[tokio::test]
    async fn read_guide_reads_cache_by_index_and_title_with_chinese_errors() {
        let temp = TempDir::new("guide");
        let env = Env::from_pairs([("FFPR_DEPS", guide_deps().to_string_lossy().into_owned())]);
        let planning = PlanningService::new(PlanningServiceOptions {
            game: "ff5".to_owned(),
            gate: ChapterGate::new(),
            execute: ExecuteMode::None,
            env: Some(env),
            plan_path: Some(temp.path.join("guide-plan.json")),
            progress_path: Some(temp.path.join("guide-progress.json")),
            facts_limit: None,
            guide_limit: None,
            handoff: None,
            preflight: None,
            preflight_timeout_ms: None,
            warn: None,
        });
        let cancel = CancellationToken::new();

        let s1 = planning
            .guide(GuideSectionArg::Index(1), &cancel)
            .await
            .expect("guide index 1");
        assert!(s1.contains("【测试起点】\n测试起点正文"), "{s1}");

        let by_title = planning
            .guide(GuideSectionArg::Title("测试港".to_owned()), &cancel)
            .await
            .expect("guide title");
        assert!(by_title.contains("测试港正文"), "{by_title}");

        let oob = planning
            .guide(GuideSectionArg::Index(99), &cancel)
            .await
            .expect("guide oob");
        assert!(oob.contains("没有第 99 节"), "{oob}");

        let missing = planning
            .guide(GuideSectionArg::Title("不存在的地方".to_owned()), &cancel)
            .await
            .expect("guide missing");
        assert!(missing.contains("没有「不存在的地方」这一节"), "{missing}");

        let blank = planning
            .guide(GuideSectionArg::Title("  ".to_owned()), &cancel)
            .await
            .expect("guide blank");
        assert!(blank.contains("要写小节标题"), "{blank}");
    }

    #[tokio::test]
    async fn read_chapter_facts_returns_chapter_sheet_with_reference_keys() {
        let temp = TempDir::new("facts");
        let planning = service_with(
            &temp,
            "facts",
            ChapterGate::new(),
            passed_preflight_factory(),
        );
        let text = planning
            .facts(Some(1), &CancellationToken::new())
            .await
            .expect("facts ch1");
        assert!(text.contains("第 1 章事实单"), "{text}");
        assert!(text.contains("引用键"), "{text}");
        assert!(text.contains("数据缺口与说明"), "{text}");
    }

    #[test]
    fn chapter_start_flags_fills_earlier_story_flags_from_fact_window() {
        let mut facts = ChapterFacts {
            game: "ff5".to_owned(),
            chapter: 2,
            from: 4,
            to: 7,
            title: "测试".to_owned(),
            guide_available: false,
            flag_range: Some(ChapterFlagRange {
                start: 3,
                end_exclusive: 5,
            }),
            maps: Vec::new(),
            story: Vec::new(),
            choices: Vec::new(),
            completion_candidates: Vec::new(),
            bosses: Vec::new(),
            monsters: Vec::new(),
            notes: Vec::new(),
        };
        let mut expected = FlagState::new();
        expected.insert("ScenarioFlag1[1]".to_owned(), 1);
        expected.insert("ScenarioFlag1[2]".to_owned(), 1);
        assert_eq!(chapter_start_flags(&facts), expected);

        facts.flag_range = None;
        assert_eq!(chapter_start_flags(&facts), FlagState::new());
    }

    #[tokio::test]
    async fn rejected_submission_lists_problems_and_candidates_without_saving() {
        let temp = TempDir::new("rejected");
        let planning = service_with(
            &temp,
            "rejected",
            ChapterGate::new(),
            passed_preflight_factory(),
        );
        let mut broken = make_plan(1);
        broken.segments[0].stations = vec![PlanStation {
            index: 0,
            target: StationTarget::Event(EventReference {
                map_id: 501,
                file: "ev_gate.json".to_owned(),
                entity_id: 8,
                name: None,
            }),
            do_action: PlanStationAction::Story,
            why: None,
            choose: None,
            until: None,
            items: None,
            optional: None,
            book: None,
        }];
        let value = serde_json::to_value(&broken).expect("serialize plan");
        let outcome = planning
            .submit(&value, &CancellationToken::new())
            .await
            .expect("submit succeeds");
        assert!(!outcome.accepted);
        assert!(outcome.text.contains("被退回"), "{}", outcome.text);
        assert!(outcome.text.contains("不唯一"), "{}", outcome.text);
        assert!(outcome.text.contains("候选"), "{}", outcome.text);
        assert!(!temp.path.join("rejected-plan.json").exists());
        assert_eq!(planning.owner(), None);
    }

    #[tokio::test]
    async fn accepted_submission_saves_atomically_sets_waiting_and_blocks_other_tools() {
        let temp = TempDir::new("accepted");
        let planning = service_with(
            &temp,
            "accepted",
            ChapterGate::new(),
            passed_preflight_factory(),
        );
        let cancel = CancellationToken::new();
        let value = serde_json::to_value(make_plan(1)).expect("serialize plan");
        let outcome = planning.submit(&value, &cancel).await.expect("submit");
        assert!(outcome.accepted, "{}", outcome.text);
        assert!(
            outcome.text.contains("已提交，执行器将接手第 1 章"),
            "{}",
            outcome.text
        );
        assert!(temp.path.join("accepted-plan.json").exists());
        assert_eq!(
            planning.owner(),
            Some(ChapterOwner {
                chapter: 1,
                phase: ChapterOwnerPhase::Waiting,
            })
        );
        let status = planning.status(&cancel).await;
        assert!(status.contains("第 1 章：等待执行"), "{status}");

        assert_eq!(
            check_chapter_tool_guard("chapter_status", planning.owner()),
            None
        );
        let denial = check_chapter_tool_guard("read_chapter_facts", planning.owner())
            .expect("guard refuses read_chapter_facts");
        assert!(
            denial.contains("计划已经提交，正在等执行器接手"),
            "{denial}"
        );
    }

    #[tokio::test]
    async fn execute_none_saves_only_without_handoff_and_reports_not_executed() {
        let temp = TempDir::new("none");
        let handoff_calls = Arc::new(AtomicUsize::new(0));
        let handoff_counter = Arc::clone(&handoff_calls);
        let planning = PlanningService::new(PlanningServiceOptions {
            game: "ff5".to_owned(),
            gate: ChapterGate::new(),
            execute: ExecuteMode::None,
            env: Some(gate_env()),
            plan_path: Some(temp.path.join("none-plan.json")),
            progress_path: Some(temp.path.join("none-progress.json")),
            facts_limit: None,
            guide_limit: None,
            handoff: Some(Arc::new(move |_, _| {
                handoff_counter.fetch_add(1, Ordering::SeqCst);
                Box::pin(async { Ok(()) })
            })),
            preflight: Some(passed_preflight_factory()),
            preflight_timeout_ms: None,
            warn: None,
        });
        let cancel = CancellationToken::new();
        let value = serde_json::to_value(make_plan(1)).expect("serialize plan");
        let outcome = planning.submit(&value, &cancel).await.expect("submit");
        assert!(outcome.accepted, "{}", outcome.text);
        assert!(outcome.text.contains("未执行"), "{}", outcome.text);
        assert!(outcome.text.contains("execute=none"), "{}", outcome.text);
        assert_eq!(handoff_calls.load(Ordering::SeqCst), 0);
        assert_eq!(planning.owner(), None);
        assert!(temp.path.join("none-plan.json").exists());
        let status = planning.status(&cancel).await;
        assert!(
            status.contains("计划已通过，未执行（execute=none）"),
            "{status}"
        );
    }

    #[test]
    fn offline_next_chapter_picks_later_of_progress_and_end_snapshot() {
        let plan = make_plan(1);
        let running = new_chapter_progress(
            &plan,
            &ProgressStartOptions::new("ff5", "2026-11-23T00:00:00.000Z"),
        );
        let done = finish_chapter(&running, "2026-11-23T00:10:00.000Z");
        assert_eq!(next_chapter_number(None, None), Some(1));
        assert_eq!(next_chapter_number(Some(&done), None), Some(2));
        assert_eq!(next_chapter_number(None, Some(5)), Some(6));
        assert_eq!(next_chapter_number(Some(&done), Some(5)), Some(6));
        assert_eq!(next_chapter_number(None, Some(23)), None);
    }

    #[tokio::test]
    async fn preflight_warnings_do_not_block_submission() {
        let temp = TempDir::new("preflight-warned");
        let warned: HostPreflightFactory = Arc::new(|_| {
            Box::new(StubPreflight {
                result: PreflightResult {
                    ok: true,
                    stations: Vec::new(),
                    goal: PreflightGoalResult {
                        status: PreflightGoalStatus::Met,
                        detail: "测试章目标已核对".to_owned(),
                    },
                    problems: Vec::new(),
                    warnings: vec!["预跑提醒：刷怪点这次没有遇到怪".to_owned()],
                    timeout: false,
                    duration_ms: 1,
                },
                calls: None,
            })
        });
        let planning = service_with(&temp, "preflight-warned", ChapterGate::new(), warned);
        let value = serde_json::to_value(make_plan(1)).expect("serialize plan");
        let outcome = planning
            .submit(&value, &CancellationToken::new())
            .await
            .expect("submit");
        assert!(outcome.accepted, "{}", outcome.text);
        assert!(outcome.text.contains("预跑提醒"), "{}", outcome.text);
        assert!(temp.path.join("preflight-warned-plan.json").exists());
    }

    #[tokio::test]
    async fn failed_preflight_rejects_without_saving_or_handoff() {
        let temp = TempDir::new("preflight-fail");
        let preflight_calls = Arc::new(AtomicUsize::new(0));
        let handoff_calls = Arc::new(AtomicUsize::new(0));
        let pf_counter = Arc::clone(&preflight_calls);
        let ho_counter = Arc::clone(&handoff_calls);
        let failed: HostPreflightFactory = Arc::new(move |_| {
            Box::new(StubPreflight {
                result: PreflightResult {
                    ok: false,
                    stations: Vec::new(),
                    goal: PreflightGoalResult {
                        status: PreflightGoalStatus::Unmet,
                        detail: "收尾事件的旗标没置位".to_owned(),
                    },
                    problems: vec![
                        "第 1 段第 3 站（story 事件 501:ev_gate.json#2）：失败，事件没有触发"
                            .to_owned(),
                    ],
                    warnings: vec!["预跑提醒：这条不挡提交".to_owned()],
                    timeout: false,
                    duration_ms: 1,
                },
                calls: Some(Arc::clone(&pf_counter)),
            })
        });
        let planning = PlanningService::new(PlanningServiceOptions {
            game: "ff5".to_owned(),
            gate: ChapterGate::new(),
            execute: ExecuteMode::Sim,
            env: Some(gate_env()),
            plan_path: Some(temp.path.join("preflight-fail-plan.json")),
            progress_path: Some(temp.path.join("preflight-fail-progress.json")),
            facts_limit: None,
            guide_limit: None,
            handoff: Some(Arc::new(move |_, _| {
                ho_counter.fetch_add(1, Ordering::SeqCst);
                Box::pin(async { Ok(()) })
            })),
            preflight: Some(failed),
            preflight_timeout_ms: None,
            warn: None,
        });
        let value = serde_json::to_value(make_plan(1)).expect("serialize plan");
        let outcome = planning
            .submit(&value, &CancellationToken::new())
            .await
            .expect("submit");
        assert!(!outcome.accepted);
        assert!(
            outcome.text.contains("假游戏预跑没通过"),
            "{}",
            outcome.text
        );
        assert!(outcome.text.contains("第 1 段第 3 站"), "{}", outcome.text);
        assert!(outcome.text.contains("预跑提醒"), "{}", outcome.text);
        assert!(!temp.path.join("preflight-fail-plan.json").exists());
        assert_eq!(preflight_calls.load(Ordering::SeqCst), 1);
        assert_eq!(handoff_calls.load(Ordering::SeqCst), 0);
        assert_eq!(planning.owner(), None);
    }

    #[tokio::test]
    async fn running_and_blocked_refuse_other_tools_and_done_releases_guard() {
        let temp = TempDir::new("progress");
        let gate = ChapterGate::new();
        let planning = service_with(&temp, "progress", gate, passed_preflight_factory());
        let cancel = CancellationToken::new();
        let plan = make_plan(1);
        let value = serde_json::to_value(&plan).expect("serialize plan");
        assert!(
            planning
                .submit(&value, &cancel)
                .await
                .expect("submit")
                .accepted
        );

        let progress_path = temp.path.join("progress-progress.json");
        let running = new_chapter_progress(
            &plan,
            &ProgressStartOptions::new("ff5", "2026-11-23T00:00:00.000Z"),
        );
        write_chapter_progress("ff5", &running, Some(&progress_path), &cancel)
            .await
            .expect("write running progress");
        planning.refresh_owner(&cancel).await.expect("refresh");
        assert_eq!(
            planning.owner(),
            Some(ChapterOwner {
                chapter: 1,
                phase: ChapterOwnerPhase::Running,
            })
        );
        assert!(planning.status(&cancel).await.contains("第 1 章：执行中"));
        let running_denial =
            check_chapter_tool_guard("read_guide", planning.owner()).expect("guard refuses");
        assert!(
            running_denial.contains("正由执行器在后台跑"),
            "{running_denial}"
        );
        assert!(
            !planning
                .submit(&value, &cancel)
                .await
                .expect("submit")
                .accepted
        );

        let blocked = block_chapter(&running, "测试阻塞：脚本对不上", "2026-11-23T00:05:00.000Z");
        write_chapter_progress("ff5", &blocked, Some(&progress_path), &cancel)
            .await
            .expect("write blocked progress");
        planning.refresh_owner(&cancel).await.expect("refresh");
        assert_eq!(
            planning.owner(),
            Some(ChapterOwner {
                chapter: 1,
                phase: ChapterOwnerPhase::Blocked,
            })
        );
        assert!(planning.status(&cancel).await.contains("第 1 章：阻塞"));
        let blocked_denial = check_chapter_tool_guard("submit_chapter_plan", planning.owner())
            .expect("guard refuses");
        assert!(blocked_denial.contains("等待开发修复"), "{blocked_denial}");

        let done = finish_chapter(&blocked, "2026-11-23T00:10:00.000Z");
        write_chapter_progress("ff5", &done, Some(&progress_path), &cancel)
            .await
            .expect("write done progress");
        planning.refresh_owner(&cancel).await.expect("refresh");
        assert_eq!(planning.owner(), None);
        assert!(planning.status(&cancel).await.contains("第 1 章：完成"));
        assert_eq!(
            check_chapter_tool_guard("read_guide", planning.owner()),
            None
        );
    }
}
