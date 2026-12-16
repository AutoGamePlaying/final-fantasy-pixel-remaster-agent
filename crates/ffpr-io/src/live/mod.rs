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
    DEFAULT_PORT, LinkError, QUERY_TIMEOUT, RECENT_INPUT_LIMIT, RecentInput, RecentInputBuffer,
    bridge_port,
};
pub use launch::{
    LaunchDecision, LaunchError, decide_launch, installed_bridge_version,
    installed_bridge_version_in_dir, latest_probe_name, latest_probe_name_in_dir,
    launch_and_wait_title, launch_game, probe_reached_title, wait_for_title,
    wait_for_title_any_version,
};
pub use live_io::{LiveGameIO, WALKPATH_UNSUPPORTED};
pub use running::{GAME_EXES, RunningError, game_exe_name, running_games};
