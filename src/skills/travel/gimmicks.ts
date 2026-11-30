/**
 * Map gimmicks used by travel (docs/game-split.md §2.2 `isExitCell`, §3.1 `rideAt`, §4
 * `skills/travel/gimmicks`). Lifts change the map by pressing, not by walking onto an exit;
 * an exit cell is recognised from data so a hop that lands on one does not walk further.
 */

import type { Cell, GameData, LocatedExit } from "../../data/index.ts";
import type { GameIO } from "../../io/index.ts";
import { rideAt, type RideOutcome } from "../move/index.ts";

function sameCell(left: Cell, right: Cell): boolean {
  return left[0] === right[0] && left[1] === right[1];
}

/** Every static exit on one cell; repeated rows are kept for the caller to disambiguate. */
export function exitsAt(data: GameData, mapId: number, cell: Cell): readonly LocatedExit[] {
  return data.exits.filter((exit) => exit.mapId === mapId && sameCell(exit.cell, cell));
}

/** Whether this cell is an exit, so an arrival here is already as far as the trip goes. */
export function isExitCell(data: GameData, mapId: number, cell: Cell): boolean {
  return data.exits.some((exit) => exit.mapId === mapId && sameCell(exit.cell, cell));
}

/** Take one lift/lift-like map change; the same behaviour as `skills/move/gimmicks.rideAt`. */
export async function takeRide(io: GameIO, cell: Cell, direction: string): Promise<RideOutcome> {
  return await rideAt(io, cell, direction);
}
