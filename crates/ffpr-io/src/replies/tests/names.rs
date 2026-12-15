//! Ported from `test/io/replies/names.test.ts`.

use serde_json::json;

use crate::replies::achievements::parse_achievements;
use crate::replies::battlemenu::parse_battle_menu;
use crate::replies::bestiary::parse_bestiary;
use crate::replies::bluemagic::parse_blue_magic;
use crate::replies::collision::parse_collision;
use crate::replies::config::parse_config;
use crate::replies::encounters::parse_encounters;
use crate::replies::entities::parse_entities;
use crate::replies::gameover::parse_gameover;
use crate::replies::items::parse_items;
use crate::replies::menu::parse_menu;
use crate::replies::monsters::parse_monsters;
use crate::replies::pos::parse_pos;
use crate::replies::sample::parse_sample;
use crate::replies::shop::parse_shop;
use crate::replies::textinput::parse_text_input;
use crate::replies::vehicles::parse_vehicles;

#[test]
fn send_replies_hand_out_names_without_icon_tags() {
    let pos = parse_pos(&json!({
        "ok": true,
        "pos": { "areaText": "<IC_A>测试村", "state": "Player" },
    }))
    .expect("pos");
    assert_eq!(pos.area_text.as_deref(), Some("测试村"));
    assert_eq!(pos.state.as_deref(), Some("Player"));

    let collision = parse_collision(&json!({
        "ok": true,
        "collision": {
            "name": "<IC_B>测试碰撞",
            "layers": [{ "name": "<IC_C>Ground", "rows": ["0000"] }],
        },
    }))
    .expect("collision");
    assert_eq!(collision.name.as_deref(), Some("测试碰撞"));
    assert_eq!(collision.layers[0].name.as_deref(), Some("Ground"));

    let entities = parse_entities(&json!({
        "ok": true,
        "entities": {
            "entities": [
                { "kind": "TresureBox", "name": "<IC_D>测试宝箱", "contentName": "<IC_E>测试剑" },
            ],
        },
    }))
    .expect("entities");
    let chest = &entities.entities[0];
    assert_eq!(chest.name.as_deref(), Some("测试宝箱"));
    assert_eq!(chest.content_name.as_deref(), Some("测试剑"));
    assert_eq!(chest.kind.as_deref(), Some("TresureBox"));
}

#[test]
fn query_replies_hand_out_names_without_icon_tags() {
    let items = parse_items(&json!({
        "ok": true,
        "items": { "normal": [{ "name": "<IC_A>测试药", "count": 1 }], "important": [] },
    }))
    .expect("items");
    assert_eq!(items.normal[0].name.as_deref(), Some("测试药"));

    let bestiary = parse_bestiary(&json!({
        "ok": true,
        "bestiary": [{ "name": "<IC_B>木桩怪" }],
    }))
    .expect("bestiary");
    assert_eq!(bestiary[0].name.as_deref(), Some("木桩怪"));

    let encounters = parse_encounters(&json!({
        "ok": true,
        "encounters": {
            "parties": [{ "id": 1, "rate": 1, "monsters": [{ "name": "<IC_C>测试鸟", "book": 1 }] }],
        },
    }))
    .expect("encounters");
    assert_eq!(
        encounters.parties[0].monsters[0].name.as_deref(),
        Some("测试鸟")
    );

    let magic = parse_blue_magic(&json!({
        "ok": true,
        "bluemagic": {
            "learned": [{ "id": 1, "name": "<IC_D>测试青魔法" }],
            "all": [{ "id": 1, "name": "<IC_E>测试青魔法", "learnedBy": "<IC_F>怪物施放" }],
        },
    }))
    .expect("bluemagic");
    assert_eq!(
        magic.learned.as_ref().expect("learned")[0].name.as_deref(),
        Some("测试青魔法")
    );
    assert_eq!(magic.all[0].name.as_deref(), Some("测试青魔法"));
    assert_eq!(magic.all[0].learned_by.as_deref(), Some("怪物施放"));

    let vehicles = parse_vehicles(&json!({
        "ok": true,
        "vehicles": { "list": [{ "id": 1, "typeName": "<IC_G>Ship" }] },
    }))
    .expect("vehicles");
    assert_eq!(vehicles.list[0].type_name.as_deref(), Some("Ship"));
}

#[test]
fn battlemenu_and_menu_hand_out_every_name_without_icon_tags() {
    let battlemenu = parse_battle_menu(&json!({
        "ok": true,
        "battlemenu": {
            "actor": "<IC_A>角色甲",
            "ability": "<IC_B>测试魔法",
            "commands": [{ "name": "<IC_C>攻击", "id": 1, "enabled": true }],
            "items": [{ "id": 2, "name": "<IC_D>测试药", "count": 1 }],
            "abilities": [{ "id": 3, "name": "<IC_E>测试魔法", "mp": 4 }],
            "shown": [{ "id": 3, "name": "<IC_F>测试魔法", "mp": 4, "focus": true }],
            "players": [{ "name": "<IC_G>角色甲", "hp": 10 }],
            "enemies": [{ "name": "<IC_H>测试首领", "hp": 20 }],
        },
    }))
    .expect("battlemenu");
    assert_eq!(battlemenu.actor.as_deref(), Some("角色甲"));
    assert_eq!(battlemenu.ability.as_deref(), Some("测试魔法"));
    assert_eq!(battlemenu.commands[0].name.as_deref(), Some("攻击"));
    assert_eq!(battlemenu.items[0].name.as_deref(), Some("测试药"));
    assert_eq!(battlemenu.abilities[0].name.as_deref(), Some("测试魔法"));
    assert_eq!(battlemenu.shown[0].name.as_deref(), Some("测试魔法"));
    assert_eq!(
        battlemenu.players.as_ref().expect("players")[0]
            .name
            .as_deref(),
        Some("角色甲")
    );
    assert_eq!(
        battlemenu.enemies.as_ref().expect("enemies")[0]
            .name
            .as_deref(),
        Some("测试首领")
    );

    let menu = parse_menu(&json!({
        "ok": true,
        "menu": {
            "commands": [{ "id": "Item", "name": "<IC_I>道具", "enabled": true }],
            "item": {
                "selected": "<IC_J>测试药",
                "rows": [{ "name": "<IC_K>测试药", "count": 1 }],
                "targets": [{ "name": "<IC_L>角色甲" }],
            },
            "magic": {
                "character": "<IC_M>角色甲",
                "commands": [{ "name": "<IC_N>白魔法" }],
                "abilities": [{ "name": "<IC_O>测试魔法" }],
                "targets": [{ "name": "<IC_P>角色甲" }],
            },
            "equipment": {
                "slot": "<IC_Q>Weapon",
                "slots": [{ "slot": "<IC_R>Head", "item": "<IC_S>测试剑" }],
            },
            "job": {
                "character": "<IC_T>角色甲",
                "targets": ["<IC_U>测试职业"],
                "jobs": [{ "name": "<IC_V>测试职业" }],
                "popup": {
                    "job": "<IC_W>测试职业",
                    "confirm": "<IC_X>确定",
                    "commands": [{ "name": "<IC_Y>是" }],
                },
            },
        },
    }))
    .expect("menu");
    assert_eq!(menu.commands[0].name.as_deref(), Some("道具"));
    let item = menu.item.as_ref().expect("item");
    assert_eq!(item.selected.as_deref(), Some("测试药"));
    assert_eq!(item.rows[0].name.as_deref(), Some("测试药"));
    assert_eq!(item.targets[0].name.as_deref(), Some("角色甲"));
    let magic_window = menu.magic.as_ref().expect("magic");
    assert_eq!(magic_window.character.as_deref(), Some("角色甲"));
    assert_eq!(magic_window.commands[0].name.as_deref(), Some("白魔法"));
    assert_eq!(magic_window.abilities[0].name.as_deref(), Some("测试魔法"));
    assert_eq!(magic_window.targets[0].name.as_deref(), Some("角色甲"));
    let equipment = menu.equipment.as_ref().expect("equipment");
    assert_eq!(equipment.slot.as_deref(), Some("Weapon"));
    assert_eq!(equipment.slots[0].slot.as_deref(), Some("Head"));
    assert_eq!(equipment.slots[0].item.as_deref(), Some("测试剑"));
    let job_window = menu.job.as_ref().expect("job");
    assert_eq!(job_window.character.as_deref(), Some("角色甲"));
    assert_eq!(job_window.targets, vec!["测试职业"]);
    assert_eq!(job_window.jobs[0].name.as_deref(), Some("测试职业"));
    let popup = job_window.popup.as_ref().expect("popup");
    assert_eq!(popup.job.as_deref(), Some("测试职业"));
    assert_eq!(popup.confirm.as_deref(), Some("确定"));
    assert_eq!(popup.commands[0].name.as_deref(), Some("是"));
}

#[test]
fn sample_hands_out_character_job_spell_and_unit_names_without_tags() {
    let sample = parse_sample(&json!({
        "ok": true,
        "sample": {
            "scene": { "name": "<IC_A>测试场景" },
            "user": { "areaText": "<IC_B>测试村", "locationText": "<IC_C>广场" },
            "party": [
                {
                    "name": "<IC_D>角色甲",
                    "jobName": "<IC_E>测试职业",
                    "abilities": [{ "name": "<IC_F>测试魔法", "mp": 4 }],
                },
            ],
            "dialog": { "speaker": "<IC_G>角色乙" },
            "battle": {
                "players": [{ "name": "<IC_H>角色甲" }],
                "enemies": [{ "name": "<IC_I>测试首领" }],
            },
        },
    }))
    .expect("sample");
    assert_eq!(
        sample.scene.as_ref().expect("scene").name.as_deref(),
        Some("测试场景")
    );
    let user = sample.user.as_ref().expect("user");
    assert_eq!(user.area_text.as_deref(), Some("测试村"));
    assert_eq!(user.location_text.as_deref(), Some("广场"));
    let party_member = &sample.party[0];
    assert_eq!(party_member.name.as_deref(), Some("角色甲"));
    assert_eq!(party_member.job_name.as_deref(), Some("测试职业"));
    assert_eq!(
        party_member.abilities.as_ref().expect("abilities")[0]
            .name
            .as_deref(),
        Some("测试魔法")
    );
    assert_eq!(
        sample.dialog.as_ref().expect("dialog").speaker.as_deref(),
        Some("角色乙")
    );
    let battle = sample.battle.as_ref().expect("battle");
    assert_eq!(
        battle.players.as_ref().expect("players")[0].name.as_deref(),
        Some("角色甲")
    );
    assert_eq!(
        battle.enemies.as_ref().expect("enemies")[0].name.as_deref(),
        Some("测试首领")
    );
}

#[test]
fn achievement_shop_monster_input_and_prompt_names_lose_their_tags() {
    let achievements = parse_achievements(&json!({
        "ok": true,
        "achievements": {
            "defs": [{ "id": 1, "typeName": "<IC_A>成就类型" }],
            "account": [{ "name": "<IC_B>成就名" }],
            "save": {
                "treasure": [{ "name": "<IC_C>测试村" }],
                "members": [{ "name": "<IC_D>角色甲" }],
            },
            "bestiary": {
                "entries": [{ "name": "<IC_E>木桩怪" }],
                "areas": { "7": "<IC_F>测试村" },
            },
        },
    }))
    .expect("achievements");
    assert_eq!(
        achievements.defs.as_ref().expect("defs")[0]
            .type_name
            .as_deref(),
        Some("成就类型")
    );
    assert_eq!(
        achievements.account.as_ref().expect("account")[0]
            .name
            .as_deref(),
        Some("成就名")
    );
    let save = achievements.save.as_ref().expect("save");
    assert_eq!(
        save.treasure.as_ref().expect("treasure")[0].name.as_deref(),
        Some("测试村")
    );
    assert_eq!(
        save.members.as_ref().expect("members")[0].name.as_deref(),
        Some("角色甲")
    );
    let bestiary = achievements.bestiary.as_ref().expect("bestiary");
    assert_eq!(bestiary.entries[0].name.as_deref(), Some("木桩怪"));
    assert_eq!(
        bestiary.areas.get("7").and_then(Option::as_deref),
        Some("测试村")
    );

    let shop = parse_shop(&json!({
        "ok": true,
        "shop": {
            "products": [{ "name": "<IC_G>测试剑", "id": 1 }],
            "party": [{ "name": "<IC_H>角色甲" }],
            "rows": [{ "name": "<IC_I>测试剑", "price": "500" }],
        },
    }))
    .expect("shop");
    assert_eq!(shop.products[0].name.as_deref(), Some("测试剑"));
    assert_eq!(shop.party[0].name.as_deref(), Some("角色甲"));
    assert_eq!(
        shop.rows.as_ref().expect("rows")[0].name.as_deref(),
        Some("测试剑")
    );

    let monsters = parse_monsters(&json!({
        "ok": true,
        "monsters": [
            {
                "name": "<IC_J>木桩怪",
                "attributes": [{ "id": 1, "name": "<IC_K>对冰属性抵抗力低" }],
                "conditions": ["<IC_L>毒"],
                "drops": ["<IC_M>测试药"],
                "steals": ["<IC_N>测试剑"],
            },
        ],
    }))
    .expect("monsters");
    let monster = &monsters[0];
    assert_eq!(monster.name.as_deref(), Some("木桩怪"));
    assert_eq!(
        monster.attributes.as_ref().expect("attributes")[0]
            .name
            .as_deref(),
        Some("对冰属性抵抗力低")
    );
    assert_eq!(monster.conditions, Some(vec!["毒".to_owned()]));
    assert_eq!(monster.drops, Some(vec!["测试药".to_owned()]));
    assert_eq!(monster.steals, Some(vec!["测试剑".to_owned()]));

    let input = parse_text_input(&json!({
        "ok": true,
        "textinput": { "fields": [{ "name": "<IC_O>测试输入框", "text": "角色甲" }] },
    }))
    .expect("textinput");
    assert_eq!(input.fields[0].name.as_deref(), Some("测试输入框"));

    let gameover = parse_gameover(&json!({
        "ok": true,
        "gameover": {
            "open": true,
            "autosave": { "map": "<IC_P>测试村 1 层", "label": "<IC_Q>自动保存", "time": "1:00" },
        },
    }))
    .expect("gameover");
    let autosave = gameover.autosave.as_ref().expect("autosave");
    assert_eq!(autosave.map.as_deref(), Some("测试村 1 层"));
    assert_eq!(autosave.label.as_deref(), Some("自动保存"));
}

#[test]
fn config_keeps_its_button_label_without_icon_tags() {
    let config = parse_config(&json!({
        "ok": true,
        "config": { "battleModeButtonName": "<IC_A>right" },
    }))
    .expect("config")
    .expect("config should be present");
    assert_eq!(config.battle_mode_button_name.as_deref(), Some("right"));
}
