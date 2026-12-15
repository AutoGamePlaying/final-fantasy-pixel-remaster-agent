use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use crate::battle::fight::{BattleHooks, RegularOptions, regular};
use crate::battle::record::{BattleLog, BattleResult};
use crate::testing::fight_battle::{FakeBattle, FakeBattleOptions, FakeEnemy, FakeMember};
use crate::testing::fight_io::FakeIO;
use crate::testing::menu_io::FakeCall;

fn dead_party_json() -> Value {
    json!([
        { "name": "角色甲", "hp": 0, "maxHp": 222, "status": ["UnableFight"] },
        { "name": "角色乙", "hp": 0, "maxHp": 142, "status": ["UnableFight"] },
        { "name": "角色丙", "hp": 0, "maxHp": 215, "status": ["UnableFight"] },
        { "name": "角色丁", "hp": 0, "maxHp": 140, "status": ["UnableFight"] },
    ])
}

fn enemy_json() -> Value {
    json!([{ "name": "测试小怪", "id": 9001, "hp": 10, "maxHp": 10 }])
}

fn enemy_fixture() -> Vec<FakeEnemy> {
    vec![FakeEnemy {
        name: "测试小怪".to_owned(),
        id: 9001,
        hp: 10,
        max_hp: 10,
        ..Default::default()
    }]
}

#[tokio::test]
async fn a_regular_battle_fights_the_default_table_and_records_the_turns() {
    let cancel = CancellationToken::new();
    let sim = FakeBattle::new(FakeBattleOptions {
        party: vec![
            FakeMember {
                name: "角色甲".to_owned(),
                job_name: Some("骑士".to_owned()),
                hp: 100,
                max_hp: 100,
                mp: 0,
                ..Default::default()
            },
            FakeMember {
                name: "角色乙".to_owned(),
                job_name: Some("骑士".to_owned()),
                hp: 100,
                max_hp: 100,
                mp: 0,
                ..Default::default()
            },
        ],
        enemies: enemy_fixture(),
        max_turns: 2,
        ..Default::default()
    });
    let log = BattleLog::load("ff5", None, &cancel).await.expect("load");
    let hooks = BattleHooks {
        recorder: Some(log.clone()),
        ..Default::default()
    };
    let text = regular(&sim, &hooks, None, None, RegularOptions::default(), &cancel)
        .await
        .expect("regular");
    assert!(text.contains("按默认规则打完"));
    assert!(text.contains("敌人:测试小怪"));
    let record = log
        .record_view(1, &cancel)
        .await
        .expect("record_view")
        .expect("record exists");
    assert_eq!(record.result, BattleResult::Ok);
    assert_eq!(record.turns.len(), 2);
}

#[tokio::test]
async fn regular_does_not_load_after_a_wipe_that_puts_the_party_back_on_the_map() {
    let cancel = CancellationToken::new();
    let io = FakeIO::new();
    let on_map = Arc::new(AtomicBool::new(false));
    let before = json!({
        "user": { "mapId": 229, "areaText": "测试洞窟" },
        "party": dead_party_json(),
        "battle": { "active": true, "enemies": enemy_json(), "players": dead_party_json() },
    });
    let after = json!({
        "scene": { "state": "Player" },
        "user": { "mapId": 229, "areaText": "测试洞窟" },
        "party": [
            { "name": "角色甲", "hp": 73, "maxHp": 222, "status": ["Poison"] },
            { "name": "角色乙", "hp": 50, "maxHp": 142, "status": [] },
            { "name": "角色丙", "hp": 88, "maxHp": 215, "status": [] },
            { "name": "角色丁", "hp": 60, "maxHp": 140, "status": ["Poison"] },
        ],
        "battle": { "active": false },
    });
    io.on_query("items", json!({ "items": { "normal": [] } }));
    {
        let on_map = Arc::clone(&on_map);
        let dead = dead_party_json();
        let enemy = enemy_json();
        io.on_query_fn("battlemenu", move |_| {
            if on_map.load(Ordering::SeqCst) {
                json!({ "battlemenu": { "battle": false } })
            } else {
                json!({
                    "battlemenu": {
                        "battle": true,
                        "menuState": "Waiting",
                        "actor": null,
                        "players": dead,
                        "enemies": enemy,
                    }
                })
            }
        });
    }
    {
        let on_map = Arc::clone(&on_map);
        io.on_query_fn("sample", move |_| {
            if on_map.load(Ordering::SeqCst) {
                json!({ "sample": after })
            } else {
                json!({ "sample": before })
            }
        });
    }
    {
        let on_map = Arc::clone(&on_map);
        io.on_fn("keys", move |_| {
            on_map.store(true, Ordering::SeqCst);
            json!({ "ok": true })
        });
    }
    {
        let on_map = Arc::clone(&on_map);
        io.on_fn("pos", move |_| {
            if on_map.load(Ordering::SeqCst) {
                json!({ "pos": { "state": "Player", "map": 229, "cell": [20, 12], "battle": false } })
            } else {
                json!({ "pos": { "state": "Battle", "map": 229, "cell": [10, 10], "battle": true } })
            }
        });
    }
    let report = regular(
        &io,
        &BattleHooks::default(),
        None,
        Some(20),
        RegularOptions::default(),
        &cancel,
    )
    .await
    .expect("regular");
    assert!(report.contains("全灭(敌人:测试小怪)"));
    assert!(report.contains("游戏把队伍放回了地图 229 的 (20,12)"));
    assert!(report.contains("角色甲 73/222[毒]"));
    assert!(report.contains("没有读档"));
    assert!(
        !io.calls()
            .iter()
            .any(|call| matches!(call, FakeCall::Query { q, .. } if q == "saveui"))
    );
}

#[tokio::test]
async fn regular_still_loads_when_a_wipe_returns_to_the_title_screen() {
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Phase {
        Battle,
        Title,
        Loaded,
    }
    let cancel = CancellationToken::new();
    let io = FakeIO::new();
    let phase = Arc::new(Mutex::new(Phase::Battle));
    let before = json!({
        "user": { "mapId": 229, "areaText": "测试洞窟" },
        "party": dead_party_json(),
        "battle": { "active": true, "enemies": enemy_json(), "players": dead_party_json() },
    });
    let title = json!({
        "scene": { "name": "Title", "state": null },
        "user": { "mapId": 0 },
        "party": [],
        "battle": { "active": false },
    });
    let loaded = json!({
        "scene": { "name": "Field", "state": "Player" },
        "user": { "mapId": 229, "areaText": "测试洞窟" },
        "party": [{ "name": "角色甲", "hp": 73, "maxHp": 222 }],
        "battle": { "active": false },
    });
    io.on_query("items", json!({ "items": { "normal": [] } }));
    {
        let phase = Arc::clone(&phase);
        let dead = dead_party_json();
        let enemy = enemy_json();
        io.on_query_fn("battlemenu", move |_| {
            let current = *phase.lock().expect("phase");
            if current == Phase::Battle {
                json!({
                    "battlemenu": {
                        "battle": true,
                        "menuState": "Waiting",
                        "actor": null,
                        "players": dead,
                        "enemies": enemy,
                    }
                })
            } else {
                json!({ "battlemenu": { "battle": false } })
            }
        });
    }
    {
        let phase = Arc::clone(&phase);
        io.on_query_fn("sample", move |_| match *phase.lock().expect("phase") {
            Phase::Battle => json!({ "sample": before }),
            Phase::Title => json!({ "sample": title }),
            Phase::Loaded => json!({ "sample": loaded }),
        });
    }
    {
        let phase = Arc::clone(&phase);
        io.on_query_fn("saveui", move |_| {
            if *phase.lock().expect("phase") == Phase::Title {
                json!({ "saveui": { "open": true, "slots": [20], "cursor": 0, "current": 20 } })
            } else {
                json!({ "saveui": { "open": false, "slots": [], "cursor": null, "current": null } })
            }
        });
    }
    {
        let phase = Arc::clone(&phase);
        io.on_fn("keys", move |_| {
            let mut guard = phase.lock().expect("phase");
            if *guard == Phase::Battle {
                *guard = Phase::Title;
            } else if *guard == Phase::Title {
                *guard = Phase::Loaded;
            }
            json!({ "ok": true })
        });
    }
    {
        let phase = Arc::clone(&phase);
        io.on_fn("pos", move |_| match *phase.lock().expect("phase") {
            Phase::Battle => {
                json!({ "pos": { "state": "Battle", "map": 229, "cell": [10, 10], "battle": true } })
            }
            Phase::Title => {
                json!({ "pos": { "state": "GotoTitle", "map": 0, "cell": [0, 0], "battle": false } })
            }
            Phase::Loaded => {
                json!({ "pos": { "state": "Player", "map": 229, "cell": [20, 12], "battle": false, "saves": 1 } })
            }
        });
    }
    let report = regular(
        &io,
        &BattleHooks::default(),
        None,
        Some(20),
        RegularOptions::default(),
        &cancel,
    )
    .await
    .expect("regular");
    assert!(report.contains("游戏回到了标题画面"));
    assert!(report.contains("已读取 20 号位"));
    assert!(
        io.calls()
            .iter()
            .any(|call| matches!(call, FakeCall::Query { q, .. } if q == "saveui"))
    );
}

#[tokio::test]
async fn regular_runs_from_an_ordinary_battle_when_asked_to_flee() {
    let cancel = CancellationToken::new();
    let sim = FakeBattle::new(FakeBattleOptions {
        party: vec![FakeMember {
            name: "角色甲".to_owned(),
            hp: 100,
            max_hp: 100,
            mp: 0,
            ..Default::default()
        }],
        enemies: enemy_fixture(),
        flee_after_ms: 1000,
        max_turns: 10,
        ..Default::default()
    });
    let text = regular(
        &sim,
        &BattleHooks::default(),
        None,
        Some(20),
        RegularOptions { flee: Some(true) },
        &cancel,
    )
    .await
    .expect("regular");
    assert!(text.contains("逃跑成功"));
    assert!(sim.actions().is_empty());
}

#[tokio::test]
async fn regular_refuses_to_flee_a_boss_or_a_not_escape_formation() {
    let cancel = CancellationToken::new();
    let cases = vec![
        (
            vec![FakeEnemy {
                name: "测试首领".to_owned(),
                id: 9002,
                hp: 100,
                max_hp: 100,
                boss: true,
                ..Default::default()
            }],
            false,
        ),
        (enemy_fixture(), true),
    ];
    for (enemies, not_escape) in cases {
        let sim = FakeBattle::new(FakeBattleOptions {
            party: vec![FakeMember {
                name: "角色甲".to_owned(),
                hp: 100,
                max_hp: 100,
                mp: 0,
                ..Default::default()
            }],
            enemies,
            not_escape,
            flee_after_ms: 1000,
            max_turns: 1,
            ..Default::default()
        });
        let text = regular(
            &sim,
            &BattleHooks::default(),
            None,
            Some(20),
            RegularOptions { flee: Some(true) },
            &cancel,
        )
        .await
        .expect("regular");
        assert!(text.contains("这场逃不了"));
        assert!(sim.holds().is_empty());
    }
}
