/**
 * Reads one move's live position and map features (docs/game-split.md §3.1 `blockingCells`,
 * `landingCells`, `collisionLayer` and §5 task B). Static features come from the map file that
 * data/world or data/query supplies; every live read is kept in this move's `MoveSession`, never
 * in an atlas. A reply that cannot be read becomes `unknown`, distinct from a disconnected goal.
 */

import {
  OPEN,
  cellKey,
  dangerCellsFromMap,
  entityLayer,
  hasTerrain,
  jumpMoves,
  jumpsFromObserved,
  layeredGrid,
  mapById,
  passageCellsFromMap,
  pathToward,
  terrainRule,
  worldPoint,
  type Cell,
  type CellGrid,
  type CellValue,
  type DangerCell,
  type GameMap,
  type LayerChange,
  type ObservedMove,
  type PassageCell,
} from "../../data/index.ts";
import { createGameClient } from "../../io/index.ts";
import type { Cells, Collision, GameEntity, GameIO, Position } from "../../io/index.ts";
import { createMoveSession, worldCuts } from "./session.ts";
import type {
  IndoorMapFeatures,
  LiveWorldGrid,
  MapFeaturesUnknown,
  MoveSession,
  ReadFeaturesOptions,
  ReadMapFeaturesResult,
  ReadPositionOptions,
  ReadPositionResult,
  WorldMapFeatures,
} from "./types.ts";

const DEFAULT_WORLD_RADIUS = 24;
const MAX_WORLD_RADIUS = 24;
const DEFAULT_MAX_WORLD_WINDOWS = 40;
const DEFAULT_POSITION_TIMEOUT_MS = 3_000;
const DEFAULT_POSITION_POLL_MS = 150;
const DEFAULT_STABLE_READS = 2;
const ENTITY_QUERY_MAX = 400;
const EMPTY_CELLS: ReadonlySet<string> = new Set();

/*
 * 11-10: Fire-Powered Ship 270's sliding floor is an entity, not a collision change. A map is
 * marked as moving in this move's session so its refusals are treated as a snapshot rather than
 * a permanent wall (the old MOVING_GIMMICK_WORDS list).
 */
const MOVING_GIMMICK_WORDS: readonly string[] = ["滑动地板", "移动平台", "Gimmick"];

function errorText(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

function sameCell(left: Cell | null, right: Cell | null): boolean {
  return left !== null && right !== null && left[0] === right[0] && left[1] === right[1];
}

function clampRadius(value: number | undefined): number {
  if (value === undefined || !Number.isFinite(value)) return DEFAULT_WORLD_RADIUS;
  return Math.max(1, Math.min(MAX_WORLD_RADIUS, Math.trunc(value)));
}

function windowLimit(value: number | undefined): number {
  if (value === undefined || !Number.isFinite(value)) return DEFAULT_MAX_WORLD_WINDOWS;
  return Math.max(1, Math.trunc(value));
}

/**
 * A stable position: the same map and cell, not moving, read this many times in a row. A
 * movement or map fade is a changing read, not a position to plan from.
 */
export async function readPosition(
  io: GameIO,
  options: ReadPositionOptions = {},
): Promise<ReadPositionResult> {
  const client = createGameClient(io);
  const timeoutMs = Math.max(0, options.timeoutMs ?? DEFAULT_POSITION_TIMEOUT_MS);
  const pollMs = Math.max(1, Math.trunc(options.pollMs ?? DEFAULT_POSITION_POLL_MS));
  const stableReads = Math.max(1, Math.trunc(options.stableReads ?? DEFAULT_STABLE_READS));
  const deadline = io.now() + timeoutMs;
  let last: Position | null = null;
  let lastKey: string | null = null;
  let stable = 0;
  let detail = "还没读到位置";

  for (;;) {
    try {
      const position = await client.pos();
      last = position;
      if (position.map !== null && position.cell !== null && !position.moving) {
        const key = `${position.map}:${position.cell[0]},${position.cell[1]}`;
        stable = key === lastKey ? stable + 1 : 1;
        lastKey = key;
        if (stable >= stableReads) return { kind: "ready", position };
      } else {
        lastKey = null;
        stable = 0;
        detail =
          position.map === null
            ? "位置回复里没有地图号"
            : position.cell === null
              ? "位置回复里没有格子"
              : "人物还在格与格之间移动";
      }
    } catch (error) {
      lastKey = null;
      stable = 0;
      detail = errorText(error);
    }
    if (io.now() >= deadline) {
      return { kind: "unknown", reason: { kind: "position-unreadable", detail }, position: last };
    }
    await io.sleep(pollMs);
  }
}

/** Read the current map's live features and keep the raw replies in this move's session. */
export async function readMapFeatures(
  io: GameIO,
  options: ReadFeaturesOptions,
): Promise<ReadMapFeaturesResult> {
  const client = createGameClient(io);
  const session = options.session ?? createMoveSession();
  const positionResult = await readPosition(io);
  if (positionResult.kind === "unknown") {
    return {
      kind: "unknown",
      mapId: options.expectedMapId ?? null,
      reason: positionResult.reason,
    };
  }
  const position = positionResult.position;
  if (position.map === null) {
    return {
      kind: "unknown",
      mapId: options.expectedMapId ?? null,
      reason: { kind: "position-unreadable", detail: "位置回复里没有地图号" },
    };
  }
  const mapId = position.map;
  const expected = options.expectedMapId ?? null;
  if (expected !== null && expected !== mapId) {
    return {
      kind: "unknown",
      mapId,
      reason: { kind: "map-mismatch", expected, actual: mapId },
    };
  }
  const staticMap = mapById(options.data, mapId);
  if (staticMap.value === undefined) {
    return {
      kind: "unknown",
      mapId,
      reason: {
        kind: "static-map-missing",
        mapId,
        detail: staticMap.reason ?? `没有地图 ${mapId} 的静态数据`,
      },
    };
  }
  const map = staticMap.value;

  const radius = clampRadius(options.worldRadius);
  let cells: Cells;
  try {
    cells = await client.cells(radius);
  } catch (error) {
    return unknownFeature(mapId, "cells-unreadable", errorText(error));
  }
  const start = cells.center ?? position.cell;
  if (start === null) {
    return unknownFeature(mapId, "cells-unreadable", "地形回复里没有中心格");
  }
  const grid = cellGridOf(cells.origin, start, cells.attr);
  if (grid === null) {
    return unknownFeature(mapId, "cells-unreadable", "地形回复里没有可用的 origin/attr");
  }

  const world = map.world !== undefined || hasTerrain(grid);
  if (world) {
    return readWorldFeatures(
      (windowRadius, at) => client.cells(windowRadius, at),
      (kind, max) => client.entities(kind, max),
      mapId,
      map,
      position,
      start,
      grid,
      session,
      options,
    );
  }
  return readIndoorFeatures(
    () => client.collision(),
    (kind, max) => client.entities(kind, max),
    mapId,
    map,
    position,
    session,
  );
}

function unknownFeature(
  mapId: number | null,
  kind: "cells-unreadable" | "collision-unreadable" | "entities-unreadable",
  detail: string,
): MapFeaturesUnknown {
  return { kind: "unknown", mapId, reason: { kind, detail } };
}

function cellGridOf(
  origin: Cell | null,
  center: Cell,
  attr: readonly (readonly CellValue[])[],
): CellGrid | null {
  if (origin === null || attr.length === 0) return null;
  return { origin, center, attr };
}

async function readWorldFeatures(
  cellsRead: (radius: number, at: Cell) => Promise<Cells>,
  entitiesRead: (kind: string, max?: number) => Promise<{ readonly entities: GameEntity[] }>,
  mapId: number,
  map: GameMap,
  position: Position,
  start: Cell,
  initial: CellGrid,
  session: MoveSession,
  options: ReadFeaturesOptions,
): Promise<ReadMapFeaturesResult> {
  let liveEntities: readonly GameEntity[];
  try {
    liveEntities = (await entitiesRead("GotoMap", 300)).entities;
  } catch (error) {
    return unknownFeature(mapId, "entities-unreadable", errorText(error));
  }
  // 11-23: a flying drake crosses an arrival point on the world map. Blocking every
  // worldExits point made North Mountain's (226,40) wall off the only way south, so the plan
  // stopped at (231,63). Only live GotoMap objects are closed in the air.
  const mode = options.mode ?? "walk";
  const entrances =
    mode === "flying"
      ? []
      : uniqueCells([
          ...liveEntities.flatMap((entity) =>
            entity.active !== false && entity.cell !== null ? [entity.cell] : [],
          ),
          ...staticWorldEntrances(map),
        ]);
  const terrain = mergeWorldWindow(
    liveWorldGrid(session, mapId) ?? emptyWorldGrid(initial),
    initial,
  );
  session.liveGrids.set(mapId, {
    mapId,
    world: terrain,
    collision: null,
    entities: liveEntities,
  });

  const radius = clampRadius(options.worldRadius);
  const limit = windowLimit(options.maxWorldWindows);
  const rule = terrainRule(mode === "ship", mode === "flying");
  const cuts = worldCuts(session, mapId);
  let windowsRead = 1;

  const routeGrid = (): CellGrid => {
    const merged = gridFromWorld(terrain, start);
    return withoutEntrances(merged, entrances, options.goal);
  };
  let path = options.goal === undefined ? [] : pathToward(routeGrid(), options.goal, rule, cuts);
  let failedWindow: string | null = null;

  while (
    options.goal !== undefined &&
    !sameCell(lastCell(path), options.goal) &&
    windowsRead < limit
  ) {
    const centers = windowCenters(terrain, start, options.goal, limit - windowsRead, radius);
    const center = centers[0];
    if (center === undefined) break;
    try {
      const reply = await cellsRead(radius, center);
      const window = cellGridOf(reply.origin, reply.center ?? center, reply.attr);
      if (window === null) {
        failedWindow = "地形窗口回复里没有可用的 origin/attr";
        break;
      }
      mergeWorldWindow(terrain, window);
      windowsRead += 1;
      path = pathToward(routeGrid(), options.goal, rule, cuts);
    } catch (error) {
      failedWindow = errorText(error);
      break;
    }
  }

  if (
    options.goal !== undefined &&
    !sameCell(lastCell(path), options.goal) &&
    failedWindow !== null
  ) {
    return unknownFeature(
      mapId,
      "cells-unreadable",
      `读到第 ${windowsRead + 1} 个世界窗口时失败：${failedWindow}`,
    );
  }

  const features: WorldMapFeatures = {
    kind: "world",
    mapId,
    position,
    start: { cell: start, layer: null },
    grid: routeGrid(),
    blocked: [],
    entrances,
    events: EMPTY_CELLS,
    landings: [],
    movingGimmick: false,
    windowsRead,
  };
  return { kind: "features", features };
}

async function readIndoorFeatures(
  collisionRead: () => Promise<Collision>,
  entitiesRead: (kind: string, max?: number) => Promise<{ readonly entities: GameEntity[] }>,
  mapId: number,
  map: GameMap,
  position: Position,
  session: MoveSession,
): Promise<ReadMapFeaturesResult> {
  let collision: Collision;
  try {
    collision = await collisionRead();
  } catch (error) {
    return unknownFeature(mapId, "collision-unreadable", errorText(error));
  }
  if (collision.layers.length === 0 || collision.playerCell === null) {
    return unknownFeature(mapId, "collision-unreadable", "碰撞回复里没有层或玩家格子");
  }
  let entities: readonly GameEntity[];
  try {
    entities = (await entitiesRead("All", ENTITY_QUERY_MAX)).entities;
  } catch (error) {
    return unknownFeature(mapId, "entities-unreadable", errorText(error));
  }
  session.liveGrids.set(mapId, {
    mapId,
    world: null,
    collision,
    entities,
  });

  const blocked = new Map<string, Cell>();
  const entrances = new Map<string, Cell>();
  // 11-24 live (task 101): seed live `events` with non-solid step triggers only, never with
  // `solid: true` events or `map.solids` (eventCellsFromMap keeps solids optimistic for static
  // region graphs only). Otherwise a solid DefaultEntity overrides live collision=1 back to 0.
  const events = stepEventCellsFromMap(map);
  const transitions: LayerChange[] = map.toLayers.map((layer) => ({
    cell: layer.cell,
    to: layer.layer,
  }));
  const dangers: DangerCell[] = [...dangerCellsFromMap(map)];
  const passages: PassageCell[] = passageCellsFromMap(map);
  const landings = new Map<string, { readonly cell: Cell; readonly layer: number | null }>();
  let movingGimmick = false;

  for (const entity of entities) {
    // null means the bridge could not read the flag; only an explicit false hides the entity.
    if (entity.active === false || entity.cell === null) continue;
    const cell = entity.cell;
    const key = cellKey(cell[0], cell[1]);
    const kind = entityKind(entity);
    if (kind.includes("gotomap")) {
      entrances.set(key, cell);
      blocked.set(key, cell);
      continue;
    }
    if (kind.includes("tolayer")) {
      transitions.push({ cell, to: entity.layer });
      continue;
    }
    if (kind.includes("pointin")) {
      if ((entity.name ?? "").includes("落下点")) continue;
      landings.set(key, { cell, layer: entityLayer(entity.myLayer) });
      continue;
    }
    if (kind.includes("event")) {
      if (isSolidMapEntity(map, entity, cell)) {
        blocked.set(key, cell);
        events.delete(key);
      } else {
        events.add(key);
      }
      if (isConveyorEvent(entity.name)) {
        // 11-09: the same conveyor/current cell on another floor is ordinary floor.
        dangers.push({ cell, layer: entityLayer(entity.myLayer) });
      }
      continue;
    }
    // 11-24 live (task 101): the bridge reports Tiled object_type 5/10 solid events and door
    // collisions as DefaultEntity / DefaultAnimEntity rather than Event (map 198 sc_e_0013 at
    // (20,11)). Match active live entities against static solid metadata regardless of Event kind.
    if (canBeSolidMapEntity(kind) && isSolidMapEntity(map, entity, cell)) {
      blocked.set(key, cell);
      events.delete(key);
      continue;
    }
    if (isBlockingEntity(kind)) blocked.set(key, cell);
  }
  if (entities.some((entity) => isMovingGimmickEntity(entity))) movingGimmick = true;
  if (movingGimmick) session.movingGimmicks.add(mapId);

  const blockedCells = [...blocked.values()];
  const observed = session.observations.get(mapId) ?? [];
  const walkable = walkableTest(collision, blockedCells);
  const observedJumps = jumpsFromObserved(
    observed.filter((move) => move.kind !== "jump" && move.how.includes("调查后跳")),
    walkable,
  );
  const jumps = [...map.jumps, ...observedJumps];
  const moves: ObservedMove[] = [...observed, ...jumpMoves(jumps)];
  const grid = layeredGrid(
    { ...collision, passages },
    blockedCells,
    transitions,
    moves,
    dangers,
    events,
  );
  if (grid === null) {
    return unknownFeature(mapId, "collision-unreadable", "碰撞回复不能构成分层网格");
  }
  session.liveGrids.set(mapId, {
    mapId,
    world: null,
    collision,
    entities,
    grid,
  });

  const features: IndoorMapFeatures = {
    kind: "indoor",
    mapId,
    position,
    start: { cell: grid.center, layer: grid.z },
    grid,
    jumps,
    blocked: blockedCells,
    entrances: [...entrances.values()],
    events,
    landings: [...landings.values()],
    movingGimmick,
    windowsRead: 1,
  };
  return { kind: "features", features };
}

/** Static world arrival cells, from data/world's world points and world exits. */
function staticWorldEntrances(map: GameMap): Cell[] {
  const world = map.world;
  if (world === undefined) return [];
  const cells: Cell[] = [];
  for (const exit of map.worldExits) {
    const cell = worldPoint(world, exit.point);
    if (cell !== null) cells.push(cell);
  }
  return cells;
}

function entityKind(entity: GameEntity): string {
  const raw = entity.kind ?? entity.class ?? "";
  return raw.replace(/Property$/u, "").toLowerCase();
}

/** Step-trigger cells only: solid events and door collisions are checked against live entities. */
function stepEventCellsFromMap(map: GameMap): Set<string> {
  const out = new Set<string>();
  for (const event of map.events) {
    if (event.cell === null || event.solid === true) continue;
    out.add(cellKey(event.cell[0], event.cell[1]));
  }
  return out;
}

/** Non-NPC live kinds that may carry a static `solid: true` event or `map.solids` collider. */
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

function isBlockingEntity(kind: string): boolean {
  // A plain NPC is not a wall for a planned route: the Tule alley NPC stands on the only cell
  // into the barrel alcove and the old run walked through (11-11, 30 (45,37)). Counters and
  // treasure boxes still block; they are the objects a station must face from outside.
  return (
    kind.includes("tresurebox") || kind.includes("treasure") || kind.includes("relayinteraction")
  );
}

function isConveyorEvent(name: string | null): boolean {
  return (name ?? "").includes("流される");
}

function isMovingGimmickEntity(entity: GameEntity): boolean {
  const words = [entity.name, entity.kind, entity.class].join(" ").toLowerCase();
  return MOVING_GIMMICK_WORDS.some((word) => words.includes(word.toLowerCase()));
}

function walkableTest(collision: Collision, blocked: readonly Cell[]): (cell: Cell) => boolean {
  const occupied = new Set(blocked.map((cell) => cellKey(cell[0], cell[1])));
  return (cell) => {
    if (occupied.has(cellKey(cell[0], cell[1]))) return false;
    return collision.layers.some((layer) => OPEN.has(layer.rows[cell[1]]?.[cell[0]] ?? ""));
  };
}

function uniqueCells(cells: readonly Cell[]): Cell[] {
  const seen = new Set<string>();
  const out: Cell[] = [];
  for (const cell of cells) {
    const key = cellKey(cell[0], cell[1]);
    if (seen.has(key)) continue;
    seen.add(key);
    out.push(cell);
  }
  return out;
}

function emptyWorldGrid(cells: CellGrid): LiveWorldGrid {
  return {
    cells: new Map(),
    minX: cells.origin[0],
    maxX: cells.origin[0] - 1,
    minY: cells.origin[1],
    maxY: cells.origin[1] - 1,
    known: [],
  };
}

function liveWorldGrid(session: MoveSession, mapId: number): LiveWorldGrid | null {
  return session.liveGrids.get(mapId)?.world ?? null;
}

/** Add one live window to the move's terrain, overwriting the cells it covers. */
function mergeWorldWindow(terrain: LiveWorldGrid, grid: CellGrid): LiveWorldGrid {
  const [x0, y0] = grid.origin;
  let maxX = x0 - 1;
  let maxY = y0 - 1;
  for (let j = 0; j < grid.attr.length; j += 1) {
    const row = grid.attr[j] ?? [];
    for (let i = 0; i < row.length; i += 1) {
      const x = x0 + i;
      const y = y0 + j;
      terrain.cells.set(cellKey(x, y), row[i] ?? null);
      if (x < terrain.minX) terrain.minX = x;
      if (x > terrain.maxX) terrain.maxX = x;
      if (y < terrain.minY) terrain.minY = y;
      if (y > terrain.maxY) terrain.maxY = y;
      if (x > maxX) maxX = x;
      if (y > maxY) maxY = y;
    }
  }
  if (grid.attr.length > 0) {
    terrain.known.push({ minX: x0, maxX, minY: y0, maxY });
  }
  return terrain;
}

function gridFromWorld(terrain: LiveWorldGrid, center: Cell): CellGrid {
  const width = Math.max(0, terrain.maxX - terrain.minX + 1);
  const height = Math.max(0, terrain.maxY - terrain.minY + 1);
  const attr: (number | null)[][] = Array.from({ length: height }, () =>
    Array<number | null>(width).fill(null),
  );
  for (const [key, value] of terrain.cells) {
    const comma = key.indexOf(",");
    const x = Number(key.slice(0, comma)) - terrain.minX;
    const y = Number(key.slice(comma + 1)) - terrain.minY;
    const row = attr[y];
    if (row !== undefined && x >= 0 && x < width) row[x] = value;
  }
  return { origin: [terrain.minX, terrain.minY], center, attr };
}

/**
 * The world grid with every entrance but the goal made impassable (null crosses under no rule).
 * 10-27: stepping on another place's entrance walks into it, so a long world route must not
 * cross one; the target entrance stays open because that is the goal.
 */
function withoutEntrances(
  cells: CellGrid,
  entrances: readonly Cell[],
  goal: Cell | undefined,
): CellGrid {
  const [x0, y0] = cells.origin;
  const closed = entrances.filter((cell) => goal === undefined || !sameCell(cell, goal));
  if (closed.length === 0) return cells;
  const attr = cells.attr.map((row) => [...row]);
  for (const [x, y] of closed) {
    const row = attr[y - y0];
    if (row !== undefined && x - x0 >= 0 && x - x0 < row.length) row[x - x0] = null;
  }
  return { ...cells, attr };
}

function windowKnown(terrain: LiveWorldGrid, center: Cell, radius: number): boolean {
  return terrain.known.some(
    (window) =>
      center[0] - radius >= window.minX &&
      center[0] + radius <= window.maxX &&
      center[1] - radius >= window.minY &&
      center[1] + radius <= window.maxY,
  );
}

function segmentDistance(point: Cell, from: Cell, to: Cell): number {
  const dx = to[0] - from[0];
  const dy = to[1] - from[1];
  const lengthSquared = dx * dx + dy * dy;
  if (lengthSquared === 0) {
    return Math.abs(point[0] - from[0]) + Math.abs(point[1] - from[1]);
  }
  const t = Math.max(
    0,
    Math.min(1, ((point[0] - from[0]) * dx + (point[1] - from[1]) * dy) / lengthSquared),
  );
  return Math.abs(point[0] - (from[0] + t * dx)) + Math.abs(point[1] - (from[1] + t * dy));
}

/** Corridor-first window centres toward the goal, skipping windows already read. */
function windowCenters(
  terrain: LiveWorldGrid,
  from: Cell,
  goal: Cell,
  limit: number,
  radius: number,
): Cell[] {
  if (limit <= 0) return [];
  const margin = radius * 2;
  const minX = Math.min(terrain.minX, goal[0]) - margin;
  const maxX = Math.max(terrain.maxX, goal[0]) + margin;
  const minY = Math.min(terrain.minY, goal[1]) - margin;
  const maxY = Math.max(terrain.maxY, goal[1]) + margin;
  const candidates: { center: Cell; distance: number; toGoal: number }[] = [];
  for (let x = minX; x <= maxX; x += radius) {
    for (let y = minY; y <= maxY; y += radius) {
      const center: Cell = [x, y];
      if (windowKnown(terrain, center, radius)) continue;
      candidates.push({
        center,
        distance: segmentDistance(center, from, goal),
        toGoal: Math.abs(center[0] - goal[0]) + Math.abs(center[1] - goal[1]),
      });
    }
  }
  candidates.sort((left, right) => left.distance - right.distance || left.toGoal - right.toGoal);
  return candidates.slice(0, limit).map((candidate) => candidate.center);
}

function lastCell(path: readonly Cell[]): Cell | null {
  return path[path.length - 1] ?? null;
}
