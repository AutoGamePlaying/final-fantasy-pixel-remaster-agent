//! Battle execution loop (task 14): reading the battle menu, deciding and pressing each
//! character's action, target selection, fleeing, the whole fight loop, held items, and the
//! regular-battle entry that records the fight and patches the party up afterwards.
//!
//! Corresponds to TypeScript `src/skills/battle/fight/index.ts` (`docs/migration-plan.md` §3 and
//! §6 M5).

pub mod act;
pub mod after;
#[allow(clippy::module_inception)]
pub mod fight;
pub mod flee;
pub mod items;
pub mod poll;
pub mod regular;
pub mod state;
pub mod target;
pub mod types;

#[cfg(test)]
mod tests;

pub use act::*;
pub use after::*;
pub use fight::*;
pub use flee::*;
pub use items::*;
pub use poll::*;
pub use regular::*;
pub use state::*;
pub use target::*;
pub use types::*;
