//! L3 interaction primitives: types, stand-cell calculation with facing-verified confirm inputs,
//! before/after action evidence and `interact_at` (`docs/game-split.md` §4 and §5 task G).
//!
//! Corresponds to TypeScript directory `src/skills/interact/` (`docs/rust-plan.md` §2).

pub mod evidence;
#[allow(clippy::module_inception)]
pub mod interact;
pub mod stands;
pub mod types;

pub use evidence::*;
pub use interact::*;
pub use stands::*;
pub use types::*;
