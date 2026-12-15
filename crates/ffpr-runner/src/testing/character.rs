//! Self-written test character data for runner tests (`test/fixtures/io/sim/character.ts`).
//! Keeps runner fixtures on one unchanged level while testing stations, not character growth.

use ffpr_data::{
    CharacterExperienceRow, CharacterGrowthRow, CharacterStats, GameCharacter, GameData,
    GameDataIndexes, TrilingualNames,
};

pub const TEST_CHARACTER_ID: i64 = 1;

pub const TEST_CHARACTER_STATS: CharacterStats = CharacterStats {
    strength: 0,
    vitality: 0,
    agility: 0,
    intelligence: 0,
    spirit: 0,
    magic: 0,
    luck: 0,
};

pub fn test_character() -> GameCharacter {
    GameCharacter {
        id: TEST_CHARACTER_ID,
        names: TrilingualNames {
            ja: Some("テスト勇者".to_owned()),
            en: Some("Test Hero".to_owned()),
            zhc: Some("测试勇者".to_owned()),
        },
        initial_job_id: 1,
        initial_job_names: TrilingualNames {
            ja: Some("すっぴん".to_owned()),
            en: Some("Freelancer".to_owned()),
            zhc: Some("自由人".to_owned()),
        },
        initial_level: 1,
        initial_experience: 0,
        initial_hp: 30,
        initial_mp: 5,
        initial_stats: TEST_CHARACTER_STATS,
        growth_curve_group_id: 1,
        experience_table_group_id: 1,
        base_hp: 0,
        base_mp: 0,
        base_stats: TEST_CHARACTER_STATS,
        job_stats: TEST_CHARACTER_STATS,
    }
}

/// Replace the fixture's character tables with one fixed level-1 test hero.
pub fn with_test_character_data(data: &GameData) -> GameData {
    let character = test_character();
    let mut updated = data.clone();
    updated.characters = vec![character.clone()];
    updated.character_growth = vec![CharacterGrowthRow {
        group_id: 1,
        level: 1,
        hp: 30,
        mp: 5,
        stats: TEST_CHARACTER_STATS,
    }];
    updated.character_experience = vec![
        CharacterExperienceRow {
            group_id: 1,
            level: 1,
            total_experience: 0,
        },
        CharacterExperienceRow {
            group_id: 1,
            level: 2,
            total_experience: 1_000_000_000,
        },
    ];
    let mut indexes: GameDataIndexes = updated.indexes;
    indexes
        .characters
        .insert(TEST_CHARACTER_ID, vec![character]);
    updated.indexes = indexes;
    updated
}
