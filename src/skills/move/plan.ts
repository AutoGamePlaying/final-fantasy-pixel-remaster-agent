/**
 * Cell planning over the static world model and this move's live observations
 * (docs/game-split.md §3.1 `plan/canReach/plannedRoute`, §5 task B and §7 item 8). The planner
 * never executes a step: walk execution, gimmicks and cross-map travel are later tasks. A goal
 * the map could not be read for is `unknown`, never "unreachable".
 */

import {
  cellKey,
  edgeKey,
  jumpMoves,
  layeredRouteAvoiding,
  pathToward,
  terrainRule,
  type Cell,
  type CellGrid,
  type CellValue,
  type LayerNode,
  type MapJump,
} from "../../data/index.ts";
import type { GameIO } from "../../io/index.ts";
import { createGameClient } from "../../io/index.ts";
import { routeCells } from "./path.ts";
import { readMapFeatures } from "./read.ts";
import { createMoveSession, layeredCuts, worldCuts } from "./session.ts";
import type {
  IndoorMapFeatures,
  MoveOptions,
  MoveResult,
  MoveSession,
  MoveStep,
  MoveStepKind,
  NoPathReason,
  PlannedMove,
  Reachability,
  WorldMapFeatures,
} from "./types.ts";

/**
 * The path toward one goal on the current map. A complete route has `complete: true`; a world
 * route toward terrain not read yet keeps its usable part with `complete: false` so the caller
 * can walk closer, while `canReach` reports `unknown` instead of "no".
 */
export async function planCell(io: GameIO, goal: Cell, options: MoveOptions): Promise<MoveResult> {
  const session = options.session ?? createMoveSession();
  const features = await readMapFeatures(io, { ...options, session, goal });
  if (features.kind === "unknown") {
    return {
      kind: "unknown",
      mapId: features.mapId,
      goal,
      windowsRead: 0,
      reason: features.reason,
    };
  }
  const map = features.features;
  return map.kind === "world"
    ? planWorld(map, goal, options, session)
    : planIndoor(map, goal, options, session);
}

/**
 * Whether this map can take the party to `goal`. Only a searched route may say false: a map
 * reply that could not be read, a start off the grid or a world goal beyond the windows read so
 * far is `unknown`, so callers walk instead of refusing to (11-09, Fire-Powered Ship 252).
 */
export async function canReach(
  io: GameIO,
  goal: Cell,
  options: MoveOptions,
): Promise<Reachability> {
  try {
    const result = await planCell(io, goal, options);
    if (result.kind === "planned") return result.complete ? true : "unknown";
    if (result.kind === "unreachable") return false;
    return "unknown";
  } catch {
    // Reading failed (malformed reply, missing layer, cancelled sleep). That is no evidence
    // that the goal is disconnected; let the caller try.
    return "unknown";
  }
}

/**
 * The game's own collision-aware route to goal, or [] when it has none. It knows stairs inside
 * a map, which the collision grid shows as walls (10-20, the Ship Graveyard's map 215).
 *
 * 10-27: only `theirs` counts. When the game's search finds nothing, the bridge falls back to
 * SearchSimple, a straight line through walls (map 261: tries.used was "simple" and the party
 * walked into the same walls for dozens of steps).
 */
export async function gameRoute(io: GameIO, goal: Cell): Promise<Cell[]> {
  const route = await createGameClient(io).route(goal, true);
  if (!route.tries.used?.startsWith("theirs")) return [];
  const path = routeCells(route);
  const last = path[path.length - 1];
  if (path.length < 2 || last === undefined) return [];
  if (sameCell(last, goal)) return path;
  // The search stops beside a cell it cannot stand on, such as an exit: one more step.
  const beside = Math.abs(last[0] - goal[0]) + Math.abs(last[1] - goal[1]) === 1;
  return beside ? [...path, goal] : [];
}

function planWorld(
  features: WorldMapFeatures,
  goal: Cell,
  options: MoveOptions,
  session: MoveSession,
): MoveResult {
  const grid =
    options.start === undefined ? features.grid : { ...features.grid, center: options.start.cell };
  const cuts = worldCuts(session, features.mapId);
  const mode = options.mode ?? "walk";
  const path = pathToward(grid, goal, terrainRule(mode === "ship", mode === "flying"), cuts);
  const goalValue = valueAt(grid, goal);
  const planned = (complete: boolean): PlannedMove => ({
    kind: "planned",
    mapId: features.mapId,
    goal,
    windowsRead: features.windowsRead,
    world: true,
    events: features.events,
    entrances: new Set(features.entrances.map((cell) => cellKey(cell[0], cell[1]))),
    complete,
    path: path.map((cell) => ({ cell, layer: null, kind: "walk" as const })),
    cells: path,
    dangers: [],
    passages: [],
    jumps: [],
  });

  if (sameCell(lastCell(path), goal) && goalValue !== undefined && goalValue !== null) {
    return planned(true);
  }
  if (goalValue === undefined) {
    // The goal lies beyond the terrain read so far; the path is useful, the answer is not.
    return planned(false);
  }
  if (goalValue === null) {
    return {
      kind: "unknown",
      mapId: features.mapId,
      goal,
      windowsRead: features.windowsRead,
      reason: { kind: "incomplete-terrain", goal, detail: "目标格读不到地形" },
    };
  }
  return {
    kind: "unreachable",
    mapId: features.mapId,
    goal,
    windowsRead: features.windowsRead,
    world: true,
    events: features.events,
    entrances: new Set(features.entrances.map((cell) => cellKey(cell[0], cell[1]))),
    reason: noPath(goal, path),
  };
}

function planIndoor(
  features: IndoorMapFeatures,
  goal: Cell,
  options: MoveOptions,
  session: MoveSession,
): MoveResult {
  const grid =
    options.start === undefined
      ? features.grid
      : {
          ...features.grid,
          center: options.start.cell,
          z:
            options.start.layer !== null &&
            options.start.layer !== undefined &&
            features.grid.heights.has(options.start.layer)
              ? options.start.layer
              : features.grid.z,
        };
  const knownMap = {
    ...features,
    grid,
    start: { cell: grid.center, layer: grid.z },
  };
  if (!coversLayer(grid, grid.center, grid.z)) {
    return {
      kind: "unknown",
      mapId: features.mapId,
      goal,
      windowsRead: features.windowsRead,
      reason: { kind: "start-outside-grid", start: grid.center, layer: grid.z },
    };
  }
  if (!coversCell(grid, goal)) {
    return {
      kind: "unknown",
      mapId: features.mapId,
      goal,
      windowsRead: features.windowsRead,
      reason: { kind: "incomplete-terrain", goal, detail: "目标格不在读到的碰撞网格里" },
    };
  }

  const cuts = layeredCuts(session, features.mapId);
  const route = layeredRouteAvoiding(grid, goal, new Set(), cuts);
  const path = route.path;
  if (!sameCell(lastNodeCell(path), goal)) {
    return {
      kind: "unreachable",
      mapId: features.mapId,
      goal,
      windowsRead: features.windowsRead,
      world: false,
      events: features.events,
      entrances: new Set(features.entrances.map((cell) => cellKey(cell[0], cell[1]))),
      reason: noPath(
        goal,
        path.map(([x, y]) => [x, y] as const),
      ),
    };
  }

  const cells = path.map(([x, y]) => [x, y] as const);
  const steps = routeSteps(grid, path, knownMap.jumps);
  return {
    kind: "planned",
    mapId: features.mapId,
    goal,
    windowsRead: features.windowsRead,
    world: false,
    events: features.events,
    entrances: new Set(features.entrances.map((cell) => cellKey(cell[0], cell[1]))),
    complete: true,
    path: steps,
    cells,
    dangers: route.danger.map(([x, y]) => [x, y] as const),
    passages: route.passage.map(([x, y]) => [x, y] as const),
    jumps: usedJumps(knownMap.jumps, cells),
  };
}

function noPath(goal: Cell, path: readonly Cell[]): NoPathReason {
  return { kind: "no-path", goal, closest: lastCell(path) ?? goal };
}

function coversLayer(
  grid: { readonly heights: ReadonlyMap<number, readonly string[]> },
  cell: Cell,
  layer: number,
): boolean {
  const row = grid.heights.get(layer)?.[cell[1]];
  return row !== undefined && cell[0] >= 0 && cell[0] < row.length;
}

function coversCell(
  grid: { readonly heights: ReadonlyMap<number, readonly string[]> },
  cell: Cell,
): boolean {
  for (const rows of grid.heights.values()) {
    const row = rows[cell[1]];
    if (row !== undefined && cell[0] >= 0 && cell[0] < row.length) return true;
  }
  return false;
}

function valueAt(grid: CellGrid, cell: Cell): CellValue | undefined {
  const [x0, y0] = grid.origin;
  const row = grid.attr[cell[1] - y0];
  if (row === undefined) return undefined;
  const index = cell[0] - x0;
  if (index < 0 || index >= row.length) return undefined;
  return row[index] ?? null;
}

function lastCell(path: readonly (readonly [number, number])[]): Cell | null {
  return path[path.length - 1] ?? null;
}

function lastNodeCell(path: readonly LayerNode[]): Cell | null {
  const node = path[path.length - 1];
  return node === undefined ? null : [node[0], node[1]];
}

function sameCell(left: Cell | null, right: Cell | null): boolean {
  return left !== null && right !== null && left[0] === right[0] && left[1] === right[1];
}

/** Classify each path node as a plain step, a jump or a forced/gimmick move. */
function routeSteps(
  grid: IndoorMapFeatures["grid"],
  route: readonly LayerNode[],
  jumps: readonly MapJump[],
): MoveStep[] {
  const jumpEdges = new Set(jumpMoves(jumps).map((move) => edgeKey(move.from, move.to)));
  const steps: MoveStep[] = [];
  for (let index = 0; index < route.length; index += 1) {
    const node = route[index];
    if (node === undefined) continue;
    const cell: Cell = [node[0], node[1]];
    const before = route[index - 1];
    const kind = before === undefined ? "walk" : stepKind(grid, before, node, jumpEdges);
    steps.push({ cell, layer: node[2], kind });
  }
  return steps;
}

function stepKind(
  grid: IndoorMapFeatures["grid"],
  from: LayerNode,
  to: LayerNode,
  jumpEdges: ReadonlySet<string>,
): MoveStepKind {
  const fromCell: Cell = [from[0], from[1]];
  const toCell: Cell = [to[0], to[1]];
  const move = (grid.moves?.get(cellKey(fromCell[0], fromCell[1])) ?? []).find((candidate) => {
    if (!sameCell(candidate.to, toCell)) return false;
    return (candidate.toLayer ?? from[2]) === to[2];
  });
  if (move !== undefined) {
    if (move.kind === "conveyor") return "conveyor";
    if (move.kind === "fall") return "fall";
    if (move.kind === "jump") return "jump";
    if (move.how.includes("传送带")) return "conveyor";
    if (move.how.includes("掉下去")) return "fall";
    if (move.how.includes("调查后跳") || move.how.includes("跳石")) return "jump";
  }
  if (to[2] !== from[2]) return "layer";
  if (jumpEdges.has(edgeKey(fromCell, toCell))) return "jump";
  return "walk";
}

function usedJumps(jumps: readonly MapJump[], cells: readonly Cell[]): MapJump[] {
  const edges = new Set<string>();
  for (let index = 1; index < cells.length; index += 1) {
    const from = cells[index - 1];
    const to = cells[index];
    if (from !== undefined && to !== undefined) edges.add(edgeKey(from, to));
  }
  return jumps.filter((jump) =>
    jumpMoves([jump]).some((move) => edges.has(edgeKey(move.from, move.to))),
  );
}
