//! Unit tests ported from `test/skills/menu/save.test.ts`.

use async_trait::async_trait;
use ffpr_io::replies::SaveUi;
use ffpr_io::types::{Fields, GameIO, GameIoError, Reply};
use serde_json::json;
use tokio_util::sync::CancellationToken;

use crate::menu::save::save_game;
use crate::menu::slots::highlighted_slot;
use crate::testing::menu_io::{MenuIoRecorder, reply_object};
use crate::testing::save_world::{FakeSaveWorld, FakeSaveWorldOptions, FakeTimer, SaveMode};

fn slots_20() -> Vec<i64> {
    let mut slots = vec![21, 22];
    slots.extend(1..=20);
    slots
}

#[test]
fn highlighted_slot_maps_the_cursor_through_the_display_order() {
    let ui = SaveUi {
        open: true,
        current: None,
        cursor: Some(12),
        slots: slots_20(),
    };
    assert_eq!(highlighted_slot(&ui), Some(11));
    assert_eq!(
        highlighted_slot(&SaveUi {
            open: true,
            current: Some(3),
            cursor: None,
            slots: Vec::new(),
        }),
        Some(3)
    );
}

#[tokio::test]
async fn save_game_writes_slot_20_and_reports_the_save_counter() {
    let world = FakeSaveWorld::new(FakeSaveWorldOptions {
        mode: Some(SaveMode::Save),
        ..Default::default()
    });
    let cancel = CancellationToken::new();
    assert_eq!(
        save_game(&world, None, &cancel).await.expect("save"),
        "已存到 20 号位(第 1 次存档)"
    );
    let entries: Vec<_> = world
        .keys()
        .into_iter()
        .filter(|keys| keys.iter().any(|k| k == "Enter"))
        .collect();
    assert!(entries.len() >= 2);
}

// 10-29: a list that stops at 19 must not confirm on slot 20. The old code moved the cursor only
// when the slot was present; this list does not have it, so no confirming Enter is sent.
#[tokio::test]
async fn a_save_whose_cursor_cannot_reach_slot_20_does_not_press_confirm() {
    let mut slots = vec![21, 22];
    slots.extend(1..=19);
    let world = FakeSaveWorld::new(FakeSaveWorldOptions {
        mode: Some(SaveMode::Save),
        slots: Some(slots),
        ..Default::default()
    });
    let cancel = CancellationToken::new();
    let error = save_game(&world, None, &cancel)
        .await
        .expect_err("must reject");
    assert!(
        error.to_string().contains("光标没能移到存档位 20"),
        "unexpected error: {error}"
    );
    let enters: Vec<_> = world
        .keys()
        .into_iter()
        .filter(|keys| keys.iter().any(|k| k == "Enter"))
        .collect();
    assert_eq!(enters.len(), 1); // only the Enter that opened the list
    assert_eq!(world.saves(), 0);
}

#[tokio::test]
async fn save_under_a_countdown_with_200_seconds_left_is_refused_before_a_key() {
    let world = FakeSaveWorld::new(FakeSaveWorldOptions {
        mode: Some(SaveMode::Save),
        timer: Some(FakeTimer {
            active: true,
            seconds: Some(200.0),
        }),
        ..Default::default()
    });
    let cancel = CancellationToken::new();
    let error = save_game(&world, Some(300), &cancel)
        .await
        .expect_err("must reject");
    assert!(
        error.to_string().contains("倒计时只剩 200 秒"),
        "unexpected error: {error}"
    );
    assert!(world.keys().is_empty());
}

#[tokio::test]
async fn save_under_a_countdown_with_400_seconds_left_still_saves() {
    let world = FakeSaveWorld::new(FakeSaveWorldOptions {
        mode: Some(SaveMode::Save),
        timer: Some(FakeTimer {
            active: true,
            seconds: Some(400.0),
        }),
        ..Default::default()
    });
    let cancel = CancellationToken::new();
    assert_eq!(
        save_game(&world, Some(300), &cancel).await.expect("save"),
        "已存到 20 号位(第 1 次存档)"
    );
}

#[tokio::test]
async fn an_old_bridge_without_a_timer_field_still_saves() {
    let world = FakeSaveWorld::new(FakeSaveWorldOptions {
        mode: Some(SaveMode::Save),
        ..Default::default()
    });
    let cancel = CancellationToken::new();
    assert_eq!(
        save_game(&world, Some(300), &cancel).await.expect("save"),
        "已存到 20 号位(第 1 次存档)"
    );
}

#[tokio::test]
async fn an_occupied_slot_20_asks_to_overwrite_and_moves_the_cursor_to_yes() {
    let world = FakeSaveWorld::new(FakeSaveWorldOptions {
        mode: Some(SaveMode::Save),
        occupied: true,
        ..Default::default()
    });
    let cancel = CancellationToken::new();
    assert_eq!(
        save_game(&world, None, &cancel).await.expect("save"),
        "已存到 20 号位(第 1 次存档)"
    );
    assert!(world.all_keys().iter().any(|k| k == "Left"));
    assert_eq!(world.saves(), 1);
}

struct BusyWorld {
    recorder: MenuIoRecorder,
}

#[async_trait]
impl GameIO for BusyWorld {
    async fn send(
        &self,
        op: &str,
        fields: Option<Fields>,
        _wait_ms: Option<u64>,
        _cancellation: &CancellationToken,
    ) -> Result<Reply, GameIoError> {
        self.recorder.record_send(op, &fields.unwrap_or_default());
        if op == "pos" {
            return Ok(reply_object(json!({ "pos": { "state": "Event" } })));
        }
        Err(GameIoError::new(format!("忙的假世界不该收到 op「{op}」")))
    }

    async fn query(
        &self,
        query: &str,
        fields: Option<Fields>,
        _cancellation: &CancellationToken,
    ) -> Result<Reply, GameIoError> {
        self.recorder
            .record_query(query, &fields.unwrap_or_default());
        Err(GameIoError::new(format!(
            "忙的假世界不该收到 query「{query}」"
        )))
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
async fn a_save_from_outside_the_field_is_refused() {
    let world = BusyWorld {
        recorder: MenuIoRecorder::new(),
    };
    let cancel = CancellationToken::new();
    let error = save_game(&world, None, &cancel)
        .await
        .expect_err("must reject");
    assert!(
        error.to_string().contains("现在不能打开菜单(状态 Event)"),
        "unexpected error: {error}"
    );
    assert!(world.recorder.keys().is_empty());
}
