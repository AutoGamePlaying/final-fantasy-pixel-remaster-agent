//! Unit tests ported from `test/skills/menu/screens.test.ts`.

use async_trait::async_trait;
use ffpr_io::types::{Fields, GameIO, GameIoError, Reply};
use serde_json::json;
use tokio_util::sync::CancellationToken;

use crate::menu::screens::{press_keys, press_on_screen};
use crate::testing::menu_io::{MenuIoRecorder, reply_object};

struct ScreenWorld {
    recorder: MenuIoRecorder,
}

impl ScreenWorld {
    fn new() -> Self {
        Self {
            recorder: MenuIoRecorder::new(),
        }
    }
}

#[async_trait]
impl GameIO for ScreenWorld {
    async fn send(
        &self,
        op: &str,
        fields: Option<Fields>,
        _wait_ms: Option<u64>,
        _cancellation: &CancellationToken,
    ) -> Result<Reply, GameIoError> {
        let fields = fields.unwrap_or_default();
        self.recorder.record_send(op, &fields);
        if op == "keys" {
            return Ok(reply_object(json!({ "ok": true })));
        }
        Err(GameIoError::new(format!("假画面没有 op「{op}」")))
    }

    async fn query(
        &self,
        query: &str,
        fields: Option<Fields>,
        _cancellation: &CancellationToken,
    ) -> Result<Reply, GameIoError> {
        self.recorder
            .record_query(query, &fields.unwrap_or_default());
        Err(GameIoError::new(format!("假画面没有 query「{query}」")))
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

#[test]
fn press_accepts_one_to_six_keys_from_the_gamepad_list() {
    assert_eq!(
        press_keys(&json!(["Down", "Enter"])).expect("valid keys"),
        vec!["Down", "Enter"]
    );
    assert_eq!(
        press_keys(&json!(["PadStart"])).expect("valid key"),
        vec!["PadStart"]
    );
    for bad in [
        json!(["Select"]),
        json!(["Enter", "a", "b", "c", "d", "e", "f"]),
        json!([]),
    ] {
        assert!(press_keys(&bad).is_err());
    }
}

#[tokio::test]
async fn press_on_screen_sends_the_keys_through_the_virtual_pad() {
    let world = ScreenWorld::new();
    let cancel = CancellationToken::new();
    press_on_screen(&world, &["Down", "Enter"], &cancel)
        .await
        .expect("press_on_screen");
    assert_eq!(world.recorder.keys(), vec![vec!["Down", "Enter"]]);
    assert_eq!(world.now(), 500.0);
}
