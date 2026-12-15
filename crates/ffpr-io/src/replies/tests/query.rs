//! Ported from `test/io/replies/query.test.ts`.

use std::collections::BTreeMap;

use serde_json::json;

use crate::replies::achievements::{AchievementJob, AchievementTreasure, parse_achievements};
use crate::replies::battlemenu::{
    BattleAbility, BattleCommand, BattleMenuItem, BattleTarget, parse_battle_menu,
};
use crate::replies::bestiary::{BestiaryEntry, parse_bestiary};
use crate::replies::bluemagic::{BlueMagicAll, BlueMagicLearned, parse_blue_magic};
use crate::replies::config::{BattleMode, parse_config};
use crate::replies::encounters::{
    EncounterMonster, EncounterParty, EncounterScope, EncounterVehicle, parse_encounters,
};
use crate::replies::entities::parse_entities;
use crate::replies::gameover::{GameoverAutosave, GameoverPrompt, parse_gameover};
use crate::replies::items::{ItemRow, Items, parse_items};
use crate::replies::menu::{ItemWindowRow, MenuCommand, parse_menu};
use crate::replies::monsters::{MonsterAttribute, parse_monsters};
use crate::replies::sample::{ChoiceWindow, PartyAbility, SampleSection, parse_sample};
use crate::replies::saveui::parse_save_ui;
use crate::replies::scenarioflags::parse_scenario_flags;
use crate::replies::shop::{ShopPartyRow, ShopProduct, ShopRow, ShopTrade, parse_shop};
use crate::replies::textinput::{TextInput, TextInputField, parse_text_input};
use crate::replies::timer::GameTimer;
use crate::replies::treasureflags::parse_treasure_flags;
use crate::replies::vehicles::{Vehicle, parse_vehicles};

use super::{fixture_full, fixture_missing, load_fixture};

#[test]
fn sample_keeps_the_scene_user_party_dialog_choice_battle_and_timer() {
    let fixture = load_fixture("query.json");
    let sample = parse_sample(fixture_full(&fixture, "sample")).expect("sample");
    let scene = sample.scene.expect("scene");
    assert_eq!(scene.name.as_deref(), Some("测试场景"));
    assert_eq!(scene.state.as_deref(), Some("Player"));
    let user = sample.user.expect("user");
    assert_eq!(user.map_id, Some(101));
    assert_eq!(user.area_id, Some(7));
    assert_eq!(user.area.as_deref(), Some("MSG_MAP_NAME_TEST"));
    assert_eq!(user.area_text.as_deref(), Some("测试村"));
    assert_eq!(user.gil, Some(1234));
    assert_eq!(user.saves, Some(4));
    assert_eq!(sample.party.len(), 2);
    let first = &sample.party[0];
    assert_eq!(first.name.as_deref(), Some("角色甲"));
    assert_eq!(first.hp, Some(80));
    assert_eq!(first.status, vec!["毒"]);
    assert_eq!(
        first.abilities,
        Some(vec![PartyAbility {
            name: Some("测试魔法".to_owned()),
            r#type: Some(1),
            mp: Some(4),
        }])
    );
    let field = sample.field.expect("field");
    assert_eq!(field.cell, Some([12, 8]));
    assert_eq!(field.move_state.as_deref(), Some("Walk"));
    let dialog = sample.dialog.expect("dialog");
    assert_eq!(dialog.speaker.as_deref(), Some("角色乙"));
    assert_eq!(dialog.lines, vec!["测试台词一", "测试台词二"]);
    let choice = sample.choice.expect("choice");
    assert_eq!(
        choice.select,
        Some(ChoiceWindow {
            open: true,
            options: vec!["是".to_owned(), "否".to_owned()],
            labels: vec!["是".to_owned(), "否".to_owned()],
            cursor: Some(0),
        })
    );
    let battle = sample.battle.expect("battle");
    assert!(battle.active);
    assert_eq!(battle.atb.as_deref(), Some("wait"));
    let enemy = &battle.enemies.expect("enemies")[0];
    assert_eq!(enemy.name.as_deref(), Some("木桩怪"));
    assert_eq!(enemy.book, Some(12));
    let player = &battle.players.expect("players")[0];
    assert_eq!(player.name.as_deref(), Some("角色甲"));
    assert_eq!(
        sample.timer,
        Some(GameTimer {
            active: true,
            seconds: Some(71.5),
            paused: Some(true),
        })
    );
    assert!(!sample.gameover.expect("gameover").open);
}

#[test]
fn sample_missing_sections_are_null_or_empty() {
    let fixture = load_fixture("query.json");
    let sample = parse_sample(fixture_missing(&fixture, "sample")).expect("missing sample");
    assert_eq!(sample.scene, None);
    assert_eq!(sample.user, None);
    assert_eq!(sample.field, None);
    assert_eq!(sample.dialog, None);
    assert_eq!(sample.choice, None);
    assert_eq!(sample.battle, None);
    assert_eq!(sample.timer, None);
    assert_eq!(sample.gameover, None);
    assert!(sample.party.is_empty());
}

#[test]
fn sample_user_area_is_a_message_key_never_a_numeric_area_id() {
    let sample = parse_sample(&json!({
        "ok": true,
        "sample": { "user": { "areaId": 17, "area": "MSG_MAP_NAME_18" } },
    }))
    .expect("sample with area key");
    let user = sample.user.expect("user");
    assert_eq!(user.area_id, Some(17));
    assert_eq!(user.area.as_deref(), Some("MSG_MAP_NAME_18"));
    assert_eq!(
        parse_sample(&json!({ "ok": true, "sample": { "user": { "area": null } } }))
            .expect("null area")
            .user
            .expect("user")
            .area,
        None
    );
    assert_eq!(
        parse_sample(&json!({ "ok": true, "sample": { "user": { "area": 17 } } }))
            .expect_err("numeric area should fail")
            .message(),
        "查快照失败:sample.user.area 不是字符串"
    );
}

#[test]
fn sample_party_abilities_is_null_when_the_bridge_did_not_send_the_list() {
    let sample = parse_sample(&json!({
        "ok": true,
        "sample": { "party": [{ "name": "角色甲", "jobName": "测试职业" }] },
    }))
    .expect("party without abilities");
    assert_eq!(sample.party[0].abilities, None);

    let empty = parse_sample(&json!({
        "ok": true,
        "sample": { "party": [{ "name": "角色甲", "abilities": [] }] },
    }))
    .expect("party with empty abilities");
    assert_eq!(empty.party[0].abilities, Some(Vec::new()));
}

#[test]
fn items_keep_normal_and_important_counts() {
    let fixture = load_fixture("query.json");
    let items = parse_items(fixture_full(&fixture, "items")).expect("items");
    assert_eq!(
        items.normal,
        vec![
            ItemRow {
                name: Some("测试药".to_owned()),
                count: Some(3),
            },
            ItemRow {
                name: Some("测试剑".to_owned()),
                count: Some(1),
            },
        ]
    );
    assert_eq!(
        items.important,
        vec![ItemRow {
            name: Some("测试钥".to_owned()),
            count: Some(1),
        }]
    );
    assert_eq!(
        parse_items(fixture_missing(&fixture, "items")).expect("missing items"),
        Items {
            normal: Vec::new(),
            important: Vec::new(),
        }
    );
}

#[test]
fn battlemenu_keeps_the_command_ability_item_and_target_windows() {
    let fixture = load_fixture("query.json");
    let menu = parse_battle_menu(fixture_full(&fixture, "battlemenu")).expect("battlemenu");
    assert!(menu.battle);
    assert_eq!(menu.menu_state.as_deref(), Some("CommandSelecting"));
    assert_eq!(menu.actor.as_deref(), Some("角色甲"));
    assert_eq!(
        menu.commands[0],
        BattleCommand {
            name: Some("攻击".to_owned()),
            id: Some(1),
            enabled: true,
        }
    );
    assert!(!menu.commands[1].enabled);
    assert_eq!(
        menu.target,
        Some(BattleTarget {
            state: Some("Enemys".to_owned()),
            cursor: Some(1),
        })
    );
    assert_eq!(menu.item_state.as_deref(), Some("UseSelect"));
    assert_eq!(
        menu.items[0],
        BattleMenuItem {
            id: Some(77),
            name: Some("测试药".to_owned()),
            count: Some(3),
        }
    );
    assert_eq!(
        menu.abilities[0],
        BattleAbility {
            name: Some("测试魔法".to_owned()),
            id: Some(301),
            mp: Some(4),
        }
    );
    assert_eq!(menu.ability.as_deref(), Some("测试魔法"));
    assert!(menu.shown[0].focus);
    assert_eq!(
        menu.players.as_ref().expect("players")[0].name.as_deref(),
        Some("角色甲")
    );
    assert_eq!(menu.enemies.as_ref().expect("enemies")[0].book, Some(12));
    assert_eq!(menu.not_escape, Some(false));
    assert_eq!(menu.boss, Some(false));

    let empty =
        parse_battle_menu(fixture_missing(&fixture, "battlemenu")).expect("missing battlemenu");
    assert!(!empty.battle);
    assert!(empty.commands.is_empty());
}

#[test]
fn encounters_keep_the_current_set_regions_and_whole_map_union() {
    let fixture = load_fixture("query.json");
    let table = parse_encounters(fixture_full(&fixture, "encounters")).expect("encounters");
    assert_eq!(table.monster_set, Some(3));
    assert_eq!(
        table.parties,
        vec![EncounterParty {
            id: Some(21),
            rate: 250,
            not_escape: false,
            monsters: vec![EncounterMonster {
                name: Some("木桩怪".to_owned()),
                book: Some(12),
            }],
        }]
    );
    let region = table.region.expect("region");
    assert_eq!(region.grid, Some(5));
    assert!(region.current);
    assert_eq!(
        region.parties[0].monsters,
        vec![EncounterMonster {
            name: Some("测试鸟".to_owned()),
            book: Some(13),
        }]
    );
    assert_eq!(table.regions.len(), 1);
    assert_eq!(table.enabled, Some(true));
    assert_eq!(
        table.vehicle,
        Some(EncounterVehicle {
            id: Some(4),
            encounter: Some(false),
        })
    );
    let map = table.map.expect("map");
    assert_eq!(map.scope, Some(EncounterScope::Area));
    assert_eq!(map.grids, vec![5]);
    assert_eq!(map.set_ids, vec![8, 9]);
    assert_eq!(map.error, None);

    let empty =
        parse_encounters(fixture_missing(&fixture, "encounters")).expect("missing encounters");
    assert!(empty.parties.is_empty());
    assert_eq!(empty.map, None);
}

#[test]
fn bestiary_keeps_the_row_ids_and_display_group() {
    let fixture = load_fixture("query.json");
    let rows = parse_bestiary(fixture_full(&fixture, "bestiary")).expect("bestiary");
    assert_eq!(rows.len(), 1);
    assert_eq!(
        rows[0],
        BestiaryEntry {
            id: Some(3),
            monster: Some(201),
            name: Some("木桩怪".to_owned()),
            scenario: Some(1),
            display: Some(1),
            habitat: Some(7),
            group: Some(12),
            group_type: Some(1),
        }
    );
    assert!(
        parse_bestiary(fixture_missing(&fixture, "bestiary"))
            .expect("missing bestiary")
            .is_empty()
    );
}

#[test]
fn achievements_keep_defs_account_save_and_bestiary_progress() {
    let fixture = load_fixture("query.json");
    let data = parse_achievements(fixture_full(&fixture, "achievements")).expect("achievements");
    let definition = &data.defs.as_ref().expect("defs")[0];
    assert_eq!(definition.api.as_deref(), Some("test_api_10"));
    let account = &data.account.as_ref().expect("account")[0];
    assert_eq!(account.current, Some(4));
    let save = data.save.as_ref().expect("save");
    assert_eq!(save.play_time, Some(3600.0));
    assert_eq!(save.save_count, Some(4));
    assert_eq!(save.total_gil, Some(5678));
    assert_eq!(
        save.treasure,
        Some(vec![AchievementTreasure {
            area: Some(7),
            name: Some("测试村".to_owned()),
            r#type: Some(1),
            total: Some(2),
            open: Some(1),
        }])
    );
    let member = &save.members.as_ref().expect("members")[0];
    assert_eq!(
        member.jobs,
        vec![AchievementJob {
            id: Some(1),
            level: Some(12),
            mastered: Some(false),
        }]
    );
    assert_eq!(
        save.flags,
        Some(BTreeMap::from([(
            "5".to_owned(),
            vec![Some(1), Some(0), None, Some(0)],
        )]))
    );
    let bestiary = data.bestiary.as_ref().expect("bestiary");
    assert_eq!(bestiary.entries[0].number, Some(12));
    assert_eq!(
        bestiary.areas,
        BTreeMap::from([("7".to_owned(), Some("测试村".to_owned()))])
    );

    let empty = parse_achievements(fixture_missing(&fixture, "achievements"))
        .expect("missing achievements");
    assert_eq!(empty.defs, None);
    assert_eq!(empty.save, None);
    assert_eq!(empty.treasure, None);
    assert_eq!(empty.bestiary, None);
}

#[test]
fn treasureflags_turn_flag_keys_into_numbers_and_keep_null_flags() {
    let fixture = load_fixture("query.json");
    let flags =
        parse_treasure_flags(fixture_full(&fixture, "treasureflags")).expect("treasureflags");
    assert!(flags.ready);
    assert_eq!(flags.total, 3);
    assert_eq!(flags.flags.get(&12), Some(&Some(true)));
    assert_eq!(flags.flags.get(&13), Some(&Some(false)));
    assert_eq!(flags.flags.get(&14), Some(&None));
    // 11-24 live: a successful reply has no `ready`; only an unready one writes `{ready:false}`.
    assert!(
        !parse_treasure_flags(&json!({ "ok": true, "treasureflags": { "ready": false } }))
            .expect("not ready")
            .ready
    );

    let empty = parse_treasure_flags(fixture_missing(&fixture, "treasureflags"))
        .expect("missing treasureflags");
    assert!(!empty.ready);
    assert!(empty.flags.is_empty());
    assert_eq!(empty.total, 0);
}

#[test]
fn scenarioflags_keeps_the_0_1_table_banks_and_calc_variables() {
    let fixture = load_fixture("query.json");
    let scenario =
        parse_scenario_flags(fixture_full(&fixture, "scenarioflags")).expect("scenarioflags");
    assert!(scenario.ready);
    assert_eq!(scenario.total, 3);
    assert_eq!(scenario.variable_total, 2);
    assert_eq!(scenario.flags.get("ScenarioFlag1[0]"), Some(&1));
    assert_eq!(scenario.flags.get("ScenarioFlag1[1]"), Some(&0));
    assert_eq!(scenario.flags.get("ScenarioFlag4[233]"), Some(&1));
    assert_eq!(
        scenario.banks,
        BTreeMap::from([
            ("ScenarioFlag1".to_owned(), vec![0]),
            ("ScenarioFlag2".to_owned(), Vec::new()),
            ("ScenarioFlag3".to_owned(), Vec::new()),
            ("ScenarioFlag4".to_owned(), vec![233]),
        ])
    );
    assert_eq!(scenario.variables.get("ScenarioVariable[0]"), Some(&3));
    assert_eq!(scenario.variables.get("AreaLocalVariable[2]"), Some(&5));

    let empty = parse_scenario_flags(fixture_missing(&fixture, "scenarioflags"))
        .expect("missing scenarioflags");
    assert!(!empty.ready);
    assert!(empty.flags.is_empty());
    assert!(empty.banks.is_empty());
    assert!(empty.variables.is_empty());
    assert_eq!(empty.total, 0);
    assert_eq!(empty.variable_total, 0);
    assert_eq!(
        parse_scenario_flags(&json!({ "ok": false, "error": "未知的 op:scenarioflags" }))
            .expect_err("unknown op")
            .message(),
        "查剧情旗标失败:未知的 op:scenarioflags"
    );
}

#[test]
fn vehicles_keep_the_parked_map_cell_and_riding_state() {
    let fixture = load_fixture("query.json");
    let vehicles = parse_vehicles(fixture_full(&fixture, "vehicles")).expect("vehicles");
    assert!(vehicles.ready);
    assert_eq!(vehicles.list.len(), 2);
    assert_eq!(
        vehicles.list[0],
        Vehicle {
            id: Some(4),
            r#type: Some(2),
            type_name: Some("Ship".to_owned()),
            map: Some(1),
            cell: Some([150, 89]),
            layer: Some(0),
            direction: Some(2),
            enabled: Some(true),
            riding: Some(false),
        }
    );
    assert_eq!(vehicles.list[1].type_name.as_deref(), Some("YellowChocobo"));

    let empty = parse_vehicles(fixture_missing(&fixture, "vehicles")).expect("missing vehicles");
    assert!(!empty.ready);
    assert!(empty.list.is_empty());
}

#[test]
fn bluemagic_keeps_learned_and_all_with_learned_null_when_unreadable() {
    let fixture = load_fixture("query.json");
    let magic = parse_blue_magic(fixture_full(&fixture, "bluemagic")).expect("bluemagic");
    assert_eq!(
        magic.learned,
        Some(vec![BlueMagicLearned {
            id: Some(392),
            name: Some("测试青魔法".to_owned()),
        }])
    );
    assert_eq!(
        magic.all,
        vec![BlueMagicAll {
            id: Some(392),
            name: Some("测试青魔法".to_owned()),
            learned_by: Some("怪物施放".to_owned()),
        }]
    );

    let empty =
        parse_blue_magic(fixture_missing(&fixture, "bluemagic")).expect("missing bluemagic");
    assert_eq!(empty.learned, None);
    assert!(empty.all.is_empty());
}

#[test]
fn menu_keeps_command_item_magic_equipment_and_job_windows() {
    let fixture = load_fixture("query.json");
    let menu = parse_menu(fixture_full(&fixture, "menu")).expect("menu");
    assert!(menu.open);
    assert_eq!(menu.state.as_deref(), Some("Command"));
    assert_eq!(
        menu.commands[0],
        MenuCommand {
            id: Some("Item".to_owned()),
            name: Some("道具".to_owned()),
            enabled: true,
        }
    );
    assert_eq!(menu.party_cursor, Some(1));
    let item = menu.item.expect("item");
    assert_eq!(item.selected.as_deref(), Some("测试药"));
    assert_eq!(
        item.rows,
        vec![ItemWindowRow {
            name: Some("测试药".to_owned()),
            count: Some(3),
        }]
    );
    assert_eq!(item.target_mode.as_deref(), Some("Single"));
    let magic = menu.magic.expect("magic");
    assert_eq!(magic.character.as_deref(), Some("角色甲"));
    assert_eq!(magic.ability_index, Some(2));
    assert_eq!(magic.ability_cursor, Some(0));
    assert_eq!(magic.slot_ids, vec![Some(300), Some(301), None]);
    assert_eq!(magic.selected_id, Some(301));
    let equipment = menu.equipment.expect("equipment");
    assert_eq!(equipment.slots[0].item.as_deref(), Some("测试剑"));
    let job = menu.job.expect("job");
    assert_eq!(job.grid_cursor.col, Some(1));
    assert_eq!(job.jobs[0].name.as_deref(), Some("测试职业"));
    let popup = job.popup.expect("popup");
    assert!(popup.open);
    assert_eq!(popup.commands[0].name.as_deref(), Some("是"));

    let empty = parse_menu(fixture_missing(&fixture, "menu")).expect("missing menu");
    assert!(!empty.open);
    assert_eq!(empty.item, None);
}

#[test]
fn saveui_keeps_the_display_order_slot_ids_and_the_current_slot() {
    let fixture = load_fixture("query.json");
    let ui = parse_save_ui(fixture_full(&fixture, "saveui")).expect("saveui");
    assert!(ui.open);
    assert_eq!(ui.current, Some(20));
    assert_eq!(ui.cursor, Some(2));
    assert_eq!(ui.slots, vec![21, 22, 1, 2, 20]);

    let empty = parse_save_ui(fixture_missing(&fixture, "saveui")).expect("missing saveui");
    assert!(!empty.open);
    assert!(empty.slots.is_empty());
}

#[test]
fn shop_keeps_products_equip_marks_drawn_rows_and_the_trade_window() {
    let fixture = load_fixture("query.json");
    let shop = parse_shop(fixture_full(&fixture, "shop")).expect("shop");
    assert!(shop.open);
    assert_eq!(shop.state.as_deref(), Some("SelectProduct"));
    assert_eq!(shop.commands, vec!["Buy", "Sell"]);
    assert_eq!(
        shop.products[0],
        ShopProduct {
            name: Some("测试剑".to_owned()),
            id: Some(88),
            buy: Some(500),
            r#type: Some("Weapon".to_owned()),
        }
    );
    assert_eq!(shop.list_cursor, Some(0));
    assert_eq!(
        shop.party[0],
        ShopPartyRow {
            name: Some("角色甲".to_owned()),
            can_equip: true,
            up: true,
            down: false,
            equipped: false,
        }
    );
    let rows = shop.rows.expect("rows");
    assert_eq!(
        rows[0],
        ShopRow {
            name: Some("测试剑".to_owned()),
            price: Some("500".to_owned()),
            have: Some("1".to_owned()),
            can_select: true,
            focus: true,
        }
    );
    assert_eq!(shop.cursor, Some(0));
    assert_eq!(
        shop.trade,
        Some(ShopTrade {
            count: Some(2),
            max: Some(9),
            price: Some(1000),
        })
    );
    assert!(
        !parse_shop(fixture_missing(&fixture, "shop"))
            .expect("missing shop")
            .open
    );
    assert_eq!(
        parse_shop(&json!({ "ok": true, "shop": { "open": true } }))
            .expect("shop without rows")
            .rows,
        None
    );
    assert_eq!(
        parse_shop(&json!({ "ok": true, "shop": { "rows": [] } }))
            .expect("shop with empty rows")
            .rows,
        Some(Vec::new())
    );
}

#[test]
fn textinput_keeps_every_field_and_which_one_is_focused() {
    let fixture = load_fixture("query.json");
    let input = parse_text_input(fixture_full(&fixture, "textinput")).expect("textinput");
    assert!(input.open);
    assert_eq!(
        input.fields,
        vec![TextInputField {
            name: Some("测试输入框".to_owned()),
            text: Some("角色甲".to_owned()),
            focused: true,
        }]
    );
    assert_eq!(
        parse_text_input(fixture_missing(&fixture, "textinput")).expect("missing textinput"),
        TextInput {
            open: false,
            fields: Vec::new(),
        }
    );
}

#[test]
fn gameover_keeps_the_prompt_cursor_and_autosave_row() {
    let fixture = load_fixture("query.json");
    let gameover = parse_gameover(fixture_full(&fixture, "gameover")).expect("gameover");
    assert!(gameover.open);
    assert_eq!(gameover.prompt, Some(GameoverPrompt::Continue));
    assert_eq!(gameover.cursor, Some(0));
    assert_eq!(
        gameover.autosave,
        Some(GameoverAutosave {
            map: Some("测试村 1 层".to_owned()),
            label: Some("自动保存".to_owned()),
            time: Some("2026/11/22 1:00".to_owned()),
        })
    );

    let empty = parse_gameover(fixture_missing(&fixture, "gameover")).expect("missing gameover");
    assert!(!empty.open);
    assert_eq!(empty.prompt, None);
}

#[test]
fn config_keeps_the_raw_indices_mapped_atb_mode_and_current_auto_switch() {
    let fixture = load_fixture("query.json");
    let config = parse_config(fixture_full(&fixture, "config"))
        .expect("config")
        .expect("config present");
    assert_eq!(config.battle_mode_index, Some(0));
    assert_eq!(config.battle_mode, Some(BattleMode::Wait));
    assert_eq!(config.battle_speed_index, Some(2));
    assert_eq!(config.is_auto_dash, Some(1));
    assert_eq!(config.battle_mode_button_name.as_deref(), Some("right"));
    assert_eq!(config.battle_auto, None);

    let empty = parse_config(fixture_missing(&fixture, "config"))
        .expect("missing config")
        .expect("empty config object");
    assert_eq!(empty.battle_mode, None);
}

#[test]
fn monsters_keep_stats_resistances_drops_and_steals() {
    let fixture = load_fixture("query.json");
    let monsters = parse_monsters(fixture_full(&fixture, "monsters")).expect("monsters");
    assert_eq!(monsters.len(), 1);
    let monster = &monsters[0];
    assert_eq!(monster.number, Some(12));
    assert_eq!(monster.monster, Some(201));
    assert_eq!(monster.hp, Some(40));
    assert_eq!(monster.boss, Some(false));
    assert_eq!(
        monster.attributes,
        Some(vec![MonsterAttribute {
            id: Some(2),
            name: Some("对冰属性抵抗力低".to_owned()),
            r#type: Some(1),
        }])
    );
    assert_eq!(monster.conditions, Some(vec!["毒".to_owned()]));
    assert_eq!(monster.drops, Some(vec!["测试药".to_owned()]));
    assert_eq!(monster.steals, Some(vec!["测试剑".to_owned()]));
    assert!(
        parse_monsters(fixture_missing(&fixture, "monsters"))
            .expect("missing monsters")
            .is_empty()
    );
}

#[test]
fn query_failure_is_thrown_with_the_bridges_reason() {
    assert_eq!(
        parse_sample(&json!({ "ok": false, "error": "桥插件忙" }))
            .expect_err("query error")
            .message(),
        "查快照失败:桥插件忙"
    );
}

#[test]
fn wrong_query_field_type_names_the_call_and_the_field() {
    assert_eq!(
        parse_sample(&json!({ "ok": true, "sample": { "party": "x" } }))
            .expect_err("sample.party")
            .message(),
        "查快照失败:sample.party 不是数组"
    );
    assert_eq!(
        parse_items(&json!({ "ok": true, "items": { "normal": "x" } }))
            .expect_err("items.normal")
            .message(),
        "查道具失败:items.normal 不是数组"
    );
    assert_eq!(
        parse_battle_menu(&json!({ "ok": true, "battlemenu": { "commands": "x" } }))
            .expect_err("battlemenu.commands")
            .message(),
        "查战斗菜单失败:battlemenu.commands 不是数组"
    );
    assert_eq!(
        parse_encounters(&json!({ "ok": true, "encounters": { "parties": "x" } }))
            .expect_err("encounters.parties")
            .message(),
        "查遇敌失败:encounters.parties 不是数组"
    );
    assert_eq!(
        parse_bestiary(&json!({ "ok": true, "bestiary": "x" }))
            .expect_err("bestiary")
            .message(),
        "查图鉴失败:bestiary 不是数组"
    );
    assert_eq!(
        parse_achievements(&json!({ "ok": true, "achievements": { "defs": "x" } }))
            .expect_err("achievements.defs")
            .message(),
        "查成就失败:achievements.defs 不是数组"
    );
    assert_eq!(
        parse_treasure_flags(&json!({ "ok": true, "treasureflags": { "flags": "x" } }))
            .expect_err("treasureflags.flags")
            .message(),
        "查宝箱旗标失败:treasureflags.flags 不是对象"
    );
    assert_eq!(
        parse_scenario_flags(&json!({
            "ok": true,
            "scenarioflags": { "flags": { "ScenarioFlag1[0]": "x" } },
        }))
        .expect_err("scenarioflags.flags")
        .message(),
        "查剧情旗标失败:scenarioflags.flags[ScenarioFlag1[0]] 不是数字或布尔值"
    );
    assert_eq!(
        parse_scenario_flags(&json!({
            "ok": true,
            "scenarioflags": { "banks": { "ScenarioFlag1": ["0"] } },
        }))
        .expect_err("scenarioflags.banks")
        .message(),
        "查剧情旗标失败:scenarioflags.banks[ScenarioFlag1][0] 不是整数"
    );
    assert_eq!(
        parse_vehicles(&json!({ "ok": true, "vehicles": { "list": "x" } }))
            .expect_err("vehicles.list")
            .message(),
        "查交通工具失败:vehicles.list 不是数组"
    );
    assert_eq!(
        parse_blue_magic(&json!({ "ok": true, "bluemagic": { "all": "x" } }))
            .expect_err("bluemagic.all")
            .message(),
        "查青魔法失败:bluemagic.all 不是数组"
    );
    assert_eq!(
        parse_menu(&json!({ "ok": true, "menu": { "commands": "x" } }))
            .expect_err("menu.commands")
            .message(),
        "查菜单失败:menu.commands 不是数组"
    );
    assert_eq!(
        parse_save_ui(&json!({ "ok": true, "saveui": { "slots": "x" } }))
            .expect_err("saveui.slots")
            .message(),
        "查存档列表失败:saveui.slots 不是数组"
    );
    assert_eq!(
        parse_shop(&json!({ "ok": true, "shop": { "rows": "x" } }))
            .expect_err("shop.rows")
            .message(),
        "查商店失败:shop.rows 不是数组"
    );
    assert_eq!(
        parse_text_input(&json!({ "ok": true, "textinput": { "fields": "x" } }))
            .expect_err("textinput.fields")
            .message(),
        "查输入框失败:textinput.fields 不是数组"
    );
    assert_eq!(
        parse_gameover(&json!({ "ok": true, "gameover": { "cursor": {} } }))
            .expect_err("gameover.cursor")
            .message(),
        "查游戏结束失败:gameover.cursor 不是数字"
    );
    assert_eq!(
        parse_config(&json!({ "ok": true, "config": { "battleModeIndex": {} } }))
            .expect_err("config.battleModeIndex")
            .message(),
        "查设置失败:config.battleModeIndex 不是数字"
    );
    assert_eq!(
        parse_monsters(&json!({ "ok": true, "monsters": "x" }))
            .expect_err("monsters")
            .message(),
        "查怪物失败:monsters 不是数组"
    );
}

#[test]
fn sample_keeps_null_abilities_section_errors_and_a_party_that_failed_to_read() {
    let explicit_null = parse_sample(&json!({
        "ok": true,
        "sample": { "party": [{ "name": "角色甲", "abilities": null }] },
    }))
    .expect("explicit null abilities");
    assert_eq!(explicit_null.party[0].abilities, None);

    let failed = parse_sample(&json!({
        "ok": true,
        "sample": {
            "battle": { "error": "读不到战斗" },
            "party": { "error": "读不到队伍" },
            "scene": { "error": "读不到场景" },
        },
    }))
    .expect("failed sections");
    assert_eq!(failed.battle, None);
    assert!(failed.party.is_empty());
    assert_eq!(failed.scene, None);
    assert_eq!(
        failed.errors,
        BTreeMap::from([
            (SampleSection::Battle, "读不到战斗".to_owned()),
            (SampleSection::Party, "读不到队伍".to_owned()),
            (SampleSection::Scene, "读不到场景".to_owned()),
        ])
    );
}

#[test]
fn battle_arrays_keep_null_unreadable_apart_from_empty_no_rows() {
    let sample = parse_sample(&json!({
        "ok": true,
        "sample": { "battle": { "players": null, "enemies": [] } },
    }))
    .expect("sample battle");
    let battle = sample.battle.expect("battle");
    assert_eq!(battle.players, None);
    assert_eq!(battle.enemies, Some(Vec::new()));

    let menu = parse_battle_menu(&json!({
        "battlemenu": { "battle": true, "players": null, "enemies": [] },
    }))
    .expect("battlemenu");
    assert_eq!(menu.players, None);
    assert_eq!(menu.enemies, Some(Vec::new()));
    assert_eq!(menu.not_escape, None);
    assert_eq!(menu.boss, None);
}

#[test]
fn achievements_keep_a_failed_master_the_top_level_treasure_and_null_rows() {
    let data = parse_achievements(&json!({
        "ok": true,
        "achievements": {
            "defs": null,
            "account": [null, { "api": "test_api_10", "current": 1 }],
            "save": { "releasedJobs": [1, null, 2] },
            "treasure": [{ "area": 7, "name": "测试村", "type": 1, "total": 4, "open": null }],
        },
    }))
    .expect("achievements with null holes");
    assert_eq!(data.defs, None);
    assert_eq!(data.account.as_ref().map(Vec::len), Some(1));
    assert_eq!(
        data.save
            .as_ref()
            .and_then(|save| save.released_jobs.as_ref()),
        Some(&vec![1, 2])
    );
    assert_eq!(
        data.treasure,
        Some(vec![AchievementTreasure {
            area: Some(7),
            name: Some("测试村".to_owned()),
            r#type: Some(1),
            total: Some(4),
            open: None,
        }])
    );

    let null_defs = parse_achievements(&json!({
        "ok": true,
        "achievements": { "defs": [null] },
    }))
    .expect("defs with only null hole");
    assert_eq!(null_defs.defs, Some(Vec::new()));
}

#[test]
fn saveui_and_job_targets_skip_the_bridges_legal_null_rows() {
    let saveui = parse_save_ui(&json!({
        "ok": true,
        "saveui": { "open": true, "slots": [21, null, 20], "cursor": 2 },
    }))
    .expect("saveui with null slot");
    assert_eq!(saveui.slots, vec![21, 20]);

    let menu = parse_menu(&json!({
        "ok": true,
        "menu": { "job": { "targets": ["角色甲", null, "角色乙"] } },
    }))
    .expect("menu with null job target");
    assert_eq!(menu.job.expect("job").targets, vec!["角色甲", "角色乙"]);
}

#[test]
fn monsters_keep_unreadable_attributes_conditions_drops_and_steals_as_null() {
    let monsters = parse_monsters(&json!({
        "ok": true,
        "monsters": [{
            "number": 1,
            "attributes": null,
            "conditions": null,
            "drops": null,
            "steals": null,
        }],
    }))
    .expect("monsters with null lists");
    let monster = &monsters[0];
    assert_eq!(monster.attributes, None);
    assert_eq!(monster.conditions, None);
    assert_eq!(monster.drops, None);
    assert_eq!(monster.steals, None);

    let empty = parse_monsters(&json!({
        "ok": true,
        "monsters": [{
            "number": 1,
            "attributes": [],
            "conditions": [],
            "drops": [],
            "steals": [],
        }],
    }))
    .expect("monsters with empty lists");
    let monster = &empty[0];
    assert_eq!(monster.attributes, Some(Vec::new()));
    assert_eq!(monster.conditions, Some(Vec::new()));
    assert_eq!(monster.drops, Some(Vec::new()));
    assert_eq!(monster.steals, Some(Vec::new()));
}

#[test]
fn gameover_keeps_the_popup_state_that_prompt_cannot_name() {
    let gameover = parse_gameover(&json!({
        "ok": true,
        "gameover": { "open": true, "prompt": null, "state": "CommandSelect", "cursor": 0 },
    }))
    .expect("gameover with unnamed prompt");
    assert!(gameover.open);
    assert_eq!(gameover.prompt, None);
    assert_eq!(gameover.state.as_deref(), Some("CommandSelect"));
    assert_eq!(gameover.cursor, Some(0));
}

#[test]
fn entities_keep_an_unreadable_active_flag_and_hidden_flag_as_null() {
    let entities = parse_entities(&json!({
        "ok": true,
        "entities": { "entities": [{ "kind": "TresureBox", "active": null, "opened": null }] },
    }))
    .expect("entities with null flags");
    let entity = &entities.entities[0];
    assert_eq!(entity.active, None);
    assert_eq!(entity.hidden, None);
}
