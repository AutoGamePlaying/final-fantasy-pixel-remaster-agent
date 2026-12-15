//! The field item menu plus the `wait` op `patch_up` sends after a battle. `GameIO`'s typed
//! client needs the reply, and the shared [`FakeItemMenu`] already models the menu down to the
//! grid cursor.
//!
//! Corresponds to TypeScript `test/fixtures/skills/battle/fight/fake-recovery.ts`.

use std::sync::Mutex;

use async_trait::async_trait;
use ffpr_io::types::{Fields, GameIO, GameIoError, Reply};
use serde_json::json;
use tokio_util::sync::CancellationToken;

use super::item_menu::{FakeItem, FakeItemMenu, FakeItemMenuOptions, FakeMember};
use super::menu_io::{FakeCall, reply_object};

pub struct FakeRecovery {
    inner: FakeItemMenu,
    calls: Mutex<Vec<FakeCall>>,
}

impl FakeRecovery {
    pub fn new(options: FakeItemMenuOptions) -> Self {
        Self {
            inner: FakeItemMenu::new(options),
            calls: Mutex::new(Vec::new()),
        }
    }

    pub fn calls(&self) -> Vec<FakeCall> {
        self.calls.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    pub fn keys(&self) -> Vec<Vec<String>> {
        self.inner.keys()
    }

    pub fn all_keys(&self) -> Vec<String> {
        self.inner.all_keys()
    }

    pub fn items(&self) -> Vec<FakeItem> {
        self.inner.items()
    }

    pub fn members(&self) -> Vec<FakeMember> {
        self.inner.members()
    }
}

#[async_trait]
impl GameIO for FakeRecovery {
    async fn send(
        &self,
        op: &str,
        fields: Option<Fields>,
        wait_ms: Option<u64>,
        cancellation: &CancellationToken,
    ) -> Result<Reply, GameIoError> {
        if cancellation.is_cancelled() {
            return Err(GameIoError::new("操作已取消"));
        }
        let recorded = fields.clone().unwrap_or_default();
        self.calls
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(FakeCall::Send {
                op: op.to_owned(),
                fields: recorded,
            });
        if op == "wait" {
            return Ok(reply_object(
                json!({ "ok": true, "pos": { "state": "Player", "map": 1, "cell": [1, 1] } }),
            ));
        }
        self.inner.send(op, fields, wait_ms, cancellation).await
    }

    async fn query(
        &self,
        query: &str,
        fields: Option<Fields>,
        cancellation: &CancellationToken,
    ) -> Result<Reply, GameIoError> {
        if cancellation.is_cancelled() {
            return Err(GameIoError::new("操作已取消"));
        }
        let recorded = fields.clone().unwrap_or_default();
        self.calls
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(FakeCall::Query {
                q: query.to_owned(),
                fields: recorded,
            });
        self.inner.query(query, fields, cancellation).await
    }

    async fn run_ps(
        &self,
        script: &str,
        cancellation: &CancellationToken,
    ) -> Result<String, GameIoError> {
        self.inner.run_ps(script, cancellation).await
    }

    async fn sleep(&self, ms: u64, cancellation: &CancellationToken) -> Result<(), GameIoError> {
        self.inner.sleep(ms, cancellation).await
    }

    fn now(&self) -> f64 {
        self.inner.now()
    }
}
