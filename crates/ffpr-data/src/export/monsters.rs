//! Monster parties, encounter areas, and battle rewards from extracted CSV files
//! (`docs/migration-plan.md` §6 M2a, `docs/rust-plan.md` §2).
//!
//! Corresponds to `src/data/export/monsters.ts`.

use indexmap::IndexMap;

use super::csv::{CsvRow, csv_integer, is_js_whitespace, none_as_null, parse_csv_table};
use super::types::{
    EncounterAreaFootResource, EncounterAreaGridResource, EncounterAreaResource,
    MonsterPartyResource, MonsterResource, MonsterReward, MonsterSetResource, MonsterSetSlot,
};

/// Parses `Data/Master/monster_set.csv` into encounter set rows with up to 16 weighted slots.
pub fn parse_monster_sets(csv_text: &str) -> Vec<MonsterSetResource> {
    parse_csv_table(csv_text)
        .into_iter()
        .filter_map(|row| {
            let id = csv_integer(row.get("id").map(String::as_str))?;
            if id <= 0 {
                return None;
            }
            let mut slots = Vec::new();
            for index in 1..=16 {
                let set_key = format!("monster_set{index}");
                let Some(party_id) =
                    csv_integer(row.get(&set_key).map(String::as_str)).filter(|&pid| pid > 0)
                else {
                    continue;
                };
                let rate_key = format!("monster_set{index}_rate");
                slots.push(MonsterSetSlot {
                    party_id,
                    rate: csv_integer(row.get(&rate_key).map(String::as_str)),
                });
            }
            Some(MonsterSetResource { id, slots })
        })
        .collect()
}

/// Parses `Data/Master/monster_party.csv`, keeping first occurrence order and removing duplicate
/// monster ids.
pub fn parse_monster_parties(csv_text: &str) -> Vec<MonsterPartyResource> {
    parse_csv_table(csv_text)
        .into_iter()
        .filter_map(|row| {
            let id = csv_integer(row.get("id").map(String::as_str))?;
            if id <= 0 {
                return None;
            }
            let mut monster_ids = Vec::new();
            for index in 1..=9 {
                let key = format!("monster{index}");
                if let Some(monster_id) =
                    csv_integer(row.get(&key).map(String::as_str)).filter(|&mid| mid > 0)
                    && !monster_ids.contains(&monster_id)
                {
                    monster_ids.push(monster_id);
                }
            }
            Some(MonsterPartyResource {
                id,
                monster_ids,
                get_ap: csv_integer(row.get("get_ap").map(String::as_str)),
            })
        })
        .collect()
}

/// Parses `Data/Master/monster_party.csv` preserving slot order and repeated monsters.
///
/// [`parse_monster_parties`] de-duplicates for a party-id lookup, but a battle formation must keep
/// repeated monsters (three goblins are three slots, not one).
pub fn parse_monster_party_slots(csv_text: &str) -> Vec<MonsterPartyResource> {
    parse_csv_table(csv_text)
        .into_iter()
        .filter_map(|row| {
            let id = csv_integer(row.get("id").map(String::as_str))?;
            if id <= 0 {
                return None;
            }
            let mut monster_ids = Vec::new();
            for index in 1..=9 {
                let key = format!("monster{index}");
                if let Some(monster_id) =
                    csv_integer(row.get(&key).map(String::as_str)).filter(|&mid| mid > 0)
                {
                    monster_ids.push(monster_id);
                }
            }
            Some(MonsterPartyResource {
                id,
                monster_ids,
                get_ap: csv_integer(row.get("get_ap").map(String::as_str)),
            })
        })
        .collect()
}

/// Parses `Data/Master/monster.csv` into monster metadata (`id`, `name_key`, `boss`).
pub fn parse_monster_resources(csv_text: &str) -> Vec<MonsterResource> {
    parse_csv_table(csv_text)
        .into_iter()
        .filter_map(|row| {
            let id = csv_integer(row.get("id").map(String::as_str))?;
            if id <= 0 {
                return None;
            }
            Some(MonsterResource {
                id,
                name_key: none_as_null(row.get("mes_id_name").map(String::as_str)),
                boss: row
                    .get("boss")
                    .map(String::as_str)
                    .unwrap_or("")
                    .trim_matches(is_js_whitespace)
                    == "1",
            })
        })
        .collect()
}

const EXP_COLUMNS: &[&str] = &[
    "exp",
    "experience",
    "exp_value",
    "experience_value",
    "exp_gained",
    "exp_gain",
];

const GIL_COLUMNS: &[&str] = &[
    "gil",
    "gill",
    "gold",
    "gil_gained",
    "gill_gained",
    "gil_gain",
    "gold_gain",
];

const ABP_COLUMNS: &[&str] = &[
    "abp",
    "ability_point",
    "ability_points",
    "job_exp",
    "job_experience",
    "abp_gain",
];

fn normalize_reward_column(column: &str) -> String {
    let lowered = column.trim_matches(is_js_whitespace).to_lowercase();
    let mut normalized = String::with_capacity(lowered.len());
    let mut in_separator = false;
    for ch in lowered.chars() {
        if is_js_whitespace(ch) || ch == '-' {
            if !in_separator {
                normalized.push('_');
                in_separator = true;
            }
        } else {
            normalized.push(ch);
            in_separator = false;
        }
    }
    normalized
}

/// Matches JS `/{left}.?{right}/u` on an already lower-cased string (`.` excludes line
/// terminators `\n`, `\r`, `\u{2028}`, `\u{2029}`).
fn contains_optional_single_char(haystack: &str, left: &str, right: &str) -> bool {
    for (idx, _) in haystack.match_indices(left) {
        let after = &haystack[idx + left.len()..];
        if after.starts_with(right) {
            return true;
        }
        if let Some(ch) = after.chars().next()
            && !matches!(ch, '\n' | '\r' | '\u{2028}' | '\u{2029}')
            && after[ch.len_utf8()..].starts_with(right)
        {
            return true;
        }
    }
    false
}

fn matches_exp_pattern(key: &str) -> bool {
    key.contains("exp") || key.contains("経験")
}

fn matches_gil_pattern(key: &str) -> bool {
    key.contains("gil") || key.contains("gold") || key.contains("ギル")
}

fn matches_abp_pattern(key: &str) -> bool {
    key.contains("abp")
        || key.contains("アビリティ")
        || contains_optional_single_char(key, "ability", "point")
        || contains_optional_single_char(key, "job", "exp")
}

fn reward_value(row: &CsvRow, names: &[&str], matches_pattern: fn(&str) -> bool) -> Option<i64> {
    for (column, value) in row {
        let key = normalize_reward_column(column);
        if !names.contains(&key.as_str()) && !matches_pattern(&key) {
            continue;
        }
        if let Some(parsed) = csv_integer(Some(value.as_str())) {
            return Some(parsed);
        }
    }
    None
}

/// Parses monster EXP/Gil/ABP rewards from `monster.csv`. Unknown reward columns stay `None`
/// instead of borrowing a value from another column.
pub fn parse_monster_rewards(csv_text: &str) -> IndexMap<i64, MonsterReward> {
    let mut rewards = IndexMap::new();
    for row in parse_csv_table(csv_text) {
        let Some(id) = csv_integer(row.get("id").map(String::as_str)).filter(|&id| id > 0) else {
            continue;
        };
        rewards.insert(
            id,
            MonsterReward {
                exp: reward_value(&row, EXP_COLUMNS, matches_exp_pattern),
                gil: reward_value(&row, GIL_COLUMNS, matches_gil_pattern),
                abp: reward_value(&row, ABP_COLUMNS, matches_abp_pattern),
            },
        );
    }
    rewards
}

/// Merges party `get_ap` values into monster rewards. ABP belongs to a party, not a monster; uses
/// the most common value, then the smallest on a tie.
pub fn merge_party_rewards(
    rewards: &IndexMap<i64, MonsterReward>,
    parties: &[MonsterPartyResource],
) -> IndexMap<i64, MonsterReward> {
    let mut counts: IndexMap<i64, IndexMap<i64, usize>> = IndexMap::new();
    for party in parties {
        let Some(get_ap) = party.get_ap else {
            continue;
        };
        for &monster_id in &party.monster_ids {
            let values = counts.entry(monster_id).or_default();
            *values.entry(get_ap).or_insert(0) += 1;
        }
    }
    let mut merged = rewards.clone();
    for (monster_id, values) in counts {
        let mut entries: Vec<(i64, usize)> = values.into_iter().collect();
        entries.sort_by(|&(left_ap, left_count), &(right_ap, right_count)| {
            right_count
                .cmp(&left_count)
                .then_with(|| left_ap.cmp(&right_ap))
        });
        let Some(&(best_ap, _)) = entries.first() else {
            continue;
        };
        let reward = merged.get(&monster_id).copied().unwrap_or(MonsterReward {
            exp: None,
            gil: None,
            abp: None,
        });
        merged.insert(
            monster_id,
            MonsterReward {
                abp: Some(best_ap),
                ..reward
            },
        );
    }
    merged
}

/// Parses `Data/Master/encount_area.csv` with all 32 `footNN_monster_set` columns in foot order.
pub fn parse_encounter_areas(csv_text: &str) -> Vec<EncounterAreaResource> {
    parse_csv_table(csv_text)
        .into_iter()
        .filter_map(|row| {
            let id = csv_integer(row.get("id").map(String::as_str))?;
            let grid_number = csv_integer(row.get("encount_area_grid_number").map(String::as_str))?;
            if id <= 0 {
                return None;
            }
            let mut feet = Vec::with_capacity(32);
            for index in 1..=32 {
                let key = format!("foot{index:02}_monster_set");
                let set_id = csv_integer(row.get(&key).map(String::as_str));
                // The column index is the foot/terrain attribute id. Never turn the 32 columns
                // into 32 equal-weight chances: most columns are zero and some terrains share a
                // set.
                let monster_set_id = match set_id {
                    Some(value) if value >= 0 => value,
                    _ => 0,
                };
                feet.push(EncounterAreaFootResource {
                    foot: index,
                    monster_set_id,
                });
            }
            Some(EncounterAreaResource {
                id,
                grid_number,
                feet,
            })
        })
        .collect()
}

/// Parses `Data/Master/encount_area_grid.csv`.
pub fn parse_encounter_area_grids(csv_text: &str) -> Vec<EncounterAreaGridResource> {
    parse_csv_table(csv_text)
        .into_iter()
        .filter_map(|row| {
            let id = csv_integer(row.get("id").map(String::as_str))?;
            let base_number = csv_integer(row.get("base_number").map(String::as_str))?;
            if id <= 0 {
                return None;
            }
            Some(EncounterAreaGridResource {
                id,
                width: csv_integer(row.get("grid_width").map(String::as_str)).unwrap_or(0),
                height: csv_integer(row.get("grid_height").map(String::as_str)).unwrap_or(0),
                base_number,
                x_start_point: csv_integer(row.get("x_start_point").map(String::as_str))
                    .unwrap_or(0),
                y_start_point: csv_integer(row.get("y_start_point").map(String::as_str))
                    .unwrap_or(0),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::{
        merge_party_rewards, parse_encounter_area_grids, parse_encounter_areas,
        parse_monster_parties, parse_monster_party_slots, parse_monster_resources,
        parse_monster_rewards, parse_monster_sets,
    };
    use crate::export::types::{
        EncounterAreaFootResource, EncounterAreaGridResource, MonsterPartyResource,
        MonsterResource, MonsterReward, MonsterSetResource, MonsterSetSlot,
    };

    #[test]
    fn monster_sets_parties_encounter_areas_and_grids_retain_their_distinct_semantics() {
        assert_eq!(
            parse_monster_sets(
                "id,monster_set1,monster_set1_rate,monster_set2,monster_set2_rate\n3,40,5,41,2\n"
            ),
            vec![MonsterSetResource {
                id: 3,
                slots: vec![
                    MonsterSetSlot {
                        party_id: 40,
                        rate: Some(5),
                    },
                    MonsterSetSlot {
                        party_id: 41,
                        rate: Some(2),
                    },
                ],
            }]
        );

        let parties =
            parse_monster_parties("id,monster1,monster2,monster3,get_ap\n800,71,72,71,4\n");
        assert_eq!(
            parties,
            vec![MonsterPartyResource {
                id: 800,
                monster_ids: vec![71, 72],
                get_ap: Some(4),
            }]
        );

        let party_slots =
            parse_monster_party_slots("id,monster1,monster2,monster3,get_ap\n800,71,72,71,4\n");
        assert_eq!(
            party_slots,
            vec![MonsterPartyResource {
                id: 800,
                monster_ids: vec![71, 72, 71],
                get_ap: Some(4),
            }]
        );

        let areas = parse_encounter_areas(
            "id,encount_area_grid_number,foot01_monster_set,foot02_monster_set\n9,4,30,30\n",
        );
        let area = areas.first().expect("parsed encounter area");
        assert_eq!(area.id, 9);
        assert_eq!(area.grid_number, 4);
        assert_eq!(area.feet.len(), 32);
        assert_eq!(
            &area.feet[..3],
            &[
                EncounterAreaFootResource {
                    foot: 1,
                    monster_set_id: 30,
                },
                EncounterAreaFootResource {
                    foot: 2,
                    monster_set_id: 30,
                },
                EncounterAreaFootResource {
                    foot: 3,
                    monster_set_id: 0,
                },
            ]
        );

        assert_eq!(
            parse_encounter_area_grids(
                "id,grid_width,grid_height,base_number,x_start_point,y_start_point\n4,8,6,100,2,3\n"
            ),
            vec![EncounterAreaGridResource {
                id: 4,
                width: 8,
                height: 6,
                base_number: 100,
                x_start_point: 2,
                y_start_point: 3,
            }]
        );
    }

    #[test]
    fn monster_rewards_accept_aliases_and_party_abp_uses_frequency_then_smallest_value() {
        let rewards = parse_monster_rewards(
            "id,mes_id_name,boss,experience,gold\n71,MONSTER_TEST_A,0,12,8\n",
        );
        assert_eq!(
            rewards.get(&71),
            Some(&MonsterReward {
                exp: Some(12),
                gil: Some(8),
                abp: None,
            })
        );
        assert_eq!(
            parse_monster_resources("id,mes_id_name,boss\n72,MONSTER_TEST_B,1\n"),
            vec![MonsterResource {
                id: 72,
                name_key: Some("MONSTER_TEST_B".to_owned()),
                boss: true,
            }]
        );

        let parties = parse_monster_parties("id,monster1,get_ap\n1,71,4\n2,71,4\n3,71,2\n4,72,0\n");
        let merged = merge_party_rewards(&rewards, &parties);
        assert_eq!(
            merged.get(&71),
            Some(&MonsterReward {
                exp: Some(12),
                gil: Some(8),
                abp: Some(4),
            })
        );
        assert_eq!(
            merged.get(&72),
            Some(&MonsterReward {
                exp: None,
                gil: None,
                abp: Some(0),
            })
        );

        // Tie on count selects the smallest AP value.
        let tied = parse_monster_parties("id,monster1,get_ap\n1,73,5\n2,73,2\n");
        let merged_tie = merge_party_rewards(&rewards, &tied);
        assert_eq!(merged_tie.get(&73).and_then(|r| r.abp), Some(2));
    }

    #[test]
    fn monster_rewards_match_japanese_and_punctuation_column_headers() {
        let csv = "id,経験値,ギル獲得,Ability-Point\n5,100,50,3\n";
        let rewards = parse_monster_rewards(csv);
        assert_eq!(
            rewards.get(&5),
            Some(&MonsterReward {
                exp: Some(100),
                gil: Some(50),
                abp: Some(3),
            })
        );
    }
}
