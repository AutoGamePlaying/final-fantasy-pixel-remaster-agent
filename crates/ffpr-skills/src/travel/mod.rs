//! Cross-map travel and vehicles (`docs/game-split.md` §3.2 `skills/travel.ts`, §4
//! `skills/travel` and §5 task H): the map graph, live vehicle state, lifts, doors, event
//! attribution and diagnostics. Static connectivity is data only; per-trip failures and observed
//! landings stay in the trip result.
//!
//! Corresponds to TypeScript directory `src/skills/travel/` (`docs/rust-plan.md` §2).

pub mod detour;
pub mod diagnostics;
pub mod doors;
pub mod events;
pub mod gimmicks;
pub mod graph;
#[allow(clippy::module_inception)]
pub mod travel;
pub mod types;
pub mod vehicles;

pub use detour::*;
pub use diagnostics::*;
pub use doors::*;
pub use events::*;
pub use gimmicks::*;
pub use graph::*;
pub use travel::*;
pub use types::*;
pub use vehicles::*;
