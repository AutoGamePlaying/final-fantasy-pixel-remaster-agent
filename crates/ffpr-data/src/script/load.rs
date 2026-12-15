//! Offline loader for the event flag graph, script map edges, and NPC door openers
//! (`docs/migration-plan.md` §6, `docs/rust-plan.md` §2).
//!
//! Corresponds to `src/data/script/load.ts`. Maps come from the public `query` export so this
//! module never re-reads `files/maps`; `script.csv` and the unpacked script files stay script
//! data.

use std::fs;
use std::io;
use std::path::Path;

use indexmap::IndexMap;
use thiserror::Error;

use crate::export::{GameMapFile, ManifestError, parse_script_names, verify_game_export};
use crate::query::{LoadGameDataError, load_game_data};
use crate::shared::Env;

use super::files::{ScriptFileError, load_scripts};
use super::graph::{FlagGraph, build_flag_graph};
use super::ir::ScriptParseError;
use super::map_edges::{ScriptMapEdges, script_map_edges};
use super::npc_doors::{NpcDoorError, NpcDoorOpener, load_npc_door_openers_for_maps};

/// Errors returned while loading the offline event flag graph, script map edges, or NPC door
/// openers.
#[derive(Debug, Error)]
pub enum LoadScriptError {
    #[error(transparent)]
    Manifest(#[from] ManifestError),
    #[error(transparent)]
    GameData(#[from] LoadGameDataError),
    #[error(transparent)]
    ScriptFiles(#[from] ScriptFileError),
    #[error(transparent)]
    ScriptParse(#[from] ScriptParseError),
    #[error(transparent)]
    NpcDoors(#[from] NpcDoorError),
    #[error("读取脚本主数据 {path} 失败：{source}")]
    ReadScriptNames {
        path: String,
        #[source]
        source: io::Error,
    },
}

/// Loads one title's verified export, offline game data, `script.csv`, and all scripts, returning
/// the complete event [`FlagGraph`].
pub fn load_flag_graph(game: &str, env: &Env) -> Result<FlagGraph, LoadScriptError> {
    let verified = verify_game_export(game, env)?;
    let script_csv_path = Path::new(&verified.directory)
        .join("Data")
        .join("Master")
        .join("script.csv");
    let data = load_game_data(game, env)?;
    let script_names = read_script_names(&script_csv_path)?;
    let scripts = load_scripts(game, env)?;
    Ok(build_flag_graph(&data.maps, &scripts, &script_names)?)
}

/// Flag graph plus exported maps, resolved into script-driven `ChangeMap` edges.
pub fn load_script_map_edges(game: &str, env: &Env) -> Result<ScriptMapEdges, LoadScriptError> {
    let graph = load_flag_graph(game, env)?;
    let data = load_game_data(game, env)?;
    Ok(script_map_edges(&graph, &data.maps))
}

/// Loads NPC-scripted door openers for one title without modifying exported knowledge files.
pub fn load_npc_door_openers(game: &str, env: &Env) -> Result<Vec<NpcDoorOpener>, LoadScriptError> {
    let data = load_game_data(game, env)?;
    let verified = verify_game_export(game, env)?;
    let maps: Vec<GameMapFile> = data.maps.iter().map(|map| map.file.clone()).collect();
    Ok(load_npc_door_openers_for_maps(&maps, &verified.directory)?)
}

fn read_script_names(path: &Path) -> Result<IndexMap<i64, String>, LoadScriptError> {
    let csv = fs::read_to_string(path).map_err(|source| LoadScriptError::ReadScriptNames {
        path: path.to_string_lossy().into_owned(),
        source,
    })?;
    Ok(parse_script_names(&csv))
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};

    use serde_json::{Value, json};

    use crate::export::has_verified_game_export;
    use crate::query::load_game_data;
    use crate::script::files::load_scripts;
    use crate::script::vehicle_mounts::load_vehicle_mount_events;
    use crate::shared::{Env, deps_dir};

    use super::{load_flag_graph, load_npc_door_openers, load_script_map_edges};

    static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new(label: &str) -> Self {
            let id = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "ffpr-script-load-{label}-{}-{id}",
                std::process::id()
            ));
            fs::create_dir_all(&path).expect("create temp dir");
            Self { path }
        }

        fn path(&self) -> &Path {
            &self.path
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn fixture_query_root() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("test")
            .join("fixtures")
            .join("data")
            .join("query")
    }

    fn copy_dir_recursive(src: &Path, dst: &Path) {
        fs::create_dir_all(dst).expect("create dst dir");
        for entry in fs::read_dir(src).expect("read src dir") {
            let entry = entry.expect("dir entry");
            let file_type = entry.file_type().expect("file type");
            let target = dst.join(entry.file_name());
            if file_type.is_dir() {
                copy_dir_recursive(&entry.path(), &target);
            } else {
                fs::copy(entry.path(), target).expect("copy file");
            }
        }
    }

    fn write_manifest(export_dir: &Path, game: &str, status: &str) {
        fs::create_dir_all(export_dir).expect("create export dir");
        let manifest: Value = json!({
            "tool": "ffpr-export",
            "toolVersion": "0.1.0-test",
            "command": "export",
            "status": status,
            "game": { "id": game },
            "steamBuildId": "12345678",
            "failures": [],
        });
        fs::write(
            export_dir.join("manifest.json"),
            format!(
                "{}\n",
                serde_json::to_string_pretty(&manifest).expect("format manifest")
            ),
        )
        .expect("write manifest");
    }

    /// Ported from `test/data/export/manifest.test.ts` ("读取原始文件的入口都会先经过导出核对，不会绕开").
    #[test]
    fn raw_export_loaders_all_verify_manifest_before_reading() {
        let broken_root = TempDir::new("broken-manifest");
        write_manifest(
            &broken_root.path().join("ff1").join("export"),
            "ff1",
            "failed",
        );
        let deps_root = fixture_query_root().to_string_lossy().into_owned();
        let broken_export = broken_root.path().to_string_lossy().into_owned();
        let broken_env = Env::from_pairs([
            ("FFPR_DEPS", deps_root.as_str()),
            ("FFPR_GAME_EXPORT", broken_export.as_str()),
        ]);

        for (label, err) in [
            (
                "load_scripts",
                load_scripts("ff1", &broken_env)
                    .expect_err("load_scripts must fail")
                    .to_string(),
            ),
            (
                "load_game_data",
                load_game_data("ff1", &broken_env)
                    .expect_err("load_game_data must fail")
                    .to_string(),
            ),
            (
                "load_flag_graph",
                load_flag_graph("ff1", &broken_env)
                    .expect_err("load_flag_graph must fail")
                    .to_string(),
            ),
            (
                "load_script_map_edges",
                load_script_map_edges("ff1", &broken_env)
                    .expect_err("load_script_map_edges must fail")
                    .to_string(),
            ),
            (
                "load_npc_door_openers",
                load_npc_door_openers("ff1", &broken_env)
                    .expect_err("load_npc_door_openers must fail")
                    .to_string(),
            ),
            (
                "load_vehicle_mount_events",
                load_vehicle_mount_events("ff1", &broken_env)
                    .expect_err("load_vehicle_mount_events must fail")
                    .to_string(),
            ),
        ] {
            assert!(
                err.contains("status") && err.contains("completed"),
                "{label} error did not mention status/completed: {err}"
            );
        }
    }

    #[test]
    fn load_flag_graph_reports_chinese_error_when_script_csv_is_missing() {
        let temp = TempDir::new("missing-script-csv");
        copy_dir_recursive(&fixture_query_root(), temp.path());
        let env_root = temp.path().to_string_lossy().into_owned();
        let env = Env::from_pairs([
            ("FFPR_DEPS", env_root.as_str()),
            ("FFPR_GAME_EXPORT", env_root.as_str()),
        ]);
        let err = load_flag_graph("ff1", &env)
            .expect_err("missing script.csv must error")
            .to_string();
        assert!(err.contains("读取脚本主数据"), "{err}");
        assert!(err.contains("script.csv"), "{err}");
    }

    #[test]
    fn load_flag_graph_and_script_map_edges_and_npc_door_openers_succeed_on_fixture() {
        let temp = TempDir::new("full-fixture");
        copy_dir_recursive(&fixture_query_root(), temp.path());
        let export_dir = temp.path().join("ff1").join("export");
        fs::write(
            export_dir.join("Data").join("Master").join("script.csv"),
            "id,script_name\n1,sc_fixture_jump\n",
        )
        .expect("write script.csv");
        let map_dir = export_dir
            .join("Res")
            .join("Map")
            .join("Map_TestTown")
            .join("Map_TestTown");
        fs::create_dir_all(&map_dir).expect("create script map dir");
        let script_json = json!({
            "Name": "sc_fixture_jump",
            "Segments": [{ "Label": "Main", "EntryPoint": 0, "Count": 2 }],
            "Mnemonics": [
                { "mnemonic": "ChangeMap", "type": 1, "operands": { "iValues": [2, 5], "rValues": [], "sValues": [] } },
                { "mnemonic": "Exit", "type": 1, "operands": { "iValues": [], "rValues": [], "sValues": [] } }
            ]
        });
        fs::write(
            map_dir.join("sc_fixture_jump.json"),
            serde_json::to_string(&script_json).expect("serialize script"),
        )
        .expect("write script file");

        let env_root = temp.path().to_string_lossy().into_owned();
        let env = Env::from_pairs([
            ("FFPR_DEPS", env_root.as_str()),
            ("FFPR_GAME_EXPORT", env_root.as_str()),
        ]);

        let graph = load_flag_graph("ff1", &env).expect("load_flag_graph succeeds");
        assert_eq!(graph.bindings.len(), 3);
        let edges = load_script_map_edges("ff1", &env).expect("load_script_map_edges succeeds");
        assert!(edges.candidate_count >= 1);
        let openers = load_npc_door_openers("ff1", &env).expect("load_npc_door_openers succeeds");
        assert!(openers.is_empty());
    }

    /// Real FF5 smoke check for `load_npc_door_openers` mirroring `test/data/script/npc-doors.test.ts`.
    #[test]
    fn real_ff5_load_npc_door_openers_finds_map_31_counters() {
        let env = Env::process();
        let has_knowledge = deps_dir(&env)
            .join("knowledge")
            .join("ff5")
            .join("files")
            .join("summary.json")
            .exists();
        if !has_knowledge || !has_verified_game_export("ff5", &env) {
            eprintln!(
                "skipping real FF5 load_npc_door_openers test: missing knowledge/ff5 or verified FF5 export"
            );
            return;
        }
        let openers = load_npc_door_openers("ff5", &env).expect("load_npc_door_openers succeeds");
        let map31: Vec<_> = openers
            .into_iter()
            .filter(|item| item.map_id == 31)
            .collect();
        assert_eq!(map31.len(), 2);
    }
}
