/**
 * Same-map partition detours (docs/game-split.md §3.2 `detourToCell/detourSources`, §4
 * `skills/travel/detour` and §5 task H). When a cell is in another static block of the
 * current map, walk out and come back through an entrance whose landing is in the goal's
 * block. An entrance whose landing the data does not know is listed, never walked blindly.
 */

import type { Cell, GameData } from "../../data/index.ts";
import { createGameClient, type GameIO } from "../../io/index.ts";
import {
  createMoveSession,
  isFreePosition,
  navigate,
  readPosition,
  type MoveSession,
  type NavigateResult,
  type NavigateOptions,
} from "../move/index.ts";
import {
  createGraphCache,
  findMapPath,
  isWorldMap,
  landingOf,
  mapWorld,
  staticReach,
} from "./graph.ts";
import {
  ensureEntryTransport,
  resolveStoryRedirectLimit,
  settleTravelStoryChange,
  travelToMap,
  walkToTerrain,
  type TripStoryTracker,
} from "./travel.ts";
import { readVehicles, routeWorldModes } from "./vehicles.ts";
import type {
  DetourEntrance,
  DetourResult,
  ObservedLanding,
  TravelBlocked,
  TravelHop,
  TravelOptions,
  TravelResult,
  TravelStop,
  TravelToCellOptions,
} from "./types.ts";

const MAX_DETOUR_SOURCES = 4;
const MAX_LISTED_SOURCES = 6;
const MAX_SOURCE_EXITS = 3;

function sameCell(left: Cell | null, right: Cell | null): boolean {
  return left !== null && right !== null && left[0] === right[0] && left[1] === right[1];
}

function cellText(cell: Cell | null): string {
  return cell === null ? "读不到格子" : `(${cell[0]}, ${cell[1]})`;
}

function navigateOptions(
  options: TravelOptions,
  session: MoveSession,
  say: (line: string) => void,
): NavigateOptions {
  return {
    data: options.data,
    session,
    ...(options.battle === undefined ? {} : { battle: options.battle }),
    ...(options.saveSlot === undefined ? {} : { saveSlot: options.saveSlot }),
    ...(options.flee === undefined ? {} : { flee: options.flee }),
    ...(options.fight === undefined ? {} : { fight: options.fight }),
    ...(options.story === undefined ? {} : { story: options.story }),
    ...(options.stepEventCells === undefined ? {} : { stepEventCells: options.stepEventCells }),
    say,
  };
}

/** The floor the party stands on, when the live collision reply names it (T:2086). */
async function currentLayer(
  io: GameIO,
  world: ReturnType<typeof mapWorld>,
  mapId: number,
): Promise<number | null> {
  if (isWorldMap(world, mapId)) return null;
  try {
    const collision = await createGameClient(io).collision();
    return collision.layers.length === 0 ? null : collision.searchLayer;
  } catch {
    return null;
  }
}

async function walkTo(
  io: GameIO,
  goal: Cell,
  options: TravelOptions,
  session: MoveSession,
  say: (line: string) => void,
): Promise<NavigateResult> {
  const walk = options.walk ?? navigate;
  return await walk(io, goal, navigateOptions(options, session, say));
}

function travelResultOf(
  result: NavigateResult,
  mapId: number | null,
  cell: Cell | null,
  hops: readonly TravelHop[],
  blocked: readonly TravelBlocked[],
): TravelResult {
  let kind: TravelResult["kind"] = "blocked";
  let stop: TravelStop;
  let endMap = mapId;
  switch (result.kind) {
    case "arrived":
      kind = "arrived";
      endMap = result.mapId;
      stop = { kind: "arrived" };
      break;
    case "unknown":
      kind = "unknown";
      stop = { kind: "position-unknown", detail: result.detail };
      break;
    case "interrupted":
      stop = {
        kind: "story",
        state: result.stop,
        detail: result.detail,
        ...(result.choice === undefined ? {} : { choice: result.choice }),
      };
      break;
    case "blocked":
      stop =
        result.reason === "battle-failed"
          ? { kind: "battle-failed", detail: result.detail }
          : { kind: "no-path", detail: result.detail, gaps: [] };
      break;
    case "budget-exhausted":
      stop = { kind: "no-path", detail: result.detail, gaps: [] };
      break;
    case "map-changed":
      endMap = result.mapId ?? mapId;
      stop = { kind: "no-path", detail: result.detail, gaps: [] };
      break;
    default:
      stop = { kind: "no-path", detail: result.detail, gaps: [] };
      break;
  }
  return {
    kind,
    reached: kind === "arrived",
    mapId: endMap,
    cell,
    hops: [...hops],
    blocked: [...blocked],
    stop,
    detail: result.detail,
  };
}

function landingKey(landing: ObservedLanding): string {
  return `${landing.cell[0]},${landing.cell[1]}:${landing.layer ?? "*"}`;
}

function gatherLandings(
  world: ReturnType<typeof mapWorld>,
  data: GameData,
  mapId: number,
): ObservedLanding[] {
  const found = new Map<string, ObservedLanding>();
  for (const point of data.points) {
    if (point.mapId !== mapId) continue;
    const landing: ObservedLanding = {
      cell: point.cell,
      layer: point.layer ?? null,
    };
    found.set(landingKey(landing), landing);
  }
  // An exit from another map is an entrance too, even when the destination has no PointIn row.
  for (const [sourceMap] of world.maps) {
    if (sourceMap === mapId) continue;
    for (const exit of world.exits.get(sourceMap) ?? []) {
      if (exit.toMap !== mapId) continue;
      const landing = landingOf(world, sourceMap, exit);
      if (landing !== null) found.set(landingKey(landing), landing);
    }
  }
  return [...found.values()];
}

interface Source {
  readonly mapId: number;
  readonly hops: number;
  readonly exits: readonly {
    readonly cell: Cell;
    readonly landing: Cell | null;
  }[];
}

/**
 * When a cell is in another block of the current map, walk out and come back through an
 * entrance that does reach it. 11-09, Walse Castle 54: (36,33) cannot reach the world-map
 * exit, but entering again from map 55 at (28,33) can. 11-09, map 261: a landing in another
 * block is dropped, because that was the round trip that kept the party in the wrong block.
 */
export async function detourToCell(
  io: GameIO,
  goal: Cell,
  options: TravelOptions,
): Promise<DetourResult> {
  const session = options.session ?? createMoveSession();
  const say = options.say ?? (() => undefined);
  const start = await readPosition(io);
  if (start.kind === "unknown") {
    return { kind: "unknown", detail: start.reason.detail };
  }
  const mapId = start.position.map;
  const cell = start.position.cell;
  if (mapId === null || cell === null) {
    return {
      kind: "unknown",
      detail: "读不到当前地图或格子,不能判断要不要绕路",
    };
  }
  const scriptEdges = options.scriptEdges ?? [];
  const world = mapWorld(options.data, options.rides ?? [], scriptEdges);
  if (isWorldMap(world, mapId)) {
    return { kind: "not-needed", detail: "世界地图按步行区判断,不做同图绕行" };
  }
  const vehicles = await readVehicles(io);
  if (!vehicles.available || !vehicles.ready) {
    return {
      kind: "unknown",
      detail: vehicles.detail ?? "读不到交通工具状态,不能判断同图绕行会不会走海路",
    };
  }
  const worldModes = await routeWorldModes(io, options.data, vehicles, mapId);
  if (worldModes === null) {
    return { kind: "unknown", detail: "读不到交通工具能走的模式" };
  }
  const cache = createGraphCache();
  const startLanding: ObservedLanding = {
    cell,
    layer: await currentLayer(io, world, mapId),
  };
  const direct = staticReach(world, mapId, startLanding, goal, null, cache);
  if (direct.kind !== "unreachable") {
    return {
      kind: "not-needed",
      detail:
        direct.kind === "reachable"
          ? "目标就在当前连通区"
          : `没有证据说目标不连通:${direct.detail}`,
    };
  }

  const landings = gatherLandings(world, options.data, mapId).filter(
    (landing) => !sameCell(landing.cell, cell),
  );
  const reachable = landings.filter(
    (landing) => staticReach(world, mapId, landing, goal, null, cache).kind === "reachable",
  );

  const sources: Source[] = [];
  for (const [sourceMap] of world.maps) {
    if (sourceMap === mapId) continue;
    const exits: { cell: Cell; landing: Cell | null }[] = [];
    for (const exit of world.exits.get(sourceMap) ?? []) {
      if (exit.toMap !== mapId) continue;
      const landing = landingOf(world, sourceMap, exit);
      if (landing === null) continue;
      if (staticReach(world, mapId, landing, goal, null, cache).kind !== "reachable") continue;
      exits.push({ cell: exit.cell, landing: landing.cell });
    }
    if (exits.length === 0) continue;
    const path = findMapPath({
      data: options.data,
      from: mapId,
      to: sourceMap,
      start: cell,
      goal: null,
      worldModes,
      rides: options.rides ?? [],
      scriptEdges,
      flags: options.flags ?? null,
    });
    if (path.kind !== "found") continue;
    sources.push({ mapId: sourceMap, hops: path.hops.length, exits });
  }
  sources.sort((left, right) => left.hops - right.hops || left.mapId - right.mapId);

  const automatic = sources.slice(0, MAX_DETOUR_SOURCES);
  for (const source of automatic) {
    const out = await travelToMap(io, source.mapId, {
      ...options,
      session,
      goal: null,
      goalLayer: null,
    });
    if (!out.reached) continue;
    const back = await travelToMap(io, mapId, {
      ...options,
      session,
      goal: null,
      goalLayer: null,
    });
    if (!back.reached) continue;
    const now = await readPosition(io);
    if (now.kind === "unknown" || now.position.map !== mapId || now.position.cell === null) {
      continue;
    }
    const walked = await walkTo(io, goal, options, session, say);
    if (walked.kind !== "arrived") continue;
    return {
      kind: "detoured",
      mapId,
      cell: walked.cell,
      hops: [...out.hops, ...back.hops],
      detail:
        `目标 ${cellText(goal)} 和原来所在的区域不连通,先出去绕一圈再进来。` +
        `从地图 ${source.mapId} 回来落在 ${cellText(now.position.cell)}。`,
    };
  }

  const entrances: DetourEntrance[] = sources.slice(0, MAX_LISTED_SOURCES).map((source) => ({
    mapId: source.mapId,
    exits: source.exits.slice(0, MAX_SOURCE_EXITS),
  }));
  if (reachable.length > 0) {
    return {
      kind: "no-entrance",
      reachable,
      sources: entrances,
      detail:
        `目标 ${cellText(goal)} 和你现在所在的区域不连通。能走到目标的落点有:` +
        reachable.map((landing) => cellText(landing.cell)).join("、") +
        "。没有找到能自动走通的绕行入口。",
    };
  }
  if (entrances.length > 0) {
    return {
      kind: "no-entrance",
      reachable,
      sources: entrances,
      detail:
        `目标 ${cellText(goal)} 和你现在所在的区域不连通,按地图数据也没有落到目标区的入口;` +
        "这一块可能要从还没走过的出口或机关进来。",
    };
  }
  return {
    kind: "no-entrance",
    reachable,
    sources: [],
    detail: `目标 ${cellText(goal)} 和你现在所在的区域不连通,地图数据里也没有别的入口能到这一块。`,
  };
}

/**
 * Walk to one cell, leaving and re-entering the map when the target is in another block.
 * `mapId` lets a caller ask for a cell on another map; otherwise the current map is used.
 */
export async function travelToCell(
  io: GameIO,
  goal: Cell,
  options: TravelToCellOptions,
): Promise<TravelResult> {
  const session = options.session ?? createMoveSession();
  const say = options.say ?? (() => undefined);
  let mapId = options.mapId ?? null;
  if (mapId !== null) {
    const here = await readPosition(io);
    if (here.kind === "unknown") {
      return {
        kind: "unknown",
        reached: false,
        mapId: here.position?.map ?? null,
        cell: here.position?.cell ?? null,
        hops: [],
        blocked: [],
        stop: { kind: "position-unknown", detail: here.reason.detail },
        detail: here.reason.detail,
      };
    }
    if (here.position.map !== mapId) {
      const out = await travelToMap(io, mapId, { ...options, session, goal });
      if (!out.reached) return out;
      mapId = out.mapId;
    }
  }
  const detour = await detourToCell(io, goal, { ...options, session });
  if (detour.kind === "detoured") {
    return {
      kind: "arrived",
      reached: true,
      mapId: detour.mapId,
      cell: detour.cell,
      hops: detour.hops,
      blocked: [],
      stop: { kind: "arrived" },
      detail: detour.detail,
    };
  }
  if (detour.kind === "unknown") {
    return {
      kind: "unknown",
      reached: false,
      mapId,
      cell: null,
      hops: [],
      blocked: [],
      stop: { kind: "position-unknown", detail: detour.detail },
      detail: detour.detail,
    };
  }
  if (detour.kind === "no-entrance") {
    return {
      kind: "blocked",
      reached: false,
      mapId,
      cell: null,
      hops: [],
      blocked: [],
      stop: { kind: "no-path", detail: detour.detail, gaps: [] },
      detail: detour.detail,
    };
  }
  if (mapId === null) {
    const here = await readPosition(io);
    if (here.kind !== "unknown") mapId = here.position.map;
  }
  if (mapId !== null) {
    const stop = await ensureEntryTransport(io, options, session, say, mapId, goal);
    if (stop !== null) {
      return {
        kind: stop.kind === "vehicle-state" ? "unknown" : "blocked",
        reached: false,
        mapId,
        cell: null,
        hops: [],
        blocked: [],
        stop,
        detail: stop.detail,
      };
    }
  }
  const trip: TripStoryTracker = {
    pausedMs: 0,
    storyMapStops: 0,
    maxStoryRedirects: resolveStoryRedirectLimit(options.limits),
  };
  const hops: TravelHop[] = [];
  for (let round = 0; round <= trip.maxStoryRedirects + 1; round += 1) {
    const walked = await walkToTerrain(io, goal, options, session, say, trip);
    if (
      walked.kind === "interrupted" &&
      walked.stop === "story-map-limit" &&
      trip.storyMapStops >= trip.maxStoryRedirects
    ) {
      const detail = `这次出行里走路途中被剧情换图已经处理了 ${trip.storyMapStops} 次,到上限(${trip.maxStoryRedirects} 次)了`;
      return {
        kind: "blocked",
        reached: false,
        mapId: walked.mapId ?? mapId,
        cell: walked.cell,
        hops,
        blocked: [],
        stop: { kind: "story", state: "story-map-limit", detail },
        detail,
      };
    }
    if (walked.kind !== "map-changed") {
      return travelResultOf(walked, mapId, walked.cell, hops, []);
    }
    let pos = await createGameClient(io).pos();
    let byStory = walked.byStory === true;
    if (!byStory && !isFreePosition(pos)) {
      const settled = await settleTravelStoryChange(
        io,
        options,
        say,
        mapId ?? walked.fromMapId,
        pos,
        trip,
      );
      if (settled.kind === "battle-failed") {
        return {
          kind: "blocked",
          reached: false,
          mapId: pos.map ?? mapId,
          cell: pos.cell,
          hops,
          blocked: [],
          stop: { kind: "battle-failed", detail: settled.detail },
          detail: settled.detail,
        };
      }
      if (settled.kind === "story-stop") {
        return {
          kind: "blocked",
          reached: false,
          mapId: pos.map ?? mapId,
          cell: pos.cell,
          hops,
          blocked: [],
          stop: {
            kind: "story",
            state: settled.state,
            detail: settled.detail,
            ...(settled.choice === undefined ? {} : { choice: settled.choice }),
          },
          detail: settled.detail,
        };
      }
      pos = settled.position;
      byStory = settled.kind === "settled";
    }
    if (!byStory || mapId === null) {
      return travelResultOf(walked, mapId, pos.cell ?? walked.cell, hops, []);
    }
    if (pos.map === mapId) continue;
    if (pos.map === null) {
      return travelResultOf(walked, mapId, pos.cell ?? walked.cell, hops, []);
    }
    const back = await travelToMap(io, mapId, {
      ...options,
      session,
      goal,
      limits: {
        ...options.limits,
        maxStoryRedirects: Math.max(0, trip.maxStoryRedirects - trip.storyMapStops),
      },
    });
    if (!back.reached) return back;
    hops.push(...back.hops);
  }
  const detail = `这次出行里走路途中被剧情换图已经处理了 ${trip.storyMapStops} 次,到上限(${trip.maxStoryRedirects} 次)了`;
  return {
    kind: "blocked",
    reached: false,
    mapId,
    cell: null,
    hops,
    blocked: [],
    stop: { kind: "story", state: "story-map-limit", detail },
    detail,
  };
}
