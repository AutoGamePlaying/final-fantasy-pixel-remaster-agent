use serde_json::json;
use tokio_util::sync::CancellationToken;

use crate::battle::fight::{FightOptions, fight};
use crate::battle::record::{ElementPriorEntry, Elements};
use crate::battle::rules::{Element, EnemyResistances};
use crate::testing::fight_battle::{
    FakeAbility, FakeBattle, FakeBattleOptions, FakeEnemy, FakeMember,
};

fn caster(name: &str) -> FakeMember {
    FakeMember {
        name: name.to_owned(),
        hp: 100,
        max_hp: 100,
        mp: 20,
        status: Vec::new(),
        job_name: Some("黑魔法师".to_owned()),
        spells: vec!["火炎".to_owned(), "冰结".to_owned(), "闪雷".to_owned()],
        abilities: Some(vec![
            FakeAbility {
                name: "火炎".to_owned(),
                mp: Some(4),
                r#type: Some(1),
            },
            FakeAbility {
                name: "冰结".to_owned(),
                mp: Some(4),
                r#type: Some(1),
            },
            FakeAbility {
                name: "闪雷".to_owned(),
                mp: Some(4),
                r#type: Some(1),
            },
        ]),
        magic_command: Some("黑魔法".to_owned()),
        ..Default::default()
    }
}

#[tokio::test]
async fn an_enemy_name_target_moves_the_cursor_to_that_living_enemy() {
    let cancel = CancellationToken::new();
    let sim = FakeBattle::new(FakeBattleOptions {
        party: vec![caster("角色甲")],
        enemies: vec![
            FakeEnemy {
                name: "测试小怪甲".to_owned(),
                id: 9001,
                book: Some(9001),
                hp: 100,
                max_hp: 100,
                ..Default::default()
            },
            FakeEnemy {
                name: "测试小怪乙".to_owned(),
                id: 9002,
                book: Some(9002),
                hp: 100,
                max_hp: 100,
                ..Default::default()
            },
            FakeEnemy {
                name: "测试小怪丙".to_owned(),
                id: 9003,
                book: Some(9003),
                hp: 100,
                max_hp: 100,
                ..Default::default()
            },
        ],
        max_turns: 1,
        ..Default::default()
    });
    let result = fight(
        &sim,
        &json!({ "角色甲": [{ "do": "黑魔法:火炎", "target": "敌人:测试小怪丙" }] }),
        Some(30.0),
        None,
        None,
        FightOptions::default(),
        &cancel,
    )
    .await
    .expect("fight");
    assert!(result.ok);
    assert_eq!(sim.actions()[0].target, "测试小怪丙");
    assert_eq!(result.turns, vec!["角色甲→黑魔法:火炎→测试小怪丙"]);
}

#[tokio::test]
async fn an_all_enemy_spell_leaves_the_cursor_alone() {
    let cancel = CancellationToken::new();
    let sim = FakeBattle::new(FakeBattleOptions {
        party: vec![caster("角色甲")],
        enemies: vec![
            FakeEnemy {
                name: "测试小怪甲".to_owned(),
                id: 9001,
                book: Some(9001),
                hp: 100,
                max_hp: 100,
                ..Default::default()
            },
            FakeEnemy {
                name: "测试小怪乙".to_owned(),
                id: 9002,
                book: Some(9002),
                hp: 100,
                max_hp: 100,
                ..Default::default()
            },
        ],
        max_turns: 1,
        target_all: true,
        ..Default::default()
    });
    let result = fight(
        &sim,
        &json!({ "角色甲": [{ "do": "黑魔法:火炎", "target": "敌人:测试小怪乙" }] }),
        Some(30.0),
        None,
        None,
        FightOptions::default(),
        &cancel,
    )
    .await
    .expect("fight");
    assert!(result.ok);
    assert_eq!(sim.actions()[0].target, "全体敌人");
    let hps: Vec<i64> = sim.enemies().into_iter().map(|e| e.hp).collect();
    assert_eq!(hps, vec![90, 90]);
}

#[tokio::test]
async fn best_chooses_the_spell_against_the_chosen_enemys_resistance() {
    let cancel = CancellationToken::new();
    let sim = FakeBattle::new(FakeBattleOptions {
        party: vec![caster("角色甲")],
        enemies: vec![
            FakeEnemy {
                name: "测试火吸收怪".to_owned(),
                id: 9002,
                book: Some(9002),
                hp: 100,
                max_hp: 100,
                absorb: vec!["火".to_owned()],
                ..Default::default()
            },
            FakeEnemy {
                name: "测试冰吸收怪".to_owned(),
                id: 9003,
                book: Some(9003),
                hp: 100,
                max_hp: 100,
                absorb: vec!["冰".to_owned()],
                ..Default::default()
            },
        ],
        max_turns: 1,
        ..Default::default()
    });
    let elements = Elements::from_prior(
        &[
            ElementPriorEntry {
                book: Some(9002),
                name: Some("测试火吸收怪".to_owned()),
                weak: Vec::new(),
                absorb: vec!["火".to_owned()],
                immune: Vec::new(),
            },
            ElementPriorEntry {
                book: Some(9003),
                name: Some("测试冰吸收怪".to_owned()),
                weak: vec!["火".to_owned()],
                absorb: vec!["冰".to_owned()],
                immune: Vec::new(),
            },
        ],
        None,
    );
    let result = fight(
        &sim,
        &json!({ "角色甲": [{ "do": "黑魔法:最强", "target": "敌人:测试冰吸收怪" }] }),
        Some(30.0),
        None,
        Some(&elements),
        FightOptions::default(),
        &cancel,
    )
    .await
    .expect("fight");
    assert!(result.ok);
    assert_eq!(result.turns, vec!["角色甲→黑魔法:火炎→测试冰吸收怪"]);
    assert_eq!(sim.actions()[0].target, "测试冰吸收怪");
}

#[tokio::test]
async fn an_enemy_whose_hp_rose_after_a_spell_is_learned_as_absorbing_that_element() {
    let cancel = CancellationToken::new();
    let sim = FakeBattle::new(FakeBattleOptions {
        party: vec![caster("角色甲"), caster("角色乙")],
        enemies: vec![FakeEnemy {
            name: "测试吸火怪".to_owned(),
            id: 9004,
            book: Some(9004),
            hp: 90,
            max_hp: 100,
            absorb: vec!["火".to_owned()],
            ..Default::default()
        }],
        max_turns: 2,
        ..Default::default()
    });
    let elements = Elements::from_prior(
        &[ElementPriorEntry {
            book: Some(9004),
            name: Some("测试吸火怪".to_owned()),
            weak: Vec::new(),
            absorb: Vec::new(),
            immune: Vec::new(),
        }],
        None,
    );
    let result = fight(
        &sim,
        &json!({ "角色甲": [{ "do": "黑魔法:火炎" }], "角色乙": [{ "do": "黑魔法:火炎" }] }),
        Some(30.0),
        None,
        Some(&elements),
        FightOptions::default(),
        &cancel,
    )
    .await
    .expect("fight");
    assert!(result.ok);
    assert_eq!(result.learned, vec!["测试吸火怪 吸收火,以后不对它用火"]);
    assert_eq!(
        elements.lookup(&json!({ "book": 9004 })),
        Some(EnemyResistances {
            weak: Vec::new(),
            absorb: vec![Element::Fire],
            immune: Vec::new(),
        })
    );
}
