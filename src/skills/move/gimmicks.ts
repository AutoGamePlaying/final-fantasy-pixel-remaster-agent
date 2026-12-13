/**
 * Interaction with map gimmicks met while walking (docs/game-split.md §3.1 `jumpOnPath`,
 * `takeJump`, `openAt`'s counter detour, §5 task E). Jumps and lifts are state changes in the
 * game, not plain walking; each waits for the final position instead of assuming the first
 * read is the landing. Only live observations belong in `MoveSession`; no atlas is touched.
 */

import {
  cellKey,
  jumpMoves,
  jumpStand,
  layeredGrid,
  layeredRouteAvoiding,
  npcDoorOpenersForMap,
  type Cell,
  type GameData,
  type LayeredGrid,
  type MapJump,
  type NpcDoorOpener,
} from "../../data/index.ts";
import { createGameClient, type GameEntity, type GameIO, type Position } from "../../io/index.ts";
import {
  CONFIRM_AFTER_MS,
  confirmAgain,
  faceAndConfirm,
  pressConfirm,
  standCandidates,
} from "../interact/stands.ts";
import {
  advanceStory,
  chooseOption,
  type ChoiceResult,
  type StoryChoice,
  type StoryOutcome,
} from "../story/index.ts";
import { planCell } from "./plan.ts";
import { clearBlockedSteps, layeredCuts } from "./session.ts";
import type { MoveSession, MoveStep } from "./types.ts";

/** 149: a timer-start chain waits for a SetTimer plus several chained jump stones; 8 s was tight. */
export const JUMP_TIMEOUT_MS = 20_000;
export const JUMP_POLL_MS = 250;
/** Turn without moving, then press confirm on a touch stone. */
export const JUMP_FACE_MS = 60;
/** A short direction press that enters a `step` stone. */
export const JUMP_STEP_MS = 90;
/** 71: the Fire-Powered Ship lift takes about 15 s to change maps. */
export const LIFT_WAIT_MS = 30_000;
export const LIFT_POLL_MS = 500;

export interface TakeJumpOptions {
  readonly timeoutMs?: number;
  readonly pollMs?: number;
}

export type JumpOutcome =
  | {
      readonly kind: "landed";
      readonly mapId: number;
      readonly cell: Cell;
      readonly from: Cell;
      readonly detail: string;
    }
  | {
      readonly kind: "failed";
      readonly mapId: number | null;
      readonly cell: Cell | null;
      readonly reason: "not-at-stand" | "keys-failed" | "unreadable" | "wrong-landing";
      readonly detail: string;
    };

export interface RideOutcome {
  readonly kind: "rode" | "unchanged" | "failed";
  readonly mapId: number | null;
  readonly cell: Cell | null;
  readonly detail: string;
}

export interface OpenCounterOptions {
  readonly data: GameData;
  readonly session: MoveSession;
  readonly mapId: number;
  readonly goal: Cell;
  readonly here: Cell;
  /** Counters already pressed in this navigate call. */
  readonly tried?: Set<string>;
  /**
   * Walk to one stand cell before pressing. Navigate supplies this; it must not call
   * openCounterBlock again while opening (the old code's re-entry guard).
   */
  readonly walkTo?: (spot: Cell) => Promise<boolean>;
  readonly say?: (line: string) => void;
}

export interface NpcDoorOpenedEvent {
  readonly kind: "npc-door-opened";
  readonly mapId: number;
  readonly door: { readonly entityId: number; readonly cell: Cell; readonly name: string };
  readonly npc: { readonly entityId: number; readonly cell: Cell; readonly name: string };
  readonly scriptName: string;
  readonly choiceIndex: number | null;
  readonly choiceText: string | null;
  readonly detail: string;
}

export interface OpenNpcDoorOptions extends OpenCounterOptions {
  /** Closest reachable cell from the blocked plan, to confirm the door blocks progress. */
  readonly closest?: Cell | null;
  /** Story paging seam; defaults to `skills/story.advanceStory`. */
  readonly story?: (io: GameIO) => Promise<StoryOutcome>;
  /** Choice selection seam; defaults to `skills/story.chooseOption`. */
  readonly choose?: (io: GameIO, option: number | string) => Promise<ChoiceResult>;
}

export type OpenNpcDoorResult =
  | { readonly kind: "none" }
  | {
      readonly kind: "opened";
      readonly door: Cell;
      readonly event: NpcDoorOpenedEvent;
      readonly detail: string;
    }
  | {
      readonly kind: "interrupted";
      readonly stop: string;
      readonly detail: string;
      readonly choice?: StoryChoice;
    }
  | {
      readonly kind: "failed";
      readonly door: Cell;
      readonly detail: string;
    };

const FACING: readonly (readonly [number, number, string])[] = [
  [0, -1, "Up"],
  [0, 1, "Down"],
  [-1, 0, "Left"],
  [1, 0, "Right"],
];

function sameCell(left: Cell | null, right: Cell | null): boolean {
  return left !== null && right !== null && left[0] === right[0] && left[1] === right[1];
}

function cellText(cell: Cell | null): string {
  return cell === null ? "读不到格子" : `(${cell[0]}, ${cell[1]})`;
}

function jumpText(jump: MapJump): string {
  return `${cellText(jump.cell)} 的跳石(${jump.kind === "step" ? "走上去" : "按确认"})`;
}

function jumpStartsAt(jump: MapJump, cell: Cell): boolean {
  return sameCell(jumpStand(jump), cell) || (jump.kind === "step" && sameCell(jump.cell, cell));
}

/** The jump edge a planned path uses, if any; the walk must stop before it and take it. */
export function jumpOnPath(
  steps: readonly MoveStep[],
  jumps: readonly MapJump[],
): { readonly index: number; readonly jump: MapJump } | null {
  const edges = jumpMoves(jumps);
  for (let index = 0; index + 1 < steps.length; index += 1) {
    const from = steps[index];
    const to = steps[index + 1];
    if (from === undefined || to === undefined) continue;
    if (from.kind === "jump") {
      const exact = jumps.find(
        (jump) => jumpStartsAt(jump, from.cell) && sameCell(jump.land, to.cell),
      );
      if (exact !== undefined) return { index, jump: exact };
    }
    const linked = edges.find(
      (edge) => sameCell(edge.from, from.cell) && sameCell(edge.to, to.cell),
    );
    if (linked !== undefined) {
      const jump = jumps.find(
        (candidate) => jumpStartsAt(candidate, linked.from) && sameCell(candidate.land, linked.to),
      );
      if (jump !== undefined) return { index, jump };
    }
  }
  return null;
}

/**
 * 149: use one exported jump. The party stands on the cell in front of the object. A `step`
 * stone is entered by walking onto it; a `touch` one by turning to it and pressing confirm.
 * Wait for the script to stop moving the party, then require the documented landing.
 */
export async function takeJump(
  io: GameIO,
  jump: MapJump,
  options: TakeJumpOptions = {},
): Promise<JumpOutcome> {
  const client = createGameClient(io);
  const before = await client.pos();
  const here = before.cell;
  const mapId = before.map;
  if (mapId === null || here === null) {
    return {
      kind: "failed",
      mapId,
      cell: here,
      reason: "unreadable",
      detail: `读不到位置,没法用 ${jumpText(jump)}`,
    };
  }
  const stand = jumpStand(jump);
  const onStepTrigger = jump.kind === "step" && sameCell(here, jump.cell);
  if (!onStepTrigger && !sameCell(here, stand)) {
    return {
      kind: "failed",
      mapId,
      cell: here,
      reason: "not-at-stand",
      detail: `没能在 ${cellText(stand)} 起跳(现在在 ${cellText(here)}),跳石 ${jumpText(jump)} 没用上`,
    };
  }
  const keys = onStepTrigger
    ? []
    : jump.kind === "step"
      ? [`${jump.facing}:${JUMP_STEP_MS}`]
      : [`${jump.facing}:${JUMP_FACE_MS}`, "Enter"];
  if (keys.length > 0) {
    const pressed = await client.keys(keys, { gap: 250 });
    if (!pressed.ok) {
      return {
        kind: "failed",
        mapId,
        cell: here,
        reason: "keys-failed",
        detail: `在 ${cellText(stand)} 用跳石时按键没成功:${pressed.error ?? "桥插件没有说明原因"}`,
      };
    }
  }
  const deadline = io.now() + (options.timeoutMs ?? JUMP_TIMEOUT_MS);
  const pollMs = Math.max(1, Math.trunc(options.pollMs ?? JUMP_POLL_MS));
  let position: Position = before;
  let stable = 0;
  while (io.now() < deadline) {
    const state = position.state ?? "";
    const moving = position.moving;
    // 149: a touch jump may land on a step stone and continue. Do not stop at that
    // intermediate cell; wait for the exported final landing.
    if (
      !moving &&
      state !== "Event" &&
      state !== "ChangeMap" &&
      sameCell(position.cell, jump.land)
    ) {
      stable += 1;
      if (stable >= 2) break;
    } else {
      stable = 0;
    }
    await io.sleep(pollMs);
    position = await client.pos();
  }
  if (sameCell(position.cell, jump.land)) {
    return {
      kind: "landed",
      mapId: position.map ?? mapId,
      cell: jump.land,
      from: stand,
      detail: `用跳石从 ${cellText(stand)} 到 ${cellText(jump.land)}`,
    };
  }
  return {
    kind: "failed",
    mapId: position.map ?? mapId,
    cell: position.cell,
    reason: "wrong-landing",
    detail:
      position.cell === null
        ? `跳石 ${jumpText(jump)} 之后没读到位置`
        : `跳石 ${jumpText(jump)} 之后停在 ${cellText(position.cell)},不是落点 ${cellText(jump.land)}`,
  };
}

/**
 * Take a lift or platform: face `direction`, press confirm, then wait for the map id to
 * change. The map id is the only arrival signal (257 → 634, 635 → 260); the platform animates
 * first, so one position read right after the key is not enough (task 71).
 */
export async function rideAt(
  io: GameIO,
  from: Cell,
  direction: string,
  waitMs = LIFT_WAIT_MS,
): Promise<RideOutcome> {
  const client = createGameClient(io);
  const start = await client.pos();
  const startMap = start.map;
  if (startMap === null) {
    return { kind: "failed", mapId: null, cell: start.cell, detail: "读不到当前地图,没坐电梯" };
  }
  if (!sameCell(start.cell, from)) {
    return {
      kind: "failed",
      mapId: startMap,
      cell: start.cell,
      detail: `不在电梯格 ${cellText(from)}(现在在 ${cellText(start.cell)}),没坐`,
    };
  }
  const pressed = await client.keys([`${direction}:60`, "Enter"], { gap: 250 });
  if (!pressed.ok) {
    return {
      kind: "failed",
      mapId: startMap,
      cell: start.cell,
      detail: `没按成:${pressed.error ?? "桥插件没有说明原因"}`,
    };
  }
  const deadline = io.now() + Math.max(0, waitMs);
  let position = await client.pos();
  while (io.now() < deadline) {
    if (position.map !== null && position.map !== startMap) {
      await client.wait(30_000, 40_000);
      const settled = await client.pos();
      return {
        kind: "rode",
        mapId: settled.map ?? position.map,
        cell: settled.cell ?? position.cell,
        detail: `坐了一趟到地图 ${settled.map ?? position.map},在 ${cellText(settled.cell ?? position.cell)}`,
      };
    }
    await io.sleep(LIFT_POLL_MS);
    position = await client.pos();
  }
  return {
    kind: "unchanged",
    mapId: position.map,
    cell: position.cell,
    detail: `按了${direction}的确认,地图号没变`,
  };
}

/**
 * 134: active counter/collider cells read with the map's `kind: All` entities. A closed shop
 * counter is a collider, not a collision row (11-11, Beginner's Hall 31: (11,12)/(11,13)
 * sealed the only way into the chest room); the bridge names it "カウンター開閉".
 */
export function counterCells(session: MoveSession, mapId: number): Cell[] {
  const found = new Map<string, Cell>();
  for (const entity of session.liveGrids.get(mapId)?.entities ?? []) {
    if (!entity.active || entity.cell === null) continue;
    const kind = (entity.kind ?? entity.class ?? "").toLowerCase();
    const name = (entity.name ?? "").toLowerCase();
    if (!/カウンター|counter/u.test(name) && !kind.includes("collider")) continue;
    found.set(cellKey(entity.cell[0], entity.cell[1]), entity.cell);
  }
  return [...found.values()];
}

function manhattan(left: Cell, right: Cell): number {
  return Math.abs(left[0] - right[0]) + Math.abs(left[1] - right[1]);
}

function errorText(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

function doorEntityMatches(entity: GameEntity, door: NpcDoorOpener["door"]): boolean {
  if (entity.active === false || entity.cell === null || !sameCell(entity.cell, door.cell)) {
    return false;
  }
  if (entity.id !== null) return entity.id === door.entityId;
  return entity.name === null || entity.name === door.name;
}

function uniqueNpcDoorOpeners(openers: readonly NpcDoorOpener[]): NpcDoorOpener[] {
  const byDoor = new Map<string, NpcDoorOpener[]>();
  for (const opener of openers) {
    const key = `${opener.door.entityId}:${cellKey(opener.door.cell[0], opener.door.cell[1])}`;
    const group = byDoor.get(key) ?? [];
    group.push(opener);
    byDoor.set(key, group);
  }
  const unique: NpcDoorOpener[] = [];
  for (const group of byDoor.values()) {
    const first = group[0];
    if (first === undefined) continue;
    const agrees = group.every(
      (entry) =>
        entry.npc.entityId === first.npc.entityId &&
        entry.scriptId === first.scriptId &&
        entry.choiceIndex === first.choiceIndex &&
        entry.choiceCount === first.choiceCount,
    );
    if (agrees) unique.push(first);
  }
  return unique;
}

function gridWithOpenDoors(
  base: LayeredGrid,
  here: Cell,
  openDoors: ReadonlySet<string>,
): LayeredGrid {
  const byRow = new Map<number, Set<number>>();
  for (const key of openDoors) {
    const comma = key.indexOf(",");
    const x = Number(key.slice(0, comma));
    const y = Number(key.slice(comma + 1));
    const cols = byRow.get(y) ?? new Set<number>();
    cols.add(x);
    byRow.set(y, cols);
  }
  const heights = new Map<number, readonly string[]>();
  for (const [z, rows] of base.heights) {
    heights.set(
      z,
      rows.map((row, y) => {
        const cols = byRow.get(y);
        if (cols === undefined) return row;
        return Array.from({ length: row.length }, (_, x) =>
          cols.has(x) ? "0" : (row[x] ?? "0"),
        ).join("");
      }),
    );
  }
  const blocked = new Set<string>();
  for (const key of base.blocked) {
    if (!openDoors.has(key)) blocked.add(key);
  }
  return {
    ...base,
    center: here,
    heights,
    blocked,
  };
}

function cutsExcludingDoors(
  cuts: ReadonlyMap<number, ReadonlySet<string>>,
  openDoors: ReadonlySet<string>,
): Map<number, ReadonlySet<string>> {
  const filtered = new Map<number, ReadonlySet<string>>();
  for (const [layer, edges] of cuts) {
    const kept = new Set<string>();
    for (const edge of edges) {
      const arrow = edge.indexOf(">");
      const toKey = arrow >= 0 ? edge.slice(arrow + 1) : "";
      if (!openDoors.has(toKey)) kept.add(edge);
    }
    if (kept.size > 0) filtered.set(layer, kept);
  }
  return filtered;
}

function blockingNpcDoorOpener(options: OpenNpcDoorOptions): NpcDoorOpener | null {
  const openers = uniqueNpcDoorOpeners(npcDoorOpenersForMap(options.data, options.mapId));
  if (openers.length === 0) return null;
  const live = options.session.liveGrids.get(options.mapId);
  if (live === undefined) return null;
  const activeUntried = openers.filter(
    (opener) =>
      options.tried?.has(cellKey(opener.door.cell[0], opener.door.cell[1])) !== true &&
      live.entities.some((entity) => doorEntityMatches(entity, opener.door)),
  );
  if (activeUntried.length === 0) return null;
  const baseGrid = live.grid ?? (live.collision !== null ? layeredGrid(live.collision, []) : null);
  if (baseGrid === null) return null;

  const openerByCell = new Map<string, NpcDoorOpener>();
  for (const opener of activeUntried) {
    const key = cellKey(opener.door.cell[0], opener.door.cell[1]);
    if (!openerByCell.has(key)) openerByCell.set(key, opener);
  }
  const openKeys = new Set(openerByCell.keys());
  const unblocked = gridWithOpenDoors(baseGrid, options.here, openKeys);
  const cuts = cutsExcludingDoors(layeredCuts(options.session, options.mapId), openKeys);
  const route = layeredRouteAvoiding(unblocked, options.goal, new Set(), cuts);
  const last = route.path[route.path.length - 1];
  if (last === undefined) return null;
  const end: Cell = [last[0], last[1]];
  const reachesGoal = sameCell(end, options.goal);
  const improvesClosest =
    options.closest !== undefined &&
    options.closest !== null &&
    manhattan(end, options.goal) < manhattan(options.closest, options.goal);
  if (!reachesGoal && !improvesClosest) return null;
  for (const [x, y] of route.path) {
    const hit = openerByCell.get(cellKey(x, y));
    if (hit !== undefined) return hit;
  }
  return null;
}

async function readLiveEntities(
  io: GameIO,
  fallback: readonly GameEntity[],
): Promise<readonly GameEntity[]> {
  try {
    return (await createGameClient(io).entities("All", 600)).entities;
  } catch {
    return fallback;
  }
}

async function isDoorStillActive(io: GameIO, door: NpcDoorOpener["door"]): Promise<boolean> {
  try {
    const entities = (await createGameClient(io).entities("All", 600)).entities;
    return entities.some((entity) => doorEntityMatches(entity, door));
  } catch {
    return true;
  }
}

function npcDoorSummary(mapId: number, opener: NpcDoorOpener, choiceText: string | null): string {
  const head =
    `开地图 ${mapId} 门「${opener.door.name}」${cellText(opener.door.cell)}：` +
    `与 ${opener.npc.name}（实体 ${opener.npc.entityId}，${cellText(opener.npc.cell)}）对话`;
  if (opener.choiceIndex !== null && choiceText !== null) {
    return `${head}，按脚本 ${opener.scriptName} 选第 ${opener.choiceIndex} 项「${choiceText}」`;
  }
  return `${head}（脚本 ${opener.scriptName}，无选项）`;
}

async function finishNpcDoorChoice(
  io: GameIO,
  opener: NpcDoorOpener,
  choice: StoryChoice,
  options: OpenNpcDoorOptions,
  pageStory: (game: GameIO) => Promise<StoryOutcome>,
): Promise<OpenNpcDoorResult> {
  const optionsText = choice.options.join("、") || "(空)";
  if (opener.choiceIndex === null) {
    const detail =
      `找 ${opener.npc.name}（实体 ${opener.npc.entityId}）开门「${opener.door.name}」` +
      `${cellText(opener.door.cell)} 时脚本 ${opener.scriptName} 没有选项，却出现选项（${optionsText}），停下`;
    options.say?.(`  ${detail}`);
    return { kind: "interrupted", stop: "choice", choice, detail };
  }
  if (
    (opener.choiceCount !== null && choice.options.length !== opener.choiceCount) ||
    opener.choiceIndex < 0 ||
    opener.choiceIndex >= choice.options.length
  ) {
    const detail =
      `找 ${opener.npc.name}（实体 ${opener.npc.entityId}）开门「${opener.door.name}」` +
      `${cellText(opener.door.cell)} 时选项个数与脚本 ${opener.scriptName} 对不上` +
      `（脚本预期 ${opener.choiceCount ?? "?"} 项，实际 ${choice.options.length} 项：${optionsText}），停下`;
    options.say?.(`  ${detail}`);
    return { kind: "interrupted", stop: "choice", choice, detail };
  }
  const choose = options.choose ?? chooseOption;
  let chosen: ChoiceResult;
  try {
    chosen = await choose(io, opener.choiceIndex);
  } catch (error) {
    const detail =
      `找 ${opener.npc.name} 开门「${opener.door.name}」按数据选第 ${opener.choiceIndex} 项失败：` +
      errorText(error);
    options.say?.(`  ${detail}`);
    return { kind: "interrupted", stop: "choice", choice, detail };
  }
  const detail = npcDoorSummary(options.mapId, opener, chosen.option);
  options.say?.(`  ${detail}`);
  const after = await pageStory(io);
  if (after.stop === "choice") {
    const secondDetail = `${detail}；之后又出现选项（${after.choice.options.join("、") || "(空)"}），停下`;
    options.say?.(`  ${secondDetail}`);
    return { kind: "interrupted", stop: "choice", choice: after.choice, detail: secondDetail };
  }
  if (after.stop !== "free") {
    return {
      kind: "interrupted",
      stop: after.stop,
      detail: `${detail}；后续对话停在 ${after.stop}`,
    };
  }
  // A newly hidden counter/door can keep keys briefly while animating; let it settle before replan.
  await io.sleep(350);
  clearBlockedSteps(options.session, options.mapId);
  return {
    kind: "opened",
    door: opener.door.cell,
    detail,
    event: {
      kind: "npc-door-opened",
      mapId: options.mapId,
      door: opener.door,
      npc: {
        entityId: opener.npc.entityId,
        cell: opener.npc.cell,
        name: opener.npc.name,
      },
      scriptName: opener.scriptName,
      choiceIndex: opener.choiceIndex,
      choiceText: chosen.option,
      detail,
    },
  };
}

/**
 * 12-13 (task 107, live FF5 map 31 Beginner's Hall): when a route is blocked by a solid door
 * whose unique same-map NPC opener is known from script data, talk to that NPC (reusing
 * `skills/interact`'s `RelayInteraction` stand-cell and `faceAndConfirm` logic) and select the
 * script-derived option instead of pressing the counter blindly. Unexpected or mismatched choices
 * are handed back unanswered.
 */
export async function openNpcDoorBlock(
  io: GameIO,
  options: OpenNpcDoorOptions,
): Promise<OpenNpcDoorResult> {
  const opener = blockingNpcDoorOpener(options);
  if (opener === null) return { kind: "none" };

  // Mark every door cell opened by this NPC script as tried so each door is attempted once per
  // move and the legacy counter-press fallback does not press these doors afterwards.
  for (const row of npcDoorOpenersForMap(options.data, options.mapId)) {
    if (row.npc.entityId === opener.npc.entityId && row.scriptId === opener.scriptId) {
      options.tried?.add(cellKey(row.door.cell[0], row.door.cell[1]));
    }
  }
  options.tried?.add(cellKey(opener.door.cell[0], opener.door.cell[1]));

  const liveEntities = await readLiveEntities(
    io,
    options.session.liveGrids.get(options.mapId)?.entities ?? [],
  );
  const exits = new Set(
    options.data.exits
      .filter((exit) => exit.mapId === options.mapId)
      .map((exit) => `${exit.cell[0]},${exit.cell[1]}`),
  );
  const candidates = standCandidates(
    opener.npc.cell,
    options.here,
    liveEntities,
    "adjacent",
    opener.npc.acceptActionDirection,
    exits,
  );
  const pageStory = options.story ?? advanceStory;
  let currentHere = options.here;

  for (const candidate of candidates) {
    if (!sameCell(candidate.spot, currentHere)) {
      if (options.walkTo === undefined) continue;
      if (!(await options.walkTo(candidate.spot))) continue;
      currentHere = candidate.spot;
    }
    options.say?.(
      `  被门「${opener.door.name}」${cellText(opener.door.cell)} 挡住，` +
        `按数据找 ${opener.npc.name}（实体 ${opener.npc.entityId}，${cellText(opener.npc.cell)}，` +
        `脚本 ${opener.scriptName}）对话（${cellText(candidate.spot)} ${candidate.note}朝${candidate.facing ?? "原方向"}）`,
    );

    for (let attempt = 1; attempt <= 2; attempt += 1) {
      if (attempt === 1 && candidate.facing !== null) {
        const faced = await faceAndConfirm(io, candidate.facing);
        if (faced.kind === "failed") break;
      } else if (attempt === 2) {
        const again = await confirmAgain(io);
        if (again.kind === "failed") break;
      } else {
        const pressed = await pressConfirm(io);
        if (!pressed.ok) break;
        await io.sleep(CONFIRM_AFTER_MS);
      }

      const outcome = await pageStory(io);
      if (outcome.stop === "choice") {
        return await finishNpcDoorChoice(io, opener, outcome.choice, options, pageStory);
      }
      if (outcome.stop !== "free") {
        return {
          kind: "interrupted",
          stop: outcome.stop,
          detail:
            `找 ${opener.npc.name}（实体 ${opener.npc.entityId}）开门「${opener.door.name}」时` +
            `对话停在 ${outcome.stop}`,
        };
      }
      if (outcome.pages > 0 || !(await isDoorStillActive(io, opener.door))) {
        const detail = npcDoorSummary(options.mapId, opener, null);
        options.say?.(`  ${detail}`);
        await io.sleep(350);
        clearBlockedSteps(options.session, options.mapId);
        return {
          kind: "opened",
          door: opener.door.cell,
          detail,
          event: {
            kind: "npc-door-opened",
            mapId: options.mapId,
            door: opener.door,
            npc: {
              entityId: opener.npc.entityId,
              cell: opener.npc.cell,
              name: opener.npc.name,
            },
            scriptName: opener.scriptName,
            choiceIndex: null,
            choiceText: null,
            detail,
          },
        };
      }
    }
  }

  const detail =
    `门「${opener.door.name}」${cellText(opener.door.cell)} 的开门 NPC ` +
    `${opener.npc.name}（实体 ${opener.npc.entityId}，${cellText(opener.npc.cell)}）没有能对话的站位`;
  options.say?.(`  ${detail}`);
  return { kind: "failed", door: opener.door.cell, detail };
}

/**
 * 134: walk to a closed counter and press it when no route reaches the goal. 11-11,
 * Beginner's Hall 31: the two `カウンター開閉` colliders at (11,12)/(11,13) are not in the
 * collision rows, so the party could not reach the chest room. The manual run got through
 * after standing at (10,12) and pressing Right+Enter; this repeats that input and replans.
 *
 * `walkTo` is supplied by navigate and must not re-enter this function, which is the guard
 * against recursion the old state flag provided.
 */
export async function openCounterBlock(
  io: GameIO,
  options: OpenCounterOptions,
): Promise<Cell | null> {
  const counters = counterCells(options.session, options.mapId)
    .filter((cell) => options.tried?.has(cellKey(cell[0], cell[1])) !== true)
    .sort((left, right) => manhattan(left, options.goal) - manhattan(right, options.goal));
  if (counters.length === 0) return null;
  const client = createGameClient(io);
  for (const counter of counters) {
    options.tried?.add(cellKey(counter[0], counter[1]));
    const spots = FACING.map(([dx, dy, direction]) => ({
      spot: [counter[0] - dx, counter[1] - dy] as Cell,
      direction,
    })).sort(
      (left, right) => manhattan(left.spot, options.here) - manhattan(right.spot, options.here),
    );
    for (const { spot, direction } of spots) {
      if (!sameCell(spot, options.here)) {
        if (options.walkTo === undefined) continue;
        const planned = await planCell(io, spot, {
          data: options.data,
          session: options.session,
        });
        if (
          planned.kind !== "planned" ||
          !planned.complete ||
          !sameCell(planned.cells[planned.cells.length - 1] ?? null, spot)
        ) {
          continue;
        }
        if (!(await options.walkTo(spot))) continue;
      }
      const pressed = await client.keys([`${direction}:60`, "Enter"], { gap: 250 });
      if (!pressed.ok) continue;
      // A just-opened counter may keep the keys for a moment; let the game settle first.
      await io.sleep(350);
      // The next plan rereads live collision, so a stale wall into the counter is not kept as
      // an atlas-like truth; only this move's directed cuts are reused.
      options.say?.(`  被柜台挡住,在 ${cellText(spot)} 面朝${direction}按了确认,重新规划`);
      return counter;
    }
  }
  return null;
}
