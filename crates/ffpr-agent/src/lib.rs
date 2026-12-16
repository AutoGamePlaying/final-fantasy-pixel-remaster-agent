//! Standalone single-binary desktop host for FINAL FANTASY I–VI Pixel Remaster (`agp-host`
//! entry, task 181).
//!
//! `ffpr-agent` delegates windowing, CLI dispatch (`--console`, `--dry-run`, `--sim`, `module`),
//! single-instance locking, Windows integrity checks, API key management, and continuous round
//! control to `agp-host`, providing FFPR-specific game metadata, readiness checks, FF5 run
//! configuration, chapter progress snapshots, live panels, and the built-in stdio module server:
//! - [`entry`]: [`entry::FfprEntry`] implementing [`agp_host::HostEntry`] for FF1–FF6 (FF5
//!   playable; FF1–4 and FF6 launch-only).
//! - [`config`]: FF5 run configuration, embedded prompts, locked `deepseek-flash` provider setup,
//!   and `FFPR_DEPS` path resolution.
//! - [`panels`]: [`panels::FfprPanelSource`] supplying FF5's progress, plan, and Steam
//!   achievements panels to the native window.

pub mod config;
pub mod entry;
pub mod panels;

#[cfg(test)]
mod tests;
