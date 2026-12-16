//! Structured execution log: one JSON object per line in `run_dir()/run-<game>.jsonl`.
//!
//! Corresponds to `src/runner/log.ts` (`docs/migration-plan.md` §4 run log, `docs/rust-plan.md`
//! §2). Every line carries the same context fields (`at`, `run`, `chapter`, `segment`, `section`,
//! `station`, `type`) followed by the event's own payload fields, preserving TypeScript's JSON
//! field names, key order, omission of absent optional fields, explicit `null` for nullable
//! fields, and JavaScript number and ISO-8601 millisecond timestamp formatting.
//!
//! Appends go through one ordered queue and a failed write costs a single warning, never a run.

use std::collections::{BTreeMap, VecDeque};
use std::fmt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use ffpr_data::shared::{Env, format_js_number, run_dir};
use serde::de::{self, MapAccess, Visitor};
use serde::ser::SerializeMap;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use serde_json::Value;
use serde_json::value::RawValue;
use thiserror::Error;
use time::{OffsetDateTime, UtcOffset};
use tokio::fs::{self, OpenOptions};
use tokio::io::AsyncWriteExt;
use tokio::sync::Mutex as AsyncMutex;

/// All recognized structured run event types, matching `RUN_EVENT_TYPES` in `src/runner/log.ts`.
pub const RUN_EVENT_TYPES: [RunEventType; 17] = [
    RunEventType::RunStart,
    RunEventType::RunEnd,
    RunEventType::SegmentStart,
    RunEventType::SegmentEnd,
    RunEventType::StationStart,
    RunEventType::StationEnd,
    RunEventType::Fallback,
    RunEventType::Blocked,
    RunEventType::Battle,
    RunEventType::Chest,
    RunEventType::Level,
    RunEventType::Heal,
    RunEventType::Buy,
    RunEventType::Resume,
    RunEventType::Handoff,
    RunEventType::Presettle,
    RunEventType::Warn,
];

/// Event discriminant recorded in the JSON `"type"` field.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum RunEventType {
    #[serde(rename = "run.start")]
    RunStart,
    #[serde(rename = "run.end")]
    RunEnd,
    #[serde(rename = "segment.start")]
    SegmentStart,
    #[serde(rename = "segment.end")]
    SegmentEnd,
    #[serde(rename = "station.start")]
    StationStart,
    #[serde(rename = "station.end")]
    StationEnd,
    #[serde(rename = "fallback")]
    Fallback,
    #[serde(rename = "blocked")]
    Blocked,
    #[serde(rename = "battle")]
    Battle,
    #[serde(rename = "chest")]
    Chest,
    #[serde(rename = "level")]
    Level,
    #[serde(rename = "heal")]
    Heal,
    #[serde(rename = "buy")]
    Buy,
    #[serde(rename = "resume")]
    Resume,
    #[serde(rename = "handoff")]
    Handoff,
    #[serde(rename = "presettle")]
    Presettle,
    #[serde(rename = "warn")]
    Warn,
}

impl RunEventType {
    /// Returns the exact JSON wire name for this event type.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::RunStart => "run.start",
            Self::RunEnd => "run.end",
            Self::SegmentStart => "segment.start",
            Self::SegmentEnd => "segment.end",
            Self::StationStart => "station.start",
            Self::StationEnd => "station.end",
            Self::Fallback => "fallback",
            Self::Blocked => "blocked",
            Self::Battle => "battle",
            Self::Chest => "chest",
            Self::Level => "level",
            Self::Heal => "heal",
            Self::Buy => "buy",
            Self::Resume => "resume",
            Self::Handoff => "handoff",
            Self::Presettle => "presettle",
            Self::Warn => "warn",
        }
    }

    /// Parses a wire string into a [`RunEventType`], returning `None` for unknown strings.
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "run.start" => Some(Self::RunStart),
            "run.end" => Some(Self::RunEnd),
            "segment.start" => Some(Self::SegmentStart),
            "segment.end" => Some(Self::SegmentEnd),
            "station.start" => Some(Self::StationStart),
            "station.end" => Some(Self::StationEnd),
            "fallback" => Some(Self::Fallback),
            "blocked" => Some(Self::Blocked),
            "battle" => Some(Self::Battle),
            "chest" => Some(Self::Chest),
            "level" => Some(Self::Level),
            "heal" => Some(Self::Heal),
            "buy" => Some(Self::Buy),
            "resume" => Some(Self::Resume),
            "handoff" => Some(Self::Handoff),
            "presettle" => Some(Self::Presettle),
            "warn" => Some(Self::Warn),
            _ => None,
        }
    }
}

impl fmt::Display for RunEventType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Station outcome recorded in the JSON `"result"` field.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RunStationResult {
    Done,
    Failed,
    Skipped,
    Blocked,
}

impl RunStationResult {
    /// Returns the exact JSON wire name for this station result.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Done => "done",
            Self::Failed => "failed",
            Self::Skipped => "skipped",
            Self::Blocked => "blocked",
        }
    }
}

impl fmt::Display for RunStationResult {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// Map position recorded in a live failure/block snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FailureMapState {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub id: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cell: Option<[i64; 2]>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub facing: Option<String>,
}

/// Dialog or choice window text recorded in a live failure/block snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FailureDialogState {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub speaker: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lines: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub options: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<i64>,
}

/// One enemy row recorded in a live battle failure/block snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FailureBattleEnemy {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hp: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_hp: Option<i64>,
}

/// Battle summary recorded in a live failure/block snapshot when in combat.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FailureBattleState {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub enemies: Vec<FailureBattleEnemy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actor: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub turn_order: Vec<String>,
}

/// One party member row recorded in a live failure/block snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FailurePartyMember {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub level: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hp: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_hp: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mp: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_mp: Option<i64>,
    #[serde(default)]
    pub status: Vec<String>,
}

/// One inventory row recorded in a live failure/block snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FailureItem {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub count: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub important: Option<bool>,
}

/// One recent virtual-gamepad input recorded in a live failure/block snapshot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecentInputRecord {
    pub key: String,
    pub at: String,
}

/// Read-only live game state snapshot attached to `blocked` and failed/blocked `station.end`
/// events (task 182, live execution only).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FailureGameState {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub screen: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub map: Option<FailureMapState>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dialog: Option<FailureDialogState>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub battle: Option<FailureBattleState>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub party: Option<Vec<FailurePartyMember>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gil: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub items: Option<Vec<FailureItem>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recent_inputs: Option<Vec<RecentInputRecord>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

/// Event input passed to [`RunLogSink::record`].
///
/// For nullable optional payload fields (`Option<Option<T>>`), `None` omits the key from JSON
/// (matching TypeScript `undefined`), `Some(None)` emits explicit `null`, and `Some(Some(v))`
/// emits `v`.
#[derive(Debug, Clone, PartialEq)]
pub struct RunEventInput {
    pub event_type: RunEventType,
    pub chapter: Option<i64>,
    pub segment: Option<i64>,
    pub section: Option<String>,
    pub station: Option<i64>,
    /// `run.end` / `segment.end` / `station.end` status.
    pub status: Option<String>,
    pub ms: Option<Option<f64>>,
    /// `run.end`: number of fallbacks used; `run.start`: station/fallback count.
    pub fallbacks: Option<i64>,
    pub model_calls: Option<i64>,
    /// Station action it was planned for (JSON field `"do"`).
    pub action: Option<String>,
    /// Station target (JSON field `"to"`).
    pub to: Option<String>,
    pub map: Option<Option<i64>>,
    pub cell: Option<Option<[i64; 2]>>,
    pub result: Option<RunStationResult>,
    pub evidence: Option<Vec<String>>,
    pub note: Option<String>,
    pub attempt: Option<i64>,
    /// `fallback`: retry/skip/heal/boss-retry/defer-segment/...; `battle`: normal/boss.
    pub kind: Option<String>,
    pub reason: Option<String>,
    /// `battle`: enemies on screen.
    pub enemies: Option<Vec<String>>,
    pub won: Option<bool>,
    /// `chest` / `buy`: the item.
    pub item: Option<String>,
    pub opened: Option<bool>,
    pub count: Option<i64>,
    pub bought: Option<i64>,
    /// `heal`: lowest party HP% before and after.
    pub before_hp: Option<Option<i64>>,
    pub after_hp: Option<Option<i64>>,
    pub used: Option<String>,
    /// `level`: member and the level transition.
    pub member: Option<String>,
    pub from_level: Option<Option<i64>>,
    pub to_level: Option<Option<i64>>,
    /// `resume`: first station this run executes and the stations it skips.
    pub from: Option<Option<i64>>,
    pub skipped: Option<Vec<i64>>,
    /// `run.end`: battles the reports counted (including grind fights).
    pub battles: Option<i64>,
    /// Live-only read-only game state snapshot on `blocked` and failed/blocked `station.end`.
    pub state: Option<FailureGameState>,
}

impl RunEventInput {
    /// Creates a [`RunEventInput`] with the given event type and all optional fields unset.
    pub fn new(event_type: RunEventType) -> Self {
        Self {
            event_type,
            chapter: None,
            segment: None,
            section: None,
            station: None,
            status: None,
            ms: None,
            fallbacks: None,
            model_calls: None,
            action: None,
            to: None,
            map: None,
            cell: None,
            result: None,
            evidence: None,
            note: None,
            attempt: None,
            kind: None,
            reason: None,
            enemies: None,
            won: None,
            item: None,
            opened: None,
            count: None,
            bought: None,
            before_hp: None,
            after_hp: None,
            used: None,
            member: None,
            from_level: None,
            to_level: None,
            from: None,
            skipped: None,
            battles: None,
            state: None,
        }
    }
}

/// One line of the structured run log.
///
/// Context fields (`at`, `run`, optional `agpRun`, `chapter`, `segment`, `section`, `station`,
/// `type`) are filled by [`RunLogger::record`]; payload fields are emitted only when present. When
/// deserialized from an existing JSONL line, the original key order and any extra fields are
/// retained so parsing and re-serializing stays byte-for-byte identical.
#[derive(Debug, Clone)]
pub struct RunEvent {
    pub at: String,
    pub run: String,
    /// Optional AGP session run ID (`agpRun`), omitted when executed outside an AGP session.
    pub agp_run: Option<String>,
    pub chapter: Option<i64>,
    pub segment: Option<i64>,
    pub section: Option<String>,
    pub station: Option<i64>,
    pub event_type: RunEventType,
    /// `run.end` / `segment.end` / `station.end` status.
    pub status: Option<String>,
    pub ms: Option<Option<f64>>,
    /// `run.end`: number of fallbacks used; `run.start`: fallback/station count.
    pub fallbacks: Option<i64>,
    pub model_calls: Option<i64>,
    /// Station action it was planned for (JSON field `"do"`).
    pub action: Option<String>,
    /// Station target (JSON field `"to"`).
    pub to: Option<String>,
    pub map: Option<Option<i64>>,
    pub cell: Option<Option<[i64; 2]>>,
    pub result: Option<RunStationResult>,
    pub evidence: Option<Vec<String>>,
    pub note: Option<String>,
    pub attempt: Option<i64>,
    /// `fallback`: retry/skip/heal/boss-retry/defer-segment/...; `battle`: normal/boss.
    pub kind: Option<String>,
    pub reason: Option<String>,
    /// `battle`: enemies on screen.
    pub enemies: Option<Vec<String>>,
    pub won: Option<bool>,
    /// `chest` / `buy`: the item.
    pub item: Option<String>,
    pub opened: Option<bool>,
    pub count: Option<i64>,
    pub bought: Option<i64>,
    /// `heal`: lowest party HP% before and after.
    pub before_hp: Option<Option<i64>>,
    pub after_hp: Option<Option<i64>>,
    pub used: Option<String>,
    /// `level`: member and the level transition.
    pub member: Option<String>,
    pub from_level: Option<Option<i64>>,
    pub to_level: Option<Option<i64>>,
    /// `resume`: first station this run executes and the stations it skips.
    pub from: Option<Option<i64>>,
    pub skipped: Option<Vec<i64>>,
    /// `run.end`: battles the reports counted (including grind fights).
    pub battles: Option<i64>,
    /// Live-only read-only game state snapshot on `blocked` and failed/blocked `station.end`.
    pub state: Option<FailureGameState>,
    extra: BTreeMap<String, Value>,
    field_order: Option<Vec<String>>,
}

impl RunEvent {
    /// Builds a full [`RunEvent`] from a [`RunEventInput`] and logger context defaults.
    pub fn from_input(
        at: String,
        run: String,
        default_chapter: Option<i64>,
        default_segment: Option<i64>,
        default_section: Option<String>,
        input: RunEventInput,
    ) -> Self {
        Self {
            at,
            run,
            agp_run: None,
            chapter: input.chapter.or(default_chapter),
            segment: input.segment.or(default_segment),
            section: input.section.or(default_section),
            station: input.station,
            event_type: input.event_type,
            status: input.status,
            ms: input.ms,
            fallbacks: input.fallbacks,
            model_calls: input.model_calls,
            action: input.action,
            to: input.to,
            map: input.map,
            cell: input.cell,
            result: input.result,
            evidence: input.evidence,
            note: input.note,
            attempt: input.attempt,
            kind: input.kind,
            reason: input.reason,
            enemies: input.enemies,
            won: input.won,
            item: input.item,
            opened: input.opened,
            count: input.count,
            bought: input.bought,
            before_hp: input.before_hp,
            after_hp: input.after_hp,
            used: input.used,
            member: input.member,
            from_level: input.from_level,
            to_level: input.to_level,
            from: input.from,
            skipped: input.skipped,
            battles: input.battles,
            state: input.state,
            extra: BTreeMap::new(),
            field_order: None,
        }
    }

    /// Returns any unknown fields preserved from an external or legacy JSONL line.
    pub fn extra(&self) -> &BTreeMap<String, Value> {
        &self.extra
    }

    fn serialize_known_field<M: SerializeMap>(
        &self,
        map: &mut M,
        key: &str,
        always_emit_context: bool,
    ) -> Result<(), M::Error> {
        match key {
            "at" => map.serialize_entry("at", &self.at),
            "run" => map.serialize_entry("run", &self.run),
            "agpRun" => serialize_opt(map, "agpRun", self.agp_run.as_ref()),
            "chapter" if always_emit_context || self.chapter.is_some() => {
                map.serialize_entry("chapter", &self.chapter)
            }
            "segment" if always_emit_context || self.segment.is_some() => {
                map.serialize_entry("segment", &self.segment)
            }
            "section" if always_emit_context || self.section.is_some() => {
                map.serialize_entry("section", &self.section)
            }
            "station" if always_emit_context || self.station.is_some() => {
                map.serialize_entry("station", &self.station)
            }
            "type" => map.serialize_entry("type", &self.event_type),
            "status" => serialize_opt(map, "status", self.status.as_ref()),
            "ms" => serialize_nullable_f64(map, "ms", self.ms),
            "fallbacks" => serialize_opt(map, "fallbacks", self.fallbacks.as_ref()),
            "modelCalls" => serialize_opt(map, "modelCalls", self.model_calls.as_ref()),
            "do" => serialize_opt(map, "do", self.action.as_ref()),
            "to" => serialize_opt(map, "to", self.to.as_ref()),
            "map" => serialize_nullable(map, "map", self.map.as_ref()),
            "cell" => serialize_nullable(map, "cell", self.cell.as_ref()),
            "result" => serialize_opt(map, "result", self.result.as_ref()),
            "evidence" => serialize_opt(map, "evidence", self.evidence.as_ref()),
            "note" => serialize_opt(map, "note", self.note.as_ref()),
            "attempt" => serialize_opt(map, "attempt", self.attempt.as_ref()),
            "kind" => serialize_opt(map, "kind", self.kind.as_ref()),
            "reason" => serialize_opt(map, "reason", self.reason.as_ref()),
            "enemies" => serialize_opt(map, "enemies", self.enemies.as_ref()),
            "won" => serialize_opt(map, "won", self.won.as_ref()),
            "item" => serialize_opt(map, "item", self.item.as_ref()),
            "opened" => serialize_opt(map, "opened", self.opened.as_ref()),
            "count" => serialize_opt(map, "count", self.count.as_ref()),
            "bought" => serialize_opt(map, "bought", self.bought.as_ref()),
            "beforeHp" => serialize_nullable(map, "beforeHp", self.before_hp.as_ref()),
            "afterHp" => serialize_nullable(map, "afterHp", self.after_hp.as_ref()),
            "used" => serialize_opt(map, "used", self.used.as_ref()),
            "member" => serialize_opt(map, "member", self.member.as_ref()),
            "fromLevel" => serialize_nullable(map, "fromLevel", self.from_level.as_ref()),
            "toLevel" => serialize_nullable(map, "toLevel", self.to_level.as_ref()),
            "from" => serialize_nullable(map, "from", self.from.as_ref()),
            "skipped" => serialize_opt(map, "skipped", self.skipped.as_ref()),
            "battles" => serialize_opt(map, "battles", self.battles.as_ref()),
            "state" => serialize_opt(map, "state", self.state.as_ref()),
            _ => {
                if let Some(value) = self.extra.get(key) {
                    map.serialize_entry(key, value)
                } else {
                    Ok(())
                }
            }
        }
    }
}

impl PartialEq for RunEvent {
    fn eq(&self, other: &Self) -> bool {
        self.at == other.at
            && self.run == other.run
            && self.agp_run == other.agp_run
            && self.chapter == other.chapter
            && self.segment == other.segment
            && self.section == other.section
            && self.station == other.station
            && self.event_type == other.event_type
            && self.status == other.status
            && self.ms == other.ms
            && self.fallbacks == other.fallbacks
            && self.model_calls == other.model_calls
            && self.action == other.action
            && self.to == other.to
            && self.map == other.map
            && self.cell == other.cell
            && self.result == other.result
            && self.evidence == other.evidence
            && self.note == other.note
            && self.attempt == other.attempt
            && self.kind == other.kind
            && self.reason == other.reason
            && self.enemies == other.enemies
            && self.won == other.won
            && self.item == other.item
            && self.opened == other.opened
            && self.count == other.count
            && self.bought == other.bought
            && self.before_hp == other.before_hp
            && self.after_hp == other.after_hp
            && self.used == other.used
            && self.member == other.member
            && self.from_level == other.from_level
            && self.to_level == other.to_level
            && self.from == other.from
            && self.skipped == other.skipped
            && self.battles == other.battles
            && self.state == other.state
            && self.extra == other.extra
    }
}

/// Header fields always emitted first on newly recorded events, matching `RunLogger.record`.
/// `agpRun` is placed directly after `run` and omitted when absent.
const HEADER_KEYS: [&str; 8] = [
    "at", "run", "agpRun", "chapter", "segment", "section", "station", "type",
];

/// Fallback payload key order matching `RunEventInput` declaration order in `src/runner/log.ts`.
const ALL_PAYLOAD_KEYS: [&str; 30] = [
    "status",
    "ms",
    "fallbacks",
    "modelCalls",
    "do",
    "to",
    "map",
    "cell",
    "result",
    "evidence",
    "note",
    "attempt",
    "kind",
    "reason",
    "enemies",
    "won",
    "item",
    "opened",
    "count",
    "bought",
    "beforeHp",
    "afterHp",
    "used",
    "member",
    "fromLevel",
    "toLevel",
    "from",
    "skipped",
    "battles",
    "state",
];

/// Default payload field order per event type, matching the object literal insertion order of the
/// TypeScript runner's `record(...)` calls in `src/runner/`.
const fn default_payload_order(event_type: RunEventType) -> &'static [&'static str] {
    match event_type {
        RunEventType::RunStart => &["note", "count", "modelCalls", "fallbacks"],
        RunEventType::RunEnd => &["status", "ms", "fallbacks", "modelCalls", "battles", "note"],
        RunEventType::SegmentStart => &["note"],
        RunEventType::SegmentEnd => &["status", "result", "note", "ms"],
        RunEventType::StationStart => &["do", "to", "map", "cell", "attempt"],
        RunEventType::StationEnd => &[
            "status", "result", "do", "to", "map", "cell", "evidence", "note", "reason", "ms",
            "attempt", "state",
        ],
        RunEventType::Fallback => &["kind", "attempt", "reason", "note"],
        RunEventType::Blocked => &["reason", "note", "state"],
        RunEventType::Battle => &["kind", "enemies", "won", "ms", "note", "map"],
        RunEventType::Chest => &[
            "item", "opened", "count", "note", "map", "cell", "result", "reason",
        ],
        RunEventType::Level => &["member", "fromLevel", "toLevel"],
        RunEventType::Heal => &["beforeHp", "afterHp", "used", "note", "map"],
        RunEventType::Buy => &["item", "count", "bought", "note"],
        RunEventType::Resume => &["from", "skipped", "note"],
        RunEventType::Handoff => &["to", "reason", "note"],
        RunEventType::Presettle => &["kind", "used", "map", "cell", "ms", "note"],
        RunEventType::Warn => &["reason", "note"],
    }
}

fn serialize_opt<M: SerializeMap, T: Serialize>(
    map: &mut M,
    key: &str,
    value: Option<&T>,
) -> Result<(), M::Error> {
    if let Some(inner) = value {
        map.serialize_entry(key, inner)?;
    }
    Ok(())
}

fn serialize_nullable<M: SerializeMap, T: Serialize>(
    map: &mut M,
    key: &str,
    value: Option<&Option<T>>,
) -> Result<(), M::Error> {
    if let Some(inner) = value {
        map.serialize_entry(key, inner)?;
    }
    Ok(())
}

/// Wrapper formatting finite `f64` values using ECMAScript `JSON.stringify` rules (`-0.0` -> `0`,
/// `1200.0` -> `1200`, `1e-6` -> `0.000001`, `1e-7` -> `1e-7`, `1e20` -> fixed, `1e21` -> `1e+21`,
/// non-finite -> `null`).
struct JsF64(f64);

impl Serialize for JsF64 {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let value = self.0;
        if !value.is_finite() {
            return serializer.serialize_none();
        }
        let formatted = format_js_number(value);
        match RawValue::from_string(formatted) {
            Ok(raw) => raw.serialize(serializer),
            Err(_) => serializer.serialize_f64(value),
        }
    }
}

fn serialize_nullable_f64<M: SerializeMap>(
    map: &mut M,
    key: &str,
    value: Option<Option<f64>>,
) -> Result<(), M::Error> {
    if let Some(inner) = value {
        match inner {
            Some(number) => map.serialize_entry(key, &JsF64(number))?,
            None => map.serialize_entry(key, &Option::<i64>::None)?,
        }
    }
    Ok(())
}

impl Serialize for RunEvent {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut map = serializer.serialize_map(None)?;
        if let Some(order) = &self.field_order {
            for key in order {
                self.serialize_known_field(&mut map, key, true)?;
            }
            let primary = default_payload_order(self.event_type);
            for key in primary {
                if !order.iter().any(|existing| existing == key) {
                    self.serialize_known_field(&mut map, key, false)?;
                }
            }
            for key in ALL_PAYLOAD_KEYS {
                if !primary.contains(&key) && !order.iter().any(|existing| existing == key) {
                    self.serialize_known_field(&mut map, key, false)?;
                }
            }
            for (key, value) in &self.extra {
                if !order.iter().any(|existing| existing == key) {
                    map.serialize_entry(key, value)?;
                }
            }
        } else {
            for key in HEADER_KEYS {
                self.serialize_known_field(&mut map, key, true)?;
            }
            let primary = default_payload_order(self.event_type);
            for key in primary {
                self.serialize_known_field(&mut map, key, false)?;
            }
            for key in ALL_PAYLOAD_KEYS {
                if !primary.contains(&key) {
                    self.serialize_known_field(&mut map, key, false)?;
                }
            }
            for (key, value) in &self.extra {
                map.serialize_entry(key, value)?;
            }
        }
        map.end()
    }
}

/// Deserializes a JSON number as `i64`, also accepting exact integer-valued floats (e.g. `1.0`).
struct FlexibleI64(i64);

impl<'de> Deserialize<'de> for FlexibleI64 {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct IntVisitor;

        impl Visitor<'_> for IntVisitor {
            type Value = FlexibleI64;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("an integer JSON number")
            }

            fn visit_i64<E: de::Error>(self, value: i64) -> Result<Self::Value, E> {
                Ok(FlexibleI64(value))
            }

            fn visit_u64<E: de::Error>(self, value: u64) -> Result<Self::Value, E> {
                i64::try_from(value)
                    .map(FlexibleI64)
                    .map_err(|_| E::custom("integer out of i64 range"))
            }

            fn visit_f64<E: de::Error>(self, value: f64) -> Result<Self::Value, E> {
                if value.is_finite()
                    && value.fract() == 0.0
                    && value >= i64::MIN as f64
                    && value < 9_223_372_036_854_775_808.0
                {
                    Ok(FlexibleI64(value as i64))
                } else {
                    Err(E::custom("expected an integer JSON number"))
                }
            }
        }

        deserializer.deserialize_any(IntVisitor)
    }
}

fn next_opt_i64<'de, A: MapAccess<'de>>(map: &mut A) -> Result<Option<i64>, A::Error> {
    Ok(map.next_value::<Option<FlexibleI64>>()?.map(|item| item.0))
}

fn next_opt_cell<'de, A: MapAccess<'de>>(map: &mut A) -> Result<Option<[i64; 2]>, A::Error> {
    Ok(map
        .next_value::<Option<[FlexibleI64; 2]>>()?
        .map(|[x, y]| [x.0, y.0]))
}

fn next_opt_i64_vec<'de, A: MapAccess<'de>>(map: &mut A) -> Result<Option<Vec<i64>>, A::Error> {
    Ok(map
        .next_value::<Option<Vec<FlexibleI64>>>()?
        .map(|items| items.into_iter().map(|item| item.0).collect()))
}

#[derive(Default)]
struct RunEventBuilder {
    at: Option<String>,
    run: Option<String>,
    agp_run: Option<String>,
    chapter: Option<i64>,
    segment: Option<i64>,
    section: Option<String>,
    station: Option<i64>,
    event_type: Option<RunEventType>,
    status: Option<String>,
    ms: Option<Option<f64>>,
    fallbacks: Option<i64>,
    model_calls: Option<i64>,
    action: Option<String>,
    to: Option<String>,
    map: Option<Option<i64>>,
    cell: Option<Option<[i64; 2]>>,
    result: Option<RunStationResult>,
    evidence: Option<Vec<String>>,
    note: Option<String>,
    attempt: Option<i64>,
    kind: Option<String>,
    reason: Option<String>,
    enemies: Option<Vec<String>>,
    won: Option<bool>,
    item: Option<String>,
    opened: Option<bool>,
    count: Option<i64>,
    bought: Option<i64>,
    before_hp: Option<Option<i64>>,
    after_hp: Option<Option<i64>>,
    used: Option<String>,
    member: Option<String>,
    from_level: Option<Option<i64>>,
    to_level: Option<Option<i64>>,
    from: Option<Option<i64>>,
    skipped: Option<Vec<i64>>,
    battles: Option<i64>,
    state: Option<FailureGameState>,
    extra: BTreeMap<String, Value>,
    field_order: Vec<String>,
}

impl RunEventBuilder {
    fn record_key(&mut self, key: &str) {
        if !self.field_order.iter().any(|existing| existing == key) {
            self.field_order.push(key.to_owned());
        }
    }

    fn apply_entry<'de, A: MapAccess<'de>>(
        &mut self,
        key: String,
        map: &mut A,
    ) -> Result<(), A::Error> {
        self.record_key(&key);
        match key.as_str() {
            "at" => self.at = Some(map.next_value()?),
            "run" => self.run = Some(map.next_value()?),
            "agpRun" => self.agp_run = map.next_value()?,
            "chapter" => self.chapter = next_opt_i64(map)?,
            "segment" => self.segment = next_opt_i64(map)?,
            "section" => self.section = map.next_value()?,
            "station" => self.station = next_opt_i64(map)?,
            "type" => self.event_type = Some(map.next_value()?),
            "status" => self.status = map.next_value()?,
            "ms" => self.ms = Some(map.next_value()?),
            "fallbacks" => self.fallbacks = next_opt_i64(map)?,
            "modelCalls" => self.model_calls = next_opt_i64(map)?,
            "do" => self.action = map.next_value()?,
            "to" => self.to = map.next_value()?,
            "map" => self.map = Some(next_opt_i64(map)?),
            "cell" => self.cell = Some(next_opt_cell(map)?),
            "result" => self.result = map.next_value()?,
            "evidence" => self.evidence = map.next_value()?,
            "note" => self.note = map.next_value()?,
            "attempt" => self.attempt = next_opt_i64(map)?,
            "kind" => self.kind = map.next_value()?,
            "reason" => self.reason = map.next_value()?,
            "enemies" => self.enemies = map.next_value()?,
            "won" => self.won = map.next_value()?,
            "item" => self.item = map.next_value()?,
            "opened" => self.opened = map.next_value()?,
            "count" => self.count = next_opt_i64(map)?,
            "bought" => self.bought = next_opt_i64(map)?,
            "beforeHp" => self.before_hp = Some(next_opt_i64(map)?),
            "afterHp" => self.after_hp = Some(next_opt_i64(map)?),
            "used" => self.used = map.next_value()?,
            "member" => self.member = map.next_value()?,
            "fromLevel" => self.from_level = Some(next_opt_i64(map)?),
            "toLevel" => self.to_level = Some(next_opt_i64(map)?),
            "from" => self.from = Some(next_opt_i64(map)?),
            "skipped" => self.skipped = next_opt_i64_vec(map)?,
            "battles" => self.battles = next_opt_i64(map)?,
            "state" => self.state = map.next_value()?,
            _ => {
                self.extra.insert(key, map.next_value()?);
            }
        }
        Ok(())
    }

    fn finish<E: de::Error>(self) -> Result<RunEvent, E> {
        let at = self.at.ok_or_else(|| E::missing_field("at"))?;
        let run = self.run.ok_or_else(|| E::missing_field("run"))?;
        let event_type = self.event_type.ok_or_else(|| E::missing_field("type"))?;
        Ok(RunEvent {
            at,
            run,
            agp_run: self.agp_run,
            chapter: self.chapter,
            segment: self.segment,
            section: self.section,
            station: self.station,
            event_type,
            status: self.status,
            ms: self.ms,
            fallbacks: self.fallbacks,
            model_calls: self.model_calls,
            action: self.action,
            to: self.to,
            map: self.map,
            cell: self.cell,
            result: self.result,
            evidence: self.evidence,
            note: self.note,
            attempt: self.attempt,
            kind: self.kind,
            reason: self.reason,
            enemies: self.enemies,
            won: self.won,
            item: self.item,
            opened: self.opened,
            count: self.count,
            bought: self.bought,
            before_hp: self.before_hp,
            after_hp: self.after_hp,
            used: self.used,
            member: self.member,
            from_level: self.from_level,
            to_level: self.to_level,
            from: self.from,
            skipped: self.skipped,
            battles: self.battles,
            state: self.state,
            extra: self.extra,
            field_order: Some(self.field_order),
        })
    }
}

impl<'de> Deserialize<'de> for RunEvent {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct RunEventVisitor;

        impl<'de> Visitor<'de> for RunEventVisitor {
            type Value = RunEvent;

            fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                formatter.write_str("a structured run log event object")
            }

            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut builder = RunEventBuilder::default();
                while let Some(key) = map.next_key::<String>()? {
                    builder.apply_entry(key, &mut map)?;
                }
                builder.finish()
            }
        }

        deserializer.deserialize_map(RunEventVisitor)
    }
}

/// The structured log for one game; one file per game below [`run_dir`].
pub fn run_file(game: &str, env: &Env) -> PathBuf {
    run_dir(env).join(format!("run-{game}.jsonl"))
}

/// Formats an [`OffsetDateTime`] identically to JavaScript's `Date.prototype.toISOString()`
/// (UTC, always 3-digit milliseconds, trailing `Z`).
pub fn format_iso_millis(dt: OffsetDateTime) -> String {
    let utc = dt.to_offset(UtcOffset::UTC);
    let year = utc.year();
    let month = u8::from(utc.month());
    let day = utc.day();
    let hour = utc.hour();
    let minute = utc.minute();
    let second = utc.second();
    let millis = utc.millisecond();
    if (0..=9999).contains(&year) {
        format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{millis:03}Z")
    } else if year < 0 {
        format!(
            "-{:06}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{millis:03}Z",
            year.unsigned_abs()
        )
    } else {
        format!("+{year:06}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{millis:03}Z")
    }
}

static RUN_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Short, sortable, and unique within a process: `20261112T131415-3f2a`.
fn new_run_id(now: OffsetDateTime) -> String {
    let counter = RUN_COUNTER.fetch_add(1, Ordering::Relaxed) + 1;
    format_run_id(now, counter)
}

fn format_run_id(now: OffsetDateTime, counter: u64) -> String {
    let iso = format_iso_millis(now);
    let compact: String = iso.chars().filter(|&ch| ch != '-' && ch != ':').collect();
    let stamp = match compact.rfind('.') {
        Some(dot) if compact.ends_with('Z') => format!("{}Z", &compact[..dot]),
        _ => compact,
    };
    let prefix: String = stamp.chars().take(15).collect();
    let suffix = 0x1000_u128 + ((u128::from(counter) * 2_654_435_761_u128) % 0xf000_u128);
    format!("{prefix}-{suffix:x}")
}

fn is_optional_number(value: Option<&Value>) -> bool {
    matches!(value, None | Some(Value::Null) | Some(Value::Number(_)))
}

fn is_cell(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) => true,
        Some(Value::Array(items)) => {
            items.len() == 2 && items[0].is_number() && items[1].is_number()
        }
        _ => false,
    }
}

/// Accept only a full line: a broken append must not be counted as a real event.
pub fn is_run_event(value: &Value) -> bool {
    let Some(event) = value.as_object() else {
        return false;
    };
    let Some(at) = event.get("at") else {
        return false;
    };
    let Some(run) = event.get("run") else {
        return false;
    };
    let Some(event_type) = event.get("type").and_then(Value::as_str) else {
        return false;
    };
    at.is_string()
        && run.is_string()
        && matches!(
            event.get("agpRun"),
            None | Some(Value::Null) | Some(Value::String(_))
        )
        && RunEventType::parse(event_type).is_some()
        && is_optional_number(event.get("chapter"))
        && is_optional_number(event.get("segment"))
        && is_optional_number(event.get("station"))
        && matches!(
            event.get("section"),
            None | Some(Value::Null) | Some(Value::String(_))
        )
        && is_cell(event.get("cell"))
}

/// Clock callback used by [`RunLogger`] to timestamp events and generate run IDs.
pub type NowFn = Box<dyn Fn() -> OffsetDateTime + Send + Sync>;

/// Warning callback invoked at most once when [`RunLogger`] cannot serialize or append a line.
pub type WarnFn = Box<dyn Fn(&str) + Send + Sync>;

/// Options for constructing a [`RunLogger`].
pub struct RunLoggerOptions {
    pub game: String,
    /// JSONL path; `None` uses [`run_file`].
    pub file: Option<PathBuf>,
    /// Environment used when `file` is `None`; defaults to [`Env::process`].
    pub env: Option<Env>,
    /// Fixed per logger so an execution/resume has one id; generated when `None`.
    pub run: Option<String>,
    pub chapter: Option<i64>,
    pub segment: Option<i64>,
    pub section: Option<String>,
    pub now: Option<NowFn>,
    pub warn: Option<WarnFn>,
}

impl RunLoggerOptions {
    /// Creates options for `game` with all optional fields defaulted.
    pub fn new(game: impl Into<String>) -> Self {
        Self {
            game: game.into(),
            file: None,
            env: None,
            run: None,
            chapter: None,
            segment: None,
            section: None,
            now: None,
            warn: None,
        }
    }
}

/// What the executors see: the logger fills `at`/`run` and any default context.
pub trait RunLogSink: Send + Sync {
    fn record(&self, event: RunEventInput);
}

struct LoggerContext {
    agp_run: Option<String>,
    chapter: Option<i64>,
    segment: Option<i64>,
    section: Option<String>,
}

struct QueueState {
    lines: VecDeque<String>,
    draining: bool,
}

struct IoState {
    ready: bool,
}

struct LoggerInner {
    game: String,
    file: PathBuf,
    run: String,
    context: Mutex<LoggerContext>,
    now: NowFn,
    warn: Option<WarnFn>,
    warned: Mutex<bool>,
    queue: Mutex<QueueState>,
    io: AsyncMutex<IoState>,
}

impl LoggerInner {
    fn warn_once(&self, message: &str) {
        let mut warned = self
            .warned
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if *warned {
            return;
        }
        *warned = true;
        drop(warned);
        if let Some(callback) = &self.warn {
            callback(message);
        }
    }
}

/// Ordered asynchronous JSONL writer for one chapter execution run.
#[derive(Clone)]
pub struct RunLogger {
    inner: Arc<LoggerInner>,
}

impl RunLogger {
    /// Creates a new [`RunLogger`], generating a run ID via `now` if none was supplied.
    pub fn new(options: RunLoggerOptions) -> Self {
        let file = options.file.unwrap_or_else(|| {
            let env = options.env.unwrap_or_else(Env::process);
            run_file(&options.game, &env)
        });
        let now: NowFn = options
            .now
            .unwrap_or_else(|| Box::new(OffsetDateTime::now_utc));
        let run = options.run.unwrap_or_else(|| new_run_id(now()));
        Self {
            inner: Arc::new(LoggerInner {
                game: options.game,
                file,
                run,
                context: Mutex::new(LoggerContext {
                    agp_run: None,
                    chapter: options.chapter,
                    segment: options.segment,
                    section: options.section,
                }),
                now,
                warn: options.warn,
                warned: Mutex::new(false),
                queue: Mutex::new(QueueState {
                    lines: VecDeque::new(),
                    draining: false,
                }),
                io: AsyncMutex::new(IoState { ready: false }),
            }),
        }
    }

    pub fn game(&self) -> &str {
        &self.inner.game
    }

    pub fn file(&self) -> &Path {
        &self.inner.file
    }

    pub fn run(&self) -> &str {
        &self.inner.run
    }

    /// Attaches an AGP session run ID (`agpRun`) to every line written by this logger.
    pub fn with_agp_run(self, agp_run: Option<String>) -> Self {
        self.set_agp_run(agp_run);
        self
    }

    pub fn agp_run(&self) -> Option<String> {
        self.inner
            .context
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .agp_run
            .clone()
    }

    pub fn set_agp_run(&self, agp_run: Option<String>) {
        let normalized = agp_run.filter(|value| !value.trim().is_empty());
        self.inner
            .context
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .agp_run = normalized;
    }

    pub fn chapter(&self) -> Option<i64> {
        self.inner
            .context
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .chapter
    }

    pub fn set_chapter(&self, chapter: Option<i64>) {
        self.inner
            .context
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .chapter = chapter;
    }

    pub fn segment(&self) -> Option<i64> {
        self.inner
            .context
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .segment
    }

    pub fn set_segment(&self, segment: Option<i64>) {
        self.inner
            .context
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .segment = segment;
    }

    pub fn section(&self) -> Option<String> {
        self.inner
            .context
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .section
            .clone()
    }

    pub fn set_section(&self, section: Option<String>) {
        self.inner
            .context
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .section = section;
    }

    /// Serializes `input` with the logger's timestamp, run ID, and default context, and enqueues
    /// an ordered append to the JSONL file.
    pub fn record(&self, input: RunEventInput) {
        let (agp_run, chapter, segment, section) = {
            let ctx = self
                .inner
                .context
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            (
                ctx.agp_run.clone(),
                ctx.chapter,
                ctx.segment,
                ctx.section.clone(),
            )
        };
        let mut event = RunEvent::from_input(
            format_iso_millis((self.inner.now)()),
            self.inner.run.clone(),
            chapter,
            segment,
            section,
            input,
        );
        event.agp_run = agp_run;
        let mut line = match serde_json::to_string(&event) {
            Ok(serialized) => serialized,
            Err(error) => {
                self.inner.warn_once(&format!(
                    "写不了执行日志 {}:{error}",
                    self.inner.file.display()
                ));
                return;
            }
        };
        line.push('\n');

        let handle = tokio::runtime::Handle::try_current().ok();
        let should_spawn = {
            let mut queue = self
                .inner
                .queue
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            queue.lines.push_back(line);
            if handle.is_some() && !queue.draining {
                queue.draining = true;
                true
            } else {
                false
            }
        };
        if should_spawn && let Some(handle) = handle {
            let inner = Arc::clone(&self.inner);
            handle.spawn(async move {
                drain_pending(&inner).await;
            });
        }
    }

    /// Waits for all queued appends to finish writing; executors call this before returning.
    pub async fn flush(&self) {
        drain_pending(&self.inner).await;
    }
}

impl RunLogSink for RunLogger {
    fn record(&self, event: RunEventInput) {
        RunLogger::record(self, event);
    }
}

async fn drain_pending(inner: &LoggerInner) {
    let mut io_state = inner.io.lock().await;
    loop {
        let next = {
            let mut queue = inner
                .queue
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            match queue.lines.pop_front() {
                Some(line) => Some(line),
                None => {
                    queue.draining = false;
                    None
                }
            }
        };
        let Some(line) = next else {
            break;
        };
        if let Err(error) = append_line(&inner.file, &mut io_state.ready, &line).await {
            // Let the next append retry the directory; one warning still covers this run.
            io_state.ready = false;
            inner.warn_once(&format!("写不了执行日志 {}:{error}", inner.file.display()));
        }
    }
}

async fn append_line(path: &Path, ready: &mut bool, line: &str) -> std::io::Result<()> {
    if !*ready {
        if let Some(parent) = path.parent()
            && !parent.as_os_str().is_empty()
        {
            fs::create_dir_all(parent).await?;
        }
        *ready = true;
    }
    let mut file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .await?;
    file.write_all(line.as_bytes()).await?;
    file.flush().await?;
    Ok(())
}

/// Errors returned when reading a structured run log file.
#[derive(Debug, Error)]
pub enum RunLogError {
    #[error("读不了执行日志 {}:{source}", path.display())]
    Read {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
}

/// Splits text on `\r\n`, `\r`, or `\n`, matching JavaScript `body.split(/\r\n|\r|\n/)`.
fn split_log_lines(body: &str) -> Vec<&str> {
    let mut lines = Vec::new();
    let bytes = body.as_bytes();
    let mut start = 0;
    let mut index = 0;
    while index < bytes.len() {
        match bytes[index] {
            b'\r' => {
                lines.push(&body[start..index]);
                if bytes.get(index + 1) == Some(&b'\n') {
                    index += 2;
                } else {
                    index += 1;
                }
                start = index;
            }
            b'\n' => {
                lines.push(&body[start..index]);
                index += 1;
                start = index;
            }
            _ => index += 1,
        }
    }
    lines.push(&body[start..]);
    lines
}

/// Reads every valid line; a missing file is an empty log, a broken line is skipped.
pub async fn read_run_events(file: impl AsRef<Path>) -> Result<Vec<RunEvent>, RunLogError> {
    let path = file.as_ref();
    let body = match fs::read_to_string(path).await {
        Ok(content) => content,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => {
            return Err(RunLogError::Read {
                path: path.to_path_buf(),
                source: error,
            });
        }
    };
    let mut events = Vec::new();
    for line in split_log_lines(&body) {
        if line.trim().is_empty() {
            continue;
        }
        if let Ok(parsed) = serde_json::from_str::<RunEvent>(line) {
            events.push(parsed);
        }
        // A crash mid-write leaves at most one broken line; skip it like the activity log.
    }
    Ok(events)
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::{Arc, Mutex};

    use ffpr_data::shared::Env;
    use serde_json::{Value, json};
    use time::{Date, Month, OffsetDateTime, PrimitiveDateTime, Time};

    use super::{
        RUN_EVENT_TYPES, RunEvent, RunEventInput, RunEventType, RunLogger, RunLoggerOptions,
        RunStationResult, format_iso_millis, format_run_id, is_run_event, read_run_events,
        run_file,
    };

    static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new(label: &str) -> Self {
            let id = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "ffpr-runner-log-{label}-{}-{id}",
                std::process::id()
            ));
            std::fs::create_dir_all(&path).expect("create temp test directory");
            Self { path }
        }

        fn path(&self) -> &Path {
            &self.path
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.path);
        }
    }

    fn utc_dt(
        year: i32,
        month: Month,
        day: u8,
        hour: u8,
        minute: u8,
        second: u8,
        millis: u16,
    ) -> OffsetDateTime {
        let date = Date::from_calendar_date(year, month, day).expect("valid calendar date");
        let time = Time::from_hms_milli(hour, minute, second, millis).expect("valid time");
        PrimitiveDateTime::new(date, time).assume_utc()
    }

    #[test]
    fn run_file_lives_under_shared_paths_run_dir() {
        let env = Env::from_pairs([("FFPR_DEPS", "/tmp/ffpr-test-deps")]);
        assert_eq!(
            run_file("ff5", &env),
            PathBuf::from("/tmp/ffpr-test-deps")
                .join("run")
                .join("run-ff5.jsonl")
        );
    }

    #[test]
    fn iso_timestamp_and_run_id_match_typescript_format() {
        let dt = utc_dt(2026, Month::December, 14, 15, 53, 35, 562);
        assert_eq!(format_iso_millis(dt), "2026-12-14T15:53:35.562Z");
        assert_eq!(format_run_id(dt, 1), "20261214T155335-b9b1");

        let zero_ms = utc_dt(2026, Month::January, 1, 0, 0, 0, 0);
        assert_eq!(format_iso_millis(zero_ms), "2026-01-01T00:00:00.000Z");
    }

    #[tokio::test]
    async fn run_log_fills_at_run_chapter_segment_section_and_station_on_every_line() {
        let directory = TempDir::new("writer");
        let file = directory.path().join("run-ff5.jsonl");
        let run_log = RunLogger::new(RunLoggerOptions {
            file: Some(file.clone()),
            run: Some("r1".to_owned()),
            chapter: Some(2),
            segment: Some(1),
            section: Some("第二节".to_owned()),
            ..RunLoggerOptions::new("ff5")
        });
        run_log.record(RunEventInput {
            station: Some(0),
            action: Some("move".to_owned()),
            to: Some("10:2,2".to_owned()),
            attempt: Some(1),
            ..RunEventInput::new(RunEventType::StationStart)
        });
        run_log.record(RunEventInput {
            reason: Some("测试".to_owned()),
            ..RunEventInput::new(RunEventType::Warn)
        });
        run_log.flush().await;

        let raw = tokio::fs::read_to_string(&file)
            .await
            .expect("log file should exist");
        let lines: Vec<&str> = raw.trim().split('\n').collect();
        assert_eq!(lines.len(), 2);
        for line in &lines {
            let parsed: Value = serde_json::from_str(line).expect("line must be valid JSON");
            let event = parsed.as_object().expect("line must be a JSON object");
            assert!(event.get("at").and_then(Value::as_str).is_some());
            assert_eq!(event.get("run"), Some(&json!("r1")));
            assert_eq!(event.get("chapter"), Some(&json!(2)));
            assert_eq!(event.get("segment"), Some(&json!(1)));
            assert_eq!(event.get("section"), Some(&json!("第二节")));
            assert!(event.contains_key("station"));
        }

        let events = read_run_events(&file)
            .await
            .expect("reading written log must succeed");
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].station, Some(0));
        assert_eq!(events[1].station, None);
    }

    #[tokio::test]
    async fn failed_write_costs_one_warning_not_one_per_event() {
        let directory = TempDir::new("warn");
        // A directory cannot be appended to; the writer must keep running and warn once.
        let file = directory.path().join("not-a-file");
        tokio::fs::create_dir(&file)
            .await
            .expect("create blocking directory");
        let warnings: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&warnings);
        let run_log = RunLogger::new(RunLoggerOptions {
            file: Some(file),
            run: Some("r1".to_owned()),
            warn: Some(Box::new(move |message| {
                sink.lock().expect("lock warnings").push(message.to_owned());
            })),
            ..RunLoggerOptions::new("ff5")
        });
        run_log.record(RunEventInput {
            reason: Some("一".to_owned()),
            ..RunEventInput::new(RunEventType::Warn)
        });
        run_log.record(RunEventInput {
            reason: Some("二".to_owned()),
            ..RunEventInput::new(RunEventType::Warn)
        });
        run_log.flush().await;

        let captured = warnings.lock().expect("lock warnings");
        assert_eq!(captured.len(), 1);
        assert!(
            captured[0].contains("写不了执行日志"),
            "unexpected warning: {}",
            captured[0]
        );
    }

    #[tokio::test]
    async fn missing_log_reads_as_empty_and_broken_lines_are_skipped() {
        let directory = TempDir::new("read");
        let missing = read_run_events(directory.path().join("missing.jsonl"))
            .await
            .expect("missing log must return empty");
        assert!(missing.is_empty());

        let file = directory.path().join("run-ff5.jsonl");
        let content = [
            serde_json::to_string(&json!({
                "at": "2026-01-01T00:00:00.000Z",
                "run": "r1",
                "type": "run.start"
            }))
            .expect("serialize line 1"),
            "{ broken".to_owned(),
            serde_json::to_string(&json!({
                "at": "2026-01-01T00:00:00.000Z",
                "run": "r1",
                "type": "not-an-event"
            }))
            .expect("serialize line 3"),
            serde_json::to_string(&json!({
                "at": "2026-01-01T00:00:01.000Z",
                "run": "r1",
                "chapter": 2,
                "segment": 0,
                "section": "第一节",
                "station": null,
                "type": "run.end"
            }))
            .expect("serialize line 4"),
            String::new(),
        ]
        .join("\n");
        tokio::fs::write(&file, content)
            .await
            .expect("write test log");

        let events = read_run_events(&file)
            .await
            .expect("read valid and broken lines");
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].event_type, RunEventType::RunStart);
        assert_eq!(events[1].event_type, RunEventType::RunEnd);
    }

    #[tokio::test]
    async fn unreadable_path_returns_chinese_error_message() {
        let directory = TempDir::new("read-err");
        let err = read_run_events(directory.path())
            .await
            .expect_err("reading a directory as a log must fail");
        assert!(
            err.to_string().contains("读不了执行日志"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn is_run_event_validates_required_and_optional_context_fields() {
        assert!(!is_run_event(&json!(null)));
        assert!(!is_run_event(&json!([])));
        assert!(!is_run_event(&json!({
            "at": "2026-01-01T00:00:00.000Z",
            "run": "r1",
            "type": "not-an-event"
        })));
        assert!(is_run_event(&json!({
            "at": "2026-11-24T00:00:00.000Z",
            "run": "r1",
            "chapter": 1,
            "segment": 0,
            "section": "测试段",
            "station": 0,
            "type": "presettle",
            "kind": "dialog",
            "map": 10,
            "cell": [14, 11]
        })));
        assert!(is_run_event(&json!({
            "at": "2026-01-01T00:00:00.000Z",
            "run": "r1",
            "type": "run.start"
        })));
        assert!(!is_run_event(&json!({
            "at": "2026-01-01T00:00:00.000Z",
            "run": "r1",
            "type": "run.start",
            "chapter": "bad"
        })));
        assert!(!is_run_event(&json!({
            "at": "2026-01-01T00:00:00.000Z",
            "run": "r1",
            "type": "run.start",
            "section": 42
        })));
        assert!(!is_run_event(&json!({
            "at": "2026-01-01T00:00:00.000Z",
            "run": "r1",
            "type": "run.start",
            "cell": [1]
        })));
        assert!(!is_run_event(&json!({
            "at": "2026-01-01T00:00:00.000Z",
            "run": "r1",
            "type": "run.start",
            "cell": [1, "2"]
        })));
        assert_eq!(RUN_EVENT_TYPES.len(), 17);
    }

    #[tokio::test]
    async fn serialized_new_events_match_ts_key_order_nullability_and_js_numbers() {
        let directory = TempDir::new("format");
        let file = directory.path().join("run-ff5.jsonl");
        let fixed_time = utc_dt(2026, Month::December, 14, 15, 53, 35, 562);
        let run_log = RunLogger::new(RunLoggerOptions {
            file: Some(file.clone()),
            run: Some("20261214T155335-b9b1".to_owned()),
            chapter: Some(1),
            segment: Some(9),
            section: Some("风之神殿·３层与巨翼猛禽".to_owned()),
            now: Some(Box::new(move || fixed_time)),
            ..RunLoggerOptions::new("ff5")
        });

        run_log.record(RunEventInput {
            station: Some(8),
            status: Some("done".to_owned()),
            result: Some(RunStationResult::Done),
            action: Some("grind".to_owned()),
            to: Some("map:205".to_owned()),
            map: Some(Some(205)),
            cell: Some(None),
            evidence: Some(vec!["证据一".to_owned()]),
            note: Some("完成".to_owned()),
            ms: Some(Some(1200.0)),
            ..RunEventInput::new(RunEventType::StationEnd)
        });
        run_log.record(RunEventInput {
            station: Some(8),
            kind: Some("normal".to_owned()),
            enemies: Some(vec!["黑哥布林".to_owned()]),
            won: Some(true),
            ms: Some(Some(27942.80991399999)),
            note: Some("胜利".to_owned()),
            map: Some(Some(203)),
            ..RunEventInput::new(RunEventType::Battle)
        });
        run_log.flush().await;

        let body = tokio::fs::read_to_string(&file)
            .await
            .expect("read formatted log");
        let lines: Vec<&str> = body.lines().collect();
        assert_eq!(lines.len(), 2);
        assert_eq!(
            lines[0],
            concat!(
                r#"{"at":"2026-12-14T15:53:35.562Z","run":"20261214T155335-b9b1","#,
                r#""chapter":1,"segment":9,"section":"风之神殿·３层与巨翼猛禽","station":8,"#,
                r#""type":"station.end","status":"done","result":"done","do":"grind","#,
                r#""to":"map:205","map":205,"cell":null,"evidence":["证据一"],"#,
                r#""note":"完成","ms":1200}"#,
            )
        );
        assert_eq!(
            lines[1],
            concat!(
                r#"{"at":"2026-12-14T15:53:35.562Z","run":"20261214T155335-b9b1","#,
                r#""chapter":1,"segment":9,"section":"风之神殿·３层与巨翼猛禽","station":8,"#,
                r#""type":"battle","kind":"normal","enemies":["黑哥布林"],"won":true,"#,
                r#""ms":27942.80991399999,"note":"胜利","map":203}"#,
            )
        );
    }

    #[tokio::test]
    async fn real_live_run_log_round_trips_byte_for_byte() {
        // A development copy of a real ch1 live run log; `.deps/` is local only.
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.deps/run/run-ff5.jsonl");
        let path = path.as_path();
        if !path.is_file() {
            eprintln!(
                "skipping real run log round-trip test: {} not present",
                path.display()
            );
            return;
        }
        let body = tokio::fs::read_to_string(path)
            .await
            .expect("read live run-ff5.jsonl");
        let raw_lines: Vec<&str> = body
            .lines()
            .filter(|line| !line.trim().is_empty())
            .collect();
        assert!(!raw_lines.is_empty(), "live run log must not be empty");

        let events = read_run_events(path)
            .await
            .expect("parse live run-ff5.jsonl");
        assert_eq!(events.len(), raw_lines.len());

        for (index, (raw_line, event)) in raw_lines.iter().zip(events.iter()).enumerate() {
            let value: Value = serde_json::from_str(raw_line).expect("line must be valid JSON");
            assert!(
                is_run_event(&value),
                "line {} must pass is_run_event",
                index + 1
            );
            let round_tripped = serde_json::to_string(event).expect("serialize RunEvent");
            assert_eq!(
                round_tripped,
                *raw_line,
                "line {} differed after parse + serialize",
                index + 1
            );

            // Also verify that clearing the stored deserialized field order still reproduces the
            // exact same bytes using the per-type default TS field order.
            let mut without_order = event.clone();
            without_order.field_order = None;
            let default_order_line =
                serde_json::to_string(&without_order).expect("serialize with default order");
            assert_eq!(
                default_order_line,
                *raw_line,
                "line {} differed under default per-type field order",
                index + 1
            );
        }
    }

    #[test]
    fn ms_numbers_follow_js_formatting_and_to_value_succeeds() {
        let cases = [
            (-0.0_f64, "0"),
            (0.0_f64, "0"),
            (1200.0_f64, "1200"),
            (1e-5_f64, "0.00001"),
            (1e-6_f64, "0.000001"),
            (1e-7_f64, "1e-7"),
            (1e20_f64, "100000000000000000000"),
            (1e21_f64, "1e+21"),
            (f64::NAN, "null"),
            (f64::INFINITY, "null"),
        ];
        for (ms, expected_literal) in cases {
            let event = RunEvent::from_input(
                "2026-01-01T00:00:00.000Z".to_owned(),
                "r1".to_owned(),
                Some(1),
                Some(0),
                None,
                RunEventInput {
                    ms: Some(Some(ms)),
                    ..RunEventInput::new(RunEventType::RunEnd)
                },
            );
            let encoded = serde_json::to_string(&event).expect("serialize event with ms");
            let expected_suffix = format!(r#","ms":{expected_literal}}}"#);
            assert!(
                encoded.ends_with(&expected_suffix),
                "ms={ms} encoded as {encoded}, expected suffix {expected_suffix}"
            );
            let as_value = serde_json::to_value(&event).expect("to_value must succeed");
            assert!(is_run_event(&as_value));
        }
    }

    #[tokio::test]
    async fn handles_crlf_cr_extra_fields_nested_dirs_and_context_updates() {
        let directory = TempDir::new("extras");
        let file = directory.path().join("nested").join("run-ff5.jsonl");
        let fixed_time = utc_dt(2026, Month::November, 12, 13, 14, 15, 0);
        let logger = RunLogger::new(RunLoggerOptions {
            file: Some(file.clone()),
            chapter: Some(1),
            now: Some(Box::new(move || fixed_time)),
            ..RunLoggerOptions::new("ff5")
        });
        assert!(
            logger.run().starts_with("20261112T131415-"),
            "unexpected generated run id: {}",
            logger.run()
        );
        logger.set_segment(Some(2));
        logger.set_section(Some("更新段".to_owned()));
        logger.record(RunEventInput {
            note: Some("第一条".to_owned()),
            ..RunEventInput::new(RunEventType::SegmentStart)
        });
        logger.flush().await;

        let written = read_run_events(&file).await.expect("read nested file");
        assert_eq!(written.len(), 1);
        assert_eq!(written[0].chapter, Some(1));
        assert_eq!(written[0].segment, Some(2));
        assert_eq!(written[0].section.as_deref(), Some("更新段"));

        let legacy_file = directory.path().join("legacy.jsonl");
        let line1 = r#"{"at":"2026-01-01T00:00:00.000Z","run":"r1","type":"warn","custom":42,"note":"旧格式"}"#;
        let line2 = r#"{"at":"2026-01-01T00:00:01.000Z","run":"r1","type":"run.end"}"#;
        tokio::fs::write(&legacy_file, format!("{line1}\r\n{line2}\r"))
            .await
            .expect("write legacy file");
        let legacy = read_run_events(&legacy_file)
            .await
            .expect("read legacy file");
        assert_eq!(legacy.len(), 2);
        assert_eq!(legacy[0].extra().get("custom"), Some(&json!(42)));
        assert_eq!(
            serde_json::to_string(&legacy[0]).expect("re-serialize line1"),
            line1
        );
        assert_eq!(
            serde_json::to_string(&legacy[1]).expect("re-serialize line2"),
            line2
        );
    }

    #[tokio::test]
    async fn agp_run_follows_run_when_present_and_is_omitted_when_absent() {
        let directory = TempDir::new("agp-run");
        let with_id_file = directory.path().join("with-agp.jsonl");
        let fixed_time = utc_dt(2026, Month::December, 16, 12, 0, 0, 0);
        let logger = RunLogger::new(RunLoggerOptions {
            file: Some(with_id_file.clone()),
            run: Some("r1".to_owned()),
            chapter: Some(1),
            now: Some(Box::new(move || fixed_time)),
            ..RunLoggerOptions::new("ff5")
        })
        .with_agp_run(Some("agp-run-42".to_owned()));

        logger.record(RunEventInput {
            note: Some("开始".to_owned()),
            ..RunEventInput::new(RunEventType::RunStart)
        });
        logger.record(RunEventInput {
            status: Some("done".to_owned()),
            ..RunEventInput::new(RunEventType::RunEnd)
        });
        logger.flush().await;

        let body = tokio::fs::read_to_string(&with_id_file)
            .await
            .expect("read with-agp log");
        let lines: Vec<&str> = body.lines().collect();
        assert_eq!(lines.len(), 2);
        for line in &lines {
            assert!(
                line.starts_with(
                    r#"{"at":"2026-12-16T12:00:00.000Z","run":"r1","agpRun":"agp-run-42","chapter":1,"#
                ),
                "unexpected agpRun placement: {line}"
            );
            let parsed: Value = serde_json::from_str(line).expect("valid json");
            assert!(is_run_event(&parsed));
        }
        let events = read_run_events(&with_id_file).await.expect("parse events");
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].agp_run.as_deref(), Some("agp-run-42"));
        assert_eq!(events[1].agp_run.as_deref(), Some("agp-run-42"));

        let without_id_file = directory.path().join("without-agp.jsonl");
        let cli_logger = RunLogger::new(RunLoggerOptions {
            file: Some(without_id_file.clone()),
            run: Some("r2".to_owned()),
            chapter: Some(1),
            now: Some(Box::new(move || fixed_time)),
            ..RunLoggerOptions::new("ff5")
        });
        cli_logger.record(RunEventInput::new(RunEventType::RunStart));
        cli_logger.flush().await;

        let cli_body = tokio::fs::read_to_string(&without_id_file)
            .await
            .expect("read cli log");
        assert!(!cli_body.contains("agpRun"), "{cli_body}");
        let cli_events = read_run_events(&without_id_file)
            .await
            .expect("parse cli events");
        assert_eq!(cli_events[0].agp_run, None);
    }

    #[tokio::test]
    async fn failure_state_serializes_and_round_trips_on_blocked_and_station_end() {
        let directory = TempDir::new("failure-state");
        let file = directory.path().join("run-ff5.jsonl");
        let fixed_time = utc_dt(2026, Month::December, 16, 12, 0, 0, 0);
        let logger = RunLogger::new(RunLoggerOptions {
            file: Some(file.clone()),
            run: Some("r1".to_owned()),
            chapter: Some(1),
            now: Some(Box::new(move || fixed_time)),
            ..RunLoggerOptions::new("ff5")
        });
        let snapshot = super::FailureGameState {
            screen: Some("battle".to_owned()),
            map: Some(super::FailureMapState {
                id: Some(101),
                cell: Some([12, 8]),
                facing: Some("Right".to_owned()),
            }),
            dialog: None,
            battle: Some(super::FailureBattleState {
                enemies: vec![super::FailureBattleEnemy {
                    name: "哥布林".to_owned(),
                    hp: Some(15),
                    max_hp: Some(20),
                }],
                actor: Some("巴兹".to_owned()),
                turn_order: vec!["巴兹".to_owned(), "蕾娜".to_owned()],
            }),
            party: Some(vec![super::FailurePartyMember {
                name: "巴兹".to_owned(),
                level: Some(3),
                hp: Some(45),
                max_hp: Some(50),
                mp: Some(10),
                max_mp: Some(10),
                status: vec!["毒".to_owned()],
            }]),
            gil: Some(250),
            items: Some(vec![super::FailureItem {
                name: "恢复剂".to_owned(),
                count: Some(4),
                important: None,
            }]),
            recent_inputs: Some(vec![super::RecentInputRecord {
                key: "Enter".to_owned(),
                at: "2026-12-16T11:59:59.500Z".to_owned(),
            }]),
            error: None,
        };
        logger.record(RunEventInput {
            segment: Some(0),
            station: Some(1),
            status: Some("failed".to_owned()),
            result: Some(RunStationResult::Failed),
            state: Some(snapshot.clone()),
            ..RunEventInput::new(RunEventType::StationEnd)
        });
        logger.flush().await;

        let events = read_run_events(&file).await.expect("parse failure state");
        assert_eq!(events.len(), 1);
        assert_eq!(events[0].state, Some(snapshot));
    }
}
