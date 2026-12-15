//! Grinding primitives (docs/game-split.md §3.3 `skills/grind.ts`, §4 `skills/grind` and §5
//! task I): snapshots and budgets, nearby walk targets, target progress/availability and the
//! grind loop. Other skills and the runner import this index only.
//!
//! Corresponds to TypeScript `src/skills/grind/` (`docs/rust-plan.md` §2).

#[allow(clippy::module_inception)]
pub mod loop_;
pub mod state;
pub mod targets;
pub mod walk;

pub use loop_::*;
pub use state::*;
pub use targets::*;
pub use walk::*;
