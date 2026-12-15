//! Ported from `test/io/replies/battle.test.ts`.

use serde_json::json;

use crate::replies::battle::parse_battle;

#[test]
fn battle_keeps_the_press_count_seconds_and_the_field_it_returned_to() {
    let battle = parse_battle(&json!({
        "ok": true,
        "presses": 12,
        "seconds": 8.5,
        "pos": { "state": "Player", "map": 7, "cell": [1, 2] },
    }))
    .expect("valid battle reply");

    assert!(battle.ok);
    assert_eq!(battle.presses, Some(12));
    assert_eq!(battle.seconds, Some(8.5));
    let pos = battle.pos.expect("pos should be present");
    assert_eq!(pos.state.as_deref(), Some("Player"));
    assert_eq!(pos.map, Some(7));
    assert_eq!(pos.cell, Some([1, 2]));
    assert_eq!(battle.error, None);
}

#[test]
fn battle_reply_without_counters_or_position_keeps_them_null() {
    let battle = parse_battle(&json!({ "ok": true })).expect("minimal battle reply");

    assert!(battle.ok);
    assert_eq!(battle.presses, None);
    assert_eq!(battle.seconds, None);
    assert_eq!(battle.pos, None);
    assert_eq!(battle.error, None);
}

#[test]
fn battle_timeout_keeps_what_it_managed_before_stopping() {
    let battle = parse_battle(&json!({
        "ok": false,
        "error": "timeout",
        "presses": 3,
        "pos": { "state": "Battle" },
    }))
    .expect("timeout battle reply");

    assert!(!battle.ok);
    assert_eq!(battle.error.as_deref(), Some("timeout"));
    assert_eq!(battle.presses, Some(3));
    assert_eq!(
        battle.pos.as_ref().and_then(|pos| pos.state.as_deref()),
        Some("Battle")
    );
}
