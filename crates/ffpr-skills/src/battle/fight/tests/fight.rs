use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use ffpr_io::types::GameIO;
use serde_json::json;
use tokio_util::sync::CancellationToken;

use crate::battle::fight::{FightOptions, FightTurn, fight};
use crate::battle::record::{
    BattleGap, BattleLog, BattleRecordEvent, BattleRecordEventKind, BattleResult, BattleStart,
    BattleTable, gap_text,
};
use crate::testing::fight_battle::{
    FakeAbility, FakeBagItem, FakeBattle, FakeBattleOptions, FakeEnemy, FakeMember, start_rows,
};
use crate::testing::fight_io::FakeIO;

fn party() -> Vec<FakeMember> {
    vec![
        FakeMember {
            name: "角色甲".to_owned(),
            hp: 100,
            max_hp: 100,
            mp: 10,
            ..Default::default()
        },
        FakeMember {
            name: "角色乙".to_owned(),
            hp: 100,
            max_hp: 100,
            mp: 10,
            ..Default::default()
        },
    ]
}

#[tokio::test]
async fn fight_sees_a_wipe_and_confirms_until_the_battle_scene_is_gone() {
    let cancel = CancellationToken::new();
    let io = FakeIO::new();
    let in_battle = Arc::new(AtomicBool::new(true));
    let presses = Arc::new(AtomicUsize::new(0));
    let dead = json!([
        { "name": "角色甲", "hp": 0, "maxHp": 100, "status": ["UnableFight"] },
        { "name": "角色乙", "hp": 0, "maxHp": 100, "status": ["UnableFight"] },
    ]);
    io.on_query("items", json!({ "items": { "normal": [] } }));
    {
        let in_battle = Arc::clone(&in_battle);
        io.on_query_fn("battlemenu", move |_| {
            if in_battle.load(Ordering::SeqCst) {
                json!({
                    "battlemenu": {
                        "battle": true,
                        "menuState": "Waiting",
                        "actor": null,
                        "players": dead,
                        "enemies": [{ "name": "测试小怪", "id": 9001, "hp": 10, "maxHp": 10 }],
                    }
                })
            } else {
                json!({ "battlemenu": { "battle": false } })
            }
        });
    }
    {
        let in_battle = Arc::clone(&in_battle);
        let presses = Arc::clone(&presses);
        io.on_fn("keys", move |_| {
            let count = presses.fetch_add(1, Ordering::SeqCst) + 1;
            if count >= 2 {
                in_battle.store(false, Ordering::SeqCst);
            }
            json!({ "ok": true })
        });
    }
    let result = fight(
        &io,
        &json!({}),
        Some(300.0),
        None,
        None,
        FightOptions::default(),
        &cancel,
    )
    .await
    .expect("fight");
    assert!(!result.ok);
    assert_eq!(result.error.as_deref(), Some("wiped"));
    assert!(presses.load(Ordering::SeqCst) >= 1);
    assert!(io.now() < 10_000.0, "waited {} ms", io.now());
    for keys in io.keys() {
        assert_eq!(keys, vec!["Enter"]);
    }
}

#[tokio::test]
async fn a_fight_records_each_completed_turn_with_its_target() {
    let cancel = CancellationToken::new();
    let sim = FakeBattle::new(FakeBattleOptions {
        party: party(),
        enemies: vec![FakeEnemy {
            name: "测试小怪".to_owned(),
            id: 9001,
            hp: 10,
            max_hp: 10,
            ..Default::default()
        }],
        max_turns: 2,
        ..Default::default()
    });
    let log = BattleLog::load("ff5", None, &cancel).await.expect("load");
    let rows = start_rows(&sim);
    let session = log.start(BattleStart {
        map_id: Some(1),
        map_name: "测试原野".to_owned(),
        boss: false,
        enemies: rows.enemies,
        party: rows.party,
        table: BattleTable::Manual { map_id: Some(1) },
        started_at: None,
        started_ms: Some(sim.now() as i64),
    });
    let mut seen: Vec<FightTurn> = Vec::new();
    let result = fight(
        &sim,
        &json!({ "角色甲": [{ "do": "攻击" }], "角色乙": [{ "do": "攻击" }] }),
        Some(30.0),
        None,
        None,
        FightOptions {
            record: Some(session.clone()),
            on_turn: Some(&mut |turn| seen.push(turn)),
            ..Default::default()
        },
        &cancel,
    )
    .await
    .expect("fight");
    assert!(result.ok);
    assert_eq!(sim.actions().len(), 2);
    assert_eq!(seen.len(), 2);
    assert_eq!(seen[0].target_name, "测试小怪");
    session
        .finish(sim.now(), BattleResult::Ok, "测试", &[])
        .await
        .expect("finish");
    let view = session.view();
    assert_eq!(view.turns.len(), 2);
    assert!(view.turns[0].line.contains("角色甲 → 攻击 → 测试小怪"));
}

#[tokio::test]
async fn the_giant_bird_is_defended_against_at_id_282_and_attacked_at_id_281() {
    let cancel = CancellationToken::new();
    let giant_strategy = json!({
        "version": 2,
        "roles": {},
        "reactions": [],
        "phases": [],
        "rules": [
            { "who": "all", "if": "enemy(282).alive", "do": "防御" },
            { "who": "all", "do": "攻击" },
        ],
    });
    for (id, command) in [(282, "防御"), (281, "攻击")] {
        let sim = FakeBattle::new(FakeBattleOptions {
            party: vec![
                FakeMember {
                    name: "角色甲".to_owned(),
                    hp: 100,
                    max_hp: 100,
                    mp: 20,
                    spells: vec!["治疗".to_owned()],
                    ..Default::default()
                },
                FakeMember {
                    name: "角色乙".to_owned(),
                    hp: 100,
                    max_hp: 100,
                    mp: 10,
                    ..Default::default()
                },
                FakeMember {
                    name: "角色丙".to_owned(),
                    hp: 100,
                    max_hp: 100,
                    mp: 10,
                    ..Default::default()
                },
            ],
            enemies: vec![FakeEnemy {
                name: "测试巨鸟".to_owned(),
                id,
                hp: 300,
                max_hp: 300,
                boss: true,
                ..Default::default()
            }],
            max_turns: 2,
            ..Default::default()
        });
        let result = fight(
            &sim,
            &giant_strategy,
            Some(30.0),
            None,
            None,
            FightOptions::default(),
            &cancel,
        )
        .await
        .expect("fight");
        assert!(result.ok);
        let commands: Vec<String> = sim.actions().into_iter().map(|a| a.command).collect();
        assert_eq!(commands, vec![command, command]);
    }
}

#[tokio::test]
async fn a_revive_rule_with_no_target_never_uses_the_item_on_a_living_actor() {
    let cancel = CancellationToken::new();
    let revive_without_target = json!({
        "version": 2,
        "roles": {},
        "reactions": [],
        "phases": [],
        "rules": [
            { "who": "all", "do": "道具:不死鸟之尾", "to": "self" },
            { "who": "all", "do": "攻击" },
        ],
    });
    let sim = FakeBattle::new(FakeBattleOptions {
        party: party(),
        enemies: vec![FakeEnemy {
            name: "测试小怪".to_owned(),
            id: 9001,
            hp: 100,
            max_hp: 100,
            ..Default::default()
        }],
        items: vec![FakeBagItem {
            name: "不死鸟之尾".to_owned(),
            count: 2,
        }],
        max_turns: 1,
        ..Default::default()
    });
    let mut seen: Vec<FightTurn> = Vec::new();
    let result = fight(
        &sim,
        &revive_without_target,
        Some(30.0),
        None,
        None,
        FightOptions {
            on_turn: Some(&mut |turn| seen.push(turn)),
            ..Default::default()
        },
        &cancel,
    )
    .await
    .expect("fight");
    assert!(result.ok);
    assert_eq!(sim.actions()[0].command, "攻击");
    assert_eq!(sim.item_count("不死鸟之尾"), 2);
    assert!(
        seen[0]
            .skipped
            .iter()
            .any(|skip| skip.why == "没有倒下的人")
    );
}

#[tokio::test]
async fn the_same_fallen_ally_is_not_revived_twice_while_the_first_command_is_queued() {
    let cancel = CancellationToken::new();
    let sim = FakeBattle::new(FakeBattleOptions {
        party: vec![
            FakeMember {
                name: "角色甲".to_owned(),
                hp: 100,
                max_hp: 100,
                mp: 10,
                ..Default::default()
            },
            FakeMember {
                name: "角色乙".to_owned(),
                hp: 0,
                max_hp: 100,
                mp: 0,
                status: vec!["战斗不能".to_owned()],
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
            name: "不死鸟之尾".to_owned(),
            count: 3,
        }],
        max_turns: 3,
        revive_on_use: false,
        ..Default::default()
    });
    let strategy = json!({
        "version": 2,
        "roles": {},
        "reactions": [
            {
                "who": "all",
                "on": "ally.count(not alive) > 0 and item(不死鸟之尾) > 0",
                "do": "道具:不死鸟之尾",
                "to": "ally.first(not alive)",
            },
        ],
        "phases": [],
        "rules": [{ "who": "all", "do": "攻击" }],
    });
    let result = fight(
        &sim,
        &strategy,
        Some(30.0),
        None,
        None,
        FightOptions::default(),
        &cancel,
    )
    .await
    .expect("fight");
    assert!(result.ok);
    assert_eq!(
        sim.item_count("不死鸟之尾"),
        2,
        "only one phoenix down was ordered"
    );
    let actions = sim.actions();
    assert_eq!(actions[0].command, "道具");
    assert_eq!(actions[1].command, "攻击");
    assert_eq!(actions[2].command, "攻击");
}

#[tokio::test]
async fn an_item_list_that_never_opens_is_retried_once_then_the_next_rule_takes_the_turn() {
    let cancel = CancellationToken::new();
    let sim = FakeBattle::new(FakeBattleOptions {
        party: vec![
            FakeMember {
                name: "角色甲".to_owned(),
                hp: 100,
                max_hp: 100,
                mp: 10,
                ..Default::default()
            },
            FakeMember {
                name: "角色乙".to_owned(),
                hp: 0,
                max_hp: 100,
                mp: 0,
                status: vec!["战斗不能".to_owned()],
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
            name: "不死鸟之尾".to_owned(),
            count: 1,
        }],
        max_turns: 1,
        item_open_failures: 99,
        ..Default::default()
    });
    let strategy = json!({
        "version": 2,
        "roles": {},
        "reactions": [],
        "phases": [],
        "rules": [
            {
                "who": "all",
                "if": "item(不死鸟之尾) > 0",
                "do": "道具:不死鸟之尾",
                "to": "ally.first(not alive)",
            },
            { "who": "all", "do": "攻击" },
        ],
    });
    let result = fight(
        &sim,
        &strategy,
        Some(30.0),
        None,
        None,
        FightOptions::default(),
        &cancel,
    )
    .await
    .expect("fight");
    assert!(result.ok);
    assert_eq!(sim.item_opens(), 2, "one press plus one retry");
    assert_eq!(sim.item_count("不死鸟之尾"), 1);
    assert_eq!(sim.actions()[0].command, "攻击");
    assert!(result.turns[0].contains("道具列表没有打开"));
    for turn in &result.turns {
        assert!(!turn.contains("回合已经轮到别人"));
    }
}

#[tokio::test]
async fn a_rule_skipped_twice_for_a_missing_item_becomes_a_gap_in_the_record() {
    let cancel = CancellationToken::new();
    let sim = FakeBattle::new(FakeBattleOptions {
        party: vec![
            FakeMember {
                name: "角色甲".to_owned(),
                hp: 100,
                max_hp: 100,
                mp: 10,
                ..Default::default()
            },
            FakeMember {
                name: "角色乙".to_owned(),
                hp: 100,
                max_hp: 100,
                mp: 10,
                ..Default::default()
            },
            FakeMember {
                name: "角色丙".to_owned(),
                hp: 0,
                max_hp: 100,
                mp: 0,
                status: vec!["战斗不能".to_owned()],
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
            name: "不死鸟之尾".to_owned(),
            count: 0,
        }],
        max_turns: 2,
        ..Default::default()
    });
    let log = BattleLog::load("ff5", None, &cancel).await.expect("load");
    let rows = start_rows(&sim);
    let session = log.start(BattleStart {
        map_id: Some(1),
        map_name: "测试原野".to_owned(),
        boss: false,
        enemies: rows.enemies,
        party: rows.party,
        table: BattleTable::Manual { map_id: Some(1) },
        started_at: None,
        started_ms: Some(sim.now() as i64),
    });
    let missing_item = json!({
        "version": 2,
        "roles": {},
        "reactions": [
            {
                "who": "all",
                "on": "ally.count(not alive) > 0",
                "do": "道具:不死鸟之尾",
                "to": "ally.first(not alive)",
            },
        ],
        "phases": [],
        "rules": [{ "who": "all", "do": "攻击" }],
    });
    let result = fight(
        &sim,
        &missing_item,
        Some(30.0),
        None,
        None,
        FightOptions {
            record: Some(session.clone()),
            ..Default::default()
        },
        &cancel,
    )
    .await
    .expect("fight");
    assert!(result.ok);
    assert_eq!(
        result.gaps,
        vec![BattleGap {
            item: "不死鸟之尾".to_owned(),
            held: 0,
            basis: "对策 1".to_owned(),
            skips: 2,
            error: None,
        }]
    );
    assert!(gap_text(&result.gaps).contains("缺口:不死鸟之尾 0 个,对策 1 跳过了 2 次"));
    session
        .finish(0.0, BattleResult::Ok, "测试", &[])
        .await
        .expect("finish");
    assert!(
        session.view().turns[0]
            .skipped_text
            .contains("想用「不死鸟之尾」,包里没有")
    );
}

#[tokio::test]
async fn a_table_that_failed_the_static_check_falls_back_to_attacking_and_says_why() {
    let cancel = CancellationToken::new();
    let sim = FakeBattle::new(FakeBattleOptions {
        party: vec![FakeMember {
            name: "角色甲".to_owned(),
            hp: 100,
            max_hp: 100,
            mp: 10,
            ..Default::default()
        }],
        enemies: vec![FakeEnemy {
            name: "测试小怪".to_owned(),
            id: 9001,
            hp: 100,
            max_hp: 100,
            ..Default::default()
        }],
        max_turns: 1,
        ..Default::default()
    });
    let bad = json!({
        "version": 2,
        "roles": {},
        "reactions": [],
        "phases": [],
        "rules": [{ "who": "all", "if": "enemy.lowest(hp) < 30", "do": "防御" }],
    });
    let result = fight(
        &sim,
        &bad,
        Some(30.0),
        None,
        None,
        FightOptions::default(),
        &cancel,
    )
    .await
    .expect("fight");
    assert!(result.ok);
    assert_eq!(sim.actions()[0].command, "攻击");
    assert_eq!(result.gaps.len(), 1);
    assert!(result.gaps[0].item.starts_with("策略表出错:"));
    assert!(result.gaps[0].item.contains("不是数"));
}

#[tokio::test]
async fn bridge_battle_events_reach_the_strategy_snapshot() {
    let cancel = CancellationToken::new();
    let sim = FakeBattle::new(FakeBattleOptions {
        party: vec![
            FakeMember {
                name: "角色甲".to_owned(),
                hp: 100,
                max_hp: 100,
                mp: 20,
                spells: vec!["测试护盾术".to_owned()],
                abilities: Some(vec![FakeAbility {
                    name: "测试护盾术".to_owned(),
                    mp: Some(4),
                    r#type: Some(1),
                }]),
                ..Default::default()
            },
            FakeMember {
                name: "角色乙".to_owned(),
                hp: 100,
                max_hp: 100,
                mp: 0,
                ..Default::default()
            },
        ],
        enemies: vec![FakeEnemy {
            name: "测试首领".to_owned(),
            id: 9002,
            hp: 300,
            max_hp: 300,
            boss: true,
            ..Default::default()
        }],
        max_turns: 1,
        ..Default::default()
    });
    let events = vec![BattleRecordEvent {
        at: 1.0,
        kind: BattleRecordEventKind::Act,
        actor: "测试首领".to_owned(),
        action: "测试魔法".to_owned(),
        target: "角色甲".to_owned(),
        counter: false,
        value: None,
        heal: false,
        magic: Some(true),
        detail: None,
    }];
    let strategy = json!({
        "version": 2,
        "roles": {},
        "reactions": [
            {
                "who": "all",
                "on": "enemy(测试首领).used(any_magic)",
                "do": "白魔法:测试护盾术",
                "to": "ally.first(not has(魔法护盾))",
            },
        ],
        "phases": [],
        "rules": [{ "who": "all", "do": "攻击" }],
    });
    let result = fight(
        &sim,
        &strategy,
        Some(30.0),
        None,
        None,
        FightOptions {
            events: Some(&|| events.clone()),
            ..Default::default()
        },
        &cancel,
    )
    .await
    .expect("fight");
    assert!(result.ok);
    let actions = sim.actions();
    let first = actions.first().expect("first action");
    assert_eq!(first.command, "白魔法");
    assert_eq!(first.ability, "测试护盾术");
    assert_eq!(first.target, "角色甲");
    let party = sim.party();
    assert!(party[0].status.iter().any(|s| s == "魔法护盾"));
}

#[tokio::test]
async fn a_null_menu_state_never_presses_a_key() {
    let cancel = CancellationToken::new();
    let io = FakeIO::new();
    io.on_query("items", json!({ "items": { "normal": [] } }));
    io.on_query(
        "battlemenu",
        json!({
            "battlemenu": {
                "battle": true,
                "menuState": null,
                "actor": null,
                "commands": [],
                "target": { "state": "Enemys", "cursor": 0 },
                "itemState": "UseSelect",
                "items": [{ "name": "恢复药", "count": 1 }],
                "players": [
                    { "name": "角色甲", "hp": 100, "maxHp": 100, "mp": 0, "status": [] },
                    { "name": "角色乙", "hp": 100, "maxHp": 100, "mp": 0, "status": [] },
                ],
                "enemies": [{ "name": "测试小怪", "id": 9001, "hp": 10, "maxHp": 10 }],
            }
        }),
    );
    let result = fight(
        &io,
        &json!({}),
        Some(4000.0),
        None,
        None,
        FightOptions::default(),
        &cancel,
    )
    .await
    .expect("fight");
    assert_eq!(result.error.as_deref(), Some("timeout"));
    assert!(io.keys().is_empty());
}

#[tokio::test]
async fn with_every_enemy_down_a_null_menu_state_pages_the_result_screen_with_enter() {
    let cancel = CancellationToken::new();
    let io = FakeIO::new();
    io.on_query("items", json!({ "items": { "normal": [] } }));
    io.on_query(
        "battlemenu",
        json!({
            "battlemenu": {
                "battle": true,
                "menuState": null,
                "players": [{ "name": "角色甲", "hp": 90, "maxHp": 100, "mp": 0, "status": [] }],
                "enemies": [
                    { "name": "测试小怪", "id": 9001, "hp": 0, "maxHp": 10, "status": ["无法战斗"] },
                    { "name": "测试小怪", "id": 9001, "hp": 0, "maxHp": 10, "status": ["无法战斗"] },
                ],
            }
        }),
    );
    io.on("keys", json!({ "ok": true }));
    fight(
        &io,
        &json!({}),
        Some(4000.0),
        None,
        None,
        FightOptions::default(),
        &cancel,
    )
    .await
    .expect("fight");
    assert!(
        io.keys()
            .iter()
            .any(|keys| keys.iter().any(|k| k == "Enter"))
    );
}
