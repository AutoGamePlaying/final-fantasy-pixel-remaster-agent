//! The local-only translation of `machine/pilot-agent.ps1`'s virtual-gamepad loops.
//! All input uses `BridgeLink`'s `hold`/`keys` commands. There is deliberately no focus check,
//! screenshot, `SendInput`, `.abort` file, or PowerShell process (`docs/rust-plan.md` §1 & R5).

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use ffpr_data::shared::Json;
use serde_json::{Map, Value};
use tokio::io::{AsyncReadExt, AsyncSeekExt};
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;

use super::bridge::BridgeLink;
use super::live_io::{error_reply, python_text, sleep_ms, truthy};
use crate::types::{Fields, GameIoError, Reply};

const COMMAND_TIMEOUT: Duration = Duration::from_secs(60);
const PROBE_TAIL_BYTES: u64 = 32_768;

pub struct Pilot {
    link: Arc<BridgeLink>,
    probe_dir: Option<PathBuf>,
    game: Option<String>,
}

impl Pilot {
    pub fn new(link: Arc<BridgeLink>, probe_dir: Option<PathBuf>) -> Self {
        Self {
            link,
            probe_dir,
            game: None,
        }
    }

    pub fn for_game(mut self, game: &str) -> Self {
        self.game = Some(game.to_owned());
        self
    }

    pub(crate) fn set_probe_dir(&mut self, probe_dir: PathBuf) {
        self.probe_dir = Some(probe_dir);
    }

    fn ensure_running(&self) -> Result<(), GameIoError> {
        #[cfg(windows)]
        if let Some(game) = &self.game {
            let executable = super::running::game_exe_name(game)
                .map_err(|err| GameIoError::new(err.to_string()))?;
            let processes = agp_platform::process::find_processes(executable)
                .map_err(|err| GameIoError::new(format!("检查游戏进程失败:{err}")))?;
            if processes.is_empty() {
                return Err(GameIoError::new("game_not_running"));
            }
        }
        Ok(())
    }

    /// Translates `Get-Status`; the bridge answering means that the game is running.
    pub async fn status(
        &self,
        game: &str,
        cancellation: &CancellationToken,
    ) -> Result<Reply, GameIoError> {
        let status = self
            .link
            .command_with_timeout("status", &Fields::new(), COMMAND_TIMEOUT, cancellation)
            .await
            .map_err(link_error)?;
        Ok(reply([
            ("ok", Value::from(true)),
            ("game", Value::from(game)),
            ("running", Value::from(true)),
            (
                "focused",
                status.get("focused").cloned().unwrap_or(Value::Null),
            ),
            (
                "locked",
                status.get("locked").cloned().unwrap_or(Value::Null),
            ),
            (
                "foreground",
                status.get("foreground").cloned().unwrap_or(Value::Null),
            ),
        ]))
    }

    /// Translates `Invoke-Keys` using only the bridge's virtual gamepad.
    pub async fn invoke_keys(
        &self,
        keys: Value,
        gap: i64,
        cancellation: &CancellationToken,
    ) -> Result<Reply, GameIoError> {
        if let Err(err) = self.ensure_running() {
            return Ok(error_reply(err.0));
        }
        let mut fields = Fields::new();
        fields.insert("keys".to_owned(), keys);
        fields.insert("gap".to_owned(), Value::from(gap));
        fields.insert("via".to_owned(), Value::from("game"));
        fields.insert("from".to_owned(), Value::from("试玩助手"));
        let result = self
            .link
            .command_with_timeout("keys", &fields, COMMAND_TIMEOUT, cancellation)
            .await
            .map_err(link_error)?;
        let ok = truthy(result.get("ok"));
        let mut out = reply([
            ("ok", Value::from(ok)),
            ("sent", result.get("sent").cloned().unwrap_or(Value::Null)),
        ]);
        if !ok {
            out.insert(
                "error".to_owned(),
                result.get("error").cloned().unwrap_or(Value::Null),
            );
        }
        Ok(out)
    }

    pub(crate) async fn walk(
        &self,
        x: i64,
        y: i64,
        timeout_ms: i64,
        cancellation: &CancellationToken,
    ) -> Result<Reply, GameIoError> {
        let result = self.walk_inner(x, y, timeout_ms, cancellation).await;
        pilot_result(result, cancellation)
    }

    async fn walk_inner(
        &self,
        x: i64,
        y: i64,
        timeout_ms: i64,
        cancellation: &CancellationToken,
    ) -> Result<Reply, GameIoError> {
        self.ensure_running()?;
        let started = Instant::now();
        let deadline = started + duration_from_ms(timeout_ms);
        let mut blocked: Vec<&'static str> = Vec::new();
        let mut steps = 0_i64;
        while Instant::now() < deadline {
            check_cancelled(cancellation)?;
            let mut position = self.get_position(cancellation).await?;
            let Some(start_cell) = cell(&position) else {
                return Ok(reply([
                    ("ok", Value::from(false)),
                    ("error", Value::from("no_player")),
                    ("pos", position),
                ]));
            };
            if let Some(why) = interruption(&position) {
                return Ok(reply([
                    ("ok", Value::from(false)),
                    ("error", Value::from(format!("interrupted:{why}"))),
                    ("pos", position),
                    ("steps", Value::from(steps)),
                ]));
            }
            let dx = x - start_cell[0];
            let dy = y - start_cell[1];
            if dx == 0 && dy == 0 {
                return Ok(reply([
                    ("ok", Value::from(true)),
                    ("pos", position),
                    ("steps", Value::from(steps)),
                ]));
            }

            // Try the longer axis first; a tie keeps X first, as in the PowerShell stable sort.
            let mut candidates = Vec::new();
            if dx != 0 {
                candidates.push(Candidate::horizontal(dx));
            }
            if dy != 0 {
                candidates.push(Candidate::vertical(dy));
            }
            let choice = candidates
                .into_iter()
                .filter(|candidate| !blocked.contains(&candidate.key))
                .reduce(|best, candidate| {
                    if candidate.left > best.left {
                        candidate
                    } else {
                        best
                    }
                });
            let Some(choice) = choice else {
                return Ok(reply([
                    ("ok", Value::from(false)),
                    ("error", Value::from("blocked")),
                    ("pos", position),
                    ("steps", Value::from(steps)),
                    (
                        "tried",
                        Value::Array(blocked.iter().map(|key| Value::from(*key)).collect()),
                    ),
                ]));
            };
            let goal = if choice.axis == 0 { x } else { y };
            let start = start_cell[choice.axis];
            let segment = self
                .hold_walk_segment(choice, goal, start, deadline, cancellation)
                .await;
            let release = self
                .set_button(choice.key, false, 1_500, cancellation)
                .await;
            let (stop, settled_position, hit_block) = match segment {
                Ok(value) => value,
                Err(err) => {
                    if let Err(release_err) = release {
                        if cancellation.is_cancelled() {
                            return Err(GameIoError::new("操作已取消"));
                        }
                        return Err(release_err);
                    }
                    return Err(err);
                }
            };
            release?;
            position = settled_position;
            if hit_block && !blocked.contains(&choice.key) {
                blocked.push(choice.key);
            }

            // Let the step in progress finish before deciding what to do next.
            for _ in 0..12 {
                check_cancelled(cancellation)?;
                sleep_ms(25, cancellation).await?;
                position = self.get_position(cancellation).await?;
                if !truthy(position.get("moving")) {
                    break;
                }
            }
            if let Some(stop) = stop {
                return Ok(reply([
                    ("ok", Value::from(false)),
                    ("error", Value::from(stop)),
                    ("pos", position),
                    ("steps", Value::from(steps)),
                ]));
            }
            if let Some(current_cell) = cell(&position) {
                let distance = current_cell[choice.axis] - start;
                if distance != 0 {
                    steps += distance.abs();
                    // Progress on one axis may have opened the other one.
                    blocked.retain(|key| *key == choice.key);
                }
            }
        }
        let position = self.get_position(cancellation).await?;
        Ok(reply([
            ("ok", Value::from(false)),
            ("error", Value::from("timeout")),
            ("pos", position),
            ("steps", Value::from(steps)),
        ]))
    }

    async fn hold_walk_segment(
        &self,
        choice: Candidate,
        goal: i64,
        start: i64,
        deadline: Instant,
        cancellation: &CancellationToken,
    ) -> Result<(Option<String>, Value, bool), GameIoError> {
        self.set_button(choice.key, true, 1_500, cancellation)
            .await?;
        let mut renewed = Instant::now();
        let mut last_cell = start;
        let mut last_progress = Instant::now();
        let mut stop = None;
        let mut hit_block = false;
        let mut position;
        loop {
            check_cancelled(cancellation)?;
            sleep_ms(25, cancellation).await?;
            position = self.get_position(cancellation).await?;
            if let Some(why) = interruption(&position) {
                stop = Some(format!("interrupted:{why}"));
                break;
            }
            if renewed.elapsed() > Duration::from_millis(400) {
                self.set_button(choice.key, true, 1_500, cancellation)
                    .await?;
                renewed = Instant::now();
            }
            let Some(current_cell) = cell(&position) else {
                break;
            };
            let now = current_cell[choice.axis];
            if now != last_cell {
                last_cell = now;
                last_progress = Instant::now();
            }
            if (goal - now) * choice.sign <= 0 {
                break;
            }
            if last_progress.elapsed() > Duration::from_millis(800) {
                hit_block = true;
                break;
            }
            if Instant::now() > deadline {
                break;
            }
        }
        Ok((stop, position, hit_block))
    }

    pub(crate) async fn battle(
        &self,
        timeout_ms: i64,
        every_ms: i64,
        cancellation: &CancellationToken,
    ) -> Result<Reply, GameIoError> {
        let result = self.battle_inner(timeout_ms, every_ms, cancellation).await;
        pilot_result(result, cancellation)
    }

    async fn battle_inner(
        &self,
        timeout_ms: i64,
        every_ms: i64,
        cancellation: &CancellationToken,
    ) -> Result<Reply, GameIoError> {
        self.ensure_running()?;
        let started = Instant::now();
        let deadline = started + duration_from_ms(timeout_ms);
        let mut presses = 0_i64;
        while Instant::now() < deadline {
            check_cancelled(cancellation)?;
            let position = self.get_position(cancellation).await?;
            let in_battle = truthy(position.get("battle"))
                || position.get("state").and_then(Value::as_str) == Some("Battle");
            if !in_battle {
                let seconds = (started.elapsed().as_secs_f64() * 10.0).round() / 10.0;
                return Ok(reply([
                    ("ok", Value::from(true)),
                    ("presses", Value::from(presses)),
                    ("seconds", Value::from(seconds)),
                    ("pos", position),
                ]));
            }
            self.press_button("Enter", 60, cancellation).await?;
            presses += 1;
            sleep_ms(every_ms.max(0) as u64, cancellation).await?;
        }
        let position = self.get_position(cancellation).await?;
        Ok(reply([
            ("ok", Value::from(false)),
            ("error", Value::from("timeout")),
            ("presses", Value::from(presses)),
            ("pos", position),
        ]))
    }

    pub(crate) async fn leave(
        &self,
        cancellation: &CancellationToken,
    ) -> Result<Reply, GameIoError> {
        let result = self.leave_inner(cancellation).await;
        pilot_result(result, cancellation)
    }

    async fn leave_inner(&self, cancellation: &CancellationToken) -> Result<Reply, GameIoError> {
        self.ensure_running()?;
        for index in 0..8 {
            check_cancelled(cancellation)?;
            let position = self.get_position(cancellation).await?;
            if position.get("state").and_then(Value::as_str) == Some("Player") {
                return Ok(reply([
                    ("ok", Value::from(true)),
                    ("presses", Value::from(index)),
                    ("pos", position),
                ]));
            }
            self.press_button("Backspace", 70, cancellation).await?;
            sleep_ms(450, cancellation).await?;
        }
        let position = self.get_position(cancellation).await?;
        Ok(reply([
            ("ok", Value::from(false)),
            ("error", Value::from("still_in_menu")),
            ("pos", position),
        ]))
    }

    pub(crate) async fn wait_free(
        &self,
        timeout_ms: i64,
        cancellation: &CancellationToken,
    ) -> Result<Reply, GameIoError> {
        let result = self.wait_free_inner(timeout_ms, cancellation).await;
        pilot_result(result, cancellation)
    }

    async fn wait_free_inner(
        &self,
        timeout_ms: i64,
        cancellation: &CancellationToken,
    ) -> Result<Reply, GameIoError> {
        let deadline = Instant::now() + duration_from_ms(timeout_ms);
        while Instant::now() < deadline {
            check_cancelled(cancellation)?;
            let position = self.get_position(cancellation).await?;
            if interruption(&position).is_none() {
                return Ok(reply([("ok", Value::from(true)), ("pos", position)]));
            }
            sleep_ms(200, cancellation).await?;
        }
        let position = self.get_position(cancellation).await?;
        Ok(reply([
            ("ok", Value::from(false)),
            ("error", Value::from("timeout")),
            ("pos", position),
        ]))
    }

    pub(crate) async fn story(
        &self,
        page_ms: i64,
        timeout_ms: i64,
        cancellation: &CancellationToken,
    ) -> Result<Reply, GameIoError> {
        let result = self.story_inner(page_ms, timeout_ms, cancellation).await;
        pilot_result(result, cancellation)
    }

    async fn story_inner(
        &self,
        page_ms: i64,
        timeout_ms: i64,
        cancellation: &CancellationToken,
    ) -> Result<Reply, GameIoError> {
        self.ensure_running()?;
        let deadline = Instant::now() + duration_from_ms(timeout_ms);
        let mut pages = 0_i64;
        let mut page_key: Option<String> = None;
        let mut page_since = Instant::now();
        let mut last_press: Option<Instant> = None;
        let mut free_since: Option<Instant> = None;
        // 11-02: FF5's naming box opens inside Event. After 1.5 s, poll textinput at most every 3 s.
        let mut event_since: Option<Instant> = None;
        let mut last_text_input: Option<Instant> = None;
        while Instant::now() < deadline {
            check_cancelled(cancellation)?;
            sleep_ms(200, cancellation).await?;
            let Some(sample) = self.get_last_sample(cancellation).await? else {
                continue;
            };
            for kind in ["select", "multiple"] {
                let choice = sample
                    .get("choice")
                    .and_then(Value::as_object)
                    .and_then(|c| c.get(kind));
                if choice
                    .and_then(|c| c.get("open"))
                    .is_some_and(|open| truthy(Some(open)))
                {
                    return Ok(reply([
                        ("ok", Value::from(true)),
                        ("stop", Value::from("choice")),
                        ("kind", Value::from(kind)),
                        (
                            "options",
                            choice
                                .and_then(|c| c.get("options"))
                                .cloned()
                                .unwrap_or(Value::Null),
                        ),
                        ("pages", Value::from(pages)),
                    ]));
                }
            }
            if sample
                .get("battle")
                .and_then(|battle| battle.get("active"))
                .is_some_and(|active| truthy(Some(active)))
            {
                return Ok(reply([
                    ("ok", Value::from(true)),
                    ("stop", Value::from("battle")),
                    ("pages", Value::from(pages)),
                ]));
            }
            let dialog = sample.get("dialog").and_then(Value::as_object);
            if dialog
                .and_then(|dialog| dialog.get("open"))
                .is_some_and(|open| truthy(Some(open)))
            {
                free_since = None;
                event_since = None;
                let key = dialog_key(dialog);
                if page_key.as_deref() != Some(key.as_str()) {
                    page_key = Some(key);
                    page_since = Instant::now();
                }
                let since_press = last_press
                    .map(|pressed| pressed.elapsed().as_secs_f64() * 1_000.0)
                    .unwrap_or(f64::INFINITY);
                let press_gap = (page_ms as f64 / 2.0).max(1_500.0);
                if page_since.elapsed().as_secs_f64() * 1_000.0 >= page_ms as f64
                    && since_press >= press_gap
                {
                    self.press_button("Enter", 70, cancellation).await?;
                    last_press = Some(Instant::now());
                    pages += 1;
                }
                continue;
            }
            let state = sample
                .get("scene")
                .and_then(|scene| scene.get("state"))
                .and_then(Value::as_str)
                .unwrap_or("");
            // 10-29: FieldHelp ignores Enter; return it to the engine instead of waiting it out.
            if matches!(state, "Shop" | "Menu" | "ChangeName" | "FieldHelp") {
                return Ok(reply([
                    ("ok", Value::from(true)),
                    ("stop", Value::from(format!("state:{state}"))),
                    ("pages", Value::from(pages)),
                ]));
            }
            if state == "Event" {
                let since = event_since.get_or_insert_with(Instant::now);
                let since_input = last_text_input
                    .map(|queried| queried.elapsed().as_secs_f64() * 1_000.0)
                    .unwrap_or(f64::INFINITY);
                if since.elapsed() >= Duration::from_millis(1_500) && since_input >= 3_000.0 {
                    last_text_input = Some(Instant::now());
                    // The probe has no textinput field; a bridge hiccup must not end the story.
                    let text_input =
                        match self.query("textinput", &Fields::new(), cancellation).await {
                            Ok(text_input) => Some(text_input),
                            Err(_) => {
                                check_cancelled(cancellation)?;
                                None
                            }
                        };
                    if let Some(text_input) = text_input {
                        let open = text_input
                            .get("textinput")
                            .and_then(|input| input.get("open"))
                            .is_some_and(|open| truthy(Some(open)));
                        let focused = text_input
                            .get("textinput")
                            .and_then(|input| input.get("fields"))
                            .and_then(Value::as_array)
                            .is_some_and(|fields| {
                                fields.iter().any(|field| truthy(field.get("focused")))
                            });
                        if open && focused {
                            return Ok(reply([
                                ("ok", Value::from(true)),
                                ("stop", Value::from("textinput")),
                                ("pages", Value::from(pages)),
                            ]));
                        }
                    }
                }
            } else {
                event_since = None;
            }
            if state == "Player" {
                let since = free_since.get_or_insert_with(Instant::now);
                if since.elapsed() >= Duration::from_secs(2) {
                    return Ok(reply([
                        ("ok", Value::from(true)),
                        ("stop", Value::from("free")),
                        ("pages", Value::from(pages)),
                        (
                            "map",
                            sample
                                .get("user")
                                .and_then(|user| user.get("mapId"))
                                .cloned()
                                .unwrap_or(Value::Null),
                        ),
                        (
                            "cell",
                            sample
                                .get("field")
                                .and_then(|field| field.get("cell"))
                                .cloned()
                                .unwrap_or(Value::Null),
                        ),
                    ]));
                }
            } else {
                free_since = None;
            }
        }
        Ok(reply([
            ("ok", Value::from(false)),
            ("error", Value::from("timeout")),
            ("pages", Value::from(pages)),
        ]))
    }

    /// Reads the newest `sample` in the newest probe's final 32 KiB (`Get-LastSample`).
    pub async fn get_last_sample(
        &self,
        cancellation: &CancellationToken,
    ) -> Result<Option<Value>, GameIoError> {
        let Some(probe_dir) = self.probe_dir.as_deref() else {
            return Ok(None);
        };
        check_cancelled(cancellation)?;
        let Some(path) = newest_probe(probe_dir).await? else {
            return Ok(None);
        };
        let mut file = tokio::fs::File::open(&path)
            .await
            .map_err(|err| GameIoError::new(format!("读不了剧情探针 {}:{err}", path.display())))?;
        let length = file
            .metadata()
            .await
            .map_err(|err| {
                GameIoError::new(format!("读不了剧情探针长度 {}:{err}", path.display()))
            })?
            .len();
        let start = length.saturating_sub(PROBE_TAIL_BYTES);
        file.seek(std::io::SeekFrom::Start(start))
            .await
            .map_err(|err| {
                GameIoError::new(format!("定位剧情探针失败 {}:{err}", path.display()))
            })?;
        let mut bytes = Vec::new();
        file.take(length - start)
            .read_to_end(&mut bytes)
            .await
            .map_err(|err| GameIoError::new(format!("读剧情探针失败 {}:{err}", path.display())))?;
        check_cancelled(cancellation)?;
        let text = String::from_utf8_lossy(&bytes);
        let lines: Vec<&str> = text.split('\n').collect();
        for line in lines.iter().skip(1).rev() {
            if !line.contains("\"type\":\"sample\"") {
                continue;
            }
            if let Ok(value) = serde_json::from_str::<Value>(line) {
                return Ok(Some(value));
            }
        }
        Ok(None)
    }

    async fn get_position(&self, cancellation: &CancellationToken) -> Result<Value, GameIoError> {
        let reply = self.query("pos", &Fields::new(), cancellation).await?;
        Ok(reply.get("pos").cloned().unwrap_or(Value::Null))
    }

    async fn query(
        &self,
        op: &str,
        fields: &Fields,
        cancellation: &CancellationToken,
    ) -> Result<Json, GameIoError> {
        let reply = self
            .link
            .query(op, fields, cancellation)
            .await
            .map_err(link_error)?;
        if !truthy(reply.get("ok")) {
            return Err(GameIoError::new(format!(
                "bridge_error:{}",
                python_text(reply.get("error"))
            )));
        }
        Ok(reply)
    }

    async fn set_button(
        &self,
        name: &str,
        down: bool,
        ms: i64,
        cancellation: &CancellationToken,
    ) -> Result<(), GameIoError> {
        // A held game button releases itself after Ms unless renewed, so a dead walker cannot
        // leave the party walking. This is the bridge's virtual gamepad, never SendInput.
        let mut fields = Fields::new();
        fields.insert("key".to_owned(), Value::from(name));
        fields.insert("down".to_owned(), Value::from(down));
        fields.insert("ms".to_owned(), Value::from(ms));
        let result = self
            .link
            .command_with_timeout("hold", &fields, COMMAND_TIMEOUT, cancellation)
            .await
            .map_err(link_error)?;
        if !truthy(result.get("ok")) {
            return Err(GameIoError::new(format!(
                "button_failed:{}",
                python_text(result.get("error"))
            )));
        }
        Ok(())
    }

    async fn press_button(
        &self,
        name: &str,
        hold_ms: u64,
        cancellation: &CancellationToken,
    ) -> Result<(), GameIoError> {
        self.set_button(name, true, 1_500, cancellation).await?;
        let waited = sleep_ms(hold_ms, cancellation).await;
        let released = self.set_button(name, false, 1_500, cancellation).await;
        match (waited, released) {
            (Err(err), _) => Err(err),
            (Ok(()), Err(err)) => Err(err),
            (Ok(()), Ok(())) => Ok(()),
        }
    }
}

#[derive(Clone, Copy)]
struct Candidate {
    key: &'static str,
    axis: usize,
    sign: i64,
    left: i64,
}

impl Candidate {
    fn horizontal(dx: i64) -> Self {
        Self {
            key: if dx > 0 { "Right" } else { "Left" },
            axis: 0,
            sign: if dx > 0 { 1 } else { -1 },
            left: dx.abs(),
        }
    }

    fn vertical(dy: i64) -> Self {
        Self {
            key: if dy > 0 { "Down" } else { "Up" },
            axis: 1,
            sign: if dy > 0 { 1 } else { -1 },
            left: dy.abs(),
        }
    }
}

fn interruption(position: &Value) -> Option<String> {
    if truthy(position.get("battle")) {
        return Some("battle".to_owned());
    }
    if truthy(position.get("dialog")) {
        return Some("dialog".to_owned());
    }
    let state = position.get("state").and_then(Value::as_str);
    if !matches!(state, Some("Player" | "Transport")) {
        return Some(format!("state:{}", state.unwrap_or("")));
    }
    None
}

fn cell(position: &Value) -> Option<[i64; 2]> {
    let values = position.get("cell")?.as_array()?;
    Some([values.first()?.as_i64()?, values.get(1)?.as_i64()?])
}

async fn newest_probe(probe_dir: &Path) -> Result<Option<PathBuf>, GameIoError> {
    let mut entries = match tokio::fs::read_dir(probe_dir).await {
        Ok(entries) => entries,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => {
            return Err(GameIoError::new(format!(
                "列不了剧情探针目录 {}:{err}",
                probe_dir.display()
            )));
        }
    };
    let mut newest: Option<(std::time::SystemTime, PathBuf)> = None;
    while let Some(entry) = entries.next_entry().await.map_err(|err| {
        GameIoError::new(format!("列剧情探针目录失败 {}:{err}", probe_dir.display()))
    })? {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.starts_with("probe-") || !name.ends_with(".jsonl") {
            continue;
        }
        let modified = entry
            .metadata()
            .await
            .and_then(|metadata| metadata.modified())
            .map_err(|err| GameIoError::new(format!("读不了剧情探针时间 {name}:{err}")))?;
        if newest.as_ref().is_none_or(|(time, _)| modified > *time) {
            newest = Some((modified, entry.path()));
        }
    }
    Ok(newest.map(|(_, path)| path))
}

fn dialog_key(dialog: Option<&Map<String, Value>>) -> String {
    let page = dialog
        .and_then(|dialog| dialog.get("page"))
        .map(ps_interpolation)
        .unwrap_or_default();
    let lines = dialog
        .and_then(|dialog| dialog.get("lines"))
        .and_then(Value::as_array)
        .map(|lines| {
            lines
                .iter()
                .map(ps_interpolation)
                .collect::<Vec<_>>()
                .join("/")
        })
        .unwrap_or_default();
    format!("{page}|{lines}")
}

fn ps_interpolation(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::Bool(value) => value.to_string(),
        Value::Number(value) => value.to_string(),
        Value::String(value) => value.clone(),
        _ => value.to_string(),
    }
}

fn duration_from_ms(ms: i64) -> Duration {
    Duration::from_millis(ms.max(0) as u64)
}

fn check_cancelled(cancellation: &CancellationToken) -> Result<(), GameIoError> {
    if cancellation.is_cancelled() {
        Err(GameIoError::new("操作已取消"))
    } else {
        Ok(())
    }
}

fn link_error(err: super::bridge::LinkError) -> GameIoError {
    GameIoError::new(err.to_string())
}

fn pilot_result(
    result: Result<Reply, GameIoError>,
    cancellation: &CancellationToken,
) -> Result<Reply, GameIoError> {
    match result {
        Ok(reply) => Ok(reply),
        Err(err) if cancellation.is_cancelled() || err.0 == "操作已取消" => {
            Err(GameIoError::new("操作已取消"))
        }
        Err(err) => Ok(error_reply(err.0)),
    }
}

fn reply<const N: usize>(entries: [(&str, Value); N]) -> Reply {
    entries
        .into_iter()
        .map(|(key, value)| (key.to_owned(), value))
        .collect()
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    use serde_json::{Map, Value, json};
    use tokio_util::sync::CancellationToken;

    use super::super::bridge::fake::{FakeBridge, TempDir, make_link};
    use super::Pilot;

    #[tokio::test]
    async fn walk_presses_virtual_direction_and_stops_at_target() {
        let mut server = FakeBridge::new("test-token");
        server.start().await;
        let calls = Arc::new(AtomicUsize::new(0));
        let calls_factory = Arc::clone(&calls);
        server.set_reply_factory(move |request| {
            let index = calls_factory.fetch_add(1, Ordering::SeqCst);
            let cell = if index == 0 { [0, 0] } else { [1, 0] };
            position_reply(
                request,
                json!({"cell": cell, "state": "Player", "moving": false}),
            )
        });
        server.set_command_reply_factory(ok_command);
        let link = Arc::new(make_link(&server, None).await);
        let pilot = Pilot::new(Arc::clone(&link), None);
        let result = pilot
            .walk(1, 0, 10_000, &CancellationToken::new())
            .await
            .expect("walk call");
        assert_eq!(result.get("ok"), Some(&json!(true)));
        assert_eq!(result.get("steps"), Some(&json!(1)));
        assert_eq!(result["pos"]["cell"], json!([1, 0]));
        let commands = server.commands();
        assert_eq!(commands.len(), 2);
        assert_eq!(commands[0].request.get("key"), Some(&json!("Right")));
        assert_eq!(commands[0].request.get("down"), Some(&json!(true)));
        assert_eq!(commands[1].request.get("down"), Some(&json!(false)));
        assert!(
            commands
                .iter()
                .all(|command| command.request.get("via").is_none())
        );
        link.close();
        server.stop().await;
    }

    #[tokio::test]
    async fn walk_stops_before_pressing_when_dialog_or_battle_interrupts() {
        for (name, position, expected) in [
            (
                "dialog",
                json!({"cell": [0, 0], "state": "Player", "dialog": {"open": true}}),
                "interrupted:dialog",
            ),
            (
                "battle",
                json!({"cell": [0, 0], "state": "Battle", "battle": true}),
                "interrupted:battle",
            ),
        ] {
            let mut server = FakeBridge::new("test-token");
            server.start().await;
            let position_factory = position.clone();
            server.set_reply_factory(move |request| {
                position_reply(request, position_factory.clone())
            });
            let link = Arc::new(make_link(&server, None).await);
            let pilot = Pilot::new(Arc::clone(&link), None);
            let result = pilot
                .walk(1, 0, 10_000, &CancellationToken::new())
                .await
                .unwrap_or_else(|err| panic!("{name} walk failed: {err}"));
            assert_eq!(result.get("error"), Some(&json!(expected)), "{name}");
            assert_eq!(result.get("steps"), Some(&json!(0)), "{name}");
            assert!(server.commands().is_empty(), "{name}");
            link.close();
            server.stop().await;
        }
    }

    #[tokio::test]
    async fn walk_reports_timeout_with_last_position_and_releases_button() {
        let mut server = FakeBridge::new("test-token");
        server.start().await;
        server.set_reply_factory(|request| {
            position_reply(
                request,
                json!({"cell": [0, 0], "state": "Player", "moving": false}),
            )
        });
        server.set_command_reply_factory(ok_command);
        let link = Arc::new(make_link(&server, None).await);
        let pilot = Pilot::new(Arc::clone(&link), None);
        let result = pilot
            .walk(1, 0, 500, &CancellationToken::new())
            .await
            .expect("walk timeout reply");
        assert_eq!(result.get("ok"), Some(&json!(false)));
        assert_eq!(result.get("error"), Some(&json!("timeout")));
        assert_eq!(result["pos"]["cell"], json!([0, 0]));
        assert_eq!(
            server
                .commands()
                .last()
                .and_then(|entry| entry.request.get("down")),
            Some(&json!(false))
        );
        link.close();
        server.stop().await;
    }

    #[tokio::test]
    async fn walk_cancellation_replaces_abort_marker_and_releases_when_possible() {
        let mut server = FakeBridge::new("test-token");
        server.start().await;
        server.set_reply_factory(|request| {
            position_reply(
                request,
                json!({"cell": [0, 0], "state": "Player", "moving": false}),
            )
        });
        server.set_command_reply_factory(ok_command);
        let link = Arc::new(make_link(&server, None).await);
        let pilot = Arc::new(Pilot::new(Arc::clone(&link), None));
        let cancel = CancellationToken::new();
        let trigger = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(40)).await;
            trigger.cancel();
        });
        let error = pilot
            .walk(1, 0, 10_000, &cancel)
            .await
            .expect_err("cancelled walk");
        assert_eq!(error.to_string(), "操作已取消");
        link.close();
        server.stop().await;
    }

    #[tokio::test]
    async fn battle_presses_enter_only_until_the_player_returns() {
        let mut server = FakeBridge::new("test-token");
        server.start().await;
        let calls = Arc::new(AtomicUsize::new(0));
        let calls_factory = Arc::clone(&calls);
        server.set_reply_factory(move |request| {
            let index = calls_factory.fetch_add(1, Ordering::SeqCst);
            let position = if index == 0 {
                json!({"state": "Battle", "battle": true})
            } else {
                json!({"state": "Player", "cell": [3, 4]})
            };
            position_reply(request, position)
        });
        server.set_command_reply_factory(ok_command);
        let link = Arc::new(make_link(&server, None).await);
        let pilot = Pilot::new(Arc::clone(&link), None);
        let result = pilot
            .battle(10_000, 1, &CancellationToken::new())
            .await
            .expect("battle reply");
        assert_eq!(result.get("ok"), Some(&json!(true)));
        assert_eq!(result.get("presses"), Some(&json!(1)));
        assert_eq!(result["pos"]["state"], json!("Player"));
        let commands = server.commands();
        assert_eq!(commands.len(), 2);
        assert!(
            commands
                .iter()
                .all(|entry| entry.request.get("key") == Some(&json!("Enter")))
        );
        link.close();
        server.stop().await;
    }

    #[tokio::test]
    async fn leave_backs_out_until_player_state() {
        let mut server = FakeBridge::new("test-token");
        server.start().await;
        let calls = Arc::new(AtomicUsize::new(0));
        let calls_factory = Arc::clone(&calls);
        server.set_reply_factory(move |request| {
            let state = if calls_factory.fetch_add(1, Ordering::SeqCst) == 0 {
                "Menu"
            } else {
                "Player"
            };
            position_reply(request, json!({"state": state, "cell": [1, 2]}))
        });
        server.set_command_reply_factory(ok_command);
        let link = Arc::new(make_link(&server, None).await);
        let pilot = Pilot::new(Arc::clone(&link), None);
        let result = pilot
            .leave(&CancellationToken::new())
            .await
            .expect("leave reply");
        assert_eq!(result.get("ok"), Some(&json!(true)));
        assert_eq!(result.get("presses"), Some(&json!(1)));
        assert!(
            server
                .commands()
                .iter()
                .all(|entry| entry.request.get("key") == Some(&json!("Backspace")))
        );
        link.close();
        server.stop().await;
    }

    #[tokio::test]
    async fn wait_free_polls_until_interruption_clears() {
        let mut server = FakeBridge::new("test-token");
        server.start().await;
        let calls = Arc::new(AtomicUsize::new(0));
        let calls_factory = Arc::clone(&calls);
        server.set_reply_factory(move |request| {
            let position = if calls_factory.fetch_add(1, Ordering::SeqCst) == 0 {
                json!({"state": "Event", "dialog": {"open": true}})
            } else {
                json!({"state": "Player", "cell": [5, 6]})
            };
            position_reply(request, position)
        });
        let link = Arc::new(make_link(&server, None).await);
        let pilot = Pilot::new(Arc::clone(&link), None);
        let result = pilot
            .wait_free(10_000, &CancellationToken::new())
            .await
            .expect("wait reply");
        assert_eq!(result.get("ok"), Some(&json!(true)));
        assert_eq!(result["pos"]["cell"], json!([5, 6]));
        link.close();
        server.stop().await;
    }

    #[tokio::test]
    async fn story_pages_dialog_then_returns_after_two_seconds_free() {
        let directory = TempDir::new("story");
        let probe = directory.path().join("probe-test.jsonl");
        let dialog = json!({
            "type": "sample",
            "scene": {"state": "Event"},
            "dialog": {"open": true, "page": 1, "lines": ["自编对话"]}
        });
        std::fs::write(&probe, format!("{{\"type\":\"sysmsg\"}}\n{dialog}\n"))
            .expect("write dialog probe");
        let mut server = FakeBridge::new("test-token");
        server.start().await;
        let probe_factory = probe.clone();
        server.set_command_reply_factory(move |request| {
            if request.get("key") == Some(&json!("Enter")) {
                let player = json!({
                    "type": "sample",
                    "scene": {"state": "Player"},
                    "dialog": {"open": false},
                    "user": {"mapId": 7},
                    "field": {"cell": [8, 9]}
                });
                std::fs::write(
                    &probe_factory,
                    format!("{{\"type\":\"sysmsg\"}}\n{player}\n"),
                )
                .expect("write player probe");
            }
            ok_command(request)
        });
        let link = Arc::new(make_link(&server, None).await);
        let pilot = Pilot::new(Arc::clone(&link), Some(directory.path().to_owned()));
        let result = pilot
            .story(0, 15_000, &CancellationToken::new())
            .await
            .expect("story reply");
        assert_eq!(result.get("ok"), Some(&json!(true)));
        assert_eq!(result.get("stop"), Some(&json!("free")));
        assert_eq!(result.get("pages"), Some(&json!(1)));
        assert_eq!(result.get("map"), Some(&json!(7)));
        assert_eq!(result.get("cell"), Some(&json!([8, 9])));
        assert!(
            server
                .commands()
                .iter()
                .any(|entry| entry.request.get("key") == Some(&json!("Enter")))
        );
        link.close();
        server.stop().await;
    }

    #[tokio::test]
    async fn story_times_out_when_no_probe_sample_appears() {
        let directory = TempDir::new("empty-story");
        let mut server = FakeBridge::new("test-token");
        server.start().await;
        let link = Arc::new(make_link(&server, None).await);
        let pilot = Pilot::new(Arc::clone(&link), Some(directory.path().to_owned()));
        let result = pilot
            .story(0, 50, &CancellationToken::new())
            .await
            .expect("story timeout reply");
        assert_eq!(
            result,
            reply([
                ("ok", json!(false)),
                ("error", json!("timeout")),
                ("pages", json!(0))
            ])
        );
        link.close();
        server.stop().await;
    }

    #[tokio::test]
    async fn get_last_sample_reads_newest_complete_sample_from_probe_tail() {
        let directory = TempDir::new("samples");
        let old_probe = directory.path().join("probe-old.jsonl");
        std::fs::write(
            &old_probe,
            "{\"type\":\"sample\",\"scene\":{\"state\":\"Event\"}}\n",
        )
        .expect("old probe");
        // 12-16 CI: two writes in a row can share one mtime tick, and then the old probe may win.
        // Age it explicitly so the newest-probe choice does not depend on timestamp granularity.
        std::fs::File::options()
            .write(true)
            .open(&old_probe)
            .and_then(|file| {
                file.set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(60))
            })
            .expect("age old probe");
        let probe = directory.path().join("probe-new.jsonl");
        std::fs::write(
            &probe,
            "partial\n{\"type\":\"sample\",\"scene\":{\"state\":\"Player\"}}\n",
        )
        .expect("new probe");
        let mut server = FakeBridge::new("test-token");
        server.start().await;
        let link = Arc::new(make_link(&server, None).await);
        let pilot = Pilot::new(Arc::clone(&link), Some(directory.path().to_owned()));
        let sample = pilot
            .get_last_sample(&CancellationToken::new())
            .await
            .expect("sample read")
            .expect("sample present");
        assert_eq!(sample["scene"]["state"], json!("Player"));
        link.close();
        server.stop().await;
    }

    fn position_reply(request: &Map<String, Value>, position: Value) -> Value {
        let mut reply = ok_command(request)
            .as_object()
            .cloned()
            .expect("reply object");
        reply.insert("pos".to_owned(), position);
        Value::Object(reply)
    }

    fn ok_command(request: &Map<String, Value>) -> Value {
        json!({
            "type": "reply",
            "re": request.get("id").cloned().unwrap_or(Value::Null),
            "op": request.get("op").cloned().unwrap_or(Value::Null),
            "ok": true
        })
    }

    fn reply<const N: usize>(entries: [(&str, Value); N]) -> Map<String, Value> {
        entries
            .into_iter()
            .map(|(key, value)| (key.to_owned(), value))
            .collect()
    }
}
