//! Unit tests ported from `test/skills/menu/load.test.ts`.

use tokio_util::sync::CancellationToken;

use crate::menu::load::{load_game, load_slot_from_menu};
use crate::testing::save_world::{FakeSaveWorld, FakeSaveWorldOptions, SaveMode, SaveStage};

fn commands() -> Vec<String> {
    [
        "Item",
        "Magic",
        "Equipment",
        "Job",
        "Ability",
        "Status",
        "Sort",
        "Config",
        "Interruption",
        "Save",
        "Load",
    ]
    .iter()
    .map(|&s| s.to_owned())
    .collect()
}

fn slots() -> Vec<i64> {
    (1..=20).collect()
}

#[tokio::test]
async fn load_slot_20_through_the_field_menu_list_and_default_no_confirmation() {
    let world = FakeSaveWorld::new(FakeSaveWorldOptions {
        mode: Some(SaveMode::Load),
        commands: Some(commands()),
        slots: Some(slots()),
        saves: 5,
        ..Default::default()
    });
    let cancel = CancellationToken::new();
    assert_eq!(
        load_slot_from_menu(&world, Some(20), None, &cancel)
            .await
            .expect("load"),
        "已读取 20 号位(第 5 次存档):地图 30 (12,8)"
    );
    let keys = world.keys();
    assert_eq!(keys[0], vec!["Tab"]);
    assert_eq!(
        keys.last(),
        Some(&vec!["Left".to_owned(), "Enter".to_owned()])
    );
    let expected_downs: Vec<Vec<String>> = (0..10).map(|_| vec!["Down".to_owned()]).collect();
    assert_eq!(keys[1..11], expected_downs[..]);
    assert_eq!(keys[11], vec!["Enter"]);
}

#[tokio::test]
async fn a_slot_other_than_20_is_refused_before_any_key() {
    let world = FakeSaveWorld::new(FakeSaveWorldOptions {
        mode: Some(SaveMode::Load),
        commands: Some(commands()),
        slots: Some(slots()),
        ..Default::default()
    });
    let cancel = CancellationToken::new();
    let error = load_slot_from_menu(&world, Some(19), None, &cancel)
        .await
        .expect_err("must reject");
    assert!(
        error.to_string().contains("只允许读取 20 号位"),
        "unexpected error: {error}"
    );
    assert!(world.calls().is_empty());
}

#[tokio::test]
async fn an_unreadable_menu_cursor_stops_without_pressing_enter() {
    let world = FakeSaveWorld::new(FakeSaveWorldOptions {
        mode: Some(SaveMode::Load),
        commands: Some(commands()),
        slots: Some(slots()),
        menu_cursor: None,
        ..Default::default()
    });
    let cancel = CancellationToken::new();
    let error = load_slot_from_menu(&world, Some(20), None, &cancel)
        .await
        .expect_err("must reject");
    assert!(
        error.to_string().contains("光标没能移到「读取」"),
        "unexpected error: {error}"
    );
    assert_eq!(world.keys(), vec![vec!["Tab"]]);
}

#[tokio::test]
async fn a_cursor_stuck_away_from_load_stops_without_pressing_enter() {
    let world = FakeSaveWorld::new(FakeSaveWorldOptions {
        mode: Some(SaveMode::Load),
        commands: Some(commands()),
        slots: Some(slots()),
        menu_moves: false,
        ..Default::default()
    });
    let cancel = CancellationToken::new();
    let error = load_slot_from_menu(&world, Some(20), None, &cancel)
        .await
        .expect_err("must reject");
    assert!(
        error.to_string().contains("光标没能移到「读取」"),
        "unexpected error: {error}"
    );
    assert!(
        !world
            .keys()
            .iter()
            .any(|keys| keys.iter().any(|k| k == "Enter"))
    );
}

#[tokio::test]
async fn a_menu_without_load_stops_without_pressing_enter() {
    let world = FakeSaveWorld::new(FakeSaveWorldOptions {
        mode: Some(SaveMode::Load),
        commands: Some(commands().into_iter().filter(|id| id != "Load").collect()),
        slots: Some(slots()),
        ..Default::default()
    });
    let cancel = CancellationToken::new();
    let error = load_slot_from_menu(&world, Some(20), None, &cancel)
        .await
        .expect_err("must reject");
    assert!(
        error.to_string().contains("Load"),
        "unexpected error: {error}"
    );
    assert_eq!(world.keys(), vec![vec!["Tab"]]);
}

#[tokio::test]
async fn a_load_list_without_slot_20_stops_before_confirming() {
    let world = FakeSaveWorld::new(FakeSaveWorldOptions {
        mode: Some(SaveMode::Load),
        commands: Some(commands()),
        slots: Some(vec![1, 2, 3]),
        ..Default::default()
    });
    let cancel = CancellationToken::new();
    let error = load_slot_from_menu(&world, Some(20), None, &cancel)
        .await
        .expect_err("must reject");
    assert!(
        error.to_string().contains("没有 20 号位"),
        "unexpected error: {error}"
    );
    let enters: Vec<_> = world
        .keys()
        .into_iter()
        .filter(|keys| keys.iter().any(|k| k == "Enter"))
        .collect();
    assert_eq!(enters.len(), 1); // opening the list only
    assert_eq!(world.stage(), SaveStage::List);
}

#[tokio::test]
async fn load_game_presses_enter_on_the_title_until_the_list_opens_then_reads_slot_20() {
    let world = FakeSaveWorld::new(FakeSaveWorldOptions {
        mode: Some(SaveMode::Load),
        title_presses: Some(2),
        slots: Some(slots()),
        saves: 3,
        ..Default::default()
    });
    let cancel = CancellationToken::new();
    assert_eq!(
        load_game(&world, Some(20), None, &cancel)
            .await
            .expect("load_game"),
        "已读取 20 号位(第 3 次存档):地图 30 (12,8)"
    );
    assert_eq!(world.keys()[..2], vec![vec!["Enter"], vec!["Enter"]]);
}

#[tokio::test]
async fn load_game_refuses_a_slot_other_than_20_before_any_key() {
    let world = FakeSaveWorld::new(FakeSaveWorldOptions {
        mode: Some(SaveMode::Load),
        title_presses: Some(1),
        slots: Some(slots()),
        ..Default::default()
    });
    let cancel = CancellationToken::new();
    let error = load_game(&world, Some(1), None, &cancel)
        .await
        .expect_err("must reject");
    assert!(
        error.to_string().contains("只允许读取 20 号位"),
        "unexpected error: {error}"
    );
    assert!(world.calls().is_empty());
}

#[tokio::test]
async fn load_game_stops_when_the_title_list_has_no_slot_20() {
    let world = FakeSaveWorld::new(FakeSaveWorldOptions {
        mode: Some(SaveMode::Load),
        title_presses: Some(1),
        slots: Some(vec![1, 2, 3]),
        ..Default::default()
    });
    let cancel = CancellationToken::new();
    let error = load_game(&world, Some(20), None, &cancel)
        .await
        .expect_err("must reject");
    assert!(
        error.to_string().contains("没有 20 号位"),
        "unexpected error: {error}"
    );
    let enters: Vec<_> = world
        .keys()
        .into_iter()
        .filter(|keys| keys.iter().any(|k| k == "Enter"))
        .collect();
    assert!(!enters.is_empty());
    assert_eq!(world.stage(), SaveStage::List);
}
