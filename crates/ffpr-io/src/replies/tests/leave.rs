//! Ported from `test/io/replies/leave.test.ts`.

use serde_json::json;

use crate::replies::leave::parse_leave;

#[test]
fn leave_keeps_the_presses_last_position_and_error() {
    let leave = parse_leave(&json!({
        "ok": true,
        "presses": 2,
        "pos": { "state": "Player", "map": 41, "cell": [6, 7] },
        "error": null,
    }))
    .expect("valid leave reply");

    assert!(leave.ok);
    assert_eq!(leave.presses, Some(2));
    let pos = leave.pos.expect("pos should be present");
    assert_eq!(pos.state.as_deref(), Some("Player"));
    assert_eq!(pos.map, Some(41));
    assert_eq!(pos.cell, Some([6, 7]));
    assert_eq!(leave.error, None);
}

#[test]
fn leave_reply_without_presses_or_position_keeps_them_null() {
    let leave = parse_leave(&json!({ "ok": true })).expect("minimal leave reply");

    assert!(leave.ok);
    assert_eq!(leave.presses, None);
    assert_eq!(leave.pos, None);
    assert_eq!(leave.error, None);
}

#[test]
fn leave_failure_keeps_the_blocker_text_and_the_state_it_stopped_on() {
    let leave = parse_leave(&json!({
        "ok": false,
        "error": "locked",
        "pos": { "state": "Menu" },
    }))
    .expect("failed leave reply");

    assert!(!leave.ok);
    assert_eq!(leave.error.as_deref(), Some("locked"));
    assert_eq!(
        leave.pos.as_ref().and_then(|pos| pos.state.as_deref()),
        Some("Menu")
    );
}
