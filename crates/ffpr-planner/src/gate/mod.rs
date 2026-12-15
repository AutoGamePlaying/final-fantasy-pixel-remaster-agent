//! The submit gate for chapter plan v2 (`docs/migration-plan.md` §2 and §4, `docs/rust-plan.md`
//! §2): data-backed reference, reachability, story-flag, boss, shop, choice, skip and required
//! story checks, plus the fake-game pre-run contract and clarifying text.
//!
//! Corresponds to `src/planner/gate/`.

pub mod check;
pub mod context;
pub mod flags;
pub mod preflight;
pub mod reachability;
pub mod reference;
pub mod required;
pub mod skipped;
pub mod types;

pub use check::{check_plan_against_data, format_gate_problem};
pub use preflight::*;
pub use types::*;

#[cfg(test)]
mod tests;
