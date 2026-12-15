//! Public walking model, planner, and single-segment walk execution (`docs/game-split.md` §3.1,
//! §4 and §5 tasks B and E): position and map-feature reading, one move's session, path
//! conversion, cell planning, and `walkpath` execution. Gimmicks and cross-map navigation are
//! added in task 148.
//!
//! Corresponds to TypeScript directory `src/skills/move/` (`docs/rust-plan.md` §2).

pub mod gimmicks;
pub mod navigate;
pub mod path;
pub mod plan;
pub mod read;
pub mod session;
pub mod types;
pub mod walk;

pub use gimmicks::*;
pub use navigate::*;
pub use path::*;
pub use plan::*;
pub use read::*;
pub use session::*;
pub use types::*;
pub use walk::*;
