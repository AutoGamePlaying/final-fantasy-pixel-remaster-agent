//! End-to-end offline CLI smoke tests for the `ffpr-agent` binary (`--dry-run` and `module`).

use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

struct TempDir {
    path: PathBuf,
}

impl TempDir {
    fn new(label: &str) -> Self {
        let id = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let path = env::temp_dir().join(format!(
            "ffpr-agent-e2e-{label}-{}-{id}",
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

#[test]
fn dry_run_spawns_self_module_lists_planning_tools_and_hides_execute_tool() {
    let temp = TempDir::new("dry-run-ok");
    let agp_home = temp.path().join("agp-root");
    let deps_dir = agp_home
        .join("final-fantasy-pixel-remaster-agent")
        .join("deps");
    fs::create_dir_all(&deps_dir).expect("mkdir default deps");

    let output = Command::new(env!("CARGO_BIN_EXE_ffpr-agent"))
        .args(["--dry-run", "--game", "ff5", "--sim"])
        .env("AGP_HOME", &agp_home)
        .env_remove("FFPR_DEPS")
        .env_remove("DEEPSEEK_API_KEY")
        .output()
        .expect("run ffpr-agent --dry-run --game ff5 --sim");

    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "expected exit 0, got {:?}\nstdout:\n{stdout}\nstderr:\n{stderr}",
        output.status.code()
    );
    assert!(stdout.contains("deepseek:deepseek-flash"), "{stdout}");
    assert!(stdout.contains("游戏：ff5"), "{stdout}");
    assert!(
        stdout.contains("执行阶段工具：run_chapter_step"),
        "{stdout}"
    );
    assert!(stdout.contains("read_chapter_facts"), "{stdout}");
    assert!(stdout.contains("read_guide"), "{stdout}");
    assert!(stdout.contains("submit_chapter_plan"), "{stdout}");
    assert!(stdout.contains("chapter_status"), "{stdout}");
    assert!(!stdout.contains("dry-run-placeholder"), "{stdout}");
    assert!(!stderr.contains("dry-run-placeholder"), "{stderr}");
    assert!(!stdout.contains("网页面板："), "{stdout}");
    assert!(!stderr.contains("网页面板"), "{stderr}");
}

#[test]
fn module_subcommand_serves_help_and_rejects_parity_dump() {
    let help = Command::new(env!("CARGO_BIN_EXE_ffpr-agent"))
        .args(["module", "--help"])
        .output()
        .expect("run ffpr-agent module --help");
    assert!(help.status.success());
    let stderr = String::from_utf8_lossy(&help.stderr);
    assert!(stderr.contains("ffpr-module <ffN>"), "{stderr}");

    let parity = Command::new(env!("CARGO_BIN_EXE_ffpr-agent"))
        .args(["module", "parity-dump", "tools", "ff5"])
        .output()
        .expect("run ffpr-agent module parity-dump");
    assert!(!parity.status.success());
    let stderr = String::from_utf8_lossy(&parity.stderr);
    assert!(stderr.contains("不认识的参数「parity-dump」"), "{stderr}");
}
