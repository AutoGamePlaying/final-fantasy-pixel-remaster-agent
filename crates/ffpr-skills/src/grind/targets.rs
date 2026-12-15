//! Grind targets, progress and the per-monster bestiary budget (docs/game-split.md §1
//! `bestiaryDeferBattles`/`bestiaryMissableMinutes`, §3.3 `bestiaryBudget/refreshBudget/
//! budgetCheck`, §4 `skills/grind/targets` and §5 task I). The target is a discriminated union of
//! a bestiary monster id, a blue-magic content id, a battle count, a level or a gil amount; the
//! caller resolves plan ids to these.
//!
//! Two live lessons shape the checks:
//! - 11-12: blue magic is judged by `bluemagic.learned`, never by `all`. `all` is every spell in
//!   the game and made the old loop believe it had learned everything.
//! - 11-12: a target with no number must not finish at zero battles just because the book looks
//!   complete. Every battle line below is explicit, and a missing read is `unknown`, not done.
//! - The target area is checked against data's encounter rows before the first step: an
//!   unreachable monster is reported instead of wasting the whole budget.
//!
//! Corresponds to TypeScript `src/skills/grind/targets.ts`.

use std::collections::HashSet;

use ffpr_data::shared::{format_js_number, js_round};
use ffpr_data::{
    EncounterRow, GameData, MonsterRow, encounters_for_area, encounters_for_map, monster_by_id,
};
use ffpr_io::{GameIO, create_game_client};
use serde::{Deserialize, Serialize};
use tokio_util::sync::CancellationToken;

use super::state::{GrindSnapshot, serialize_option_js_f64};

/// One grind target.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind")]
pub enum GrindTarget {
    #[serde(rename = "bestiary", rename_all = "camelCase")]
    Bestiary {
        monster_ids: Vec<i64>,
    },
    #[serde(rename = "blueMagic", rename_all = "camelCase")]
    BlueMagic {
        magic_ids: Vec<i64>,
    },
    Battles {
        count: i64,
    },
    Level {
        level: i64,
    },
    Gil {
        amount: i64,
    },
}

/// One missing bestiary row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BestiaryMissing {
    pub book_id: i64,
    pub name: String,
}

/// Bestiary progress read from the save's own book.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BestiaryTargetProgress {
    pub registered: i64,
    pub total: i64,
    pub missing_book_ids: Vec<i64>,
    pub missing: Vec<BestiaryMissing>,
}

/// One missing blue-magic row.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BlueMagicMissing {
    pub magic_id: i64,
    pub name: String,
}

/// Blue-magic progress read from the save's learned list.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BlueMagicTargetProgress {
    pub learned: i64,
    pub total: i64,
    pub missing_magic_ids: Vec<i64>,
    pub missing: Vec<BlueMagicMissing>,
}

/// Progress of a battle-count target.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CountTargetProgress {
    pub current: i64,
    pub target: i64,
}

/// Progress of a level or gil target.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ValueTargetProgress {
    pub current: Option<i64>,
    pub target: i64,
}

/// Progress of every kind of target in one pass.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TargetProgress {
    pub bestiary: Option<BestiaryTargetProgress>,
    pub blue_magic: Option<BlueMagicTargetProgress>,
    pub battles: Option<CountTargetProgress>,
    pub level: Option<ValueTargetProgress>,
    pub gil: Option<ValueTargetProgress>,
    pub done: bool,
    /// A monotonic number for "did this battle make any progress".
    pub score: i64,
}

/// Which read failed while computing progress.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ProgressStage {
    Bestiary,
    BlueMagic,
    Level,
    Gil,
    Data,
}

/// Result of [`read_progress`].
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum ProgressRead {
    #[serde(rename_all = "camelCase")]
    Ok { progress: TargetProgress },
    #[serde(rename_all = "camelCase")]
    Unknown {
        stage: ProgressStage,
        detail: String,
    },
}

impl ProgressRead {
    pub fn progress(&self) -> Option<&TargetProgress> {
        match self {
            Self::Ok { progress } => Some(progress),
            Self::Unknown { .. } => None,
        }
    }
}

fn ordered_set(map: &mut Vec<(i64, String)>, key: i64, value: String) {
    if let Some((_, existing)) = map.iter_mut().find(|(known, _)| *known == key) {
        *existing = value;
        return;
    }
    map.push((key, value));
}

/// The book rows behind the target monster ids; a missing id is a data gap, not a target.
fn bestiary_books(data: &GameData, monster_ids: &[i64]) -> Result<Vec<(i64, String)>, String> {
    let mut books = Vec::new();
    for &monster_id in monster_ids {
        let found = monster_by_id(data, monster_id);
        let Some(monster) = found.value else {
            return Err(found
                .reason
                .unwrap_or_else(|| format!("没有怪物 {monster_id} 的数据")));
        };
        let Some(book_id) = monster.book_id else {
            return Err(format!(
                "怪物 {monster_id}「{}」没有图鉴编号,不能按图鉴判断",
                monster.name.unwrap_or_default()
            ));
        };
        let name = monster.name.unwrap_or_else(|| format!("图鉴 {book_id}"));
        ordered_set(&mut books, book_id, name);
    }
    Ok(books)
}

fn blue_magic_names(data: &GameData, magic_ids: &[i64]) -> Result<Vec<(i64, String)>, String> {
    let mut names = Vec::new();
    for &magic_id in magic_ids {
        let Some(row) = data.magic.iter().find(|magic| magic.id == magic_id) else {
            return Err(format!("没有魔法 {magic_id} 的数据"));
        };
        let name = row
            .name
            .clone()
            .unwrap_or_else(|| format!("魔法 {magic_id}"));
        ordered_set(&mut names, magic_id, name);
    }
    Ok(names)
}

fn count_bestiary(books: &[(i64, String)], registered: &HashSet<i64>) -> BestiaryTargetProgress {
    let missing: Vec<BestiaryMissing> = books
        .iter()
        .filter(|(book_id, _)| !registered.contains(book_id))
        .map(|(book_id, name)| BestiaryMissing {
            book_id: *book_id,
            name: name.clone(),
        })
        .collect();
    BestiaryTargetProgress {
        registered: books.len() as i64 - missing.len() as i64,
        total: books.len() as i64,
        missing_book_ids: missing.iter().map(|item| item.book_id).collect(),
        missing,
    }
}

fn count_blue_magic(
    names: &[(i64, String)],
    learned_ids: &HashSet<i64>,
    learned_names: &HashSet<String>,
) -> BlueMagicTargetProgress {
    let missing: Vec<BlueMagicMissing> = names
        .iter()
        .filter(|(id, name)| !learned_ids.contains(id) && !learned_names.contains(name))
        .map(|(magic_id, name)| BlueMagicMissing {
            magic_id: *magic_id,
            name: name.clone(),
        })
        .collect();
    BlueMagicTargetProgress {
        learned: names.len() as i64 - missing.len() as i64,
        total: names.len() as i64,
        missing_magic_ids: missing.iter().map(|item| item.magic_id).collect(),
        missing,
    }
}

fn done_of(
    bestiary: Option<&BestiaryTargetProgress>,
    blue_magic: Option<&BlueMagicTargetProgress>,
    battles: Option<&CountTargetProgress>,
    level: Option<&ValueTargetProgress>,
    gil: Option<&ValueTargetProgress>,
) -> bool {
    if let Some(bestiary) = bestiary
        && !bestiary.missing_book_ids.is_empty()
    {
        return false;
    }
    if let Some(blue_magic) = blue_magic
        && !blue_magic.missing_magic_ids.is_empty()
    {
        return false;
    }
    if let Some(battles) = battles
        && battles.current < battles.target
    {
        return false;
    }
    if let Some(level) = level
        && (level.current.is_none() || level.current.is_some_and(|current| current < level.target))
    {
        return false;
    }
    if let Some(gil) = gil
        && (gil.current.is_none() || gil.current.is_some_and(|current| current < gil.target))
    {
        return false;
    }
    true
}

/// Read the progress the targets need. `battles` is this grind call's count (the plan's `battles`
/// means battles fought here, not the save's lifetime wins). Bestiary and blue magic come from
/// the save's own reads; gil and level come from the same snapshot the loop already has.
pub async fn read_progress(
    io: &dyn GameIO,
    cancel: &CancellationToken,
    targets: &[GrindTarget],
    data: &GameData,
    snapshot: &GrindSnapshot,
    battles: i64,
) -> ProgressRead {
    let client = create_game_client(io, cancel);
    let bestiary_target = targets.iter().find_map(|target| match target {
        GrindTarget::Bestiary { monster_ids } => Some(monster_ids),
        _ => None,
    });
    let blue_target = targets.iter().find_map(|target| match target {
        GrindTarget::BlueMagic { magic_ids } => Some(magic_ids),
        _ => None,
    });
    let level_target = targets.iter().find_map(|target| match target {
        GrindTarget::Level { level } => Some(level),
        _ => None,
    });
    let gil_target = targets.iter().find_map(|target| match target {
        GrindTarget::Gil { amount } => Some(amount),
        _ => None,
    });
    let battles_target = targets.iter().find_map(|target| match target {
        GrindTarget::Battles { count } => Some(count),
        _ => None,
    });

    let mut bestiary: Option<BestiaryTargetProgress> = None;
    if let Some(monster_ids) = bestiary_target {
        let books = match bestiary_books(data, monster_ids) {
            Ok(books) => books,
            Err(error) => {
                return ProgressRead::Unknown {
                    stage: ProgressStage::Data,
                    detail: error,
                };
            }
        };
        let achievements = match client.achievements().await {
            Ok(achievements) => achievements,
            Err(error) => {
                return ProgressRead::Unknown {
                    stage: ProgressStage::Bestiary,
                    detail: format!("读本档图鉴失败:{error}"),
                };
            }
        };
        let Some(book_section) = achievements.bestiary else {
            return ProgressRead::Unknown {
                stage: ProgressStage::Bestiary,
                detail: "成就回复里没有本档图鉴,不能判断目标怪登记了没有".to_owned(),
            };
        };
        let registered: HashSet<i64> = book_section
            .entries
            .into_iter()
            .filter_map(|entry| {
                if entry.registered == Some(true) {
                    entry.number
                } else {
                    None
                }
            })
            .collect();
        bestiary = Some(count_bestiary(&books, &registered));
    }

    let mut blue_magic: Option<BlueMagicTargetProgress> = None;
    if let Some(magic_ids) = blue_target {
        let names = match blue_magic_names(data, magic_ids) {
            Ok(names) => names,
            Err(error) => {
                return ProgressRead::Unknown {
                    stage: ProgressStage::Data,
                    detail: error,
                };
            }
        };
        let blue = match client.bluemagic().await {
            Ok(blue) => blue,
            Err(error) => {
                return ProgressRead::Unknown {
                    stage: ProgressStage::BlueMagic,
                    detail: format!("读青魔法失败:{error}"),
                };
            }
        };
        // 11-12: only `learned` answers "does the party know this?"; `all` is the whole game list.
        let Some(learned) = blue.learned else {
            return ProgressRead::Unknown {
                stage: ProgressStage::BlueMagic,
                detail: "青魔法回复里读不到已学会列表(learned 是 null),不能判断学没学会".to_owned(),
            };
        };
        let learned_ids: HashSet<i64> = learned.iter().filter_map(|row| row.id).collect();
        let learned_names: HashSet<String> = learned
            .iter()
            .filter_map(|row| row.name.clone())
            .filter(|name| !name.is_empty())
            .collect();
        blue_magic = Some(count_blue_magic(&names, &learned_ids, &learned_names));
    }

    let mut level: Option<ValueTargetProgress> = None;
    if let Some(target_level) = level_target {
        let Some(current) = snapshot.min_level else {
            return ProgressRead::Unknown {
                stage: ProgressStage::Level,
                detail: "队伍回复里读不到等级,不能判断成长目标达没达成".to_owned(),
            };
        };
        level = Some(ValueTargetProgress {
            current: Some(current),
            target: *target_level,
        });
    }

    let mut gil: Option<ValueTargetProgress> = None;
    if let Some(target_gil) = gil_target {
        let Some(current) = snapshot.gil else {
            return ProgressRead::Unknown {
                stage: ProgressStage::Gil,
                detail: "队伍回复里读不到钱,不能判断攒钱目标".to_owned(),
            };
        };
        gil = Some(ValueTargetProgress {
            current: Some(current),
            target: *target_gil,
        });
    }

    let battles_progress = battles_target.map(|count| CountTargetProgress {
        current: battles,
        target: *count,
    });
    let done = done_of(
        bestiary.as_ref(),
        blue_magic.as_ref(),
        battles_progress.as_ref(),
        level.as_ref(),
        gil.as_ref(),
    );
    let mut score = 0_i64;
    if let Some(bestiary) = &bestiary {
        score += bestiary.registered;
    }
    if let Some(blue_magic) = &blue_magic {
        score += blue_magic.learned;
    }
    if let Some(battles_progress) = &battles_progress {
        score += battles_progress.current;
    }
    if let Some(level) = &level
        && let Some(current) = level.current
    {
        score += current;
    }
    if let Some(gil) = &gil
        && let Some(current) = gil.current
    {
        score += current;
    }
    ProgressRead::Ok {
        progress: TargetProgress {
            bestiary,
            blue_magic,
            battles: battles_progress,
            level,
            gil,
            done,
            score,
        },
    }
}

/// Encounter rows and monster ids available in one map or area.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AreaEncounters {
    pub map_id: i64,
    pub area_id: Option<i64>,
    pub rows: Vec<EncounterRow>,
    pub monster_ids: Vec<i64>,
}

/// Whether the data can meet the requested targets in this map/area.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "kebab-case")]
pub enum Availability {
    #[serde(rename_all = "camelCase")]
    Ok {
        area: AreaEncounters,
    },
    #[serde(rename_all = "camelCase")]
    NotInArea {
        bestiary: Vec<String>,
        blue_magic: Vec<String>,
        detail: String,
    },
    #[serde(rename_all = "camelCase")]
    NoEncounters {
        detail: String,
    },
    Unknown {
        detail: String,
    },
}

fn area_rows(data: &GameData, map_id: i64, area_id: Option<i64>) -> AreaEncounters {
    // A map's own rows are the live table (map 205: 65% for book 10). The area-wide table is
    // shared by many maps (area 8 has 140 duplicate rows) and made the same monster look 2%.
    let on_map = encounters_for_map(data, map_id);
    let map_only: Vec<EncounterRow> = on_map
        .values
        .iter()
        .filter(|row| row.map_id == Some(map_id))
        .cloned()
        .collect();
    let rows = if !map_only.is_empty() {
        map_only
    } else {
        match area_id {
            None => on_map.values,
            Some(area_id) => encounters_for_area(data, area_id).values,
        }
    };
    let mut monster_ids: Vec<i64> = Vec::new();
    for row in &rows {
        if row.weight.unwrap_or(0) <= 0 {
            continue;
        }
        for &monster_id in &row.monster_ids {
            if !monster_ids.contains(&monster_id) {
                monster_ids.push(monster_id);
            }
        }
    }
    AreaEncounters {
        map_id,
        area_id,
        rows,
        monster_ids,
    }
}

/// Can this area meet every target? Bestiary ids and blue-magic learning monsters must appear in
/// the data's encounter rows; no rows at all cannot fight anything. Data that cannot be resolved
/// is `unknown`, never "not in the area" (§7 item 8).
pub fn availability(
    data: &GameData,
    map_id: i64,
    area_id: Option<i64>,
    targets: &[GrindTarget],
) -> Availability {
    let area = area_rows(data, map_id, area_id);
    if area.rows.is_empty() || area.monster_ids.is_empty() {
        let where_text = match area_id {
            None => format!("地图 {map_id}"),
            Some(area_id) => format!("区域 {area_id}"),
        };
        return Availability::NoEncounters {
            detail: format!("数据里{where_text}没有有效的遇敌组,刷不出战斗"),
        };
    }
    let mut missing_bestiary: Vec<String> = Vec::new();
    let mut missing_blue: Vec<String> = Vec::new();
    for target in targets {
        match target {
            GrindTarget::Bestiary { monster_ids } => {
                for &monster_id in monster_ids {
                    let found = monster_by_id(data, monster_id);
                    let Some(monster) = found.value else {
                        return Availability::Unknown {
                            detail: found
                                .reason
                                .unwrap_or_else(|| format!("没有怪物 {monster_id} 的数据")),
                        };
                    };
                    if !area.monster_ids.contains(&monster_id) {
                        missing_bestiary.push(format!(
                            "{monster_id}「{}」",
                            monster.name.unwrap_or_default()
                        ));
                    }
                }
            }
            GrindTarget::BlueMagic { magic_ids } => {
                for &magic_id in magic_ids {
                    let Some(magic) = data.magic.iter().find(|row| row.id == magic_id) else {
                        return Availability::Unknown {
                            detail: format!("没有魔法 {magic_id} 的数据"),
                        };
                    };
                    let can_learn = area.monster_ids.iter().any(|monster_id| {
                        monster_by_id(data, *monster_id)
                            .value
                            .is_some_and(|monster| has_blue_magic_move(&monster, magic_id))
                    });
                    if !can_learn {
                        missing_blue.push(format!(
                            "{magic_id}「{}」",
                            magic.name.clone().unwrap_or_default()
                        ));
                    }
                }
            }
            GrindTarget::Battles { .. } | GrindTarget::Level { .. } | GrindTarget::Gil { .. } => {}
        }
    }
    if !missing_bestiary.is_empty() || !missing_blue.is_empty() {
        let mut parts: Vec<String> = Vec::new();
        if !missing_bestiary.is_empty() {
            parts.push(format!("图鉴怪 {}", missing_bestiary.join("、")));
        }
        if !missing_blue.is_empty() {
            parts.push(format!("青魔法 {}", missing_blue.join("、")));
        }
        return Availability::NotInArea {
            bestiary: missing_bestiary,
            blue_magic: missing_blue,
            detail: format!("目标不在这个区域的遇敌表里:{};没有开刷", parts.join(";")),
        };
    }
    Availability::Ok { area }
}

fn has_blue_magic_move(monster: &MonsterRow, magic_id: i64) -> bool {
    monster
        .moves
        .as_deref()
        .unwrap_or(&[])
        .iter()
        .any(|row| row.ability_id == Some(magic_id) && row.blue_magic == Some(true))
}

/// One bestiary monster's plan and budget.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BestiaryBudgetItem {
    pub monster_id: i64,
    pub book_id: i64,
    pub name: String,
    #[serde(serialize_with = "serialize_option_js_f64")]
    pub chance: Option<f64>,
    pub expected_battles: Option<i64>,
    pub missable: bool,
    pub defer_battles: Option<i64>,
    pub missable_battles: Option<i64>,
    pub gave_up: bool,
    pub gave_up_at: Option<i64>,
    pub registered: bool,
}

/// Options for the bestiary budget checks.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct BestiaryBudgetOptions {
    /// Task 68 default: a monster that appears later gets this many battles before deferring.
    pub defer_battles: Option<i64>,
    /// Task 68 default: a missable monster's grind stops after this many minutes.
    pub missable_minutes: Option<f64>,
    /// Monsters the caller knows are lost after a story point (profile data, not in data/).
    pub missable_monster_ids: Option<Vec<i64>>,
}

impl BestiaryBudgetOptions {
    fn missable_minutes(&self) -> f64 {
        self.missable_minutes
            .unwrap_or(DEFAULT_BESTIARY_MISSABLE_MINUTES)
    }
}

pub const DEFAULT_BESTIARY_DEFER_BATTLES: i64 = 15;
pub const DEFAULT_BESTIARY_MISSABLE_MINUTES: f64 = 40.0;

fn clamp_budget(expected: i64, low: i64, high: i64) -> i64 {
    low.max(expected.min(low.max(high)))
}

fn chance_of(monster_id: i64, rows: &[EncounterRow]) -> Option<f64> {
    let mut total = 0.0_f64;
    let mut present = 0.0_f64;
    for row in rows {
        let weight = row.weight.unwrap_or(0).max(0) as f64;
        if weight == 0.0 {
            continue;
        }
        total += weight;
        if row.monster_ids.contains(&monster_id) {
            present += weight;
        }
    }
    if total == 0.0 {
        None
    } else {
        Some(present / total)
    }
}

/// One budget per missing bestiary monster, from its share of the area's formation weights.
/// A missable monster gets a wider cap and also a wall-clock cap; an ordinary low-probability
/// monster is deferred after a bounded battle count instead of spending the whole grind on it.
pub fn plan_bestiary_budget(
    data: &GameData,
    area: &AreaEncounters,
    monster_ids: &[i64],
    options: BestiaryBudgetOptions,
) -> Vec<BestiaryBudgetItem> {
    let defer_max = options
        .defer_battles
        .unwrap_or(DEFAULT_BESTIARY_DEFER_BATTLES);
    let missable_ids: HashSet<i64> = options
        .missable_monster_ids
        .clone()
        .unwrap_or_default()
        .into_iter()
        .collect();
    let mut items = Vec::new();
    for &monster_id in monster_ids {
        let found = monster_by_id(data, monster_id);
        let Some(monster) = found.value else {
            continue;
        };
        let Some(book_id) = monster.book_id else {
            continue;
        };
        let chance = chance_of(monster_id, &area.rows);
        let expected = match chance {
            Some(chance) if chance > 0.0 => Some(((1.0 / chance).ceil() as i64).max(1)),
            _ => None,
        };
        let missable = missable_ids.contains(&monster_id);
        // Only a genuinely low-probability monster is deferred after a small battle budget. At 58%
        // (map 192's `恶魔蟹` Devil Crab) expected is 2 and the old clamp gave up after 3 battles, which missed
        // it three times and stopped the chapter; let the station's minutes budget decide instead.
        // An explicit `deferBattles` keeps the old test/CLI meaning.
        let low_chance = chance.is_some_and(|chance| chance < 0.4);
        let can_defer = options.defer_battles.is_some() || low_chance;
        let defer_battles = if !missable && expected.is_some() && can_defer {
            expected.map(|expected| clamp_budget(expected, 3, defer_max))
        } else {
            None
        };
        let missable_battles = if missable {
            expected.map(|expected| (5 * expected).max(3.max(defer_max)))
        } else {
            None
        };
        items.push(BestiaryBudgetItem {
            monster_id,
            book_id,
            name: monster.name.unwrap_or_else(|| format!("图鉴 {book_id}")),
            chance,
            expected_battles: expected,
            missable,
            defer_battles,
            missable_battles,
            gave_up: false,
            gave_up_at: None,
            registered: false,
        });
    }
    items
}

/// Copy the budget with this read's registered set applied; returns the updated items.
pub fn refresh_bestiary_budget(
    budget: &[BestiaryBudgetItem],
    progress: Option<&BestiaryTargetProgress>,
) -> Vec<BestiaryBudgetItem> {
    let Some(progress) = progress else {
        return budget.to_vec();
    };
    let missing: HashSet<i64> = progress.missing_book_ids.iter().copied().collect();
    budget
        .iter()
        .map(|item| {
            let mut next = item.clone();
            next.registered = !missing.contains(&item.book_id);
            next
        })
        .collect()
}

/// Why the bestiary budget stopped the grind.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum BestiaryBudgetStop {
    Deferred { detail: String },
    Missable { detail: String },
}

impl BestiaryBudgetStop {
    pub const fn kind(&self) -> &'static str {
        match self {
            Self::Deferred { .. } => "deferred",
            Self::Missable { .. } => "missable",
        }
    }

    pub fn detail(&self) -> &str {
        match self {
            Self::Deferred { detail } | Self::Missable { detail } => detail,
        }
    }
}

fn percent_text(chance: Option<f64>) -> String {
    match chance {
        None => "?".to_owned(),
        Some(chance) => format!("{}%", format_js_number(js_round(chance * 100.0))),
    }
}

fn deferred_detail(items: &[BestiaryBudgetItem]) -> String {
    items
        .iter()
        .map(|item| {
            format!(
                "{}:低概率({}),刷了 {} 场没遇到;以后还会出现,留到以后补",
                item.name,
                percent_text(item.chance),
                item.gave_up_at.unwrap_or(0)
            )
        })
        .collect::<Vec<_>>()
        .join(";")
}

fn missable_detail(items: &[BestiaryBudgetItem], battles: i64) -> String {
    items
        .iter()
        .map(|item| {
            let expected = item
                .expected_battles
                .map_or_else(|| "?".to_owned(), |value| value.to_string());
            format!(
                "{}会错过,刷了 {} 场(平均 {} 场一次)还没遇到;可能是数据有误,要接着刷就再调一次",
                item.name, battles, expected
            )
        })
        .collect::<Vec<_>>()
        .join(";")
}

/// After a progress refresh, stop when every remaining ordinary monster used its deferral budget
/// or a missable one hit either cap. `null` means keep grinding. Registered monsters are ignored;
/// a completely registered target is `done` before this is consulted.
pub fn bestiary_budget_stop(
    budget: &[BestiaryBudgetItem],
    battles: i64,
    elapsed_minutes: f64,
    options: BestiaryBudgetOptions,
) -> Option<BestiaryBudgetStop> {
    let missable_minutes = options.missable_minutes();
    let mut pending = budget.to_vec();
    for item in &mut pending {
        if !item.registered
            && !item.gave_up
            && let Some(defer_battles) = item.defer_battles
            && battles >= defer_battles
        {
            item.gave_up = true;
            if item.gave_up_at.is_none() {
                item.gave_up_at = Some(battles);
            }
        }
    }
    let missed: Vec<BestiaryBudgetItem> = pending
        .iter()
        .filter(|item| {
            !item.registered
                && !item.gave_up
                && item.missable
                && (item
                    .missable_battles
                    .is_some_and(|missable_battles| battles >= missable_battles)
                    || elapsed_minutes >= missable_minutes)
        })
        .cloned()
        .collect();
    if !missed.is_empty() {
        return Some(BestiaryBudgetStop::Missable {
            detail: missable_detail(&missed, battles),
        });
    }
    let left = pending
        .iter()
        .filter(|item| !item.registered && !item.gave_up)
        .count();
    if left > 0 {
        return None;
    }
    let deferred: Vec<BestiaryBudgetItem> = pending
        .iter()
        .filter(|item| item.gave_up && !item.registered)
        .cloned()
        .collect();
    if !deferred.is_empty() {
        return Some(BestiaryBudgetStop::Deferred {
            detail: deferred_detail(&deferred),
        });
    }
    None
}

#[cfg(test)]
mod tests {
    use tokio_util::sync::CancellationToken;

    use super::{
        Availability, BestiaryBudgetOptions, BestiaryMissing, BestiaryTargetProgress, GrindTarget,
        ProgressRead, ProgressStage, availability, bestiary_budget_stop, plan_bestiary_budget,
        read_progress, refresh_bestiary_budget,
    };
    use crate::grind::state::{GrindSnapshot, SnapshotRead, read_snapshot};
    use crate::testing::grind::{
        FakeGrindBlueMagic, FakeGrindMember, FakeGrindOptions, FakeGrindWorld,
    };
    use crate::testing::grind_data::{
        BLUE_MAGIC_ID, EMPTY_MAP, GOBLIN_BOOK, GOBLIN_ID, GRIND_MAP, POINT_MAP, SEA_SERPENT_ID,
        SLIME_BOOK, SLIME_ID, grind_game_data,
    };

    fn default_world() -> FakeGrindWorld {
        FakeGrindWorld::new(FakeGrindOptions {
            map_id: Some(GRIND_MAP),
            cell: Some([1, 1]),
            gil: Some(120),
            party: Some(vec![FakeGrindMember {
                name: "角色甲".to_owned(),
                level: 9,
                hp: 100,
                max_hp: 100,
                mp: 20,
                max_mp: 20,
            }]),
            bestiary: Some(vec![SLIME_BOOK]),
            blue_magic: Some(vec![FakeGrindBlueMagic {
                id: Some(BLUE_MAGIC_ID),
                name: Some("测试青魔法".to_owned()),
            }]),
            ..Default::default()
        })
    }

    async fn snapshot_of(world: &FakeGrindWorld) -> GrindSnapshot {
        let cancel = CancellationToken::new();
        let read = read_snapshot(world, &cancel).await;
        let SnapshotRead::Ok { snapshot } = read else {
            panic!("expected snapshot, got {read:?}");
        };
        snapshot
    }

    #[tokio::test]
    async fn read_progress_reports_bestiary_blue_magic_battles_level_and_gil_and_scores_them() {
        let data = grind_game_data();
        let world = default_world();
        let snapshot = snapshot_of(&world).await;
        let cancel = CancellationToken::new();
        let targets = vec![
            GrindTarget::Bestiary {
                monster_ids: vec![SLIME_ID, GOBLIN_ID],
            },
            GrindTarget::BlueMagic {
                magic_ids: vec![BLUE_MAGIC_ID],
            },
            GrindTarget::Battles { count: 3 },
            GrindTarget::Level { level: 10 },
            GrindTarget::Gil { amount: 200 },
        ];

        assert_eq!(
            serde_json::to_value(GrindTarget::BlueMagic {
                magic_ids: vec![BLUE_MAGIC_ID]
            })
            .expect("serialize target"),
            serde_json::json!({"kind":"blueMagic","magicIds":[BLUE_MAGIC_ID]})
        );
        assert_eq!(
            serde_json::to_value(ProgressStage::BlueMagic).expect("serialize stage"),
            serde_json::json!("blueMagic")
        );

        let read = read_progress(&world, &cancel, &targets, &data, &snapshot, 2).await;

        let ProgressRead::Ok { progress } = read else {
            panic!("expected progress, got {read:?}");
        };
        let bestiary = progress.bestiary.as_ref().expect("bestiary progress");
        assert_eq!(bestiary.registered, 1);
        assert_eq!(bestiary.total, 2);
        assert_eq!(bestiary.missing_book_ids, vec![GOBLIN_BOOK]);
        assert_eq!(bestiary.missing[0].name, "测试哥布林");
        let blue = progress.blue_magic.as_ref().expect("blue magic progress");
        assert_eq!(blue.learned, 1);
        assert_eq!(blue.total, 1);
        assert!(blue.missing_magic_ids.is_empty());
        let battles = progress.battles.as_ref().expect("battles progress");
        assert_eq!(battles.current, 2);
        assert_eq!(battles.target, 3);
        let level = progress.level.as_ref().expect("level progress");
        assert_eq!(level.current, Some(9));
        assert_eq!(level.target, 10);
        let gil = progress.gil.as_ref().expect("gil progress");
        assert_eq!(gil.current, Some(120));
        assert_eq!(gil.target, 200);
        assert!(!progress.done);
        assert_eq!(progress.score, 1 + 1 + 2 + 9 + 120);

        let done_targets = vec![
            GrindTarget::Bestiary {
                monster_ids: vec![SLIME_ID],
            },
            GrindTarget::BlueMagic {
                magic_ids: vec![BLUE_MAGIC_ID],
            },
            GrindTarget::Battles { count: 2 },
            GrindTarget::Level { level: 9 },
            GrindTarget::Gil { amount: 100 },
        ];
        let read = read_progress(&world, &cancel, &done_targets, &data, &snapshot, 2).await;
        let ProgressRead::Ok { progress } = read else {
            panic!("expected progress, got {read:?}");
        };
        assert!(progress.done);
        assert_eq!(progress.score, 1 + 1 + 2 + 9 + 120);
    }

    #[tokio::test]
    async fn read_progress_reports_unknown_for_bad_data_and_unreadable_reads() {
        let data = grind_game_data();
        let world = default_world();
        let snapshot = snapshot_of(&world).await;
        let cancel = CancellationToken::new();

        let read = read_progress(
            &world,
            &cancel,
            &[GrindTarget::Bestiary {
                monster_ids: vec![999],
            }],
            &data,
            &snapshot,
            0,
        )
        .await;
        assert!(matches!(
            read,
            ProgressRead::Unknown {
                stage: ProgressStage::Data,
                ref detail,
            } if detail == "没有找到怪物 999。"
        ));

        let read = read_progress(
            &world,
            &cancel,
            &[GrindTarget::BlueMagic {
                magic_ids: vec![999],
            }],
            &data,
            &snapshot,
            0,
        )
        .await;
        assert!(matches!(
            read,
            ProgressRead::Unknown {
                stage: ProgressStage::Data,
                ref detail,
            } if detail == "没有魔法 999 的数据"
        ));

        world.edit(|state| state.unreadable_bestiary = true);
        let read = read_progress(
            &world,
            &cancel,
            &[GrindTarget::Bestiary {
                monster_ids: vec![SLIME_ID],
            }],
            &data,
            &snapshot,
            0,
        )
        .await;
        assert!(matches!(
            read,
            ProgressRead::Unknown {
                stage: ProgressStage::Bestiary,
                ref detail,
            } if detail == "成就回复里没有本档图鉴,不能判断目标怪登记了没有"
        ));

        world.edit(|state| state.unreadable_blue_magic = true);
        let read = read_progress(
            &world,
            &cancel,
            &[GrindTarget::BlueMagic {
                magic_ids: vec![BLUE_MAGIC_ID],
            }],
            &data,
            &snapshot,
            0,
        )
        .await;
        assert!(matches!(
            read,
            ProgressRead::Unknown {
                stage: ProgressStage::BlueMagic,
                ref detail,
            } if detail == "青魔法回复里读不到已学会列表(learned 是 null),不能判断学没学会"
        ));

        let mut missing_level = snapshot.clone();
        missing_level.min_level = None;
        let read = read_progress(
            &world,
            &cancel,
            &[GrindTarget::Level { level: 10 }],
            &data,
            &missing_level,
            0,
        )
        .await;
        assert!(matches!(
            read,
            ProgressRead::Unknown {
                stage: ProgressStage::Level,
                ref detail,
            } if detail == "队伍回复里读不到等级,不能判断成长目标达没达成"
        ));

        let mut missing_gil = snapshot;
        missing_gil.gil = None;
        let read = read_progress(
            &world,
            &cancel,
            &[GrindTarget::Gil { amount: 100 }],
            &data,
            &missing_gil,
            0,
        )
        .await;
        assert!(matches!(
            read,
            ProgressRead::Unknown {
                stage: ProgressStage::Gil,
                ref detail,
            } if detail == "队伍回复里读不到钱,不能判断攒钱目标"
        ));
    }

    #[test]
    fn availability_and_bestiary_budget_check_area_rows_deferral_and_missable_caps() {
        let data = grind_game_data();

        let ok = availability(
            &data,
            GRIND_MAP,
            None,
            &[
                GrindTarget::Bestiary {
                    monster_ids: vec![SLIME_ID],
                },
                GrindTarget::BlueMagic {
                    magic_ids: vec![BLUE_MAGIC_ID],
                },
            ],
        );
        let Availability::Ok { area } = ok else {
            panic!("expected ok availability, got {ok:?}");
        };
        assert_eq!(area.map_id, GRIND_MAP);
        assert_eq!(area.area_id, None);
        assert_eq!(area.rows.len(), 2);
        assert_eq!(area.monster_ids, vec![SLIME_ID, GOBLIN_ID]);

        let not_in_area = availability(
            &data,
            GRIND_MAP,
            None,
            &[GrindTarget::Bestiary {
                monster_ids: vec![SEA_SERPENT_ID],
            }],
        );
        assert_eq!(
            not_in_area,
            Availability::NotInArea {
                bestiary: vec![format!("{SEA_SERPENT_ID}「测试海蛇」")],
                blue_magic: Vec::new(),
                detail: format!(
                    "目标不在这个区域的遇敌表里:图鉴怪 {SEA_SERPENT_ID}「测试海蛇」;没有开刷"
                ),
            }
        );

        assert_eq!(
            availability(&data, POINT_MAP, None, &[]),
            Availability::NoEncounters {
                detail: "数据里地图 502没有有效的遇敌组,刷不出战斗".to_owned(),
            }
        );

        let empty_map = availability(
            &data,
            EMPTY_MAP,
            None,
            &[GrindTarget::Bestiary {
                monster_ids: vec![SLIME_ID],
            }],
        );
        assert!(matches!(
            empty_map,
            Availability::NotInArea { ref detail, .. }
                if detail == "目标不在这个区域的遇敌表里:图鉴怪 10「测试史莱姆」;没有开刷"
        ));

        let unknown = availability(
            &data,
            GRIND_MAP,
            None,
            &[GrindTarget::Bestiary {
                monster_ids: vec![999],
            }],
        );
        assert_eq!(
            unknown,
            Availability::Unknown {
                detail: "没有找到怪物 999。".to_owned(),
            }
        );

        let budget = plan_bestiary_budget(
            &data,
            &area,
            &[SLIME_ID, GOBLIN_ID],
            BestiaryBudgetOptions {
                defer_battles: Some(15),
                missable_monster_ids: Some(vec![GOBLIN_ID]),
                ..Default::default()
            },
        );
        assert_eq!(budget.len(), 2);
        let slime = &budget[0];
        assert_eq!(slime.monster_id, SLIME_ID);
        assert_eq!(slime.book_id, SLIME_BOOK);
        assert_eq!(slime.name, "测试史莱姆");
        assert!((slime.chance.expect("slime chance") - 100.0 / 120.0).abs() < 1e-12);
        assert_eq!(slime.expected_battles, Some(2));
        assert!(!slime.missable);
        assert_eq!(slime.defer_battles, Some(3));
        assert_eq!(slime.missable_battles, None);
        assert!(!slime.gave_up);
        assert_eq!(slime.gave_up_at, None);
        assert!(!slime.registered);
        let goblin = &budget[1];
        assert_eq!(goblin.chance, Some(1.0));
        assert_eq!(goblin.expected_battles, Some(1));
        assert!(goblin.missable);
        assert_eq!(goblin.defer_battles, None);
        assert_eq!(goblin.missable_battles, Some(15));

        let refreshed = refresh_bestiary_budget(
            &budget,
            Some(&BestiaryTargetProgress {
                registered: 1,
                total: 2,
                missing_book_ids: vec![GOBLIN_BOOK],
                missing: vec![BestiaryMissing {
                    book_id: GOBLIN_BOOK,
                    name: "测试哥布林".to_owned(),
                }],
            }),
        );
        assert!(refreshed[0].registered);
        assert!(!refreshed[1].registered);

        assert_eq!(
            bestiary_budget_stop(&refreshed, 5, 39.9, BestiaryBudgetOptions::default()),
            None
        );
        let stopped = bestiary_budget_stop(&refreshed, 5, 40.0, BestiaryBudgetOptions::default())
            .expect("missable stop");
        assert_eq!(stopped.kind(), "missable");
        assert_eq!(
            stopped.detail(),
            "测试哥布林会错过,刷了 5 场(平均 1 场一次)还没遇到;可能是数据有误,要接着刷就再调一次"
        );

        let only_slime = plan_bestiary_budget(
            &data,
            &area,
            &[SLIME_ID],
            BestiaryBudgetOptions {
                defer_battles: Some(15),
                ..Default::default()
            },
        );
        let deferred_budget = refresh_bestiary_budget(&only_slime, None);
        let stopped =
            bestiary_budget_stop(&deferred_budget, 3, 0.0, BestiaryBudgetOptions::default())
                .expect("deferred stop");
        assert_eq!(stopped.kind(), "deferred");
        assert_eq!(
            stopped.detail(),
            "测试史莱姆:低概率(83%),刷了 3 场没遇到;以后还会出现,留到以后补"
        );
    }
}
