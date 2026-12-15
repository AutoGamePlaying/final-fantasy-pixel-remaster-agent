//! Unit tests ported from `test/skills/menu/menu.test.ts`.

use std::sync::Mutex;

use async_trait::async_trait;
use ffpr_io::types::{Fields, GameIO, GameIoError, Reply};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use crate::menu::{cast, change_job, leave_menu, optimize_equipment, use_item};
use crate::testing::item_menu::{FakeItem, FakeItemMenu, FakeItemMenuOptions, FakeMember};
use crate::testing::job_menu::{FakeJob, FakeJobMember, FakeJobMenu, FakeJobMenuOptions};
use crate::testing::menu_io::{FakeCall, MenuIoRecorder, key_list, reply_object};

fn party() -> Vec<FakeMember> {
    vec![
        FakeMember {
            name: "角色甲".to_owned(),
            hp: 100,
            max_hp: 100,
            mp: None,
            max_mp: None,
            status: Vec::new(),
            job_name: None,
        },
        FakeMember {
            name: "角色乙".to_owned(),
            hp: 80,
            max_hp: 100,
            mp: None,
            max_mp: None,
            status: vec!["测试黑暗".to_owned()],
            job_name: None,
        },
        FakeMember {
            name: "角色丙".to_owned(),
            hp: 70,
            max_hp: 100,
            mp: None,
            max_mp: None,
            status: vec!["测试中毒".to_owned()],
            job_name: None,
        },
    ]
}

#[tokio::test]
async fn use_item_cures_a_status_from_the_field_menu() {
    let world = FakeItemMenu::new(FakeItemMenuOptions {
        items: vec![
            FakeItem {
                name: "测试回复药".to_owned(),
                count: 3,
            },
            FakeItem {
                name: "测试解毒剂".to_owned(),
                count: 1,
            },
            FakeItem {
                name: "测试眼药".to_owned(),
                count: 2,
            },
        ],
        members: party(),
        target: "角色丙".to_owned(),
        target_status: Some("测试中毒".to_owned()),
        ..Default::default()
    });
    let cancel = CancellationToken::new();
    assert_eq!(
        use_item(&world, "测试眼药", "角色丙", None, &cancel)
            .await
            .expect("use_item"),
        "给 角色丙 用了「测试眼药」:测试中毒 治好了"
    );
    let keys = world.all_keys();
    assert_eq!(
        keys[..9],
        [
            "Tab", "Down", "Enter", "Enter", "Down", "Enter", "Down", "Down", "Enter"
        ]
    );
}

#[tokio::test]
async fn use_item_reaches_a_right_column_item_deep_in_a_two_column_list() {
    let mut items: Vec<FakeItem> = (0..11)
        .map(|index| FakeItem {
            name: format!("测试道具{}", index + 1),
            count: 1,
        })
        .collect();
    items.push(FakeItem {
        name: "测试眼药".to_owned(),
        count: 1,
    });
    let world = FakeItemMenu::new(FakeItemMenuOptions {
        items,
        members: party(),
        target: "角色丙".to_owned(),
        target_status: Some("测试中毒".to_owned()),
        ..Default::default()
    });
    let cancel = CancellationToken::new();
    assert_eq!(
        use_item(&world, "测试眼药", "角色丙", None, &cancel)
            .await
            .expect("use_item"),
        "给 角色丙 用了「测试眼药」:测试中毒 治好了"
    );
    let keys = world.all_keys();
    assert!(keys.iter().filter(|k| k.as_str() == "Down").count() >= 7);
    assert!(keys.iter().any(|k| k == "Right"));
}

#[tokio::test]
async fn use_item_infers_a_three_column_list_instead_of_hard_coding_two() {
    let mut items: Vec<FakeItem> = (0..7)
        .map(|index| FakeItem {
            name: format!("测试道具{}", index + 1),
            count: 1,
        })
        .collect();
    items[5] = FakeItem {
        name: "测试眼药".to_owned(),
        count: 1,
    };
    let world = FakeItemMenu::new(FakeItemMenuOptions {
        items,
        members: party(),
        target: "角色丙".to_owned(),
        target_status: Some("测试中毒".to_owned()),
        columns: 3,
        ..Default::default()
    });
    let cancel = CancellationToken::new();
    assert_eq!(
        use_item(&world, "测试眼药", "角色丙", None, &cancel)
            .await
            .expect("use_item"),
        "给 角色丙 用了「测试眼药」:测试中毒 治好了"
    );
}

#[tokio::test]
async fn use_item_reaches_the_last_row_of_an_odd_length_grid() {
    let mut items: Vec<FakeItem> = (0..30)
        .map(|index| FakeItem {
            name: format!("测试道具{}", index + 1),
            count: 1,
        })
        .collect();
    items.push(FakeItem {
        name: "测试眼药".to_owned(),
        count: 1,
    });
    let world = FakeItemMenu::new(FakeItemMenuOptions {
        items,
        members: party(),
        target: "角色丙".to_owned(),
        target_status: Some("测试中毒".to_owned()),
        ..Default::default()
    });
    let cancel = CancellationToken::new();
    assert_eq!(
        use_item(&world, "测试眼药", "角色丙", None, &cancel)
            .await
            .expect("use_item"),
        "给 角色丙 用了「测试眼药」:测试中毒 治好了"
    );
    assert!(
        world
            .all_keys()
            .iter()
            .filter(|k| k.as_str() == "Down")
            .count()
            >= 17
    );
}

#[tokio::test]
async fn use_item_steers_back_from_the_end_of_the_list_to_an_early_item() {
    let mut items: Vec<FakeItem> = (0..31)
        .map(|index| FakeItem {
            name: format!("测试道具{}", index + 1),
            count: 1,
        })
        .collect();
    items[1] = FakeItem {
        name: "测试眼药".to_owned(),
        count: 1,
    };
    let world = FakeItemMenu::new(FakeItemMenuOptions {
        items,
        members: party(),
        target: "角色丙".to_owned(),
        target_status: Some("测试中毒".to_owned()),
        cursor: 30,
        ..Default::default()
    });
    let cancel = CancellationToken::new();
    assert_eq!(
        use_item(&world, "测试眼药", "角色丙", None, &cancel)
            .await
            .expect("use_item"),
        "给 角色丙 用了「测试眼药」:测试中毒 治好了"
    );
    let keys = world.all_keys();
    assert!(keys.iter().filter(|k| k.as_str() == "Up").count() >= 14);
    assert!(keys.iter().any(|k| k == "Left"));
}

#[tokio::test]
async fn use_item_reports_the_stuck_item_rows_and_keys_to_the_error_log() {
    let world = FakeItemMenu::new(FakeItemMenuOptions {
        items: vec![
            FakeItem {
                name: "测试回复药".to_owned(),
                count: 2,
            },
            FakeItem {
                name: "测试解毒剂".to_owned(),
                count: 1,
            },
            FakeItem {
                name: "测试眼药".to_owned(),
                count: 1,
            },
        ],
        members: party(),
        target: "角色丙".to_owned(),
        target_status: Some("测试中毒".to_owned()),
        stuck: true,
        ..Default::default()
    });
    let cancel = CancellationToken::new();
    let mut reports: Vec<String> = Vec::new();
    let mut collector = |message: String| reports.push(message);
    let error = use_item(&world, "测试眼药", "角色丙", Some(&mut collector), &cancel)
        .await
        .expect_err("must reject");
    assert!(
        error.to_string().contains("光标没能移到「测试眼药」"),
        "unexpected error: {error}"
    );
    let text = reports.join("\n");
    assert!(
        text.contains("use_item 定位失败:目标「测试眼药」第 2 行"),
        "{text}"
    );
    assert!(text.contains("listCursor=0"), "{text}");
    assert!(text.contains("focus=无"), "{text}");
    assert!(text.contains("键=Tab→Down→Enter×2→Down×3"), "{text}");
    assert!(
        text.contains("道具行 1:0:测试回复药×2,1:测试解毒剂×1,2:测试眼药×1"),
        "{text}"
    );
}

#[tokio::test]
async fn use_item_says_the_bag_has_no_such_item_without_pressing_a_key() {
    let world = FakeItemMenu::new(FakeItemMenuOptions {
        items: vec![FakeItem {
            name: "测试回复药".to_owned(),
            count: 1,
        }],
        members: party(),
        target: "角色丙".to_owned(),
        target_status: Some("测试中毒".to_owned()),
        ..Default::default()
    });
    let cancel = CancellationToken::new();
    let error = use_item(&world, "测试眼药", "角色丙", None, &cancel)
        .await
        .expect_err("must reject");
    assert!(
        error.to_string().contains("包里没有「测试眼药」"),
        "unexpected error: {error}"
    );
    assert!(world.keys().is_empty());
}

#[tokio::test]
async fn use_item_says_the_target_is_not_in_the_party_without_pressing_a_key() {
    let world = FakeItemMenu::new(FakeItemMenuOptions {
        items: vec![FakeItem {
            name: "测试眼药".to_owned(),
            count: 1,
        }],
        members: party(),
        target: "角色丙".to_owned(),
        target_status: Some("测试中毒".to_owned()),
        ..Default::default()
    });
    let cancel = CancellationToken::new();
    let error = use_item(&world, "测试眼药", "角色丁", None, &cancel)
        .await
        .expect_err("must reject");
    assert!(
        error.to_string().contains("队伍里没有「角色丁」"),
        "unexpected error: {error}"
    );
    assert!(world.keys().is_empty());
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CastStage {
    Closed,
    Top,
    Types,
    List,
    Target,
    Done,
}

struct CastMenuState {
    stage: CastStage,
    ability_cursor: usize,
    target_cursor: usize,
    caster_mp: i64,
    patient_hp: i64,
    force_grey: bool,
}

struct FakeCastMenu {
    recorder: MenuIoRecorder,
    state: Mutex<CastMenuState>,
}

impl FakeCastMenu {
    fn new() -> Self {
        Self {
            recorder: MenuIoRecorder::new(),
            state: Mutex::new(CastMenuState {
                stage: CastStage::Closed,
                ability_cursor: 0,
                target_cursor: 0,
                caster_mp: 10,
                patient_hp: 50,
                force_grey: false,
            }),
        }
    }

    fn step(state: &mut CastMenuState, key: &str) {
        if key == "Tab" {
            state.stage = CastStage::Top;
            return;
        }
        if key == "Backspace" {
            state.stage = match state.stage {
                CastStage::Target => CastStage::List,
                CastStage::List => CastStage::Types,
                _ => CastStage::Closed,
            };
            return;
        }
        match state.stage {
            CastStage::Top if key == "Enter" => state.stage = CastStage::Types,
            CastStage::Types if key == "Enter" => state.stage = CastStage::List,
            CastStage::List => {
                if key == "Right" {
                    state.ability_cursor = 1.min(state.ability_cursor + 1);
                }
                if key == "Left" {
                    state.ability_cursor = state.ability_cursor.saturating_sub(1);
                }
                if key == "Down" {
                    state.ability_cursor = 1.min(state.ability_cursor + 2);
                }
                if key == "Up" {
                    state.ability_cursor = state.ability_cursor.saturating_sub(2);
                }
                if key == "Enter" {
                    state.stage = CastStage::Target;
                }
            }
            CastStage::Target => {
                if key == "Down" {
                    state.target_cursor = 1.min(state.target_cursor + 1);
                }
                if key == "Up" {
                    state.target_cursor = state.target_cursor.saturating_sub(1);
                }
                if key == "Enter" {
                    state.caster_mp -= 4;
                    state.patient_hp = 100.min(state.patient_hp + 50);
                    state.stage = CastStage::Done;
                }
            }
            _ => {}
        }
    }

    fn menu(state: &CastMenuState) -> Value {
        let top_commands = json!([{ "id": "Magic", "name": "魔法" }]);
        let magic_commands = json!([{ "name": "测试白魔法", "enabled": true }]);
        match state.stage {
            CastStage::Closed => json!({ "open": false }),
            CastStage::Top => json!({
                "open": true,
                "commands": top_commands,
                "cursor": 0,
            }),
            CastStage::Types => json!({
                "open": true,
                "commands": top_commands,
                "cursor": 0,
                "state": "Magic",
                "magic": {
                    "character": "角色乙",
                    "commands": magic_commands,
                    "commandCursor": 0,
                },
            }),
            CastStage::List | CastStage::Target | CastStage::Done => {
                let mut magic = serde_json::Map::new();
                magic.insert("character".to_owned(), json!("角色乙"));
                magic.insert("commands".to_owned(), magic_commands);
                magic.insert("commandCursor".to_owned(), json!(0));
                magic.insert("state".to_owned(), json!("MagicList"));
                magic.insert(
                    "abilities".to_owned(),
                    json!([
                        { "name": "<IC_WM>测试治疗术", "id": 10, "mp": 4, "usable": !state.force_grey },
                        { "name": "<IC_WM>测试闪雷术", "id": 11, "mp": 6, "usable": !state.force_grey },
                    ]),
                );
                magic.insert("contentIds".to_owned(), json!([9, 10, 11]));
                magic.insert("abilityCursor".to_owned(), json!(state.ability_cursor));
                if state.stage == CastStage::Target || state.stage == CastStage::Done {
                    magic.insert(
                        "targets".to_owned(),
                        json!([
                            { "name": "角色甲", "hp": state.patient_hp, "maxHp": 100 },
                            { "name": "角色乙", "hp": 80, "maxHp": 100 },
                        ]),
                    );
                    magic.insert("targetCursor".to_owned(), json!(state.target_cursor));
                    magic.insert("targetMode".to_owned(), json!("Single"));
                }
                json!({
                    "open": true,
                    "commands": top_commands,
                    "cursor": 0,
                    "state": "Magic",
                    "magic": Value::Object(magic),
                })
            }
        }
    }
}

#[async_trait]
impl GameIO for FakeCastMenu {
    async fn send(
        &self,
        op: &str,
        fields: Option<Fields>,
        _wait_ms: Option<u64>,
        _cancellation: &CancellationToken,
    ) -> Result<Reply, GameIoError> {
        let fields = fields.unwrap_or_default();
        self.recorder.record_send(op, &fields);
        let mut state = self.state.lock().expect("lock");
        match op {
            "leave" => {
                state.stage = CastStage::Closed;
                Ok(reply_object(
                    json!({ "ok": true, "presses": 1, "pos": { "state": "Player" } }),
                ))
            }
            "pos" => Ok(reply_object(json!({
                "pos": { "state": if state.stage == CastStage::Closed { "Player" } else { "Menu" } }
            }))),
            "keys" => {
                for key in key_list(&fields) {
                    Self::step(&mut state, &key);
                }
                Ok(reply_object(json!({ "ok": true })))
            }
            _ => Err(GameIoError::new(format!("假魔法菜单没有 op「{op}」"))),
        }
    }

    async fn query(
        &self,
        query: &str,
        fields: Option<Fields>,
        _cancellation: &CancellationToken,
    ) -> Result<Reply, GameIoError> {
        self.recorder
            .record_query(query, &fields.unwrap_or_default());
        let state = self.state.lock().expect("lock");
        match query {
            "sample" => Ok(reply_object(json!({
                "sample": {
                    "party": [
                        { "name": "角色甲", "hp": state.patient_hp, "maxHp": 100, "mp": 5 },
                        { "name": "角色乙", "hp": 80, "maxHp": 100, "mp": state.caster_mp },
                    ]
                }
            }))),
            "menu" => Ok(reply_object(json!({ "menu": Self::menu(&state) }))),
            "textinput" => Ok(reply_object(
                json!({ "textinput": { "open": false, "fields": [] } }),
            )),
            _ => Err(GameIoError::new(format!("假魔法菜单没有 query「{query}」"))),
        }
    }

    async fn run_ps(
        &self,
        _script: &str,
        _cancellation: &CancellationToken,
    ) -> Result<String, GameIoError> {
        Err(GameIoError::new("离线不可用"))
    }

    async fn sleep(&self, ms: u64, _cancellation: &CancellationToken) -> Result<(), GameIoError> {
        self.recorder.sleep(ms);
        Ok(())
    }

    fn now(&self) -> f64 {
        self.recorder.now()
    }
}

#[tokio::test]
async fn cast_walks_the_magic_types_the_slot_grid_and_the_target_list() {
    let world = FakeCastMenu::new();
    let cancel = CancellationToken::new();
    let text = cast(&world, "角色乙", "测试治疗术", Some("角色甲"), &cancel)
        .await
        .expect("cast");
    assert!(
        text.contains("HP 50→100,MP 10→6"),
        "unexpected text: {text}"
    );
}

#[tokio::test]
async fn cast_says_the_caster_is_short_of_mp_when_a_grey_spell_costs_more() {
    let world = FakeCastMenu::new();
    world.state.lock().expect("lock").caster_mp = 0;
    let cancel = CancellationToken::new();
    let error = cast(&world, "角色乙", "测试治疗术", Some("角色甲"), &cancel)
        .await
        .expect_err("must reject");
    assert!(
        error.to_string().contains("MP 0,不够放「测试治疗术」"),
        "unexpected error: {error}"
    );
}

#[tokio::test]
async fn cast_does_not_guess_battle_only_when_the_grey_spell_has_no_reason_data() {
    let world = FakeCastMenu::new();
    world.state.lock().expect("lock").force_grey = true;
    let cancel = CancellationToken::new();
    let error = cast(&world, "角色乙", "测试治疗术", Some("角色甲"), &cancel)
        .await
        .expect_err("must reject");
    assert!(
        error
            .to_string()
            .contains("菜单里「测试治疗术」是灰的,原因读不到"),
        "unexpected error: {error}"
    );
}

fn jobs() -> Vec<FakeJob> {
    vec![
        FakeJob {
            name: "测试无职".to_owned(),
            id: Some(0),
            enabled: None,
        },
        FakeJob {
            name: "测试骑士".to_owned(),
            id: Some(1),
            enabled: None,
        },
        FakeJob {
            name: "测试法师".to_owned(),
            id: Some(2),
            enabled: None,
        },
        FakeJob {
            name: "测试盗贼".to_owned(),
            id: Some(3),
            enabled: None,
        },
        FakeJob {
            name: "测试龙骑".to_owned(),
            id: Some(4),
            enabled: None,
        },
        FakeJob {
            name: "测试魔导士".to_owned(),
            id: Some(5),
            enabled: None,
        },
        FakeJob {
            name: "测试猎人".to_owned(),
            id: Some(6),
            enabled: None,
        },
        FakeJob {
            name: "测试忍者".to_owned(),
            id: Some(7),
            enabled: Some(false),
        },
    ]
}

fn job_members() -> Vec<FakeJobMember> {
    vec![
        FakeJobMember {
            name: "角色甲".to_owned(),
            job_name: "测试骑士".to_owned(),
            hp: None,
            max_hp: None,
            mp: None,
        },
        FakeJobMember {
            name: "角色乙".to_owned(),
            job_name: "测试法师".to_owned(),
            hp: None,
            max_hp: None,
            mp: None,
        },
        FakeJobMember {
            name: "角色丙".to_owned(),
            job_name: "测试盗贼".to_owned(),
            hp: None,
            max_hp: None,
            mp: None,
        },
    ]
}

fn job_menu() -> FakeJobMenu {
    FakeJobMenu::new(FakeJobMenuOptions {
        members: job_members(),
        jobs: jobs(),
        columns: 4,
        ..Default::default()
    })
}

#[tokio::test]
async fn change_job_changes_a_job_and_puts_the_strongest_equipment_back_on() {
    let world = job_menu();
    let cancel = CancellationToken::new();
    assert_eq!(
        change_job(&world, "角色甲", "测试龙骑", &cancel)
            .await
            .expect("change_job"),
        "角色甲 换成了测试龙骑,已重新装备最强"
    );
    assert_eq!(world.members()[0].job_name, "测试龙骑");
}

#[tokio::test]
async fn change_job_walks_to_a_job_on_another_row_of_the_grid() {
    let world = job_menu();
    let cancel = CancellationToken::new();
    assert_eq!(
        change_job(&world, "角色乙", "测试猎人", &cancel)
            .await
            .expect("change_job"),
        "角色乙 换成了测试猎人,已重新装备最强"
    );
    assert_eq!(world.members()[1].job_name, "测试猎人");
}

#[tokio::test]
async fn change_job_says_the_member_already_has_that_job_without_pressing_a_key() {
    let world = job_menu();
    let cancel = CancellationToken::new();
    let error = change_job(&world, "角色甲", "测试骑士", &cancel)
        .await
        .expect_err("must reject");
    assert!(
        error.to_string().contains("已经是「测试骑士」了"),
        "unexpected error: {error}"
    );
    assert!(world.keys().is_empty());
}

#[tokio::test]
async fn change_job_accepts_mage_alias_for_the_games_suffix() {
    let world = job_menu();
    let cancel = CancellationToken::new();
    assert_eq!(
        change_job(&world, "角色甲", "测试魔法师", &cancel)
            .await
            .expect("change_job"),
        "角色甲 换成了测试魔导士,已重新装备最强"
    );
    assert_eq!(world.members()[0].job_name, "测试魔导士");
}

#[tokio::test]
async fn change_job_says_a_job_is_not_unlocked_yet() {
    let world = job_menu();
    let cancel = CancellationToken::new();
    let error = change_job(&world, "角色甲", "测试忍者", &cancel)
        .await
        .expect_err("must reject");
    assert!(
        error.to_string().contains("测试忍者 还没解锁"),
        "unexpected error: {error}"
    );
    assert_eq!(world.members()[0].job_name, "测试骑士");
}

#[tokio::test]
async fn change_job_lists_the_jobs_it_can_see_when_the_name_does_not_match() {
    let world = job_menu();
    let cancel = CancellationToken::new();
    let error = change_job(&world, "角色甲", "测试洋葱", &cancel)
        .await
        .expect_err("must reject");
    assert!(
        error
            .to_string()
            .contains("没有「测试洋葱」这个职业,有:测试无职、测试骑士"),
        "unexpected error: {error}"
    );
}

#[tokio::test]
async fn optimize_equipment_reads_the_changed_slots_and_leaves_the_menu() {
    let world = job_menu();
    let cancel = CancellationToken::new();
    assert_eq!(
        optimize_equipment(&world, &cancel)
            .await
            .expect("optimize_equipment"),
        "最强装备:角色甲:测试帽→测试头盔、测试衣→测试铠甲;\
         角色乙:测试帽→测试头盔、测试衣→测试铠甲;\
         角色丙:测试帽→测试头盔、测试衣→测试铠甲"
    );
    assert_eq!(world.equipment()[0], vec!["测试头盔", "测试铠甲"]);
}

struct BlockedJobMenu {
    recorder: MenuIoRecorder,
    inner: FakeJobMenu,
}

#[async_trait]
impl GameIO for BlockedJobMenu {
    async fn send(
        &self,
        op: &str,
        fields: Option<Fields>,
        wait_ms: Option<u64>,
        cancellation: &CancellationToken,
    ) -> Result<Reply, GameIoError> {
        let fields_copy = fields.clone().unwrap_or_default();
        self.recorder.record_send(op, &fields_copy);
        if op != "leave" {
            return self.inner.send(op, fields, wait_ms, cancellation).await;
        }
        Ok(reply_object(
            json!({ "ok": false, "error": "locked", "pos": { "state": "Menu" } }),
        ))
    }

    async fn query(
        &self,
        query: &str,
        fields: Option<Fields>,
        cancellation: &CancellationToken,
    ) -> Result<Reply, GameIoError> {
        self.recorder
            .record_query(query, &fields.clone().unwrap_or_default());
        self.inner.query(query, fields, cancellation).await
    }

    async fn run_ps(
        &self,
        script: &str,
        cancellation: &CancellationToken,
    ) -> Result<String, GameIoError> {
        self.inner.run_ps(script, cancellation).await
    }

    async fn sleep(&self, ms: u64, cancellation: &CancellationToken) -> Result<(), GameIoError> {
        self.inner.sleep(ms, cancellation).await
    }

    fn now(&self) -> f64 {
        self.inner.now()
    }
}

#[tokio::test]
async fn leave_menu_reports_the_blocker_and_the_state_it_stopped_on() {
    let world = BlockedJobMenu {
        recorder: MenuIoRecorder::new(),
        inner: job_menu(),
    };
    let cancel = CancellationToken::new();
    assert_eq!(
        leave_menu(&world, &cancel).await.expect("leave_menu"),
        "没能退出:locked(状态 Menu)"
    );
    let calls = world.recorder.calls();
    assert!(matches!(
        calls.last(),
        Some(FakeCall::Send { op, .. }) if op == "leave"
    ));
}

#[tokio::test]
async fn leave_menu_sends_the_pilots_leave_op_instead_of_pressing_its_own_keys() {
    let world = job_menu();
    let cancel = CancellationToken::new();
    // Open the menu first: Tab puts the fake into the top command row.
    let mut fields = serde_json::Map::new();
    fields.insert("keys".to_owned(), json!(["Tab"]));
    world
        .send("keys", Some(fields), None, &cancel)
        .await
        .expect("send Tab");
    assert_eq!(
        leave_menu(&world, &cancel).await.expect("leave_menu"),
        "已回到地图(按了 1 次返回)"
    );
    let calls = world.calls();
    match calls.last() {
        Some(FakeCall::Send { op, .. }) => assert_eq!(op, "leave"),
        _ => panic!("leave_menu did not send leave op"),
    }
    assert_eq!(world.keys(), vec![vec!["Tab"]]);
}
