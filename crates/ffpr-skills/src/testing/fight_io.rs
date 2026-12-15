//! A scripted `GameIO` for battle-loop tests (task 14): replies registered per op/query, every
//! call recorded, and a fake clock whose sleep only moves `now`. An op with no registered
//! answer fails loudly with its name, so a test never walks down a path it did not intend to.
//!
//! Corresponds to TypeScript `test/fixtures/skills/battle/fight/fake-io.ts`.

use std::collections::HashMap;
use std::sync::Mutex;

use async_trait::async_trait;
use ffpr_io::types::{Fields, GameIO, GameIoError, Reply};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use super::menu_io::{FakeCall, key_list, reply_object};

/// Dynamic reply callback for [`FakeReply::Handler`].
pub type FakeReplyHandler = Box<dyn FnMut(&Fields) -> Result<Reply, GameIoError> + Send>;

/// One scripted reply: either a static JSON object or a callback producing a reply (or error).
pub enum FakeReply {
    Static(Reply),
    Handler(FakeReplyHandler),
}

impl FakeReply {
    pub fn value(value: Value) -> Self {
        Self::Static(reply_object(value))
    }

    pub fn handler<F>(mut func: F) -> Self
    where
        F: FnMut(&Fields) -> Value + Send + 'static,
    {
        Self::Handler(Box::new(move |fields| Ok(reply_object(func(fields)))))
    }

    pub fn fallible<F>(func: F) -> Self
    where
        F: FnMut(&Fields) -> Result<Reply, GameIoError> + Send + 'static,
    {
        Self::Handler(Box::new(func))
    }
}

struct Slot {
    steps: Vec<FakeReply>,
    repeat: bool,
    index: usize,
}

type RunPsHandler = Box<dyn FnMut() -> Result<String, GameIoError> + Send>;

#[derive(Default)]
struct FakeIoState {
    calls: Vec<FakeCall>,
    answers: HashMap<String, Slot>,
    queries: HashMap<String, Slot>,
    run_ps_answer: Option<RunPsHandler>,
    clock: f64,
}

#[derive(Default)]
pub struct FakeIO {
    state: Mutex<FakeIoState>,
}

impl FakeIO {
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers a single reply repeated on every `send(op, ...)` call.
    pub fn on(&self, op: &str, reply: Value) -> &Self {
        self.on_reply(op, FakeReply::value(reply))
    }

    /// Registers a dynamic handler repeated on every `send(op, ...)` call.
    pub fn on_fn<F>(&self, op: &str, handler: F) -> &Self
    where
        F: FnMut(&Fields) -> Value + Send + 'static,
    {
        self.on_reply(op, FakeReply::handler(handler))
    }

    /// Registers one [`FakeReply`] repeated on every `send(op, ...)` call.
    pub fn on_reply(&self, op: &str, reply: FakeReply) -> &Self {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.answers.insert(
            op.to_owned(),
            Slot {
                steps: vec![reply],
                repeat: true,
                index: 0,
            },
        );
        self
    }

    /// Registers an ordered sequence of replies consumed once per `send(op, ...)` call.
    pub fn on_sequence(&self, op: &str, steps: Vec<FakeReply>) -> &Self {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.answers.insert(
            op.to_owned(),
            Slot {
                steps,
                repeat: false,
                index: 0,
            },
        );
        self
    }

    /// Registers a single reply repeated on every `query(q, ...)` call.
    pub fn on_query(&self, q: &str, reply: Value) -> &Self {
        self.on_query_reply(q, FakeReply::value(reply))
    }

    /// Registers a dynamic handler repeated on every `query(q, ...)` call.
    pub fn on_query_fn<F>(&self, q: &str, handler: F) -> &Self
    where
        F: FnMut(&Fields) -> Value + Send + 'static,
    {
        self.on_query_reply(q, FakeReply::handler(handler))
    }

    /// Registers one [`FakeReply`] repeated on every `query(q, ...)` call.
    pub fn on_query_reply(&self, q: &str, reply: FakeReply) -> &Self {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.queries.insert(
            q.to_owned(),
            Slot {
                steps: vec![reply],
                repeat: true,
                index: 0,
            },
        );
        self
    }

    /// Registers an ordered sequence of replies consumed once per `query(q, ...)` call.
    pub fn on_query_sequence(&self, q: &str, steps: Vec<FakeReply>) -> &Self {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.queries.insert(
            q.to_owned(),
            Slot {
                steps,
                repeat: false,
                index: 0,
            },
        );
        self
    }

    pub fn on_run_ps<F>(&self, answer: F) -> &Self
    where
        F: FnMut() -> Result<String, GameIoError> + Send + 'static,
    {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.run_ps_answer = Some(Box::new(answer));
        self
    }

    /// Move the fake clock without a sleep (a test that needs time to have passed).
    pub fn advance(&self, ms: f64) {
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.clock += ms;
    }

    pub fn calls(&self) -> Vec<FakeCall> {
        self.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .calls
            .clone()
    }

    /// Every key sequence sent, in order.
    pub fn keys(&self) -> Vec<Vec<String>> {
        let state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let mut out = Vec::new();
        for call in &state.calls {
            if let FakeCall::Send { op, fields } = call
                && op == "keys"
            {
                out.push(key_list(fields));
            }
        }
        out
    }

    fn next(slot: &mut Slot, label: &str, fields: &Fields) -> Result<Reply, GameIoError> {
        let index = slot.index;
        let Some(step) = slot.steps.get_mut(index) else {
            return Err(GameIoError::new(format!("假 GameIO 的{label}没有更多回答")));
        };
        if !slot.repeat {
            slot.index += 1;
        }
        match step {
            FakeReply::Static(reply) => Ok(reply.clone()),
            FakeReply::Handler(func) => func(fields),
        }
    }
}

#[async_trait]
impl GameIO for FakeIO {
    async fn send(
        &self,
        op: &str,
        fields: Option<Fields>,
        _wait_ms: Option<u64>,
        cancellation: &CancellationToken,
    ) -> Result<Reply, GameIoError> {
        if cancellation.is_cancelled() {
            return Err(GameIoError::new("操作已取消"));
        }
        let fields = fields.unwrap_or_default();
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.calls.push(FakeCall::Send {
            op: op.to_owned(),
            fields: fields.clone(),
        });
        let Some(slot) = state.answers.get_mut(op) else {
            return Err(GameIoError::new(format!(
                "假 GameIO 没有注册 op「{op}」的回答"
            )));
        };
        Self::next(slot, &format!("op「{op}」"), &fields)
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
        let fields = fields.unwrap_or_default();
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.calls.push(FakeCall::Query {
            q: query.to_owned(),
            fields: fields.clone(),
        });
        let Some(slot) = state.queries.get_mut(query) else {
            return Err(GameIoError::new(format!(
                "假 GameIO 没有注册 query「{query}」的回答"
            )));
        };
        Self::next(slot, &format!("query「{query}」"), &fields)
    }

    async fn run_ps(
        &self,
        _script: &str,
        cancellation: &CancellationToken,
    ) -> Result<String, GameIoError> {
        if cancellation.is_cancelled() {
            return Err(GameIoError::new("操作已取消"));
        }
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let Some(answer) = state.run_ps_answer.as_mut() else {
            return Err(GameIoError::new("假 GameIO 没有注册 runPs 的回答"));
        };
        answer()
    }

    async fn sleep(&self, ms: u64, cancellation: &CancellationToken) -> Result<(), GameIoError> {
        if cancellation.is_cancelled() {
            return Err(GameIoError::new("操作已取消"));
        }
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        state.clock += ms as f64;
        Ok(())
    }

    fn now(&self) -> f64 {
        self.state.lock().unwrap_or_else(|e| e.into_inner()).clock
    }
}
