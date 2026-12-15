use serde_json::{Map, Value, json};
use tokio_util::sync::CancellationToken;

use crate::battle::fight::{FightOptions, fight};
use crate::battle::rules::{default_catalog, default_table};
use crate::testing::fight_battle::{
    FakeAbility, FakeBagItem, FakeBattle, FakeBattleOptions, FakeEnemy, FakeMember,
};

fn attack_strategy() -> Value {
    json!({
        "version": 2,
        "roles": {},
        "reactions": [],
        "phases": [],
        "rules": [{ "who": "all", "do": "攻击" }],
    })
}

fn default_table_json(sim: &FakeBattle) -> Value {
    let table = default_table(&sim.party_values(), default_catalog());
    let mut map = Map::new();
    for (actor, rules) in table.iter() {
        let rows: Vec<Value> = rules.iter().cloned().map(Value::Object).collect();
        map.insert(actor.to_owned(), Value::Array(rows));
    }
    Value::Object(map)
}

#[tokio::test]
async fn fight_flees_an_ordinary_battle_under_the_timer_and_holds_l1_r1() {
    let cancel = CancellationToken::new();
    let sim = FakeBattle::new(FakeBattleOptions {
        party: vec![FakeMember {
            name: "角色甲".to_owned(),
            hp: 100,
            max_hp: 100,
            mp: 0,
            ..Default::default()
        }],
        enemies: vec![FakeEnemy {
            name: "测试犬".to_owned(),
            id: 9001,
            hp: 60,
            max_hp: 60,
            ..Default::default()
        }],
        timer_active: true,
        timer_seconds: 400.0,
        flee_after_ms: 3000,
        max_turns: 10,
        ..Default::default()
    });
    let result = fight(
        &sim,
        &attack_strategy(),
        Some(300.0),
        None,
        None,
        FightOptions::default(),
        &cancel,
    )
    .await
    .expect("fight");
    assert_eq!(result.fled, Some(true));
    assert!(sim.actions().is_empty());
}

#[tokio::test]
async fn a_boss_battle_under_the_timer_fights_instead_of_fleeing() {
    let cancel = CancellationToken::new();
    let sim = FakeBattle::new(FakeBattleOptions {
        party: vec![FakeMember {
            name: "角色甲".to_owned(),
            hp: 100,
            max_hp: 100,
            mp: 0,
            ..Default::default()
        }],
        enemies: vec![FakeEnemy {
            name: "测试首领".to_owned(),
            id: 9002,
            hp: 300,
            max_hp: 300,
            boss: true,
            ..Default::default()
        }],
        timer_active: true,
        flee_after_ms: 3000,
        max_turns: 1,
        ..Default::default()
    });
    let result = fight(
        &sim,
        &attack_strategy(),
        Some(30.0),
        None,
        None,
        FightOptions::default(),
        &cancel,
    )
    .await
    .expect("fight");
    assert_eq!(result.fled, None);
    let commands: Vec<String> = sim.actions().into_iter().map(|a| a.command).collect();
    assert_eq!(commands, vec!["攻击"]);
}

#[tokio::test]
async fn a_not_escape_formation_under_the_timer_fights_instead_of_fleeing() {
    let cancel = CancellationToken::new();
    let sim = FakeBattle::new(FakeBattleOptions {
        party: vec![FakeMember {
            name: "角色甲".to_owned(),
            hp: 100,
            max_hp: 100,
            mp: 0,
            ..Default::default()
        }],
        enemies: vec![FakeEnemy {
            name: "测试犬".to_owned(),
            id: 9001,
            hp: 60,
            max_hp: 60,
            ..Default::default()
        }],
        timer_active: true,
        not_escape: true,
        flee_after_ms: 3000,
        max_turns: 1,
        ..Default::default()
    });
    let result = fight(
        &sim,
        &attack_strategy(),
        Some(30.0),
        None,
        None,
        FightOptions::default(),
        &cancel,
    )
    .await
    .expect("fight");
    assert_eq!(result.fled, None);
    let commands: Vec<String> = sim.actions().into_iter().map(|a| a.command).collect();
    assert_eq!(commands, vec!["攻击"]);
}

#[tokio::test]
async fn a_sample_without_a_timer_never_flees_on_the_countdown() {
    let cancel = CancellationToken::new();
    let sim = FakeBattle::new(FakeBattleOptions {
        party: vec![FakeMember {
            name: "角色甲".to_owned(),
            hp: 100,
            max_hp: 100,
            mp: 0,
            ..Default::default()
        }],
        enemies: vec![FakeEnemy {
            name: "测试犬".to_owned(),
            id: 9001,
            hp: 60,
            max_hp: 60,
            ..Default::default()
        }],
        flee_after_ms: 3000,
        max_turns: 1,
        ..Default::default()
    });
    let result = fight(
        &sim,
        &attack_strategy(),
        Some(30.0),
        None,
        None,
        FightOptions::default(),
        &cancel,
    )
    .await
    .expect("fight");
    assert_eq!(result.fled, None);
    let commands: Vec<String> = sim.actions().into_iter().map(|a| a.command).collect();
    assert_eq!(commands, vec!["攻击"]);
}

#[tokio::test]
async fn a_fight_with_no_white_mage_uses_a_potion_on_the_ally_at_25_percent() {
    let cancel = CancellationToken::new();
    let sim = FakeBattle::new(FakeBattleOptions {
        party: vec![FakeMember {
            name: "角色甲".to_owned(),
            job_name: Some("骑士".to_owned()),
            hp: 25,
            max_hp: 100,
            mp: 0,
            ..Default::default()
        }],
        enemies: vec![FakeEnemy {
            name: "测试小怪".to_owned(),
            id: 9001,
            hp: 100,
            max_hp: 100,
            ..Default::default()
        }],
        items: vec![FakeBagItem {
            name: "恢复药".to_owned(),
            count: 1,
        }],
        max_turns: 1,
        ..Default::default()
    });
    let table = default_table_json(&sim);
    let result = fight(
        &sim,
        &table,
        Some(30.0),
        None,
        None,
        FightOptions::default(),
        &cancel,
    )
    .await
    .expect("fight");
    assert!(result.ok);
    let formatted: Vec<String> = sim
        .actions()
        .into_iter()
        .map(|a| format!("{}:{}:{}", a.command, a.item, a.target))
        .collect();
    assert_eq!(formatted, vec!["道具:恢复药:角色甲"]);
}

#[tokio::test]
async fn a_fight_with_a_white_mage_still_has_the_white_mage_heal_at_25_percent() {
    let cancel = CancellationToken::new();
    let sim = FakeBattle::new(FakeBattleOptions {
        party: vec![
            FakeMember {
                name: "角色乙".to_owned(),
                job_name: Some("白魔法师".to_owned()),
                hp: 100,
                max_hp: 100,
                mp: 20,
                spells: vec!["治疗".to_owned()],
                abilities: Some(vec![FakeAbility {
                    name: "治疗".to_owned(),
                    mp: Some(4),
                    r#type: Some(1),
                }]),
                ..Default::default()
            },
            FakeMember {
                name: "角色甲".to_owned(),
                job_name: Some("骑士".to_owned()),
                hp: 25,
                max_hp: 100,
                mp: 0,
                ..Default::default()
            },
        ],
        enemies: vec![FakeEnemy {
            name: "测试小怪".to_owned(),
            id: 9001,
            hp: 100,
            max_hp: 100,
            ..Default::default()
        }],
        items: vec![FakeBagItem {
            name: "恢复药".to_owned(),
            count: 1,
        }],
        max_turns: 1,
        ..Default::default()
    });
    let table = default_table_json(&sim);
    let result = fight(
        &sim,
        &table,
        Some(30.0),
        None,
        None,
        FightOptions::default(),
        &cancel,
    )
    .await
    .expect("fight");
    assert!(result.ok);
    let formatted: Vec<String> = sim
        .actions()
        .into_iter()
        .map(|a| format!("{}:{}:{}", a.command, a.ability, a.target))
        .collect();
    assert_eq!(formatted, vec!["白魔法:治疗:角色甲"]);
}
