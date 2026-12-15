//! Ported from `test/io/replies/boss.test.ts`.

use serde_json::json;

use crate::replies::battlemenu::parse_battle_menu;
use crate::replies::sample::parse_sample;

fn enemies_fixture() -> serde_json::Value {
    json!([
        { "name": "整数首领", "boss": 1 },
        { "name": "整数普通", "boss": 0 },
        { "name": "布尔首领", "boss": true },
        { "name": "布尔普通", "boss": false },
    ])
}

#[test]
fn sample_enemy_boss_accepts_both_integer_1_0_and_boolean_true_false() {
    let sample = parse_sample(&json!({
        "sample": { "battle": { "enemies": enemies_fixture() } }
    }))
    .expect("sample with mixed boss flags");

    let bosses: Vec<bool> = sample
        .battle
        .expect("battle section")
        .enemies
        .expect("enemies list")
        .into_iter()
        .map(|enemy| enemy.boss)
        .collect();
    assert_eq!(bosses, vec![true, false, true, false]);
}

#[test]
fn battlemenu_enemy_boss_accepts_both_integer_1_0_and_boolean_true_false() {
    let menu = parse_battle_menu(&json!({
        "battlemenu": { "battle": true, "enemies": enemies_fixture() }
    }))
    .expect("battlemenu with mixed boss flags");

    let bosses: Vec<bool> = menu
        .enemies
        .expect("enemies list")
        .into_iter()
        .map(|enemy| enemy.boss)
        .collect();
    assert_eq!(bosses, vec![true, false, true, false]);
}
