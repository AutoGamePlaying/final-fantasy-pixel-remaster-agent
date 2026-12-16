//! External AGP game module for FINAL FANTASY I–VI Pixel Remaster (`docs/rust-plan.md` §2).
//!
//! Corresponds to TypeScript directory `src/host/`: exposes the FFPR planning and execution tool
//! surface over AGP's JSON-RPC 2.0 stdio protocol (`agp_game::serve_stdio`) and provides
//! developer subcommands such as `parity-dump`.

pub mod agp_module;
pub mod chapter_exec;
pub mod chapter_run;
pub mod cli;
pub mod convert_plan;
pub mod gate;
pub mod launch;
pub mod local_exec;
pub mod memory;
pub mod panel_data;
pub mod parity_chapter_facts;
pub mod parity_chapter_sim;
pub mod parity_data_gamedata;
pub mod parity_data_manifest;
pub mod parity_data_messages;
pub mod parity_flag_graph;
pub mod parity_plan_gate;
pub mod parity_plan_gate_data;
pub mod parity_script_summaries;
pub mod parity_sim_replay;
pub mod parity_skill_run;
pub mod planning;
pub mod preflight;
pub mod serve;
pub mod sim_io;
pub mod stepper;
pub mod tools;

#[cfg(test)]
mod agp_tests;

use agp_game::GameModule;
use serde_json::json;

use crate::cli::{ExecuteMode, GameKey};
pub use agp_module::{FfprModule, FfprModuleOptions};
pub use serve::{
    ChapterProgressSnapshot, RUNTIME_THREAD_STACK_BYTES, build_large_stack_runtime,
    read_chapter_progress_snapshot, run_on_large_stack, run_serve, serve_main,
    spawn_large_stack_thread, wait_for_shutdown_signal,
};

/// Formats the `tools/list` payload for `(game, execute)` as canonical parity JSON.
pub async fn parity_dump_tools(game: GameKey, execute: ExecuteMode) -> anyhow::Result<String> {
    let module = FfprModule::new(game, execute, None, None);
    let tools = module.list_tools().await?;
    let payload = json!({ "tools": tools });
    Ok(ffpr_data::parity::canonical_json(&payload))
}
