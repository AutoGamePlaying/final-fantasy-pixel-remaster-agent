/**
 * Cross-map travel execution (docs/game-split.md §1 `travelMaxHops`/`travelMaxMinutes`, §2.2
 * `goCell`/`planTravelOptions`, §3.2 `travelToMap`, §4 `skills/travel/travel` and §5 task H).
 * The route comes from `graph.findMapPath` (data only); this module executes it, boards and
 * sails vehicles, and keeps failed exits and observed landings in this trip only.
 * 10-27, the Fire-Powered Ship: a multi-map maze is searched by code, never remembered by the
 * model (old T:3).
 */

import {
  loadVehicleMountEvents,
  mapLayerAt,
  type Cell,
  type FlagState,
  type GameData,
  type GameMapFile,
  type TransportKind,
  type VehicleMountEvent,
  type WorldMode,
} from "../../data/index.ts";
import { isMissingFile } from "../../shared/index.ts";
import { createGameClient, type Collision, type GameIO, type Position } from "../../io/index.ts";
import { regular } from "../battle/fight/index.ts";
import {
  interactAt,
  type InteractionTarget,
  type InteractHandoff,
  type InteractOptions,
} from "../interact/index.ts";
import {
  createMoveSession,
  isFreePosition,
  isLoadingPosition,
  MAP_STORY_LOADING_WAIT_MS,
  navigate,
  readPosition,
  settleMapStory,
  waitLoadingPosition,
  type MoveSession,
  type NavigateResult,
} from "../move/index.ts";
import { advanceStory, type StoryChoice } from "../story/index.ts";
import {
  exitEdgeKey,
  exitsOf,
  findMapPath,
  isWorldMap,
  mapEdgeKey,
  mapWorld,
  scriptEdgeKey,
  staticReach,
  worldModeOfTransport,
} from "./graph.ts";
import { openDoorBeside } from "./doors.ts";
import { attributeCellEvents } from "./events.ts";
import { takeRide } from "./gimmicks.ts";
import type {
  MapHop,
  ObservedLanding,
  TravelBlocked,
  TravelHop,
  TravelLimits,
  TravelOptions,
  TravelResult,
  TravelStop,
  VehicleTable,
} from "./types.ts";
import { DEFAULT_TRAVEL_LIMITS, DEFAULT_TRAVEL_MAX_STORY_REDIRECTS } from "./types.ts";
import {
  board,
  boardingCandidate,
  currentTransportMode,
  dismount,
  land,
  flying as isFlying,
  readVehicles,
  shipApproach,
  vehicleModeText,
  vehicleWorldMode,
  routeWorldModes,
  worldRide,
  type Boarding,
} from "./vehicles.ts";

/** A stepped-on exit reports the old map while the screen fades (old task 168 follow-up). */
export const EXIT_WAIT_MS = 3_000;
export const EXIT_POLL_MS = 150;
const LANDING_LAYER_TRIES = 2;
const LANDING_LAYER_WAIT_MS = 200;

interface ResolvedTravelLimits {
  readonly maxHops: number;
  readonly maxMinutes: number;
  readonly maxStoryRedirects: number;
}

export interface TripStoryTracker {
  pausedMs: number;
  storyMapStops: number;
  readonly maxStoryRedirects: number;
}

export function resolveStoryRedirectLimit(limits: Partial<TravelLimits> | undefined): number {
  const raw = limits?.maxStoryRedirects ?? DEFAULT_TRAVEL_MAX_STORY_REDIRECTS;
  return Math.max(0, Math.trunc(Number.isFinite(raw) ? raw : DEFAULT_TRAVEL_MAX_STORY_REDIRECTS));
}

function limitsOf(limits: Partial<TravelLimits> | undefined): ResolvedTravelLimits {
  const maxHops = limits?.maxHops ?? DEFAULT_TRAVEL_LIMITS.maxHops;
  const maxMinutes = limits?.maxMinutes ?? DEFAULT_TRAVEL_LIMITS.maxMinutes;
  return {
    maxHops: Math.max(
      1,
      Math.trunc(Number.isFinite(maxHops) ? maxHops : DEFAULT_TRAVEL_LIMITS.maxHops),
    ),
    maxMinutes: Number.isFinite(maxMinutes) ? maxMinutes : DEFAULT_TRAVEL_LIMITS.maxMinutes,
    maxStoryRedirects: resolveStoryRedirectLimit(limits),
  };
}

function sameCell(left: Cell | null, right: Cell | null): boolean {
  return left !== null && right !== null && left[0] === right[0] && left[1] === right[1];
}

function cellText(cell: Cell | null): string {
  return cell === null ? "读不到格子" : `(${cell[0]}, ${cell[1]})`;
}

/**
 * Wait for a stepped-on exit's real map change. A single read after the walk still shows the
 * old map during the fade, so require two consistent reads on the new map (old task 168).
 */
async function waitForMapChange(
  io: GameIO,
  fromMap: number,
  initial: Position,
  maxMs = EXIT_WAIT_MS,
): Promise<Position> {
  const client = createGameClient(io);
  let last = initial;
  let stable = 0;
  const deadline = io.now() + maxMs;
  while (io.now() < deadline) {
    await io.sleep(EXIT_POLL_MS);
    const now = await client.pos();
    if (now.map !== null && now.map !== fromMap) {
      const same =
        now.map === last.map &&
        now.cell !== null &&
        last.cell !== null &&
        sameCell(now.cell, last.cell);
      stable = same ? stable + 1 : 0;
      last = now;
      if (stable >= 1) return now;
    } else {
      stable = 0;
      last = now;
    }
  }
  return last;
}

interface LandingRead {
  readonly cell: Cell | null;
  readonly layer: number | null;
}

/** Whether a live collision reply is the map the caller just changed to. */
function collisionMatchesMap(file: GameMapFile, collision: Collision): boolean {
  if (file.collision.length !== collision.layers.length) return false;
  return file.collision.every((layer, index) => {
    const live = collision.layers[index];
    if (live?.name !== layer.name) return false;
    if (live.rows.length !== layer.rows.length) return false;
    return live.rows.every((row, y) => row === layer.rows[y]);
  });
}

/**
 * The landing cell and floor after a map change. The bridge's `pos` can still report the old
 * map's cell for a moment while its map id already changed (11-24, map 192→193: the start
 * stayed at 192's exit (15,2), a wall island on 193, and `findMapPath` said no route). The
 * collision reply carries the player cell and the new map's rows; use it when the rows match
 * the map we arrived on, or when the cell is open on that map. A layer the reply cannot name
 * stays null instead of being invented (T:2086). The caller's fallback is the position it
 * already read.
 */
async function readLanding(
  io: GameIO,
  worldMap: boolean,
  file: GameMapFile | undefined,
  fallback: Cell | null,
): Promise<LandingRead> {
  if (worldMap) return { cell: fallback, layer: null };
  const client = createGameClient(io);
  for (let attempt = 0; attempt < LANDING_LAYER_TRIES; attempt += 1) {
    try {
      const collision = await client.collision();
      const player = collision.playerCell;
      const sameMap = file !== undefined && collisionMatchesMap(file, collision);
      const open =
        player !== null && (sameMap || (file !== undefined && mapLayerAt(file, player) !== null));
      if (collision.layers.length > 0 && player !== null && open) {
        return { cell: player, layer: collision.searchLayer };
      }
    } catch {
      // A map still loading: the layer stays unknown and the next plan reads any height.
    }
    if (attempt + 1 < LANDING_LAYER_TRIES) await io.sleep(LANDING_LAYER_WAIT_MS);
  }
  return { cell: fallback, layer: null };
}

interface ExitOutcome {
  readonly kind:
    | "changed"
    | "same"
    | "interrupted"
    | "unknown"
    | "blocked"
    | "battle-failed"
    | "vehicle"
    | "handoff"
    | "door-failed";
  readonly position: Position | null;
  readonly detail: string;
  readonly stop?: string;
  readonly choice?: StoryChoice;
  readonly handoff?: InteractHandoff;
  /** True when navigate already settled an event-map cutscene before returning `map-changed`. */
  readonly byStory?: boolean;
}

function navOptions(
  options: TravelOptions,
  session: MoveSession,
  say: (line: string) => void,
  mode?: WorldMode,
  trip?: TripStoryTracker,
): Parameters<typeof navigate>[2] {
  const requested =
    mode === undefined
      ? options.mode
      : mode === "drake" || mode === "airship"
        ? "flying"
        : mode === "ship"
          ? "ship"
          : "walk";
  return {
    data: options.data,
    session,
    ...(requested === undefined ? {} : { mode: requested }),
    ...(options.battle === undefined ? {} : { battle: options.battle }),
    ...(options.saveSlot === undefined ? {} : { saveSlot: options.saveSlot }),
    ...(options.flee === undefined ? {} : { flee: options.flee }),
    ...(options.fight === undefined ? {} : { fight: options.fight }),
    ...(options.story === undefined ? {} : { story: options.story }),
    ...(options.stepEventCells === undefined ? {} : { stepEventCells: options.stepEventCells }),
    ...(trip === undefined
      ? {}
      : { budget: { storyMapLimit: Math.max(0, trip.maxStoryRedirects - trip.storyMapStops) } }),
    say,
  };
}

/**
 * The last few cells to a goal: a sea-only goal is sailed to; a land goal is reached by
 * docking beside it and stepping ashore (the step changes Ship to walk). Other goals walk.
 * Keeping this here (not in reachCell) preserves the caller's fight/boss hooks.
 */
export async function walkToTerrain(
  io: GameIO,
  goal: Cell,
  options: TravelOptions,
  session: MoveSession,
  say: (line: string) => void,
  trip?: TripStoryTracker,
): Promise<NavigateResult> {
  const here = await readPosition(io);
  if (here.kind === "unknown" || here.position.map === null || here.position.cell === null) {
    return await walkTo(io, goal, options, session, say, undefined, trip);
  }
  const world = mapWorld(options.data, options.rides ?? [], options.scriptEdges ?? []);
  if (!isWorldMap(world, here.position.map)) {
    return await walkTo(io, goal, options, session, say, undefined, trip);
  }
  const mode = await currentTransportMode(io);
  if (mode !== "ship") return await walkTo(io, goal, options, session, say, undefined, trip);
  const approach = shipApproach(world, here.position.map, goal, here.position.cell);
  if (approach === null) {
    // A sea-only goal has no walk zone, so shipApproach cannot name a shore; sail to it.
    return await walkTo(io, goal, options, session, say, "ship", trip);
  }
  if (!sameCell(approach, here.position.cell)) {
    const sailed = await walkTo(io, approach, options, session, say, "ship", trip);
    if (sailed.kind !== "arrived") return sailed;
  }
  return await walkTo(io, goal, options, session, say, "walk", trip);
}

async function walkTo(
  io: GameIO,
  goal: Cell,
  options: TravelOptions,
  session: MoveSession,
  say: (line: string) => void,
  mode?: WorldMode,
  trip?: TripStoryTracker,
): Promise<NavigateResult> {
  const walk = options.walk ?? navigate;
  const walked = await walk(io, goal, navOptions(options, session, say, mode, trip));
  if (trip !== undefined) {
    trip.pausedMs += (walked.tally.storyPausedMs ?? 0) + (walked.tally.fightPausedMs ?? 0);
    trip.storyMapStops += walked.tally.storyMapStops ?? 0;
  }
  return walked;
}

export type TravelStoryChangeOutcome =
  | { readonly kind: "not-story"; readonly position: Position }
  | { readonly kind: "settled"; readonly position: Position & { readonly map: number } }
  | { readonly kind: "battle-failed"; readonly detail: string }
  | {
      readonly kind: "story-stop";
      readonly state: string;
      readonly detail: string;
      readonly choice?: StoryChoice;
    };

/**
 * 11-24 live (task 99): settle loading, story dialogs and scripted battles when a walk seam
 * returned an unexpected non-free map change (e.g. map 578 `Map_40002` with Event/dialog).
 * Loading/story/battle time is accumulated on `trip.pausedMs`, and redirect count is bounded by
 * `trip.maxStoryRedirects`.
 */
export async function settleTravelStoryChange(
  io: GameIO,
  options: TravelOptions,
  say: (line: string) => void,
  fromMap: number,
  initial: Position,
  trip: TripStoryTracker,
): Promise<TravelStoryChangeOutcome> {
  let pos: Position = initial;
  if (isFreePosition(pos)) return { kind: "not-story", position: pos };
  if (isLoadingPosition(pos)) {
    const loaded = await waitLoadingPosition(io, pos);
    trip.pausedMs += loaded.elapsedMs;
    if (!loaded.ok || loaded.position === null) {
      const mapLabel = loaded.position?.map == null ? "未知" : String(loaded.position.map);
      return {
        kind: "story-stop",
        state: "loading",
        detail: `换到地图 ${mapLabel} 后画面载入超过 ${Math.round(MAP_STORY_LOADING_WAIT_MS / 1000)} 秒还没结束`,
      };
    }
    pos = loaded.position;
    if (isFreePosition(pos) && pos.map !== fromMap) {
      return { kind: "not-story", position: pos };
    }
  }
  if (trip.storyMapStops >= trip.maxStoryRedirects) {
    const mapLabel = pos.map == null ? "未知" : String(pos.map);
    return {
      kind: "story-stop",
      state: "story-map-limit",
      detail: `这次出行里走路途中被剧情换图已经处理了 ${trip.storyMapStops} 次,到上限(${trip.maxStoryRedirects} 次)了(现在在地图 ${mapLabel})`,
    };
  }
  trip.storyMapStops += 1;
  if (isFreePosition(pos) && pos.map === fromMap) {
    return { kind: "settled", position: pos };
  }
  say(
    `  出行途中被剧情换到地图 ${pos.map ?? "未知"},先翻剧情(第 ${trip.storyMapStops}/${trip.maxStoryRedirects} 次)`,
  );
  const settled = await settleMapStory(io, pos, {
    fight: async () => {
      if (options.fight !== undefined) return await options.fight(io, options.battle ?? {});
      const detail = await regular(io, options.battle ?? {}, say, options.saveSlot ?? 20, {
        flee: options.flee === true,
      });
      return { ok: true, detail };
    },
    story: async () => await (options.story ?? advanceStory)(io),
  });
  trip.pausedMs += settled.storyPausedMs + settled.fightPausedMs;
  if (settled.kind === "battle-failed") {
    return { kind: "battle-failed", detail: settled.detail };
  }
  if (settled.kind === "interrupted") {
    return {
      kind: "story-stop",
      state: settled.stop,
      detail: settled.detail,
      ...(settled.choice === undefined ? {} : { choice: settled.choice }),
    };
  }
  return { kind: "settled", position: settled.position };
}

async function reachedCell(
  io: GameIO,
  currentMap: number,
  currentCell: Cell | null,
): Promise<ExitOutcome> {
  const position = await createGameClient(io).pos();
  if (position.map !== null && position.map !== currentMap) {
    return { kind: "changed", position, detail: "换图了" };
  }
  const settled = await waitForMapChange(io, currentMap, position, EXIT_WAIT_MS);
  if (settled.map !== null && settled.map !== currentMap) {
    return { kind: "changed", position: settled, detail: "换图了" };
  }
  return {
    kind: "same",
    position: settled,
    detail: `走到 ${cellText(currentCell)} 却没有换图`,
  };
}

function navigateOutcome(result: NavigateResult): ExitOutcome {
  switch (result.kind) {
    case "arrived":
      return { kind: "same", position: null, detail: result.detail };
    case "map-changed":
      return {
        kind: "changed",
        position: null,
        detail: result.detail,
        ...(result.byStory === true ? { byStory: true } : {}),
      };
    case "blocked":
      if (result.reason === "battle-failed") {
        return { kind: "battle-failed", position: null, detail: result.detail };
      }
      return { kind: "blocked", position: null, detail: result.detail };
    case "interrupted":
      return {
        kind: "interrupted",
        position: null,
        detail: result.detail,
        stop: result.stop,
        ...(result.choice === undefined ? {} : { choice: result.choice }),
      };
    case "unknown":
      return { kind: "unknown", position: null, detail: result.detail };
    case "carried":
    case "budget-exhausted":
      return { kind: "blocked", position: null, detail: result.detail };
  }
}

interface LiveFlags {
  readonly flags: FlagState | null;
  /** Why the live table is unusable; null when it was read. */
  readonly detail: string | null;
}

/** Read the live scenario flags for event attribution; a failed read keeps conditions unknown. */
async function readScenarioFlags(io: GameIO): Promise<LiveFlags> {
  try {
    const current = await createGameClient(io).scenarioflags();
    if (!current.ready) {
      return { flags: null, detail: "scenarioflags 尚未就绪或旧版桥插件不支持" };
    }
    return { flags: current.flags, detail: null };
  } catch (error) {
    const reason = error instanceof Error ? error.message : String(error);
    return { flags: null, detail: `读 scenarioflags 失败：${reason}` };
  }
}

/**
 * A cell next to a town/dungeon entrance to fly to before landing. Flying onto the entrance
 * itself changes the map while still airborne, so the drake would enter the town (11-23:
 * Carwen then had no route at all). The cell must not be another exit; the landing search still
 * uses the real entrance as `near`, so the window only has to be close enough.
 */
function landingApproach(
  world: ReturnType<typeof mapWorld>,
  mapId: number,
  entrance: Cell,
  from: Cell,
): Cell | null {
  const terrain = world.maps.get(mapId)?.world;
  if (terrain === undefined) return null;
  const exitKeys = new Set(exitsOf(world, mapId).map((exit) => `${exit.cell[0]},${exit.cell[1]}`));
  const candidates: Cell[] = [
    [entrance[0] + 1, entrance[1]],
    [entrance[0] - 1, entrance[1]],
    [entrance[0], entrance[1] + 1],
    [entrance[0], entrance[1] - 1],
  ];
  return (
    candidates
      .filter((cell) => {
        const [x, y] = cell;
        if (x < 0 || y < 0 || x >= terrain.width || y >= terrain.height) return false;
        if (exitKeys.has(`${x},${y}`)) return false;
        return terrain.modes.drake?.[y]?.[x] === "1";
      })
      .sort(
        (left, right) =>
          Math.abs(left[0] - from[0]) +
          Math.abs(left[1] - from[1]) -
          (Math.abs(right[0] - from[0]) + Math.abs(right[1] - from[1])),
      )[0] ?? null
  );
}

/**
 * Execute one exit hop: sail/board/fly if needed, walk onto the exit, then watch for the real
 * map change. A ride that stop the route or a ride state that never changes is a structured
 * failure, never a silent walk on foot.
 */
async function takeExit(
  io: GameIO,
  options: TravelOptions,
  session: MoveSession,
  say: (line: string) => void,
  world: ReturnType<typeof mapWorld>,
  vehicles: VehicleTable,
  currentMap: number,
  currentCell: Cell | null,
  hop: MapHop,
  doorTried: Set<string>,
  trip: TripStoryTracker,
): Promise<ExitOutcome> {
  if (currentCell === null) {
    return {
      kind: "unknown",
      position: null,
      detail: "读不到起点格子,没法走出入口",
    };
  }
  let from = currentCell;
  let mode: WorldMode = "walk";
  const onWorld = isWorldMap(world, currentMap);
  const allowed = hop.allowedModes;
  if (allowed !== undefined) {
    const current = await currentTransportMode(io);
    if (current === null) {
      return {
        kind: "vehicle",
        position: null,
        detail: `读不到现在的交通方式，不能确认地图 ${currentMap} 这个入口要什么`,
      };
    }
    const usesWorldLanding =
      onWorld && (current === "ship" || current === "drake" || current === "airship");
    if (!allowed.includes(current) && allowed.includes("walk") && !usesWorldLanding) {
      const off = await dismount(io);
      if (off.kind === "failed") {
        return { kind: "vehicle", position: null, detail: off.detail };
      }
    }
  }
  if (onWorld) {
    const ride = await worldRide(io);
    if (ride.stop !== null) return { kind: "vehicle", position: null, detail: ride.stop };
    const required = hop.requiredMode;
    const airborne = required === "drake" || required === "airship";
    if (ride.flying && airborne) {
      // The entrance is "while flying": stay in the air and fly onto it; landing first would
      // change the entrance condition (the airship-only world exits).
      mode = required;
    } else if (ride.flying) {
      // 10-21: fly near the entrance, land on terrain that can walk to it, then walk in.
      // 11-23: stop next to a town/dungeon, never on its exit cell, or the map changes while
      // still flying and the drake is carried inside (Carwen then had no route at all).
      const indoor = world.maps.get(hop.to)?.world === undefined;
      const approach = indoor ? landingApproach(world, currentMap, hop.cell, from) : null;
      await walkTo(io, approach ?? hop.cell, options, session, say, "drake", trip);
      if (await isFlying(io)) {
        const landed = await land(io, {
          data: options.data,
          session,
          near: hop.cell,
          say,
          ...(options.walk === undefined ? {} : { walk: options.walk }),
        });
        if (landed.kind === "failed") {
          return { kind: "vehicle", position: null, detail: landed.detail };
        }
        from = landed.cell ?? from;
      }
    } else if (ride.mode === "ship") {
      mode = "ship";
    } else if (ride.mode === "chocobo" || ride.mode === "blackChocobo") {
      mode = ride.mode;
    }
    const alreadyRiding =
      required === null || required === "walk" || (airborne && ride.flying) || mode === required;
    if (!alreadyRiding) {
      const boarding = boardingCandidate(
        world,
        currentMap,
        from,
        hop.cell,
        vehicles,
        required === "ship",
      );
      if (boarding === null) {
        return {
          kind: "vehicle",
          position: null,
          detail: `地图 ${currentMap} 的入口 (${hop.cell[0]}, ${hop.cell[1]}) 要求坐${vehicleModeText(required)},但没有能开到那里的${vehicleModeText(required)}`,
        };
      }
      const boarded = await boardOn(io, options, session, say, boarding);
      if (boarded.kind === "failed")
        return { kind: "blocked", position: null, detail: boarded.detail };
      from = boarded.cell;
      mode = boarding.mode;
    } else if (required === null && ride.mode === "walk") {
      const boarding = boardingCandidate(world, currentMap, from, hop.cell, vehicles, false);
      if (boarding !== null) {
        const boarded = await boardOn(io, options, session, say, boarding);
        if (boarded.kind === "failed") {
          return { kind: "blocked", position: null, detail: boarded.detail };
        }
        from = boarded.cell;
        mode =
          boarding.mode === "ship" || boarding.mode === "drake" || boarding.mode === "airship"
            ? boarding.mode
            : "walk";
        // A boarded drake/airship must come down before walking into a town/dungeon: flying
        // onto the entrance changes the map while still airborne (11-23 Carwen).
        if (
          (mode === "drake" || mode === "airship") &&
          world.maps.get(hop.to)?.world === undefined
        ) {
          const approach = landingApproach(world, currentMap, hop.cell, from);
          const flown = await walkTo(io, approach ?? hop.cell, options, session, say, mode, trip);
          if (flown.kind !== "arrived") {
            if (
              flown.kind === "interrupted" ||
              (flown.kind === "blocked" && flown.reason === "battle-failed")
            ) {
              return navigateOutcome(flown);
            }
            if (flown.kind === "map-changed") {
              const position = await createGameClient(io).pos();
              return {
                kind: "changed",
                position,
                detail: flown.detail,
                ...(flown.byStory === true ? { byStory: true } : {}),
              };
            }
            return {
              kind: "blocked",
              position: null,
              detail: `飞到地图 ${currentMap} ${cellText(hop.cell)} 附近时没到降落位置`,
            };
          }
          if (await isFlying(io)) {
            const landed = await land(io, {
              data: options.data,
              session,
              near: hop.cell,
              say,
              ...(options.walk === undefined ? {} : { walk: options.walk }),
            });
            if (landed.kind === "failed") {
              return { kind: "vehicle", position: null, detail: landed.detail };
            }
            from = landed.cell ?? from;
          }
          mode = "walk";
        }
      }
    }
    // 11-11, Tule: the ship cannot walk onto land. Sail to a sea cell beside the exit, then
    // let the ordinary walk take the last cells; the game dismounts when it steps ashore.
    if (mode === "ship" && hop.requiredMode !== "ship") {
      const approach = shipApproach(world, currentMap, hop.cell, from);
      if (approach !== null && !sameCell(approach, from)) {
        const sailed = await walkTo(io, approach, options, session, say, "ship", trip);
        if (sailed.kind !== "arrived") {
          if (
            sailed.kind === "interrupted" ||
            (sailed.kind === "blocked" && sailed.reason === "battle-failed")
          ) {
            return navigateOutcome(sailed);
          }
          if (sailed.kind === "map-changed") {
            const position = await createGameClient(io).pos();
            return {
              kind: "changed",
              position,
              detail: sailed.detail,
              ...(sailed.byStory === true ? { byStory: true } : {}),
            };
          }
          return {
            kind: "blocked",
            position: null,
            detail: `在地图 ${currentMap} 开不到 ${cellText(approach)} 靠岸(去地图 ${hop.to})`,
          };
        }
        // The ship stays on the sea cell; the land step itself changes Ship to walk. Plan the
        // last cells as walking, never press confirm to dismount (the old 11-11 Tule rule).
        mode = "walk";
      }
    }
  }
  // A real parked vehicle can be boarded before an entrance. A script-only waiting NPC is not
  // in the vehicle table; ensureTransportForModes hands that case back to the chapter plan.
  if (allowed !== undefined) {
    const stop = await ensureTransportForModes(
      io,
      options,
      session,
      say,
      currentMap,
      allowed,
      `地图 ${currentMap} (${hop.cell[0]}, ${hop.cell[1]}) 的入口`,
    );
    if (stop !== null) return { kind: "vehicle", position: null, detail: stop.detail };
  } else if (!onWorld && hop.requiredMode !== null) {
    const parked = vehicles.list.find(
      (vehicle) =>
        vehicle.riding === false &&
        vehicle.cell !== null &&
        vehicle.map === currentMap &&
        vehicleWorldMode(vehicle) === hop.requiredMode,
    );
    if (parked !== undefined && parked.cell !== null) {
      const boarded = await boardOn(io, options, session, say, {
        vehicle: parked,
        mode: hop.requiredMode,
        cell: parked.cell,
      });
      if (boarded.kind === "failed") {
        return { kind: "blocked", position: null, detail: boarded.detail };
      }
    }
  }
  if (allowed !== undefined) {
    const now = await currentTransportMode(io);
    if (now === null) {
      return {
        kind: "vehicle",
        position: null,
        detail: `读不到现在的交通方式，不能确认地图 ${currentMap} 这个入口要什么`,
      };
    }
    const stepsAshore =
      onWorld && now === "ship" && allowed.includes("walk") && !allowed.includes("ship");
    if (!allowed.includes(now) && !stepsAshore) {
      return {
        kind: "vehicle",
        position: null,
        detail: `地图 ${currentMap} (${hop.cell[0]}, ${hop.cell[1]}) 只允许 ${allowed.map((entry) => vehicleModeText(entry)).join("、")}，现在是${vehicleModeText(now)}`,
      };
    }
    mode = stepsAshore ? "walk" : now;
  }
  let walked = await walkTo(io, hop.cell, options, session, say, mode, trip);
  if (
    (walked.kind === "blocked" && walked.reason !== "battle-failed") ||
    walked.kind === "budget-exhausted"
  ) {
    // 11-11/11-12/11-24: the live bridge lists a door collision as a solid entity while the
    // collision grid stays open, so the walk stops one cell before the exit. The exported
    // script link names the one switch; open it, clear the failed step, and retry this exit.
    const door = await openDoorBeside(
      io,
      options,
      session,
      say,
      currentMap,
      walked.cell ?? from,
      doorTried,
    );
    if (door.kind === "failed") {
      return { kind: "door-failed", position: null, detail: door.detail };
    }
    if (door.kind === "opened") {
      say(door.detail);
      walked = await walkTo(io, hop.cell, options, session, say, mode, trip);
    }
  }
  if (walked.kind === "map-changed") {
    // 11-24 live: walking onto the exit next to an event cell (191 (32,34) beside (32,35))
    // changed to the planned map, and the event found on the last cell was reported as an
    // off-plan story stop. Arriving on the hop's own target map is the planned exit.
    const position = await createGameClient(io).pos();
    if (walked.byStory === true) {
      return { kind: "changed", position, detail: walked.detail, byStory: true };
    }
    if (position.map === hop.to) return { kind: "changed", position, detail: walked.detail };
    // 11-24 live (task 99): a mid-walk cutscene moved the party onto a non-free event map
    // (e.g. map 578) before reaching this exit. Let travelToMap settle the story first.
    if (!isFreePosition(position)) return { kind: "changed", position, detail: walked.detail };
  }
  if (
    walked.kind === "interrupted" &&
    (walked.stop === "story-map-limit" || walked.mapId !== currentMap)
  ) {
    return navigateOutcome(walked);
  }
  if (walked.kind === "interrupted" || walked.kind === "map-changed") {
    const at = walked.kind === "map-changed" ? walked.fromCell : walked.cell;
    const events =
      at === null
        ? []
        : options.data.events.filter(
            (row) => row.mapId === currentMap && row.cell !== null && sameCell(row.cell, at),
          );
    if (events.length > 0) {
      const live = await readScenarioFlags(io);
      const attribution = attributeCellEvents(events, live.flags);
      const choice =
        walked.kind === "interrupted" && walked.stop === "choice" && walked.choice !== undefined
          ? `；选项:${walked.choice.options.join(" / ")}`
          : "";
      const choiceField =
        walked.kind === "interrupted" && walked.choice !== undefined
          ? { choice: walked.choice }
          : {};
      if (attribution.text !== null) {
        const flagNote = live.detail === null ? "" : `（${live.detail}）`;
        return {
          kind: "interrupted",
          position: null,
          detail: `路上 ${cellText(at)} ${attribution.text}；计划里没有这一站${choice}${flagNote}`,
          stop: walked.kind === "interrupted" ? walked.stop : "event",
          ...choiceField,
        };
      }
      if (walked.kind === "interrupted") {
        // The cell has events, but none of their conditions hold live: do not name one as the
        // cause (11-24, the old `sc_e_0008` report), just say the interruption came from
        // something else.
        return {
          kind: "interrupted",
          position: null,
          detail: `路上 ${cellText(at)} 这一格的事件条件都不成立，可能是别的原因打断${choice}`,
          stop: walked.stop,
          ...choiceField,
        };
      }
    }
    if (walked.kind === "map-changed") {
      const position = await createGameClient(io).pos();
      return { kind: "changed", position, detail: walked.detail };
    }
    return navigateOutcome(walked);
  }
  if (walked.kind === "arrived") {
    if (walked.enteredMap || walked.mapId !== currentMap) {
      const position = await createGameClient(io).pos();
      return { kind: "changed", position, detail: walked.detail };
    }
    return await reachedCell(io, currentMap, walked.cell);
  }
  if (walked.kind === "blocked" && sameCell(walked.cell, hop.cell)) {
    return await reachedCell(io, currentMap, walked.cell);
  }
  return navigateOutcome(walked);
}

/**
 * Execute one script-driven map change: walk onto a step plate, or stand beside a switch and
 * confirm. The trigger kind comes from data/script; an interact edge never tries to walk onto
 * a solid object's cell.
 */
async function takeScriptEdge(
  io: GameIO,
  options: TravelOptions,
  session: MoveSession,
  say: (line: string) => void,
  currentMap: number,
  currentCell: Cell | null,
  hop: MapHop,
  trip: TripStoryTracker,
): Promise<ExitOutcome> {
  if (currentCell === null) {
    return {
      kind: "unknown",
      position: null,
      detail: "读不到起点格子,没法用脚本换图",
    };
  }
  if (hop.trigger !== "interact") {
    const walked = await walkTo(io, hop.cell, options, session, say, undefined, trip);
    if (walked.kind === "map-changed") {
      const position = await createGameClient(io).pos();
      return {
        kind: "changed",
        position,
        detail: walked.detail,
        ...(walked.byStory === true ? { byStory: true } : {}),
      };
    }
    if (walked.kind === "arrived") {
      if (walked.enteredMap || walked.mapId !== currentMap) {
        const position = await createGameClient(io).pos();
        return { kind: "changed", position, detail: walked.detail };
      }
      return await reachedCell(io, currentMap, walked.cell);
    }
    if (walked.kind === "blocked" && sameCell(walked.cell, hop.cell)) {
      return await reachedCell(io, currentMap, walked.cell);
    }
    return navigateOutcome(walked);
  }
  const target: InteractionTarget = {
    kind: "mechanism",
    mapId: currentMap,
    cell: hop.cell,
    name: hop.name,
  };
  const interactOptions: InteractOptions = {
    data: options.data,
    session,
    approach: "adjacent",
    say,
    ...(options.battle === undefined && options.saveSlot === undefined && options.flee === undefined
      ? {}
      : {
          move: {
            ...(options.battle === undefined ? {} : { battle: options.battle }),
            ...(options.saveSlot === undefined ? {} : { saveSlot: options.saveSlot }),
            ...(options.flee === undefined ? {} : { flee: options.flee }),
          },
        }),
  };
  const result = await interactAt(io, target, interactOptions);
  if (result.kind === "handoff") {
    return {
      kind: "handoff",
      position: null,
      detail: result.detail,
      handoff: result,
    };
  }
  if (result.kind === "failed" || result.kind === "uncertain") {
    return { kind: "blocked", position: null, detail: result.detail };
  }
  const position = await createGameClient(io).pos();
  if (position.map !== null && position.map !== currentMap) {
    return { kind: "changed", position, detail: "调查后换图了" };
  }
  const settled = await waitForMapChange(io, currentMap, position);
  if (settled.map !== null && settled.map !== currentMap) {
    return { kind: "changed", position: settled, detail: "调查后换图了" };
  }
  return {
    kind: "blocked",
    position: null,
    detail: `${result.detail}但没有换图`,
  };
}

async function boardOn(
  io: GameIO,
  options: TravelOptions,
  session: MoveSession,
  say: (line: string) => void,
  boarding: Boarding,
): Promise<{ kind: "boarded"; cell: Cell } | { kind: "failed"; detail: string }> {
  const boarded = await board(io, {
    data: options.data,
    session,
    cell: boarding.cell,
    mode: boarding.mode,
    say,
    ...(options.walk === undefined ? {} : { walk: options.walk }),
  });
  if (boarded.kind === "failed") return { kind: "failed", detail: boarded.detail };
  return { kind: "boarded", cell: boarded.cell };
}

function modesOfTransport(allowed: readonly TransportKind[]): readonly WorldMode[] {
  const modes: WorldMode[] = [];
  for (const kind of allowed) {
    const mode = worldModeOfTransport(kind);
    if (mode !== null && !modes.includes(mode)) modes.push(mode);
  }
  return modes;
}

/** An entrance/trigger cell's allow-list, or null when no object there sets one. */
function entryTransportAt(data: GameData, mapId: number, cell: Cell): readonly WorldMode[] | null {
  for (const event of data.events) {
    if (event.mapId !== mapId || event.cell === null || !sameCell(event.cell, cell)) continue;
    if (event.allowedTransport !== undefined) return modesOfTransport(event.allowedTransport);
  }
  for (const exit of data.exits) {
    if (exit.mapId !== mapId || !sameCell(exit.cell, cell)) continue;
    if (exit.allowedTransport !== undefined) return modesOfTransport(exit.allowedTransport);
  }
  return null;
}

/** The only stops this helper reports: a missing/unreadable ride or an unrepresentable list. */
type EntryTransportStop = Extract<TravelStop, { readonly kind: "vehicle" | "vehicle-state" }>;

const MOUNT_EVENTS_CACHE = new WeakMap<GameData, Promise<readonly VehicleMountEvent[]>>();

function missingFileDeep(error: unknown): boolean {
  if (isMissingFile(error)) return true;
  return error instanceof Error && error.cause !== undefined && missingFileDeep(error.cause);
}

async function mountEventsFor(data: GameData): Promise<readonly VehicleMountEvent[]> {
  const cached = MOUNT_EVENTS_CACHE.get(data);
  if (cached !== undefined) return await cached;
  const loading = loadVehicleMountEvents(data.game).catch((error: unknown) => {
    MOUNT_EVENTS_CACHE.delete(data);
    if (missingFileDeep(error)) return [] as readonly VehicleMountEvent[];
    throw error;
  });
  MOUNT_EVENTS_CACHE.set(data, loading);
  return await loading;
}

async function missingMountStation(
  io: GameIO,
  options: TravelOptions,
  mapId: number,
  modes: readonly WorldMode[],
  where: string,
  allowCell?: Cell,
): Promise<EntryTransportStop | "allow" | null> {
  const mounts = (await mountEventsFor(options.data)).filter(
    (event) => event.mapId === mapId && modes.includes(event.vehicle as WorldMode),
  );
  if (mounts.length === 0) return null;
  const entities = await createGameClient(io).entities("All");
  for (const mount of mounts) {
    if (mount.entityId === null) continue;
    const entity = entities.entities.find(
      (candidate) => candidate.id === mount.entityId && candidate.kind === "Npc",
    );
    if (entity?.active !== true) continue;
    if (allowCell !== undefined && sameCell(entity.cell, allowCell)) return "allow";
    const mode = mount.vehicle as WorldMode;
    return {
      kind: "vehicle",
      mode,
      detail:
        `${where}需要${vehicleModeText(mode)}，但本图没有停着的交通工具；` +
        `图上有主动骑乘 NPC「${mount.objectName}」` +
        `（kind:"npc", mapId:${mapId}, file:"${mount.file ?? "未知"}", entityId:${mount.entityId}）` +
        `${entity.cell === null ? "" : `，当前在 (${entity.cell[0]}, ${entity.cell[1]})`}。` +
        `计划里缺少调查它的 talk/story 站，不能改成踩空气上车`,
    };
  }
  return null;
}

/**
 * Make the party's ride satisfy an entrance allow-list before walking in. A walking-only list
 * dismounts first; a one-vehicle list walks to that vehicle and boards it. Multiple vehicles
 * without walking, an unreadable vehicle table and a missing vehicle are reported, never guessed.
 *
 * 11-23: a target on another map is not this helper's job. A vehicle parked there has a cell
 * from that map, and walking to it on the current map chased a world coordinate inside map 189
 * ("目标 (164, 149) 的地形不完整"). The caller travels first, then calls this again on arrival.
 */
async function ensureTransportForModes(
  io: GameIO,
  options: TravelOptions,
  session: MoveSession,
  say: (line: string) => void,
  mapId: number,
  modes: readonly WorldMode[],
  where: string,
  allowCell?: Cell,
): Promise<EntryTransportStop | null> {
  const here = await readPosition(io);
  if (here.kind !== "unknown" && here.position.map !== mapId) return null;
  const current = await currentTransportMode(io);
  if (current === null) {
    return {
      kind: "vehicle-state",
      detail: `读不到现在的交通方式，不能确认${where}要什么`,
    };
  }
  // A list that also allows a land vehicle should use a real parked bird even while walking:
  // the next world-map hop may need it. If only a mount NPC exists, stop for a planned talk.
  if (current === "walk" && modes.includes("walk")) {
    const vehicles = await readVehicles(io);
    const parked =
      vehicles.available && vehicles.ready
        ? vehicles.list.find(
            (vehicle) =>
              vehicle.riding === false &&
              vehicle.cell !== null &&
              vehicle.map === mapId &&
              ((vehicleWorldMode(vehicle) === "chocobo" && modes.includes("chocobo")) ||
                (vehicleWorldMode(vehicle) === "blackChocobo" && modes.includes("blackChocobo"))),
          )
        : undefined;
    if (parked !== undefined && parked.cell !== null) {
      const mode = vehicleWorldMode(parked);
      if (mode === "chocobo" || mode === "blackChocobo") {
        const boarded = await boardOn(io, options, session, say, {
          vehicle: parked,
          mode,
          cell: parked.cell,
        });
        if (boarded.kind === "boarded") return null;
      }
    }
    const scripted = await missingMountStation(io, options, mapId, modes, where, allowCell);
    if (scripted === "allow") return null;
    if (scripted !== null) return scripted;
  }
  if (modes.includes(current)) return null;
  if (modes.includes("walk")) {
    // 11-11: a ship is left by stepping onto land, not by pressing confirm at sea.
    if (current === "ship" && isWorldMap(mapWorld(options.data), mapId)) return null;
    const off = await dismount(io);
    if (off.kind === "failed") return { kind: "vehicle-state", detail: off.detail };
    return null;
  }
  if (modes.length !== 1) {
    return {
      kind: "vehicle",
      mode: null,
      detail: `${where}允许 ${modes.map((mode) => vehicleModeText(mode)).join("、")}，名单里有多种交通工具，出行不替你选`,
    };
  }
  const mode = modes[0];
  if (mode === undefined) return null;
  const vehicles = await readVehicles(io);
  if (!vehicles.available || !vehicles.ready) {
    return {
      kind: "vehicle-state",
      detail: vehicles.detail ?? "交通工具状态还没准备好(标题画面或存档载入中)",
    };
  }
  if (current !== "walk") {
    const off = await dismount(io);
    if (off.kind === "failed") return { kind: "vehicle-state", detail: off.detail };
  }
  const parked = vehicles.list.find(
    (vehicle) =>
      vehicle.riding === false &&
      vehicle.cell !== null &&
      vehicle.map === mapId &&
      vehicleWorldMode(vehicle) === mode,
  );
  if (parked === undefined || parked.cell === null) {
    const scripted = await missingMountStation(io, options, mapId, modes, where, allowCell);
    if (scripted === "allow") return null;
    if (scripted !== null) return scripted;
    return {
      kind: "vehicle",
      mode,
      detail: `${where}要求坐${vehicleModeText(mode)}，但地图 ${mapId} 上没有停着的${vehicleModeText(mode)}`,
    };
  }
  const boarded = await boardOn(io, options, session, say, {
    vehicle: parked,
    mode,
    cell: parked.cell,
  });
  if (boarded.kind === "failed") return { kind: "vehicle", mode, detail: boarded.detail };
  return null;
}

/**
 * Board/dismount for an event trigger or exit at one target cell (the goblin scene needs the
 * waiting chocobo before its step trigger fires). Null means the cell has no allow-list.
 */
export async function ensureEntryTransport(
  io: GameIO,
  options: TravelOptions,
  session: MoveSession,
  say: (line: string) => void,
  mapId: number,
  cell: Cell,
): Promise<EntryTransportStop | null> {
  const modes = entryTransportAt(options.data, mapId, cell);
  if (modes === null) return null;
  return ensureTransportForModes(
    io,
    options,
    session,
    say,
    mapId,
    modes,
    `地图 ${mapId} (${cell[0]}, ${cell[1]}) 的入口`,
    cell,
  );
}

function resultOf(
  kind: TravelResult["kind"],
  stop: TravelStop,
  detail: string,
  mapId: number | null,
  cell: Cell | null,
  hops: readonly TravelHop[],
  blocked: readonly TravelBlocked[],
  notes: readonly string[] = [],
): TravelResult {
  return {
    kind,
    reached: kind === "arrived",
    mapId,
    cell,
    hops: [...hops],
    blocked: [...blocked],
    stop,
    detail,
    ...(notes.length === 0 ? {} : { notes: [...notes] }),
  };
}

/**
 * Travel from the current map to `target` one data exit at a time. An exit that fails is
 * closed for this trip only; an unexpected destination is reported and the route replanned
 * from where the party actually is. No leave guard, no atlas, no persistent blocked list.
 */
export async function travelToMap(
  io: GameIO,
  target: number,
  options: TravelOptions,
): Promise<TravelResult> {
  const session = options.session ?? createMoveSession();
  const limits = limitsOf(options.limits);
  const say = options.say ?? (() => undefined);
  const scriptEdges = options.scriptEdges ?? [];
  const world = mapWorld(options.data, options.rides ?? [], scriptEdges);
  const hops: TravelHop[] = [];
  const blocked: TravelBlocked[] = [];
  const notes = new Set<string>();
  const unavailable = new Set<string>();
  const landings = new Map<string, ObservedLanding>();
  let riding: WorldMode | null = null;
  const plannedPaths = new Map<string, number>();
  const blockedExitTried = new Set<string>();
  const doorTried = new Set<string>();
  const startedMs = io.now();
  const trip: TripStoryTracker = {
    pausedMs: 0,
    storyMapStops: 0,
    maxStoryRedirects: limits.maxStoryRedirects,
  };
  let mapId: number | null;
  let cell: Cell | null;
  let layer: number | null;
  let landing: Cell | null;
  const result = (
    kind: TravelResult["kind"],
    stop: TravelStop,
    detail: string,
    map: number | null,
    at: Cell | null,
    hopList: readonly TravelHop[],
    blockedList: readonly TravelBlocked[],
  ): TravelResult => resultOf(kind, stop, detail, map, at, hopList, blockedList, [...notes]);

  const interruptedResult = (
    outcome: ExitOutcome,
    atMap: number | null,
    atCell: Cell | null,
  ): TravelResult => {
    const state = outcome.stop ?? "interrupted";
    const detail =
      state === "story-map-limit" && trip.storyMapStops >= trip.maxStoryRedirects
        ? `这次出行里走路途中被剧情换图已经处理了 ${trip.storyMapStops} 次,到上限(${trip.maxStoryRedirects} 次)了`
        : outcome.detail;
    return result(
      "blocked",
      {
        kind: "story",
        state,
        detail,
        ...(outcome.choice === undefined ? {} : { choice: outcome.choice }),
      },
      detail,
      atMap,
      atCell,
      hops,
      blocked,
    );
  };

  const resolveChangedOutcome = async (
    outcome: ExitOutcome,
    expectedTo: number,
    pathKey: string,
    currentMap: number,
    currentCell: Cell | null,
  ): Promise<
    | { readonly kind: "stop"; readonly result: TravelResult }
    | { readonly kind: "replan" }
    | { readonly kind: "normal"; readonly position: Position | null }
  > => {
    let position = outcome.position;
    let storyRedirected = outcome.byStory === true;
    if (
      !storyRedirected &&
      position !== null &&
      position.map !== expectedTo &&
      !isFreePosition(position)
    ) {
      const settled = await settleTravelStoryChange(io, options, say, currentMap, position, trip);
      if (settled.kind === "battle-failed") {
        return {
          kind: "stop",
          result: result(
            "blocked",
            { kind: "battle-failed", detail: settled.detail },
            settled.detail,
            currentMap,
            currentCell,
            hops,
            blocked,
          ),
        };
      }
      if (settled.kind === "story-stop") {
        return {
          kind: "stop",
          result: result(
            "blocked",
            {
              kind: "story",
              state: settled.state,
              detail: settled.detail,
              ...(settled.choice === undefined ? {} : { choice: settled.choice }),
            },
            settled.detail,
            position.map,
            position.cell,
            hops,
            blocked,
          ),
        };
      }
      position = settled.position;
      storyRedirected = settled.kind === "settled";
    }
    if (!storyRedirected) return { kind: "normal", position };
    if (position?.map == null) {
      return {
        kind: "stop",
        result: result(
          "unknown",
          { kind: "position-unknown", detail: "事件地图剧情结束后读不到当前地图" },
          "事件地图剧情结束后读不到当前地图",
          null,
          position?.cell ?? null,
          hops,
          blocked,
        ),
      };
    }
    const actual = position.map;
    const landed = await readLanding(
      io,
      isWorldMap(world, actual),
      world.maps.get(actual),
      position.cell,
    );
    const prior = (plannedPaths.get(pathKey) ?? 1) - 1;
    if (prior <= 0) plannedPaths.delete(pathKey);
    else plannedPaths.set(pathKey, prior);
    mapId = actual;
    cell = landed.cell;
    landing = landed.cell;
    layer = landed.layer;
    riding = null;
    return { kind: "replan" };
  };

  const start = await readPosition(io);
  if (start.kind === "unknown") {
    return result(
      "unknown",
      { kind: "position-unknown", detail: start.reason.detail },
      start.reason.detail,
      start.position?.map ?? null,
      start.position?.cell ?? null,
      hops,
      blocked,
    );
  }
  mapId = start.position.map;
  cell = start.position.cell;
  if (mapId === null) {
    return result(
      "unknown",
      { kind: "position-unknown", detail: "读不到当前地图" },
      "读不到当前地图",
      null,
      cell,
      hops,
      blocked,
    );
  }
  const startLanding = await readLanding(io, isWorldMap(world, mapId), world.maps.get(mapId), cell);
  cell = startLanding.cell ?? cell;
  landing = cell;
  layer = startLanding.layer;

  const totalAttempts = limits.maxHops * 4 + 8 + limits.maxStoryRedirects;
  for (let attempt = 0; attempt < totalAttempts; attempt += 1) {
    if (hops.length >= limits.maxHops) {
      return result(
        "blocked",
        { kind: "hop-limit", maxHops: limits.maxHops },
        `到 ${limits.maxHops} 跳上限了`,
        mapId,
        cell,
        hops,
        blocked,
      );
    }
    if (
      Number.isFinite(limits.maxMinutes) &&
      io.now() - startedMs - trip.pausedMs >= limits.maxMinutes * 60_000
    ) {
      return result(
        "blocked",
        { kind: "time-limit", maxMinutes: limits.maxMinutes },
        `到 ${limits.maxMinutes} 分钟上限了`,
        mapId,
        cell,
        hops,
        blocked,
      );
    }

    const vehicles = await readVehicles(io);
    if (!vehicles.available || !vehicles.ready) {
      const detail = vehicles.detail ?? "交通工具状态还没准备好(标题画面或存档载入中)";
      return result(
        "unknown",
        { kind: "vehicle-state", detail },
        detail,
        mapId,
        cell,
        hops,
        blocked,
      );
    }
    const worldModes = await routeWorldModes(io, options.data, vehicles, mapId);
    if (worldModes === null) {
      return result(
        "unknown",
        { kind: "vehicle-state", detail: "读不到交通工具能走的模式" },
        "读不到交通工具能走的模式",
        mapId,
        cell,
        hops,
        blocked,
      );
    }
    const path = findMapPath({
      data: options.data,
      from: mapId,
      to: target,
      start: cell,
      startLayer: layer,
      goal: options.goal ?? null,
      goalLayer: options.goalLayer ?? null,
      worldModes,
      unavailable,
      landings,
      rides: options.rides ?? [],
      scriptEdges,
      flags: options.flags ?? null,
      startRide: riding,
    });
    if (path.kind === "failed") {
      return result(
        "blocked",
        {
          kind: "no-path",
          detail: path.reason.detail,
          gaps: path.reason.gaps.map((gap) => gap.detail),
        },
        path.reason.detail,
        mapId,
        cell,
        hops,
        blocked,
      );
    }
    for (const note of path.notes) notes.add(note);
    const first = path.hops[0];
    if (first === undefined) {
      return result(
        "arrived",
        { kind: "arrived" },
        `到了地图 ${target}`,
        mapId,
        cell,
        hops,
        blocked,
      );
    }
    const pathKey = path.hops
      .map((hop) => `${hop.from}>${hop.to}@${hop.cell[0]},${hop.cell[1]}:${hop.kind}`)
      .join("|");
    const pathCount = (plannedPaths.get(pathKey) ?? 0) + 1;
    plannedPaths.set(pathKey, pathCount);
    if (isWorldMap(world, mapId) && hops.length >= 2 && pathCount > 1) {
      const at = landing ?? cell;
      unavailable.add(mapEdgeKey(mapId, at, first.cell, first.to, first.kind));
      blocked.push({
        from: mapId,
        cell: first.cell,
        to: first.to,
        kind: first.kind,
        reason: "repeated",
        detail: `同一条绕远路线 ${pathKey} 已经走过一次没到,不再走`,
      });
      continue;
    }

    if (first.kind === "script") {
      const outcome = await takeScriptEdge(io, options, session, say, mapId, cell, first, trip);
      if (outcome.kind === "interrupted") {
        return interruptedResult(outcome, mapId, cell);
      }
      if (outcome.kind === "battle-failed") {
        return result(
          "blocked",
          { kind: "battle-failed", detail: outcome.detail },
          outcome.detail,
          mapId,
          cell,
          hops,
          blocked,
        );
      }
      if (outcome.kind === "unknown") {
        return result(
          "unknown",
          { kind: "position-unknown", detail: outcome.detail },
          outcome.detail,
          mapId,
          cell,
          hops,
          blocked,
        );
      }
      if (outcome.kind === "handoff") {
        const handoff = outcome.handoff;
        if (handoff === undefined) {
          return result(
            "unknown",
            { kind: "position-unknown", detail: outcome.detail },
            outcome.detail,
            mapId,
            cell,
            hops,
            blocked,
          );
        }
        return result(
          "blocked",
          { kind: "interact-handoff", handoff },
          outcome.detail,
          mapId,
          cell,
          hops,
          blocked,
        );
      }
      if (outcome.kind !== "changed") {
        unavailable.add(mapEdgeKey(mapId, landing, first.cell, first.to, "script"));
        blocked.push({
          from: mapId,
          cell: first.cell,
          to: first.to,
          kind: "script",
          reason: outcome.kind === "blocked" ? "walk-failed" : "no-map-change",
          detail: outcome.detail,
        });
        continue;
      }
      const changed = await resolveChangedOutcome(outcome, first.to, pathKey, mapId, cell);
      if (changed.kind === "stop") return changed.result;
      if (changed.kind === "replan") continue;
      const position = changed.position;
      if (position?.map == null) {
        return result(
          "unknown",
          { kind: "position-unknown", detail: "用了脚本换图却没读到新地图" },
          "用了脚本换图却没读到新地图",
          null,
          position?.cell ?? null,
          hops,
          blocked,
        );
      }
      const actual = position.map;
      const landed = await readLanding(
        io,
        isWorldMap(world, actual),
        world.maps.get(actual),
        position.cell,
      );
      const actualCell = landed.cell;
      const landedLayer = landed.layer;
      if (actual !== first.to) {
        unavailable.add(mapEdgeKey(mapId, landing, first.cell, first.to, "script"));
        blocked.push({
          from: mapId,
          cell: first.cell,
          to: first.to,
          kind: "script",
          reason: "wrong-landing",
          detail: `脚本边记录里写的是去 ${first.to},这次到了 ${actual}`,
        });
      } else if (actualCell !== null) {
        landings.set(scriptEdgeKey(mapId, first.cell, first.to, first.scriptId ?? 0), {
          cell: actualCell,
          layer: landedLayer,
        });
      }
      hops.push({
        from: mapId,
        to: first.to,
        actual,
        cell: first.cell,
        kind: "script",
        landing: actualCell,
        landingLayer: landedLayer,
        changed: actual !== first.to,
        trigger: first.trigger,
      });
      mapId = actual;
      cell = actualCell;
      landing = actualCell;
      layer = landedLayer;
      riding = null;
      continue;
    }

    if (first.kind === "ride") {
      const ride = await (options.ride ?? takeRide)(io, first.cell, first.direction ?? "Up");
      if (ride.kind !== "rode" || ride.mapId === null || ride.cell === null) {
        unavailable.add(mapEdgeKey(mapId, landing, first.cell, first.to, "ride"));
        blocked.push({
          from: mapId,
          cell: first.cell,
          to: first.to,
          kind: "ride",
          reason: "ride-failed",
          detail: ride.detail,
        });
        continue;
      }
      const actual = ride.mapId;
      const landed = await readLanding(
        io,
        isWorldMap(world, actual),
        world.maps.get(actual),
        ride.cell,
      );
      const actualCell = landed.cell;
      const landedLayer = landed.layer;
      if (actual !== first.to) {
        unavailable.add(mapEdgeKey(mapId, landing, first.cell, first.to, "ride"));
      }
      hops.push({
        from: mapId,
        to: first.to,
        actual,
        cell: first.cell,
        kind: "ride",
        landing: actualCell,
        landingLayer: landedLayer,
        changed: actual !== first.to,
        direction: first.direction,
        ...(first.press === undefined ? {} : { press: first.press }),
      });
      mapId = actual;
      cell = actualCell;
      landing = actualCell;
      layer = landedLayer;
      riding = null;
      continue;
    }

    const outcome = await takeExit(
      io,
      options,
      session,
      say,
      world,
      vehicles,
      mapId,
      cell,
      first,
      doorTried,
      trip,
    );
    if (outcome.kind === "interrupted") {
      return interruptedResult(outcome, mapId, cell);
    }
    if (outcome.kind === "unknown") {
      return result(
        "unknown",
        { kind: "position-unknown", detail: outcome.detail },
        outcome.detail,
        mapId,
        cell,
        hops,
        blocked,
      );
    }
    if (outcome.kind === "battle-failed") {
      return result(
        "blocked",
        { kind: "battle-failed", detail: outcome.detail },
        outcome.detail,
        mapId,
        cell,
        hops,
        blocked,
      );
    }
    if (outcome.kind === "door-failed") {
      // Do not turn an unknown/ambiguous door switch into a generic failed exit and replan:
      // that would replace the real reason with "no route" (task 89's report requirement).
      blocked.push({
        from: mapId,
        cell: first.cell,
        to: first.to,
        kind: "exit",
        reason: "walk-failed",
        detail: outcome.detail,
      });
      return result(
        "blocked",
        { kind: "no-path", detail: outcome.detail, gaps: [] },
        outcome.detail,
        mapId,
        cell,
        hops,
        blocked,
      );
    }
    if (outcome.kind === "vehicle") {
      return result(
        "blocked",
        { kind: "vehicle", mode: first.requiredMode, detail: outcome.detail },
        outcome.detail,
        mapId,
        cell,
        hops,
        blocked,
      );
    }
    if (outcome.kind === "handoff") {
      const handoff = outcome.handoff;
      if (handoff === undefined) {
        return result(
          "unknown",
          { kind: "position-unknown", detail: outcome.detail },
          outcome.detail,
          mapId,
          cell,
          hops,
          blocked,
        );
      }
      return result(
        "blocked",
        { kind: "interact-handoff", handoff },
        outcome.detail,
        mapId,
        cell,
        hops,
        blocked,
      );
    }
    if (outcome.kind !== "changed") {
      const at = landing ?? cell;
      const key = mapEdgeKey(mapId, at, first.cell, first.to);
      if (options.onBlockedExit !== undefined && !blockedExitTried.has(key)) {
        blockedExitTried.add(key);
        if (await options.onBlockedExit(mapId, first.cell, first.to, cell)) continue;
      }
      unavailable.add(key);
      blocked.push({
        from: mapId,
        cell: first.cell,
        to: first.to,
        kind: "exit",
        reason: outcome.kind === "blocked" ? "walk-failed" : "no-map-change",
        detail: outcome.detail,
      });
      continue;
    }
    const changed = await resolveChangedOutcome(outcome, first.to, pathKey, mapId, cell);
    if (changed.kind === "stop") return changed.result;
    if (changed.kind === "replan") continue;
    const position = changed.position;
    if (position?.map == null) {
      return result(
        "unknown",
        { kind: "position-unknown", detail: "到了入口却没读到新地图" },
        "到了入口却没读到新地图",
        null,
        position?.cell ?? null,
        hops,
        blocked,
      );
    }
    const actual = position.map;
    const landed = await readLanding(
      io,
      isWorldMap(world, actual),
      world.maps.get(actual),
      position.cell,
    );
    const actualCell = landed.cell;
    const landedLayer = landed.layer;
    if (actual !== first.to) {
      unavailable.add(mapEdgeKey(mapId, landing, first.cell, first.to));
      blocked.push({
        from: mapId,
        cell: first.cell,
        to: first.to,
        kind: "exit",
        reason: "wrong-landing",
        detail: `地图记录里写的是去 ${first.to},这次到了 ${actual}`,
      });
    } else if (actualCell !== null) {
      landings.set(exitEdgeKey(mapId, first.cell, first.to), {
        cell: actualCell,
        layer: landedLayer,
      });
    }
    hops.push({
      from: mapId,
      to: first.to,
      actual,
      cell: first.cell,
      kind: "exit",
      landing: actualCell,
      landingLayer: landedLayer,
      changed: actual !== first.to,
    });
    mapId = actual;
    cell = actualCell;
    landing = actualCell;
    layer = landedLayer;
    riding = actual === first.to ? first.afterMode : null;

    if (mapId === target) {
      if (options.goal == null) {
        return result(
          "arrived",
          { kind: "arrived" },
          `到了地图 ${target}`,
          mapId,
          cell,
          hops,
          blocked,
        );
      }
      if (cell === null) {
        return result(
          "unknown",
          { kind: "position-unknown", detail: "到了目标地图却没读到落点" },
          "到了目标地图却没读到落点",
          mapId,
          cell,
          hops,
          blocked,
        );
      }
      const reach = staticReach(
        world,
        target,
        { cell, layer },
        options.goal,
        options.goalLayer ?? null,
        // A short-lived cache is enough: this is the one landing that must be checked now.
        { regions: new Map(), zones: new Map() },
      );
      if (reach.kind === "unreachable") {
        blocked.push({
          from: mapId,
          cell,
          to: mapId,
          kind: "exit",
          reason: "wrong-landing",
          detail: `这次落在 ${cellText(cell)},到不了目标 ${cellText(options.goal)}`,
        });
        continue;
      }
      return result(
        "arrived",
        { kind: "arrived" },
        `到了地图 ${target}`,
        mapId,
        cell,
        hops,
        blocked,
      );
    }
  }
  return result(
    "blocked",
    { kind: "repeated-route", detail: "换了几次地图还没到,而且路线开始重复" },
    "换了几次地图还没到,而且路线开始重复",
    mapId,
    cell,
    hops,
    blocked,
  );
}

/** A short display line for one vehicle mode. */
export function vehicleText(mode: WorldMode): string {
  return vehicleModeText(mode);
}
