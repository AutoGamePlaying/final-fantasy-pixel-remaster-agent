//! Where the checkout and its runtime data live.
//!
//! Corresponds to `src/shared/paths.ts` (`docs/migration-plan.md` §3, `docs/rust-plan.md` §2).
//! Exported raw game files come from `ffpr-export` under [`game_export_root`] (overridable via
//! `FFPR_GAME_EXPORT`); knowledge exports and run logs stay in `.deps/` by default and are never
//! committed; `FFPR_DEPS` moves that directory when needed.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, PartialEq, Eq)]
enum EnvSource {
    /// Queries the live process environment via `std::env::var`.
    Process,
    /// Uses an explicit in-memory map without touching `std::env`.
    Map(BTreeMap<String, String>),
}

/// Environment lookup passed into path resolvers so tests stay hermetic and never touch the real
/// process environment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Env {
    source: EnvSource,
    home_dir: Option<PathBuf>,
    repo_dir: Option<PathBuf>,
}

impl Default for Env {
    fn default() -> Self {
        Self::empty()
    }
}

impl Env {
    /// Reads variables from the current process environment (`std::env::var`).
    pub fn process() -> Self {
        Self {
            source: EnvSource::Process,
            home_dir: None,
            repo_dir: None,
        }
    }

    /// Creates an empty hermetic environment that never reads real process variables.
    pub fn empty() -> Self {
        Self {
            source: EnvSource::Map(BTreeMap::new()),
            home_dir: None,
            repo_dir: None,
        }
    }

    /// Creates a hermetic environment populated from key-value pairs.
    pub fn from_pairs<K, V, I>(pairs: I) -> Self
    where
        K: Into<String>,
        V: Into<String>,
        I: IntoIterator<Item = (K, V)>,
    {
        let vars = pairs
            .into_iter()
            .map(|(key, value)| (key.into(), value.into()))
            .collect();
        Self {
            source: EnvSource::Map(vars),
            home_dir: None,
            repo_dir: None,
        }
    }

    /// Inserts or replaces an environment variable in an in-memory map without mutating the
    /// process environment.
    pub fn with_var(mut self, key: impl Into<String>, value: impl Into<String>) -> Self {
        let mut map = match self.source {
            EnvSource::Map(map) => map,
            EnvSource::Process => std::env::vars().collect(),
        };
        map.insert(key.into(), value.into());
        self.source = EnvSource::Map(map);
        self
    }

    /// Overrides the home directory used for the `~/.agp` export root fallback.
    pub fn with_home(mut self, home: impl Into<PathBuf>) -> Self {
        self.home_dir = Some(home.into());
        self
    }

    /// Overrides the repository directory used for the `<repo>/.deps` default.
    pub fn with_repo(mut self, repo: impl Into<PathBuf>) -> Self {
        self.repo_dir = Some(repo.into());
        self
    }

    /// Returns the raw value of `key`, or `None` if unset.
    pub fn get(&self, key: &str) -> Option<String> {
        match &self.source {
            EnvSource::Process => std::env::var(key).ok(),
            EnvSource::Map(map) => map.get(key).cloned(),
        }
    }

    /// Returns the value of `key` only when set and non-empty, matching JS `env.VAR || ...`.
    pub fn get_non_empty(&self, key: &str) -> Option<String> {
        self.get(key).filter(|value| !value.is_empty())
    }

    /// Resolves the home directory from this environment without touching real env when hermetic.
    pub fn home_dir(&self) -> Option<PathBuf> {
        if let Some(home) = &self.home_dir {
            return Some(home.clone());
        }
        #[cfg(windows)]
        {
            if let Some(profile) = self.get_non_empty("USERPROFILE") {
                return Some(PathBuf::from(profile));
            }
            if let (Some(drive), Some(path)) = (
                self.get_non_empty("HOMEDRIVE"),
                self.get_non_empty("HOMEPATH"),
            ) {
                return Some(PathBuf::from(format!("{drive}{path}")));
            }
            self.get_non_empty("HOME").map(PathBuf::from)
        }
        #[cfg(not(windows))]
        {
            self.get_non_empty("HOME").map(PathBuf::from)
        }
    }

    fn effective_repo_dir(&self) -> PathBuf {
        self.repo_dir.clone().unwrap_or_else(repo_dir)
    }
}

/// Checks whether `dir` looks like the root of this Cargo workspace (`Cargo.toml` and
/// `crates/ffpr-data/Cargo.toml` both exist).
fn is_repo_root(dir: &Path) -> bool {
    dir.join("Cargo.toml").is_file()
        && dir
            .join("crates")
            .join("ffpr-data")
            .join("Cargo.toml")
            .is_file()
}

/// Pure repository-root lookup: walks ancestors of `exe_path` to find the FFPR workspace root,
/// falling back to `current_dir` when the executable does not live inside the repository.
pub fn repo_dir_from(exe_path: Option<&Path>, current_dir: Option<&Path>) -> PathBuf {
    if let Some(exe) = exe_path {
        let start = exe.parent().unwrap_or(exe);
        for ancestor in start.ancestors() {
            if is_repo_root(ancestor) {
                return ancestor.to_path_buf();
            }
        }
    }
    current_dir
        .map(Path::to_path_buf)
        .unwrap_or_else(|| PathBuf::from("."))
}

/// Returns the repository root when the running executable lives inside a checkout (e.g. under
/// `target/`), or the current working directory otherwise.
pub fn repo_dir() -> PathBuf {
    let exe = std::env::current_exe().ok();
    let cwd = std::env::current_dir().ok();
    repo_dir_from(exe.as_deref(), cwd.as_deref())
}

/// `$FFPR_DEPS`, else `<repo_dir>/.deps`.
pub fn deps_dir(env: &Env) -> PathBuf {
    match env.get_non_empty("FFPR_DEPS") {
        Some(override_dir) => PathBuf::from(override_dir),
        None => env.effective_repo_dir().join(".deps"),
    }
}

/// `$FFPR_GAME_EXPORT`, else `<$AGP_HOME or ~/.agp>/final-fantasy-pixel-remaster-export/export`.
pub fn game_export_root(env: &Env) -> PathBuf {
    if let Some(override_dir) = env.get_non_empty("FFPR_GAME_EXPORT") {
        return PathBuf::from(override_dir);
    }
    let base = match env.get_non_empty("AGP_HOME") {
        Some(agp_home) => PathBuf::from(agp_home),
        None => match env.home_dir() {
            Some(home) => home.join(".agp"),
            None => PathBuf::from(".agp"),
        },
    };
    base.join("final-fantasy-pixel-remaster-export")
        .join("export")
}

/// `<game_export_root>/<game>/export`: raw game files exported by `ffpr-export` for one title.
pub fn game_files_dir(game: &str, env: &Env) -> PathBuf {
    game_export_root(env).join(game).join("export")
}

/// `<deps>/knowledge/<game>`: exported data for one title.
pub fn knowledge_dir(game: &str, env: &Env) -> PathBuf {
    deps_dir(env).join("knowledge").join(game)
}

/// `<deps>/run`: logs and other per-run state.
pub fn run_dir(env: &Env) -> PathBuf {
    deps_dir(env).join("run")
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::{
        Env, deps_dir, game_export_root, game_files_dir, knowledge_dir, repo_dir_from, run_dir,
    };

    static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new(label: &str) -> Self {
            let id = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "ffpr-data-paths-{label}-{}-{id}",
                std::process::id()
            ));
            fs::create_dir_all(&path).expect("create temp test directory");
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

    #[test]
    fn repo_dir_from_finds_workspace_root_above_executable_in_target() {
        let fake_repo = TempDir::new("inside-repo");
        let crate_dir = fake_repo.path().join("crates").join("ffpr-data");
        let exe_dir = fake_repo.path().join("target").join("debug");
        fs::create_dir_all(&crate_dir).expect("create crate dir");
        fs::create_dir_all(&exe_dir).expect("create exe dir");
        fs::write(fake_repo.path().join("Cargo.toml"), "[workspace]\n").expect("write root toml");
        fs::write(crate_dir.join("Cargo.toml"), "[package]\n").expect("write crate toml");

        let exe_path = exe_dir.join("ffpr-module");
        let cwd = Path::new("/unrelated/cwd");
        assert_eq!(repo_dir_from(Some(&exe_path), Some(cwd)), fake_repo.path());
    }

    #[test]
    fn repo_dir_from_uses_current_dir_when_executable_is_outside_repo() {
        let outside = TempDir::new("outside-repo");
        let exe_path = outside.path().join("bin").join("ffpr-module");
        let cwd = Path::new("/deployed/work");
        assert_eq!(repo_dir_from(Some(&exe_path), Some(cwd)), cwd);
        assert_eq!(repo_dir_from(None, Some(cwd)), cwd);
        assert_eq!(repo_dir_from(None, None), PathBuf::from("."));
    }

    #[test]
    fn deps_dir_defaults_to_repo_deps_and_honors_ffpr_deps() {
        let empty = Env::empty().with_repo("/fake-repo");
        assert_eq!(deps_dir(&empty), PathBuf::from("/fake-repo").join(".deps"));

        let blank = Env::from_pairs([("FFPR_DEPS", "")]).with_repo("/fake-repo");
        assert_eq!(deps_dir(&blank), PathBuf::from("/fake-repo").join(".deps"));

        let custom = Env::from_pairs([("FFPR_DEPS", "/custom-deps")]).with_repo("/fake-repo");
        assert_eq!(deps_dir(&custom), PathBuf::from("/custom-deps"));
    }

    #[test]
    fn game_export_root_follows_ffpr_game_export_agp_home_or_home_dot_agp() {
        assert_eq!(
            game_export_root(&Env::from_pairs([("FFPR_GAME_EXPORT", "/custom-export")])),
            PathBuf::from("/custom-export")
        );
        assert_eq!(
            game_export_root(&Env::from_pairs([
                ("FFPR_GAME_EXPORT", "/custom-export"),
                ("AGP_HOME", "/custom-agp"),
            ])),
            PathBuf::from("/custom-export")
        );
        assert_eq!(
            game_export_root(&Env::from_pairs([("AGP_HOME", "/custom-agp")])),
            PathBuf::from("/custom-agp")
                .join("final-fantasy-pixel-remaster-export")
                .join("export")
        );
        assert_eq!(
            game_export_root(&Env::empty().with_home("/fake-home")),
            PathBuf::from("/fake-home")
                .join(".agp")
                .join("final-fantasy-pixel-remaster-export")
                .join("export")
        );
        let env_with_blank_overrides =
            Env::from_pairs([("FFPR_GAME_EXPORT", ""), ("AGP_HOME", "")]).with_home("/fake-home");
        assert_eq!(
            game_export_root(&env_with_blank_overrides),
            PathBuf::from("/fake-home")
                .join(".agp")
                .join("final-fantasy-pixel-remaster-export")
                .join("export")
        );
    }

    #[test]
    fn game_files_dir_puts_title_files_under_game_export_root_game_export() {
        assert_eq!(
            game_files_dir(
                "ff5",
                &Env::from_pairs([
                    ("FFPR_GAME_EXPORT", "/custom-export"),
                    ("FFPR_DEPS", "/custom-deps"),
                ])
            ),
            PathBuf::from("/custom-export").join("ff5").join("export")
        );
        assert_eq!(
            game_files_dir(
                "ff5",
                &Env::from_pairs([("AGP_HOME", "/custom-agp"), ("FFPR_DEPS", "/custom-deps")]),
            ),
            PathBuf::from("/custom-agp")
                .join("final-fantasy-pixel-remaster-export")
                .join("export")
                .join("ff5")
                .join("export")
        );
        assert_eq!(
            game_files_dir(
                "ff5",
                &Env::from_pairs([("FFPR_DEPS", "/custom-deps")]).with_home("/fake-home")
            ),
            PathBuf::from("/fake-home")
                .join(".agp")
                .join("final-fantasy-pixel-remaster-export")
                .join("export")
                .join("ff5")
                .join("export")
        );
    }

    #[test]
    fn knowledge_dir_puts_exported_data_under_deps_knowledge_game() {
        let default_env = Env::empty().with_repo("/fake-repo");
        assert_eq!(
            knowledge_dir("ff5", &default_env),
            PathBuf::from("/fake-repo")
                .join(".deps")
                .join("knowledge")
                .join("ff5")
        );

        let custom_env = Env::from_pairs([("FFPR_DEPS", "/custom-deps")]).with_repo("/fake-repo");
        assert_eq!(
            knowledge_dir("ff5", &custom_env),
            PathBuf::from("/custom-deps").join("knowledge").join("ff5")
        );
    }

    #[test]
    fn run_dir_puts_logs_under_deps_run() {
        let default_env = Env::empty().with_repo("/fake-repo");
        assert_eq!(
            run_dir(&default_env),
            PathBuf::from("/fake-repo").join(".deps").join("run")
        );

        let custom_env = Env::from_pairs([("FFPR_DEPS", "/custom-deps")]).with_repo("/fake-repo");
        assert_eq!(
            run_dir(&custom_env),
            PathBuf::from("/custom-deps").join("run")
        );
    }

    #[test]
    fn env_resolves_home_from_platform_variable_when_not_overridden() {
        #[cfg(windows)]
        let env = Env::from_pairs([("USERPROFILE", r"C:\Users\Tester")]);
        #[cfg(not(windows))]
        let env = Env::from_pairs([("HOME", "/home/tester")]);

        #[cfg(windows)]
        let expected = PathBuf::from(r"C:\Users\Tester")
            .join(".agp")
            .join("final-fantasy-pixel-remaster-export")
            .join("export");
        #[cfg(not(windows))]
        let expected = PathBuf::from("/home/tester")
            .join(".agp")
            .join("final-fantasy-pixel-remaster-export")
            .join("export");

        assert_eq!(game_export_root(&env), expected);
    }
}
