//! Local `GameIO`: direct loopback bridge operations plus the former pilot-agent loops in Rust.
//! The game stays minimized; no foreground, screenshot, `SendInput`, SSH, or PowerShell path exists.
//! Corresponds to `src/io/live/live-io.ts` in local-only mode (`docs/rust-plan.md` §1 & R5).

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::Duration;

use async_trait::async_trait;
use ffpr_data::shared::{Game, by_key};
use serde_json::{Map, Value};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use super::bridge::{BridgeLink, RecentInput};
use super::launch::find_game_dir;
use super::pilot::Pilot;
use crate::types::{Fields, GameIO, GameIoError, Reply};

const DEFAULT_WAIT_MS: u64 = 30_000;
pub const WALKPATH_UNSUPPORTED: &str = "walkpath_unsupported";
const LINK_OPS: &[&str] = &[
    "pos",
    "cells",
    "entities",
    "collision",
    "route",
    "bridge",
    "keys",
    "hold",
    "stop",
    "status",
    "walkpath",
];

type WalkpathSupport = HashMap<usize, (Weak<BridgeLink>, bool)>;

static WALKPATH_SUPPORT: OnceLock<Mutex<WalkpathSupport>> = OnceLock::new();

/// One local game and its loopback bridge. Every waiting operation follows the caller's token.
pub struct LiveGameIO {
    link: Arc<BridgeLink>,
    game: &'static Game,
    pilot: Pilot,
    started: Instant,
}

impl LiveGameIO {
    pub fn new(link: Arc<BridgeLink>, game: &str) -> Result<Self, GameIoError> {
        let game = by_key(game).map_err(|err| GameIoError::new(err.to_string()))?;
        let probe_dir = find_game_dir(game.key)
            .ok()
            .map(|path| path.join("BepInEx").join("ffpr"));
        Ok(Self {
            pilot: Pilot::new(Arc::clone(&link), probe_dir).for_game(game.key),
            link,
            game,
            started: Instant::now(),
        })
    }

    /// Overrides the probe directory, primarily for an explicitly located installation and tests.
    pub fn with_probe_dir(mut self, probe_dir: impl Into<PathBuf>) -> Self {
        self.pilot.set_probe_dir(probe_dir.into());
        self
    }

    /// Returns up to 30 most recent virtual-gamepad inputs sent through this live IO.
    pub fn recent_inputs(&self) -> Vec<RecentInput> {
        self.link.recent_inputs()
    }

    async fn send_walkpath(
        &self,
        fields: Fields,
        wait_ms: u64,
        cancellation: &CancellationToken,
    ) -> Result<Reply, GameIoError> {
        if walkpath_unsupported(&self.link) {
            return Ok(error_reply(WALKPATH_UNSUPPORTED));
        }
        match through_link(
            &self.link,
            "walkpath",
            &fields,
            wait_ms,
            cancellation,
            &format!("{} 玩家", self.game.label),
        )
        .await
        {
            Ok(reply) => {
                note_walkpath_unsupported(&self.link, &reply);
                Ok(reply)
            }
            Err(err) => {
                set_walkpath_unsupported(&self.link, false);
                if cancellation.is_cancelled() {
                    Err(err)
                } else {
                    Ok(error_reply(WALKPATH_UNSUPPORTED))
                }
            }
        }
    }
}

#[async_trait]
impl GameIO for LiveGameIO {
    async fn send(
        &self,
        op: &str,
        fields: Option<Fields>,
        wait_ms: Option<u64>,
        cancellation: &CancellationToken,
    ) -> Result<Reply, GameIoError> {
        if matches!(op, "focus" | "shot" | "quit") {
            return Err(GameIoError::new("本机模式最小化运行，不切前台、不截图"));
        }
        let fields = fields.unwrap_or_default();
        if op == "keys" && truthy(fields.get("shot")) {
            return Err(GameIoError::new("本机模式最小化运行，不切前台、不截图"));
        }
        let wait_ms = wait_ms.unwrap_or(DEFAULT_WAIT_MS);
        if op == "walkpath" {
            return self.send_walkpath(fields, wait_ms, cancellation).await;
        }
        if LINK_OPS.contains(&op) {
            return through_link(
                &self.link,
                op,
                &fields,
                wait_ms,
                cancellation,
                &format!("{} 玩家", self.game.label),
            )
            .await;
        }
        match op {
            "walk" => {
                let target = integer_pair(fields.get("to"), "walk 缺少有效的 to")?;
                let timeout = integer_field(&fields, "timeout", 15_000);
                self.pilot
                    .walk(target[0], target[1], timeout, cancellation)
                    .await
            }
            "story" => {
                let page_ms = integer_field(&fields, "pageMs", 3_000);
                let timeout = integer_field(&fields, "timeout", 600_000);
                self.pilot.story(page_ms, timeout, cancellation).await
            }
            "leave" => self.pilot.leave(cancellation).await,
            "battle" => {
                let timeout = integer_field(&fields, "timeout", 180_000);
                let every = integer_field(&fields, "every", 300);
                self.pilot.battle(timeout, every, cancellation).await
            }
            "wait" => {
                let timeout = integer_field(&fields, "timeout", 60_000);
                self.pilot.wait_free(timeout, cancellation).await
            }
            _ => Ok(error_reply(format!("unknown_op:{op}"))),
        }
    }

    async fn query(
        &self,
        query: &str,
        fields: Option<Fields>,
        cancellation: &CancellationToken,
    ) -> Result<Reply, GameIoError> {
        let mut forwarded = Fields::new();
        forwarded.insert("q".to_owned(), Value::from(query));
        forwarded.extend(fields.unwrap_or_default());
        let reply = self
            .send("bridge", Some(forwarded), None, cancellation)
            .await?;
        Ok(reply
            .get("reply")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default())
    }

    async fn run_ps(
        &self,
        _script: &str,
        _cancellation: &CancellationToken,
    ) -> Result<String, GameIoError> {
        Err(GameIoError::new("本机模式没有 PowerShell 试玩助手"))
    }

    async fn sleep(&self, ms: u64, cancellation: &CancellationToken) -> Result<(), GameIoError> {
        sleep_ms(ms, cancellation).await
    }

    fn now(&self) -> f64 {
        self.started.elapsed().as_secs_f64() * 1_000.0
    }
}

/// A pilot operation answered directly by the bridge, retaining the pilot result's JSON shape.
pub async fn through_link(
    link: &BridgeLink,
    op: &str,
    fields: &Fields,
    wait_ms: u64,
    cancellation: &CancellationToken,
    sender: &str,
) -> Result<Reply, GameIoError> {
    let wait = Duration::from_millis(wait_ms);
    match op {
        "hold" => {
            let mut payload = Fields::new();
            payload.insert(
                "key".to_owned(),
                fields.get("key").cloned().unwrap_or(Value::Null),
            );
            payload.insert(
                "down".to_owned(),
                Value::from(fields.get("down") == Some(&Value::Bool(true))),
            );
            payload.insert(
                "ms".to_owned(),
                fields
                    .get("ms")
                    .filter(|value| !value.is_null())
                    .cloned()
                    .unwrap_or_else(|| Value::from(2_500)),
            );
            let reply = command(link, op, &payload, wait, cancellation).await?;
            Ok(pick(&reply, &["ok", "error"]))
        }
        "stop" => {
            let reply = command(link, op, &Fields::new(), wait, cancellation).await?;
            Ok(pick(&reply, &["ok", "error"]))
        }
        "keys" => {
            // 10-27: the bridge's virtual gamepad works while the game stays in the background.
            // Bridge 0.12.0 records the sender; older bridges ignore the unknown field.
            let mut payload = Fields::new();
            payload.insert(
                "keys".to_owned(),
                fields.get("keys").cloned().unwrap_or(Value::Null),
            );
            payload.insert(
                "gap".to_owned(),
                fields
                    .get("gap")
                    .cloned()
                    .unwrap_or_else(|| Value::from(120)),
            );
            payload.insert("via".to_owned(), Value::from("game"));
            payload.insert("from".to_owned(), Value::from(sender));
            let reply = command(link, op, &payload, wait, cancellation).await?;
            Ok(pick(&reply, &["ok", "sent", "error"]))
        }
        "status" => {
            let reply = command(link, op, &Fields::new(), wait, cancellation).await?;
            let kept = pick(
                &reply,
                &[
                    "ok",
                    "focused",
                    "locked",
                    "foreground",
                    "gameButtons",
                    "error",
                ],
            );
            let mut out = Reply::new();
            out.insert("running".to_owned(), Value::from(true));
            out.extend(kept);
            Ok(out)
        }
        "walkpath" => {
            let timeout_ms = fields
                .get("timeoutMs")
                .and_then(Value::as_f64)
                .filter(|value| value.is_finite())
                .unwrap_or(wait_ms as f64);
            let mut payload = Fields::new();
            payload.insert(
                "path".to_owned(),
                fields.get("path").cloned().unwrap_or(Value::Null),
            );
            for key in ["timeoutMs", "blockedMs", "turnLead"] {
                if let Some(value) = fields.get(key) {
                    payload.insert(key.to_owned(), value.clone());
                }
            }
            let command_wait = duration_ms(timeout_ms) + Duration::from_secs(5);
            let reply = command(link, op, &payload, command_wait, cancellation).await?;
            if !truthy(reply.get("ok"))
                && reply
                    .get("error")
                    .map(|value| python_text(Some(value)))
                    .is_some_and(|text| unknown_op(&text))
            {
                return Ok(error_reply(WALKPATH_UNSUPPORTED));
            }
            Ok(pick(
                &reply,
                &[
                    "ok", "reason", "index", "steps", "pos", "next", "turns", "error",
                ],
            ))
        }
        "bridge" => {
            let Some(query) = fields.get("q").and_then(Value::as_str) else {
                return Err(GameIoError::new("bridge 查询缺少 q"));
            };
            let rest = fields
                .iter()
                .filter(|(key, _)| key.as_str() != "q")
                .map(|(key, value)| (key.clone(), value.clone()))
                .collect();
            let reply = query_link(link, query, &rest, cancellation).await?;
            if !truthy(reply.get("ok")) {
                return Ok(error_reply(format!(
                    "bridge_error:{}",
                    python_text(reply.get("error"))
                )));
            }
            let mut out = Reply::new();
            out.insert("ok".to_owned(), Value::from(true));
            out.insert("reply".to_owned(), Value::Object(reply));
            Ok(out)
        }
        _ if LINK_OPS.contains(&op) => {
            let mut merged = Fields::new();
            match op {
                "cells" => {
                    merged.insert("r".to_owned(), Value::from(8));
                }
                "entities" => {
                    merged.insert("max".to_owned(), Value::from(200));
                }
                _ => {}
            }
            merged.extend(fields.clone());
            let reply = query_link(link, op, &merged, cancellation).await?;
            if !truthy(reply.get("ok")) {
                return Ok(error_reply(format!(
                    "bridge_error:{}",
                    python_text(reply.get("error"))
                )));
            }
            let mut out = Reply::new();
            out.insert("ok".to_owned(), Value::from(true));
            out.insert(op.to_owned(), reply.get(op).cloned().unwrap_or(Value::Null));
            Ok(out)
        }
        _ => Err(GameIoError::new(format!("不认识的 op:{op}"))),
    }
}

async fn command(
    link: &BridgeLink,
    op: &str,
    fields: &Fields,
    timeout: Duration,
    cancellation: &CancellationToken,
) -> Result<Reply, GameIoError> {
    link.command_with_timeout(op, fields, timeout, cancellation)
        .await
        .map_err(|err| GameIoError::new(err.to_string()))
}

async fn query_link(
    link: &BridgeLink,
    op: &str,
    fields: &Fields,
    cancellation: &CancellationToken,
) -> Result<Reply, GameIoError> {
    link.query(op, fields, cancellation)
        .await
        .map_err(|err| GameIoError::new(err.to_string()))
}

pub(crate) async fn sleep_ms(ms: u64, cancellation: &CancellationToken) -> Result<(), GameIoError> {
    if cancellation.is_cancelled() {
        return Err(GameIoError::new("操作已取消"));
    }
    tokio::select! {
        biased;
        _ = cancellation.cancelled() => Err(GameIoError::new("操作已取消")),
        _ = tokio::time::sleep(Duration::from_millis(ms)) => Ok(()),
    }
}

pub(crate) fn truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null) | Some(Value::Bool(false)) => false,
        Some(Value::Bool(true)) => true,
        Some(Value::Number(number)) => number.as_f64().is_some_and(|number| number != 0.0),
        Some(Value::String(text)) => !text.is_empty(),
        Some(Value::Array(values)) => !values.is_empty(),
        Some(Value::Object(values)) => !values.is_empty(),
    }
}

pub(crate) fn error_reply(error: impl Into<String>) -> Reply {
    let mut reply = Reply::new();
    reply.insert("ok".to_owned(), Value::from(false));
    reply.insert("error".to_owned(), Value::from(error.into()));
    reply
}

pub(crate) fn python_text(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => "None".to_owned(),
        Some(Value::Bool(true)) => "True".to_owned(),
        Some(Value::Bool(false)) => "False".to_owned(),
        Some(Value::String(text)) => text.clone(),
        Some(Value::Number(number)) => number.to_string(),
        Some(value @ (Value::Array(_) | Value::Object(_))) => {
            serde_json::to_string(value).unwrap_or_else(|_| "null".to_owned())
        }
    }
}

fn pick(reply: &Reply, keys: &[&str]) -> Reply {
    let mut out = Map::new();
    for key in keys {
        if let Some(value) = reply.get(*key) {
            out.insert((*key).to_owned(), value.clone());
        }
    }
    out
}

fn integer_field(fields: &Fields, key: &str, default: i64) -> i64 {
    if !truthy(fields.get(key)) {
        return default;
    }
    fields
        .get(key)
        .and_then(Value::as_i64)
        .or_else(|| {
            fields
                .get(key)
                .and_then(Value::as_f64)
                .map(|value| value as i64)
        })
        .unwrap_or(default)
}

fn integer_pair(value: Option<&Value>, message: &str) -> Result<[i64; 2], GameIoError> {
    let values = value
        .and_then(Value::as_array)
        .ok_or_else(|| GameIoError::new(message))?;
    if values.len() < 2 {
        return Err(GameIoError::new(message));
    }
    let first = values[0]
        .as_i64()
        .ok_or_else(|| GameIoError::new(message))?;
    let second = values[1]
        .as_i64()
        .ok_or_else(|| GameIoError::new(message))?;
    Ok([first, second])
}

fn duration_ms(value: f64) -> Duration {
    if !value.is_finite() || value <= 0.0 {
        Duration::ZERO
    } else {
        Duration::from_secs_f64(value / 1_000.0)
    }
}

fn unknown_op(text: &str) -> bool {
    let compact = text
        .chars()
        .filter(|character| !character.is_whitespace())
        .collect::<String>()
        .to_lowercase();
    compact.contains("未知的op") || compact.contains("unknownop")
}

fn support() -> &'static Mutex<WalkpathSupport> {
    WALKPATH_SUPPORT.get_or_init(|| Mutex::new(HashMap::new()))
}

fn walkpath_unsupported(link: &Arc<BridgeLink>) -> bool {
    let key = Arc::as_ptr(link) as usize;
    let mut guard = support().lock().unwrap_or_else(|err| err.into_inner());
    let Some((cached, unsupported)) = guard.get(&key) else {
        return false;
    };
    if cached.upgrade().is_none() {
        guard.remove(&key);
        return false;
    }
    *unsupported
}

fn set_walkpath_unsupported(link: &Arc<BridgeLink>, unsupported: bool) {
    support()
        .lock()
        .unwrap_or_else(|err| err.into_inner())
        .insert(
            Arc::as_ptr(link) as usize,
            (Arc::downgrade(link), unsupported),
        );
}

pub(crate) fn note_walkpath_unsupported(link: &Arc<BridgeLink>, reply: &Reply) {
    if !truthy(reply.get("ok")) && reply.get("error") == Some(&Value::from(WALKPATH_UNSUPPORTED)) {
        set_walkpath_unsupported(link, true);
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::time::Duration;

    use serde::Deserialize;
    use serde_json::{Map, Value, json};
    use tokio_util::sync::CancellationToken;

    use super::super::bridge::fake::{FakeBridge, make_link};
    use super::{LiveGameIO, WALKPATH_UNSUPPORTED, through_link};
    use crate::types::{Fields, GameIO, Reply};

    #[derive(Debug, Deserialize)]
    struct LinkCase {
        name: String,
        op: String,
        fields: Fields,
        wait: f64,
        reply: Value,
        calls: Vec<LinkCall>,
        expected: Reply,
    }

    #[derive(Debug, Deserialize)]
    struct LinkCall {
        method: String,
        op: String,
        fields: Fields,
    }

    #[tokio::test]
    async fn through_link_matches_every_local_reference_case() {
        let cases: Vec<LinkCase> =
            serde_json::from_str(include_str!("../../../../test/fixtures/io/link-pilot.json"))
                .expect("link fixture");
        for item in cases {
            let mut server = FakeBridge::new("test-token");
            server.start().await;
            let reply = item.reply.clone();
            server.set_reply_factory(move |request| reply_with_id(request, reply.clone()));
            let command_reply = item.reply.clone();
            server.set_command_reply_factory(move |request| {
                reply_with_id(request, command_reply.clone())
            });
            let link = make_link(&server, None).await;
            let cancel = CancellationToken::new();
            let actual = through_link(
                &link,
                &item.op,
                &item.fields,
                (item.wait * 1_000.0) as u64,
                &cancel,
                "FF5 玩家",
            )
            .await
            .unwrap_or_else(|err| panic!("{} failed: {err}", item.name));
            assert_eq!(
                strip_transport_envelope(Value::Object(actual)),
                Value::Object(item.expected),
                "{}",
                item.name
            );
            assert_eq!(item.calls.len(), 1, "{}", item.name);
            let call = &item.calls[0];
            let requests = if call.method == "command" {
                server.commands()
            } else {
                server.queries()
            };
            assert_eq!(requests.len(), 1, "{}", item.name);
            let mut expected = json!({"id": 1, "op": call.op});
            expected
                .as_object_mut()
                .expect("expected request object")
                .extend(call.fields.clone());
            if call.op == "keys" {
                let object = expected.as_object_mut().expect("expected request object");
                object.insert("via".to_owned(), json!("game"));
                object.insert("from".to_owned(), json!("FF5 玩家"));
            }
            assert_eq!(
                Value::Object(requests[0].request.clone()),
                expected,
                "{}",
                item.name
            );
            link.close();
            server.stop().await;
        }
    }

    #[tokio::test]
    async fn through_link_rejects_an_unknown_op_without_calling_the_bridge() {
        let mut server = FakeBridge::new("test-token");
        server.start().await;
        let link = make_link(&server, None).await;
        let error = through_link(
            &link,
            "no-such-op",
            &Fields::new(),
            30_000,
            &CancellationToken::new(),
            "FF5 玩家",
        )
        .await
        .expect_err("unknown op must fail");
        assert_eq!(error.to_string(), "不认识的 op:no-such-op");
        assert!(server.queries().is_empty());
        assert!(server.commands().is_empty());
        link.close();
        server.stop().await;
    }

    #[tokio::test]
    async fn keys_hold_and_stop_use_virtual_gamepad_commands() {
        let mut server = FakeBridge::new("test-token");
        server.start().await;
        server.set_command_reply_factory(|request| {
            reply_with_id(request, json!({"ok": true, "sent": 1}))
        });
        let link = Arc::new(make_link(&server, None).await);
        let io = LiveGameIO::new(Arc::clone(&link), "ff3").expect("live io");
        let cancel = CancellationToken::new();
        assert_eq!(
            io.send(
                "keys",
                Some(fields(json!({"keys": ["Enter"]}))),
                None,
                &cancel
            )
            .await
            .expect("keys"),
            fields(json!({"ok": true, "sent": 1}))
        );
        io.send(
            "hold",
            Some(fields(json!({"key": "PadL1", "down": true, "ms": 2500}))),
            None,
            &cancel,
        )
        .await
        .expect("hold");
        io.send("stop", None, None, &cancel).await.expect("stop");
        let commands = server.commands();
        assert_eq!(commands[0].request.get("from"), Some(&json!("FF3 玩家")));
        assert_eq!(commands[0].request.get("via"), Some(&json!("game")));
        assert_eq!(commands[1].request.get("op"), Some(&json!("hold")));
        assert_eq!(commands[2].request.get("op"), Some(&json!("stop")));
        link.close();
        server.stop().await;
    }

    #[tokio::test]
    async fn game_io_query_unwraps_bridge_and_defaults_to_empty_object() {
        let mut server = FakeBridge::new("test-token");
        server.start().await;
        server.set_reply_factory(|request| {
            reply_with_id(request, json!({"ok": true, "pos": {"map": 238}}))
        });
        let link = Arc::new(make_link(&server, None).await);
        let io = LiveGameIO::new(Arc::clone(&link), "ff5").expect("live io");
        let cancel = CancellationToken::new();
        assert_eq!(
            strip_transport_envelope(Value::Object(
                io.query("pos", None, &cancel).await.expect("query"),
            )),
            json!({"ok": true, "pos": {"map": 238}})
        );
        server.set_reply_factory(|request| reply_with_id(request, json!({})));
        assert!(
            io.query("pos", None, &cancel)
                .await
                .expect("empty query")
                .is_empty()
        );
        assert_eq!(server.queries()[0].request.get("q"), None);
        link.close();
        server.stop().await;
    }

    #[tokio::test]
    async fn old_bridge_walkpath_is_asked_only_once_per_live_link() {
        let mut server = FakeBridge::new("test-token");
        server.start().await;
        server.set_command_reply_factory(|request| {
            reply_with_id(request, json!({"ok": false, "error": "未知的 op:walkpath"}))
        });
        let link = Arc::new(make_link(&server, None).await);
        let first = LiveGameIO::new(Arc::clone(&link), "ff5").expect("first io");
        let second = LiveGameIO::new(Arc::clone(&link), "ff5").expect("second io");
        let path = fields(json!({"path": [[0, 0], [1, 0]], "timeoutMs": 10000}));
        let cancel = CancellationToken::new();
        assert_eq!(
            first
                .send("walkpath", Some(path.clone()), None, &cancel)
                .await
                .expect("first"),
            fields(json!({"ok": false, "error": WALKPATH_UNSUPPORTED}))
        );
        assert_eq!(
            second
                .send("walkpath", Some(path), None, &cancel)
                .await
                .expect("second"),
            fields(json!({"ok": false, "error": WALKPATH_UNSUPPORTED}))
        );
        assert_eq!(server.commands().len(), 1);
        link.close();
        server.stop().await;
    }

    #[tokio::test]
    async fn walkpath_command_outlasts_bridge_timeout_and_keeps_result_shape() {
        let mut server = FakeBridge::new("test-token");
        server.start().await;
        server.set_command_reply_factory(|request| {
            reply_with_id(
                request,
                json!({
                    "ok": true,
                    "reason": "arrived",
                    "index": 2,
                    "steps": 2,
                    "pos": {"map": 1, "cell": [2, 0]},
                    "next": null,
                    "turns": []
                }),
            )
        });
        let link = Arc::new(make_link(&server, None).await);
        let io = LiveGameIO::new(Arc::clone(&link), "ff5").expect("live io");
        let result = io
            .send(
                "walkpath",
                Some(fields(json!({
                    "path": [[0, 0], [1, 0], [2, 0]],
                    "timeoutMs": 60000,
                    "blockedMs": 800,
                    "turnLead": 0.6
                }))),
                Some(65_000),
                &CancellationToken::new(),
            )
            .await
            .expect("walkpath");
        assert_eq!(result.get("reason"), Some(&json!("arrived")));
        assert_eq!(result.get("next"), Some(&Value::Null));
        assert_eq!(
            server.commands()[0].request.get("blockedMs"),
            Some(&json!(800))
        );
        link.close();
        server.stop().await;
    }

    #[tokio::test]
    async fn sleep_and_walkpath_stop_immediately_on_cancellation() {
        let mut server = FakeBridge::new("test-token");
        server.start().await;
        server.set_reply_delay_ms(5_000);
        let link = Arc::new(make_link(&server, None).await);
        let io = LiveGameIO::new(Arc::clone(&link), "ff5").expect("live io");
        let cancel = CancellationToken::new();
        let trigger = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(20)).await;
            trigger.cancel();
        });
        let error = io
            .sleep(10_000, &cancel)
            .await
            .expect_err("sleep cancellation");
        assert_eq!(error.to_string(), "操作已取消");

        let cancel = CancellationToken::new();
        let trigger = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(20)).await;
            trigger.cancel();
        });
        let error = io
            .send(
                "walkpath",
                Some(fields(json!({"path": [[0, 0]], "timeoutMs": 60000}))),
                Some(65_000),
                &cancel,
            )
            .await
            .expect_err("walkpath cancellation");
        assert_eq!(error.to_string(), "操作已取消");
        link.close();
        server.stop().await;
    }

    #[tokio::test]
    async fn minimized_mode_rejects_focus_shot_quit_and_powershell() {
        let mut server = FakeBridge::new("test-token");
        server.start().await;
        let link = Arc::new(make_link(&server, None).await);
        let io = LiveGameIO::new(Arc::clone(&link), "ff5").expect("live io");
        let cancel = CancellationToken::new();
        for op in ["focus", "shot", "quit"] {
            let error = io
                .send(op, None, None, &cancel)
                .await
                .expect_err("disabled op");
            assert_eq!(error.to_string(), "本机模式最小化运行，不切前台、不截图");
        }
        let shot = io
            .send(
                "keys",
                Some(fields(json!({"keys": ["Enter"], "shot": true}))),
                None,
                &cancel,
            )
            .await
            .expect_err("keys screenshot must be disabled");
        assert_eq!(shot.to_string(), "本机模式最小化运行，不切前台、不截图");
        assert_eq!(
            io.run_ps("Get-Date", &cancel)
                .await
                .expect_err("no PowerShell")
                .to_string(),
            "本机模式没有 PowerShell 试玩助手"
        );
        assert!(server.commands().is_empty());
        assert!(server.queries().is_empty());
        link.close();
        server.stop().await;
    }

    #[tokio::test]
    async fn live_io_records_recent_virtual_gamepad_inputs_capped_at_30() {
        let mut server = FakeBridge::new("test-token");
        server.start().await;
        server.set_command_reply_factory(|request| {
            reply_with_id(request, json!({"ok": true, "sent": 1}))
        });
        let link = Arc::new(make_link(&server, None).await);
        let io = LiveGameIO::new(Arc::clone(&link), "ff5").expect("live io");
        let cancel = CancellationToken::new();

        // Send 35 key presses, one hold, and one stop -> 37 total inputs, ring retains latest 30.
        let keys: Vec<String> = (0..35).map(|i| format!("Key{i}")).collect();
        io.send("keys", Some(fields(json!({"keys": keys}))), None, &cancel)
            .await
            .expect("keys");
        io.send(
            "hold",
            Some(fields(json!({"key": "PadL1", "down": true, "ms": 500}))),
            None,
            &cancel,
        )
        .await
        .expect("hold");
        io.send("stop", None, None, &cancel).await.expect("stop");
        // Non-input status command must not enter the input history.
        io.send("status", None, None, &cancel)
            .await
            .expect("status");

        let history = io.recent_inputs();
        assert_eq!(history.len(), 30);
        assert_eq!(history[0].key, "Key7");
        assert_eq!(history[27].key, "Key34");
        assert_eq!(history[28].key, "PadL1:down");
        assert_eq!(history[29].key, "stop");
        for item in &history {
            assert!(
                item.at.ends_with('Z') && item.at.len() == 24,
                "invalid ISO timestamp: {}",
                item.at
            );
        }
        assert_eq!(link.recent_inputs(), history);
        link.close();
        server.stop().await;
    }

    fn reply_with_id(request: &Map<String, Value>, reply: Value) -> Value {
        let mut reply = reply.as_object().cloned().unwrap_or_default();
        reply.insert("type".to_owned(), json!("reply"));
        reply.insert(
            "re".to_owned(),
            request.get("id").cloned().unwrap_or(Value::Null),
        );
        reply.insert(
            "op".to_owned(),
            request.get("op").cloned().unwrap_or(Value::Null),
        );
        Value::Object(reply)
    }

    fn fields(value: Value) -> Fields {
        value.as_object().expect("fields object").clone()
    }

    fn strip_transport_envelope(value: Value) -> Value {
        let Value::Object(mut object) = value else {
            return value;
        };
        object.remove("type");
        object.remove("re");
        object.remove("op");
        if let Some(reply) = object.remove("reply") {
            object.insert("reply".to_owned(), strip_transport_envelope(reply));
        }
        Value::Object(object)
    }
}
