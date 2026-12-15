//! Path helpers for the guide module (`docs/rust-plan.md` §2): an explicit directory override
//! for tests, otherwise `ffpr_data::shared::paths` (mirrors `depsDir` and `knowledgeDir` in
//! `src/shared/paths.ts`).

use std::path::{Path, PathBuf};

use ffpr_data::shared::paths::{self, Env};

/// The override when it is non-empty, else `$FFPR_DEPS`, else `<repo>/.deps`.
pub(crate) fn deps_dir(override_dir: Option<&Path>) -> PathBuf {
    if let Some(dir) = override_dir
        && !dir.as_os_str().is_empty()
    {
        return dir.to_path_buf();
    }
    paths::deps_dir(&Env::process())
}

/// `<deps>/knowledge/<game>`: exported data for one title.
pub(crate) fn knowledge_dir(game: &str, override_dir: Option<&Path>) -> PathBuf {
    deps_dir(override_dir).join("knowledge").join(game)
}
