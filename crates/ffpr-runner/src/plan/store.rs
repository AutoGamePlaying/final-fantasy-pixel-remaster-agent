//! Atomic chapter-plan, draft and progress storage below `ffpr_data::shared::run_dir`, one file
//! per game. Missing files are empty stores; malformed JSON raises a Chinese error. A bad history
//! or draft segment is skipped and recorded so it cannot destroy the usable current plan or
//! siblings.
//!
//! Corresponds to `src/runner/plan/store.ts` (`docs/migration-plan.md` §4 chapter plan and M6/M7;
//! `docs/rust-plan.md` §2).

use std::collections::BTreeMap;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use ffpr_data::shared::{Env, run_dir};
use serde::de::DeserializeOwned;
use serde::ser::SerializeMap;
use serde::{Serialize, Serializer};
use serde_json::{Map, Value};
use thiserror::Error;
use tokio::fs;
use tokio_util::sync::CancellationToken;

use super::types::{
    ChapterFallback, ChapterGrowthTarget, ChapterPlan, ChapterProgress, ChapterSkipped,
    EventReference, PlanStationAction, SegmentPlan,
};
use super::validate::{
    equals_i64, is_chapter_plan, is_non_negative_integer, is_positive_integer, is_segment_plan,
    is_station_target, js_trim, validate_chapter_plan,
};

/// Maximum number of saved plan revisions kept per chapter.
pub const CHAPTER_PLAN_HISTORY_LIMIT: usize = 5;

const MAX_SAFE_INTEGER: i64 = 9_007_199_254_740_991;

/// Errors raised while loading, validating, or atomically writing plan/draft/progress files.
#[derive(Debug, Error)]
pub enum PlanStoreError {
    #[error("读不了{label} {path}:{detail}")]
    ReadIo {
        label: &'static str,
        path: String,
        detail: String,
        #[source]
        source: Option<std::io::Error>,
    },
    #[error("读不懂{label} {path}:{detail}")]
    ParseJson {
        label: &'static str,
        path: String,
        detail: String,
        #[source]
        source: serde_json::Error,
    },
    #[error("写不了{label} {path}:{detail}{cleanup_suffix}")]
    WriteIo {
        label: &'static str,
        path: String,
        detail: String,
        cleanup_suffix: String,
    },
    #[error("{0}")]
    Invalid(String),
}

/// `<run_dir>/chapter-plan-<game>.json`.
pub fn chapter_plan_path(game: &str, env: &Env) -> PathBuf {
    run_dir(env).join(format!("chapter-plan-{game}.json"))
}

/// `<run_dir>/chapter-draft-<game>.json`.
pub fn chapter_draft_path(game: &str, env: &Env) -> PathBuf {
    run_dir(env).join(format!("chapter-draft-{game}.json"))
}

/// `<run_dir>/chapter-progress-<game>.json`.
pub fn chapter_progress_path(game: &str, env: &Env) -> PathBuf {
    run_dir(env).join(format!("chapter-progress-{game}.json"))
}

fn temporary_path(path: &Path) -> PathBuf {
    static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);
    let seq = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos())
        .unwrap_or(0);
    let mut raw = path.as_os_str().to_os_string();
    raw.push(format!(".{pid}.{nanos}-{seq:016x}.tmp"));
    PathBuf::from(raw)
}

async fn read_json(
    path: &Path,
    label: &'static str,
    cancel: &CancellationToken,
) -> Result<Option<Value>, PlanStoreError> {
    let path_display = path.display().to_string();
    let read_result = tokio::select! {
        biased;
        _ = cancel.cancelled() => {
            return Err(PlanStoreError::ReadIo {
                label,
                path: path_display,
                detail: "操作已取消".to_owned(),
                source: None,
            });
        }
        result = fs::read_to_string(path) => result,
    };
    let body = match read_result {
        Ok(text) => text,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            if cancel.is_cancelled() {
                return Err(PlanStoreError::ReadIo {
                    label,
                    path: path_display,
                    detail: "操作已取消".to_owned(),
                    source: None,
                });
            }
            return Err(PlanStoreError::ReadIo {
                label,
                path: path_display,
                detail: error.to_string(),
                source: Some(error),
            });
        }
    };
    match serde_json::from_str::<Value>(&body) {
        Ok(parsed) => Ok(Some(parsed)),
        Err(error) => Err(PlanStoreError::ParseJson {
            label,
            path: path_display,
            detail: error.to_string(),
            source: error,
        }),
    }
}

async fn remove_temporary_file(path: &Path) -> Option<String> {
    match fs::remove_file(path).await {
        Ok(()) => None,
        Err(error) if error.kind() == ErrorKind::NotFound => None,
        Err(error) => Some(error.to_string()),
    }
}

/// A crash can leave a partial temporary file, but rename only exposes a complete JSON value.
async fn write_json_atomic<T: Serialize>(
    path: &Path,
    value: &T,
    label: &'static str,
    cancel: &CancellationToken,
) -> Result<(), PlanStoreError> {
    let path_display = path.display().to_string();
    let temporary = temporary_path(path);
    let result: Result<(), String> = async {
        if cancel.is_cancelled() {
            return Err("操作已取消".to_owned());
        }
        let mut body = serde_json::to_string_pretty(value).map_err(|error| error.to_string())?;
        body.push('\n');
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            tokio::select! {
                biased;
                _ = cancel.cancelled() => return Err("操作已取消".to_owned()),
                res = fs::create_dir_all(parent) => res.map_err(|error| error.to_string())?,
            }
        }
        tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err("操作已取消".to_owned()),
            res = fs::write(&temporary, body.as_bytes()) => {
                res.map_err(|error| error.to_string())?;
            }
        }
        if cancel.is_cancelled() {
            return Err("操作已取消".to_owned());
        }
        fs::rename(&temporary, path)
            .await
            .map_err(|error| error.to_string())?;
        Ok(())
    }
    .await;

    if let Err(detail) = result {
        let cleanup_suffix = match remove_temporary_file(&temporary).await {
            None => String::new(),
            Some(message) => format!(";临时文件也没删掉:{message}"),
        };
        return Err(PlanStoreError::WriteIo {
            label,
            path: path_display,
            detail,
            cleanup_suffix,
        });
    }
    Ok(())
}

/// Serializes a `BTreeMap<i64, V>` with stringified integer keys in ascending numeric order,
/// matching JavaScript `Object.fromEntries` on integer keys.
struct NumericKeyMap<'a, V>(&'a BTreeMap<i64, V>);

impl<V: Serialize> Serialize for NumericKeyMap<'_, V> {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(Some(self.0.len()))?;
        for (key, value) in self.0 {
            map.serialize_entry(&key.to_string(), value)?;
        }
        map.end()
    }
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

fn js_object_entries(map: &Map<String, Value>) -> Vec<(&str, &Value)> {
    let mut indexed = Vec::new();
    let mut named = Vec::new();
    for (key, value) in map {
        if let Some(index) = js_array_index(key) {
            indexed.push((index, key.as_str(), value));
        } else {
            named.push((key.as_str(), value));
        }
    }
    indexed.sort_by_key(|(index, _, _)| *index);
    indexed
        .into_iter()
        .map(|(_, key, value)| (key, value))
        .chain(named)
        .collect()
}

fn normalize_whole_floats(value: &Value) -> Value {
    match value {
        Value::Number(number) => {
            if number.as_i64().is_some() || number.as_u64().is_some() {
                return value.clone();
            }
            if let Some(f) = number.as_f64()
                && f.is_finite()
                && f.fract() == 0.0
                && (-9_007_199_254_740_991.0..=9_007_199_254_740_991.0).contains(&f)
            {
                return Value::Number(serde_json::Number::from(f as i64));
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

fn deserialize_js_value<T: DeserializeOwned>(value: &Value) -> Option<T> {
    serde_json::from_value(value.clone())
        .or_else(|_| serde_json::from_value(normalize_whole_floats(value)))
        .ok()
}

fn parse_js_positive_chapter(text: &str) -> Option<i64> {
    let trimmed = js_trim(text);
    if trimmed.is_empty() {
        return None;
    }
    let number = trimmed.parse::<f64>().ok()?;
    if number.is_finite()
        && number.fract() == 0.0
        && number > 0.0
        && number <= MAX_SAFE_INTEGER as f64
    {
        Some(number as i64)
    } else {
        None
    }
}

fn is_canonical_non_negative_int_key(key: &str) -> Option<i64> {
    if key == "0" {
        return Some(0);
    }
    if key.is_empty() || key.starts_with('0') || !key.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let index = key.parse::<i64>().ok()?;
    (index <= MAX_SAFE_INTEGER).then_some(index)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ChapterPlanFile<'a> {
    game: &'a str,
    current: Option<&'a ChapterPlan>,
    history: NumericKeyMap<'a, Vec<ChapterPlan>>,
}

fn read_history(
    value: Option<&Value>,
    problems: &mut Vec<String>,
) -> BTreeMap<i64, Vec<ChapterPlan>> {
    let mut versions = BTreeMap::new();
    let Some(raw_history) = value else {
        return versions;
    };
    let Some(obj) = raw_history.as_object() else {
        problems.push("章计划文件的 history 不是对象,已忽略".to_owned());
        return versions;
    };
    for (chapter_text, raw) in js_object_entries(obj) {
        let Some(chapter) = parse_js_positive_chapter(chapter_text) else {
            problems.push(format!(
                "章计划文件的章号「{chapter_text}」或历史数组不对,已忽略"
            ));
            continue;
        };
        let Some(entries) = raw.as_array() else {
            problems.push(format!(
                "章计划文件的章号「{chapter_text}」或历史数组不对,已忽略"
            ));
            continue;
        };
        let mut plans = Vec::new();
        for (index, entry) in entries.iter().enumerate() {
            if is_chapter_plan(entry)
                && let Some(plan) = deserialize_js_value::<ChapterPlan>(entry)
                && plan.chapter == chapter
            {
                plans.push(plan);
                continue;
            }
            problems.push(format!(
                "第 {chapter} 章第 {} 版计划格式不对,已跳过",
                index + 1
            ));
        }
        if plans.len() > CHAPTER_PLAN_HISTORY_LIMIT {
            let drop_count = plans.len() - CHAPTER_PLAN_HISTORY_LIMIT;
            plans.drain(..drop_count);
        }
        versions.insert(chapter, plans);
    }
    versions
}

/// Per-game store for the active chapter plan and up to [`CHAPTER_PLAN_HISTORY_LIMIT`] revisions
/// per chapter.
#[derive(Debug, Clone)]
pub struct ChapterPlanStore {
    pub game: String,
    pub path: PathBuf,
    pub problems: Vec<String>,
    pub current: Option<ChapterPlan>,
    versions: BTreeMap<i64, Vec<ChapterPlan>>,
}

impl ChapterPlanStore {
    fn new(game: String, path: PathBuf) -> Self {
        Self {
            game,
            path,
            problems: Vec::new(),
            current: None,
            versions: BTreeMap::new(),
        }
    }

    /// Loads `chapter-plan-<game>.json` (or `path` if given). Missing files produce an empty store.
    pub async fn load(
        game: impl Into<String>,
        path: Option<&Path>,
        cancel: &CancellationToken,
    ) -> Result<Self, PlanStoreError> {
        let game = game.into();
        let resolved_path = path
            .map(Path::to_path_buf)
            .unwrap_or_else(|| chapter_plan_path(&game, &Env::process()));
        let mut store = Self::new(game.clone(), resolved_path.clone());
        let Some(parsed) = read_json(&resolved_path, "章计划", cancel).await? else {
            return Ok(store);
        };
        let path_display = resolved_path.display();
        let Some(obj) = parsed.as_object() else {
            return Err(PlanStoreError::Invalid(format!(
                "章计划 {path_display} 不是 JSON 对象"
            )));
        };
        if obj.get("game").and_then(Value::as_str) != Some(game.as_str()) {
            return Err(PlanStoreError::Invalid(format!(
                "章计划 {path_display} 的 game 不是 {game}"
            )));
        }
        if let Some(current_raw) = obj.get("current")
            && !current_raw.is_null()
        {
            if is_chapter_plan(current_raw)
                && let Some(plan) = deserialize_js_value::<ChapterPlan>(current_raw)
            {
                store.current = Some(plan);
            } else {
                store
                    .problems
                    .push("章计划文件的 current 格式不对,已忽略".to_owned());
            }
        }
        for (chapter, plans) in read_history(obj.get("history"), &mut store.problems) {
            store.versions.insert(chapter, plans);
        }
        Ok(store)
    }

    /// Returns a cloned list of saved revisions for `chapter` (oldest first, at most 5).
    pub fn history_for(&self, chapter: i64) -> Vec<ChapterPlan> {
        self.versions.get(&chapter).cloned().unwrap_or_default()
    }

    /// Validates `plan`, appends it to the chapter's capped revision history, and atomically
    /// replaces the plan file on disk.
    pub async fn save(
        &mut self,
        plan: &ChapterPlan,
        cancel: &CancellationToken,
    ) -> Result<(), PlanStoreError> {
        let as_value = serde_json::to_value(plan)
            .map_err(|error| PlanStoreError::Invalid(format!("章计划没通过结构校验:{error}")))?;
        let validation = validate_chapter_plan(&as_value);
        if !validation.ok {
            return Err(PlanStoreError::Invalid(format!(
                "章计划没通过结构校验:{}",
                validation.problems.join(";")
            )));
        }
        let mut next_versions = self.versions.clone();
        let entry = next_versions.entry(plan.chapter).or_default();
        entry.push(plan.clone());
        if entry.len() > CHAPTER_PLAN_HISTORY_LIMIT {
            let drop_count = entry.len() - CHAPTER_PLAN_HISTORY_LIMIT;
            entry.drain(..drop_count);
        }
        let file = ChapterPlanFile {
            game: &self.game,
            current: Some(plan),
            history: NumericKeyMap(&next_versions),
        };
        write_json_atomic(&self.path, &file, "章计划", cancel).await?;
        self.current = Some(plan.clone());
        self.versions = next_versions;
        Ok(())
    }
}

/// Convenience reader returning `ChapterPlanStore::load(...).current`.
pub async fn read_chapter_plan(
    game: &str,
    path: Option<&Path>,
    cancel: &CancellationToken,
) -> Result<Option<ChapterPlan>, PlanStoreError> {
    let store = ChapterPlanStore::load(game, path, cancel).await?;
    Ok(store.current)
}

/// Chapter-level metadata stored in [`ChapterDraftStore::set_meta`].
#[derive(Debug, Clone, PartialEq)]
pub struct ChapterDraftMeta {
    pub chapter: i64,
    pub goal: String,
    pub end_event: EventReference,
    pub growth: Vec<ChapterGrowthTarget>,
    pub fallback: ChapterFallback,
    pub skipped: Option<Vec<ChapterSkipped>>,
    pub notes: Option<String>,
}

/// Result of assembling a [`ChapterDraftStore`] into a validated [`ChapterPlan`].
#[derive(Debug, Clone, PartialEq)]
pub struct ChapterDraftAssembly {
    pub plan: Option<ChapterPlan>,
    pub problems: Vec<String>,
}

/// One ordered segment entry returned by [`ChapterDraftStore::segment_entries`].
#[derive(Debug, Clone, PartialEq)]
pub struct DraftSegmentEntry {
    pub index: i64,
    pub plan: SegmentPlan,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ChapterDraftFile<'a> {
    version: i64,
    game: &'a str,
    chapter: Option<i64>,
    goal: Option<&'a str>,
    end_event: Option<&'a EventReference>,
    growth: &'a [ChapterGrowthTarget],
    fallback: Option<&'a ChapterFallback>,
    skipped: &'a [ChapterSkipped],
    #[serde(skip_serializing_if = "Option::is_none")]
    notes: Option<&'a str>,
    segments: NumericKeyMap<'a, SegmentPlan>,
}

/// Incremental per-game draft store assembled segment by segment before submission.
#[derive(Debug, Clone)]
pub struct ChapterDraftStore {
    pub game: String,
    pub path: PathBuf,
    pub problems: Vec<String>,
    pub chapter: Option<i64>,
    pub goal: Option<String>,
    pub end_event: Option<EventReference>,
    pub growth: Vec<ChapterGrowthTarget>,
    pub fallback: Option<ChapterFallback>,
    pub skipped: Vec<ChapterSkipped>,
    pub notes: Option<String>,
    segments: BTreeMap<i64, SegmentPlan>,
}

impl ChapterDraftStore {
    fn new(game: String, path: PathBuf) -> Self {
        Self {
            game,
            path,
            problems: Vec::new(),
            chapter: None,
            goal: None,
            end_event: None,
            growth: Vec::new(),
            fallback: None,
            skipped: Vec::new(),
            notes: None,
            segments: BTreeMap::new(),
        }
    }

    /// Loads `chapter-draft-<game>.json` (or `path` if given). Missing files produce an empty store.
    pub async fn load(
        game: impl Into<String>,
        path: Option<&Path>,
        cancel: &CancellationToken,
    ) -> Result<Self, PlanStoreError> {
        let game = game.into();
        let resolved_path = path
            .map(Path::to_path_buf)
            .unwrap_or_else(|| chapter_draft_path(&game, &Env::process()));
        let mut store = Self::new(game.clone(), resolved_path.clone());
        let Some(parsed) = read_json(&resolved_path, "章草稿", cancel).await? else {
            return Ok(store);
        };
        let path_display = resolved_path.display();
        let Some(obj) = parsed.as_object() else {
            return Err(PlanStoreError::Invalid(format!(
                "章草稿 {path_display} 不是 JSON 对象"
            )));
        };
        if !equals_i64(obj.get("version"), 2) {
            return Err(PlanStoreError::Invalid(format!(
                "章草稿 {path_display} 的 version 要是 2"
            )));
        }
        if obj.get("game").and_then(Value::as_str) != Some(game.as_str()) {
            return Err(PlanStoreError::Invalid(format!(
                "章草稿 {path_display} 的 game 不是 {game}"
            )));
        }
        store.read_meta(obj)?;
        store.read_segments(obj.get("segments"))?;
        Ok(store)
    }

    fn read_meta(&mut self, parsed: &Map<String, Value>) -> Result<(), PlanStoreError> {
        let path_display = self.path.display();
        if !matches!(parsed.get("chapter"), Some(Value::Null)) {
            let chapter = parsed
                .get("chapter")
                .filter(|val| is_positive_integer(Some(val)))
                .and_then(deserialize_js_value::<i64>)
                .ok_or_else(|| {
                    PlanStoreError::Invalid(format!(
                        "章草稿 {path_display} 的 chapter 要是正整数或 null"
                    ))
                })?;
            self.chapter = Some(chapter);
        }
        if !matches!(parsed.get("goal"), Some(Value::Null)) {
            let goal = parsed.get("goal").and_then(Value::as_str).ok_or_else(|| {
                PlanStoreError::Invalid(format!("章草稿 {path_display} 的 goal 不对"))
            })?;
            self.goal = Some(goal.to_owned());
        }
        if let Some(end_event_raw) = parsed.get("endEvent")
            && !end_event_raw.is_null()
        {
            let valid_event = is_station_target(end_event_raw)
                && end_event_raw.get("kind").and_then(Value::as_str) == Some("event");
            let end_event = if valid_event {
                deserialize_js_value::<EventReference>(end_event_raw)
            } else {
                None
            }
            .ok_or_else(|| {
                PlanStoreError::Invalid(format!("章草稿 {path_display} 的 endEvent 不是事件引用"))
            })?;
            self.end_event = Some(end_event);
        }
        let growth_raw = parsed
            .get("growth")
            .filter(|val| val.is_array())
            .ok_or_else(|| {
                PlanStoreError::Invalid(format!("章草稿 {path_display} 的 growth 不是数组"))
            })?;
        self.growth =
            deserialize_js_value::<Vec<ChapterGrowthTarget>>(growth_raw).ok_or_else(|| {
                PlanStoreError::Invalid(format!("章草稿 {path_display} 的 growth 不是数组"))
            })?;
        if !matches!(parsed.get("fallback"), Some(Value::Null)) {
            let fallback_raw = parsed
                .get("fallback")
                .filter(|val| val.is_object())
                .ok_or_else(|| {
                    PlanStoreError::Invalid(format!("章草稿 {path_display} 的 fallback 不对"))
                })?;
            let fallback =
                deserialize_js_value::<ChapterFallback>(fallback_raw).ok_or_else(|| {
                    PlanStoreError::Invalid(format!("章草稿 {path_display} 的 fallback 不对"))
                })?;
            self.fallback = Some(fallback);
        }
        let skipped_raw = parsed
            .get("skipped")
            .filter(|val| val.is_array())
            .ok_or_else(|| {
                PlanStoreError::Invalid(format!("章草稿 {path_display} 的 skipped 不是数组"))
            })?;
        self.skipped =
            deserialize_js_value::<Vec<ChapterSkipped>>(skipped_raw).ok_or_else(|| {
                PlanStoreError::Invalid(format!("章草稿 {path_display} 的 skipped 不是数组"))
            })?;
        if let Some(notes_raw) = parsed.get("notes") {
            let notes = notes_raw.as_str().ok_or_else(|| {
                PlanStoreError::Invalid(format!("章草稿 {path_display} 的 notes 不对"))
            })?;
            self.notes = Some(notes.to_owned());
        }
        Ok(())
    }

    fn read_segments(&mut self, value: Option<&Value>) -> Result<(), PlanStoreError> {
        let path_display = self.path.display();
        let Some(obj) = value.and_then(Value::as_object) else {
            return Err(PlanStoreError::Invalid(format!(
                "章草稿 {path_display} 的 segments 不是对象"
            )));
        };
        for (key, raw) in js_object_entries(obj) {
            let Some(index) = is_canonical_non_negative_int_key(key) else {
                self.problems
                    .push(format!("章草稿的段下标「{key}」不是 0 以上的整数,已跳过"));
                continue;
            };
            if !is_segment_plan(raw)
                || !equals_i64(raw.get("index"), index)
                || deserialize_js_value::<SegmentPlan>(raw)
                    .map(|segment| {
                        self.segments.insert(index, segment);
                    })
                    .is_none()
            {
                self.problems
                    .push(format!("章草稿第 {} 段格式不对,已跳过", index + 1));
            }
        }
        Ok(())
    }

    /// Returns all valid draft segments sorted by ascending `index`.
    pub fn segment_entries(&self) -> Vec<DraftSegmentEntry> {
        self.segments
            .iter()
            .map(|(&index, plan)| DraftSegmentEntry {
                index,
                plan: plan.clone(),
            })
            .collect()
    }

    /// Returns the draft segment at `index`, if present.
    pub fn segment_at(&self, index: i64) -> Option<&SegmentPlan> {
        self.segments.get(&index)
    }

    /// Validates and persists one segment in the draft.
    pub async fn set_segment(
        &mut self,
        index: i64,
        plan: &SegmentPlan,
        cancel: &CancellationToken,
    ) -> Result<(), PlanStoreError> {
        let valid = index >= 0
            && plan.index == index
            && serde_json::to_value(plan)
                .map(|val| is_segment_plan(&val))
                .unwrap_or(false);
        if !valid {
            return Err(PlanStoreError::Invalid(format!(
                "第 {} 段草稿格式不对或段下标不连续",
                index + 1
            )));
        }
        let mut next = self.segments.clone();
        next.insert(index, plan.clone());
        self.write_segments(&next, cancel).await?;
        self.segments = next;
        Ok(())
    }

    /// Persists chapter-level metadata on the draft.
    pub async fn set_meta(
        &mut self,
        meta: ChapterDraftMeta,
        cancel: &CancellationToken,
    ) -> Result<(), PlanStoreError> {
        let skipped = meta.skipped.unwrap_or_default();
        let file = ChapterDraftFile {
            version: 2,
            game: &self.game,
            chapter: Some(meta.chapter),
            goal: Some(&meta.goal),
            end_event: Some(&meta.end_event),
            growth: &meta.growth,
            fallback: Some(&meta.fallback),
            skipped: &skipped,
            notes: meta.notes.as_deref(),
            segments: NumericKeyMap(&self.segments),
        };
        write_json_atomic(&self.path, &file, "章草稿", cancel).await?;
        self.chapter = Some(meta.chapter);
        self.goal = Some(meta.goal);
        self.end_event = Some(meta.end_event);
        self.growth = meta.growth;
        self.fallback = Some(meta.fallback);
        self.skipped = skipped;
        self.notes = meta.notes;
        Ok(())
    }

    /// Resets the draft file on disk and in memory to an empty draft.
    pub async fn clear(&mut self, cancel: &CancellationToken) -> Result<(), PlanStoreError> {
        let empty_segments = BTreeMap::new();
        let file = ChapterDraftFile {
            version: 2,
            game: &self.game,
            chapter: None,
            goal: None,
            end_event: None,
            growth: &[],
            fallback: None,
            skipped: &[],
            notes: None,
            segments: NumericKeyMap(&empty_segments),
        };
        write_json_atomic(&self.path, &file, "章草稿", cancel).await?;
        self.chapter = None;
        self.goal = None;
        self.end_event = None;
        self.growth.clear();
        self.fallback = None;
        self.skipped.clear();
        self.notes = None;
        self.segments.clear();
        Ok(())
    }

    /// Assembles the draft into a structurally validated [`ChapterPlan`] when complete.
    pub fn to_plan(&self) -> ChapterDraftAssembly {
        let mut problems = Vec::new();
        if self.chapter.is_none() {
            problems.push("草稿还没有写 chapter".to_owned());
        }
        if self
            .goal
            .as_deref()
            .is_none_or(|goal| js_trim(goal).is_empty())
        {
            problems.push("草稿还没有写 goal".to_owned());
        }
        if self.end_event.is_none() {
            problems.push("草稿还没有写 endEvent".to_owned());
        }
        if self.fallback.is_none() {
            problems.push("草稿还没有写 fallback".to_owned());
        }
        let entries = self.segment_entries();
        if entries.is_empty() {
            problems.push("草稿里还没有任何段".to_owned());
        }
        for (position, entry) in entries.iter().enumerate() {
            if entry.index != position as i64 {
                problems.push(format!("草稿缺少第 {} 段,段下标要连续", position + 1));
            }
        }
        let (Some(chapter), Some(goal), Some(end_event), Some(fallback)) = (
            self.chapter,
            self.goal.as_ref(),
            self.end_event.as_ref(),
            self.fallback.as_ref(),
        ) else {
            return ChapterDraftAssembly {
                plan: None,
                problems,
            };
        };
        if !problems.is_empty() {
            return ChapterDraftAssembly {
                plan: None,
                problems,
            };
        }
        let candidate = ChapterPlan {
            version: 2,
            chapter,
            goal: goal.clone(),
            end_event: Some(end_event.clone()),
            segments: entries.into_iter().map(|entry| entry.plan).collect(),
            growth: self.growth.clone(),
            fallback: fallback.clone(),
            skipped: (!self.skipped.is_empty()).then(|| self.skipped.clone()),
            notes: self.notes.clone(),
        };
        let as_value = match serde_json::to_value(&candidate) {
            Ok(val) => val,
            Err(error) => {
                return ChapterDraftAssembly {
                    plan: None,
                    problems: vec![error.to_string()],
                };
            }
        };
        let validation = validate_chapter_plan(&as_value);
        if validation.ok && is_chapter_plan(&as_value) {
            ChapterDraftAssembly {
                plan: Some(candidate),
                problems: Vec::new(),
            }
        } else {
            ChapterDraftAssembly {
                plan: None,
                problems: validation.problems,
            }
        }
    }

    async fn write_segments(
        &self,
        segments: &BTreeMap<i64, SegmentPlan>,
        cancel: &CancellationToken,
    ) -> Result<(), PlanStoreError> {
        let file = ChapterDraftFile {
            version: 2,
            game: &self.game,
            chapter: self.chapter,
            goal: self.goal.as_deref(),
            end_event: self.end_event.as_ref(),
            growth: &self.growth,
            fallback: self.fallback.as_ref(),
            skipped: &self.skipped,
            notes: self.notes.as_deref(),
            segments: NumericKeyMap(segments),
        };
        write_json_atomic(&self.path, &file, "章草稿", cancel).await
    }
}

fn is_progress(value: &Value) -> bool {
    let Some(obj) = value.as_object() else {
        return false;
    };
    if !obj.get("game").is_some_and(Value::is_string)
        || !is_positive_integer(obj.get("chapter"))
        || !obj.get("goal").is_some_and(Value::is_string)
        || !is_positive_integer(obj.get("revision"))
        || !obj.get("startedAt").is_some_and(Value::is_string)
        || !obj.get("updatedAt").is_some_and(Value::is_string)
        || !matches!(obj.get("finishedAt"), Some(Value::Null | Value::String(_)))
        || !matches!(
            obj.get("status").and_then(Value::as_str),
            Some("running" | "done" | "exception" | "blocked" | "aborted")
        )
        || !is_non_negative_integer(obj.get("segment"))
    {
        return false;
    }
    let Some(segments) = obj.get("segments").and_then(Value::as_array) else {
        return false;
    };
    let Some(fallbacks) = obj.get("fallbacks").and_then(Value::as_array) else {
        return false;
    };
    if fallbacks.iter().any(|entry| !entry.is_string()) {
        return false;
    }
    if let Some(blocked_text) = obj.get("blockedText")
        && !blocked_text.is_string()
    {
        return false;
    }
    match obj.get("previousException") {
        Some(Value::Null) => {}
        Some(Value::Object(exception)) => {
            if !matches!(
                exception.get("kind").and_then(Value::as_str),
                Some(
                    "unreachable"
                        | "boss-lost"
                        | "gameover"
                        | "story-choice"
                        | "stuck"
                        | "turn-back"
                        | "invalid"
                        | "other"
                )
            ) || !exception.get("detail").is_some_and(Value::is_string)
            {
                return false;
            }
        }
        _ => return false,
    }
    segments.iter().all(|segment| {
        let Some(seg_obj) = segment.as_object() else {
            return false;
        };
        if !seg_obj.get("section").is_some_and(Value::is_string) {
            return false;
        }
        let Some(stations) = seg_obj.get("stations").and_then(Value::as_array) else {
            return false;
        };
        stations.iter().enumerate().all(|(index, station)| {
            let Some(st_obj) = station.as_object() else {
                return false;
            };
            equals_i64(st_obj.get("index"), index as i64)
                && st_obj.get("target").is_some_and(is_station_target)
                && st_obj
                    .get("do")
                    .and_then(Value::as_str)
                    .and_then(PlanStationAction::parse)
                    .is_some()
                && matches!(
                    st_obj.get("status").and_then(Value::as_str),
                    Some("pending" | "current" | "done" | "failed" | "skipped")
                )
                && st_obj.get("note").is_some_and(Value::is_string)
        })
    })
}

/// Reads and validates `chapter-progress-<game>.json` (or `path` if given).
/// Returns `Ok(None)` when the file does not exist.
pub async fn read_chapter_progress(
    game: &str,
    path: Option<&Path>,
    cancel: &CancellationToken,
) -> Result<Option<ChapterProgress>, PlanStoreError> {
    let resolved_path = path
        .map(Path::to_path_buf)
        .unwrap_or_else(|| chapter_progress_path(game, &Env::process()));
    let Some(parsed) = read_json(&resolved_path, "章进度", cancel).await? else {
        return Ok(None);
    };
    let path_display = resolved_path.display();
    if !is_progress(&parsed) || parsed.get("game").and_then(Value::as_str) != Some(game) {
        return Err(PlanStoreError::Invalid(format!(
            "章进度 {path_display} 的字段、站点或 game 格式不对"
        )));
    }
    let progress = deserialize_js_value::<ChapterProgress>(&parsed).ok_or_else(|| {
        PlanStoreError::Invalid(format!(
            "章进度 {path_display} 的字段、站点或 game 格式不对"
        ))
    })?;
    Ok(Some(progress))
}

/// Progress is written after every station; atomic replacement keeps restart recovery readable.
pub async fn write_chapter_progress(
    game: &str,
    progress: &ChapterProgress,
    path: Option<&Path>,
    cancel: &CancellationToken,
) -> Result<(), PlanStoreError> {
    let resolved_path = path
        .map(Path::to_path_buf)
        .unwrap_or_else(|| chapter_progress_path(game, &Env::process()));
    let path_display = resolved_path.display();
    let as_value = serde_json::to_value(progress).map_err(|_| {
        PlanStoreError::Invalid(format!(
            "章进度的字段、站点或 game 格式不对,不能写入 {path_display}"
        ))
    })?;
    if !is_progress(&as_value) || progress.game != game {
        return Err(PlanStoreError::Invalid(format!(
            "章进度的字段、站点或 game 格式不对,不能写入 {path_display}"
        )));
    }
    write_json_atomic(&resolved_path, progress, "章进度", cancel).await
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};

    use ffpr_data::shared::Env;
    use serde_json::{Value, json};
    use tokio_util::sync::CancellationToken;

    use super::{
        CHAPTER_PLAN_HISTORY_LIMIT, ChapterDraftAssembly, ChapterDraftMeta, ChapterDraftStore,
        ChapterPlanStore, chapter_draft_path, chapter_plan_path, chapter_progress_path,
        read_chapter_plan, read_chapter_progress, write_chapter_progress,
    };
    use crate::plan::testing::{first_segment, progress_of, valid_plan};
    use crate::plan::types::{ChapterPlan, ChapterProgress};
    use crate::plan::validate::validate_chapter_plan;

    static TEST_TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new(label: &str) -> Self {
            let id = TEST_TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "ffpr-plan-store-{label}-{}-{id}",
                std::process::id()
            ));
            fs::create_dir_all(&path).expect("create temporary test directory");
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

    #[test]
    fn paths_live_under_run_dir_per_game() {
        let env = Env::from_pairs([("FFPR_DEPS", "/tmp/ffpr-test-deps")]);
        assert_eq!(
            chapter_plan_path("ff5", &env),
            PathBuf::from("/tmp/ffpr-test-deps/run/chapter-plan-ff5.json")
        );
        assert_eq!(
            chapter_draft_path("ff5", &env),
            PathBuf::from("/tmp/ffpr-test-deps/run/chapter-draft-ff5.json")
        );
        assert_eq!(
            chapter_progress_path("ff5", &env),
            PathBuf::from("/tmp/ffpr-test-deps/run/chapter-progress-ff5.json")
        );
    }

    #[tokio::test]
    async fn missing_plan_draft_and_progress_files_produce_empty_stores() {
        let directory = TempDir::new("missing");
        let cancel = CancellationToken::new();
        let plans =
            ChapterPlanStore::load("ff5", Some(&directory.path().join("plans.json")), &cancel)
                .await
                .expect("load missing plans");
        let draft =
            ChapterDraftStore::load("ff5", Some(&directory.path().join("draft.json")), &cancel)
                .await
                .expect("load missing draft");
        assert_eq!(plans.current, None);
        assert!(plans.history_for(1).is_empty());
        assert_eq!(draft.chapter, None);
        assert_eq!(draft.to_plan().plan, None);
        assert_eq!(
            read_chapter_progress(
                "ff5",
                Some(&directory.path().join("progress.json")),
                &cancel
            )
            .await
            .expect("read missing progress"),
            None
        );
    }

    #[tokio::test]
    async fn chapter_plan_round_trips_and_keeps_latest_five_revisions_per_chapter() {
        let directory = TempDir::new("roundtrip");
        let path = directory.path().join("plans.json");
        let cancel = CancellationToken::new();
        let plan = valid_plan();
        let mut store = ChapterPlanStore::load("ff5", Some(&path), &cancel)
            .await
            .expect("load empty plan store");
        for _ in 0..6 {
            store.save(&plan, &cancel).await.expect("save plan");
        }
        let loaded = ChapterPlanStore::load("ff5", Some(&path), &cancel)
            .await
            .expect("reload plan store");
        assert_eq!(loaded.current.as_ref(), Some(&plan));
        assert_eq!(loaded.history_for(1).len(), CHAPTER_PLAN_HISTORY_LIMIT);
        assert_eq!(
            read_chapter_plan("ff5", Some(&path), &cancel)
                .await
                .expect("read_chapter_plan")
                .as_ref(),
            Some(&plan)
        );
        assert!(loaded.problems.is_empty());
    }

    #[tokio::test]
    async fn draft_assembles_identical_chapter_plan_from_segments_and_clears() {
        let directory = TempDir::new("draft");
        let path = directory.path().join("draft.json");
        let cancel = CancellationToken::new();
        let plan = valid_plan();
        let end_event = plan.end_event.clone().expect("valid plan has endEvent");
        let mut draft = ChapterDraftStore::load("ff5", Some(&path), &cancel)
            .await
            .expect("load empty draft");
        draft
            .set_meta(
                ChapterDraftMeta {
                    chapter: plan.chapter,
                    goal: plan.goal.clone(),
                    end_event,
                    growth: plan.growth.clone(),
                    fallback: plan.fallback.clone(),
                    skipped: plan.skipped.clone(),
                    notes: plan.notes.clone(),
                },
                &cancel,
            )
            .await
            .expect("set draft meta");
        for segment in &plan.segments {
            draft
                .set_segment(segment.index, segment, &cancel)
                .await
                .expect("set draft segment");
        }
        let mut loaded = ChapterDraftStore::load("ff5", Some(&path), &cancel)
            .await
            .expect("reload draft");
        assert_eq!(
            loaded.to_plan(),
            ChapterDraftAssembly {
                plan: Some(plan.clone()),
                problems: Vec::new(),
            }
        );
        assert_eq!(loaded.segment_at(0), Some(&first_segment(&plan)));
        loaded.clear(&cancel).await.expect("clear draft");
        let cleared = ChapterDraftStore::load("ff5", Some(&path), &cancel)
            .await
            .expect("reload cleared draft");
        assert_eq!(cleared.chapter, None);
        assert_eq!(cleared.goal, None);
        assert_eq!(cleared.fallback, None);
        assert!(cleared.segment_entries().is_empty());
    }

    #[tokio::test]
    async fn chapter_progress_round_trips_preserving_target_and_do_for_resume() {
        let directory = TempDir::new("progress");
        let path = directory.path().join("progress.json");
        let cancel = CancellationToken::new();
        let plan = valid_plan();
        let progress = progress_of(&plan);
        write_chapter_progress("ff5", &progress, Some(&path), &cancel)
            .await
            .expect("write progress");
        let loaded = read_chapter_progress("ff5", Some(&path), &cancel)
            .await
            .expect("read progress");
        assert_eq!(loaded.as_ref(), Some(&progress));
        assert_eq!(
            loaded
                .as_ref()
                .and_then(|item| item.segments.first())
                .and_then(|seg| seg.stations.first())
                .map(|st| &st.target),
            plan.segments
                .first()
                .and_then(|seg| seg.stations.first())
                .map(|st| &st.target)
        );
    }

    #[tokio::test]
    async fn aborted_write_preserves_old_plan_and_cleans_up_temp_files() {
        let directory = TempDir::new("abort");
        let path = directory.path().join("plans.json");
        let cancel = CancellationToken::new();
        let plan = valid_plan();
        let mut store = ChapterPlanStore::load("ff5", Some(&path), &cancel)
            .await
            .expect("load empty plan store");
        store.save(&plan, &cancel).await.expect("initial save");
        let before = fs::read_to_string(&path).expect("read saved file");

        let cancelled = CancellationToken::new();
        cancelled.cancel();
        let mut modified = plan.clone();
        modified.goal = "不应落盘".to_owned();
        let error = store
            .save(&modified, &cancelled)
            .await
            .expect_err("cancelled save must fail");
        assert!(
            error.to_string().contains("写不了章计划"),
            "unexpected error: {error}"
        );
        assert_eq!(
            fs::read_to_string(&path).expect("read unchanged file"),
            before
        );
        assert_eq!(
            ChapterPlanStore::load("ff5", Some(&path), &cancel)
                .await
                .expect("reload unchanged store")
                .current
                .as_ref(),
            Some(&plan)
        );
        let temp_count = fs::read_dir(directory.path())
            .expect("list temp dir")
            .filter_map(Result::ok)
            .filter(|entry| entry.file_name().to_string_lossy().ends_with(".tmp"))
            .count();
        assert_eq!(temp_count, 0);
    }

    #[tokio::test]
    async fn leftover_half_written_temp_file_does_not_break_loading_old_plan() {
        let directory = TempDir::new("leftover");
        let path = directory.path().join("plans.json");
        let cancel = CancellationToken::new();
        let plan = valid_plan();
        let mut store = ChapterPlanStore::load("ff5", Some(&path), &cancel)
            .await
            .expect("load empty store");
        store.save(&plan, &cancel).await.expect("save plan");
        let mut temp_name = path.as_os_str().to_os_string();
        temp_name.push(".interrupted.tmp");
        fs::write(PathBuf::from(temp_name), "{").expect("write half temp file");
        assert_eq!(
            ChapterPlanStore::load("ff5", Some(&path), &cancel)
                .await
                .expect("reload plan")
                .current
                .as_ref(),
            Some(&plan)
        );
    }

    #[tokio::test]
    async fn single_bad_draft_segment_is_recorded_without_dropping_siblings() {
        let directory = TempDir::new("bad-segment");
        let path = directory.path().join("draft.json");
        let cancel = CancellationToken::new();
        let plan = valid_plan();
        let seg0 = first_segment(&plan);
        let body = serde_json::to_string(&json!({
            "version": 2,
            "game": "ff5",
            "chapter": null,
            "goal": null,
            "growth": [],
            "fallback": null,
            "skipped": [],
            "segments": {
                "0": seg0,
                "1": { "version": 2, "index": 1 },
            },
        }))
        .expect("serialize bad draft");
        fs::write(&path, body).expect("write bad draft");
        let draft = ChapterDraftStore::load("ff5", Some(&path), &cancel)
            .await
            .expect("load draft with bad sibling");
        assert_eq!(draft.segment_at(0), Some(&seg0));
        assert_eq!(draft.segment_at(1), None);
        assert!(
            draft
                .problems
                .iter()
                .any(|problem| problem.contains("第 2 段格式不对")),
            "problems: {:?}",
            draft.problems
        );
    }

    #[tokio::test]
    async fn history_keys_serialize_in_ascending_numeric_order() {
        let directory = TempDir::new("numeric-keys");
        let path = directory.path().join("plans.json");
        let cancel = CancellationToken::new();
        let mut store = ChapterPlanStore::load("ff5", Some(&path), &cancel)
            .await
            .expect("load store");
        let mut ch10 = valid_plan();
        ch10.chapter = 10;
        let mut ch2 = valid_plan();
        ch2.chapter = 2;
        store.save(&ch10, &cancel).await.expect("save ch10");
        store.save(&ch2, &cancel).await.expect("save ch2");

        let raw = fs::read_to_string(&path).expect("read saved file");
        let parsed: Value = serde_json::from_str(&raw).expect("parse saved file");
        let top_keys: Vec<&str> = parsed
            .as_object()
            .expect("top object")
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(top_keys, vec!["game", "current", "history"]);
        let history_keys: Vec<&str> = parsed["history"]
            .as_object()
            .expect("history object")
            .keys()
            .map(String::as_str)
            .collect();
        assert_eq!(history_keys, vec!["2", "10"]);
    }

    #[tokio::test]
    async fn real_live_chapter_plan_store_loads_and_round_trips_cleanly() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../../ffpr-live-ch1tail/run/chapter-plan-ff5.json");
        if !path.is_file() {
            eprintln!(
                "skipping real chapter-plan-ff5.json test: {} not present",
                path.display()
            );
            return;
        }
        let cancel = CancellationToken::new();
        let store = ChapterPlanStore::load("ff5", Some(&path), &cancel)
            .await
            .expect("load real chapter-plan-ff5.json");
        assert!(
            store.problems.is_empty(),
            "unexpected store problems: {:?}",
            store.problems
        );
        let current = store.current.clone().expect("real store has current plan");
        assert_eq!(store.history_for(current.chapter).len(), 1);
        let as_value = serde_json::to_value(&current).expect("serialize loaded plan");
        let validation = validate_chapter_plan(&as_value);
        assert!(validation.ok, "{}", validation.problems.join("\n"));

        // Saving through ChapterPlanStore produces canonical TS key order; reloading and
        // re-writing must stay byte-for-byte identical.
        let directory = TempDir::new("real-plan-rt");
        let out_a = directory.path().join("plan-a.json");
        let out_b = directory.path().join("plan-b.json");
        let mut writer_a = ChapterPlanStore::load("ff5", Some(&out_a), &cancel)
            .await
            .expect("empty store a");
        writer_a.save(&current, &cancel).await.expect("save a");
        let reloaded = ChapterPlanStore::load("ff5", Some(&out_a), &cancel)
            .await
            .expect("reload a");
        assert_eq!(reloaded.current.as_ref(), Some(&current));
        let mut writer_b = ChapterPlanStore::load("ff5", Some(&out_b), &cancel)
            .await
            .expect("empty store b");
        writer_b
            .save(
                reloaded.current.as_ref().expect("reloaded current"),
                &cancel,
            )
            .await
            .expect("save b");
        assert_eq!(
            fs::read_to_string(&out_a).expect("read a"),
            fs::read_to_string(&out_b).expect("read b")
        );
    }

    #[tokio::test]
    async fn real_ts_written_plans_and_progress_round_trip_byte_for_byte() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        let cancel = CancellationToken::new();

        // TS-written bare ChapterPlan files (from convert.ts).
        for relative in [
            ".deps/run/plan-v2/chapter-1/plan.json",
            ".deps/run/plan-v2/chapter-2/plan.json",
        ] {
            let path = root.join(relative);
            if !path.is_file() {
                eprintln!("skipping {}: not present", path.display());
                continue;
            }
            let original = fs::read_to_string(&path).expect("read real plan.json");
            let plan: ChapterPlan = serde_json::from_str(&original).expect("parse real plan.json");
            let mut reserialized = serde_json::to_string_pretty(&plan).expect("serialize plan");
            reserialized.push('\n');
            assert_eq!(
                reserialized,
                original,
                "{} differed after parse + serialize",
                path.display()
            );
        }

        // TS-written ChapterProgress files.
        for relative in [
            ".deps/run/chapter-progress-ff5.json",
            ".deps/run/task86-accept-progress.json",
            ".deps/run/task86-deepseek-progress.json",
            ".deps/run/task86-scholar-progress.json",
        ] {
            let path = root.join(relative);
            if !path.is_file() {
                eprintln!("skipping {}: not present", path.display());
                continue;
            }
            let original = fs::read_to_string(&path).expect("read real progress");
            let loaded: ChapterProgress = read_chapter_progress("ff5", Some(&path), &cancel)
                .await
                .expect("read_chapter_progress")
                .expect("progress present");
            let directory = TempDir::new("real-progress-rt");
            let out = directory.path().join("progress.json");
            write_chapter_progress("ff5", &loaded, Some(&out), &cancel)
                .await
                .expect("write_chapter_progress");
            let written = fs::read_to_string(&out).expect("read written progress");
            assert_eq!(
                written,
                original,
                "{} differed after read + write",
                path.display()
            );
        }

        // Additional real standalone plans in `.deps/run/`: must validate and deserialize cleanly.
        for relative in [
            ".deps/run/ch1-plan-20261213.json",
            ".deps/run/ch1-plan-task108.json",
            ".deps/run/ch2-plan-20261214.json",
            ".deps/run/ch2-plan-round4.json",
            ".deps/run/ch2-plan-task110.json",
            ".deps/run/chapter-3-plan-ff5.json",
            ".deps/run/task102-live-plan.json",
            ".deps/run/task86-deepseek-plan.json",
            ".deps/run/accept-ch1/plan-round5.json",
        ] {
            let path = root.join(relative);
            if !path.is_file() {
                continue;
            }
            let body = fs::read_to_string(&path).expect("read standalone plan");
            let value: Value = serde_json::from_str(&body).expect("parse standalone JSON");
            let validation = validate_chapter_plan(&value);
            assert!(
                validation.ok,
                "{} failed validation: {}",
                path.display(),
                validation.problems.join("\n")
            );
            let plan: ChapterPlan = serde_json::from_value(value).expect("deserialize ChapterPlan");
            let reencoded = serde_json::to_value(&plan).expect("re-encode ChapterPlan");
            assert!(validate_chapter_plan(&reencoded).ok);
        }
    }

    #[tokio::test]
    async fn bad_current_and_history_entries_are_recorded_without_discarding_valid_ones() {
        let directory = TempDir::new("bad-history");
        let path = directory.path().join("plans.json");
        let cancel = CancellationToken::new();
        let plan = valid_plan();
        let mut wrong_chapter = plan.clone();
        wrong_chapter.chapter = 2;
        let body = serde_json::to_string_pretty(&json!({
            "game": "ff5",
            "current": { "version": 1 },
            "history": {
                "bad": [],
                "0": [],
                "1": [plan, wrong_chapter, { "version": 2 }],
            },
        }))
        .expect("serialize bad plan file");
        fs::write(&path, body).expect("write bad plan file");

        let store = ChapterPlanStore::load("ff5", Some(&path), &cancel)
            .await
            .expect("load store with bad entries");
        assert_eq!(store.current, None);
        assert_eq!(store.history_for(1).len(), 1);
        assert!(
            store
                .problems
                .iter()
                .any(|p| p == "章计划文件的 current 格式不对,已忽略")
        );
        assert!(
            store
                .problems
                .iter()
                .any(|p| p == "章计划文件的章号「bad」或历史数组不对,已忽略")
        );
        assert!(
            store
                .problems
                .iter()
                .any(|p| p == "章计划文件的章号「0」或历史数组不对,已忽略")
        );
        assert!(
            store
                .problems
                .iter()
                .any(|p| p == "第 1 章第 2 版计划格式不对,已跳过")
        );
        assert!(
            store
                .problems
                .iter()
                .any(|p| p == "第 1 章第 3 版计划格式不对,已跳过")
        );
    }

    #[tokio::test]
    async fn draft_to_plan_reports_missing_meta_and_non_contiguous_segments() {
        let directory = TempDir::new("draft-missing");
        let path = directory.path().join("draft.json");
        let cancel = CancellationToken::new();
        let mut draft = ChapterDraftStore::load("ff5", Some(&path), &cancel)
            .await
            .expect("empty draft");
        let plan = valid_plan();
        let seg1 = plan.segments[1].clone();
        draft
            .set_segment(1, &seg1, &cancel)
            .await
            .expect("set segment 1");
        let assembly = draft.to_plan();
        assert_eq!(assembly.plan, None);
        for expected in [
            "草稿还没有写 chapter",
            "草稿还没有写 goal",
            "草稿还没有写 endEvent",
            "草稿还没有写 fallback",
            "草稿缺少第 1 段,段下标要连续",
        ] {
            assert!(
                assembly.problems.iter().any(|p| p == expected),
                "missing expected problem '{expected}' in {:?}",
                assembly.problems
            );
        }
    }

    #[tokio::test]
    async fn progress_validation_rejects_mismatched_game_and_bad_station_index() {
        let directory = TempDir::new("bad-progress");
        let path = directory.path().join("progress.json");
        let cancel = CancellationToken::new();
        let plan = valid_plan();
        let mut progress = progress_of(&plan);
        let err = write_chapter_progress("ff6", &progress, Some(&path), &cancel)
            .await
            .expect_err("game mismatch must fail");
        assert!(
            err.to_string()
                .contains("章进度的字段、站点或 game 格式不对,不能写入")
        );

        progress.segments[0].stations[0].index = 99;
        let err = write_chapter_progress("ff5", &progress, Some(&path), &cancel)
            .await
            .expect_err("non-contiguous station index must fail");
        assert!(
            err.to_string()
                .contains("章进度的字段、站点或 game 格式不对,不能写入")
        );
    }
}
