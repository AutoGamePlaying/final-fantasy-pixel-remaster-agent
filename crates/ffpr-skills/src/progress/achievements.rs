//! Achievement progress for the current save: the save layer of the design's two layers
//! (design §13.2). The Steam list is fixed; the per-save side comes from the bridge's
//! `achievements` query, read from the game's save data instead of `AchievementManager.values`,
//! which (like Steam) never goes backwards and is shared by every save. The typed reply comes
//! from `ffpr_io::replies` and the per-game list from `<deps>/profiles`. Migrated from the old
//! `engine/achievements.ts`; the dated live-dump comments are kept because they explain why a
//! rule looks odd.
//!
//! Corresponds to TypeScript `src/skills/progress/achievements.ts`
//! (`docs/migration-plan.md` §2 principle 6, §3, §6 M5).

use std::collections::{BTreeMap, HashMap, HashSet};

use ffpr_data::shared::{UnknownGame, by_key};
use ffpr_io::replies::{
    AchievementAccount, AchievementBestiaryEntry, AchievementDefinition, AchievementSave,
    AchievementTreasure, Achievements, MonsterInfo, parse_achievements,
};
use ffpr_io::{GameClientError, GameIO};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use super::bestiary::{element_names, format_monster_details, monster_status};
use super::profiles::{AchievementInfo, AreaGoalKind, GameProfile, OneTimePlace};

/// `TreasureBox.TreasureType`: which rows are chests and which are hidden items. 10-27 live dump:
/// type 1 totals 225 (Steam's `treasure_box_225`), and the per-place opens add up to the game's
/// `GetOpenChestCount` (21) and `GetOpenHiddenItemCount` (5).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TreasureKinds {
    pub chest: i64,
    pub hidden: i64,
}

pub const TREASURE_KINDS: TreasureKinds = TreasureKinds {
    chest: 1,
    hidden: 2,
};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AchievementProgress {
    pub api: String,
    pub name: String,
    pub description: String,
    pub hidden: bool,
    pub type_name: Option<String>,
    pub current: Option<i64>,
    pub target: Option<i64>,
    pub done: bool,
    pub steam: Option<bool>,
    /// `PictureBookComplete` is account-wide, so the table says `全账号` next to its number.
    pub account_wide: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AchievementViewRow {
    pub name: String,
    pub description: String,
    /// The save column, already formatted (`"22 / 112 ✓"`, `"读不到"`, `"—"`).
    pub save: String,
    pub done: bool,
    pub steam: Option<bool>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AchievementViewPlace {
    pub name: String,
    pub chests: String,
    pub hidden: String,
    /// `"已错过 2"` or `"限时:…"`, already formatted; `"—"` when nothing is lost or timed.
    pub lost: String,
    pub done: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AchievementBestiaryMonster {
    pub label: String,
    pub registered: bool,
    /// `"不可再获得"`, `"限时:…"`, or `None`.
    pub status: Option<String>,
    pub details: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AchievementBestiaryPlace {
    pub name: String,
    pub count: String,
    /// This save's registered count, beside the account-wide count (task 45).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub save: Option<String>,
    pub done: bool,
    pub monsters: Vec<AchievementBestiaryMonster>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum AchievementBestiaryView {
    Message {
        message: String,
    },
    Areas {
        header: String,
        areas: Vec<AchievementBestiaryPlace>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum AchievementTreasureView {
    Message {
        message: String,
    },
    Places {
        header: String,
        /// Whether the game has any hidden items: FF1/FF2 do not, so their hidden column is gone.
        hidden: bool,
        /// Missed-chest sentence, absent when no chest is lost for good.
        #[serde(skip_serializing_if = "Option::is_none")]
        warning: Option<String>,
        places: Vec<AchievementViewPlace>,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AchievementView {
    pub title: String,
    /// Normal saves have two lines: game time/saves, then this save vs Steam.
    pub summary: Vec<String>,
    pub rows: Vec<AchievementViewRow>,
    pub notes: Vec<String>,
    pub bestiary: AchievementBestiaryView,
    pub treasure: AchievementTreasureView,
}

/// One one-time place's already-lost chests, for the incident log (task 45).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MissedTreasurePlace {
    pub area: i64,
    pub place: String,
    pub missed: i64,
}

/// Optional monster guide provider for bestiary introductions.
pub trait MonsterGuide {
    fn monster_note(&self, book: i64) -> String;
}

const STEAM_PLATFORM: i64 = 1; // AchievementManager.Platform.Steam
const ALL_ACHIEVEMENTS: &str = "all_achievement";
const UNREADABLE: &str = "读不到";

/// Area 0 has no Area row. 10-27 live dump: its monsters are the overworld's (goblin, killer bee,
/// nut eater, porcupine), so it is the world map.
const WORLD_MAP_AREA: i64 = 0;

async fn query_achievements(
    io: &dyn GameIO,
    cancel: &CancellationToken,
) -> Result<Achievements, GameClientError> {
    let reply = io.query("achievements", None, cancel).await?;
    Ok(parse_achievements(&Value::Object(reply))?)
}

/// Reads the current save's achievement master, account and save layers through `GameIO`.
/// A `None` master means the bridge has not loaded the definitions yet, so retry a few times
/// before handing the unreadable view to the caller (task 38).
pub async fn read_achievements(
    io: &dyn GameIO,
    cancel: &CancellationToken,
) -> Result<Achievements, GameClientError> {
    let mut data = query_achievements(io, cancel).await?;
    for _ in 0..3 {
        if data.defs.is_some() {
            break;
        }
        io.sleep(300, cancel).await?;
        data = query_achievements(io, cancel).await?;
    }
    Ok(data)
}

/// An API name split into its stat and tier. Steam's tiered achievements share one stat row per
/// tier in the master: `total_gil_100000` is the row `total_gil` with Value `100000` (10-27 live
/// dump). Mirrors `/^(.*)_(\d+)$/`.
fn stat_of(api: &str) -> (&str, Option<i64>) {
    let Some((stat, digits)) = api.rsplit_once('_') else {
        return (api, None);
    };
    if digits.is_empty()
        || !digits.bytes().all(|byte| byte.is_ascii_digit())
        || stat.contains(['\n', '\r', '\u{2028}', '\u{2029}'])
    {
        return (api, None);
    }
    match digits.parse::<i64>() {
        Ok(tier) => (stat, Some(tier)),
        Err(_) => (api, None),
    }
}

/// The master's Steam row for one achievement of the Steam list. The master also holds a full set
/// of Google Play and iOS rows (195 in all), told apart only by `PlatformType`.
fn steam_definition<'a>(
    defs: Option<&'a [AchievementDefinition]>,
    api: &str,
) -> Option<&'a AchievementDefinition> {
    let defs = defs?;
    let steam = || {
        defs.iter()
            .filter(|definition| definition.platform == Some(STEAM_PLATFORM))
    };
    if let Some(exact) = steam().find(|definition| definition.api.as_deref() == Some(api)) {
        return Some(exact);
    }
    let (stat, tier) = stat_of(api);
    steam().find(|definition| definition.api.as_deref() == Some(stat) && definition.value == tier)
}

/// The account entry for one achievement: by name, or by stat and target for a tier.
fn account_for<'a>(data: &'a Achievements, api: &str) -> Option<&'a AchievementAccount> {
    let account = data.account.as_deref()?;
    if let Some(exact) = account
        .iter()
        .find(|entry| entry.api.as_deref() == Some(api))
    {
        return Some(exact);
    }
    let (stat, tier) = stat_of(api);
    account
        .iter()
        .find(|entry| entry.api.as_deref() == Some(stat) && entry.max == tier)
}

#[derive(Debug, Clone, Copy)]
struct SaveProgress {
    current: i64,
    target: Option<i64>,
    account_wide: bool,
}

/// The master's `Value`; when it is 0 or missing, the number at the end of the Steam API name.
fn target_of(definition: &AchievementDefinition, api: &str) -> Option<i64> {
    if let Some(value) = definition.value
        && value != 0
    {
        return Some(value);
    }
    stat_of(api).1
}

fn progress(current: Option<i64>, target: Option<i64>) -> Option<SaveProgress> {
    current.map(|current| SaveProgress {
        current,
        target,
        account_wide: false,
    })
}

fn member_level(
    definition: &AchievementDefinition,
    data: &Achievements,
    api: &str,
) -> Option<SaveProgress> {
    let min_level = data
        .save
        .as_ref()
        .and_then(|save| save.members.as_deref())
        .into_iter()
        .flatten()
        .filter_map(|member| member.level)
        .min()?;
    Some(SaveProgress {
        current: min_level,
        target: target_of(definition, api),
        account_wide: false,
    })
}

fn job_masters(
    definition: &AchievementDefinition,
    data: &Achievements,
    api: &str,
) -> Option<SaveProgress> {
    let members = data.save.as_ref()?.members.as_deref()?;
    if members.is_empty() {
        return None;
    }
    let mut mastered = HashSet::new();
    for member in members {
        for job in &member.jobs {
            if job.mastered == Some(true)
                && let Some(id) = job.id
            {
                mastered.insert(id);
            }
        }
    }
    Some(SaveProgress {
        current: mastered.len() as i64,
        target: target_of(definition, api),
        account_wide: false,
    })
}

/// 10-27 live dump: the first bank holds the story flags (`scenario_1`-`3` set, the rest clear).
fn scenario(definition: &AchievementDefinition, data: &Achievements) -> Option<SaveProgress> {
    let condition = definition.condition?;
    let flags = data.save.as_ref()?.flags.as_ref()?;
    let first = flags
        .get(&condition.to_string())?
        .first()
        .copied()
        .flatten()?;
    Some(SaveProgress {
        current: if first == 0 { 0 } else { 1 },
        target: Some(1),
        account_wide: false,
    })
}

struct TreasureCount {
    open: Option<i64>,
    total: i64,
}

/// Opened and total boxes of one kind, over the places that pass the filter.
fn treasure_count<F>(data: &Achievements, kind: i64, where_row: F) -> Option<TreasureCount>
where
    F: Fn(&AchievementTreasure) -> bool,
{
    let rows: Vec<&AchievementTreasure> = data
        .save
        .as_ref()
        .and_then(|save| save.treasure.as_deref())
        .unwrap_or(&[])
        .iter()
        .filter(|row| row.r#type == Some(kind) && where_row(row))
        .collect();
    if rows.is_empty() {
        return None;
    }
    let open = if rows.iter().any(|row| row.open.is_none()) {
        None
    } else {
        Some(rows.iter().map(|row| row.open.unwrap_or(0)).sum())
    };
    let total = rows.iter().map(|row| row.total.unwrap_or(0)).sum();
    Some(TreasureCount { open, total })
}

/// The master's `Value` is 1 ("all of them"), so the target is the hidden-item total.
fn hidden_items(data: &Achievements) -> Option<SaveProgress> {
    progress(
        data.save.as_ref().and_then(|save| save.hidden_items),
        treasure_count(data, TREASURE_KINDS.hidden, |_| true).map(|count| count.total),
    )
}

/// One place's treasure of one kind, for a profile's area goal (FF5: the sealed weapons).
fn area_goal(data: &Achievements, profile: &GameProfile, api: &str) -> Option<SaveProgress> {
    let goal = profile.area_goals.iter().find(|item| item.api == api)?;
    let kind = match goal.kind {
        AreaGoalKind::Chest => TREASURE_KINDS.chest,
        AreaGoalKind::Hidden => TREASURE_KINDS.hidden,
    };
    let count = treasure_count(data, kind, |row| row.area == Some(goal.area))?;
    progress(count.open, Some(count.total))
}

fn picture_book(
    definition: &AchievementDefinition,
    data: &Achievements,
    api: &str,
) -> Option<SaveProgress> {
    let mut result = progress(
        account_for(data, api).and_then(|entry| entry.current),
        target_of(definition, api),
    )?;
    result.account_wide = true;
    Some(result)
}

/// Evaluates the per-save rules, keyed by the master's Type name. Types outside this table are
/// unreadable: `LearningBlueMagic` (`OwnedMagicList` is not the learned list: 10-27 it held none
/// of the party's white or black magic), `IdentificationSenarios` (piano) and `BaseBookComplete`
/// (places).
fn eval_save_rule(
    type_name: &str,
    definition: &AchievementDefinition,
    data: &Achievements,
    api: &str,
) -> Option<SaveProgress> {
    match type_name {
        "SlotTotalGil" => progress(
            data.save.as_ref().and_then(|save| save.total_gil),
            target_of(definition, api),
        ),
        "OwnedGil" => progress(
            data.save.as_ref().and_then(|save| save.gil),
            target_of(definition, api),
        ),
        "MonsterSubjugationCount" => progress(
            data.save.as_ref().and_then(|save| save.kills),
            target_of(definition, api),
        ),
        "ChestComplete" => progress(
            data.save.as_ref().and_then(|save| save.chests),
            target_of(definition, api),
        ),
        "HiddenItems" => hidden_items(data),
        "MemberLevel" => member_level(definition, data, api),
        "JobMasters" => job_masters(definition, data, api),
        "Scenario" => scenario(definition, data),
        "PictureBookComplete" => picture_book(definition, data, api),
        _ => None,
    }
}

fn make_row(
    info: &AchievementInfo,
    definition: Option<&AchievementDefinition>,
    progress_value: Option<SaveProgress>,
    steam: Option<bool>,
) -> AchievementProgress {
    let current = progress_value.map(|value| value.current);
    let target = progress_value
        .and_then(|value| value.target)
        .or_else(|| definition.and_then(|def| target_of(def, &info.api)));
    AchievementProgress {
        api: info.api.clone(),
        name: info.name.clone(),
        description: info.description.clone(),
        hidden: info.hidden,
        type_name: definition.and_then(|def| def.type_name.clone()),
        current,
        target,
        done: matches!((current, target), (Some(cur), Some(tgt)) if cur >= tgt),
        steam,
        account_wide: progress_value.is_some_and(|value| value.account_wide),
    }
}

fn achievement_row(
    info: &AchievementInfo,
    data: &Achievements,
    profile: &GameProfile,
) -> AchievementProgress {
    let definition = steam_definition(data.defs.as_deref(), &info.api);
    let goal = if data.save.is_none() {
        None
    } else {
        area_goal(data, profile, &info.api)
    };
    let progress_value = goal.or_else(|| {
        data.save.as_ref()?;
        let def = definition?;
        let type_name = def.type_name.as_deref()?;
        eval_save_rule(type_name, def, data, &info.api)
    });
    make_row(
        info,
        definition,
        progress_value,
        account_for(data, &info.api).and_then(|entry| entry.achieved),
    )
}

/// `all_achievement` counts the other rows. Its own account flag is not used: 10-27 the account
/// list said achieved with current 0 and max 0, though the game never reported it to Steam.
fn all_row(
    info: &AchievementInfo,
    others: &[AchievementProgress],
    data: &Achievements,
) -> AchievementProgress {
    let definition = steam_definition(data.defs.as_deref(), &info.api);
    let done = others.iter().filter(|row| row.done).count() as i64;
    let progress_value = data.save.as_ref().map(|_| SaveProgress {
        current: done,
        target: Some(others.len() as i64),
        account_wide: false,
    });
    let steam = data
        .account
        .as_ref()
        .map(|_| others.iter().all(|row| row.steam == Some(true)));
    make_row(info, definition, progress_value, steam)
}

/// One row per Steam achievement of the profile, in the Steam page's order.
pub fn progress_rows(data: &Achievements, profile: &GameProfile) -> Vec<AchievementProgress> {
    let achievements = &profile.achievements;
    let others: Vec<AchievementProgress> = achievements
        .iter()
        .filter(|info| info.api != ALL_ACHIEVEMENTS)
        .map(|info| achievement_row(info, data, profile))
        .collect();
    achievements
        .iter()
        .map(|info| {
            if info.api == ALL_ACHIEVEMENTS {
                all_row(info, &others, data)
            } else {
                others
                    .iter()
                    .find(|row| row.api == info.api)
                    .cloned()
                    .unwrap_or_else(|| achievement_row(info, data, profile))
            }
        })
        .collect()
}

/// Formats an integer with ASCII comma thousands separators, matching TS `formatNumber`.
pub fn format_number(value: i64) -> String {
    let digits = value.unsigned_abs().to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3 + usize::from(value < 0));
    if value < 0 {
        out.push('-');
    }
    let len = digits.len();
    for (index, ch) in digits.chars().enumerate() {
        if index > 0 && (len - index).is_multiple_of(3) {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

fn format_count(value: Option<i64>) -> String {
    match value {
        None => "?".to_owned(),
        Some(value) => format_number(value),
    }
}

fn format_play_time(seconds: Option<f64>) -> String {
    let Some(seconds) = seconds else {
        return "?".to_owned();
    };
    let floored = seconds.floor();
    let total = if !floored.is_finite() || floored <= 0.0 {
        0_u64
    } else {
        floored as u64
    };
    let hours = total / 3600;
    let minutes = (total % 3600) / 60;
    let rest = total % 60;
    format!("{hours:02}:{minutes:02}:{rest:02}")
}

fn cell(value: &str) -> String {
    value
        .replace("\r\n", " ")
        .replace('\n', " ")
        .replace('|', "\\|")
}

fn save_cell(row: &AchievementProgress) -> String {
    let Some(current) = row.current else {
        return UNREADABLE.to_owned();
    };
    if row.type_name.as_deref() == Some("Scenario") {
        // a flag, not a count
        return if row.done {
            "✓".to_owned()
        } else {
            "未达成".to_owned()
        };
    }
    let mut text = format!("{} / {}", format_number(current), format_count(row.target));
    if row.done {
        text.push_str(" ✓");
    }
    if row.account_wide {
        text.push_str("(全账号)");
    }
    text
}

fn treasure_total(rows: &[AchievementTreasure], kind: i64) -> i64 {
    rows.iter()
        .filter(|row| row.r#type == Some(kind))
        .map(|row| row.total.unwrap_or(0))
        .sum()
}

fn treasure_open(rows: &[AchievementTreasure], kind: i64, fallback: Option<i64>) -> String {
    if let Some(fallback) = fallback {
        return format_number(fallback);
    }
    let selected: Vec<&AchievementTreasure> =
        rows.iter().filter(|row| row.r#type == Some(kind)).collect();
    if selected.iter().any(|row| row.open.is_none()) {
        return UNREADABLE.to_owned();
    }
    format_number(selected.iter().map(|row| row.open.unwrap_or(0)).sum())
}

fn treasure_cell(rows: &[&AchievementTreasure], kind: i64) -> String {
    let selected: Vec<&AchievementTreasure> = rows
        .iter()
        .copied()
        .filter(|row| row.r#type == Some(kind))
        .collect();
    let total: i64 = selected.iter().map(|row| row.total.unwrap_or(0)).sum();
    if total == 0 {
        return "—".to_owned();
    }
    if selected.iter().any(|row| row.open.is_none()) {
        return format!("{UNREADABLE} / {}", format_number(total));
    }
    let open: i64 = selected.iter().map(|row| row.open.unwrap_or(0)).sum();
    let mark = if open >= total { " ✓" } else { "" };
    format!("{} / {}{mark}", format_number(open), format_number(total))
}

fn story_passed(data: &Achievements, api: &str) -> bool {
    steam_definition(data.defs.as_deref(), api)
        .and_then(|definition| scenario(definition, data))
        .is_some_and(|progress| progress.current == 1)
}

struct Lost {
    missed: i64,
    /// A one-time place with boxes left and its deadline not yet behind us.
    until: Option<String>,
}

/// Per one-time place, how many of its chests are gone for good in this save.
pub fn missed_treasure_by_area(
    data: &Achievements,
    profile: &GameProfile,
) -> Vec<MissedTreasurePlace> {
    let places: HashMap<i64, &OneTimePlace> = profile
        .one_time_places
        .iter()
        .map(|place| (place.area, place))
        .collect();
    let mut missed: Vec<(i64, i64, String)> = Vec::new();
    let mut index_by_area: HashMap<i64, usize> = HashMap::new();
    for row in data
        .save
        .as_ref()
        .and_then(|save| save.treasure.as_deref())
        .unwrap_or(&[])
    {
        if row.r#type != Some(TREASURE_KINDS.chest) {
            continue;
        }
        let Some(area) = row.area else {
            continue;
        };
        let Some(place) = places.get(&area).copied() else {
            continue;
        };
        let Some(open) = row.open else {
            continue;
        };
        let left = row.total.unwrap_or(0) - open;
        if left <= 0 {
            continue;
        }
        let Some(past) = place.past.as_deref() else {
            continue;
        };
        if !story_passed(data, past) {
            continue;
        }
        let row_name = row.name.as_deref().filter(|name| !name.is_empty());
        if let Some(&idx) = index_by_area.get(&area) {
            missed[idx].1 += left;
            if let Some(name) = row_name {
                missed[idx].2 = name.to_owned();
            }
        } else {
            let name = row_name
                .map(str::to_owned)
                .unwrap_or_else(|| format!("地点 {area}"));
            index_by_area.insert(area, missed.len());
            missed.push((area, left, name));
        }
    }
    missed
        .into_iter()
        .filter(|(_, count, _)| *count > 0)
        .map(|(area, count, name)| MissedTreasurePlace {
            area,
            place: name,
            missed: count,
        })
        .collect()
}

/// The boxes of these rows that are gone for good, and the warning for the ones still open.
fn lost_boxes(
    rows: &[&AchievementTreasure],
    data: &Achievements,
    places: &HashMap<i64, &OneTimePlace>,
) -> Lost {
    let mut missed = 0;
    let mut until: Option<String> = None;
    for row in rows {
        let Some(area) = row.area else {
            continue;
        };
        let Some(place) = places.get(&area).copied() else {
            continue;
        };
        let Some(open) = row.open else {
            continue;
        };
        let left = row.total.unwrap_or(0) - open;
        if left <= 0 {
            continue;
        }
        if let Some(past) = place.past.as_deref()
            && story_passed(data, past)
        {
            missed += left;
        } else if until.is_none() {
            until = Some(place.until.clone());
        }
    }
    Lost { missed, until }
}

fn lost_cell(
    rows: &[&AchievementTreasure],
    data: &Achievements,
    places: &HashMap<i64, &OneTimePlace>,
) -> String {
    let Lost { missed, until } = lost_boxes(rows, data, places);
    if missed > 0 {
        return format!("已错过 {}", format_number(missed));
    }
    match until {
        None => "—".to_owned(),
        Some(until) => format!("限时:{until}"),
    }
}

fn place_name(row: &AchievementTreasure) -> String {
    if let Some(name) = row.name.as_deref()
        && !name.is_empty()
    {
        return name.to_owned();
    }
    match row.area {
        None => "地点 ?".to_owned(),
        Some(area) => format!("地点 {area}"),
    }
}

/// Rows grouped by place name, in area order. One name can cover two areas with their own boxes
/// (10-27: `慕亚大森林` (Great Forest of Moore) is areas 79 and 86, 12 each, all counted in the
/// 225), so they share a row.
fn by_place(treasure: &[AchievementTreasure]) -> Vec<(String, Vec<&AchievementTreasure>)> {
    let mut sorted: Vec<&AchievementTreasure> = treasure.iter().collect();
    sorted.sort_by_key(|row| row.area.unwrap_or(i64::MAX));
    let mut places: Vec<(String, Vec<&AchievementTreasure>)> = Vec::new();
    let mut index_by_name: HashMap<String, usize> = HashMap::new();
    for row in sorted {
        let name = place_name(row);
        if let Some(&idx) = index_by_name.get(&name) {
            places[idx].1.push(row);
        } else {
            index_by_name.insert(name.clone(), places.len());
            places.push((name, vec![row]));
        }
    }
    places
}

fn treasure_view(data: &Achievements, profile: &GameProfile) -> AchievementTreasureView {
    let save = data.save.as_ref();
    // The bridge writes the top-level totals on the title screen, when there is no save to read.
    let Some(treasure) = save
        .and_then(|s| s.treasure.as_deref())
        .or(data.treasure.as_deref())
    else {
        return AchievementTreasureView::Message {
            message: "桥插件还读不到按地点的宝箱数".to_owned(),
        };
    };
    let places_by_area: HashMap<i64, &OneTimePlace> = profile
        .one_time_places
        .iter()
        .map(|place| (place.area, place))
        .collect();
    // The profile names the hidden-item achievement explicitly; a profile without it has no
    // hidden-item column. Never guess from a name such as "get_hidden_job" or "all_hidden_summon".
    let has_hidden = profile.hidden_item_achievement.is_some();
    let chest_total = treasure_total(treasure, TREASURE_KINDS.chest);
    let hidden_total = treasure_total(treasure, TREASURE_KINDS.hidden);
    let chests = format!(
        "宝箱 {} / {}",
        treasure_open(treasure, TREASURE_KINDS.chest, save.and_then(|s| s.chests),),
        format_number(chest_total),
    );
    let header = if has_hidden {
        format!(
            "宝箱和隐藏道具(按地点) {chests} · 隐藏道具 {} / {}",
            treasure_open(
                treasure,
                TREASURE_KINDS.hidden,
                save.and_then(|s| s.hidden_items),
            ),
            format_number(hidden_total),
        )
    } else {
        format!("宝箱(按地点) {chests}")
    };
    let chest_rows: Vec<&AchievementTreasure> = treasure
        .iter()
        .filter(|row| row.r#type == Some(TREASURE_KINDS.chest))
        .collect();
    let missed_chests = lost_boxes(&chest_rows, data, &places_by_area).missed;
    // Name the 100% chest achievement from the profile, never from a hard-coded or guessed entry.
    let chest_achievement = profile
        .chest_completion_achievement
        .as_deref()
        .and_then(|api| {
            profile
                .achievements
                .iter()
                .find(|info| info.api == api)
                .map(|info| info.name.as_str())
        });
    let warning = if missed_chests > 0 {
        Some(match chest_achievement {
            None => format!(
                "已错过 {} 个宝箱，这个存档拿不到宝箱全收集成就(100%)",
                format_number(missed_chests)
            ),
            Some(name) => format!(
                "已错过 {} 个宝箱，这个存档拿不到「{name}」(100%)",
                format_number(missed_chests)
            ),
        })
    } else {
        None
    };
    let places = by_place(treasure)
        .into_iter()
        .map(|(name, rows)| AchievementViewPlace {
            name,
            chests: treasure_cell(&rows, TREASURE_KINDS.chest),
            hidden: treasure_cell(&rows, TREASURE_KINDS.hidden),
            lost: lost_cell(&rows, data, &places_by_area),
            done: rows.iter().all(
                |row| matches!((row.total, row.open), (Some(total), Some(open)) if open >= total),
            ),
        })
        .collect();
    AchievementTreasureView::Places {
        header,
        hidden: has_hidden,
        warning,
        places,
    }
}

/// The notes under the achievement table; empty when none of them applies.
fn achievement_notes(rows: &[AchievementProgress], save: &AchievementSave) -> Vec<String> {
    let mut notes = Vec::new();
    if rows
        .iter()
        .any(|row| row.type_name.as_deref() == Some("MonsterSubjugationCount"))
    {
        notes.push(format!(
            "击杀：本档 {} 只;Steam 的击杀数是全账号累计的",
            format_count(save.kills)
        ));
    }
    if rows
        .iter()
        .any(|row| row.type_name.as_deref() == Some("PictureBookComplete"))
    {
        notes.push("图鉴全账号共用，没有本档进度".to_owned());
    }
    if rows.iter().any(|row| row.current.is_none()) {
        notes.push("桥插件还读不到这些成就的本档进度".to_owned());
    }
    notes
}

fn habitat_name(names: &BTreeMap<String, Option<String>>, area: i64) -> String {
    if let Some(Some(known)) = names.get(&area.to_string())
        && !known.is_empty()
    {
        return known.clone();
    }
    if area == WORLD_MAP_AREA {
        "世界地图".to_owned()
    } else {
        format!("地点 {area}")
    }
}

fn pad_start_zero(text: &str, width: usize) -> String {
    if text.len() >= width {
        text.to_owned()
    } else {
        format!("{}{text}", "0".repeat(width - text.len()))
    }
}

fn monster_label(entry: &AchievementBestiaryEntry) -> String {
    let number = format!(
        "No.{}",
        pad_start_zero(&entry.number.unwrap_or(0).to_string(), 3)
    );
    match entry.name.as_deref() {
        Some(name) if !name.is_empty() => format!("{number} {name}"),
        _ => number,
    }
}

struct BestiaryPlaceBucket<'a> {
    name: String,
    min_area: i64,
    entries: BTreeMap<i64, &'a AchievementBestiaryEntry>,
}

/// One row per place name, with all entries and their details/status.
fn bestiary_view(
    data: &Achievements,
    profile: &GameProfile,
    monsters: Option<&[MonsterInfo]>,
    guide: Option<&dyn MonsterGuide>,
    save_bestiary: Option<&HashSet<i64>>,
) -> AchievementBestiaryView {
    let Some(bestiary) = data.bestiary.as_ref() else {
        return AchievementBestiaryView::Message {
            message: "桥插件还读不到图鉴".to_owned(),
        };
    };
    let monster_slice = monsters.unwrap_or(&[]);
    let mut info_by_number: HashMap<i64, &MonsterInfo> = HashMap::new();
    for info in monster_slice {
        if let Some(number) = info.number {
            info_by_number.insert(number, info);
        }
    }
    let names = element_names(monster_slice, &profile.elements);
    let mut status_by_number: HashMap<i64, Option<String>> = HashMap::new();
    for entry in &bestiary.entries {
        let number = entry.number.unwrap_or(0);
        let status = if entry.registered == Some(true) {
            None
        } else {
            monster_status(
                number,
                &entry.areas,
                |api| story_passed(data, api),
                &profile.bestiary_missables,
            )
        };
        status_by_number.insert(number, status);
    }
    let missed_total = bestiary
        .entries
        .iter()
        .filter(|entry| {
            status_by_number
                .get(&entry.number.unwrap_or(0))
                .and_then(|status| status.as_deref())
                == Some("不可再获得")
        })
        .count();
    let registered = bestiary
        .entries
        .iter()
        .filter(|entry| entry.registered == Some(true))
        .count();
    let suffix = if missed_total > 0 {
        format!(
            " · 这个存档已错过 {} 只",
            format_number(missed_total as i64)
        )
    } else {
        String::new()
    };
    let header = format!(
        "魔物图鉴(全账号共用) 已登记 {} / {}{suffix}",
        format_number(registered as i64),
        format_number(bestiary.entries.len() as i64),
    );
    let mut places: Vec<BestiaryPlaceBucket<'_>> = Vec::new();
    let mut index_by_name: HashMap<String, usize> = HashMap::new();
    for entry in &bestiary.entries {
        let number = entry.number.unwrap_or(0);
        for &area in &entry.areas {
            let name = habitat_name(&bestiary.areas, area);
            if let Some(&idx) = index_by_name.get(&name) {
                let bucket = &mut places[idx];
                bucket.min_area = bucket.min_area.min(area);
                bucket.entries.insert(number, entry);
            } else {
                let mut entries = BTreeMap::new();
                entries.insert(number, entry);
                index_by_name.insert(name.clone(), places.len());
                places.push(BestiaryPlaceBucket {
                    name,
                    min_area: area,
                    entries,
                });
            }
        }
    }
    places.sort_by_key(|place| place.min_area);
    let areas = places
        .into_iter()
        .map(|place| {
            let entries: Vec<&AchievementBestiaryEntry> = place.entries.into_values().collect();
            let done = entries
                .iter()
                .filter(|entry| entry.registered == Some(true))
                .count();
            let monsters_in_place: Vec<AchievementBestiaryMonster> = entries
                .iter()
                .map(|entry| {
                    let number = entry.number.unwrap_or(0);
                    let status = status_by_number
                        .get(&number)
                        .and_then(|value| value.clone());
                    let info = info_by_number.get(&number).copied();
                    let mut seen_habitats = HashSet::new();
                    let mut habitats = Vec::new();
                    for &area in &entry.areas {
                        let habitat = habitat_name(&bestiary.areas, area);
                        if seen_habitats.insert(habitat.clone()) {
                            habitats.push(habitat);
                        }
                    }
                    let guide_note = guide.map(|g| g.monster_note(number));
                    let details = match info {
                        None => Vec::new(),
                        Some(info) => format_monster_details(
                            info,
                            &habitats,
                            guide_note.as_deref(),
                            status.as_deref(),
                            Some(&names),
                        ),
                    };
                    AchievementBestiaryMonster {
                        label: monster_label(entry),
                        registered: entry.registered == Some(true),
                        status,
                        details,
                    }
                })
                .collect();
            let missed = monsters_in_place
                .iter()
                .filter(|monster| monster.status.as_deref() == Some("不可再获得"))
                .count();
            let mut count = format!(
                "{} / {}",
                format_number(done as i64),
                format_number(entries.len() as i64)
            );
            if done == entries.len() {
                count.push_str(" ✓");
            }
            if missed > 0 {
                count.push_str(&format!(" · 已错过 {}", format_number(missed as i64)));
            }
            let save_done = save_bestiary.map(|saved| {
                let saved_count = entries
                    .iter()
                    .filter(|entry| saved.contains(&entry.number.unwrap_or(0)))
                    .count();
                format!(
                    "{} / {}",
                    format_number(saved_count as i64),
                    format_number(entries.len() as i64)
                )
            });
            AchievementBestiaryPlace {
                name: place.name,
                count,
                save: save_done,
                done: done == entries.len(),
                monsters: monsters_in_place,
            }
        })
        .collect();
    AchievementBestiaryView::Areas { header, areas }
}

/// The structured content behind `/ach` and the sidebar panel.
pub fn achievement_view(
    data: &Achievements,
    profile: &GameProfile,
    monsters: Option<&[MonsterInfo]>,
    guide: Option<&dyn MonsterGuide>,
    save_bestiary: Option<&HashSet<i64>>,
) -> Result<AchievementView, UnknownGame> {
    let rows = progress_rows(data, profile);
    let total = rows.len() as i64;
    let title = format!("{} 成就 · 当前存档", by_key(&profile.key)?.label);
    let summary = match data.save.as_ref() {
        None => {
            let mut lines = vec!["还没读档，只能看 Steam 的解锁情况。".to_owned()];
            if data.defs.is_none() {
                lines.push("成就主数据还没载入，稍后重试。".to_owned());
            }
            lines
        }
        Some(save) => {
            let local = rows
                .iter()
                .filter(|row| row.current.is_some() && row.done)
                .count() as i64;
            let steam = match data.account.as_ref() {
                None => "Steam 进度读不到".to_owned(),
                Some(_) => {
                    let unlocked = rows.iter().filter(|row| row.steam == Some(true)).count() as i64;
                    format!(
                        "Steam 已解锁 {} / {}",
                        format_number(unlocked),
                        format_number(total)
                    )
                }
            };
            let mut lines = vec![
                format!(
                    "游戏时间 {},存过 {} 次",
                    format_play_time(save.play_time),
                    format_count(save.save_count)
                ),
                format!(
                    "本档达成 {} / {} · {steam}",
                    format_number(local),
                    format_number(total)
                ),
            ];
            if data.defs.is_none() {
                lines.push("成就主数据还没载入，稍后重试。".to_owned());
            }
            lines
        }
    };
    let notes = match data.save.as_ref() {
        None => Vec::new(),
        Some(save) => achievement_notes(&rows, save),
    };
    let view_rows = rows
        .into_iter()
        .map(|row| {
            let save_text = if data.save.is_none() {
                "—".to_owned()
            } else {
                save_cell(&row)
            };
            AchievementViewRow {
                name: row.name,
                description: row.description,
                save: save_text,
                done: row.done,
                steam: row.steam,
            }
        })
        .collect();
    Ok(AchievementView {
        title,
        summary,
        rows: view_rows,
        notes,
        bestiary: bestiary_view(data, profile, monsters, guide, save_bestiary),
        treasure: treasure_view(data, profile),
    })
}

/// Formats an already-built [`AchievementView`] as Markdown for `/ach`.
pub fn format_achievement_view(view: &AchievementView) -> String {
    let mut lines = vec![format!("**{}**", view.title)];
    if let Some(first) = view.summary.first() {
        if view.summary.len() > 1 {
            lines[0] = format!("{}({first})", lines[0]);
            lines.extend(view.summary[1..].iter().cloned());
        } else {
            lines.push(first.clone());
        }
    }
    lines.push(String::new());
    lines.push("| 成就 | 条件 | 本档 | Steam |".to_owned());
    lines.push("| --- | --- | --- | --- |".to_owned());
    for row in &view.rows {
        let steam = if row.steam == Some(true) {
            "✓"
        } else {
            "—"
        };
        lines.push(format!(
            "| {} | {} | {} | {steam} |",
            cell(&row.name),
            cell(&row.description),
            row.save
        ));
    }
    if !view.notes.is_empty() {
        lines.push(String::new());
        lines.extend(view.notes.iter().cloned());
    }
    match &view.bestiary {
        AchievementBestiaryView::Message { message } => {
            lines.push(String::new());
            lines.push(message.clone());
        }
        AchievementBestiaryView::Areas { header, areas } => {
            lines.push(String::new());
            lines.push(header.clone());
            if !areas.is_empty() {
                let has_save = areas.iter().any(|area| area.save.is_some());
                lines.push(String::new());
                if has_save {
                    lines.push("| 地点 | 全账号 | 本档 | 未登记 | 不可再获得 |".to_owned());
                    lines.push("| --- | --- | --- | --- | --- |".to_owned());
                } else {
                    lines.push("| 地点 | 已登记 | 未登记 | 不可再获得 |".to_owned());
                    lines.push("| --- | --- | --- | --- |".to_owned());
                }
                for area in areas {
                    let missing = area
                        .monsters
                        .iter()
                        .filter(|monster| !monster.registered)
                        .map(|monster| monster.label.as_str())
                        .collect::<Vec<_>>()
                        .join("、");
                    let missed = area
                        .monsters
                        .iter()
                        .filter(|monster| monster.status.as_deref() == Some("不可再获得"))
                        .map(|monster| {
                            monster
                                .label
                                .split(' ')
                                .next()
                                .unwrap_or(monster.label.as_str())
                        })
                        .collect::<Vec<_>>()
                        .join("、");
                    if has_save {
                        lines.push(format!(
                            "| {} | {} | {} | {} | {} |",
                            cell(&area.name),
                            area.count,
                            area.save.as_deref().unwrap_or("—"),
                            cell(&missing),
                            cell(&missed),
                        ));
                    } else {
                        lines.push(format!(
                            "| {} | {} | {} | {} |",
                            cell(&area.name),
                            area.count,
                            cell(&missing),
                            cell(&missed),
                        ));
                    }
                }
            }
        }
    }
    // No save means the whole per-place section is absent (task 13's exact /ach output).
    if view.summary.len() > 1 {
        match &view.treasure {
            AchievementTreasureView::Message { message } => {
                lines.push(String::new());
                lines.push(message.clone());
            }
            AchievementTreasureView::Places {
                header,
                hidden,
                warning,
                places,
            } => {
                let heading = if *hidden {
                    header.replacen("宝箱和隐藏道具(按地点)", "**宝箱和隐藏道具(按地点)**", 1)
                } else {
                    header.replacen("宝箱(按地点)", "**宝箱(按地点)**", 1)
                };
                lines.push(String::new());
                lines.push(heading);
                if let Some(warning) = warning {
                    lines.push(warning.clone());
                }
                if !places.is_empty() {
                    if *hidden {
                        lines.push(String::new());
                        lines.push("| 地点 | 宝箱 | 隐藏道具 | 不可回收 |".to_owned());
                        lines.push("| --- | --- | --- | --- |".to_owned());
                        for place in places {
                            lines.push(format!(
                                "| {} | {} | {} | {} |",
                                cell(&place.name),
                                place.chests,
                                place.hidden,
                                place.lost,
                            ));
                        }
                    } else {
                        lines.push(String::new());
                        lines.push("| 地点 | 宝箱 | 不可回收 |".to_owned());
                        lines.push("| --- | --- | --- |".to_owned());
                        for place in places {
                            lines.push(format!(
                                "| {} | {} | {} |",
                                cell(&place.name),
                                place.chests,
                                place.lost,
                            ));
                        }
                    }
                }
            }
        }
    }
    lines.join("\n")
}

/// Markdown for `/ach`: the save's progress next to Steam's unlocked flag for each achievement.
pub fn format_achievements(
    data: &Achievements,
    profile: &GameProfile,
) -> Result<String, UnknownGame> {
    let view = achievement_view(data, profile, None, None, None)?;
    Ok(format_achievement_view(&view))
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use ffpr_data::shared::Env;
    use ffpr_io::replies::{Achievements, MonsterAttribute, MonsterInfo, parse_achievements};
    use serde_json::{Value, json};
    use tokio_util::sync::CancellationToken;

    use super::{
        AchievementBestiaryMonster, AchievementBestiaryPlace, AchievementBestiaryView,
        AchievementProgress, AchievementTreasureView, AchievementView, AchievementViewPlace,
        MissedTreasurePlace, MonsterGuide, achievement_view, format_achievement_view,
        format_achievements, format_number, missed_treasure_by_area, progress_rows,
        read_achievements,
    };
    use crate::progress::profiles::{AchievementInfo, GameProfile, read_profile};
    use crate::testing::progress_data::fake_io::{FakeQueryIo, QueryCall, QueryStep};
    use crate::testing::progress_data::{
        ReplyOverrides, default_reply, defs, load_profile, profile_root, reply, save,
    };

    fn parse_default() -> Achievements {
        parse_achievements(&default_reply()).expect("parse default achievements reply")
    }

    fn row_for(api: &str, data: &Achievements, profile: &GameProfile) -> AchievementProgress {
        progress_rows(data, profile)
            .into_iter()
            .find(|item| item.api == api)
            .unwrap_or_else(|| panic!("no row for {api}"))
    }

    fn view_monster() -> MonsterInfo {
        MonsterInfo {
            number: Some(28),
            monster: Some(1),
            name: Some("测试魔物".to_owned()),
            lv: Some(5),
            hp: Some(40),
            mp: Some(0),
            exp: Some(12),
            gil: Some(6),
            boss: Some(true),
            species: Some(1),
            resistance_attribute: Some(1),
            resistance_condition: Some(1),
            attributes: Some(vec![MonsterAttribute {
                id: Some(2),
                name: Some("对乙属性抵抗力低".to_owned()),
                r#type: Some(1),
            }]),
            conditions: Some(vec!["测试状态甲".to_owned()]),
            drops: Some(vec!["测试药".to_owned()]),
            steals: Some(vec!["测试尾".to_owned()]),
        }
    }

    fn bestiary_reply(bestiary: Value) -> Value {
        reply(ReplyOverrides {
            account: Some(json!([])),
            save: Some(Value::Null),
            bestiary: Some(bestiary),
            ..ReplyOverrides::default()
        })
    }

    fn missable_reply(registered: bool) -> Value {
        let mut custom_save = save();
        if let Some(obj) = custom_save.as_object_mut() {
            obj.insert("flags".to_owned(), json!({ "6": [1, 0, 0, 0] }));
        }
        reply(ReplyOverrides {
            defs: Some(json!([
                {
                    "id": 1,
                    "api": "scenario_1",
                    "type": 1,
                    "typeName": "Scenario",
                    "value": 1,
                    "condition": 6,
                    "platform": 1,
                }
            ])),
            account: Some(json!([])),
            save: Some(custom_save),
            bestiary: Some(json!({
                "entries": [{ "number": 28, "name": "测试魔物", "registered": registered, "areas": [71] }],
                "areas": { "71": "测试塔" },
            })),
            ..ReplyOverrides::default()
        })
    }

    struct StubGuide;

    impl MonsterGuide for StubGuide {
        fn monster_note(&self, book: i64) -> String {
            if book == 28 {
                "测试提示。".to_owned()
            } else {
                String::new()
            }
        }
    }

    // ---- tests migrated from test/skills/progress/achievements.test.ts ----

    #[tokio::test]
    async fn a_raised_scenario_flag_is_done_and_a_clear_one_is_not() {
        let profile = load_profile().await.expect("load ff5 fixture profile");
        let data = parse_default();
        let s1 = row_for("scenario_1", &data, &profile);
        let s2 = row_for("scenario_2", &data, &profile);
        assert_eq!((s1.current, s1.done), (Some(1), true));
        assert_eq!((s2.current, s2.done), (Some(0), false));
        let table = format_achievements(&data, &profile).expect("format");
        assert!(table.contains("| 测试的第一步 | 踏出了测试的第一步。 | ✓ | ✓ |"));
        assert!(table.contains("| 测试的第二步 | 踏出了测试的第二步。 | 未达成 |"));
    }

    #[tokio::test]
    async fn the_saves_chest_count_can_trail_steams_unlocked_flag() {
        let profile = load_profile().await.expect("load ff5 fixture profile");
        let table = format_achievements(&parse_default(), &profile).expect("format");
        assert!(table.contains("| 测试开箱者 | 打开了两个测试宝箱。 | 2 / 2 ✓ | ✓ |"));
        assert!(table.contains("| 测试收藏家 | 打开了五个测试宝箱。 | 2 / 5 | — |"));
    }

    #[tokio::test]
    async fn the_bestiary_is_marked_as_account_wide() {
        let profile = load_profile().await.expect("load ff5 fixture profile");
        let data = parse_default();
        let row = row_for("picture_2", &data, &profile);
        assert_eq!(row.current, Some(3));
        assert!(row.done);
        assert!(row.account_wide);
        let table = format_achievements(&data, &profile).expect("format");
        assert!(table.contains("3 / 2 ✓(全账号)"));
        assert!(table.contains("图鉴全账号共用，没有本档进度"));
    }

    #[tokio::test]
    async fn a_type_outside_the_save_table_is_unreadable_and_says_so() {
        let mut profile = load_profile().await.expect("load ff5 fixture profile");
        profile.achievements.push(AchievementInfo {
            api: "magic_10".to_owned(),
            name: "测试青魔法".to_owned(),
            description: "学会了十个测试青魔法。".to_owned(),
            hidden: false,
        });
        let mut custom_defs = defs();
        custom_defs.as_array_mut().expect("defs array").push(json!({
            "id": 12,
            "api": "magic_10",
            "type": 20,
            "typeName": "LearningBlueMagic",
            "value": 10,
            "condition": 0,
            "platform": 1,
        }));
        let data = parse_achievements(&reply(ReplyOverrides {
            defs: Some(custom_defs),
            ..ReplyOverrides::default()
        }))
        .expect("parse");
        let row = row_for("magic_10", &data, &profile);
        assert_eq!(row.current, None);
        assert!(!row.done);
        let table = format_achievements(&data, &profile).expect("format");
        assert!(table.contains("桥插件还读不到这些成就的本档进度"));
    }

    #[tokio::test]
    async fn no_save_shows_only_steams_flags_and_a_dash_in_the_save_column() {
        let profile = load_profile().await.expect("load ff5 fixture profile");
        let data = parse_achievements(&reply(ReplyOverrides {
            save: Some(Value::Null),
            ..ReplyOverrides::default()
        }))
        .expect("parse");
        let table = format_achievements(&data, &profile).expect("format");
        assert!(table.contains("还没读档，只能看 Steam 的解锁情况。"));
        assert!(table.contains("| 测试的第一步 | 踏出了测试的第一步。 | — | ✓ |"));
        assert!(!table.contains("还没读档，只能看 Steam 的解锁情况。\n本档达成"));
    }

    #[tokio::test]
    async fn no_account_data_still_formats_the_saves_progress() {
        let profile = load_profile().await.expect("load ff5 fixture profile");
        let data = parse_achievements(&reply(ReplyOverrides {
            account: Some(Value::Null),
            ..ReplyOverrides::default()
        }))
        .expect("parse");
        assert_eq!(data.account, None);
        let table = format_achievements(&data, &profile).expect("format");
        assert!(table.contains("Steam 进度读不到"));
        assert!(table.contains("本档达成"));
    }

    #[tokio::test]
    async fn a_missing_master_value_falls_back_to_the_number_at_the_end_of_the_api_name() {
        let profile = load_profile().await.expect("load ff5 fixture profile");
        let mut custom_defs = defs();
        for item in custom_defs.as_array_mut().expect("defs array") {
            if item.get("api").and_then(Value::as_str) == Some("chest_5") {
                item.as_object_mut()
                    .expect("def object")
                    .insert("value".to_owned(), Value::Null);
            }
        }
        let data = parse_achievements(&reply(ReplyOverrides {
            defs: Some(custom_defs),
            ..ReplyOverrides::default()
        }))
        .expect("parse");
        let row = row_for("chest_5", &data, &profile);
        assert_eq!(row.target, Some(5));
    }

    #[tokio::test]
    async fn a_tier_is_matched_to_its_stat_row_by_target_and_other_platforms_are_ignored() {
        let profile = load_profile().await.expect("load ff5 fixture profile");
        let data = parse_default();
        let gil = row_for("total_gil_100", &data, &profile);
        assert_eq!(
            (gil.current, gil.target, gil.done, gil.steam),
            (Some(150), Some(100), true, Some(true))
        );
        let chest: Vec<AchievementProgress> = progress_rows(&data, &profile)
            .into_iter()
            .filter(|row| row.api == "chest_2")
            .collect();
        assert_eq!(chest.len(), 1);
        assert_eq!(chest[0].target, Some(2));
    }

    #[tokio::test]
    async fn all_achievements_counts_the_other_rows_not_its_own_account_flag() {
        let profile = load_profile().await.expect("load ff5 fixture profile");
        let data = parse_default();
        let row = row_for("all_achievement", &data, &profile);
        assert_eq!(row.steam, Some(false));
        assert_eq!(
            (row.current, row.target, row.done),
            (Some(6), Some(11), false)
        );
    }

    #[tokio::test]
    async fn hidden_items_aim_at_every_hidden_item_and_the_area_goal_at_its_place() {
        let profile = load_profile().await.expect("load ff5 fixture profile");
        let data = parse_default();
        let hidden = row_for("hidden_2", &data, &profile);
        let sealed = row_for("sealed_3", &data, &profile);
        assert_eq!((hidden.current, hidden.target), (Some(1), Some(3)));
        assert_eq!((sealed.current, sealed.target), (Some(0), Some(1)));
    }

    #[tokio::test]
    async fn two_areas_with_one_name_share_a_row() {
        let profile = load_profile().await.expect("load ff5 fixture profile");
        let mut custom_save = save();
        custom_save.as_object_mut().expect("save object").insert(
            "treasure".to_owned(),
            json!([
                { "area": 79, "name": "测试森林", "type": 1, "total": 12, "open": 2 },
                { "area": 86, "name": "测试森林", "type": 1, "total": 12, "open": 1 },
            ]),
        );
        let data = parse_achievements(&reply(ReplyOverrides {
            save: Some(custom_save),
            ..ReplyOverrides::default()
        }))
        .expect("parse");
        let table = format_achievements(&data, &profile).expect("format");
        assert!(table.contains("| 测试森林 | 3 / 24 | — |"));
        assert_eq!(table.split("测试森林").count(), 2);
    }

    #[tokio::test]
    async fn boxes_left_in_a_one_time_place_are_missed_once_its_story_flag_is_set() {
        let profile = load_profile().await.expect("load ff5 fixture profile");
        let table = format_achievements(&parse_default(), &profile).expect("format");
        assert!(table.contains("| 测试塔 | 2 / 4 | — | 已错过 2 |"));
        assert!(table.contains("已错过 2 个宝箱，这个存档拿不到宝箱全收集成就(100%)"));
        assert!(table.contains("| 测试城二 | 0 / 5 | — | 限时:测试城逃脱结束前 |"));
    }

    #[tokio::test]
    async fn a_one_time_place_taken_in_full_and_an_ordinary_place_show_no_loss() {
        let profile = load_profile().await.expect("load ff5 fixture profile");
        let mut custom_save = save();
        custom_save.as_object_mut().expect("save object").insert(
            "treasure".to_owned(),
            json!([
                { "area": 71, "name": "测试塔", "type": 1, "total": 4, "open": 4 },
                { "area": 80, "name": "普通地点", "type": 1, "total": 4, "open": 3 },
            ]),
        );
        let data = parse_achievements(&reply(ReplyOverrides {
            save: Some(custom_save),
            ..ReplyOverrides::default()
        }))
        .expect("parse");
        let table = format_achievements(&data, &profile).expect("format");
        assert!(table.contains("| 测试塔 | 4 / 4 ✓ | — | — |"));
        assert!(table.contains("| 普通地点 | 3 / 4 | — | — |"));
    }

    #[tokio::test]
    async fn missed_treasure_by_area_reports_each_lost_place_with_its_name() {
        let profile = load_profile().await.expect("load ff5 fixture profile");
        assert_eq!(
            missed_treasure_by_area(&parse_default(), &profile),
            vec![MissedTreasurePlace {
                area: 71,
                place: "测试塔".to_owned(),
                missed: 2,
            }]
        );
    }

    #[tokio::test]
    async fn read_achievements_reads_the_typed_clients_achievements_query() {
        let pilot = FakeQueryIo::new().on_query("achievements", QueryStep::value(default_reply()));
        let cancel = CancellationToken::new();
        let data = read_achievements(&pilot, &cancel)
            .await
            .expect("read achievements");
        assert_eq!(
            data.defs.as_ref().map(Vec::len),
            defs().as_array().map(Vec::len)
        );
        assert_eq!(data.save.and_then(|s| s.chests), Some(2));
        assert_eq!(
            pilot.calls(),
            vec![QueryCall {
                q: "achievements".to_owned(),
                fields: None,
            }]
        );
    }

    #[tokio::test]
    async fn the_view_summary_and_treasure_rows_come_from_the_same_data() {
        let profile = load_profile().await.expect("load ff5 fixture profile");
        let current = achievement_view(&parse_default(), &profile, None, None, None).expect("view");
        assert_eq!(current.title, "FF5 成就 · 当前存档");
        assert_eq!(current.summary[0], "游戏时间 02:03:04,存过 7 次");
        assert_eq!(current.summary[1], "本档达成 6 / 12 · Steam 已解锁 4 / 12");
        assert_eq!(current.rows.len(), 12);
    }

    #[tokio::test]
    async fn a_null_master_is_retried_and_then_reported_as_not_loaded() {
        let profile = load_profile().await.expect("load ff5 fixture profile");
        let pilot = FakeQueryIo::new().on_query_seq(
            "achievements",
            vec![
                QueryStep::value(reply(ReplyOverrides {
                    defs: Some(Value::Null),
                    ..ReplyOverrides::default()
                })),
                QueryStep::value(default_reply()),
            ],
        );
        let cancel = CancellationToken::new();
        let data = read_achievements(&pilot, &cancel)
            .await
            .expect("read achievements");
        assert_eq!(
            data.defs.as_ref().map(Vec::len),
            defs().as_array().map(Vec::len)
        );
        assert_eq!(pilot.calls().len(), 2);

        let stuck = parse_achievements(&reply(ReplyOverrides {
            defs: Some(Value::Null),
            ..ReplyOverrides::default()
        }))
        .expect("parse");
        let view_without_master =
            achievement_view(&stuck, &profile, None, None, None).expect("view");
        assert!(
            view_without_master
                .summary
                .iter()
                .any(|line| line == "成就主数据还没载入，稍后重试。")
        );
    }

    #[tokio::test]
    async fn the_title_screen_shows_the_top_level_treasure_totals() {
        let profile = load_profile().await.expect("load ff5 fixture profile");
        let data = parse_achievements(&reply(ReplyOverrides {
            save: Some(Value::Null),
            treasure: Some(json!([
                { "area": 7, "name": "测试村", "type": 1, "total": 4, "open": null }
            ])),
            ..ReplyOverrides::default()
        }))
        .expect("parse");
        let current = achievement_view(&data, &profile, None, None, None).expect("view");
        match current.treasure {
            AchievementTreasureView::Places { header, places, .. } => {
                assert!(header.contains("按地点"), "got: {header}");
                let place = places.first().expect("one place");
                assert_eq!(place.name, "测试村");
                assert_eq!(place.chests, "读不到 / 4");
            }
            other => panic!("expected Places, got {other:?}"),
        }
    }

    // ---- tests migrated from test/skills/progress/achievement-view.test.ts ----

    #[tokio::test]
    async fn one_number_in_two_areas_is_counted_in_both() {
        let profile = load_profile().await.expect("load ff5 fixture profile");
        let data = parse_achievements(&bestiary_reply(json!({
            "entries": [
                { "number": 10, "name": "测试魔物甲", "registered": false, "areas": [8, 12] },
                { "number": 12, "name": "测试魔物乙", "registered": true, "areas": [8] },
                { "number": 20, "name": "测试魔物丙", "registered": true, "areas": [20] },
                { "number": 21, "name": "测试魔物丁", "registered": true, "areas": [20] },
            ],
            "areas": { "8": "测试神殿", "12": "测试城", "20": "测试镇" },
        })))
        .expect("parse");
        let view = achievement_view(&data, &profile, None, None, None).expect("view");
        match &view.bestiary {
            AchievementBestiaryView::Areas { header, areas } => {
                assert_eq!(header, "魔物图鉴(全账号共用) 已登记 3 / 4");
                let pairs: Vec<(&str, &str)> = areas
                    .iter()
                    .map(|area| (area.name.as_str(), area.count.as_str()))
                    .collect();
                assert_eq!(
                    pairs,
                    vec![
                        ("测试神殿", "1 / 2"),
                        ("测试城", "0 / 1"),
                        ("测试镇", "2 / 2 ✓"),
                    ]
                );
            }
            other => panic!("expected Areas, got {other:?}"),
        }
        let text = format_achievements(&data, &profile).expect("format");
        assert!(text.contains("| 地点 | 已登记 | 未登记 | 不可再获得 |"));
        assert!(text.contains("| 测试神殿 | 1 / 2 | No.010 测试魔物甲 |  |"));
        assert!(text.contains("| 测试镇 | 2 / 2 ✓ |  |  |"));
    }

    #[tokio::test]
    async fn two_areas_with_one_bestiary_name_share_a_row() {
        let profile = load_profile().await.expect("load ff5 fixture profile");
        let data = parse_achievements(&bestiary_reply(json!({
            "entries": [{ "number": 10, "name": "测试魔物甲", "registered": true, "areas": [8, 12] }],
            "areas": { "8": "测试神殿", "12": "测试神殿" },
        })))
        .expect("parse");
        let view = achievement_view(&data, &profile, None, None, None).expect("view");
        match view.bestiary {
            AchievementBestiaryView::Areas { areas, .. } => {
                assert_eq!(
                    areas,
                    vec![AchievementBestiaryPlace {
                        name: "测试神殿".to_owned(),
                        count: "1 / 1 ✓".to_owned(),
                        save: None,
                        done: true,
                        monsters: vec![AchievementBestiaryMonster {
                            label: "No.010 测试魔物甲".to_owned(),
                            registered: true,
                            status: None,
                            details: Vec::new(),
                        }],
                    }]
                );
            }
            other => panic!("expected Areas, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn a_missing_bestiary_says_the_bridge_cannot_read_it() {
        let profile = load_profile().await.expect("load ff5 fixture profile");
        let data = parse_achievements(&bestiary_reply(Value::Null)).expect("parse");
        let view = achievement_view(&data, &profile, None, None, None).expect("view");
        assert_eq!(
            view.bestiary,
            AchievementBestiaryView::Message {
                message: "桥插件还读不到图鉴".to_owned(),
            }
        );
        assert!(
            format_achievements(&data, &profile)
                .expect("format")
                .contains("桥插件还读不到图鉴")
        );
    }

    #[tokio::test]
    async fn area_0_without_a_name_is_the_world_map() {
        let profile = load_profile().await.expect("load ff5 fixture profile");
        let data = parse_achievements(&bestiary_reply(json!({
            "entries": [{ "number": 5, "name": "测试魔物戊", "registered": false, "areas": [0] }],
            "areas": { "0": null },
        })))
        .expect("parse");
        let view = achievement_view(&data, &profile, None, None, None).expect("view");
        match view.bestiary {
            AchievementBestiaryView::Areas { areas, .. } => {
                assert_eq!(areas.first().map(|a| a.name.as_str()), Some("世界地图"));
            }
            other => panic!("expected Areas, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn an_unregistered_missable_carries_its_status_and_introduction_into_the_view() {
        let profile = load_profile().await.expect("load ff5 fixture profile");
        let data = parse_achievements(&missable_reply(false)).expect("parse");
        let monsters = [view_monster()];
        let guide = StubGuide;
        let view =
            achievement_view(&data, &profile, Some(&monsters), Some(&guide), None).expect("view");
        match &view.bestiary {
            AchievementBestiaryView::Areas { header, areas } => {
                assert_eq!(
                    header,
                    "魔物图鉴(全账号共用) 已登记 0 / 1 · 这个存档已错过 1 只"
                );
                let monster = areas
                    .first()
                    .and_then(|area| area.monsters.first())
                    .expect("one monster");
                assert_eq!(monster.status.as_deref(), Some("不可再获得"));
                assert!(monster.details.iter().any(|line| line == "出没：测试塔"));
                assert!(
                    monster
                        .details
                        .iter()
                        .any(|line| line == "攻略：测试提示。")
                );
                assert_eq!(
                    monster.details.last().map(String::as_str),
                    Some("不可再获得")
                );
            }
            other => panic!("expected Areas, got {other:?}"),
        }
        assert!(
            format_achievements(&data, &profile)
                .expect("format")
                .contains("| 测试塔 | 0 / 1 · 已错过 1 | No.028 测试魔物 | No.028 |")
        );
    }

    #[tokio::test]
    async fn a_registered_monster_is_never_marked_missable() {
        let profile = load_profile().await.expect("load ff5 fixture profile");
        let data = parse_achievements(&missable_reply(true)).expect("parse");
        let monsters = [view_monster()];
        let view = achievement_view(&data, &profile, Some(&monsters), None, None).expect("view");
        match view.bestiary {
            AchievementBestiaryView::Areas { header, areas } => {
                assert_eq!(header, "魔物图鉴(全账号共用) 已登记 1 / 1");
                assert_eq!(
                    areas
                        .first()
                        .and_then(|area| area.monsters.first())
                        .and_then(|monster| monster.status.as_deref()),
                    None
                );
            }
            other => panic!("expected Areas, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn the_treasure_view_groups_by_place_and_warns_about_lost_chests() {
        let profile = load_profile().await.expect("load ff5 fixture profile");
        let view = achievement_view(&parse_default(), &profile, None, None, None).expect("view");
        match view.treasure {
            AchievementTreasureView::Places {
                header,
                warning,
                places,
                ..
            } => {
                assert_eq!(
                    header,
                    "宝箱和隐藏道具(按地点) 宝箱 2 / 20 · 隐藏道具 1 / 3"
                );
                assert!(
                    warning.as_deref().unwrap_or("").contains("已错过 2 个宝箱"),
                    "got: {warning:?}"
                );
                assert_eq!(
                    places.iter().find(|place| place.name == "测试塔"),
                    Some(&AchievementViewPlace {
                        name: "测试塔".to_owned(),
                        chests: "2 / 4".to_owned(),
                        hidden: "—".to_owned(),
                        lost: "已错过 2".to_owned(),
                        done: false,
                    })
                );
                assert_eq!(
                    places.iter().find(|place| place.name == "测试城"),
                    Some(&AchievementViewPlace {
                        name: "测试城".to_owned(),
                        chests: "1 / 3".to_owned(),
                        hidden: "1 / 2".to_owned(),
                        lost: "—".to_owned(),
                        done: false,
                    })
                );
            }
            other => panic!("expected Places, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn the_profiles_hidden_item_achievement_keeps_the_hidden_column_without_a_type_2_row() {
        let profile = load_profile().await.expect("load ff5 fixture profile");
        let mut custom_save = save();
        let save_obj = custom_save.as_object_mut().expect("save object");
        save_obj.insert("hiddenItems".to_owned(), json!(0));
        save_obj.insert(
            "treasure".to_owned(),
            json!([{ "area": 1, "name": "测试神殿", "type": 1, "total": 5, "open": 2 }]),
        );
        let data = parse_achievements(&reply(ReplyOverrides {
            save: Some(custom_save),
            ..ReplyOverrides::default()
        }))
        .expect("parse");
        let view = achievement_view(&data, &profile, None, None, None).expect("view");
        match view.treasure {
            AchievementTreasureView::Places { header, hidden, .. } => {
                assert!(hidden);
                assert_eq!(header, "宝箱和隐藏道具(按地点) 宝箱 2 / 5 · 隐藏道具 0 / 0");
            }
            other => panic!("expected Places, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn a_game_without_hidden_items_has_no_hidden_column() {
        let mut profile = load_profile().await.expect("load ff5 fixture profile");
        profile.key = "ff1".to_owned();
        profile.hidden_item_achievement = None;
        profile.chest_completion_achievement = None;
        profile.achievements.retain(|info| info.api != "hidden_2");

        let mut custom_save = save();
        let save_obj = custom_save.as_object_mut().expect("save object");
        save_obj.insert("chests".to_owned(), json!(2));
        save_obj.insert("hiddenItems".to_owned(), json!(0));
        save_obj.insert(
            "treasure".to_owned(),
            json!([{ "area": 1, "name": "测试神殿", "type": 1, "total": 5, "open": 2 }]),
        );
        let data = parse_achievements(&reply(ReplyOverrides {
            save: Some(custom_save),
            ..ReplyOverrides::default()
        }))
        .expect("parse");
        let view = achievement_view(&data, &profile, None, None, None).expect("view");
        assert_eq!(view.title, "FF1 成就 · 当前存档");
        match &view.treasure {
            AchievementTreasureView::Places { header, hidden, .. } => {
                assert!(!hidden);
                assert_eq!(header, "宝箱(按地点) 宝箱 2 / 5");
            }
            other => panic!("expected Places, got {other:?}"),
        }
        assert!(
            format_achievements(&data, &profile)
                .expect("format")
                .contains("| 地点 | 宝箱 | 不可回收 |")
        );
    }

    #[tokio::test]
    async fn an_api_containing_hidden_is_not_treated_as_the_hidden_item_achievement() {
        let env = Env::from_pairs([("FFPR_DEPS", profile_root().to_string_lossy().into_owned())]);
        let read = read_profile("ff2", &env).await.expect("read ff2 profile");
        assert_eq!(read.message, None);
        assert_eq!(read.profile.hidden_item_achievement, None);
        assert_eq!(
            read.profile.chest_completion_achievement.as_deref(),
            Some("treasure_box_1")
        );
        let mut custom_save = save();
        custom_save.as_object_mut().expect("save object").insert(
            "treasure".to_owned(),
            json!([{ "area": 71, "name": "测试塔", "type": 1, "total": 4, "open": 2 }]),
        );
        let data = parse_achievements(&reply(ReplyOverrides {
            save: Some(custom_save),
            ..ReplyOverrides::default()
        }))
        .expect("parse");
        let view = achievement_view(&data, &read.profile, None, None, None).expect("view");
        match view.treasure {
            AchievementTreasureView::Places {
                hidden, warning, ..
            } => {
                assert!(!hidden);
                assert!(
                    warning.as_deref().unwrap_or("").contains("「测试全宝箱」"),
                    "got: {warning:?}"
                );
            }
            other => panic!("expected Places, got {other:?}"),
        }
    }

    #[tokio::test]
    async fn a_save_less_view_has_one_summary_line_and_no_treasure_table() {
        let profile = load_profile().await.expect("load ff5 fixture profile");
        let data = parse_achievements(&reply(ReplyOverrides {
            save: Some(Value::Null),
            ..ReplyOverrides::default()
        }))
        .expect("parse");
        let view = achievement_view(&data, &profile, None, None, None).expect("view");
        assert_eq!(view.summary, vec!["还没读档，只能看 Steam 的解锁情况。"]);
        assert_eq!(
            view.treasure,
            AchievementTreasureView::Message {
                message: "桥插件还读不到按地点的宝箱数".to_owned(),
            }
        );
        assert!(view.rows.iter().all(|row| row.save == "—"));
    }

    #[tokio::test]
    async fn format_achievement_view_shows_save_bestiary_column_and_omits_optional_json_keys() {
        let profile = load_profile().await.expect("load ff5 fixture profile");
        let data = parse_achievements(&bestiary_reply(json!({
            "entries": [{ "number": 10, "name": "测试魔物甲", "registered": true, "areas": [8] }],
            "areas": { "8": "测试神殿" },
        })))
        .expect("parse");
        let saved = HashSet::from([10_i64]);
        let view: AchievementView =
            achievement_view(&data, &profile, None, None, Some(&saved)).expect("view");
        let markdown = format_achievement_view(&view);
        assert!(markdown.contains("| 地点 | 全账号 | 本档 | 未登记 | 不可再获得 |"));
        assert!(markdown.contains("| 测试神殿 | 1 / 1 ✓ | 1 / 1 |  |  |"));

        // Verify optional fields (`save` on bestiary place, `warning` on treasure) omit cleanly.
        let view_no_save = achievement_view(&data, &profile, None, None, None).expect("view");
        let serialized = serde_json::to_value(&view_no_save).expect("serialize view");
        let area0 = &serialized["bestiary"]["areas"][0];
        assert!(area0.get("save").is_none());
        assert_eq!(
            area0
                .as_object()
                .map(|m| m.keys().cloned().collect::<Vec<_>>()),
            Some(vec![
                "name".to_owned(),
                "count".to_owned(),
                "done".to_owned(),
                "monsters".to_owned(),
            ])
        );

        assert_eq!(format_number(0), "0");
        assert_eq!(format_number(1234567), "1,234,567");
        assert_eq!(format_number(-1234), "-1,234");
    }
}
