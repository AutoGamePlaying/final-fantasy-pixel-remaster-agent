//! Reading one title's profile from `<deps>/profiles/<ffN>.json`.
//!
//! Corresponds to `src/skills/progress/profiles/{types,index}.ts` (`docs/migration-plan.md` §2
//! principle 6 and §6 M5, `docs/rust-plan.md` §2). The profile is public-page and guide data, so
//! it is a runtime file and never part of the source tree. A missing or unusable file is not an
//! error: the caller gets an empty profile plus a Chinese explanation to show, so progress pages
//! still open before the data is exported. An unknown game key still returns [`UnknownGame`].

use std::collections::BTreeMap;

use ffpr_data::shared::{Env, Json, UnknownGame, by_key, deps_dir};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;
use tokio::fs;

/// One Steam achievement entry from the title's profile, in public-page order.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AchievementInfo {
    pub api: String,
    pub name: String,
    pub description: String,
    pub hidden: bool,
}

/// An area whose chests can be permanently missed after a story point.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OneTimePlace {
    pub area: i64,
    /// Until when its boxes can still be taken, for the warning.
    pub until: String,
    /// The first story achievement certainly after the deadline; without one the row only warns.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub past: Option<String>,
}

/// Bestiary numbers that can be permanently missed after a story point.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MissableRule {
    pub numbers: Vec<i64>,
    pub areas: Vec<i64>,
    pub until: String,
    /// The first story achievement certainly after the deadline, when one is known.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub past: Option<String>,
}

/// Kind of treasure counted by an [`AreaGoal`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum AreaGoalKind {
    Chest,
    Hidden,
}

/// All-in-one-place goal: e.g. FF5's sealed weapons are the 12 hidden items of Sealed Castle Kuza.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AreaGoal {
    pub api: String,
    pub area: i64,
    pub kind: AreaGoalKind,
}

/// One title's profile: Steam achievement list, one-time chest places, missable bestiary entries,
/// area goals, and element names omitted from in-game weak-row sentences.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GameProfile {
    /// Lowercase title key such as `"ff5"` or `"ff6"`.
    pub key: String,
    /// API of the achievement that counts every hidden item, when the title has one. The progress
    /// view shows the hidden-item column only for a profile that names it; never guess from an API
    /// name, because `"hidden"` also appears in unrelated achievements (FF5's hidden job, FF4's
    /// hidden summons).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub hidden_item_achievement: Option<String>,
    /// API of the 100%-chest achievement, used to name the missed-chest warning.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chest_completion_achievement: Option<String>,
    /// The Steam achievement list, in the public page's order.
    pub achievements: Vec<AchievementInfo>,
    /// Chests lost for good after a story point, by area.
    pub one_time_places: Vec<OneTimePlace>,
    /// Bestiary numbers lost for good after a story point.
    pub bestiary_missables: Vec<MissableRule>,
    /// Achievements counted over one place's treasure of one kind.
    pub area_goals: Vec<AreaGoal>,
    /// Element names for ids the game's weak-row sentences leave out. The ids differ by game
    /// (10-28 dumps: FF3's 5 is wind, FF4's 6 is thrown weapons), so FF5's table is FF5's only.
    pub elements: BTreeMap<i64, String>,
}

/// One profile read: the data, or an empty profile and the reason it is empty.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProfileRead {
    pub profile: GameProfile,
    /// `None` when the file was read and checked; otherwise a Chinese explanation.
    pub message: Option<String>,
}

/// Shape-validation error returned by [`parse_profile`], carrying the Chinese diagnostic message.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("{message}")]
pub struct ProfileParseError {
    message: String,
}

impl ProfileParseError {
    fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

/// The profile of a title before any data file is available.
pub fn empty_profile(key: impl Into<String>) -> GameProfile {
    GameProfile {
        key: key.into(),
        hidden_item_achievement: None,
        chest_completion_achievement: None,
        achievements: Vec::new(),
        one_time_places: Vec::new(),
        bestiary_missables: Vec::new(),
        area_goals: Vec::new(),
        elements: BTreeMap::new(),
    }
}

/// Reads `<deps>/profiles/<ffN>.json`.
///
/// A missing file returns an empty profile with a Chinese message; an unreadable, non-JSON or
/// wrongly shaped file does the same, so a bad file never stops the panel from opening. An unknown
/// game key still returns [`Err(UnknownGame)`], as the shared registry does.
pub async fn read_profile(key: &str, env: &Env) -> Result<ProfileRead, UnknownGame> {
    let game = by_key(key)?;
    let path = deps_dir(env)
        .join("profiles")
        .join(format!("{}.json", game.key));

    let raw = match fs::read_to_string(&path).await {
        Ok(content) => content,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Ok(ProfileRead {
                profile: empty_profile(game.key),
                message: Some(format!(
                    "没有 {} 的档案 {};成就、一次性宝箱和限定图鉴按空处理。",
                    game.label,
                    path.display()
                )),
            });
        }
        Err(error) => {
            return Ok(ProfileRead {
                profile: empty_profile(game.key),
                message: Some(format!(
                    "读不了 {} 的档案 {}:{error}",
                    game.label,
                    path.display()
                )),
            });
        }
    };

    let value: Value = match serde_json::from_str(&raw) {
        Ok(parsed) => parsed,
        Err(error) => {
            return Ok(ProfileRead {
                profile: empty_profile(game.key),
                message: Some(format!("档案 {} 不是合法 JSON:{error}", path.display())),
            });
        }
    };

    match parse_profile(&value, game.key) {
        Ok(profile) => Ok(ProfileRead {
            profile,
            message: None,
        }),
        Err(error) => Ok(ProfileRead {
            profile: empty_profile(game.key),
            message: Some(format!("档案 {} 格式不对:{error}", path.display())),
        }),
    }
}

fn record_of<'a>(value: &'a Value, path: &str) -> Result<&'a Json, ProfileParseError> {
    value
        .as_object()
        .ok_or_else(|| ProfileParseError::new(format!("{path} 不是对象")))
}

fn string_of(value: Option<&Value>, path: &str) -> Result<String, ProfileParseError> {
    value
        .and_then(Value::as_str)
        .map(str::to_owned)
        .ok_or_else(|| ProfileParseError::new(format!("{path} 不是字符串")))
}

fn boolean_of(value: Option<&Value>, path: &str) -> Result<bool, ProfileParseError> {
    value
        .and_then(Value::as_bool)
        .ok_or_else(|| ProfileParseError::new(format!("{path} 不是布尔值")))
}

fn number_of(value: Option<&Value>, path: &str) -> Result<i64, ProfileParseError> {
    let Some(Value::Number(number)) = value else {
        return Err(ProfileParseError::new(format!("{path} 不是数字")));
    };
    if let Some(integer) = number.as_i64() {
        return Ok(integer);
    }
    if let Some(unsigned) = number.as_u64()
        && let Ok(integer) = i64::try_from(unsigned)
    {
        return Ok(integer);
    }
    if let Some(float) = number.as_f64()
        && float.is_finite()
        && float.fract() == 0.0
        && float >= i64::MIN as f64
        && float < 9_223_372_036_854_775_808.0
    {
        return Ok(float as i64);
    }
    Err(ProfileParseError::new(format!("{path} 不是数字")))
}

/// A missing or `null` list is empty; a present field of another type is an error.
fn list_at<'a>(value: Option<&'a Value>, path: &str) -> Result<&'a [Value], ProfileParseError> {
    match value {
        None | Some(Value::Null) => Ok(&[]),
        Some(Value::Array(items)) => Ok(items.as_slice()),
        Some(_) => Err(ProfileParseError::new(format!("{path} 不是数组"))),
    }
}

fn numbers_at(value: Option<&Value>, path: &str) -> Result<Vec<i64>, ProfileParseError> {
    list_at(value, path)?
        .iter()
        .enumerate()
        .map(|(index, item)| number_of(Some(item), &format!("{path}[{index}]")))
        .collect()
}

fn parse_achievement(value: &Value, path: &str) -> Result<AchievementInfo, ProfileParseError> {
    let row = record_of(value, path)?;
    Ok(AchievementInfo {
        api: string_of(row.get("api"), &format!("{path}.api"))?,
        name: string_of(row.get("name"), &format!("{path}.name"))?,
        description: string_of(row.get("description"), &format!("{path}.description"))?,
        hidden: boolean_of(row.get("hidden"), &format!("{path}.hidden"))?,
    })
}

fn parse_one_time_place(value: &Value, path: &str) -> Result<OneTimePlace, ProfileParseError> {
    let row = record_of(value, path)?;
    let area = number_of(row.get("area"), &format!("{path}.area"))?;
    let until = string_of(row.get("until"), &format!("{path}.until"))?;
    let past = match row.get("past") {
        None => None,
        Some(raw_past) => Some(string_of(Some(raw_past), &format!("{path}.past"))?),
    };
    Ok(OneTimePlace { area, until, past })
}

fn parse_missable_rule(value: &Value, path: &str) -> Result<MissableRule, ProfileParseError> {
    let row = record_of(value, path)?;
    let numbers = numbers_at(row.get("numbers"), &format!("{path}.numbers"))?;
    let areas = numbers_at(row.get("areas"), &format!("{path}.areas"))?;
    let until = string_of(row.get("until"), &format!("{path}.until"))?;
    let past = match row.get("past") {
        None => None,
        Some(raw_past) => Some(string_of(Some(raw_past), &format!("{path}.past"))?),
    };
    Ok(MissableRule {
        numbers,
        areas,
        until,
        past,
    })
}

fn parse_area_goal(value: &Value, path: &str) -> Result<AreaGoal, ProfileParseError> {
    let row = record_of(value, path)?;
    let kind = match row.get("kind").and_then(Value::as_str) {
        Some("chest") => AreaGoalKind::Chest,
        Some("hidden") => AreaGoalKind::Hidden,
        _ => {
            return Err(ProfileParseError::new(format!(
                "{path}.kind 不是 chest 或 hidden"
            )));
        }
    };
    Ok(AreaGoal {
        api: string_of(row.get("api"), &format!("{path}.api"))?,
        area: number_of(row.get("area"), &format!("{path}.area"))?,
        kind,
    })
}

/// Mirrors JavaScript `const id = Number(key); Number.isInteger(id) && id >= 0`.
fn parse_js_element_id(key: &str) -> Option<i64> {
    let trimmed = key.trim();
    if trimmed.is_empty() {
        // Matches JS `Number("") === 0` / `Number(" ") === 0`.
        return Some(0);
    }
    let parsed: f64 = trimmed.parse().ok()?;
    const MAX_SAFE_INT: f64 = 9_007_199_254_740_991.0;
    if !parsed.is_finite() || parsed.fract() != 0.0 || parsed < 0.0 || parsed > MAX_SAFE_INT {
        return None;
    }
    Some(parsed as i64)
}

fn parse_elements(
    value: Option<&Value>,
    path: &str,
) -> Result<BTreeMap<i64, String>, ProfileParseError> {
    let Some(present) = value else {
        return Ok(BTreeMap::new());
    };
    if present.is_null() {
        return Ok(BTreeMap::new());
    }
    let row = record_of(present, path)?;
    let mut elements = BTreeMap::new();
    for (key, name) in row {
        let Some(id) = parse_js_element_id(key) else {
            return Err(ProfileParseError::new(format!("{path}.{key} 不是属性编号")));
        };
        let label = string_of(Some(name), &format!("{path}.{key}"))?;
        elements.insert(id, label);
    }
    Ok(elements)
}

/// Checks one JSON value against the profile shape; the requested `key` wins over the file's.
pub fn parse_profile(
    value: &Value,
    key: impl Into<String>,
) -> Result<GameProfile, ProfileParseError> {
    let body = record_of(value, "档案")?;
    let hidden_item_achievement = match body.get("hiddenItemAchievement") {
        None => None,
        Some(raw) => Some(string_of(Some(raw), "hiddenItemAchievement")?),
    };
    let chest_completion_achievement = match body.get("chestCompletionAchievement") {
        None => None,
        Some(raw) => Some(string_of(Some(raw), "chestCompletionAchievement")?),
    };
    let achievements = list_at(body.get("achievements"), "achievements")?
        .iter()
        .enumerate()
        .map(|(index, item)| parse_achievement(item, &format!("achievements[{index}]")))
        .collect::<Result<Vec<_>, _>>()?;
    let one_time_places = list_at(body.get("oneTimePlaces"), "oneTimePlaces")?
        .iter()
        .enumerate()
        .map(|(index, item)| parse_one_time_place(item, &format!("oneTimePlaces[{index}]")))
        .collect::<Result<Vec<_>, _>>()?;
    let bestiary_missables = list_at(body.get("bestiaryMissables"), "bestiaryMissables")?
        .iter()
        .enumerate()
        .map(|(index, item)| parse_missable_rule(item, &format!("bestiaryMissables[{index}]")))
        .collect::<Result<Vec<_>, _>>()?;
    let area_goals = list_at(body.get("areaGoals"), "areaGoals")?
        .iter()
        .enumerate()
        .map(|(index, item)| parse_area_goal(item, &format!("areaGoals[{index}]")))
        .collect::<Result<Vec<_>, _>>()?;
    let elements = parse_elements(body.get("elements"), "elements")?;

    Ok(GameProfile {
        key: key.into(),
        hidden_item_achievement,
        chest_completion_achievement,
        achievements,
        one_time_places,
        bestiary_missables,
        area_goals,
        elements,
    })
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};

    use ffpr_data::shared::Env;
    use serde_json::json;

    use super::{
        AreaGoal, AreaGoalKind, GameProfile, OneTimePlace, empty_profile, parse_profile,
        read_profile,
    };

    static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new(label: &str) -> Self {
            let id = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "ffpr-skills-profiles-{label}-{}-{id}",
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

    fn fixture_profile_root() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("test")
            .join("fixtures")
            .join("skills")
            .join("progress")
    }

    fn fixture_env() -> Env {
        Env::from_pairs([(
            "FFPR_DEPS",
            fixture_profile_root().to_string_lossy().into_owned(),
        )])
    }

    #[tokio::test]
    async fn profile_json_is_read_into_the_typed_shape() {
        let read = read_profile("ff5", &fixture_env())
            .await
            .expect("known title ff5 must resolve");
        assert_eq!(read.message, None);
        assert_eq!(read.profile.key, "ff5");
        assert_eq!(
            read.profile.hidden_item_achievement.as_deref(),
            Some("hidden_2")
        );
        assert_eq!(read.profile.chest_completion_achievement, None);
        assert_eq!(read.profile.achievements.len(), 12);
        assert_eq!(read.profile.achievements[1].name, "测试的第一步");
        assert_eq!(
            read.profile.one_time_places[0],
            OneTimePlace {
                area: 71,
                until: "打倒测试塔首领前".to_owned(),
                past: Some("scenario_1".to_owned()),
            }
        );
        assert_eq!(read.profile.bestiary_missables[0].numbers, vec![28]);
        assert_eq!(
            read.profile.area_goals[0],
            AreaGoal {
                api: "sealed_3".to_owned(),
                area: 55,
                kind: AreaGoalKind::Hidden,
            }
        );
        assert_eq!(
            read.profile.elements.get(&4).map(String::as_str),
            Some("丁")
        );
    }

    #[tokio::test]
    async fn ff2_profile_keeps_chest_completion_without_hidden_item_achievement() {
        let read = read_profile("ff2", &fixture_env())
            .await
            .expect("known title ff2 must resolve");
        assert_eq!(read.message, None);
        assert_eq!(read.profile.hidden_item_achievement, None);
        assert_eq!(
            read.profile.chest_completion_achievement.as_deref(),
            Some("treasure_box_1")
        );
    }

    #[tokio::test]
    async fn missing_profile_returns_an_empty_one_with_a_chinese_explanation() {
        let read = read_profile("ff6", &fixture_env())
            .await
            .expect("known title ff6 must resolve");
        assert_eq!(read.profile, empty_profile("ff6"));
        let message = read.message.as_deref().unwrap_or("");
        assert!(message.contains("没有 FF6 的档案"), "got: {message}");
        assert!(message.contains("按空处理"), "got: {message}");
    }

    #[tokio::test]
    async fn non_json_profile_is_reported_instead_of_thrown() {
        let root = TempDir::new("non-json");
        let profiles_dir = root.path().join("profiles");
        tokio::fs::create_dir(&profiles_dir)
            .await
            .expect("create profiles dir");
        tokio::fs::write(profiles_dir.join("ff4.json"), r#"{"key":"#)
            .await
            .expect("write broken json");

        let env = Env::from_pairs([("FFPR_DEPS", root.path().to_string_lossy().into_owned())]);
        let read = read_profile("ff4", &env)
            .await
            .expect("known title ff4 must resolve");
        assert_eq!(read.profile, empty_profile("ff4"));
        let message = read.message.as_deref().unwrap_or("");
        assert!(message.contains("不是合法 JSON"), "got: {message}");
    }

    #[tokio::test]
    async fn wrongly_shaped_profile_is_reported_instead_of_thrown() {
        let read = read_profile("ff3", &fixture_env())
            .await
            .expect("known title ff3 must resolve");
        assert_eq!(read.profile, empty_profile("ff3"));
        let message = read.message.as_deref().unwrap_or("");
        assert!(message.contains("格式不对"), "got: {message}");
        assert!(message.contains("achievements 不是数组"), "got: {message}");
    }

    #[tokio::test]
    async fn unreadable_profile_is_reported_instead_of_thrown() {
        let root = TempDir::new("unreadable");
        let profiles_dir = root.path().join("profiles");
        tokio::fs::create_dir_all(profiles_dir.join("ff1.json"))
            .await
            .expect("create directory blocking ff1.json");

        let env = Env::from_pairs([("FFPR_DEPS", root.path().to_string_lossy().into_owned())]);
        let read = read_profile("FF1", &env)
            .await
            .expect("case-insensitive FF1 must resolve");
        assert_eq!(read.profile, empty_profile("ff1"));
        let message = read.message.as_deref().unwrap_or("");
        assert!(message.contains("读不了 FF1 的档案"), "got: {message}");
    }

    #[tokio::test]
    async fn unknown_game_key_returns_unknown_game_error() {
        let err = read_profile("ff7", &fixture_env())
            .await
            .expect_err("ff7 must return UnknownGame");
        assert!(err.to_string().contains("未知的作品 'ff7'"));
    }

    #[test]
    fn empty_profile_has_no_rows_of_any_kind() {
        assert_eq!(
            empty_profile("ff2"),
            GameProfile {
                key: "ff2".to_owned(),
                hidden_item_achievement: None,
                chest_completion_achievement: None,
                achievements: Vec::new(),
                one_time_places: Vec::new(),
                bestiary_missables: Vec::new(),
                area_goals: Vec::new(),
                elements: BTreeMap::new(),
            }
        );
        let serialized = serde_json::to_value(empty_profile("ff2")).expect("serialize empty");
        assert_eq!(
            serialized,
            json!({
                "key": "ff2",
                "achievements": [],
                "oneTimePlaces": [],
                "bestiaryMissables": [],
                "areaGoals": [],
                "elements": {}
            })
        );
    }

    #[test]
    fn parse_profile_validates_nested_fields_and_requested_key_wins() {
        let parsed = parse_profile(&json!({ "key": "wrong", "achievements": null }), "ff5")
            .expect("null lists default to empty");
        assert_eq!(parsed, empty_profile("ff5"));

        assert_eq!(
            parse_profile(&json!([]), "ff5")
                .expect_err("array root fails")
                .to_string(),
            "档案 不是对象"
        );
        assert_eq!(
            parse_profile(&json!({ "hiddenItemAchievement": null }), "ff5")
                .expect_err("null hiddenItemAchievement fails")
                .to_string(),
            "hiddenItemAchievement 不是字符串"
        );
        assert_eq!(
            parse_profile(
                &json!({ "oneTimePlaces": [{ "area": 1, "until": "x", "past": null }] }),
                "ff5"
            )
            .expect_err("null past fails")
            .to_string(),
            "oneTimePlaces[0].past 不是字符串"
        );
        assert_eq!(
            parse_profile(
                &json!({ "areaGoals": [{ "api": "a", "area": 1, "kind": "other" }] }),
                "ff5"
            )
            .expect_err("invalid area goal kind fails")
            .to_string(),
            "areaGoals[0].kind 不是 chest 或 hidden"
        );
        assert_eq!(
            parse_profile(&json!({ "elements": { "-1": "火" } }), "ff5")
                .expect_err("negative element id fails")
                .to_string(),
            "elements.-1 不是属性编号"
        );
        assert_eq!(
            parse_profile(&json!({ "elements": { "abc": "火" } }), "ff5")
                .expect_err("non-numeric element id fails")
                .to_string(),
            "elements.abc 不是属性编号"
        );
    }
}
