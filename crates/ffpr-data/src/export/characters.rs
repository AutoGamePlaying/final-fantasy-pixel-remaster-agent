//! FF5 character initialization and growth from `character_status.csv`, `job.csv`,
//! `intermediate_growth_curve.csv`, `growth_curve.csv`, and `exp_table.csv`
//! (`docs/migration-plan.md` §6 M2a, `docs/rust-plan.md` §2).
//!
//! Corresponds to `src/data/export/characters.ts`. The calculated HP/MP formula is the one used by
//! `GrowthCurveUtility.SetDefaultParameterByInsertType3`: `base + floor(base * stat / 32)`.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;

use crate::shared::{floor_div, is_record, num, records, text};

use super::csv::{CsvRow, csv_integer, f64_as_i64_if_integer, is_js_whitespace, parse_csv_table};
use super::internal_types::{MessageTables, TrilingualNames};

/// Seven character stat attributes in canonical `STAT_KEYS` order.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CharacterStats {
    pub strength: i64,
    pub vitality: i64,
    pub agility: i64,
    pub intelligence: i64,
    pub spirit: i64,
    pub magic: i64,
    pub luck: i64,
}

/// Calculated level parameters (max HP, max MP, and total stats) for one character level.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CharacterLevelStats {
    pub level: i64,
    pub max_hp: i64,
    pub max_mp: i64,
    pub stats: CharacterStats,
}

/// Exported character initialization record from `character_status.csv` and linked master tables.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GameCharacter {
    pub id: i64,
    pub names: TrilingualNames,
    pub initial_job_id: i64,
    pub initial_job_names: TrilingualNames,
    pub initial_level: i64,
    pub initial_experience: i64,
    pub initial_hp: i64,
    pub initial_mp: i64,
    pub initial_stats: CharacterStats,
    pub growth_curve_group_id: i64,
    pub experience_table_group_id: i64,
    pub base_hp: i64,
    pub base_mp: i64,
    pub base_stats: CharacterStats,
    pub job_stats: CharacterStats,
}

/// One row from `growth_curve.csv` (validated as `insert_type_1 == 3`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CharacterGrowthRow {
    pub group_id: i64,
    pub level: i64,
    pub hp: i64,
    pub mp: i64,
    pub stats: CharacterStats,
}

/// One character-level row (`type_id == 1`) from `exp_table.csv`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CharacterExperienceRow {
    pub group_id: i64,
    pub level: i64,
    pub total_experience: i64,
}

/// Exported character bundle (`characters.json`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CharacterExport {
    pub characters: Vec<GameCharacter>,
    pub growth: Vec<CharacterGrowthRow>,
    pub experience: Vec<CharacterExperienceRow>,
}

/// Empty character export matching `EMPTY_CHARACTER_EXPORT` in `src/data/export/characters.ts`.
pub const EMPTY_CHARACTER_EXPORT: CharacterExport = CharacterExport {
    characters: Vec::new(),
    growth: Vec::new(),
    experience: Vec::new(),
};

/// Errors raised when building [`CharacterExport`] from master CSV tables.
///
/// Chinese error messages match `src/data/export/characters.ts` verbatim.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum CharacterExportError {
    #[error("{file} 的 {key} 不是整数：{actual}")]
    InvalidInteger {
        file: &'static str,
        key: &'static str,
        actual: String,
    },
    #[error("growth_curve.csv 的 HP/MP 计算方式 {insert_type} 尚未核对，不能编造成长")]
    UnsupportedInsertType { insert_type: i64 },
    #[error("角色 {character_id} 缺少 intermediate_growth_curve.csv 第 {intermediate_id} 行")]
    MissingIntermediate {
        character_id: i64,
        intermediate_id: i64,
    },
    #[error("角色 {character_id} 的中间成长行 {intermediate_id} 指向了别的角色或职业")]
    MismatchedIntermediate {
        character_id: i64,
        intermediate_id: i64,
    },
    #[error("角色 {character_id} 的初始职业 {job_id} 不在 job.csv 里")]
    MissingJob { character_id: i64, job_id: i64 },
    #[error("角色 {character_id} 缺少成长组 {group_id} 的 {level} 级数据")]
    MissingInitialGrowth {
        character_id: i64,
        group_id: i64,
        level: i64,
    },
}

struct JobEntry {
    names: TrilingualNames,
    stats: CharacterStats,
}

struct IntermediateEntry {
    character_id: i64,
    job_id: i64,
    growth: i64,
    exp: i64,
}

fn required_integer(
    row: &CsvRow,
    key: &'static str,
    file: &'static str,
) -> Result<i64, CharacterExportError> {
    let raw = row.get(key).map(String::as_str);
    csv_integer(raw).ok_or_else(|| CharacterExportError::InvalidInteger {
        file,
        key,
        actual: raw.unwrap_or("（缺字段）").to_owned(),
    })
}

fn csv_stats(row: &CsvRow, file: &'static str) -> Result<CharacterStats, CharacterExportError> {
    Ok(CharacterStats {
        strength: required_integer(row, "strength", file)?,
        vitality: required_integer(row, "vitality", file)?,
        agility: required_integer(row, "agility", file)?,
        intelligence: required_integer(row, "intelligence", file)?,
        spirit: required_integer(row, "spirit", file)?,
        magic: required_integer(row, "magic", file)?,
        luck: required_integer(row, "luck", file)?,
    })
}

fn add_stats(a: CharacterStats, b: CharacterStats, c: CharacterStats) -> CharacterStats {
    CharacterStats {
        strength: a.strength + b.strength + c.strength,
        vitality: a.vitality + b.vitality + c.vitality,
        agility: a.agility + b.agility + c.agility,
        intelligence: a.intelligence + b.intelligence + c.intelligence,
        spirit: a.spirit + b.spirit + c.spirit,
        magic: a.magic + b.magic + c.magic,
        luck: a.luck + b.luck + c.luck,
    }
}

fn names_at(key: &str, messages: &MessageTables) -> TrilingualNames {
    if key.is_empty() || key == "None" {
        return TrilingualNames {
            ja: None,
            en: None,
            zhc: None,
        };
    }
    TrilingualNames {
        ja: messages.ja.get(key).cloned(),
        en: messages.en.get(key).cloned(),
        zhc: messages.zhc.get(key).cloned(),
    }
}

fn level_from_base(
    base_hp: i64,
    base_mp: i64,
    base_stats: CharacterStats,
    job_stats: CharacterStats,
    growth: &CharacterGrowthRow,
) -> CharacterLevelStats {
    let stats = add_stats(base_stats, job_stats, growth.stats);
    CharacterLevelStats {
        level: growth.level,
        max_hp: base_hp + growth.hp + floor_div(growth.hp * stats.vitality, 32),
        max_mp: base_mp + growth.mp + floor_div(growth.mp * stats.magic, 32),
        stats,
    }
}

/// Computes max HP, max MP, and combined stats for a character at one [`CharacterGrowthRow`].
pub fn character_level_from_growth(
    character: &GameCharacter,
    growth: &CharacterGrowthRow,
) -> CharacterLevelStats {
    level_from_base(
        character.base_hp,
        character.base_mp,
        character.base_stats,
        character.job_stats,
        growth,
    )
}

/// Builds the full character, growth curve, and experience export from master CSV files.
pub fn build_character_export(
    status_csv: &str,
    default_name_csv: &str,
    job_csv: &str,
    intermediate_csv: &str,
    growth_csv: &str,
    experience_csv: &str,
    messages: &MessageTables,
) -> Result<CharacterExport, CharacterExportError> {
    if status_csv.trim_matches(is_js_whitespace).is_empty() {
        return Ok(CharacterExport::default());
    }

    let mut default_names = HashMap::new();
    for row in parse_csv_table(default_name_csv) {
        let character_id = csv_integer(row.get("character_id").map(String::as_str));
        let key = row
            .get("mes_id_name")
            .map(String::as_str)
            .unwrap_or("")
            .trim_matches(is_js_whitespace);
        if let Some(id) = character_id
            && !key.is_empty()
        {
            default_names.insert(id, key.to_owned());
        }
    }

    let mut jobs = HashMap::new();
    for row in parse_csv_table(job_csv) {
        let id = required_integer(&row, "id", "job.csv")?;
        let name_key = row
            .get("mes_id_name")
            .map(String::as_str)
            .unwrap_or("")
            .trim_matches(is_js_whitespace);
        let stats = CharacterStats {
            strength: required_integer(&row, "strength", "job.csv")?,
            vitality: required_integer(&row, "vitality", "job.csv")?,
            agility: required_integer(&row, "agility", "job.csv")?,
            magic: required_integer(&row, "magic", "job.csv")?,
            intelligence: 0,
            spirit: 0,
            luck: 0,
        };
        jobs.insert(
            id,
            JobEntry {
                names: names_at(name_key, messages),
                stats,
            },
        );
    }

    let mut intermediates = HashMap::new();
    for row in parse_csv_table(intermediate_csv) {
        let id = required_integer(&row, "id", "intermediate_growth_curve.csv")?;
        intermediates.insert(
            id,
            IntermediateEntry {
                character_id: required_integer(
                    &row,
                    "character_id",
                    "intermediate_growth_curve.csv",
                )?,
                job_id: required_integer(&row, "job_id", "intermediate_growth_curve.csv")?,
                growth: required_integer(
                    &row,
                    "growth_curve_group_id",
                    "intermediate_growth_curve.csv",
                )?,
                exp: required_integer(&row, "exp_table_group_id", "intermediate_growth_curve.csv")?,
            },
        );
    }

    let mut growth = Vec::new();
    for row in parse_csv_table(growth_csv) {
        let insert_type = required_integer(&row, "insert_type_1", "growth_curve.csv")?;
        if insert_type != 3 {
            return Err(CharacterExportError::UnsupportedInsertType { insert_type });
        }
        growth.push(CharacterGrowthRow {
            group_id: required_integer(&row, "group_id", "growth_curve.csv")?,
            level: required_integer(&row, "lv", "growth_curve.csv")?,
            hp: required_integer(&row, "hp_value1", "growth_curve.csv")?,
            mp: required_integer(&row, "mp_value1", "growth_curve.csv")?,
            stats: csv_stats(&row, "growth_curve.csv")?,
        });
    }

    let mut growth_by_level = HashMap::new();
    for (index, row) in growth.iter().enumerate() {
        growth_by_level.insert((row.group_id, row.level), index);
    }

    let mut experience = Vec::new();
    for row in parse_csv_table(experience_csv) {
        if required_integer(&row, "type_id", "exp_table.csv")? != 1 {
            continue;
        }
        experience.push(CharacterExperienceRow {
            group_id: required_integer(&row, "group_id", "exp_table.csv")?,
            level: required_integer(&row, "lv", "exp_table.csv")?,
            total_experience: required_integer(&row, "total_exp", "exp_table.csv")?,
        });
    }

    let mut characters = Vec::new();
    for row in parse_csv_table(status_csv) {
        let id = required_integer(&row, "id", "character_status.csv")?;
        let job_id = required_integer(&row, "job_id", "character_status.csv")?;
        let intermediate_id =
            required_integer(&row, "growth_curve_group_id", "character_status.csv")?;
        let Some(intermediate) = intermediates.get(&intermediate_id) else {
            return Err(CharacterExportError::MissingIntermediate {
                character_id: id,
                intermediate_id,
            });
        };
        if intermediate.character_id != id || intermediate.job_id != job_id {
            return Err(CharacterExportError::MismatchedIntermediate {
                character_id: id,
                intermediate_id,
            });
        }
        let Some(job) = jobs.get(&job_id) else {
            return Err(CharacterExportError::MissingJob {
                character_id: id,
                job_id,
            });
        };
        let base_hp = required_integer(&row, "hp", "character_status.csv")?;
        let base_mp = required_integer(&row, "mp", "character_status.csv")?;
        let base_stats = csv_stats(&row, "character_status.csv")?;
        let job_stats = job.stats;
        let initial_level = required_integer(&row, "lv", "character_status.csv")?;
        let Some(&growth_index) = growth_by_level.get(&(intermediate.growth, initial_level)) else {
            return Err(CharacterExportError::MissingInitialGrowth {
                character_id: id,
                group_id: intermediate.growth,
                level: initial_level,
            });
        };
        let initial = level_from_base(
            base_hp,
            base_mp,
            base_stats,
            job_stats,
            &growth[growth_index],
        );
        let fallback_key = row
            .get("mes_id_name")
            .map(String::as_str)
            .unwrap_or("")
            .trim_matches(is_js_whitespace);
        let name_key = default_names
            .get(&id)
            .map(String::as_str)
            .unwrap_or(fallback_key);
        characters.push(GameCharacter {
            id,
            names: names_at(name_key, messages),
            initial_job_id: job_id,
            initial_job_names: job.names.clone(),
            initial_level,
            initial_experience: required_integer(&row, "exp", "character_status.csv")?,
            initial_hp: initial.max_hp,
            initial_mp: initial.max_mp,
            initial_stats: initial.stats,
            growth_curve_group_id: intermediate.growth,
            experience_table_group_id: intermediate.exp,
            base_hp,
            base_mp,
            base_stats,
            job_stats,
        });
    }

    Ok(CharacterExport {
        characters,
        growth,
        experience,
    })
}

fn json_integer(value: Option<&Value>) -> Option<i64> {
    num(value?).and_then(f64_as_i64_if_integer)
}

fn json_stats(value: Option<&Value>) -> Option<CharacterStats> {
    let obj = value?.as_object()?;
    Some(CharacterStats {
        strength: json_integer(obj.get("strength"))?,
        vitality: json_integer(obj.get("vitality"))?,
        agility: json_integer(obj.get("agility"))?,
        intelligence: json_integer(obj.get("intelligence"))?,
        spirit: json_integer(obj.get("spirit"))?,
        magic: json_integer(obj.get("magic"))?,
        luck: json_integer(obj.get("luck"))?,
    })
}

fn json_names(value: Option<&Value>) -> TrilingualNames {
    let Some(obj) = value.and_then(Value::as_object) else {
        return TrilingualNames {
            ja: None,
            en: None,
            zhc: None,
        };
    };
    TrilingualNames {
        ja: obj.get("ja").and_then(text).map(str::to_owned),
        en: obj.get("en").and_then(text).map(str::to_owned),
        zhc: obj.get("zhc").and_then(text).map(str::to_owned),
    }
}

fn json_growth(value: Option<&Value>) -> Vec<CharacterGrowthRow> {
    let Some(val) = value else {
        return Vec::new();
    };
    records(val)
        .into_iter()
        .filter_map(|row| {
            Some(CharacterGrowthRow {
                group_id: json_integer(row.get("groupId"))?,
                level: json_integer(row.get("level"))?,
                hp: json_integer(row.get("hp"))?,
                mp: json_integer(row.get("mp"))?,
                stats: json_stats(row.get("stats"))?,
            })
        })
        .collect()
}

/// Narrows an untyped JSON [`Value`] into a [`CharacterExport`], omitting malformed rows.
pub fn parse_character_export(value: &Value) -> CharacterExport {
    if !is_record(value) {
        return CharacterExport::default();
    }
    let Some(obj) = value.as_object() else {
        return CharacterExport::default();
    };

    let growth = json_growth(obj.get("growth"));
    let experience = obj
        .get("experience")
        .map(records)
        .unwrap_or_default()
        .into_iter()
        .filter_map(|row| {
            Some(CharacterExperienceRow {
                group_id: json_integer(row.get("groupId"))?,
                level: json_integer(row.get("level"))?,
                total_experience: json_integer(row.get("totalExperience"))?,
            })
        })
        .collect();
    let characters = obj
        .get("characters")
        .map(records)
        .unwrap_or_default()
        .into_iter()
        .filter_map(|row| {
            Some(GameCharacter {
                id: json_integer(row.get("id"))?,
                names: json_names(row.get("names")),
                initial_job_id: json_integer(row.get("initialJobId"))?,
                initial_job_names: json_names(row.get("initialJobNames")),
                initial_level: json_integer(row.get("initialLevel"))?,
                initial_experience: json_integer(row.get("initialExperience"))?,
                initial_hp: json_integer(row.get("initialHp"))?,
                initial_mp: json_integer(row.get("initialMp"))?,
                initial_stats: json_stats(row.get("initialStats"))?,
                growth_curve_group_id: json_integer(row.get("growthCurveGroupId"))?,
                experience_table_group_id: json_integer(row.get("experienceTableGroupId"))?,
                base_hp: json_integer(row.get("baseHp"))?,
                base_mp: json_integer(row.get("baseMp"))?,
                base_stats: json_stats(row.get("baseStats"))?,
                job_stats: json_stats(row.get("jobStats"))?,
            })
        })
        .collect();

    CharacterExport {
        characters,
        growth,
        experience,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::{
        CharacterExport, CharacterExportError, CharacterLevelStats, CharacterStats,
        EMPTY_CHARACTER_EXPORT, build_character_export, character_level_from_growth,
        parse_character_export,
    };
    use crate::export::internal_types::MessageTables;
    use crate::export::messages::parse_message_table;

    const STATUS: &str = concat!(
        "id,lv,exp,growth_curve_group_id,job_id,mes_id_name,hp,mp,strength,vitality,agility,intelligence,spirit,magic,luck\n",
        "7,1,0,23,3,CHAR_TEST,0,0,2,1,3,0,0,4,0",
    );
    const DEFAULT_NAMES: &str = "id,character_id,mes_id_name\n1,7,CHAR_DEFAULT\n";
    const JOB: &str = "id,mes_id_name,strength,vitality,agility,magic\n3,JOB_TEST,24,24,24,24";
    const INTERMEDIATE: &str =
        "id,character_id,job_id,growth_curve_group_id,exp_table_group_id\n23,7,3,5,1";
    const GROWTH: &str = concat!(
        "id,group_id,lv,insert_type_1,hp_value1,mp_value1,strength,vitality,agility,intelligence,spirit,magic,luck\n",
        "1,5,1,3,20,3,0,0,0,0,0,0,0\n",
        "2,5,2,3,25,5,1,0,0,0,0,0,0\n",
        "3,5,3,3,30,8,1,0,0,0,0,0,0",
    );
    const EXPERIENCE: &str = concat!(
        "id,type_id,group_id,lv,total_exp\n",
        "1,1,1,1,0\n",
        "2,1,1,2,10\n",
        "3,1,1,3,33\n",
        "4,2,1,1,999",
    );

    fn sample_messages() -> MessageTables {
        MessageTables {
            ja: parse_message_table("CHAR_DEFAULT\tテスト子\nJOB_TEST\tテスト職\n"),
            en: parse_message_table("CHAR_DEFAULT\tTest Child\nJOB_TEST\tTest Job\n"),
            zhc: parse_message_table("CHAR_DEFAULT\t测试子\nJOB_TEST\t测试职\n"),
        }
    }

    fn sample_export() -> CharacterExport {
        build_character_export(
            STATUS,
            DEFAULT_NAMES,
            JOB,
            INTERMEDIATE,
            GROWTH,
            EXPERIENCE,
            &sample_messages(),
        )
        .expect("character export builds")
    }

    #[test]
    fn character_export_derives_initial_hp_mp_and_stats_from_master_tables() {
        let exported = sample_export();
        assert_eq!(exported.characters.len(), 1);
        let character = &exported.characters[0];
        assert_eq!(character.id, 7);
        assert_eq!(character.names.ja.as_deref(), Some("テスト子"));
        assert_eq!(character.names.en.as_deref(), Some("Test Child"));
        assert_eq!(character.names.zhc.as_deref(), Some("测试子"));
        assert_eq!(character.initial_level, 1);
        assert_eq!(character.initial_hp, 35);
        assert_eq!(character.initial_mp, 5);
        assert_eq!(
            character.initial_stats,
            CharacterStats {
                strength: 26,
                vitality: 25,
                agility: 27,
                intelligence: 0,
                spirit: 0,
                magic: 28,
                luck: 0,
            }
        );
        assert_eq!(character.initial_job_names.zhc.as_deref(), Some("测试职"));
        assert_eq!(exported.experience.len(), 3);

        let level_three = character_level_from_growth(character, &exported.growth[2]);
        assert_eq!(
            level_three,
            CharacterLevelStats {
                level: 3,
                max_hp: 53,
                max_mp: 15,
                stats: CharacterStats {
                    strength: 27,
                    vitality: 25,
                    agility: 27,
                    intelligence: 0,
                    spirit: 0,
                    magic: 28,
                    luck: 0,
                },
            }
        );
    }

    #[test]
    fn empty_status_csv_returns_empty_export_and_invalid_tables_match_ts_errors() {
        assert_eq!(
            build_character_export("  \r\n ", "", "", "", "", "", &MessageTables::default())
                .expect("empty status CSV"),
            EMPTY_CHARACTER_EXPORT
        );

        let bad_insert_growth = GROWTH.replace("1,5,1,3,", "1,5,1,2,");
        let err = build_character_export(
            STATUS,
            DEFAULT_NAMES,
            JOB,
            INTERMEDIATE,
            &bad_insert_growth,
            EXPERIENCE,
            &sample_messages(),
        )
        .expect_err("insert_type_1 != 3 must error");
        assert_eq!(
            err,
            CharacterExportError::UnsupportedInsertType { insert_type: 2 }
        );
        assert_eq!(
            err.to_string(),
            "growth_curve.csv 的 HP/MP 计算方式 2 尚未核对，不能编造成长"
        );

        let err_missing_inter = build_character_export(
            STATUS,
            DEFAULT_NAMES,
            JOB,
            "id,character_id,job_id,growth_curve_group_id,exp_table_group_id\n",
            GROWTH,
            EXPERIENCE,
            &sample_messages(),
        )
        .expect_err("missing intermediate row must error");
        assert_eq!(
            err_missing_inter.to_string(),
            "角色 7 缺少 intermediate_growth_curve.csv 第 23 行"
        );

        let wrong_inter =
            "id,character_id,job_id,growth_curve_group_id,exp_table_group_id\n23,8,3,5,1";
        let err_mismatch = build_character_export(
            STATUS,
            DEFAULT_NAMES,
            JOB,
            wrong_inter,
            GROWTH,
            EXPERIENCE,
            &sample_messages(),
        )
        .expect_err("mismatched intermediate must error");
        assert_eq!(
            err_mismatch.to_string(),
            "角色 7 的中间成长行 23 指向了别的角色或职业"
        );

        let err_missing_job = build_character_export(
            STATUS,
            DEFAULT_NAMES,
            "id,mes_id_name,strength,vitality,agility,magic\n",
            INTERMEDIATE,
            GROWTH,
            EXPERIENCE,
            &sample_messages(),
        )
        .expect_err("missing job must error");
        assert_eq!(
            err_missing_job.to_string(),
            "角色 7 的初始职业 3 不在 job.csv 里"
        );

        let growth_without_lv1 = concat!(
            "id,group_id,lv,insert_type_1,hp_value1,mp_value1,strength,vitality,agility,intelligence,spirit,magic,luck\n",
            "2,5,2,3,25,5,1,0,0,0,0,0,0",
        );
        let err_missing_growth = build_character_export(
            STATUS,
            DEFAULT_NAMES,
            JOB,
            INTERMEDIATE,
            growth_without_lv1,
            EXPERIENCE,
            &sample_messages(),
        )
        .expect_err("missing initial growth must error");
        assert_eq!(
            err_missing_growth.to_string(),
            "角色 7 缺少成长组 5 的 1 级数据"
        );

        let missing_col_job = "id,mes_id_name,strength,vitality,agility\n3,JOB_TEST,24,24,24";
        let err_missing_col = build_character_export(
            STATUS,
            DEFAULT_NAMES,
            missing_col_job,
            INTERMEDIATE,
            GROWTH,
            EXPERIENCE,
            &sample_messages(),
        )
        .expect_err("missing integer column must error");
        assert_eq!(
            err_missing_col.to_string(),
            "job.csv 的 magic 不是整数：（缺字段）"
        );
    }

    #[test]
    fn parse_character_export_round_trips_and_drops_malformed_rows() {
        let exported = sample_export();
        let encoded = serde_json::to_value(&exported).expect("serialize CharacterExport");
        assert_eq!(parse_character_export(&encoded), exported);
        assert_eq!(parse_character_export(&json!(null)), EMPTY_CHARACTER_EXPORT);

        let dirty = json!({
            "characters": [
                { "id": 1 },
                encoded["characters"][0],
            ],
            "growth": [
                {
                    "groupId": 5,
                    "level": 1,
                    "hp": 20,
                    "mp": 3,
                    "stats": {
                        "strength": 1.5,
                        "vitality": 0,
                        "agility": 0,
                        "intelligence": 0,
                        "spirit": 0,
                        "magic": 0,
                        "luck": 0
                    }
                },
                encoded["growth"][0]
            ],
            "experience": [
                { "groupId": 1, "level": 1 },
                encoded["experience"][0]
            ]
        });
        let parsed = parse_character_export(&dirty);
        assert_eq!(parsed.characters.len(), 1);
        assert_eq!(parsed.growth.len(), 1);
        assert_eq!(parsed.experience.len(), 1);
    }
}
