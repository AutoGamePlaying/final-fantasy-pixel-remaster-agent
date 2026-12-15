use tokio_util::sync::CancellationToken;

use crate::battle::fight::{FleeOptions, FleeResult, flee};
use crate::testing::fight_battle::{FakeBattle, FakeBattleOptions, FakeEnemy, FakeMember};

#[tokio::test]
async fn flee_holds_l1_r1_until_the_battle_scene_is_gone() {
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
            hp: 60,
            max_hp: 60,
            ..Default::default()
        }],
        flee_after_ms: 3000,
        max_turns: 10,
        ..Default::default()
    });
    let result = flee(&sim, None, FleeOptions::default(), &cancel)
        .await
        .expect("flee");
    assert!(result.fled);
    assert!(result.seconds >= 3.0);
    assert!(
        sim.holds()
            .iter()
            .any(|hold| hold.key == "PadL1" && hold.down)
    );
    assert!(
        sim.holds()
            .iter()
            .any(|hold| hold.key == "PadR1" && hold.down)
    );
    assert!(sim.actions().is_empty());
}

#[tokio::test]
async fn flee_says_the_battle_is_already_over_instead_of_holding() {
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
            hp: 60,
            max_hp: 60,
            ..Default::default()
        }],
        max_turns: 0,
        ..Default::default()
    });
    let result = flee(&sim, None, FleeOptions::default(), &cancel)
        .await
        .expect("flee");
    assert_eq!(
        result,
        FleeResult {
            fled: false,
            seconds: 0.0,
            reason: "战斗已经结束".to_owned(),
        }
    );
    assert!(sim.holds().is_empty());
}

#[tokio::test]
async fn a_hold_that_never_escapes_reports_how_long_it_tried() {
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
            hp: 60,
            max_hp: 60,
            ..Default::default()
        }],
        max_turns: 10,
        ..Default::default()
    });
    let result = flee(&sim, Some(1000), FleeOptions::default(), &cancel)
        .await
        .expect("flee");
    assert!(!result.fled);
    assert!(result.reason.contains("按了 1 秒还没逃掉"));
}
