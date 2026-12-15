//! Offline fake game simulator (`docs/migration-plan.md` §2 principle 1, §6 M4;
//! `docs/rust-plan.md` §2 R2).
//!
//! Corresponds to TypeScript `src/io/sim/index.ts`. This module owns the fake game's state
//! contract (`types`), single mutable state (`state`), and read-only data repository
//! (`repository`); field, battle, menus, story, and `GameIO` assembly modules build on top of
//! them. `ffpr_io` does not re-export `sim` at the crate root; upper layers that assemble a
//! simulator import `ffpr_io::sim` directly.

pub mod battle;
pub mod effects;
pub mod events;
pub mod field;
pub mod game_io;
pub mod interactions;
pub mod jumps;
pub mod menus;
pub mod puppets;
pub mod queries;
pub mod repository;
pub mod shop;
pub mod start;
pub mod state;
pub mod story;
pub mod types;
pub mod vehicles;

#[cfg(test)]
pub(crate) mod testing;

pub use game_io::*;
pub use menus::*;
pub use puppets::*;
pub use queries::*;
pub use repository::*;
pub use shop::*;
pub use start::*;
pub use state::*;
pub use story::*;
pub use types::*;
pub use vehicles::*;
