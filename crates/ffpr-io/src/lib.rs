//! Game I/O layer for FFPR: `GameIO` interface, reply types, event stream, offline fake game
//! simulator, and local Windows live bridge client.
//!
//! Corresponds to TypeScript directory `src/io/` (`docs/rust-plan.md` §2).

pub mod client;
pub mod live;
pub mod recording;
pub mod replies;
pub mod sim;
pub mod stream;
pub mod types;

pub use client::*;
pub use replies::*;
pub use stream::*;
pub use types::*;
