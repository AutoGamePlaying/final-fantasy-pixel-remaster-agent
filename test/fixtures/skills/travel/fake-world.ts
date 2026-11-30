/** A scripted GameIO whose party moves along invented routes, for travel execution tests. */

import type { Cell } from "../../../../src/data/index.ts";
import type { Reply } from "../../../../src/io/types.ts";
import type { Vehicle } from "../../../../src/io/index.ts";
import type { NavigateResult } from "../../../../src/skills/move/index.ts";
import type { TravelWalk } from "../../../../src/skills/travel/index.ts";
import { FakePilot } from "../../io/fake-pilot.ts";
import { TRAVEL_COLLISION } from "./maps.ts";

export function posReply(map: number, cell: Cell, fields: Record<string, unknown> = {}): Reply {
  return {
    ok: true,
    pos: { map, cell, state: "Player", moving: false, ...fields },
  };
}

function collisionReply(mapId: number, playerCell: Cell): Reply {
  const rows = TRAVEL_COLLISION.get(mapId);
  return {
    ok: true,
    collision: {
      name: null,
      searchLayer: 1,
      playerCell,
      layers: rows === undefined ? [] : [{ name: "GroundCollision", rows: [...rows] }],
    },
  };
}

export interface TravelState {
  map: number;
  cell: Cell;
  /** A stale cell `pos` keeps reporting after a map change until the next collision read. */
  posLag?: Cell | null;
  moveState: string;
  ready: boolean;
  vehicles: Vehicle[];
  /** Facing used by faceAndConfirm; absent means the reply leaves it out. */
  dir?: string;
}

export interface RouteStep {
  readonly map: number;
  readonly cell: Cell;
  /** False means the walk reached the exit but no map change happened. */
  readonly entered?: boolean;
  /** The ride state after entering this cell; absent leaves it unchanged. */
  readonly riding?: string;
  /** What `pos` reports before the collision read catches up with the new map's landing. */
  readonly stalePos?: Cell;
}

export interface TravelPilot {
  readonly pilot: FakePilot;
  readonly state: TravelState;
  readonly walk: TravelWalk;
  readonly calls: {
    readonly map: number;
    readonly goal: Cell;
    readonly mode: string;
  }[];
}

export function routeKey(map: number, cell: Cell): string {
  return `${map}:${cell[0]},${cell[1]}`;
}

export function addRoute(
  routes: Map<string, RouteStep>,
  fromMap: number,
  fromCell: Cell,
  toMap: number,
  toCell: Cell,
  riding?: string,
  stalePos?: Cell,
): void {
  routes.set(routeKey(fromMap, fromCell), {
    map: toMap,
    cell: toCell,
    ...(riding === undefined ? {} : { riding }),
    ...(stalePos === undefined ? {} : { stalePos }),
  });
}

function arrived(mapId: number, cell: Cell, enteredMap: boolean, detail: string): NavigateResult {
  return {
    kind: "arrived",
    goal: cell,
    mapId,
    cell,
    enteredMap,
    detail,
    tally: { plans: 1, turns: 1, elapsedMs: 0, carries: 0, storyStops: 0 },
    events: [],
  };
}

/**
 * The walk seam: look up the exit cell in `routes` and move the party. A flying walk lands
 * where it arrives (the test's own landing), and a vehicle cell boards by stepping on it.
 */
export function travelPilot(
  state: TravelState,
  routes: ReadonlyMap<string, RouteStep>,
): TravelPilot {
  const pilot = new FakePilot()
    .on("pos", () =>
      posReply(
        state.map,
        state.posLag ?? state.cell,
        state.dir === undefined ? {} : { dir: state.dir },
      ),
    )
    .on("collision", () => {
      const reply = collisionReply(state.map, state.cell);
      state.posLag = null;
      return reply;
    })
    .onQuery("sample", () => ({
      ok: true,
      sample: { field: { moveState: state.moveState } },
    }))
    .onQuery("vehicles", () => ({
      ok: true,
      vehicles: { ready: state.ready, list: state.vehicles },
    }))
    .on("keys", (fields) => {
      const keys = Array.isArray(fields.keys) ? fields.keys : [];
      for (const key of keys) {
        if (typeof key !== "string") continue;
        const [head] = key.split(":");
        if (head === "Up" || head === "Down" || head === "Left" || head === "Right") {
          state.dir = head;
        }
        if (head !== "Enter") continue;
        if (state.moveState !== "" && state.moveState !== "Walk") {
          // Confirm steps off a chocobo/ship; the real game does not dismount on cancel.
          state.moveState = "";
          continue;
        }
        const here = state.vehicles.find(
          (vehicle) =>
            vehicle.map === state.map &&
            vehicle.cell !== null &&
            vehicle.cell[0] === state.cell[0] &&
            vehicle.cell[1] === state.cell[1],
        );
        if (here !== undefined) {
          // A vehicle left under the party is mounted with confirm, not by a zero-length step.
          if (here.typeName === "Ship") state.moveState = "Ship";
          else if (here.typeName?.includes("Chocobo") === true) state.moveState = "Chocobo";
          else if (here.typeName === "Drake") state.moveState = "LowFlying";
          continue;
        }
        if (state.dir === undefined) continue;
        const target = cellInFront(state.cell, state.dir);
        const step = routes.get(routeKey(state.map, target));
        if (step === undefined || step.entered === false) continue;
        state.map = step.map;
        state.cell = step.cell;
        if (step.stalePos !== undefined) state.posLag = step.stalePos;
        if (step.riding !== undefined) state.moveState = step.riding;
      }
      return { ok: true };
    });
  const calls: { map: number; goal: Cell; mode: string }[] = [];
  const walk: TravelWalk = async (io, goal, options) => {
    await io.sleep(0);
    const mode = options.mode ?? "walk";
    calls.push({ map: state.map, goal, mode });
    if (mode === "flying") {
      state.cell = goal;
      state.moveState = "";
      return arrived(state.map, goal, false, "飞到入口附近降落");
    }
    const step = routes.get(routeKey(state.map, goal));
    if (step !== undefined) {
      state.cell = goal;
      if (step.entered === false) {
        return arrived(state.map, goal, false, "走到入口却没有换图");
      }
      state.map = step.map;
      state.cell = step.cell;
      if (step.stalePos !== undefined) state.posLag = step.stalePos;
      if (step.riding !== undefined) state.moveState = step.riding;
      return arrived(state.map, state.cell, true, `换到地图 ${state.map}`);
    }
    const vehicle = state.vehicles.find(
      (candidate) =>
        candidate.map === state.map &&
        candidate.cell !== null &&
        candidate.cell[0] === goal[0] &&
        candidate.cell[1] === goal[1],
    );
    const stepped = state.cell[0] !== goal[0] || state.cell[1] !== goal[1];
    state.cell = goal;
    if (vehicle !== undefined) {
      if (!stepped) return arrived(state.map, goal, false, "走到了交通工具所在的格子");
      if (vehicle.typeName === "Ship") state.moveState = "Ship";
      else if (vehicle.typeName?.includes("Chocobo") === true) state.moveState = "Chocobo";
      else if (vehicle.typeName === "Drake") state.moveState = "LowFlying";
      return arrived(state.map, goal, false, "上了停在这里的交通工具");
    }
    return arrived(state.map, goal, false, "走到了,没有换图");
  };
  return { pilot, state, walk, calls };
}

function cellInFront(cell: Cell, dir: string): Cell {
  switch (dir) {
    case "Up":
      return [cell[0], cell[1] - 1];
    case "Down":
      return [cell[0], cell[1] + 1];
    case "Left":
      return [cell[0] - 1, cell[1]];
    default:
      return [cell[0] + 1, cell[1]];
  }
}

export function ship(map: number, cell: Cell, enabled = false): Vehicle {
  return {
    id: 1,
    type: 2,
    typeName: "Ship",
    map,
    cell,
    layer: 0,
    direction: 0,
    enabled,
    riding: false,
  };
}

export function chocobo(map: number, cell: Cell): Vehicle {
  return {
    id: 2,
    type: 9,
    typeName: "YellowChocobo",
    map,
    cell,
    layer: 0,
    direction: 0,
    enabled: true,
    riding: false,
  };
}

export function drake(map: number, cell: Cell): Vehicle {
  return {
    id: 4,
    type: 7,
    typeName: "Drake",
    map,
    cell,
    layer: 0,
    direction: 0,
    enabled: true,
    riding: false,
  };
}
