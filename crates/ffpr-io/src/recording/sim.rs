//! Shared fake-game `GameIO` recording, parsing and replay for `docs/rust-plan.md` §3.
//! Opening paths are relative to `FFPR_DEPS`; calls and replies contain plain JSON only.

use std::path::{Component, Path, PathBuf};
use std::sync::{Mutex, MutexGuard, PoisonError};

use async_trait::async_trait;
use serde::{Serialize, Serializer};
use serde_json::{Map, Value};
use thiserror::Error;
use tokio_util::sync::CancellationToken;

use crate::types::{Fields, GameIO, GameIoError, Reply};

pub const SIM_RECORDING_VERSION: u64 = 1;
pub const DEFAULT_SIM_MILLISECONDS_PER_CELL: u64 = 20;
pub const DEFAULT_SIM_SEED: u64 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub enum SimRecordingStartKind {
    #[serde(rename = "new-game")]
    NewGame,
    #[serde(rename = "snapshot")]
    Snapshot,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct SimRecordingStart {
    pub kind: SimRecordingStartKind,
    pub path: String,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SimRecordingOpening {
    pub game: String,
    pub start: SimRecordingStart,
    #[serde(serialize_with = "serialize_js_f64")]
    pub milliseconds_per_cell: f64,
    pub encounters: Option<i64>,
    pub seed: i64,
    pub with_flag_graph: bool,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "method")]
pub enum SimCall {
    #[serde(rename = "send")]
    Send {
        op: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        fields: Option<Fields>,
        #[serde(rename = "waitMs", skip_serializing_if = "Option::is_none")]
        wait_ms: Option<u64>,
    },
    #[serde(rename = "query")]
    Query {
        query: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        fields: Option<Fields>,
    },
    #[serde(rename = "sleep")]
    Sleep { ms: u64 },
    #[serde(rename = "now")]
    Now,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "method")]
pub enum SimReplayCall {
    #[serde(rename = "send")]
    Send {
        op: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        fields: Option<Fields>,
        #[serde(rename = "waitMs", skip_serializing_if = "Option::is_none")]
        wait_ms: Option<u64>,
    },
    #[serde(rename = "query")]
    Query {
        query: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        fields: Option<Fields>,
    },
    #[serde(rename = "sleep")]
    Sleep { ms: u64 },
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SimRecordedCall {
    pub call: SimCall,
    pub reply: Value,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SimRecording {
    pub version: u64,
    pub opening: SimRecordingOpening,
    pub calls: Vec<SimRecordedCall>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SimReplayStep {
    pub step: usize,
    pub call: SimReplayCall,
    pub reply: Value,
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("{0}")]
pub struct SimRecordingError(pub String);

impl SimRecordingError {
    fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

#[derive(Debug, PartialEq, Eq, Error)]
pub enum SimReplayError {
    #[error(transparent)]
    GameIo(#[from] GameIoError),
    #[error("{0}")]
    ReplyMismatch(String),
}

/// Wraps one `GameIO`; failed operations are returned without a successful call being appended.
pub struct RecordingGameIO<I> {
    io: I,
    calls: Mutex<Vec<SimRecordedCall>>,
}

impl<I> RecordingGameIO<I> {
    pub fn new(io: I) -> Self {
        Self {
            io,
            calls: Mutex::new(Vec::new()),
        }
    }

    pub fn calls(&self) -> Vec<SimRecordedCall> {
        self.lock_calls().clone()
    }

    pub fn take_calls(&self) -> Vec<SimRecordedCall> {
        std::mem::take(&mut *self.lock_calls())
    }

    fn lock_calls(&self) -> MutexGuard<'_, Vec<SimRecordedCall>> {
        self.calls.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn push(&self, call: SimCall, reply: Value) {
        self.lock_calls().push(SimRecordedCall { call, reply });
    }
}

pub fn record_game_io<I: GameIO>(io: I) -> RecordingGameIO<I> {
    RecordingGameIO::new(io)
}

#[async_trait]
impl<I: GameIO> GameIO for RecordingGameIO<I> {
    async fn send(
        &self,
        op: &str,
        fields: Option<Fields>,
        wait_ms: Option<u64>,
        cancellation: &CancellationToken,
    ) -> Result<Reply, GameIoError> {
        let call = SimCall::Send {
            op: op.to_owned(),
            fields: fields.clone(),
            wait_ms,
        };
        let reply = self.io.send(op, fields, wait_ms, cancellation).await?;
        self.push(call, Value::Object(reply.clone()));
        Ok(reply)
    }

    async fn query(
        &self,
        query: &str,
        fields: Option<Fields>,
        cancellation: &CancellationToken,
    ) -> Result<Reply, GameIoError> {
        let call = SimCall::Query {
            query: query.to_owned(),
            fields: fields.clone(),
        };
        let reply = self.io.query(query, fields, cancellation).await?;
        self.push(call, Value::Object(reply.clone()));
        Ok(reply)
    }

    async fn run_ps(
        &self,
        script: &str,
        cancellation: &CancellationToken,
    ) -> Result<String, GameIoError> {
        self.io.run_ps(script, cancellation).await
    }

    async fn sleep(&self, ms: u64, cancellation: &CancellationToken) -> Result<(), GameIoError> {
        self.io.sleep(ms, cancellation).await?;
        self.push(SimCall::Sleep { ms }, Value::Null);
        Ok(())
    }

    fn now(&self) -> f64 {
        let reply = self.io.now();
        self.push(SimCall::Now, js_number_value(reply));
        reply
    }
}

fn js_number_value(value: f64) -> Value {
    if !value.is_finite() {
        return Value::Null;
    }
    if value == 0.0 {
        return Value::from(0);
    }
    if value.fract() == 0.0 {
        if value >= 0.0 && value <= u64::MAX as f64 {
            return Value::from(value as u64);
        }
        if value >= i64::MIN as f64 && value <= i64::MAX as f64 {
            return Value::from(value as i64);
        }
    }
    Value::from(value)
}

fn serialize_js_f64<S>(value: &f64, serializer: S) -> Result<S::Ok, S::Error>
where
    S: Serializer,
{
    js_number_value(*value).serialize(serializer)
}

fn require_string(value: Option<&Value>, label: &str) -> Result<String, SimRecordingError> {
    match value.and_then(Value::as_str) {
        Some(text) if !text.is_empty() => Ok(text.to_owned()),
        _ => Err(SimRecordingError::new(format!("{label} 不是非空字符串"))),
    }
}

fn require_number(value: Option<&Value>, label: &str) -> Result<f64, SimRecordingError> {
    match value.and_then(Value::as_f64) {
        Some(number) if number.is_finite() => Ok(number),
        _ => Err(SimRecordingError::new(format!("{label} 不是有限数值"))),
    }
}

fn require_integer(value: Option<&Value>, label: &str) -> Result<i64, SimRecordingError> {
    let parsed = require_number(value, label)?;
    if parsed.fract() != 0.0 || parsed < i64::MIN as f64 || parsed > i64::MAX as f64 {
        return Err(SimRecordingError::new(format!("{label} 不是整数")));
    }
    Ok(parsed as i64)
}

fn require_milliseconds(value: Option<&Value>, label: &str) -> Result<u64, SimRecordingError> {
    let parsed = require_number(value, label)?;
    if parsed.fract() != 0.0 || parsed < 0.0 || parsed > u64::MAX as f64 {
        return Err(SimRecordingError::new(format!("{label} 不是整数")));
    }
    Ok(parsed as u64)
}

fn require_reply(value: Option<&Value>, label: &str) -> Result<Reply, SimRecordingError> {
    value
        .and_then(Value::as_object)
        .cloned()
        .ok_or_else(|| SimRecordingError::new(format!("{label} 不是回复对象")))
}

fn parse_start(value: Option<&Value>) -> Result<SimRecordingStart, SimRecordingError> {
    let start = value
        .and_then(Value::as_object)
        .ok_or_else(|| SimRecordingError::new("录像的 opening.start 不是对象"))?;
    let kind = match start.get("kind").and_then(Value::as_str) {
        Some("new-game") => SimRecordingStartKind::NewGame,
        Some("snapshot") => SimRecordingStartKind::Snapshot,
        _ => {
            return Err(SimRecordingError::new(
                "录像的 opening.start.kind 不是 new-game 或 snapshot",
            ));
        }
    };
    let path = require_string(start.get("path"), "录像的 opening.start.path")?;
    if Path::new(&path).is_absolute() {
        return Err(SimRecordingError::new("录像的起点路径必须相对 .deps"));
    }
    Ok(SimRecordingStart { kind, path })
}

fn parse_opening(value: Option<&Value>) -> Result<SimRecordingOpening, SimRecordingError> {
    let opening = value
        .and_then(Value::as_object)
        .ok_or_else(|| SimRecordingError::new("录像的 opening 不是对象"))?;
    let milliseconds_per_cell = require_number(
        opening.get("millisecondsPerCell"),
        "录像的 opening.millisecondsPerCell",
    )?;
    if milliseconds_per_cell <= 0.0 {
        return Err(SimRecordingError::new("录像的每格毫秒数必须大于 0"));
    }
    let encounters = match opening.get("encounters") {
        Some(Value::Null) => None,
        value => Some(require_integer(value, "录像的 opening.encounters")?),
    };
    if encounters.is_some_and(|value| value < 0) {
        return Err(SimRecordingError::new("录像的遇敌步数不能为负数"));
    }
    let game = require_string(opening.get("game"), "录像的 opening.game")?;
    let start = parse_start(opening.get("start"))?;
    let seed = require_integer(opening.get("seed"), "录像的 opening.seed")?;
    let with_flag_graph = opening
        .get("withFlagGraph")
        .and_then(Value::as_bool)
        .ok_or_else(|| SimRecordingError::new("录像的 opening.withFlagGraph 不是布尔值"))?;
    Ok(SimRecordingOpening {
        game,
        start,
        milliseconds_per_cell,
        encounters,
        seed,
        with_flag_graph,
    })
}

fn optional_fields(
    call: &Map<String, Value>,
    label: &str,
) -> Result<Option<Fields>, SimRecordingError> {
    match call.get("fields") {
        None => Ok(None),
        value => require_reply(value, &format!("{label}.fields")).map(Some),
    }
}

fn parse_call(value: &Value, index: usize) -> Result<SimRecordedCall, SimRecordingError> {
    let label = format!("录像第 {} 步", index + 1);
    let entry = value.as_object();
    let call = entry
        .and_then(|entry| entry.get("call"))
        .and_then(Value::as_object)
        .ok_or_else(|| SimRecordingError::new(format!("{label} 不是 call/reply 对象")))?;
    let reply = entry.and_then(|entry| entry.get("reply"));
    match call.get("method").and_then(Value::as_str) {
        Some("send") => {
            let fields = optional_fields(call, &label)?;
            let wait_ms = match call.get("waitMs") {
                None => None,
                value => Some(require_milliseconds(value, &format!("{label}.waitMs"))?),
            };
            let op = require_string(call.get("op"), &format!("{label}.op"))?;
            let reply = require_reply(reply, &format!("{label}.reply"))?;
            Ok(SimRecordedCall {
                call: SimCall::Send {
                    op,
                    fields,
                    wait_ms,
                },
                reply: Value::Object(reply),
            })
        }
        Some("query") => {
            let fields = optional_fields(call, &label)?;
            let query = require_string(call.get("query"), &format!("{label}.query"))?;
            let reply = require_reply(reply, &format!("{label}.reply"))?;
            Ok(SimRecordedCall {
                call: SimCall::Query { query, fields },
                reply: Value::Object(reply),
            })
        }
        Some("sleep") => {
            if reply != Some(&Value::Null) {
                return Err(SimRecordingError::new(format!("{label}.reply 不是 null")));
            }
            let ms = require_milliseconds(call.get("ms"), &format!("{label}.ms"))?;
            Ok(SimRecordedCall {
                call: SimCall::Sleep { ms },
                reply: Value::Null,
            })
        }
        Some("now") => {
            let number = require_number(reply, &format!("{label}.reply"))?;
            Ok(SimRecordedCall {
                call: SimCall::Now,
                reply: js_number_value(number),
            })
        }
        _ => Err(SimRecordingError::new(format!(
            "{label} 的 method 不是 send/query/sleep/now"
        ))),
    }
}

pub fn parse_sim_recording(value: Value) -> Result<SimRecording, SimRecordingError> {
    let recording = value
        .as_object()
        .ok_or_else(|| SimRecordingError::new("假游戏录像不是 JSON 对象"))?;
    if recording.get("version").and_then(Value::as_f64) != Some(1.0) {
        return Err(SimRecordingError::new(format!(
            "假游戏录像的 version 不是 {SIM_RECORDING_VERSION}"
        )));
    }
    let calls = recording
        .get("calls")
        .and_then(Value::as_array)
        .ok_or_else(|| SimRecordingError::new("假游戏录像的 calls 不是数组"))?;
    let opening = parse_opening(recording.get("opening"))?;
    let calls = calls
        .iter()
        .enumerate()
        .map(|(index, call)| parse_call(call, index))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(SimRecording {
        version: SIM_RECORDING_VERSION,
        opening,
        calls,
    })
}

pub async fn read_sim_recording(
    path: impl AsRef<Path>,
    cancellation: &CancellationToken,
) -> Result<SimRecording, SimRecordingError> {
    let path = path.as_ref();
    let displayed = path.display().to_string();
    let body = match cancellation
        .run_until_cancelled(tokio::fs::read_to_string(path))
        .await
    {
        Some(Ok(body)) => body,
        Some(Err(error)) => {
            return Err(SimRecordingError::new(format!(
                "读不了假游戏录像 {displayed}：{error}"
            )));
        }
        None => {
            return Err(SimRecordingError::new(format!(
                "读不了假游戏录像 {displayed}：操作已取消"
            )));
        }
    };
    let parsed = match serde_json::from_str(&body) {
        Ok(parsed) => parsed,
        Err(error) => {
            return Err(SimRecordingError::new(format!(
                "读不了假游戏录像 {displayed}：{error}"
            )));
        }
    };
    parse_sim_recording(parsed).map_err(|error| {
        SimRecordingError::new(format!("假游戏录像 {displayed} 格式不对：{error}"))
    })
}

fn absolute_lexical(path: &Path) -> Result<PathBuf, SimRecordingError> {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map_err(|error| SimRecordingError::new(format!("解析不了当前目录：{error}")))?
            .join(path)
    };
    let mut normalized = PathBuf::new();
    for component in absolute.components() {
        match component {
            Component::Prefix(_) | Component::RootDir | Component::Normal(_) => {
                normalized.push(component.as_os_str());
            }
            Component::CurDir => {}
            Component::ParentDir => {
                normalized.pop();
            }
        }
    }
    Ok(normalized)
}

pub fn path_relative_to_deps(
    path: impl AsRef<Path>,
    deps: impl AsRef<Path>,
) -> Result<String, SimRecordingError> {
    let path = path.as_ref();
    let target = absolute_lexical(path)?;
    let deps = absolute_lexical(deps.as_ref())?;
    let relative = target
        .strip_prefix(&deps)
        .ok()
        .filter(|path| !path.as_os_str().is_empty());
    match relative {
        Some(relative) => Ok(relative.to_string_lossy().into_owned()),
        None => Err(SimRecordingError::new(format!(
            "路径 {} 不在 .deps 里面，不能写进假游戏录像",
            path.display()
        ))),
    }
}

fn short_json(value: &Value) -> String {
    let body = value.to_string();
    let utf16 = body.encode_utf16().collect::<Vec<_>>();
    if utf16.len() <= 500 {
        body
    } else {
        format!("{}…", String::from_utf16_lossy(&utf16[..500]))
    }
}

fn replay_call(call: &SimCall) -> Option<SimReplayCall> {
    match call {
        SimCall::Send {
            op,
            fields,
            wait_ms,
        } => Some(SimReplayCall::Send {
            op: op.clone(),
            fields: fields.clone(),
            wait_ms: *wait_ms,
        }),
        SimCall::Query { query, fields } => Some(SimReplayCall::Query {
            query: query.clone(),
            fields: fields.clone(),
        }),
        SimCall::Sleep { ms } => Some(SimReplayCall::Sleep { ms: *ms }),
        SimCall::Now => None,
    }
}

async fn run_replay_call(
    io: &dyn GameIO,
    call: &SimReplayCall,
    cancellation: &CancellationToken,
) -> Result<Value, GameIoError> {
    match call {
        SimReplayCall::Send {
            op,
            fields,
            wait_ms,
        } => io
            .send(op, fields.clone(), *wait_ms, cancellation)
            .await
            .map(Value::Object),
        SimReplayCall::Query { query, fields } => io
            .query(query, fields.clone(), cancellation)
            .await
            .map(Value::Object),
        SimReplayCall::Sleep { ms } => {
            io.sleep(*ms, cancellation).await?;
            Ok(Value::Null)
        }
    }
}

/// Replays all calls except `now`, checking each reply before the next state-changing call.
pub async fn replay_game_io(
    io: &dyn GameIO,
    calls: &[SimRecordedCall],
    cancellation: &CancellationToken,
) -> Result<Vec<SimReplayStep>, SimReplayError> {
    let mut output = Vec::new();
    for (index, recorded) in calls.iter().enumerate() {
        let Some(call) = replay_call(&recorded.call) else {
            continue;
        };
        let reply = run_replay_call(io, &call, cancellation).await?;
        if reply != recorded.reply {
            let method = match call {
                SimReplayCall::Send { .. } => "send",
                SimReplayCall::Query { .. } => "query",
                SimReplayCall::Sleep { .. } => "sleep",
            };
            return Err(SimReplayError::ReplyMismatch(format!(
                "假游戏重放第 {} 步（{method}）回复不一致：录像 {}，重放 {}",
                index + 1,
                short_json(&recorded.reply),
                short_json(&reply)
            )));
        }
        output.push(SimReplayStep {
            step: index + 1,
            call,
            reply,
        });
    }
    Ok(output)
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use async_trait::async_trait;
    use serde_json::{Map, Value, json};
    use tokio_util::sync::CancellationToken;

    use super::{
        SimCall, SimRecordingError, parse_sim_recording, path_relative_to_deps, read_sim_recording,
        record_game_io, replay_game_io,
    };
    use crate::types::{Fields, GameIO, GameIoError, Reply};

    struct FixtureGameIO {
        clock_ms: Mutex<f64>,
        send_count: AtomicUsize,
    }

    impl FixtureGameIO {
        fn new() -> Self {
            Self {
                clock_ms: Mutex::new(40.0),
                send_count: AtomicUsize::new(0),
            }
        }
    }

    #[async_trait]
    impl GameIO for FixtureGameIO {
        async fn send(
            &self,
            op: &str,
            fields: Option<Fields>,
            wait_ms: Option<u64>,
            _cancellation: &CancellationToken,
        ) -> Result<Reply, GameIoError> {
            let send_count = self.send_count.fetch_add(1, Ordering::SeqCst) + 1;
            let mut reply = Map::new();
            reply.insert("ok".to_owned(), Value::Bool(true));
            reply.insert("op".to_owned(), Value::String(op.to_owned()));
            reply.insert(
                "fields".to_owned(),
                Value::Object(fields.unwrap_or_default()),
            );
            reply.insert(
                "waitMs".to_owned(),
                wait_ms.map_or(Value::Null, Value::from),
            );
            reply.insert("sendCount".to_owned(), Value::from(send_count));
            Ok(reply)
        }

        async fn query(
            &self,
            query: &str,
            fields: Option<Fields>,
            _cancellation: &CancellationToken,
        ) -> Result<Reply, GameIoError> {
            let mut reply = Map::new();
            reply.insert("ok".to_owned(), Value::Bool(true));
            reply.insert("query".to_owned(), Value::String(query.to_owned()));
            reply.insert(
                "fields".to_owned(),
                Value::Object(fields.unwrap_or_default()),
            );
            Ok(reply)
        }

        async fn run_ps(
            &self,
            script: &str,
            _cancellation: &CancellationToken,
        ) -> Result<String, GameIoError> {
            Ok(format!("fixture:{script}"))
        }

        async fn sleep(
            &self,
            ms: u64,
            _cancellation: &CancellationToken,
        ) -> Result<(), GameIoError> {
            let mut clock = self
                .clock_ms
                .lock()
                .unwrap_or_else(|error| error.into_inner());
            *clock += ms as f64;
            Ok(())
        }

        fn now(&self) -> f64 {
            *self
                .clock_ms
                .lock()
                .unwrap_or_else(|error| error.into_inner())
        }
    }

    async fn record_five_calls() -> super::RecordingGameIO<FixtureGameIO> {
        let recorded = record_game_io(FixtureGameIO::new());
        let cancel = CancellationToken::new();
        recorded
            .send(
                "walk",
                Some(
                    json!({ "x": 2, "y": 3 })
                        .as_object()
                        .cloned()
                        .expect("object"),
                ),
                Some(500),
                &cancel,
            )
            .await
            .expect("walk should succeed");
        recorded
            .query(
                "sample",
                Some(
                    json!({ "detail": true })
                        .as_object()
                        .cloned()
                        .expect("object"),
                ),
                &cancel,
            )
            .await
            .expect("query should succeed");
        recorded.sleep(25, &cancel).await.expect("sleep");
        assert_eq!(recorded.now(), 65.0);
        recorded
            .send("pos", None, None, &cancel)
            .await
            .expect("pos should succeed");
        assert_eq!(recorded.calls().len(), 5);
        recorded
    }

    #[tokio::test]
    async fn recorder_saves_five_calls_and_replay_skips_now() {
        let recorded = record_five_calls().await;
        let calls = recorded.calls();
        assert_eq!(
            serde_json::to_value(&calls[0]).expect("call should serialize"),
            json!({
                "call": {
                    "method": "send",
                    "op": "walk",
                    "fields": { "x": 2, "y": 3 },
                    "waitMs": 500
                },
                "reply": {
                    "ok": true,
                    "op": "walk",
                    "fields": { "x": 2, "y": 3 },
                    "waitMs": 500,
                    "sendCount": 1
                }
            })
        );
        assert_eq!(
            serde_json::to_string(&calls[3]).expect("now should serialize"),
            "{\"call\":{\"method\":\"now\"},\"reply\":65}"
        );

        let replayed = replay_game_io(&FixtureGameIO::new(), &calls, &CancellationToken::new())
            .await
            .expect("replay should match");
        assert_eq!(
            replayed.iter().map(|entry| entry.step).collect::<Vec<_>>(),
            [1, 2, 3, 5]
        );
        assert_eq!(
            replayed
                .iter()
                .map(|entry| entry.reply.clone())
                .collect::<Vec<_>>(),
            calls
                .iter()
                .enumerate()
                .filter(|(index, _)| *index != 3)
                .map(|(_, entry)| entry.reply.clone())
                .collect::<Vec<_>>()
        );
        assert_eq!(
            serde_json::to_value(&replayed[3].call).expect("call should serialize"),
            json!({ "method": "send", "op": "pos" })
        );
    }

    #[tokio::test]
    async fn replay_reports_the_step_whose_recorded_reply_changed() {
        let recorded = record_five_calls().await;
        let mut changed = recorded.calls();
        changed[0]
            .reply
            .as_object_mut()
            .expect("reply object")
            .insert("ok".to_owned(), Value::Bool(false));

        let error = replay_game_io(&FixtureGameIO::new(), &changed, &CancellationToken::new())
            .await
            .expect_err("changed reply should fail");
        assert!(
            error
                .to_string()
                .starts_with("假游戏重放第 1 步（send）回复不一致：")
        );
    }

    #[test]
    fn parser_reports_typescript_error_messages_and_omits_absent_options() {
        let mut value = json!({
            "version": 1,
            "opening": {
                "game": "ff5",
                "start": { "kind": "new-game", "path": "sim/start.json" },
                "millisecondsPerCell": 20,
                "encounters": null,
                "seed": 1,
                "withFlagGraph": true
            },
            "calls": [
                { "call": { "method": "send", "op": "pos" }, "reply": { "ok": true } },
                { "call": { "method": "now" }, "reply": 65.0 }
            ]
        });
        let parsed = parse_sim_recording(value.clone()).expect("recording should parse");
        assert_eq!(
            parsed.calls[0].call,
            SimCall::Send {
                op: "pos".to_owned(),
                fields: None,
                wait_ms: None,
            }
        );
        assert_eq!(
            serde_json::to_string(&parsed.calls[1]).expect("now should serialize"),
            "{\"call\":{\"method\":\"now\"},\"reply\":65}"
        );

        value["version"] = json!(2);
        assert_eq!(
            parse_sim_recording(value),
            Err(SimRecordingError("假游戏录像的 version 不是 1".to_owned()))
        );
    }

    #[test]
    fn paths_must_be_strictly_inside_deps() {
        let deps = std::env::temp_dir().join("ffpr-recording-path-test");
        let inside = deps.join("parity").join("sim").join("chapter.json");
        assert_eq!(
            path_relative_to_deps(&inside, &deps).expect("inside path"),
            "parity/sim/chapter.json"
        );
        assert!(path_relative_to_deps(&deps, &deps).is_err());
        assert!(path_relative_to_deps(deps.join("..").join("outside.json"), &deps).is_err());
    }

    #[tokio::test]
    async fn real_recording_round_trips_through_normalized_json() {
        let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../.deps/parity/sim/ff5-chapter-1.json");
        if !path.exists() {
            eprintln!("跳过：没有 .deps/parity/sim/ff5-chapter-1.json");
            return;
        }
        let original = tokio::fs::read_to_string(&path)
            .await
            .expect("real recording should be readable");
        let original_value: Value = serde_json::from_str(&original).expect("real recording JSON");
        let recording = read_sim_recording(&path, &CancellationToken::new())
            .await
            .expect("real recording should parse");
        assert_eq!(
            serde_json::to_string(&recording).expect("recording should serialize"),
            serde_json::to_string(&original_value).expect("original should normalize")
        );
    }
}
