//! Convert a v1 chapter plan (walkthrough sites written as `map:x,y`) into chapter plan v2, whose
//! station targets are game-data references (docs/migration-plan.md §2 principle 4 and §4 chapter
//! plan). Only a uniquely resolved object becomes a station; a missing object, an ambiguous cell
//! or a wall is reported in Chinese with the original site and the candidates instead of
//! guessing. Rules tables are checked with `skills/battle/rules`; growth, skipped entries and
//! fallback settings are carried over with their free-form maps and names turned into references.
//!
//! Corresponds to `src/runner/plan/convert.ts` (`docs/rust-plan.md` §2).

use std::sync::OnceLock;

use ffpr_data::export::{ItemKind, MapExit, Marker};
use ffpr_data::query::{
    GameData, GameItemDetails, GameMap, LocatedPoint, MapChest, MapEvent, MapHiddenItem, MapNpc,
    MonsterRow, ShopClerk, ShopDetails, items_named, map_by_id, monsters_by_book_id, objects_at,
};
use ffpr_data::shared::format_js_number;
use ffpr_data::{MapRegionOptions, OPEN, build_map_region};
use ffpr_skills::battle::rules::{Strategy, from_legacy, parse_strategy};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::types::{
    BossReference, ChapterBossLostFallback, ChapterFallback, ChapterGrowthTarget, ChapterPlan,
    ChapterSkipped, ChestReference, EventReference, GrindUntil, HiddenItemReference, MapReference,
    NpcReference, PlanBattle, PlanBoss, PlanChoose, PlanDroppedStation, PlanEquipMode, PlanPrep,
    PlanPrepJob, PlanPrepPurchase, PlanPrepRow, PlanPurchase, PlanRowMode, PlanStation,
    PlanStationAction, PlanStationBook, PlanTurnBack, PlanTurnBackThen, RestorePointReference,
    SavePointReference, SegmentPlan, ShopReference, StationTarget,
};
use super::validate::is_station_target;

/// Maximum JavaScript safe integer (`2^53 - 1`), matching `Number.isSafeInteger` in TS.
const MAX_SAFE_INTEGER: f64 = 9_007_199_254_740_991.0;

/// Maximum number of candidates listed before collapsing to `等 N 个`.
const MAX_CANDIDATES: usize = 12;

/// Category of a conversion issue (`ConversionIssue["kind"]` in TypeScript).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ConversionIssueKind {
    Invalid,
    UnknownAction,
    MapMissing,
    Wall,
    NotFound,
    Ambiguous,
    Unsupported,
    Rules,
    Boss,
    Skipped,
}

impl ConversionIssueKind {
    /// Wire string for this issue kind.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Invalid => "invalid",
            Self::UnknownAction => "unknown-action",
            Self::MapMissing => "map-missing",
            Self::Wall => "wall",
            Self::NotFound => "not-found",
            Self::Ambiguous => "ambiguous",
            Self::Unsupported => "unsupported",
            Self::Rules => "rules",
            Self::Boss => "boss",
            Self::Skipped => "skipped",
        }
    }
}

/// All conversion issue kinds in TS declaration order.
pub const CONVERSION_ISSUE_KINDS: [ConversionIssueKind; 10] = [
    ConversionIssueKind::Invalid,
    ConversionIssueKind::UnknownAction,
    ConversionIssueKind::MapMissing,
    ConversionIssueKind::Wall,
    ConversionIssueKind::NotFound,
    ConversionIssueKind::Ambiguous,
    ConversionIssueKind::Unsupported,
    ConversionIssueKind::Rules,
    ConversionIssueKind::Boss,
    ConversionIssueKind::Skipped,
];

/// Chinese display label for a conversion issue kind (`CONVERSION_ISSUE_LABELS` in TS).
pub const fn conversion_issue_label(kind: ConversionIssueKind) -> &'static str {
    match kind {
        ConversionIssueKind::Invalid => "旧站格式读不懂",
        ConversionIssueKind::UnknownAction => "不认识的动作",
        ConversionIssueKind::MapMissing => "地图不存在",
        ConversionIssueKind::Wall => "格子是墙",
        ConversionIssueKind::NotFound => "找不到对象",
        ConversionIssueKind::Ambiguous => "候选不唯一",
        ConversionIssueKind::Unsupported => "v2 无法表示",
        ConversionIssueKind::Rules => "规则表解析失败",
        ConversionIssueKind::Boss => "首领表对不上",
        ConversionIssueKind::Skipped => "跳过项对不上",
    }
}

/// One problem found while converting a v1 chapter plan.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConversionIssue {
    pub kind: ConversionIssueKind,
    /// Zero-based segment index, or `None` (`null`) for a chapter-level issue.
    pub segment: Option<i64>,
    /// Zero-based station index in the v1 plan, or `None` (`null`) for segment/chapter issues.
    pub station: Option<i64>,
    pub section: Option<String>,
    pub action: Option<String>,
    pub to: Option<String>,
    /// Chinese: what the old plan wrote, why it cannot convert, and what was looked for.
    pub reason: String,
    pub candidates: Vec<String>,
}

/// Per-segment conversion counts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SegmentConversionStats {
    pub index: i64,
    pub section: String,
    pub stations: i64,
    pub converted: i64,
    pub issues: i64,
}

/// Issue counts by kind, in the exact key order of `emptyCounts()` in TypeScript.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct ConversionIssueCounts {
    pub invalid: i64,
    #[serde(rename = "unknown-action")]
    pub unknown_action: i64,
    #[serde(rename = "map-missing")]
    pub map_missing: i64,
    pub wall: i64,
    #[serde(rename = "not-found")]
    pub not_found: i64,
    pub ambiguous: i64,
    pub unsupported: i64,
    pub rules: i64,
    pub boss: i64,
    pub skipped: i64,
}

impl ConversionIssueCounts {
    fn increment(&mut self, kind: ConversionIssueKind) {
        match kind {
            ConversionIssueKind::Invalid => self.invalid += 1,
            ConversionIssueKind::UnknownAction => self.unknown_action += 1,
            ConversionIssueKind::MapMissing => self.map_missing += 1,
            ConversionIssueKind::Wall => self.wall += 1,
            ConversionIssueKind::NotFound => self.not_found += 1,
            ConversionIssueKind::Ambiguous => self.ambiguous += 1,
            ConversionIssueKind::Unsupported => self.unsupported += 1,
            ConversionIssueKind::Rules => self.rules += 1,
            ConversionIssueKind::Boss => self.boss += 1,
            ConversionIssueKind::Skipped => self.skipped += 1,
        }
    }

    /// Returns the count for one issue kind.
    pub fn count(&self, kind: ConversionIssueKind) -> i64 {
        match kind {
            ConversionIssueKind::Invalid => self.invalid,
            ConversionIssueKind::UnknownAction => self.unknown_action,
            ConversionIssueKind::MapMissing => self.map_missing,
            ConversionIssueKind::Wall => self.wall,
            ConversionIssueKind::NotFound => self.not_found,
            ConversionIssueKind::Ambiguous => self.ambiguous,
            ConversionIssueKind::Unsupported => self.unsupported,
            ConversionIssueKind::Rules => self.rules,
            ConversionIssueKind::Boss => self.boss,
            ConversionIssueKind::Skipped => self.skipped,
        }
    }
}

/// Aggregate conversion statistics.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConversionStats {
    pub segments: Vec<SegmentConversionStats>,
    /// Station entries read from the v1 plan.
    pub stations: i64,
    /// Stations written to the v2 plan (all resolved uniquely).
    pub converted: i64,
    pub issues: ConversionIssueCounts,
}

/// Conversion result: the v2 plan, its issues, and statistics.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PlanConversion {
    pub plan: ChapterPlan,
    pub issues: Vec<ConversionIssue>,
    pub stats: ConversionStats,
}

/// Error thrown only when the top-level v1 plan itself is unreadable.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct ConversionError {
    pub message: String,
}

impl ConversionError {
    fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum V1Action {
    Move,
    Open,
    Save,
    Heal,
    Talk,
    Switch,
    Story,
    Choose,
    Grind,
    Boss,
    Buy,
}

impl V1Action {
    fn parse(value: &str) -> Option<Self> {
        match value {
            "move" => Some(Self::Move),
            "open" => Some(Self::Open),
            "save" => Some(Self::Save),
            "heal" => Some(Self::Heal),
            "talk" => Some(Self::Talk),
            "switch" => Some(Self::Switch),
            "story" => Some(Self::Story),
            "choose" => Some(Self::Choose),
            "grind" => Some(Self::Grind),
            "boss" => Some(Self::Boss),
            "buy" => Some(Self::Buy),
            _ => None,
        }
    }

    const fn v2_action(self) -> PlanStationAction {
        match self {
            Self::Move => PlanStationAction::Move,
            Self::Open => PlanStationAction::Open,
            Self::Save => PlanStationAction::Save,
            Self::Heal => PlanStationAction::Heal,
            Self::Talk | Self::Switch => PlanStationAction::Talk,
            Self::Story => PlanStationAction::Story,
            Self::Choose => PlanStationAction::Choose,
            Self::Grind => PlanStationAction::Grind,
            Self::Boss => PlanStationAction::Boss,
            Self::Buy => PlanStationAction::Buy,
        }
    }

    const fn is_cell_action(self) -> bool {
        matches!(self, Self::Open | Self::Talk | Self::Switch | Self::Boss)
    }

    const fn is_wall_neighbour_action(self) -> bool {
        matches!(self, Self::Open | Self::Talk | Self::Switch | Self::Choose)
    }
}

struct V1Target {
    map_id: f64,
    cell: Option<[i64; 2]>,
}

#[derive(Debug, Clone)]
struct IssueContext {
    segment: Option<i64>,
    station: Option<i64>,
    section: Option<String>,
    action: Option<String>,
    to: Option<String>,
}

impl IssueContext {
    fn chapter() -> Self {
        Self {
            segment: None,
            station: None,
            section: None,
            action: None,
            to: None,
        }
    }

    fn with_source(&self, action: Option<String>, to: Option<String>) -> Self {
        Self {
            segment: self.segment,
            station: self.station,
            section: self.section.clone(),
            action,
            to,
        }
    }

    fn with_action(&self, action: &str) -> Self {
        Self {
            segment: self.segment,
            station: self.station,
            section: self.section.clone(),
            action: Some(action.to_owned()),
            to: self.to.clone(),
        }
    }
}

#[derive(Debug, Clone, Default)]
struct ObjectSource {
    chests: Vec<MapChest>,
    hidden_items: Vec<MapHiddenItem>,
    events: Vec<MapEvent>,
    npcs: Vec<MapNpc>,
    exits: Vec<MapExit>,
    save_points: Vec<Marker>,
    restore_points: Vec<Marker>,
}

struct RawPurchase {
    item: String,
    count: i64,
}

struct BossGroupCandidate {
    group_id: i64,
    map_ids: Vec<i64>,
    names: Vec<String>,
}

fn is_js_whitespace(ch: char) -> bool {
    ch.is_whitespace() || ch == '\u{FEFF}'
}

fn js_trim(input: &str) -> &str {
    input.trim_matches(is_js_whitespace)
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

fn json_number_string(number: &serde_json::Number) -> String {
    if let Some(integer) = number.as_i64() {
        integer.to_string()
    } else if let Some(unsigned) = number.as_u64() {
        unsigned.to_string()
    } else if let Some(float) = number.as_f64() {
        format_js_number(float)
    } else {
        number.to_string()
    }
}

/// Formats an optional JSON value identically to JavaScript's `String(value)`.
fn js_string(value: Option<&Value>) -> String {
    match value {
        None => "undefined".to_owned(),
        Some(Value::Null) => "null".to_owned(),
        Some(Value::Bool(true)) => "true".to_owned(),
        Some(Value::Bool(false)) => "false".to_owned(),
        Some(Value::Number(number)) => json_number_string(number),
        Some(Value::String(text)) => text.clone(),
        Some(Value::Array(items)) => items
            .iter()
            .map(|item| match item {
                Value::Null => String::new(),
                other => js_string(Some(other)),
            })
            .collect::<Vec<_>>()
            .join(","),
        Some(Value::Object(_)) => "[object Object]".to_owned(),
    }
}

/// Formats a JSON value like JavaScript's `JSON.stringify(value)` (compact, JS key/number order).
fn js_json_stringify(value: &Value) -> String {
    match value {
        Value::Null => "null".to_owned(),
        Value::Bool(true) => "true".to_owned(),
        Value::Bool(false) => "false".to_owned(),
        Value::Number(number) => json_number_string(number),
        Value::String(_) => serde_json::to_string(value).unwrap_or_else(|_| "\"\"".to_owned()),
        Value::Array(items) => {
            let inner = items
                .iter()
                .map(js_json_stringify)
                .collect::<Vec<_>>()
                .join(",");
            format!("[{inner}]")
        }
        Value::Object(map) => {
            let mut indexed: Vec<(u32, &str, &Value)> = Vec::new();
            let mut named: Vec<(&str, &Value)> = Vec::new();
            for (key, entry) in map {
                if let Some(index) = js_array_index(key) {
                    indexed.push((index, key.as_str(), entry));
                } else {
                    named.push((key.as_str(), entry));
                }
            }
            indexed.sort_by_key(|(index, _, _)| *index);
            let entries = indexed
                .into_iter()
                .map(|(_, key, entry)| (key, entry))
                .chain(named);
            let mut inner = String::new();
            for (offset, (key, entry)) in entries.enumerate() {
                if offset > 0 {
                    inner.push(',');
                }
                let quoted = serde_json::to_string(key).unwrap_or_else(|_| "\"\"".to_owned());
                inner.push_str(&quoted);
                inner.push(':');
                inner.push_str(&js_json_stringify(entry));
            }
            format!("{{{inner}}}")
        }
    }
}

fn num_value(value: Option<&Value>) -> Option<f64> {
    value
        .and_then(Value::as_f64)
        .filter(|number| number.is_finite())
}

fn is_js_integer(number: f64) -> bool {
    number.is_finite() && number.fract() == 0.0
}

fn f64_to_i64(value: f64) -> Option<i64> {
    if !is_js_integer(value) || !(-MAX_SAFE_INTEGER..=MAX_SAFE_INTEGER).contains(&value) {
        return None;
    }
    Some(value as i64)
}

fn positive_integer_i64(value: Option<f64>) -> Option<i64> {
    let number = value?;
    if !is_js_integer(number) || number <= 0.0 {
        return None;
    }
    f64_to_i64(number)
}

fn non_negative_integer_i64(value: Option<f64>) -> Option<i64> {
    let number = value?;
    if !is_js_integer(number) || number < 0.0 {
        return None;
    }
    f64_to_i64(number)
}

fn is_positive_integer_f64(value: Option<f64>) -> bool {
    value.is_some_and(|number| is_js_integer(number) && number > 0.0)
}

fn is_non_negative_integer_f64(value: Option<f64>) -> bool {
    value.is_some_and(|number| is_js_integer(number) && number >= 0.0)
}

fn is_number_equal(value: Option<&Value>, expected: f64) -> bool {
    matches!(value, Some(Value::Number(number)) if number.as_f64() == Some(expected))
}

fn mechanism_name_regex() -> &'static Regex {
    static REGEX: OnceLock<Regex> = OnceLock::new();
    REGEX.get_or_init(|| {
        // Infallible: constant regex verified by unit tests.
        match Regex::new("(?i)扉|開錠|鍵|スイッチ|仕掛け|仕掛|ドクロ|隠し|開門")
        {
            Ok(compiled) => compiled,
            Err(_) => unreachable!("valid constant MECHANISM_NAME regex"),
        }
    })
}

fn battle_name_regex() -> &'static Regex {
    static REGEX: OnceLock<Regex> = OnceLock::new();
    REGEX.get_or_init(|| {
        // Infallible: constant regex verified by unit tests.
        match Regex::new("(?i)戦闘|バトル|战斗|首领") {
            Ok(compiled) => compiled,
            Err(_) => unreachable!("valid constant BATTLE_NAME regex"),
        }
    })
}

fn ground_name_regex() -> &'static Regex {
    static REGEX: OnceLock<Regex> = OnceLock::new();
    REGEX.get_or_init(|| {
        // Infallible: constant regex verified by unit tests.
        match Regex::new("(?i)ground") {
            Ok(compiled) => compiled,
            Err(_) => unreachable!("valid constant ground layer regex"),
        }
    })
}

fn target_regex() -> &'static Regex {
    static REGEX: OnceLock<Regex> = OnceLock::new();
    REGEX.get_or_init(|| {
        // Infallible: constant regex verified by unit tests.
        match Regex::new(
            r"^(?:地图[\s\u{FEFF}]*)?([0-9]+)(?:[\s\u{FEFF}]*:[\s\u{FEFF}]*(-?[0-9]+)[\s\u{FEFF}]*,[\s\u{FEFF}]*(-?[0-9]+)[\s\u{FEFF}]*)?$",
        ) {
            Ok(compiled) => compiled,
            Err(_) => unreachable!("valid constant target regex"),
        }
    })
}

fn bestiary_name_regex() -> &'static Regex {
    static REGEX: OnceLock<Regex> = OnceLock::new();
    REGEX.get_or_init(|| {
        // Infallible: constant regex verified by unit tests.
        match Regex::new(r"^([0-9]+)[\s\u{FEFF}]+([^\r\n\u{2028}\u{2029}]+)$") {
            Ok(compiled) => compiled,
            Err(_) => unreachable!("valid constant bestiary name regex"),
        }
    })
}

fn parse_target(value: &str) -> Result<V1Target, String> {
    let raw = js_trim(value);
    if raw.is_empty() {
        return Err("to 是空的".to_owned());
    }
    let Some(caps) = target_regex().captures(raw) else {
        return Err("to 要写成「地图号:x,y」或「地图号」，不能写地图名或单独的坐标".to_owned());
    };
    let map_text = caps.get(1).map_or("", |group| group.as_str());
    let map_id = map_text.parse::<f64>().unwrap_or(f64::INFINITY);
    if !is_js_integer(map_id) || map_id <= 0.0 {
        return Err(format!("地图号「{map_text}」不合理"));
    }
    let (Some(x_group), Some(y_group)) = (caps.get(2), caps.get(3)) else {
        return Ok(V1Target { map_id, cell: None });
    };
    let x = x_group.as_str().parse::<f64>().unwrap_or(f64::NAN);
    let y = y_group.as_str().parse::<f64>().unwrap_or(f64::NAN);
    if !is_non_negative_integer_f64(Some(x)) || !is_non_negative_integer_f64(Some(y)) {
        return Err("坐标要写成 0 以上的整数 x,y".to_owned());
    }
    let (Some(x_cell), Some(y_cell)) = (f64_to_i64(x), f64_to_i64(y)) else {
        return Err("坐标要写成 0 以上的整数 x,y".to_owned());
    };
    Ok(V1Target {
        map_id,
        cell: Some([x_cell, y_cell]),
    })
}

fn unique_ids<I: IntoIterator<Item = i64>>(values: I) -> Vec<i64> {
    let mut result = Vec::new();
    for value in values {
        if !result.contains(&value) {
            result.push(value);
        }
    }
    result
}

fn limit_candidates(items: Vec<String>) -> Vec<String> {
    if items.len() <= MAX_CANDIDATES {
        return items;
    }
    let total = items.len();
    items
        .into_iter()
        .take(MAX_CANDIDATES)
        .chain(std::iter::once(format!("等 {total} 个")))
        .collect()
}

fn map_lookup(data: &GameData, map_id: f64) -> Option<GameMap> {
    let id = f64_to_i64(map_id)?;
    map_by_id(data, id).value
}

fn map_name(map: &GameMap) -> &str {
    map.file
        .title
        .as_ref()
        .and_then(|title| title.zhc.as_deref())
        .unwrap_or(&map.file.name)
}

fn map_reference(map: &GameMap) -> MapReference {
    MapReference {
        map_id: map.file.id,
        name: Some(map_name(map).to_owned()),
    }
}

fn cell_text(cell: [i64; 2]) -> String {
    format!("({},{})", cell[0], cell[1])
}

fn optional_i64_text(value: Option<i64>) -> String {
    match value {
        Some(number) => number.to_string(),
        None => "null".to_owned(),
    }
}

fn event_text(event: &MapEvent) -> String {
    let cell = match event.event.cell {
        Some(cell) => cell_text(cell),
        None => "无格".to_owned(),
    };
    let group = match event.event.encounter_group_id {
        Some(group_id) => format!("，遇敌组 {group_id}"),
        None => String::new(),
    };
    format!(
        "{}「{}」{}#{}",
        cell,
        event.event.name,
        event.event.file,
        optional_i64_text(event.event.entity_id)
    ) + &group
}

fn npc_text(npc: &MapNpc) -> String {
    let shop = match npc.npc.shop_id {
        Some(shop_id) => format!("，商店 {shop_id}"),
        None => String::new(),
    };
    format!(
        "{}「{}」{}#{}",
        cell_text(npc.npc.cell),
        npc.npc.name,
        npc.npc.file,
        optional_i64_text(npc.npc.entity_id)
    ) + &shop
}

fn chest_text(chest: &MapChest) -> String {
    format!(
        "{}「{}」旗标 {}",
        cell_text(chest.chest.cell),
        chest.chest.name,
        optional_i64_text(chest.chest.flag_id)
    )
}

fn hidden_text(item: &MapHiddenItem) -> String {
    let flag = match item.item.flag_id {
        Some(flag_id) => format!("旗标 {flag_id}"),
        None => "无旗标".to_owned(),
    };
    format!(
        "{}内容 {}，{}",
        cell_text(item.item.cell),
        item.item.content_id,
        flag
    )
}

fn point_text(point: &Marker) -> String {
    format!("{}「{}」", cell_text(point.cell), point.name)
}

fn map_source(map: &GameMap) -> ObjectSource {
    let map_id = map.file.id;
    ObjectSource {
        chests: map
            .file
            .chests
            .iter()
            .filter(|chest| !chest.hidden && chest.flag_id.is_some())
            .map(|chest| MapChest {
                map_id,
                chest: chest.clone(),
            })
            .collect(),
        hidden_items: map
            .file
            .hidden_items
            .iter()
            .map(|item| MapHiddenItem {
                map_id,
                item: item.clone(),
            })
            .collect(),
        events: map
            .file
            .events
            .iter()
            .map(|event| MapEvent {
                map_id,
                event: event.clone(),
            })
            .collect(),
        npcs: map
            .file
            .npcs
            .iter()
            .map(|npc| MapNpc {
                map_id,
                npc: npc.clone(),
            })
            .collect(),
        exits: map.file.exits.clone(),
        save_points: map.file.save_points.clone(),
        restore_points: map.file.restore_points.clone(),
    }
}

fn cell_source(data: &GameData, map: &GameMap, cell: [i64; 2]) -> Option<ObjectSource> {
    let found = objects_at(data, map.file.id, cell).value?;
    Some(ObjectSource {
        chests: found.chests,
        hidden_items: found.hidden_items,
        events: found.events,
        npcs: found.npcs,
        exits: found.exits.into_iter().map(|exit| exit.exit).collect(),
        save_points: found
            .save_points
            .into_iter()
            .map(|point| point.marker)
            .collect(),
        restore_points: found
            .restore_points
            .into_iter()
            .map(|point| point.marker)
            .collect(),
    })
}

fn source_for(data: &GameData, map: &GameMap, cell: Option<[i64; 2]>) -> ObjectSource {
    match cell {
        None => map_source(map),
        Some(cell) => cell_source(data, map, cell).unwrap_or_default(),
    }
}

fn push_issue(
    issues: &mut Vec<ConversionIssue>,
    kind: ConversionIssueKind,
    context: &IssueContext,
    reason: impl Into<String>,
    candidates: Vec<String>,
) {
    issues.push(ConversionIssue {
        kind,
        segment: context.segment,
        station: context.station,
        section: context.section.clone(),
        action: context.action.clone(),
        to: context.to.clone(),
        reason: reason.into(),
        candidates,
    });
}

fn unique_candidate<T: Clone>(
    items: &[T],
    label: &str,
    describe: fn(&T) -> String,
    context: &IssueContext,
    issues: &mut Vec<ConversionIssue>,
) -> Option<T> {
    match items.len() {
        0 => None,
        1 => items.first().cloned(),
        count => {
            push_issue(
                issues,
                ConversionIssueKind::Ambiguous,
                context,
                format!("同格或同图有 {count} 个{label}，引用键不唯一，不能任选一条。"),
                items.iter().map(describe).collect(),
            );
            None
        }
    }
}

fn unique_shop_ids(shop_ids: impl IntoIterator<Item = Option<i64>>) -> Vec<i64> {
    unique_ids(shop_ids.into_iter().flatten())
}

fn shop_reference(shop_id: i64) -> ShopReference {
    ShopReference {
        shop_id,
        name: None,
    }
}

fn chest_reference(chest: &MapChest) -> Option<ChestReference> {
    let flag_id = chest.chest.flag_id?;
    Some(ChestReference {
        map_id: chest.map_id,
        flag_id,
        name: Some(chest.chest.name.clone()),
    })
}

fn hidden_reference(item: &MapHiddenItem) -> Option<HiddenItemReference> {
    if let Some(flag_id) = item.item.flag_id {
        Some(HiddenItemReference {
            map_id: item.map_id,
            flag_id: Some(flag_id),
            cell: None,
            content_id: None,
            name: None,
        })
    } else {
        Some(HiddenItemReference {
            map_id: item.map_id,
            flag_id: None,
            cell: Some(item.item.cell),
            content_id: Some(item.item.content_id),
            name: None,
        })
    }
}

fn event_reference(event: &MapEvent) -> Option<EventReference> {
    let entity_id = event.event.entity_id?;
    Some(EventReference {
        map_id: event.map_id,
        file: event.event.file.clone(),
        entity_id,
        name: Some(event.event.name.clone()),
    })
}

fn npc_reference(npc: &MapNpc) -> Option<NpcReference> {
    let entity_id = npc.npc.entity_id?;
    Some(NpcReference {
        map_id: npc.map_id,
        file: npc.npc.file.clone(),
        entity_id,
        name: Some(npc.npc.name.clone()),
    })
}

fn boss_reference(group_id: i64, name: &str) -> BossReference {
    BossReference {
        group_id,
        name: Some(name.to_owned()),
    }
}

fn ground_wall_at(map: &GameMap, cell: [i64; 2]) -> bool {
    let layer = map
        .file
        .collision
        .iter()
        .find(|candidate| ground_name_regex().is_match(&candidate.name))
        .or_else(|| map.file.collision.first());
    let Some(layer) = layer else {
        return false;
    };
    let Some(row) = usize::try_from(cell[1])
        .ok()
        .and_then(|row_index| layer.rows.get(row_index))
    else {
        return true;
    };
    let Some(character) = usize::try_from(cell[0])
        .ok()
        .and_then(|column| row.chars().nth(column))
    else {
        return true;
    };
    let value = character.to_string();
    !OPEN.contains(&value.as_str())
}

fn wall_blocks(map: &GameMap, action: V1Action, cell: [i64; 2]) -> bool {
    if action == V1Action::Boss {
        return ground_wall_at(map, cell);
    }
    let Some(region) = build_map_region(&map.file, &MapRegionOptions::default()) else {
        return false;
    };
    if !region.blocks_at(cell, None).is_empty() {
        return false;
    }
    if !action.is_wall_neighbour_action() {
        return false;
    }
    let neighbours = [
        [cell[0] + 1, cell[1]],
        [cell[0] - 1, cell[1]],
        [cell[0], cell[1] + 1],
        [cell[0], cell[1] - 1],
    ];
    !neighbours
        .iter()
        .any(|neighbour| !region.blocks_at(*neighbour, None).is_empty())
}

fn candidates_for_map(map: &GameMap, action: V1Action) -> Vec<String> {
    let source = map_source(map);
    match action {
        V1Action::Move => limit_candidates(
            source
                .exits
                .iter()
                .map(|exit| format!("{}→地图 {}", cell_text(exit.cell), exit.to_map))
                .collect(),
        ),
        V1Action::Open => limit_candidates(
            source
                .chests
                .iter()
                .map(chest_text)
                .chain(source.hidden_items.iter().map(hidden_text))
                .collect(),
        ),
        V1Action::Talk | V1Action::Choose => limit_candidates(
            source
                .npcs
                .iter()
                .map(npc_text)
                .chain(source.events.iter().map(event_text))
                .collect(),
        ),
        V1Action::Switch => limit_candidates(
            source
                .events
                .iter()
                .filter(|event| mechanism_name_regex().is_match(&event.event.name))
                .map(event_text)
                .chain(
                    source
                        .npcs
                        .iter()
                        .filter(|npc| mechanism_name_regex().is_match(&npc.npc.name))
                        .map(npc_text),
                )
                .collect(),
        ),
        V1Action::Story => limit_candidates(source.events.iter().map(event_text).collect()),
        V1Action::Save => limit_candidates(source.save_points.iter().map(point_text).collect()),
        V1Action::Heal => limit_candidates(source.restore_points.iter().map(point_text).collect()),
        V1Action::Buy => limit_candidates(
            source
                .npcs
                .iter()
                .filter(|npc| npc.npc.shop_id.is_some())
                .map(npc_text)
                .collect(),
        ),
        V1Action::Boss => limit_candidates(
            source
                .events
                .iter()
                .filter(|event| {
                    event.event.encounter_group_id.is_some()
                        || battle_name_regex().is_match(&event.event.name)
                })
                .map(event_text)
                .collect(),
        ),
        V1Action::Grind => Vec::new(),
    }
}

fn resolve_open(
    source: &ObjectSource,
    context: &IssueContext,
    issues: &mut Vec<ConversionIssue>,
) -> Option<StationTarget> {
    if !source.chests.is_empty() {
        let chest = unique_candidate(&source.chests, "宝箱", chest_text, context, issues);
        return chest.and_then(|chest| chest_reference(&chest).map(StationTarget::Chest));
    }
    if !source.hidden_items.is_empty() {
        let item = unique_candidate(
            &source.hidden_items,
            "隐藏道具",
            hidden_text,
            context,
            issues,
        );
        return item.and_then(|item| hidden_reference(&item).map(StationTarget::HiddenItem));
    }
    if !source.events.is_empty() {
        let event = unique_candidate(&source.events, "事件", event_text, context, issues);
        return event.and_then(|event| event_reference(&event).map(StationTarget::Event));
    }
    push_issue(
        issues,
        ConversionIssueKind::NotFound,
        context,
        "格子上没有宝箱、隐藏道具或可开事件。",
        Vec::new(),
    );
    None
}

fn npc_first(
    source: &ObjectSource,
    context: &IssueContext,
    issues: &mut Vec<ConversionIssue>,
) -> Option<StationTarget> {
    let npc = unique_candidate(&source.npcs, "NPC", npc_text, context, issues)?;
    let reference = npc_reference(&npc);
    if reference.is_none() {
        push_issue(
            issues,
            ConversionIssueKind::Unsupported,
            context,
            "NPC 没有 entityId，v2 的 NPC 引用写不出来。",
            Vec::new(),
        );
    }
    reference.map(StationTarget::Npc)
}

fn event_first(
    source: &ObjectSource,
    context: &IssueContext,
    issues: &mut Vec<ConversionIssue>,
) -> Option<StationTarget> {
    let event = unique_candidate(&source.events, "事件", event_text, context, issues)?;
    let reference = event_reference(&event);
    if reference.is_none() {
        push_issue(
            issues,
            ConversionIssueKind::Unsupported,
            context,
            "事件没有 entityId，v2 的事件引用写不出来。",
            Vec::new(),
        );
    }
    reference.map(StationTarget::Event)
}

fn resolve_interaction(
    source: &ObjectSource,
    prefer_npc: bool,
    context: &IssueContext,
    issues: &mut Vec<ConversionIssue>,
) -> Option<StationTarget> {
    if prefer_npc {
        if !source.npcs.is_empty() {
            return npc_first(source, context, issues);
        }
        if !source.events.is_empty() {
            return event_first(source, context, issues);
        }
    } else {
        if !source.events.is_empty() {
            return event_first(source, context, issues);
        }
        if !source.npcs.is_empty() {
            return npc_first(source, context, issues);
        }
    }
    push_issue(
        issues,
        ConversionIssueKind::NotFound,
        context,
        "格子上没有可对话的 NPC 或事件。",
        Vec::new(),
    );
    None
}

fn resolve_move(
    map: &GameMap,
    target: &V1Target,
    source: &ObjectSource,
    context: &IssueContext,
    issues: &mut Vec<ConversionIssue>,
) -> Option<StationTarget> {
    if target.cell.is_none() {
        return Some(StationTarget::Map(map_reference(map)));
    }
    if source.exits.is_empty() {
        push_issue(
            issues,
            ConversionIssueKind::NotFound,
            context,
            "格子上没有出口；v2 的普通格子没有引用键（只有出口能写格子）。",
            Vec::new(),
        );
        return None;
    }
    let exit = unique_candidate(
        &source.exits,
        "出口",
        |row| format!("{}→地图 {}", cell_text(row.cell), row.to_map),
        context,
        issues,
    )?;
    Some(StationTarget::Exit(super::types::ExitReference {
        map_id: map.file.id,
        cell: exit.cell,
        to_map: Some(exit.to_map),
        to_point: exit.to_point,
        name: if exit.name.is_empty() {
            None
        } else {
            Some(exit.name.clone())
        },
    }))
}

fn resolve_save(
    map: &GameMap,
    target: &V1Target,
    source: &ObjectSource,
    context: &IssueContext,
    issues: &mut Vec<ConversionIssue>,
) -> Option<StationTarget> {
    if target.cell.is_none() {
        return Some(StationTarget::Map(map_reference(map)));
    }
    if source.save_points.is_empty() {
        push_issue(
            issues,
            ConversionIssueKind::NotFound,
            context,
            "格子上没有存档点。",
            candidates_for_map(map, V1Action::Save),
        );
        return None;
    }
    let point = unique_candidate(&source.save_points, "存档点", point_text, context, issues)?;
    Some(StationTarget::SavePoint(SavePointReference {
        map_id: map.file.id,
        cell: point.cell,
        name: Some(point.name),
    }))
}

fn resolve_heal(
    map: &GameMap,
    target: &V1Target,
    source: &ObjectSource,
    context: &IssueContext,
    issues: &mut Vec<ConversionIssue>,
) -> Option<StationTarget> {
    if !source.restore_points.is_empty() {
        let point = unique_candidate(
            &source.restore_points,
            "回复点",
            point_text,
            context,
            issues,
        )?;
        return Some(StationTarget::RestorePoint(RestorePointReference {
            map_id: map.file.id,
            cell: point.cell,
            name: Some(point.name),
        }));
    }
    let ids = unique_shop_ids(source.npcs.iter().map(|npc| npc.npc.shop_id));
    if let [only] = ids.as_slice() {
        return Some(StationTarget::Shop(shop_reference(*only)));
    }
    if ids.len() > 1 {
        push_issue(
            issues,
            ConversionIssueKind::Ambiguous,
            context,
            format!(
                "格子上没有回复点，但有 {} 家商店，不能确定在哪家回复。",
                ids.len()
            ),
            ids.iter().map(|id| format!("商店 {id}")).collect(),
        );
        return None;
    }
    push_issue(
        issues,
        ConversionIssueKind::NotFound,
        context,
        if target.cell.is_none() {
            "这张图上没有回复点，也没有能当旅店的商店。"
        } else {
            "格子上没有回复点，也没有能当旅店的商店。"
        },
        Vec::new(),
    );
    None
}

fn resolve_buy(
    source: &ObjectSource,
    context: &IssueContext,
    issues: &mut Vec<ConversionIssue>,
) -> Option<StationTarget> {
    let ids = unique_shop_ids(source.npcs.iter().map(|npc| npc.npc.shop_id));
    if let [only] = ids.as_slice() {
        return Some(StationTarget::Shop(shop_reference(*only)));
    }
    if ids.len() > 1 {
        push_issue(
            issues,
            ConversionIssueKind::Ambiguous,
            context,
            format!("有 {} 家商店，不能确定在哪家买。", ids.len()),
            ids.iter().map(|id| format!("商店 {id}")).collect(),
        );
        return None;
    }
    push_issue(
        issues,
        ConversionIssueKind::NotFound,
        context,
        "格子上没有带商店编号的店员。",
        Vec::new(),
    );
    None
}

fn resolve_switch(
    map: &GameMap,
    source: &ObjectSource,
    context: &IssueContext,
    issues: &mut Vec<ConversionIssue>,
) -> Option<StationTarget> {
    let events: Vec<MapEvent> = source
        .events
        .iter()
        .filter(|event| mechanism_name_regex().is_match(&event.event.name))
        .cloned()
        .collect();
    let npcs: Vec<MapNpc> = source
        .npcs
        .iter()
        .filter(|npc| mechanism_name_regex().is_match(&npc.npc.name))
        .cloned()
        .collect();
    if events.is_empty() && npcs.is_empty() {
        push_issue(
            issues,
            ConversionIssueKind::NotFound,
            context,
            "格子上没有机关事件。",
            candidates_for_map(map, V1Action::Switch),
        );
        return None;
    }
    let filtered = ObjectSource {
        events,
        npcs,
        ..ObjectSource::default()
    };
    resolve_interaction(&filtered, false, context, issues)
}

fn resolve_boss(
    map: &GameMap,
    source: &ObjectSource,
    context: &IssueContext,
    issues: &mut Vec<ConversionIssue>,
) -> Option<StationTarget> {
    let events: Vec<MapEvent> = source
        .events
        .iter()
        .filter(|event| event.event.encounter_group_id.is_some())
        .cloned()
        .collect();
    if events.is_empty() {
        push_issue(
            issues,
            ConversionIssueKind::NotFound,
            context,
            "格子上没有带遇敌组的首领事件。",
            candidates_for_map(map, V1Action::Boss),
        );
        return None;
    }
    let event = unique_candidate(&events, "首领事件", event_text, context, issues)?;
    let group_id = event.event.encounter_group_id?;
    Some(StationTarget::Boss(boss_reference(
        group_id,
        &event.event.name,
    )))
}

fn resolve_station(
    action: V1Action,
    map: &GameMap,
    target: &V1Target,
    data: &GameData,
    context: &IssueContext,
    issues: &mut Vec<ConversionIssue>,
) -> Option<StationTarget> {
    let source = source_for(data, map, target.cell);
    match action {
        V1Action::Move => resolve_move(map, target, &source, context, issues),
        V1Action::Open => resolve_open(&source, context, issues),
        V1Action::Save => resolve_save(map, target, &source, context, issues),
        V1Action::Heal => resolve_heal(map, target, &source, context, issues),
        V1Action::Talk => resolve_interaction(&source, true, context, issues),
        V1Action::Switch => resolve_switch(map, &source, context, issues),
        V1Action::Story => {
            if source.events.is_empty() {
                push_issue(
                    issues,
                    ConversionIssueKind::NotFound,
                    context,
                    "格子上没有剧情事件。",
                    Vec::new(),
                );
                return None;
            }
            resolve_interaction(&source, false, context, issues)
        }
        V1Action::Choose => resolve_interaction(&source, true, context, issues),
        V1Action::Buy => resolve_buy(&source, context, issues),
        V1Action::Boss => resolve_boss(map, &source, context, issues),
        V1Action::Grind => Some(StationTarget::Map(map_reference(map))),
    }
}

fn purchase_rows(
    value: Option<&Value>,
    context: &IssueContext,
    issues: &mut Vec<ConversionIssue>,
) -> Vec<RawPurchase> {
    let Some(value) = value else {
        return Vec::new();
    };
    let Some(items) = value.as_array() else {
        push_issue(
            issues,
            ConversionIssueKind::Invalid,
            context,
            "items/buy 要写成数组。",
            Vec::new(),
        );
        return Vec::new();
    };
    let mut result = Vec::new();
    for raw in items {
        let parsed = raw.as_object().and_then(|record| {
            let item = record.get("item").and_then(Value::as_str)?;
            let count = positive_integer_i64(num_value(record.get("count")))?;
            Some((item.to_owned(), count))
        });
        match parsed {
            Some((item, count)) => result.push(RawPurchase { item, count }),
            None => push_issue(
                issues,
                ConversionIssueKind::Invalid,
                context,
                format!("购买项「{}」读不懂。", js_json_stringify(raw)),
                Vec::new(),
            ),
        }
    }
    result
}

fn purchases_of(
    value: Option<&Value>,
    context: &IssueContext,
    issues: &mut Vec<ConversionIssue>,
) -> Vec<PlanPurchase> {
    purchase_rows(value, context, issues)
        .into_iter()
        .map(|row| PlanPurchase {
            item: row.item,
            count: row.count,
        })
        .collect()
}

fn clerk_reference(clerk: &ShopClerk) -> Option<NpcReference> {
    let entity_id = clerk.entity_id?;
    Some(NpcReference {
        map_id: clerk.map_id,
        file: clerk.file.clone(),
        entity_id,
        name: Some(clerk.name.clone()),
    })
}

fn shop_text(data: &GameData, shop_id: i64) -> String {
    let Some(shop) = data.shops.iter().find(|row| row.shop_id == shop_id) else {
        return format!("商店 {shop_id}");
    };
    let places: Vec<String> = shop
        .clerks
        .iter()
        .map(|clerk| {
            format!(
                "地图 {} ({},{})",
                clerk.map_id, clerk.cell[0], clerk.cell[1]
            )
        })
        .collect();
    let area = match &shop.area_name {
        Some(area_name) => format!("「{area_name}」"),
        None => String::new(),
    };
    let place_text = if places.is_empty() {
        String::new()
    } else {
        format!("（{}）", places.join("、"))
    };
    format!("商店 {shop_id}{area}{place_text}")
}

fn prep_buy_of(
    value: Option<&Value>,
    data: &GameData,
    stations: &[PlanStation],
    context: &IssueContext,
    issues: &mut Vec<ConversionIssue>,
) -> Vec<PlanPrepPurchase> {
    let rows = purchase_rows(value, context, issues);
    if rows.is_empty() {
        return Vec::new();
    }
    let mut station_shop_ids: Vec<i64> = Vec::new();
    for station in stations {
        if station.do_action == PlanStationAction::Buy
            && let StationTarget::Shop(shop) = &station.target
            && !station_shop_ids.contains(&shop.shop_id)
        {
            station_shop_ids.push(shop.shop_id);
        }
    }
    let mut result = Vec::new();
    for row in rows {
        let item = items_named(data, &row.item).values;
        if item.len() != 1 {
            let reason = if item.is_empty() {
                format!(
                    "采购项「{}」在道具表里没有精确同名的道具，填不了商店引用。",
                    row.item
                )
            } else {
                format!(
                    "采购项「{}」对到 {} 个道具，填不了商店引用。",
                    row.item,
                    item.len()
                )
            };
            let candidates = item
                .iter()
                .map(|entry| format!("道具 {}", entry.id))
                .collect();
            push_issue(
                issues,
                ConversionIssueKind::NotFound,
                context,
                reason,
                candidates,
            );
            continue;
        }
        let Some(item_id) = item.first().map(|entry| entry.id) else {
            continue;
        };
        let sold_by: Vec<&ShopDetails> = data
            .shops
            .iter()
            .filter(|shop| {
                shop.products
                    .iter()
                    .any(|product| product.item_id == Some(item_id))
            })
            .collect();
        let preferred: Vec<&ShopDetails> = sold_by
            .iter()
            .copied()
            .filter(|shop| station_shop_ids.contains(&shop.shop_id))
            .collect();
        let candidates = if preferred.is_empty() {
            sold_by
        } else {
            preferred
        };
        if candidates.len() != 1 {
            let kind = if candidates.is_empty() {
                ConversionIssueKind::NotFound
            } else {
                ConversionIssueKind::Ambiguous
            };
            let reason = if candidates.is_empty() {
                format!("没有商店卖采购项「{}」，填不了商店引用。", row.item)
            } else {
                format!(
                    "采购项「{}」有 {} 家商店卖，旧计划没写是哪家，不能任选。",
                    row.item,
                    candidates.len()
                )
            };
            let candidate_text = candidates
                .iter()
                .map(|shop| shop_text(data, shop.shop_id))
                .collect();
            push_issue(issues, kind, context, reason, candidate_text);
            continue;
        }
        let Some(shop) = candidates.first() else {
            continue;
        };
        let clerk = if shop.clerks.len() == 1 {
            shop.clerks.first()
        } else {
            None
        };
        let reference = clerk.and_then(clerk_reference);
        result.push(PlanPrepPurchase {
            item: row.item,
            count: row.count,
            shop: shop_reference(shop.shop_id),
            clerk: reference,
        });
    }
    result
}

fn records_of(value: Option<&Value>) -> Vec<&Map<String, Value>> {
    value
        .and_then(Value::as_array)
        .map(|items| items.iter().filter_map(Value::as_object).collect())
        .unwrap_or_default()
}

fn empty_prep() -> PlanPrep {
    PlanPrep {
        jobs: Vec::new(),
        equip: PlanEquipMode::Optimize,
        buy: Vec::new(),
        rows: Vec::new(),
    }
}

fn prep_of(
    value: Option<&Value>,
    data: &GameData,
    stations: &[PlanStation],
    context: &IssueContext,
    issues: &mut Vec<ConversionIssue>,
) -> PlanPrep {
    let Some(record) = value.and_then(Value::as_object) else {
        push_issue(
            issues,
            ConversionIssueKind::Invalid,
            context,
            "prep 要写成对象，已用空设置。",
            Vec::new(),
        );
        return empty_prep();
    };
    let mut jobs = Vec::new();
    for raw in records_of(record.get("jobs")) {
        let member = raw.get("member").and_then(Value::as_str);
        let job = raw.get("job").and_then(Value::as_str);
        let (Some(member), Some(job)) = (member, job) else {
            push_issue(
                issues,
                ConversionIssueKind::Invalid,
                context,
                "prep.jobs 里有一项缺 member 或 job。",
                Vec::new(),
            );
            continue;
        };
        let abilities = match raw.get("abilities") {
            Some(Value::Array(entries)) => Some(
                entries
                    .iter()
                    .filter_map(|entry| entry.as_str().map(str::to_owned))
                    .collect(),
            ),
            _ => None,
        };
        jobs.push(PlanPrepJob {
            member: member.to_owned(),
            job: job.to_owned(),
            abilities,
        });
    }
    let mut rows = Vec::new();
    for raw in records_of(record.get("rows")) {
        let member = raw.get("member").and_then(Value::as_str);
        let row = match raw.get("row").and_then(Value::as_str) {
            Some("front") => Some(PlanRowMode::Front),
            Some("back") => Some(PlanRowMode::Back),
            _ => None,
        };
        let (Some(member), Some(row)) = (member, row) else {
            push_issue(
                issues,
                ConversionIssueKind::Invalid,
                context,
                "prep.rows 里有一项缺 member 或 row。",
                Vec::new(),
            );
            continue;
        };
        rows.push(PlanPrepRow {
            member: member.to_owned(),
            row,
        });
    }
    let equip = match record.get("equip").and_then(Value::as_str) {
        Some("keep") => PlanEquipMode::Keep,
        _ => PlanEquipMode::Optimize,
    };
    let buy = prep_buy_of(record.get("buy"), data, stations, context, issues);
    PlanPrep {
        jobs,
        equip,
        buy,
        rows,
    }
}

fn tables_of(
    value: Option<&Value>,
    context: &IssueContext,
    issues: &mut Vec<ConversionIssue>,
) -> Vec<Strategy> {
    let Some(items) = value.and_then(Value::as_array) else {
        push_issue(
            issues,
            ConversionIssueKind::Rules,
            context,
            "tables 要写成 1 到 3 套规则表。",
            Vec::new(),
        );
        return Vec::new();
    };
    let total = items.len();
    if total > 3 {
        push_issue(
            issues,
            ConversionIssueKind::Rules,
            context,
            format!("规则表有 {total} 套，v2 只允许 3 套，已截断。"),
            Vec::new(),
        );
    }
    let tables = items.get(..total.min(3)).unwrap_or(&[]);
    let mut parsed = Vec::new();
    for (index, raw) in tables.iter().enumerate() {
        let direct = match parse_strategy(raw) {
            Ok(strategy) => {
                parsed.push(strategy);
                continue;
            }
            Err(errors) => errors,
        };
        if raw
            .as_object()
            .is_some_and(|record| record.contains_key("version"))
        {
            push_issue(
                issues,
                ConversionIssueKind::Rules,
                context,
                format!("第 {} 套规则表解析不了，已丢弃。", index + 1),
                direct,
            );
            continue;
        }
        let legacy: Vec<String> = match from_legacy(raw) {
            Err(error) => vec![format!("旧规则表转换失败：{}", error.message)],
            Ok(converted) => match serde_json::to_value(&converted) {
                Ok(value) => match parse_strategy(&value) {
                    Ok(strategy) => {
                        parsed.push(strategy);
                        continue;
                    }
                    Err(errors) => errors,
                },
                Err(error) => vec![format!("旧规则表转换失败：{error}")],
            },
        };
        let mut candidates = direct;
        candidates.extend(legacy);
        push_issue(
            issues,
            ConversionIssueKind::Rules,
            context,
            format!("第 {} 套规则表解析不了，已丢弃。", index + 1),
            candidates,
        );
    }
    parsed
}

fn battles_of(
    value: Option<&Value>,
    context: &IssueContext,
    issues: &mut Vec<ConversionIssue>,
) -> Vec<PlanBattle> {
    let Some(value) = value else {
        return Vec::new();
    };
    let Some(items) = value.as_array() else {
        push_issue(
            issues,
            ConversionIssueKind::Invalid,
            context,
            "battle 要写成数组。",
            Vec::new(),
        );
        return Vec::new();
    };
    let mut battles = Vec::new();
    for raw in items {
        let Some(record) = raw.as_object() else {
            push_issue(
                issues,
                ConversionIssueKind::Invalid,
                context,
                "battle 里有一项不是对象。",
                Vec::new(),
            );
            continue;
        };
        let mut maps = Vec::new();
        match record.get("maps").and_then(Value::as_array) {
            Some(map_values) => {
                for map_id in map_values {
                    let number = num_value(Some(map_id));
                    if is_positive_integer_f64(number)
                        && let Some(parsed) = number.and_then(f64_to_i64)
                    {
                        maps.push(parsed);
                    } else {
                        push_issue(
                            issues,
                            ConversionIssueKind::Invalid,
                            context,
                            format!(
                                "battle.maps 里的「{}」不是地图号。",
                                js_json_stringify(map_id)
                            ),
                            Vec::new(),
                        );
                    }
                }
            }
            None => push_issue(
                issues,
                ConversionIssueKind::Invalid,
                context,
                "battle.maps 要写成数组。",
                Vec::new(),
            ),
        }
        let tables = tables_of(record.get("tables"), context, issues);
        if tables.is_empty() {
            continue;
        }
        battles.push(PlanBattle { maps, tables });
    }
    battles
}

fn turn_back_of(
    value: Option<&Value>,
    context: &IssueContext,
    issues: &mut Vec<ConversionIssue>,
) -> Vec<PlanTurnBack> {
    let Some(value) = value else {
        return Vec::new();
    };
    let Some(items) = value.as_array() else {
        push_issue(
            issues,
            ConversionIssueKind::Invalid,
            context,
            "turnBack 要写成数组。",
            Vec::new(),
        );
        return Vec::new();
    };
    let mut entries = Vec::new();
    for raw in items {
        let Some(record) = raw.as_object() else {
            push_issue(
                issues,
                ConversionIssueKind::Invalid,
                context,
                "turnBack 里有一项缺 when。",
                Vec::new(),
            );
            continue;
        };
        let Some(when) = record.get("when").and_then(Value::as_str) else {
            push_issue(
                issues,
                ConversionIssueKind::Invalid,
                context,
                "turnBack 里有一项缺 when。",
                Vec::new(),
            );
            continue;
        };
        if js_trim(when).is_empty() {
            push_issue(
                issues,
                ConversionIssueKind::Invalid,
                context,
                "turnBack 里有一项缺 when。",
                Vec::new(),
            );
            continue;
        }
        if record.get("then").and_then(Value::as_str) == Some("replan") {
            push_issue(
                issues,
                ConversionIssueKind::Unsupported,
                context,
                "旧计划要求 replan；v2 整章执行不会再叫模型，已改成 heal-and-continue。",
                Vec::new(),
            );
        }
        entries.push(PlanTurnBack {
            when: when.to_owned(),
            then: PlanTurnBackThen::HealAndContinue,
        });
    }
    entries
}

fn bestiary_id_of(
    book_id: i64,
    data: &GameData,
    context: &IssueContext,
    issues: &mut Vec<ConversionIssue>,
) -> Option<i64> {
    let rows: Vec<MonsterRow> = monsters_by_book_id(data, book_id)
        .values
        .into_iter()
        .filter(|row| row.name.as_deref() != Some("？？？？"))
        .collect();
    let ids = unique_ids(rows.iter().map(|row| row.id));
    if let [only] = ids.as_slice() {
        return Some(*only);
    }
    if ids.is_empty() {
        push_issue(
            issues,
            ConversionIssueKind::NotFound,
            context,
            format!("图鉴 {book_id} 号没有怪物。"),
            Vec::new(),
        );
        return None;
    }
    push_issue(
        issues,
        ConversionIssueKind::Ambiguous,
        context,
        format!(
            "图鉴 {book_id} 号对到 {} 个怪物编号，不能任选一条。",
            ids.len()
        ),
        rows.iter()
            .map(|row| format!("{}「{}」", row.id, row.name.as_deref().unwrap_or("")))
            .collect(),
    );
    None
}

fn magic_id_of(
    name: &str,
    data: &GameData,
    context: &IssueContext,
    issues: &mut Vec<ConversionIssue>,
) -> Option<i64> {
    let magic_ids: Vec<i64> = data.magic.iter().map(|row| row.id).collect();
    let rows: Vec<GameItemDetails> = items_named(data, name)
        .values
        .into_iter()
        .filter(|item| item.kind == ItemKind::Magic && magic_ids.contains(&item.id))
        .collect();
    let ids = unique_ids(rows.iter().map(|item| item.id));
    if let [only] = ids.as_slice() {
        return Some(*only);
    }
    if ids.is_empty() {
        push_issue(
            issues,
            ConversionIssueKind::NotFound,
            context,
            format!("道具表里没有叫「{name}」的魔法。"),
            Vec::new(),
        );
        return None;
    }
    push_issue(
        issues,
        ConversionIssueKind::Ambiguous,
        context,
        format!("「{name}」对到 {} 个魔法编号，不能任选一条。", ids.len()),
        rows.iter()
            .map(|item| {
                let display = item
                    .names
                    .zhc
                    .as_deref()
                    .or(item.names.en.as_deref())
                    .unwrap_or("");
                format!("{}「{}」", item.id, display)
            })
            .collect(),
    );
    None
}

fn until_of(
    value: Option<&Value>,
    data: &GameData,
    context: &IssueContext,
    issues: &mut Vec<ConversionIssue>,
) -> Option<GrindUntil> {
    let Some(record) = value.and_then(Value::as_object) else {
        push_issue(
            issues,
            ConversionIssueKind::Invalid,
            context,
            "grind 站缺 until。",
            Vec::new(),
        );
        return None;
    };
    let mut bestiary = Vec::new();
    if let Some(entries) = record.get("bestiary").and_then(Value::as_array) {
        for entry in entries {
            let book_id_value = num_value(Some(entry));
            let Some(book_id) = positive_integer_i64(book_id_value) else {
                push_issue(
                    issues,
                    ConversionIssueKind::Invalid,
                    context,
                    format!(
                        "until.bestiary 里的「{}」不是图鉴号。",
                        js_json_stringify(entry)
                    ),
                    Vec::new(),
                );
                continue;
            };
            if bestiary_id_of(book_id, data, context, issues).is_some() {
                bestiary.push(book_id);
            }
        }
    }
    let mut blue_magic = Vec::new();
    if let Some(entries) = record.get("blueMagic").and_then(Value::as_array) {
        for entry in entries {
            if entry.is_number()
                && let Some(parsed) = positive_integer_i64(num_value(Some(entry)))
            {
                blue_magic.push(parsed);
                continue;
            }
            let Some(name) = entry.as_str() else {
                push_issue(
                    issues,
                    ConversionIssueKind::Invalid,
                    context,
                    format!(
                        "until.blueMagic 里的「{}」读不懂。",
                        js_json_stringify(entry)
                    ),
                    Vec::new(),
                );
                continue;
            };
            if let Some(id) = magic_id_of(name, data, context, issues) {
                blue_magic.push(id);
            }
        }
    }
    let battles = num_value(record.get("battles"));
    let minutes = num_value(record.get("minutes"));
    let bestiary = if bestiary.is_empty() {
        None
    } else {
        Some(bestiary)
    };
    let blue_magic = if blue_magic.is_empty() {
        None
    } else {
        Some(blue_magic)
    };
    let battles = positive_integer_i64(battles);
    let minutes = minutes.filter(|value| *value > 0.0);
    if bestiary.is_none() && blue_magic.is_none() && battles.is_none() && minutes.is_none() {
        push_issue(
            issues,
            ConversionIssueKind::Invalid,
            context,
            "until 里没有能用的停止条件。",
            Vec::new(),
        );
        return None;
    }
    Some(GrindUntil {
        bestiary,
        blue_magic,
        battles,
        minutes,
    })
}

fn copy_book(value: Option<&Value>) -> Option<PlanStationBook> {
    let record = value?.as_object()?;
    let section = record.get("section").and_then(Value::as_str)?;
    let index = non_negative_integer_i64(num_value(record.get("index")))?;
    Some(PlanStationBook {
        section: section.to_owned(),
        index,
    })
}

fn convert_station(
    raw: &Value,
    data: &GameData,
    context: &IssueContext,
    issues: &mut Vec<ConversionIssue>,
    index: i64,
) -> Option<PlanStation> {
    let Some(record) = raw.as_object() else {
        push_issue(
            issues,
            ConversionIssueKind::Invalid,
            context,
            "站不是对象。",
            Vec::new(),
        );
        return None;
    };
    let action_text = record.get("do").and_then(Value::as_str);
    let to_text = record.get("to").and_then(Value::as_str);
    let context_with_source =
        context.with_source(action_text.map(str::to_owned), to_text.map(str::to_owned));
    let Some(action_text) = action_text else {
        push_issue(
            issues,
            ConversionIssueKind::Invalid,
            &context_with_source,
            "站缺 do。",
            Vec::new(),
        );
        return None;
    };
    let Some(action) = V1Action::parse(action_text) else {
        push_issue(
            issues,
            ConversionIssueKind::UnknownAction,
            &context_with_source,
            format!("动作「{action_text}」v1/v2 都不认识。"),
            Vec::new(),
        );
        return None;
    };
    let Some(to_text) = to_text else {
        push_issue(
            issues,
            ConversionIssueKind::Invalid,
            &context_with_source,
            "站缺 to。",
            Vec::new(),
        );
        return None;
    };
    let target = match parse_target(to_text) {
        Ok(target) => target,
        Err(reason) => {
            push_issue(
                issues,
                ConversionIssueKind::Invalid,
                &context_with_source,
                format!("to 读不懂：{reason}"),
                Vec::new(),
            );
            return None;
        }
    };
    let Some(map) = map_lookup(data, target.map_id) else {
        push_issue(
            issues,
            ConversionIssueKind::MapMissing,
            &context_with_source,
            format!("游戏数据里没有地图 {}。", format_js_number(target.map_id)),
            Vec::new(),
        );
        return None;
    };
    if let Some(cell) = target.cell
        && action.is_cell_action()
        && wall_blocks(&map, action, cell)
    {
        let layer_names: Vec<&str> = map
            .file
            .collision
            .iter()
            .map(|layer| layer.name.as_str())
            .collect();
        let joined = layer_names.join("、");
        let layers = if joined.is_empty() {
            "无碰撞层".to_owned()
        } else {
            joined
        };
        let reason = if action == V1Action::Boss {
            format!(
                "首领格 {} 是墙（{}），不能站上去。",
                cell_text(cell),
                layers
            )
        } else {
            format!(
                "格子 {} 是墙，四邻也不可站（{}）。",
                cell_text(cell),
                layers
            )
        };
        push_issue(
            issues,
            ConversionIssueKind::Wall,
            &context_with_source,
            reason,
            candidates_for_map(&map, action),
        );
        return None;
    }
    let station_target =
        resolve_station(action, &map, &target, data, &context_with_source, issues)?;
    let do_action = action.v2_action();
    let choose_value = record.get("choose");
    if action == V1Action::Choose {
        let numeric_ok = is_non_negative_integer_f64(num_value(choose_value))
            && num_value(choose_value).and_then(f64_to_i64).is_some();
        let text_ok = choose_value
            .and_then(Value::as_str)
            .is_some_and(|value| !js_trim(value).is_empty());
        if !numeric_ok && !text_ok {
            push_issue(
                issues,
                ConversionIssueKind::Invalid,
                &context_with_source,
                "choose 站要写 0 开始的选项序号或非空选项文字。",
                Vec::new(),
            );
            return None;
        }
    }
    let until = if action == V1Action::Grind {
        Some(until_of(
            record.get("until"),
            data,
            &context_with_source,
            issues,
        )?)
    } else {
        None
    };
    let items = if action == V1Action::Buy {
        let items = purchases_of(record.get("items"), &context_with_source, issues);
        if items.is_empty() {
            push_issue(
                issues,
                ConversionIssueKind::Invalid,
                &context_with_source,
                "buy 站没有可买的 items。",
                Vec::new(),
            );
            return None;
        }
        Some(items)
    } else {
        None
    };
    let book = copy_book(record.get("book"));
    let choose = if action == V1Action::Choose {
        Some(match choose_value {
            Some(Value::String(value)) => PlanChoose::Text(value.clone()),
            _ => PlanChoose::Index(num_value(choose_value).and_then(f64_to_i64).unwrap_or(0)),
        })
    } else {
        None
    };
    let optional = match record.get("optional") {
        Some(Value::Bool(value)) => Some(*value),
        _ => None,
    };
    Some(PlanStation {
        index,
        target: station_target,
        do_action,
        why: record.get("why").and_then(Value::as_str).map(str::to_owned),
        choose,
        until,
        items,
        optional,
        book,
    })
}

fn dropped_of(
    value: Option<&Value>,
    data: &GameData,
    context: &IssueContext,
    issues: &mut Vec<ConversionIssue>,
) -> Vec<PlanDroppedStation> {
    let Some(value) = value else {
        return Vec::new();
    };
    let Some(items) = value.as_array() else {
        push_issue(
            issues,
            ConversionIssueKind::Invalid,
            context,
            "dropped 要写成数组。",
            Vec::new(),
        );
        return Vec::new();
    };
    let mut dropped = Vec::new();
    for (index, raw) in items.iter().enumerate() {
        let mut item_context = context.clone();
        item_context.station = Some(index as i64);
        let Some(station) = convert_station(raw, data, &item_context, issues, index as i64) else {
            continue;
        };
        let PlanStation {
            target,
            do_action,
            why,
            ..
        } = station;
        dropped.push(PlanDroppedStation {
            target,
            do_action,
            why: why.unwrap_or_else(|| "旧计划标为不再做".to_owned()),
        });
    }
    dropped
}

fn boss_groups(data: &GameData) -> Vec<BossGroupCandidate> {
    let mut found: Vec<BossGroupCandidate> = Vec::new();
    for event in &data.events {
        let Some(group_id) = event.event.encounter_group_id else {
            continue;
        };
        let position = match found.iter().position(|group| group.group_id == group_id) {
            Some(position) => position,
            None => {
                found.push(BossGroupCandidate {
                    group_id,
                    map_ids: Vec::new(),
                    names: Vec::new(),
                });
                found.len() - 1
            }
        };
        let entry = &mut found[position];
        if !entry.map_ids.contains(&event.map_id) {
            entry.map_ids.push(event.map_id);
        }
        if let Some(monster_ids) = &event.event.monster_ids {
            for monster_id in monster_ids {
                let name = data
                    .indexes
                    .monsters
                    .get(monster_id)
                    .and_then(|rows| rows.first())
                    .and_then(|row| row.name.as_deref());
                if let Some(name) = name
                    && !entry.names.iter().any(|existing| existing == name)
                {
                    entry.names.push(name.to_owned());
                }
            }
        }
    }
    found
}

fn boss_group_candidate_text(candidate: &BossGroupCandidate) -> String {
    let maps: Vec<String> = candidate.map_ids.iter().map(i64::to_string).collect();
    format!("遇敌组 {}（地图 {}）", candidate.group_id, maps.join("、"))
}

fn boss_group_for_name(
    candidates: &[BossGroupCandidate],
    name: &str,
    map_id: Option<i64>,
    context: &IssueContext,
    issues: &mut Vec<ConversionIssue>,
) -> Option<BossReference> {
    let matching: Vec<&BossGroupCandidate> = candidates
        .iter()
        .filter(|candidate| {
            candidate
                .names
                .iter()
                .any(|candidate_name| candidate_name == name)
                && map_id.is_none_or(|id| candidate.map_ids.contains(&id))
        })
        .collect();
    if matching.len() == 1 {
        return matching
            .first()
            .map(|group| boss_reference(group.group_id, name));
    }
    if matching.is_empty() {
        let elsewhere: Vec<&BossGroupCandidate> = candidates
            .iter()
            .filter(|candidate| {
                candidate
                    .names
                    .iter()
                    .any(|candidate_name| candidate_name == name)
            })
            .collect();
        let reason = match map_id {
            None => format!("没有遇敌组含怪物「{name}」。"),
            Some(id) => format!("地图 {id} 上没有含「{name}」的遇敌组。"),
        };
        push_issue(
            issues,
            ConversionIssueKind::Boss,
            context,
            reason,
            elsewhere
                .iter()
                .map(|candidate| boss_group_candidate_text(candidate))
                .collect(),
        );
        return None;
    }
    push_issue(
        issues,
        ConversionIssueKind::Ambiguous,
        context,
        format!("「{name}」对到 {} 个遇敌组，不能任选一条。", matching.len()),
        matching
            .iter()
            .map(|candidate| boss_group_candidate_text(candidate))
            .collect(),
    );
    None
}

fn save_point_reference(map_id: i64, cell: [i64; 2], name: Option<&str>) -> SavePointReference {
    SavePointReference {
        map_id,
        cell,
        name: name.map(str::to_owned),
    }
}

fn save_first_of(
    target: &BossReference,
    groups: &[BossGroupCandidate],
    stations: &[PlanStation],
    data: &GameData,
    context: &IssueContext,
    issues: &mut Vec<ConversionIssue>,
) -> Option<SavePointReference> {
    let group = groups
        .iter()
        .find(|candidate| candidate.group_id == target.group_id);
    let same_map: Vec<&LocatedPoint> = match group {
        Some(group) => data
            .save_points
            .iter()
            .filter(|point| group.map_ids.contains(&point.map_id))
            .collect(),
        None => Vec::new(),
    };
    if same_map.len() == 1 {
        return same_map.first().map(|point| {
            save_point_reference(point.map_id, point.marker.cell, Some(&point.marker.name))
        });
    }
    let saved_stations: Vec<&SavePointReference> = stations
        .iter()
        .filter_map(|station| {
            if station.do_action == PlanStationAction::Save
                && let StationTarget::SavePoint(reference) = &station.target
            {
                Some(reference)
            } else {
                None
            }
        })
        .collect();
    if saved_stations.len() == 1 {
        return saved_stations
            .first()
            .map(|point| save_point_reference(point.map_id, point.cell, point.name.as_deref()));
    }
    if same_map.len() > 1 {
        push_issue(
            issues,
            ConversionIssueKind::Ambiguous,
            &context.with_action("boss"),
            format!(
                "首领 {} 所在图有 {} 个存档点，不能任选一个。",
                target.group_id,
                same_map.len()
            ),
            same_map
                .iter()
                .map(|point| {
                    format!(
                        "存档点 地图 {} {}「{}」",
                        point.map_id,
                        cell_text(point.marker.cell),
                        point.marker.name
                    )
                })
                .collect(),
        );
        return None;
    }
    if saved_stations.len() > 1 {
        push_issue(
            issues,
            ConversionIssueKind::Ambiguous,
            &context.with_action("boss"),
            format!(
                "段内有 {} 个存档站，不能确定首领前用哪一个。",
                saved_stations.len()
            ),
            saved_stations
                .iter()
                .map(|point| format!("存档点 地图 {} {}", point.map_id, cell_text(point.cell)))
                .collect(),
        );
        return None;
    }
    push_issue(
        issues,
        ConversionIssueKind::NotFound,
        &context.with_action("boss"),
        format!(
            "首领 {} 的图及其之前没有能唯一确定的存档点，saveFirst 填不了。",
            target.group_id
        ),
        Vec::new(),
    );
    None
}

fn bosses_of(
    value: Option<&Value>,
    groups: &[BossGroupCandidate],
    stations: &[PlanStation],
    data: &GameData,
    context: &IssueContext,
    issues: &mut Vec<ConversionIssue>,
) -> Vec<PlanBoss> {
    let Some(value) = value else {
        return Vec::new();
    };
    let Some(items) = value.as_array() else {
        push_issue(
            issues,
            ConversionIssueKind::Invalid,
            context,
            "bosses 要写成数组。",
            Vec::new(),
        );
        return Vec::new();
    };
    let mut bosses = Vec::new();
    for raw in items {
        let Some(record) = raw.as_object() else {
            push_issue(
                issues,
                ConversionIssueKind::Invalid,
                context,
                "bosses 里有一项不是对象。",
                Vec::new(),
            );
            continue;
        };
        let name = record.get("name").and_then(Value::as_str);
        let map_id_value = num_value(record.get("map"));
        let Some(name) = name else {
            push_issue(
                issues,
                ConversionIssueKind::Invalid,
                context,
                "首领表缺 name。",
                Vec::new(),
            );
            continue;
        };
        if map_id_value.is_some() && !is_positive_integer_f64(map_id_value) {
            push_issue(
                issues,
                ConversionIssueKind::Invalid,
                context,
                format!("首领「{name}」的 map 不是地图号。"),
                Vec::new(),
            );
            continue;
        }
        let map_id = if is_positive_integer_f64(map_id_value) {
            map_id_value.and_then(f64_to_i64)
        } else {
            None
        };
        let Some(target) = boss_group_for_name(groups, name, map_id, context, issues) else {
            continue;
        };
        let tables = tables_of(record.get("tables"), context, issues);
        if tables.is_empty() {
            continue;
        }
        let save_first = if record.get("saveFirst").and_then(Value::as_bool) == Some(true) {
            save_first_of(&target, groups, stations, data, context, issues)
        } else {
            None
        };
        let heal_first = record.get("healFirst").and_then(Value::as_bool) == Some(true);
        let notes = record
            .get("notes")
            .and_then(Value::as_str)
            .map(str::to_owned);
        bosses.push(PlanBoss {
            target,
            heal_first,
            save_first,
            tables,
            notes,
        });
    }
    bosses
}

fn growth_of(
    value: Option<&Value>,
    data: &GameData,
    context: &IssueContext,
    issues: &mut Vec<ConversionIssue>,
) -> Vec<ChapterGrowthTarget> {
    let Some(value) = value else {
        return Vec::new();
    };
    let Some(items) = value.as_array() else {
        push_issue(
            issues,
            ConversionIssueKind::Invalid,
            context,
            "growth 要写成数组。",
            Vec::new(),
        );
        return Vec::new();
    };
    let mut growth = Vec::new();
    for raw in items {
        let Some(record) = raw.as_object() else {
            push_issue(
                issues,
                ConversionIssueKind::Invalid,
                context,
                "growth 里有一项不是对象。",
                Vec::new(),
            );
            continue;
        };
        let before_value = num_value(record.get("before"));
        let level_value = num_value(record.get("level"));
        let gil_value = num_value(record.get("gil"));
        let max_minutes_value = num_value(record.get("maxMinutes"));
        let where_text = record.get("where").and_then(Value::as_str);
        let Some(before) = non_negative_integer_i64(before_value) else {
            push_issue(
                issues,
                ConversionIssueKind::Invalid,
                context,
                "growth 缺 before 或 where。",
                Vec::new(),
            );
            continue;
        };
        let Some(where_text) = where_text else {
            push_issue(
                issues,
                ConversionIssueKind::Invalid,
                context,
                "growth 缺 before 或 where。",
                Vec::new(),
            );
            continue;
        };
        if level_value.is_none() && gil_value.is_none() {
            push_issue(
                issues,
                ConversionIssueKind::Invalid,
                context,
                "growth 至少要写 level 或 gil。",
                Vec::new(),
            );
            continue;
        }
        let target = match parse_target(where_text) {
            Ok(target) => target,
            Err(reason) => {
                push_issue(
                    issues,
                    ConversionIssueKind::Invalid,
                    context,
                    format!("growth.where 读不懂：{reason}"),
                    Vec::new(),
                );
                continue;
            }
        };
        let Some(map) = map_lookup(data, target.map_id) else {
            push_issue(
                issues,
                ConversionIssueKind::MapMissing,
                context,
                format!("growth 的地图 {} 不存在。", format_js_number(target.map_id)),
                Vec::new(),
            );
            continue;
        };
        let level = positive_integer_i64(level_value);
        let gil = positive_integer_i64(gil_value);
        let max_minutes = match max_minutes_value {
            Some(value) if value > 0.0 => value,
            _ => 10.0,
        };
        growth.push(ChapterGrowthTarget {
            before,
            level,
            gil,
            where_map: map_reference(&map),
            why: record
                .get("why")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_owned(),
            max_minutes,
        });
    }
    growth
}

fn fallback_of(
    value: Option<&Value>,
    data: &GameData,
    context: &IssueContext,
    issues: &mut Vec<ConversionIssue>,
) -> ChapterFallback {
    let Some(record) = value.and_then(Value::as_object) else {
        push_issue(
            issues,
            ConversionIssueKind::Invalid,
            context,
            "fallback 要写成对象，已用保守默认值。",
            Vec::new(),
        );
        return ChapterFallback {
            retries: 0,
            boss_lost: ChapterBossLostFallback {
                levels: 1,
                where_map: None,
                tries: 0,
            },
            skip_optional: true,
            heal_below_pct: 30.0,
        };
    };
    let boss_lost = record.get("bossLost").and_then(Value::as_object);
    let where_text = boss_lost
        .and_then(|value| value.get("where"))
        .and_then(Value::as_str);
    let mut where_ref = None;
    if let Some(where_text) = where_text {
        match parse_target(where_text) {
            Err(reason) => push_issue(
                issues,
                ConversionIssueKind::Invalid,
                context,
                format!("fallback.bossLost.where 读不懂：{reason}"),
                Vec::new(),
            ),
            Ok(target) => match map_lookup(data, target.map_id) {
                Some(map) => where_ref = Some(map_reference(&map)),
                None => push_issue(
                    issues,
                    ConversionIssueKind::MapMissing,
                    context,
                    format!(
                        "fallback 的地图 {} 不存在。",
                        format_js_number(target.map_id)
                    ),
                    Vec::new(),
                ),
            },
        }
    }
    let retries = non_negative_integer_i64(num_value(record.get("retries"))).unwrap_or(0);
    let levels = positive_integer_i64(boss_lost.and_then(|value| num_value(value.get("levels"))))
        .unwrap_or(1);
    let tries = non_negative_integer_i64(boss_lost.and_then(|value| num_value(value.get("tries"))))
        .unwrap_or(0);
    let heal_below_pct = match num_value(record.get("healBelowPct")) {
        Some(value) if (10.0..=60.0).contains(&value) => value,
        _ => 30.0,
    };
    let skip_optional = !matches!(record.get("skipOptional"), Some(Value::Bool(false)));
    ChapterFallback {
        retries,
        boss_lost: ChapterBossLostFallback {
            levels,
            where_map: where_ref,
            tries,
        },
        skip_optional,
        heal_below_pct,
    }
}

fn skipped_of(
    value: Option<&Value>,
    data: &GameData,
    groups: &[BossGroupCandidate],
    context: &IssueContext,
    issues: &mut Vec<ConversionIssue>,
) -> Vec<ChapterSkipped> {
    let Some(value) = value else {
        return Vec::new();
    };
    let Some(items) = value.as_array() else {
        push_issue(
            issues,
            ConversionIssueKind::Invalid,
            context,
            "skipped 要写成数组。",
            Vec::new(),
        );
        return Vec::new();
    };
    let mut skipped = Vec::new();
    for raw in items {
        let Some(record) = raw.as_object() else {
            push_issue(
                issues,
                ConversionIssueKind::Skipped,
                context,
                "skipped 里有一项不是对象。",
                Vec::new(),
            );
            continue;
        };
        let kind = record.get("kind").and_then(Value::as_str);
        let name = record.get("name").and_then(Value::as_str);
        let why = record
            .get("why")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let where_text = record.get("where").and_then(Value::as_str);
        match kind {
            Some("bestiary") => {
                let Some(name) = name else {
                    push_issue(
                        issues,
                        ConversionIssueKind::Skipped,
                        context,
                        "bestiary 跳过项缺 name。",
                        Vec::new(),
                    );
                    continue;
                };
                let trimmed = js_trim(name);
                let (had_book, book_id, monster_name) =
                    match bestiary_name_regex().captures(trimmed) {
                        Some(caps) => {
                            let digits = caps.get(1).map_or("", |group| group.as_str());
                            let rest = caps.get(2).map_or("", |group| group.as_str());
                            let book = digits.parse::<f64>().ok().and_then(f64_to_i64);
                            (true, book, js_trim(rest).to_owned())
                        }
                        None => (false, None, trimmed.to_owned()),
                    };
                let rows: Vec<MonsterRow> = if had_book {
                    match book_id {
                        Some(id) => monsters_by_book_id(data, id)
                            .values
                            .into_iter()
                            .filter(|monster| {
                                monster_name.is_empty()
                                    || monster.name.as_deref() == Some(monster_name.as_str())
                            })
                            .collect(),
                        None => Vec::new(),
                    }
                } else {
                    data.monsters
                        .iter()
                        .filter(|monster| monster.name.as_deref() == Some(monster_name.as_str()))
                        .cloned()
                        .collect()
                };
                let ids = unique_ids(rows.iter().map(|row| row.id));
                let normal_ids = if ids.len() > 1 {
                    unique_ids(
                        rows.iter()
                            .filter(|row| row.boss != Some(true))
                            .map(|row| row.id),
                    )
                } else {
                    ids
                };
                if let [only] = normal_ids.as_slice() {
                    skipped.push(ChapterSkipped::Bestiary {
                        monster_id: *only,
                        name: Some(name.to_owned()),
                        why,
                    });
                } else {
                    let issue_kind = if normal_ids.is_empty() {
                        ConversionIssueKind::NotFound
                    } else {
                        ConversionIssueKind::Ambiguous
                    };
                    let reason = if normal_ids.is_empty() {
                        format!("图鉴「{name}」在游戏数据里找不到。")
                    } else {
                        format!(
                            "图鉴「{name}」对到 {} 个普通怪物编号，不能任选一条。",
                            normal_ids.len()
                        )
                    };
                    push_issue(
                        issues,
                        issue_kind,
                        context,
                        reason,
                        rows.iter()
                            .map(|row| {
                                format!("{}「{}」", row.id, row.name.as_deref().unwrap_or(""))
                            })
                            .collect(),
                    );
                }
            }
            Some("blueMagic") => {
                let Some(name) = name else {
                    push_issue(
                        issues,
                        ConversionIssueKind::Skipped,
                        context,
                        "blueMagic 跳过项缺 name。",
                        Vec::new(),
                    );
                    continue;
                };
                if let Some(content_id) = magic_id_of(name, data, context, issues) {
                    skipped.push(ChapterSkipped::BlueMagic {
                        content_id,
                        name: Some(name.to_owned()),
                        why,
                    });
                }
            }
            Some("shop") => {
                let Some(where_text) = where_text else {
                    push_issue(
                        issues,
                        ConversionIssueKind::Skipped,
                        context,
                        format!("商店跳过项「{}」缺 where。", name.unwrap_or("")),
                        Vec::new(),
                    );
                    continue;
                };
                let target = match parse_target(where_text) {
                    Ok(target) => target,
                    Err(reason) => {
                        push_issue(
                            issues,
                            ConversionIssueKind::Skipped,
                            context,
                            format!("商店跳过项的 where 读不懂：{reason}"),
                            Vec::new(),
                        );
                        continue;
                    }
                };
                let Some(map) = map_lookup(data, target.map_id) else {
                    push_issue(
                        issues,
                        ConversionIssueKind::MapMissing,
                        context,
                        format!(
                            "商店跳过项的地图 {} 不存在。",
                            format_js_number(target.map_id)
                        ),
                        Vec::new(),
                    );
                    continue;
                };
                let ids = match target.cell {
                    None => unique_shop_ids(map.file.npcs.iter().map(|npc| npc.shop_id)),
                    Some(cell) => match cell_source(data, &map, cell) {
                        Some(source) => {
                            unique_shop_ids(source.npcs.iter().map(|npc| npc.npc.shop_id))
                        }
                        None => Vec::new(),
                    },
                };
                if let [only] = ids.as_slice() {
                    skipped.push(ChapterSkipped::Shop {
                        target: shop_reference(*only),
                        why,
                    });
                } else {
                    let issue_kind = if ids.is_empty() {
                        ConversionIssueKind::NotFound
                    } else {
                        ConversionIssueKind::Ambiguous
                    };
                    let map_text = format_js_number(target.map_id);
                    let reason = if ids.is_empty() {
                        format!("地图 {map_text} 上没有带商店编号的店员。")
                    } else {
                        format!("地图 {map_text} 上有 {} 家商店，不能任选一条。", ids.len())
                    };
                    push_issue(
                        issues,
                        issue_kind,
                        context,
                        reason,
                        ids.iter().map(|id| format!("商店 {id}")).collect(),
                    );
                }
            }
            Some("boss") => {
                let Some(name) = name else {
                    push_issue(
                        issues,
                        ConversionIssueKind::Skipped,
                        context,
                        "boss 跳过项缺 name。",
                        Vec::new(),
                    );
                    continue;
                };
                if let Some(target) = boss_group_for_name(groups, name, None, context, issues) {
                    skipped.push(ChapterSkipped::Boss { target, why });
                }
            }
            Some("chest") | Some("hidden") => {
                let kind_text = kind.unwrap_or("");
                push_issue(
                    issues,
                    ConversionIssueKind::Unsupported,
                    context,
                    format!(
                        "旧跳过项只有名字「{}」和位置「{}」，没有旗标、格子或内容编号，v2 的 {kind_text} 引用对不上。",
                        name.unwrap_or(""),
                        where_text.unwrap_or("无")
                    ),
                    Vec::new(),
                );
            }
            _ => {
                push_issue(
                    issues,
                    ConversionIssueKind::Skipped,
                    context,
                    format!("跳过项的 kind「{}」不认识。", kind.unwrap_or("")),
                    Vec::new(),
                );
            }
        }
    }
    skipped
}

fn segment_of(
    raw: &Value,
    index: usize,
    data: &GameData,
    groups: &[BossGroupCandidate],
    issues: &mut Vec<ConversionIssue>,
    source_counts: &mut Vec<i64>,
) -> SegmentPlan {
    let index_i = index as i64;
    let Some(record) = raw.as_object() else {
        let context = IssueContext {
            segment: Some(index_i),
            station: None,
            section: None,
            action: None,
            to: None,
        };
        push_issue(
            issues,
            ConversionIssueKind::Invalid,
            &context,
            "段不是对象。",
            Vec::new(),
        );
        source_counts.push(0);
        return SegmentPlan {
            version: 2,
            index: index_i,
            section: format!("第 {} 段", index + 1),
            goal: "旧计划段读不懂".to_owned(),
            prep: empty_prep(),
            stations: Vec::new(),
            battle: Vec::new(),
            bosses: Vec::new(),
            turn_back: Vec::new(),
            notes: None,
            dropped: None,
        };
    };
    let section = record
        .get("section")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .unwrap_or_else(|| format!("第 {} 段", index + 1));
    let context = IssueContext {
        segment: Some(index_i),
        station: None,
        section: Some(section.clone()),
        action: None,
        to: None,
    };
    let station_values: &[Value] = match record.get("stations") {
        Some(Value::Array(items)) => items.as_slice(),
        _ => {
            push_issue(
                issues,
                ConversionIssueKind::Invalid,
                &context,
                "stations 要写成数组。",
                Vec::new(),
            );
            &[]
        }
    };
    source_counts.push(station_values.len() as i64);
    let mut stations: Vec<PlanStation> = Vec::new();
    for (station_index, station) in station_values.iter().enumerate() {
        let mut station_context = context.clone();
        station_context.station = Some(station_index as i64);
        if let Some(converted) = convert_station(
            station,
            data,
            &station_context,
            issues,
            stations.len() as i64,
        ) {
            stations.push(converted);
        }
    }
    let battle = battles_of(record.get("battle"), &context, issues);
    let bosses = bosses_of(
        record.get("bosses"),
        groups,
        &stations,
        data,
        &context,
        issues,
    );
    let turn_back = turn_back_of(record.get("turnBack"), &context, issues);
    let dropped = dropped_of(record.get("dropped"), data, &context, issues);
    let goal = record
        .get("goal")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .unwrap_or_else(|| section.clone());
    let prep = prep_of(record.get("prep"), data, &stations, &context, issues);
    let notes = record
        .get("notes")
        .and_then(Value::as_str)
        .map(str::to_owned);
    let dropped = if dropped.is_empty() {
        None
    } else {
        Some(dropped)
    };
    SegmentPlan {
        version: 2,
        index: index_i,
        section,
        goal,
        prep,
        stations,
        battle,
        bosses,
        turn_back,
        notes,
        dropped,
    }
}

fn empty_counts() -> ConversionIssueCounts {
    ConversionIssueCounts::default()
}

/// Convert one v1 chapter plan. Errors only when the top-level plan itself is unreadable.
pub fn convert_v1_plan(v1: &Value, data: &GameData) -> Result<PlanConversion, ConversionError> {
    let Some(root) = v1.as_object() else {
        return Err(ConversionError::new("旧章计划不是 JSON 对象。"));
    };
    if !is_number_equal(root.get("version"), 1.0) {
        return Err(ConversionError::new(format!(
            "旧章计划的 version 要不是 1，收到 {}。",
            js_string(root.get("version"))
        )));
    }
    let Some(chapter) = positive_integer_i64(num_value(root.get("chapter"))) else {
        return Err(ConversionError::new("旧章计划缺有效的 chapter。"));
    };
    let Some(goal) = root.get("goal").and_then(Value::as_str) else {
        return Err(ConversionError::new("旧章计划缺 goal。"));
    };
    if js_trim(goal).is_empty() {
        return Err(ConversionError::new("旧章计划缺 goal。"));
    }
    let Some(segments) = root.get("segments").and_then(Value::as_array) else {
        return Err(ConversionError::new("旧章计划没有 segments。"));
    };
    if segments.is_empty() {
        return Err(ConversionError::new("旧章计划没有 segments。"));
    }

    let mut issues: Vec<ConversionIssue> = Vec::new();
    let groups = boss_groups(data);
    let mut source_counts: Vec<i64> = Vec::new();
    let mut segment_plans = Vec::with_capacity(segments.len());
    for (index, raw) in segments.iter().enumerate() {
        segment_plans.push(segment_of(
            raw,
            index,
            data,
            &groups,
            &mut issues,
            &mut source_counts,
        ));
    }
    let chapter_context = IssueContext::chapter();
    let growth = growth_of(root.get("growth"), data, &chapter_context, &mut issues);
    let fallback = fallback_of(root.get("fallback"), data, &chapter_context, &mut issues);
    let skipped = skipped_of(
        root.get("skipped"),
        data,
        &groups,
        &chapter_context,
        &mut issues,
    );
    let end_event: Option<EventReference> = match root.get("endEvent") {
        Some(value)
            if is_station_target(value)
                && value.get("kind").and_then(Value::as_str) == Some("event") =>
        {
            serde_json::from_value::<EventReference>(value.clone()).ok()
        }
        _ => None,
    };
    if end_event.is_none() {
        push_issue(
            &mut issues,
            ConversionIssueKind::Invalid,
            &chapter_context,
            "旧计划转 v2 必须补 endEvent（本章收尾剧情引用）。",
            Vec::new(),
        );
    }
    let skipped = if skipped.is_empty() {
        None
    } else {
        Some(skipped)
    };
    let plan = ChapterPlan {
        version: 2,
        chapter,
        goal: goal.to_owned(),
        end_event,
        segments: segment_plans,
        growth,
        fallback,
        skipped,
        notes: root.get("notes").and_then(Value::as_str).map(str::to_owned),
    };
    let mut counts = empty_counts();
    for issue in &issues {
        counts.increment(issue.kind);
    }
    let segment_stats: Vec<SegmentConversionStats> = plan
        .segments
        .iter()
        .enumerate()
        .map(|(index, segment)| SegmentConversionStats {
            index: index as i64,
            section: segment.section.clone(),
            stations: source_counts.get(index).copied().unwrap_or(0),
            converted: segment.stations.len() as i64,
            issues: issues
                .iter()
                .filter(|issue| issue.segment == Some(index as i64))
                .count() as i64,
        })
        .collect();
    let stations = segment_stats.iter().map(|segment| segment.stations).sum();
    let converted = segment_stats.iter().map(|segment| segment.converted).sum();
    let stats = ConversionStats {
        segments: segment_stats,
        stations,
        converted,
        issues: counts,
    };
    Ok(PlanConversion {
        plan,
        issues,
        stats,
    })
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;
    use std::sync::{Arc, OnceLock};

    use ffpr_data::query::{GameData, load_game_data};
    use ffpr_data::shared::Env;
    use serde::Serialize;
    use serde_json::{Value, json};

    use crate::plan::types::{PlanChoose, PlanStation, PlanStationAction};
    use crate::plan::validate::validate_chapter_plan;

    use super::{
        CONVERSION_ISSUE_KINDS, ChapterSkipped, ConversionIssue, ConversionIssueCounts,
        ConversionIssueKind, PlanConversion, convert_v1_plan,
    };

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

    fn fixture_data() -> Arc<GameData> {
        static DATA: OnceLock<Arc<GameData>> = OnceLock::new();
        DATA.get_or_init(|| {
            let root = fixture_root();
            let root_text = root.to_string_lossy().into_owned();
            let env = Env::from_pairs([
                ("FFPR_DEPS", root_text.as_str()),
                ("FFPR_GAME_EXPORT", root_text.as_str()),
            ]);
            load_game_data("ff1", &env).expect("fixture game data loads")
        })
        .clone()
    }

    fn fixture_plan() -> Value {
        static PLAN: OnceLock<Value> = OnceLock::new();
        PLAN.get_or_init(|| {
            let path = fixture_root().join("v1-plan.json");
            let text = fs::read_to_string(path).expect("read fixture v1 plan");
            serde_json::from_str(&text).expect("parse fixture v1 plan")
        })
        .clone()
    }

    fn to_json<T: Serialize>(value: &T) -> Value {
        serde_json::to_value(value).expect("serialize value")
    }

    fn station_by_why<'a>(result: &'a PlanConversion, why: &str) -> &'a PlanStation {
        for segment in &result.plan.segments {
            if let Some(station) = segment
                .stations
                .iter()
                .find(|candidate| candidate.why.as_deref() == Some(why))
            {
                return station;
            }
        }
        panic!("没有找到测试站「{why}」");
    }

    fn issue_at(result: &PlanConversion, station: i64) -> Option<&ConversionIssue> {
        result
            .issues
            .iter()
            .find(|issue| issue.station == Some(station))
    }

    #[test]
    fn unique_hits_convert_to_game_data_references() {
        let data = fixture_data();
        let plan = fixture_plan();
        let conversion = convert_v1_plan(&plan, &data).expect("fixture plan converts");
        assert_eq!(conversion.plan.version, 2);
        assert_eq!(conversion.plan.chapter, 1);
        assert_eq!(
            to_json(&station_by_why(&conversion, "唯一宝箱").target),
            json!({
                "kind": "chest",
                "mapId": 1,
                "flagId": 11,
                "name": "测试宝箱甲",
            })
        );
        assert_eq!(
            to_json(&station_by_why(&conversion, "多层地图宝箱").target),
            json!({
                "kind": "chest",
                "mapId": 1,
                "flagId": 15,
                "name": "测试多层宝箱",
            })
        );
        assert_eq!(
            to_json(&station_by_why(&conversion, "隐藏宝箱").target),
            json!({
                "kind": "hiddenItem",
                "mapId": 1,
                "flagId": 14,
            })
        );
        assert_eq!(
            to_json(&station_by_why(&conversion, "无旗标隐藏道具").target),
            json!({
                "kind": "hiddenItem",
                "mapId": 1,
                "cell": [4, 4],
                "contentId": 41,
            })
        );
        assert_eq!(
            to_json(&station_by_why(&conversion, "唯一 NPC").target),
            json!({
                "kind": "npc",
                "mapId": 1,
                "file": "entity_default.json",
                "entityId": 42,
                "name": "测试路人丙",
            })
        );
        assert_eq!(
            to_json(&station_by_why(&conversion, "唯一剧情事件").target),
            json!({
                "kind": "event",
                "mapId": 1,
                "file": "ev_town.json",
                "entityId": 7,
                "name": "测试剧情甲",
            })
        );
        let mechanism = station_by_why(&conversion, "机关事件");
        assert_eq!(mechanism.do_action, PlanStationAction::Talk);
        assert_eq!(
            to_json(&mechanism.target),
            json!({
                "kind": "event",
                "mapId": 1,
                "file": "ev_switch.json",
                "entityId": 30,
                "name": "测试机关扉",
            })
        );
        assert_eq!(
            to_json(&station_by_why(&conversion, "首领事件").target),
            json!({
                "kind": "boss",
                "groupId": 701,
                "name": "测试首领战",
            })
        );
        assert_eq!(
            to_json(&station_by_why(&conversion, "存档点").target),
            json!({
                "kind": "savePoint",
                "mapId": 1,
                "cell": [0, 1],
                "name": "测试存档点",
            })
        );
        assert_eq!(
            to_json(&station_by_why(&conversion, "回复点").target),
            json!({
                "kind": "restorePoint",
                "mapId": 1,
                "cell": [0, 2],
                "name": "测试回复点",
            })
        );
        assert_eq!(
            to_json(&station_by_why(&conversion, "商店").target),
            json!({
                "kind": "shop",
                "shopId": 100,
            })
        );
        assert_eq!(
            to_json(&station_by_why(&conversion, "唯一出口").target),
            json!({
                "kind": "exit",
                "mapId": 1,
                "cell": [15, 15],
                "name": "去测试洞窟",
                "toMap": 2,
                "toPoint": 3,
            })
        );
        assert_eq!(
            to_json(&station_by_why(&conversion, "整张地图移动").target),
            json!({
                "kind": "map",
                "mapId": 2,
                "name": "测试洞窟",
            })
        );
        assert_eq!(
            to_json(&station_by_why(&conversion, "整张地图存档").target),
            json!({
                "kind": "map",
                "mapId": 1,
                "name": "测试镇",
            })
        );
        let grind = station_by_why(&conversion, "刷图鉴和青魔法");
        assert_eq!(grind.do_action, PlanStationAction::Grind);
        assert_eq!(
            to_json(grind.until.as_ref().expect("grind until")),
            json!({ "bestiary": [500], "blueMagic": [30], "minutes": 5 })
        );
        let choose = station_by_why(&conversion, "回答 NPC 选项");
        assert_eq!(choose.do_action, PlanStationAction::Choose);
        assert_eq!(choose.choose, Some(PlanChoose::Text("是".to_owned())));
    }

    #[test]
    fn multiple_matches_empty_cells_walls_missing_maps_and_unreadable_stations_stay_unconverted_with_chinese_reasons()
     {
        let data = fixture_data();
        let plan = fixture_plan();
        let conversion = convert_v1_plan(&plan, &data).expect("fixture plan converts");
        for station in [3_i64, 4, 6, 15] {
            let issue = issue_at(&conversion, station)
                .unwrap_or_else(|| panic!("第 {station} 站要有问题记录"));
            assert_eq!(issue.kind, ConversionIssueKind::Ambiguous);
            assert!(issue.candidates.len() >= 2, "第 {station} 站要列出候选");
            assert_eq!(issue.segment, Some(0));
        }
        let wall = issue_at(&conversion, 10).expect("wall issue");
        assert_eq!(wall.kind, ConversionIssueKind::Wall);
        assert!(
            wall.candidates
                .iter()
                .any(|candidate| candidate.contains("测试首领战"))
        );
        assert_eq!(
            issue_at(&conversion, 19).map(|issue| issue.kind),
            Some(ConversionIssueKind::NotFound)
        );
        assert_eq!(
            issue_at(&conversion, 21).map(|issue| issue.kind),
            Some(ConversionIssueKind::MapMissing)
        );
        assert_eq!(
            issue_at(&conversion, 22).map(|issue| issue.kind),
            Some(ConversionIssueKind::UnknownAction)
        );
        assert_eq!(
            issue_at(&conversion, 23).map(|issue| issue.kind),
            Some(ConversionIssueKind::Invalid)
        );
        assert_eq!(issue_at(&conversion, 24), None);
        assert_eq!(conversion.plan.segments[0].stations.len(), 16);
        let segment_stats = &conversion.stats.segments[0];
        assert_eq!(segment_stats.stations, 25);
        assert_eq!(conversion.stats.converted, 16);
        assert_eq!(segment_stats.issues, 9);
    }

    #[test]
    fn rule_tables_growth_fallback_and_skipped_entries_convert_to_references_and_ids() {
        let data = fixture_data();
        let plan = fixture_plan();
        let conversion = convert_v1_plan(&plan, &data).expect("fixture plan converts");
        let segment = &conversion.plan.segments[0];
        assert_eq!(
            to_json(&segment.battle[0].tables[0]),
            json!({
                "version": 2,
                "summary": "测试普攻",
                "roles": {},
                "reactions": [],
                "phases": [],
                "rules": [{ "who": "all", "do": "攻击" }],
            })
        );
        let boss = &segment.bosses[0];
        assert_eq!(
            to_json(&boss.target),
            json!({
                "kind": "boss",
                "groupId": 701,
                "name": "测试怪影",
            })
        );
        assert!(boss.heal_first);
        assert_eq!(
            to_json(boss.save_first.as_ref().expect("boss save first")),
            json!({
                "kind": "savePoint",
                "mapId": 1,
                "cell": [0, 1],
                "name": "测试存档点",
            })
        );
        assert_eq!(
            to_json(&segment.prep.buy),
            json!([{
                "item": "测试药水",
                "count": 1,
                "shop": { "kind": "shop", "shopId": 100 },
                "clerk": {
                    "kind": "npc",
                    "mapId": 1,
                    "file": "entity_default.json",
                    "entityId": 35,
                    "name": "测试店员",
                },
            }])
        );
        assert_eq!(segment.turn_back.len(), 2);
        assert_eq!(
            to_json(&segment.dropped.as_ref().expect("dropped stations")[0].target),
            json!({
                "kind": "chest",
                "mapId": 1,
                "flagId": 11,
                "name": "测试宝箱甲",
            })
        );
        assert_eq!(
            to_json(&conversion.plan.growth[0].where_map),
            json!({
                "kind": "map",
                "mapId": 2,
                "name": "测试洞窟",
            })
        );
        assert_eq!(
            to_json(
                &conversion
                    .plan
                    .fallback
                    .boss_lost
                    .where_map
                    .as_ref()
                    .expect("fallback bossLost where")
            ),
            json!({
                "kind": "map",
                "mapId": 2,
                "name": "测试洞窟",
            })
        );
        assert_eq!(conversion.plan.fallback.retries, 2);
        let skipped = conversion.plan.skipped.as_ref().expect("skipped entries");
        let kinds: Vec<String> = skipped
            .iter()
            .map(|entry| match entry {
                ChapterSkipped::Bestiary { .. } => "bestiary",
                ChapterSkipped::BlueMagic { .. } => "blueMagic",
                ChapterSkipped::Shop { .. } => "shop",
                ChapterSkipped::Boss { .. } => "boss",
                ChapterSkipped::Hidden { .. } => "hidden",
                ChapterSkipped::Chest { .. } => "chest",
            })
            .map(str::to_owned)
            .collect();
        assert_eq!(kinds, vec!["bestiary", "blueMagic", "shop", "boss"]);
        assert_eq!(
            to_json(&skipped[0]),
            json!({
                "kind": "bestiary",
                "monsterId": 50,
                "name": "500 测试怪",
                "why": "测试跳过图鉴",
            })
        );
        assert_eq!(
            to_json(&skipped[1]),
            json!({
                "kind": "blueMagic",
                "contentId": 30,
                "name": "Test Spark",
                "why": "测试跳过青魔法",
            })
        );
        assert_eq!(
            to_json(&skipped[2]),
            json!({
                "kind": "shop",
                "target": { "kind": "shop", "shopId": 100 },
                "why": "测试跳过商店",
            })
        );
        assert!(matches!(skipped[3], ChapterSkipped::Boss { .. }));
        assert_eq!(
            conversion
                .stats
                .issues
                .count(ConversionIssueKind::Unsupported),
            2
        );
    }

    #[test]
    fn converted_v2_plan_passes_structural_validation() {
        let data = fixture_data();
        let plan = fixture_plan();
        let conversion = convert_v1_plan(&plan, &data).expect("fixture plan converts");
        let plan_value = to_json(&conversion.plan);
        let validation = validate_chapter_plan(&plan_value);
        assert!(validation.ok, "{}", validation.problems.join("\n"));
        assert_eq!(
            conversion.plan.segments[0].stations.len() as i64,
            conversion.stats.converted
        );
        for kind in CONVERSION_ISSUE_KINDS {
            let count: i64 = conversion.stats.issues.count(kind);
            assert!(count >= 0);
        }
        let _: ConversionIssueCounts = conversion.stats.issues;
    }

    #[test]
    fn legacy_per_character_rule_tables_convert_to_v2_rule_tables() {
        let data = fixture_data();
        let mut clone = fixture_plan();
        clone["segments"][0]["battle"][0]["tables"] = json!([{ "角色甲": [{ "do": "攻击" }] }]);
        let result = convert_v1_plan(&clone, &data).expect("legacy table converts");
        assert_eq!(
            to_json(&result.plan.segments[0].battle[0].tables[0]),
            json!({
                "version": 2,
                "roles": {},
                "reactions": [],
                "phases": [],
                "rules": [{ "who": "角色甲", "do": "攻击" }],
            })
        );
        assert_eq!(
            result
                .issues
                .iter()
                .filter(|issue| issue.kind == ConversionIssueKind::Rules)
                .count(),
            0
        );
    }

    #[test]
    fn unparseable_rule_tables_are_reported_and_dropped() {
        let data = fixture_data();
        let mut clone = fixture_plan();
        clone["segments"][0]["battle"][0]["tables"] = json!([{ "version": 1 }]);
        let result = convert_v1_plan(&clone, &data).expect("plan converts with issue");
        let issue = result
            .issues
            .iter()
            .find(|candidate| candidate.kind == ConversionIssueKind::Rules)
            .expect("rules issue");
        assert!(issue.reason.contains("规则表解析不了"));
        assert_eq!(result.plan.segments[0].battle.len(), 0);
    }

    #[test]
    fn purchase_items_with_no_selling_shop_are_reported_without_guessing() {
        let data = fixture_data();
        let mut clone = fixture_plan();
        clone["segments"][0]["prep"]["buy"] = json!([{ "item": "测试闪光", "count": 1 }]);
        let result = convert_v1_plan(&clone, &data).expect("plan converts with issue");
        let issue = result
            .issues
            .iter()
            .find(|candidate| candidate.reason.contains("测试闪光"))
            .expect("purchase issue");
        assert_eq!(issue.kind, ConversionIssueKind::NotFound);
        assert_eq!(result.plan.segments[0].prep.buy.len(), 0);
    }

    #[test]
    fn boss_save_first_without_a_unique_save_point_stays_null_and_is_reported() {
        let data = fixture_data();
        let mut clone = fixture_plan();
        clone["segments"][0]["bosses"][0]["saveFirst"] = json!(true);
        let stations = clone["segments"][0]["stations"]
            .as_array_mut()
            .expect("fixture stations array");
        stations.retain(|entry| entry.get("do").and_then(Value::as_str) != Some("save"));
        let mut without_save_points = (*data).clone();
        without_save_points.save_points.clear();
        let result =
            convert_v1_plan(&clone, &without_save_points).expect("plan converts with issue");
        let issue = result
            .issues
            .iter()
            .find(|candidate| candidate.reason.contains("saveFirst 填不了"))
            .expect("saveFirst issue");
        assert_eq!(issue.kind, ConversionIssueKind::NotFound);
        assert!(result.plan.segments[0].bosses[0].save_first.is_none());
    }
}
