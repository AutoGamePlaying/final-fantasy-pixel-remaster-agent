/**
 * Field operations of the offline fake game (docs/migration-plan.md §2 principle 1, §4 and
 * §6 M4): position, collision, entities, terrain windows, cell-by-cell walking, exits, keys
 * and wait. Every walk asks the repository first; a wall stops the walk, an exit changes the
 * map through the repository's landing, and an unknown landing stops instead of guessing.
 */

import {
  actionDirectionAllows,
  actionSideOfFacing,
  collisionSnapshotFromMap,
  mapLayerAt,
  npcDoorOpenersForMap,
  type CellTuple,
  type ExitLanding,
  type FlagGraph,
  type GameMap,
  type WorldMapData,
} from "../../data/index.ts";
import type { Reply } from "../types.ts";
import type { Cell } from "../replies/index.ts";
import type { GameRepository } from "./repository.ts";
import type { GameState } from "./state.ts";
import { travelMode, boardOnStep, moveRidingVehicle, sameCell, toggleVehicle } from "./vehicles.ts";
import { applyJump, confirmJump, stepJump } from "./jumps.ts";
import type { Facing, GameScene, GameStateSnapshot, TravelMode } from "./types.ts";

export interface FieldOptions {
  /** Fake-clock milliseconds one walked cell takes (old live walks averaged about 200). */
  readonly millisecondsPerCell: number;
  /**
   * Called after every cell actually entered. True means a normal battle just started: the
   * walk stops on that cell with `reason:"battle"`, and keys stop sending the rest.
   */
  readonly afterStep?: () => boolean;
  /**
   * Check a story event on the cell just entered. A non-null string is the stop reason and the
   * walk ends on that cell. Called before `afterStep` so a scripted battle wins over a random one.
   */
  readonly onStep?: (mapId: number, cell: CellTuple) => string | null;
  /** Try the script of a kind=event exit before using its exported landing. */
  readonly onEventExit?: (mapId: number, cell: CellTuple) => string | null;
  /** Check a story event after an exit changed the map; a non-null string stops the walk. */
  readonly onMapEnter?: (mapId: number, cell: CellTuple) => string | null;
  /** Confirm pressed while free; true means a story interaction handled it. */
  readonly onConfirm?: () => boolean;
  /** A direction key while a choice is open moves the choice cursor, not the party. */
  readonly onChoiceDirection?: (key: string) => void;
  /** Timers the fake clock expired while walking or jumping; the story runs their scripts. */
  readonly onClockExpired?: (scripts: readonly string[]) => void;
  /** Flag graph used to block a jump whose script condition is false or unknown. */
  readonly graph?: FlagGraph | null;
}

const DIRECTION_STEPS: Readonly<Record<string, CellTuple>> = {
  Up: [0, -1],
  Right: [1, 0],
  Down: [0, 1],
  Left: [-1, 0],
};

const DEFAULT_KEY_HOLD_MS = 70;
const TURN_ONLY_MAX_MS = 60;
const STEP_MIN_HOLD_MS = 90;

const FACING_OF_STEP: Readonly<Record<string, Facing>> = {
  "0,-1": "Up",
  "1,0": "Right",
  "0,1": "Down",
  "-1,0": "Left",
};

const FACING_OF_DIRECTION: Readonly<Record<string, Facing>> = {
  Up: "Up",
  Right: "Right",
  Down: "Down",
  Left: "Left",
};

/**
 * Story dispatch says "event"/"dialog"; the bridge's walk reply says `state:Event`. Mapping here
 * keeps `skills/move` from calling a genuine cutscene stop an unreadable reply.
 */
function bridgeWalkReason(reason: string): string {
  switch (reason) {
    case "event":
    case "dialog":
      return "state:Event";
    case "battle":
      return "battle";
    case "map_changed":
      return "map_changed";
    default:
      return reason;
  }
}

const CONFIRM_KEYS = new Set(["Enter", "TextEnter"]);
const CANCEL_KEYS = new Set(["Backspace", "Escape", "Cancel"]);

export function positionReply(state: GameState, repository: GameRepository): Reply {
  return { ok: true, pos: positionBody(state.snapshot(), repository) };
}

export function positionBody(
  snapshot: GameStateSnapshot,
  repository: GameRepository,
): Record<string, unknown> {
  const map = repository.map(snapshot.position.mapId);
  const scene = snapshot.scene;
  return {
    map: snapshot.position.mapId,
    area: map?.areaId ?? null,
    areaType: areaTypeValue(map),
    areaText: map?.areaName ?? null,
    state: sceneState(scene),
    cell: [...snapshot.position.cell],
    dir: snapshot.position.facing,
    moving: false,
    dialog: scene === "dialog" || scene === "choice",
    battle: scene === "battle",
    saves: snapshot.saves,
    timer: timerBody(snapshot),
  };
}

/** The nearest running fake-clock timer, shaped like the bridge's countdown. */
function timerBody(snapshot: GameStateSnapshot): Record<string, unknown> | null {
  let nearest: GameStateSnapshot["timers"][number] | null = null;
  for (const timer of snapshot.timers) {
    if (nearest === null || timer.remainingMs < nearest.remainingMs) nearest = timer;
  }
  if (nearest === null) return null;
  return {
    active: true,
    seconds: Math.max(0, nearest.remainingMs / 1000),
    paused: false,
  };
}

/**
 * Event objects whose entity conditions are false are not active: 1→30's ship route crosses
 * the sea event at (160,105), whose [12]=1 condition is not met yet. The real bridge reports
 * inactive GotoMap objects, and the world path planner must not treat them as entrances that
 * cut the route.
 */
function entityConditionActive(
  state: GameState,
  conditions:
    readonly { readonly flag: string; readonly index: number; readonly value: number }[] | null,
): boolean {
  if (conditions === null) return true;
  return conditions.every(
    (condition) => (state.flagValue(condition.flag, condition.index) ?? 0) === condition.value,
  );
}

export function collisionReply(state: GameState, repository: GameRepository): Reply {
  const snapshot = state.snapshot();
  const map = repository.map(snapshot.position.mapId);
  const collision = map === null ? null : collisionSnapshotFromMap(map);
  const scriptLayer = snapshot.position.layer;
  // The bridge reports the route searcher's layer. On a single-collision-layer map that is the
  // one layer (GroundCollision = 1), even while a script still calls the party layer 0/2/3
  // (11-24, map 193: the live bridge said 1 while the fake game said 0).
  const searchLayer =
    scriptLayer === null
      ? (collision?.searchLayer ?? null)
      : (repository.collisionHeightFor(snapshot.position.mapId, scriptLayer) ?? scriptLayer);
  return {
    ok: true,
    collision: {
      name: map?.name ?? null,
      searchLayer,
      playerCell: [...snapshot.position.cell],
      layers: collision?.layers.map((layer) => ({ name: layer.name, rows: [...layer.rows] })) ?? [],
    },
  };
}

export function entitiesReply(state: GameState, repository: GameRepository): Reply {
  const snapshot = state.snapshot();
  const map = repository.map(snapshot.position.mapId);
  const entities = map === null ? [] : mapEntities(state, map, repository);
  return { ok: true, entities: { total: entities.length, entities } };
}

const RELAY_DIRECTIONS: readonly (readonly [number, number, Facing])[] = [
  [0, -1, "Down"],
  [0, 1, "Up"],
  [-1, 0, "Right"],
  [1, 0, "Left"],
];

function mapEntities(
  state: GameState,
  map: GameMap,
  repository: GameRepository,
): Record<string, unknown>[] {
  const layerOf = (cell: CellTuple): number | null => {
    const height = mapLayerAt(map, cell);
    return height === null ? null : height + 9;
  };
  const base = (kind: string, name: string, cell: CellTuple): Record<string, unknown> => ({
    kind,
    class: `${kind}Property`,
    name,
    cell: [...cell],
    active: true,
    myLayer: layerOf(cell),
  });
  const entities: Record<string, unknown>[] = [];
  const listed = new Set<number>();
  for (const event of map.events) {
    if (event.cell === null) continue;
    const runtime = event.entityId === null ? null : state.entityState(map.id, event.entityId);
    if (runtime?.active === false) continue;
    if (event.entityId !== null) listed.add(event.entityId);
    entities.push({
      ...base("Event", event.name, runtime?.cell ?? event.cell),
      active: entityConditionActive(state, event.condition),
      id: event.entityId,
      script: event.scriptId,
    });
  }
  for (const npc of map.npcs) {
    const runtime = npc.entityId === null ? null : state.entityState(map.id, npc.entityId);
    if (runtime?.active === false) continue;
    if (npc.entityId !== null) listed.add(npc.entityId);
    entities.push({
      ...base("Npc", npc.name, runtime?.cell ?? npc.spawnCell ?? npc.cell),
      id: npc.entityId,
      script: npc.scriptId,
    });
  }
  for (const solid of map.solids ?? []) {
    const runtime = solid.entityId === null ? null : state.entityState(map.id, solid.entityId);
    if (runtime?.active === false) continue;
    if (solid.entityId !== null && listed.has(solid.entityId)) continue;
    if (solid.entityId !== null) listed.add(solid.entityId);
    entities.push({
      ...base("DefaultEntity", solid.name, runtime?.cell ?? solid.cell),
      active: entityConditionActive(state, solid.condition ?? null),
      id: solid.entityId,
      script: solid.scriptId,
    });
  }
  for (const chest of map.chests) {
    entities.push({
      ...base("TresureBox", chest.name, chest.cell),
      content: chest.contentId,
      num: chest.contentNum,
      flag: chest.flagId,
      hidden: chest.hidden,
      treasureType: 1,
      opened: chest.flagId === null ? null : state.isChestOpen(map.id, chest.flagId),
    });
  }
  for (const item of map.hiddenItems) {
    entities.push({
      ...base("TresureBox", "隐藏道具", item.cell),
      content: item.contentId,
      num: item.contentNum,
      flag: item.flagId,
      hidden: true,
      treasureType: 2,
      opened: item.flagId === null ? null : state.isChestOpen(map.id, item.flagId),
    });
  }
  for (const exit of map.exits) {
    // A kind=event exit is an Event object that runs a script; it is not a GotoMap entrance.
    // Listing it as GotoMap made the world route planner cut the sea at (160,105)/(161,105),
    // the helm-event cells between the ship start and Tule.
    if (exit.kind === "event") continue;
    entities.push({ ...base("GotoMap", exit.name, exit.cell), toMap: exit.toMap });
  }
  for (const point of map.savePoints) {
    entities.push({ ...base("SavePoint", point.name, point.cell), id: point.objectType });
  }
  for (const point of map.restorePoints) {
    entities.push({ ...base("RestorePoint", point.name, point.cell), id: point.objectType });
  }
  for (const layer of map.toLayers) {
    entities.push({ ...base("ToLayer", "换层", layer.cell), layer: layer.layer });
  }
  appendCounterRelays(state, map, repository, entities, base);
  return entities;
}

/**
 * 12-13 (task 108): the real game places `RelayInteraction` (object_type=16) on counter tiles in
 * front of shopkeepers and counter NPCs (e.g. FF5 map 31 (9,11) before NPC #8), which is not
 * exported in `knowledge` maps. Expose matching counter cells here so `skills/interact` picks the
 * across-counter stand cell first instead of walking into the counter wall.
 */
function appendCounterRelays(
  state: GameState,
  map: GameMap,
  repository: GameRepository,
  entities: Record<string, unknown>[],
  base: (kind: string, name: string, cell: CellTuple) => Record<string, unknown>,
): void {
  const occupied = new Set<string>();
  for (const entity of entities) {
    const cell = entity.cell;
    if (Array.isArray(cell) && cell.length === 2) occupied.add(`${cell[0]},${cell[1]}`);
  }
  const openerNpcIds = new Set(
    npcDoorOpenersForMap(repository.gameData(), map.id).map((opener) => opener.npc.entityId),
  );
  const added = new Set<string>();
  for (const npc of map.npcs) {
    const runtime = npc.entityId === null ? null : state.entityState(map.id, npc.entityId);
    if (runtime?.active === false) continue;
    const isCounterNpc =
      npc.shopId !== null || (npc.entityId !== null && openerNpcIds.has(npc.entityId));
    if (!isCounterNpc) continue;
    const npcCell = runtime?.cell ?? npc.spawnCell ?? npc.cell;
    if (npcCell[0] < 0 || npcCell[1] < 0) continue;
    for (const [dx, dy, facing] of RELAY_DIRECTIONS) {
      if (!actionDirectionAllows(npc.acceptActionDirection, actionSideOfFacing(facing))) continue;
      const mid: CellTuple = [npcCell[0] + dx, npcCell[1] + dy];
      const key = `${mid[0]},${mid[1]}`;
      if (occupied.has(key) || added.has(key)) continue;
      if (repository.canWalk(map.id, mid, null, state).walkable) continue;
      const beyond: CellTuple = [npcCell[0] + dx * 2, npcCell[1] + dy * 2];
      if (!repository.canWalk(map.id, beyond, null, state).walkable) continue;
      added.add(key);
      entities.push({ ...base("RelayInteraction", "RelayInteraction", mid), id: null, script: 0 });
    }
  }
}

export function cellsReply(state: GameState, repository: GameRepository, fields: Reply): Reply {
  const snapshot = state.snapshot();
  const radius = radiusField(fields.r);
  const at = fields.at === undefined ? snapshot.position.cell : cellField(fields.at, "cells.at");
  const map = repository.map(snapshot.position.mapId);
  const origin: Cell = [at[0] - radius, at[1] - radius];
  const attr: (number | null)[][] = [];
  for (let y = 0; y < radius * 2 + 1; y += 1) {
    const row: (number | null)[] = [];
    for (let x = 0; x < radius * 2 + 1; x += 1) {
      row.push(
        map?.world === undefined ? 0 : worldCellCode(map.world, origin[0] + x, origin[1] + y),
      );
    }
    attr.push(row);
  }
  return {
    ok: true,
    cells: { center: [...at], at: [...at], origin, attr },
  };
}

/**
 * The bridge's `cells.attr` is the map's own attribute.json terrain code, whatever the ride
 * (11-23, task 82: real LowFlying windows return 3/4/6/7/16/19/20/44, never synthetic mode
 * codes). A missing terrain layer is a data error, not something to guess from `modes`.
 */
function worldCellCode(world: WorldMapData, x: number, y: number): number | null {
  if (x < 0 || y < 0 || x >= world.width || y >= world.height) return null;
  const row = world.terrain[y];
  if (row === undefined) {
    throw new Error(`世界地图缺少 attribute.json 地形层（第 ${y} 行），不能给出桥插件的 attr`);
  }
  const text = row.split(",")[x];
  if (text === undefined) {
    throw new Error(`世界地图的地形层第 ${y} 行缺少第 ${x} 列，不能给出桥插件的 attr`);
  }
  const value = Number(text);
  if (!Number.isInteger(value)) {
    throw new Error(`世界地图的地形层 (${x}, ${y}) 不是整数：${text}`);
  }
  return value;
}

export function walkpathReply(
  state: GameState,
  repository: GameRepository,
  fields: Reply,
  options: FieldOptions,
): Reply {
  const path = pathField(fields.path);
  if (path.length === 0) return badPath(state, repository, "路径是空的");
  let current = state.snapshot().position.cell;
  let index = -1;
  let steps = 0;
  for (let i = 0; i < path.length; i += 1) {
    const cell = path[i];
    if (cell === undefined) break;
    if (sameCell(cell, current)) {
      index = i;
      continue;
    }
    if (!adjacent(current, cell)) {
      return badPath(state, repository, `路径第 ${i} 格 (${cell[0]},${cell[1]}) 不挨着上一格`);
    }
    const outcome = moveOne(state, repository, cell, options);
    if (outcome.kind === "blocked") {
      return {
        ok: false,
        error: null,
        reason: "blocked",
        index,
        steps,
        next: [...cell],
        pos: positionBody(state.snapshot(), repository),
      };
    }
    if (outcome.kind === "exit-landing-unknown") {
      return {
        ok: false,
        error: outcome.error,
        reason: "exit_landing_unknown",
        index: i,
        steps: steps + 1,
        next: null,
        pos: positionBody(state.snapshot(), repository),
      };
    }
    if (outcome.kind === "layer-unknown") {
      return {
        ok: false,
        error: outcome.error,
        reason: "layer_unknown",
        index: i,
        steps: steps + 1,
        next: null,
        pos: positionBody(state.snapshot(), repository),
      };
    }
    steps += 1;
    index = i;
    current = cell;
    if (outcome.kind === "event-exit") {
      const stepReason =
        options.onEventExit?.(state.snapshot().position.mapId, cell) ??
        options.onStep?.(state.snapshot().position.mapId, cell) ??
        null;
      if (stepReason !== null) {
        return {
          ok: false,
          error: null,
          reason: bridgeWalkReason(stepReason),
          index,
          steps,
          next: null,
          pos: positionBody(state.snapshot(), repository),
        };
      }
      // Inactive event object: the cell is ordinary terrain; do not use the landing fallback.
      if (repository.objectsOn(state.snapshot().position.mapId, cell).events.length > 0) {
        continue;
      }
      if (outcome.landing === null) {
        return {
          ok: false,
          error: outcome.error,
          reason: "exit_landing_unknown",
          index,
          steps,
          next: null,
          pos: positionBody(state.snapshot(), repository),
        };
      }
      state.changeMap(outcome.toMap, outcome.landing.cell, outcome.landing.layer);
      moveRidingVehicle(state, repository, outcome.toMap, outcome.landing.cell);
      const entered = state.snapshot().position;
      const enterReason = options.onMapEnter?.(entered.mapId, entered.cell) ?? null;
      return {
        ok: false,
        error: null,
        reason: enterReason === null ? "map_changed" : bridgeWalkReason(enterReason),
        index,
        steps,
        next: null,
        pos: positionBody(state.snapshot(), repository),
      };
    }
    if (outcome.kind === "jumped") {
      // The scripted move left the planned cells; report where it put the party.
      return {
        ok: false,
        error: null,
        reason: "off_path",
        index,
        steps,
        next: null,
        pos: positionBody(state.snapshot(), repository),
      };
    }
    if (outcome.kind === "map-changed") {
      const entered = state.snapshot().position;
      const enterReason = options.onMapEnter?.(entered.mapId, entered.cell) ?? null;
      return {
        ok: false,
        error: null,
        reason: enterReason === null ? "map_changed" : bridgeWalkReason(enterReason),
        index,
        steps,
        next: null,
        pos: positionBody(state.snapshot(), repository),
      };
    }
    const stepReason = options.onStep?.(state.snapshot().position.mapId, cell) ?? null;
    if (stepReason !== null) {
      return {
        ok: false,
        error: null,
        reason: bridgeWalkReason(stepReason),
        index,
        steps,
        next: null,
        pos: positionBody(state.snapshot(), repository),
      };
    }
    if (options.afterStep?.() === true) {
      return {
        ok: false,
        error: null,
        reason: "battle",
        index,
        steps,
        next: null,
        pos: positionBody(state.snapshot(), repository),
      };
    }
  }
  return {
    ok: true,
    error: null,
    reason: "arrived",
    index,
    steps,
    next: null,
    pos: positionBody(state.snapshot(), repository),
  };
}

export function walkReply(
  state: GameState,
  repository: GameRepository,
  fields: Reply,
  options: FieldOptions,
): Reply {
  const to = cellField(fields.to, "walk.to");
  const path = simplePath(state, repository, to);
  if (path === null) {
    return {
      ok: false,
      error: `找不到从 (${state.snapshot().position.cell.join(",")}) 到 (${to[0]},${to[1]}) 的路`,
      reason: "no_path",
      index: null,
      steps: 0,
      next: null,
      pos: positionBody(state.snapshot(), repository),
    };
  }
  return walkpathReply(state, repository, { path: path.map((cell) => [...cell]) }, options);
}

export function waitReply(state: GameState, repository: GameRepository): Reply {
  return {
    ok: true,
    error: null,
    reason: "waited",
    index: null,
    steps: 0,
    next: null,
    pos: positionBody(state.snapshot(), repository),
  };
}

export function keysReply(
  state: GameState,
  repository: GameRepository,
  fields: Reply,
  options: FieldOptions,
): Reply {
  const keys = keyListField(fields.keys);
  let error: string | null = null;
  let battle = false;
  for (const raw of keys) {
    const [name = raw, holdText] = raw.split(":");
    const step = DIRECTION_STEPS[name];
    if (step !== undefined) {
      const snapshot = state.snapshot();
      // Menus and choices also receive direction keys; only the field moves the party.
      if (snapshot.scene === "choice") {
        options.onChoiceDirection?.(name);
        continue;
      }
      if (snapshot.scene !== "free") continue;
      const facing = FACING_OF_DIRECTION[name];
      if (facing === undefined) continue;
      // Bridge Keyboard's default hold is 70 ms. 60 ms is the old turn-only hold and 90 ms
      // the step hold (11-12, JUMP_FACE_MS/JUMP_STEP_MS); in between the real game's result
      // was never confirmed, so the caller must write the duration instead of guessing.
      const hold = holdText === undefined ? DEFAULT_KEY_HOLD_MS : Number(holdText);
      if (!Number.isInteger(hold) || hold < 0) {
        throw new Error(`方向键时长不是非负整数：${raw}`);
      }
      if (hold <= TURN_ONLY_MAX_MS) {
        state.setFacing(facing);
        continue;
      }
      if (hold < STEP_MIN_HOLD_MS) {
        throw new Error(
          `按键时长 ${hold} ms 在真机上是转身还是走一步未确认，请写明 :60 或 :90（按键 ${raw}）`,
        );
      }
      state.setFacing(facing);
      const next: CellTuple = [
        snapshot.position.cell[0] + step[0],
        snapshot.position.cell[1] + step[1],
      ];
      const outcome = moveOne(state, repository, next, options);
      if (outcome.kind === "exit-landing-unknown") error ??= outcome.error;
      if (outcome.kind === "layer-unknown") {
        error ??= outcome.error;
        break;
      }
      if (outcome.kind === "event-exit") {
        const entered = state.snapshot().position;
        const stepReason =
          options.onEventExit?.(entered.mapId, entered.cell) ??
          options.onStep?.(entered.mapId, entered.cell) ??
          null;
        if (stepReason !== null) {
          battle = state.snapshot().scene === "battle";
          break;
        }
        // The exit's event object exists but its condition is false (the helm event after
        // [13]=1). It is ordinary terrain then, not a teleport: stepping over it must not
        // change the map. Only an exit with no event object keeps the old landing fallback.
        if (repository.objectsOn(entered.mapId, entered.cell).events.length > 0) break;
        if (outcome.landing === null) {
          error ??= outcome.error;
          break;
        }
        state.changeMap(outcome.toMap, outcome.landing.cell, outcome.landing.layer);
        moveRidingVehicle(state, repository, outcome.toMap, outcome.landing.cell);
        const landed = state.snapshot().position;
        options.onMapEnter?.(landed.mapId, landed.cell);
        break;
      }
      if (outcome.kind === "map-changed") {
        const entered = state.snapshot().position;
        options.onMapEnter?.(entered.mapId, entered.cell);
        break;
      }
      if (outcome.kind !== "blocked") {
        const entered = state.snapshot().position.cell;
        const stepReason = options.onStep?.(state.snapshot().position.mapId, entered) ?? null;
        if (stepReason !== null) {
          battle = state.snapshot().scene === "battle";
          break;
        }
        if (options.afterStep?.() === true) {
          battle = true;
          break;
        }
      }
      continue;
    }
    if (CONFIRM_KEYS.has(name)) {
      if (options.onConfirm?.() !== true) {
        const snapshot = state.snapshot();
        // 11-23: Enter belongs to the open screen, not the field. A battle result screen still
        // consumes the confirm; sending it to the field dismounted the chocobo mid-cutscene.
        if (snapshot.scene !== "free") {
          battle = snapshot.scene === "battle";
          continue;
        }
        const jump =
          snapshot.vehicle?.riding === true
            ? null
            : confirmJump(state, repository, options.graph ?? null);
        if (jump !== null) {
          applyJump(state, repository, jump, options.millisecondsPerCell, options.onClockExpired);
        } else {
          const result = toggleVehicle(state, repository);
          if (!result.ok) error ??= result.error;
        }
      }
      if (state.snapshot().scene !== "free") {
        battle = state.snapshot().scene === "battle";
        break;
      }
      continue;
    }
    if (CANCEL_KEYS.has(name)) continue;
    throw new Error(`假游戏还不支持按键 ${name}`);
  }
  return { ok: error === null, sent: keys.length, via: "game", error, battle };
}

export function leaveReply(state: GameState, repository: GameRepository): Reply {
  return {
    ok: true,
    presses: 0,
    pos: positionBody(state.snapshot(), repository),
    error: null,
  };
}

type StepOutcome =
  | { readonly kind: "moved" }
  | { readonly kind: "jumped" }
  | { readonly kind: "map-changed" }
  | { readonly kind: "blocked" }
  | { readonly kind: "layer-unknown"; readonly error: string }
  | {
      readonly kind: "event-exit";
      readonly toMap: number;
      readonly landing: ExitLanding | null;
      readonly error: string | null;
    }
  | { readonly kind: "exit-landing-unknown"; readonly error: string };

function moveOne(
  state: GameState,
  repository: GameRepository,
  cell: CellTuple,
  options: FieldOptions,
): StepOutcome {
  const snapshot = state.snapshot();
  const mapId = snapshot.position.mapId;
  const mode = travelMode(snapshot);
  const facing =
    FACING_OF_STEP[`${cell[0] - snapshot.position.cell[0]},${cell[1] - snapshot.position.cell[1]}`];
  // Pressing into a wall still turns the party; a touch stone is met face-first this way.
  if (facing !== undefined) state.setFacing(facing);
  const change = toLayerTarget(repository, mapId, cell);
  if (change !== null && change.error !== null) {
    return { kind: "layer-unknown", error: change.error };
  }
  const layer = change?.layer ?? snapshot.position.layer;
  let step = canStep(repository, state, mapId, cell, layer, mode);
  if (!step.walkable && mode === "walk") {
    // A parked ship/chocobo is boarded by stepping onto its cell, even when the cell is sea.
    const parked = snapshot.vehicle;
    if (
      parked !== null &&
      !parked.riding &&
      parked.mapId === mapId &&
      sameCell(parked.cell, cell) &&
      parked.kind !== "drake" &&
      parked.kind !== "airship" &&
      parked.kind !== "submarine"
    ) {
      step = { walkable: true };
    }
  }
  if (!step.walkable && mode === "ship") {
    // 11-11, Tule: the ship stays on its sea cell and the party steps ashore. The real game
    // changes from Ship to walk on that first land step; it does not wait for a confirm key.
    const shore = repository.canWalk(mapId, cell, layer, state);
    if (shore.walkable) {
      state.setRiding(false);
      step = shore;
    }
  }
  if (!step.walkable) return { kind: "blocked" };
  state.moveTo(cell, layer);
  boardOnStep(state);
  moveRidingVehicle(state, repository, mapId, cell);
  const expired = state.advanceClock(options.millisecondsPerCell);
  options.onClockExpired?.(expired);
  if (state.snapshot().position.mapId !== mapId) return { kind: "map-changed" };
  if (facing !== undefined) {
    const jump = stepJump(state, repository, options.graph ?? null, mapId, cell, facing);
    if (jump !== null) {
      applyJump(state, repository, jump, options.millisecondsPerCell, options.onClockExpired);
      return { kind: "jumped" };
    }
  }
  // 11-23: a flying drake crosses a town entrance without entering it (North Mountain's
  // (226,40) and the Tycoon meteorite cell blocked every southern route). Landing and walking
  // are separate steps; only a walking/ship step uses the world exit.
  if (repository.map(mapId)?.world !== undefined && (mode === "drake" || mode === "airship")) {
    return { kind: "moved" };
  }
  const exit = repository.exitLanding(mapId, cell, {}, state);
  if (exit.exit === null) return { kind: "moved" };
  // A kind=event exit is a script trigger, not a raw teleport: the event script owns the
  // ChangeMap (and its continuation). Changing map here skipped the script entirely, which is
  // why map 577's Boco cutscene never ran and the party stayed on the isolated landing cell.
  // The caller tries the script first and falls back to the exported landing only when no event
  // fired, which keeps old map exits without a reachable script working.
  if (exit.exit.kind === "event") {
    return {
      kind: "event-exit",
      toMap: exit.exit.toMap,
      landing: exit.landing,
      error: exit.reason,
    };
  }
  if (exit.landing === null) {
    return {
      kind: "exit-landing-unknown",
      error: exit.reason === null ? "落点未知" : `落点未知：${exit.reason}`,
    };
  }
  state.changeMap(exit.exit.toMap, exit.landing.cell, exit.landing.layer);
  moveRidingVehicle(state, repository, exit.exit.toMap, exit.landing.cell);
  return { kind: "map-changed" };
}

/** The layer a ToLayer cell puts the party on, or an error when the export cannot name one. */
function toLayerTarget(
  repository: GameRepository,
  mapId: number,
  cell: CellTuple,
): { readonly layer: number | null; readonly error: string | null } | null {
  const layers = repository.toLayersOn(mapId, cell);
  if (layers.length === 0) return null;
  const targets = new Set(layers.map((layer) => layer.layer));
  if (targets.size !== 1) {
    return {
      layer: null,
      error: `地图 ${mapId} 格子 (${cell[0]},${cell[1]}) 有 ${targets.size} 个不同的换层目标`,
    };
  }
  const layer = layers[0]?.layer ?? null;
  if (layer === null) {
    return {
      layer: null,
      error: `地图 ${mapId} 格子 (${cell[0]},${cell[1]}) 的换层目标层未知`,
    };
  }
  return { layer, error: null };
}

function canStep(
  repository: GameRepository,
  state: GameState,
  mapId: number,
  cell: CellTuple,
  layer: number | null,
  mode: TravelMode,
): { readonly walkable: boolean } {
  // A town/dungeon has no world terrain: walking there uses collision even if the state still
  // says a drake is ridden (the real game dismounts at the entrance). Before this, every step
  // from Carwen was "走不过去" after landing there while still marked as flying (11-23).
  if (mode === "walk" || repository.map(mapId)?.world === undefined) {
    return { walkable: repository.canWalk(mapId, cell, layer, state).walkable };
  }
  return { walkable: repository.canTravel(mapId, cell, mode).passable };
}

function simplePath(
  state: GameState,
  repository: GameRepository,
  goal: CellTuple,
): CellTuple[] | null {
  const snapshot = state.snapshot();
  const map = repository.map(snapshot.position.mapId);
  if (map === null) return null;
  const start = snapshot.position.cell;
  if (sameCell(start, goal)) return [start];
  const bounds = mapBounds(map);
  if (bounds === null) return null;
  const mode = travelMode(snapshot);
  const exits = new Set(map.exits.map((exit) => `${exit.cell[0]},${exit.cell[1]}`));
  const previous = new Map<string, CellTuple | null>();
  const queue: CellTuple[] = [start];
  previous.set(`${start[0]},${start[1]}`, null);
  for (const here of queue) {
    if (sameCell(here, goal)) break;
    for (const next of neighbours(here, bounds)) {
      const key = `${next[0]},${next[1]}`;
      if (previous.has(key)) continue;
      if (exits.has(key) && !sameCell(next, goal)) continue;
      if (
        !canStep(repository, state, snapshot.position.mapId, next, snapshot.position.layer, mode)
          .walkable
      ) {
        continue;
      }
      previous.set(key, here);
      queue.push(next);
    }
  }
  const goalKey = `${goal[0]},${goal[1]}`;
  if (!previous.has(goalKey)) return null;
  const path: CellTuple[] = [];
  let cursor: CellTuple | null = goal;
  while (cursor !== null) {
    path.push(cursor);
    cursor = previous.get(`${cursor[0]},${cursor[1]}`) ?? null;
  }
  return path.reverse();
}

interface MapBounds {
  readonly minX: number;
  readonly minY: number;
  readonly maxX: number;
  readonly maxY: number;
}

function mapBounds(map: GameMap): MapBounds | null {
  if (map.world !== undefined) {
    return {
      minX: 0,
      minY: 0,
      maxX: map.world.width - 1,
      maxY: map.world.height - 1,
    };
  }
  let width = 0;
  let height = 0;
  for (const layer of map.collision) {
    width = Math.max(width, layer.width);
    height = Math.max(height, layer.height);
  }
  if (width === 0 || height === 0) return null;
  return { minX: 0, minY: 0, maxX: width - 1, maxY: height - 1 };
}

function neighbours(cell: CellTuple, bounds: MapBounds): CellTuple[] {
  const out: CellTuple[] = [];
  if (cell[1] > bounds.minY) out.push([cell[0], cell[1] - 1]);
  if (cell[0] < bounds.maxX) out.push([cell[0] + 1, cell[1]]);
  if (cell[1] < bounds.maxY) out.push([cell[0], cell[1] + 1]);
  if (cell[0] > bounds.minX) out.push([cell[0] - 1, cell[1]]);
  return out;
}

function badPath(state: GameState, repository: GameRepository, detail: string): Reply {
  return {
    ok: false,
    error: detail,
    reason: "bad_path",
    index: null,
    steps: 0,
    next: null,
    pos: positionBody(state.snapshot(), repository),
  };
}

function adjacent(left: CellTuple, right: CellTuple): boolean {
  return Math.abs(left[0] - right[0]) + Math.abs(left[1] - right[1]) === 1;
}

export function sceneState(scene: GameScene): string {
  switch (scene) {
    case "free":
      return "Player";
    case "dialog":
    case "choice":
      return "Event";
    case "battle":
      return "Battle";
    case "gameOver":
      return "GameOver";
    case "shop":
      return "Shop";
    case "menu":
    case "nameInput":
      return "Menu";
  }
}

function areaTypeValue(map: GameMap | null): number | null {
  if (map?.areaType === null || map?.areaType === undefined) return null;
  const value = Number(map.areaType);
  return Number.isFinite(value) ? value : null;
}

function radiusField(value: unknown): number {
  if (value === undefined || value === null) return 8;
  if (typeof value !== "number" || !Number.isInteger(value) || value < 1) {
    throw new Error("假游戏的 cells.r 必须是正整数");
  }
  return Math.min(value, 32);
}

function pathField(value: unknown): CellTuple[] {
  if (!Array.isArray(value)) throw new Error("假游戏的 walkpath.path 不是格子数组");
  return value.map((item, index) => cellField(item, `walkpath.path[${index}]`));
}

function keyListField(value: unknown): string[] {
  if (!Array.isArray(value)) throw new Error("假游戏的 keys.keys 不是按键名数组");
  return value.map((item, index) => {
    if (typeof item !== "string") {
      throw new Error(`假游戏的 keys.keys[${index}] 不是按键名`);
    }
    return item;
  });
}

function cellField(value: unknown, path: string): CellTuple {
  if (
    !Array.isArray(value) ||
    value.length < 2 ||
    typeof value[0] !== "number" ||
    typeof value[1] !== "number" ||
    !Number.isInteger(value[0]) ||
    !Number.isInteger(value[1])
  ) {
    throw new Error(`假游戏的 ${path} 不是 [x, y] 整数格`);
  }
  return [value[0], value[1]];
}
