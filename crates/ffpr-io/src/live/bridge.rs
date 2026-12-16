//! Local loopback link to the in-game FFPR bridge plugin (`docs/rust-plan.md` §1 & R5).
//!
//! Corresponds to `src/io/live/bridge.ts` in local-only mode: HTTP `/v1/health` checks, one
//! kept-open `/v1/query` WebSocket, one `/v1/command` WebSocket for key commands, and `/v1/stream`
//! for every record the bridge writes. The address is fixed to `127.0.0.1` with per-game ports
//! (FF5 `47800`, FFN `4780N`), and the Bearer token stays private inside this module and never
//! appears in error messages, logs, or `Debug` output.

use std::collections::{HashMap, VecDeque};
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex as StdMutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use ffpr_data::shared::{Env, Json, UnknownGame, by_key};
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;
use tokio::sync::{Mutex as AsyncMutex, mpsc, oneshot};
use tokio::time::Instant;
use tokio_tungstenite::connect_async_with_config;
use tokio_tungstenite::tungstenite::Error as WsError;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::error::ProtocolError;
use tokio_tungstenite::tungstenite::http::header::{AUTHORIZATION, HeaderValue};
use tokio_tungstenite::tungstenite::protocol::Message;
use tokio_util::sync::CancellationToken;

/// Default bridge port (FF5 keeps 47800; FF1..FF4 and FF6 use `4780N`).
pub const DEFAULT_PORT: u16 = 47800;

/// Connection and HTTP health timeout, matching TS `CONNECT_TIMEOUT_MS`.
pub const CONNECT_TIMEOUT: Duration = Duration::from_millis(2_000);

/// Default `/v1/query` and `/v1/command` reply timeout, matching TS `QUERY_TIMEOUT_MS`.
pub const QUERY_TIMEOUT: Duration = Duration::from_millis(5_000);

/// Default `GAME_HOST_ROOT` directory on the Windows game host when unset.
pub const DEFAULT_GAME_HOST_ROOT: &str = "C:/ffpr";

/// Grace window for sending a WebSocket Close frame before dropping the socket.
const CLOSE_FLUSH_TIMEOUT: Duration = Duration::from_millis(100);

/// Returns the local bridge port for a Pixel Remaster title key (case-insensitive).
///
/// Mirrors `bridge/src/Plugin.cs` and `src/io/live/bridge.ts` (task 21): FF5 keeps `47800`,
/// while FF1–FF4 and FF6 listen on `47801`–`47804` and `47806`.
pub fn bridge_port(game: &str) -> Result<u16, UnknownGame> {
    let info = by_key(game)?;
    Ok(match info.key {
        "ff1" => 47801,
        "ff2" => 47802,
        "ff3" => 47803,
        "ff4" => 47804,
        "ff5" => 47800,
        "ff6" => 47806,
        _ => DEFAULT_PORT,
    })
}

/// Options for loading a local [`BridgeLink`].
#[derive(Debug, Clone, Default)]
pub struct BridgeLoadOptions {
    /// Game key (`"ff1"`..`"ff6"`) used to pick the default loopback port when `port` and `url`
    /// are omitted.
    pub game: Option<String>,
    /// Explicit bridge port on `127.0.0.1` (overrides `game` and [`DEFAULT_PORT`]).
    pub port: Option<u16>,
    /// Explicit base URL (overrides `port` and `game`; tests use it for a fake bridge).
    pub url: Option<String>,
    /// Environment lookup; defaults to [`Env::process()`] when `None`.
    pub env: Option<Env>,
}

/// Errors produced by [`BridgeLink`] and [`BridgeStream`].
///
/// Mirrors TS `LinkError` together with cancellation (`AbortError`). Callers that need to
/// distinguish cancellation from transport errors can inspect [`LinkError::is_cancelled`].
#[derive(Debug, Error)]
pub enum LinkError {
    /// Operation was cancelled via a [`CancellationToken`].
    #[error("操作已取消")]
    Cancelled,

    /// Unknown game key or missing/invalid local `bridge.json` token configuration.
    #[error("{0}")]
    Config(String),

    /// Failed to connect to an HTTP or WebSocket endpoint.
    #[error("连不上 {url}:{detail}")]
    Connect { url: String, detail: String },

    /// `/v1/health` returned a status code other than 200.
    #[error("/v1/health 返回 {status}")]
    HttpStatus { status: u16 },

    /// `/v1/health` returned a body that could not be decoded as JSON.
    #[error("读不懂 /v1/health 的回复:{detail}")]
    HealthBody { detail: String },

    /// A `/v1/query` or `/v1/command` round trip failed even after the single reconnect.
    #[error("{path} {op} 失败:{detail}")]
    RequestFailed {
        path: String,
        op: String,
        detail: String,
    },

    /// A `/v1/stream` connection closed, errored, or yielded a malformed frame.
    #[error("{0}")]
    Stream(String),
}

impl LinkError {
    /// Returns `true` when this error represents caller cancellation.
    pub fn is_cancelled(&self) -> bool {
        matches!(self, Self::Cancelled)
    }
}

/// Wrapper keeping the Bearer token out of `Debug` output and accidental `Display` formatting.
#[derive(Clone)]
struct SecretToken(String);

impl SecretToken {
    fn new(raw: String) -> Self {
        Self(raw)
    }

    fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for SecretToken {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[REDACTED]")
    }
}

enum SocketCmd {
    Send {
        text: String,
        ack: oneshot::Sender<Result<(), String>>,
    },
}

enum RecvError {
    Cancelled,
    Timeout,
    Failed(String),
}

struct ManagedSocket {
    tx: mpsc::UnboundedSender<SocketCmd>,
    rx: mpsc::UnboundedReceiver<Result<String, String>>,
    closed: Arc<AtomicBool>,
    shutdown: CancellationToken,
}

impl ManagedSocket {
    fn is_open(&self) -> bool {
        !self.closed.load(Ordering::Acquire) && !self.shutdown.is_cancelled()
    }

    fn shutdown_token(&self) -> CancellationToken {
        self.shutdown.clone()
    }

    fn close(&self) {
        self.closed.store(true, Ordering::Release);
        self.shutdown.cancel();
    }

    async fn send(&self, text: String, cancel: &CancellationToken) -> Result<(), RecvError> {
        if cancel.is_cancelled() {
            return Err(RecvError::Cancelled);
        }
        let (ack_tx, ack_rx) = oneshot::channel();
        if self.tx.send(SocketCmd::Send { text, ack: ack_tx }).is_err() {
            return Err(RecvError::Failed("连接断开(code 1006)".to_owned()));
        }
        tokio::select! {
            biased;
            _ = cancel.cancelled() => Err(RecvError::Cancelled),
            res = ack_rx => match res {
                Ok(Ok(())) => Ok(()),
                Ok(Err(msg)) => Err(RecvError::Failed(msg)),
                Err(_) => Err(RecvError::Failed("连接断开(code 1006)".to_owned())),
            }
        }
    }

    async fn recv(
        &mut self,
        timeout: Option<Duration>,
        cancel: &CancellationToken,
    ) -> Result<String, RecvError> {
        if cancel.is_cancelled() {
            return Err(RecvError::Cancelled);
        }
        match timeout {
            Some(limit) => {
                let sleep = tokio::time::sleep(limit);
                tokio::pin!(sleep);
                tokio::select! {
                    biased;
                    _ = cancel.cancelled() => Err(RecvError::Cancelled),
                    item = self.rx.recv() => match item {
                        Some(Ok(text)) => Ok(text),
                        Some(Err(msg)) => Err(RecvError::Failed(msg)),
                        None => Err(RecvError::Failed("连接断开(code 1006)".to_owned())),
                    },
                    _ = &mut sleep => Err(RecvError::Timeout),
                }
            }
            None => {
                tokio::select! {
                    biased;
                    _ = cancel.cancelled() => Err(RecvError::Cancelled),
                    item = self.rx.recv() => match item {
                        Some(Ok(text)) => Ok(text),
                        Some(Err(msg)) => Err(RecvError::Failed(msg)),
                        None => Err(RecvError::Failed("连接断开(code 1006)".to_owned())),
                    },
                }
            }
        }
    }
}

impl Drop for ManagedSocket {
    fn drop(&mut self) {
        self.close();
    }
}

struct AskState {
    /// One kept-open socket per path, so command and query never share a request stream.
    sockets: HashMap<String, ManagedSocket>,
    next_id: u64,
}

impl AskState {
    fn new() -> Self {
        Self {
            sockets: HashMap::new(),
            next_id: 1,
        }
    }
}

/// Maximum number of recent virtual-gamepad inputs retained per live bridge link.
pub const RECENT_INPUT_LIMIT: usize = 30;

/// One virtual-gamepad input sent to the live bridge plugin.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecentInput {
    pub key: String,
    pub at: String,
}

/// Fixed-capacity ring buffer recording recent virtual-gamepad inputs without altering behavior.
#[derive(Debug, Default)]
pub struct RecentInputBuffer {
    entries: StdMutex<VecDeque<RecentInput>>,
}

impl RecentInputBuffer {
    /// Creates an empty ring buffer capped at [`RECENT_INPUT_LIMIT`] entries.
    pub fn new() -> Self {
        Self {
            entries: StdMutex::new(VecDeque::with_capacity(RECENT_INPUT_LIMIT)),
        }
    }

    /// Appends one input entry, evicting the oldest entry once [`RECENT_INPUT_LIMIT`] is reached.
    pub fn push(&self, key: impl Into<String>, at: impl Into<String>) {
        let mut entries = self.entries.lock().unwrap_or_else(|err| err.into_inner());
        if entries.len() >= RECENT_INPUT_LIMIT {
            entries.pop_front();
        }
        entries.push_back(RecentInput {
            key: key.into(),
            at: at.into(),
        });
    }

    /// Returns a chronological snapshot of the retained inputs (at most [`RECENT_INPUT_LIMIT`]).
    pub fn snapshot(&self) -> Vec<RecentInput> {
        self.entries
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .iter()
            .cloned()
            .collect()
    }

    /// Records virtual-gamepad inputs from one `/v1/command` request (`keys`, `hold`, `stop`).
    pub fn record_command(&self, op: &str, fields: &Json) {
        let at = format_utc_millis_now();
        match op {
            "keys" => match fields.get("keys") {
                Some(Value::Array(items)) => {
                    for item in items {
                        if let Some(key) = item.as_str() {
                            self.push(key, at.clone());
                        }
                    }
                }
                Some(Value::String(key)) => {
                    self.push(key, at);
                }
                _ => {}
            },
            "hold" => {
                if let Some(key) = fields.get("key").and_then(Value::as_str) {
                    let down = fields.get("down") == Some(&Value::Bool(true));
                    let label = if down {
                        format!("{key}:down")
                    } else {
                        format!("{key}:up")
                    };
                    self.push(label, at);
                }
            }
            "stop" => {
                self.push("stop", at);
            }
            // The bridge walks the path itself with the virtual gamepad; record it as one entry.
            "walkpath" => {
                let steps = fields
                    .get("path")
                    .and_then(Value::as_array)
                    .map_or(0, Vec::len);
                self.push(format!("walkpath:{steps}"), at);
            }
            _ => {}
        }
    }
}

fn format_utc_millis_now() -> String {
    let since_epoch = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or(Duration::ZERO);
    format_utc_millis(since_epoch)
}

fn format_utc_millis(duration_since_epoch: Duration) -> String {
    let total_secs = duration_since_epoch.as_secs();
    let millis = duration_since_epoch.subsec_millis();
    let days = (total_secs / 86_400) as i64;
    let secs_of_day = total_secs % 86_400;
    let hour = secs_of_day / 3_600;
    let minute = (secs_of_day % 3_600) / 60;
    let second = secs_of_day % 60;

    // Howard Hinnant's civil-from-days algorithm (days since 1970-01-01).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + i64::from(month <= 2);

    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}.{millis:03}Z")
}

/// Loopback client for the game's bridge plugin (`/v1/health`, `/v1/query`, `/v1/command`, and
/// `/v1/stream`).
pub struct BridgeLink {
    url: String,
    token: SecretToken,
    connect_timeout: Duration,
    query_timeout: Duration,
    http: StdMutex<Option<reqwest::Client>>,
    ask_lock: AsyncMutex<AskState>,
    /// Mirror of active socket shutdown tokens so [`BridgeLink::close`] stays synchronous.
    shutdown_handles: StdMutex<HashMap<String, CancellationToken>>,
    /// Fixed-length history of the most recent virtual-gamepad inputs sent through this link.
    recent_inputs: RecentInputBuffer,
}

impl fmt::Debug for BridgeLink {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BridgeLink")
            .field("url", &self.url)
            .field("token", &self.token)
            .field("connect_timeout", &self.connect_timeout)
            .field("query_timeout", &self.query_timeout)
            .finish()
    }
}

impl BridgeLink {
    /// Creates a link directly from a base HTTP URL and Bearer token.
    pub fn new(url: impl Into<String>, token: impl Into<String>) -> Self {
        let normalized = url.into().trim_end_matches('/').to_owned();
        Self {
            url: normalized,
            token: SecretToken::new(token.into()),
            connect_timeout: CONNECT_TIMEOUT,
            query_timeout: QUERY_TIMEOUT,
            http: StdMutex::new(None),
            ask_lock: AsyncMutex::new(AskState::new()),
            shutdown_handles: StdMutex::new(HashMap::new()),
            recent_inputs: RecentInputBuffer::new(),
        }
    }

    #[cfg(test)]
    fn with_timeouts(mut self, connect_timeout: Duration, query_timeout: Duration) -> Self {
        self.connect_timeout = connect_timeout;
        self.query_timeout = query_timeout;
        self
    }

    /// Loads a local-mode link: reads `BRIDGE_TOKEN`, or falls back to
    /// `<GAME_HOST_ROOT or C:/ffpr>/bridge.json`'s `token` field, targeting `127.0.0.1`.
    pub async fn load(
        options: BridgeLoadOptions,
        cancel: &CancellationToken,
    ) -> Result<Self, LinkError> {
        if cancel.is_cancelled() {
            return Err(LinkError::Cancelled);
        }
        let url = resolve_local_url(&options)?;
        let env = options.env.unwrap_or_else(Env::process);
        let token = match env.get("BRIDGE_TOKEN").map(|v| v.trim().to_owned()) {
            Some(value) if !value.is_empty() => value,
            _ => {
                let root = env
                    .get("GAME_HOST_ROOT")
                    .map(|v| v.trim().to_owned())
                    .filter(|v| !v.is_empty())
                    .unwrap_or_else(|| DEFAULT_GAME_HOST_ROOT.to_owned());
                let path = PathBuf::from(root).join("bridge.json");
                read_local_token(&path, cancel).await?
            }
        };
        Ok(Self::new(url, token))
    }

    /// Base HTTP URL without trailing slashes (e.g. `http://127.0.0.1:47800`).
    pub fn url(&self) -> &str {
        &self.url
    }

    /// One `/v1/query` round trip; reconnects once when the socket drops or times out.
    pub async fn query(
        &self,
        op: &str,
        fields: &Json,
        cancel: &CancellationToken,
    ) -> Result<Json, LinkError> {
        self.ask("/v1/query", op, fields, self.query_timeout, cancel)
            .await
    }

    /// One key command (`keys`, `hold`, `status`, `stop`, `walkpath`) with the default 5 s timeout.
    pub async fn command(
        &self,
        op: &str,
        fields: &Json,
        cancel: &CancellationToken,
    ) -> Result<Json, LinkError> {
        self.command_with_timeout(op, fields, self.query_timeout, cancel)
            .await
    }

    /// One key command with an explicit reply timeout.
    pub async fn command_with_timeout(
        &self,
        op: &str,
        fields: &Json,
        timeout: Duration,
        cancel: &CancellationToken,
    ) -> Result<Json, LinkError> {
        self.recent_inputs.record_command(op, fields);
        self.ask("/v1/command", op, fields, timeout, cancel).await
    }

    /// Returns up to [`RECENT_INPUT_LIMIT`] (30) most recent virtual-gamepad inputs sent through
    /// this link, oldest first.
    pub fn recent_inputs(&self) -> Vec<RecentInput> {
        self.recent_inputs.snapshot()
    }

    /// Opens `/v1/stream` and returns a handle yielding the `hello` record first and every later
    /// record until the caller drops it or `cancel` triggers.
    pub async fn stream(&self, cancel: &CancellationToken) -> Result<BridgeStream, LinkError> {
        if cancel.is_cancelled() {
            return Err(LinkError::Cancelled);
        }
        let url = self.ws_url("/v1/stream");
        let shutdown = cancel.child_token();
        let socket =
            connect_socket(&url, &self.token, self.connect_timeout, cancel, shutdown).await?;
        Ok(BridgeStream {
            socket,
            token: self.token.clone(),
            cancel: cancel.clone(),
        })
    }

    /// Closes any kept-open `/v1/query` and `/v1/command` sockets.
    pub fn close(&self) {
        let handles: Vec<CancellationToken> = {
            let mut guard = self
                .shutdown_handles
                .lock()
                .unwrap_or_else(|err| err.into_inner());
            guard.drain().map(|(_, token)| token).collect()
        };
        for token in handles {
            token.cancel();
        }
        if let Ok(mut state) = self.ask_lock.try_lock() {
            state.sockets.clear();
        }
    }

    /// `GET /v1/health`, allowing 2 seconds; any status other than 200 is a [`LinkError`].
    ///
    /// Deliberately outside the query/command lock: a long command must not delay the pre-step
    /// health check, and health is a single idempotent HTTP request.
    pub async fn health(&self, cancel: &CancellationToken) -> Result<Value, LinkError> {
        if cancel.is_cancelled() {
            return Err(LinkError::Cancelled);
        }
        let url = format!("{}/v1/health", self.url);
        let client = self.http_client(&url)?;
        let auth =
            HeaderValue::from_str(&format!("Bearer {}", self.token.expose())).map_err(|_| {
                LinkError::Connect {
                    url: url.clone(),
                    detail: "Authorization 请求头格式无效".to_owned(),
                }
            })?;

        let deadline = Instant::now() + self.connect_timeout;
        let response = {
            let send_fut = client.get(&url).header(AUTHORIZATION, auth).send();
            let timeout_fut = tokio::time::sleep_until(deadline);
            tokio::select! {
                biased;
                _ = cancel.cancelled() => return Err(LinkError::Cancelled),
                res = send_fut => match res {
                    Ok(resp) => resp,
                    Err(err) => {
                        if cancel.is_cancelled() {
                            return Err(LinkError::Cancelled);
                        }
                        return Err(LinkError::Connect {
                            url,
                            detail: redact_token(&err.to_string(), &self.token),
                        });
                    }
                },
                _ = timeout_fut => {
                    return Err(LinkError::Connect {
                        url,
                        detail: format!("连接超时({}ms)", self.connect_timeout.as_millis()),
                    });
                }
            }
        };

        let status = response.status();
        if status != reqwest::StatusCode::OK {
            return Err(LinkError::HttpStatus {
                status: status.as_u16(),
            });
        }

        let bytes = {
            let bytes_fut = response.bytes();
            let timeout_fut = tokio::time::sleep_until(deadline);
            tokio::select! {
                biased;
                _ = cancel.cancelled() => return Err(LinkError::Cancelled),
                res = bytes_fut => match res {
                    Ok(body) => body,
                    Err(err) => {
                        if cancel.is_cancelled() {
                            return Err(LinkError::Cancelled);
                        }
                        return Err(LinkError::HealthBody {
                            detail: redact_token(&err.to_string(), &self.token),
                        });
                    }
                },
                _ = timeout_fut => {
                    return Err(LinkError::HealthBody {
                        detail: format!("等回复超时({}ms)", self.connect_timeout.as_millis()),
                    });
                }
            }
        };

        serde_json::from_slice(&bytes).map_err(|err| LinkError::HealthBody {
            detail: redact_token(&err.to_string(), &self.token),
        })
    }

    fn http_client(&self, url: &str) -> Result<reqwest::Client, LinkError> {
        let mut guard = self.http.lock().unwrap_or_else(|err| err.into_inner());
        if let Some(client) = guard.as_ref() {
            return Ok(client.clone());
        }
        let client = reqwest::Client::builder()
            .no_proxy()
            .build()
            .map_err(|err| LinkError::Connect {
                url: url.to_owned(),
                detail: redact_token(&err.to_string(), &self.token),
            })?;
        *guard = Some(client.clone());
        Ok(client)
    }

    /// One request/reply round trip on a kept-open socket. Query and command share the lock: the
    /// bridge has one game, so a key command must not interleave with a state read.
    async fn ask(
        &self,
        path: &str,
        op: &str,
        fields: &Json,
        timeout: Duration,
        cancel: &CancellationToken,
    ) -> Result<Json, LinkError> {
        if cancel.is_cancelled() {
            return Err(LinkError::Cancelled);
        }
        let mut state = tokio::select! {
            biased;
            _ = cancel.cancelled() => return Err(LinkError::Cancelled),
            guard = self.ask_lock.lock() => guard,
        };

        let mut last_failure = String::new();
        for _attempt in 0..2 {
            match self
                .ask_once(&mut state, path, op, fields, timeout, cancel)
                .await
            {
                Ok(reply) => return Ok(reply),
                Err(err) => {
                    self.close_socket_locked(&mut state, path);
                    if cancel.is_cancelled() || err.is_cancelled() {
                        return Err(LinkError::Cancelled);
                    }
                    last_failure = err.to_string();
                }
            }
        }
        Err(LinkError::RequestFailed {
            path: path.to_owned(),
            op: op.to_owned(),
            detail: last_failure,
        })
    }

    async fn ask_once(
        &self,
        state: &mut AskState,
        path: &str,
        op: &str,
        fields: &Json,
        timeout: Duration,
        cancel: &CancellationToken,
    ) -> Result<Json, LinkError> {
        self.ensure_socket(state, path, cancel).await?;
        let id = state.next_id;
        state.next_id += 1;

        let mut payload = Json::with_capacity(fields.len() + 2);
        payload.insert("id".to_owned(), Value::from(id));
        payload.insert("op".to_owned(), Value::from(op));
        for (key, value) in fields {
            payload.insert(key.clone(), value.clone());
        }
        let body = serde_json::to_string(&payload)
            .map_err(|err| LinkError::Stream(redact_token(&err.to_string(), &self.token)))?;

        let socket = state
            .sockets
            .get_mut(path)
            .ok_or_else(|| LinkError::Stream("连接断开(code 1006)".to_owned()))?;

        match socket.send(body, cancel).await {
            Ok(()) => {}
            Err(RecvError::Cancelled) => return Err(LinkError::Cancelled),
            Err(RecvError::Timeout) => {
                return Err(LinkError::Stream(format!(
                    "等回复超时({}ms)",
                    timeout.as_millis()
                )));
            }
            Err(RecvError::Failed(msg)) => return Err(LinkError::Stream(msg)),
        }

        let deadline = Instant::now() + timeout;
        loop {
            let now = Instant::now();
            if now >= deadline {
                return Err(LinkError::Stream(format!(
                    "等回复超时({}ms)",
                    timeout.as_millis()
                )));
            }
            let remaining = deadline.saturating_duration_since(now);
            let raw = match socket.recv(Some(remaining), cancel).await {
                Ok(text) => text,
                Err(RecvError::Cancelled) => return Err(LinkError::Cancelled),
                Err(RecvError::Timeout) => {
                    return Err(LinkError::Stream(format!(
                        "等回复超时({}ms)",
                        timeout.as_millis()
                    )));
                }
                Err(RecvError::Failed(msg)) => return Err(LinkError::Stream(msg)),
            };
            let reply = parse_reply(&raw, &self.token).map_err(LinkError::Stream)?;
            // Replies to earlier, timed-out requests may still arrive; skip them.
            if matches_reply_id(&reply, id) {
                return Ok(reply);
            }
        }
    }

    async fn ensure_socket(
        &self,
        state: &mut AskState,
        path: &str,
        cancel: &CancellationToken,
    ) -> Result<(), LinkError> {
        if state.sockets.get(path).is_some_and(ManagedSocket::is_open) {
            return Ok(());
        }
        self.close_socket_locked(state, path);

        let url = self.ws_url(path);
        let shutdown = CancellationToken::new();
        let mut socket =
            connect_socket(&url, &self.token, self.connect_timeout, cancel, shutdown).await?;

        // The bridge sends a hello record first; read it before the first request/reply pair.
        let hello = socket.recv(Some(self.connect_timeout), cancel).await;
        match hello {
            Ok(_) => {
                self.register_shutdown(path, socket.shutdown_token());
                state.sockets.insert(path.to_owned(), socket);
                Ok(())
            }
            Err(RecvError::Cancelled) => {
                socket.close();
                Err(LinkError::Cancelled)
            }
            Err(RecvError::Timeout) => {
                socket.close();
                Err(LinkError::Connect {
                    url,
                    detail: format!("等回复超时({}ms)", self.connect_timeout.as_millis()),
                })
            }
            Err(RecvError::Failed(msg)) => {
                socket.close();
                if cancel.is_cancelled() {
                    Err(LinkError::Cancelled)
                } else {
                    Err(LinkError::Connect { url, detail: msg })
                }
            }
        }
    }

    fn ws_url(&self, path: &str) -> String {
        if let Some(rest) = self.url.strip_prefix("http") {
            format!("ws{rest}{path}")
        } else {
            format!("{}{path}", self.url)
        }
    }

    fn register_shutdown(&self, path: &str, token: CancellationToken) {
        let mut guard = self
            .shutdown_handles
            .lock()
            .unwrap_or_else(|err| err.into_inner());
        if let Some(previous) = guard.insert(path.to_owned(), token) {
            previous.cancel();
        }
    }

    fn close_socket_locked(&self, state: &mut AskState, path: &str) {
        if let Some(token) = self
            .shutdown_handles
            .lock()
            .unwrap_or_else(|err| err.into_inner())
            .remove(path)
        {
            token.cancel();
        }
        if let Some(socket) = state.sockets.remove(path) {
            socket.close();
        }
    }
}

impl Drop for BridgeLink {
    fn drop(&mut self) {
        self.close();
    }
}

/// Active `/v1/stream` subscription yielding JSON object records from the bridge.
///
/// The first record is the bridge's `hello` record. Dropping the stream or triggering the
/// cancellation token closes the underlying WebSocket immediately.
pub struct BridgeStream {
    socket: ManagedSocket,
    token: SecretToken,
    cancel: CancellationToken,
}

impl fmt::Debug for BridgeStream {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BridgeStream")
            .field("open", &self.socket.is_open())
            .finish()
    }
}

impl BridgeStream {
    /// Waits for the next JSON object record from `/v1/stream` with no per-message timeout.
    pub async fn next(&mut self) -> Result<Json, LinkError> {
        match self.socket.recv(None, &self.cancel).await {
            Ok(body) => parse_record(&body, &self.token).map_err(LinkError::Stream),
            Err(RecvError::Cancelled) => {
                self.socket.close();
                Err(LinkError::Cancelled)
            }
            Err(RecvError::Timeout) => {
                self.socket.close();
                Err(LinkError::Stream("连接出错".to_owned()))
            }
            Err(RecvError::Failed(msg)) => {
                self.socket.close();
                if self.cancel.is_cancelled() {
                    Err(LinkError::Cancelled)
                } else {
                    Err(LinkError::Stream(msg))
                }
            }
        }
    }

    /// Closes the stream socket explicitly.
    pub fn close(&mut self) {
        self.socket.close();
    }
}

fn resolve_local_url(options: &BridgeLoadOptions) -> Result<String, LinkError> {
    if let Some(explicit) = options.url.as_deref().map(str::trim)
        && !explicit.is_empty()
    {
        return Ok(explicit.to_owned());
    }
    let port = if let Some(port) = options.port {
        port
    } else if let Some(game) = options.game.as_deref() {
        bridge_port(game).map_err(|err| LinkError::Config(err.to_string()))?
    } else {
        DEFAULT_PORT
    };
    Ok(format!("http://127.0.0.1:{port}"))
}

async fn read_local_token(path: &Path, cancel: &CancellationToken) -> Result<String, LinkError> {
    if cancel.is_cancelled() {
        return Err(LinkError::Cancelled);
    }
    let display = path.display();
    let body = tokio::select! {
        biased;
        _ = cancel.cancelled() => return Err(LinkError::Cancelled),
        res = tokio::fs::read_to_string(path) => match res {
            Ok(text) => text,
            Err(err) => {
                if cancel.is_cancelled() {
                    return Err(LinkError::Cancelled);
                }
                if err.kind() == io::ErrorKind::NotFound {
                    return Err(LinkError::Config(format!(
                        "缺少 {display}:本机模式需要其中的 token 字段,也可以设置 BRIDGE_TOKEN"
                    )));
                }
                return Err(LinkError::Config(format!("读不了 {display}:{err}")));
            }
        }
    };

    let parsed: Value = serde_json::from_str(&body)
        .map_err(|_| LinkError::Config(format!("{display} 不是合法 JSON,读不了 token 字段")))?;

    let Some(obj) = parsed.as_object() else {
        return Err(LinkError::Config(format!("{display} 里缺少 token 字段")));
    };
    let Some(raw_token) = obj.get("token") else {
        return Err(LinkError::Config(format!("{display} 里缺少 token 字段")));
    };
    let Some(token) = raw_token.as_str() else {
        return Err(LinkError::Config(format!(
            "{display} 的 token 字段必须是非空字符串"
        )));
    };
    if token.trim().is_empty() {
        return Err(LinkError::Config(format!(
            "{display} 的 token 字段必须是非空字符串"
        )));
    }
    Ok(token.to_owned())
}

async fn connect_socket(
    url: &str,
    token: &SecretToken,
    connect_timeout: Duration,
    cancel: &CancellationToken,
    shutdown: CancellationToken,
) -> Result<ManagedSocket, LinkError> {
    if cancel.is_cancelled() {
        return Err(LinkError::Cancelled);
    }
    let mut request = url
        .into_client_request()
        .map_err(|err| LinkError::Connect {
            url: url.to_owned(),
            detail: redact_token(&err.to_string(), token),
        })?;
    let auth = HeaderValue::from_str(&format!("Bearer {}", token.expose())).map_err(|_| {
        LinkError::Connect {
            url: url.to_owned(),
            detail: "Authorization 请求头格式无效".to_owned(),
        }
    })?;
    request.headers_mut().insert(AUTHORIZATION, auth);

    let connect_fut = connect_async_with_config(request, None, true);
    let sleep_fut = tokio::time::sleep(connect_timeout);
    let (mut ws_stream, _response) = tokio::select! {
        biased;
        _ = cancel.cancelled() => return Err(LinkError::Cancelled),
        res = connect_fut => match res {
            Ok(pair) => pair,
            Err(err) => {
                if cancel.is_cancelled() {
                    return Err(LinkError::Cancelled);
                }
                return Err(LinkError::Connect {
                    url: url.to_owned(),
                    detail: format_ws_connect_error(&err, token),
                });
            }
        },
        _ = sleep_fut => {
            return Err(LinkError::Connect {
                url: url.to_owned(),
                detail: format!("连接超时({}ms)", connect_timeout.as_millis()),
            });
        }
    };

    let (cmd_tx, mut cmd_rx) = mpsc::unbounded_channel::<SocketCmd>();
    let (msg_tx, msg_rx) = mpsc::unbounded_channel::<Result<String, String>>();
    let closed = Arc::new(AtomicBool::new(false));
    let closed_task = Arc::clone(&closed);
    let shutdown_task = shutdown.clone();
    let token_task = token.clone();

    tokio::spawn(async move {
        loop {
            tokio::select! {
                biased;
                _ = shutdown_task.cancelled() => {
                    let _ = tokio::time::timeout(
                        CLOSE_FLUSH_TIMEOUT,
                        ws_stream.send(Message::Close(None)),
                    )
                    .await;
                    break;
                }
                cmd = cmd_rx.recv() => {
                    match cmd {
                        Some(SocketCmd::Send { text, ack }) => {
                            match ws_stream.send(Message::Text(text.into())).await {
                                Ok(()) => {
                                    let _ = ack.send(Ok(()));
                                }
                                Err(err) => {
                                    let msg = format_ws_runtime_error(&err, &token_task);
                                    closed_task.store(true, Ordering::Release);
                                    let _ = ack.send(Err(msg.clone()));
                                    let _ = msg_tx.send(Err(msg));
                                    break;
                                }
                            }
                        }
                        None => {
                            let _ = tokio::time::timeout(
                                CLOSE_FLUSH_TIMEOUT,
                                ws_stream.send(Message::Close(None)),
                            )
                            .await;
                            break;
                        }
                    }
                }
                incoming = ws_stream.next() => {
                    match incoming {
                        Some(Ok(Message::Text(text))) => {
                            if msg_tx.send(Ok(text.to_string())).is_err() {
                                break;
                            }
                        }
                        Some(Ok(Message::Binary(_))) => {
                            closed_task.store(true, Ordering::Release);
                            let _ = msg_tx.send(Err("桥插件发来二进制消息,读不懂".to_owned()));
                            let _ = tokio::time::timeout(
                                CLOSE_FLUSH_TIMEOUT,
                                ws_stream.send(Message::Close(None)),
                            )
                            .await;
                            break;
                        }
                        Some(Ok(Message::Ping(_))) => {
                            // Tungstenite queues a Pong on Ping; flush so idle sockets respond.
                            let _ = ws_stream.flush().await;
                        }
                        Some(Ok(Message::Pong(_))) | Some(Ok(Message::Frame(_))) => {}
                        Some(Ok(Message::Close(frame))) => {
                            let code = frame.map(|f| u16::from(f.code)).unwrap_or(1005);
                            closed_task.store(true, Ordering::Release);
                            let _ = msg_tx.send(Err(format!("连接断开(code {code})")));
                            break;
                        }
                        Some(Err(err)) => {
                            let msg = format_ws_runtime_error(&err, &token_task);
                            closed_task.store(true, Ordering::Release);
                            let _ = msg_tx.send(Err(msg));
                            break;
                        }
                        None => {
                            closed_task.store(true, Ordering::Release);
                            let _ = msg_tx.send(Err("连接断开(code 1006)".to_owned()));
                            break;
                        }
                    }
                }
            }
        }
        closed_task.store(true, Ordering::Release);
    });

    Ok(ManagedSocket {
        tx: cmd_tx,
        rx: msg_rx,
        closed,
        shutdown,
    })
}

fn format_ws_connect_error(err: &WsError, token: &SecretToken) -> String {
    match err {
        WsError::Http(resp) => format!("HTTP {}", resp.status().as_u16()),
        _ => redact_token(&err.to_string(), token),
    }
}

fn format_ws_runtime_error(err: &WsError, token: &SecretToken) -> String {
    match err {
        WsError::ConnectionClosed
        | WsError::AlreadyClosed
        | WsError::Protocol(ProtocolError::ResetWithoutClosingHandshake) => {
            "连接断开(code 1006)".to_owned()
        }
        WsError::Io(io_err)
            if matches!(
                io_err.kind(),
                io::ErrorKind::UnexpectedEof
                    | io::ErrorKind::ConnectionReset
                    | io::ErrorKind::ConnectionAborted
                    | io::ErrorKind::BrokenPipe
            ) =>
        {
            "连接断开(code 1006)".to_owned()
        }
        WsError::Http(resp) => format!("HTTP {}", resp.status().as_u16()),
        _ => {
            let detail = redact_token(&err.to_string(), token);
            if detail.is_empty() {
                "连接出错".to_owned()
            } else {
                format!("连接出错:{detail}")
            }
        }
    }
}

fn parse_reply(body: &str, token: &SecretToken) -> Result<Json, String> {
    let parsed: Value =
        serde_json::from_str(body).map_err(|err| redact_token(&err.to_string(), token))?;
    match parsed {
        Value::Object(map) => Ok(map),
        _ => Err("桥插件的回复不是 JSON 对象".to_owned()),
    }
}

fn parse_record(body: &str, token: &SecretToken) -> Result<Json, String> {
    let parsed: Value =
        serde_json::from_str(body).map_err(|err| redact_token(&err.to_string(), token))?;
    match parsed {
        Value::Object(map) => Ok(map),
        _ => Err("桥插件发来的记录不是 JSON 对象".to_owned()),
    }
}

fn matches_reply_id(reply: &Json, expected_id: u64) -> bool {
    if reply.get("type").and_then(Value::as_str) != Some("reply") {
        return false;
    }
    match reply.get("re") {
        Some(Value::Number(num)) => {
            if let Some(u) = num.as_u64() {
                u == expected_id
            } else if let Some(f) = num.as_f64() {
                f.is_finite() && f >= 0.0 && f.fract() == 0.0 && (f as u64) == expected_id
            } else {
                false
            }
        }
        _ => false,
    }
}

/// Ensures the Bearer token never escapes into any diagnostic text.
fn redact_token(text: &str, token: &SecretToken) -> String {
    let raw = token.expose();
    let mut out = if !raw.is_empty() {
        text.replace(raw, "[REDACTED]")
    } else {
        text.to_owned()
    };
    let trimmed = raw.trim();
    if !trimmed.is_empty() && trimmed != raw {
        out = out.replace(trimmed, "[REDACTED]");
    }
    out
}

#[cfg(test)]
pub(crate) mod fake {
    use std::fs;
    use std::io::Cursor;
    use std::path::{Path, PathBuf};
    use std::pin::Pin;
    use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};
    use std::task::{Context, Poll};
    use std::time::Duration;

    use ffpr_data::shared::{Env, Json};
    use futures_util::{SinkExt, StreamExt};
    use serde_json::{Value, json};
    use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf};
    use tokio::net::{TcpListener, TcpStream};
    use tokio::task::JoinHandle;
    use tokio::time::Instant;
    use tokio_tungstenite::accept_hdr_async;
    use tokio_tungstenite::tungstenite::handshake::server::{
        ErrorResponse, Request as WsRequest, Response as WsResponse,
    };
    use tokio_tungstenite::tungstenite::http::StatusCode;
    use tokio_tungstenite::tungstenite::protocol::Message;
    use tokio_util::sync::CancellationToken;

    use super::{BridgeLink, BridgeLoadOptions, DEFAULT_PORT, LinkError, bridge_port};

    static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

    pub(crate) struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        pub(crate) fn new(label: &str) -> Self {
            let id = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "ffpr-io-bridge-{label}-{}-{id}",
                std::process::id()
            ));
            fs::create_dir_all(&path).expect("create temp dir");
            Self { path }
        }

        pub(crate) fn path(&self) -> &Path {
            &self.path
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn json_obj(value: Value) -> Json {
        value
            .as_object()
            .expect("test helper expects JSON object")
            .clone()
    }

    /// Combines already-read HTTP request header bytes with the live TCP stream so WebSocket
    /// upgrades can be handed directly to `tokio_tungstenite::accept_hdr_async`.
    struct PrefixedStream {
        prefix: Cursor<Vec<u8>>,
        inner: TcpStream,
    }

    impl AsyncRead for PrefixedStream {
        fn poll_read(
            mut self: Pin<&mut Self>,
            cx: &mut Context<'_>,
            buf: &mut ReadBuf<'_>,
        ) -> Poll<std::io::Result<()>> {
            let pos = self.prefix.position() as usize;
            let bytes = self.prefix.get_ref();
            if pos < bytes.len() {
                let remaining = &bytes[pos..];
                let to_copy = remaining.len().min(buf.remaining());
                buf.put_slice(&remaining[..to_copy]);
                self.prefix.set_position((pos + to_copy) as u64);
                return Poll::Ready(Ok(()));
            }
            Pin::new(&mut self.inner).poll_read(cx, buf)
        }
    }

    impl AsyncWrite for PrefixedStream {
        fn poll_write(
            mut self: Pin<&mut Self>,
            cx: &mut Context<'_>,
            buf: &[u8],
        ) -> Poll<std::io::Result<usize>> {
            Pin::new(&mut self.inner).poll_write(cx, buf)
        }

        fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
            Pin::new(&mut self.inner).poll_flush(cx)
        }

        fn poll_shutdown(
            mut self: Pin<&mut Self>,
            cx: &mut Context<'_>,
        ) -> Poll<std::io::Result<()>> {
            Pin::new(&mut self.inner).poll_shutdown(cx)
        }
    }

    #[derive(Clone, Debug)]
    pub(crate) struct ReceivedQuery {
        pub(crate) request: Json,
        received_at: Instant,
        pub(crate) replied_at: Option<Instant>,
    }

    type ReplyFactory = Arc<dyn Fn(&Json) -> Value + Send + Sync>;

    struct FakeBridgeShared {
        token: String,
        health_calls: AtomicUsize,
        active_streams: AtomicUsize,
        queries: Mutex<Vec<ReceivedQuery>>,
        commands: Mutex<Vec<ReceivedQuery>>,
        reply_factory: Mutex<Option<ReplyFactory>>,
        command_factory: Mutex<Option<ReplyFactory>>,
        stream_records: Mutex<Vec<Value>>,
        stream_send_binary: AtomicBool,
        extra_wrong_reply: AtomicBool,
        drop_queries: AtomicUsize,
        drop_commands: AtomicUsize,
        reply_delay_ms: AtomicU64,
        health_delay_ms: AtomicU64,
        health_raw_body: Mutex<Option<String>>,
        raw_query_reply: Mutex<Option<String>>,
        conn_shutdown: Mutex<CancellationToken>,
    }

    impl FakeBridgeShared {
        fn new(token: impl Into<String>) -> Self {
            Self {
                token: token.into(),
                health_calls: AtomicUsize::new(0),
                active_streams: AtomicUsize::new(0),
                queries: Mutex::new(Vec::new()),
                commands: Mutex::new(Vec::new()),
                reply_factory: Mutex::new(None),
                command_factory: Mutex::new(None),
                stream_records: Mutex::new(Vec::new()),
                stream_send_binary: AtomicBool::new(false),
                extra_wrong_reply: AtomicBool::new(false),
                drop_queries: AtomicUsize::new(0),
                drop_commands: AtomicUsize::new(0),
                reply_delay_ms: AtomicU64::new(0),
                health_delay_ms: AtomicU64::new(0),
                health_raw_body: Mutex::new(None),
                raw_query_reply: Mutex::new(None),
                conn_shutdown: Mutex::new(CancellationToken::new()),
            }
        }

        fn current_conn_shutdown(&self) -> CancellationToken {
            self.conn_shutdown
                .lock()
                .expect("lock conn_shutdown")
                .clone()
        }

        fn disconnect_sockets(&self) {
            let mut guard = self.conn_shutdown.lock().expect("lock conn_shutdown");
            guard.cancel();
            *guard = CancellationToken::new();
        }
    }

    /// Local HTTP + WebSocket fake bridge bound to `127.0.0.1` on an ephemeral port (never touches
    /// a real game host). Mirrors `test/fixtures/io/fake-bridge.ts`.
    pub(crate) struct FakeBridge {
        shared: Arc<FakeBridgeShared>,
        port: u16,
        accept_shutdown: Option<CancellationToken>,
        accept_task: Option<JoinHandle<()>>,
    }

    impl FakeBridge {
        pub(crate) fn new(token: impl Into<String>) -> Self {
            Self {
                shared: Arc::new(FakeBridgeShared::new(token)),
                port: 0,
                accept_shutdown: None,
                accept_task: None,
            }
        }

        pub(crate) fn token(&self) -> &str {
            &self.shared.token
        }

        pub(crate) fn url(&self) -> String {
            assert!(self.port != 0, "fake bridge not started");
            format!("http://127.0.0.1:{}", self.port)
        }

        pub(crate) async fn start(&mut self) {
            assert!(self.accept_task.is_none(), "fake bridge already running");
            let addr = format!("127.0.0.1:{}", self.port);
            let listener = TcpListener::bind(&addr).await.expect("bind fake bridge");
            self.port = listener.local_addr().expect("local addr").port();

            let shutdown = CancellationToken::new();
            let shutdown_task = shutdown.clone();
            let shared = Arc::clone(&self.shared);
            let task = tokio::spawn(async move {
                loop {
                    tokio::select! {
                        biased;
                        _ = shutdown_task.cancelled() => break,
                        accepted = listener.accept() => {
                            let Ok((stream, _peer)) = accepted else { break; };
                            let shared_conn = Arc::clone(&shared);
                            tokio::spawn(handle_connection(stream, shared_conn));
                        }
                    }
                }
            });
            self.accept_shutdown = Some(shutdown);
            self.accept_task = Some(task);
        }

        pub(crate) async fn stop(&mut self) {
            if let Some(shutdown) = self.accept_shutdown.take() {
                shutdown.cancel();
            }
            self.shared.disconnect_sockets();
            if let Some(task) = self.accept_task.take() {
                let _ = task.await;
            }
        }

        fn health_calls(&self) -> usize {
            self.shared.health_calls.load(Ordering::SeqCst)
        }

        fn active_streams(&self) -> usize {
            self.shared.active_streams.load(Ordering::SeqCst)
        }

        pub(crate) fn queries(&self) -> Vec<ReceivedQuery> {
            self.shared.queries.lock().expect("lock queries").clone()
        }

        pub(crate) fn commands(&self) -> Vec<ReceivedQuery> {
            self.shared.commands.lock().expect("lock commands").clone()
        }

        pub(crate) fn set_reply_factory<F>(&self, factory: F)
        where
            F: Fn(&Json) -> Value + Send + Sync + 'static,
        {
            *self
                .shared
                .reply_factory
                .lock()
                .expect("lock reply_factory") = Some(Arc::new(factory));
        }

        pub(crate) fn set_command_reply_factory<F>(&self, factory: F)
        where
            F: Fn(&Json) -> Value + Send + Sync + 'static,
        {
            *self
                .shared
                .command_factory
                .lock()
                .expect("lock command_factory") = Some(Arc::new(factory));
        }

        fn set_extra_wrong_reply(&self, enabled: bool) {
            self.shared
                .extra_wrong_reply
                .store(enabled, Ordering::SeqCst);
        }

        fn drop_next_queries(&self, count: usize) {
            self.shared.drop_queries.store(count, Ordering::SeqCst);
        }

        fn drop_next_commands(&self, count: usize) {
            self.shared.drop_commands.store(count, Ordering::SeqCst);
        }

        pub(crate) fn set_reply_delay_ms(&self, delay_ms: u64) {
            self.shared.reply_delay_ms.store(delay_ms, Ordering::SeqCst);
        }

        fn set_health_delay_ms(&self, delay_ms: u64) {
            self.shared
                .health_delay_ms
                .store(delay_ms, Ordering::SeqCst);
        }

        fn set_health_raw_body(&self, body: impl Into<String>) {
            *self
                .shared
                .health_raw_body
                .lock()
                .expect("lock health_raw_body") = Some(body.into());
        }

        fn set_raw_query_reply(&self, body: impl Into<String>) {
            *self
                .shared
                .raw_query_reply
                .lock()
                .expect("lock raw_query_reply") = Some(body.into());
        }

        fn set_stream_records(&self, records: Vec<Value>) {
            *self
                .shared
                .stream_records
                .lock()
                .expect("lock stream_records") = records;
        }

        fn set_stream_send_binary(&self, enabled: bool) {
            self.shared
                .stream_send_binary
                .store(enabled, Ordering::SeqCst);
        }

        fn disconnect_sockets(&self) {
            self.shared.disconnect_sockets();
        }
    }

    async fn handle_connection(mut stream: TcpStream, shared: Arc<FakeBridgeShared>) {
        let mut head = Vec::with_capacity(512);
        let mut chunk = [0u8; 512];
        loop {
            let Ok(read) = stream.read(&mut chunk).await else {
                return;
            };
            if read == 0 {
                return;
            }
            head.extend_from_slice(&chunk[..read]);
            if head.windows(4).any(|w| w == b"\r\n\r\n") || head.len() > 16 * 1024 {
                break;
            }
        }
        let header_text = String::from_utf8_lossy(&head);
        let is_upgrade = header_text.lines().any(|line| {
            line.to_ascii_lowercase().starts_with("upgrade:")
                && line.to_ascii_lowercase().contains("websocket")
        });
        if is_upgrade {
            handle_ws(
                PrefixedStream {
                    prefix: Cursor::new(head),
                    inner: stream,
                },
                shared,
            )
            .await;
        } else {
            handle_http(&mut stream, &header_text, shared).await;
        }
    }

    async fn handle_http(stream: &mut TcpStream, header_text: &str, shared: Arc<FakeBridgeShared>) {
        let mut lines = header_text.lines();
        let request_line = lines.next().unwrap_or("");
        let mut parts = request_line.split_whitespace();
        let method = parts.next().unwrap_or("");
        let path = parts.next().unwrap_or("");
        let expected_auth = format!("Bearer {}", shared.token);
        let authorized = lines.any(|line| {
            let Some((name, value)) = line.split_once(':') else {
                return false;
            };
            name.trim().eq_ignore_ascii_case("authorization") && value.trim() == expected_auth
        });

        let (status, reason, body) = if method == "GET" && path == "/v1/health" {
            shared.health_calls.fetch_add(1, Ordering::SeqCst);
            let delay = shared.health_delay_ms.load(Ordering::SeqCst);
            if delay > 0 {
                tokio::time::sleep(Duration::from_millis(delay)).await;
            }
            if !authorized {
                (401, "Unauthorized", r#"{"ok":false}"#.to_owned())
            } else if let Some(raw) = shared
                .health_raw_body
                .lock()
                .expect("lock health_raw_body")
                .clone()
            {
                (200, "OK", raw)
            } else {
                (200, "OK", r#"{"ok":true}"#.to_owned())
            }
        } else {
            (404, "Not Found", r#"{"ok":false}"#.to_owned())
        };

        let response = format!(
            "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let _ = stream.write_all(response.as_bytes()).await;
        let _ = stream.shutdown().await;
    }

    async fn handle_ws(stream: PrefixedStream, shared: Arc<FakeBridgeShared>) {
        let expected_auth = format!("Bearer {}", shared.token);
        let path_slot = Arc::new(Mutex::new(String::new()));
        let path_capture = Arc::clone(&path_slot);

        let callback = |req: &WsRequest, resp: WsResponse| -> Result<WsResponse, ErrorResponse> {
            let auth_ok = req
                .headers()
                .get("authorization")
                .and_then(|v| v.to_str().ok())
                == Some(expected_auth.as_str());
            if !auth_ok {
                let mut err = ErrorResponse::new(Some("unauthorized".to_owned()));
                *err.status_mut() = StatusCode::UNAUTHORIZED;
                return Err(err);
            }
            *path_capture.lock().expect("lock path") = req.uri().path().to_owned();
            Ok(resp)
        };

        let Ok(mut ws) = accept_hdr_async(stream, callback).await else {
            return;
        };
        let path = path_slot.lock().expect("lock path").clone();
        let conn_shutdown = shared.current_conn_shutdown();

        if ws
            .send(Message::Text(r#"{"type":"hello"}"#.into()))
            .await
            .is_err()
        {
            return;
        }

        if path == "/v1/stream" {
            shared.active_streams.fetch_add(1, Ordering::SeqCst);
            let records = shared
                .stream_records
                .lock()
                .expect("lock stream_records")
                .clone();
            let mut failed = false;
            for record in records {
                if ws
                    .send(Message::Text(record.to_string().into()))
                    .await
                    .is_err()
                {
                    failed = true;
                    break;
                }
            }
            if !failed && shared.stream_send_binary.load(Ordering::SeqCst) {
                let _ = ws
                    .send(Message::Binary(vec![0xde, 0xad, 0xbe, 0xef].into()))
                    .await;
            }
            if !failed {
                loop {
                    tokio::select! {
                        biased;
                        _ = conn_shutdown.cancelled() => break,
                        msg = ws.next() => match msg {
                            Some(Ok(Message::Close(_))) | Some(Err(_)) | None => break,
                            Some(Ok(_)) => {}
                        }
                    }
                }
            }
            shared.active_streams.fetch_sub(1, Ordering::SeqCst);
            return;
        }

        if path != "/v1/query" && path != "/v1/command" {
            let _ = ws.close(None).await;
            return;
        }

        let is_command = path == "/v1/command";
        loop {
            let incoming = tokio::select! {
                biased;
                _ = conn_shutdown.cancelled() => break,
                msg = ws.next() => msg,
            };
            let Some(Ok(msg)) = incoming else {
                break;
            };
            match msg {
                Message::Text(raw) => {
                    let Ok(Value::Object(request)) = serde_json::from_str::<Value>(raw.as_str())
                    else {
                        let _ = ws.close(None).await;
                        break;
                    };
                    let entry = ReceivedQuery {
                        request: request.clone(),
                        received_at: Instant::now(),
                        replied_at: None,
                    };
                    let entry_index = if is_command {
                        let mut guard = shared.commands.lock().expect("lock commands");
                        guard.push(entry);
                        guard.len() - 1
                    } else {
                        let mut guard = shared.queries.lock().expect("lock queries");
                        guard.push(entry);
                        guard.len() - 1
                    };

                    if is_command && dec_if_positive(&shared.drop_commands) {
                        drop(ws);
                        return;
                    }
                    if !is_command && dec_if_positive(&shared.drop_queries) {
                        drop(ws);
                        return;
                    }

                    let delay = shared.reply_delay_ms.load(Ordering::SeqCst);
                    if delay > 0 {
                        tokio::select! {
                            biased;
                            _ = conn_shutdown.cancelled() => return,
                            _ = tokio::time::sleep(Duration::from_millis(delay)) => {}
                        }
                    }

                    let raw_reply = if !is_command {
                        shared
                            .raw_query_reply
                            .lock()
                            .expect("lock raw_query_reply")
                            .clone()
                    } else {
                        None
                    };
                    if let Some(raw_reply) = raw_reply {
                        let _ = ws.send(Message::Text(raw_reply.into())).await;
                        continue;
                    }

                    if shared.extra_wrong_reply.load(Ordering::SeqCst) {
                        let wrong = json!({
                            "type": "reply",
                            "re": -1,
                            "op": request.get("op").cloned().unwrap_or(Value::Null),
                            "ok": true
                        });
                        if ws
                            .send(Message::Text(wrong.to_string().into()))
                            .await
                            .is_err()
                        {
                            break;
                        }
                    }

                    let factory = if is_command {
                        shared
                            .command_factory
                            .lock()
                            .expect("lock command_factory")
                            .clone()
                    } else {
                        shared
                            .reply_factory
                            .lock()
                            .expect("lock reply_factory")
                            .clone()
                    };
                    let reply = match factory {
                        Some(f) => f(&request),
                        None => json!({
                            "type": "reply",
                            "re": request.get("id").cloned().unwrap_or(Value::Null),
                            "op": request.get("op").cloned().unwrap_or(Value::Null),
                            "ok": true
                        }),
                    };
                    if ws
                        .send(Message::Text(reply.to_string().into()))
                        .await
                        .is_err()
                    {
                        break;
                    }
                    let replied_at = Instant::now();
                    if is_command {
                        let mut guard = shared.commands.lock().expect("lock commands");
                        guard[entry_index].replied_at = Some(replied_at);
                    } else {
                        let mut guard = shared.queries.lock().expect("lock queries");
                        guard[entry_index].replied_at = Some(replied_at);
                    }
                }
                Message::Close(_) => break,
                _ => {}
            }
        }
    }

    fn dec_if_positive(counter: &AtomicUsize) -> bool {
        let mut current = counter.load(Ordering::SeqCst);
        while current > 0 {
            match counter.compare_exchange(current, current - 1, Ordering::SeqCst, Ordering::SeqCst)
            {
                Ok(_) => return true,
                Err(next) => current = next,
            }
        }
        false
    }

    pub(crate) async fn make_link(server: &FakeBridge, token: Option<&str>) -> BridgeLink {
        let cancel = CancellationToken::new();
        BridgeLink::load(
            BridgeLoadOptions {
                url: Some(server.url()),
                env: Some(Env::from_pairs([(
                    "BRIDGE_TOKEN",
                    token.unwrap_or(server.token()),
                )])),
                ..Default::default()
            },
            &cancel,
        )
        .await
        .expect("load local link")
    }

    async fn wait_for(check: impl Fn() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(5);
        while !check() {
            assert!(Instant::now() < deadline, "wait_for timed out");
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    }

    fn query_socket_is_open(link: &BridgeLink) -> bool {
        link.ask_lock
            .try_lock()
            .map(|state| {
                state
                    .sockets
                    .get("/v1/query")
                    .is_some_and(|socket| socket.is_open())
            })
            .unwrap_or(true)
    }

    #[tokio::test]
    async fn health_succeeds_with_right_bearer_token() {
        let mut server = FakeBridge::new("test-token");
        server.start().await;
        let link = make_link(&server, None).await;
        let cancel = CancellationToken::new();

        let body = link.health(&cancel).await.expect("health must succeed");
        assert_eq!(body, json!({ "ok": true }));
        assert_eq!(server.health_calls(), 1);

        link.close();
        server.stop().await;
    }

    #[tokio::test]
    async fn health_reports_non_200_status_and_never_leaks_token() {
        let mut server = FakeBridge::new("right-token");
        server.start().await;
        let link = make_link(&server, Some("wrong-secret-token")).await;
        let cancel = CancellationToken::new();

        let debug_link = format!("{link:?}");
        assert!(!debug_link.contains("wrong-secret-token"));

        let err = link
            .health(&cancel)
            .await
            .expect_err("wrong token must fail health");
        assert_eq!(err.to_string(), "/v1/health 返回 401");
        assert!(!err.to_string().contains("wrong-secret-token"));
        assert!(!format!("{err:?}").contains("wrong-secret-token"));

        link.close();
        server.stop().await;
    }

    #[tokio::test]
    async fn health_is_not_blocked_behind_query_holding_lock() {
        let mut server = FakeBridge::new("test-token");
        server.start().await;
        server.set_reply_delay_ms(3_000);
        let link = Arc::new(
            make_link(&server, None)
                .await
                .with_timeouts(Duration::from_secs(5), Duration::from_secs(10)),
        );
        let cancel = CancellationToken::new();

        let link_for_query = Arc::clone(&link);
        let cancel_for_query = cancel.clone();
        let query_task = tokio::spawn(async move {
            let empty = Json::new();
            link_for_query.query("pos", &empty, &cancel_for_query).await
        });

        wait_for(|| !server.queries().is_empty()).await;
        let body = tokio::time::timeout(Duration::from_secs(2), link.health(&cancel))
            .await
            .expect("health must not block behind query lock")
            .expect("health must succeed");
        assert_eq!(body, json!({ "ok": true }));

        query_task
            .await
            .expect("query task join")
            .expect("query must succeed");
        link.close();
        server.stop().await;
    }

    #[tokio::test]
    async fn health_wraps_refused_connection_in_chinese_link_error() {
        let mut server = FakeBridge::new("test-token");
        server.start().await;
        let url = server.url();
        server.stop().await;

        let cancel = CancellationToken::new();
        let link = BridgeLink::load(
            BridgeLoadOptions {
                url: Some(url),
                env: Some(Env::from_pairs([("BRIDGE_TOKEN", "refused-secret-token")])),
                ..Default::default()
            },
            &cancel,
        )
        .await
        .expect("load link");

        let err = link
            .health(&cancel)
            .await
            .expect_err("stopped server must fail health");
        assert!(
            err.to_string().starts_with("连不上 http://127.0.0.1:"),
            "unexpected error: {err}"
        );
        assert!(!err.to_string().contains("refused-secret-token"));
        link.close();
    }

    #[tokio::test]
    async fn health_rejects_malformed_json_body_in_chinese() {
        let mut server = FakeBridge::new("test-token");
        server.start().await;
        server.set_health_raw_body("not-json");
        let link = make_link(&server, None).await;
        let cancel = CancellationToken::new();

        let err = link
            .health(&cancel)
            .await
            .expect_err("malformed health JSON must fail");
        assert!(
            err.to_string().starts_with("读不懂 /v1/health 的回复:"),
            "unexpected error: {err}"
        );
        link.close();
        server.stop().await;
    }

    #[tokio::test]
    async fn health_times_out_when_server_stalls() {
        let mut server = FakeBridge::new("timeout-health-secret");
        server.start().await;
        server.set_health_delay_ms(5_000);
        let link = make_link(&server, None)
            .await
            .with_timeouts(Duration::from_millis(80), Duration::from_millis(200));
        let cancel = CancellationToken::new();

        let err = link
            .health(&cancel)
            .await
            .expect_err("stalled health must time out");
        let msg = err.to_string();
        assert!(msg.starts_with("连不上 http://127.0.0.1:"), "got: {msg}");
        assert!(msg.contains("连接超时(80ms)"), "got: {msg}");
        assert!(!msg.contains("timeout-health-secret"));

        link.close();
        server.stop().await;
    }

    #[tokio::test]
    async fn query_returns_reply_for_its_id_and_skips_reply_for_another_request() {
        let mut server = FakeBridge::new("test-token");
        server.start().await;
        let pos = json!({ "map": 238, "state": "Field", "cell": [12, 7], "dir": "Down" });
        let pos_clone = pos.clone();
        server.set_reply_factory(move |request| {
            json!({
                "type": "reply",
                "re": request.get("id").cloned().unwrap_or(Value::Null),
                "op": request.get("op").cloned().unwrap_or(Value::Null),
                "ok": true,
                "pos": pos_clone,
            })
        });
        server.set_extra_wrong_reply(true);

        let link = make_link(&server, None).await;
        let cancel = CancellationToken::new();
        let reply = link
            .query("pos", &Json::new(), &cancel)
            .await
            .expect("query must succeed");
        assert_eq!(
            Value::Object(reply),
            json!({
                "type": "reply",
                "re": 1,
                "op": "pos",
                "ok": true,
                "pos": pos,
            })
        );

        link.close();
        server.stop().await;
    }

    #[tokio::test]
    async fn query_reconnects_once_after_socket_drops() {
        let mut server = FakeBridge::new("test-token");
        server.start().await;
        server.set_reply_factory(|request| {
            json!({
                "type": "reply",
                "re": request.get("id").cloned().unwrap_or(Value::Null),
                "ok": true,
            })
        });
        server.drop_next_queries(1);

        let link = make_link(&server, None).await;
        let cancel = CancellationToken::new();
        let reply = link
            .query("pos", &Json::new(), &cancel)
            .await
            .expect("query must recover after one drop");
        assert_eq!(
            Value::Object(reply),
            json!({
                "type": "reply",
                "re": 2,
                "ok": true,
            })
        );
        assert_eq!(server.queries().len(), 2);

        link.close();
        server.stop().await;
    }

    #[tokio::test]
    async fn query_reconnects_after_idle_disconnect() {
        let mut server = FakeBridge::new("test-token");
        server.start().await;
        let link = make_link(&server, None).await;
        let cancel = CancellationToken::new();

        let first = link
            .query("pos", &Json::new(), &cancel)
            .await
            .expect("first query");
        assert_eq!(first.get("re"), Some(&json!(1)));

        server.disconnect_sockets();
        wait_for(|| !query_socket_is_open(&link)).await;

        let second = link
            .query("pos", &Json::new(), &cancel)
            .await
            .expect("second query after idle disconnect");
        assert_eq!(second.get("re"), Some(&json!(2)));

        link.close();
        server.stop().await;
    }

    #[tokio::test]
    async fn two_concurrent_queries_are_serialized_by_bridge_lock() {
        let mut server = FakeBridge::new("test-token");
        server.start().await;
        server.set_reply_delay_ms(40);
        let link = make_link(&server, None).await;
        let cancel = CancellationToken::new();

        let empty = Json::new();
        let (r1, r2) = tokio::join!(
            link.query("first", &empty, &cancel),
            link.query("second", &empty, &cancel),
        );
        r1.expect("first query");
        r2.expect("second query");

        let queries = server.queries();
        assert_eq!(queries.len(), 2);
        let first_replied = queries[0].replied_at.expect("first replied_at");
        assert!(queries[1].received_at >= first_replied);

        link.close();
        server.stop().await;
    }

    #[tokio::test]
    async fn query_fails_with_chinese_link_error_after_one_reconnect() {
        let mut server = FakeBridge::new("super-secret-query-token");
        server.start().await;
        server.drop_next_queries(2);
        let link = make_link(&server, None).await;
        let cancel = CancellationToken::new();

        let err = link
            .query("pos", &Json::new(), &cancel)
            .await
            .expect_err("two drops must exhaust retry");
        let msg = err.to_string();
        assert!(msg.starts_with("/v1/query pos 失败:"), "got: {msg}");
        assert!(!msg.contains(server.token()));
        assert!(!format!("{err:?}").contains(server.token()));
        assert_eq!(server.queries().len(), 2);

        link.close();
        server.stop().await;
    }

    #[tokio::test]
    async fn query_timeout_retries_once_and_never_leaks_token() {
        let mut server = FakeBridge::new("timeout-secret-token");
        server.start().await;
        server.set_reply_delay_ms(5_000);
        let link = make_link(&server, None)
            .await
            .with_timeouts(Duration::from_secs(5), Duration::from_millis(80));
        let cancel = CancellationToken::new();

        let err = link
            .query("pos", &Json::new(), &cancel)
            .await
            .expect_err("stalled query must time out");
        let msg = err.to_string();
        assert!(msg.starts_with("/v1/query pos 失败:"), "got: {msg}");
        assert!(msg.contains("等回复超时(80ms)"), "got: {msg}");
        assert!(!msg.contains(server.token()));
        assert_eq!(server.queries().len(), 2);

        link.close();
        server.stop().await;
    }

    #[tokio::test]
    async fn query_unauthorized_websocket_never_leaks_token() {
        let mut server = FakeBridge::new("right-ws-token");
        server.start().await;
        let link = make_link(&server, Some("wrong-ws-secret")).await;
        let cancel = CancellationToken::new();

        let err = link
            .query("pos", &Json::new(), &cancel)
            .await
            .expect_err("unauthorized websocket must fail");
        let msg = err.to_string();
        assert!(
            msg.starts_with("/v1/query pos 失败:连不上 ws://127.0.0.1:"),
            "got: {msg}"
        );
        assert!(!msg.contains("wrong-ws-secret"));
        assert!(!format!("{err:?}").contains("wrong-ws-secret"));

        link.close();
        server.stop().await;
    }

    #[tokio::test]
    async fn query_rejects_non_object_json_reply_and_redacts_echoed_token() {
        let mut server = FakeBridge::new("echo-secret-token");
        server.start().await;
        server.set_raw_query_reply("[1, 2, 3]");
        let link = make_link(&server, None).await;
        let cancel = CancellationToken::new();

        let err = link
            .query("pos", &Json::new(), &cancel)
            .await
            .expect_err("non-object reply must fail");
        assert!(
            err.to_string().contains("桥插件的回复不是 JSON 对象"),
            "got: {err}"
        );
        assert!(!err.to_string().contains("echo-secret-token"));

        link.close();
        server.stop().await;
    }

    #[tokio::test]
    async fn fake_bridge_can_stop_and_restart_on_same_address() {
        let mut server = FakeBridge::new("test-token");
        server.start().await;
        let url = server.url();
        server.stop().await;
        server.start().await;
        assert_eq!(server.url(), url);

        let link = make_link(&server, None).await;
        let cancel = CancellationToken::new();
        assert_eq!(
            link.health(&cancel).await.expect("health after restart"),
            json!({ "ok": true })
        );

        link.close();
        server.stop().await;
    }

    #[tokio::test]
    async fn local_load_uses_bridge_json_token_and_loopback_ports_by_game() {
        let dir = TempDir::new("local-load");
        let mut server = FakeBridge::new("self-made-file-token");
        server.start().await;
        fs::write(
            dir.path().join("bridge.json"),
            json!({ "listen": "127.0.0.1", "allow": [], "token": server.token() }).to_string(),
        )
        .expect("write bridge.json");

        let cancel = CancellationToken::new();
        let link = BridgeLink::load(
            BridgeLoadOptions {
                url: Some(server.url()),
                env: Some(Env::from_pairs([(
                    "GAME_HOST_ROOT",
                    dir.path().to_string_lossy().into_owned(),
                )])),
                ..Default::default()
            },
            &cancel,
        )
        .await
        .expect("load from bridge.json");
        assert_eq!(
            link.health(&cancel).await.expect("health with file token"),
            json!({ "ok": true })
        );
        link.close();
        server.stop().await;

        let loopback_port = BridgeLink::load(
            BridgeLoadOptions {
                port: Some(47806),
                env: Some(Env::from_pairs([("BRIDGE_TOKEN", "self-made-env-token")])),
                ..Default::default()
            },
            &cancel,
        )
        .await
        .expect("load with explicit port");
        assert_eq!(loopback_port.url(), "http://127.0.0.1:47806");

        let trimmed_url = BridgeLink::load(
            BridgeLoadOptions {
                url: Some("http://127.0.0.1:9999/".to_owned()),
                env: Some(Env::from_pairs([("BRIDGE_TOKEN", "self-made-env-token")])),
                ..Default::default()
            },
            &cancel,
        )
        .await
        .expect("load with trailing slash url");
        assert_eq!(trimmed_url.url(), "http://127.0.0.1:9999");

        let default_link = BridgeLink::load(
            BridgeLoadOptions {
                env: Some(Env::from_pairs([("BRIDGE_TOKEN", "self-made-env-token")])),
                ..Default::default()
            },
            &cancel,
        )
        .await
        .expect("load default port");
        assert_eq!(
            default_link.url(),
            format!("http://127.0.0.1:{DEFAULT_PORT}")
        );

        for (game, expected_port) in [
            ("ff1", 47801u16),
            ("ff2", 47802),
            ("ff3", 47803),
            ("ff4", 47804),
            ("ff5", 47800),
            ("FF5", 47800),
            ("ff6", 47806),
        ] {
            assert_eq!(bridge_port(game).expect("known game"), expected_port);
            let by_game = BridgeLink::load(
                BridgeLoadOptions {
                    game: Some(game.to_owned()),
                    env: Some(Env::from_pairs([("BRIDGE_TOKEN", "self-made-env-token")])),
                    ..Default::default()
                },
                &cancel,
            )
            .await
            .expect("load by game");
            assert_eq!(by_game.url(), format!("http://127.0.0.1:{expected_port}"));
        }

        let err = BridgeLink::load(
            BridgeLoadOptions {
                game: Some("ff7".to_owned()),
                env: Some(Env::from_pairs([("BRIDGE_TOKEN", "self-made-env-token")])),
                ..Default::default()
            },
            &cancel,
        )
        .await
        .expect_err("unknown game must fail");
        assert!(err.to_string().contains("未知的作品 'ff7'"), "got: {err}");
    }

    #[tokio::test]
    async fn local_load_prefers_bridge_token_over_bridge_json() {
        let dir = TempDir::new("prefer-env");
        let mut server = FakeBridge::new("self-made-environment-token");
        server.start().await;
        fs::write(
            dir.path().join("bridge.json"),
            json!({ "token": "self-made-wrong-file-token" }).to_string(),
        )
        .expect("write bridge.json");

        let cancel = CancellationToken::new();
        let link = BridgeLink::load(
            BridgeLoadOptions {
                url: Some(server.url()),
                env: Some(Env::from_pairs([
                    ("GAME_HOST_ROOT", dir.path().to_string_lossy().into_owned()),
                    ("BRIDGE_TOKEN", server.token().to_owned()),
                ])),
                ..Default::default()
            },
            &cancel,
        )
        .await
        .expect("load link");
        assert_eq!(
            link.health(&cancel).await.expect("env token wins"),
            json!({ "ok": true })
        );

        link.close();
        server.stop().await;
    }

    #[tokio::test]
    async fn local_bridge_json_errors_name_path_and_field_without_leaking_values() {
        let dir = TempDir::new("bad-json");
        let secret = "self-made-secret-that-must-not-leak";
        let path = dir.path().join("bridge.json");
        let env = Env::from_pairs([("GAME_HOST_ROOT", dir.path().to_string_lossy().into_owned())]);
        let cancel = CancellationToken::new();

        let missing_err = BridgeLink::load(
            BridgeLoadOptions {
                env: Some(env.clone()),
                ..Default::default()
            },
            &cancel,
        )
        .await
        .expect_err("missing bridge.json must fail");
        let msg = missing_err.to_string();
        assert!(
            msg.contains("bridge.json") && msg.contains("token"),
            "got: {msg}"
        );
        assert!(!msg.contains(secret));

        for body in [
            json!({ "listen": secret }).to_string(),
            json!({ "token": 42, "note": secret }).to_string(),
            json!({ "token": "   ", "note": secret }).to_string(),
            format!(r#"{{"token":"{secret}""#),
        ] {
            fs::write(&path, body).expect("write malformed bridge.json");
            let err = BridgeLink::load(
                BridgeLoadOptions {
                    env: Some(env.clone()),
                    ..Default::default()
                },
                &cancel,
            )
            .await
            .expect_err("invalid bridge.json must fail");
            let msg = err.to_string();
            assert!(
                msg.contains("bridge.json") && msg.contains("token"),
                "got: {msg}"
            );
            assert!(!msg.contains(secret), "secret leaked in: {msg}");
            assert!(!format!("{err:?}").contains(secret));
        }
    }

    #[tokio::test]
    async fn command_sends_fields_on_v1_command_and_returns_reply() {
        let mut server = FakeBridge::new("test-token");
        server.start().await;
        server.set_command_reply_factory(|request| {
            json!({
                "type": "reply",
                "re": request.get("id").cloned().unwrap_or(Value::Null),
                "op": request.get("op").cloned().unwrap_or(Value::Null),
                "ok": true,
                "sent": 2,
            })
        });

        let link = make_link(&server, None).await;
        let cancel = CancellationToken::new();
        let fields = json_obj(json!({ "keys": ["Enter"], "gap": 80 }));
        let reply = link
            .command("keys", &fields, &cancel)
            .await
            .expect("command must succeed");
        assert_eq!(
            Value::Object(reply),
            json!({
                "type": "reply",
                "re": 1,
                "op": "keys",
                "ok": true,
                "sent": 2,
            })
        );
        let commands = server.commands();
        assert_eq!(commands.len(), 1);
        assert_eq!(server.queries().len(), 0);
        assert_eq!(
            Value::Object(commands[0].request.clone()),
            json!({
                "id": 1,
                "op": "keys",
                "keys": ["Enter"],
                "gap": 80,
            })
        );

        link.close();
        server.stop().await;
    }

    #[tokio::test]
    async fn command_shares_query_lock_and_keeps_its_own_socket() {
        let mut server = FakeBridge::new("test-token");
        server.start().await;
        server.set_reply_delay_ms(40);
        server.set_command_reply_factory(|request| {
            json!({
                "type": "reply",
                "re": request.get("id").cloned().unwrap_or(Value::Null),
                "ok": true,
            })
        });

        let link = make_link(&server, None).await;
        let cancel = CancellationToken::new();
        let fields = json_obj(json!({ "keys": ["Enter"] }));
        let empty = Json::new();
        let (cmd_res, query_res) = tokio::join!(
            link.command("keys", &fields, &cancel),
            link.query("pos", &empty, &cancel),
        );
        cmd_res.expect("command");
        query_res.expect("query");

        let commands = server.commands();
        let queries = server.queries();
        assert_eq!(commands.len(), 1);
        assert_eq!(queries.len(), 1);
        let cmd_replied = commands[0].replied_at.expect("command replied_at");
        assert!(queries[0].received_at >= cmd_replied);

        link.close();
        server.stop().await;
    }

    #[tokio::test]
    async fn command_fails_with_chinese_link_error_after_one_reconnect() {
        let mut server = FakeBridge::new("cmd-secret-token");
        server.start().await;
        server.drop_next_commands(2);
        let link = make_link(&server, None).await;
        let cancel = CancellationToken::new();
        let fields = json_obj(json!({ "keys": ["Enter"] }));

        let err = link
            .command("keys", &fields, &cancel)
            .await
            .expect_err("command drops must fail");
        let msg = err.to_string();
        assert!(msg.starts_with("/v1/command keys 失败:"), "got: {msg}");
        assert!(!msg.contains(server.token()));
        assert_eq!(server.commands().len(), 2);

        link.close();
        server.stop().await;
    }

    #[tokio::test]
    async fn command_with_timeout_respects_custom_deadline() {
        let mut server = FakeBridge::new("cmd-timeout-secret");
        server.start().await;
        server.set_reply_delay_ms(5_000);
        let link = make_link(&server, None)
            .await
            .with_timeouts(Duration::from_secs(5), Duration::from_secs(5));
        let cancel = CancellationToken::new();
        let fields = json_obj(json!({ "keys": ["Enter"] }));

        let err = link
            .command_with_timeout("keys", &fields, Duration::from_millis(60), &cancel)
            .await
            .expect_err("short custom timeout must expire");
        let msg = err.to_string();
        assert!(msg.starts_with("/v1/command keys 失败:"), "got: {msg}");
        assert!(msg.contains("等回复超时(60ms)"), "got: {msg}");
        assert!(!msg.contains(server.token()));

        link.close();
        server.stop().await;
    }

    #[tokio::test]
    async fn query_cancellation_aborts_immediately_without_retrying() {
        let mut server = FakeBridge::new("test-token");
        server.start().await;
        server.set_reply_delay_ms(5_000);
        let link = Arc::new(
            make_link(&server, None)
                .await
                .with_timeouts(Duration::from_secs(10), Duration::from_secs(10)),
        );
        let cancel = CancellationToken::new();
        let link_for_query = Arc::clone(&link);
        let cancel_for_query = cancel.clone();
        let query_task = tokio::spawn(async move {
            let empty = Json::new();
            link_for_query.query("pos", &empty, &cancel_for_query).await
        });

        wait_for(|| !server.queries().is_empty()).await;
        cancel.cancel();
        let err = query_task
            .await
            .expect("query task join")
            .expect_err("cancelled query must return Cancelled");
        assert!(err.is_cancelled());
        assert_eq!(err.to_string(), "操作已取消");
        assert_eq!(server.queries().len(), 1);

        link.close();
        server.stop().await;
    }

    #[tokio::test]
    async fn stream_yields_hello_record_and_every_later_record() {
        let mut server = FakeBridge::new("test-token");
        server.start().await;
        server.set_stream_records(vec![
            json!({ "seq": 1, "type": "sample", "scene": { "name": "Field" } }),
            json!({ "seq": 2, "type": "sysmsg", "text": "消息" }),
        ]);

        let link = make_link(&server, None).await;
        let cancel = CancellationToken::new();
        let mut stream = link.stream(&cancel).await.expect("open stream");

        assert_eq!(
            Value::Object(stream.next().await.expect("hello")),
            json!({ "type": "hello" })
        );
        assert_eq!(
            Value::Object(stream.next().await.expect("first record")),
            json!({ "seq": 1, "type": "sample", "scene": { "name": "Field" } })
        );
        assert_eq!(
            Value::Object(stream.next().await.expect("second record")),
            json!({ "seq": 2, "type": "sysmsg", "text": "消息" })
        );

        drop(stream);
        wait_for(|| server.active_streams() == 0).await;

        link.close();
        server.stop().await;
    }

    #[tokio::test]
    async fn stream_closes_socket_when_signal_aborts() {
        let mut server = FakeBridge::new("test-token");
        server.start().await;
        let link = make_link(&server, None).await;
        let cancel = CancellationToken::new();
        let mut stream = link.stream(&cancel).await.expect("open stream");

        assert_eq!(
            Value::Object(stream.next().await.expect("hello")),
            json!({ "type": "hello" })
        );

        let trigger = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(20)).await;
            trigger.cancel();
        });

        let err = stream
            .next()
            .await
            .expect_err("aborted stream must return Cancelled");
        assert!(err.is_cancelled());
        assert_eq!(err.to_string(), "操作已取消");
        wait_for(|| server.active_streams() == 0).await;

        link.close();
        server.stop().await;
    }

    #[tokio::test]
    async fn stream_rejects_binary_frames_with_chinese_error() {
        let mut server = FakeBridge::new("test-token");
        server.start().await;
        server.set_stream_send_binary(true);
        let link = make_link(&server, None).await;
        let cancel = CancellationToken::new();
        let mut stream = link.stream(&cancel).await.expect("open stream");

        assert_eq!(
            Value::Object(stream.next().await.expect("hello")),
            json!({ "type": "hello" })
        );
        let err = stream
            .next()
            .await
            .expect_err("binary frame must fail stream");
        assert_eq!(err.to_string(), "桥插件发来二进制消息,读不懂");

        drop(stream);
        wait_for(|| server.active_streams() == 0).await;
        link.close();
        server.stop().await;
    }

    #[tokio::test]
    async fn stream_unauthorized_never_leaks_token() {
        let mut server = FakeBridge::new("right-stream-token");
        server.start().await;
        let link = make_link(&server, Some("wrong-stream-secret")).await;
        let cancel = CancellationToken::new();

        let err = link
            .stream(&cancel)
            .await
            .expect_err("unauthorized stream must fail");
        let msg = err.to_string();
        assert!(msg.starts_with("连不上 ws://127.0.0.1:"), "got: {msg}");
        assert!(!msg.contains("wrong-stream-secret"));
        assert!(!format!("{err:?}").contains("wrong-stream-secret"));

        link.close();
        server.stop().await;
    }

    #[test]
    fn link_error_is_cancelled_helper_matches_only_cancelled() {
        assert!(LinkError::Cancelled.is_cancelled());
        assert!(!LinkError::HttpStatus { status: 401 }.is_cancelled());
    }

    #[tokio::test]
    async fn health_cancellation_returns_cancelled_immediately() {
        let mut server = FakeBridge::new("cancel-health-secret");
        server.start().await;
        server.set_health_delay_ms(5_000);
        let link = Arc::new(
            make_link(&server, None)
                .await
                .with_timeouts(Duration::from_secs(10), Duration::from_secs(10)),
        );
        let cancel = CancellationToken::new();
        let link_for_health = Arc::clone(&link);
        let cancel_for_health = cancel.clone();
        let health_task =
            tokio::spawn(async move { link_for_health.health(&cancel_for_health).await });

        wait_for(|| server.health_calls() > 0).await;
        cancel.cancel();
        let err = health_task
            .await
            .expect("health task join")
            .expect_err("cancelled health must abort");
        assert!(err.is_cancelled());
        assert_eq!(err.to_string(), "操作已取消");

        link.close();
        server.stop().await;
    }

    #[test]
    fn redact_token_strips_raw_and_trimmed_secret_values() {
        let token = super::SecretToken::new("  my-secret-token  ".to_owned());
        let raw_text = "failed with Bearer   my-secret-token   and my-secret-token";
        let sanitized = super::redact_token(raw_text, &token);
        assert!(!sanitized.contains("my-secret-token"));
        assert!(sanitized.contains("[REDACTED]"));
        assert!(!format!("{token:?}").contains("my-secret-token"));
    }

    #[test]
    fn recent_input_buffer_keeps_at_most_30_entries_in_order() {
        let buffer = super::RecentInputBuffer::new();
        for index in 0..45 {
            buffer.push(
                format!("Key{index}"),
                format!("2026-12-16T00:00:{index:02}.000Z"),
            );
        }
        let entries = buffer.snapshot();
        assert_eq!(entries.len(), super::RECENT_INPUT_LIMIT);
        assert_eq!(entries.len(), 30);
        assert_eq!(entries.first().expect("first").key, "Key15");
        assert_eq!(entries.last().expect("last").key, "Key44");
    }

    #[test]
    fn recent_input_buffer_records_gamepad_commands_and_ignores_others() {
        fn object(value: Value) -> super::Json {
            match value {
                Value::Object(map) => map,
                _ => super::Json::new(),
            }
        }
        let buffer = super::RecentInputBuffer::new();
        buffer.record_command(
            "keys",
            &object(serde_json::json!({"keys": ["Up", "Confirm"]})),
        );
        buffer.record_command(
            "hold",
            &object(serde_json::json!({"key": "Left", "down": true})),
        );
        buffer.record_command(
            "walkpath",
            &object(serde_json::json!({"path": [[1, 2], [1, 3], [1, 4]]})),
        );
        buffer.record_command("status", &object(serde_json::json!({})));
        buffer.record_command("stop", &object(serde_json::json!({})));
        let keys: Vec<String> = buffer
            .snapshot()
            .into_iter()
            .map(|entry| entry.key)
            .collect();
        assert_eq!(keys, ["Up", "Confirm", "Left:down", "walkpath:3", "stop"]);
    }

    #[test]
    fn format_utc_millis_handles_epoch_leap_day_and_regular_dates() {
        assert_eq!(
            super::format_utc_millis(Duration::from_millis(0)),
            "1970-01-01T00:00:00.000Z"
        );
        // 2024-02-29T12:34:56.789Z = 1709210096.789s
        assert_eq!(
            super::format_utc_millis(Duration::from_millis(1_709_210_096_789)),
            "2024-02-29T12:34:56.789Z"
        );
        // 2026-12-16T03:09:47.123Z = 1797390587.123s
        assert_eq!(
            super::format_utc_millis(Duration::from_millis(1_797_390_587_123)),
            "2026-12-16T03:09:47.123Z"
        );
    }
}
