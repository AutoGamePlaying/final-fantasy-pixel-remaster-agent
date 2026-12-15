//! Ported from `test/io/stream/events.test.ts`.

use serde_json::{Value, json};

use super::{StreamEvent, parse_stream_event};

const TYPES: [&str; 21] = [
    "hello",
    "sample",
    "dialog.play",
    "dialog.close",
    "choice.open",
    "sysmsg",
    "save.write",
    "bestiary.register",
    "steam.setAchievement",
    "steam.setProgress",
    "achievement.progress",
    "timer.start",
    "timer.end",
    "map.change",
    "pos.change",
    "battle.act",
    "battle.hit",
    "battle.ai",
    "walk.start",
    "walk.progress",
    "walk.end",
];

fn fixture() -> Vec<Value> {
    serde_json::from_str(include_str!(
        "../../../../test/fixtures/io/stream/events.json"
    ))
    .expect("stream fixture")
}

fn serialized(event: StreamEvent) -> Value {
    serde_json::to_value(event).expect("serialize stream event")
}

#[test]
fn every_complete_pushed_event_narrows_to_the_same_shape() {
    let fixture = fixture();
    let mut actual_types: Vec<&str> = fixture
        .iter()
        .map(|record| record["type"].as_str().expect("fixture type"))
        .collect();
    let mut expected_types = TYPES;
    actual_types.sort_unstable();
    expected_types.sort_unstable();
    assert_eq!(actual_types, expected_types);
    for record in fixture {
        let event = parse_stream_event(&record).expect("parse complete event");
        assert_eq!(serialized(event), record);
    }
}

#[test]
fn a_record_with_only_its_type_gets_null_or_empty_fields() {
    for event_type in TYPES {
        let event = parse_stream_event(&json!({"type": event_type})).expect("minimal event");
        assert_eq!(serialized(event)["type"], json!(event_type));
    }

    let StreamEvent::Hello(hello) = parse_stream_event(&json!({"type":"hello"})).expect("hello")
    else {
        panic!("expected hello");
    };
    assert_eq!(hello.header.seq, None);
    assert_eq!(hello.header.t, None);
    assert_eq!(hello.plugin, None);
    assert_eq!(hello.product, None);

    let StreamEvent::Sample(sample) =
        parse_stream_event(&json!({"type":"sample"})).expect("sample")
    else {
        panic!("expected sample");
    };
    assert_eq!(sample.sample.user, None);
    assert!(sample.sample.party.is_empty());
    assert!(sample.sample.errors.is_empty());
    assert_eq!(sample.dropped, None);

    let StreamEvent::DialogPlay(dialog) =
        parse_stream_event(&json!({"type":"dialog.play"})).expect("dialog")
    else {
        panic!("expected dialog");
    };
    assert_eq!(dialog.speaker, None);
    assert!(dialog.lines.is_empty());
    assert!(!dialog.field);

    let StreamEvent::BattleAct(act) =
        parse_stream_event(&json!({"type":"battle.act"})).expect("act")
    else {
        panic!("expected battle act");
    };
    assert_eq!(act.actor, None);
    assert_eq!(act.abilities, None);
    assert_eq!(act.targets, None);

    let StreamEvent::BattleHit(hit) =
        parse_stream_event(&json!({"type":"battle.hit"})).expect("hit")
    else {
        panic!("expected battle hit");
    };
    assert!(hit.conditions.is_empty());
    assert!(!hit.miss);
    assert!(!hit.heal);

    let StreamEvent::WalkStart(walk) =
        parse_stream_event(&json!({"type":"walk.start"})).expect("walk")
    else {
        panic!("expected walk start");
    };
    assert!(walk.path.is_empty());
    assert_eq!(walk.goal, None);
}

#[test]
fn an_unknown_type_keeps_the_raw_record_and_does_not_throw() {
    let raw = json!({"type":"future.event","seq":99,"payload":{"added":true}});
    let event = parse_stream_event(&raw).expect("unknown event");
    assert_eq!(
        serialized(event),
        json!({"type":"unknown","rawType":"future.event","raw":raw})
    );
}

#[test]
fn a_field_of_the_wrong_type_returns_a_chinese_error_naming_it() {
    let cases = [
        (Value::Null, "解析推流事件失败:推流事件不是对象"),
        (json!({"type":5}), "解析推流事件失败:type 不是字符串"),
        (
            json!({"type":"hello","plugin":1}),
            "解析 hello 事件失败:hello.plugin 不是字符串",
        ),
        (
            json!({"type":"walk.start","path":[[1]]}),
            "解析 walk.start 事件失败:walk.start.path[0] 不是 [x, y]",
        ),
        (
            json!({"type":"battle.act","targets":[{"hp":"3"}]}),
            "解析 battle.act 事件失败:battle.act.targets[0].hp 不是数字",
        ),
        (
            json!({"type":"sample","party":[{"name":5}]}),
            "查快照失败:sample.party[0].name 不是字符串",
        ),
    ];
    for (raw, expected) in cases {
        let error = parse_stream_event(&raw).expect_err("wrong field type must fail");
        assert_eq!(error.to_string(), expected);
    }
}

#[test]
fn unit_command_ability_item_script_and_speaker_names_lose_icon_markers() {
    let StreamEvent::BattleAct(act) = parse_stream_event(&json!({
        "type":"battle.act",
        "actor":{"name":"<IC_TEST>勇者"},
        "command":{"name":"<IC_CMD>攻击"},
        "abilities":[{"id":1,"name":"<IC_AB>火球"}],
        "items":[{"id":2,"name":"<IC_ITEM>药水"}],
        "targets":[{"name":"<IC_EN>哥布林"}]
    }))
    .expect("act") else {
        panic!("expected battle act");
    };
    assert_eq!(
        act.actor.and_then(|unit| unit.name).as_deref(),
        Some("勇者")
    );
    assert_eq!(
        act.command.and_then(|command| command.name).as_deref(),
        Some("攻击")
    );
    assert_eq!(
        act.abilities
            .and_then(|abilities| abilities[0].name.clone()),
        Some("火球".to_owned())
    );
    assert_eq!(
        act.items.and_then(|items| items[0].name.clone()),
        Some("药水".to_owned())
    );
    assert_eq!(
        act.targets.and_then(|targets| targets[0].name.clone()),
        Some("哥布林".to_owned())
    );

    let StreamEvent::BattleHit(hit) = parse_stream_event(&json!({
        "type":"battle.hit",
        "conditions":[{"name":"<IC_ST>中毒","change":"add"}]
    }))
    .expect("hit") else {
        panic!("expected battle hit");
    };
    assert_eq!(hit.conditions[0].name.as_deref(), Some("中毒"));

    let StreamEvent::DialogPlay(dialog) =
        parse_stream_event(&json!({"type":"dialog.play","speaker":"<IC_MSG>甲"})).expect("dialog")
    else {
        panic!("expected dialog");
    };
    assert_eq!(dialog.speaker.as_deref(), Some("甲"));

    let StreamEvent::BattleAi(ai) =
        parse_stream_event(&json!({"type":"battle.ai","scriptName":"<IC_AI>脚本"})).expect("ai")
    else {
        panic!("expected battle ai");
    };
    assert_eq!(ai.script_name.as_deref(), Some("脚本"));

    let StreamEvent::Hello(hello) =
        parse_stream_event(&json!({"type":"hello","product":"<IC_GAME>测试作品"})).expect("hello")
    else {
        panic!("expected hello");
    };
    assert_eq!(hello.product.as_deref(), Some("测试作品"));
}

#[test]
fn a_sample_event_turns_a_failed_section_into_null_and_keeps_the_error() {
    let StreamEvent::Sample(event) = parse_stream_event(&json!({
        "type":"sample",
        "battle":{"error":"读不到战斗"},
        "party":{"error":"读不到队伍"}
    }))
    .expect("sample") else {
        panic!("expected sample");
    };
    assert_eq!(event.sample.battle, None);
    assert!(event.sample.party.is_empty());
    assert_eq!(
        serde_json::to_value(event.sample.errors).expect("errors"),
        json!({"battle":"读不到战斗","party":"读不到队伍"})
    );
}
