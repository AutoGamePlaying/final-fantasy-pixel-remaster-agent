use ffpr_io::replies::{PartyAbility, PartyMember};
use tokio_util::sync::CancellationToken;

use crate::battle::fight::{PatchUpOptions, judge, patch_up};
use crate::recovery::{HealPartyOptions, HealSpell, heal_party, heal_spells_of};
use crate::testing::fight_battle::{FakeBattle, FakeBattleOptions, FakeEnemy, FakeMember};
use crate::testing::fight_recovery::FakeRecovery;
use crate::testing::item_menu::{FakeItem, FakeItemMenuOptions, FakeMember as RecoveryMember};
use crate::testing::menu_io::FakeCall;

#[tokio::test]
async fn judge_reads_the_party_after_a_battle() {
    let cancel = CancellationToken::new();
    let sim = FakeBattle::new(FakeBattleOptions {
        party: vec![
            FakeMember {
                name: "角色甲".to_owned(),
                hp: 0,
                max_hp: 100,
                mp: 0,
                status: vec!["战斗不能".to_owned()],
                ..Default::default()
            },
            FakeMember {
                name: "角色乙".to_owned(),
                hp: 50,
                max_hp: 100,
                mp: 0,
                ..Default::default()
            },
        ],
        enemies: vec![FakeEnemy {
            name: "测试小怪".to_owned(),
            id: 9001,
            hp: 10,
            max_hp: 10,
            ..Default::default()
        }],
        max_turns: 0,
        ..Default::default()
    });
    assert_eq!(
        judge(&sim, &cancel).await.expect("judge"),
        ("hard".to_owned(), "角色甲倒下".to_owned())
    );
}

fn eye_drop_menu() -> FakeRecovery {
    FakeRecovery::new(FakeItemMenuOptions {
        items: vec![FakeItem {
            name: "眼药".to_owned(),
            count: 2,
        }],
        members: vec![
            RecoveryMember {
                name: "角色甲".to_owned(),
                hp: 100,
                max_hp: 100,
                mp: None,
                max_mp: None,
                status: Vec::new(),
                job_name: None,
            },
            RecoveryMember {
                name: "角色乙".to_owned(),
                hp: 100,
                max_hp: 100,
                mp: None,
                max_mp: None,
                status: vec!["测试黑暗".to_owned()],
                job_name: None,
            },
        ],
        target: "角色乙".to_owned(),
        target_status: Some("测试黑暗".to_owned()),
        ..Default::default()
    })
}

#[tokio::test]
async fn patch_up_uses_eye_drops_when_no_one_can_cast_the_cure() {
    let cancel = CancellationToken::new();
    let menu = eye_drop_menu();
    let result = patch_up(&menu, None, None, None, PatchUpOptions::default(), &cancel)
        .await
        .expect("patch_up");
    assert_ne!(result.kind(), "unreadable");
    let details: Vec<&str> = result
        .actions()
        .iter()
        .map(|action| action.detail.as_str())
        .collect();
    assert_eq!(details, vec!["给 角色乙 用了「眼药」:测试黑暗 治好了"]);
    assert_eq!(
        result.before().expect("before").members[1].statuses[0],
        "测试黑暗"
    );
    assert!(
        result.after().expect("after").members[1]
            .statuses
            .is_empty()
    );
}

#[tokio::test]
async fn patch_up_waits_once_and_takes_every_healing_action_from_heal_party() {
    let cancel = CancellationToken::new();
    let patched = eye_drop_menu();
    let mut said: Vec<String> = Vec::new();
    let patched_result = patch_up(
        &patched,
        Some(&mut |line| said.push(line)),
        None,
        None,
        PatchUpOptions::default(),
        &cancel,
    )
    .await
    .expect("patch_up");
    let direct = eye_drop_menu();
    let result = heal_party(
        &direct,
        HealPartyOptions {
            full_hp_percent: Some(70),
            mp_reserve_percent: Some(30),
            item_hp_percent: Some(40),
            attempts: Some(4),
            ..Default::default()
        },
        &cancel,
    )
    .await
    .expect("heal_party");

    let patched_details: Vec<&str> = patched_result
        .actions()
        .iter()
        .map(|action| action.detail.as_str())
        .collect();
    let direct_details: Vec<&str> = result
        .actions()
        .iter()
        .map(|action| action.detail.as_str())
        .collect();
    assert_eq!(patched_details, direct_details);
    let expected_said: Vec<String> = patched_result
        .actions()
        .iter()
        .map(|action| format!("  {}", action.detail))
        .collect();
    assert_eq!(said, expected_said);
    let waits = patched
        .calls()
        .into_iter()
        .filter(|call| matches!(call, FakeCall::Send { op, .. } if op == "wait"))
        .count();
    assert_eq!(waits, 1);
    assert_eq!(patched.keys(), direct.keys());
}

#[tokio::test]
async fn patch_up_writes_a_failed_item_cursor_move_to_the_activity_log() {
    let cancel = CancellationToken::new();
    let menu = FakeRecovery::new(FakeItemMenuOptions {
        items: vec![
            FakeItem {
                name: "恢复药".to_owned(),
                count: 2,
            },
            FakeItem {
                name: "眼药".to_owned(),
                count: 1,
            },
        ],
        members: vec![
            RecoveryMember {
                name: "角色甲".to_owned(),
                hp: 100,
                max_hp: 100,
                mp: None,
                max_mp: None,
                status: Vec::new(),
                job_name: None,
            },
            RecoveryMember {
                name: "角色乙".to_owned(),
                hp: 100,
                max_hp: 100,
                mp: None,
                max_mp: None,
                status: vec!["测试黑暗".to_owned()],
                job_name: None,
            },
        ],
        target: "角色乙".to_owned(),
        target_status: Some("测试黑暗".to_owned()),
        stuck: true,
        ..Default::default()
    });
    let mut reports: Vec<String> = Vec::new();
    let done = patch_up(
        &menu,
        None,
        Some(4),
        Some(&mut |message| reports.push(message)),
        PatchUpOptions::default(),
        &cancel,
    )
    .await
    .expect("patch_up");
    assert_eq!(done.actions().len(), 1);
    assert!(done.actions()[0].detail.contains("光标没能移到"));
    let text = reports.join("\n");
    assert!(text.contains("use_item 定位失败:目标「眼药」第 1 行"));
    assert!(text.contains("listCursor=0"));
    assert!(text.contains("道具行 1:0:恢复药×2,1:眼药×1"));
}

#[tokio::test]
async fn patch_up_uses_elixir_on_the_lowest_member_when_field_healing_is_still_critical() {
    let cancel = CancellationToken::new();
    let menu = FakeRecovery::new(FakeItemMenuOptions {
        items: vec![FakeItem {
            name: "圣灵药".to_owned(),
            count: 2,
        }],
        members: vec![RecoveryMember {
            name: "角色甲".to_owned(),
            hp: 29,
            max_hp: 271,
            mp: Some(10),
            max_mp: Some(30),
            status: Vec::new(),
            job_name: None,
        }],
        target: "角色甲".to_owned(),
        heal: Some(200),
        ..Default::default()
    });
    let healed = patch_up(&menu, None, None, None, PatchUpOptions::default(), &cancel)
        .await
        .expect("patch_up");
    assert!(
        healed
            .actions()
            .iter()
            .any(|action| action.detail.contains("圣灵药"))
    );
    assert_eq!(menu.items()[0].count, 1);
    assert!(
        menu.members()
            .iter()
            .all(|member| (member.hp as f64) / (member.max_hp as f64) >= 0.35)
    );
}

#[tokio::test]
async fn patch_up_presses_nothing_when_neither_spell_nor_item_cures() {
    let cancel = CancellationToken::new();
    let menu = FakeRecovery::new(FakeItemMenuOptions {
        items: Vec::new(),
        members: vec![RecoveryMember {
            name: "角色甲".to_owned(),
            hp: 100,
            max_hp: 100,
            mp: None,
            max_mp: None,
            status: vec!["测试黑暗".to_owned()],
            job_name: None,
        }],
        target: "角色甲".to_owned(),
        ..Default::default()
    });
    let result = patch_up(&menu, None, None, None, PatchUpOptions::default(), &cancel)
        .await
        .expect("patch_up");
    assert!(result.actions().is_empty());
    assert_eq!(result.kind(), "no-means");
    assert!(menu.keys().is_empty());
}

fn member_fixture() -> PartyMember {
    PartyMember {
        id: None,
        name: Some("角色甲".to_owned()),
        job: None,
        job_name: Some("白魔法师".to_owned()),
        lv: Some(1),
        hp: Some(100),
        max_hp: Some(100),
        mp: Some(20),
        max_mp: Some(20),
        status: Vec::new(),
        abilities: None,
    }
}

#[test]
fn heal_spells_never_fall_back_to_the_job_when_the_ability_list_was_not_read() {
    assert_eq!(heal_spells_of(&member_fixture()), Vec::<HealSpell>::new());

    let mut none_abilities = member_fixture();
    none_abilities.abilities = None;
    assert_eq!(heal_spells_of(&none_abilities), Vec::<HealSpell>::new());

    let mut empty_abilities = member_fixture();
    empty_abilities.abilities = Some(Vec::new());
    assert_eq!(heal_spells_of(&empty_abilities), Vec::<HealSpell>::new());

    let mut with_cure = member_fixture();
    with_cure.abilities = Some(vec![PartyAbility {
        name: Some("治疗".to_owned()),
        r#type: Some(1),
        mp: Some(5),
    }]);
    assert_eq!(
        heal_spells_of(&with_cure),
        vec![HealSpell {
            spell: "治疗".to_owned(),
            cost: 5,
        }]
    );

    let mut with_fire = member_fixture();
    with_fire.abilities = Some(vec![PartyAbility {
        name: Some("测试火球术".to_owned()),
        r#type: Some(1),
        mp: Some(5),
    }]);
    assert_eq!(heal_spells_of(&with_fire), Vec::<HealSpell>::new());

    let mut knight_with_cure = member_fixture();
    knight_with_cure.job_name = Some("骑士".to_owned());
    knight_with_cure.abilities = Some(vec![PartyAbility {
        name: Some("治疗".to_owned()),
        r#type: Some(1),
        mp: Some(5),
    }]);
    assert_eq!(
        heal_spells_of(&knight_with_cure),
        vec![HealSpell {
            spell: "治疗".to_owned(),
            cost: 5,
        }]
    );

    let mut knight = member_fixture();
    knight.job_name = Some("骑士".to_owned());
    assert_eq!(heal_spells_of(&knight), Vec::<HealSpell>::new());
}
