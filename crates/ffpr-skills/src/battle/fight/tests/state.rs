use ffpr_io::replies::{BattleUnit, parse_battle_menu, parse_sample};
use serde_json::json;
use tokio_util::sync::CancellationToken;

use crate::battle::fight::{
    BattleRows, SnapshotOfInput, battle_rows, command_ready, enemy_names, held_items,
    items_for_rules, list_open, party_wiped, ready, snapshot_of, target_open,
};
use crate::battle::rules::{OrderedMap, SnapshotAbility};
use crate::testing::fight_battle::{
    FakeBagItem, FakeBattle, FakeBattleOptions, FakeEnemy, FakeMember,
};

fn unit(name: Option<&str>, hp: Option<i64>, status: Vec<&str>) -> BattleUnit {
    BattleUnit {
        name: name.map(str::to_owned),
        id: None,
        book: None,
        hp,
        max_hp: Some(1),
        mp: None,
        status: status.into_iter().map(str::to_owned).collect(),
        boss: false,
    }
}

#[test]
fn battle_menu_states_decide_which_window_has_the_keys() {
    let command = parse_battle_menu(&json!({
        "battlemenu": {
            "battle": true,
            "menuState": "CommandSelecting",
            "commandState": "CommandSelecting",
            "actor": "角色甲",
            "commands": [{ "name": "攻击" }],
            "cursor": 0,
        }
    }))
    .expect("command");
    assert!(ready(&command));
    assert!(!target_open(&command));
    assert!(!list_open(&command));
    assert!(command_ready(&command));

    let target = parse_battle_menu(&json!({
        "battlemenu": {
            "battle": true,
            "menuState": "CommandSelecting",
            "actor": "角色甲",
            "commands": [{ "name": "攻击" }],
            "target": { "state": "Enemys", "cursor": 0 },
        }
    }))
    .expect("target");
    assert!(!ready(&target));
    assert!(target_open(&target));

    let item = parse_battle_menu(&json!({
        "battlemenu": {
            "battle": true,
            "menuState": "CommandSelecting",
            "actor": "角色甲",
            "commands": [{ "name": "攻击" }],
            "itemState": "UseSelect",
            "items": [{ "name": "测试药", "count": 1 }],
        }
    }))
    .expect("item");
    assert!(ready(&item));
    assert!(list_open(&item));
    assert!(!command_ready(&item));

    let no_actor = parse_battle_menu(&json!({
        "battlemenu": { "battle": true, "menuState": "Waiting", "commands": [] }
    }))
    .expect("no_actor");
    assert!(!ready(&no_actor));

    let closed_list = parse_battle_menu(&json!({
        "battlemenu": {
            "battle": true,
            "menuState": "CommandSelecting",
            "actor": "角色甲",
            "commands": [{ "name": "攻击" }],
            "itemState": "None",
            "abilityState": "None",
        }
    }))
    .expect("closed_list");
    assert!(!list_open(&closed_list));
}

#[test]
fn a_party_is_wiped_by_hp_or_by_the_games_cannot_fight_state() {
    assert!(party_wiped(&[unit(None, Some(0), vec![])]));
    assert!(party_wiped(&[unit(None, Some(10), vec!["UnableFight"])]));
    assert!(party_wiped(&[unit(None, Some(10), vec!["无法战斗"])]));
    assert!(!party_wiped(&[unit(None, Some(10), vec!["毒"])]));
    assert!(!party_wiped(&Vec::<BattleUnit>::new()));
}

#[test]
fn enemy_names_are_reported_once_each() {
    assert_eq!(
        enemy_names(&[
            unit(Some("测试小怪"), Some(1), vec![]),
            unit(Some("测试小怪"), Some(1), vec![]),
            unit(Some("测试首领"), Some(1), vec![]),
            unit(None, Some(1), vec![]),
        ]),
        "测试小怪、测试首领"
    );
}

#[tokio::test]
async fn held_items_come_from_the_typed_bag() {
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
            name: "测试小怪".to_owned(),
            id: 9001,
            hp: 10,
            max_hp: 10,
            ..Default::default()
        }],
        items: vec![FakeBagItem {
            name: "测试药".to_owned(),
            count: 3,
        }],
        max_turns: 0,
        ..Default::default()
    });
    assert_eq!(
        held_items(&sim, &cancel).await.expect("held_items"),
        OrderedMap::from_iter([("测试药", 3)])
    );
}

#[test]
fn items_ordered_this_battle_count_as_used() {
    assert_eq!(
        items_for_rules(
            &OrderedMap::from_iter([("测试药", 3), ("测试解毒药", 1)]),
            &OrderedMap::from_iter([("测试药", 3)]),
            &OrderedMap::from_iter([("测试药", 2)]),
        ),
        OrderedMap::from_iter([("测试药", 1), ("测试解毒药", 1)])
    );
    assert_eq!(
        items_for_rules(
            &OrderedMap::from_iter([("测试药", 3)]),
            &OrderedMap::from_iter([("测试药", 3)]),
            &OrderedMap::new(),
        ),
        OrderedMap::from_iter([("测试药", 3)])
    );
}

#[test]
fn a_menu_without_unit_rows_reads_both_sides_from_the_sample() {
    let menu = parse_battle_menu(&json!({ "battlemenu": { "battle": true } })).expect("menu");
    let sample = parse_sample(&json!({
        "sample": {
            "battle": {
                "active": true,
                "enemies": [{ "name": "测试小怪", "id": 9001, "hp": 10, "maxHp": 10 }],
                "players": [{ "name": "角色甲", "hp": 20, "maxHp": 100 }],
            }
        }
    }))
    .expect("sample");
    let rows = battle_rows(&menu, Some(&sample));
    let player_names: Vec<Option<&str>> = rows.players.iter().map(|u| u.name.as_deref()).collect();
    let enemy_list: Vec<Option<&str>> = rows.enemies.iter().map(|u| u.name.as_deref()).collect();
    assert_eq!(player_names, vec![Some("角色甲")]);
    assert_eq!(enemy_list, vec![Some("测试小怪")]);
}

#[test]
fn a_null_menu_state_means_the_battle_menu_is_not_active() {
    let inactive = parse_battle_menu(&json!({
        "battlemenu": {
            "battle": true,
            "menuState": null,
            "actor": "角色甲",
            "commands": [{ "name": "攻击" }],
            "players": [
                { "name": "角色甲", "hp": 40, "maxHp": 100, "mp": 10, "status": ["毒"] },
                { "name": "角色乙", "hp": 0, "maxHp": 80, "mp": 0, "status": ["战斗不能"] },
            ],
            "enemies": [{ "name": "测试小怪", "id": 9001, "hp": 30, "maxHp": 30 }],
        }
    }))
    .expect("inactive");
    assert!(!ready(&inactive));
    assert!(!command_ready(&inactive));
}

#[test]
fn one_reading_becomes_the_strategy_snapshot_with_jobs_boss_and_timer() {
    let menu = parse_battle_menu(&json!({
        "battlemenu": {
            "battle": true,
            "menuState": "CommandSelecting",
            "actor": "角色甲",
            "commands": [{ "name": "攻击" }],
            "players": [
                { "name": "角色甲", "hp": 40, "maxHp": 100, "mp": 10, "status": ["毒"] },
                { "name": "角色乙", "hp": 0, "maxHp": 80, "mp": 0, "status": ["战斗不能"] },
            ],
            "enemies": [{ "name": "测试小怪", "id": 9001, "hp": 30, "maxHp": 30 }],
            "boss": false,
            "notEscape": true,
        }
    }))
    .expect("menu");
    let sample = parse_sample(&json!({
        "sample": {
            "party": [
                {
                    "name": "角色甲",
                    "jobName": "白魔法师",
                    "hp": 40,
                    "maxHp": 100,
                    "mp": 10,
                    "abilities": [{ "name": "测试治疗术", "mp": 4, "type": 1 }],
                }
            ],
            "timer": { "active": true, "seconds": 400 },
        }
    }))
    .expect("sample");
    let items = OrderedMap::from_iter([("测试药", 1)]);
    let snapshot = snapshot_of(SnapshotOfInput {
        menu: &menu,
        sample: Some(&sample),
        actor: "角色甲",
        turn: 2,
        seconds: 7.0,
        items: &items,
        events: &[],
        catalog: None,
    });
    assert_eq!(snapshot.actor.as_deref(), Some("角色甲"));
    assert_eq!(snapshot.turn, Some(2));
    assert_eq!(snapshot.not_escape, Some(true));
    assert_eq!(snapshot.timer_active, Some(true));
    let ally = snapshot.allies.first().expect("ally");
    assert_eq!(ally.job_name.as_deref(), Some("白魔法师"));
    assert_eq!(
        ally.abilities,
        Some(vec![SnapshotAbility {
            name: "测试治疗术".to_owned(),
            id: None,
            mp: Some(4),
            r#type: Some(1),
        }])
    );
}

#[test]
fn battle_rows_falls_back_per_side_only_when_the_menu_side_is_null() {
    let sample = parse_sample(&json!({
        "sample": {
            "battle": {
                "active": true,
                "players": [{ "name": "角色丙", "hp": 80 }],
                "enemies": [{ "name": "测试小怪", "hp": 20 }],
            }
        }
    }))
    .expect("sample");
    let unreadable =
        parse_battle_menu(&json!({ "battlemenu": { "players": null, "enemies": null } }))
            .expect("unreadable");
    let rows = battle_rows(&unreadable, Some(&sample));
    let names: Vec<Option<&str>> = rows.players.iter().map(|u| u.name.as_deref()).collect();
    assert_eq!(names, vec![Some("角色丙")]);

    let empty = parse_battle_menu(&json!({ "battlemenu": { "players": [], "enemies": [] } }))
        .expect("empty");
    assert_eq!(
        battle_rows(&empty, Some(&sample)),
        BattleRows {
            players: Vec::new(),
            enemies: Vec::new(),
        }
    );
}
