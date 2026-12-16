//! AGP `game/launch` implementation for FFPR (`agp/docs/game-protocol.md` "打开游戏", task 176).
//!
//! Ensures the target Steam Pixel Remaster title is running and ready to play before AGP starts
//! planning or execution:
//! - In `--execute none` / `sim`, reports `not_needed` without touching any process or pressing
//!   any key.
//! - In `--execute live` for `ff5`, delegates process checks and Steam launch to
//!   `ffpr_io::live::launch_game`, minimizes a newly foregrounded game window non-activatingly
//!   (`ShowWindowAsync` with `SW_SHOWMINNOACTIVE`) so the user can keep using the desktop, waits
//!   for the bridge's `Title` probe, connects via `BridgeLink::load` + `LiveGameIO::new`, and
//!   inspects the current screen:
//!   - Title screen -> loads slot 20 via `ffpr_skills::menu::load::load_game` (hard rule: slot 20
//!     only) and waits until playable on the map.
//!   - Already in gameplay (map, battle, menu, shop, dialog, choice, naming, or map cutscene) ->
//!     presses no keys and reports `ready`.
//!   - Game-over prompt -> recovers back to title and loads slot 20 via
//!     `ffpr_skills::menu::gameover::recover_from_gameover`.
//!   - Any unrecognized screen -> presses no keys and returns a Chinese error describing what was
//!     observed.
//! - In `--execute live` for `ff1`–`ff4` and `ff6`, launches only (no bridge probe, no keys, no
//!   save load, no minimization so the user can play manually).

use std::sync::Arc;
use std::time::Duration;

use agp_game::{GameError, LaunchReport, LaunchStatus};
use async_trait::async_trait;
use ffpr_data::shared::Env;
use ffpr_io::live::{
    BridgeLink, BridgeLoadOptions, LaunchError, LiveGameIO, installed_bridge_version,
    latest_probe_name, launch_game as io_launch_game, wait_for_title as io_wait_for_title,
    wait_for_title_any_version as io_wait_for_title_any_version,
};
use ffpr_io::{GameIO, Reply};
use ffpr_skills::menu::gameover::recover_from_gameover;
use ffpr_skills::menu::load::load_game as load_save_from_title;
use ffpr_skills::menu::slots::SAVE_SLOT;
use ffpr_skills::story::{LoadingScene, StoryScene, read_scene};
use serde_json::Value;
use thiserror::Error;
use tokio_util::sync::CancellationToken;

use crate::chapter_exec::ChapterWarnFn;
use crate::cli::{ExecuteMode, GameKey};

/// Maximum time to wait for a newly launched game's bridge probe to reach the `Title` scene.
pub const TITLE_WAIT_TIMEOUT: Duration = Duration::from_secs(120);

/// Concrete error produced by FFPR's `game/launch` orchestration before mapping into [`GameError`].
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum GameLaunchError {
    #[error("游戏操作 `game/launch` 已取消")]
    Cancelled,
    #[error("{0}")]
    Failed(String),
}

impl GameLaunchError {
    /// Converts this launch error into the AGP protocol [`GameError`].
    pub fn into_game_error(self) -> GameError {
        match self {
            Self::Cancelled => GameError::Cancelled {
                operation: "game/launch".to_owned(),
            },
            Self::Failed(message) => GameError::InvalidMessage {
                operation: "打开游戏".to_owned(),
                message,
            },
        }
    }
}

/// Pre-launch snapshot needed to watch for a fresh Title probe file after starting the game.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TitleWaitParams {
    /// Installed bridge version from `<game_dir>/BepInEx/plugins/FfprBridge/version.txt`, if found.
    pub version: Option<String>,
    /// Lexicographically newest `probe-*.jsonl` filename before launch (empty when none existed).
    pub after: String,
}

/// Next step derived purely from `ffpr_io::live::launch_game`'s reply map.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LaunchStep {
    /// Target title was already running (`already: true`); skip waiting for a new probe file.
    AlreadyRunning,
    /// Target title was launched in this call; minimize if foreground and wait for the Title probe.
    WaitForTitle,
    /// Another Pixel Remaster title is running; refuse without closing it.
    Refused(String),
    /// The Windows desktop is locked; stop immediately without unlocking or bypassing.
    Locked(String),
    /// Launching failed (Steam dialog, Steam login timeout, missing window, or error reply).
    Failed(String),
}

/// Action chosen from a classified [`StoryScene`] read over the bridge.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScreenAction {
    /// Title screen: load save slot 20 via `ffpr_skills::menu::load::load_game`.
    LoadFromTitle,
    /// Game-over popup: return to title and load slot 20 via
    /// `ffpr_skills::menu::gameover::recover_from_gameover`.
    RecoverFromGameover,
    /// Already in active gameplay (map, battle, menu, shop, story/dialog/choice/naming/cutscene):
    /// press no keys.
    AlreadyInGame(String),
    /// Unrecognized, loading, or unreadable screen: press no keys and return a Chinese error.
    Unrecognized(String),
}

/// Window metadata inspected before deciding whether to minimize a newly launched game window.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WindowMinimizeCandidate {
    pub handle_id: u64,
    pub is_foreground: bool,
    pub minimized: bool,
}

/// Returns `true` only when the game window is currently in the foreground, not already minimized,
/// and has a valid non-zero handle.
pub const fn should_minimize_window(candidate: WindowMinimizeCandidate) -> bool {
    candidate.is_foreground && !candidate.minimized && candidate.handle_id != 0
}

/// Interprets a raw [`Reply`] returned by `ffpr_io::live::launch_game`.
///
/// Mirrors the status rules in `src/io/live/machine.ts` (`launchMessage`) and
/// `crates/ffpr-io/src/live/launch.rs` so callers handle `refused`, `locked`, Steam dialogs,
/// already-running titles, and window timeouts consistently.
pub fn interpret_launch_reply(reply: &Reply) -> LaunchStep {
    if reply_bool(reply, "locked") {
        let note = reply_str(reply, "note").unwrap_or("游戏主机锁屏了，等用户解锁");
        return LaunchStep::Locked(note.to_owned());
    }
    let state = reply_str(reply, "state");
    if state == Some("refused") {
        let note = reply_str(reply, "note").unwrap_or("别的作品还开着，一次只开一作");
        return LaunchStep::Refused(note.to_owned());
    }
    if reply_bool(reply, "steam_dialog") {
        let note = reply_str(reply, "note").unwrap_or("Steam 在等用户点对话框");
        return LaunchStep::Failed(note.to_owned());
    }
    if let Some(secs) = reply
        .get("steam_login_timeout")
        .and_then(Value::as_u64)
        .filter(|&secs| secs > 0)
    {
        let note = reply_str(reply, "note")
            .map(str::to_owned)
            .unwrap_or_else(|| format!("{secs} 秒内没等到 Steam 登录"));
        return LaunchStep::Failed(note);
    }
    if state == Some("error") {
        let note = reply_str(reply, "note").unwrap_or("启动游戏失败");
        return LaunchStep::Failed(note.to_owned());
    }
    if state == Some("started") {
        if reply_bool(reply, "already") {
            return LaunchStep::AlreadyRunning;
        }
        if let Some(note) = reply_str(reply, "note")
            && note.contains("没等到游戏窗口")
        {
            return LaunchStep::Failed(note.to_owned());
        }
        return LaunchStep::WaitForTitle;
    }
    LaunchStep::Failed(format!("启动游戏返回了未知状态：{}", state.unwrap_or("空")))
}

/// Classifies the current screen returned by `ffpr_skills::story::read_scene`.
pub fn classify_screen(scene: &StoryScene) -> ScreenAction {
    match scene {
        StoryScene::Title(_) => ScreenAction::LoadFromTitle,
        StoryScene::Gameover(_) => ScreenAction::RecoverFromGameover,
        StoryScene::Free(free) => {
            ScreenAction::AlreadyInGame(format!("游戏已在地图 {} 上运行", free.map))
        }
        StoryScene::Battle(_) => ScreenAction::AlreadyInGame("游戏已在战斗中".to_owned()),
        StoryScene::Menu(_) => ScreenAction::AlreadyInGame("游戏已在菜单画面".to_owned()),
        StoryScene::Shop(_) => ScreenAction::AlreadyInGame("游戏已在商店画面".to_owned()),
        StoryScene::Dialog(_) => ScreenAction::AlreadyInGame("游戏已在剧情对话中".to_owned()),
        StoryScene::Choice(_) => ScreenAction::AlreadyInGame("游戏已在剧情选项中".to_owned()),
        StoryScene::Naming(_) => ScreenAction::AlreadyInGame("游戏已在命名画面中".to_owned()),
        StoryScene::Loading(loading) => {
            // `read_scene` places silent cutscenes (`state == "Event"` with no open dialog and
            // `gameover.open == false`) in `StoryScene::Loading`; when a positive map id is known,
            // that is active in-game story playback rather than an unknown boot/title state.
            if loading.state.as_deref() == Some("Event")
                && let Some(map_id) = loading.map
            {
                ScreenAction::AlreadyInGame(format!("游戏已在剧情中（地图 {map_id}）"))
            } else {
                ScreenAction::Unrecognized(describe_unrecognized_scene(loading))
            }
        }
    }
}

fn describe_unrecognized_scene(loading: &LoadingScene) -> String {
    let scene = loading.scene_name.as_deref().unwrap_or("未知");
    let state = loading.state.as_deref().unwrap_or("未知");
    let map = loading
        .map
        .map_or_else(|| "无".to_owned(), |id| id.to_string());
    format!("当前画面读不懂，未按任何键（场景：{scene}，状态：{state}，地图：{map}）")
}

/// Connected `GameIO` paired with an optional local [`BridgeLink`] closed automatically on drop.
pub struct LaunchIoHandle {
    pub io: Arc<dyn GameIO>,
    bridge_link: Option<Arc<BridgeLink>>,
}

impl LaunchIoHandle {
    /// Wraps a standalone `GameIO` (for tests or sim-backed injection).
    pub fn from_io(io: Arc<dyn GameIO>) -> Self {
        Self {
            io,
            bridge_link: None,
        }
    }

    /// Wraps a live `GameIO` alongside its [`BridgeLink`] so kept-open sockets close on exit.
    pub fn with_bridge_link(io: Arc<dyn GameIO>, bridge_link: Arc<BridgeLink>) -> Self {
        Self {
            io,
            bridge_link: Some(bridge_link),
        }
    }
}

impl Drop for LaunchIoHandle {
    fn drop(&mut self) {
        // 12-13 live: unclosed bridge WebSockets kept the process alive after completion.
        if let Some(link) = &self.bridge_link {
            link.close();
        }
    }
}

/// Host seam abstracting process launch, Title probe waiting, foreground minimization, and bridge
/// connection so `execute_launch` can be tested thoroughly without touching a live Windows game.
#[async_trait]
pub trait LaunchBackend: Send + Sync {
    /// Captures the pre-launch `after` probe watermark and installed bridge version.
    async fn snapshot_title_wait(
        &self,
        game: &str,
        cancel: &CancellationToken,
    ) -> std::result::Result<TitleWaitParams, LaunchError>;

    /// Checks running games / lock screen and launches via Steam if not already running.
    async fn launch_process(
        &self,
        game: &str,
        cancel: &CancellationToken,
    ) -> std::result::Result<Reply, LaunchError>;

    /// Waits for a newer bridge probe to report reaching the `Title` scene.
    async fn wait_for_title(
        &self,
        game: &str,
        params: &TitleWaitParams,
        cancel: &CancellationToken,
    ) -> std::result::Result<String, LaunchError>;

    /// Minimizes the game window without activating any window if it currently holds foreground.
    fn minimize_if_foreground(&self, game: &str) -> std::result::Result<bool, String>;

    /// Opens a local bridge `GameIO` (`BridgeLink::load` + `LiveGameIO::new`).
    async fn connect_io(
        &self,
        game: &str,
        env: &Env,
        cancel: &CancellationToken,
    ) -> std::result::Result<LaunchIoHandle, String>;
}

/// Production local-machine launch backend backed by `ffpr_io::live` and Windows window APIs.
#[derive(Debug, Default)]
pub struct LocalLaunchBackend;

#[async_trait]
impl LaunchBackend for LocalLaunchBackend {
    async fn snapshot_title_wait(
        &self,
        game: &str,
        cancel: &CancellationToken,
    ) -> std::result::Result<TitleWaitParams, LaunchError> {
        if cancel.is_cancelled() {
            return Err(LaunchError::Cancelled);
        }
        let after = latest_probe_name(game).await?.unwrap_or_default();
        if cancel.is_cancelled() {
            return Err(LaunchError::Cancelled);
        }
        let version = installed_bridge_version(game).await.ok().flatten();
        Ok(TitleWaitParams { version, after })
    }

    async fn launch_process(
        &self,
        game: &str,
        cancel: &CancellationToken,
    ) -> std::result::Result<Reply, LaunchError> {
        io_launch_game(game, cancel).await
    }

    async fn wait_for_title(
        &self,
        game: &str,
        params: &TitleWaitParams,
        cancel: &CancellationToken,
    ) -> std::result::Result<String, LaunchError> {
        match params.version.as_deref() {
            Some(version) => {
                io_wait_for_title(game, version, &params.after, TITLE_WAIT_TIMEOUT, cancel).await
            }
            None => {
                io_wait_for_title_any_version(game, &params.after, TITLE_WAIT_TIMEOUT, cancel).await
            }
        }
    }

    fn minimize_if_foreground(&self, game: &str) -> std::result::Result<bool, String> {
        minimize_game_window_if_foreground(game)
    }

    async fn connect_io(
        &self,
        game: &str,
        env: &Env,
        cancel: &CancellationToken,
    ) -> std::result::Result<LaunchIoHandle, String> {
        let link_options = BridgeLoadOptions {
            game: Some(game.to_owned()),
            env: Some(env.clone()),
            ..BridgeLoadOptions::default()
        };
        let link = BridgeLink::load(link_options, cancel)
            .await
            .map_err(|err| err.to_string())?;
        if cancel.is_cancelled() {
            link.close();
            return Err("操作已取消".to_owned());
        }
        let link = Arc::new(link);
        let io = match LiveGameIO::new(Arc::clone(&link), game) {
            Ok(io) => io,
            Err(err) => {
                link.close();
                return Err(err.to_string());
            }
        };
        Ok(LaunchIoHandle::with_bridge_link(Arc::new(io), link))
    }
}

/// Runs the full `game/launch` flow for `(game, execute)` using `backend`.
pub async fn execute_launch(
    game: GameKey,
    execute: ExecuteMode,
    env: &Env,
    backend: &dyn LaunchBackend,
    log: Option<&ChapterWarnFn>,
    cancel: &CancellationToken,
) -> std::result::Result<LaunchReport, GameLaunchError> {
    if cancel.is_cancelled() {
        return Err(GameLaunchError::Cancelled);
    }
    match execute {
        ExecuteMode::None => {
            return Ok(LaunchReport {
                status: LaunchStatus::NotNeeded,
                summary: Some("只规划，不需要游戏".to_owned()),
            });
        }
        ExecuteMode::Sim => {
            return Ok(LaunchReport {
                status: LaunchStatus::NotNeeded,
                summary: Some("假游戏模式不需要打开游戏".to_owned()),
            });
        }
        ExecuteMode::Live => {}
    }

    let game_key = game.as_str();

    if game != GameKey::Ff5 {
        // 12-16: only FF5 has the bridge plugin; FF1–4 and FF6 are launch-only so the user can
        // play them manually. `launch_process` starts via Steam and waits up to 120s for the game
        // process/window; never check bridge probes, send keys, load saves, or minimize.
        let launch_reply = backend
            .launch_process(game_key, cancel)
            .await
            .map_err(|err| map_launch_error(err, cancel))?;

        return match interpret_launch_reply(&launch_reply) {
            LaunchStep::AlreadyRunning => Ok(LaunchReport {
                status: LaunchStatus::Ready,
                summary: Some("游戏已在运行".to_owned()),
            }),
            LaunchStep::WaitForTitle => {
                let summary = match reply_str(&launch_reply, "note") {
                    Some(note) => format!("已启动游戏（{note}）"),
                    None => "已启动游戏".to_owned(),
                };
                Ok(LaunchReport {
                    status: LaunchStatus::Launched,
                    summary: Some(summary),
                })
            }
            LaunchStep::Refused(message)
            | LaunchStep::Locked(message)
            | LaunchStep::Failed(message) => Err(GameLaunchError::Failed(message)),
        };
    }

    // Capture `after` and installed bridge `version` before starting Steam so `wait_for_title`
    // only accepts a probe file created by this launch. Errors here (e.g. non-Windows or missing
    // install) fall through to `launch_process` so platform/refused/locked errors report cleanly.
    let wait_params = match backend.snapshot_title_wait(game_key, cancel).await {
        Ok(params) => params,
        Err(LaunchError::Cancelled) => return Err(GameLaunchError::Cancelled),
        Err(LaunchError::UnsupportedPlatform | LaunchError::Message(_)) => {
            TitleWaitParams::default()
        }
    };

    let launch_reply = backend
        .launch_process(game_key, cancel)
        .await
        .map_err(|err| map_launch_error(err, cancel))?;

    let was_launched = match interpret_launch_reply(&launch_reply) {
        LaunchStep::AlreadyRunning => false,
        LaunchStep::WaitForTitle => true,
        LaunchStep::Refused(message)
        | LaunchStep::Locked(message)
        | LaunchStep::Failed(message) => {
            return Err(GameLaunchError::Failed(message));
        }
    };

    if was_launched {
        // 12-13 live: FF5 runs minimized so the user can keep using the computer. Minimize right
        // after the window appears, then once more after reaching Title in case Unity re-focused.
        try_minimize(backend, game_key, log);
        backend
            .wait_for_title(game_key, &wait_params, cancel)
            .await
            .map_err(|err| map_launch_error(err, cancel))?;
        try_minimize(backend, game_key, log);
    }

    if cancel.is_cancelled() {
        return Err(GameLaunchError::Cancelled);
    }

    let handle = backend
        .connect_io(game_key, env, cancel)
        .await
        .map_err(|message| map_step_error(message, cancel))?;

    ensure_playable_screen(handle.io.as_ref(), was_launched, cancel).await
}

/// Reads the current screen through `io` and transitions title / game-over screens into gameplay
/// via slot 20, leaving already-playable screens untouched and rejecting unrecognized screens.
pub async fn ensure_playable_screen(
    io: &dyn GameIO,
    was_launched: bool,
    cancel: &CancellationToken,
) -> std::result::Result<LaunchReport, GameLaunchError> {
    if cancel.is_cancelled() {
        return Err(GameLaunchError::Cancelled);
    }
    let scene = read_scene(io, cancel)
        .await
        .map_err(|err| map_step_error(format!("读取当前游戏画面失败：{err}"), cancel))?;

    let status = if was_launched {
        LaunchStatus::Launched
    } else {
        LaunchStatus::Ready
    };

    match classify_screen(&scene) {
        ScreenAction::LoadFromTitle => {
            let detail = load_save_from_title(io, Some(SAVE_SLOT), None, cancel)
                .await
                .map_err(|err| {
                    map_step_error(
                        format!("从标题画面读取 {SAVE_SLOT} 号存档失败：{err}"),
                        cancel,
                    )
                })?;
            let summary = if was_launched {
                format!("已启动游戏并从标题画面读取 {SAVE_SLOT} 号存档（{detail}）")
            } else {
                format!("已从标题画面读取 {SAVE_SLOT} 号存档（{detail}）")
            };
            Ok(LaunchReport {
                status,
                summary: Some(summary),
            })
        }
        ScreenAction::RecoverFromGameover => {
            let recovered = recover_from_gameover(io, Some(SAVE_SLOT), cancel)
                .await
                .map_err(|err| map_step_error(format!("从游戏结束画面恢复失败：{err}"), cancel))?;
            match recovered {
                Some(detail) => Ok(LaunchReport {
                    status,
                    summary: Some(detail),
                }),
                None => Err(GameLaunchError::Failed(
                    "检测到游戏结束画面，但未能读到结束弹窗，未按任何键".to_owned(),
                )),
            }
        }
        ScreenAction::AlreadyInGame(summary) => Ok(LaunchReport {
            status,
            summary: Some(summary),
        }),
        ScreenAction::Unrecognized(message) => Err(GameLaunchError::Failed(message)),
    }
}

fn try_minimize(backend: &dyn LaunchBackend, game: &str, log: Option<&ChapterWarnFn>) {
    match backend.minimize_if_foreground(game) {
        Ok(true) => {
            if let Some(log) = log {
                log(&format!("已将前台 {game} 游戏窗口非激活最小化"));
            }
        }
        Ok(false) => {}
        Err(err) => {
            if let Some(log) = log {
                log(&format!("最小化 {game} 游戏窗口未成功（继续执行）：{err}"));
            }
        }
    }
}

#[cfg(windows)]
fn minimize_game_window_if_foreground(game: &str) -> std::result::Result<bool, String> {
    use agp_platform::process::find_processes;
    use agp_platform::window::{is_foreground, main_window};
    use ffpr_io::live::game_exe_name;
    use windows_sys::Win32::Foundation::HWND;
    use windows_sys::Win32::UI::WindowsAndMessaging::{SW_SHOWMINNOACTIVE, ShowWindowAsync};

    let exe = game_exe_name(game).map_err(|err| err.to_string())?;
    let processes = find_processes(exe).map_err(|err| format!("查找游戏进程失败：{err}"))?;
    let mut minimized_any = false;
    for proc_info in processes {
        let foreground =
            is_foreground(proc_info.pid).map_err(|err| format!("检查前台窗口失败：{err}"))?;
        let Some(win) =
            main_window(proc_info.pid).map_err(|err| format!("查找游戏主窗口失败：{err}"))?
        else {
            continue;
        };
        let candidate = WindowMinimizeCandidate {
            handle_id: win.handle_id,
            is_foreground: foreground,
            minimized: win.minimized,
        };
        if !should_minimize_window(candidate) {
            continue;
        }
        let Ok(raw_handle) = usize::try_from(win.handle_id) else {
            continue;
        };
        let hwnd = raw_handle as HWND;
        // SAFETY: `hwnd` was returned by Win32 `EnumWindows` for this game's top-level window.
        // `ShowWindowAsync(..., SW_SHOWMINNOACTIVE)` posts a non-activating minimize request
        // without touching foreground activation or blocking the Tokio worker thread.
        unsafe {
            ShowWindowAsync(hwnd, SW_SHOWMINNOACTIVE);
        }
        minimized_any = true;
    }
    Ok(minimized_any)
}

#[cfg(not(windows))]
fn minimize_game_window_if_foreground(_game: &str) -> std::result::Result<bool, String> {
    Ok(false)
}

fn reply_bool(reply: &Reply, key: &str) -> bool {
    matches!(reply.get(key), Some(Value::Bool(true)))
}

fn reply_str<'a>(reply: &'a Reply, key: &str) -> Option<&'a str> {
    reply
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|text| !text.is_empty())
}

fn map_launch_error(error: LaunchError, cancel: &CancellationToken) -> GameLaunchError {
    if matches!(error, LaunchError::Cancelled) || cancel.is_cancelled() {
        GameLaunchError::Cancelled
    } else {
        GameLaunchError::Failed(error.to_string())
    }
}

fn map_step_error(message: impl Into<String>, cancel: &CancellationToken) -> GameLaunchError {
    if cancel.is_cancelled() {
        GameLaunchError::Cancelled
    } else {
        GameLaunchError::Failed(message.into())
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    use agp_game::{GameError, LaunchStatus};
    use async_trait::async_trait;
    use ffpr_data::shared::Env;
    use ffpr_io::live::LaunchError;
    use ffpr_io::{Fields, GameIO, GameIoError, Reply};
    use ffpr_skills::story::{
        BattleScene, ChoiceKind, ChoiceScene, DialogContent, DialogScene, FreeScene, GameoverScene,
        LoadingScene, MenuScene, NamingScene, ShopScene, StoryChoice, StoryScene, TitleScene,
    };
    use serde_json::{Value, json};
    use tokio_util::sync::CancellationToken;

    #[cfg(not(windows))]
    use super::LocalLaunchBackend;
    use super::{
        GameLaunchError, LaunchBackend, LaunchIoHandle, LaunchStep, ScreenAction, TitleWaitParams,
        WindowMinimizeCandidate, classify_screen, ensure_playable_screen, execute_launch,
        interpret_launch_reply, should_minimize_window,
    };
    use crate::cli::{ExecuteMode, GameKey};

    fn reply_from(value: Value) -> Reply {
        value.as_object().cloned().unwrap_or_default()
    }

    fn expand_keys(fields: &Fields) -> Vec<String> {
        let mut out = Vec::new();
        let Some(list) = fields.get("keys").and_then(Value::as_array) else {
            return out;
        };
        for item in list {
            let Some(spec) = item.as_str() else {
                continue;
            };
            if let Some((key, count)) = spec.split_once('*')
                && let Ok(times) = count.parse::<usize>()
            {
                for _ in 0..times {
                    out.push(key.to_owned());
                }
            } else {
                out.push(spec.to_owned());
            }
        }
        out
    }

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum FakeStage {
        Title,
        SaveList,
        ConfirmLoad,
        Loading,
        Field,
        Battle,
        Menu,
        Dialog,
        Cutscene,
        GameoverContinue,
        GameoverToTitle,
        GameoverTitleMenu,
        Unknown,
    }

    struct FakeLaunchGameState {
        stage: FakeStage,
        title_enters: usize,
        title_enters_needed: usize,
        title_cursor: i64,
        gameover_cursor: i64,
        save_slots: Vec<i64>,
        save_cursor: usize,
        confirm_yes: bool,
        loaded_at: f64,
        now_ms: f64,
        keys_sent: Vec<Vec<String>>,
    }

    struct FakeLaunchGameIO {
        state: Mutex<FakeLaunchGameState>,
    }

    impl FakeLaunchGameIO {
        fn new(stage: FakeStage) -> Self {
            let mut slots = vec![21, 22];
            slots.extend(1..=20);
            Self {
                state: Mutex::new(FakeLaunchGameState {
                    stage,
                    title_enters: 0,
                    title_enters_needed: 2,
                    title_cursor: 0,
                    gameover_cursor: 0,
                    save_slots: slots,
                    save_cursor: 0,
                    confirm_yes: false,
                    loaded_at: 0.0,
                    now_ms: 0.0,
                    keys_sent: Vec::new(),
                }),
            }
        }

        fn keys_sent(&self) -> Vec<Vec<String>> {
            self.state.lock().expect("state lock").keys_sent.clone()
        }

        fn stage(&self) -> FakeStage {
            self.state.lock().expect("state lock").stage
        }

        fn apply_key(state: &mut FakeLaunchGameState, key: &str) {
            match state.stage {
                FakeStage::Title => {
                    if key == "Enter" {
                        state.title_enters += 1;
                        if state.title_enters >= state.title_enters_needed {
                            state.stage = FakeStage::SaveList;
                            state.save_cursor = 0;
                        }
                    }
                }
                FakeStage::GameoverContinue => match key {
                    "Right" => state.gameover_cursor = 1,
                    "Left" => state.gameover_cursor = 0,
                    "Enter" if state.gameover_cursor == 1 => {
                        state.stage = FakeStage::GameoverToTitle;
                        state.gameover_cursor = 1;
                    }
                    _ => {}
                },
                FakeStage::GameoverToTitle => match key {
                    "Left" => state.gameover_cursor = 0,
                    "Right" => state.gameover_cursor = 1,
                    "Enter" if state.gameover_cursor == 0 => {
                        state.stage = FakeStage::GameoverTitleMenu;
                        state.title_cursor = 0;
                    }
                    _ => {}
                },
                FakeStage::GameoverTitleMenu => match key {
                    "Down" => state.title_cursor = (state.title_cursor + 1).min(1),
                    "Up" => state.title_cursor = (state.title_cursor - 1).max(0),
                    "Enter" if state.title_cursor == 1 => {
                        state.stage = FakeStage::SaveList;
                        state.save_cursor = 0;
                    }
                    _ => {}
                },
                FakeStage::SaveList => {
                    let last = state.save_slots.len().saturating_sub(1);
                    match key {
                        "Down" => state.save_cursor = (state.save_cursor + 1).min(last),
                        "Up" => state.save_cursor = state.save_cursor.saturating_sub(1),
                        "Enter" if state.save_slots.get(state.save_cursor) == Some(&20) => {
                            state.stage = FakeStage::ConfirmLoad;
                            state.confirm_yes = false;
                        }
                        _ => {}
                    }
                }
                FakeStage::ConfirmLoad => match key {
                    "Left" => state.confirm_yes = true,
                    "Right" => state.confirm_yes = false,
                    "Enter" if state.confirm_yes => {
                        state.stage = FakeStage::Loading;
                        state.loaded_at = state.now_ms;
                    }
                    _ => {}
                },
                _ => {}
            }
        }
    }

    #[async_trait]
    impl GameIO for FakeLaunchGameIO {
        async fn send(
            &self,
            op: &str,
            fields: Option<Fields>,
            _wait_ms: Option<u64>,
            cancellation: &CancellationToken,
        ) -> std::result::Result<Reply, GameIoError> {
            if cancellation.is_cancelled() {
                return Err(GameIoError::new("操作已取消"));
            }
            let fields = fields.unwrap_or_default();
            let mut state = self.state.lock().expect("state lock");
            match op {
                "pos" => {
                    if state.stage == FakeStage::Loading && state.now_ms >= state.loaded_at + 400.0
                    {
                        state.stage = FakeStage::Field;
                    }
                    let body = match state.stage {
                        FakeStage::Title
                        | FakeStage::GameoverTitleMenu
                        | FakeStage::SaveList
                        | FakeStage::ConfirmLoad => json!({
                            "state": "Title",
                            "map": 0,
                            "cell": null,
                            "saves": 4,
                        }),
                        FakeStage::Loading => json!({
                            "state": "ChangeMap",
                            "map": 0,
                            "cell": null,
                        }),
                        FakeStage::Field => json!({
                            "state": "Player",
                            "map": 30,
                            "cell": [12, 8],
                            "saves": 4,
                        }),
                        FakeStage::Battle => json!({
                            "state": "Battle",
                            "map": 30,
                            "battle": true,
                        }),
                        FakeStage::Menu => json!({
                            "state": "Menu",
                            "map": 30,
                        }),
                        FakeStage::Dialog => json!({
                            "state": "Message",
                            "map": 30,
                            "dialog": true,
                        }),
                        FakeStage::Cutscene => json!({
                            "state": "Event",
                            "map": 30,
                        }),
                        FakeStage::GameoverContinue | FakeStage::GameoverToTitle => json!({
                            "state": "Event",
                            "map": 30,
                        }),
                        FakeStage::Unknown => json!({
                            "state": "Init",
                            "map": 0,
                        }),
                    };
                    Ok(reply_from(json!({ "pos": body })))
                }
                "keys" => {
                    let raw: Vec<String> = fields
                        .get("keys")
                        .and_then(Value::as_array)
                        .map(|arr| {
                            arr.iter()
                                .filter_map(|v| v.as_str().map(str::to_owned))
                                .collect()
                        })
                        .unwrap_or_default();
                    state.keys_sent.push(raw);
                    for key in expand_keys(&fields) {
                        Self::apply_key(&mut state, &key);
                    }
                    Ok(reply_from(json!({ "ok": true })))
                }
                _ => Err(GameIoError::new(format!("假测试桥不支持 op: {op}"))),
            }
        }

        async fn query(
            &self,
            query: &str,
            _fields: Option<Fields>,
            cancellation: &CancellationToken,
        ) -> std::result::Result<Reply, GameIoError> {
            if cancellation.is_cancelled() {
                return Err(GameIoError::new("操作已取消"));
            }
            let state = self.state.lock().expect("state lock");
            match query {
                "sample" => {
                    let sample = match state.stage {
                        FakeStage::Title | FakeStage::SaveList | FakeStage::ConfirmLoad => json!({
                            "scene": { "name": "Title", "state": null },
                            "gameover": { "open": false },
                        }),
                        FakeStage::GameoverTitleMenu => json!({
                            "scene": { "name": "Title", "state": null },
                            "gameover": { "open": false },
                        }),
                        FakeStage::Field => json!({
                            "scene": { "name": "Field", "state": "Player" },
                            "field": { "cell": [12, 8] },
                            "gameover": { "open": false },
                        }),
                        FakeStage::Battle => json!({
                            "scene": { "name": "Battle", "state": "Battle" },
                            "battle": { "active": true },
                            "gameover": { "open": false },
                        }),
                        FakeStage::Menu => json!({
                            "scene": { "name": "Field", "state": "Menu" },
                            "gameover": { "open": false },
                        }),
                        FakeStage::Dialog => json!({
                            "scene": { "name": "Field", "state": "Message" },
                            "dialog": { "open": true, "playing": false, "lines": ["台词"] },
                            "gameover": { "open": false },
                        }),
                        FakeStage::Cutscene => json!({
                            "scene": { "name": "Field", "state": "Event" },
                            "gameover": { "open": false },
                        }),
                        FakeStage::GameoverContinue => json!({
                            "scene": { "name": "Field", "state": "Event" },
                            "gameover": {
                                "open": true,
                                "prompt": "continue",
                                "state": "SaveLoadPopup",
                                "cursor": state.gameover_cursor,
                            },
                        }),
                        FakeStage::GameoverToTitle => json!({
                            "scene": { "name": "Field", "state": "Event" },
                            "gameover": {
                                "open": true,
                                "prompt": "to-title",
                                "state": "BackTitlePopup",
                                "cursor": state.gameover_cursor,
                            },
                        }),
                        FakeStage::Loading => json!({
                            "scene": { "name": "Field", "state": "ChangeMap" },
                            "gameover": { "open": false },
                        }),
                        FakeStage::Unknown => json!({
                            "scene": { "name": "BootLogo", "state": "Init" },
                            "gameover": { "open": false },
                        }),
                    };
                    Ok(reply_from(json!({ "sample": sample })))
                }
                "saveui" => {
                    let open =
                        state.stage == FakeStage::SaveList || state.stage == FakeStage::ConfirmLoad;
                    let cursor = open.then_some(state.save_cursor as i64);
                    let current = open
                        .then(|| state.save_slots.get(state.save_cursor).copied())
                        .flatten();
                    let slots: &[i64] = if open { &state.save_slots } else { &[] };
                    Ok(reply_from(json!({
                        "saveui": {
                            "open": open,
                            "cursor": cursor,
                            "current": current,
                            "slots": slots,
                        }
                    })))
                }
                "title" => {
                    let open = state.stage == FakeStage::GameoverTitleMenu;
                    let commands = if open {
                        json!([
                            { "id": "NewGame", "name": "新游戏", "defaultColor": true },
                            { "id": "LoadGame", "name": "读取", "defaultColor": true },
                        ])
                    } else {
                        json!([])
                    };
                    Ok(reply_from(json!({
                        "title": {
                            "open": open,
                            "commands": commands,
                            "cursor": open.then_some(state.title_cursor),
                        }
                    })))
                }
                "textinput" => Ok(reply_from(json!({
                    "textinput": { "open": false, "fields": [] }
                }))),
                _ => Err(GameIoError::new(format!("假测试桥不支持 query: {query}"))),
            }
        }

        async fn run_ps(
            &self,
            _script: &str,
            _cancellation: &CancellationToken,
        ) -> std::result::Result<String, GameIoError> {
            Err(GameIoError::new("离线不可用"))
        }

        async fn sleep(
            &self,
            ms: u64,
            cancellation: &CancellationToken,
        ) -> std::result::Result<(), GameIoError> {
            if cancellation.is_cancelled() {
                return Err(GameIoError::new("操作已取消"));
            }
            let mut state = self.state.lock().expect("state lock");
            state.now_ms += ms as f64;
            Ok(())
        }

        fn now(&self) -> f64 {
            self.state.lock().expect("state lock").now_ms
        }
    }

    struct FakeBackend {
        wait_params: TitleWaitParams,
        launch_reply: Reply,
        io: Arc<FakeLaunchGameIO>,
        snapshot_calls: AtomicUsize,
        launch_calls: AtomicUsize,
        wait_title_calls: AtomicUsize,
        minimize_calls: AtomicUsize,
        connect_calls: AtomicUsize,
        seen_wait_params: Mutex<Option<TitleWaitParams>>,
    }

    impl FakeBackend {
        fn new(launch_reply: Value, stage: FakeStage) -> Self {
            Self {
                wait_params: TitleWaitParams {
                    version: Some("0.14.11".to_owned()),
                    after: "probe-20261215-230000.jsonl".to_owned(),
                },
                launch_reply: reply_from(launch_reply),
                io: Arc::new(FakeLaunchGameIO::new(stage)),
                snapshot_calls: AtomicUsize::new(0),
                launch_calls: AtomicUsize::new(0),
                wait_title_calls: AtomicUsize::new(0),
                minimize_calls: AtomicUsize::new(0),
                connect_calls: AtomicUsize::new(0),
                seen_wait_params: Mutex::new(None),
            }
        }
    }

    #[async_trait]
    impl LaunchBackend for FakeBackend {
        async fn snapshot_title_wait(
            &self,
            _game: &str,
            cancel: &CancellationToken,
        ) -> std::result::Result<TitleWaitParams, LaunchError> {
            if cancel.is_cancelled() {
                return Err(LaunchError::Cancelled);
            }
            self.snapshot_calls.fetch_add(1, Ordering::SeqCst);
            Ok(self.wait_params.clone())
        }

        async fn launch_process(
            &self,
            _game: &str,
            cancel: &CancellationToken,
        ) -> std::result::Result<Reply, LaunchError> {
            if cancel.is_cancelled() {
                return Err(LaunchError::Cancelled);
            }
            self.launch_calls.fetch_add(1, Ordering::SeqCst);
            Ok(self.launch_reply.clone())
        }

        async fn wait_for_title(
            &self,
            _game: &str,
            params: &TitleWaitParams,
            cancel: &CancellationToken,
        ) -> std::result::Result<String, LaunchError> {
            if cancel.is_cancelled() {
                return Err(LaunchError::Cancelled);
            }
            self.wait_title_calls.fetch_add(1, Ordering::SeqCst);
            *self.seen_wait_params.lock().expect("params lock") = Some(params.clone());
            Ok("probe-20261216-010000.jsonl".to_owned())
        }

        fn minimize_if_foreground(&self, _game: &str) -> std::result::Result<bool, String> {
            self.minimize_calls.fetch_add(1, Ordering::SeqCst);
            Ok(true)
        }

        async fn connect_io(
            &self,
            _game: &str,
            _env: &Env,
            cancel: &CancellationToken,
        ) -> std::result::Result<LaunchIoHandle, String> {
            if cancel.is_cancelled() {
                return Err("操作已取消".to_owned());
            }
            self.connect_calls.fetch_add(1, Ordering::SeqCst);
            Ok(LaunchIoHandle::from_io(
                Arc::clone(&self.io) as Arc<dyn GameIO>
            ))
        }
    }

    #[test]
    fn interpret_launch_reply_covers_started_already_refused_locked_and_errors() {
        assert_eq!(
            interpret_launch_reply(&reply_from(json!({ "state": "started" }))),
            LaunchStep::WaitForTitle
        );
        assert_eq!(
            interpret_launch_reply(&reply_from(
                json!({ "state": "started", "already": true, "note": "FF5 已经开着" })
            )),
            LaunchStep::AlreadyRunning
        );
        assert_eq!(
            interpret_launch_reply(&reply_from(json!({
                "state": "refused",
                "running": ["ff2"],
                "note": "FF2 还开着，一次只开一作，先关掉它"
            }))),
            LaunchStep::Refused("FF2 还开着，一次只开一作，先关掉它".to_owned())
        );
        assert_eq!(
            interpret_launch_reply(&reply_from(json!({
                "state": "error",
                "locked": true,
                "note": "游戏主机锁屏了，等用户解锁"
            }))),
            LaunchStep::Locked("游戏主机锁屏了，等用户解锁".to_owned())
        );
        assert_eq!(
            interpret_launch_reply(&reply_from(json!({
                "state": "error",
                "steam_dialog": true,
                "note": "Steam 在等用户点对话框"
            }))),
            LaunchStep::Failed("Steam 在等用户点对话框".to_owned())
        );
        assert_eq!(
            interpret_launch_reply(&reply_from(json!({
                "state": "error",
                "steam_login_timeout": 90
            }))),
            LaunchStep::Failed("90 秒内没等到 Steam 登录".to_owned())
        );
        assert_eq!(
            interpret_launch_reply(&reply_from(json!({
                "state": "started",
                "requested_again": true,
                "note": "120 秒内没等到游戏窗口，补发过一次启动请求"
            }))),
            LaunchStep::Failed("120 秒内没等到游戏窗口，补发过一次启动请求".to_owned())
        );
        assert!(matches!(
            interpret_launch_reply(&reply_from(json!({ "state": "mystery" }))),
            LaunchStep::Failed(msg) if msg.contains("未知状态")
        ));
    }

    #[test]
    fn classify_screen_handles_title_gameover_ingame_and_unrecognized() {
        assert_eq!(
            classify_screen(&StoryScene::Title(TitleScene {
                state: None,
                map: None,
            })),
            ScreenAction::LoadFromTitle
        );
        assert_eq!(
            classify_screen(&StoryScene::Gameover(GameoverScene {
                state: Some("Event".to_owned()),
                map: Some(30),
            })),
            ScreenAction::RecoverFromGameover
        );
        for scene in [
            StoryScene::Free(FreeScene {
                state: Some("Player".to_owned()),
                map: 30,
                cell: Some([12, 8]),
            }),
            StoryScene::Battle(BattleScene {
                state: Some("Battle".to_owned()),
                map: Some(30),
                boss: false,
                not_escape: false,
                enemies: Vec::new(),
            }),
            StoryScene::Menu(MenuScene {
                state: Some("Menu".to_owned()),
                map: Some(30),
            }),
            StoryScene::Shop(ShopScene {
                state: Some("Shop".to_owned()),
                map: Some(30),
            }),
            StoryScene::Dialog(DialogScene {
                state: Some("Message".to_owned()),
                map: Some(30),
                dialog: DialogContent {
                    speaker: None,
                    lines: vec!["台词".to_owned()],
                    playing: false,
                },
            }),
            StoryScene::Choice(ChoiceScene {
                state: Some("Event".to_owned()),
                map: Some(30),
                choice: StoryChoice {
                    kind: ChoiceKind::Select,
                    options: vec!["是".to_owned(), "否".to_owned()],
                    default_index: Some(0),
                    question: None,
                },
            }),
            StoryScene::Naming(NamingScene {
                state: Some("ChangeName".to_owned()),
                map: Some(30),
                name: Some("巴兹".to_owned()),
            }),
            StoryScene::Loading(LoadingScene {
                state: Some("Event".to_owned()),
                map: Some(30),
                scene_name: Some("Field".to_owned()),
            }),
        ] {
            assert!(
                matches!(classify_screen(&scene), ScreenAction::AlreadyInGame(_)),
                "expected AlreadyInGame for {scene:?}"
            );
        }

        // Unrecognized / loading / map-0 states must never trigger keys.
        for bad in [
            StoryScene::Loading(LoadingScene {
                state: Some("Init".to_owned()),
                map: None,
                scene_name: Some("BootLogo".to_owned()),
            }),
            StoryScene::Loading(LoadingScene {
                state: Some("Event".to_owned()),
                map: None,
                scene_name: Some("Unknown".to_owned()),
            }),
            StoryScene::Loading(LoadingScene {
                state: None,
                map: None,
                scene_name: None,
            }),
        ] {
            match classify_screen(&bad) {
                ScreenAction::Unrecognized(msg) => {
                    assert!(msg.contains("未按任何键"), "{msg}");
                }
                other => panic!("expected Unrecognized for {bad:?}, got {other:?}"),
            }
        }
    }

    #[test]
    fn should_minimize_window_only_targets_non_minimized_foreground_windows() {
        assert!(should_minimize_window(WindowMinimizeCandidate {
            handle_id: 42,
            is_foreground: true,
            minimized: false,
        }));
        assert!(!should_minimize_window(WindowMinimizeCandidate {
            handle_id: 42,
            is_foreground: false,
            minimized: false,
        }));
        assert!(!should_minimize_window(WindowMinimizeCandidate {
            handle_id: 42,
            is_foreground: true,
            minimized: true,
        }));
        assert!(!should_minimize_window(WindowMinimizeCandidate {
            handle_id: 0,
            is_foreground: true,
            minimized: false,
        }));
    }

    #[tokio::test]
    async fn non_live_modes_return_not_needed_without_launching_or_pressing_keys() {
        let cancel = CancellationToken::new();
        let env = Env::default();
        for (mode, expected_summary) in [
            (ExecuteMode::Sim, "假游戏模式不需要打开游戏"),
            (ExecuteMode::None, "只规划，不需要游戏"),
        ] {
            let backend = FakeBackend::new(json!({ "state": "started" }), FakeStage::Title);
            let report = execute_launch(GameKey::Ff5, mode, &env, &backend, None, &cancel)
                .await
                .expect("non-live launch must return not_needed");
            assert_eq!(report.status, LaunchStatus::NotNeeded);
            assert_eq!(report.summary.as_deref(), Some(expected_summary));
            assert_eq!(backend.launch_calls.load(Ordering::SeqCst), 0);
            assert_eq!(backend.connect_calls.load(Ordering::SeqCst), 0);
            assert!(backend.io.keys_sent().is_empty());
        }
    }

    #[tokio::test]
    async fn freshly_launched_title_screen_minimizes_waits_and_loads_slot_20_in_order() {
        let cancel = CancellationToken::new();
        let env = Env::default();
        let backend = FakeBackend::new(json!({ "state": "started" }), FakeStage::Title);
        let report = execute_launch(
            GameKey::Ff5,
            ExecuteMode::Live,
            &env,
            &backend,
            None,
            &cancel,
        )
        .await
        .expect("fresh launch should load slot 20");

        assert_eq!(report.status, LaunchStatus::Launched);
        let summary = report.summary.as_deref().unwrap_or("");
        assert!(
            summary.contains("从标题画面读取 20 号存档"),
            "unexpected summary: {summary}"
        );
        assert_eq!(backend.launch_calls.load(Ordering::SeqCst), 1);
        assert_eq!(backend.wait_title_calls.load(Ordering::SeqCst), 1);
        assert_eq!(backend.minimize_calls.load(Ordering::SeqCst), 2);
        assert_eq!(
            *backend.seen_wait_params.lock().expect("params"),
            Some(TitleWaitParams {
                version: Some("0.14.11".to_owned()),
                after: "probe-20261215-230000.jsonl".to_owned(),
            })
        );
        assert_eq!(backend.io.stage(), FakeStage::Field);
        // Key sequence: Enter*2 to open save list from title, Down*21 onto slot 20 (after 21, 22,
        // 1..19), Enter to open confirmation popup (default No), then Left + Enter to confirm Yes.
        assert_eq!(
            backend.io.keys_sent(),
            vec![
                vec!["Enter"],
                vec!["Enter"],
                vec!["Down*21"],
                vec!["Enter"],
                vec!["Left", "Enter"],
            ]
        );
    }

    #[tokio::test]
    async fn already_running_on_title_loads_slot_20_and_reports_ready() {
        let cancel = CancellationToken::new();
        let env = Env::default();
        let backend = FakeBackend::new(
            json!({ "state": "started", "already": true, "note": "FF5 已经开着" }),
            FakeStage::Title,
        );
        let report = execute_launch(
            GameKey::Ff5,
            ExecuteMode::Live,
            &env,
            &backend,
            None,
            &cancel,
        )
        .await
        .expect("already running on title should load slot 20");

        assert_eq!(report.status, LaunchStatus::Ready);
        let summary = report.summary.as_deref().unwrap_or("");
        assert!(
            summary.contains("已从标题画面读取 20 号存档"),
            "unexpected summary: {summary}"
        );
        assert_eq!(backend.wait_title_calls.load(Ordering::SeqCst), 0);
        assert_eq!(backend.minimize_calls.load(Ordering::SeqCst), 0);
        assert_eq!(backend.io.stage(), FakeStage::Field);
    }

    #[tokio::test]
    async fn already_in_game_returns_ready_without_pressing_any_key() {
        let cancel = CancellationToken::new();
        let env = Env::default();
        for stage in [
            FakeStage::Field,
            FakeStage::Battle,
            FakeStage::Menu,
            FakeStage::Dialog,
            FakeStage::Cutscene,
        ] {
            let backend = FakeBackend::new(json!({ "state": "started", "already": true }), stage);
            let report = execute_launch(
                GameKey::Ff5,
                ExecuteMode::Live,
                &env,
                &backend,
                None,
                &cancel,
            )
            .await
            .expect("already in game should report ready");
            assert_eq!(report.status, LaunchStatus::Ready, "stage {stage:?}");
            assert!(
                backend.io.keys_sent().is_empty(),
                "must not press any key on {stage:?}"
            );
            assert_eq!(backend.wait_title_calls.load(Ordering::SeqCst), 0);
        }
    }

    #[tokio::test]
    async fn gameover_screen_recovers_to_title_and_loads_slot_20() {
        let cancel = CancellationToken::new();
        let env = Env::default();
        let backend = FakeBackend::new(
            json!({ "state": "started", "already": true }),
            FakeStage::GameoverContinue,
        );
        let report = execute_launch(
            GameKey::Ff5,
            ExecuteMode::Live,
            &env,
            &backend,
            None,
            &cancel,
        )
        .await
        .expect("gameover should recover via slot 20");

        assert_eq!(report.status, LaunchStatus::Ready);
        let summary = report.summary.as_deref().unwrap_or("");
        assert!(summary.contains("20 号位"), "unexpected summary: {summary}");
        assert_eq!(backend.io.stage(), FakeStage::Field);
        // Continue popup: Right (No) + Enter; ToTitle popup: Left (Yes) + Enter; Title: Down (LoadGame)
        // + Enter; Save list: Down*21 + Enter; Confirm: Left + Enter.
        assert_eq!(
            backend.io.keys_sent(),
            vec![
                vec!["Right"],
                vec!["Enter"],
                vec!["Left"],
                vec!["Enter"],
                vec!["Down"],
                vec!["Enter"],
                vec!["Down*21"],
                vec!["Enter"],
                vec!["Left"],
                vec!["Enter"],
            ]
        );
    }

    #[tokio::test]
    async fn unrecognized_screen_returns_error_describing_scene_without_pressing_keys() {
        let cancel = CancellationToken::new();
        let env = Env::default();
        let backend = FakeBackend::new(
            json!({ "state": "started", "already": true }),
            FakeStage::Unknown,
        );
        let err = execute_launch(
            GameKey::Ff5,
            ExecuteMode::Live,
            &env,
            &backend,
            None,
            &cancel,
        )
        .await
        .expect_err("unrecognized screen must fail");

        let msg = err.to_string();
        assert!(msg.contains("BootLogo"), "{msg}");
        assert!(msg.contains("Init"), "{msg}");
        assert!(msg.contains("未按任何键"), "{msg}");
        assert!(backend.io.keys_sent().is_empty());
    }

    #[tokio::test]
    async fn refused_and_locked_replies_fail_without_connecting_to_bridge() {
        let cancel = CancellationToken::new();
        let env = Env::default();

        let refused = FakeBackend::new(
            json!({
                "state": "refused",
                "running": ["ff6"],
                "note": "FF6 还开着，一次只开一作，先关掉它"
            }),
            FakeStage::Field,
        );
        let err = execute_launch(
            GameKey::Ff5,
            ExecuteMode::Live,
            &env,
            &refused,
            None,
            &cancel,
        )
        .await
        .expect_err("refused must fail");
        assert!(err.to_string().contains("FF6 还开着"), "{err}");
        assert_eq!(refused.connect_calls.load(Ordering::SeqCst), 0);

        let locked = FakeBackend::new(
            json!({
                "state": "error",
                "locked": true,
                "note": "游戏主机锁屏了，等用户解锁"
            }),
            FakeStage::Field,
        );
        let err = execute_launch(
            GameKey::Ff5,
            ExecuteMode::Live,
            &env,
            &locked,
            None,
            &cancel,
        )
        .await
        .expect_err("locked must fail");
        assert!(err.to_string().contains("锁屏"), "{err}");
        assert_eq!(locked.connect_calls.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn cancelled_token_stops_launch_cleanly() {
        let cancel = CancellationToken::new();
        cancel.cancel();
        let io = FakeLaunchGameIO::new(FakeStage::Title);
        let err = ensure_playable_screen(&io, false, &cancel)
            .await
            .expect_err("cancelled launch must fail");
        assert_eq!(err, GameLaunchError::Cancelled);
        assert!(matches!(err.into_game_error(), GameError::Cancelled { .. }));
        assert!(io.keys_sent().is_empty());
    }

    #[tokio::test]
    async fn non_ff5_launch_only_starts_without_probe_keys_or_minimize() {
        let cancel = CancellationToken::new();
        let env = Env::empty();

        // 1. FF1 not running -> Steam launches and process appears -> Launched.
        for game in [
            GameKey::Ff1,
            GameKey::Ff2,
            GameKey::Ff3,
            GameKey::Ff4,
            GameKey::Ff6,
        ] {
            let backend = FakeBackend::new(json!({ "state": "started" }), FakeStage::Title);
            let report = execute_launch(game, ExecuteMode::Live, &env, &backend, None, &cancel)
                .await
                .expect("non-FF5 fresh launch should succeed");
            assert_eq!(report.status, LaunchStatus::Launched, "game {game:?}");
            assert_eq!(backend.launch_calls.load(Ordering::SeqCst), 1);
            assert_eq!(backend.snapshot_calls.load(Ordering::SeqCst), 0);
            assert_eq!(backend.wait_title_calls.load(Ordering::SeqCst), 0);
            assert_eq!(backend.minimize_calls.load(Ordering::SeqCst), 0);
            assert_eq!(backend.connect_calls.load(Ordering::SeqCst), 0);
            assert!(backend.io.keys_sent().is_empty());
        }

        // 2. FF1 already running -> Ready with summary "游戏已在运行".
        let already = FakeBackend::new(
            json!({ "state": "started", "already": true, "note": "FF1 已经开着" }),
            FakeStage::Title,
        );
        let report = execute_launch(
            GameKey::Ff1,
            ExecuteMode::Live,
            &env,
            &already,
            None,
            &cancel,
        )
        .await
        .expect("already-running FF1 should report ready");
        assert_eq!(report.status, LaunchStatus::Ready);
        assert_eq!(report.summary.as_deref(), Some("游戏已在运行"));
        assert_eq!(already.launch_calls.load(Ordering::SeqCst), 1);
        assert_eq!(already.snapshot_calls.load(Ordering::SeqCst), 0);
        assert_eq!(already.wait_title_calls.load(Ordering::SeqCst), 0);
        assert_eq!(already.minimize_calls.load(Ordering::SeqCst), 0);
        assert_eq!(already.connect_calls.load(Ordering::SeqCst), 0);
        assert!(already.io.keys_sent().is_empty());

        // 3. FF1 simulated mode still reports NotNeeded without launching.
        let sim_backend = FakeBackend::new(json!({ "state": "started" }), FakeStage::Title);
        let sim_report = execute_launch(
            GameKey::Ff1,
            ExecuteMode::Sim,
            &env,
            &sim_backend,
            None,
            &cancel,
        )
        .await
        .expect("FF1 sim launch must report not_needed");
        assert_eq!(sim_report.status, LaunchStatus::NotNeeded);
        assert_eq!(sim_backend.launch_calls.load(Ordering::SeqCst), 0);

        // 4. FF1 window-wait timeout or refused propagates as failure without probe/bridge calls.
        let timed_out = FakeBackend::new(
            json!({ "state": "started", "note": "120 秒内没等到游戏窗口" }),
            FakeStage::Title,
        );
        let err = execute_launch(
            GameKey::Ff1,
            ExecuteMode::Live,
            &env,
            &timed_out,
            None,
            &cancel,
        )
        .await
        .expect_err("FF1 window timeout must fail");
        assert!(err.to_string().contains("120 秒内没等到游戏窗口"), "{err}");
        assert_eq!(timed_out.snapshot_calls.load(Ordering::SeqCst), 0);
        assert_eq!(timed_out.connect_calls.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn ff1_module_initializes_declares_launch_and_launches_without_knowledge_data() {
        use agp_game::GameModule as _;

        use crate::agp_module::{FfprModule, FfprModuleOptions};

        let backend = Arc::new(FakeBackend::new(
            json!({ "state": "started" }),
            FakeStage::Title,
        ));
        let mut options = FfprModuleOptions::new(GameKey::Ff1, ExecuteMode::Live);
        options.env = Some(Env::empty());
        options.launcher = Some(Arc::clone(&backend) as Arc<dyn LaunchBackend>);

        let module = FfprModule::with_options(options);
        let info = module.info();
        assert_eq!(info.game_id.as_str(), "ff1");
        assert!(info.capabilities.launch);

        let cancel = CancellationToken::new();
        let report = module
            .launch_game(&cancel)
            .await
            .expect("ff1 module launch_game must succeed without FF1 knowledge data");
        assert_eq!(report.status, LaunchStatus::Launched);
        assert_eq!(backend.launch_calls.load(Ordering::SeqCst), 1);
        assert_eq!(backend.snapshot_calls.load(Ordering::SeqCst), 0);
        assert_eq!(backend.wait_title_calls.load(Ordering::SeqCst), 0);
        assert_eq!(backend.minimize_calls.load(Ordering::SeqCst), 0);
        assert_eq!(backend.connect_calls.load(Ordering::SeqCst), 0);
        assert!(backend.io.keys_sent().is_empty());
    }

    #[cfg(not(windows))]
    #[tokio::test]
    async fn non_windows_local_live_launch_returns_unsupported_platform_error() {
        let cancel = CancellationToken::new();
        let env = Env::default();
        let err = execute_launch(
            GameKey::Ff5,
            ExecuteMode::Live,
            &env,
            &LocalLaunchBackend,
            None,
            &cancel,
        )
        .await
        .expect_err("non-Windows live launch must fail");
        assert!(
            err.to_string()
                .contains("启动游戏只能在 Windows 游戏主机上用"),
            "{err}"
        );
    }
}
