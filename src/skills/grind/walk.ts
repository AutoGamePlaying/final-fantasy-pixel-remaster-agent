/**
 * Grind walking helpers (docs/game-split.md §3.3 `readWalkGrid/nextStep/stepTo` and
 * `leaveChocobo`, §4 `skills/grind/walk` and §5 task I). The old loop had its own walking state
 * machine; this module filters walkable cells from live collision/terrain and chooses straight
 * pacing lines (preferring 1-cell-wide corridors or room rows of 3-6 steps) so
 * `skills/move.navigate` walks cleanly between endpoints instead of hitting walls.
 *
 * 11-10 live: the opening starts the party on Boko, and the old grind rode it for eight minutes
 * without one battle. A ground mount must be left before grinding, and the game only proves the
 * dismount by changing `sample.field.moveState`; the key press alone is not enough.
 *
 * 12-14 live (task 109): on FF5 Wind Shrine 3F (map 205), rotating fixed offsets without checking
 * collision wasted ~40% of moves on walls or unreachable goals (83 no-path and 16 blocked out of
 * 239 moves). Read live collision from `MoveSession.liveGrids` (or once via `readMapFeatures`),
 * keep only walkable cells, and pace back and forth between the two ends of a straight line.
 */

import {
  LAYER_Z,
  OPEN,
  cellKey,
  edgeKey,
  halfWallBlocks,
  mapById,
  terrainRule,
  worldPoint,
  type Cell,
  type GameData,
  type GameMap,
} from "../../data/index.ts";
import {
  createGameClient,
  type EncounterRegion,
  type GameEntity,
  type GameIO,
  type Sample,
} from "../../io/index.ts";
import {
  layeredCuts,
  readMapFeatures,
  worldCuts,
  type LiveMapGrid,
  type MoveMode,
  type MoveSession,
  type MoveUnknownReason,
} from "../move/index.ts";

/** How long a chocobo dismount is watched for before giving up (old task 128). */
export const CHOCOBO_DISMOUNT_MS = 4_000;
const DISMOUNT_POLL_MS = 300;

/** Consecutive failures to reach one line endpoint before switching to another straight line. */
export const MAX_PACE_ENDPOINT_FAILURES = 2;

const MIN_PACE_STEPS = 2;
const PREFERRED_MIN_STEPS = 3;
const PREFERRED_MAX_STEPS = 6;
/** Span used when slicing a longer straight run (5 steps = 6 cells, inside 3-6 either way). */
const SLICE_PACE_STEPS = 5;
const PACE_SEARCH_RADIUS = 18;
const NEARBY_CORRIDOR_DISTANCE = 10;

const EMPTY_STRINGS: ReadonlySet<string> = new Set();

const CARDINAL_STEPS: readonly Cell[] = [
  [1, 0],
  [-1, 0],
  [0, 1],
  [0, -1],
];

const STEPS: readonly Cell[] = [
  [1, 0],
  [-1, 0],
  [0, 1],
  [0, -1],
  [1, 1],
  [-1, 1],
  [1, -1],
  [-1, -1],
  [2, 0],
  [-2, 0],
  [0, 2],
  [0, -2],
];

export type OnFootResult =
  | {
      readonly kind: "on-foot";
      readonly dismounted: boolean;
      readonly detail: string;
    }
  | { readonly kind: "failed"; readonly detail: string }
  | { readonly kind: "unknown"; readonly detail: string };

export interface PaceLine {
  readonly axis: "horizontal" | "vertical";
  readonly start: Cell;
  readonly end: Cell;
  readonly cells: readonly Cell[];
  /** Number of steps between `start` and `end` (`cells.length - 1`). */
  readonly steps: number;
  /** True when every cell on the line has non-walkable cells on both perpendicular sides. */
  readonly narrow: boolean;
}

export interface PacePlan {
  readonly target: Cell;
  readonly mode: "line" | "adjacent" | "fallback";
  readonly line: PaceLine | null;
}

export interface WalkSurface {
  readonly isWalkable: (cell: Cell) => boolean;
  readonly isEdgeOpen: (from: Cell, to: Cell) => boolean;
  readonly walkableNeighbors: (cell: Cell) => Cell[];
}

export interface WalkSurfaceInput {
  readonly live: LiveMapGrid;
  readonly map: GameMap | undefined;
  readonly exitCells: ReadonlySet<string>;
  readonly region: EncounterRegion | null;
  readonly here: Cell;
  readonly mode: MoveMode;
  readonly session: MoveSession;
}

export interface ChooseTargetOptions {
  readonly mapId: number;
  readonly here: Cell;
  readonly data: GameData;
  readonly exitCells: ReadonlySet<string>;
  readonly region: EncounterRegion | null;
  readonly mode: MoveMode;
  readonly session: MoveSession;
  readonly say: (line: string) => void;
}

export interface PaceOutcome {
  readonly mode: PacePlan["mode"];
  readonly target: Cell;
  readonly reached: boolean;
  readonly blocked: boolean;
  readonly battles: number;
}

function errorText(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

function sameCell(left: Cell | null, right: Cell | null): boolean {
  return left !== null && right !== null && left[0] === right[0] && left[1] === right[1];
}

function manhattan(left: Cell, right: Cell): number {
  return Math.abs(left[0] - right[0]) + Math.abs(left[1] - right[1]);
}

async function readMoveState(io: GameIO): Promise<string | null> {
  const sample: Sample = await createGameClient(io).sample();
  if (sample.field === null) return null;
  return sample.field.moveState ?? "";
}

/**
 * Leave a ground chocobo before grinding. A ship is not left here: the ship check is whether
 * this sea region has encounters at all, which `skills/grind/loop` does from live data.
 */
export async function ensureOnFoot(io: GameIO): Promise<OnFootResult> {
  let ride: string | null;
  try {
    ride = await readMoveState(io);
  } catch (error) {
    return { kind: "unknown", detail: `读骑乘状态失败:${errorText(error)}` };
  }
  if (ride === null) return { kind: "unknown", detail: "快照里没有场地状态,读不到骑着什么" };
  if (ride !== "Chocobo") return { kind: "on-foot", dismounted: false, detail: "" };

  try {
    await createGameClient(io).keys(["Backspace"], { gap: 200 });
  } catch (error) {
    return { kind: "failed", detail: `按取消下鸟失败:${errorText(error)}` };
  }
  const deadline = io.now() + CHOCOBO_DISMOUNT_MS;
  for (;;) {
    try {
      ride = await readMoveState(io);
    } catch (error) {
      return {
        kind: "unknown",
        detail: `下鸟后读骑乘状态失败:${errorText(error)}`,
      };
    }
    if (ride !== "Chocobo") {
      return {
        kind: "on-foot",
        dismounted: true,
        detail: "先从陆行鸟上下来再刷",
      };
    }
    if (io.now() >= deadline) {
      return { kind: "failed", detail: "骑着陆行鸟,按取消也没下来;先下鸟再刷" };
    }
    await io.sleep(DISMOUNT_POLL_MS);
  }
}

function insideRegion(cell: Cell, region: EncounterRegion | null): boolean {
  if (region === null) return true;
  const start = region.start;
  const end = region.end;
  if (start === null || end === null) return true;
  return (
    cell[0] >= Math.min(start[0], end[0]) &&
    cell[0] <= Math.max(start[0], end[0]) &&
    cell[1] >= Math.min(start[1], end[1]) &&
    cell[1] <= Math.max(start[1], end[1])
  );
}

/** Nearby cells to try, nearest ring first; used when live collision cannot be read. */
export function nearbyCells(here: Cell, region: EncounterRegion | null): Cell[] {
  const out: Cell[] = [];
  for (const [dx, dy] of STEPS) {
    const cell: Cell = [here[0] + dx, here[1] + dy];
    if (insideRegion(cell, region)) out.push(cell);
  }
  return out;
}

/** Pick the turn-th candidate so two calls in a row do not stand still. */
export function nextCell(candidates: readonly Cell[], turn: number): Cell | null {
  if (candidates.length === 0) return null;
  return candidates[turn % candidates.length] ?? null;
}

/**
 * A live region restricts walking when its bounds are readable. 11-12/G:4381: a world region's
 * bounds may be all zero, so an unreadable bound means "whole map", never "not in the region".
 */
export function regionBounds(region: EncounterRegion | null): string {
  const start = region?.start;
  const end = region?.end;
  if (start == null || end == null) return "整张地图";
  return `区域 (${start[0]}, ${start[1]})–(${end[0]}, ${end[1]})`;
}

/** Canonical identifier of a pacing line, invariant along its sorted endpoints. */
export function paceLineKey(line: PaceLine): string {
  return `${line.start[0]},${line.start[1]}|${line.end[0]},${line.end[1]}`;
}

function normalizeEntityKind(entity: GameEntity): string {
  const raw = entity.kind ?? entity.class ?? "";
  return raw.replace(/Property$/u, "").toLowerCase();
}

function canBeSolidMapEntity(kind: string): boolean {
  return !kind.includes("npc") && !kind.includes("tileanim") && !kind.includes("effect");
}

function isSolidMapEntity(map: GameMap, entity: GameEntity, cell: Cell): boolean {
  const matchesId = (id: number | null): boolean =>
    entity.id === null || id === null || id === entity.id;
  if (
    map.events.some(
      (event) => event.solid === true && sameCell(event.cell, cell) && matchesId(event.entityId),
    )
  ) {
    return true;
  }
  return (map.solids ?? []).some(
    (solid) => sameCell(solid.cell, cell) && matchesId(solid.entityId),
  );
}

/**
 * Entities whose cells must never be chosen as grind pacing tiles: exits, chests, counters,
 * colliders, NPCs and active solid events/objects.
 */
function isGrindBlockingEntity(entity: GameEntity, map: GameMap | undefined): boolean {
  if (entity.cell === null) return false;
  const kind = normalizeEntityKind(entity);
  if (
    kind.includes("gotomap") ||
    kind.includes("tresurebox") ||
    kind.includes("treasure") ||
    kind.includes("relayinteraction") ||
    kind.includes("collider") ||
    kind.includes("solid") ||
    /npc|person|people/iu.test(kind)
  ) {
    return true;
  }
  if (map !== undefined && (kind.includes("event") || canBeSolidMapEntity(kind))) {
    return isSolidMapEntity(map, entity, entity.cell);
  }
  return false;
}

function cellChar(rows: readonly string[], cell: Cell): string {
  const row = rows[cell[1]];
  if (row === undefined || cell[0] < 0 || cell[0] >= row.length) return "";
  return row[cell[0]] ?? "";
}

function selectCollisionLayer(
  heights: ReadonlyMap<number, readonly string[]>,
  preferred: number | null | undefined,
  here: Cell,
): { readonly z: number; readonly rows: readonly string[] } | null {
  if (heights.size === 0) return null;
  if (preferred !== null && preferred !== undefined) {
    const preferredRows = heights.get(preferred);
    if (preferredRows !== undefined) {
      if (heights.size === 1 || cellChar(preferredRows, here) === "0") {
        return { z: preferred, rows: preferredRows };
      }
    }
  }
  for (const [z, rows] of heights) {
    if (cellChar(rows, here) === "0") return { z, rows };
  }
  for (const [z, rows] of heights) {
    if (OPEN.has(cellChar(rows, here))) return { z, rows };
  }
  if (preferred !== null && preferred !== undefined) {
    const preferredRows = heights.get(preferred);
    if (preferredRows !== undefined) return { z: preferred, rows: preferredRows };
  }
  const first = heights.entries().next();
  return first.done ? null : { z: first.value[0], rows: first.value[1] };
}

function collectBlockedCells(
  live: LiveMapGrid,
  map: GameMap | undefined,
  exitCells: ReadonlySet<string>,
  activeLayer: number | null,
): Set<string> {
  const blocked = new Set<string>(exitCells);
  if (live.grid !== undefined && live.grid !== null) {
    for (const key of live.grid.blocked) blocked.add(key);
    if (activeLayer !== null && live.grid.dangers !== undefined) {
      for (const [key, dangerLayer] of live.grid.dangers) {
        if (dangerLayer === null || dangerLayer === activeLayer) blocked.add(key);
      }
    }
  }
  for (const entity of live.entities) {
    if (entity.active === false || entity.cell === null) continue;
    if (isGrindBlockingEntity(entity, map)) {
      blocked.add(cellKey(entity.cell[0], entity.cell[1]));
    }
  }
  if (map !== undefined) {
    for (const chest of map.chests) {
      if (!chest.hidden) blocked.add(cellKey(chest.cell[0], chest.cell[1]));
    }
    if (map.world !== undefined) {
      for (const exit of map.worldExits) {
        const cell = worldPoint(map.world, exit.point);
        if (cell !== null) blocked.add(cellKey(cell[0], cell[1]));
      }
    }
  }
  return blocked;
}

function makeWalkSurface(
  isWalkable: (cell: Cell) => boolean,
  isEdgeOpen: (from: Cell, to: Cell) => boolean,
): WalkSurface {
  return {
    isWalkable,
    isEdgeOpen,
    walkableNeighbors: (cell: Cell): Cell[] => {
      const out: Cell[] = [];
      for (const [dx, dy] of CARDINAL_STEPS) {
        const next: Cell = [cell[0] + dx, cell[1] + dy];
        if (isWalkable(next) && isEdgeOpen(cell, next)) out.push(next);
      }
      return out;
    },
  };
}

/**
 * Build a walkability predicate from the map's live collision (indoor) or live terrain (world),
 * excluding solid objects, chests, NPCs, exits, conveyors and cells outside the encounter region.
 */
export function buildWalkSurface(input: WalkSurfaceInput): WalkSurface | null {
  const { live, map, exitCells, region, here, mode, session } = input;
  if (live.collision !== null && live.collision.layers.length > 0) {
    const heights = new Map<number, readonly string[]>();
    if (live.grid !== undefined && live.grid !== null && live.grid.heights.size > 0) {
      for (const [z, rows] of live.grid.heights) heights.set(z, rows);
    } else {
      live.collision.layers.forEach((layer, index) => {
        heights.set(LAYER_Z.get(layer.name ?? "") ?? index, layer.rows);
      });
    }
    const preferred = live.grid?.z ?? live.collision.searchLayer;
    const selected = selectCollisionLayer(heights, preferred, here);
    if (selected === null) return null;
    const blocked = collectBlockedCells(live, map, exitCells, selected.z);
    const cuts = layeredCuts(session, live.mapId).get(selected.z) ?? EMPTY_STRINGS;
    // Half-wall cells ("2"-"5") are walkable and close one edge each, as in the route search;
    // 12-14 sim: the cell below FF5 map 193's chest is a "5", the only way out of that pocket.
    return makeWalkSurface(
      (cell) =>
        OPEN.has(cellChar(selected.rows, cell)) &&
        !blocked.has(cellKey(cell[0], cell[1])) &&
        insideRegion(cell, region),
      (from, to) =>
        !cuts.has(edgeKey(from, to)) &&
        !halfWallBlocks(
          cellChar(selected.rows, from),
          cellChar(selected.rows, to),
          to[0] - from[0],
          to[1] - from[1],
        ),
    );
  }

  if (live.world !== null && live.world.cells.size > 0) {
    const world = live.world;
    const blocked = collectBlockedCells(live, map, exitCells, null);
    const rule = terrainRule(mode === "ship", mode === "flying");
    const cuts = worldCuts(session, live.mapId);
    return makeWalkSurface(
      (cell) => {
        const key = cellKey(cell[0], cell[1]);
        if (blocked.has(key)) return false;
        const value = world.cells.get(key);
        return value !== undefined && rule(value) && insideRegion(cell, region);
      },
      (from, to) => !cuts.has(edgeKey(from, to)),
    );
  }
  return null;
}

interface ReachableCell {
  readonly cell: Cell;
  readonly dist: number;
}

function reachableWalkableCells(
  surface: WalkSurface,
  here: Cell,
  radius: number,
): Map<string, ReachableCell> {
  const visited = new Map<string, number>([[cellKey(here[0], here[1]), 0]]);
  const reachable = new Map<string, ReachableCell>();
  if (surface.isWalkable(here)) {
    reachable.set(cellKey(here[0], here[1]), { cell: here, dist: 0 });
  }
  const queue: Cell[] = [here];
  let head = 0;
  while (head < queue.length) {
    const current = queue[head];
    head += 1;
    if (current === undefined) break;
    const dist = visited.get(cellKey(current[0], current[1])) ?? 0;
    if (dist >= radius) continue;
    for (const [dx, dy] of CARDINAL_STEPS) {
      const next: Cell = [current[0] + dx, current[1] + dy];
      const key = cellKey(next[0], next[1]);
      if (visited.has(key)) continue;
      if (!surface.isWalkable(next) || !surface.isEdgeOpen(current, next)) continue;
      visited.set(key, dist + 1);
      reachable.set(key, { cell: next, dist: dist + 1 });
      queue.push(next);
    }
  }
  return reachable;
}

function isNarrowCell(surface: WalkSurface, cell: Cell, axis: "horizontal" | "vertical"): boolean {
  if (axis === "horizontal") {
    return (
      !surface.isWalkable([cell[0], cell[1] - 1]) && !surface.isWalkable([cell[0], cell[1] + 1])
    );
  }
  return !surface.isWalkable([cell[0] - 1, cell[1]]) && !surface.isWalkable([cell[0] + 1, cell[1]]);
}

function splitStraightRuns(
  cells: readonly Cell[],
  axis: "horizontal" | "vertical",
  surface: WalkSurface,
): Cell[][] {
  const runs: Cell[][] = [];
  let current: Cell[] = [];
  for (const cell of cells) {
    const prev = current[current.length - 1];
    const adjacent =
      prev !== undefined &&
      (axis === "horizontal"
        ? cell[0] === prev[0] + 1 && cell[1] === prev[1]
        : cell[1] === prev[1] + 1 && cell[0] === prev[0]) &&
      surface.isEdgeOpen(prev, cell) &&
      surface.isEdgeOpen(cell, prev);
    if (adjacent) {
      current.push(cell);
    } else {
      if (current.length > 0) runs.push(current);
      current = [cell];
    }
  }
  if (current.length > 0) runs.push(current);
  return runs;
}

function narrowSubRuns(
  run: readonly Cell[],
  axis: "horizontal" | "vertical",
  surface: WalkSurface,
): Cell[][] {
  const out: Cell[][] = [];
  let current: Cell[] = [];
  for (const cell of run) {
    if (isNarrowCell(surface, cell, axis)) {
      current.push(cell);
    } else {
      if (current.length > 0) out.push(current);
      current = [];
    }
  }
  if (current.length > 0) out.push(current);
  return out;
}

interface ScoredLine {
  readonly line: PaceLine;
  readonly minDist: number;
  readonly maxEndpointDist: number;
  readonly touchesAvoidedEndpoint: boolean;
}

function buildScoredLine(
  cells: readonly Cell[],
  axis: "horizontal" | "vertical",
  surface: WalkSurface,
  reachable: ReadonlyMap<string, ReachableCell>,
  here: Cell,
  avoidedEndpoints: ReadonlySet<string>,
): ScoredLine | null {
  const start = cells[0];
  const end = cells[cells.length - 1];
  if (start === undefined || end === undefined || cells.length < MIN_PACE_STEPS + 1) return null;
  let minDist = Number.POSITIVE_INFINITY;
  let narrow = true;
  for (const cell of cells) {
    const entry = reachable.get(cellKey(cell[0], cell[1]));
    if (entry !== undefined && entry.dist < minDist) minDist = entry.dist;
    if (!isNarrowCell(surface, cell, axis)) narrow = false;
  }
  const line: PaceLine = {
    axis,
    start,
    end,
    cells,
    steps: cells.length - 1,
    narrow,
  };
  return {
    line,
    minDist,
    maxEndpointDist: Math.max(manhattan(here, start), manhattan(here, end)),
    touchesAvoidedEndpoint:
      avoidedEndpoints.has(cellKey(start[0], start[1])) ||
      avoidedEndpoints.has(cellKey(end[0], end[1])),
  };
}

function sliceIndicesForRun(
  run: readonly Cell[],
  sliceLen: number,
  reachable: ReadonlyMap<string, ReachableCell>,
): number[] {
  const maxStart = run.length - sliceLen;
  let anchor = 0;
  let bestDist = Number.POSITIVE_INFINITY;
  for (let index = 0; index < run.length; index += 1) {
    const cell = run[index];
    if (cell === undefined) continue;
    const dist = reachable.get(cellKey(cell[0], cell[1]))?.dist ?? Number.POSITIVE_INFINITY;
    if (dist < bestDist) {
      bestDist = dist;
      anchor = index;
    }
  }
  const clamp = (value: number): number => Math.max(0, Math.min(maxStart, value));
  const starts = new Set<number>([
    clamp(anchor - Math.floor(SLICE_PACE_STEPS / 2)),
    clamp(anchor),
    clamp(anchor - SLICE_PACE_STEPS),
    0,
    maxStart,
  ]);
  for (let index = 0; index <= maxStart; index += 3) starts.add(index);
  return [...starts];
}

function collectRunCandidates(
  run: readonly Cell[],
  axis: "horizontal" | "vertical",
  surface: WalkSurface,
  reachable: ReadonlyMap<string, ReachableCell>,
  here: Cell,
  excludedLines: ReadonlySet<string>,
  avoidedEndpoints: ReadonlySet<string>,
  into: Map<string, ScoredLine>,
): void {
  const steps = run.length - 1;
  if (steps < MIN_PACE_STEPS) return;
  const slices: readonly (readonly Cell[])[] =
    steps <= PREFERRED_MAX_STEPS
      ? [run]
      : sliceIndicesForRun(run, SLICE_PACE_STEPS + 1, reachable).map((start) =>
          run.slice(start, start + SLICE_PACE_STEPS + 1),
        );
  for (const slice of slices) {
    const scored = buildScoredLine(slice, axis, surface, reachable, here, avoidedEndpoints);
    if (scored === null) continue;
    const key = paceLineKey(scored.line);
    if (excludedLines.has(key) || into.has(key)) continue;
    into.set(key, scored);
  }
}

function compareScoredLines(left: ScoredLine, right: ScoredLine): number {
  const leftPreferred =
    left.line.steps >= PREFERRED_MIN_STEPS && left.line.steps <= PREFERRED_MAX_STEPS ? 1 : 0;
  const rightPreferred =
    right.line.steps >= PREFERRED_MIN_STEPS && right.line.steps <= PREFERRED_MAX_STEPS ? 1 : 0;
  if (leftPreferred !== rightPreferred) return rightPreferred - leftPreferred;

  if (left.touchesAvoidedEndpoint !== right.touchesAvoidedEndpoint) {
    return left.touchesAvoidedEndpoint ? 1 : -1;
  }

  const leftCorridor = left.line.narrow && left.minDist <= NEARBY_CORRIDOR_DISTANCE ? 1 : 0;
  const rightCorridor = right.line.narrow && right.minDist <= NEARBY_CORRIDOR_DISTANCE ? 1 : 0;
  if (leftCorridor !== rightCorridor) return rightCorridor - leftCorridor;

  if (left.minDist !== right.minDist) return left.minDist - right.minDist;

  const leftHorizontal = left.line.axis === "horizontal" ? 1 : 0;
  const rightHorizontal = right.line.axis === "horizontal" ? 1 : 0;
  if (leftHorizontal !== rightHorizontal) return rightHorizontal - leftHorizontal;

  if (left.line.steps !== right.line.steps) return right.line.steps - left.line.steps;

  if (left.maxEndpointDist !== right.maxEndpointDist) {
    return left.maxEndpointDist - right.maxEndpointDist;
  }

  return (
    left.line.start[1] - right.line.start[1] ||
    left.line.start[0] - right.line.start[0] ||
    left.line.end[1] - right.line.end[1] ||
    left.line.end[0] - right.line.end[0]
  );
}

/**
 * Select the best reachable straight pacing line from `here`, preferring a nearby 1-cell-wide
 * corridor or a room row of 3-6 steps, or null if no straight line of length >= 2 exists.
 */
export function selectPaceLine(
  surface: WalkSurface,
  here: Cell,
  excludedLines: ReadonlySet<string> = EMPTY_STRINGS,
  avoidedEndpoints: ReadonlySet<string> = EMPTY_STRINGS,
): PaceLine | null {
  const reachable = reachableWalkableCells(surface, here, PACE_SEARCH_RADIUS);
  if (reachable.size < MIN_PACE_STEPS + 1) return null;

  const byRow = new Map<number, Cell[]>();
  const byCol = new Map<number, Cell[]>();
  for (const { cell } of reachable.values()) {
    const row = byRow.get(cell[1]) ?? [];
    row.push(cell);
    byRow.set(cell[1], row);

    const col = byCol.get(cell[0]) ?? [];
    col.push(cell);
    byCol.set(cell[0], col);
  }

  const candidates = new Map<string, ScoredLine>();
  const collectAxis = (
    groups: ReadonlyMap<number, Cell[]>,
    axis: "horizontal" | "vertical",
  ): void => {
    for (const group of groups.values()) {
      group.sort((a, b) => (axis === "horizontal" ? a[0] - b[0] : a[1] - b[1]));
      for (const run of splitStraightRuns(group, axis, surface)) {
        for (const sub of narrowSubRuns(run, axis, surface)) {
          collectRunCandidates(
            sub,
            axis,
            surface,
            reachable,
            here,
            excludedLines,
            avoidedEndpoints,
            candidates,
          );
        }
        collectRunCandidates(
          run,
          axis,
          surface,
          reachable,
          here,
          excludedLines,
          avoidedEndpoints,
          candidates,
        );
      }
    }
  };

  collectAxis(byRow, "horizontal");
  collectAxis(byCol, "vertical");

  const ranked = [...candidates.values()].sort(compareScoredLines);
  return ranked[0]?.line ?? null;
}

function hasUsableGrid(live: LiveMapGrid | undefined, here: Cell): live is LiveMapGrid {
  if (live === undefined) return false;
  if (live.collision !== null && live.collision.layers.length > 0) return true;
  if (live.world !== null && live.world.cells.size > 0) {
    return live.world.cells.has(cellKey(here[0], here[1]));
  }
  return false;
}

function readReasonText(reason: MoveUnknownReason): string {
  switch (reason.kind) {
    case "position-unreadable":
    case "cells-unreadable":
    case "collision-unreadable":
    case "entities-unreadable":
    case "static-map-missing":
      return reason.detail;
    case "map-mismatch":
      return `期望地图 ${reason.expected},实际 ${reason.actual ?? "未知"}`;
    case "start-outside-grid":
      return `起点 (${reason.start[0]},${reason.start[1]}) 不在碰撞网格里`;
    case "world-window-limit":
      return `世界地形窗口读满 ${reason.windows} 个`;
    case "incomplete-terrain":
      return reason.detail ?? "地形不完整";
  }
}

async function ensureLiveMapGrid(
  io: GameIO,
  options: ChooseTargetOptions,
  readFailedMaps: Set<number>,
): Promise<LiveMapGrid | null> {
  const { mapId, here, data, mode, session, say } = options;
  const cached = session.liveGrids.get(mapId);
  if (hasUsableGrid(cached, here)) return cached;
  if (readFailedMaps.has(mapId)) return null;

  let reason = "实时碰撞为空";
  try {
    const result = await readMapFeatures(io, { data, expectedMapId: mapId, mode, session });
    if (result.kind === "features") {
      const fresh = session.liveGrids.get(mapId);
      if (hasUsableGrid(fresh, here)) return fresh;
    } else {
      reason = readReasonText(result.reason);
    }
  } catch (error) {
    reason = errorText(error);
  }
  readFailedMaps.add(mapId);
  say(`  读不到地图 ${mapId} 的实时碰撞(${reason}),退回按周围格子轮流走`);
  return null;
}

/**
 * Stateful straight-line pacer for one grind call. Caches live collision via `MoveSession`,
 * walks back and forth between the two ends of a straight line, resumes toward the unfinished
 * end after a battle, switches lines after two consecutive failures on one endpoint, and falls
 * back to walkable adjacent cells (or legacy `nearbyCells` when collision is unreadable).
 */
export class GrindPacer {
  private activeLine: PaceLine | null = null;
  private goalEnd: "start" | "end" = "end";
  private endpointFailures = 0;
  private readonly failedLines = new Set<string>();
  private readonly failedEndpoints = new Set<string>();
  private readonly readFailedMaps = new Set<number>();
  private fallbackTurn = 0;

  /** Reset the current straight line (e.g. after resting at an inn and returning). */
  resetLine(): void {
    this.activeLine = null;
    this.endpointFailures = 0;
  }

  /** Choose the next target cell to pass to `move`. */
  async chooseTarget(io: GameIO, options: ChooseTargetOptions): Promise<PacePlan | null> {
    const live = await ensureLiveMapGrid(io, options, this.readFailedMaps);
    if (live === null) return this.legacyFallback(options.here, options.region, options.exitCells);

    const map = mapById(options.data, options.mapId).value;
    const surface = buildWalkSurface({
      live,
      map,
      exitCells: options.exitCells,
      region: options.region,
      here: options.here,
      mode: options.mode,
      session: options.session,
    });
    if (surface === null) {
      if (!this.readFailedMaps.has(options.mapId)) {
        this.readFailedMaps.add(options.mapId);
        options.say(`  地图 ${options.mapId} 的实时碰撞不可用,退回按周围格子轮流走`);
      }
      return this.legacyFallback(options.here, options.region, options.exitCells);
    }

    if (
      this.activeLine !== null &&
      !this.activeLine.cells.every((cell) => surface.isWalkable(cell))
    ) {
      this.activeLine = null;
      this.endpointFailures = 0;
    }

    if (this.activeLine === null) {
      const picked = selectPaceLine(surface, options.here, this.failedLines, this.failedEndpoints);
      if (picked !== null) {
        this.activeLine = picked;
        this.endpointFailures = 0;
        this.goalEnd = initialGoalEnd(options.here, picked);
      }
    }

    if (this.activeLine !== null) {
      let target = this.goalEnd === "start" ? this.activeLine.start : this.activeLine.end;
      if (sameCell(options.here, target)) {
        this.goalEnd = this.goalEnd === "start" ? "end" : "start";
        this.endpointFailures = 0;
        target = this.goalEnd === "start" ? this.activeLine.start : this.activeLine.end;
      }
      return { target, mode: "line", line: this.activeLine };
    }

    const neighbors = surface.walkableNeighbors(options.here);
    const target = nextCell(neighbors, this.fallbackTurn);
    this.fallbackTurn += 1;
    return target === null ? null : { target, mode: "adjacent", line: null };
  }

  /** Record the result of one `move` call so the pacer knows whether to flip or switch lines. */
  recordOutcome(outcome: PaceOutcome): void {
    if (outcome.mode !== "line" || this.activeLine === null) return;
    if (outcome.reached) {
      this.endpointFailures = 0;
      this.goalEnd = this.goalEnd === "start" ? "end" : "start";
      return;
    }
    if (outcome.battles > 0) {
      // Battle interrupted the walk before reaching the endpoint: keep the same goalEnd so the
      // next move continues from the post-battle cell toward the unfinished end.
      this.endpointFailures = 0;
      return;
    }
    if (outcome.blocked) {
      this.endpointFailures += 1;
      if (this.endpointFailures >= MAX_PACE_ENDPOINT_FAILURES) {
        this.failedLines.add(paceLineKey(this.activeLine));
        this.failedEndpoints.add(cellKey(outcome.target[0], outcome.target[1]));
        this.activeLine = null;
        this.endpointFailures = 0;
      }
    }
  }

  private legacyFallback(
    here: Cell,
    region: EncounterRegion | null,
    exitCells: ReadonlySet<string>,
  ): PacePlan | null {
    const candidates = nearbyCells(here, region).filter(
      (cell) => !exitCells.has(cellKey(cell[0], cell[1])),
    );
    const target = nextCell(candidates, this.fallbackTurn);
    this.fallbackTurn += 1;
    return target === null ? null : { target, mode: "fallback", line: null };
  }
}

function initialGoalEnd(here: Cell, line: PaceLine): "start" | "end" {
  if (sameCell(here, line.start)) return "end";
  if (sameCell(here, line.end)) return "start";
  return manhattan(here, line.end) >= manhattan(here, line.start) ? "end" : "start";
}
