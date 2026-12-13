/**
 * Cross-map approach for a station (docs/game-split.md §3.5 `walkTo`, §4 `runner/station`,
 * §7 item 2). Only data exits are used; a landing that cannot reach the target cell is a
 * structured failure, never a guessed direction. 11-11 (E:2974): a world-map entrance is
 * reached by
 * travel first; the station never searches world coordinates on an indoor map.
 */

import {
  buildMapRegion,
  loadScriptMapEdges,
  mapById,
  objectsAt,
  type Cell,
  type GameData,
  type ScriptMapEdge,
} from "../../data/index.ts";
import {
  currentTransportMode,
  detourToCell,
  readPosition,
  travelToCell,
  travelToMap,
} from "../../skills/index.ts";
import type {
  BattleHooks,
  BattleStepResult,
  InteractHandoff,
  Strategy,
  TravelResult,
  TravelStop,
} from "../../skills/index.ts";
import { isMissingFile } from "../../shared/index.ts";
import { battleHooksFor } from "./battle.ts";
import { planWalk } from "./scene.ts";
import type { StationContext, StationFailureReason } from "./types.ts";

export type ReachOutcome =
  | {
      readonly kind: "reached";
      readonly mapId: number;
      readonly cell: Cell | null;
      readonly detail: string;
    }
  | {
      /** Travel stopped on a script edge that opened a scene; the station hands it up unchanged. */
      readonly kind: "handoff";
      readonly handoff: InteractHandoff;
      readonly detail: string;
    }
  | {
      readonly kind: "failed";
      readonly reason: StationFailureReason;
      readonly detail: string;
      readonly retryable: boolean;
    };

// Script-driven map changes (the Walse Tower vines, lifts) are data, not exits. Loading them
// once per game data keeps every travel call in a chapter aware of them; fixtures without a
// script table have no edges, not an invented route.
const scriptEdgeCache = new WeakMap<GameData, readonly ScriptMapEdge[]>();

function missingFileDeep(error: unknown): boolean {
  let current: unknown = error;
  for (let depth = 0; depth < 5; depth += 1) {
    if (isMissingFile(current)) return true;
    current = current instanceof Error ? current.cause : undefined;
  }
  return false;
}

async function scriptEdgesFor(data: GameData): Promise<readonly ScriptMapEdge[]> {
  const cached = scriptEdgeCache.get(data);
  if (cached !== undefined) return cached;
  let edges: readonly ScriptMapEdge[];
  try {
    edges = (await loadScriptMapEdges(data.game)).edges;
  } catch (error) {
    if (!missingFileDeep(error)) throw error;
    edges = [];
  }
  scriptEdgeCache.set(data, edges);
  return edges;
}

function stopReason(stop: TravelStop): StationFailureReason {
  switch (stop.kind) {
    case "arrived":
      return "move-failed";
    case "position-unknown":
      return "read-failed";
    case "no-path":
      return "no-path";
    case "hop-limit":
    case "time-limit":
    case "repeated-route":
      return "move-failed";
    case "vehicle":
    case "vehicle-state":
      return "move-failed";
    case "story":
      return "story-failed";
    case "interact-handoff":
      // Handled by `travelOutcome` before this mapping; kept so the switch stays exhaustive.
      return "story-failed";
    case "battle-failed":
      return "battle-failed";
    case "wrong-landing":
      return "wrong-map";
  }
}

function travelOutcome(result: TravelResult): ReachOutcome {
  if (result.reached) {
    return {
      kind: "reached",
      mapId: result.mapId ?? 0,
      cell: result.cell,
      detail: result.detail,
    };
  }
  if (result.stop.kind === "interact-handoff") {
    return { kind: "handoff", handoff: result.stop.handoff, detail: result.detail };
  }
  if (
    result.stop.kind === "story" &&
    result.stop.state === "choice" &&
    result.stop.choice !== undefined
  ) {
    const handoff: InteractHandoff = {
      kind: "handoff",
      reason: "choice",
      scene: {
        kind: "choice",
        state: "Message",
        map: result.mapId,
        choice: result.stop.choice,
      },
      target: {
        kind: "event",
        mapId: result.mapId ?? 0,
        cell: result.cell ?? [0, 0],
      },
      effects: [],
      pages: 0,
      attempts: 0,
      detail: result.detail,
    };
    return { kind: "handoff", handoff, detail: result.detail };
  }
  return {
    kind: "failed",
    reason: stopReason(result.stop),
    detail: result.detail,
    retryable: result.kind === "unknown" || result.stop.kind === "battle-failed",
  };
}

/**
 * A same-map target in another static block is reached by leaving and re-entering the map.
 * `detourToCell` only walks when the data proves the direct route impossible; “unknown” keeps
 * the old behaviour of letting interact try, while “no-entrance” is a real no-path failure.
 */
async function sameMapReach(
  context: StationContext,
  mapId: number,
  cell: Cell,
  bossTables?: readonly Strategy[],
): Promise<ReachOutcome> {
  const map = mapById(context.data, mapId).value;
  if (map === undefined)
    return { kind: "reached", mapId, cell, detail: `地图 ${mapId} 不在数据里` };
  const region = buildMapRegion(map);
  const objects = objectsAt(context.data, mapId, cell).value;
  const solid =
    objects !== undefined &&
    (objects.chests.length > 0 ||
      objects.npcs.length > 0 ||
      objects.events.some((event) => event.solid === true));
  if (region !== null && (solid || region.blocksAt(cell, null).length === 0)) {
    // A chest/NPC may sit on a wall or solid cell and be used from a neighbour. Walk to a
    // standable neighbour first so a target in another static block still gets the detour;
    // interact then faces the object from there.
    for (const [dx, dy] of [
      [0, -1],
      [0, 1],
      [-1, 0],
      [1, 0],
    ] as const) {
      const stand: Cell = [cell[0] + dx, cell[1] + dy];
      if (region.blocksAt(stand, null).length === 0) continue;
      const detour = await detourToCell(context.io, stand, {
        data: context.data,
        session: context.session,
        scriptEdges: await scriptEdgesFor(context.data),
        battle: battleHooksFor(context.segment),
        walk: planWalk(context, {
          kind: "normal",
          ...(bossTables === undefined ? {} : { bossTables }),
        }),
        ...(context.say === undefined ? {} : { say: context.say }),
      });
      if (detour.kind === "detoured") {
        return {
          kind: "reached",
          mapId: detour.mapId,
          cell: detour.cell,
          detail: detour.detail,
        };
      }
      if (detour.kind === "not-needed") {
        return {
          kind: "reached",
          mapId,
          cell: stand,
          detail: `目标格不是可站格，先到旁边的 ${stand[0]},${stand[1]}`,
        };
      }
      if (detour.kind === "unknown") {
        return {
          kind: "reached",
          mapId,
          cell: stand,
          detail: `绕路判断不了，先到旁边的 ${stand[0]},${stand[1]}：${detour.detail}`,
        };
      }
    }
    return {
      kind: "reached",
      mapId,
      cell,
      detail: `目标格 ${cell[0]},${cell[1]} 不是可站格，交给交互从旁边处理`,
    };
  }
  const detour = await detourToCell(context.io, cell, {
    data: context.data,
    session: context.session,
    scriptEdges: await scriptEdgesFor(context.data),
    battle: battleHooksFor(context.segment),
    walk: planWalk(context, {
      kind: "normal",
      ...(bossTables === undefined ? {} : { bossTables }),
    }),
    ...(context.say === undefined ? {} : { say: context.say }),
  });
  switch (detour.kind) {
    case "detoured":
      return {
        kind: "reached",
        mapId: detour.mapId,
        cell: detour.cell,
        detail: detour.detail,
      };
    case "not-needed":
      return {
        kind: "reached",
        mapId,
        cell,
        detail: detour.detail,
      };
    case "no-entrance":
      return {
        kind: "failed",
        reason: "no-path",
        detail: detour.detail,
        retryable: false,
      };
    case "unknown":
      return {
        kind: "reached",
        mapId,
        cell,
        detail: `绕路判断不了，交给交互再试：${detour.detail}`,
      };
  }
}

/** The world terrain mode for reaching a trigger: the party's current ride, not a guess. */
async function reachMode(context: StationContext): Promise<"walk" | "ship" | "flying"> {
  const current = await currentTransportMode(context.io);
  if (current === "ship") return "ship";
  if (current === "drake" || current === "airship") return "flying";
  return "walk";
}

/**
 * Get onto `mapId` near `cell`. Same-map stations leave the walking to `skills/interact`,
 * which picks a stand side; a map change is executed by `skills/travel` with the target cell as
 * the final-block check.
 */
export async function reachMap(
  context: StationContext,
  mapId: number,
  cell: Cell | null,
  bossTables?: readonly Strategy[],
): Promise<ReachOutcome> {
  const position = await readPosition(context.io);
  if (position.kind === "unknown") {
    return {
      kind: "failed",
      reason: "read-failed",
      detail: `读位置失败:${position.reason.detail}`,
      retryable: true,
    };
  }
  if (position.position.map === mapId) {
    if (cell === null) {
      return {
        kind: "reached",
        mapId,
        cell: position.position.cell,
        detail: `已经在地图 ${mapId}`,
      };
    }
    return await sameMapReach(context, mapId, cell, bossTables);
  }
  const mode = await reachMode(context);
  const result = await travelToMap(context.io, mapId, {
    data: context.data,
    mode,
    session: context.session,
    goal: cell,
    scriptEdges: await scriptEdgesFor(context.data),
    battle: battleHooksFor(context.segment),
    walk: planWalk(context, {
      kind: "normal",
      ...(bossTables === undefined ? {} : { bossTables }),
    }),
    ...(context.say === undefined ? {} : { say: context.say }),
  });
  return travelOutcome(result);
}

/** Walk onto one exact cell, crossing maps when the caller gave a different map id. */
export async function reachCell(
  context: StationContext,
  mapId: number,
  cell: Cell,
  options: {
    readonly kind: "normal" | "boss";
    readonly bossTables?: readonly Strategy[];
    readonly fight?: (io: StationContext["io"], hooks: BattleHooks) => Promise<BattleStepResult>;
    /** The cells of the step event; a battle there belongs to its script. */
    readonly stepEventCells?: readonly Cell[];
  },
): Promise<ReachOutcome> {
  const mode = await reachMode(context);
  const result = await travelToCell(context.io, cell, {
    data: context.data,
    mode,
    mapId,
    session: context.session,
    scriptEdges: await scriptEdgesFor(context.data),
    battle: battleHooksFor(context.segment),
    walk: planWalk(context, options),
    ...(options.stepEventCells === undefined ? {} : { stepEventCells: options.stepEventCells }),
    ...(context.say === undefined ? {} : { say: context.say }),
  });
  return travelOutcome(result);
}
