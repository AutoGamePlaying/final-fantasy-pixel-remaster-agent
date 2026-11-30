/**
 * Vehicles in the offline fake game (docs/migration-plan.md §2 principle 1, §4 `vehicles` and
 * §6 M4). Boarding stands on the parked vehicle's cell; leaving a sea vehicle steps onto a
 * walkable neighbour and leaves the vehicle where it floats. Terrain checks stay in the
 * repository so this module only owns the party/vehicle relation.
 */

import { mapLayerAt, type CellTuple } from "../../data/index.ts";
import type { Vehicle } from "../replies/vehicles.ts";
import type { GameRepository } from "./repository.ts";
import type { GameState } from "./state.ts";
import type { Facing, GameStateSnapshot, TravelMode, VehicleKind, VehicleState } from "./types.ts";

const TYPE_NAMES: Readonly<Record<VehicleKind, string>> = {
  chocobo: "YellowChocobo",
  blackChocobo: "BlackChocobo",
  ship: "Ship",
  drake: "Drake",
  airship: "Airship",
  submarine: "Submarine",
};

const DIRECTION_VALUES: Readonly<Record<Facing, number>> = {
  Up: 0,
  Right: 1,
  Down: 2,
  Left: 3,
};

// A sea vehicle is left where it floats; the party steps to the first walkable neighbour.
const DISMOUNT_OFFSETS: readonly CellTuple[] = [
  [0, -1],
  [1, 0],
  [0, 1],
  [-1, 0],
];

export function travelMode(snapshot: GameStateSnapshot): TravelMode {
  const vehicle = snapshot.vehicle;
  if (vehicle?.riding === true) return vehicle.kind;
  return "walk";
}

export function sameCell(left: CellTuple, right: CellTuple): boolean {
  return left[0] === right[0] && left[1] === right[1];
}

export function vehicleTypeName(kind: VehicleKind): string {
  return TYPE_NAMES[kind];
}

/** Keep a riding vehicle under the party; a parked one stays where it was left. */
export function moveRidingVehicle(
  state: GameState,
  repository: GameRepository,
  mapId: number,
  cell: CellTuple,
): void {
  const vehicle = state.snapshot().vehicle;
  if (vehicle?.riding !== true) return;
  const landVehicle = vehicle.kind === "chocobo" || vehicle.kind === "blackChocobo";
  if (landVehicle && repository.map(mapId)?.world === undefined) return;
  state.setVehicle({ ...vehicle, mapId, cell });
}

/**
 * The real game boards a chocobo or ship by stepping onto its cell (only the drake, airship
 * and submarine need a confirm). Map 189 exits "while riding", so a party that dismounted for
 * the meteorite scene mounts the waiting bird again just by walking onto it.
 */
export function boardOnStep(state: GameState): void {
  const snapshot = state.snapshot();
  const vehicle = snapshot.vehicle;
  if (vehicle === null || vehicle.riding || vehicle.enabled === false) return;
  if (vehicle.mapId !== snapshot.position.mapId) return;
  if (!sameCell(vehicle.cell, snapshot.position.cell)) return;
  if (vehicle.kind === "drake" || vehicle.kind === "airship" || vehicle.kind === "submarine") {
    return;
  }
  state.setRiding(true);
}

/**
 * Enter boards the vehicle on the party's cell; Enter while riding leaves it where it can be
 * left. A cell with no parked vehicle or no safe landing is a no-op, not a failed key.
 */
export function toggleVehicle(
  state: GameState,
  repository: GameRepository,
): { readonly ok: boolean; readonly error: string | null } {
  const snapshot = state.snapshot();
  const vehicle = snapshot.vehicle;
  if (vehicle === null) return { ok: true, error: null };
  if (!vehicle.riding) {
    if (
      vehicle.enabled !== false &&
      vehicle.mapId === snapshot.position.mapId &&
      sameCell(vehicle.cell, snapshot.position.cell)
    ) {
      state.setRiding(true);
    }
    return { ok: true, error: null };
  }
  if (vehicle.kind === "ship") {
    // The decompiled FieldPlayer.GetOff is the only clue and its body is stripped; the real
    // ship confirm behaviour is not known. Do not invent a landing on Enter.
    throw new Error("假游戏不知道真游戏在船上按确认会怎样；下船应靠走上陆地格");
  }
  const landing = dismountCell(snapshot, repository);
  if (landing === null) return { ok: true, error: null };
  state.setRiding(false);
  if (!sameCell(landing, snapshot.position.cell)) state.moveTo(landing);
  return { ok: true, error: null };
}

function dismountCell(snapshot: GameStateSnapshot, repository: GameRepository): CellTuple | null {
  const mapId = snapshot.position.mapId;
  const layer = snapshot.position.layer;
  if (repository.canWalk(mapId, snapshot.position.cell, layer).walkable) {
    return snapshot.position.cell;
  }
  for (const [dx, dy] of DISMOUNT_OFFSETS) {
    const cell: CellTuple = [snapshot.position.cell[0] + dx, snapshot.position.cell[1] + dy];
    if (repository.canWalk(mapId, cell, layer).walkable) return cell;
  }
  return null;
}

export function vehiclesReply(state: GameState, repository: GameRepository): Vehicle[] {
  const snapshot = state.snapshot();
  const vehicle = snapshot.vehicle;
  if (vehicle === null) return [];
  return [vehicleOf(vehicle, snapshot.position.facing, repository)];
}

function vehicleOf(vehicle: VehicleState, facing: Facing, repository: GameRepository): Vehicle {
  const map = repository.map(vehicle.mapId);
  return {
    id: 0,
    type: null,
    typeName: vehicleTypeName(vehicle.kind),
    map: vehicle.mapId,
    cell: vehicle.cell,
    layer: map === null ? null : mapLayerAt(map, vehicle.cell),
    direction: DIRECTION_VALUES[facing],
    enabled: vehicle.enabled ?? true,
    riding: vehicle.riding,
  };
}
