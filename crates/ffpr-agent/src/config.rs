//! FF5 run configuration, DeepSeek provider configuration, and `FFPR_DEPS` path resolution.
//!
//! Mirrors `pack/agents/ff5-live.toml` directly in Rust so `ffpr-agent` runs as a single
//! standalone binary without `pack.toml`, agent TOML files, or `providers.toml`.

use std::collections::BTreeSet;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use agp_agent::{CompactionConfig, DEFAULT_TOOL_OUTPUT_MAX_BYTES, ExecuteConfig};
use agp_arena::run_config::{
    AgentSection, ModuleSection, PolicySection, ProviderSection, RunConfig, RunSection,
};
use agp_core::{Budget, ChapterId, GameId};
use agp_game::ToolCategory;
use agp_llm::{ProvidersFile, ReasoningEffort};
use anyhow::{Context, Result, bail};

/// Project directory name under the unified AGP root (`<AGP_ROOT>/final-fantasy-pixel-remaster-agent`).
pub const PROJECT_NAME: &str = "final-fantasy-pixel-remaster-agent";

/// Environment variable naming the FFPR runtime data directory.
pub const FFPR_DEPS_ENV: &str = "FFPR_DEPS";

/// Environment variable storing the DeepSeek API key.
pub const DEEPSEEK_API_KEY_ENV: &str = "DEEPSEEK_API_KEY";

/// Fixed playable AGP game identifier (FF5).
pub const FIXED_GAME_ID: &str = "ff5";

/// Fixed chapter identifier (matches the `ff5-live` preset id).
pub const FIXED_CHAPTER_ID: &str = "ff5-live";

/// Display name recorded in run logs and results.
pub const FIXED_AGENT_NAME: &str = "FF5 接着玩";

/// Fixed LLM provider identifier.
pub const FIXED_PROVIDER_ID: &str = "deepseek";

/// Fixed LLM model name. Project hard rule: AI players always use `deepseek-flash` with no override.
pub const FIXED_MODEL: &str = "deepseek-flash";

/// Framework-driven execution tool exposed by `ffpr-module --execute live|sim`.
pub const EXECUTE_TOOL_NAME: &str = "run_chapter_step";

/// Planning budget ceilings matching `pack/agents/ff5-live.toml`.
pub const BUDGET_MAX_MODEL_CALLS: u64 = 150;
pub const BUDGET_MAX_TOKENS: u64 = 20_000_000;
pub const BUDGET_MAX_WALL_CLOCK_SECONDS: u64 = 7_200;

/// Execution-phase ceilings matching `pack/agents/ff5-live.toml`.
pub const EXECUTE_MAX_STEPS: u64 = 500;
pub const EXECUTE_MAX_WALL_CLOCK_SECONDS: u64 = 21_600;

/// Embedded system prompt (filename kept as-is; contents apply to every chapter).
pub const SYSTEM_PROMPT: &str = include_str!("../../../pack/agents/prompts/ff5-ch1-plan-system.md");

/// Embedded initial task prompt for continuing FF5 chapter by chapter.
pub const TASK_PROMPT: &str = include_str!("../../../pack/agents/prompts/ff5-plan-task.md");

const DEEPSEEK_PROVIDERS_TOML: &str = r#"
[[providers]]
id = "deepseek"
kind = "openai_compatible"
base_url = "https://api.deepseek.com"
model = "deepseek-flash"
timeout_secs = 600
max_retries = 3
api_key = { env = "DEEPSEEK_API_KEY" }
"#;

/// Computes the candidate FFPR runtime data directory (`FFPR_DEPS` when non-empty, else
/// `<project_dir>/deps`) without checking whether the directory exists on disk.
pub fn deps_dir_path(env_value: Option<&str>, project_dir: &Path) -> PathBuf {
    match env_value.map(str::trim).filter(|value| !value.is_empty()) {
        Some(raw) => PathBuf::from(raw),
        None => project_dir.join("deps"),
    }
}

/// Resolves and validates the FFPR runtime data directory: uses `env_value` when non-empty,
/// otherwise `<project_dir>/deps`, and verifies that the path exists and is a directory.
pub fn resolve_deps_dir(env_value: Option<&str>, project_dir: &Path) -> Result<PathBuf> {
    let default_dir = project_dir.join("deps");
    let trimmed = env_value.map(str::trim).filter(|value| !value.is_empty());
    let from_env = trimmed.is_some();
    let candidate = deps_dir_path(trimmed, project_dir);

    match fs::metadata(&candidate) {
        Ok(meta) if meta.is_dir() => Ok(candidate),
        Ok(_) => {
            if from_env {
                bail!(
                    "检查运行数据目录失败：环境变量 {FFPR_DEPS_ENV} 指向的 `{}` 不是目录。请将其改为有效的运行数据目录，或取消设置以使用默认目录 `{}`。",
                    candidate.display(),
                    default_dir.display()
                );
            }
            bail!(
                "检查运行数据目录失败：默认运行数据路径 `{}` 存在但不是目录。请修复该路径，或设置环境变量 {FFPR_DEPS_ENV} 指向已有目录。",
                candidate.display()
            );
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            if from_env {
                bail!(
                    "检查运行数据目录失败：环境变量 {FFPR_DEPS_ENV} 指向的目录 `{}` 不存在。请检查路径是否正确，或先准备好运行数据目录。",
                    candidate.display()
                );
            }
            bail!(
                "检查运行数据目录失败：找不到运行数据目录 `{}`。请先把 FFPR 运行数据放到该目录，或设置环境变量 {FFPR_DEPS_ENV} 指向已有目录。",
                candidate.display()
            );
        }
        Err(err) => {
            bail!(
                "检查运行数据目录失败：无法访问目录 `{}`（{err}）。请检查目录权限后重试。",
                candidate.display()
            );
        }
    }
}

/// Builds the single-provider in-memory [`ProvidersFile`] locked to `deepseek` / `deepseek-flash`.
pub fn build_providers() -> Result<ProvidersFile> {
    ProvidersFile::from_toml_str(DEEPSEEK_PROVIDERS_TOML)
        .context("构造内置 DeepSeek 提供方配置失败")
}

/// Builds the complete FF5 [`RunConfig`] equivalent to `pack/agents/ff5-live.toml`, embedding the
/// provided `[module]` section.
pub fn build_run_config(module: ModuleSection) -> Result<RunConfig> {
    let game = GameId::new(FIXED_GAME_ID).context("构造游戏标识 ff5 失败")?;
    let chapter = ChapterId::new(FIXED_CHAPTER_ID).context("构造章节标识 ff5-live 失败")?;

    let categories = BTreeSet::from([ToolCategory::Data, ToolCategory::Plan, ToolCategory::Status]);

    Ok(RunConfig {
        run: RunSection {
            game,
            chapter,
            task: TASK_PROMPT.to_owned(),
            start_save: None,
        },
        agent: AgentSection {
            name: FIXED_AGENT_NAME.to_owned(),
            system_prompt: SYSTEM_PROMPT.to_owned(),
            max_output_tokens: None,
            temperature: None,
            reasoning_effort: Some(ReasoningEffort::Max),
            tool_output_max_bytes: DEFAULT_TOOL_OUTPUT_MAX_BYTES,
            max_turns: None,
            compaction: Some(CompactionConfig::default()),
        },
        provider: ProviderSection {
            id: FIXED_PROVIDER_ID.to_owned(),
            model: Some(FIXED_MODEL.to_owned()),
        },
        module,
        policy: PolicySection { categories },
        budget: Budget {
            max_model_calls: Some(BUDGET_MAX_MODEL_CALLS),
            max_tokens: Some(BUDGET_MAX_TOKENS),
            max_wall_clock_seconds: Some(BUDGET_MAX_WALL_CLOCK_SECONDS),
        },
        execute: Some(ExecuteConfig {
            tool: EXECUTE_TOOL_NAME.to_owned(),
            max_steps: Some(EXECUTE_MAX_STEPS),
            max_wall_clock_seconds: Some(EXECUTE_MAX_WALL_CLOCK_SECONDS),
        }),
    })
}
