//! Map gimmicks used by travel (`docs/game-split.md` §2.2 `isExitCell`, §3.1 `rideAt`, §4
//! `skills/travel/gimmicks`). Lifts change the map by pressing, not by walking onto an exit;
//! an exit cell is recognised from data so a hop that lands on one does not walk further.
//!
//! Corresponds to TypeScript `src/skills/travel/gimmicks.ts`.

use ffpr_data::{Cell, GameData, LocatedExit};
use ffpr_io::GameIO;
use tokio_util::sync::CancellationToken;

use crate::move_::{MoveError, RideOutcome, ride_at};

fn same_cell(left: Cell, right: Cell) -> bool {
    left[0] == right[0] && left[1] == right[1]
}

/// Every static exit on one cell; repeated rows are kept for the caller to disambiguate.
pub fn exits_at(data: &GameData, map_id: i64, cell: Cell) -> Vec<&LocatedExit> {
    data.exits
        .iter()
        .filter(|exit| exit.map_id == map_id && same_cell(exit.cell, cell))
        .collect()
}

/// Whether this cell is an exit, so an arrival here is already as far as the trip goes.
pub fn is_exit_cell(data: &GameData, map_id: i64, cell: Cell) -> bool {
    data.exits
        .iter()
        .any(|exit| exit.map_id == map_id && same_cell(exit.cell, cell))
}

/// Take one lift/lift-like map change; the same behaviour as `skills/move/gimmicks.rideAt`.
pub async fn take_ride(
    io: &dyn GameIO,
    cancel: &CancellationToken,
    cell: Cell,
    direction: &str,
) -> Result<RideOutcome, MoveError> {
    ride_at(io, cancel, cell, direction, None).await
}
