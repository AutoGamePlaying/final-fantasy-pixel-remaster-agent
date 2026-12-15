//! Bestiary progress and the Chinese monster introduction shared by the achievement page and the
//! panel. The static rows come from the typed `monsters` query and the per-save registered flags
//! from `achievements.bestiary`. Migrated from the old repository's `engine/bestiary.ts`, keeping
//! the 10-27 and 10-28 live-dump caveats.
//!
//! Corresponds to TypeScript `src/skills/progress/bestiary.ts`
//! (`docs/migration-plan.md` §3, §6 M5).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, Mutex};

use ffpr_io::replies::{
    AchievementBestiary, MonsterAttribute, MonsterInfo, parse_achievements, parse_monsters,
};
use ffpr_io::{GameIO, GameIoError};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use super::profiles::MissableRule;

fn contains_js_line_terminator(text: &str) -> bool {
    text.contains(['\n', '\r', '\u{2028}', '\u{2029}'])
}

/// Strips one optional trailing `"属性"` while keeping at least one character, mirroring
/// `(.+?)(?:属性)?` inside `WEAK_NAME`.
fn strip_optional_element_suffix(inner: &str) -> Option<&str> {
    if inner.is_empty() || contains_js_line_terminator(inner) {
        return None;
    }
    if let Some(prefix) = inner.strip_suffix("属性")
        && !prefix.is_empty()
    {
        return Some(prefix);
    }
    Some(inner)
}

/// Extracts the element name from the bridge's weak-row sentence: FF5 says `"对冰属性抵抗力低"`,
/// FF6 says `"弱点是火属性"`. Mirrors `/^(?:对(.+?)(?:属性)?抵抗力低|弱点是(.+?)(?:属性)?)$/`.
fn weak_element_name(sentence: &str) -> Option<&str> {
    if let Some(rest) = sentence.strip_prefix('对')
        && let Some(inner) = rest.strip_suffix("抵抗力低")
    {
        return strip_optional_element_suffix(inner);
    }
    if let Some(inner) = sentence.strip_prefix("弱点是") {
        return strip_optional_element_suffix(inner);
    }
    None
}

fn unique_strings<I, S>(values: I) -> Vec<String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for value in values {
        let text = value.as_ref();
        if text.is_empty() || !seen.insert(text.to_owned()) {
            continue;
        }
        out.push(text.to_owned());
    }
    out
}

/// AttributeGroup ids to element names, read from the sentences on the weak rows (task 20), then
/// the game's own table for ids no sentence names. On the 10-27 dump only weak rows carried a
/// name, and it was a sentence like `"对冰属性抵抗力低"`.
pub fn element_names(
    monsters: &[MonsterInfo],
    known: &BTreeMap<i64, String>,
) -> BTreeMap<i64, String> {
    let mut names = BTreeMap::new();
    for monster in monsters {
        let Some(attributes) = monster.attributes.as_deref() else {
            continue;
        };
        for attribute in attributes {
            let (Some(id), Some(raw_name)) = (attribute.id, attribute.name.as_deref()) else {
                continue;
            };
            if let Some(name) = weak_element_name(raw_name)
                && !name.is_empty()
            {
                names.entry(id).or_insert_with(|| name.to_owned());
            }
        }
    }
    for (&id, name) in known {
        names.entry(id).or_insert_with(|| name.clone());
    }
    names
}

/// The element name from [`element_names`], else the number: never another game's name.
pub fn attribute_name(id: Option<i64>, names: Option<&BTreeMap<i64, String>>) -> Option<String> {
    let id = id?;
    Some(
        names
            .and_then(|map| map.get(&id))
            .cloned()
            .unwrap_or_else(|| format!("属性 {id}")),
    )
}

const RESISTANCE_SECTIONS: [(i64, &str); 7] = [
    (1, "弱点"),
    (401, "双倍弱点"),
    (2, "减半"),
    (402, "大幅减半"),
    (3, "无效"),
    (4, "吸收"),
    (403, "吸收(物理为弱点)"),
];

fn resistance_lines(
    attributes: &[MonsterAttribute],
    names: Option<&BTreeMap<i64, String>>,
) -> Vec<String> {
    let mut lines = Vec::new();
    for (resistance_type, label) in RESISTANCE_SECTIONS {
        let chosen = unique_strings(
            attributes
                .iter()
                .filter(|attribute| attribute.r#type == Some(resistance_type))
                .map(|attribute| attribute_name(attribute.id, names).unwrap_or_default()),
        );
        if !chosen.is_empty() {
            lines.push(format!("{label}：{}", chosen.join("、")));
        }
    }
    lines
}

/// The per-monster Chinese introduction; empty lines are never returned.
pub fn format_monster_details(
    info: &MonsterInfo,
    habitats: &[String],
    guide_note: Option<&str>,
    status: Option<&str>,
    names: Option<&BTreeMap<i64, String>>,
) -> Vec<String> {
    let mut lines = Vec::new();
    let mut stats = Vec::new();
    // 10-27: some masters (the Sergeant) store level 0; a zero level says nothing.
    if let Some(lv) = info.lv
        && lv > 0
    {
        stats.push(format!("Lv {lv}"));
    }
    if let Some(hp) = info.hp {
        stats.push(format!("HP {hp}"));
    }
    if let Some(mp) = info.mp {
        stats.push(format!("MP {mp}"));
    }
    if let Some(exp) = info.exp {
        stats.push(format!("经验 {exp}"));
    }
    if let Some(gil) = info.gil {
        stats.push(format!("金钱 {gil}"));
    }
    if info.boss == Some(true) {
        stats.push("首领".to_owned());
    }
    if !stats.is_empty() {
        lines.push(stats.join(" · "));
    }

    let mut unreadable = Vec::new();
    match info.attributes.as_deref() {
        None => unreadable.push("属性"),
        Some(attributes) => {
            let resistances = resistance_lines(attributes, names);
            if !resistances.is_empty() {
                lines.push(resistances.join(" · "));
            }
        }
    }
    match info.conditions.as_deref() {
        None => unreadable.push("状态免疫"),
        Some(raw_conditions) => {
            let conditions = unique_strings(raw_conditions);
            if !conditions.is_empty() {
                let shown = &conditions[..conditions.len().min(8)];
                let suffix = if conditions.len() > 8 {
                    format!("等 {} 种", conditions.len())
                } else {
                    String::new()
                };
                lines.push(format!("状态免疫：{}{suffix}", shown.join("、")));
            }
        }
    }
    let mut loot = Vec::new();
    match (info.drops.as_deref(), info.steals.as_deref()) {
        (Some(raw_drops), Some(raw_steals)) => {
            let drops = unique_strings(raw_drops);
            let steals = unique_strings(raw_steals);
            if !drops.is_empty() {
                loot.push(format!("掉落：{}", drops.join("、")));
            }
            if !steals.is_empty() {
                loot.push(format!("偷窃：{}", steals.join("、")));
            }
            if !loot.is_empty() {
                lines.push(loot.join(" · "));
            }
        }
        _ => unreadable.push("掉落/偷窃"),
    }
    if !unreadable.is_empty() {
        lines.push(format!("{}资料读不到", unreadable.join("、")));
    }
    if !habitats.is_empty() {
        lines.push(format!("出没：{}", habitats.join("、")));
    }
    if let Some(note) = guide_note
        && !note.trim().is_empty()
    {
        lines.push(format!("攻略：{note}"));
    }
    if let Some(status) = status {
        lines.push(status.to_owned());
    }
    lines
}

/// Whether this unregistered number can no longer be obtained in the current save. The three
/// rules follow task 16: a passed `past` flag plus every recorded area inside the guide's areas
/// means lost; otherwise a rule with a deadline warns; a passed flag but an area elsewhere stays
/// unmarked because the game data disagrees with the guide.
pub fn monster_status<F>(
    number: i64,
    areas: &[i64],
    mut story_passed: F,
    rules: &[MissableRule],
) -> Option<String>
where
    F: FnMut(&str) -> bool,
{
    let rule = rules.iter().find(|item| item.numbers.contains(&number))?;
    let agrees = !areas.is_empty() && areas.iter().all(|area| rule.areas.contains(area));
    let past = rule.past.as_deref().is_some_and(&mut story_passed);
    // 10-27: Ronka's Stone Mask is also recorded in the Rift, so its deadline may not be real.
    if !past {
        return Some(if agrees {
            format!("限时:{}", rule.until)
        } else {
            format!("限时:{}(游戏记录别处也出现)", rule.until)
        });
    }
    agrees.then(|| "不可再获得".to_owned())
}

/// One successful static read, shared by `/ach` and the panel route.
#[derive(Debug, Default)]
pub struct MonsterCache {
    /// One read per game: the web app can outlive a switch from FF5 to FF6 (task 20).
    cached: Mutex<HashMap<String, Arc<[MonsterInfo]>>>,
}

impl MonsterCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub async fn load(
        &self,
        io: &dyn GameIO,
        cancel: &CancellationToken,
        game: &str,
    ) -> Result<Option<Arc<[MonsterInfo]>>, GameIoError> {
        {
            let guard = self
                .cached
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Some(known) = guard.get(game) {
                return Ok(Some(Arc::clone(known)));
            }
        }
        match io.query("monsters", None, cancel).await {
            Ok(reply) => match parse_monsters(&Value::Object(reply)) {
                Ok(monsters) => {
                    if monsters.is_empty() {
                        return Ok(None);
                    }
                    let arc: Arc<[MonsterInfo]> = Arc::from(monsters);
                    let mut guard = self
                        .cached
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    guard.insert(game.to_owned(), Arc::clone(&arc));
                    Ok(Some(arc))
                }
                Err(_) => {
                    if cancel.is_cancelled() {
                        return Err(GameIoError::new("操作已取消"));
                    }
                    // A failed read only leaves out the introductions this time; the next request retries.
                    Ok(None)
                }
            },
            Err(error) => {
                if cancel.is_cancelled() {
                    return Err(error);
                }
                // A failed read only leaves out the introductions this time; the next request retries.
                Ok(None)
            }
        }
    }
}

/// One successful achievement bestiary read, cached for the plugin process (task 18).
#[derive(Debug, Default)]
pub struct BestiaryAreaCache {
    /// One read per game, like [`MonsterCache`].
    cached: Mutex<HashMap<String, Arc<AchievementBestiary>>>,
}

impl BestiaryAreaCache {
    pub fn new() -> Self {
        Self::default()
    }

    pub async fn load(
        &self,
        io: &dyn GameIO,
        cancel: &CancellationToken,
        game: &str,
    ) -> Result<Option<Arc<AchievementBestiary>>, GameIoError> {
        {
            let guard = self
                .cached
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            if let Some(known) = guard.get(game) {
                return Ok(Some(Arc::clone(known)));
            }
        }
        match io.query("achievements", None, cancel).await {
            Ok(reply) => match parse_achievements(&Value::Object(reply)) {
                Ok(data) => {
                    let Some(bestiary) = data.bestiary else {
                        return Ok(None);
                    };
                    let arc = Arc::new(bestiary);
                    let mut guard = self
                        .cached
                        .lock()
                        .unwrap_or_else(|poisoned| poisoned.into_inner());
                    guard.insert(game.to_owned(), Arc::clone(&arc));
                    Ok(Some(arc))
                }
                Err(_) => {
                    if cancel.is_cancelled() {
                        return Err(GameIoError::new("操作已取消"));
                    }
                    Ok(None)
                }
            },
            Err(error) => {
                if cancel.is_cancelled() {
                    return Err(error);
                }
                Ok(None)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use ffpr_io::GameIoError;
    use ffpr_io::replies::{MonsterAttribute, MonsterInfo, parse_monsters};
    use serde_json::json;
    use tokio_util::sync::CancellationToken;

    use super::{
        BestiaryAreaCache, MonsterCache, element_names, format_monster_details, monster_status,
    };
    use crate::testing::progress_data::fake_io::{FakeQueryIo, QueryStep};
    use crate::testing::progress_data::load_profile;

    fn sample_monster() -> MonsterInfo {
        MonsterInfo {
            number: Some(38),
            monster: Some(121),
            name: Some("测试喧嚣鬼".to_owned()),
            lv: Some(17),
            hp: Some(240),
            mp: Some(0),
            exp: Some(300),
            gil: Some(120),
            boss: Some(true),
            species: Some(3),
            resistance_attribute: Some(12),
            resistance_condition: Some(5),
            attributes: Some(vec![
                MonsterAttribute {
                    id: Some(2),
                    name: None,
                    r#type: Some(1),
                },
                MonsterAttribute {
                    id: Some(3),
                    name: None,
                    r#type: Some(1),
                },
                MonsterAttribute {
                    id: Some(1),
                    name: None,
                    r#type: Some(2),
                },
                MonsterAttribute {
                    id: Some(5),
                    name: None,
                    r#type: Some(3),
                },
                MonsterAttribute {
                    id: Some(4),
                    name: None,
                    r#type: Some(4),
                },
                MonsterAttribute {
                    id: Some(8),
                    name: None,
                    r#type: Some(401),
                },
                MonsterAttribute {
                    id: Some(6),
                    name: None,
                    r#type: Some(402),
                },
                MonsterAttribute {
                    id: Some(7),
                    name: None,
                    r#type: Some(403),
                },
            ]),
            conditions: Some(vec![
                "状态甲".to_owned(),
                "状态乙".to_owned(),
                "状态丙".to_owned(),
                "状态丁".to_owned(),
                "状态戊".to_owned(),
                "状态己".to_owned(),
                "状态庚".to_owned(),
                "状态辛".to_owned(),
                "状态壬".to_owned(),
            ]),
            drops: Some(vec![
                "测试药".to_owned(),
                "测试药".to_owned(),
                "测试尾".to_owned(),
            ]),
            steals: Some(vec!["测试尾".to_owned()]),
        }
    }

    #[tokio::test]
    async fn a_monster_introduction_has_the_stats_resistances_immunities_and_loot() {
        let profile = load_profile().await.expect("load ff5 fixture profile");
        let names = element_names(&[], &profile.elements);
        let habitats = vec!["测试火船".to_owned(), "测试塔".to_owned()];
        let lines = format_monster_details(
            &sample_monster(),
            &habitats,
            Some("测试提示。"),
            Some("不可再获得"),
            Some(&names),
        );
        assert_eq!(lines.len(), 7);
        assert_eq!(
            lines[0],
            "Lv 17 · HP 240 · MP 0 · 经验 300 · 金钱 120 · 首领"
        );
        assert_eq!(
            lines[1],
            "弱点：乙、丙 · 双倍弱点：辛 · 减半：甲 · 大幅减半：己 · 无效：戊 · 吸收：丁 · 吸收(物理为弱点)：庚"
        );
        assert_eq!(
            lines[2],
            "状态免疫：状态甲、状态乙、状态丙、状态丁、状态戊、状态己、状态庚、状态辛等 9 种"
        );
        assert_eq!(lines[3], "掉落：测试药、测试尾 · 偷窃：测试尾");
        assert_eq!(lines[4], "出没：测试火船、测试塔");
        assert_eq!(lines[5], "攻略：测试提示。");
        assert_eq!(lines[6], "不可再获得");
    }

    #[test]
    fn a_monster_with_nothing_to_say_contributes_no_empty_lines() {
        let mut empty = sample_monster();
        empty.lv = None;
        empty.hp = None;
        empty.mp = None;
        empty.exp = None;
        empty.gil = None;
        empty.boss = Some(false);
        empty.attributes = Some(Vec::new());
        empty.conditions = Some(Vec::new());
        empty.drops = Some(Vec::new());
        empty.steals = Some(Vec::new());
        assert_eq!(
            format_monster_details(&empty, &[], None, None, None),
            Vec::<String>::new()
        );
    }

    #[tokio::test]
    async fn a_passed_flag_and_only_the_guides_area_means_the_monster_is_gone() {
        let profile = load_profile().await.expect("load ff5 fixture profile");
        assert_eq!(
            monster_status(28, &[71], |_| true, &profile.bestiary_missables),
            Some("不可再获得".to_owned())
        );
        assert_eq!(
            monster_status(28, &[71], |_| false, &profile.bestiary_missables),
            Some("限时:打倒测试塔首领前".to_owned())
        );
        assert_eq!(
            monster_status(28, &[71, 72], |_| true, &profile.bestiary_missables),
            None
        );
        assert_eq!(
            monster_status(64, &[99], |_| false, &profile.bestiary_missables),
            Some("限时:打倒测试遗迹首领前(游戏记录别处也出现)".to_owned())
        );
    }

    #[tokio::test]
    async fn a_rule_without_a_past_flag_only_warns_and_an_unknown_number_is_unmarked() {
        let profile = load_profile().await.expect("load ff5 fixture profile");
        assert_eq!(
            monster_status(64, &[34, 74], |_| true, &profile.bestiary_missables),
            Some("限时:打倒测试遗迹首领前".to_owned())
        );
        assert_eq!(
            monster_status(999, &[1], |_| true, &profile.bestiary_missables),
            None
        );
    }

    #[test]
    fn element_names_are_read_from_both_weak_row_sentence_shapes() {
        let monsters = parse_monsters(&json!({
            "ok": true,
            "monsters": [
                {
                    "number": 1,
                    "name": "测试魔物甲",
                    "attributes": [
                        { "id": 6, "name": "弱点是己属性", "type": 1 },
                        { "id": 1, "name": "对甲属性抵抗力低", "type": 1 },
                        { "id": 4, "name": "对丁抵抗力低", "type": 1 },
                    ],
                },
            ],
        }))
        .expect("parse monsters");
        assert_eq!(
            element_names(&monsters, &BTreeMap::new()),
            BTreeMap::from([
                (1, "甲".to_owned()),
                (4, "丁".to_owned()),
                (6, "己".to_owned()),
            ])
        );
    }

    #[tokio::test]
    async fn element_names_come_from_the_id_not_only_the_bridges_sentence() {
        let profile = load_profile().await.expect("load ff5 fixture profile");
        let monsters = parse_monsters(&json!({
            "ok": true,
            "monsters": [
                {
                    "number": 38,
                    "name": "测试魔物乙",
                    "attributes": [
                        { "id": 5, "name": "对戊属性抵抗力低", "type": 1 },
                        { "id": 2, "name": null, "type": 4 },
                    ],
                    "conditions": [],
                    "drops": [],
                    "steals": [],
                },
            ],
        }))
        .expect("parse monsters");
        let monster = monsters.first().expect("one monster");
        let names = element_names(&monsters, &profile.elements);
        assert_eq!(
            format_monster_details(monster, &[], None, None, Some(&names)),
            vec!["弱点：戊 · 吸收：乙".to_owned()]
        );
    }

    #[test]
    fn another_game_never_borrows_this_profiles_element_names() {
        let monsters = parse_monsters(&json!({
            "ok": true,
            "monsters": [
                {
                    "number": 1,
                    "name": "测试魔物丙",
                    "attributes": [{ "id": 4, "name": null, "type": 4 }],
                    "conditions": [],
                    "drops": [],
                    "steals": [],
                },
            ],
        }))
        .expect("parse monsters");
        let monster = monsters.first().expect("one monster");
        let names = element_names(&monsters, &BTreeMap::new());
        assert_eq!(
            format_monster_details(monster, &[], None, None, Some(&names)),
            vec!["吸收：属性 4".to_owned()]
        );
    }

    #[test]
    fn a_zero_level_is_left_out_of_the_stats_line() {
        let mut monster = sample_monster();
        monster.lv = Some(0);
        monster.boss = Some(false);
        let lines = format_monster_details(&monster, &[], None, None, None);
        assert_eq!(
            lines.first().map(String::as_str),
            Some("HP 240 · MP 0 · 经验 300 · 金钱 120")
        );
    }

    #[tokio::test]
    async fn the_monster_cache_retries_a_failed_read_and_queries_once_after_success() {
        let calls = Arc::new(AtomicUsize::new(0));
        let calls_first = Arc::clone(&calls);
        let calls_second = Arc::clone(&calls);
        let pilot = FakeQueryIo::new().on_query_seq(
            "monsters",
            vec![
                QueryStep::func(move || {
                    calls_first.fetch_add(1, Ordering::SeqCst);
                    Err(GameIoError::new("暂时读不到"))
                }),
                QueryStep::func(move || {
                    calls_second.fetch_add(1, Ordering::SeqCst);
                    Ok(json!({
                        "ok": true,
                        "monsters": [{ "number": 1, "name": "测试魔物甲" }],
                    })
                    .as_object()
                    .cloned()
                    .expect("reply object"))
                }),
            ],
        );
        let cache = MonsterCache::new();
        let cancel = CancellationToken::new();

        assert_eq!(
            cache.load(&pilot, &cancel, "").await.expect("first load"),
            None
        );
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        let first = cache
            .load(&pilot, &cancel, "")
            .await
            .expect("second load")
            .expect("cached monsters");
        assert_eq!(first[0].name.as_deref(), Some("测试魔物甲"));
        assert_eq!(calls.load(Ordering::SeqCst), 2);

        let second = cache
            .load(&pilot, &cancel, "")
            .await
            .expect("third load")
            .expect("reused monsters");
        assert!(Arc::ptr_eq(&first, &second));
        assert_eq!(calls.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn the_monster_cache_keeps_one_read_per_game() {
        let pilot = FakeQueryIo::new().on_query_seq(
            "monsters",
            vec![
                QueryStep::value(json!({
                    "ok": true,
                    "monsters": [{ "number": 1, "name": "测试魔物甲" }],
                })),
                QueryStep::value(json!({
                    "ok": true,
                    "monsters": [{ "number": 1, "name": "测试魔物乙" }],
                })),
            ],
        );
        let cache = MonsterCache::new();
        let cancel = CancellationToken::new();

        assert_eq!(
            cache
                .load(&pilot, &cancel, "ff5")
                .await
                .expect("ff5")
                .expect("ff5 rows")[0]
                .name
                .as_deref(),
            Some("测试魔物甲")
        );
        assert_eq!(
            cache
                .load(&pilot, &cancel, "ff6")
                .await
                .expect("ff6")
                .expect("ff6 rows")[0]
                .name
                .as_deref(),
            Some("测试魔物乙")
        );
        assert_eq!(
            cache
                .load(&pilot, &cancel, "ff5")
                .await
                .expect("ff5 cached")
                .expect("ff5 cached rows")[0]
                .name
                .as_deref(),
            Some("测试魔物甲")
        );
    }

    #[tokio::test]
    async fn the_bestiary_area_cache_reads_achievements_once_and_keeps_null_on_failure() {
        let pilot = FakeQueryIo::new().on_query_seq(
            "achievements",
            vec![
                QueryStep::value(json!({
                    "ok": true,
                    "achievements": { "bestiary": null },
                })),
                QueryStep::value(json!({
                    "ok": true,
                    "achievements": {
                        "bestiary": {
                            "entries": [{ "number": 1, "name": "测试魔物甲", "registered": true, "areas": [8] }],
                            "areas": { "8": "测试神殿" },
                        },
                    },
                })),
            ],
        );
        let cache = BestiaryAreaCache::new();
        let cancel = CancellationToken::new();

        assert_eq!(
            cache
                .load(&pilot, &cancel, "ff5")
                .await
                .expect("first load"),
            None
        );
        let first = cache
            .load(&pilot, &cancel, "ff5")
            .await
            .expect("second load")
            .expect("bestiary");
        assert_eq!(first.entries.len(), 1);
        let second = cache
            .load(&pilot, &cancel, "ff5")
            .await
            .expect("third load")
            .expect("cached bestiary");
        assert!(Arc::ptr_eq(&first, &second));
        assert_eq!(pilot.calls().len(), 2);
    }

    #[test]
    fn unreadable_monster_lists_say_so_instead_of_showing_empty_sections() {
        let mut info = sample_monster();
        info.attributes = None;
        info.conditions = None;
        info.drops = None;
        info.steals = None;

        let lines = format_monster_details(&info, &[], None, None, None);
        assert!(
            lines
                .iter()
                .any(|line| line == "属性、状态免疫、掉落/偷窃资料读不到"),
            "got: {lines:?}"
        );
        assert!(!lines.iter().any(|line| line.starts_with("状态免疫：")));
        assert!(!lines.iter().any(|line| line.starts_with("掉落：")));
        assert_eq!(
            element_names(&[info], &BTreeMap::from([(2, "冰".to_owned())])),
            BTreeMap::from([(2, "冰".to_owned())])
        );
    }

    #[tokio::test]
    async fn cancelled_cache_loads_propagate_cancellation_error() {
        let pilot = FakeQueryIo::new()
            .on_query("monsters", QueryStep::error("should not run"))
            .on_query("achievements", QueryStep::error("should not run"));
        let cancel = CancellationToken::new();
        cancel.cancel();

        let monster_cache = MonsterCache::new();
        assert!(monster_cache.load(&pilot, &cancel, "ff5").await.is_err());

        let bestiary_cache = BestiaryAreaCache::new();
        assert!(bestiary_cache.load(&pilot, &cancel, "ff5").await.is_err());
    }
}
