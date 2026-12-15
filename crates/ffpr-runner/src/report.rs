//! Chapter run report (task 158, 11-12; migrated as task 22): turn one `run-<game>.jsonl` back
//! into the one screen the user asked for — every station's result/time/attempts/reason, chests
//! and hidden items, fallbacks by kind, the blocked spot, battles, levels, heals and the run's
//! model calls.
//!
//! Corresponds to `src/runner/report.ts` (`docs/rust-plan.md` §2). `ffpr-module chapter-report`
//! reads the files and prints this; the JSON form is the same data. The event log is the source of
//! truth; the v2 chapter plan supplies the planned stations and the chapter progress supplies
//! anything a previous run recorded before the structured log. Plan references are `runner/plan`
//! v2 types, so target text here is display-only and never matched back into game data.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fmt;
use std::hash::Hash;

use ffpr_data::shared::{Env, format_js_number, js_round};
use serde::de::{MapAccess, Visitor};
use serde::ser::SerializeMap;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use time::format_description::well_known::Rfc3339;
use time::{Date, Month, OffsetDateTime, PrimitiveDateTime, Time};
use tokio_util::sync::CancellationToken;

use crate::log::{RunEvent, RunEventType, RunStationResult};
use crate::plan::types::serialize_optional_js_f64;
use crate::plan::validate::js_trim;
use crate::plan::{
    ChapterPlan, ChapterPlanStore, ChapterProgress, ChapterProgressStatus, ChapterSkipped,
    ChapterStationStatus, PlanStoreError, StationTarget, chapter_plan_path, chapter_progress_path,
    read_chapter_progress,
};

const PENDING: &str = "pending";
const NO_REASON: &str = "（没有记录原因）";

/// Station status displayed in a [`ChapterRunReport`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RunReportStationResult {
    Done,
    Failed,
    Skipped,
    Blocked,
    Pending,
    Current,
}

impl RunReportStationResult {
    /// Returns the exact JSON and text wire name for this station result.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Done => "done",
            Self::Failed => "failed",
            Self::Skipped => "skipped",
            Self::Blocked => "blocked",
            Self::Pending => "pending",
            Self::Current => "current",
        }
    }
}

impl fmt::Display for RunReportStationResult {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl From<RunStationResult> for RunReportStationResult {
    fn from(value: RunStationResult) -> Self {
        match value {
            RunStationResult::Done => Self::Done,
            RunStationResult::Failed => Self::Failed,
            RunStationResult::Skipped => Self::Skipped,
            RunStationResult::Blocked => Self::Blocked,
        }
    }
}

/// Battle classification recorded in a [`ChapterRunReport`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RunReportBattleKind {
    Normal,
    Boss,
}

/// One station row in [`RunReportSegment`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunReportStation {
    pub segment: i64,
    pub section: String,
    pub station: i64,
    #[serde(rename = "do")]
    pub do_action: Option<String>,
    pub to: Option<String>,
    pub map: Option<i64>,
    pub cell: Option<[i64; 2]>,
    pub result: RunReportStationResult,
    pub attempts: i64,
    #[serde(serialize_with = "serialize_optional_js_f64")]
    pub ms: Option<f64>,
    pub evidence: Vec<String>,
    pub note: String,
    /// `skipped`/`failed` always carry one; "（没有记录原因）" when the log lost it.
    pub reason: Option<String>,
}

/// One segment section in [`ChapterRunReport`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunReportSegment {
    pub index: i64,
    pub section: String,
    pub status: String,
    pub stations: Vec<RunReportStation>,
    #[serde(serialize_with = "serialize_optional_js_f64")]
    pub ms: Option<f64>,
}

/// One fallback entry in [`RunReportFallbacks`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunReportFallback {
    pub kind: String,
    pub reason: String,
    pub segment: Option<i64>,
    pub station: Option<i64>,
}

/// String-keyed fallback count map preserving JavaScript `OwnPropertyKeys` order: canonical array
/// indices in ascending numeric order first, then all remaining keys in first-seen order.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FallbackKindCounts {
    entries: Vec<(String, usize)>,
}

impl FallbackKindCounts {
    /// Creates an empty count map.
    pub fn new() -> Self {
        Self::default()
    }

    /// Increments the counter for `kind`, inserting it in JS key order if absent.
    pub fn increment(&mut self, kind: &str) {
        if let Some((_, count)) = self.entries.iter_mut().find(|(key, _)| key == kind) {
            *count += 1;
            return;
        }
        self.insert_js_order(kind.to_owned(), 1);
    }

    fn insert_js_order(&mut self, key: String, value: usize) {
        if let Some(new_index) = js_array_index(&key) {
            let pos = self
                .entries
                .iter()
                .position(|(existing, _)| match js_array_index(existing) {
                    Some(existing_index) => existing_index > new_index,
                    None => true,
                })
                .unwrap_or(self.entries.len());
            self.entries.insert(pos, (key, value));
        } else {
            self.entries.push((key, value));
        }
    }

    /// Returns the recorded count for `kind`, if present.
    pub fn get(&self, kind: &str) -> Option<usize> {
        self.entries
            .iter()
            .find(|(key, _)| key == kind)
            .map(|(_, count)| *count)
    }

    /// Iterates `(kind, count)` pairs in JavaScript `Object.entries()` order.
    pub fn iter(&self) -> impl Iterator<Item = (&str, usize)> {
        self.entries
            .iter()
            .map(|(key, count)| (key.as_str(), *count))
    }

    /// Returns the number of distinct fallback kinds.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Returns `true` when no fallback kinds are recorded.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}

impl Serialize for FallbackKindCounts {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(self.entries.len()))?;
        for (key, count) in &self.entries {
            map.serialize_entry(key, count)?;
        }
        map.end()
    }
}

impl<'de> Deserialize<'de> for FallbackKindCounts {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct CountsVisitor;

        impl<'de> Visitor<'de> for CountsVisitor {
            type Value = FallbackKindCounts;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a map of fallback kind names to counts")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut counts = FallbackKindCounts::new();
                while let Some((key, value)) = map.next_entry::<String, usize>()? {
                    if let Some((_, existing)) = counts
                        .entries
                        .iter_mut()
                        .find(|(existing, _)| *existing == key)
                    {
                        *existing = value;
                    } else {
                        counts.insert_js_order(key, value);
                    }
                }
                Ok(counts)
            }
        }

        deserializer.deserialize_map(CountsVisitor)
    }
}

/// Aggregated fallback summary inside [`ChapterRunReport`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunReportFallbacks {
    pub total: usize,
    pub by_kind: FallbackKindCounts,
    pub items: Vec<RunReportFallback>,
}

/// One skipped chest or hidden-item entry in [`RunReportChests`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunReportChest {
    pub segment: Option<i64>,
    pub station: Option<i64>,
    pub map: Option<i64>,
    pub cell: Option<[i64; 2]>,
    pub item: String,
    pub reason: Option<String>,
}

/// Aggregated chest/hidden-item collection summary inside [`ChapterRunReport`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunReportChests {
    pub planned: usize,
    pub opened: usize,
    pub skipped: usize,
    pub skipped_items: Vec<RunReportChest>,
}

/// One battle entry in [`RunReportBattles`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunReportBattle {
    pub kind: RunReportBattleKind,
    pub enemies: Vec<String>,
    pub won: bool,
    #[serde(serialize_with = "serialize_optional_js_f64")]
    pub ms: Option<f64>,
}

/// Win/loss breakdown for one battle category (`normal` or `boss`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunReportBattleCounts {
    pub total: usize,
    pub won: usize,
    pub lost: usize,
}

/// Aggregated battle summary inside [`ChapterRunReport`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunReportBattles {
    pub total: i64,
    pub normal: RunReportBattleCounts,
    pub boss: RunReportBattleCounts,
    pub items: Vec<RunReportBattle>,
}

/// Per-member level transition recorded in [`ChapterRunReport`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunReportLevel {
    pub member: String,
    pub from: Option<i64>,
    pub to: Option<i64>,
    pub segment: Option<i64>,
}

/// One healing action recorded in [`ChapterRunReport`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunReportHeal {
    pub before_hp: Option<i64>,
    pub after_hp: Option<i64>,
    pub used: String,
    pub segment: Option<i64>,
    pub station: Option<i64>,
}

/// One shop purchase recorded in [`ChapterRunReport`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunReportBuy {
    pub item: String,
    pub count: Option<i64>,
    pub bought: Option<i64>,
    pub note: String,
}

/// Final blocked/exception location and cause inside [`ChapterRunReport`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunReportBlocked {
    pub segment: Option<i64>,
    pub station: Option<i64>,
    #[serde(rename = "where")]
    pub where_text: String,
    pub reason: String,
}

/// Resume summary recorded in [`ChapterRunReport`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunReportResume {
    pub from: Option<i64>,
    pub skipped: Vec<i64>,
    pub note: String,
}

/// Repeated block group counted in [`RunReportMetrics`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunReportRepeatedBlock {
    /// `(chapter, segment, station, reason head)`, joined for JSON consumers.
    pub key: String,
    pub chapter: Option<i64>,
    pub segment: Option<i64>,
    pub station: Option<i64>,
    /// The stable head of the reason, before coordinates and preparation details.
    pub reason: String,
    pub count: usize,
}

/// `docs/migration-plan.md` §7: how a chapter is progressing, not just whether a run ended.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RunReportMetrics {
    /// `blocked` events in this chapter (all runs when the caller supplies chapter events).
    pub blocked: usize,
    /// Blocked events beyond the first in the same `(chapter, segment, station, reason head)`.
    pub repeated_blocks: usize,
    /// Repeated groups, most frequent first; ties keep the order they were first seen.
    pub repeated_groups: Vec<RunReportRepeatedBlock>,
    /// Sum of `run.end` model calls across the chapter; `None` when no run recorded any.
    pub model_calls: Option<i64>,
    /// Distinct chest/hidden-item opens in the chapter, deduplicated by map/cell/item.
    pub chests_opened: usize,
}

/// Complete structured report for one chapter execution run.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ChapterRunReport {
    pub game: String,
    pub run: String,
    pub chapter: Option<i64>,
    pub goal: String,
    pub status: String,
    pub started_at: Option<String>,
    pub ended_at: Option<String>,
    #[serde(serialize_with = "serialize_optional_js_f64")]
    pub minutes: Option<f64>,
    pub model_calls: Option<i64>,
    pub metrics: RunReportMetrics,
    pub segments: Vec<RunReportSegment>,
    pub fallbacks: RunReportFallbacks,
    pub chests: RunReportChests,
    pub blocked: Option<RunReportBlocked>,
    pub battles: RunReportBattles,
    pub levels: Vec<RunReportLevel>,
    /// Sum of the per-member level gains, so 7→10 counts as three upgrades.
    pub levels_gained: i64,
    pub heals: Vec<RunReportHeal>,
    pub buys: Vec<RunReportBuy>,
    pub resume: Option<RunReportResume>,
    pub warnings: Vec<String>,
}

/// Input arguments for [`build_chapter_run_report`].
#[derive(Debug, Clone, Copy)]
pub struct BuildChapterRunReportInput<'a> {
    pub game: &'a str,
    pub run: &'a str,
    pub events: &'a [RunEvent],
    pub plan: Option<&'a ChapterPlan>,
    pub progress: Option<&'a ChapterProgress>,
    pub chapter: Option<i64>,
    /// Every run of this chapter, for the §7 metrics; defaults to the selected run's events.
    pub chapter_events: Option<&'a [RunEvent]>,
}

/// Loaded chapter plan and progress matching a chapter number for report generation.
#[derive(Debug, Clone)]
pub struct ChapterReportContext {
    pub plan: Option<ChapterPlan>,
    pub progress: Option<ChapterProgress>,
}

/// Loads the matching chapter plan (current or latest history entry) and chapter progress for
/// `chapter` from `run_dir(env)`, matching `src/host/cli/chapter-report.ts`.
pub async fn load_chapter_report_context(
    game: &str,
    chapter: Option<i64>,
    env: &Env,
) -> Result<ChapterReportContext, PlanStoreError> {
    let cancel = CancellationToken::new();
    let plan_path = chapter_plan_path(game, env);
    let plan_store = ChapterPlanStore::load(game, Some(&plan_path), &cancel).await?;
    let plan = match chapter {
        None => None,
        Some(ch) => {
            if plan_store
                .current
                .as_ref()
                .is_some_and(|plan| plan.chapter == ch)
            {
                plan_store.current
            } else {
                plan_store.history_for(ch).pop()
            }
        }
    };
    let progress_path = chapter_progress_path(game, env);
    let mut progress = read_chapter_progress(game, Some(&progress_path), &cancel).await?;
    if progress
        .as_ref()
        .is_some_and(|entry| chapter != Some(entry.chapter))
    {
        progress = None;
    }
    Ok(ChapterReportContext { plan, progress })
}

/// Insertion-order-preserving map matching JavaScript `Map` iteration order without extra crates.
struct OrderedMap<K, V> {
    entries: Vec<(K, V)>,
    index: HashMap<K, usize>,
}

impl<K: Eq + Hash + Clone, V> OrderedMap<K, V> {
    fn new() -> Self {
        Self {
            entries: Vec::new(),
            index: HashMap::new(),
        }
    }

    fn get(&self, key: &K) -> Option<&V> {
        self.index.get(key).map(|&pos| &self.entries[pos].1)
    }

    fn get_mut(&mut self, key: &K) -> Option<&mut V> {
        self.index
            .get(key)
            .copied()
            .map(|pos| &mut self.entries[pos].1)
    }

    fn insert(&mut self, key: K, value: V) {
        if let Some(&pos) = self.index.get(&key) {
            self.entries[pos].1 = value;
        } else {
            let pos = self.entries.len();
            self.index.insert(key.clone(), pos);
            self.entries.push((key, value));
        }
    }

    fn iter(&self) -> impl Iterator<Item = (&K, &V)> {
        self.entries.iter().map(|(key, value)| (key, value))
    }

    fn values(&self) -> impl Iterator<Item = &V> {
        self.entries.iter().map(|(_, value)| value)
    }

    fn into_values(self) -> impl Iterator<Item = V> {
        self.entries.into_iter().map(|(_, value)| value)
    }
}

struct StationAccumulator {
    key: String,
    segment: i64,
    section: String,
    station: i64,
    do_action: Option<String>,
    to: Option<String>,
    map: Option<i64>,
    cell: Option<[i64; 2]>,
    result: RunReportStationResult,
    attempts: i64,
    ms: Option<f64>,
    evidence: Vec<String>,
    note: String,
    reason: Option<String>,
}

struct SegmentAccumulator {
    section: String,
    status: String,
    start_at: Option<String>,
    ms: Option<f64>,
}

fn js_array_index(text: &str) -> Option<u32> {
    if text.is_empty() || (text.len() > 1 && text.starts_with('0')) {
        return None;
    }
    let index = text.parse::<u32>().ok()?;
    if index == u32::MAX || index.to_string() != text {
        None
    } else {
        Some(index)
    }
}

fn is_js_whitespace(ch: char) -> bool {
    ch.is_whitespace() || ch == '\u{FEFF}'
}

fn key_of(segment: Option<i64>, station: Option<i64>) -> String {
    let seg = segment
        .map(|value| value.to_string())
        .unwrap_or_else(|| "?".to_owned());
    let sta = station
        .map(|value| value.to_string())
        .unwrap_or_else(|| "?".to_owned());
    format!("{seg}:{sta}")
}

fn reason_of(event: &RunEvent) -> String {
    let raw = event
        .reason
        .as_deref()
        .or(event.note.as_deref())
        .unwrap_or("");
    js_trim(raw).to_owned()
}

fn fallback_reason_of(event: &RunEvent) -> String {
    let reason = reason_of(event);
    let detail = event.note.as_deref().map(js_trim).unwrap_or("");
    if reason == "station-error" && !detail.is_empty() && detail != reason {
        return detail.to_owned();
    }
    reason
}

/// The segment executor marks a retried prefix done with this note, not a real completion.
fn is_retry_prefix_note(note: Option<&str>) -> bool {
    note.is_some_and(|text| text.contains("重试前已完成"))
}

fn time_of(value: Option<&str>) -> Option<f64> {
    let raw = js_trim(value?);
    if raw.is_empty() {
        return None;
    }
    if let Ok(dt) = OffsetDateTime::parse(raw, &Rfc3339) {
        let millis = dt.unix_timestamp() * 1000 + i64::from(dt.millisecond());
        return Some(millis as f64);
    }
    // Date-only ISO strings (`YYYY-MM-DD`) parse as UTC midnight in JavaScript `Date.parse`.
    if raw.len() == 10 {
        let bytes = raw.as_bytes();
        if bytes[4] == b'-'
            && bytes[7] == b'-'
            && let (Ok(year), Ok(month), Ok(day)) = (
                raw[0..4].parse::<i32>(),
                raw[5..7].parse::<u8>(),
                raw[8..10].parse::<u8>(),
            )
            && let Ok(month) = Month::try_from(month)
            && let Ok(date) = Date::from_calendar_date(year, month, day)
        {
            let dt = PrimitiveDateTime::new(date, Time::MIDNIGHT).assume_utc();
            return Some((dt.unix_timestamp() * 1000) as f64);
        }
    }
    None
}

fn round_minutes(ms: f64) -> f64 {
    js_round((ms / 60_000.0) * 10.0) / 10.0
}

/// Formats `value` identically to JavaScript's `Number.prototype.toFixed(1)` (ECMA-262 §21.1.3.3),
/// where exact decimal half-ties round away from zero instead of Rust's round-half-to-even.
fn js_to_fixed_1(value: f64) -> String {
    if !value.is_finite() || value.abs() >= 1e21 {
        return format_js_number(value);
    }
    if value == 0.0 {
        return "0.0".to_owned();
    }
    // The only binary64 values that sit halfway between two tenths (`k/10 + 0.05`) are exact odd
    // multiples of `1/4` (`|x|.fract() == 0.25` or `0.75`). For `.75`, round-half-to-even and
    // round-half-away-from-zero both produce `.8`; for `.25`, Rust rounds to `.2` while JS rounds
    // away from zero to `.3`.
    let abs = value.abs();
    if abs < 4_503_599_627_370_496.0 && abs.fract() == 0.25 {
        let whole = abs.trunc() as u64;
        return if value < 0.0 {
            format!("-{whole}.3")
        } else {
            format!("{whole}.3")
        };
    }
    format!("{value:.1}")
}

fn section_of_segment(plan: Option<&ChapterPlan>, index: i64, fallback: &str) -> String {
    usize::try_from(index)
        .ok()
        .and_then(|pos| plan.and_then(|p| p.segments.get(pos)))
        .map(|segment| segment.section.clone())
        .unwrap_or_else(|| fallback.to_owned())
}

fn segment_status(stations: &[RunReportStation], fallback: &str) -> String {
    if stations
        .iter()
        .any(|station| station.result == RunReportStationResult::Failed)
    {
        return "exception".to_owned();
    }
    if stations
        .iter()
        .any(|station| station.result == RunReportStationResult::Blocked)
    {
        return "exception".to_owned();
    }
    if stations
        .iter()
        .any(|station| station.result == RunReportStationResult::Skipped)
    {
        return "done-with-skips".to_owned();
    }
    if stations.iter().any(|station| {
        matches!(
            station.result,
            RunReportStationResult::Pending | RunReportStationResult::Current
        )
    }) {
        return "running".to_owned();
    }
    fallback.to_owned()
}

fn status_text(status: &str) -> &str {
    if status == "done-with-skips" {
        "done(有跳过)"
    } else {
        status
    }
}

fn format_ms(ms: Option<f64>) -> String {
    let Some(value) = ms else {
        return "-".to_owned();
    };
    if value < 1000.0 {
        return format!("{}ms", format_js_number(value));
    }
    if value < 60_000.0 {
        return format!("{}s", js_to_fixed_1(value / 1000.0));
    }
    format!("{}分", js_to_fixed_1(round_minutes(value)))
}

fn where_text(segment: Option<i64>, station: Option<i64>) -> String {
    let Some(segment) = segment else {
        return "位置不明".to_owned();
    };
    let section = format!("第 {} 节", segment + 1);
    match station {
        None => section,
        Some(station) => format!("{section}第 {} 站", station + 1),
    }
}

fn strip_wait_prefix(text: &str) -> &str {
    if let Some(rest) = text
        .strip_prefix("等待修复:")
        .or_else(|| text.strip_prefix("等待修复："))
    {
        rest.trim_start_matches(is_js_whitespace)
    } else {
        text
    }
}

/// Strip the executor's "等待修复" prefix and the location prefix, keeping the cause.
fn blocked_reason_of(event: &RunEvent) -> String {
    let where_label = where_text(event.segment, event.station);
    let raw = reason_of(event);
    let mut reason = strip_wait_prefix(&raw);
    let cn_prefix = format!("{where_label}：");
    let ascii_prefix = format!("{where_label}: ");
    if let Some(rest) = reason.strip_prefix(&cn_prefix) {
        reason = rest;
    } else if let Some(rest) = reason.strip_prefix(&ascii_prefix) {
        reason = rest;
    }
    js_trim(reason).to_owned()
}

/// Stable identity of a v2 plan target for report deduplication (`report.ts` private `targetKey`).
fn report_target_key(target: &StationTarget) -> String {
    match target {
        StationTarget::Map(r) => format!("map:{}", r.map_id),
        StationTarget::Event(r) => format!("event:{}:{}#{}", r.map_id, r.file, r.entity_id),
        StationTarget::Npc(r) => format!("npc:{}:{}#{}", r.map_id, r.file, r.entity_id),
        StationTarget::Chest(r) => format!("chest:{}:{}", r.map_id, r.flag_id),
        StationTarget::HiddenItem(r) => {
            let place = match (r.flag_id, r.cell) {
                (Some(flag_id), _) => flag_id.to_string(),
                (None, Some([x, y])) => format!("{x},{y}"),
                (None, None) => "undefined,undefined".to_owned(),
            };
            let content = r.content_id.map(|id| id.to_string()).unwrap_or_default();
            format!("hidden:{}:{place}:{content}", r.map_id)
        }
        StationTarget::Shop(r) => format!("shop:{}", r.shop_id),
        StationTarget::Boss(r) => format!("boss:{}", r.group_id),
        StationTarget::Exit(r) => {
            let extra = match r.to_map {
                None => String::new(),
                Some(to_map) => {
                    let to_point = r.to_point.map(|p| p.to_string()).unwrap_or_default();
                    format!(":{to_map}:{to_point}")
                }
            };
            format!("exit:{}:{},{}{extra}", r.map_id, r.cell[0], r.cell[1])
        }
        StationTarget::SavePoint(r) => format!("save:{}:{},{}", r.map_id, r.cell[0], r.cell[1]),
        StationTarget::RestorePoint(r) => {
            format!("restore:{}:{},{}", r.map_id, r.cell[0], r.cell[1])
        }
    }
}

fn named(target: &StationTarget, fallback: String) -> String {
    match target.name() {
        None | Some("") => fallback,
        Some(name) => format!("{name}（{fallback}）"),
    }
}

/// Display text only. The runner resolves target ids through data queries, never this text.
fn describe_target(target: &StationTarget) -> String {
    match target {
        StationTarget::Map(r) => named(target, format!("地图 {}", r.map_id)),
        StationTarget::Event(r) => named(
            target,
            format!("事件 {}:{}#{}", r.map_id, r.file, r.entity_id),
        ),
        StationTarget::Npc(r) => named(
            target,
            format!("NPC {}:{}#{}", r.map_id, r.file, r.entity_id),
        ),
        StationTarget::Chest(r) => named(target, format!("宝箱 {}:{}", r.map_id, r.flag_id)),
        StationTarget::HiddenItem(r) => {
            let place = match (r.flag_id, r.cell) {
                (Some(flag_id), _) => flag_id.to_string(),
                (None, Some([x, y])) => format!("{x},{y}"),
                (None, None) => "undefined,undefined".to_owned(),
            };
            named(target, format!("隐藏道具 {}:{place}", r.map_id))
        }
        StationTarget::Shop(r) => named(target, format!("商店 {}", r.shop_id)),
        StationTarget::Boss(r) => named(target, format!("首领 {}", r.group_id)),
        StationTarget::Exit(r) => named(
            target,
            format!("出口 {}:{},{}", r.map_id, r.cell[0], r.cell[1]),
        ),
        StationTarget::SavePoint(r) => named(
            target,
            format!("存档点 {}:{},{}", r.map_id, r.cell[0], r.cell[1]),
        ),
        StationTarget::RestorePoint(r) => named(
            target,
            format!("回复点 {}:{},{}", r.map_id, r.cell[0], r.cell[1]),
        ),
    }
}

fn target_map_id(target: &StationTarget) -> Option<i64> {
    match target {
        StationTarget::Shop(_) | StationTarget::Boss(_) => None,
        StationTarget::Map(r) => Some(r.map_id),
        StationTarget::Event(r) => Some(r.map_id),
        StationTarget::Npc(r) => Some(r.map_id),
        StationTarget::Chest(r) => Some(r.map_id),
        StationTarget::HiddenItem(r) => Some(r.map_id),
        StationTarget::Exit(r) => Some(r.map_id),
        StationTarget::SavePoint(r) => Some(r.map_id),
        StationTarget::RestorePoint(r) => Some(r.map_id),
    }
}

fn target_cell(target: &StationTarget) -> Option<[i64; 2]> {
    match target {
        StationTarget::Exit(r) => Some(r.cell),
        StationTarget::SavePoint(r) => Some(r.cell),
        StationTarget::RestorePoint(r) => Some(r.cell),
        StationTarget::HiddenItem(r) => r.cell,
        _ => None,
    }
}

fn format_station(station: &RunReportStation) -> String {
    let head = format!(
        "  {}-{} [{}] {} {}",
        station.segment + 1,
        station.station + 1,
        station.result,
        station.do_action.as_deref().unwrap_or("?"),
        station.to.as_deref().unwrap_or("")
    );
    let mut bits = vec![format_ms(station.ms), format!("尝试 {}", station.attempts)];
    if !station.evidence.is_empty() {
        bits.push(format!("证据 {}", station.evidence.join("、")));
    }
    let trimmed_note = js_trim(&station.note);
    let reason = station
        .reason
        .as_deref()
        .or_else(|| (!trimmed_note.is_empty()).then_some(trimmed_note));
    if matches!(
        station.result,
        RunReportStationResult::Skipped
            | RunReportStationResult::Failed
            | RunReportStationResult::Blocked
    ) && let Some(reason_text) = reason
    {
        bits.push(format!("原因: {reason_text}"));
    } else if station.result == RunReportStationResult::Done && !trimmed_note.is_empty() {
        bits.push(trimmed_note.to_owned());
    }
    format!("{head} · {}", bits.join(" · "))
}

fn metrics_chest_key(event: &RunEvent) -> String {
    if let (Some(map), Some([x, y])) = (event.map.flatten(), event.cell.flatten()) {
        return format!("{map}:{x},{y}:{}", event.item.as_deref().unwrap_or(""));
    }
    format!("at:{}", key_of(event.segment, event.station))
}

/// The reason's stable head: coordinates and preparation details after it are not the problem.
fn blocked_group_reason(event: &RunEvent) -> String {
    let raw = reason_of(event);
    let without_wait = js_trim(strip_wait_prefix(&raw));
    let head = match without_wait.find([':', '：', '；', ';', '(', '（']) {
        Some(end) => js_trim(&without_wait[..end]),
        None => without_wait,
    };
    if head.is_empty() {
        NO_REASON.to_owned()
    } else {
        head.to_owned()
    }
}

fn blocked_group_key(event: &RunEvent, reason: &str) -> String {
    let chapter = event
        .chapter
        .map(|value| value.to_string())
        .unwrap_or_else(|| "?".to_owned());
    format!(
        "{chapter}:{}:{reason}",
        key_of(event.segment, event.station)
    )
}

/// The §7 metrics are chapter-level when the caller passes every run of the chapter.
fn compute_metrics(events: &[RunEvent], run_model_calls: Option<i64>) -> RunReportMetrics {
    let mut blocked = 0usize;
    let mut model_calls: Option<i64> = None;
    let mut groups: OrderedMap<String, RunReportRepeatedBlock> = OrderedMap::new();
    let mut chests = HashSet::new();

    for event in events {
        match event.event_type {
            RunEventType::Blocked => {
                blocked += 1;
                let reason = blocked_group_reason(event);
                let key = blocked_group_key(event, &reason);
                if let Some(group) = groups.get_mut(&key) {
                    group.count += 1;
                } else {
                    groups.insert(
                        key.clone(),
                        RunReportRepeatedBlock {
                            key,
                            chapter: event.chapter,
                            segment: event.segment,
                            station: event.station,
                            reason,
                            count: 1,
                        },
                    );
                }
            }
            RunEventType::RunEnd => {
                if let Some(calls) = event.model_calls {
                    model_calls = Some(model_calls.unwrap_or(0) + calls);
                }
            }
            RunEventType::Chest if event.opened == Some(true) => {
                chests.insert(metrics_chest_key(event));
            }
            _ => {}
        }
    }

    let mut repeated_groups: Vec<RunReportRepeatedBlock> = groups
        .into_values()
        .filter(|group| group.count > 1)
        .collect();
    repeated_groups.sort_by_key(|group| std::cmp::Reverse(group.count));
    let repeated_blocks = repeated_groups.iter().map(|group| group.count - 1).sum();
    RunReportMetrics {
        blocked,
        repeated_blocks,
        repeated_groups,
        model_calls: model_calls.or(run_model_calls),
        chests_opened: chests.len(),
    }
}

fn segment_at<'a>(
    segment_map: &'a mut HashMap<i64, SegmentAccumulator>,
    plan: Option<&ChapterPlan>,
    index: i64,
    section: &str,
) -> &'a mut SegmentAccumulator {
    let entry = segment_map
        .entry(index)
        .or_insert_with(|| SegmentAccumulator {
            section: section_of_segment(plan, index, section),
            status: PENDING.to_owned(),
            start_at: None,
            ms: None,
        });
    if entry.section.is_empty() && !section.is_empty() {
        entry.section = section.to_owned();
    }
    entry
}

fn station_at<'a>(
    station_map: &'a mut OrderedMap<String, StationAccumulator>,
    plan: Option<&ChapterPlan>,
    event: &RunEvent,
) -> &'a mut StationAccumulator {
    let segment = event.segment.unwrap_or(0);
    let station = event.station.unwrap_or(0);
    let key = key_of(Some(segment), Some(station));
    if station_map.get(&key).is_none() {
        station_map.insert(
            key.clone(),
            StationAccumulator {
                key: key.clone(),
                segment,
                section: event
                    .section
                    .clone()
                    .unwrap_or_else(|| section_of_segment(plan, segment, "")),
                station,
                do_action: event.action.clone(),
                to: event.to.clone(),
                map: event.map.flatten(),
                cell: event.cell.flatten(),
                result: RunReportStationResult::Pending,
                attempts: 0,
                ms: None,
                evidence: Vec::new(),
                note: String::new(),
                reason: None,
            },
        );
    }
    // Just inserted if absent.
    let record = match station_map.get_mut(&key) {
        Some(record) => record,
        None => unreachable!("station entry was inserted above"),
    };
    if let Some(section) = &event.section
        && record.section.is_empty()
    {
        record.section = section.clone();
    }
    if let Some(action) = &event.action {
        record.do_action = Some(action.clone());
    }
    if let Some(to) = &event.to {
        record.to = Some(to.clone());
    }
    if let Some(map_value) = event.map {
        record.map = map_value;
    }
    if let Some(cell_value) = event.cell {
        record.cell = cell_value;
    }
    record
}

fn to_report_station(record: &StationAccumulator, plan: Option<&ChapterPlan>) -> RunReportStation {
    RunReportStation {
        segment: record.segment,
        section: if record.section.is_empty() {
            section_of_segment(plan, record.segment, "")
        } else {
            record.section.clone()
        },
        station: record.station,
        do_action: record.do_action.clone(),
        to: record.to.clone(),
        map: record.map,
        cell: record.cell,
        result: record.result,
        attempts: record.attempts,
        ms: record.ms,
        evidence: record.evidence.clone(),
        note: record.note.clone(),
        reason: record.reason.clone(),
    }
}

/// Build the report from one run's events, the chapter plan and (optional) progress file.
pub fn build_chapter_run_report(input: BuildChapterRunReportInput<'_>) -> ChapterRunReport {
    let BuildChapterRunReportInput {
        game,
        run,
        events,
        plan,
        progress,
        chapter: input_chapter,
        chapter_events,
    } = input;

    let chapter = input_chapter
        .or_else(|| plan.map(|p| p.chapter))
        .or_else(|| events.iter().find_map(|event| event.chapter))
        .or_else(|| progress.map(|p| p.chapter));

    let mut station_map: OrderedMap<String, StationAccumulator> = OrderedMap::new();
    let mut segment_map: HashMap<i64, SegmentAccumulator> = HashMap::new();
    let mut fallbacks: Vec<RunReportFallback> = Vec::new();
    let mut battles: Vec<RunReportBattle> = Vec::new();
    let mut level_map: OrderedMap<String, RunReportLevel> = OrderedMap::new();
    let mut heals: Vec<RunReportHeal> = Vec::new();
    let mut buys: Vec<RunReportBuy> = Vec::new();
    let mut warnings: Vec<String> = Vec::new();
    let mut chest_events: OrderedMap<String, &RunEvent> = OrderedMap::new();

    let mut status = progress
        .map(|p| p.status.as_str().to_owned())
        .unwrap_or_else(|| "unknown".to_owned());
    let mut started_at: Option<String> = progress.map(|p| p.started_at.clone());
    let mut ended_at: Option<String> = progress.and_then(|p| p.finished_at.clone());
    let mut run_ms: Option<f64> = None;
    let mut model_calls: Option<i64> = None;
    let mut report_battles: Option<i64> = None;
    let mut blocked: Option<RunReportBlocked> = None;
    let mut resume: Option<RunReportResume> = None;
    let mut goal = plan
        .map(|p| p.goal.clone())
        .or_else(|| progress.map(|p| p.goal.clone()))
        .unwrap_or_default();

    for event in events {
        if let Some(segment_idx) = event.segment {
            segment_at(
                &mut segment_map,
                plan,
                segment_idx,
                event.section.as_deref().unwrap_or(""),
            );
        }
        match event.event_type {
            RunEventType::RunStart => {
                status = "running".to_owned();
                started_at = Some(event.at.clone());
                if let Some(note) = &event.note
                    && !note.is_empty()
                {
                    goal = note.clone();
                }
            }
            RunEventType::RunEnd => {
                if let Some(event_status) = &event.status {
                    status = event_status.clone();
                }
                ended_at = Some(event.at.clone());
                run_ms = event.ms.flatten();
                if let Some(calls) = event.model_calls {
                    model_calls = Some(calls);
                }
                if let Some(count) = event.battles {
                    report_battles = Some(count);
                }
            }
            RunEventType::SegmentStart => {
                let Some(segment_idx) = event.segment else {
                    continue;
                };
                let segment = segment_at(
                    &mut segment_map,
                    plan,
                    segment_idx,
                    event.section.as_deref().unwrap_or(""),
                );
                segment.start_at = Some(event.at.clone());
                segment.status = "running".to_owned();
            }
            RunEventType::SegmentEnd => {
                let Some(segment_idx) = event.segment else {
                    continue;
                };
                let segment = segment_at(
                    &mut segment_map,
                    plan,
                    segment_idx,
                    event.section.as_deref().unwrap_or(""),
                );
                if let Some(event_status) = &event.status {
                    segment.status = event_status.clone();
                }
                if let Some(ms) = event.ms.flatten() {
                    segment.ms = Some(ms);
                }
            }
            RunEventType::StationStart => {
                let record = station_at(&mut station_map, plan, event);
                record.attempts += 1;
                record.result = RunReportStationResult::Current;
            }
            RunEventType::StationEnd => {
                let record = station_at(&mut station_map, plan, event);
                // A retried segment marks already-finished stations done again. Keep the first
                // real completion's evidence and time; the dummy event only says "already done".
                if record.result == RunReportStationResult::Done
                    && !is_retry_prefix_note(Some(&record.note))
                {
                    record.attempts = record.attempts.max(event.attempt.unwrap_or(0));
                    continue;
                }
                record.result = event
                    .result
                    .map(RunReportStationResult::from)
                    .unwrap_or(RunReportStationResult::Failed);
                record.ms = event.ms.flatten().or(record.ms);
                record.note = event.note.clone().unwrap_or_default();
                let reason = reason_of(event);
                record.reason = (!reason.is_empty()).then_some(reason);
                record.evidence = event.evidence.clone().unwrap_or_default();
                record.attempts = record.attempts.max(event.attempt.unwrap_or(0));
            }
            RunEventType::Fallback => {
                let reason = fallback_reason_of(event);
                fallbacks.push(RunReportFallback {
                    kind: event.kind.clone().unwrap_or_else(|| "other".to_owned()),
                    reason: if reason.is_empty() {
                        NO_REASON.to_owned()
                    } else {
                        reason
                    },
                    segment: event.segment,
                    station: event.station,
                });
            }
            RunEventType::Blocked => {
                let where_label = where_text(event.segment, event.station);
                let reason = blocked_reason_of(event);
                blocked = Some(RunReportBlocked {
                    segment: event.segment,
                    station: event.station,
                    where_text: where_label,
                    reason: if reason.is_empty() {
                        NO_REASON.to_owned()
                    } else {
                        reason
                    },
                });
            }
            RunEventType::Battle => {
                battles.push(RunReportBattle {
                    kind: if event.kind.as_deref() == Some("boss") {
                        RunReportBattleKind::Boss
                    } else {
                        RunReportBattleKind::Normal
                    },
                    enemies: event.enemies.clone().unwrap_or_default(),
                    won: event.won == Some(true),
                    ms: event.ms.flatten(),
                });
            }
            RunEventType::Chest => {
                let key = key_of(event.segment, event.station);
                let prior_opened = chest_events
                    .get(&key)
                    .is_some_and(|prior| prior.opened == Some(true));
                if prior_opened
                    && event.opened == Some(true)
                    && is_retry_prefix_note(event.note.as_deref())
                {
                    continue;
                }
                chest_events.insert(key, event);
            }
            RunEventType::Level => {
                let member = event.member.clone().unwrap_or_else(|| "?".to_owned());
                let from = event.from_level.flatten();
                let to = event.to_level.flatten();
                if let Some(prior) = level_map.get_mut(&member) {
                    prior.from = prior.from.or(from);
                    prior.to = to.or(prior.to);
                    prior.segment = event.segment.or(prior.segment);
                } else {
                    level_map.insert(
                        member.clone(),
                        RunReportLevel {
                            member,
                            from,
                            to,
                            segment: event.segment,
                        },
                    );
                }
            }
            RunEventType::Heal => {
                heals.push(RunReportHeal {
                    before_hp: event.before_hp.flatten(),
                    after_hp: event.after_hp.flatten(),
                    used: event
                        .used
                        .clone()
                        .or_else(|| event.note.clone())
                        .unwrap_or_default(),
                    segment: event.segment,
                    station: event.station,
                });
            }
            RunEventType::Buy => {
                buys.push(RunReportBuy {
                    item: event.item.clone().unwrap_or_else(|| "?".to_owned()),
                    count: event.count,
                    bought: event.bought,
                    note: reason_of(event),
                });
            }
            RunEventType::Resume => {
                resume = Some(RunReportResume {
                    from: event.from.flatten().or(event.station),
                    skipped: event.skipped.clone().unwrap_or_default(),
                    note: event.note.clone().unwrap_or_default(),
                });
            }
            RunEventType::Warn => {
                let line = reason_of(event);
                if !line.is_empty() {
                    warnings.push(line);
                }
            }
            RunEventType::Handoff | RunEventType::Presettle => {}
        }
    }

    let levels: Vec<RunReportLevel> = level_map.into_values().collect();
    let levels_gained: i64 = levels
        .iter()
        .map(|level| match (level.from, level.to) {
            (Some(from), Some(to)) => (to - from).max(0),
            _ => 0,
        })
        .sum();

    // The plan is authoritative for what should have run; progress covers runs whose structured
    // log predates this task. Events fill in whatever actually ran.
    let mut stations: Vec<RunReportStation> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();

    if let Some(plan_ref) = plan {
        for (seg_idx, segment_plan) in plan_ref.segments.iter().enumerate() {
            for (sta_idx, planned) in segment_plan.stations.iter().enumerate() {
                let seg_i64 = seg_idx as i64;
                let sta_i64 = sta_idx as i64;
                let key = key_of(Some(seg_i64), Some(sta_i64));
                if let Some(record) = station_map.get(&key) {
                    seen.insert(record.key.clone());
                    stations.push(to_report_station(record, plan));
                    continue;
                }
                let old = progress
                    .and_then(|p| p.segments.get(seg_idx))
                    .and_then(|seg| seg.stations.get(sta_idx));
                let result = match old.map(|entry| entry.status) {
                    Some(ChapterStationStatus::Done) => RunReportStationResult::Done,
                    Some(ChapterStationStatus::Skipped) => RunReportStationResult::Skipped,
                    Some(ChapterStationStatus::Failed) => RunReportStationResult::Failed,
                    Some(ChapterStationStatus::Current) => RunReportStationResult::Current,
                    _ => RunReportStationResult::Pending,
                };
                let note = old.map(|entry| entry.note.clone()).unwrap_or_default();
                let reason = match old {
                    Some(entry) if !js_trim(&entry.note).is_empty() => Some(entry.note.clone()),
                    _ => None,
                };
                seen.insert(key);
                stations.push(RunReportStation {
                    segment: seg_i64,
                    section: segment_plan.section.clone(),
                    station: sta_i64,
                    do_action: Some(planned.do_action.as_str().to_owned()),
                    to: Some(describe_target(&planned.target)),
                    map: target_map_id(&planned.target),
                    cell: target_cell(&planned.target),
                    result,
                    attempts: 0,
                    ms: None,
                    evidence: Vec::new(),
                    note,
                    reason,
                });
            }
        }
    }

    for record in station_map.values() {
        if seen.contains(&record.key) {
            continue;
        }
        // A station the current plan no longer has: keep it so an old run still explains itself.
        if let Some(plan_ref) = plan
            && let (Ok(seg_idx), Ok(sta_idx)) = (
                usize::try_from(record.segment),
                usize::try_from(record.station),
            )
            && plan_ref
                .segments
                .get(seg_idx)
                .and_then(|seg| seg.stations.get(sta_idx))
                .is_some()
        {
            continue;
        }
        seen.insert(record.key.clone());
        stations.push(to_report_station(record, plan));
    }

    stations.sort_by(|left, right| {
        left.segment
            .cmp(&right.segment)
            .then_with(|| left.station.cmp(&right.station))
    });

    let mut indexes: BTreeSet<i64> = BTreeSet::new();
    if let Some(plan_ref) = plan {
        for idx in 0..plan_ref.segments.len() {
            indexes.insert(idx as i64);
        }
    }
    for &idx in segment_map.keys() {
        indexes.insert(idx);
    }
    for station in &stations {
        indexes.insert(station.segment);
    }
    if let Some(progress_ref) = progress {
        for idx in 0..progress_ref.segments.len() {
            indexes.insert(idx as i64);
        }
    }

    let mut segments: Vec<RunReportSegment> = Vec::new();
    for index in indexes {
        let segment = segment_map.get(&index);
        let segment_stations: Vec<RunReportStation> = stations
            .iter()
            .filter(|station| station.segment == index)
            .cloned()
            .collect();
        let prior = usize::try_from(index)
            .ok()
            .and_then(|pos| progress.and_then(|p| p.segments.get(pos)));
        let fallback_status = match prior {
            None => PENDING,
            Some(row)
                if row
                    .stations
                    .iter()
                    .any(|station| station.status == ChapterStationStatus::Failed) =>
            {
                "exception"
            }
            Some(_) => "done",
        };
        let inferred = segment_status(&segment_stations, fallback_status);
        let started = segment.filter(|entry| entry.start_at.is_some());
        let seg_status = match started {
            None => PENDING.to_owned(),
            Some(entry) if entry.status != PENDING && entry.status != "running" => {
                entry.status.clone()
            }
            Some(_) => inferred,
        };
        let ms = match started {
            None => None,
            Some(entry) => entry.ms.or_else(|| {
                if segment_stations.iter().all(|station| station.ms.is_none()) {
                    None
                } else {
                    Some(
                        segment_stations
                            .iter()
                            .map(|station| station.ms.unwrap_or(0.0))
                            .sum(),
                    )
                }
            }),
        };
        let section = segment
            .map(|entry| entry.section.as_str())
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
            .or_else(|| {
                let from_plan = section_of_segment(plan, index, "");
                (!from_plan.is_empty()).then_some(from_plan)
            })
            .or_else(|| {
                prior
                    .map(|row| row.section.as_str())
                    .filter(|value| !value.is_empty())
                    .map(str::to_owned)
            })
            .unwrap_or_default();

        segments.push(RunReportSegment {
            index,
            section,
            status: seg_status,
            stations: segment_stations,
            ms,
        });
    }

    for event in events {
        if event.event_type == RunEventType::Chest && event.opened != Some(true) {
            chest_events.insert(key_of(event.segment, event.station), event);
        }
    }

    let planned_chests: Vec<&RunReportStation> = stations
        .iter()
        .filter(|station| station.do_action.as_deref() == Some("open"))
        .collect();
    let mut opened_keys: HashSet<String> = HashSet::new();
    let mut skipped_items: Vec<RunReportChest> = Vec::new();
    let mut skipped_keys: HashSet<String> = HashSet::new();
    let mut chest_lines: OrderedMap<String, RunReportChest> = OrderedMap::new();

    for station in &planned_chests {
        let key = key_of(Some(station.segment), Some(station.station));
        if station.result == RunReportStationResult::Done && js_trim(&station.note) != "已开过" {
            opened_keys.insert(key.clone());
        }
        if station.result == RunReportStationResult::Skipped {
            skipped_keys.insert(key);
            let item = if station.do_action.as_deref() == Some("open") {
                station.to.clone().unwrap_or_else(|| "宝箱".to_owned())
            } else {
                station.to.clone().unwrap_or_default()
            };
            let reason = station.reason.clone().unwrap_or_else(|| {
                if station.note.is_empty() {
                    NO_REASON.to_owned()
                } else {
                    station.note.clone()
                }
            });
            skipped_items.push(RunReportChest {
                segment: Some(station.segment),
                station: Some(station.station),
                map: station.map,
                cell: station.cell,
                item,
                reason: Some(reason),
            });
        }
    }

    for (key, event) in chest_events.iter() {
        let reason_str = reason_of(event);
        let line = RunReportChest {
            segment: event.segment,
            station: event.station,
            map: event.map.flatten(),
            cell: event.cell.flatten(),
            item: event.item.clone().unwrap_or_else(|| "宝箱".to_owned()),
            reason: (!reason_str.is_empty()).then_some(reason_str),
        };
        chest_lines.insert(key.clone(), line.clone());
        if event.opened == Some(true) {
            opened_keys.insert(key.clone());
        } else {
            opened_keys.remove(key);
        }
        if event.opened != Some(true)
            && event.result == Some(RunStationResult::Skipped)
            && !skipped_keys.contains(key)
        {
            skipped_keys.insert(key.clone());
            skipped_items.push(RunReportChest {
                reason: Some(line.reason.unwrap_or_else(|| NO_REASON.to_owned())),
                ..line
            });
        }
    }

    for (key, line) in chest_lines.iter() {
        if !skipped_keys.contains(key) {
            continue;
        }
        if let Some(found) = skipped_items
            .iter_mut()
            .find(|entry| key_of(entry.segment, entry.station) == *key)
        {
            // The chest event carries the item name and cell even when the station line was generic.
            let merged_reason = line.reason.clone().or_else(|| found.reason.clone());
            *found = RunReportChest {
                reason: merged_reason,
                ..line.clone()
            };
        }
    }

    // Plan entries the model deliberately gave up are skipped collection targets too. v2 targets
    // are compared by stable id, not by display text.
    let mut planned_open_targets: HashSet<String> = HashSet::new();
    if let Some(plan_ref) = plan {
        for segment in &plan_ref.segments {
            for station in &segment.stations {
                if station.do_action.as_str() == "open" {
                    planned_open_targets.insert(report_target_key(&station.target));
                }
            }
        }
    }

    let mut planned_skips = 0usize;
    if let Some(skipped_list) = plan.and_then(|p| p.skipped.as_deref()) {
        for skipped in skipped_list {
            let (target, default_item, why) = match skipped {
                ChapterSkipped::Chest { target, why } => {
                    (StationTarget::Chest(target.clone()), "宝箱", why)
                }
                ChapterSkipped::Hidden { target, why } => {
                    (StationTarget::HiddenItem(target.clone()), "隐藏道具", why)
                }
                _ => continue,
            };
            if planned_open_targets.contains(&report_target_key(&target)) {
                continue;
            }
            planned_skips += 1;
            skipped_items.push(RunReportChest {
                segment: None,
                station: None,
                map: target_map_id(&target),
                cell: target_cell(&target),
                item: target
                    .name()
                    .map(str::to_owned)
                    .unwrap_or_else(|| default_item.to_owned()),
                reason: Some(why.clone()),
            });
        }
    }

    skipped_items.sort_by(|left, right| {
        if left.segment == right.segment {
            left.station.unwrap_or(0).cmp(&right.station.unwrap_or(0))
        } else {
            left.segment.unwrap_or(-1).cmp(&right.segment.unwrap_or(-1))
        }
    });
    let planned = planned_chests.len() + planned_skips;

    let mut by_kind = FallbackKindCounts::new();
    for fallback in &fallbacks {
        by_kind.increment(&fallback.kind);
    }

    let normal_total = battles
        .iter()
        .filter(|battle| battle.kind == RunReportBattleKind::Normal)
        .count();
    let normal_won = battles
        .iter()
        .filter(|battle| battle.kind == RunReportBattleKind::Normal && battle.won)
        .count();
    let normal_lost = normal_total - normal_won;
    let boss_total = battles
        .iter()
        .filter(|battle| battle.kind == RunReportBattleKind::Boss)
        .count();
    let boss_won = battles
        .iter()
        .filter(|battle| battle.kind == RunReportBattleKind::Boss && battle.won)
        .count();
    let boss_lost = boss_total - boss_won;
    let battle_total = report_battles.unwrap_or(battles.len() as i64);

    if progress.is_some_and(|p| p.status == ChapterProgressStatus::Blocked) {
        status = "blocked".to_owned();
    }
    if blocked.is_none()
        && let Some(progress_ref) = progress
        && let Some(blocked_text) = &progress_ref.blocked_text
    {
        blocked = Some(RunReportBlocked {
            segment: Some(progress_ref.segment),
            station: None,
            where_text: where_text(Some(progress_ref.segment), None),
            reason: blocked_text.clone(),
        });
    }
    if blocked.is_none() && (status == "exception" || status == "blocked") {
        let last = events
            .iter()
            .rev()
            .find(|event| event.event_type == RunEventType::RunEnd);
        let reason = last
            .and_then(|event| event.note.as_deref())
            .or_else(|| {
                progress
                    .and_then(|p| p.previous_exception.as_ref())
                    .map(|exc| exc.detail.as_str())
            })
            .unwrap_or(NO_REASON)
            .to_owned();
        let seg = last
            .and_then(|event| event.segment)
            .or_else(|| progress.map(|p| p.segment));
        let sta = last.and_then(|event| event.station);
        blocked = Some(RunReportBlocked {
            segment: seg,
            station: sta,
            where_text: where_text(seg, sta),
            reason,
        });
    }

    let start_ms = time_of(started_at.as_deref());
    let end_ms = time_of(ended_at.as_deref());
    let minutes = if let Some(ms) = run_ms {
        Some(round_minutes(ms))
    } else if let (Some(start), Some(end)) = (start_ms, end_ms) {
        Some(round_minutes((end - start).max(0.0)))
    } else if let Some(progress_ref) = progress {
        match (
            time_of(Some(&progress_ref.updated_at)),
            time_of(Some(&progress_ref.started_at)),
        ) {
            (Some(updated), Some(started)) => {
                Some(js_round(((updated - started) / 60_000.0) * 10.0) / 10.0)
            }
            _ => None,
        }
    } else {
        None
    };

    let metrics = compute_metrics(chapter_events.unwrap_or(events), model_calls);

    ChapterRunReport {
        game: game.to_owned(),
        run: run.to_owned(),
        chapter,
        goal,
        status,
        started_at,
        ended_at,
        minutes,
        model_calls,
        metrics,
        segments,
        fallbacks: RunReportFallbacks {
            total: fallbacks.len(),
            by_kind,
            items: fallbacks,
        },
        chests: RunReportChests {
            planned,
            opened: opened_keys.len(),
            skipped: skipped_items.len(),
            skipped_items,
        },
        blocked,
        battles: RunReportBattles {
            total: battle_total,
            normal: RunReportBattleCounts {
                total: normal_total,
                won: normal_won,
                lost: normal_lost,
            },
            boss: RunReportBattleCounts {
                total: boss_total,
                won: boss_won,
                lost: boss_lost,
            },
            items: battles,
        },
        levels,
        levels_gained,
        heals,
        buys,
        resume,
        warnings,
    }
}

/// The same content as one plain-text screen.
pub fn format_chapter_run_report(report: &ChapterRunReport) -> String {
    let mut lines: Vec<String> = Vec::new();
    let title = match report.chapter {
        None => "未知章".to_owned(),
        Some(chapter) => {
            if report.goal.is_empty() {
                format!("章 {chapter}")
            } else {
                format!("章 {chapter}「{}」", report.goal)
            }
        }
    };
    let calls = report
        .model_calls
        .map(|count| count.to_string())
        .unwrap_or_else(|| "?".to_owned());
    let minutes_text = match report.minutes {
        None => "? 分".to_owned(),
        Some(minutes) => format!("{} 分", format_js_number(minutes)),
    };
    lines.push(format!(
        "{title} {} · run {} · {} · {minutes_text} · 模型调用 {calls} 次",
        report.game,
        report.run,
        status_text(&report.status)
    ));
    let metric_calls = report
        .metrics
        .model_calls
        .map(|count| count.to_string())
        .unwrap_or_else(|| "?".to_owned());
    lines.push(format!(
        "指标: 阻塞 {} 次（同因重复 {} 次） · 模型调用 {metric_calls} 次 · 宝箱开 {} 个",
        report.metrics.blocked, report.metrics.repeated_blocks, report.metrics.chests_opened
    ));
    if !report.metrics.repeated_groups.is_empty() {
        let groups = report
            .metrics
            .repeated_groups
            .iter()
            .take(5)
            .map(|group| {
                format!(
                    "{}「{}」×{}",
                    where_text(group.segment, group.station),
                    group.reason,
                    group.count
                )
            })
            .collect::<Vec<_>>()
            .join("；");
        lines.push(format!("重复阻塞: {groups}"));
    }
    if let Some(resume) = &report.resume {
        let skipped = if resume.skipped.is_empty() {
            String::new()
        } else {
            let nums = resume
                .skipped
                .iter()
                .map(|index| (index + 1).to_string())
                .collect::<Vec<_>>()
                .join("、");
            format!("；跳过第 {nums} 站")
        };
        let from = resume
            .from
            .map(|index| (index + 1).to_string())
            .unwrap_or_else(|| "?".to_owned());
        let note = if resume.note.is_empty() {
            String::new()
        } else {
            format!("（{}）", resume.note)
        };
        lines.push(format!("续跑: 从第 {from} 站开始{skipped}{note}"));
    }
    for segment in &report.segments {
        lines.push(format!(
            "段 {}「{}」{} · {} 站 · {}",
            segment.index + 1,
            segment.section,
            status_text(&segment.status),
            segment.stations.len(),
            format_ms(segment.ms)
        ));
        for station in &segment.stations {
            lines.push(format_station(station));
        }
    }
    if report.segments.is_empty() {
        lines.push("（没有段记录）".to_owned());
    }

    lines.push(format!(
        "宝箱/隐藏道具: 计划 {}，开 {}，跳过 {}",
        report.chests.planned, report.chests.opened, report.chests.skipped
    ));
    for item in &report.chests.skipped_items {
        let where_label = if item.segment.is_none() {
            match item.map {
                None => "计划放弃".to_owned(),
                Some(map) => format!("地图 {map}"),
            }
        } else {
            let map_part = item
                .map
                .map(|map| format!(" 地图 {map}"))
                .unwrap_or_default();
            let cell_part = item
                .cell
                .map(|[x, y]| format!(" ({x},{y})"))
                .unwrap_or_default();
            format!(
                "{}{map_part}{cell_part}",
                where_text(item.segment, item.station)
            )
        };
        lines.push(format!(
            "  - {where_label} {}: {}",
            item.item,
            item.reason.as_deref().unwrap_or(NO_REASON)
        ));
    }

    let kinds = report
        .fallbacks
        .by_kind
        .iter()
        .map(|(kind, count)| format!("{kind} {count}"))
        .collect::<Vec<_>>()
        .join("、");
    if kinds.is_empty() {
        lines.push(format!("兜底: {} 次", report.fallbacks.total));
    } else {
        lines.push(format!("兜底: {} 次 ({kinds})", report.fallbacks.total));
    }
    for fallback in &report.fallbacks.items {
        lines.push(format!(
            "  - {} {}: {}",
            fallback.kind,
            where_text(fallback.segment, fallback.station),
            fallback.reason
        ));
    }

    if let Some(blocked) = &report.blocked {
        lines.push(format!(
            "等待修复: {}：{}",
            blocked.where_text, blocked.reason
        ));
    }

    let normal = &report.battles.normal;
    let boss = &report.battles.boss;
    lines.push(format!(
        "战斗: {} 场 (普通 {}: 胜 {} 负 {}；首领 {}: 胜 {} 负 {})",
        report.battles.total,
        normal.total,
        normal.won,
        normal.lost,
        boss.total,
        boss.won,
        boss.lost
    ));
    for battle in &report.battles.items {
        let kind_label = match battle.kind {
            RunReportBattleKind::Boss => "首领",
            RunReportBattleKind::Normal => "普通",
        };
        let enemies = if battle.enemies.is_empty() {
            "敌人读不到".to_owned()
        } else {
            battle.enemies.join("、")
        };
        let outcome = if battle.won { "胜" } else { "负" };
        lines.push(format!(
            "  - {kind_label} {enemies}: {outcome} · {}",
            format_ms(battle.ms)
        ));
    }
    if report.battles.items.is_empty() && report.battles.total > 0 {
        lines.push("  - （旧日志只有总数，没有逐场明细）".to_owned());
    }

    if report.levels_gained == 0 {
        lines.push("升级: 0 次".to_owned());
    } else {
        let entries = report
            .levels
            .iter()
            .filter(|level| matches!((level.from, level.to), (Some(from), Some(to)) if to > from))
            .map(|level| {
                let from = level
                    .from
                    .map(|v| v.to_string())
                    .unwrap_or_else(|| "?".to_owned());
                let to = level
                    .to
                    .map(|v| v.to_string())
                    .unwrap_or_else(|| "?".to_owned());
                format!("{} {from}→{to}", level.member)
            })
            .collect::<Vec<_>>()
            .join("、");
        lines.push(format!("升级: {} 次 ({entries})", report.levels_gained));
    }

    if report.heals.is_empty() {
        lines.push("回复: 0 次".to_owned());
    } else {
        let entries = report
            .heals
            .iter()
            .map(|heal| {
                let before = heal
                    .before_hp
                    .map(|hp| format!("{hp}%"))
                    .unwrap_or_else(|| "?".to_owned());
                let after = heal
                    .after_hp
                    .map(|hp| format!("{hp}%"))
                    .unwrap_or_else(|| "?".to_owned());
                let used = if heal.used.is_empty() {
                    String::new()
                } else {
                    format!(" {}", heal.used)
                };
                format!("{before}→{after}{used}")
            })
            .collect::<Vec<_>>()
            .join("；");
        lines.push(format!("回复: {} 次 ({entries})", report.heals.len()));
    }

    if !report.buys.is_empty() {
        let entries = report
            .buys
            .iter()
            .map(|buy| {
                let count = buy
                    .count
                    .map(|v| v.to_string())
                    .unwrap_or_else(|| "?".to_owned());
                let bought = buy
                    .bought
                    .map(|v| v.to_string())
                    .unwrap_or_else(|| "?".to_owned());
                format!("{}×{count}(买到 {bought})", buy.item)
            })
            .collect::<Vec<_>>()
            .join("、");
        lines.push(format!("购买: {} 次 ({entries})", report.buys.len()));
    }
    if !report.warnings.is_empty() {
        lines.push(format!("警告: {}", report.warnings.join("；")));
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::process::Command;

    use ffpr_data::shared::Env;

    use super::{
        BuildChapterRunReportInput, FallbackKindCounts, RunReportRepeatedBlock,
        RunReportStationResult, build_chapter_run_report, format_chapter_run_report, js_to_fixed_1,
        load_chapter_report_context,
    };
    use crate::log::{
        RunEvent, RunEventInput, RunEventType, RunStationResult, read_run_events, run_file,
    };
    use crate::plan::{
        BossReference, ChapterBossLostFallback, ChapterFallback, ChapterPlan, ChapterProgress,
        ChapterProgressSegment, ChapterProgressStation, ChapterProgressStatus, ChapterSkipped,
        ChapterStationStatus, ChestReference, EventReference, HiddenItemReference, MapReference,
        PlanEquipMode, PlanPrep, PlanStation, PlanStationAction, SavePointReference, SegmentPlan,
        StationTarget,
    };

    fn plan_base() -> ChapterPlan {
        ChapterPlan {
            version: 2,
            chapter: 2,
            goal: "跑完第二章".to_owned(),
            end_event: Some(EventReference {
                map_id: 9001,
                file: "ev_test.json".to_owned(),
                entity_id: 7,
                name: None,
            }),
            segments: vec![
                SegmentPlan {
                    version: 2,
                    index: 0,
                    section: "第一节".to_owned(),
                    goal: "第一节目标".to_owned(),
                    prep: PlanPrep {
                        jobs: Vec::new(),
                        equip: PlanEquipMode::Keep,
                        buy: Vec::new(),
                        rows: Vec::new(),
                    },
                    stations: vec![
                        PlanStation {
                            index: 0,
                            target: StationTarget::Chest(ChestReference {
                                map_id: 10,
                                flag_id: 12,
                                name: None,
                            }),
                            do_action: PlanStationAction::Open,
                            why: Some("宝箱 帐篷".to_owned()),
                            choose: None,
                            until: None,
                            items: None,
                            optional: None,
                            book: None,
                        },
                        PlanStation {
                            index: 1,
                            target: StationTarget::Map(MapReference {
                                map_id: 10,
                                name: Some("测试地图".to_owned()),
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
                            index: 2,
                            target: StationTarget::Boss(BossReference {
                                group_id: 9,
                                name: Some("风之水晶".to_owned()),
                            }),
                            do_action: PlanStationAction::Boss,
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
                    section: "第二节".to_owned(),
                    goal: "第二节目标".to_owned(),
                    prep: PlanPrep {
                        jobs: Vec::new(),
                        equip: PlanEquipMode::Keep,
                        buy: Vec::new(),
                        rows: Vec::new(),
                    },
                    stations: vec![
                        PlanStation {
                            index: 0,
                            target: StationTarget::HiddenItem(HiddenItemReference {
                                map_id: 11,
                                flag_id: Some(8),
                                cell: None,
                                content_id: None,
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
                        PlanStation {
                            index: 1,
                            target: StationTarget::SavePoint(SavePointReference {
                                map_id: 11,
                                cell: [4, 5],
                                name: None,
                            }),
                            do_action: PlanStationAction::Save,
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
            ],
            growth: Vec::new(),
            fallback: ChapterFallback {
                retries: 1,
                boss_lost: ChapterBossLostFallback {
                    levels: 2,
                    where_map: None,
                    tries: 2,
                },
                skip_optional: true,
                heal_below_pct: 30.0,
            },
            skipped: None,
            notes: None,
        }
    }

    fn plan_with_skipped() -> ChapterPlan {
        let mut plan = plan_base();
        plan.skipped = Some(vec![
            ChapterSkipped::Chest {
                target: ChestReference {
                    map_id: 12,
                    flag_id: 3,
                    name: None,
                },
                why: "测试故意放弃宝箱".to_owned(),
            },
            ChapterSkipped::Hidden {
                target: HiddenItemReference {
                    map_id: 12,
                    flag_id: Some(4),
                    cell: None,
                    content_id: None,
                    name: None,
                },
                why: "测试故意放弃隐藏道具".to_owned(),
            },
        ]);
        plan
    }

    fn make_event(run: &str, segment: i64, mut input: RunEventInput) -> RunEvent {
        input.segment = Some(segment);
        input.section = Some(
            if segment == 0 {
                "第一节"
            } else {
                "第二节"
            }
            .to_owned(),
        );
        RunEvent::from_input(
            "2026-11-12T10:00:00.000Z".to_owned(),
            run.to_owned(),
            Some(2),
            None,
            None,
            input,
        )
    }

    fn progress_for(plan: &ChapterPlan) -> ChapterProgress {
        ChapterProgress {
            game: "ff5".to_owned(),
            chapter: plan.chapter,
            goal: plan.goal.clone(),
            revision: 1,
            started_at: "2026-11-12T10:00:00.000Z".to_owned(),
            updated_at: "2026-11-12T10:03:00.000Z".to_owned(),
            finished_at: None,
            status: ChapterProgressStatus::Exception,
            segment: 0,
            segments: plan
                .segments
                .iter()
                .enumerate()
                .map(|(segment_index, segment)| ChapterProgressSegment {
                    section: segment.section.clone(),
                    stations: segment
                        .stations
                        .iter()
                        .enumerate()
                        .map(|(station_index, station)| {
                            let done = segment_index == 0 && station_index < 2;
                            ChapterProgressStation {
                                index: station_index as i64,
                                target: station.target.clone(),
                                do_action: station.do_action,
                                status: if done {
                                    ChapterStationStatus::Done
                                } else {
                                    ChapterStationStatus::Pending
                                },
                                note: if done {
                                    if station_index == 0 {
                                        "开了帐篷".to_owned()
                                    } else {
                                        "走到了".to_owned()
                                    }
                                } else {
                                    String::new()
                                },
                            }
                        })
                        .collect(),
                })
                .collect(),
            fallbacks: Vec::new(),
            previous_exception: None,
            blocked_text: None,
        }
    }

    fn sample_events() -> Vec<RunEvent> {
        vec![
            make_event("r1", 0, {
                let mut e = RunEventInput::new(RunEventType::RunStart);
                e.note = Some("跑完第二章".to_owned());
                e
            }),
            make_event("r1", 0, RunEventInput::new(RunEventType::SegmentStart)),
            make_event("r1", 0, {
                let mut e = RunEventInput::new(RunEventType::StationStart);
                e.station = Some(0);
                e.action = Some("open".to_owned());
                e.to = Some("10:2,2".to_owned());
                e.attempt = Some(1);
                e
            }),
            make_event("r1", 0, {
                let mut e = RunEventInput::new(RunEventType::StationEnd);
                e.station = Some(0);
                e.action = Some("open".to_owned());
                e.to = Some("10:2,2".to_owned());
                e.result = Some(RunStationResult::Done);
                e.note = Some("开了帐篷".to_owned());
                e.evidence = Some(vec!["对话/剧情".to_owned()]);
                e.ms = Some(Some(1200.0));
                e.attempt = Some(1);
                e
            }),
            make_event("r1", 0, {
                let mut e = RunEventInput::new(RunEventType::Chest);
                e.station = Some(0);
                e.map = Some(Some(10));
                e.cell = Some(Some([2, 2]));
                e.item = Some("帐篷".to_owned());
                e.opened = Some(true);
                e.result = Some(RunStationResult::Done);
                e
            }),
            make_event("r1", 0, {
                let mut e = RunEventInput::new(RunEventType::StationStart);
                e.station = Some(1);
                e.action = Some("move".to_owned());
                e.to = Some("10:3,3".to_owned());
                e.attempt = Some(1);
                e
            }),
            make_event("r1", 0, {
                let mut e = RunEventInput::new(RunEventType::StationEnd);
                e.station = Some(1);
                e.action = Some("move".to_owned());
                e.to = Some("10:3,3".to_owned());
                e.result = Some(RunStationResult::Done);
                e.note = Some("走到了".to_owned());
                e.ms = Some(Some(900.0));
                e.attempt = Some(1);
                e
            }),
            make_event("r1", 0, {
                let mut e = RunEventInput::new(RunEventType::Battle);
                e.station = Some(2);
                e.kind = Some("boss".to_owned());
                e.enemies = Some(vec!["风之水晶".to_owned()]);
                e.won = Some(true);
                e.ms = Some(Some(5000.0));
                e
            }),
            make_event("r1", 0, {
                let mut e = RunEventInput::new(RunEventType::Level);
                e.member = Some("巴兹".to_owned());
                e.from_level = Some(Some(10));
                e.to_level = Some(Some(11));
                e
            }),
            make_event("r1", 0, {
                let mut e = RunEventInput::new(RunEventType::Heal);
                e.station = Some(1);
                e.before_hp = Some(Some(20));
                e.after_hp = Some(Some(100));
                e.used = Some("恢复药".to_owned());
                e
            }),
            make_event("r1", 0, {
                let mut e = RunEventInput::new(RunEventType::SegmentEnd);
                e.status = Some("done".to_owned());
                e.ms = Some(Some(8000.0));
                e
            }),
            make_event("r1", 1, RunEventInput::new(RunEventType::SegmentStart)),
            make_event("r1", 1, {
                let mut e = RunEventInput::new(RunEventType::Resume);
                e.from = Some(Some(0));
                e.skipped = Some(vec![2]);
                e.note = Some("续跑".to_owned());
                e
            }),
            make_event("r1", 1, {
                let mut e = RunEventInput::new(RunEventType::StationStart);
                e.station = Some(0);
                e.action = Some("open".to_owned());
                e.to = Some("11:4,4".to_owned());
                e.attempt = Some(1);
                e
            }),
            make_event("r1", 1, {
                let mut e = RunEventInput::new(RunEventType::StationEnd);
                e.station = Some(0);
                e.action = Some("open".to_owned());
                e.to = Some("11:4,4".to_owned());
                e.result = Some(RunStationResult::Skipped);
                e.note = Some("走不到 (4,4)".to_owned());
                e.reason = Some("走不到 (4,4)".to_owned());
                e.ms = Some(Some(800.0));
                e.attempt = Some(1);
                e
            }),
            make_event("r1", 1, {
                let mut e = RunEventInput::new(RunEventType::Chest);
                e.station = Some(0);
                e.map = Some(Some(11));
                e.cell = Some(Some([4, 4]));
                e.item = Some("眼药".to_owned());
                e.opened = Some(false);
                e.result = Some(RunStationResult::Skipped);
                e.reason = Some("走不到 (4,4)".to_owned());
                e
            }),
            make_event("r1", 1, {
                let mut e = RunEventInput::new(RunEventType::Fallback);
                e.station = Some(0);
                e.kind = Some("skip".to_owned());
                e.reason = Some("始终到不了，按兜底跳过:走不到 (4,4)".to_owned());
                e
            }),
            make_event("r1", 1, {
                let mut e = RunEventInput::new(RunEventType::StationStart);
                e.station = Some(1);
                e.action = Some("move".to_owned());
                e.to = Some("11:5,5".to_owned());
                e.attempt = Some(1);
                e
            }),
            make_event("r1", 1, {
                let mut e = RunEventInput::new(RunEventType::StationEnd);
                e.station = Some(1);
                e.action = Some("move".to_owned());
                e.to = Some("11:5,5".to_owned());
                e.result = Some(RunStationResult::Failed);
                e.note = Some("走不到地图 11".to_owned());
                e.reason = Some("走不到地图 11".to_owned());
                e.ms = Some(Some(1500.0));
                e.attempt = Some(1);
                e
            }),
            make_event("r1", 1, {
                let mut e = RunEventInput::new(RunEventType::Fallback);
                e.station = Some(1);
                e.kind = Some("retry".to_owned());
                e.reason = Some("换新路线重试 1/1".to_owned());
                e
            }),
            make_event("r1", 1, {
                let mut e = RunEventInput::new(RunEventType::Blocked);
                e.station = Some(1);
                e.reason = Some("等待修复：第 2 节第 2 站：走不到地图 11".to_owned());
                e
            }),
            make_event("r1", 1, {
                let mut e = RunEventInput::new(RunEventType::RunEnd);
                e.station = Some(1);
                e.status = Some("exception".to_owned());
                e.ms = Some(Some(180_000.0));
                e.fallbacks = Some(2);
                e.model_calls = Some(0);
                e.battles = Some(1);
                e.note = Some("走不到地图 11".to_owned());
                e
            }),
        ]
    }

    #[test]
    fn js_to_fixed_1_matches_ecmascript_rounding() {
        assert_eq!(js_to_fixed_1(0.0), "0.0");
        assert_eq!(js_to_fixed_1(-0.0), "0.0");
        assert_eq!(js_to_fixed_1(-0.04), "-0.0");
        assert_eq!(js_to_fixed_1(50.0 / 1000.0), "0.1");
        assert_eq!(js_to_fixed_1(150.0 / 1000.0), "0.1");
        assert_eq!(js_to_fixed_1(250.0 / 1000.0), "0.3");
        assert_eq!(js_to_fixed_1(1250.0 / 1000.0), "1.3");
        assert_eq!(js_to_fixed_1(-1.25), "-1.3");
        assert_eq!(js_to_fixed_1(1750.0 / 1000.0), "1.8");
        assert_eq!(js_to_fixed_1(12250.0 / 1000.0), "12.3");
        assert_eq!(js_to_fixed_1(59950.0 / 1000.0), "60.0");
    }

    #[test]
    fn retried_prefix_keeps_first_real_evidence_and_time_and_unstarted_segments_stay_pending() {
        let plan = plan_base();
        let events = vec![
            make_event("r1", 0, {
                let mut e = RunEventInput::new(RunEventType::RunStart);
                e.note = Some("跑完第二章".to_owned());
                e
            }),
            make_event("r1", 0, RunEventInput::new(RunEventType::SegmentStart)),
            make_event("r1", 0, {
                let mut e = RunEventInput::new(RunEventType::StationStart);
                e.station = Some(0);
                e.action = Some("open".to_owned());
                e.to = Some("10:2,2".to_owned());
                e.attempt = Some(1);
                e
            }),
            make_event("r1", 0, {
                let mut e = RunEventInput::new(RunEventType::StationEnd);
                e.station = Some(0);
                e.action = Some("open".to_owned());
                e.to = Some("10:2,2".to_owned());
                e.result = Some(RunStationResult::Done);
                e.evidence = Some(vec!["宝箱打开了".to_owned(), "对话/剧情".to_owned()]);
                e.note = Some("第 1 站 完成:开了帐篷".to_owned());
                e.ms = Some(Some(1200.0));
                e.attempt = Some(1);
                e
            }),
            make_event("r1", 0, {
                let mut e = RunEventInput::new(RunEventType::Chest);
                e.station = Some(0);
                e.map = Some(Some(10));
                e.cell = Some(Some([2, 2]));
                e.item = Some("帐篷".to_owned());
                e.opened = Some(true);
                e.result = Some(RunStationResult::Done);
                e
            }),
            make_event("r1", 0, {
                let mut e = RunEventInput::new(RunEventType::StationStart);
                e.station = Some(1);
                e.action = Some("move".to_owned());
                e.to = Some("10:3,3".to_owned());
                e.attempt = Some(1);
                e
            }),
            make_event("r1", 0, {
                let mut e = RunEventInput::new(RunEventType::StationEnd);
                e.station = Some(1);
                e.action = Some("move".to_owned());
                e.to = Some("10:3,3".to_owned());
                e.result = Some(RunStationResult::Done);
                e.evidence = Some(vec!["脚本移动".to_owned(), "开战".to_owned()]);
                e.note = Some("第 2 站 完成:剧情移动".to_owned());
                e.ms = Some(Some(53_269.0));
                e.attempt = Some(1);
                e
            }),
            // The chapter's retry re-marks the finished prefix done before retrying station 3.
            make_event("r1", 0, {
                let mut e = RunEventInput::new(RunEventType::StationEnd);
                e.station = Some(0);
                e.action = Some("open".to_owned());
                e.to = Some("10:2,2".to_owned());
                e.result = Some(RunStationResult::Done);
                e.evidence = Some(Vec::new());
                e.note = Some("重试前已完成，从这里接着走".to_owned());
                e.ms = Some(None);
                e.attempt = Some(0);
                e
            }),
            make_event("r1", 0, {
                let mut e = RunEventInput::new(RunEventType::Chest);
                e.station = Some(0);
                e.map = Some(Some(10));
                e.cell = Some(Some([2, 2]));
                e.item = Some("帐篷".to_owned());
                e.opened = Some(true);
                e.result = Some(RunStationResult::Done);
                e.note = Some("重试前已完成，从这里接着走".to_owned());
                e
            }),
            make_event("r1", 0, {
                let mut e = RunEventInput::new(RunEventType::StationEnd);
                e.station = Some(1);
                e.action = Some("move".to_owned());
                e.to = Some("10:3,3".to_owned());
                e.result = Some(RunStationResult::Done);
                e.evidence = Some(Vec::new());
                e.note = Some("重试前已完成，从这里接着走".to_owned());
                e.ms = Some(None);
                e.attempt = Some(0);
                e
            }),
            make_event("r1", 0, {
                let mut e = RunEventInput::new(RunEventType::SegmentEnd);
                e.status = Some("done".to_owned());
                e.ms = Some(Some(8000.0));
                e
            }),
            make_event("r1", 0, {
                let mut e = RunEventInput::new(RunEventType::RunEnd);
                e.status = Some("done".to_owned());
                e.ms = Some(Some(180_000.0));
                e.model_calls = Some(0);
                e
            }),
        ];

        let progress = progress_for(&plan);
        let report = build_chapter_run_report(BuildChapterRunReportInput {
            game: "ff5",
            run: "r1",
            events: &events,
            plan: Some(&plan),
            progress: Some(&progress),
            chapter: None,
            chapter_events: None,
        });

        let first = &report.segments[0].stations[0];
        assert_eq!(first.result, RunReportStationResult::Done);
        assert_eq!(first.evidence, vec!["宝箱打开了", "对话/剧情"]);
        assert_eq!(first.ms, Some(1200.0));
        assert!(first.note.contains("开了帐篷"));
        assert_eq!(first.attempts, 1);

        let second = &report.segments[0].stations[1];
        assert_eq!(second.evidence, vec!["脚本移动", "开战"]);
        assert_eq!(second.ms, Some(53_269.0));
        assert!(second.note.contains("剧情移动"));

        let second_segment = &report.segments[1];
        assert_eq!(second_segment.status, "pending");
        assert!(
            second_segment
                .stations
                .iter()
                .all(|station| station.result == RunReportStationResult::Pending)
        );
        assert!(format_chapter_run_report(&report).contains("段 2「第二节」pending"));
    }

    #[test]
    fn station_error_fallback_reports_exception_detail_from_same_log_event() {
        let mut events = sample_events();
        events.push(make_event("r1", 1, {
            let mut e = RunEventInput::new(RunEventType::Fallback);
            e.station = Some(1);
            e.kind = Some("retry".to_owned());
            e.reason = Some("station-error".to_owned());
            e.note = Some("假游戏不支持测试指令".to_owned());
            e
        }));
        let plan = plan_base();
        let report = build_chapter_run_report(BuildChapterRunReportInput {
            game: "ff5",
            run: "r1",
            events: &events,
            plan: Some(&plan),
            progress: None,
            chapter: None,
            chapter_events: None,
        });
        assert_eq!(
            report
                .fallbacks
                .items
                .last()
                .map(|item| item.reason.as_str()),
            Some("假游戏不支持测试指令")
        );
    }

    #[test]
    fn report_counts_stations_chests_fallbacks_battles_levels_heals_and_section7_metrics() {
        let plan = plan_base();
        let events = sample_events();
        let report = build_chapter_run_report(BuildChapterRunReportInput {
            game: "ff5",
            run: "r1",
            events: &events,
            plan: Some(&plan),
            progress: None,
            chapter: None,
            chapter_events: None,
        });

        assert_eq!(report.chapter, Some(2));
        assert_eq!(report.status, "exception");
        assert_eq!(report.minutes, Some(3.0));
        assert_eq!(report.model_calls, Some(0));
        let mut expected_by_kind = FallbackKindCounts::new();
        expected_by_kind.increment("skip");
        expected_by_kind.increment("retry");
        assert_eq!(report.fallbacks.by_kind, expected_by_kind);
        assert_eq!(report.fallbacks.total, 2);
        assert_eq!(report.chests.planned, 2);
        assert_eq!(report.chests.opened, 1);
        assert_eq!(report.chests.skipped, 1);
        assert!(
            report.chests.skipped_items[0]
                .reason
                .as_deref()
                .unwrap_or("")
                .contains("走不到 (4,4)")
        );
        assert_eq!(report.battles.total, 1);
        assert_eq!(report.battles.boss.won, 1);
        assert_eq!(report.levels.len(), 1);
        assert_eq!(report.heals.len(), 1);
        assert!(
            report
                .blocked
                .as_ref()
                .map(|b| b.reason.as_str())
                .unwrap_or("")
                .contains("走不到地图 11")
        );
        assert_eq!(report.metrics.blocked, 1);
        assert_eq!(report.metrics.repeated_blocks, 0);
        assert_eq!(report.metrics.model_calls, Some(0));
        assert_eq!(report.metrics.chests_opened, 1);

        let failed = &report.segments[1].stations[1];
        assert_eq!(failed.result, RunReportStationResult::Failed);
        assert_eq!(failed.attempts, 1);
        assert!(
            failed
                .reason
                .as_deref()
                .unwrap_or("")
                .contains("走不到地图 11")
        );

        let skipped = &report.segments[1].stations[0];
        assert_eq!(skipped.result, RunReportStationResult::Skipped);
        assert!(
            skipped
                .reason
                .as_deref()
                .unwrap_or("")
                .contains("走不到 (4,4)")
        );

        let text = format_chapter_run_report(&report);
        assert!(text.contains("宝箱/隐藏道具: 计划 2，开 1，跳过 1"));
        assert!(text.contains("兜底: 2 次 (skip 1、retry 1)"));
        assert!(text.contains("等待修复: 第 2 节第 2 站：走不到地图 11"));
        assert!(text.contains("升级: 1 次"));
        assert!(text.contains("回复: 1 次"));
        assert!(text.contains("指标: 阻塞 1 次（同因重复 0 次） · 模型调用 0 次 · 宝箱开 1 个"));
    }

    #[test]
    fn levels_gained_sums_actual_per_member_deltas_not_event_count() {
        let events = vec![
            make_event("r1", 0, {
                let mut e = RunEventInput::new(RunEventType::Level);
                e.member = Some("巴兹".to_owned());
                e.from_level = Some(Some(10));
                e.to_level = Some(Some(11));
                e
            }),
            make_event("r1", 0, {
                let mut e = RunEventInput::new(RunEventType::Level);
                e.member = Some("巴兹".to_owned());
                e.from_level = Some(Some(11));
                e.to_level = Some(Some(13));
                e
            }),
            make_event("r1", 0, {
                let mut e = RunEventInput::new(RunEventType::Level);
                e.member = Some("蕾娜".to_owned());
                e.from_level = Some(Some(8));
                e.to_level = Some(Some(9));
                e
            }),
        ];
        let report = build_chapter_run_report(BuildChapterRunReportInput {
            game: "ff5",
            run: "r1",
            events: &events,
            plan: None,
            progress: None,
            chapter: None,
            chapter_events: None,
        });
        assert_eq!(report.levels.len(), 2);
        assert_eq!(report.levels_gained, 4);
        assert!(format_chapter_run_report(&report).contains("升级: 4 次 (巴兹 10→13、蕾娜 8→9)"));
    }

    #[test]
    fn chapter_metrics_count_repeated_blocks_and_chests_across_runs() {
        let run_one = vec![
            make_event("r1", 0, RunEventInput::new(RunEventType::RunStart)),
            make_event("r1", 1, {
                let mut e = RunEventInput::new(RunEventType::Blocked);
                e.station = Some(1);
                e.reason =
                    Some("等待修复：去船边没走到 (1, 2)：准备:巴兹 换职业:测试一".to_owned());
                e
            }),
            make_event("r1", 0, {
                let mut e = RunEventInput::new(RunEventType::Blocked);
                e.station = Some(0);
                e.reason = Some("去船边没走到 (3, 4)；准备:巴兹 换职业:测试二".to_owned());
                e
            }),
            make_event("r1", 0, {
                let mut e = RunEventInput::new(RunEventType::Chest);
                e.station = Some(0);
                e.map = Some(Some(10));
                e.cell = Some(Some([2, 2]));
                e.item = Some("帐篷".to_owned());
                e.opened = Some(true);
                e
            }),
            make_event("r1", 1, {
                let mut e = RunEventInput::new(RunEventType::RunEnd);
                e.status = Some("exception".to_owned());
                e.model_calls = Some(0);
                e
            }),
        ];
        let run_two = vec![
            make_event("r2", 0, RunEventInput::new(RunEventType::RunStart)),
            make_event("r2", 1, {
                let mut e = RunEventInput::new(RunEventType::Blocked);
                e.station = Some(1);
                e.reason =
                    Some("等待修复：去船边没走到 (5, 6)：准备:巴兹 换职业:测试三".to_owned());
                e
            }),
            // The same chest opened again on resume must count once.
            make_event("r2", 0, {
                let mut e = RunEventInput::new(RunEventType::Chest);
                e.station = Some(0);
                e.map = Some(Some(10));
                e.cell = Some(Some([2, 2]));
                e.item = Some("帐篷".to_owned());
                e.opened = Some(true);
                e
            }),
            make_event("r2", 1, {
                let mut e = RunEventInput::new(RunEventType::Chest);
                e.station = Some(0);
                e.map = Some(Some(11));
                e.cell = Some(Some([4, 4]));
                e.item = Some("眼药".to_owned());
                e.opened = Some(true);
                e
            }),
            make_event("r2", 1, {
                let mut e = RunEventInput::new(RunEventType::RunEnd);
                e.status = Some("exception".to_owned());
                e.model_calls = Some(2);
                e
            }),
        ];
        let mut all = run_one.clone();
        all.extend(run_two);
        let report = build_chapter_run_report(BuildChapterRunReportInput {
            game: "ff5",
            run: "r1",
            events: &run_one,
            plan: None,
            progress: None,
            chapter: Some(2),
            chapter_events: Some(&all),
        });

        assert_eq!(report.model_calls, Some(0));
        assert_eq!(report.metrics.blocked, 3);
        assert_eq!(report.metrics.repeated_blocks, 1);
        assert_eq!(
            report.metrics.repeated_groups,
            vec![RunReportRepeatedBlock {
                key: "2:1:1:去船边没走到".to_owned(),
                chapter: Some(2),
                segment: Some(1),
                station: Some(1),
                reason: "去船边没走到".to_owned(),
                count: 2,
            }]
        );
        assert_eq!(report.metrics.model_calls, Some(2));
        assert_eq!(report.metrics.chests_opened, 2);
        let text = format_chapter_run_report(&report);
        assert!(text.contains("指标: 阻塞 3 次（同因重复 1 次） · 模型调用 2 次 · 宝箱开 2 个"));
        assert!(text.contains("重复阻塞: 第 2 节第 2 站「去船边没走到」×2"));
    }

    #[test]
    fn same_reason_head_on_different_stations_stays_in_different_groups() {
        let events = vec![
            make_event("r1", 0, RunEventInput::new(RunEventType::RunStart)),
            make_event("r1", 0, {
                let mut e = RunEventInput::new(RunEventType::Blocked);
                e.station = Some(0);
                e.reason = Some("去船边没走到 (1, 2)：准备:巴兹 换职业:测试一".to_owned());
                e
            }),
            make_event("r1", 0, {
                let mut e = RunEventInput::new(RunEventType::Blocked);
                e.station = Some(1);
                e.reason = Some("去船边没走到 (3, 4)：准备:巴兹 换职业:测试二".to_owned());
                e
            }),
        ];
        let report = build_chapter_run_report(BuildChapterRunReportInput {
            game: "ff5",
            run: "r1",
            events: &events,
            plan: None,
            progress: None,
            chapter: Some(2),
            chapter_events: Some(&events),
        });
        assert_eq!(report.metrics.blocked, 2);
        assert_eq!(report.metrics.repeated_blocks, 0);
        assert!(report.metrics.repeated_groups.is_empty());
        assert!(!format_chapter_run_report(&report).contains("重复阻塞:"));
    }

    #[test]
    fn repeated_groups_are_sorted_by_count_and_text_lists_only_top_five() {
        let mut events = vec![make_event(
            "r1",
            0,
            RunEventInput::new(RunEventType::RunStart),
        )];
        for (station, count) in [6, 5, 4, 3, 2, 2].into_iter().enumerate() {
            for index in 0..count {
                events.push(make_event("r1", 0, {
                    let mut e = RunEventInput::new(RunEventType::Blocked);
                    e.station = Some(station as i64);
                    e.reason = Some(format!(
                        "问题{station} ({index}, {index})：准备:第 {} 次",
                        index + 1
                    ));
                    e
                }));
            }
        }
        let report = build_chapter_run_report(BuildChapterRunReportInput {
            game: "ff5",
            run: "r1",
            events: &events,
            plan: None,
            progress: None,
            chapter: Some(2),
            chapter_events: Some(&events),
        });
        let pairs: Vec<(Option<i64>, usize)> = report
            .metrics
            .repeated_groups
            .iter()
            .map(|group| (group.station, group.count))
            .collect();
        assert_eq!(
            pairs,
            vec![
                (Some(0), 6),
                (Some(1), 5),
                (Some(2), 4),
                (Some(3), 3),
                (Some(4), 2),
                (Some(5), 2),
            ]
        );
        assert_eq!(report.metrics.repeated_blocks, 16);
        let text = format_chapter_run_report(&report);
        assert!(text.contains("第 1 节第 1 站「问题0」×6"));
        assert!(text.contains("第 1 节第 5 站「问题4」×2"));
        assert!(!text.contains("第 1 节第 6 站「问题5」"));
    }

    #[test]
    fn v2_plan_stations_use_target_ids_for_display_and_skipped_collection_targets() {
        let plan = plan_with_skipped();
        let events = vec![
            make_event("r1", 0, RunEventInput::new(RunEventType::RunStart)),
            make_event("r1", 1, {
                let mut e = RunEventInput::new(RunEventType::RunEnd);
                e.status = Some("done".to_owned());
                e.model_calls = Some(0);
                e
            }),
        ];
        let report = build_chapter_run_report(BuildChapterRunReportInput {
            game: "ff5",
            run: "r1",
            events: &events,
            plan: Some(&plan),
            progress: None,
            chapter: None,
            chapter_events: None,
        });
        let chest = &report.segments[0].stations[0];
        assert_eq!(chest.do_action.as_deref(), Some("open"));
        assert_eq!(chest.to.as_deref(), Some("宝箱 10:12"));
        assert_eq!(chest.map, Some(10));
        assert_eq!(chest.cell, None);
        assert_eq!(chest.result, RunReportStationResult::Pending);

        let map_station = &report.segments[0].stations[1];
        assert_eq!(map_station.to.as_deref(), Some("测试地图（地图 10）"));
        assert_eq!(map_station.map, Some(10));

        let save = &report.segments[1].stations[1];
        assert_eq!(save.to.as_deref(), Some("存档点 11:4,5"));
        assert_eq!(save.cell, Some([4, 5]));

        assert_eq!(report.chests.planned, 4);
        assert_eq!(report.chests.opened, 0);
        assert_eq!(report.chests.skipped, 2);
        let skipped_pairs: Vec<(&str, Option<&str>)> = report
            .chests
            .skipped_items
            .iter()
            .map(|item| (item.item.as_str(), item.reason.as_deref()))
            .collect();
        assert_eq!(
            skipped_pairs,
            vec![
                ("宝箱", Some("测试故意放弃宝箱")),
                ("隐藏道具", Some("测试故意放弃隐藏道具")),
            ]
        );
    }

    #[tokio::test]
    async fn real_run_log_report_matches_ts_chapter_report_byte_for_byte() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let log_path = root.join(".deps/run/run-ff5.jsonl");
        if !log_path.is_file() {
            eprintln!("skipping {}: not present", log_path.display());
            return;
        }
        let script = root.join("src/host/cli/chapter-report.ts");
        if !script.is_file() {
            eprintln!("skipping {}: not present", script.display());
            return;
        }
        let deps_dir = root.join(".deps");
        let env = Env::from_pairs([("FFPR_DEPS", deps_dir.to_string_lossy().as_ref())]);
        let all = read_run_events(run_file("ff5", &env))
            .await
            .expect("read real run-ff5.jsonl");
        assert!(!all.is_empty(), "real run-ff5.jsonl should have events");

        let run = all.last().expect("at least one event").run.clone();
        let mut events: Vec<RunEvent> = all
            .iter()
            .filter(|event| event.run == run)
            .cloned()
            .collect();
        let chapter = events.iter().find_map(|event| event.chapter);
        if let Some(ch) = chapter {
            events.retain(|event| event.chapter == Some(ch));
        }
        let chapter_events: Vec<RunEvent> = match chapter {
            None => events.clone(),
            Some(ch) => all
                .iter()
                .filter(|event| event.chapter == Some(ch))
                .cloned()
                .collect(),
        };
        let context = load_chapter_report_context("ff5", chapter, &env)
            .await
            .expect("load plan/progress context");
        let report = build_chapter_run_report(BuildChapterRunReportInput {
            game: "ff5",
            run: &run,
            events: &events,
            plan: context.plan.as_ref(),
            progress: context.progress.as_ref(),
            chapter,
            chapter_events: Some(&chapter_events),
        });
        let rust_text = format!("{}\n", format_chapter_run_report(&report));
        let rust_json = format!(
            "{}\n",
            serde_json::to_string_pretty(&report).expect("serialize report json")
        );

        let ts_text = Command::new("node")
            .arg(&script)
            .arg("--deps")
            .arg(&deps_dir)
            .arg("--game")
            .arg("ff5")
            .output()
            .expect("run TS chapter-report.ts");
        assert!(
            ts_text.status.success(),
            "TS chapter-report.ts failed: {}",
            String::from_utf8_lossy(&ts_text.stderr)
        );
        assert_eq!(
            rust_text,
            String::from_utf8_lossy(&ts_text.stdout),
            "plain-text report on .deps/run/run-ff5.jsonl differed from TS"
        );

        let ts_json = Command::new("node")
            .arg(&script)
            .arg("--deps")
            .arg(&deps_dir)
            .arg("--game")
            .arg("ff5")
            .arg("--json")
            .output()
            .expect("run TS chapter-report.ts --json");
        assert!(
            ts_json.status.success(),
            "TS chapter-report.ts --json failed: {}",
            String::from_utf8_lossy(&ts_json.stderr)
        );
        assert_eq!(
            rust_json,
            String::from_utf8_lossy(&ts_json.stdout),
            "JSON report on .deps/run/run-ff5.jsonl differed from TS"
        );
    }
}
