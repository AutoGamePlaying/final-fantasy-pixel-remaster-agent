//! Parity dump for `sim-replay` (`docs/rust-plan.md` §3).
//!
//! Replays a recorded fake-game `GameIO` call sequence on a fresh Rust fake game and outputs
//! each replayed step in canonical parity JSON. The recording format, parser and replay driver
//! live in `ffpr_io::recording::sim`; this module only opens the replay game and wires the CLI.

use std::io::ErrorKind;
use std::path::Path;

use anyhow::{anyhow, bail};
use ffpr_data::shared::{Env, deps_dir};
use ffpr_data::{
    FlagGraph, LoadGameDataError, LoadScriptError, ManifestError, ScriptFileError, load_flag_graph,
    load_game_data,
};
use ffpr_io::recording::sim::{
    DEFAULT_SIM_SEED, SimRecording, SimRecordingStartKind, SimReplayStep, read_sim_recording,
    replay_game_io,
};
use ffpr_io::sim::{GameState, GameStateInit, SimGameIO};
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::sim_io::{OpenSimGameOptions, open_sim_game};

fn is_missing_manifest(error: &ManifestError) -> bool {
    match error {
        ManifestError::MissingDirectory { .. } | ManifestError::MissingManifest { .. } => true,
        ManifestError::ReadDirectory { source, .. }
        | ManifestError::ReadManifest { source, .. } => source.kind() == ErrorKind::NotFound,
        _ => false,
    }
}

fn is_missing_game_data(error: &LoadGameDataError) -> bool {
    match error {
        LoadGameDataError::MissingGameData { .. } | LoadGameDataError::MissingMapsDir { .. } => {
            true
        }
        LoadGameDataError::ReadGameData { source, .. }
        | LoadGameDataError::ReadMapsDir { source, .. } => source.kind() == ErrorKind::NotFound,
        LoadGameDataError::Manifest(error) => is_missing_manifest(error),
        _ => false,
    }
}

fn is_missing_script_error(error: &LoadScriptError) -> bool {
    match error {
        LoadScriptError::ReadScriptNames { source, .. } => source.kind() == ErrorKind::NotFound,
        LoadScriptError::Manifest(error) => is_missing_manifest(error),
        LoadScriptError::GameData(error) => is_missing_game_data(error),
        LoadScriptError::ScriptFiles(error) => match error {
            ScriptFileError::Manifest(error) => is_missing_manifest(error),
            ScriptFileError::ReadDirectory { source, .. }
            | ScriptFileError::ReadFile { source, .. } => source.kind() == ErrorKind::NotFound,
            _ => false,
        },
        _ => false,
    }
}

async fn open_replay_game(
    recording: &SimRecording,
    env: &Env,
    signal: &CancellationToken,
) -> anyhow::Result<SimGameIO> {
    let opening = &recording.opening;
    if opening.seed != DEFAULT_SIM_SEED as i64 {
        bail!(
            "当前 openSimGame 只支持默认种子 {DEFAULT_SIM_SEED}，录像种子是 {}",
            opening.seed
        );
    }
    let data_env = env.clone();
    let data_game = opening.game.clone();
    let data = tokio::task::spawn_blocking(move || load_game_data(&data_game, &data_env))
        .await
        .map_err(|error| anyhow!("装载游戏数据任务失败：{error}"))?
        .map_err(|error| anyhow!(error.to_string()))?;
    let graph_env = env.clone();
    let graph_game = opening.game.clone();
    let loaded_graph: Option<FlagGraph> =
        match tokio::task::spawn_blocking(move || load_flag_graph(&graph_game, &graph_env))
            .await
            .map_err(|error| anyhow!("装载旗标图任务失败：{error}"))?
        {
            Ok(graph) => Some(graph),
            Err(error) if is_missing_script_error(&error) => None,
            Err(error) => return Err(anyhow!(error.to_string())),
        };
    if opening.with_flag_graph && loaded_graph.is_none() {
        bail!("录像带旗标图，但当前假游戏读不到旗标图，无法重放");
    }
    let graph = if opening.with_flag_graph {
        loaded_graph
    } else {
        None
    };
    let snapshot = if opening.start.kind == SimRecordingStartKind::Snapshot {
        let path = deps_dir(env).join(&opening.start.path);
        Some(load_chapter_snapshot(&path, &opening.game).await?)
    } else {
        None
    };
    let opened = open_sim_game(OpenSimGameOptions {
        game: opening.game.clone(),
        data,
        graph,
        signal: Some(signal.clone()),
        state: snapshot.map(|snapshot| snapshot.state),
        start: None,
        encounters: opening.encounters.map(|value| value as f64),
        milliseconds_per_cell: Some(opening.milliseconds_per_cell),
        seed: None,
        env: Some(env.clone()),
    })
    .await?;
    Ok(opened.io)
}

/// Chapter-end snapshot read from an explicit path (TS `LoadedChapterSnapshot`).
pub struct LoadedChapterSnapshot {
    pub state: GameState,
    pub chapter: i64,
}

/// Loads the same chapter-end file shape as the pre-run, but from an explicit path, mirroring
/// `loadChapterSnapshot` in `src/host/cli/parity/sim-recording.ts`.
pub async fn load_chapter_snapshot(
    path: &Path,
    game: &str,
) -> anyhow::Result<LoadedChapterSnapshot> {
    let shown = path.display();
    let body = tokio::fs::read_to_string(path)
        .await
        .map_err(|error| anyhow!("读不了章节终局快照 {shown}：{error}"))?;
    let value: Value = serde_json::from_str(&body)
        .map_err(|error| anyhow!("读不了章节终局快照 {shown}：{error}"))?;
    let Some(record) = value.as_object() else {
        bail!("章节终局快照 {shown} 的版本或作品不对");
    };
    if record.get("version").and_then(Value::as_f64) != Some(1.0)
        || record.get("game").and_then(Value::as_str) != Some(game)
    {
        bail!("章节终局快照 {shown} 的版本或作品不对");
    }
    let label = format!("章节终局快照 {shown} 的 chapter");
    let chapter = match record.get("chapter").and_then(Value::as_f64) {
        Some(number) if number.is_finite() => number,
        _ => bail!("{label} 不是有限数值"),
    };
    if chapter.fract() != 0.0 {
        bail!("{label} 不是整数");
    }
    let state = record.get("state").filter(|state| state.is_object());
    let has_position = state
        .and_then(|state| state.get("position"))
        .is_some_and(Value::is_object);
    let (Some(state), true) = (state, chapter > 0.0 && has_position) else {
        bail!("章节终局快照 {shown} 的章号或 state 不对");
    };
    let init: GameStateInit = serde_json::from_value(state.clone())
        .map_err(|error| anyhow!("章节终局快照 {shown} 用不了：{error}"))?;
    let state =
        GameState::new(init).map_err(|error| anyhow!("章节终局快照 {shown} 用不了：{error}"))?;
    Ok(LoadedChapterSnapshot {
        state,
        // Checked finite, integral and positive above.
        chapter: chapter as i64,
    })
}

/// Replays a recorded fake-game sequence and returns the steps whose replies matched.
pub async fn replay_sim_recording(path: &Path) -> anyhow::Result<Vec<SimReplayStep>> {
    let signal = CancellationToken::new();
    let recording = read_sim_recording(path, &signal)
        .await
        .map_err(|error| anyhow!(error.to_string()))?;
    let env = Env::process();
    let io = open_replay_game(&recording, &env, &signal).await?;
    replay_game_io(&io, &recording.calls, &signal)
        .await
        .map_err(|error| anyhow!(error.to_string()))
}

/// Replays one recording and formats the result as canonical parity JSON.
pub async fn parity_dump_sim_replay(path: &Path) -> anyhow::Result<String> {
    let steps = replay_sim_recording(path).await?;
    Ok(ffpr_data::parity::to_canonical_json(&steps)?)
}

#[cfg(test)]
mod tests {
    use ffpr_data::shared::Env;
    use ffpr_io::recording::sim::{
        SimRecording, SimRecordingOpening, SimRecordingStart, SimRecordingStartKind,
    };

    use super::{load_chapter_snapshot, open_replay_game};

    fn opening(kind: SimRecordingStartKind, seed: i64) -> SimRecordingOpening {
        SimRecordingOpening {
            game: "ff1".to_owned(),
            start: SimRecordingStart {
                kind,
                path: "run/chapter-1-end-ff1.json".to_owned(),
            },
            milliseconds_per_cell: 20.0,
            encounters: None,
            seed,
            with_flag_graph: true,
        }
    }

    #[tokio::test]
    async fn rejects_non_default_seeds_with_the_typescript_message() {
        let recording = SimRecording {
            version: 1,
            opening: opening(SimRecordingStartKind::NewGame, 2),
            calls: Vec::new(),
        };
        let error = open_replay_game(&recording, &Env::empty(), &Default::default())
            .await
            .err()
            .expect("seed rejected");
        assert!(error.to_string().contains("只支持默认种子 1，录像种子是 2"));
    }

    #[tokio::test]
    async fn chapter_snapshots_are_checked_like_typescript() {
        let dir = std::env::temp_dir().join(format!("ffpr-snapshot-test-{}", std::process::id()));
        tokio::fs::create_dir_all(&dir).await.expect("temp dir");
        let write = |name: &str, body: &str| {
            let path = dir.join(name);
            std::fs::write(&path, body).expect("write snapshot");
            path
        };
        let wrong_game = write(
            "game.json",
            r#"{"version":1,"game":"ff4","chapter":1,"state":{}}"#,
        );
        let error = load_chapter_snapshot(&wrong_game, "ff5")
            .await
            .err()
            .expect("rejected");
        assert!(error.to_string().ends_with("的版本或作品不对"), "{error}");
        let half = write(
            "half.json",
            r#"{"version":1,"game":"ff5","chapter":1.5,"state":{}}"#,
        );
        let error = load_chapter_snapshot(&half, "ff5")
            .await
            .err()
            .expect("rejected");
        assert!(
            error.to_string().ends_with("的 chapter 不是整数"),
            "{error}"
        );
        let no_position = write(
            "pos.json",
            r#"{"version":1,"game":"ff5","chapter":2,"state":{}}"#,
        );
        let error = load_chapter_snapshot(&no_position, "ff5")
            .await
            .err()
            .expect("rejected");
        assert!(
            error.to_string().ends_with("的章号或 state 不对"),
            "{error}"
        );
        let missing = dir.join("missing.json");
        let error = load_chapter_snapshot(&missing, "ff5")
            .await
            .err()
            .expect("rejected");
        assert!(
            error.to_string().starts_with("读不了章节终局快照"),
            "{error}"
        );
        tokio::fs::remove_dir_all(&dir)
            .await
            .expect("clean temp dir");
    }
}
