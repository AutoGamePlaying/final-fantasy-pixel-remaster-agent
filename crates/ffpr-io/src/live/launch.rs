//! Launch one Steam Pixel Remaster title locally and wait for its window and title probe.
//! Mirrors `Start-Game` in `machine/FfprCommon.psm1` and `machine/wait-title.ps1` using
//! `agp_platform::process`/`window`. It never focuses, resizes, minimizes, or closes a window.

use std::path::{Path, PathBuf};
use std::time::Duration;

use ffpr_data::shared::by_key;
use serde_json::{Value, json};
use thiserror::Error;
use tokio_util::sync::CancellationToken;

use crate::types::Reply;

#[cfg(windows)]
use super::running::{game_exe_name, running_games};
#[cfg(windows)]
use agp_platform::process::{
    PlatformError, find_processes, launch_exe, launch_steam, wait_for_process,
};
#[cfg(windows)]
use agp_platform::window;

#[cfg(windows)]
const STEAM_DIALOG: &str = "waiting for user response";
#[cfg(windows)]
const STEAM_LOGGED_ON: &str = "[Logged On";

#[derive(Debug, Error)]
pub enum LaunchError {
    #[error("启动游戏只能在 Windows 游戏主机上用")]
    UnsupportedPlatform,
    #[error("操作已取消")]
    Cancelled,
    #[error("{0}")]
    Message(String),
}

/// The process-only part of `Start-Game`, before Steam is contacted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LaunchDecision {
    Refused { running: Vec<String>, note: String },
    AlreadyRunning { game: String, note: String },
    Locked,
    Start,
}

pub fn decide_launch(
    game: &str,
    running: &[String],
    locked: bool,
) -> Result<LaunchDecision, LaunchError> {
    let game = by_key(game).map_err(|err| LaunchError::Message(err.to_string()))?;
    let others: Vec<String> = running
        .iter()
        .filter(|key| key.as_str() != game.key)
        .cloned()
        .collect();
    if !others.is_empty() {
        let names = others
            .iter()
            .map(|key| key.to_uppercase())
            .collect::<Vec<_>>()
            .join("、");
        let them = if others.len() > 1 { "它们" } else { "它" };
        return Ok(LaunchDecision::Refused {
            running: running.to_vec(),
            note: format!("{names} 还开着，一次只开一作，先关掉{them}"),
        });
    }
    if running.iter().any(|key| key == game.key) {
        return Ok(LaunchDecision::AlreadyRunning {
            game: game.key.to_owned(),
            note: format!("{} 已经开着", game.label),
        });
    }
    if locked {
        return Ok(LaunchDecision::Locked);
    }
    Ok(LaunchDecision::Start)
}

/// Whether new Steam log lines contain `needle`, honoring the snapshot and second-resolution time.
pub fn new_steam_log_contains(
    lines: &[String],
    needle: &str,
    since: SteamLogTime,
    after_count: usize,
) -> bool {
    new_steam_lines(lines, after_count).iter().any(|line| {
        line.contains(needle) && steam_log_time(line).is_none_or(|timestamp| timestamp >= since)
    })
}

fn new_steam_lines(lines: &[String], after_count: usize) -> &[String] {
    if lines.is_empty() {
        return &[];
    }
    if after_count > lines.len() {
        return lines;
    }
    &lines[after_count..]
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct SteamLogTime {
    year: i32,
    month: u8,
    day: u8,
    hour: u8,
    minute: u8,
    second: u8,
}

pub fn steam_log_time(line: &str) -> Option<SteamLogTime> {
    let bytes = line.as_bytes();
    if bytes.len() < 21
        || bytes.first() != Some(&b'[')
        || bytes.get(20) != Some(&b']')
        || bytes.get(5) != Some(&b'-')
        || bytes.get(8) != Some(&b'-')
        || bytes.get(11) != Some(&b' ')
        || bytes.get(14) != Some(&b':')
        || bytes.get(17) != Some(&b':')
    {
        return None;
    }
    let timestamp = SteamLogTime {
        year: parse_number(&bytes[1..5])? as i32,
        month: parse_number(&bytes[6..8])? as u8,
        day: parse_number(&bytes[9..11])? as u8,
        hour: parse_number(&bytes[12..14])? as u8,
        minute: parse_number(&bytes[15..17])? as u8,
        second: parse_number(&bytes[18..20])? as u8,
    };
    valid_log_time(timestamp).then_some(timestamp)
}

fn parse_number(bytes: &[u8]) -> Option<u32> {
    if !bytes.iter().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    bytes.iter().try_fold(0_u32, |value, byte| {
        value.checked_mul(10)?.checked_add(u32::from(byte - b'0'))
    })
}

fn valid_log_time(timestamp: SteamLogTime) -> bool {
    let leap = timestamp.year % 4 == 0 && (timestamp.year % 100 != 0 || timestamp.year % 400 == 0);
    let days = match timestamp.month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => return false,
    };
    timestamp.day >= 1
        && timestamp.day <= days
        && timestamp.hour < 24
        && timestamp.minute < 60
        && timestamp.second < 60
}

/// Finds the installed game directory through Steam's library manifests.
#[cfg(windows)]
pub fn find_game_dir(game: &str) -> Result<PathBuf, LaunchError> {
    let game = by_key(game).map_err(|err| LaunchError::Message(err.to_string()))?;
    for library in steam_libraries()? {
        let manifest_path = library
            .join("steamapps")
            .join(format!("appmanifest_{}.acf", game.app_id));
        if let Ok(manifest) = std::fs::read_to_string(&manifest_path) {
            let install_dir = manifest_value(&manifest, "installdir").unwrap_or_default();
            let directory = library.join("steamapps").join("common").join(install_dir);
            if !directory.is_dir() {
                return Err(LaunchError::Message(format!(
                    "{} 的安装目录不存在:{}",
                    game.key,
                    directory.display()
                )));
            }
            return Ok(directory);
        }
    }
    Err(LaunchError::Message(format!(
        "找不到 {}(App ID {})的安装信息,请确认它已经在 Steam 里安装",
        game.key, game.app_id
    )))
}

#[cfg(not(windows))]
pub fn find_game_dir(_game: &str) -> Result<PathBuf, LaunchError> {
    Err(LaunchError::UnsupportedPlatform)
}

#[cfg(windows)]
fn steam_libraries() -> Result<Vec<PathBuf>, LaunchError> {
    let root = steam_root()?;
    let mut libraries = vec![root.clone()];
    let vdf = root.join("steamapps").join("libraryfolders.vdf");
    if let Ok(text) = std::fs::read_to_string(vdf) {
        libraries.extend(manifest_paths(&text));
    }
    libraries.dedup();
    Ok(libraries)
}

#[cfg(windows)]
fn manifest_paths(text: &str) -> Vec<PathBuf> {
    quoted_values(text, "path")
        .into_iter()
        .map(|path| PathBuf::from(path.replace("\\\\", "\\")))
        .collect()
}

#[cfg(windows)]
fn manifest_value(text: &str, name: &str) -> Option<String> {
    quoted_values(text, name).into_iter().next()
}

#[cfg(windows)]
fn quoted_values(text: &str, name: &str) -> Vec<String> {
    let needle = format!("\"{name}\"");
    let mut values = Vec::new();
    let mut rest = text;
    while let Some(index) = rest.find(&needle) {
        rest = &rest[index + needle.len()..];
        let Some(open) = rest.find('"') else { break };
        rest = &rest[open + 1..];
        let mut value = String::new();
        let mut chars = rest.chars();
        let mut escaped = false;
        let mut closed = false;
        for character in &mut chars {
            if character == '"' && !escaped {
                closed = true;
                break;
            }
            value.push(character);
            escaped = character == '\\' && !escaped;
            if character != '\\' {
                escaped = false;
            }
        }
        if !closed {
            break;
        }
        values.push(value);
        rest = chars.as_str();
    }
    values
}

#[cfg(windows)]
fn steam_root() -> Result<PathBuf, LaunchError> {
    use std::os::windows::process::CommandExt as _;

    // 12-16: `ffpr-agent.exe` uses `#![windows_subsystem = "windows"]`; spawning a console tool
    // without `CREATE_NO_WINDOW` flashes a black console window on Windows.
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    if let Ok(output) = std::process::Command::new("reg.exe")
        .args(["query", "HKCU\\Software\\Valve\\Steam", "/v", "SteamPath"])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        && output.status.success()
    {
        let text = String::from_utf8_lossy(&output.stdout);
        for line in text.lines() {
            if line.contains("SteamPath")
                && let Some((_, value)) = line.split_once("REG_SZ")
            {
                let path = value.trim();
                if !path.is_empty() {
                    return Ok(PathBuf::from(path));
                }
            }
        }
    }
    let fallback = std::env::var_os("ProgramFiles(x86)")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("C:/Program Files (x86)"))
        .join("Steam");
    if fallback.is_dir() {
        return Ok(fallback);
    }
    Err(LaunchError::Message("找不到 Steam 的安装目录".to_owned()))
}

#[cfg(windows)]
fn steam_log_path() -> Result<PathBuf, LaunchError> {
    Ok(steam_root()?.join("logs").join("connection_log.txt"))
}

#[cfg(windows)]
async fn read_shared_lines(path: &Path) -> Vec<String> {
    match tokio::fs::read_to_string(path).await {
        Ok(text) => text
            .split("\n")
            .map(|line| line.trim_end_matches('\r').to_owned())
            .collect(),
        Err(_) => Vec::new(),
    }
}

#[cfg(windows)]
fn desktop_locked() -> Result<bool, LaunchError> {
    find_processes("LogonUI.exe")
        .map(|processes| !processes.is_empty())
        .map_err(platform_error("检查锁屏"))
}

#[cfg(windows)]
fn steam_running() -> Result<bool, LaunchError> {
    find_processes("steam.exe")
        .map(|processes| !processes.is_empty())
        .map_err(platform_error("检查 Steam 进程"))
}

#[cfg(windows)]
fn platform_error(step: &'static str) -> impl FnOnce(PlatformError) -> LaunchError {
    move |err| LaunchError::Message(format!("{step}失败:{err}"))
}

#[cfg(windows)]
#[repr(C)]
struct CrtTime {
    second: i32,
    minute: i32,
    hour: i32,
    day: i32,
    month: i32,
    year: i32,
    weekday: i32,
    year_day: i32,
    daylight_saving: i32,
}

#[cfg(windows)]
unsafe extern "C" {
    fn _time64(result: *mut i64) -> i64;
    fn _localtime64_s(result: *mut CrtTime, timestamp: *const i64) -> i32;
}

#[cfg(windows)]
fn current_log_time() -> Result<SteamLogTime, LaunchError> {
    // Steam uses the game host's local time. The CRT avoids adding a date/time dependency.
    let timestamp = unsafe { _time64(std::ptr::null_mut()) } - 2;
    let mut local = CrtTime {
        second: 0,
        minute: 0,
        hour: 0,
        day: 0,
        month: 0,
        year: 0,
        weekday: 0,
        year_day: 0,
        daylight_saving: 0,
    };
    // SAFETY: both pointers are valid for the duration of the calls, and timestamp is current time.
    if unsafe { _localtime64_s(&mut local, &timestamp) } != 0 {
        return Err(LaunchError::Message("读不了游戏主机的本地时间".to_owned()));
    }
    Ok(SteamLogTime {
        year: local.year + 1900,
        month: (local.month + 1) as u8,
        day: local.day as u8,
        hour: local.hour as u8,
        minute: local.minute as u8,
        second: local.second as u8,
    })
}

#[cfg(not(windows))]
pub async fn launch_game(
    _game: &str,
    _cancellation: &CancellationToken,
) -> Result<Reply, LaunchError> {
    Err(LaunchError::UnsupportedPlatform)
}

/// Starts at most one title, reusing an already running copy and retrying the Steam request once.
#[cfg(windows)]
pub async fn launch_game(
    game: &str,
    cancellation: &CancellationToken,
) -> Result<Reply, LaunchError> {
    if cancellation.is_cancelled() {
        return Err(LaunchError::Cancelled);
    }
    let game = by_key(game).map_err(|err| LaunchError::Message(err.to_string()))?;
    let running = running_games().map_err(|err| LaunchError::Message(err.to_string()))?;
    match decide_launch(game.key, &running, false)? {
        LaunchDecision::Refused { running, note } => {
            return Ok(reply([
                ("state", json!("refused")),
                ("running", json!(running)),
                ("note", json!(note)),
            ]));
        }
        LaunchDecision::AlreadyRunning { note, .. } => {
            return Ok(reply([
                ("state", json!("started")),
                ("already", json!(true)),
                ("note", json!(note)),
            ]));
        }
        LaunchDecision::Locked => return Ok(locked_reply(None)),
        LaunchDecision::Start => {}
    }
    if desktop_locked()? {
        return Ok(locked_reply(None));
    }

    // 11-04/11-08: rungameid requests sent before Steam logged on were lost.
    if !steam_running()? {
        let log = steam_log_path()?;
        let after = read_shared_lines(&log).await.len();
        let since = current_log_time()?;
        let steam = steam_root()?.join("steam.exe");
        if !steam.is_file() {
            return Err(LaunchError::Message(format!(
                "找不到 steam.exe:{}",
                steam.display()
            )));
        }
        launch_exe(&steam, &[], None).map_err(platform_error("启动 Steam"))?;
        let login = wait_steam_login(&log, after, since, 90, cancellation).await?;
        if let Some(status) = login {
            return Ok(status);
        }
    }

    let installed = find_game_dir(game.key).is_ok();
    let log = steam_log_path()?;
    let after = read_shared_lines(&log).await.len();
    let since = current_log_time()?;
    launch_steam(game.app_id).map_err(platform_error("请求 Steam 启动游戏"))?;
    // Unknown installation: Steam has the request, but there is no local process/window to watch.
    if !installed {
        return Ok(reply([("state", json!("started"))]));
    }
    wait_for_game_window(game.key, &log, after, since, cancellation).await
}

#[cfg(windows)]
async fn wait_steam_login(
    log: &Path,
    after: usize,
    since: SteamLogTime,
    timeout_seconds: u64,
    cancellation: &CancellationToken,
) -> Result<Option<Reply>, LaunchError> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(timeout_seconds);
    while tokio::time::Instant::now() < deadline {
        if desktop_locked()? {
            return Ok(Some(locked_reply(None)));
        }
        let lines = read_shared_lines(log).await;
        if new_steam_log_contains(&lines, STEAM_LOGGED_ON, since, after) {
            return Ok(None);
        }
        if new_steam_log_contains(&lines, STEAM_DIALOG, since, after) {
            return Ok(Some(reply([
                ("state", json!("error")),
                ("steam_dialog", json!(true)),
                ("note", json!("Steam 在等用户点对话框")),
            ])));
        }
        sleep(1_000, cancellation).await?;
    }
    Ok(Some(reply([
        ("state", json!("error")),
        ("steam_login_timeout", json!(timeout_seconds)),
        (
            "note",
            json!(format!("{timeout_seconds} 秒内没等到 Steam 登录")),
        ),
    ])))
}

#[cfg(windows)]
async fn wait_for_game_window(
    game: &str,
    log: &Path,
    after: usize,
    since: SteamLogTime,
    cancellation: &CancellationToken,
) -> Result<Reply, LaunchError> {
    let exe = game_exe_name(game).map_err(|err| LaunchError::Message(err.to_string()))?;
    let started = tokio::time::Instant::now();
    let deadline = started + Duration::from_secs(120);
    let retry_at = started + Duration::from_secs(60);
    let mut requested_again = false;
    let mut process = None;
    let mut game_window = None;
    while game_window.is_none() && tokio::time::Instant::now() < deadline {
        if desktop_locked()? {
            return Ok(locked_reply(Some(requested_again)));
        }
        let lines = read_shared_lines(log).await;
        if new_steam_log_contains(&lines, STEAM_DIALOG, since, after) {
            return Ok(reply([
                ("state", json!("error")),
                ("steam_dialog", json!(true)),
                ("requested_again", json!(requested_again)),
                ("note", json!("Steam 在等用户点对话框")),
            ]));
        }
        match wait_for_process(exe, Duration::from_millis(500), cancellation).await {
            Ok(found) => process = Some(found),
            Err(PlatformError::Timeout { .. }) => {}
            Err(PlatformError::Cancelled { .. }) => return Err(LaunchError::Cancelled),
            Err(err) => return Err(platform_error("等待游戏进程")(err)),
        }
        if let Some(found) = &process {
            game_window = window::main_window(found.pid).map_err(platform_error("读取游戏窗口"))?;
        }
        if game_window.is_none() && !requested_again && tokio::time::Instant::now() >= retry_at {
            let app_id = by_key(game)
                .map_err(|err| LaunchError::Message(err.to_string()))?
                .app_id;
            launch_steam(app_id).map_err(platform_error("补发 Steam 启动请求"))?;
            requested_again = true;
        }
        if game_window.is_none() && process.is_some() {
            sleep(500, cancellation).await?;
        }
    }
    let Some(game_window) = game_window else {
        let note = if requested_again {
            "120 秒内没等到游戏窗口，补发过一次启动请求"
        } else {
            "120 秒内没等到游戏窗口"
        };
        return Ok(reply([
            ("state", json!("started")),
            ("requested_again", json!(requested_again)),
            ("note", json!(note)),
        ]));
    };

    // Read dimensions only. Never foreground, resize, minimize, or restore the window.
    let width = game_window.client_width;
    let height = game_window.client_height;
    let mut notes = Vec::new();
    let mut result = reply([("state", json!("started"))]);
    if width < 800 {
        result.insert("window_small".to_owned(), json!(true));
        result.insert("window_width".to_owned(), json!(width));
        result.insert("window_height".to_owned(), json!(height));
        notes.push(format!("窗口 {width}×{height} 太小（宽 < 800）"));
    }
    if requested_again {
        result.insert("requested_again".to_owned(), json!(true));
        notes.push("补发过一次启动请求后等到了游戏窗口".to_owned());
    }
    if !notes.is_empty() {
        result.insert("note".to_owned(), json!(notes.join("，")));
    }
    Ok(result)
}

#[cfg(windows)]
fn locked_reply(requested_again: Option<bool>) -> Reply {
    let mut result = reply([("state", json!("error")), ("locked", json!(true))]);
    if let Some(requested_again) = requested_again {
        result.insert("requested_again".to_owned(), json!(requested_again));
    }
    result.insert("note".to_owned(), json!("游戏主机锁屏了，等用户解锁"));
    result
}

/// Checks whether a probe file's contents record both the bridge plugin's `hello` (matching
/// `version` when provided) and the `Title` scene.
pub fn probe_reached_title(text: &str, version: Option<&str>) -> bool {
    let has_plugin = match version {
        Some(ver) => text.contains(&format!("\"plugin\":\"{ver}\"")),
        None => text.contains("\"plugin\":\""),
    };
    has_plugin && text.contains("\"name\":\"Title\"")
}

/// Returns the lexicographically newest `probe-*.jsonl` filename inside `probe_dir`, or `None`
/// when the directory does not exist or contains no probe files.
pub async fn latest_probe_name_in_dir(probe_dir: &Path) -> Result<Option<String>, LaunchError> {
    let Some(path) = newest_title_probe(probe_dir, "").await? else {
        return Ok(None);
    };
    Ok(path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned()))
}

/// Returns the lexicographically newest `probe-*.jsonl` filename currently in `<game>/BepInEx/ffpr`,
/// used as the `after` watermark before launching a fresh game instance.
pub async fn latest_probe_name(game: &str) -> Result<Option<String>, LaunchError> {
    let probe_dir = find_game_dir(game)?.join("BepInEx").join("ffpr");
    latest_probe_name_in_dir(&probe_dir).await
}

/// Reads the installed bridge version from `<game_dir>/BepInEx/plugins/FfprBridge/version.txt`,
/// returning `Ok(None)` when the file is absent or empty.
pub async fn installed_bridge_version_in_dir(
    game_dir: &Path,
) -> Result<Option<String>, LaunchError> {
    let version_path = game_dir
        .join("BepInEx")
        .join("plugins")
        .join("FfprBridge")
        .join("version.txt");
    match tokio::fs::read_to_string(&version_path).await {
        Ok(text) => {
            let trimmed = text.trim_start_matches('\u{feff}').trim();
            if trimmed.is_empty() {
                Ok(None)
            } else {
                Ok(Some(trimmed.to_owned()))
            }
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(LaunchError::Message(format!(
            "读不了桥插件版本文件 {}:{err}",
            version_path.display()
        ))),
    }
}

/// Reads the installed bridge version from `<game>/BepInEx/plugins/FfprBridge/version.txt`,
/// mirroring `InstalledBridgeVersion` in `machine/BridgeGui.cs`.
pub async fn installed_bridge_version(game: &str) -> Result<Option<String>, LaunchError> {
    let game_dir = find_game_dir(game)?;
    installed_bridge_version_in_dir(&game_dir).await
}

/// Waits for a newer probe to contain both the expected bridge version and the Title scene.
pub async fn wait_for_title(
    game: &str,
    version: &str,
    after: &str,
    timeout: Duration,
    cancellation: &CancellationToken,
) -> Result<String, LaunchError> {
    wait_for_title_with_version(game, Some(version), after, timeout, cancellation).await
}

/// Waits for a newer probe written by any installed bridge version to report the Title scene.
pub async fn wait_for_title_any_version(
    game: &str,
    after: &str,
    timeout: Duration,
    cancellation: &CancellationToken,
) -> Result<String, LaunchError> {
    wait_for_title_with_version(game, None, after, timeout, cancellation).await
}

async fn wait_for_title_with_version(
    game: &str,
    version: Option<&str>,
    after: &str,
    timeout: Duration,
    cancellation: &CancellationToken,
) -> Result<String, LaunchError> {
    let probe_dir = find_game_dir(game)?.join("BepInEx").join("ffpr");
    let deadline = tokio::time::Instant::now() + timeout;
    while tokio::time::Instant::now() < deadline {
        if cancellation.is_cancelled() {
            return Err(LaunchError::Cancelled);
        }
        if let Some(path) = newest_title_probe(&probe_dir, after).await? {
            let text = tokio::fs::read_to_string(&path).await.map_err(|err| {
                LaunchError::Message(format!("读不了标题探针 {}:{err}", path.display()))
            })?;
            if probe_reached_title(&text, version) {
                return path
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .ok_or_else(|| LaunchError::Message("标题探针没有文件名".to_owned()));
            }
        }
        sleep(2_000, cancellation).await?;
    }
    let message = match version {
        Some(ver) => format!(
            "{} 秒内没有看到桥插件 {ver} 到达标题画面",
            timeout.as_secs()
        ),
        None => format!("{} 秒内没有看到桥插件到达标题画面", timeout.as_secs()),
    };
    Err(LaunchError::Message(message))
}

pub async fn launch_and_wait_title(
    game: &str,
    version: &str,
    after: &str,
    cancellation: &CancellationToken,
) -> Result<Reply, LaunchError> {
    let mut status = launch_game(game, cancellation).await?;
    if status.get("state").and_then(Value::as_str) == Some("started") {
        let probe =
            wait_for_title(game, version, after, Duration::from_secs(120), cancellation).await?;
        status.insert("title".to_owned(), json!(true));
        status.insert("probe".to_owned(), json!(probe));
    }
    Ok(status)
}

async fn newest_title_probe(probe_dir: &Path, after: &str) -> Result<Option<PathBuf>, LaunchError> {
    let mut entries = match tokio::fs::read_dir(probe_dir).await {
        Ok(entries) => entries,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => {
            return Err(LaunchError::Message(format!(
                "列不了标题探针目录 {}:{err}",
                probe_dir.display()
            )));
        }
    };
    let mut names = Vec::new();
    while let Some(entry) = entries.next_entry().await.map_err(|err| {
        LaunchError::Message(format!("列标题探针目录失败 {}:{err}", probe_dir.display()))
    })? {
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with("probe-") && name.ends_with(".jsonl") && name.as_str() > after {
            names.push((name, entry.path()));
        }
    }
    names.sort_by(|left, right| left.0.cmp(&right.0));
    Ok(names.pop().map(|(_, path)| path))
}

async fn sleep(ms: u64, cancellation: &CancellationToken) -> Result<(), LaunchError> {
    if cancellation.is_cancelled() {
        return Err(LaunchError::Cancelled);
    }
    tokio::select! {
        biased;
        _ = cancellation.cancelled() => Err(LaunchError::Cancelled),
        _ = tokio::time::sleep(Duration::from_millis(ms)) => Ok(()),
    }
}

#[cfg(windows)]
fn reply<const N: usize>(entries: [(&str, Value); N]) -> Reply {
    entries
        .into_iter()
        .map(|(key, value)| (key.to_owned(), value))
        .collect()
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use tokio_util::sync::CancellationToken;

    use super::{
        LaunchDecision, installed_bridge_version_in_dir, latest_probe_name_in_dir, launch_game,
        new_steam_log_contains, probe_reached_title, steam_log_time, wait_for_title,
        wait_for_title_any_version,
    };

    fn keys(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| (*value).to_owned()).collect()
    }

    #[test]
    fn launch_refuses_another_title_and_names_every_running_title() {
        let decision = super::decide_launch("ff5", &keys(&["ff2", "ff5", "ff6"]), false)
            .expect("known game decision");
        assert_eq!(
            decision,
            LaunchDecision::Refused {
                running: keys(&["ff2", "ff5", "ff6"]),
                note: "FF2、FF6 还开着，一次只开一作，先关掉它们".to_owned(),
            }
        );
    }

    #[test]
    fn launch_reuses_requested_title_even_when_desktop_is_locked() {
        let decision =
            super::decide_launch("FF5", &keys(&["ff5"]), true).expect("known game decision");
        assert_eq!(
            decision,
            LaunchDecision::AlreadyRunning {
                game: "ff5".to_owned(),
                note: "FF5 已经开着".to_owned(),
            }
        );
    }

    #[test]
    fn launch_reports_lock_or_start_only_when_no_other_game_blocks_it() {
        assert_eq!(
            super::decide_launch("ff1", &[], true).expect("locked decision"),
            LaunchDecision::Locked
        );
        assert_eq!(
            super::decide_launch("ff1", &[], false).expect("start decision"),
            LaunchDecision::Start
        );
    }

    #[test]
    fn steam_log_checks_only_new_lines_at_or_after_the_start_second() {
        let since = steam_log_time("[2026-11-09 22:45:50] start").expect("timestamp");
        let lines = vec![
            "[2026-11-09 22:45:49] [Logged On] old".to_owned(),
            "[2026-11-09 22:45:50] [Logged On] same second".to_owned(),
        ];
        assert!(!new_steam_log_contains(&lines[..1], "[Logged On", since, 0));
        assert!(new_steam_log_contains(&lines, "[Logged On", since, 1));
        assert!(!new_steam_log_contains(&lines, "[Logged On", since, 2));
        assert!(new_steam_log_contains(&lines, "[Logged On", since, 99));
    }

    #[test]
    fn steam_log_without_timestamp_matches_but_malformed_timestamp_does_not_parse() {
        let since = steam_log_time("[2026-11-09 22:45:50] start").expect("timestamp");
        assert!(new_steam_log_contains(
            &["waiting for user response".to_owned()],
            "waiting for user response",
            since,
            0
        ));
        assert_eq!(steam_log_time("not a timestamp"), None);
        assert_eq!(steam_log_time("[2026-11-09 22:45:5x] bad"), None);
        assert_eq!(steam_log_time("[2026-02-30 22:45:50] invalid date"), None);
        assert_eq!(steam_log_time("[2026-11-09 24:45:50] invalid hour"), None);
        assert_eq!(steam_log_time("[时间-11-09 22:45:50] unicode"), None);
    }

    #[cfg(not(windows))]
    #[tokio::test]
    async fn non_windows_launch_and_title_wait_return_windows_only_errors() {
        let cancel = CancellationToken::new();
        let launch = launch_game("ff5", &cancel)
            .await
            .expect_err("non-Windows launch must fail");
        assert_eq!(launch.to_string(), "启动游戏只能在 Windows 游戏主机上用");
        let title = wait_for_title("ff5", "0.14.0", "", Duration::ZERO, &cancel)
            .await
            .expect_err("non-Windows title wait must fail");
        assert_eq!(title.to_string(), "启动游戏只能在 Windows 游戏主机上用");
        let any_title = wait_for_title_any_version("ff5", "", Duration::ZERO, &cancel)
            .await
            .expect_err("non-Windows any-version title wait must fail");
        assert_eq!(any_title.to_string(), "启动游戏只能在 Windows 游戏主机上用");
    }

    #[test]
    fn probe_reached_title_checks_optional_plugin_version_and_title_scene() {
        let sample = r#"{"type":"hello","plugin":"0.14.11"}
{"type":"sample","scene":{"name":"Title","state":null}}"#;
        assert!(probe_reached_title(sample, Some("0.14.11")));
        assert!(!probe_reached_title(sample, Some("0.14.10")));
        assert!(probe_reached_title(sample, None));

        let field_only = r#"{"type":"hello","plugin":"0.14.11"}
{"type":"sample","scene":{"name":"Field","state":"Player"}}"#;
        assert!(!probe_reached_title(field_only, Some("0.14.11")));
        assert!(!probe_reached_title(field_only, None));
    }

    #[tokio::test]
    async fn latest_probe_name_and_installed_version_read_expected_files() {
        let root =
            std::env::temp_dir().join(format!("ffpr-io-launch-helpers-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        let probe_dir = root.join("BepInEx").join("ffpr");
        let plugin_dir = root.join("BepInEx").join("plugins").join("FfprBridge");
        std::fs::create_dir_all(&probe_dir).expect("create probe dir");
        std::fs::create_dir_all(&plugin_dir).expect("create plugin dir");

        assert_eq!(
            latest_probe_name_in_dir(&probe_dir)
                .await
                .expect("empty probe dir"),
            None
        );
        assert_eq!(
            installed_bridge_version_in_dir(&root)
                .await
                .expect("missing version file"),
            None
        );

        std::fs::write(probe_dir.join("probe-20261215-010000.jsonl"), "").expect("old probe");
        std::fs::write(probe_dir.join("probe-20261216-020000.jsonl"), "").expect("new probe");
        std::fs::write(probe_dir.join("other.jsonl"), "").expect("other file");
        std::fs::write(plugin_dir.join("version.txt"), "\u{feff}0.14.11\r\n").expect("version");

        assert_eq!(
            latest_probe_name_in_dir(&probe_dir)
                .await
                .expect("latest probe"),
            Some("probe-20261216-020000.jsonl".to_owned())
        );
        assert_eq!(
            installed_bridge_version_in_dir(&root)
                .await
                .expect("installed version"),
            Some("0.14.11".to_owned())
        );

        let _ = std::fs::remove_dir_all(&root);
    }
}
