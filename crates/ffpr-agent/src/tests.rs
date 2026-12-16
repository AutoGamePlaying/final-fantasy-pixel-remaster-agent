//! Unit tests for `ffpr-agent` (`FfprEntry` and FF5 configuration; offline, no network, no real game).

use std::collections::BTreeSet;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicU64, Ordering};

use agp_agent::{CompactionConfig, DEFAULT_TOOL_OUTPUT_MAX_BYTES};
use agp_arena::select_effective_provider;
use agp_core::{AgpPaths, SecretSource};
use agp_game::ToolCategory;
use agp_host::{DiagnosticFile, HostContext, HostEntry, PlayMode, SecretRequirement, SupportLevel};
use agp_llm::{ProviderKind, ReasoningEffort};
use agp_ui::panels::Tone;
use ffpr_data::shared::Env;
use ffpr_io::live::LaunchError;
use ffpr_module::ChapterProgressSnapshot;
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;

use crate::config::{
    BUDGET_MAX_MODEL_CALLS, BUDGET_MAX_TOKENS, BUDGET_MAX_WALL_CLOCK_SECONDS, DEEPSEEK_API_KEY_ENV,
    EXECUTE_MAX_STEPS, EXECUTE_MAX_WALL_CLOCK_SECONDS, EXECUTE_TOOL_NAME, FFPR_DEPS_ENV,
    FIXED_AGENT_NAME, FIXED_CHAPTER_ID, FIXED_GAME_ID, FIXED_MODEL, FIXED_PROVIDER_ID,
    PROJECT_NAME, SYSTEM_PROMPT, TASK_PROMPT, deps_dir_path, resolve_deps_dir,
};
use crate::entry::{
    APP_TITLE, DEEPSEEK_KEY_LABEL, FfprEntry, GAME_GROUP, LAUNCH_ONLY_REASON,
    progress_from_snapshot,
};

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        let id = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = env::temp_dir().join(format!(
            "ffpr-agent-test-{label}-{}-{id}",
            std::process::id()
        ));
        fs::create_dir_all(&path).expect("create test temp dir");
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

fn make_context(root: &Path, play_mode: PlayMode) -> HostContext {
    let paths = AgpPaths::from_root(root);
    let project_dir = paths.project_dir(PROJECT_NAME);
    HostContext {
        exe_path: PathBuf::from("/fake/bin/ffpr-agent"),
        paths,
        project_dir,
        play_mode,
    }
}

fn missing_game_dir(game: &str) -> Result<PathBuf, LaunchError> {
    Err(LaunchError::Message(format!("找不到 {game}")))
}

#[test]
fn app_games_and_model_declare_six_titles_and_locked_deepseek_flash() {
    let entry = FfprEntry::new();

    let app = entry.app();
    assert_eq!(app.project, PROJECT_NAME);
    assert_eq!(app.title, APP_TITLE);
    assert_eq!(app.version, env!("CARGO_PKG_VERSION"));

    let games = entry.games();
    assert_eq!(games.len(), 6);

    let expected = [
        ("ff1", "FF1", "最终幻想", false),
        ("ff2", "FF2", "最终幻想II", false),
        ("ff3", "FF3", "最终幻想III", false),
        ("ff4", "FF4", "最终幻想IV", false),
        ("ff5", "FF5", "最终幻想V", true),
        ("ff6", "FF6", "最终幻想VI", false),
    ];

    for (game, (id, short_title, title, playable)) in games.iter().zip(expected) {
        assert_eq!(game.id, id);
        assert_eq!(game.short_title, short_title);
        assert_eq!(game.title, title);
        assert_eq!(game.group.as_deref(), Some(GAME_GROUP));
        if playable {
            assert_eq!(game.support, SupportLevel::Playable);
        } else {
            assert_eq!(
                game.support,
                SupportLevel::LaunchOnly {
                    reason: LAUNCH_ONLY_REASON.to_owned(),
                }
            );
        }
    }

    let model = entry.model().expect("model setup");
    assert_eq!(model.provider_id, FIXED_PROVIDER_ID);
    assert_eq!(
        model.secret,
        Some(SecretRequirement {
            env_name: DEEPSEEK_API_KEY_ENV.to_owned(),
            label: DEEPSEEK_KEY_LABEL.to_owned(),
        })
    );
    assert_eq!(model.providers.providers.len(), 1);
    let provider = &model.providers.providers[0];
    assert_eq!(provider.id, "deepseek");
    assert_eq!(provider.kind, ProviderKind::OpenAiCompatible);
    assert_eq!(provider.base_url.as_str(), "https://api.deepseek.com/");
    assert_eq!(provider.model, "deepseek-flash");
    assert_eq!(provider.timeout_secs, 600);
    assert_eq!(provider.max_retries, 3);
    assert_eq!(
        provider.api_key,
        Some(SecretSource::Env {
            env: DEEPSEEK_API_KEY_ENV.to_owned(),
        })
    );
}

#[test]
fn module_builds_args_and_env_for_live_sim_ff5_and_other_titles() {
    let temp = TempDir::new("module-section");
    let live_ctx = make_context(temp.path(), PlayMode::Live);
    let sim_ctx = make_context(temp.path(), PlayMode::Simulated);

    // 1. Default FFPR_DEPS (<project_dir>/deps) is filled for FF5 even when the directory does
    //    not exist yet; other games receive no FFPR_DEPS.
    let default_entry = FfprEntry::with_test_hooks(Env::empty(), true, missing_game_dir);

    let ff5_live = default_entry
        .module(&live_ctx, "ff5")
        .expect("ff5 live module");
    assert_eq!(ff5_live.command, live_ctx.exe_path);
    assert_eq!(ff5_live.args, vec!["module", "ff5", "--execute", "live"]);
    assert_eq!(
        ff5_live.cwd.as_deref(),
        Some(live_ctx.project_dir.as_path())
    );
    assert_eq!(
        ff5_live.env.get(FFPR_DEPS_ENV).map(String::as_str),
        Some(live_ctx.project_dir.join("deps").to_string_lossy().as_ref())
    );
    assert_eq!(ff5_live.default_timeout_secs, None);

    let ff5_sim = default_entry
        .module(&sim_ctx, "ff5")
        .expect("ff5 sim module");
    assert_eq!(ff5_sim.args, vec!["module", "ff5", "--execute", "sim"]);
    assert!(ff5_sim.env.contains_key(FFPR_DEPS_ENV));

    let ff1_live = default_entry
        .module(&live_ctx, "ff1")
        .expect("ff1 live module");
    assert_eq!(ff1_live.args, vec!["module", "ff1", "--execute", "live"]);
    assert_eq!(
        ff1_live.cwd.as_deref(),
        Some(live_ctx.project_dir.as_path())
    );
    assert!(ff1_live.env.is_empty());

    let ff6_sim = default_entry
        .module(&sim_ctx, "ff6")
        .expect("ff6 sim module");
    assert_eq!(ff6_sim.args, vec!["module", "ff6", "--execute", "sim"]);
    assert!(ff6_sim.env.is_empty());

    // 2. Explicit FFPR_DEPS override is forwarded verbatim for FF5 even if missing on disk.
    let custom_deps = temp.path().join("nonexistent-deps");
    let custom_entry = FfprEntry::with_test_hooks(
        Env::from_pairs([(FFPR_DEPS_ENV, custom_deps.to_string_lossy().into_owned())]),
        true,
        missing_game_dir,
    );
    let ff5_custom = custom_entry
        .module(&live_ctx, "ff5")
        .expect("ff5 custom deps module");
    assert_eq!(
        ff5_custom.env.get(FFPR_DEPS_ENV).map(String::as_str),
        Some(custom_deps.to_string_lossy().as_ref())
    );
    let ff2_custom = custom_entry
        .module(&live_ctx, "ff2")
        .expect("ff2 ignores FFPR_DEPS");
    assert!(ff2_custom.env.is_empty());

    // 3. Unknown game id returns an EntryError.
    let err = default_entry
        .module(&live_ctx, "ff7")
        .expect_err("unknown game must fail");
    assert!(err.message.contains("ff7"), "{err}");
}

#[test]
fn run_config_matches_ff5_preset_and_rejects_other_games() {
    let temp = TempDir::new("run-config");
    let custom_deps = temp.path().join("custom-deps");
    let ctx = make_context(temp.path(), PlayMode::Live);
    let entry = FfprEntry::with_test_hooks(
        Env::from_pairs([(FFPR_DEPS_ENV, custom_deps.to_string_lossy().into_owned())]),
        true,
        missing_game_dir,
    );

    let cfg = entry.run_config(&ctx, "ff5").expect("ff5 run_config");
    let model = entry.model().expect("model setup");

    // [run]
    assert_eq!(cfg.run.game.as_str(), FIXED_GAME_ID);
    assert_eq!(cfg.run.chapter.as_str(), FIXED_CHAPTER_ID);
    assert_eq!(cfg.run.task, TASK_PROMPT);
    assert!(!cfg.run.task.trim().is_empty());
    assert!(cfg.run.task.contains("chapter_status"));
    assert_eq!(cfg.run.start_save, None);

    // [agent]
    assert_eq!(cfg.agent.name, FIXED_AGENT_NAME);
    assert_eq!(cfg.agent.system_prompt, SYSTEM_PROMPT);
    assert!(!cfg.agent.system_prompt.trim().is_empty());
    assert!(cfg.agent.system_prompt.contains("read_chapter_facts"));
    assert_eq!(cfg.agent.max_output_tokens, None);
    assert_eq!(cfg.agent.temperature, None);
    assert_eq!(cfg.agent.reasoning_effort, Some(ReasoningEffort::Max));
    assert_eq!(
        cfg.agent.tool_output_max_bytes,
        DEFAULT_TOOL_OUTPUT_MAX_BYTES
    );
    assert_eq!(cfg.agent.max_turns, None);
    assert_eq!(cfg.agent.compaction, Some(CompactionConfig::default()));

    // [provider]
    assert_eq!(cfg.provider.id, FIXED_PROVIDER_ID);
    assert_eq!(cfg.provider.model.as_deref(), Some(FIXED_MODEL));
    let effective =
        select_effective_provider(&model.providers, &cfg.provider).expect("effective provider");
    assert_eq!(effective.model, "deepseek-flash");

    // [module] matches entry.module()
    assert_eq!(
        cfg.module,
        entry.module(&ctx, "ff5").expect("matching module")
    );

    // [policy]
    let expected_categories =
        BTreeSet::from([ToolCategory::Data, ToolCategory::Plan, ToolCategory::Status]);
    assert_eq!(cfg.policy.categories, expected_categories);
    assert!(!cfg.policy.categories.contains(&ToolCategory::Action));

    // [budget]
    assert_eq!(cfg.budget.max_model_calls, Some(BUDGET_MAX_MODEL_CALLS));
    assert_eq!(cfg.budget.max_tokens, Some(BUDGET_MAX_TOKENS));
    assert_eq!(
        cfg.budget.max_wall_clock_seconds,
        Some(BUDGET_MAX_WALL_CLOCK_SECONDS)
    );
    assert!(cfg.budget.validate().is_ok());

    // [execute]
    let execute = cfg.execute.as_ref().expect("execute section");
    assert_eq!(execute.tool, EXECUTE_TOOL_NAME);
    assert_eq!(execute.max_steps, Some(EXECUTE_MAX_STEPS));
    assert_eq!(
        execute.max_wall_clock_seconds,
        Some(EXECUTE_MAX_WALL_CLOCK_SECONDS)
    );
    assert!(execute.validate().is_ok());

    // Simulated play mode switches only the module --execute argument.
    let sim_ctx = make_context(temp.path(), PlayMode::Simulated);
    let sim_cfg = entry.run_config(&sim_ctx, "ff5").expect("ff5 sim config");
    assert_eq!(
        sim_cfg.module.args,
        vec!["module", "ff5", "--execute", "sim"]
    );

    // Non-FF5 games return EntryError.
    let err = entry
        .run_config(&ctx, "ff1")
        .expect_err("ff1 must not produce a run_config");
    assert!(err.message.contains("暂不支持自动玩"), "{err}");
}

#[tokio::test]
async fn progress_reads_unstarted_in_progress_and_completed_ff5_states() {
    let temp = TempDir::new("progress");
    let ctx = make_context(temp.path(), PlayMode::Simulated);
    let deps_dir = ctx.project_dir.join("deps");
    let run_dir = deps_dir.join("run");
    fs::create_dir_all(&run_dir).expect("mkdir run");

    let entry = FfprEntry::with_test_hooks(Env::empty(), true, missing_game_dir);
    let cancel = CancellationToken::new();

    // 1. Not started yet (no chapter-progress-ff5.json).
    let unstarted = entry
        .progress(&ctx, "ff5", &cancel)
        .await
        .expect("unstarted progress");
    assert_eq!(unstarted.label, "第 1 章 · 已完成 0 站");
    assert!(!unstarted.finished);
    assert_eq!(unstarted.rank, vec![1, 0]);

    let progress_path = run_dir.join("chapter-progress-ff5.json");
    let write_progress = |chapter: i64, status: &str, statuses: &[&str]| {
        let stations: Vec<Value> = statuses
            .iter()
            .enumerate()
            .map(|(index, st)| {
                json!({
                    "index": index,
                    "target": { "kind": "map", "mapId": 100 },
                    "do": "move",
                    "status": st,
                    "note": "ok",
                })
            })
            .collect();
        let payload = json!({
            "game": "ff5",
            "chapter": chapter,
            "goal": "测试目标",
            "revision": 1,
            "startedAt": "2026-12-16T00:00:00Z",
            "updatedAt": "2026-12-16T00:01:00Z",
            "finishedAt": if status == "done" { Value::String("2026-12-16T00:02:00Z".to_owned()) } else { Value::Null },
            "status": status,
            "segment": 0,
            "segments": [{
                "section": "测试段",
                "stations": stations,
            }],
            "fallbacks": [],
            "previousException": null,
        });
        fs::write(&progress_path, payload.to_string()).expect("write chapter-progress-ff5.json");
    };

    // 2. In progress (chapter 2 running, 2 stations done/skipped).
    write_progress(
        2,
        "running",
        &["done", "skipped", "current", "pending", "failed"],
    );
    let in_progress = entry
        .progress(&ctx, "ff5", &cancel)
        .await
        .expect("in-progress");
    assert_eq!(in_progress.label, "第 2 章 · 已完成 2 站");
    assert!(!in_progress.finished);
    assert_eq!(in_progress.rank, vec![2, 2]);
    assert!(in_progress.rank > unstarted.rank);

    // 3. Chapter 23 completed -> finished = true, rank = [24, 0].
    write_progress(23, "done", &["done", "done"]);
    let completed = entry
        .progress(&ctx, "ff5", &cancel)
        .await
        .expect("completed progress");
    assert_eq!(completed.label, "已通关");
    assert!(completed.finished);
    assert_eq!(completed.rank, vec![24, 0]);
    assert!(completed.rank > in_progress.rank);

    // 4. Non-FF5 games return EntryError.
    let err = entry
        .progress(&ctx, "ff1", &cancel)
        .await
        .expect_err("ff1 progress must fail");
    assert!(err.message.contains("ff1"), "{err}");
}

#[test]
fn progress_rank_lexicographic_order_matches_advanced_from_across_all_pairs() {
    let samples = [
        ChapterProgressSnapshot {
            next_chapter: Some(1),
            completed_stations: 0,
        },
        ChapterProgressSnapshot {
            next_chapter: Some(1),
            completed_stations: 3,
        },
        ChapterProgressSnapshot {
            next_chapter: Some(2),
            completed_stations: 0,
        },
        ChapterProgressSnapshot {
            next_chapter: Some(2),
            completed_stations: 5,
        },
        ChapterProgressSnapshot {
            next_chapter: Some(23),
            completed_stations: 10,
        },
        ChapterProgressSnapshot {
            next_chapter: None,
            completed_stations: 0,
        },
        // Synthetic malformed snapshot with `next_chapter == None` and non-zero station count.
        ChapterProgressSnapshot {
            next_chapter: None,
            completed_stations: 2,
        },
    ];

    for &before in &samples {
        for &after in &samples {
            let before_rank = progress_from_snapshot(before).rank;
            let after_rank = progress_from_snapshot(after).rank;
            assert_eq!(
                after_rank > before_rank,
                after.advanced_from(before),
                "rank order diverged for before={before:?} ({before_rank:?}) -> after={after:?} ({after_rank:?})"
            );
        }
    }
}

#[tokio::test]
async fn readiness_simulated_mode_checks_ff5_deps_and_export_and_skips_install() {
    let temp = TempDir::new("readiness-sim");
    let ctx = make_context(temp.path(), PlayMode::Simulated);
    let cancel = CancellationToken::new();

    // 1. FF1 in simulated mode: only the simulated-mode neutral item.
    let entry_missing = FfprEntry::with_test_hooks(Env::empty(), false, missing_game_dir);
    let ff1_items = entry_missing.readiness(&ctx, "ff1", &cancel).await;
    assert_eq!(ff1_items.len(), 1);
    assert_eq!(ff1_items[0].label, "模拟模式：不检查游戏安装");
    assert_eq!(ff1_items[0].tone, Tone::Neutral);
    assert!(!ff1_items[0].blocking);

    // 2. FF5 in simulated mode with missing deps and missing export -> both Bad + blocking.
    let ff5_missing = entry_missing.readiness(&ctx, "ff5", &cancel).await;
    assert_eq!(ff5_missing.len(), 3);
    assert_eq!(ff5_missing[0].label, "模拟模式：不检查游戏安装");
    assert_eq!(ff5_missing[0].tone, Tone::Neutral);
    assert!(!ff5_missing[0].blocking);

    assert_eq!(ff5_missing[1].label, "运行数据目录");
    assert_eq!(ff5_missing[1].tone, Tone::Bad);
    assert!(ff5_missing[1].blocking);
    assert!(
        ff5_missing[1]
            .detail
            .as_deref()
            .unwrap_or("")
            .contains("找不到运行数据目录")
    );

    assert_eq!(ff5_missing[2].label, "游戏原始文件导出");
    assert_eq!(ff5_missing[2].tone, Tone::Bad);
    assert!(ff5_missing[2].blocking);
    assert_eq!(
        ff5_missing[2].detail.as_deref(),
        Some("用 ffpr-export 导出")
    );

    // 3. Create default `<project_dir>/deps` and default `<AGP root>/final-fantasy-pixel-remaster-export/export/ff5/export/manifest.json`.
    let default_deps = ctx.project_dir.join("deps");
    fs::create_dir_all(&default_deps).expect("mkdir default deps");
    let default_export = temp
        .path()
        .join("final-fantasy-pixel-remaster-export")
        .join("export")
        .join("ff5")
        .join("export");
    fs::create_dir_all(&default_export).expect("mkdir default export");
    fs::write(default_export.join("manifest.json"), "{}").expect("write manifest");

    let ff5_default_ok = entry_missing.readiness(&ctx, "ff5", &cancel).await;
    assert_eq!(ff5_default_ok.len(), 3);
    assert_eq!(ff5_default_ok[1].tone, Tone::Good);
    assert!(!ff5_default_ok[1].blocking);
    assert_eq!(
        ff5_default_ok[1].detail.as_deref(),
        Some(default_deps.display().to_string().as_str())
    );
    assert_eq!(ff5_default_ok[2].tone, Tone::Good);
    assert!(!ff5_default_ok[2].blocking);
    assert_eq!(
        ff5_default_ok[2].detail.as_deref(),
        Some(default_export.display().to_string().as_str())
    );

    // 4. Env overrides (`FFPR_DEPS` and `FFPR_GAME_EXPORT`) take precedence over defaults.
    let custom_deps = temp.path().join("env-deps");
    let custom_export_root = temp.path().join("env-export");
    let custom_export_dir = custom_export_root.join("ff5").join("export");
    fs::create_dir_all(&custom_deps).expect("mkdir custom deps");
    fs::create_dir_all(&custom_export_dir).expect("mkdir custom export");
    fs::write(custom_export_dir.join("manifest.json"), "{}").expect("write custom manifest");

    let entry_env = FfprEntry::with_test_hooks(
        Env::from_pairs([
            (FFPR_DEPS_ENV, custom_deps.to_string_lossy().into_owned()),
            (
                "FFPR_GAME_EXPORT",
                custom_export_root.to_string_lossy().into_owned(),
            ),
        ]),
        false,
        missing_game_dir,
    );
    let ff5_env_ok = entry_env.readiness(&ctx, "ff5", &cancel).await;
    assert_eq!(ff5_env_ok[1].tone, Tone::Good);
    assert_eq!(
        ff5_env_ok[1].detail.as_deref(),
        Some(custom_deps.display().to_string().as_str())
    );
    assert_eq!(ff5_env_ok[2].tone, Tone::Good);
    assert_eq!(
        ff5_env_ok[2].detail.as_deref(),
        Some(custom_export_dir.display().to_string().as_str())
    );

    // 5. Cancelled token returns empty promptly.
    let cancelled = CancellationToken::new();
    cancelled.cancel();
    assert!(
        entry_env
            .readiness(&ctx, "ff5", &cancelled)
            .await
            .is_empty()
    );
}

#[tokio::test]
async fn readiness_live_mode_handles_non_windows_install_and_bridge_checks() {
    let temp = TempDir::new("readiness-live");
    let ctx = make_context(temp.path(), PlayMode::Live);
    let cancel = CancellationToken::new();

    // 1. Non-Windows live mode returns a single blocking item.
    let non_win = FfprEntry::with_test_hooks(Env::empty(), false, missing_game_dir);
    let non_win_items = non_win.readiness(&ctx, "ff5", &cancel).await;
    assert_eq!(non_win_items.len(), 1);
    assert_eq!(non_win_items[0].label, "只能在 Windows 上打开游戏");
    assert_eq!(non_win_items[0].tone, Tone::Bad);
    assert!(non_win_items[0].blocking);

    // Prepare fake FF5 install dir, deps dir, and export dir for Windows-simulated tests.
    let game_dir = temp.path().join("steam-ff5");
    fs::create_dir_all(&game_dir).expect("mkdir fake game dir");
    let deps_dir = ctx.project_dir.join("deps");
    fs::create_dir_all(&deps_dir).expect("mkdir deps");
    let export_dir = temp
        .path()
        .join("final-fantasy-pixel-remaster-export")
        .join("export")
        .join("ff5")
        .join("export");
    fs::create_dir_all(&export_dir).expect("mkdir export");
    fs::write(export_dir.join("manifest.json"), "{}").expect("write manifest");

    // 2. Windows live + FF5 installed without bridge -> missing bridge is Bad + blocking.
    let game_dir_clone = game_dir.clone();
    let win_no_bridge = FfprEntry::with_test_hooks(Env::empty(), true, move |game| {
        if game == "ff5" {
            Ok(game_dir_clone.clone())
        } else {
            missing_game_dir(game)
        }
    });
    let no_bridge_items = win_no_bridge.readiness(&ctx, "ff5", &cancel).await;
    assert_eq!(no_bridge_items.len(), 4);
    assert_eq!(no_bridge_items[0].label, "游戏已安装");
    assert_eq!(no_bridge_items[0].tone, Tone::Good);
    assert_eq!(
        no_bridge_items[0].detail.as_deref(),
        Some(game_dir.display().to_string().as_str())
    );
    assert_eq!(no_bridge_items[1].label, "缺少桥插件");
    assert_eq!(no_bridge_items[1].tone, Tone::Bad);
    assert!(no_bridge_items[1].blocking);
    assert_eq!(no_bridge_items[2].tone, Tone::Good);
    assert_eq!(no_bridge_items[3].tone, Tone::Good);

    // 3. Install bridge version.txt (with UTF-8 BOM) -> all 4 items Good.
    let plugin_dir = game_dir.join("BepInEx").join("plugins").join("FfprBridge");
    fs::create_dir_all(&plugin_dir).expect("mkdir plugin dir");
    fs::write(plugin_dir.join("version.txt"), "\u{feff}0.14.11\r\n").expect("write version.txt");

    let all_ok = win_no_bridge.readiness(&ctx, "ff5", &cancel).await;
    assert_eq!(all_ok.len(), 4);
    assert_eq!(all_ok[0].label, "游戏已安装");
    assert_eq!(all_ok[1].label, "桥插件 0.14.11");
    assert_eq!(all_ok[1].tone, Tone::Good);
    assert!(!all_ok[1].blocking);
    assert!(
        all_ok
            .iter()
            .all(|item| item.tone == Tone::Good && !item.blocking)
    );

    // 4. Windows live + FF1 missing -> single blocking item with Chinese title.
    let ff1_missing = win_no_bridge.readiness(&ctx, "ff1", &cancel).await;
    assert_eq!(ff1_missing.len(), 1);
    assert_eq!(ff1_missing[0].label, "没找到游戏");
    assert_eq!(ff1_missing[0].tone, Tone::Bad);
    assert!(ff1_missing[0].blocking);
    assert_eq!(
        ff1_missing[0].detail.as_deref(),
        Some("请先在 Steam 里安装《最终幻想》")
    );

    // 5. Windows live + FF5 missing -> "没找到游戏" with Chinese title + deps + export.
    let win_missing_all = FfprEntry::with_test_hooks(Env::empty(), true, missing_game_dir);
    let ff5_missing = win_missing_all.readiness(&ctx, "ff5", &cancel).await;
    assert_eq!(ff5_missing.len(), 3);
    assert_eq!(ff5_missing[0].label, "没找到游戏");
    assert_eq!(ff5_missing[0].tone, Tone::Bad);
    assert!(ff5_missing[0].blocking);
    assert_eq!(
        ff5_missing[0].detail.as_deref(),
        Some("请先在 Steam 里安装《最终幻想V》")
    );
    assert_eq!(ff5_missing[1].label, "运行数据目录");
    assert_eq!(ff5_missing[2].label, "游戏原始文件导出");
}

#[tokio::test]
async fn panels_are_provided_only_for_ff5_and_honor_play_mode() {
    let temp = TempDir::new("panels-entry");
    let sim_ctx = make_context(temp.path(), PlayMode::Simulated);
    let live_ctx = make_context(temp.path(), PlayMode::Live);
    let entry = FfprEntry::with_test_hooks(Env::empty(), true, missing_game_dir);
    let cancel = CancellationToken::new();

    for other in ["ff1", "ff2", "ff3", "ff4", "ff6"] {
        assert!(entry.panels(&sim_ctx, other).is_none(), "game {other}");
        assert!(entry.panels(&live_ctx, other).is_none(), "game {other}");
    }

    let ff5_sim = entry.panels(&sim_ctx, "ff5").expect("ff5 sim panel source");
    let panels = ff5_sim.panels(&cancel).await.expect("read sim panels");
    assert_eq!(panels.len(), 3);
    assert_eq!(panels[0].id, "progress");
    assert_eq!(panels[1].id, "plan");
    assert_eq!(panels[2].id, "achievements");
    assert!(entry.panels(&live_ctx, "ff5").is_some());
}

#[test]
fn serve_module_handles_help_and_rejects_parity_dump() {
    let entry = FfprEntry::new();
    assert_eq!(
        entry.serve_module(vec!["--help".to_owned()]),
        ExitCode::SUCCESS
    );
    assert_eq!(
        entry.serve_module(vec![
            "parity-dump".to_owned(),
            "tools".to_owned(),
            "ff5".to_owned(),
        ]),
        ExitCode::FAILURE
    );
}

#[test]
fn resolve_deps_dir_precedence_and_errors() {
    let temp = TempDir::new("deps");
    let project_dir = temp.path().join("project");
    let default_deps = project_dir.join("deps");
    let env_deps = temp.path().join("custom-deps");
    fs::create_dir_all(&default_deps).expect("mkdir default deps");
    fs::create_dir_all(&env_deps).expect("mkdir env deps");

    // 0. Pure path helper resolves without requiring disk existence.
    let missing_path = temp.path().join("does-not-exist");
    assert_eq!(
        deps_dir_path(Some(missing_path.to_str().expect("utf8")), &project_dir),
        missing_path
    );
    assert_eq!(deps_dir_path(Some("   "), &project_dir), default_deps);
    assert_eq!(deps_dir_path(None, &project_dir), default_deps);

    // 1. Env var takes precedence over `<project_dir>/deps`.
    let resolved = resolve_deps_dir(Some(env_deps.to_str().expect("utf8")), &project_dir)
        .expect("env deps should win");
    assert_eq!(resolved, env_deps);

    // 2. Empty/whitespace env var falls back to `<project_dir>/deps`.
    let fallback_none = resolve_deps_dir(None, &project_dir).expect("default deps");
    assert_eq!(fallback_none, default_deps);
    let fallback_blank = resolve_deps_dir(Some("   "), &project_dir).expect("blank falls back");
    assert_eq!(fallback_blank, default_deps);

    // 3. Missing env directory produces a clear Chinese error mentioning FFPR_DEPS.
    let err = resolve_deps_dir(Some(missing_path.to_str().expect("utf8")), &project_dir)
        .expect_err("missing env deps must fail");
    let msg = err.to_string();
    assert!(msg.contains("FFPR_DEPS"), "{msg}");
    assert!(msg.contains("不存在"), "{msg}");

    // 4. File instead of directory fails.
    let regular_file = temp.path().join("not-a-dir");
    fs::write(&regular_file, "x").expect("write file");
    let err = resolve_deps_dir(Some(regular_file.to_str().expect("utf8")), &project_dir)
        .expect_err("regular file must fail");
    assert!(err.to_string().contains("不是目录"), "{err}");

    // 5. Missing default `<project_dir>/deps` fails with Chinese guidance.
    let empty_project = temp.path().join("empty-project");
    let err = resolve_deps_dir(None, &empty_project).expect_err("missing default deps must fail");
    let msg = err.to_string();
    assert!(msg.contains("找不到运行数据目录"), "{msg}");
    assert!(msg.contains("FFPR_DEPS"), "{msg}");
}

#[test]
fn diagnostic_files_covers_ff5_live_sim_and_other_titles() {
    const MIB: u64 = 1024 * 1024;
    let temp = TempDir::new("diagnostics");
    let live_ctx = make_context(temp.path(), PlayMode::Live);
    let sim_ctx = make_context(temp.path(), PlayMode::Simulated);
    let deps_dir = live_ctx.project_dir.join("deps");
    let run_dir = deps_dir.join("run");
    fs::create_dir_all(&run_dir).expect("mkdir run");

    let ff5_dir = temp.path().join("steam-ff5");
    let ff1_dir = temp.path().join("steam-ff1");
    let probe_dir = ff5_dir.join("BepInEx").join("ffpr");
    let plugin_dir = ff5_dir.join("BepInEx").join("plugins").join("FfprBridge");
    fs::create_dir_all(&probe_dir).expect("mkdir probe dir");
    fs::create_dir_all(&plugin_dir).expect("mkdir plugin dir");
    fs::create_dir_all(ff1_dir.join("BepInEx")).expect("mkdir ff1 BepInEx");

    fs::write(plugin_dir.join("version.txt"), "0.14.12").expect("write version.txt");
    fs::write(ff5_dir.join("BepInEx").join("LogOutput.log"), "ff5 log").expect("write ff5 log");
    fs::write(ff1_dir.join("BepInEx").join("LogOutput.log"), "ff1 log").expect("write ff1 log");

    // Two probe files: older written first, newer has later timestamp name (and later mtime).
    let older_probe = probe_dir.join("probe-20261215-080000.jsonl");
    let newer_probe = probe_dir.join("probe-20261216-090000.jsonl");
    fs::write(&older_probe, "{}\n").expect("write older probe");
    std::thread::sleep(std::time::Duration::from_millis(20));
    fs::write(&newer_probe, "{}\n").expect("write newer probe");

    let ff5_clone = ff5_dir.clone();
    let ff1_clone = ff1_dir.clone();
    let entry = FfprEntry::with_test_hooks(Env::empty(), true, move |game| match game {
        "ff5" => Ok(ff5_clone.clone()),
        "ff1" => Ok(ff1_clone.clone()),
        other => missing_game_dir(other),
    });

    // 1. FF5 in Live mode without battles-ff5.jsonl -> 6 files (3 run files + 3 BepInEx files).
    let live_no_battles = entry.diagnostic_files(&live_ctx, "ff5");
    assert_eq!(
        live_no_battles,
        vec![
            DiagnosticFile {
                source: run_dir.join("run-ff5.jsonl"),
                name: "game/run-ff5.jsonl".to_owned(),
                tail_bytes: Some(20 * MIB),
            },
            DiagnosticFile {
                source: run_dir.join("chapter-progress-ff5.json"),
                name: "game/chapter-progress-ff5.json".to_owned(),
                tail_bytes: None,
            },
            DiagnosticFile {
                source: run_dir.join("chapter-plan-ff5.json"),
                name: "game/chapter-plan-ff5.json".to_owned(),
                tail_bytes: None,
            },
            DiagnosticFile {
                source: plugin_dir.join("version.txt"),
                name: "game/version.txt".to_owned(),
                tail_bytes: None,
            },
            DiagnosticFile {
                source: ff5_dir.join("BepInEx").join("LogOutput.log"),
                name: "game/LogOutput.log".to_owned(),
                tail_bytes: Some(10 * MIB),
            },
            DiagnosticFile {
                source: newer_probe.clone(),
                name: "game/probe-20261216-090000.jsonl".to_owned(),
                tail_bytes: Some(20 * MIB),
            },
        ]
    );

    // 2. Create battles-ff5.jsonl -> FF5 Live now includes battles-ff5.jsonl (5 MB tail).
    let battles_path = run_dir.join("battles-ff5.jsonl");
    fs::write(&battles_path, "{}\n").expect("write battles-ff5.jsonl");
    let live_with_battles = entry.diagnostic_files(&live_ctx, "ff5");
    assert_eq!(live_with_battles.len(), 7);
    assert_eq!(
        live_with_battles[3],
        DiagnosticFile {
            source: battles_path.clone(),
            name: "game/battles-ff5.jsonl".to_owned(),
            tail_bytes: Some(5 * MIB),
        }
    );

    // 3. FF5 in Simulated mode -> only the 4 `<deps>/run/` files, no BepInEx game-dir files.
    let sim_files = entry.diagnostic_files(&sim_ctx, "ff5");
    assert_eq!(
        sim_files,
        vec![
            DiagnosticFile {
                source: run_dir.join("run-ff5.jsonl"),
                name: "game/run-ff5.jsonl".to_owned(),
                tail_bytes: Some(20 * MIB),
            },
            DiagnosticFile {
                source: run_dir.join("chapter-progress-ff5.json"),
                name: "game/chapter-progress-ff5.json".to_owned(),
                tail_bytes: None,
            },
            DiagnosticFile {
                source: run_dir.join("chapter-plan-ff5.json"),
                name: "game/chapter-plan-ff5.json".to_owned(),
                tail_bytes: None,
            },
            DiagnosticFile {
                source: battles_path,
                name: "game/battles-ff5.jsonl".to_owned(),
                tail_bytes: Some(5 * MIB),
            },
        ]
    );

    // 4. Non-FF5 title with installed game dir (Live) -> only BepInEx/LogOutput.log.
    let ff1_live = entry.diagnostic_files(&live_ctx, "ff1");
    assert_eq!(
        ff1_live,
        vec![DiagnosticFile {
            source: ff1_dir.join("BepInEx").join("LogOutput.log"),
            name: "game/LogOutput.log".to_owned(),
            tail_bytes: Some(10 * MIB),
        }]
    );

    // 5. Non-FF5 title without installed game dir (or in Sim mode) -> empty.
    assert!(entry.diagnostic_files(&live_ctx, "ff2").is_empty());
    assert!(entry.diagnostic_files(&sim_ctx, "ff1").is_empty());
}
