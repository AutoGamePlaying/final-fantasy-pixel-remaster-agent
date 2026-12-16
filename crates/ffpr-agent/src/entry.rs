//! `agp-host` downstream entry point for FINAL FANTASY I–VI Pixel Remaster (task 181).
//!
//! Implements [`agp_host::HostEntry`]: declares all six Pixel Remaster titles (FF5 playable,
//! FF1–4 and FF6 launch-only), locks the model to `deepseek-flash`, performs blocking-safe
//! readiness checks, constructs the self-spawned stdio module command and FF5 run config, reports
//! chapter progress, exposes FF5's live panels, and serves `<exe> module <args…>` on a 64 MiB
//! stack thread.

use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::SystemTime;

use agp_arena::run_config::{ModuleSection, RunConfig};
use agp_host::{
    AppInfo, DiagnosticFile, EntryError, GameInfo, HostContext, HostEntry, ModelSetup, PlayMode,
    ProgressSnapshot, ReadinessItem, SecretRequirement, SupportLevel,
};
use agp_ui::panels::{PanelSource, Tone};
use async_trait::async_trait;
use ffpr_data::shared::{Env, GAMES, by_key, game_files_dir, title_of};
use ffpr_io::live::LaunchError;
use ffpr_io::live::launch::find_game_dir;
use ffpr_module::cli::ExecuteMode;
use ffpr_module::{
    ChapterProgressSnapshot, read_chapter_progress_snapshot, run_on_large_stack, serve_main,
};
use ffpr_runner::{chapter_plan_path, chapter_progress_path, run_file};
use ffpr_skills::battle::record::battle_log_path;
use tokio_util::sync::CancellationToken;

use crate::config::{
    DEEPSEEK_API_KEY_ENV, FFPR_DEPS_ENV, FIXED_GAME_ID, FIXED_PROVIDER_ID, PROJECT_NAME,
    build_providers, build_run_config, deps_dir_path, resolve_deps_dir,
};
use crate::panels::FfprPanelSource;

/// Product title shown in the native host window title bar and sidebar.
pub const APP_TITLE: &str = "Final Fantasy Pixel Remaster Agent";

/// Collection group label shared by all six Pixel Remaster titles.
pub const GAME_GROUP: &str = "最终幻想 像素复刻版";

/// Reason shown for titles that can be launched but do not yet support continuous AI play.
pub const LAUNCH_ONLY_REASON: &str = "暂不支持自动玩";

/// User-facing label for the required DeepSeek API key.
pub const DEEPSEEK_KEY_LABEL: &str = "DeepSeek API key";

/// Rank chapter sentinel used once all 23 FF5 chapters are completed.
pub const COMPLETED_CHAPTER_RANK: u64 = 24;

const MIB: u64 = 1024 * 1024;
const DIAGNOSTIC_RUN_LOG_TAIL_BYTES: u64 = 20 * MIB;
const DIAGNOSTIC_BATTLES_LOG_TAIL_BYTES: u64 = 5 * MIB;
const DIAGNOSTIC_BEPINEX_LOG_TAIL_BYTES: u64 = 10 * MIB;
const DIAGNOSTIC_PROBE_LOG_TAIL_BYTES: u64 = 20 * MIB;

type GameDirFinder = Arc<dyn Fn(&str) -> Result<PathBuf, LaunchError> + Send + Sync>;

/// Downstream [`HostEntry`] for all six FINAL FANTASY Pixel Remaster titles.
pub struct FfprEntry {
    /// Hermetic environment for unit tests; `None` reads the real process environment.
    env: Option<Env>,
    /// Platform switch (`cfg!(windows)` in production; injectable for tests).
    is_windows: bool,
    /// Steam game installation lookup (`ffpr_io::live::launch::find_game_dir` in production).
    find_game_dir: GameDirFinder,
}

impl FfprEntry {
    /// Creates the production entry backed by the live process environment and Steam lookup.
    pub fn new() -> Self {
        Self {
            env: None,
            is_windows: cfg!(windows),
            find_game_dir: Arc::new(find_game_dir),
        }
    }

    /// Creates an entry with injected environment, platform flag, and game-directory finder for
    /// offline unit tests.
    #[cfg(test)]
    pub(crate) fn with_test_hooks(
        env: Env,
        is_windows: bool,
        find_game_dir: impl Fn(&str) -> Result<PathBuf, LaunchError> + Send + Sync + 'static,
    ) -> Self {
        Self {
            env: Some(env),
            is_windows,
            find_game_dir: Arc::new(find_game_dir),
        }
    }

    fn read_deps_env(&self, project_dir: &Path) -> Result<Option<String>, EntryError> {
        if let Some(env) = &self.env {
            return Ok(env.get(FFPR_DEPS_ENV));
        }
        match env::var(FFPR_DEPS_ENV) {
            Ok(value) => Ok(Some(value)),
            Err(env::VarError::NotPresent) => Ok(None),
            Err(env::VarError::NotUnicode(_)) => Err(EntryError::new(format!(
                "检查运行数据目录失败：环境变量 {FFPR_DEPS_ENV} 的值不是有效的 Unicode。请重新设置该环境变量，或取消设置以使用默认路径 `{}`。",
                project_dir.join("deps").display()
            ))),
        }
    }

    fn export_lookup_env(&self, context: &HostContext) -> Env {
        let base = self.env.clone().unwrap_or_else(Env::process);
        if base.get_non_empty("FFPR_GAME_EXPORT").is_some() {
            base
        } else {
            // Align the default export lookup with the host's resolved AGP root so tests and
            // custom `AGP_HOME` / Windows fallback roots stay consistent with `ffpr_data`.
            base.with_var(
                "AGP_HOME",
                context.paths.root_dir().to_string_lossy().into_owned(),
            )
        }
    }
}

impl Default for FfprEntry {
    fn default() -> Self {
        Self::new()
    }
}

/// Converts a [`ChapterProgressSnapshot`] into an `agp-host` [`ProgressSnapshot`].
///
/// The two-element `rank` (`[chapter_or_24, completed_stations]`, normalized to `[24, 0]` when
/// completed) matches `ChapterProgressSnapshot::advanced_from` lexicographically for every state.
pub fn progress_from_snapshot(snapshot: ChapterProgressSnapshot) -> ProgressSnapshot {
    match snapshot.next_chapter {
        Some(chapter) => ProgressSnapshot {
            label: format!(
                "第 {chapter} 章 · 已完成 {} 站",
                snapshot.completed_stations
            ),
            finished: false,
            rank: vec![
                u64::try_from(chapter).unwrap_or(0),
                snapshot.completed_stations as u64,
            ],
        },
        None => ProgressSnapshot {
            label: "已通关".to_owned(),
            finished: true,
            rank: vec![COMPLETED_CHAPTER_RANK, 0],
        },
    }
}

fn execute_mode_arg(mode: PlayMode) -> &'static str {
    match mode {
        PlayMode::Live => "live",
        PlayMode::Simulated => "sim",
    }
}

fn read_bridge_version(game_dir: &Path) -> Option<String> {
    let version_path = game_dir
        .join("BepInEx")
        .join("plugins")
        .join("FfprBridge")
        .join("version.txt");
    let text = fs::read_to_string(version_path).ok()?;
    let trimmed = text.trim_start_matches('\u{feff}').trim();
    (!trimmed.is_empty()).then(|| trimmed.to_owned())
}

fn newest_probe_file(probe_dir: &Path) -> Option<(PathBuf, String)> {
    let entries = fs::read_dir(probe_dir).ok()?;
    let mut best: Option<(Option<SystemTime>, String, PathBuf)> = None;
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().into_owned();
        if !name.starts_with("probe-") || !name.ends_with(".jsonl") {
            continue;
        }
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        if !meta.is_file() {
            continue;
        }
        let modified = meta.modified().ok();
        let is_newer = match &best {
            None => true,
            Some((best_time, best_name, _)) => match (modified, *best_time) {
                (Some(curr), Some(prev)) if curr != prev => curr > prev,
                (Some(_), None) => true,
                (None, Some(_)) => false,
                _ => name > *best_name,
            },
        };
        if is_newer {
            best = Some((modified, name, entry.path()));
        }
    }
    best.map(|(_, name, path)| (path, name))
}

struct ReadinessInput {
    game_id: String,
    play_mode: PlayMode,
    is_windows: bool,
    project_dir: PathBuf,
    deps_env_result: Result<Option<String>, EntryError>,
    export_env: Env,
    find_game_dir: GameDirFinder,
}

fn check_readiness_blocking(
    input: ReadinessInput,
    cancel: &CancellationToken,
) -> Vec<ReadinessItem> {
    if cancel.is_cancelled() {
        return Vec::new();
    }

    let mut items = Vec::new();
    let is_ff5 = input.game_id == FIXED_GAME_ID;

    match input.play_mode {
        PlayMode::Simulated => {
            items.push(ReadinessItem {
                label: "模拟模式：不检查游戏安装".to_owned(),
                detail: None,
                tone: Tone::Neutral,
                blocking: false,
            });
        }
        PlayMode::Live => {
            if !input.is_windows {
                items.push(ReadinessItem {
                    label: "只能在 Windows 上打开游戏".to_owned(),
                    detail: None,
                    tone: Tone::Bad,
                    blocking: true,
                });
                return items;
            }

            match (input.find_game_dir)(&input.game_id) {
                Ok(game_dir) => {
                    items.push(ReadinessItem {
                        label: "游戏已安装".to_owned(),
                        detail: Some(game_dir.display().to_string()),
                        tone: Tone::Good,
                        blocking: false,
                    });
                    if cancel.is_cancelled() {
                        return Vec::new();
                    }
                    if is_ff5 {
                        match read_bridge_version(&game_dir) {
                            Some(version) => items.push(ReadinessItem {
                                label: format!("桥插件 {version}"),
                                detail: None,
                                tone: Tone::Good,
                                blocking: false,
                            }),
                            None => items.push(ReadinessItem {
                                label: "缺少桥插件".to_owned(),
                                detail: Some(
                                    "未找到 BepInEx/plugins/FfprBridge/version.txt".to_owned(),
                                ),
                                tone: Tone::Bad,
                                blocking: true,
                            }),
                        }
                    }
                }
                Err(_) => {
                    let name = title_of(&input.game_id).unwrap_or(&input.game_id);
                    items.push(ReadinessItem {
                        label: "没找到游戏".to_owned(),
                        detail: Some(format!("请先在 Steam 里安装《{name}》")),
                        tone: Tone::Bad,
                        blocking: true,
                    });
                }
            }
        }
    }

    if cancel.is_cancelled() {
        return Vec::new();
    }

    if is_ff5 {
        let deps_check = input.deps_env_result.and_then(|value| {
            resolve_deps_dir(value.as_deref(), &input.project_dir)
                .map_err(|err| EntryError::new(format!("{err:#}")))
        });
        match deps_check {
            Ok(deps_dir) => items.push(ReadinessItem {
                label: "运行数据目录".to_owned(),
                detail: Some(deps_dir.display().to_string()),
                tone: Tone::Good,
                blocking: false,
            }),
            Err(err) => items.push(ReadinessItem {
                label: "运行数据目录".to_owned(),
                detail: Some(err.message),
                tone: Tone::Bad,
                blocking: true,
            }),
        }

        if cancel.is_cancelled() {
            return Vec::new();
        }

        let export_dir = game_files_dir(FIXED_GAME_ID, &input.export_env);
        let manifest_path = export_dir.join("manifest.json");
        if manifest_path.is_file() {
            items.push(ReadinessItem {
                label: "游戏原始文件导出".to_owned(),
                detail: Some(export_dir.display().to_string()),
                tone: Tone::Good,
                blocking: false,
            });
        } else {
            items.push(ReadinessItem {
                label: "游戏原始文件导出".to_owned(),
                detail: Some("用 ffpr-export 导出".to_owned()),
                tone: Tone::Bad,
                blocking: true,
            });
        }
    }

    items
}

#[async_trait]
impl HostEntry for FfprEntry {
    fn app(&self) -> AppInfo {
        AppInfo {
            project: PROJECT_NAME.to_owned(),
            title: APP_TITLE.to_owned(),
            version: env!("CARGO_PKG_VERSION").to_owned(),
        }
    }

    fn games(&self) -> Vec<GameInfo> {
        GAMES
            .iter()
            .map(|game| {
                let support = if game.key == FIXED_GAME_ID {
                    SupportLevel::Playable
                } else {
                    SupportLevel::LaunchOnly {
                        reason: LAUNCH_ONLY_REASON.to_owned(),
                    }
                };
                GameInfo {
                    id: game.key.to_owned(),
                    short_title: game.label.to_owned(),
                    title: title_of(game.key).unwrap_or(game.title).to_owned(),
                    group: Some(GAME_GROUP.to_owned()),
                    support,
                }
            })
            .collect()
    }

    fn model(&self) -> Result<ModelSetup, EntryError> {
        let providers = build_providers().map_err(|err| EntryError::new(format!("{err:#}")))?;
        Ok(ModelSetup {
            providers,
            provider_id: FIXED_PROVIDER_ID.to_owned(),
            secret: Some(SecretRequirement {
                env_name: DEEPSEEK_API_KEY_ENV.to_owned(),
                label: DEEPSEEK_KEY_LABEL.to_owned(),
            }),
        })
    }

    async fn readiness(
        &self,
        context: &HostContext,
        game_id: &str,
        cancel: &CancellationToken,
    ) -> Vec<ReadinessItem> {
        if cancel.is_cancelled() {
            return Vec::new();
        }

        let input = ReadinessInput {
            game_id: game_id.to_owned(),
            play_mode: context.play_mode,
            is_windows: self.is_windows,
            project_dir: context.project_dir.clone(),
            deps_env_result: self.read_deps_env(&context.project_dir),
            export_env: self.export_lookup_env(context),
            find_game_dir: Arc::clone(&self.find_game_dir),
        };

        let blocking_cancel = cancel.clone();
        let handle =
            tokio::task::spawn_blocking(move || check_readiness_blocking(input, &blocking_cancel));

        tokio::select! {
            biased;
            () = cancel.cancelled() => Vec::new(),
            result = handle => result.unwrap_or_default(),
        }
    }

    fn module(&self, context: &HostContext, game_id: &str) -> Result<ModuleSection, EntryError> {
        let game = by_key(game_id).map_err(|err| EntryError::new(err.to_string()))?;

        let mut module_env = BTreeMap::new();
        if game.key == FIXED_GAME_ID {
            let env_value = self.read_deps_env(&context.project_dir)?;
            let deps_dir = deps_dir_path(env_value.as_deref(), &context.project_dir);
            module_env.insert(
                FFPR_DEPS_ENV.to_owned(),
                deps_dir.to_string_lossy().into_owned(),
            );
        }

        Ok(ModuleSection {
            command: context.exe_path.clone(),
            args: vec![
                "module".to_owned(),
                game.key.to_owned(),
                "--execute".to_owned(),
                execute_mode_arg(context.play_mode).to_owned(),
            ],
            cwd: Some(context.project_dir.clone()),
            env: module_env,
            default_timeout_secs: None,
        })
    }

    fn run_config(&self, context: &HostContext, game_id: &str) -> Result<RunConfig, EntryError> {
        if game_id != FIXED_GAME_ID {
            let display = title_of(game_id)
                .map(|title| format!("《{title}》（{game_id}）"))
                .unwrap_or_else(|_| format!("「{game_id}」"));
            return Err(EntryError::new(format!(
                "{display}暂不支持自动玩，目前仅支持 FF5（ff5）"
            )));
        }

        let module = self.module(context, game_id)?;
        build_run_config(module).map_err(|err| EntryError::new(format!("{err:#}")))
    }

    async fn progress(
        &self,
        context: &HostContext,
        game_id: &str,
        cancel: &CancellationToken,
    ) -> Result<ProgressSnapshot, EntryError> {
        if game_id != FIXED_GAME_ID {
            return Err(EntryError::new(format!(
                "游戏「{game_id}」暂不支持进度读取，目前仅支持 FF5（ff5）"
            )));
        }

        let env_value = self.read_deps_env(&context.project_dir)?;
        let deps_dir = deps_dir_path(env_value.as_deref(), &context.project_dir);
        let snapshot = read_chapter_progress_snapshot(FIXED_GAME_ID, &deps_dir, cancel)
            .await
            .map_err(|err| EntryError::new(format!("{err:#}")))?;
        Ok(progress_from_snapshot(snapshot))
    }

    fn panels(&self, context: &HostContext, game_id: &str) -> Option<Arc<dyn PanelSource>> {
        if game_id != FIXED_GAME_ID {
            return None;
        }
        let env_value = self.read_deps_env(&context.project_dir).ok().flatten();
        let deps_dir = deps_dir_path(env_value.as_deref(), &context.project_dir);
        let execute = match context.play_mode {
            PlayMode::Live => ExecuteMode::Live,
            PlayMode::Simulated => ExecuteMode::Sim,
        };
        Some(Arc::new(FfprPanelSource::new(
            FIXED_GAME_ID,
            deps_dir,
            execute,
        )))
    }

    fn serve_module(&self, args: Vec<String>) -> ExitCode {
        run_on_large_stack("ffpr-module", move || serve_main(args))
    }

    fn diagnostic_files(&self, context: &HostContext, game_id: &str) -> Vec<DiagnosticFile> {
        let mut files = Vec::new();
        if game_id == FIXED_GAME_ID {
            let env_value = self.read_deps_env(&context.project_dir).ok().flatten();
            let deps_dir = deps_dir_path(env_value.as_deref(), &context.project_dir);
            let deps_env =
                Env::from_pairs([(FFPR_DEPS_ENV, deps_dir.to_string_lossy().into_owned())]);

            files.push(DiagnosticFile {
                source: run_file(FIXED_GAME_ID, &deps_env),
                name: format!("game/run-{FIXED_GAME_ID}.jsonl"),
                tail_bytes: Some(DIAGNOSTIC_RUN_LOG_TAIL_BYTES),
            });
            files.push(DiagnosticFile {
                source: chapter_progress_path(FIXED_GAME_ID, &deps_env),
                name: format!("game/chapter-progress-{FIXED_GAME_ID}.json"),
                tail_bytes: None,
            });
            let plan_source = chapter_plan_path(FIXED_GAME_ID, &deps_env);
            let plan_name = plan_source
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| format!("chapter-plan-{FIXED_GAME_ID}.json"));
            files.push(DiagnosticFile {
                source: plan_source,
                name: format!("game/{plan_name}"),
                tail_bytes: None,
            });
            let battles_source = battle_log_path(FIXED_GAME_ID, &deps_env);
            if battles_source.is_file() {
                files.push(DiagnosticFile {
                    source: battles_source,
                    name: format!("game/battles-{FIXED_GAME_ID}.jsonl"),
                    tail_bytes: Some(DIAGNOSTIC_BATTLES_LOG_TAIL_BYTES),
                });
            }

            if context.play_mode == PlayMode::Live
                && self.is_windows
                && let Ok(game_dir) = (self.find_game_dir)(FIXED_GAME_ID)
            {
                files.push(DiagnosticFile {
                    source: game_dir
                        .join("BepInEx")
                        .join("plugins")
                        .join("FfprBridge")
                        .join("version.txt"),
                    name: "game/version.txt".to_owned(),
                    tail_bytes: None,
                });
                files.push(DiagnosticFile {
                    source: game_dir.join("BepInEx").join("LogOutput.log"),
                    name: "game/LogOutput.log".to_owned(),
                    tail_bytes: Some(DIAGNOSTIC_BEPINEX_LOG_TAIL_BYTES),
                });
                let probe_dir = game_dir.join("BepInEx").join("ffpr");
                if let Some((probe_path, probe_name)) = newest_probe_file(&probe_dir) {
                    files.push(DiagnosticFile {
                        source: probe_path,
                        name: format!("game/{probe_name}"),
                        tail_bytes: Some(DIAGNOSTIC_PROBE_LOG_TAIL_BYTES),
                    });
                }
            }
            return files;
        }

        if context.play_mode == PlayMode::Live
            && self.is_windows
            && let Ok(game_dir) = (self.find_game_dir)(game_id)
        {
            files.push(DiagnosticFile {
                source: game_dir.join("BepInEx").join("LogOutput.log"),
                name: "game/LogOutput.log".to_owned(),
                tail_bytes: Some(DIAGNOSTIC_BEPINEX_LOG_TAIL_BYTES),
            });
        }
        files
    }
}
