/**
 * Live vehicle state and the vehicle half of travel (docs/game-split.md §2.2 `worldEntrance`
 * and `keepDrake`, §3.1 `flying/landHere/land/board/landingSpots/flyIn`, §3.2
 * `readVehicles/rideState/worldModesFor/worldRide` and `shipApproach/boardingVehicle`, §4
 * `skills/travel/vehicles`). Where a vehicle is parked is always read live; the old
 * `drake.json`/`keepDrake` persistence is not migrated because the `vehicles` reply already
 * carries the drake's cell.
 */

import {
  cellKey,
  footAttributeId,
  search,
  terrainRule,
  worldModeOfMoveState,
  type Cell,
  type CellGrid,
  type GameData,
  type WorldMode,
} from "../../data/index.ts";
import { createGameClient, type GameIO, type Position, type Vehicle } from "../../io/index.ts";
import { navigate, type MoveSession } from "../move/index.ts";
import {
  createGraphCache,
  isWorldMap,
  mapWorld,
  staticReach,
  worldZoneAtCell,
  worldZoneNear,
  type GraphCache,
  type MapWorld,
} from "./graph.ts";
import type { TravelWalk, VehicleTable } from "./types.ts";

// Real MoveState names only: the drake flies LowFlying, the airship AirShip.
export const FLYING_STATES: ReadonlySet<string> = new Set(["LowFlying", "AirShip"]);
/**
 * Foot ids the wind drake may land on. transportation.csv row 4 (type 7, drake) has
 * `landing_group_id` 3, and transportation_group.csv row 3 allows these `typeN` columns; the
 * old {3,4} was only grass/plains and missed forest 6 and the high-bit 44 (foot 12) landing at
 * Walse Tower. 11-23 real LowFlying records landed on foot 3, 4, 6 and 12.
 */
export const LANDABLE: ReadonlySet<number> = new Set([
  2, 3, 4, 6, 7, 8, 9, 10, 12, 13, 14, 15, 18, 20, 26, 28,
]);
/** How far from an exit a ship may look for a sea cell to dock at (old task 143). */
export const SHIP_APPROACH_RADIUS = 64;
const RIDE_WAIT_MS = 2_000;
const RIDE_POLL_MS = 200;
const LANDING_TIMEOUT_MS = 4_000;
const LANDING_POLL_MS = 300;
const LANDING_TRIES = 4;

/** The world-map terrain mode a vehicle crosses, from the bridge's type name (old task 143). */
export function vehicleWorldMode(vehicle: Vehicle): WorldMode | null {
  const name = (vehicle.typeName ?? "").replace(/[^a-z]/giu, "").toLowerCase();
  if (name === "ship") return "ship";
  if (name === "chocobo" || name === "yellowchocobo" || name === "boko") return "chocobo";
  if (name === "blackchocobo") return "blackChocobo";
  if (name === "drake" || name === "lowflying") return "drake";
  if (name === "airship" || name === "specialplane" || name === "plane") return "airship";
  if (name === "submarine") return "submarine";
  switch (vehicle.type) {
    case 2:
      return "ship";
    case 3:
    case 8:
      return "airship";
    case 6:
      return "submarine";
    case 7:
      return "drake";
    case 9:
    case 11:
      return "chocobo";
    case 10:
      return "blackChocobo";
    default:
      return null;
  }
}

function errorText(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

/**
 * Ask where the owned vehicles are parked. A bridge without the op is a missing capability,
 * not an empty vehicle list; callers keep the old walking default. 11-12: before the first
 * save the save-data `enable` stays false although the ship is parked next to Tule, so a
 * vehicle whose `map` matches the world map still counts as usable.
 */
export async function readVehicles(io: GameIO): Promise<VehicleTable> {
  try {
    const reply = await createGameClient(io).vehicles();
    return {
      ready: reply.ready,
      available: true,
      list: reply.list,
      detail: null,
    };
  } catch (error) {
    return {
      ready: false,
      available: false,
      list: [],
      detail: errorText(error),
    };
  }
}

/** How the party moves on the field, or "" when walking or the sample cannot be read. */
export async function rideState(io: GameIO): Promise<string> {
  try {
    return (await createGameClient(io).sample()).field?.moveState ?? "";
  } catch {
    return "";
  }
}

/** On the wind drake / in the air (old `flying`). */
export async function flying(io: GameIO): Promise<boolean> {
  return FLYING_STATES.has(await rideState(io));
}

/** The travel mode named by the live ride state; null when it is not a world ride. */
export function transportModeOf(state: string): WorldMode | null {
  if (state === "") return "walk";
  return worldModeOfMoveState(state);
}

/** What the party is riding now, or null when the sample cannot be read. */
export async function currentTransportMode(io: GameIO): Promise<WorldMode | null> {
  try {
    const sample = await createGameClient(io).sample();
    return transportModeOf(sample.field?.moveState ?? "");
  } catch {
    return null;
  }
}

export type DismountOutcome =
  | { readonly kind: "walking"; readonly detail: string }
  | { readonly kind: "not-riding"; readonly detail: string }
  | { readonly kind: "failed"; readonly detail: string };

/**
 * Step off the current vehicle with confirm where that is the game's rule (for example a
 * chocobo). Ships are handled by `travel.ts`: sail beside the shore and step onto land instead
 * of pressing Enter at sea (11-11). A ride state that never becomes walking is a failure.
 */
export async function dismount(io: GameIO): Promise<DismountOutcome> {
  const before = await rideState(io);
  if (before === "" || before === "Walk") {
    return { kind: "not-riding", detail: "本来就在步行" };
  }
  const pressed = await createGameClient(io).keys(["Enter"], { gap: 200 });
  if (!pressed.ok) {
    return {
      kind: "failed",
      detail: `从 ${before} 上下来时按确认没成功:${pressed.error ?? "桥插件没有说明原因"}`,
    };
  }
  const deadline = io.now() + RIDE_WAIT_MS;
  for (;;) {
    const state = await rideState(io);
    if (state === "" || state === "Walk") {
      return { kind: "walking", detail: `从 ${before} 上下来了` };
    }
    if (io.now() >= deadline) {
      return {
        kind: "failed",
        detail: `在 ${before} 上按了确认，但交通方式还是 ${state === "" ? "读不到" : state}`,
      };
    }
    await io.sleep(RIDE_POLL_MS);
  }
}

function usableOn(vehicle: Vehicle, mapId: number): boolean {
  if (vehicle.cell === null) return false;
  if (vehicle.map !== null && vehicle.map !== mapId) return false;
  if (vehicle.enabled === false && vehicle.map === null) return false;
  return true;
}

/**
 * The surface modes a walking party can use with the vehicles parked on this world map. The
 * caller must have read a ready vehicle table first; a missing/unready reply returns no mode,
 * because assuming a ship would plan a sea route that does not exist.
 */
export function surfaceWorldModes(mapId: number, vehicles: VehicleTable): readonly WorldMode[] {
  if (!vehicles.available || !vehicles.ready) return [];
  const modes = new Set<WorldMode>(["walk"]);
  for (const vehicle of vehicles.list) {
    if (!usableOn(vehicle, mapId)) continue;
    const mode = vehicleWorldMode(vehicle);
    // 11-23: a landed drake is still a route from a town. Leaving it out made every chapter 3
    // move from Carwen say "没有出口路线" because the party was walking again.
    if (mode === "ship" || mode === "chocobo" || mode === "blackChocobo" || mode === "drake") {
      modes.add(mode);
    }
  }
  return [...modes];
}

/** Which world-map terrain grids the live ride state can cross (old task 123). */
export async function worldModesFor(
  io: GameIO,
  mapId: number,
  vehicles: VehicleTable,
): Promise<readonly WorldMode[] | null> {
  if (!vehicles.available || !vehicles.ready) return null;
  const mode = transportModeOf(await rideState(io));
  if (mode !== null && mode !== "walk") return ["walk", mode];
  return surfaceWorldModes(mapId, vehicles);
}

/**
 * The modes for a whole route, which may start indoors and enter a world map later. Every
 * world map in the data contributes its parked vehicles; `fromMapId` also contributes real
 * parked vehicles that the bridge reports on the current map. Script-only mount NPCs are absent.
 */
export async function routeWorldModes(
  io: GameIO,
  data: GameData,
  vehicles: VehicleTable,
  fromMapId?: number,
): Promise<readonly WorldMode[] | null> {
  if (!vehicles.available || !vehicles.ready) return null;
  const mode = transportModeOf(await rideState(io));
  if (mode !== null && mode !== "walk") return ["walk", mode];
  const modes = new Set<WorldMode>();
  if (fromMapId !== undefined) {
    for (const mode of surfaceWorldModes(fromMapId, vehicles)) modes.add(mode);
  }
  for (const map of data.maps) {
    if (map.world === undefined) continue;
    for (const mode of surfaceWorldModes(map.id, vehicles)) modes.add(mode);
  }
  if (modes.size === 0) modes.add("walk");
  return [...modes];
}

export interface WorldRide {
  readonly flying: boolean;
  readonly mode: WorldMode;
  /** Non-null when this ride cannot continue the route and the caller must stop. */
  readonly stop: string | null;
}

/**
 * 11-11: the opening starts on Boko. The yellow chocobo crosses the same land as walking and
 * the game dismounts it at a town/dungeon entrance, so route it as walking. A ship is sailed
 * to a shore; an unrecognised ride stops instead of guessing how to leave it.
 */
export async function worldRide(io: GameIO): Promise<WorldRide> {
  const state = await rideState(io);
  const mode = transportModeOf(state);
  if (mode === null) {
    return {
      flying: false,
      mode: "walk",
      stop: `现在在真机 MoveState ${state} 上，出行不能把它当成世界地图载具`,
    };
  }
  if (mode === "drake" || mode === "airship") {
    return { flying: true, mode, stop: null };
  }
  return { flying: false, mode, stop: null };
}

/**
 * An entrance (town, castle, dungeon) on the world map at or right next to the goal (old
 * `worldEntrance`). Static exits are enough; the live GotoMap entities add nothing here.
 */
export function worldEntrance(data: GameData, mapId: number, goal: Cell): boolean {
  return data.exits.some(
    (exit) =>
      exit.mapId === mapId &&
      Math.abs(exit.cell[0] - goal[0]) + Math.abs(exit.cell[1] - goal[1]) <= 1,
  );
}

function sameCell(left: Cell | null, right: Cell | null): boolean {
  return left !== null && right !== null && left[0] === right[0] && left[1] === right[1];
}

function cellText(cell: Cell | null): string {
  return cell === null ? "读不到格子" : `(${cell[0]}, ${cell[1]})`;
}

function zoneAt(
  world: MapWorld,
  mapId: number,
  cell: Cell,
  modes: readonly WorldMode[],
  cache: GraphCache,
): number | null {
  return worldZoneNear(world, mapId, cell, modes, cache);
}

/** A real sea/land cell, not an out-of-bounds cell borrowing a neighbour's zone. */
function directZone(
  world: MapWorld,
  mapId: number,
  cell: Cell,
  modes: readonly WorldMode[],
  cache: GraphCache,
): number | null {
  return worldZoneAtCell(world, mapId, cell, modes, cache);
}

/**
 * The ship cell nearest `exit` that is in the ship's own world block and has walkable land
 * next to it. At Tule the exit is (130,89), land (131,89) is between it and the sea (132,89),
 * so a one-leg walk could not start (11-11). Returns null when the shore or our sea block is
 * not known.
 */
export function shipApproach(
  world: MapWorld,
  mapId: number,
  exit: Cell,
  from: Cell,
  cache: GraphCache = createGraphCache(),
): Cell | null {
  const shipZone = zoneAt(world, mapId, from, ["ship"], cache);
  const exitWalk = zoneAt(world, mapId, exit, ["walk"], cache);
  if (shipZone === null || exitWalk === null) return null;
  for (let radius = 1; radius <= SHIP_APPROACH_RADIUS; radius += 1) {
    for (let dx = -radius; dx <= radius; dx += 1) {
      for (let dy = -radius; dy <= radius; dy += 1) {
        if (Math.max(Math.abs(dx), Math.abs(dy)) !== radius) continue;
        const cell: Cell = [exit[0] + dx, exit[1] + dy];
        if (sameCell(cell, from)) return cell;
        if (directZone(world, mapId, cell, ["ship"], cache) !== shipZone) continue;
        const neighbours: readonly Cell[] = [
          [cell[0] + 1, cell[1]],
          [cell[0] - 1, cell[1]],
          [cell[0], cell[1] + 1],
          [cell[0], cell[1] - 1],
        ];
        if (
          neighbours.some(
            (neighbour) => directZone(world, mapId, neighbour, ["walk"], cache) === exitWalk,
          )
        ) {
          return cell;
        }
      }
    }
  }
  return null;
}

function shipHasWalkableShore(
  world: MapWorld,
  mapId: number,
  from: Cell,
  shipCell: Cell,
  cache: GraphCache,
): boolean {
  const walkZone = zoneAt(world, mapId, from, ["walk"], cache);
  if (walkZone === null) return false;
  if (directZone(world, mapId, shipCell, ["walk"], cache) === walkZone) return true;
  const neighbours: readonly Cell[] = [
    [shipCell[0] + 1, shipCell[1]],
    [shipCell[0] - 1, shipCell[1]],
    [shipCell[0], shipCell[1] + 1],
    [shipCell[0], shipCell[1] - 1],
  ];
  return neighbours.some((cell) => directZone(world, mapId, cell, ["walk"], cache) === walkZone);
}

export interface Boarding {
  readonly vehicle: Vehicle;
  readonly mode: WorldMode;
  readonly cell: Cell;
}

/**
 * Pick the vehicle to board when `exit` is not walk-reachable (old task 143). A ship must be
 * in a sea block that can dock at this exit and have a shore the party can walk to; a chocobo
 * is standing on a reachable land cell. Ships win ties because the story's sea routes are the
 * ones with a dock.
 */
export function boardingCandidate(
  world: MapWorld,
  mapId: number,
  from: Cell,
  exit: Cell,
  vehicles: VehicleTable,
  shipOnly = false,
  cache: GraphCache = createGraphCache(),
): Boarding | null {
  if (!isWorldMap(world, mapId) || !vehicles.available || !vehicles.ready) return null;
  const walk = staticReach(world, mapId, { cell: from, layer: null }, exit, null, cache);
  if (walk.kind !== "unreachable") return null;
  const walkZone = zoneAt(world, mapId, from, ["walk"], cache);
  let best: Boarding | null = null;
  let bestRank = Number.POSITIVE_INFINITY;
  let bestDistance = Number.POSITIVE_INFINITY;
  for (const vehicle of vehicles.list) {
    if (!usableOn(vehicle, mapId)) continue;
    const cell = vehicle.cell;
    if (cell === null) continue;
    const mode = vehicleWorldMode(vehicle);
    // 11-23: a landed drake/airship is a route from a town, so boarding it is part of the
    // same route. Leaving it out made the planner count the parked drake but the executor
    // only walk, which failed every post-Walse-King move to the tower island.
    if (
      mode !== "ship" &&
      mode !== "chocobo" &&
      mode !== "blackChocobo" &&
      mode !== "drake" &&
      mode !== "airship"
    ) {
      continue;
    }
    if (mode === "ship") {
      if (!shipHasWalkableShore(world, mapId, from, cell, cache)) continue;
      if (!shipOnly && shipApproach(world, mapId, exit, cell, cache) === null) continue;
    } else {
      if (walkZone === null) continue;
      if (directZone(world, mapId, cell, ["walk"], cache) !== walkZone) continue;
      const vehicleZone = directZone(world, mapId, cell, [mode], cache);
      if (vehicleZone === null || vehicleZone !== zoneAt(world, mapId, exit, [mode], cache)) {
        continue;
      }
    }
    const rank = mode === "ship" ? 0 : 1;
    const distance = Math.abs(from[0] - cell[0]) + Math.abs(from[1] - cell[1]);
    if (rank < bestRank || (rank === bestRank && distance < bestDistance)) {
      best = { vehicle, mode, cell };
      bestRank = rank;
      bestDistance = distance;
    }
  }
  return best;
}

function expectedRides(mode: WorldMode): readonly string[] {
  switch (mode) {
    case "ship":
      return ["Ship"];
    case "blackChocobo":
      return ["BlackChocobo", "YellowChocobo", "Chocobo"];
    case "chocobo":
      return ["YellowChocobo", "Chocobo"];
    case "drake":
      return ["LowFlying", "HighFlying", "Flying"];
    case "airship":
      return ["HighFlying", "Flying"];
    case "submarine":
      return ["Submarine"];
    default:
      return ["Walk"];
  }
}

function needsConfirm(mode: WorldMode): boolean {
  return mode === "drake" || mode === "airship" || mode === "submarine";
}

export interface BoardOptions {
  readonly data: GameData;
  readonly session?: MoveSession;
  readonly cell: Cell;
  readonly mode: WorldMode;
  readonly say?: (line: string) => void;
  readonly walk?: TravelWalk;
}

export type BoardOutcome =
  | {
      readonly kind: "boarded";
      readonly mode: WorldMode;
      readonly cell: Cell;
      readonly rideState: string;
      readonly detail: string;
    }
  | {
      readonly kind: "failed";
      readonly reason: "walk-failed" | "no-ride" | "unreadable";
      readonly cell: Cell | null;
      readonly detail: string;
    };

async function waitForRide(io: GameIO, expected: readonly string[]): Promise<string> {
  const deadline = io.now() + RIDE_WAIT_MS;
  for (;;) {
    const state = await rideState(io);
    if (expected.includes(state)) return state;
    if (io.now() >= deadline) return state;
    await io.sleep(RIDE_POLL_MS);
  }
}

/**
 * Walk onto the vehicle's cell and, for the drake/airship, press confirm. The game itself
 * boards a ship or mounts a chocobo when the party steps on it (11-11). A ride state that
 * never changes is a failure, not a success: the route would otherwise walk on foot while
 * the planner thinks it is sailing.
 */
export async function board(io: GameIO, options: BoardOptions): Promise<BoardOutcome> {
  const walk = options.walk ?? navigate;
  const walked = await walk(io, options.cell, {
    data: options.data,
    ...(options.session === undefined ? {} : { session: options.session }),
    ...(options.say === undefined ? {} : { say: options.say }),
  });
  if (walked.kind === "unknown") {
    return {
      kind: "failed",
      reason: "unreadable",
      cell: walked.cell,
      detail: walked.detail,
    };
  }
  if (walked.kind !== "arrived") {
    return {
      kind: "failed",
      reason: "walk-failed",
      cell: walked.cell,
      detail: walked.detail,
    };
  }
  if (needsConfirm(options.mode)) {
    const client = createGameClient(io);
    const pressed = await client.keys(["Enter"], { gap: 200 });
    if (!pressed.ok) {
      return {
        kind: "failed",
        reason: "no-ride",
        cell: walked.cell,
        detail: `在 ${cellText(options.cell)} 按确认没成功:${pressed.error ?? "桥插件没有说明原因"}`,
      };
    }
  }
  const expected = expectedRides(options.mode);
  let state = await waitForRide(io, expected);
  if (!expected.includes(state) && !needsConfirm(options.mode)) {
    // Walking zero cells onto a bird that was left under the party triggers no step, so the
    // auto-mount does not happen; confirm mounts it (the fake game toggles on Enter too).
    const mounted = await createGameClient(io).keys(["Enter"], { gap: 200 });
    if (mounted.ok) state = await waitForRide(io, expected);
  }
  if (!expected.includes(state)) {
    return {
      kind: "failed",
      reason: "no-ride",
      cell: walked.cell,
      detail: `走到了 ${cellText(options.cell)},但没有骑上${vehicleModeText(options.mode)}(现在是 ${state === "" ? "步行" : state})`,
    };
  }
  const after = await createGameClient(io).pos();
  return {
    kind: "boarded",
    mode: options.mode,
    cell: after.map === null ? options.cell : (after.cell ?? options.cell),
    rideState: state,
    detail: `在 ${cellText(options.cell)} 上了${vehicleModeText(options.mode)}`,
  };
}

export function vehicleModeText(mode: WorldMode): string {
  switch (mode) {
    case "ship":
      return "船";
    case "chocobo":
    case "blackChocobo":
      return "陆行鸟";
    case "drake":
      return "飞龙";
    case "airship":
      return "飞空艇";
    case "submarine":
      return "潜水艇";
    default:
      return "步行";
  }
}

/**
 * Landable terrain in view: those connected on foot to `near`, nearest by walk first, or all
 * of them nearest to the player first (old `landingSpots`, 10-21: a landing west of Tycoon was
 * cut off from the castle by mountains).
 */
export function landingSpots(cells: CellGrid, near: Cell | null): Cell[] {
  const [x0, y0] = cells.origin;
  const openGround = new Map<string, Cell>();
  for (let j = 0; j < cells.attr.length; j += 1) {
    const row = cells.attr[j] ?? [];
    for (let i = 0; i < row.length; i += 1) {
      const value = row[i];
      if (value !== null && value !== undefined && LANDABLE.has(footAttributeId(value))) {
        openGround.set(cellKey(x0 + i, y0 + j), [x0 + i, y0 + j]);
      }
    }
  }
  if (near === null) {
    const here = cells.center;
    return [...openGround.values()].sort(
      (a, b) =>
        Math.abs(a[0] - here[0]) +
        Math.abs(a[1] - here[1]) -
        (Math.abs(b[0] - here[0]) + Math.abs(b[1] - here[1])),
    );
  }
  // Breadth-first from the entrance on foot: the map's key order is the walking distance.
  const walked = search({ ...cells, center: near }, [-1, -1], terrainRule(false));
  return [...walked.keys()].flatMap((key) => {
    const cell = openGround.get(key);
    return cell === undefined ? [] : [cell];
  });
}

export interface LandOptions {
  readonly data: GameData;
  readonly session?: MoveSession;
  /** An entrance to walk into after landing; only cells connected to it on foot count. */
  readonly near?: Cell | null;
  readonly say?: (line: string) => void;
  readonly walk?: TravelWalk;
}

export type LandOutcome =
  | {
      readonly kind: "landed";
      readonly cell: Cell | null;
      readonly detail: string;
    }
  | {
      readonly kind: "failed";
      readonly reason: "not-flying" | "no-spot" | "walk-failed" | "no-landing" | "unreadable";
      readonly cell: Cell | null;
      readonly detail: string;
    };

/**
 * Bring the wind drake down. It lands where its transportation landing group allows, and a landing must be able to
 * walk to the target entrance (10-21: Tycoon's west landing was cut off by mountains). One
 * position read after the key is not enough; the landing animation plays for a second or two.
 */
export async function land(io: GameIO, options: LandOptions): Promise<LandOutcome> {
  if (!(await flying(io))) {
    const position = await createGameClient(io).pos();
    return {
      kind: "failed",
      reason: "not-flying",
      cell: position.cell,
      detail: "现在没有在飞,不用降落",
    };
  }
  const client = createGameClient(io);
  let cells;
  try {
    cells = await client.cells(8);
  } catch (error) {
    return {
      kind: "failed",
      reason: "unreadable",
      cell: null,
      detail: errorText(error),
    };
  }
  if (cells.origin === null || cells.center === null || cells.attr.length === 0) {
    return {
      kind: "failed",
      reason: "unreadable",
      cell: cells.center,
      detail: "读不到降落用的地形",
    };
  }
  const grid: CellGrid = {
    origin: cells.origin,
    center: cells.center,
    attr: cells.attr,
  };
  const here = cells.center;
  const position = await client.pos();
  // An entrance cell is landable terrain but stepping onto it changes the map, so it is never a
  // landing spot: the old {3,4} set hid this because town entrances are attribute 20/2.
  const entrances =
    position.map === null
      ? new Set<string>()
      : new Set(
          options.data.exits
            .filter((exit) => exit.mapId === position.map)
            .map((exit) => cellKey(exit.cell[0], exit.cell[1])),
        );
  // 11-23: landingSpots uses the bridge foot attribute, which calls foot 10 (mountain) open
  // while the exported world walk grid blocks it. Walse Castle's drake landed on such a cell,
  // then nobody could walk onto it to board. A landing the travel graph cannot walk from is
  // not a landing spot, so keep only world cells its own walk layer marks passable.
  const walkRows = options.data.maps.find((map) => map.id === position.map)?.world?.modes.walk;
  const walkableLanding = (spot: Cell): boolean =>
    walkRows === undefined || walkRows[spot[1]]?.[spot[0]] === "1";
  let spots = landingSpots(grid, options.near ?? null).filter(
    (spot) => !entrances.has(cellKey(spot[0], spot[1])) && walkableLanding(spot),
  );
  if (options.near === null || options.near === undefined) {
    if (spots.some((spot) => sameCell(spot, here))) {
      spots = [here, ...spots.filter((spot) => !sameCell(spot, here))];
    }
  }
  const walk = options.walk ?? navigate;
  const say = options.say ?? (() => undefined);
  for (const spot of spots.slice(0, LANDING_TRIES)) {
    if (!sameCell(spot, here)) {
      const reached = await walk(io, spot, {
        data: options.data,
        ...(options.session === undefined ? {} : { session: options.session }),
        mode: "flying",
        say,
      });
      if (reached.kind !== "arrived") continue;
    }
    const pressed = await client.keys(["Enter"], { gap: 200 });
    if (!pressed.ok) continue;
    const deadline = io.now() + LANDING_TIMEOUT_MS;
    while (io.now() < deadline && (await flying(io))) await io.sleep(LANDING_POLL_MS);
    if (await flying(io)) continue;
    const position: Position = await client.pos();
    return {
      kind: "landed",
      cell: position.cell,
      detail: `降落了,在 ${cellText(position.cell)}`,
    };
  }
  return {
    kind: "failed",
    reason: "no-spot",
    cell: here,
    detail:
      options.near === null || options.near === undefined
        ? "附近 8 格内找不到能降落的地形,飞到开阔的平地上再试"
        : `附近 8 格内找不到能走到 ${cellText(options.near)} 的降落点`,
  };
}

/** The map graph for a world map, for callers that need the static zones. */
export function staticWorld(data: GameData): MapWorld {
  return mapWorld(data);
}

/** The zone of a world cell, exposed for diagnostics and tests. */
export function worldModeZone(
  data: GameData,
  mapId: number,
  cell: Cell,
  modes: readonly WorldMode[],
): number | null {
  const world = mapWorld(data);
  return zoneAt(world, mapId, cell, modes, createGraphCache());
}

/** A short structured description for `planVehicleStatus`-style diagnostics. */
export function describeVehicles(table: VehicleTable): string {
  if (!table.available) return `读不到交通工具:${table.detail ?? "桥插件没有这个能力"}`;
  if (!table.ready) return "交通工具还没准备好(标题画面或存档载入中)";
  if (table.list.length === 0) return "没有可用交通工具";
  return table.list
    .map((vehicle) => {
      const mode = vehicleWorldMode(vehicle);
      const where =
        vehicle.map === null || vehicle.cell === null
          ? "位置读不到"
          : `地图 ${vehicle.map} ${cellText(vehicle.cell)}`;
      return `${vehicle.typeName ?? mode ?? "交通工具"} ${where}${vehicle.riding === true ? " (骑着)" : ""}`;
    })
    .join("、");
}
