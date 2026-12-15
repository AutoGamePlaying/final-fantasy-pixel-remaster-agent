//! Unit tests ported from `test/io/replies/*.test.ts` plus JSON shape verification.

use std::fs;
use std::path::Path;

use serde_json::Value;

mod battle;
mod boss;
mod leave;
mod names;
mod query;
mod send;
mod title;

pub(super) fn load_fixture(relative_name: &str) -> Value {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../test/fixtures/io/replies")
        .join(relative_name);
    let raw = fs::read_to_string(&path).expect("reply test fixture should be readable");
    serde_json::from_str(&raw).expect("reply test fixture should be valid JSON")
}

pub(super) fn fixture_full<'a>(fixture: &'a Value, name: &str) -> &'a Value {
    fixture
        .get("full")
        .and_then(|section| section.get(name))
        .expect("fixture full entry should exist")
}

pub(super) fn fixture_missing<'a>(fixture: &'a Value, name: &str) -> &'a Value {
    fixture
        .get("missing")
        .and_then(|section| section.get(name))
        .expect("fixture missing entry should exist")
}

#[test]
fn sample_battle_event_id_preserves_absent_vs_null_vs_string_in_json() {
    use serde_json::json;

    use crate::replies::sample::parse_sample;

    let absent = parse_sample(&json!({ "ok": true, "sample": { "battle": { "party": 7 } } }))
        .expect("absent eventId");
    let absent_json = serde_json::to_value(&absent.battle).expect("serialize");
    assert_eq!(absent_json.get("groupId"), Some(&json!(7)));
    assert!(absent_json.get("eventId").is_none());

    let explicit_null = parse_sample(&json!({
        "ok": true,
        "sample": { "battle": { "party": 7, "eventId": null } },
    }))
    .expect("null eventId");
    let null_json = serde_json::to_value(&explicit_null.battle).expect("serialize");
    assert_eq!(null_json.get("eventId"), Some(&Value::Null));

    let with_id = parse_sample(&json!({
        "ok": true,
        "sample": { "battle": { "eventId": "ev_01" } },
    }))
    .expect("string eventId");
    let string_json = serde_json::to_value(&with_id.battle).expect("serialize");
    assert_eq!(string_json.get("eventId"), Some(&json!("ev_01")));
}

#[test]
fn whole_float_fields_serialize_without_decimal_zero() {
    use serde_json::json;

    use crate::replies::achievements::parse_achievements;
    use crate::replies::battle::parse_battle;
    use crate::replies::entities::parse_entities;
    use crate::replies::route::parse_route;
    use crate::replies::timer::parse_timer;

    let achievements = parse_achievements(&json!({
        "ok": true,
        "achievements": { "save": { "playTime": 3600.0 } },
    }))
    .expect("achievements");
    let text = serde_json::to_string(&achievements).expect("serialize");
    assert!(text.contains("\"playTime\":3600,"), "got: {text}");

    let battle = parse_battle(&json!({ "ok": true, "seconds": 10.0 })).expect("battle");
    let battle_text = serde_json::to_string(&battle).expect("serialize");
    assert!(
        battle_text.contains("\"seconds\":10,"),
        "got: {battle_text}"
    );

    let entities = parse_entities(&json!({
        "ok": true,
        "entities": {
            "entities": [{
                "switchSeconds": 2.0,
                "tile": [9.0, 9.0, 2.0],
                "pos": [9.5, 9.0, 2.0],
                "gimmickArea": { "x": 10.0, "y": 7.0, "width": 2.0, "height": 1.0 },
            }],
        },
    }))
    .expect("entities");
    let ent_text = serde_json::to_string(&entities).expect("serialize");
    assert!(ent_text.contains("\"switchSeconds\":2,"), "got: {ent_text}");
    assert!(ent_text.contains("\"tile\":[9,9]"), "got: {ent_text}");
    assert!(ent_text.contains("\"pos\":[9.5,9]"), "got: {ent_text}");
    assert!(
        ent_text.contains("\"gimmickArea\":{\"x\":10,\"y\":7,\"width\":2,\"height\":1}"),
        "got: {ent_text}"
    );

    let route = parse_route(&json!({
        "ok": true,
        "route": { "from": [12, 8], "cells": [[12.0, 8.0], [12.5, 9.0]] },
    }))
    .expect("route");
    let route_text = serde_json::to_string(&route).expect("serialize");
    assert!(
        route_text.contains("\"cells\":[[12,8],[12.5,9]]"),
        "got: {route_text}"
    );

    let neg_timer = parse_timer(
        Some(&json!({ "active": true, "seconds": -1.5, "paused": false })),
        "pos.timer",
        "查位置",
    )
    .expect("negative timer")
    .expect("timer present");
    assert_eq!(neg_timer.seconds, None);
}

#[test]
fn clean_name_strips_only_valid_icon_tags() {
    use crate::replies::common::clean_name;

    assert_eq!(clean_name("<IC_WMGC>治疗"), "治疗");
    assert_eq!(clean_name("  <IC_A1_B> 测试 <IC_Z9>  "), "测试");
    assert_eq!(clean_name("<IC_>保留"), "<IC_>保留");
    assert_eq!(clean_name("<IC_low>保留"), "<IC_low>保留");
    assert_eq!(clean_name("<IC_<IC_A>治疗"), "<IC_治疗");
    assert_eq!(
        clean_name("self.hp < 50 and self.mp > 3"),
        "self.hp < 50 and self.mp > 3"
    );
}

#[test]
fn hold_stop_config_none_and_treasureflags_edge_cases() {
    use serde_json::json;

    use crate::replies::config::parse_config;
    use crate::replies::keys::{ActionResult, parse_hold, parse_stop};
    use crate::replies::treasureflags::parse_treasure_flags;

    assert_eq!(
        parse_hold(&json!({ "ok": true })).expect("hold"),
        ActionResult {
            ok: true,
            error: None,
        }
    );
    assert_eq!(
        parse_stop(&json!({ "ok": false, "error": "忙" })).expect("stop"),
        ActionResult {
            ok: false,
            error: Some("忙".to_owned()),
        }
    );
    assert_eq!(
        parse_config(&json!({ "ok": true })).expect("none config"),
        None
    );

    let flags = parse_treasure_flags(&json!({
        "ok": true,
        "treasureflags": {
            "flags": { "12": true, "-1": true, "abc": false, "15xyz": null },
        },
    }))
    .expect("treasureflags edge keys");
    assert!(flags.ready);
    assert_eq!(flags.total, 2);
    assert_eq!(flags.flags.get(&12), Some(&Some(true)));
    assert_eq!(flags.flags.get(&15), Some(&None));
}

#[test]
fn all_fixtures_serialize_to_canonical_json_without_decimal_zero() {
    use serde_json::{Map, Value};

    use crate::replies::*;

    let send = load_fixture("send.json");
    let query = load_fixture("query.json");

    let mut root = Map::new();
    let mut send_out = Map::new();
    let mut query_out = Map::new();

    for section in ["full", "missing"] {
        let s = send.get(section).expect("send section");
        let mut s_map = Map::new();
        s_map.insert(
            "pos".into(),
            serde_json::to_value(parse_pos(s.get("pos").expect("pos")).expect("pos")).expect("ser"),
        );
        s_map.insert(
            "collision".into(),
            serde_json::to_value(
                parse_collision(s.get("collision").expect("collision")).expect("collision"),
            )
            .expect("ser"),
        );
        s_map.insert(
            "entities".into(),
            serde_json::to_value(
                parse_entities(s.get("entities").expect("entities")).expect("entities"),
            )
            .expect("ser"),
        );
        s_map.insert(
            "cells".into(),
            serde_json::to_value(parse_cells(s.get("cells").expect("cells")).expect("cells"))
                .expect("ser"),
        );
        s_map.insert(
            "walkpath".into(),
            serde_json::to_value(
                parse_walk_result(s.get("walkpath").expect("walkpath")).expect("walkpath"),
            )
            .expect("ser"),
        );
        s_map.insert(
            "walk".into(),
            serde_json::to_value(parse_walk_result(s.get("walk").expect("walk")).expect("walk"))
                .expect("ser"),
        );
        s_map.insert(
            "wait".into(),
            serde_json::to_value(parse_walk_result(s.get("wait").expect("wait")).expect("wait"))
                .expect("ser"),
        );
        s_map.insert(
            "keys".into(),
            serde_json::to_value(parse_keys(s.get("keys").expect("keys")).expect("keys"))
                .expect("ser"),
        );
        s_map.insert(
            "hold".into(),
            serde_json::to_value(parse_hold(s.get("hold").expect("hold")).expect("hold"))
                .expect("ser"),
        );
        s_map.insert(
            "stop".into(),
            serde_json::to_value(parse_stop(s.get("stop").expect("stop")).expect("stop"))
                .expect("ser"),
        );
        s_map.insert(
            "story".into(),
            serde_json::to_value(parse_story(s.get("story").expect("story")).expect("story"))
                .expect("ser"),
        );
        s_map.insert(
            "route".into(),
            serde_json::to_value(parse_route(s.get("route").expect("route")).expect("route"))
                .expect("ser"),
        );
        s_map.insert(
            "status".into(),
            serde_json::to_value(parse_status(s.get("status").expect("status")).expect("status"))
                .expect("ser"),
        );
        s_map.insert(
            "leave".into(),
            serde_json::to_value(parse_leave(s.get("leave").expect("leave")).expect("leave"))
                .expect("ser"),
        );
        s_map.insert(
            "battle".into(),
            serde_json::to_value(parse_battle(s.get("battle").expect("battle")).expect("battle"))
                .expect("ser"),
        );
        send_out.insert(section.into(), Value::Object(s_map));

        let q = query.get(section).expect("query section");
        let mut q_map = Map::new();
        q_map.insert(
            "sample".into(),
            serde_json::to_value(parse_sample(q.get("sample").expect("sample")).expect("sample"))
                .expect("ser"),
        );
        q_map.insert(
            "items".into(),
            serde_json::to_value(parse_items(q.get("items").expect("items")).expect("items"))
                .expect("ser"),
        );
        q_map.insert(
            "battlemenu".into(),
            serde_json::to_value(
                parse_battle_menu(q.get("battlemenu").expect("battlemenu")).expect("battlemenu"),
            )
            .expect("ser"),
        );
        q_map.insert(
            "encounters".into(),
            serde_json::to_value(
                parse_encounters(q.get("encounters").expect("encounters")).expect("encounters"),
            )
            .expect("ser"),
        );
        q_map.insert(
            "bestiary".into(),
            serde_json::to_value(
                parse_bestiary(q.get("bestiary").expect("bestiary")).expect("bestiary"),
            )
            .expect("ser"),
        );
        q_map.insert(
            "achievements".into(),
            serde_json::to_value(
                parse_achievements(q.get("achievements").expect("achievements"))
                    .expect("achievements"),
            )
            .expect("ser"),
        );
        q_map.insert(
            "treasureflags".into(),
            serde_json::to_value(
                parse_treasure_flags(q.get("treasureflags").expect("treasureflags"))
                    .expect("treasureflags"),
            )
            .expect("ser"),
        );
        q_map.insert(
            "scenarioflags".into(),
            serde_json::to_value(
                parse_scenario_flags(q.get("scenarioflags").expect("scenarioflags"))
                    .expect("scenarioflags"),
            )
            .expect("ser"),
        );
        q_map.insert(
            "vehicles".into(),
            serde_json::to_value(
                parse_vehicles(q.get("vehicles").expect("vehicles")).expect("vehicles"),
            )
            .expect("ser"),
        );
        q_map.insert(
            "bluemagic".into(),
            serde_json::to_value(
                parse_blue_magic(q.get("bluemagic").expect("bluemagic")).expect("bluemagic"),
            )
            .expect("ser"),
        );
        q_map.insert(
            "menu".into(),
            serde_json::to_value(parse_menu(q.get("menu").expect("menu")).expect("menu"))
                .expect("ser"),
        );
        q_map.insert(
            "saveui".into(),
            serde_json::to_value(parse_save_ui(q.get("saveui").expect("saveui")).expect("saveui"))
                .expect("ser"),
        );
        q_map.insert(
            "shop".into(),
            serde_json::to_value(parse_shop(q.get("shop").expect("shop")).expect("shop"))
                .expect("ser"),
        );
        q_map.insert(
            "textinput".into(),
            serde_json::to_value(
                parse_text_input(q.get("textinput").expect("textinput")).expect("textinput"),
            )
            .expect("ser"),
        );
        q_map.insert(
            "gameover".into(),
            serde_json::to_value(
                parse_gameover(q.get("gameover").expect("gameover")).expect("gameover"),
            )
            .expect("ser"),
        );
        q_map.insert(
            "config".into(),
            serde_json::to_value(parse_config(q.get("config").expect("config")).expect("config"))
                .expect("ser"),
        );
        q_map.insert(
            "monsters".into(),
            serde_json::to_value(
                parse_monsters(q.get("monsters").expect("monsters")).expect("monsters"),
            )
            .expect("ser"),
        );
        q_map.insert(
            "title".into(),
            serde_json::to_value(parse_title(q.get("title").expect("title")).expect("title"))
                .expect("ser"),
        );
        query_out.insert(section.into(), Value::Object(q_map));
    }

    root.insert("send".into(), Value::Object(send_out));
    root.insert("query".into(), Value::Object(query_out));

    let root_value = Value::Object(root);
    let compact = serde_json::to_string(&root_value).expect("compact serialize");
    assert!(
        !compact.contains(".0,"),
        "found .0 before comma in compact JSON"
    );
    assert!(
        !compact.contains(".0}"),
        "found .0 before brace in compact JSON"
    );
    assert!(
        !compact.contains(".0]"),
        "found .0 before bracket in compact JSON"
    );

    let canonical = ffpr_data::parity::canonical_json(&root_value);
    assert!(!canonical.contains(".0,"), "found .0 before comma");
    assert!(!canonical.contains(".0\n"), "found .0 at line end");
}
