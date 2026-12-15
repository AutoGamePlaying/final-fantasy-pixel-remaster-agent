//! Verification of the `ffpr-export` raw game directory before reading any game file
//! (`docs/migration-plan.md` §3 L1 data layer, `docs/rust-plan.md` §2).
//!
//! Corresponds to `src/data/export/manifest.ts`. Reads `<game_files_dir>/manifest.json`, narrows
//! from [`serde_json::Value`], and caches successful verifications once per game and resolved
//! export directory in the current process.

use std::collections::HashMap;
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::sync::{Mutex, OnceLock};

use serde::{Deserialize, Serialize};
use serde_json::Value;
use thiserror::Error;

use crate::shared::{Env, game_files_dir, text};

use super::csv::is_js_whitespace;

const EXPECTED_TOOL: &str = "ffpr-export";
const EXPECTED_COMMAND: &str = "export";
const EXPECTED_STATUS: &str = "completed";
const REMEDY: &str = "请用导出工具 ffpr-export build-db --keep-json 生成导出，或设置环境变量 FFPR_GAME_EXPORT 指向已有的导出根目录。";

/// Verified metadata parsed from `<game_files_dir>/manifest.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VerifiedGameExport {
    pub game: String,
    pub directory: String,
    pub manifest_path: String,
    pub tool: String,
    pub tool_version: Option<String>,
    pub command: String,
    pub status: String,
    pub steam_build_id: Option<String>,
}

/// Errors returned when reading or validating `<game_files_dir>/manifest.json`.
///
/// Chinese error messages match `src/data/export/manifest.ts` verbatim.
#[derive(Debug, Error)]
pub enum ManifestError {
    #[error("{game} 的游戏导出清单核对未通过（期望目录 {directory}）：{detail}。{REMEDY}")]
    InvalidManifest {
        game: String,
        directory: String,
        detail: String,
    },
    #[error("{game} 的游戏原始文件导出目录不存在：{directory}。{REMEDY}")]
    MissingDirectory {
        game: String,
        directory: String,
        #[source]
        source: io::Error,
    },
    #[error("读不了 {game} 的游戏原始文件导出目录 {directory}：{source}。{REMEDY}")]
    ReadDirectory {
        game: String,
        directory: String,
        #[source]
        source: io::Error,
    },
    #[error("{game} 的游戏原始文件导出路径不是目录：{directory}。{REMEDY}")]
    NotADirectory { game: String, directory: String },
    #[error(
        "{game} 的游戏原始文件导出目录 {directory} 缺少 manifest.json（期望 {manifest_path}）。{REMEDY}"
    )]
    MissingManifest {
        game: String,
        directory: String,
        manifest_path: String,
        #[source]
        source: io::Error,
    },
    #[error("读不了 {game} 的导出清单 {manifest_path}（期望目录 {directory}）：{source}。{REMEDY}")]
    ReadManifest {
        game: String,
        directory: String,
        manifest_path: String,
        #[source]
        source: io::Error,
    },
    #[error(
        "解析不了 {game} 的导出清单 {manifest_path}（期望目录 {directory}）：{source}。{REMEDY}"
    )]
    ParseManifest {
        game: String,
        directory: String,
        manifest_path: String,
        #[source]
        source: serde_json::Error,
    },
}

fn non_empty_text(value: Option<&Value>) -> Option<String> {
    let trimmed = value.and_then(text)?.trim_matches(is_js_whitespace);
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

fn format_actual(value: Option<&Value>) -> String {
    match value {
        None => "缺失".to_owned(),
        Some(actual) => serde_json::to_string(actual).unwrap_or_else(|_| "null".to_owned()),
    }
}

fn invalid_manifest(game: &str, directory: &str, detail: impl Into<String>) -> ManifestError {
    ManifestError::InvalidManifest {
        game: game.to_owned(),
        directory: directory.to_owned(),
        detail: detail.into(),
    }
}

/// Narrows and validates a parsed `manifest.json` value against the requested title.
pub fn parse_game_export_manifest(
    value: &Value,
    game: &str,
    directory: &str,
) -> Result<VerifiedGameExport, ManifestError> {
    let Some(obj) = value.as_object() else {
        return Err(invalid_manifest(
            game,
            directory,
            "manifest.json 顶层必须是 JSON 对象",
        ));
    };

    let tool_value = obj.get("tool");
    let Some(tool) = tool_value.and_then(text).filter(|&s| s == EXPECTED_TOOL) else {
        return Err(invalid_manifest(
            game,
            directory,
            format!(
                "manifest.json 的 tool 应为 \"{EXPECTED_TOOL}\"，实际为 {}",
                format_actual(tool_value)
            ),
        ));
    };

    let command_value = obj.get("command");
    let Some(command) = command_value
        .and_then(text)
        .filter(|&s| s == EXPECTED_COMMAND)
    else {
        return Err(invalid_manifest(
            game,
            directory,
            format!(
                "manifest.json 的 command 应为 \"{EXPECTED_COMMAND}\"，实际为 {}",
                format_actual(command_value)
            ),
        ));
    };

    let status_value = obj.get("status");
    let Some(status) = status_value
        .and_then(text)
        .filter(|&s| s == EXPECTED_STATUS)
    else {
        return Err(invalid_manifest(
            game,
            directory,
            format!(
                "manifest.json 的 status 应为 \"{EXPECTED_STATUS}\"，实际为 {}",
                format_actual(status_value)
            ),
        ));
    };

    let game_value = obj.get("game");
    let Some(game_obj) = game_value.and_then(Value::as_object) else {
        return Err(invalid_manifest(
            game,
            directory,
            format!(
                "manifest.json 的 game 应为对象，实际为 {}",
                format_actual(game_value)
            ),
        ));
    };

    let game_id_value = game_obj.get("id");
    if game_id_value.and_then(text) != Some(game) {
        return Err(invalid_manifest(
            game,
            directory,
            format!(
                "manifest.json 的 game.id 应为 \"{game}\"，实际为 {}",
                format_actual(game_id_value)
            ),
        ));
    }

    let failures_value = obj.get("failures");
    let Some(failures) = failures_value.and_then(Value::as_array) else {
        return Err(invalid_manifest(
            game,
            directory,
            format!(
                "manifest.json 的 failures 应为空数组，实际为 {}",
                format_actual(failures_value)
            ),
        ));
    };
    if !failures.is_empty() {
        return Err(invalid_manifest(
            game,
            directory,
            format!(
                "manifest.json 的 failures 非空（共 {} 项失败）",
                failures.len()
            ),
        ));
    }

    let manifest_path = Path::new(directory)
        .join("manifest.json")
        .to_string_lossy()
        .into_owned();
    Ok(VerifiedGameExport {
        game: game.to_owned(),
        directory: directory.to_owned(),
        manifest_path,
        tool: tool.to_owned(),
        tool_version: non_empty_text(obj.get("toolVersion")),
        command: command.to_owned(),
        status: status.to_owned(),
        steam_build_id: non_empty_text(obj.get("steamBuildId")),
    })
}

fn verify_uncached(game: &str, directory: &Path) -> Result<VerifiedGameExport, ManifestError> {
    let dir_str = directory.to_string_lossy().into_owned();
    let dir_info = match fs::metadata(directory) {
        Ok(info) => info,
        Err(source) if source.kind() == io::ErrorKind::NotFound => {
            return Err(ManifestError::MissingDirectory {
                game: game.to_owned(),
                directory: dir_str,
                source,
            });
        }
        Err(source) => {
            return Err(ManifestError::ReadDirectory {
                game: game.to_owned(),
                directory: dir_str,
                source,
            });
        }
    };
    if !dir_info.is_dir() {
        return Err(ManifestError::NotADirectory {
            game: game.to_owned(),
            directory: dir_str,
        });
    }

    let manifest_path = directory.join("manifest.json");
    let manifest_path_str = manifest_path.to_string_lossy().into_owned();
    let body = match fs::read_to_string(&manifest_path) {
        Ok(content) => content,
        Err(source) if source.kind() == io::ErrorKind::NotFound => {
            return Err(ManifestError::MissingManifest {
                game: game.to_owned(),
                directory: dir_str,
                manifest_path: manifest_path_str,
                source,
            });
        }
        Err(source) => {
            return Err(ManifestError::ReadManifest {
                game: game.to_owned(),
                directory: dir_str,
                manifest_path: manifest_path_str,
                source,
            });
        }
    };

    let parsed: Value =
        serde_json::from_str(&body).map_err(|source| ManifestError::ParseManifest {
            game: game.to_owned(),
            directory: dir_str.clone(),
            manifest_path: manifest_path_str,
            source,
        })?;
    parse_game_export_manifest(&parsed, game, &dir_str)
}

/// Lexically resolves `path` against the current working directory without requiring the path to
/// exist, matching Node's `path.resolve(directory)` for per-process cache keys.
fn resolve_path(path: &Path) -> PathBuf {
    let base = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(path)
    };
    let mut normalized = PathBuf::new();
    for component in base.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                normalized.pop();
            }
            other => normalized.push(other.as_os_str()),
        }
    }
    normalized
}

fn verified_exports_cache() -> &'static Mutex<HashMap<String, VerifiedGameExport>> {
    static VERIFIED_EXPORTS: OnceLock<Mutex<HashMap<String, VerifiedGameExport>>> = OnceLock::new();
    VERIFIED_EXPORTS.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Verifies `<game_files_dir>/manifest.json` once per process for a title and resolved export
/// directory, returning the verified metadata. Failed checks are never cached.
pub fn verify_game_export(game: &str, env: &Env) -> Result<VerifiedGameExport, ManifestError> {
    let directory = game_files_dir(game, env);
    let cache_key = format!("{game}\0{}", resolve_path(&directory).to_string_lossy());
    {
        let cache = verified_exports_cache()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(verified) = cache.get(&cache_key) {
            return Ok(verified.clone());
        }
    }
    let verified = verify_uncached(game, &directory)?;
    {
        let mut cache = verified_exports_cache()
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        cache.insert(cache_key, verified.clone());
    }
    Ok(verified)
}

/// Checks whether a title has a verified `ffpr-export` directory without returning an error.
pub fn has_verified_game_export(game: &str, env: &Env) -> bool {
    verify_game_export(game, env).is_ok()
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};

    use serde_json::{Map, Value, json};

    use super::{
        VerifiedGameExport, has_verified_game_export, parse_game_export_manifest,
        verify_game_export,
    };
    use crate::shared::Env;

    static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

    struct TempExportRoot {
        path: PathBuf,
    }

    impl TempExportRoot {
        fn new(label: &str) -> Self {
            let id = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir()
                .join(format!("ffpr-manifest-{label}-{}-{id}", std::process::id()));
            fs::create_dir_all(&path).expect("create temp export root");
            Self { path }
        }

        fn path(&self) -> &Path {
            &self.path
        }

        fn env(&self) -> Env {
            Env::from_pairs([("FFPR_GAME_EXPORT", self.path.to_string_lossy().into_owned())])
        }

        fn create_game_dir(&self, game: &str) -> PathBuf {
            let dir = self.path.join(game).join("export");
            fs::create_dir_all(&dir).expect("create game export dir");
            dir
        }

        fn write_manifest(&self, game: &str, manifest: &Value) -> PathBuf {
            let dir = self.create_game_dir(game);
            let path = dir.join("manifest.json");
            let body = format!(
                "{}\n",
                serde_json::to_string_pretty(manifest).expect("format manifest JSON")
            );
            fs::write(&path, body).expect("write manifest.json");
            path
        }
    }

    impl Drop for TempExportRoot {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn valid_manifest(game: &str, overrides: &[(&str, Value)]) -> Value {
        let mut map = Map::new();
        map.insert("tool".to_owned(), json!("ffpr-export"));
        map.insert("toolVersion".to_owned(), json!("0.1.0-test"));
        map.insert("command".to_owned(), json!("export"));
        map.insert("status".to_owned(), json!("completed"));
        map.insert("game".to_owned(), json!({ "id": game }));
        map.insert("steamBuildId".to_owned(), json!("12345678"));
        map.insert("failures".to_owned(), json!([]));
        for (key, value) in overrides {
            map.insert((*key).to_owned(), value.clone());
        }
        Value::Object(map)
    }

    #[test]
    fn missing_directory_reports_expected_directory_reason_and_remedy() {
        let root = TempExportRoot::new("missing-dir");
        let expected_dir = root.path().join("ff5").join("export");
        let expected_dir_str = expected_dir.to_string_lossy().into_owned();
        let err = verify_game_export("ff5", &root.env()).expect_err("must reject missing dir");
        let msg = err.to_string();
        assert!(msg.contains(&expected_dir_str), "{msg}");
        assert!(msg.contains("不存在"), "{msg}");
        assert!(msg.contains("ffpr-export build-db --keep-json"), "{msg}");
        assert!(msg.contains("FFPR_GAME_EXPORT"), "{msg}");
        assert!(!has_verified_game_export("ff5", &root.env()));
    }

    #[test]
    fn missing_manifest_reports_expected_directory_manifest_name_and_remedy() {
        let root = TempExportRoot::new("missing-manifest");
        let expected_dir = root.create_game_dir("ff5");
        let expected_dir_str = expected_dir.to_string_lossy().into_owned();
        let err =
            verify_game_export("ff5", &root.env()).expect_err("must reject missing manifest.json");
        let msg = err.to_string();
        assert!(msg.contains(&expected_dir_str), "{msg}");
        assert!(msg.contains("manifest.json"), "{msg}");
        assert!(msg.contains("ffpr-export build-db --keep-json"), "{msg}");
        assert!(msg.contains("FFPR_GAME_EXPORT"), "{msg}");
    }

    #[test]
    fn mismatched_game_id_reports_clear_error() {
        let root = TempExportRoot::new("wrong-game-id");
        root.write_manifest("ff5", &valid_manifest("ff4", &[]));
        let expected_dir = root.path().join("ff5").join("export");
        let expected_dir_str = expected_dir.to_string_lossy().into_owned();
        let err = verify_game_export("ff5", &root.env()).expect_err("must reject game.id mismatch");
        let msg = err.to_string();
        assert!(msg.contains(&expected_dir_str), "{msg}");
        assert!(msg.contains("game.id"), "{msg}");
        assert!(msg.contains("ff5"), "{msg}");
        assert!(msg.contains("ff4"), "{msg}");
        assert!(msg.contains("ffpr-export build-db --keep-json"), "{msg}");
    }

    #[test]
    fn non_completed_status_reports_clear_error() {
        let root = TempExportRoot::new("wrong-status");
        root.write_manifest(
            "ff5",
            &valid_manifest("ff5", &[("status", json!("running"))]),
        );
        let err = verify_game_export("ff5", &root.env()).expect_err("must reject running status");
        let msg = err.to_string();
        assert!(msg.contains("status"), "{msg}");
        assert!(msg.contains("completed"), "{msg}");
        assert!(msg.contains("running"), "{msg}");
    }

    #[test]
    fn non_empty_failures_reports_clear_error() {
        let root = TempExportRoot::new("non-empty-failures");
        root.write_manifest(
            "ff5",
            &valid_manifest(
                "ff5",
                &[("failures", json!([{ "asset": "map_1", "error": "broken" }]))],
            ),
        );
        let err =
            verify_game_export("ff5", &root.env()).expect_err("must reject non-empty failures");
        let msg = err.to_string();
        assert!(msg.contains("failures"), "{msg}");
        assert!(msg.contains("非空"), "{msg}");
        assert!(msg.contains("共 1 项失败"), "{msg}");
    }

    #[test]
    fn wrong_tool_or_command_reports_clear_error() {
        let wrong_tool = TempExportRoot::new("wrong-tool");
        wrong_tool.write_manifest(
            "ff5",
            &valid_manifest("ff5", &[("tool", json!("other-tool"))]),
        );
        let err_tool =
            verify_game_export("ff5", &wrong_tool.env()).expect_err("must reject wrong tool");
        let msg_tool = err_tool.to_string();
        assert!(
            msg_tool.contains("tool")
                && msg_tool.contains("ffpr-export")
                && msg_tool.contains("other-tool"),
            "{msg_tool}"
        );

        let wrong_command = TempExportRoot::new("wrong-command");
        wrong_command.write_manifest(
            "ff5",
            &valid_manifest("ff5", &[("command", json!("build-db"))]),
        );
        let err_cmd =
            verify_game_export("ff5", &wrong_command.env()).expect_err("must reject wrong command");
        let msg_cmd = err_cmd.to_string();
        assert!(
            msg_cmd.contains("command")
                && msg_cmd.contains("export")
                && msg_cmd.contains("build-db"),
            "{msg_cmd}"
        );
    }

    #[test]
    fn verified_export_returns_metadata_caches_per_process_and_never_caches_failures() {
        let root = TempExportRoot::new("cache");
        let dir = root.create_game_dir("ff5");
        let env = root.env();

        let err = verify_game_export("ff5", &env).expect_err("first call fails without manifest");
        assert!(err.to_string().contains("manifest.json"));

        let manifest_path = root.write_manifest("ff5", &valid_manifest("ff5", &[]));
        let verified = verify_game_export("ff5", &env).expect("second call succeeds");
        assert_eq!(verified.game, "ff5");
        assert_eq!(verified.directory, dir.to_string_lossy());
        assert_eq!(verified.manifest_path, manifest_path.to_string_lossy());
        assert_eq!(verified.tool, "ffpr-export");
        assert_eq!(verified.tool_version.as_deref(), Some("0.1.0-test"));
        assert_eq!(verified.command, "export");
        assert_eq!(verified.status, "completed");
        assert_eq!(verified.steam_build_id.as_deref(), Some("12345678"));
        assert!(has_verified_game_export("ff5", &env));

        // Removing manifest.json proves the second call hits the per-process cache.
        fs::remove_file(&manifest_path).expect("remove manifest.json");
        let cached = verify_game_export("ff5", &env).expect("cached verification must succeed");
        assert_eq!(cached, verified);
    }

    #[test]
    fn not_a_directory_invalid_json_and_missing_fields_report_exact_chinese_errors() {
        let root = TempExportRoot::new("not-a-dir");
        let game_dir = root.path().join("ff5");
        fs::create_dir_all(&game_dir).expect("create game parent dir");
        fs::write(game_dir.join("export"), "file-not-dir").expect("create regular file");
        let err = verify_game_export("ff5", &root.env()).expect_err("regular file must fail");
        assert!(err.to_string().contains("不是目录"), "{err}");

        let broken_json = TempExportRoot::new("broken-json");
        let dir = broken_json.create_game_dir("ff5");
        fs::write(dir.join("manifest.json"), "{broken").expect("write malformed json");
        let err_json =
            verify_game_export("ff5", &broken_json.env()).expect_err("invalid json must fail");
        assert!(err_json.to_string().contains("解析不了"), "{err_json}");

        let err_top = parse_game_export_manifest(&json!([]), "ff5", "/tmp/ff5/export")
            .expect_err("non-object root must fail");
        assert!(
            err_top
                .to_string()
                .contains("manifest.json 顶层必须是 JSON 对象"),
            "{err_top}"
        );

        let missing_tool = json!({ "command": "export", "status": "completed", "game": { "id": "ff5" }, "failures": [] });
        let err_missing_tool = parse_game_export_manifest(&missing_tool, "ff5", "/tmp/ff5/export")
            .expect_err("missing tool must fail");
        assert!(
            err_missing_tool.to_string().contains("实际为 缺失"),
            "{err_missing_tool}"
        );

        let bad_game = valid_manifest("ff5", &[("game", json!("ff5"))]);
        let err_bad_game = parse_game_export_manifest(&bad_game, "ff5", "/tmp/ff5/export")
            .expect_err("non-object game must fail");
        assert!(
            err_bad_game
                .to_string()
                .contains("manifest.json 的 game 应为对象"),
            "{err_bad_game}"
        );

        let bad_failures = valid_manifest("ff5", &[("failures", json!({}))]);
        let err_bad_failures = parse_game_export_manifest(&bad_failures, "ff5", "/tmp/ff5/export")
            .expect_err("non-array failures must fail");
        assert!(
            err_bad_failures
                .to_string()
                .contains("manifest.json 的 failures 应为空数组，实际为 {}"),
            "{err_bad_failures}"
        );

        let blank_meta = valid_manifest(
            "ff5",
            &[
                ("toolVersion", json!("   ")),
                ("steamBuildId", json!(12345)),
            ],
        );
        let parsed = parse_game_export_manifest(&blank_meta, "ff5", "/tmp/ff5/export")
            .expect("blank optional metadata becomes null");
        assert_eq!(parsed.tool_version, None);
        assert_eq!(parsed.steam_build_id, None);
    }

    #[test]
    fn fixture_manifest_verifies_and_round_trips_ts_json() {
        let fixture_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("test")
            .join("fixtures")
            .join("data")
            .join("deps");
        let env = Env::from_pairs([(
            "FFPR_GAME_EXPORT",
            fixture_root.to_string_lossy().into_owned(),
        )]);
        let verified = verify_game_export("ff1", &env).expect("fixture manifest must verify");
        assert_eq!(verified.game, "ff1");
        assert_eq!(verified.tool_version.as_deref(), Some("0.0.0-test"));
        assert_eq!(verified.steam_build_id.as_deref(), Some("test-build-1"));

        let sample = json!({
            "game": "ff5",
            "directory": "/export/ff5/export",
            "manifestPath": "/export/ff5/export/manifest.json",
            "tool": "ffpr-export",
            "toolVersion": null,
            "command": "export",
            "status": "completed",
            "steamBuildId": "20265087"
        });
        let decoded: VerifiedGameExport =
            serde_json::from_value(sample.clone()).expect("deserialize VerifiedGameExport");
        let encoded = serde_json::to_value(&decoded).expect("serialize VerifiedGameExport");
        assert_eq!(encoded, sample);
    }
}
