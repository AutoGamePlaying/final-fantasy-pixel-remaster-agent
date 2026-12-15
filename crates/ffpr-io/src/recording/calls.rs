//! Records the calls made by one skill, including failures, for the `skill-run` parity layer.
//! Corresponds to `recordingIO` in `src/host/cli/parity/skill-run.ts`.

use std::sync::{Mutex, MutexGuard, PoisonError};

use async_trait::async_trait;
use serde_json::{Map, Value};
use tokio_util::sync::CancellationToken;

use crate::types::{Fields, GameIO, GameIoError, Reply};

/// A `GameIO` wrapper whose JSON entries have the same key order as the TypeScript recorder.
pub struct CallRecordingGameIO<I> {
    io: I,
    calls: Mutex<Vec<Value>>,
}

impl<I> CallRecordingGameIO<I> {
    pub fn new(io: I) -> Self {
        Self {
            io,
            calls: Mutex::new(Vec::new()),
        }
    }

    pub fn calls(&self) -> Vec<Value> {
        self.lock_calls().clone()
    }

    pub fn take_calls(&self) -> Vec<Value> {
        std::mem::take(&mut *self.lock_calls())
    }

    fn lock_calls(&self) -> MutexGuard<'_, Vec<Value>> {
        self.calls.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn push(&self, entry: Map<String, Value>) {
        self.lock_calls().push(Value::Object(entry));
    }
}

#[async_trait]
impl<I: GameIO> GameIO for CallRecordingGameIO<I> {
    async fn send(
        &self,
        op: &str,
        fields: Option<Fields>,
        wait_ms: Option<u64>,
        cancellation: &CancellationToken,
    ) -> Result<Reply, GameIoError> {
        let fields = fields.unwrap_or_default();
        let mut entry = Map::new();
        entry.insert("kind".to_owned(), Value::String("send".to_owned()));
        entry.insert("op".to_owned(), Value::String(op.to_owned()));
        entry.insert("fields".to_owned(), Value::Object(fields.clone()));
        if let Some(wait_ms) = wait_ms {
            entry.insert("waitMs".to_owned(), Value::from(wait_ms));
        }
        match self.io.send(op, Some(fields), wait_ms, cancellation).await {
            Ok(reply) => {
                entry.insert("reply".to_owned(), Value::Object(reply.clone()));
                self.push(entry);
                Ok(reply)
            }
            Err(error) => {
                entry.insert("error".to_owned(), Value::String(error.to_string()));
                self.push(entry);
                Err(error)
            }
        }
    }

    async fn query(
        &self,
        query: &str,
        fields: Option<Fields>,
        cancellation: &CancellationToken,
    ) -> Result<Reply, GameIoError> {
        let mut entry = Map::new();
        entry.insert("kind".to_owned(), Value::String("query".to_owned()));
        entry.insert("query".to_owned(), Value::String(query.to_owned()));
        if let Some(fields) = &fields {
            entry.insert("fields".to_owned(), Value::Object(fields.clone()));
        }
        match self.io.query(query, fields, cancellation).await {
            Ok(reply) => {
                entry.insert("reply".to_owned(), Value::Object(reply.clone()));
                self.push(entry);
                Ok(reply)
            }
            Err(error) => {
                entry.insert("error".to_owned(), Value::String(error.to_string()));
                self.push(entry);
                Err(error)
            }
        }
    }

    async fn run_ps(
        &self,
        script: &str,
        cancellation: &CancellationToken,
    ) -> Result<String, GameIoError> {
        let mut entry = Map::new();
        entry.insert("kind".to_owned(), Value::String("runPs".to_owned()));
        entry.insert("script".to_owned(), Value::String(script.to_owned()));
        match self.io.run_ps(script, cancellation).await {
            Ok(output) => {
                entry.insert("reply".to_owned(), Value::String(output.clone()));
                self.push(entry);
                Ok(output)
            }
            Err(error) => {
                entry.insert("error".to_owned(), Value::String(error.to_string()));
                self.push(entry);
                Err(error)
            }
        }
    }

    async fn sleep(&self, ms: u64, cancellation: &CancellationToken) -> Result<(), GameIoError> {
        let mut entry = Map::new();
        entry.insert("kind".to_owned(), Value::String("sleep".to_owned()));
        entry.insert("ms".to_owned(), Value::from(ms));
        self.push(entry);
        self.io.sleep(ms, cancellation).await
    }

    fn now(&self) -> f64 {
        self.io.now()
    }
}

#[cfg(test)]
mod tests {
    use async_trait::async_trait;
    use serde_json::{Map, Value, json};
    use tokio_util::sync::CancellationToken;

    use super::CallRecordingGameIO;
    use crate::types::{Fields, GameIO, GameIoError, Reply};

    struct CallFixtureGameIO {
        fail: bool,
    }

    #[async_trait]
    impl GameIO for CallFixtureGameIO {
        async fn send(
            &self,
            _op: &str,
            _fields: Option<Fields>,
            _wait_ms: Option<u64>,
            _cancellation: &CancellationToken,
        ) -> Result<Reply, GameIoError> {
            if self.fail {
                return Err(GameIoError::new("发送失败"));
            }
            let mut reply = Map::new();
            reply.insert("ok".to_owned(), Value::Bool(true));
            Ok(reply)
        }

        async fn query(
            &self,
            _query: &str,
            _fields: Option<Fields>,
            _cancellation: &CancellationToken,
        ) -> Result<Reply, GameIoError> {
            if self.fail {
                return Err(GameIoError::new("查询失败"));
            }
            let mut reply = Map::new();
            reply.insert("ok".to_owned(), Value::Bool(true));
            Ok(reply)
        }

        async fn run_ps(
            &self,
            script: &str,
            _cancellation: &CancellationToken,
        ) -> Result<String, GameIoError> {
            if self.fail {
                return Err(GameIoError::new("脚本失败"));
            }
            Ok(format!("fixture:{script}"))
        }

        async fn sleep(
            &self,
            _ms: u64,
            _cancellation: &CancellationToken,
        ) -> Result<(), GameIoError> {
            Ok(())
        }

        fn now(&self) -> f64 {
            12.0
        }
    }

    #[tokio::test]
    async fn successful_calls_match_the_typescript_json_byte_for_byte() {
        let io = CallRecordingGameIO::new(CallFixtureGameIO { fail: false });
        let cancel = CancellationToken::new();
        io.send("press", None, None, &cancel)
            .await
            .expect("send should succeed");
        io.send(
            "walk",
            Some(json!({ "x": 1 }).as_object().cloned().expect("object")),
            Some(500),
            &cancel,
        )
        .await
        .expect("send with fields should succeed");
        io.query("sample", None, &cancel)
            .await
            .expect("query should succeed");
        assert_eq!(
            io.run_ps("Get-Date", &cancel).await.expect("run_ps"),
            "fixture:Get-Date"
        );
        io.sleep(25, &cancel).await.expect("sleep should succeed");
        assert_eq!(io.now(), 12.0);

        assert_eq!(
            serde_json::to_string(&io.calls()).expect("calls should serialize"),
            concat!(
                "[",
                "{\"kind\":\"send\",\"op\":\"press\",\"fields\":{},\"reply\":{\"ok\":true}},",
                "{\"kind\":\"send\",\"op\":\"walk\",\"fields\":{\"x\":1},\"waitMs\":500,",
                "\"reply\":{\"ok\":true}},",
                "{\"kind\":\"query\",\"query\":\"sample\",\"reply\":{\"ok\":true}},",
                "{\"kind\":\"runPs\",\"script\":\"Get-Date\",\"reply\":\"fixture:Get-Date\"},",
                "{\"kind\":\"sleep\",\"ms\":25}",
                "]"
            )
        );
    }

    #[tokio::test]
    async fn failed_calls_record_display_errors_and_return_the_original_errors() {
        let io = CallRecordingGameIO::new(CallFixtureGameIO { fail: true });
        let cancel = CancellationToken::new();
        assert_eq!(
            io.send("press", None, Some(9), &cancel)
                .await
                .expect_err("send should fail"),
            GameIoError::new("发送失败")
        );
        assert_eq!(
            io.query("sample", None, &cancel)
                .await
                .expect_err("query should fail"),
            GameIoError::new("查询失败")
        );
        assert_eq!(
            io.run_ps("Get-Date", &cancel)
                .await
                .expect_err("run_ps should fail"),
            GameIoError::new("脚本失败")
        );

        assert_eq!(
            serde_json::to_string(&io.take_calls()).expect("calls should serialize"),
            concat!(
                "[",
                "{\"kind\":\"send\",\"op\":\"press\",\"fields\":{},\"waitMs\":9,",
                "\"error\":\"发送失败\"},",
                "{\"kind\":\"query\",\"query\":\"sample\",\"error\":\"查询失败\"},",
                "{\"kind\":\"runPs\",\"script\":\"Get-Date\",\"error\":\"脚本失败\"}",
                "]"
            )
        );
        assert!(io.calls().is_empty());
    }
}
