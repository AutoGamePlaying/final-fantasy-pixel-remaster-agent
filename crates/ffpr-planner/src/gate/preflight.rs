//! The fake-game pre-run gate interface (task 67, `docs/migration-plan.md` §2 principle 3 and §6
//! M7). The data gate answers what the export can decide; the pre-run answers what only a whole
//! chapter execution can show: an event that fires off-plan, a save point that cannot save, a
//! grind stop with no encounters. The planner layer must not import `io/sim`, so this file only
//! defines the contract; `host` assembles the runner and the simulated `GameIO` behind it.
//!
//! A pre-run passes only when every planned station finished `done`, no fallback was used and the
//! chapter goal was verified from the ending event's flags. Skipped stations and warnings are
//! reported, but only the former rejects: warnings are for the model to read, not to repair.
//!
//! Corresponds to `src/planner/gate/preflight.ts`.

use std::collections::HashMap;
use std::future::Future;
use std::pin::Pin;

use ffpr_data::{FlagGraph, GameData};
use ffpr_runner::plan::ChapterPlan;
use serde::{Deserialize, Serialize};

/// Wall-clock cap for one whole-chapter pre-run; callers can override it per request.
pub const DEFAULT_PREFLIGHT_TIMEOUT_MS: i64 = 120_000;

/// Where the fake game starts: a fresh game, or a saved previous-chapter end state.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PreflightStartKind {
    NewGame,
    Snapshot,
}

/// Starting point of a pre-run. `state` is host-owned fake-game state, opaque to the planner.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PreflightStart {
    pub kind: PreflightStartKind,
    /// Chinese source description, for example `第 1 章新游戏状态`.
    pub label: String,
    pub state: serde_json::Value,
}

/// Execution status of one planned station in the pre-run report.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PreflightStationStatus {
    Done,
    Failed,
    Skipped,
    Blocked,
    Pending,
    Current,
}

/// One planned station's result, taken from the chapter run report.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PreflightStationResult {
    pub segment: i64,
    pub station: i64,
    pub section: String,
    pub action: Option<String>,
    /// Display name resolved by the report; never used as a data key.
    pub target: Option<String>,
    pub result: PreflightStationStatus,
    pub reason: Option<String>,
    pub ms: Option<i64>,
}

/// Ending-event goal verdict.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PreflightGoalStatus {
    Met,
    Unmet,
    Unavailable,
}

/// The ending event's flag check, reusing the executor's `verifyChapterGoal` result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PreflightGoalResult {
    pub status: PreflightGoalStatus,
    pub detail: String,
}

/// Everything the host needs to run one chapter preflight.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PreflightRequest {
    pub plan: ChapterPlan,
    pub start: PreflightStart,
    /// Omitted uses `DEFAULT_PREFLIGHT_TIMEOUT_MS`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timeout_ms: Option<i64>,
}

/// Result of one pre-run.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PreflightResult {
    /// True only for a finished run, every station done, no fallback, and a verified goal.
    pub ok: bool,
    pub stations: Vec<PreflightStationResult>,
    pub goal: PreflightGoalResult,
    /// Blocking Chinese lines, one per problem.
    pub problems: Vec<String>,
    /// Non-blocking Chinese lines; they do not stop the submission.
    pub warnings: Vec<String>,
    pub timeout: bool,
    pub duration_ms: i64,
}

/// Cancellation signal passed into a pre-run; token adapters can implement this without the
/// planner depending on an async runtime.
pub trait PreflightSignal {
    fn is_cancelled(&self) -> bool;
}

/// Implemented by `host`; the plugin submits only through this seam.
pub trait ChapterPreflight: Send + Sync {
    fn run<'a>(
        &'a self,
        request: &'a PreflightRequest,
        signal: Option<&'a dyn PreflightSignal>,
    ) -> Pin<Box<dyn Future<Output = Result<PreflightResult, String>> + Send + 'a>>;
}

/// Finds the first `第 N 段第 M 站` occurrence in `line`, matching `PREFLIGHT_STATION`.
fn preflight_station(line: &str) -> Option<&str> {
    fn match_at(text: &str) -> Option<usize> {
        let rest = text.strip_prefix("第 ")?;
        let first = rest.bytes().take_while(u8::is_ascii_digit).count();
        if first == 0 {
            return None;
        }
        let rest = rest[first..].strip_prefix(" 段第 ")?;
        let second = rest.bytes().take_while(u8::is_ascii_digit).count();
        if second == 0 {
            return None;
        }
        let rest = rest[second..].strip_prefix(" 站")?;
        Some(text.len() - rest.len())
    }
    let mut offset = 0;
    for ch in line.chars() {
        if let Some(len) = match_at(&line[offset..]) {
            return Some(&line[offset..offset + len]);
        }
        offset += ch.len_utf8();
    }
    None
}

fn failure_reasons(text: &str) -> HashMap<String, String> {
    let mut reasons = HashMap::new();
    let marker = "：失败，";
    for line in text.split('\n') {
        let Some(where_) = preflight_station(line) else {
            continue;
        };
        let Some(start) = line.find(marker) else {
            continue;
        };
        if reasons.contains_key(where_) {
            continue;
        }
        reasons.insert(where_.to_owned(), line[start + marker.len()..].to_owned());
    }
    reasons
}

fn station_error_text(reason: Option<&str>) -> String {
    let Some(reason) = reason else {
        return "station-error（执行异常，但报告没有关联出具体原因；先看同站失败行，不要用 turnBack 跳过）"
            .to_owned();
    };
    let advice = if reason.contains("假游戏不支持") || reason.contains("还没实现") {
        "这是假游戏或脚本支持的缺口，换 do、改 turnBack 或反复重试都不能绕过，应保留此原因交开发修复"
    } else {
        "按这个原因修正该站的目标引用、动作或先后顺序，再重新提交"
    };
    format!("station-error；具体原因：{reason}。{advice}")
}

/// Add the station's real exception to generic fallback codes without hiding simulator gaps.
pub fn clarify_preflight_text(text: &str) -> String {
    let reasons = failure_reasons(text);
    text.split('\n')
        .map(|line| {
            if line.contains("station-error") {
                let where_ = preflight_station(line);
                let reason = where_.and_then(|where_| reasons.get(where_).map(String::as_str));
                return line.replace("station-error", &station_error_text(reason));
            }
            if line.contains("章目标没有核对通过（unavailable）") {
                return format!(
                    "{line}。先处理前面的站点失败或假游戏数据缺口；收尾旗标不可读不是靠新 do 或 turnBack 能解决的"
                );
            }
            line.to_owned()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Game data and flag graph loaded by the static gate before building a preflight.
pub struct PreflightEnvironment<'a> {
    pub data: &'a GameData,
    pub graph: Option<&'a FlagGraph>,
}

/// Built after the static gate loaded game data and the flag graph.
pub type PreflightFactory =
    Box<dyn Fn(&PreflightEnvironment<'_>) -> Box<dyn ChapterPreflight> + Send + Sync>;
