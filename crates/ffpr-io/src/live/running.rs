//! Detecting which of the six Final Fantasy Pixel Remaster titles are currently running on the
//! local Windows game host (`docs/rust-plan.md` §1 & R5).
//!
//! Corresponds to `src/io/live/running.ts`, replacing remote PowerShell-over-SSH probing with
//! direct local process discovery through `agp_platform::process::find_processes`.

use agp_platform::process::{PlatformError, ProcessInfo, find_processes};
use ffpr_data::shared::{UnknownGame, by_key};
use thiserror::Error;

/// Mapping from game key to Windows executable filename in `ff1`..`ff6` order.
///
/// Matches the Steam titles in `ffpr_data::shared::GAMES` (`src/shared/games.ts`),
/// `bridge/loader/Loader.cs`, and `machine/bridge-gui.ps1`.
pub const GAME_EXES: [(&str, &str); 6] = [
    ("ff1", "FINAL FANTASY.exe"),
    ("ff2", "FINAL FANTASY II.exe"),
    ("ff3", "FINAL FANTASY III.exe"),
    ("ff4", "FINAL FANTASY IV.exe"),
    ("ff5", "FINAL FANTASY V.exe"),
    ("ff6", "FINAL FANTASY VI.exe"),
];

/// Errors produced when inspecting running FFPR processes on the local machine.
#[derive(Debug, Error)]
pub enum RunningError {
    /// Returned on non-Windows hosts where local Windows process inspection is unavailable.
    #[error("查运行中的游戏只能在 Windows 游戏主机上用")]
    UnsupportedPlatform,

    /// Returned when `agp-platform` fails to inspect Windows processes.
    #[error("读不了游戏主机上开着的作品:{source}")]
    Platform {
        #[source]
        source: PlatformError,
    },
}

/// Returns the Windows executable name for a game key (case-insensitive, e.g. `"ff5"` ->
/// `"FINAL FANTASY V.exe"`).
pub fn game_exe_name(game: &str) -> Result<&'static str, UnknownGame> {
    for (key, exe) in GAME_EXES {
        if key.eq_ignore_ascii_case(game) {
            return Ok(exe);
        }
    }
    // Delegate unknown keys to `ffpr_data::shared::by_key` for the exact Chinese error text.
    match by_key(game) {
        Err(err) => Err(err),
        Ok(info) => Ok(match info.key {
            "ff1" => "FINAL FANTASY.exe",
            "ff2" => "FINAL FANTASY II.exe",
            "ff3" => "FINAL FANTASY III.exe",
            "ff4" => "FINAL FANTASY IV.exe",
            "ff5" => "FINAL FANTASY V.exe",
            _ => "FINAL FANTASY VI.exe",
        }),
    }
}

/// Returns the running game keys in `ff1`..`ff6` order by querying local Windows processes via
/// `agp_platform::process::find_processes`.
///
/// On non-Windows platforms this returns [`RunningError::UnsupportedPlatform`].
pub fn running_games() -> Result<Vec<String>, RunningError> {
    running_games_with(find_processes)
}

fn running_games_with<F>(mut finder: F) -> Result<Vec<String>, RunningError>
where
    F: FnMut(&str) -> agp_platform::process::Result<Vec<ProcessInfo>>,
{
    let mut running = Vec::new();
    for (key, exe) in GAME_EXES {
        let processes = finder(exe).map_err(|err| match err {
            PlatformError::Unsupported => RunningError::UnsupportedPlatform,
            other => RunningError::Platform { source: other },
        })?;
        if !processes.is_empty() {
            running.push(key.to_owned());
        }
    }
    Ok(running)
}

#[cfg(test)]
mod tests {
    use agp_platform::process::{PlatformError, ProcessInfo, exe_name_matches};
    use ffpr_data::shared::GAMES;

    use super::{GAME_EXES, RunningError, game_exe_name, running_games_with};

    fn fake_proc(pid: u32, exe_name: &str) -> ProcessInfo {
        ProcessInfo {
            pid,
            exe_name: exe_name.to_owned(),
            path: None,
        }
    }

    #[test]
    fn game_exe_table_matches_games_registry_in_order() {
        assert_eq!(GAME_EXES.len(), GAMES.len());
        for ((key, exe), game) in GAME_EXES.iter().zip(GAMES.iter()) {
            assert_eq!(*key, game.key);
            assert_eq!(*exe, format!("{}.exe", game.title));
            assert_eq!(game_exe_name(game.key), Ok(*exe));
            assert_eq!(game_exe_name(&game.key.to_uppercase()), Ok(*exe));
        }

        let err = game_exe_name("ff7").expect_err("unknown game must fail");
        assert_eq!(
            err.to_string(),
            "未知的作品 'ff7',可选:ff1, ff2, ff3, ff4, ff5, ff6"
        );
    }

    #[test]
    fn running_games_keeps_ff1_to_ff6_order_and_ignores_unrelated_processes() {
        let active = [
            fake_proc(101, "FINAL FANTASY V.exe"),
            fake_proc(102, "unrelated.exe"),
            fake_proc(103, "final fantasy iii.EXE"),
            fake_proc(104, "FINAL FANTASY.exe"),
            fake_proc(105, "FINAL FANTASY V.exe"),
        ];
        let found = running_games_with(|exe| {
            Ok(active
                .iter()
                .filter(|proc_info| exe_name_matches(&proc_info.exe_name, exe))
                .cloned()
                .collect())
        })
        .expect("process lookup should succeed");
        assert_eq!(found, vec!["ff1", "ff3", "ff5"]);
    }

    #[test]
    fn running_games_does_not_confuse_ff1_with_ff5() {
        let active = [fake_proc(201, "FINAL FANTASY V.exe")];
        let found = running_games_with(|exe| {
            Ok(active
                .iter()
                .filter(|proc_info| exe_name_matches(&proc_info.exe_name, exe))
                .cloned()
                .collect())
        })
        .expect("process lookup should succeed");
        assert_eq!(found, vec!["ff5"]);
    }

    #[test]
    fn empty_process_list_means_nothing_is_open() {
        let found = running_games_with(|_| Ok(Vec::new())).expect("empty result");
        assert!(found.is_empty());
    }

    #[test]
    fn platform_errors_map_to_chinese_running_errors() {
        let unsupported = running_games_with(|_| Err(PlatformError::Unsupported))
            .expect_err("unsupported platform must fail");
        assert!(matches!(unsupported, RunningError::UnsupportedPlatform));
        assert!(
            unsupported
                .to_string()
                .contains("只能在 Windows 游戏主机上用"),
            "got: {unsupported}"
        );

        let win32_err = running_games_with(|_| {
            Err(PlatformError::Win32 {
                step: "创建进程快照",
                code: 5,
                message: "Access is denied".to_owned(),
            })
        })
        .expect_err("win32 failure must propagate");
        assert!(matches!(win32_err, RunningError::Platform { .. }));
        assert!(
            win32_err
                .to_string()
                .starts_with("读不了游戏主机上开着的作品:"),
            "got: {win32_err}"
        );
    }

    #[cfg(not(windows))]
    #[test]
    fn non_windows_running_games_returns_clear_windows_only_error() {
        let err = super::running_games().expect_err("non-Windows must reject running_games");
        assert!(matches!(err, RunningError::UnsupportedPlatform));
        assert!(
            err.to_string().contains("只能在 Windows 游戏主机上用"),
            "got: {err}"
        );
    }
}
