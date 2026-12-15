//! Parity dump implementation for the `data-manifest` layer (`docs/rust-plan.md` §3).
//!
//! Runs [`ffpr_data::export::verify_game_export`] against the active environment and formats the
//! verified manifest metadata as canonical parity JSON.

use std::path::{Component, Path};

use ffpr_data::export::verify_game_export;
use ffpr_data::parity::to_canonical_json;
use ffpr_data::shared::Env;
use ffpr_data::shared::paths::game_export_root;

use crate::cli::GameKey;

/// Verifies `<game_files_dir>/manifest.json` for `game` and returns canonical parity JSON.
///
/// Like `src/host/cli/parity/manifest.ts`, the directory and manifest path are written relative to
/// the export root so the dump carries no machine-specific absolute path.
pub fn parity_dump_data_manifest(game: GameKey, env: &Env) -> anyhow::Result<String> {
    let mut verified = verify_game_export(game.as_str(), env)?;
    let root = game_export_root(env);
    verified.directory = portable_relative(&root, Path::new(&verified.directory));
    verified.manifest_path = portable_relative(&root, Path::new(&verified.manifest_path));
    Ok(to_canonical_json(&verified)?)
}

/// `path.relative(root, path)` with `/` separators; `.` when both are the same directory.
fn portable_relative(root: &Path, path: &Path) -> String {
    let relative = path.strip_prefix(root).unwrap_or(path);
    let parts: Vec<String> = relative
        .components()
        .filter_map(|component| match component {
            Component::Normal(part) => Some(part.to_string_lossy().into_owned()),
            _ => None,
        })
        .collect();
    if parts.is_empty() {
        ".".to_owned()
    } else {
        parts.join("/")
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use ffpr_data::shared::Env;
    use serde_json::Value;

    use crate::cli::GameKey;
    use crate::parity_data_manifest::parity_dump_data_manifest;

    #[test]
    fn dumps_verified_manifest_in_canonical_json_from_fixture_export() {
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

        let dump = parity_dump_data_manifest(GameKey::Ff1, &env)
            .expect("fixture ff1 manifest should verify");
        assert!(dump.ends_with('\n'));
        let parsed: Value = serde_json::from_str(&dump).expect("valid JSON");
        assert_eq!(parsed["game"], "ff1");
        assert_eq!(parsed["tool"], "ffpr-export");
        assert_eq!(parsed["toolVersion"], "0.0.0-test");
        assert_eq!(parsed["command"], "export");
        assert_eq!(parsed["status"], "completed");
        assert_eq!(parsed["steamBuildId"], "test-build-1");
        assert!(
            parsed["directory"]
                .as_str()
                .is_some_and(|dir| dir == "ff1/export")
        );
        assert!(
            parsed["manifestPath"]
                .as_str()
                .is_some_and(|path| path == "ff1/export/manifest.json")
        );
    }

    #[test]
    fn propagates_manifest_verification_error_when_export_is_missing() {
        let env = Env::from_pairs([("FFPR_GAME_EXPORT", "/nonexistent-ffpr-export-root-118")]);
        let err = parity_dump_data_manifest(GameKey::Ff5, &env)
            .expect_err("missing directory must return an error");
        assert!(err.to_string().contains("不存在"));
        assert!(err.to_string().contains("ffpr-export build-db --keep-json"));
    }
}
