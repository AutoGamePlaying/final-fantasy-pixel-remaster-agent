//! Ported from `test/io/replies/send.test.ts`.

use serde_json::json;

use crate::replies::cells::parse_cells;
use crate::replies::collision::{CollisionLayer, parse_collision};
use crate::replies::entities::{GimmickArea, parse_entities};
use crate::replies::keys::{ActionResult, KeysReply, parse_action_result, parse_keys};
use crate::replies::pos::parse_pos;
use crate::replies::route::parse_route;
use crate::replies::status::parse_status;
use crate::replies::story::parse_story;
use crate::replies::timer::GameTimer;
use crate::replies::walkpath::parse_walk_result;

use super::{fixture_full, fixture_missing, load_fixture};

#[test]
fn pos_keeps_the_map_cell_flags_and_ff5_timer() {
    let fixture = load_fixture("send.json");
    let pos = parse_pos(fixture_full(&fixture, "pos")).expect("pos");
    assert_eq!(pos.map, Some(101));
    assert_eq!(pos.area, Some(7));
    assert_eq!(pos.area_type, Some(1));
    assert_eq!(pos.area_text.as_deref(), Some("测试村"));
    assert_eq!(pos.state.as_deref(), Some("Player"));
    assert_eq!(pos.cell, Some([12, 8]));
    assert_eq!(pos.dir.as_deref(), Some("Down"));
    assert!(!pos.moving);
    assert!(!pos.dialog);
    assert!(!pos.battle);
    assert_eq!(pos.saves, Some(4));
    assert_eq!(
        pos.timer,
        Some(GameTimer {
            active: true,
            seconds: Some(71.5),
            paused: Some(false),
        })
    );
}

#[test]
fn pos_missing_fields_become_null_or_false() {
    let fixture = load_fixture("send.json");
    let pos = parse_pos(fixture_missing(&fixture, "pos")).expect("missing pos");
    assert_eq!(pos.map, None);
    assert_eq!(pos.state, None);
    assert_eq!(pos.cell, None);
    assert_eq!(pos.timer, None);
    assert!(!pos.moving);
    assert_eq!(pos.saves, None);
}

#[test]
fn collision_keeps_every_layers_rows_and_the_search_layer() {
    let fixture = load_fixture("send.json");
    let collision = parse_collision(fixture_full(&fixture, "collision")).expect("collision");
    assert_eq!(collision.name.as_deref(), Some("测试碰撞"));
    assert_eq!(collision.search_layer, Some(1));
    assert_eq!(collision.player_cell, Some([12, 8]));
    assert_eq!(collision.layers.len(), 2);
    assert_eq!(
        collision.layers[0],
        CollisionLayer {
            name: Some("Ground".to_owned()),
            rows: vec!["0000".to_owned(), "0110".to_owned(), "0000".to_owned()],
        }
    );
    assert_eq!(
        collision.layers[1].rows,
        vec!["3333".to_owned(), "3003".to_owned(), "3333".to_owned()]
    );
}

#[test]
fn collision_with_no_layers_is_empty_not_an_error() {
    let fixture = load_fixture("send.json");
    let collision =
        parse_collision(fixture_missing(&fixture, "collision")).expect("missing collision");
    assert!(collision.layers.is_empty());
    assert_eq!(collision.name, None);
    assert_eq!(collision.player_cell, None);
}

#[test]
fn entities_keep_chest_event_layer_and_landing_fields() {
    let fixture = load_fixture("send.json");
    let entities = parse_entities(fixture_full(&fixture, "entities")).expect("entities");
    assert_eq!(entities.total, Some(4));
    assert_eq!(entities.entities.len(), 4);
    let event = &entities.entities[0];
    assert_eq!(event.kind.as_deref(), Some("Event"));
    assert_eq!(event.script, Some(9));
    assert_eq!(event.link_object_id, Some(44));
    assert_eq!(event.switch_seconds, Some(2.5));
    assert_eq!(
        event.gimmick_area,
        Some(GimmickArea {
            x: Some(10.0),
            y: Some(7.0),
            width: Some(2.0),
            height: Some(1.0),
        })
    );
    let chest = &entities.entities[1];
    assert_eq!(chest.content, Some(77));
    assert_eq!(chest.opened, Some(false));
    assert_eq!(chest.content_name.as_deref(), Some("测试剑"));
    assert_eq!(chest.hidden, Some(false));
    let to_layer = &entities.entities[2];
    assert_eq!(to_layer.layer, Some(2));
    let landing = &entities.entities[3];
    assert_eq!(landing.tile, Some([9.0, 9.0]));
}

#[test]
fn entities_missing_total_list_are_empty_and_an_unreadable_active_stays_null() {
    let fixture = load_fixture("send.json");
    let entities = parse_entities(fixture_missing(&fixture, "entities")).expect("missing entities");
    assert_eq!(entities.total, None);
    assert!(entities.entities.is_empty());
    let only = parse_entities(&json!({
        "ok": true,
        "entities": { "entities": [{ "kind": "Npc" }] },
    }))
    .expect("single npc");
    assert_eq!(only.entities[0].active, None);
}

#[test]
fn cells_keep_the_window_centre_and_a_null_attribute_as_null() {
    let fixture = load_fixture("send.json");
    let cells = parse_cells(fixture_full(&fixture, "cells")).expect("cells");
    assert_eq!(cells.center, Some([12, 8]));
    assert_eq!(cells.at, Some([11, 8]));
    assert_eq!(cells.origin, Some([10, 7]));
    assert_eq!(
        cells.attr,
        vec![
            vec![Some(0), Some(1), Some(2)],
            vec![Some(3), None, Some(5)],
        ]
    );
}

#[test]
fn cells_missing_all_fields_is_an_empty_window() {
    let fixture = load_fixture("send.json");
    let cells = parse_cells(fixture_missing(&fixture, "cells")).expect("missing cells");
    assert_eq!(cells.center, None);
    assert!(cells.attr.is_empty());
}

#[test]
fn walkpath_keeps_the_stop_reason_index_next_cell_and_position() {
    let fixture = load_fixture("send.json");
    let result = parse_walk_result(fixture_full(&fixture, "walkpath")).expect("walkpath");
    assert!(!result.ok);
    assert_eq!(result.reason.as_deref(), Some("blocked"));
    assert_eq!(result.index, Some(2));
    assert_eq!(result.steps, Some(1));
    assert_eq!(result.next, Some([13, 8]));
    let pos = result.pos.expect("pos");
    assert_eq!(pos.map, Some(101));
    assert_eq!(pos.cell, Some([12, 8]));
}

#[test]
fn walk_and_wait_share_the_walk_result_type() {
    let fixture = load_fixture("send.json");
    let walk = parse_walk_result(fixture_full(&fixture, "walk")).expect("walk");
    assert!(walk.ok);
    assert_eq!(walk.steps, Some(3));
    assert_eq!(walk.pos.expect("walk pos").state.as_deref(), Some("Player"));

    let wait = parse_walk_result(fixture_full(&fixture, "wait")).expect("wait");
    assert!(wait.ok);
    assert!(wait.pos.expect("wait pos").dialog);
    assert_eq!(wait.reason, None);
}

#[test]
fn walkpath_missing_fields_become_null_and_pos_defaults() {
    let fixture = load_fixture("send.json");
    let result =
        parse_walk_result(fixture_missing(&fixture, "walkpath")).expect("missing walkpath");
    assert!(!result.ok);
    assert_eq!(result.reason, None);
    assert_eq!(result.index, None);
    assert_eq!(result.pos, None);
}

#[test]
fn keys_keeps_sent_and_via_hold_and_stop_only_ok() {
    let fixture = load_fixture("send.json");
    assert_eq!(
        parse_keys(fixture_full(&fixture, "keys")).expect("keys"),
        KeysReply {
            ok: true,
            sent: Some(3),
            via: Some("game".to_owned()),
            error: None,
        }
    );
    assert_eq!(
        parse_action_result(fixture_full(&fixture, "hold"), "按住按键").expect("hold"),
        ActionResult {
            ok: true,
            error: None,
        }
    );
    assert_eq!(
        parse_action_result(fixture_full(&fixture, "stop"), "停止按键").expect("stop"),
        ActionResult {
            ok: true,
            error: None,
        }
    );
    assert_eq!(
        parse_keys(fixture_missing(&fixture, "keys")).expect("missing keys"),
        KeysReply {
            ok: false,
            sent: None,
            via: None,
            error: None,
        }
    );
}

#[test]
fn story_keeps_pages_and_the_choice_that_stopped_it() {
    let fixture = load_fixture("send.json");
    let story = parse_story(fixture_full(&fixture, "story")).expect("story");
    assert!(story.ok);
    assert_eq!(story.stop.as_deref(), Some("choice"));
    assert_eq!(story.kind.as_deref(), Some("select"));
    assert_eq!(story.options, vec!["是", "否"]);
    assert_eq!(story.pages, 5);
    assert_eq!(story.map, Some(101));
    assert_eq!(story.cell, Some([12, 8]));
    assert_eq!(
        parse_story(fixture_missing(&fixture, "story"))
            .expect("missing story")
            .pages,
        0
    );
}

#[test]
fn route_keeps_the_cells_and_which_search_was_used() {
    let fixture = load_fixture("send.json");
    let route = parse_route(fixture_full(&fixture, "route")).expect("route");
    assert_eq!(route.from, Some([12, 8]));
    assert_eq!(route.cells, vec![[12.0, 8.0], [12.0, 9.0], [13.0, 9.0]]);
    assert_eq!(route.tries.used.as_deref(), Some("theirs"));

    let empty = parse_route(fixture_missing(&fixture, "route")).expect("missing route");
    assert!(empty.cells.is_empty());
    assert_eq!(empty.tries.used, None);
}

#[test]
fn status_says_whether_keys_can_reach_the_game() {
    let fixture = load_fixture("send.json");
    let status = parse_status(fixture_full(&fixture, "status")).expect("status");
    assert!(status.ok);
    assert!(status.focused);
    assert!(!status.locked);
    assert!(status.game_buttons);
    assert_eq!(status.foreground.as_deref(), Some("测试窗口"));
    assert!(
        !parse_status(fixture_missing(&fixture, "status"))
            .expect("missing status")
            .game_buttons
    );
}

#[test]
fn bridge_error_is_thrown_with_its_chinese_reason() {
    let err = parse_pos(&json!({ "ok": false, "error": "桥插件忙" }))
        .expect_err("bridge error should fail");
    assert_eq!(err.message(), "查位置失败:桥插件忙");
}

#[test]
fn wrong_field_type_names_the_call_and_the_field() {
    assert_eq!(
        parse_pos(&json!({ "ok": true, "pos": { "map": {} } }))
            .expect_err("pos.map")
            .message(),
        "查位置失败:pos.map 不是数字"
    );
    assert_eq!(
        parse_collision(&json!({ "ok": true, "collision": { "layers": "x" } }))
            .expect_err("collision.layers")
            .message(),
        "查碰撞失败:collision.layers 不是数组"
    );
    assert_eq!(
        parse_entities(&json!({ "ok": true, "entities": { "total": "x" } }))
            .expect_err("entities.total")
            .message(),
        "查实体失败:entities.total 不是数字"
    );
    assert_eq!(
        parse_cells(&json!({ "ok": true, "cells": { "attr": "x" } }))
            .expect_err("cells.attr")
            .message(),
        "查地形失败:cells.attr 不是数组"
    );
    assert_eq!(
        parse_walk_result(&json!({ "ok": true, "steps": {} }))
            .expect_err("walk.steps")
            .message(),
        "走路失败:steps 不是数字"
    );
    assert_eq!(
        parse_walk_result(&json!({ "ok": "yes" }))
            .expect_err("walk.ok")
            .message(),
        "走路失败:ok 不是布尔值"
    );
    assert_eq!(
        parse_keys(&json!({ "ok": true, "sent": {} }))
            .expect_err("keys.sent")
            .message(),
        "按键失败:sent 不是数字"
    );
    assert_eq!(
        parse_action_result(&json!({ "ok": "yes" }), "按住按键")
            .expect_err("hold.ok")
            .message(),
        "按住按键失败:ok 不是布尔值"
    );
    assert_eq!(
        parse_story(&json!({ "ok": true, "pages": {} }))
            .expect_err("story.pages")
            .message(),
        "翻剧情失败:pages 不是数字"
    );
    assert_eq!(
        parse_route(&json!({ "ok": true, "route": { "cells": "x" } }))
            .expect_err("route.cells")
            .message(),
        "查路线失败:route.cells 不是数组"
    );
    assert_eq!(
        parse_status(&json!({ "ok": true, "focused": "yes" }))
            .expect_err("status.focused")
            .message(),
        "查按键状态失败:focused 不是布尔值"
    );
}
