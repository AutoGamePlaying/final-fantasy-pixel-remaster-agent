//! `query("achievements")`: achievement master rows, the account layer and this save's progress
//! (`bridge/README.md` `查询通道` achievements). A missing master/account/save/bestiary section
//! stays `None`; a `null` row inside the master/account arrays is skipped (the bridge can write
//! those holes), while a row of the wrong type or with a bad field is an error, not silently
//! dropped.
//!
//! Corresponds to TypeScript `src/io/replies/achievements.ts`.

use std::collections::BTreeMap;

use serde::Serialize;
use serde_json::Value;

use super::common::{
    ReplyError, boolean_or_null, int_or_null, list_or_empty, list_or_null, name_or_null,
    nullable_numbers_or_empty, number_as_i64, number_or_null, record_or_null, reply_member,
    serialize_option_js_f64, string_or_null,
};

/// Per-area treasure count row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AchievementTreasure {
    /// GpsAreaId the chests belong to.
    pub area: Option<i64>,
    /// Area display name.
    pub name: Option<String>,
    /// `TreasureType`: `1` chest, `2` hidden item.
    #[serde(rename = "type")]
    pub r#type: Option<i64>,
    /// How many boxes of this kind/area exist.
    pub total: Option<i64>,
    /// How many are open; `None` when a flag read threw.
    pub open: Option<i64>,
}

/// One bestiary progress entry inside `achievements.bestiary`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AchievementBestiaryEntry {
    /// Bestiary number the book shows.
    pub number: Option<i64>,
    pub name: Option<String>,
    /// True when any master form of this number has a positive defeat count.
    pub registered: Option<bool>,
    /// Habitat area ids.
    pub areas: Vec<i64>,
}

/// Bestiary progress summary inside `achievements.bestiary`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AchievementBestiary {
    pub entries: Vec<AchievementBestiaryEntry>,
    /// Area id (as a string key) -> area name.
    pub areas: BTreeMap<String, Option<String>>,
}

/// One achievement master definition row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AchievementDefinition {
    pub id: Option<i64>,
    /// Steam API name.
    pub api: Option<String>,
    #[serde(rename = "type")]
    pub r#type: Option<i64>,
    pub type_name: Option<String>,
    /// Target value; `0` means "read it from the API name's suffix".
    pub value: Option<i64>,
    pub condition: Option<i64>,
    /// `PlatformType`: `1` Steam, `2` Google Play, `3` iOS.
    pub platform: Option<i64>,
}

/// One account-level achievement progress row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AchievementAccount {
    pub api: Option<String>,
    pub achieved: Option<bool>,
    pub current: Option<i64>,
    pub max: Option<i64>,
    pub name: Option<String>,
    pub description: Option<String>,
}

/// One job row inside `achievements.save.members[].jobs`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AchievementJob {
    pub id: Option<i64>,
    pub level: Option<i64>,
    /// The game's own job-mastery test; `None` outside FF5.
    pub mastered: Option<bool>,
}

/// One character row inside `achievements.save.members`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AchievementMember {
    pub id: Option<i64>,
    pub name: Option<String>,
    pub level: Option<i64>,
    pub jobs: Vec<AchievementJob>,
}

/// Condition id -> four scenario-flag banks.
pub type AchievementFlags = BTreeMap<String, Vec<Option<i64>>>;

/// Save-scoped progress inside `achievements.save`.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AchievementSave {
    /// Play time in seconds.
    #[serde(serialize_with = "serialize_option_js_f64")]
    pub play_time: Option<f64>,
    pub save_count: Option<i64>,
    pub gil: Option<i64>,
    /// FF1–FF3 have no total gil, so this is `None` there.
    pub total_gil: Option<i64>,
    pub kills: Option<i64>,
    pub battles: Option<i64>,
    pub chests: Option<i64>,
    pub open_chest_count: Option<i64>,
    pub hidden_items: Option<i64>,
    /// Per-area treasure totals; `None` when the read failed.
    pub treasure: Option<Vec<AchievementTreasure>>,
    pub members: Option<Vec<AchievementMember>>,
    pub released_jobs: Option<Vec<i64>>,
    /// Condition id -> four scenario-flag banks.
    pub flags: Option<AchievementFlags>,
}

/// Reply payload of `query("achievements")`.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Achievements {
    /// `None` when the achievement master could not be read; `null` rows are skipped.
    pub defs: Option<Vec<AchievementDefinition>>,
    /// `None` before the account layer exists (title screen); `null` rows are skipped.
    pub account: Option<Vec<AchievementAccount>>,
    /// `None` when no save is loaded.
    pub save: Option<AchievementSave>,
    /// Top-level per-area treasure totals; the bridge writes it when no save is loaded.
    pub treasure: Option<Vec<AchievementTreasure>>,
    /// `None` when the bestiary read failed.
    pub bestiary: Option<AchievementBestiary>,
}

const ACTION: &str = "查成就";

/// Parses a `query("achievements")` reply.
pub fn parse_achievements(reply: &Value) -> Result<Achievements, ReplyError> {
    let member = reply_member(reply, "achievements", ACTION)?;
    let Some(body) = record_or_null(member, "achievements", ACTION)? else {
        return Ok(Achievements {
            defs: None,
            account: None,
            save: None,
            treasure: None,
            bestiary: None,
        });
    };
    Ok(Achievements {
        defs: parse_nullable_rows(body.get("defs"), "achievements.defs", parse_definition)?,
        account: parse_nullable_rows(body.get("account"), "achievements.account", parse_account)?,
        save: parse_save(body.get("save"))?,
        treasure: parse_treasure_rows(body.get("treasure"), "achievements.treasure")?,
        bestiary: parse_bestiary(body.get("bestiary"))?,
    })
}

/// Rows that must be a list when present; `null`/absent stays `None`. `null` rows are skipped.
fn parse_nullable_rows<T, F>(
    value: Option<&Value>,
    path: &str,
    parse: F,
) -> Result<Option<Vec<T>>, ReplyError>
where
    F: Fn(&Value, &str) -> Result<T, ReplyError>,
{
    let Some(rows) = list_or_null(value, path, ACTION)? else {
        return Ok(None);
    };
    parse_rows(rows, path, parse).map(Some)
}

fn parse_rows<T, F>(rows: &[Value], path: &str, parse: F) -> Result<Vec<T>, ReplyError>
where
    F: Fn(&Value, &str) -> Result<T, ReplyError>,
{
    let mut out = Vec::with_capacity(rows.len());
    for (index, row) in rows.iter().enumerate() {
        // The bridge's master arrays can carry null holes; that row carries no data.
        if row.is_null() {
            continue;
        }
        out.push(parse(row, &format!("{path}[{index}]"))?);
    }
    Ok(out)
}

fn parse_treasure_rows(
    value: Option<&Value>,
    path: &str,
) -> Result<Option<Vec<AchievementTreasure>>, ReplyError> {
    parse_nullable_rows(value, path, parse_treasure)
}

fn parse_definition(value: &Value, path: &str) -> Result<AchievementDefinition, ReplyError> {
    let Some(body) = record_or_null(Some(value), path, ACTION)? else {
        return Err(ReplyError::new(format!("{ACTION}失败:{path} 不是对象")));
    };
    Ok(AchievementDefinition {
        id: int_or_null(body.get("id"), &format!("{path}.id"), ACTION)?,
        api: string_or_null(body.get("api"), &format!("{path}.api"), ACTION)?,
        r#type: int_or_null(body.get("type"), &format!("{path}.type"), ACTION)?,
        type_name: name_or_null(body.get("typeName"), &format!("{path}.typeName"), ACTION)?,
        value: int_or_null(body.get("value"), &format!("{path}.value"), ACTION)?,
        condition: int_or_null(body.get("condition"), &format!("{path}.condition"), ACTION)?,
        platform: int_or_null(body.get("platform"), &format!("{path}.platform"), ACTION)?,
    })
}

fn parse_account(value: &Value, path: &str) -> Result<AchievementAccount, ReplyError> {
    let Some(body) = record_or_null(Some(value), path, ACTION)? else {
        return Err(ReplyError::new(format!("{ACTION}失败:{path} 不是对象")));
    };
    Ok(AchievementAccount {
        api: string_or_null(body.get("api"), &format!("{path}.api"), ACTION)?,
        achieved: boolean_or_null(body.get("achieved"), &format!("{path}.achieved"), ACTION)?,
        current: int_or_null(body.get("current"), &format!("{path}.current"), ACTION)?,
        max: int_or_null(body.get("max"), &format!("{path}.max"), ACTION)?,
        name: name_or_null(body.get("name"), &format!("{path}.name"), ACTION)?,
        description: string_or_null(
            body.get("description"),
            &format!("{path}.description"),
            ACTION,
        )?,
    })
}

fn parse_job(value: &Value, path: &str) -> Result<AchievementJob, ReplyError> {
    let Some(body) = record_or_null(Some(value), path, ACTION)? else {
        return Err(ReplyError::new(format!("{ACTION}失败:{path} 不是对象")));
    };
    Ok(AchievementJob {
        id: int_or_null(body.get("id"), &format!("{path}.id"), ACTION)?,
        level: int_or_null(body.get("level"), &format!("{path}.level"), ACTION)?,
        mastered: boolean_or_null(body.get("mastered"), &format!("{path}.mastered"), ACTION)?,
    })
}

fn parse_member(value: &Value, path: &str) -> Result<AchievementMember, ReplyError> {
    let Some(body) = record_or_null(Some(value), path, ACTION)? else {
        return Err(ReplyError::new(format!("{ACTION}失败:{path} 不是对象")));
    };
    let raw_jobs = list_or_empty(body.get("jobs"), &format!("{path}.jobs"), ACTION)?;
    let mut jobs = Vec::with_capacity(raw_jobs.len());
    for (index, item) in raw_jobs.iter().enumerate() {
        jobs.push(parse_job(item, &format!("{path}.jobs[{index}]"))?);
    }
    Ok(AchievementMember {
        id: int_or_null(body.get("id"), &format!("{path}.id"), ACTION)?,
        name: name_or_null(body.get("name"), &format!("{path}.name"), ACTION)?,
        level: int_or_null(body.get("level"), &format!("{path}.level"), ACTION)?,
        jobs,
    })
}

fn parse_treasure(value: &Value, path: &str) -> Result<AchievementTreasure, ReplyError> {
    let Some(body) = record_or_null(Some(value), path, ACTION)? else {
        return Err(ReplyError::new(format!("{ACTION}失败:{path} 不是对象")));
    };
    Ok(AchievementTreasure {
        area: int_or_null(body.get("area"), &format!("{path}.area"), ACTION)?,
        name: name_or_null(body.get("name"), &format!("{path}.name"), ACTION)?,
        r#type: int_or_null(body.get("type"), &format!("{path}.type"), ACTION)?,
        total: int_or_null(body.get("total"), &format!("{path}.total"), ACTION)?,
        open: int_or_null(body.get("open"), &format!("{path}.open"), ACTION)?,
    })
}

fn parse_save(value: Option<&Value>) -> Result<Option<AchievementSave>, ReplyError> {
    let Some(body) = record_or_null(value, "achievements.save", ACTION)? else {
        return Ok(None);
    };
    let treasure = match body.get("treasure") {
        None | Some(Value::Null) => None,
        other => {
            let rows = list_or_empty(other, "achievements.save.treasure", ACTION)?;
            let mut out = Vec::with_capacity(rows.len());
            for (index, item) in rows.iter().enumerate() {
                out.push(parse_treasure(
                    item,
                    &format!("achievements.save.treasure[{index}]"),
                )?);
            }
            Some(out)
        }
    };
    let members = match body.get("members") {
        None | Some(Value::Null) => None,
        other => {
            let rows = list_or_empty(other, "achievements.save.members", ACTION)?;
            let mut out = Vec::with_capacity(rows.len());
            for (index, item) in rows.iter().enumerate() {
                out.push(parse_member(
                    item,
                    &format!("achievements.save.members[{index}]"),
                )?);
            }
            Some(out)
        }
    };
    let released_jobs = match body.get("releasedJobs") {
        None | Some(Value::Null) => None,
        other => Some(
            nullable_numbers_or_empty(other, "achievements.save.releasedJobs", ACTION)?
                .into_iter()
                .flatten()
                .collect(),
        ),
    };
    Ok(Some(AchievementSave {
        play_time: number_or_null(body.get("playTime"), "achievements.save.playTime", ACTION)?,
        save_count: int_or_null(body.get("saveCount"), "achievements.save.saveCount", ACTION)?,
        gil: int_or_null(body.get("gil"), "achievements.save.gil", ACTION)?,
        total_gil: int_or_null(body.get("totalGil"), "achievements.save.totalGil", ACTION)?,
        kills: int_or_null(body.get("kills"), "achievements.save.kills", ACTION)?,
        battles: int_or_null(body.get("battles"), "achievements.save.battles", ACTION)?,
        chests: int_or_null(body.get("chests"), "achievements.save.chests", ACTION)?,
        open_chest_count: int_or_null(
            body.get("openChestCount"),
            "achievements.save.openChestCount",
            ACTION,
        )?,
        hidden_items: int_or_null(
            body.get("hiddenItems"),
            "achievements.save.hiddenItems",
            ACTION,
        )?,
        treasure,
        members,
        released_jobs,
        flags: parse_flags(body.get("flags"))?,
    }))
}

fn parse_flags(value: Option<&Value>) -> Result<Option<AchievementFlags>, ReplyError> {
    let Some(source) = record_or_null(value, "achievements.save.flags", ACTION)? else {
        return Ok(None);
    };
    let mut out = BTreeMap::new();
    for (key, item) in source {
        let path = format!("achievements.save.flags.{key}");
        let banks = list_or_empty(Some(item), &path, ACTION)?;
        let mut parsed = Vec::with_capacity(banks.len());
        for (index, bank) in banks.iter().enumerate() {
            parsed.push(int_or_null(
                Some(bank),
                &format!("{path}[{index}]"),
                ACTION,
            )?);
        }
        out.insert(key.clone(), parsed);
    }
    Ok(Some(out))
}

fn parse_bestiary(value: Option<&Value>) -> Result<Option<AchievementBestiary>, ReplyError> {
    let Some(body) = record_or_null(value, "achievements.bestiary", ACTION)? else {
        return Ok(None);
    };
    let raw_areas = record_or_null(body.get("areas"), "achievements.bestiary.areas", ACTION)?;
    let mut areas = BTreeMap::new();
    if let Some(raw_areas) = raw_areas {
        for (key, item) in raw_areas {
            areas.insert(
                key.clone(),
                name_or_null(
                    Some(item),
                    &format!("achievements.bestiary.areas.{key}"),
                    ACTION,
                )?,
            );
        }
    }
    let raw_entries = list_or_empty(body.get("entries"), "achievements.bestiary.entries", ACTION)?;
    let mut entries = Vec::with_capacity(raw_entries.len());
    for (index, item) in raw_entries.iter().enumerate() {
        entries.push(parse_bestiary_entry(
            item,
            &format!("achievements.bestiary.entries[{index}]"),
        )?);
    }
    Ok(Some(AchievementBestiary { entries, areas }))
}

fn parse_bestiary_entry(value: &Value, path: &str) -> Result<AchievementBestiaryEntry, ReplyError> {
    let Some(body) = record_or_null(Some(value), path, ACTION)? else {
        return Err(ReplyError::new(format!("{ACTION}失败:{path} 不是对象")));
    };
    Ok(AchievementBestiaryEntry {
        number: int_or_null(body.get("number"), &format!("{path}.number"), ACTION)?,
        name: name_or_null(body.get("name"), &format!("{path}.name"), ACTION)?,
        registered: boolean_or_null(
            body.get("registered"),
            &format!("{path}.registered"),
            ACTION,
        )?,
        areas: numbers(body.get("areas"), &format!("{path}.areas"))?,
    })
}

fn numbers(value: Option<&Value>, path: &str) -> Result<Vec<i64>, ReplyError> {
    let items = list_or_empty(value, path, ACTION)?;
    let mut out = Vec::with_capacity(items.len());
    for (index, item) in items.iter().enumerate() {
        let Some(integer) = item.as_number().and_then(number_as_i64) else {
            return Err(ReplyError::new(format!(
                "{ACTION}失败:{path}[{index}] 不是数字"
            )));
        };
        out.push(integer);
    }
    Ok(out)
}
