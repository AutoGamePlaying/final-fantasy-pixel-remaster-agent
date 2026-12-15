//! A self-made GameIO for the travel tests that exercise `skills/interact.interactAt`. It reuses
//! the interaction fixture and adds the travel-side vehicle query; the script answers Enter with
//! either a two-page dialog followed by a map change or an open choice, never answering it.
//!
//! Corresponds to TypeScript `test/fixtures/skills/travel/interact-world.ts`.

use std::sync::{Arc, Mutex, PoisonError};

use async_trait::async_trait;
use ffpr_data::Cell;
use ffpr_io::{Fields, GameIO, GameIoError, Reply};
use serde_json::{Map, Value, json};
use tokio_util::sync::CancellationToken;

use super::interact_io::FakeInteractIO;
use crate::story::ChoiceKind;

/// The choice opened by an interact script.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InteractChoice {
    pub question: String,
    pub options: Vec<String>,
}

/// The script an interact world runs on Enter.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InteractScript {
    pub to_map: i64,
    pub to_cell: Cell,
    /// Dialog pages shown after the confirm, then the script changes the map.
    pub pages: Vec<String>,
    /// A choice opened by the confirm; travel must stop and hand it back, not answer it.
    pub choice: Option<InteractChoice>,
}

impl InteractScript {
    pub fn new(to_map: i64, to_cell: Cell) -> Self {
        Self {
            to_map,
            to_cell,
            pages: Vec::new(),
            choice: None,
        }
    }
}

/// The interaction fixture wrapped with the travel-side story and vehicle replies.
pub struct TravelInteractIo {
    base: Arc<FakeInteractIO>,
    script: InteractScript,
    page: Arc<Mutex<usize>>,
}

impl TravelInteractIo {
    fn story_step(&self) -> Reply {
        let mut state = self.base.state();
        if !state.dialog {
            return value_reply(json!({ "ok": true, "pages": 0, "stop": "free" }));
        }
        state.story_pages += 1;
        let mut page = self.page.lock().unwrap_or_else(PoisonError::into_inner);
        if *page + 1 < self.script.pages.len() {
            *page += 1;
            let line = self.script.pages.get(*page).cloned().unwrap_or_default();
            state.dialog_lines = vec![line];
            return value_reply(json!({ "ok": true, "pages": 1, "stop": "free" }));
        }
        // The last page ends the dialog and the script's ChangeMap lands on the target.
        state.dialog = false;
        state.state = Some("Player".to_owned());
        state.dialog_lines.clear();
        state.map_id = self.script.to_map;
        state.cell = self.script.to_cell;
        value_reply(json!({ "ok": true, "pages": 1, "stop": "free" }))
    }
}

fn value_reply(value: Value) -> Reply {
    match value {
        Value::Object(map) => map,
        _ => Map::new(),
    }
}

/// A one-object world: `from` is the party's start and the script starts on confirm.
pub struct InteractWorld {
    pub io: TravelInteractIo,
    pub base: Arc<FakeInteractIO>,
}

/// Creates the one-object world with its script start.
pub fn interact_world(from_map: i64, from: Cell, script: InteractScript) -> InteractWorld {
    let base = Arc::new(FakeInteractIO::new());
    base.edit(|state| {
        state.map_id = from_map;
        state.cell = from;
    });
    let page = Arc::new(Mutex::new(0_usize));
    {
        let script = script.clone();
        let page = page.clone();
        base.set_on_keys(move |keys, state| {
            if !keys.iter().any(|key| key == "Enter") {
                return;
            }
            if let Some(choice) = &script.choice {
                state.state = Some("Event".to_owned());
                state.choice_open = true;
                state.choice_kind = ChoiceKind::Select;
                state.choice_options = choice.options.clone();
                state.dialog = true;
                state.dialog_lines = vec![choice.question.clone()];
                return;
            }
            if script.pages.is_empty() {
                return;
            }
            *page.lock().unwrap_or_else(PoisonError::into_inner) = 0;
            state.state = Some("Message".to_owned());
            state.dialog = true;
            state.dialog_lines = vec![script.pages.first().cloned().unwrap_or_default()];
        });
    }
    let io = TravelInteractIo {
        base: base.clone(),
        script,
        page,
    };
    InteractWorld { io, base }
}

#[async_trait]
impl GameIO for TravelInteractIo {
    async fn send(
        &self,
        op: &str,
        fields: Option<Fields>,
        wait_ms: Option<u64>,
        cancellation: &CancellationToken,
    ) -> Result<Reply, GameIoError> {
        if op == "story" {
            return Ok(self.story_step());
        }
        self.base.send(op, fields, wait_ms, cancellation).await
    }

    async fn query(
        &self,
        query: &str,
        fields: Option<Fields>,
        cancellation: &CancellationToken,
    ) -> Result<Reply, GameIoError> {
        if query == "vehicles" {
            return Ok(value_reply(json!({
                "ok": true,
                "vehicles": { "ready": true, "list": [] },
            })));
        }
        self.base.query(query, fields, cancellation).await
    }

    async fn run_ps(
        &self,
        script: &str,
        cancellation: &CancellationToken,
    ) -> Result<String, GameIoError> {
        self.base.run_ps(script, cancellation).await
    }

    async fn sleep(&self, ms: u64, cancellation: &CancellationToken) -> Result<(), GameIoError> {
        self.base.sleep(ms, cancellation).await
    }

    fn now(&self) -> f64 {
        self.base.now()
    }
}
