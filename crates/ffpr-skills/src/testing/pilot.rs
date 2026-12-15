//! A [`GameIO`] that answers from a script, for tests of the skills: replies registered by op
//! (a fixed reply, a sequence of replies, or a function), every call recorded, and a fake clock
//! whose sleep only moves `now`.
//!
//! An op with no registered answer fails loudly with its name, so a test never walks down a path
//! it did not intend to.
//!
//! Corresponds to TypeScript `test/fixtures/io/fake-pilot.ts`.

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, PoisonError};

use async_trait::async_trait;
use ffpr_io::{Fields, GameIO, GameIoError, Reply};
use serde_json::{Map, Value, json};
use tokio_util::sync::CancellationToken;

/// Dynamic reply callback accepting the outgoing `fields`.
pub type ReplyFn = Box<dyn Fn(&Fields) -> Result<Reply, GameIoError> + Send + Sync>;

/// Predicate matching outgoing `fields` for [`FakePilot::when`].
pub type FieldPredicate = Box<dyn Fn(&Fields) -> bool + Send + Sync>;

/// Callback answering [`GameIO::run_ps`].
pub type RunPsFn = Box<dyn Fn() -> Result<String, GameIoError> + Send + Sync>;

/// One scripted reply step: either a static reply map or a callback.
pub enum FakeReply {
    Static(Reply),
    Fn(ReplyFn),
}

impl FakeReply {
    pub fn reply(reply: Reply) -> Self {
        Self::Static(reply)
    }

    pub fn value(value: Value) -> Self {
        Self::Static(value.as_object().cloned().unwrap_or_default())
    }

    pub fn func(f: impl Fn(&Fields) -> Result<Reply, GameIoError> + Send + Sync + 'static) -> Self {
        Self::Fn(Box::new(f))
    }

    fn eval(&self, fields: &Fields) -> Result<Reply, GameIoError> {
        match self {
            Self::Static(reply) => Ok(reply.clone()),
            Self::Fn(func) => func(fields),
        }
    }
}

impl From<Reply> for FakeReply {
    fn from(reply: Reply) -> Self {
        Self::Static(reply)
    }
}

impl From<Value> for FakeReply {
    fn from(value: Value) -> Self {
        Self::value(value)
    }
}

/// Either a single repeating answer or a one-shot sequence of replies.
pub enum Answer {
    Single(FakeReply),
    Sequence(Vec<FakeReply>),
}

impl Answer {
    pub fn single(reply: impl Into<FakeReply>) -> Self {
        Self::Single(reply.into())
    }

    pub fn sequence<I, R>(replies: I) -> Self
    where
        I: IntoIterator<Item = R>,
        R: Into<FakeReply>,
    {
        Self::Sequence(replies.into_iter().map(Into::into).collect())
    }
}

impl From<FakeReply> for Answer {
    fn from(reply: FakeReply) -> Self {
        Self::Single(reply)
    }
}

impl From<Reply> for Answer {
    fn from(reply: Reply) -> Self {
        Self::Single(FakeReply::Static(reply))
    }
}

impl From<Value> for Answer {
    fn from(value: Value) -> Self {
        Self::Single(FakeReply::value(value))
    }
}

impl From<Vec<Reply>> for Answer {
    fn from(replies: Vec<Reply>) -> Self {
        Self::Sequence(replies.into_iter().map(FakeReply::Static).collect())
    }
}

impl From<Vec<Value>> for Answer {
    fn from(replies: Vec<Value>) -> Self {
        Self::Sequence(replies.into_iter().map(FakeReply::value).collect())
    }
}

impl From<Vec<FakeReply>> for Answer {
    fn from(replies: Vec<FakeReply>) -> Self {
        Self::Sequence(replies)
    }
}

struct Slot {
    steps: Vec<FakeReply>,
    repeat: bool,
    index: usize,
}

impl Slot {
    fn from_answer(answer: Answer) -> Self {
        match answer {
            Answer::Single(step) => Self {
                steps: vec![step],
                repeat: true,
                index: 0,
            },
            Answer::Sequence(steps) => Self {
                steps,
                repeat: false,
                index: 0,
            },
        }
    }
}

struct MatchedEntry {
    op: String,
    when: FieldPredicate,
    answer: Reply,
}

/// One recorded `send` or `query` call on [`FakePilot`].
#[derive(Debug, Clone, PartialEq)]
pub enum PilotCall {
    Send {
        op: String,
        fields: Fields,
        wait_ms: u64,
    },
    Query {
        q: String,
        fields: Fields,
    },
}

struct FakePilotState {
    calls: Vec<PilotCall>,
    answers: HashMap<String, Slot>,
    matched: Vec<MatchedEntry>,
    queries: HashMap<String, Slot>,
    run_ps_answer: Option<RunPsFn>,
    clock: f64,
    last_script: String,
}

impl FakePilotState {
    fn new() -> Self {
        Self {
            calls: Vec::new(),
            answers: HashMap::new(),
            matched: Vec::new(),
            queries: HashMap::new(),
            run_ps_answer: None,
            clock: 0.0,
            last_script: String::new(),
        }
    }
}

/// Scripted [`GameIO`] double mirroring TypeScript `FakePilot`.
pub struct FakePilot {
    inner: Mutex<FakePilotState>,
}

impl Default for FakePilot {
    fn default() -> Self {
        Self::new()
    }
}

impl FakePilot {
    pub fn new() -> Self {
        Self {
            inner: Mutex::new(FakePilotState::new()),
        }
    }

    fn state(&self) -> MutexGuard<'_, FakePilotState> {
        self.inner.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Registers the answer(s) for one pilot op (builder style).
    pub fn on(self, op: impl Into<String>, answer: impl Into<Answer>) -> Self {
        self.set_on(op, answer);
        self
    }

    /// Registers the answer(s) for one pilot op on a shared reference.
    pub fn set_on(&self, op: impl Into<String>, answer: impl Into<Answer>) {
        self.state()
            .answers
            .insert(op.into(), Slot::from_answer(answer.into()));
    }

    /// Registers a fixed answer for calls of `op` whose fields match `when`, checked before the
    /// op's other answers (builder style).
    ///
    /// An extra query (10-27: entrances on the world map) can be answered without disturbing a
    /// replayed transcript of that op.
    pub fn when(
        self,
        op: impl Into<String>,
        when: impl Fn(&Fields) -> bool + Send + Sync + 'static,
        answer: Reply,
    ) -> Self {
        self.set_when(op, when, answer);
        self
    }

    /// Registers a conditional fixed answer on a shared reference.
    pub fn set_when(
        &self,
        op: impl Into<String>,
        when: impl Fn(&Fields) -> bool + Send + Sync + 'static,
        answer: Reply,
    ) {
        self.state().matched.push(MatchedEntry {
            op: op.into(),
            when: Box::new(when),
            answer,
        });
    }

    /// Registers the answer(s) for one bridge query (builder style).
    pub fn on_query(self, q: impl Into<String>, answer: impl Into<Answer>) -> Self {
        self.set_on_query(q, answer);
        self
    }

    /// Registers the answer(s) for one bridge query on a shared reference.
    pub fn set_on_query(&self, q: impl Into<String>, answer: impl Into<Answer>) {
        self.state()
            .queries
            .insert(q.into(), Slot::from_answer(answer.into()));
    }

    /// Registers the callback for `run_ps` (builder style).
    pub fn on_run_ps(
        self,
        answer: impl Fn() -> Result<String, GameIoError> + Send + Sync + 'static,
    ) -> Self {
        self.set_on_run_ps(answer);
        self
    }

    /// Registers the callback for `run_ps` on a shared reference.
    pub fn set_on_run_ps(
        &self,
        answer: impl Fn() -> Result<String, GameIoError> + Send + Sync + 'static,
    ) {
        self.state().run_ps_answer = Some(Box::new(answer));
    }

    /// Moves the fake clock without a sleep.
    pub fn advance(&self, ms: f64) {
        self.state().clock += ms;
    }

    /// Returns a snapshot of all recorded `send` and `query` calls.
    pub fn calls(&self) -> Vec<PilotCall> {
        self.state().calls.clone()
    }

    /// Returns the last script passed to `run_ps`.
    pub fn last_script(&self) -> String {
        self.state().last_script.clone()
    }

    /// Every key sequence sent via `send("keys", ...)`, in order.
    pub fn keys(&self) -> Vec<Vec<String>> {
        let state = self.state();
        let mut out = Vec::new();
        for call in &state.calls {
            let PilotCall::Send { op, fields, .. } = call else {
                continue;
            };
            if op != "keys" {
                continue;
            }
            if let Some(items) = fields.get("keys").and_then(Value::as_array) {
                out.push(
                    items
                        .iter()
                        .filter_map(|item| item.as_str().map(str::to_owned))
                        .collect(),
                );
            }
        }
        out
    }
}

fn next_reply(slot: &mut Slot, label: &str, fields: &Fields) -> Result<Reply, GameIoError> {
    let Some(step) = slot.steps.get(slot.index) else {
        return Err(GameIoError::new(format!("假 pilot 的{label}没有更多回答")));
    };
    let result = step.eval(fields);
    if !slot.repeat {
        slot.index += 1;
    }
    result
}

#[async_trait]
impl GameIO for FakePilot {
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
        let fields = fields.unwrap_or_default();
        let wait_ms = wait_ms.unwrap_or(30_000);
        let mut state = self.state();
        state.calls.push(PilotCall::Send {
            op: op.to_owned(),
            fields: fields.clone(),
            wait_ms,
        });
        if let Some(entry) = state
            .matched
            .iter()
            .find(|entry| entry.op == op && (entry.when)(&fields))
        {
            return Ok(entry.answer.clone());
        }
        let Some(slot) = state.answers.get_mut(op) else {
            return Err(GameIoError::new(format!(
                "假 pilot 没有注册 op「{op}」的回答"
            )));
        };
        next_reply(slot, &format!("op「{op}」"), &fields)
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
        let mut state = self.state();
        state.calls.push(PilotCall::Query {
            q: query.to_owned(),
            fields: fields.clone(),
        });
        let Some(slot) = state.queries.get_mut(query) else {
            return Err(GameIoError::new(format!(
                "假 pilot 没有注册 query「{query}」的回答"
            )));
        };
        next_reply(slot, &format!("query「{query}」"), &fields)
    }

    async fn run_ps(
        &self,
        script: &str,
        cancellation: &CancellationToken,
    ) -> Result<String, GameIoError> {
        if cancellation.is_cancelled() {
            return Err(GameIoError::new("操作已取消"));
        }
        let mut state = self.state();
        state.last_script = script.to_owned();
        let Some(answer) = state.run_ps_answer.as_ref() else {
            return Err(GameIoError::new("假 pilot 没有注册 runPs 的回答"));
        };
        answer()
    }

    async fn sleep(&self, ms: u64, cancellation: &CancellationToken) -> Result<(), GameIoError> {
        if cancellation.is_cancelled() {
            return Err(GameIoError::new("操作已取消"));
        }
        self.state().clock += ms as f64;
        Ok(())
    }

    fn now(&self) -> f64 {
        self.state().clock
    }
}

/// One entry in a recorded transcript for [`script_replies`].
#[derive(Debug, Clone, PartialEq)]
pub enum TranscriptEntry {
    Send { op: String, reply: Reply },
    Query { q: String, reply: Reply },
}

/// Registers a recorded transcript's replies per op/query, in the order they were recorded.
pub fn script_replies(pilot: &FakePilot, transcript: &[TranscriptEntry]) {
    let mut sends: HashMap<String, Vec<Reply>> = HashMap::new();
    let mut queries: HashMap<String, Vec<Reply>> = HashMap::new();
    for entry in transcript {
        match entry {
            TranscriptEntry::Send { op, reply } => {
                sends.entry(op.clone()).or_default().push(reply.clone());
            }
            TranscriptEntry::Query { q, reply } => {
                queries.entry(q.clone()).or_default().push(reply.clone());
            }
        }
    }
    for (op, replies) in sends {
        pilot.set_on(op, replies);
    }
    for (q, replies) in queries {
        pilot.set_on_query(q, replies);
    }
}

/// Returns the recorded calls in the fixture's shape: send waits in seconds, not milliseconds.
pub fn recorded_calls(pilot: &FakePilot) -> Vec<Value> {
    pilot
        .calls()
        .into_iter()
        .map(|call| match call {
            PilotCall::Send {
                op,
                fields,
                wait_ms,
            } => {
                let mut map = Map::new();
                map.insert("kind".to_owned(), json!("send"));
                map.insert("op".to_owned(), json!(op));
                map.insert("fields".to_owned(), Value::Object(fields));
                let wait = if wait_ms % 1_000 == 0 {
                    json!(wait_ms / 1_000)
                } else {
                    json!(wait_ms as f64 / 1_000.0)
                };
                map.insert("wait".to_owned(), wait);
                Value::Object(map)
            }
            PilotCall::Query { q, fields } => {
                let mut map = Map::new();
                map.insert("kind".to_owned(), json!("query"));
                map.insert("q".to_owned(), json!(q));
                map.insert("fields".to_owned(), Value::Object(fields));
                Value::Object(map)
            }
        })
        .collect()
}
