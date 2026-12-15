//! Unit tests ported from `test/skills/menu/gameover.test.ts`.

use std::sync::Mutex;

use async_trait::async_trait;
use ffpr_io::types::{Fields, GameIO, GameIoError, Reply};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use crate::menu::gameover::{read_gameover, recover_from_gameover};
use crate::testing::menu_io::{MenuIoRecorder, expand_keys, reply_object};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Stage {
    Continue,
    ToTitle,
    Title,
    SaveUi,
    Confirm,
    Loading,
    Loaded,
}

const SLOTS: &[i64] = &[1, 2, 20];

struct GameoverState {
    stage: Stage,
    gameover_cursor: Option<i64>,
    title_cursor: i64,
    save_cursor: usize,
    cursor_moves: bool,
    old_bridge: bool,
    title_always_closed: bool,
    command_select: bool,
    loaded_at: f64,
}

struct FakeGameoverWorld {
    recorder: MenuIoRecorder,
    state: Mutex<GameoverState>,
}

impl FakeGameoverWorld {
    fn new() -> Self {
        Self {
            recorder: MenuIoRecorder::new(),
            state: Mutex::new(GameoverState {
                stage: Stage::Continue,
                gameover_cursor: Some(0),
                title_cursor: 0,
                save_cursor: 0,
                cursor_moves: true,
                old_bridge: false,
                title_always_closed: false,
                command_select: false,
                loaded_at: 0.0,
            }),
        }
    }

    fn stage(&self) -> Stage {
        self.state.lock().expect("lock").stage
    }

    fn keys(&self) -> Vec<Vec<String>> {
        self.recorder.keys()
    }

    fn press(&self, state: &mut GameoverState, key: &str) {
        match state.stage {
            Stage::Continue => {
                // 11-10 real device: `是`/`否` (Yes/No) sit side by side, so Right/Left move the cursor.
                if key == "Right" && state.cursor_moves {
                    state.gameover_cursor = Some(1);
                } else if key == "Left" && state.cursor_moves {
                    state.gameover_cursor = Some(0);
                } else if key == "Enter" {
                    state.stage = Stage::ToTitle;
                    state.gameover_cursor = Some(1);
                }
            }
            Stage::ToTitle => {
                if key == "Left" {
                    state.gameover_cursor = Some(0);
                } else if key == "Right" {
                    state.gameover_cursor = Some(1);
                } else if key == "Enter" {
                    state.stage = Stage::Title;
                    state.title_cursor = 0;
                }
            }
            Stage::Title => {
                if key == "Down" {
                    state.title_cursor = 1.min(state.title_cursor + 1);
                } else if key == "Up" {
                    state.title_cursor = 0.max(state.title_cursor - 1);
                } else if key == "Enter" && state.title_cursor == 1 {
                    state.stage = Stage::SaveUi;
                    state.save_cursor = 0;
                }
            }
            Stage::SaveUi => {
                if key == "Down" {
                    state.save_cursor = (SLOTS.len() - 1).min(state.save_cursor + 1);
                } else if key == "Up" {
                    state.save_cursor = state.save_cursor.saturating_sub(1);
                } else if key == "Enter" && SLOTS.get(state.save_cursor).copied() == Some(20) {
                    state.stage = Stage::Confirm;
                }
            }
            Stage::Confirm => {
                if key == "Enter" {
                    state.stage = Stage::Loading;
                    state.loaded_at = self.recorder.now();
                }
            }
            Stage::Loading | Stage::Loaded => {}
        }
    }
}

#[async_trait]
impl GameIO for FakeGameoverWorld {
    async fn send(
        &self,
        op: &str,
        fields: Option<Fields>,
        _wait_ms: Option<u64>,
        _cancellation: &CancellationToken,
    ) -> Result<Reply, GameIoError> {
        let fields = fields.unwrap_or_default();
        self.recorder.record_send(op, &fields);
        let mut state = self.state.lock().expect("lock");
        match op {
            "pos" => {
                if state.stage == Stage::Loading && self.recorder.now() >= state.loaded_at + 500.0 {
                    state.stage = Stage::Loaded;
                }
                if state.stage == Stage::Loaded {
                    Ok(reply_object(json!({
                        "pos": { "state": "Player", "map": 30, "cell": [4, 5], "saves": 7 }
                    })))
                } else {
                    Ok(reply_object(json!({
                        "pos": { "state": "Event", "map": 71, "cell": [1, 1], "saves": 6 }
                    })))
                }
            }
            "keys" => {
                for key in expand_keys(&fields) {
                    self.press(&mut state, &key);
                }
                Ok(reply_object(json!({ "ok": true })))
            }
            _ => Err(GameIoError::new(format!("假游戏结束世界没有 op「{op}」"))),
        }
    }

    async fn query(
        &self,
        query: &str,
        fields: Option<Fields>,
        _cancellation: &CancellationToken,
    ) -> Result<Reply, GameIoError> {
        self.recorder
            .record_query(query, &fields.unwrap_or_default());
        let state = self.state.lock().expect("lock");
        match query {
            "sample" => {
                let mut sample = serde_json::Map::new();
                if !state.old_bridge {
                    let gameover = if state.command_select {
                        json!({
                            "open": true,
                            "prompt": null,
                            "state": "CommandSelect",
                            "cursor": 0,
                            "autosave": null,
                        })
                    } else if state.stage == Stage::Continue {
                        json!({
                            "open": true,
                            "prompt": "continue",
                            "state": "SaveLoadPopup",
                            "cursor": state.gameover_cursor,
                            "autosave": { "map": "测试城", "label": "自动保存", "time": "00:10" },
                        })
                    } else if state.stage == Stage::ToTitle {
                        json!({
                            "open": true,
                            "prompt": "to-title",
                            "state": "BackTitlePopup",
                            "cursor": state.gameover_cursor,
                            "autosave": null,
                        })
                    } else {
                        json!({
                            "open": false,
                            "prompt": null,
                            "state": null,
                            "cursor": null,
                            "autosave": null,
                        })
                    };
                    sample.insert("gameover".to_owned(), gameover);
                }
                Ok(reply_object(json!({ "sample": Value::Object(sample) })))
            }
            "title" => {
                let open = !state.title_always_closed
                    && (state.stage == Stage::Title || state.stage == Stage::SaveUi);
                Ok(reply_object(json!({
                    "title": {
                        "open": open,
                        "cursor": if open { json!(state.title_cursor) } else { Value::Null },
                        "commands": if open {
                            json!([
                                { "id": "NewGame", "name": "新游戏", "defaultColor": true },
                                { "id": "LoadGame", "name": "读取", "defaultColor": true },
                            ])
                        } else {
                            json!([])
                        },
                    }
                })))
            }
            "saveui" => {
                let open = state.stage == Stage::SaveUi || state.stage == Stage::Confirm;
                Ok(reply_object(json!({
                    "saveui": {
                        "open": open,
                        "cursor": if open { json!(state.save_cursor) } else { Value::Null },
                        "current": if open { json!(SLOTS.get(state.save_cursor).copied()) } else { Value::Null },
                        "slots": if open { json!(SLOTS) } else { json!([]) },
                    }
                })))
            }
            _ => Err(GameIoError::new(format!(
                "假游戏结束世界没有 query「{query}」"
            ))),
        }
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
async fn the_game_over_flow_picks_no_then_yes_then_load_game_and_slot_20() {
    let world = FakeGameoverWorld::new();
    let cancel = CancellationToken::new();
    assert_eq!(
        recover_from_gameover(&world, Some(20), &cancel)
            .await
            .expect("recover"),
        Some(
            "游戏结束了(倒计时到点/全灭),已回标题读 20 号位第 7 次存档，现在在地图 30 (4,5)"
                .to_owned()
        )
    );
    assert_eq!(world.stage(), Stage::Loaded);
    assert_eq!(
        world.keys(),
        vec![
            vec!["Right"],
            vec!["Enter"],
            vec!["Left"],
            vec!["Enter"],
            vec!["Down"],
            vec!["Enter"],
            vec!["Down*2"],
            vec!["Enter"],
            vec!["Left"],
            vec!["Enter"],
        ]
    );
}

#[tokio::test]
async fn a_wrong_cursor_reading_stops_before_any_enter() {
    let world = FakeGameoverWorld::new();
    world.state.lock().expect("lock").cursor_moves = false;
    let cancel = CancellationToken::new();
    let error = recover_from_gameover(&world, Some(20), &cancel)
        .await
        .expect_err("must reject");
    assert!(
        error.to_string().contains("光标没能到第 1 项"),
        "unexpected error: {error}"
    );
    assert_eq!(
        world.keys(),
        vec![
            vec!["Right"],
            vec!["Right"],
            vec!["Right"],
            vec!["Right"],
            vec!["Right"],
            vec!["Right"],
        ]
    );
    assert_eq!(world.stage(), Stage::Continue);
}

#[tokio::test]
async fn a_null_cursor_stops_without_pressing_anything() {
    let world = FakeGameoverWorld::new();
    world.state.lock().expect("lock").gameover_cursor = None;
    let cancel = CancellationToken::new();
    let error = recover_from_gameover(&world, Some(20), &cancel)
        .await
        .expect_err("must reject");
    assert!(
        error.to_string().contains("读不到光标"),
        "unexpected error: {error}"
    );
    assert!(world.keys().is_empty());
}

#[tokio::test]
async fn an_old_bridge_without_a_gameover_field_does_nothing() {
    let world = FakeGameoverWorld::new();
    world.state.lock().expect("lock").old_bridge = true;
    let cancel = CancellationToken::new();
    assert_eq!(read_gameover(&world, &cancel).await.expect("read"), None);
    assert_eq!(
        recover_from_gameover(&world, Some(20), &cancel)
            .await
            .expect("recover"),
        None
    );
    assert!(world.keys().is_empty());
}

#[tokio::test]
async fn recover_from_gameover_refuses_a_slot_other_than_20_before_any_key() {
    let world = FakeGameoverWorld::new();
    let cancel = CancellationToken::new();
    let error = recover_from_gameover(&world, Some(19), &cancel)
        .await
        .expect_err("must reject");
    assert!(
        error.to_string().contains("只允许读取 20 号位"),
        "unexpected error: {error}"
    );
    assert!(world.keys().is_empty());
}

#[tokio::test]
async fn recover_from_gameover_stops_when_the_title_never_opens() {
    let world = FakeGameoverWorld::new();
    world.state.lock().expect("lock").title_always_closed = true;
    let cancel = CancellationToken::new();
    let error = recover_from_gameover(&world, Some(20), &cancel)
        .await
        .expect_err("must reject");
    assert!(
        error.to_string().contains("等不到标题画面"),
        "unexpected error: {error}"
    );
    assert_eq!(world.stage(), Stage::Title);
}

#[tokio::test]
async fn an_unrecognized_popup_state_stops_without_pressing_a_key() {
    let world = FakeGameoverWorld::new();
    world.state.lock().expect("lock").command_select = true;
    let cancel = CancellationToken::new();
    let error = recover_from_gameover(&world, Some(20), &cancel)
        .await
        .expect_err("must reject");
    assert!(
        error
            .to_string()
            .contains("弹窗类型还没核对(CommandSelect)"),
        "unexpected error: {error}"
    );
    assert!(world.keys().is_empty());
}
