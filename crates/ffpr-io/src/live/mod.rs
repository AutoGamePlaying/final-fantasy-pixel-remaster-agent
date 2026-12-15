//! Local Windows live-machine support: loopback bridge client and running-game detection.
//!
//! Corresponds to the local-only subset of `src/io/live/` (`docs/rust-plan.md` §1 & R5).

pub mod bridge;
pub mod launch;
pub mod live_io;
pub mod pilot;
pub mod running;

pub use bridge::{
    BridgeLink, BridgeLoadOptions, BridgeStream, CONNECT_TIMEOUT, DEFAULT_GAME_HOST_ROOT,
    DEFAULT_PORT, LinkError, QUERY_TIMEOUT, bridge_port,
};
pub use launch::{
    LaunchDecision, LaunchError, decide_launch, launch_and_wait_title, launch_game, wait_for_title,
};
pub use live_io::{LiveGameIO, WALKPATH_UNSUPPORTED};
pub use running::{GAME_EXES, RunningError, game_exe_name, running_games};
