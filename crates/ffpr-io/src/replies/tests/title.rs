//! Ported from `test/io/replies/title.test.ts`.

use serde_json::json;

use crate::replies::title::{Title, TitleCommand, parse_title};

#[test]
fn title_keeps_the_commands_the_greyed_flag_and_the_cursor() {
    let title = parse_title(&json!({
        "ok": true,
        "title": {
            "open": true,
            "cursor": 1,
            "commands": [
                { "id": "NewGame", "name": "<IC_MENU>测试新游戏", "defaultColor": true },
                { "id": "LoadGame", "name": "测试读取", "defaultColor": false },
            ],
        },
    }))
    .expect("valid title reply");

    assert!(title.open);
    assert_eq!(title.cursor, Some(1));
    assert_eq!(
        title.commands,
        vec![
            TitleCommand {
                id: Some("NewGame".to_owned()),
                name: Some("测试新游戏".to_owned()),
                default_color: Some(true),
            },
            TitleCommand {
                id: Some("LoadGame".to_owned()),
                name: Some("测试读取".to_owned()),
                default_color: Some(false),
            },
        ]
    );
}

#[test]
fn title_reply_without_a_menu_is_closed_and_empty() {
    let title = parse_title(&json!({ "ok": true })).expect("empty title reply");
    assert_eq!(
        title,
        Title {
            open: false,
            commands: Vec::new(),
            cursor: None,
        }
    );
}

#[test]
fn title_command_with_a_wrong_type_names_the_field() {
    let err = parse_title(&json!({
        "ok": true,
        "title": { "commands": "x" },
    }))
    .expect_err("wrong type for title.commands should fail");
    assert_eq!(err.message(), "查标题失败:title.commands 不是数组");
}
