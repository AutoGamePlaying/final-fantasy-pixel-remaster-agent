//! Shared base for the scripted menu `GameIO`s. Each fake is a small state machine answering the
//! typed client's `send`/`query` calls; every call is recorded and `sleep` only moves a fake
//! clock. An op/query a fake does not implement fails loudly with its name.
//!
//! Corresponds to TypeScript `test/fixtures/skills/menu/fake-menu-io.ts`.

use std::sync::Mutex;

use ffpr_io::types::{Fields, Reply};
use serde_json::{Map, Value};

/// One recorded `send` or `query` call against a fake menu `GameIO`.
#[derive(Debug, Clone, PartialEq)]
pub enum FakeCall {
    Send { op: String, fields: Fields },
    Query { q: String, fields: Fields },
}

/// Extracts the string array from `fields["keys"]`.
pub fn key_list(fields: &Fields) -> Vec<String> {
    fields
        .get("keys")
        .and_then(Value::as_array)
        .map(|raw| {
            raw.iter()
                .filter_map(Value::as_str)
                .map(ToOwned::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

/// Expand `Down*3` into three separate presses, the way the pilot agent does.
pub fn expand_keys(fields: &Fields) -> Vec<String> {
    let mut keys = Vec::new();
    for spec in key_list(fields) {
        let mut parts = spec.split('*');
        let key = parts.next().unwrap_or("");
        let times = match parts.next() {
            None => 1,
            Some(count) => count.parse::<usize>().unwrap_or(0),
        };
        for _ in 0..times {
            keys.push(key.to_owned());
        }
    }
    keys
}

/// Converts a `serde_json::Value` object into a `Reply` map (empty map if not an object).
pub fn reply_object(value: Value) -> Reply {
    match value {
        Value::Object(map) => map,
        _ => Map::new(),
    }
}

#[derive(Debug, Default)]
struct RecorderInner {
    calls: Vec<FakeCall>,
    clock: f64,
}

/// Shared call log and monotonic fake clock embedded by scripted menu `GameIO` implementations.
#[derive(Debug, Default)]
pub struct MenuIoRecorder {
    inner: Mutex<RecorderInner>,
}

impl MenuIoRecorder {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn record_send(&self, op: &str, fields: &Fields) {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.calls.push(FakeCall::Send {
            op: op.to_owned(),
            fields: fields.clone(),
        });
    }

    pub fn record_query(&self, q: &str, fields: &Fields) {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.calls.push(FakeCall::Query {
            q: q.to_owned(),
            fields: fields.clone(),
        });
    }

    pub fn sleep(&self, ms: u64) {
        let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.clock += ms as f64;
    }

    pub fn now(&self) -> f64 {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.clock
    }

    /// Every recorded call in order.
    pub fn calls(&self) -> Vec<FakeCall> {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.calls.clone()
    }

    /// Every key sequence sent, in order.
    pub fn keys(&self) -> Vec<Vec<String>> {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let mut out = Vec::new();
        for call in &guard.calls {
            if let FakeCall::Send { op, fields } = call
                && op == "keys"
            {
                out.push(key_list(fields));
            }
        }
        out
    }

    /// Every key, flattened, for counting.
    pub fn all_keys(&self) -> Vec<String> {
        self.keys().into_iter().flatten().collect()
    }
}
