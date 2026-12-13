/**
 * Planning, walking and replanning until a cell is reached, blocked or one of the move's
 * budgets runs out (docs/game-split.md §2.2 `goCell`, §3.1 `navigate`/`afterWalk`, §4
 * `skills/move` and §5 task E). Static geometry comes from data/world; every live deviation
 * stays in one `MoveSession`. Battles use the caller's rule table and story pages through
 * `skills/story`; a visible choice stops the move without answering it.
 */

import { cellKey, type Cell } from "../../data/index.ts";
import { createGameClient, type GameEntity, type GameIO, type Position } from "../../io/index.ts";
import type { BattleHooks } from "../battle/fight/index.ts";
import { regular } from "../battle/fight/index.ts";
import {
  advanceStory,
  dismissFieldHelp,
  type StoryChoice,
  type StoryOutcome,
} from "../story/index.ts";
import {
  jumpOnPath,
  openCounterBlock,
  openNpcDoorBlock,
  rideAt,
  takeJump,
  type NpcDoorOpenedEvent,
} from "./gimmicks.ts";
import { planCell } from "./plan.ts";
import { readPosition } from "./read.ts";
import { createMoveSession, recordBlockedStep } from "./session.ts";
import { walkPath } from "./walk.ts";
import type { WalkOutcome, WalkPathOptions, WalkUnknownReason } from "./walk.ts";
import type { MoveOptions, MoveStep, MoveUnknownReason, UnreachableMove } from "./types.ts";

/** Task 112 defaults: eight plans is the old callers' `legs`, 200 turns bound a fight loop. */
export const NAVIGATE_MAX_PLANS = 8;
export const NAVIGATE_MAX_TURNS = 200;
export const NAVIGATE_TIME_MS = 120_000;
export const NAVIGATE_WORLD_TIME_MS = 240_000;
export const NAVIGATE_STALL_LIMIT = 6;
/** Task 84: one carry twice, or four carries in one go, stops instead of riding forever. */
export const CARRY_REPEAT_LIMIT = 2;
export const CARRY_TOTAL_LIMIT = 4;
/** Task 129: a story may interrupt the same walk three times before handing back. */
export const STORY_INTERRUPT_LIMIT = 3;
/**
 * 11-24 live (task 99): mid-walk cutscene moved the party onto event map 578 (`Map_40002`)
 * while walking on the world map. Settle and replan at most this many event-map pulls per move.
 */
export const STORY_MAP_REDIRECT_LIMIT = 3;
export const MAP_STORY_LOADING_WAIT_MS = 30_000;
export const MAP_STORY_LOADING_POLL_MS = 500;
export const MAP_STORY_MAX_STEPS = 8;
/** Task 83: a refused event step is timing, tried from each side this many times. */
export const EVENT_TRY_COUNT = 3;
export const EVENT_TRY_WAIT_MS = 1_000;
/** Task 170 (11-12): an NPC blocking a corridor walks away; wait this long, this many times. */
export const NPC_WAIT_MS = 2_500;
export const NPC_WAIT_LIMIT = 3;

export interface MoveBudget {
  /** Plans that actually walk; a battle, carry or story interruption does not spend one. */
  readonly maxPlans?: number;
  /** Hard loop cap, including free replans after battles and carries. */
  readonly maxTurns?: number;
  readonly timeLimitMs?: number;
  readonly worldTimeLimitMs?: number;
  readonly stallLimit?: number;
  readonly carryRepeatLimit?: number;
  readonly carryTotalLimit?: number;
  readonly storyInterruptLimit?: number;
  /** Max mid-walk event-map story redirects settled in this move; 0 disables settling more. */
  readonly storyMapLimit?: number;
  readonly eventTryCount?: number;
  readonly eventTryWaitMs?: number;
  readonly npcWaitCount?: number;
  readonly npcWaitMs?: number;
}

export interface BattleStepResult {
  readonly ok: boolean;
  readonly detail: string;
}

export type WalkTuning = Omit<WalkPathOptions, "session" | "from" | "goal" | "label">;

export interface NavigateOptions extends MoveOptions {
  readonly budget?: MoveBudget;
  readonly walk?: WalkTuning;
  readonly label?: string;
  /** Save slot only a wipe would load; kept explicit for the battle hook. */
  readonly saveSlot?: number;
  readonly flee?: boolean;
  /** The caller's battle rules; this module never chooses a table. */
  readonly battle?: BattleHooks;
  /** Test/host seam for the battle step; defaults to `skills/battle/fight.regular`. */
  readonly fight?: (io: GameIO, hooks: BattleHooks) => Promise<BattleStepResult>;
  /** Test/host seam for story paging; defaults to `skills/story.advanceStory`. */
  readonly story?: (io: GameIO) => Promise<StoryOutcome>;
  /**
   * The cells of the step event being reached. A battle that starts on one of them belongs to
   * that event's script (11-23, 189 sc_e_0003), so it is handed to the story layer instead of
   * being fought as a random encounter that moved the cutscene puppet away from the goal.
   */
  readonly stepEventCells?: readonly Cell[];
  readonly say?: (line: string) => void;
  /** Diagnostic hook called once when a walk fails, carrying the last route and walkpath replies. */
  readonly onWalkFailed?: (event: WalkFailedEvent) => void;
}

export interface WalkAttemptLog {
  /** Requested target cell of this walkpath call (last cell of the sent segment). */
  readonly target: Cell | null;
  /** Reply position cell after walkpath (null when unreadable). */
  readonly replyCell: Cell | null;
  /** Reply map id after walkpath (null when unreadable). */
  readonly replyMap: number | null;
  readonly kind: WalkOutcome["kind"];
  readonly next?: Cell | null;
  readonly reason?: string;
}

export interface WalkFailedEvent {
  readonly kind: "walk-failed";
  readonly mapId: number | null;
  readonly goal: Cell;
  readonly reason: string;
  readonly lastRoute: readonly Cell[];
  readonly attempts: readonly WalkAttemptLog[];
  readonly detail: string;
}

export type NavigateEvent =
  | { readonly kind: "battle"; readonly cell: Cell | null; readonly detail: string }
  | { readonly kind: "story"; readonly cell: Cell | null; readonly stop: string }
  | {
      readonly kind: "carried";
      readonly from: Cell;
      readonly to: Cell;
      readonly how: "conveyor" | "fall";
    }
  | { readonly kind: "jumped"; readonly from: Cell; readonly to: Cell }
  | {
      readonly kind: "npc-wait";
      readonly cell: Cell;
      readonly next: Cell;
      readonly name: string;
      readonly attempt: number;
      readonly limit: number;
      /** Chinese display text, e.g. `等 NPC 走开(第 1/3 次)`. */
      readonly detail: string;
    }
  | { readonly kind: "map-changed"; readonly fromMapId: number; readonly toMapId: number | null }
  | { readonly kind: "replan"; readonly reason: string }
  | NpcDoorOpenedEvent
  | WalkFailedEvent;

export interface NavigateTally {
  readonly plans: number;
  readonly turns: number;
  readonly elapsedMs: number;
  readonly carries: number;
  readonly storyStops: number;
  readonly fightPausedMs?: number;
  readonly storyPausedMs?: number;
  readonly storyMapStops?: number;
}

interface NavigateBase {
  readonly goal: Cell;
  readonly mapId: number | null;
  readonly cell: Cell | null;
  readonly detail: string;
  readonly tally: NavigateTally;
  readonly events: readonly NavigateEvent[];
}

export interface NavigateArrived extends NavigateBase {
  readonly kind: "arrived";
  readonly mapId: number;
  readonly cell: Cell;
  /** The goal cell whose step trigger started the arrival story, when it moved the party. */
  readonly triggerCell?: Cell | null;
  /** The goal cell was an entrance and the real map change is the arrival (G:7013). */
  readonly enteredMap: boolean;
}

export interface NavigateBlocked extends NavigateBase {
  readonly kind: "blocked";
  readonly next: Cell | null;
  readonly reason: "blocked" | "no-path" | "battle-failed" | "walk-failed";
}

export interface NavigateInterrupted extends NavigateBase {
  readonly kind: "interrupted";
  readonly stop: string;
  readonly choice?: StoryChoice;
}

export interface NavigateCarried extends NavigateBase {
  readonly kind: "carried";
  readonly from: Cell;
  readonly to: Cell;
  readonly how: "conveyor" | "fall";
  readonly stop: "repeat" | "total";
}

export interface NavigateMapChanged extends NavigateBase {
  readonly kind: "map-changed";
  readonly fromMapId: number;
  readonly fromCell: Cell | null;
  readonly byEntrance: boolean;
  /** True when the map change arrived in a story scene that navigate already settled. */
  readonly byStory?: boolean;
}

export interface NavigateBudgetExhausted extends NavigateBase {
  readonly kind: "budget-exhausted";
  readonly budget: "time" | "stalls" | "plans" | "turns";
}

export interface NavigateUnknown extends NavigateBase {
  readonly kind: "unknown";
  readonly reason: MoveUnknownReason | WalkUnknownReason;
}

export type NavigateResult =
  | NavigateArrived
  | NavigateBlocked
  | NavigateInterrupted
  | NavigateCarried
  | NavigateMapChanged
  | NavigateBudgetExhausted
  | NavigateUnknown;

interface Limits {
  readonly maxPlans: number;
  readonly maxTurns: number;
  readonly timeLimitMs: number;
  readonly worldTimeLimitMs: number;
  readonly stallLimit: number;
  readonly carryRepeatLimit: number;
  readonly carryTotalLimit: number;
  readonly storyInterruptLimit: number;
  readonly storyMapLimit: number;
  readonly eventTryCount: number;
  readonly eventTryWaitMs: number;
  readonly npcWaitCount: number;
  readonly npcWaitMs: number;
}

function positive(value: number | undefined, fallback: number): number {
  if (value === undefined || !Number.isFinite(value)) return fallback;
  return Math.max(1, Math.trunc(value));
}

function nonNegative(value: number | undefined, fallback: number): number {
  if (value === undefined || !Number.isFinite(value)) return fallback;
  return Math.max(0, Math.trunc(value));
}

function limitsOf(budget: MoveBudget | undefined): Limits {
  return {
    maxPlans: positive(budget?.maxPlans, NAVIGATE_MAX_PLANS),
    maxTurns: positive(budget?.maxTurns, NAVIGATE_MAX_TURNS),
    timeLimitMs: positive(budget?.timeLimitMs, NAVIGATE_TIME_MS),
    worldTimeLimitMs: positive(budget?.worldTimeLimitMs, NAVIGATE_WORLD_TIME_MS),
    stallLimit: positive(budget?.stallLimit, NAVIGATE_STALL_LIMIT),
    carryRepeatLimit: positive(budget?.carryRepeatLimit, CARRY_REPEAT_LIMIT),
    carryTotalLimit: positive(budget?.carryTotalLimit, CARRY_TOTAL_LIMIT),
    storyInterruptLimit: positive(budget?.storyInterruptLimit, STORY_INTERRUPT_LIMIT),
    storyMapLimit: nonNegative(budget?.storyMapLimit, STORY_MAP_REDIRECT_LIMIT),
    eventTryCount: positive(budget?.eventTryCount, EVENT_TRY_COUNT),
    eventTryWaitMs: nonNegative(budget?.eventTryWaitMs, EVENT_TRY_WAIT_MS),
    npcWaitCount: positive(budget?.npcWaitCount, NPC_WAIT_LIMIT),
    npcWaitMs: nonNegative(budget?.npcWaitMs, NPC_WAIT_MS),
  };
}

function sameCell(left: Cell | null, right: Cell | null): boolean {
  return left !== null && right !== null && left[0] === right[0] && left[1] === right[1];
}

function cellText(cell: Cell | null): string {
  return cell === null ? "读不到格子" : `(${cell[0]}, ${cell[1]})`;
}

function manhattan(left: Cell, right: Cell): number {
  return Math.abs(left[0] - right[0]) + Math.abs(left[1] - right[1]);
}

function humanMs(ms: number): string {
  return ms < 1_000 ? `${ms} 毫秒` : `${Math.round(ms / 100) / 10} 秒`;
}

function targetOf(
  plan: { readonly events: ReadonlySet<string>; readonly entrances: ReadonlySet<string> },
  next: Cell | null,
): "floor" | "event" | "entrance" {
  if (next === null) return "floor";
  const key = cellKey(next[0], next[1]);
  if (plan.entrances.has(key)) return "entrance";
  if (plan.events.has(key)) return "event";
  return "floor";
}

/**
 * 11-12 (task 170): read the live entity on a blocked cell. As in the old executor, try the
 * NPC-only query first and fall back to `All` for a bridge that does not know the narrower kind.
 * A reply that cannot be read is not evidence of an NPC.
 */
async function entityAt(
  io: GameIO,
  cell: Cell,
): Promise<{ readonly name: string; readonly kind: string } | null> {
  const client = createGameClient(io);
  for (const kind of ["Npc", "All"]) {
    try {
      const entities: readonly GameEntity[] = (await client.entities(kind, 200)).entities;
      for (const entity of entities) {
        if (entity.active === false) continue;
        if (entity.cell === null) continue;
        if (entity.cell[0] !== cell[0] || entity.cell[1] !== cell[1]) continue;
        const name = entity.name ?? "";
        if (name === "") continue;
        return { name, kind: entity.kind ?? entity.class ?? "" };
      }
    } catch {
      // An older bridge may not know this entity kind; try the next one.
    }
  }
  return null;
}

/** Characters move away; walls, chests and counters do not. */
function isCharacterKind(kind: string): boolean {
  return /npc|person|people/iu.test(kind);
}

/**
 * 10-27: standing on the goal does not mean staying on the map; an entrance swaps it a
 * moment later. Watch briefly and report the real change as an arrival at the entrance.
 */
async function enteredAfterArriving(
  io: GameIO,
  startMap: number,
): Promise<{ readonly entered: boolean; readonly position: Position | null }> {
  const client = createGameClient(io);
  const deadline = io.now() + 1_500;
  let position: Position | null = null;
  while (io.now() < deadline) {
    await io.sleep(250);
    position = await client.pos();
    if (position.map !== null && position.map !== startMap) {
      await client.wait(30_000, 40_000);
      return { entered: true, position: await client.pos() };
    }
  }
  return { entered: false, position };
}

/** Whether `pos` reports a playable field map with no dialog, battle or transition running. */
export function isFreePosition(
  position: Position | null,
): position is Position & { readonly map: number } {
  return (
    position !== null &&
    position.map !== null &&
    position.map > 0 &&
    position.state === "Player" &&
    !position.dialog &&
    !position.battle
  );
}

/** Whether `pos` is still inside a map transition / load (excluding Title, dialog and battle). */
export function isLoadingPosition(position: Position | null): boolean {
  if (position === null) return true;
  if (position.dialog || position.battle) return false;
  if (position.state === "Title" || position.state === "GotoTitle") return false;
  if (position.map === null || position.map <= 0) return true;
  return (
    position.state === null || position.state === "ChangeMap" || position.state === "FieldReady"
  );
}

/** Poll `pos` until a map transition / load ends or `waitMs` runs out. */
export async function waitLoadingPosition(
  io: GameIO,
  initial: Position | null,
  waitMs = MAP_STORY_LOADING_WAIT_MS,
  pollMs = MAP_STORY_LOADING_POLL_MS,
): Promise<{
  readonly ok: boolean;
  readonly position: Position | null;
  readonly elapsedMs: number;
}> {
  const client = createGameClient(io);
  const began = io.now();
  const deadline = began + Math.max(0, waitMs);
  const stepMs = Math.max(1, Math.trunc(pollMs));
  let position = initial;
  while (isLoadingPosition(position)) {
    if (io.now() >= deadline) {
      return { ok: false, position, elapsedMs: Math.max(0, io.now() - began) };
    }
    await io.sleep(Math.min(stepMs, Math.max(1, deadline - io.now())));
    position = await client.pos();
  }
  return { ok: true, position, elapsedMs: Math.max(0, io.now() - began) };
}

export interface SettleMapStoryOptions {
  readonly fight: () => Promise<BattleStepResult>;
  readonly story: () => Promise<StoryOutcome>;
  readonly loadingWaitMs?: number;
  readonly loadingPollMs?: number;
  readonly maxSteps?: number;
  readonly onBattle?: (cell: Cell | null, detail: string) => void;
  readonly onStory?: (cell: Cell | null, stop: string) => void;
}

export type SettleMapStoryOutcome =
  | {
      readonly kind: "free";
      readonly position: Position & { readonly map: number };
      readonly storyPausedMs: number;
      readonly fightPausedMs: number;
    }
  | {
      readonly kind: "battle-failed";
      readonly position: Position | null;
      readonly detail: string;
      readonly storyPausedMs: number;
      readonly fightPausedMs: number;
    }
  | {
      readonly kind: "interrupted";
      readonly position: Position | null;
      readonly stop: string;
      readonly detail: string;
      readonly choice?: StoryChoice;
      readonly storyPausedMs: number;
      readonly fightPausedMs: number;
    };

/**
 * 11-24 live (task 99): settle loading, story dialogs and scripted battles after a mid-walk
 * cutscene moves the party to an event map (e.g. map 578). Choices are handed back without
 * answering; all loading/story/battle durations are returned separately so callers exclude them
 * from walking budgets.
 */
export async function settleMapStory(
  io: GameIO,
  initial: Position | null,
  options: SettleMapStoryOptions,
): Promise<SettleMapStoryOutcome> {
  const client = createGameClient(io);
  const loadingWaitMs = options.loadingWaitMs ?? MAP_STORY_LOADING_WAIT_MS;
  const loadingPollMs = options.loadingPollMs ?? MAP_STORY_LOADING_POLL_MS;
  const maxSteps = Math.max(1, Math.trunc(options.maxSteps ?? MAP_STORY_MAX_STEPS));
  let storyPausedMs = 0;
  let fightPausedMs = 0;

  const runStory = async (): Promise<StoryOutcome> => {
    const began = io.now();
    try {
      return await options.story();
    } finally {
      storyPausedMs += Math.max(0, io.now() - began);
    }
  };
  const runFight = async (): Promise<BattleStepResult> => {
    const began = io.now();
    try {
      return await options.fight();
    } finally {
      fightPausedMs += Math.max(0, io.now() - began);
    }
  };

  let current: Position | null = initial ?? (await client.pos());
  for (let step = 0; step < maxSteps; step += 1) {
    if (isLoadingPosition(current)) {
      const loaded = await waitLoadingPosition(io, current, loadingWaitMs, loadingPollMs);
      storyPausedMs += loaded.elapsedMs;
      current = loaded.position;
      if (!loaded.ok || current === null) {
        const mapLabel = current?.map == null ? "未知" : String(current.map);
        return {
          kind: "interrupted",
          position: current,
          stop: "loading",
          detail: `换到地图 ${mapLabel} 后画面载入超过 ${Math.round(loadingWaitMs / 1000)} 秒还没结束`,
          storyPausedMs,
          fightPausedMs,
        };
      }
    }
    if (isFreePosition(current)) {
      return { kind: "free", position: current, storyPausedMs, fightPausedMs };
    }
    if (current.battle || current.state === "Battle") {
      options.onBattle?.(current.cell, "事件地图进入战斗");
      const fought = await runFight();
      if (!fought.ok) {
        return {
          kind: "battle-failed",
          position: current,
          detail: fought.detail,
          storyPausedMs,
          fightPausedMs,
        };
      }
      current = await client.pos();
      if (current.battle || current.state === "Battle") {
        return {
          kind: "battle-failed",
          position: current,
          detail: "战斗结束以后还停在战斗画面",
          storyPausedMs,
          fightPausedMs,
        };
      }
      continue;
    }
    const story = await runStory();
    options.onStory?.(current.cell, story.stop);
    if (story.stop === "free") {
      current = await client.pos();
      if (isFreePosition(current)) {
        return { kind: "free", position: current, storyPausedMs, fightPausedMs };
      }
      continue;
    }
    if (story.stop === "battle") {
      options.onBattle?.(current.cell, "剧情进入战斗");
      const fought = await runFight();
      if (!fought.ok) {
        return {
          kind: "battle-failed",
          position: current,
          detail: fought.detail,
          storyPausedMs,
          fightPausedMs,
        };
      }
      current = await client.pos();
      if (current.battle || current.state === "Battle") {
        return {
          kind: "battle-failed",
          position: current,
          detail: "战斗结束以后还停在战斗画面",
          storyPausedMs,
          fightPausedMs,
        };
      }
      continue;
    }
    if (story.stop === "choice") {
      return {
        kind: "interrupted",
        position: current,
        stop: "choice",
        choice: story.choice,
        detail: `停在地图 ${current.map ?? "未知"} ${cellText(current.cell)}:剧情出现选项,由上层回答`,
        storyPausedMs,
        fightPausedMs,
      };
    }
    return {
      kind: "interrupted",
      position: current,
      stop: story.stop,
      detail:
        `停在地图 ${current.map ?? "未知"} ${cellText(current.cell)}:剧情停在 ${story.stop}` +
        ("detail" in story ? `(${story.detail})` : ""),
      storyPausedMs,
      fightPausedMs,
    };
  }
  return {
    kind: "interrupted",
    position: current,
    stop: "stuck",
    detail: `换到地图 ${current.map ?? "未知"} 后场面在 ${maxSteps} 步内没有稳定下来`,
    storyPausedMs,
    fightPausedMs,
  };
}

/**
 * Walk to goal, replanning after blocks, carries, fights and story stops. The result is a
 * discriminated union; Chinese text in `detail` is for display only. A goal that could not be
 * read is `unknown`, never `unreachable` (§7 item 8).
 */
export async function navigate(
  io: GameIO,
  goal: Cell,
  options: NavigateOptions,
): Promise<NavigateResult> {
  return await navigateInternal(io, goal, options, 0, true);
}

async function navigateInternal(
  io: GameIO,
  goal: Cell,
  options: NavigateOptions,
  depth: number,
  allowCounter: boolean,
): Promise<NavigateResult> {
  const client = createGameClient(io);
  const session = options.session ?? createMoveSession();
  const limits = limitsOf(options.budget);
  const say = options.say ?? (() => undefined);
  const startedAt = io.now();
  const events: NavigateEvent[] = [];
  const start = await readPosition(io);
  if (start.kind === "unknown") {
    return {
      kind: "unknown",
      goal,
      mapId: start.position?.map ?? null,
      cell: start.position?.cell ?? null,
      reason: start.reason,
      detail: start.reason.detail,
      tally: tallyOf(0, 0, io.now() - startedAt, 0, 0),
      events,
    };
  }
  const startMap = start.position.map;
  const startCell = start.position.cell;
  if (startMap === null || startCell === null) {
    return {
      kind: "unknown",
      goal,
      mapId: startMap,
      cell: startCell,
      reason: { kind: "position-unreadable", detail: "起点没有地图号或格子" },
      detail: "起点没有地图号或格子",
      tally: tallyOf(0, 0, io.now() - startedAt, 0, 0),
      events,
    };
  }

  let plans = 0;
  let turns = 0;
  let stall = 0;
  let bestDistance = Number.POSITIVE_INFINITY;
  let bestCell: Cell | null = null;
  let freePlan = false;
  let storyStops = 0;
  let storyMapStops = 0;
  let carryTotal = 0;
  let onWorld = false;
  let timeLimit: number | null = null;
  let lastKnown: Cell = startCell;
  const carrySeen = new Map<string, number>();
  const triedCounters = new Set<string>();
  const eventRefusals = new Map<string, number>();
  let lastPlannedRoute: readonly Cell[] = [];
  const walkAttempts: WalkAttemptLog[] = [];
  let npcWaitKey = "";
  let npcWaits = 0;

  // 11-24 live: in the pirate cave three or four encounters fit into one 120-second walk, and
  // the walk gave up two cells from the exit. Battle time is not walking time.
  let fightPausedMs = 0;
  // 11-24 live (task 98): a step event on map 189 wrapped a 16.7-second fight and a long cutscene
  // into a 140.6-second walk, so the walk hit the 120-second budget although it took 6 seconds.
  // Story time, including the remainder paged after a scripted battle, is not walking time either.
  let storyPausedMs = 0;
  const rawFight = async (): Promise<BattleStepResult> => {
    if (options.fight !== undefined) return await options.fight(io, options.battle ?? {});
    const detail = await regular(io, options.battle ?? {}, say, options.saveSlot ?? 20, {
      flee: options.flee === true,
    });
    return { ok: true, detail };
  };
  const rawStory = async (): Promise<StoryOutcome> => {
    return await (options.story ?? advanceStory)(io);
  };
  const fight = async (): Promise<BattleStepResult> => {
    const began = io.now();
    try {
      return await rawFight();
    } finally {
      fightPausedMs += Math.max(0, io.now() - began);
    }
  };
  // Every story page goes through this one call, including the recursive resume after a battle.
  const pageStory = async (): Promise<StoryOutcome> => {
    const began = io.now();
    try {
      return await rawStory();
    } finally {
      storyPausedMs += Math.max(0, io.now() - began);
    }
  };

  const resultBase = (detail: string, mapId: number | null, cell: Cell | null): NavigateBase => ({
    goal,
    mapId,
    cell,
    detail,
    tally: tallyOf(
      plans,
      turns,
      Math.max(0, io.now() - startedAt),
      carryTotal,
      storyStops,
      fightPausedMs,
      storyPausedMs,
      storyMapStops,
    ),
    events: [...events],
  });

  const arrived = async (
    mapId: number,
    cell: Cell,
    detail: string,
    watch: boolean,
    alreadyEntered = false,
  ): Promise<NavigateArrived> => {
    let entered = alreadyEntered;
    let finalMap = mapId;
    let finalCell = cell;
    if (watch && !alreadyEntered) {
      const settled = await enteredAfterArriving(io, startMap);
      if (settled.entered) {
        entered = true;
        finalMap = settled.position?.map ?? mapId;
        finalCell = settled.position?.cell ?? cell;
      }
    }
    return {
      ...resultBase(detail, finalMap, finalCell),
      kind: "arrived",
      mapId: finalMap,
      cell: finalCell,
      enteredMap: entered,
    };
  };

  const recordWalkFailure = (reason: string, detail: string, mapId: number | null): string => {
    const trace = buildWalkFailedEvent(mapId, goal, reason, lastPlannedRoute, walkAttempts);
    events.push(trace);
    say(`  ${trace.detail}`);
    if (depth === 0) options.onWalkFailed?.(trace);
    return lastPlannedRoute.length > 0 || walkAttempts.length > 0
      ? `${detail}；${trace.detail}`
      : detail;
  };

  const blocked = (
    detail: string,
    reason: NavigateBlocked["reason"],
    next: Cell | null = null,
  ): NavigateBlocked => {
    const fullDetail = recordWalkFailure(reason, detail, startMap);
    return {
      ...resultBase(fullDetail, startMap, lastKnown),
      kind: "blocked",
      next,
      reason,
    };
  };

  const mapChanged = (
    fromCell: Cell | null,
    byEntrance: boolean,
    position: Position | null,
    detail: string,
    byStory = false,
  ): NavigateMapChanged => {
    const toMap = position?.map ?? null;
    events.push({ kind: "map-changed", fromMapId: startMap, toMapId: toMap });
    return {
      ...resultBase(detail, toMap, position?.cell ?? lastKnown),
      kind: "map-changed",
      fromMapId: startMap,
      fromCell,
      byEntrance,
      ...(byStory ? { byStory: true } : {}),
    };
  };

  /**
   * 11-24 live (task 99): a mid-walk cutscene can pull the party onto an event map (e.g. map 578)
   * with an open dialog or loading screen. Settle it first (excluding story/battle time from the
   * walk budget), then replan if back on `startMap` or report `map-changed` if left elsewhere.
   */
  const handleMidWalkMapChange = async (
    fromCell: Cell | null,
    byEntrance: boolean,
    initialPosition: Position | null,
    detail: string,
  ): Promise<"continue" | NavigateResult> => {
    let pos = initialPosition ?? (await client.pos());
    if (isFreePosition(pos)) {
      if (pos.map === startMap) {
        if (pos.cell !== null) lastKnown = pos.cell;
        return "continue";
      }
      return mapChanged(fromCell, byEntrance, pos, detail);
    }
    if (isLoadingPosition(pos)) {
      const loaded = await waitLoadingPosition(io, pos);
      storyPausedMs += loaded.elapsedMs;
      if (!loaded.ok || loaded.position === null) {
        const mapLabel = loaded.position?.map == null ? "未知" : String(loaded.position.map);
        return {
          ...resultBase(
            `换到地图 ${mapLabel} 后画面载入超过 ${Math.round(MAP_STORY_LOADING_WAIT_MS / 1000)} 秒还没结束`,
            loaded.position?.map ?? pos.map,
            loaded.position?.cell ?? lastKnown,
          ),
          kind: "interrupted",
          stop: "loading",
        };
      }
      pos = loaded.position;
      if (isFreePosition(pos) && pos.map !== startMap) {
        return mapChanged(fromCell, byEntrance, pos, detail);
      }
    }
    if (storyMapStops >= limits.storyMapLimit) {
      const mapLabel = pos.map == null ? "未知" : String(pos.map);
      const limitDetail =
        limits.storyMapLimit === 0
          ? `停在地图 ${mapLabel} ${cellText(pos.cell)}:走路途中被剧情换图次数已到上限`
          : `停在地图 ${mapLabel} ${cellText(pos.cell)}:这次移动里走路途中被剧情换图已经处理了 ${storyMapStops} 次,到上限(${limits.storyMapLimit} 次)了`;
      return {
        ...resultBase(limitDetail, pos.map, pos.cell ?? lastKnown),
        kind: "interrupted",
        stop: "story-map-limit",
      };
    }
    storyMapStops += 1;
    if (isFreePosition(pos) && pos.map === startMap) {
      if (pos.cell !== null) lastKnown = pos.cell;
      stall = 0;
      bestDistance = Number.POSITIVE_INFINITY;
      bestCell = null;
      events.push({ kind: "replan", reason: "换图载入后回到原地图,重新规划" });
      freePlan = true;
      return "continue";
    }
    say(
      `  走路途中被剧情换到地图 ${pos.map ?? "未知"},先翻剧情(第 ${storyMapStops}/${limits.storyMapLimit} 次)`,
    );
    const settled = await settleMapStory(io, pos, {
      fight: rawFight,
      story: rawStory,
      onBattle: (cell, battleDetail) => {
        events.push({ kind: "battle", cell, detail: battleDetail });
      },
      onStory: (cell, stop) => {
        events.push({ kind: "story", cell, stop });
      },
    });
    storyPausedMs += settled.storyPausedMs;
    fightPausedMs += settled.fightPausedMs;
    if (settled.kind === "battle-failed") {
      return blocked(settled.detail, "battle-failed");
    }
    if (settled.kind === "interrupted") {
      return {
        ...resultBase(
          settled.detail,
          settled.position?.map ?? pos.map,
          settled.position?.cell ?? lastKnown,
        ),
        kind: "interrupted",
        stop: settled.stop,
        ...(settled.choice === undefined ? {} : { choice: settled.choice }),
      };
    }
    const after = settled.position;
    if (after.map === startMap) {
      if (after.cell !== null) lastKnown = after.cell;
      stall = 0;
      bestDistance = Number.POSITIVE_INFINITY;
      bestCell = null;
      events.push({ kind: "replan", reason: "事件地图剧情结束,回到原地图重新规划" });
      freePlan = true;
      return "continue";
    }
    return mapChanged(
      fromCell,
      byEntrance,
      after,
      `被剧情换到地图 ${after.map},剧情结束后仍在这张图`,
      true,
    );
  };

  /**
   * Page a story that stopped the walk, then let the loop replan from where it left. 11-11:
   * a story already playing while the planned route is temporarily unreachable must be handled
   * before the walk is called blocked. A visible choice is handed back, never answered here.
   */
  const resumeStory = async (at: Cell, count = true): Promise<"continue" | NavigateResult> => {
    if (count && storyStops >= limits.storyInterruptLimit) {
      return {
        ...resultBase(
          `停在 ${cellText(at)}:这次移动里剧情已经打断了 ${storyStops} 次,到上限了`,
          startMap,
          at,
        ),
        kind: "interrupted",
        stop: "story-limit",
      };
    }
    if (count) {
      storyStops += 1;
      say(
        `  在 ${cellText(at)} 剧情打断走路,先翻剧情(第 ${storyStops}/${limits.storyInterruptLimit} 次)`,
      );
    }
    const story = await pageStory();
    events.push({ kind: "story", cell: at, stop: story.stop });
    if (story.stop === "free") {
      events.push({ kind: "replan", reason: "剧情翻完,从当前位置重新规划" });
      freePlan = true;
      return "continue";
    }
    if (story.stop === "battle") {
      events.push({ kind: "battle", cell: at, detail: "剧情进入战斗" });
      const fought = await fight();
      if (!fought.ok) return blocked(fought.detail, "battle-failed");
      let after: Position | null = await client.pos();
      if (after.battle || after.state === "Battle") {
        return blocked("战斗结束以后还停在战斗画面", "battle-failed");
      }
      if (isLoadingPosition(after)) {
        const loaded = await waitLoadingPosition(io, after);
        storyPausedMs += loaded.elapsedMs;
        after = loaded.position;
      }
      if (after !== null && after.map !== null && after.map !== startMap && isFreePosition(after)) {
        return mapChanged(lastKnown, false, after, `剧情战斗后到了地图 ${after.map}`, true);
      }
      if (after?.map === startMap && after.cell !== null) lastKnown = after.cell;
      // A scripted battle resumes the paused script after the win; page that remainder before
      // walking again, or the same step event fires a second time from the battle position.
      // This is still the same interruption, so it does not spend another story-stop slot.
      return await resumeStory(after?.cell ?? at, false);
    }
    if (story.stop === "choice") {
      return {
        ...resultBase(`停在 ${cellText(at)}:剧情出现选项,由上层回答`, startMap, at),
        kind: "interrupted",
        stop: "choice",
        choice: story.choice,
      };
    }
    return {
      ...resultBase(
        `停在 ${cellText(at)}:剧情停在 ${story.stop}` +
          ("detail" in story ? `(${story.detail})` : ""),
        startMap,
        at,
      ),
      kind: "interrupted",
      stop: story.stop,
    };
  };

  const tryOpenBlockedDoor = async (
    hereCell: Cell,
    closestCell: Cell | null,
  ): Promise<"opened" | "none" | NavigateResult> => {
    const walkTo = async (spot: Cell): Promise<boolean> => {
      const inner = await navigateInternal(io, spot, options, depth + 1, false);
      if (inner.kind === "arrived") {
        lastKnown = inner.cell;
        return true;
      }
      return false;
    };
    const npcDoor = await openNpcDoorBlock(io, {
      data: options.data,
      session,
      mapId: startMap,
      goal,
      here: hereCell,
      closest: closestCell,
      tried: triedCounters,
      walkTo,
      story: pageStory,
      say,
    });
    if (npcDoor.kind === "opened") {
      events.push(npcDoor.event);
      events.push({ kind: "replan", reason: "已通过开门 NPC 对话开门,重新规划" });
      return "opened";
    }
    if (npcDoor.kind === "interrupted") {
      return {
        ...resultBase(npcDoor.detail, startMap, lastKnown),
        kind: "interrupted",
        stop: npcDoor.stop,
        ...(npcDoor.choice === undefined ? {} : { choice: npcDoor.choice }),
      };
    }
    const counter = await openCounterBlock(io, {
      data: options.data,
      session,
      mapId: startMap,
      goal,
      here: hereCell,
      tried: triedCounters,
      walkTo,
      say,
    });
    if (counter !== null) {
      events.push({ kind: "replan", reason: "柜台按开了,重新规划" });
      return "opened";
    }
    return "none";
  };

  for (;;) {
    const elapsed = io.now() - startedAt - fightPausedMs - storyPausedMs;
    if (timeLimit !== null && elapsed >= timeLimit) {
      const detail = recordWalkFailure(
        "budget:time",
        `走了 ${humanMs(elapsed)}（不含战斗 ${humanMs(fightPausedMs)}、剧情 ${humanMs(storyPausedMs)}），` +
          `超过${onWorld ? "世界地图" : "这张地图"}的 ${humanMs(timeLimit)}上限,停下`,
        startMap,
      );
      return {
        ...resultBase(detail, startMap, lastKnown),
        kind: "budget-exhausted",
        budget: "time",
      };
    }
    if (stall >= limits.stallLimit) {
      const detail = recordWalkFailure(
        "budget:stalls",
        `连续 ${limits.stallLimit} 次重新规划,离目标的距离都没有比之前最好的一次更近,停下` +
          (bestCell === null ? "" : `(最近到过 ${cellText(bestCell)})`),
        startMap,
      );
      return {
        ...resultBase(detail, startMap, lastKnown),
        kind: "budget-exhausted",
        budget: "stalls",
      };
    }
    if (turns >= limits.maxTurns) {
      const detail = recordWalkFailure(
        "budget:turns",
        `循环了 ${turns} 次还没到 ${cellText(goal)},停下`,
        startMap,
      );
      return {
        ...resultBase(detail, startMap, lastKnown),
        kind: "budget-exhausted",
        budget: "turns",
      };
    }
    if (!freePlan && plans >= limits.maxPlans) {
      const detail = recordWalkFailure(
        "budget:plans",
        `重新规划了 ${plans} 次还没到 ${cellText(goal)},停下` +
          (bestCell === null ? "" : `(最近到过 ${cellText(bestCell)})`),
        startMap,
      );
      return {
        ...resultBase(detail, startMap, lastKnown),
        kind: "budget-exhausted",
        budget: "plans",
      };
    }
    turns += 1;
    if (freePlan) {
      freePlan = false;
    } else {
      plans += 1;
    }

    const position = await client.pos();
    if (
      (position.map !== null && position.map !== startMap) ||
      position.state === "ChangeMap" ||
      position.state === "FieldReady"
    ) {
      if (position.map !== null && position.map !== startMap && sameCell(lastKnown, goal)) {
        return await arrived(
          position.map,
          position.cell ?? lastKnown,
          `进入了地图 ${position.map},目标 ${cellText(goal)} 本身是入口`,
          false,
          true,
        );
      }
      const handled = await handleMidWalkMapChange(
        lastKnown,
        false,
        position,
        `原目标在地图 ${startMap} ${cellText(goal)},中途被带到地图 ${position.map ?? "未知"} ${cellText(position.cell)}`,
      );
      if (handled !== "continue") return handled;
      continue;
    }
    if (position.cell !== null) lastKnown = position.cell;
    if (position.state === "Gimmick" && position.map !== null) {
      session.movingGimmicks.add(position.map);
    }

    const plan = await planCell(io, goal, {
      data: options.data,
      ...(options.mode === undefined ? {} : { mode: options.mode }),
      ...(options.worldRadius === undefined ? {} : { worldRadius: options.worldRadius }),
      ...(options.maxWorldWindows === undefined
        ? {}
        : { maxWorldWindows: options.maxWorldWindows }),
      session,
    });
    if (plan.kind === "unknown") {
      const detail = recordWalkFailure(
        `unknown:${plan.reason.kind}`,
        unknownText(plan.reason),
        plan.mapId,
      );
      return {
        ...resultBase(detail, plan.mapId, lastKnown),
        kind: "unknown",
        reason: plan.reason,
      };
    }
    if (plan.mapId !== null && plan.mapId !== startMap) {
      const current = await client.pos();
      const handled = await handleMidWalkMapChange(
        lastKnown,
        false,
        current.map === plan.mapId ? current : { ...position, map: plan.mapId },
        `规划时已经到了地图 ${plan.mapId},原目标是 ${cellText(goal)}`,
      );
      if (handled !== "continue") return handled;
      continue;
    }
    onWorld = plan.world;
    timeLimit ??= onWorld ? limits.worldTimeLimitMs : limits.timeLimitMs;
    if (plan.kind === "unreachable") {
      // 11-11: the route can look unreachable while a story is already playing. Page it first;
      // walking away from a playing scene or reporting no side would be wrong.
      if (position.state === "Event" || position.dialog) {
        const story = await resumeStory(lastKnown);
        if (story !== "continue") return story;
        continue;
      }
      if (allowCounter && depth === 0) {
        const doorOutcome = await tryOpenBlockedDoor(lastKnown, plan.reason.closest);
        if (doorOutcome === "opened") {
          freePlan = true;
          continue;
        }
        if (doorOutcome !== "none") return doorOutcome;
      }
      return unreachableResult(plan, startMap, lastKnown, (detail, mapId, cell) =>
        resultBase(recordWalkFailure("no-path", detail, mapId), mapId, cell),
      );
    }

    const path = plan.path;
    lastPlannedRoute = plan.cells;
    if (path.length === 0) {
      return blocked(`在 ${cellText(lastKnown)} 没有可走的格子`, "no-path");
    }
    const here: Cell = path[0]?.cell ?? lastKnown;
    lastKnown = here;
    const end = path[path.length - 1]?.cell ?? here;
    const steps = Math.max(0, path.length - 1);
    const distance = sameCell(end, goal) ? steps : steps + manhattan(end, goal);
    if (distance < bestDistance) {
      bestDistance = distance;
      bestCell = here;
      stall = 0;
    } else {
      stall += 1;
    }

    if (sameCell(here, goal)) {
      return await arrived(startMap, here, `到达 ${cellText(goal)}`, true);
    }

    const jump = jumpOnPath(path, plan.jumps);
    let walkSteps: readonly MoveStep[] = path;
    if (jump !== null && jump.index === 0) {
      const outcome = await takeJump(io, jump.jump);
      if (outcome.kind === "failed") {
        return blocked(outcome.detail, "walk-failed");
      }
      events.push({ kind: "jumped", from: outcome.from, to: outcome.cell });
      lastKnown = outcome.cell;
      freePlan = true;
      continue;
    }
    if (jump !== null) walkSteps = path.slice(0, jump.index + 1);
    if (walkSteps.length < 2) {
      if (allowCounter && depth === 0) {
        const doorOutcome = await tryOpenBlockedDoor(here, here);
        if (doorOutcome === "opened") {
          freePlan = true;
          continue;
        }
        if (doorOutcome !== "none") return doorOutcome;
      }
      return blocked(
        `在 ${cellText(here)} 走不过去,这里已是离 ${cellText(goal)} 最近的地方`,
        "no-path",
      );
    }

    const walkTarget = walkSteps[walkSteps.length - 1]?.cell ?? null;
    say(`  ${cellText(here)} → ${cellText(walkTarget)}:${walkSteps.length - 1} 格`);
    const walk = await walkPath(io, walkSteps, {
      session,
      from: { mapId: startMap, cell: here },
      goal,
      label: options.label ?? "",
      ...options.walk,
    });
    walkAttempts.push({
      target: walkTarget,
      replyCell: walk.cell,
      replyMap: walk.mapId,
      kind: walk.kind,
      ...(walk.kind === "blocked" ? { next: walk.next } : {}),
      ...(walk.kind === "stopped" ? { reason: walk.reason } : {}),
    });
    if (walk.cell !== null) lastKnown = walk.cell;

    switch (walk.kind) {
      case "arrived": {
        if (walk.goalReached === true || sameCell(walk.cell, goal)) {
          return await arrived(startMap, walk.cell, walk.detail, !walk.goalReached);
        }
        events.push({ kind: "replan", reason: "命令停在半路" });
        break;
      }
      case "blocked": {
        // 11-10, Fire-Powered Ship 265: a refused step onto an event or entrance is timing,
        // not a wall. It is tried again after a short wait and never cut as a permanent edge.
        const target = targetOf(plan, walk.next);
        // 11-12 (task 170): a one-cell corridor west of the pirate hideout was blocked by an NPC
        // and the old executor treated it as a wall. Wait for the character to walk away and
        // retry the same edge; only after the waits run out is it recorded as a temporary cut.
        if (walk.cell !== null && walk.next !== null) {
          const blocker = await entityAt(io, walk.next);
          if (blocker !== null && isCharacterKind(blocker.kind)) {
            const blockedAt = walk.cell;
            const ahead = walk.next;
            const key = `${cellKey(blockedAt[0], blockedAt[1])}>${cellKey(ahead[0], ahead[1])}`;
            npcWaits = npcWaitKey === key ? npcWaits + 1 : 1;
            npcWaitKey = key;
            if (npcWaits <= limits.npcWaitCount) {
              const detail = `等 NPC 走开(第 ${npcWaits}/${limits.npcWaitCount} 次)`;
              say(
                `  在 ${cellText(blockedAt)} 被 ${blocker.name} 挡在 ${cellText(ahead)} 前面,` +
                  detail,
              );
              events.push({
                kind: "npc-wait",
                cell: blockedAt,
                next: ahead,
                name: blocker.name,
                attempt: npcWaits,
                limit: limits.npcWaitCount,
                detail,
              });
              await io.sleep(limits.npcWaitMs);
              // Waiting is not a failed plan; retry the same route from the current position.
              freePlan = true;
              break;
            }
          }
        }
        let cutTarget: "floor" | "event" | "entrance" = target;
        if (walk.cell !== null && walk.next !== null) {
          if (target !== "floor") {
            const key = `${cellKey(walk.cell[0], walk.cell[1])}>${cellKey(walk.next[0], walk.next[1])}`;
            const tries = (eventRefusals.get(key) ?? 0) + 1;
            eventRefusals.set(key, tries);
            if (tries >= limits.eventTryCount) {
              // 11-24 (task 101): honor `eventTryCount` (task 83) so a blocked event/entrance
              // step is cut after repeated refusals instead of stalling forever on the same edge.
              cutTarget = "floor";
            }
          }
          const newCut = recordBlockedStep(session, {
            mapId: startMap,
            from: walk.cell,
            to: walk.next,
            layer: walk.layer,
            target: cutTarget,
          });
          // A novel obstacle opens a different route. Reset both `stall` and `bestDistance` so
          // a longer detour around the newly cut edge still tracks step progress (11-24).
          if (newCut) {
            stall = 0;
            bestDistance = Number.POSITIVE_INFINITY;
          }
        }
        say(
          `  在 ${cellText(walk.cell)} 被挡住` +
            (walk.next === null
              ? ""
              : cutTarget === "event"
                ? `(到 ${cellText(walk.next)} 是事件格,这次没进去,不记成走不过去)`
                : cutTarget === "entrance"
                  ? `(到 ${cellText(walk.next)} 是入口格,这次没进去,不记成走不过去)`
                  : `(到 ${cellText(walk.next)} 这一步走不过去)`),
        );
        if (cutTarget !== "floor") await io.sleep(limits.eventTryWaitMs);
        events.push({ kind: "replan", reason: walk.detail });
        break;
      }
      case "carried": {
        events.push({
          kind: "carried",
          from: walk.from,
          to: walk.to,
          how: walk.how,
        });
        const key = `${cellKey(walk.from[0], walk.from[1])}>${cellKey(walk.to[0], walk.to[1])}`;
        const count = (carrySeen.get(key) ?? 0) + 1;
        carrySeen.set(key, count);
        carryTotal += 1;
        if (count >= limits.carryRepeatLimit) {
          const detail = recordWalkFailure(
            "carried:repeat",
            `同一处 ${cellText(walk.from)} → ${cellText(walk.to)} 被带走了 ${count} 次,停下`,
            startMap,
          );
          return {
            ...resultBase(detail, startMap, walk.to),
            kind: "carried",
            from: walk.from,
            to: walk.to,
            how: walk.how,
            stop: "repeat",
          };
        }
        if (carryTotal >= limits.carryTotalLimit) {
          const detail = recordWalkFailure(
            "carried:total",
            `这次移动里已经被带走了 ${carryTotal} 次,到上限了,停下`,
            startMap,
          );
          return {
            ...resultBase(detail, startMap, walk.to),
            kind: "carried",
            from: walk.from,
            to: walk.to,
            how: walk.how,
            stop: "total",
          };
        }
        say(`  ${walk.detail},从这里接着走`);
        events.push({ kind: "replan", reason: "被带走,从落点重新规划" });
        freePlan = true;
        break;
      }
      case "map-changed": {
        if (sameCell(walk.from, goal)) {
          return await arrived(
            walk.mapId ?? startMap,
            walk.cell ?? goal,
            `目标 ${cellText(goal)} 本身是入口,真实换图就是到达`,
            false,
            true,
          );
        }
        const handled = await handleMidWalkMapChange(
          walk.from,
          targetOf(plan, walk.from) === "entrance",
          walk.position,
          walk.detail,
        );
        if (handled !== "continue") return handled;
        break;
      }
      case "battle": {
        // 11-23: a step event's script battle is reported by walkpath as an ordinary battle.
        // Fighting it here loses the paused script and the cutscene puppet's position; hand it
        // to the story layer, which resumes the script after the win.
        if (
          walk.triggerCell !== undefined &&
          walk.triggerCell !== null &&
          options.stepEventCells?.some((cell) => sameCell(cell, walk.triggerCell ?? null)) === true
        ) {
          events.push({ kind: "story", cell: walk.cell, stop: "battle" });
          const story = await resumeStory(walk.cell ?? lastKnown);
          if (story !== "continue") return story;
          break;
        }
        // 11-08: the walk stops on the frame a fight starts; fight it before continuing the
        // same route, and do not spend one of the caller's plans on it.
        events.push({ kind: "battle", cell: walk.cell, detail: walk.detail });
        say(`  途中遇敌,先打这一场`);
        const fought = await fight();
        if (!fought.ok) return blocked(fought.detail, "battle-failed");
        say(`  ${fought.detail}`);
        const after = await client.pos();
        if (after.battle || after.state === "Battle") {
          return blocked("战斗结束以后还停在战斗画面", "battle-failed");
        }
        if (
          (after.map !== null && after.map !== startMap) ||
          after.state === "ChangeMap" ||
          after.state === "FieldReady"
        ) {
          const handled = await handleMidWalkMapChange(
            lastKnown,
            false,
            after,
            `打完这场以后到了地图 ${after.map ?? "未知"},原目标是 ${cellText(goal)}`,
          );
          if (handled !== "continue") return handled;
          break;
        }
        if (after.cell !== null) lastKnown = after.cell;
        events.push({ kind: "replan", reason: "途中遇敌,打完继续" });
        freePlan = true;
        break;
      }
      case "interrupted": {
        // 11-24 live: stepping onto the destination itself is meant to open its dialog (the
        // map 192 restore spring). Page it as the arrival, not as an unexpected interruption.
        const expectedAtGoal =
          walk.triggerCell !== undefined &&
          walk.triggerCell !== null &&
          sameCell(walk.triggerCell, goal);
        const story = await resumeStory(walk.cell ?? lastKnown, !expectedAtGoal);
        if (story !== "continue") return story;
        // A step trigger on the goal itself may change the map before the party position is
        // read (sc_e_0006 opens the 577 cutscene on its trigger cell). Finishing the story is
        // the arrival: the plan asked for that event, not for staying on its old map.
        if (expectedAtGoal) {
          return {
            ...(await arrived(
              walk.mapId ?? startMap,
              walk.cell ?? goal,
              `目标 ${cellText(goal)} 触发剧情,现在在地图 ${walk.mapId ?? startMap}`,
              false,
              true,
            )),
            triggerCell: walk.triggerCell,
          };
        }
        break;
      }
      case "stopped": {
        if (walk.reason === "short-event" || walk.reason === "gimmick") {
          events.push({ kind: "replan", reason: walk.detail });
          freePlan = true;
          break;
        }
        if (walk.reason === "field-help") {
          const help = await dismissFieldHelp(io);
          if (help === "stuck") return blocked("操作提示关不掉", "walk-failed");
          events.push({ kind: "replan", reason: "关掉操作提示后继续" });
          freePlan = true;
          break;
        }
        if (walk.reason === "half-way" || walk.reason === "off-path") {
          events.push({ kind: "replan", reason: walk.detail });
          break;
        }
        return blocked(walk.detail, "walk-failed");
      }
      case "unknown": {
        const detail = recordWalkFailure(
          `unknown:${walk.reason.kind}`,
          unknownText(walk.reason),
          walk.mapId,
        );
        return {
          ...resultBase(detail, walk.mapId, walk.cell),
          kind: "unknown",
          reason: walk.reason,
        };
      }
    }
  }
}

function tallyOf(
  plans: number,
  turns: number,
  elapsedMs: number,
  carries: number,
  storyStops: number,
  fightPausedMs = 0,
  storyPausedMs = 0,
  storyMapStops = 0,
): NavigateTally {
  return {
    plans,
    turns,
    elapsedMs,
    carries,
    storyStops,
    fightPausedMs,
    storyPausedMs,
    storyMapStops,
  };
}

function unknownText(reason: MoveUnknownReason | WalkUnknownReason): string {
  switch (reason.kind) {
    case "position-unreadable":
      return `读不到位置:${reason.detail}`;
    case "cells-unreadable":
      return `读不到地形:${reason.detail}`;
    case "collision-unreadable":
      return `读不到碰撞:${reason.detail}`;
    case "entities-unreadable":
      return `读不到实体:${reason.detail}`;
    case "static-map-missing":
      return `没有地图 ${reason.mapId} 的静态数据:${reason.detail}`;
    case "map-mismatch":
      return `地图对不上:以为在 ${reason.expected},实际在 ${reason.actual ?? "读不到"}`;
    case "start-outside-grid":
      return `起点 ${cellText(reason.start)} 不在读到的网格里`;
    case "world-window-limit":
      return `读了 ${reason.windows} 个世界窗口还没读完地形`;
    case "incomplete-terrain":
      return `目标 ${cellText(reason.goal)} 的地形不完整${reason.detail === undefined ? "" : `:${reason.detail}`}`;
    case "walkpath-unreadable":
      return `走路回复读不懂:${reason.detail}`;
  }
}

function unreachableResult(
  plan: UnreachableMove,
  startMap: number,
  lastKnown: Cell | null,
  base: (detail: string, mapId: number | null, cell: Cell | null) => NavigateBase,
): NavigateBlocked {
  const closest = plan.reason.closest;
  return {
    ...base(
      `在 ${cellText(closest)} 走不过去,这里已是离 ${cellText(plan.goal)} 最近的地方`,
      startMap,
      lastKnown,
    ),
    kind: "blocked",
    next: null,
    reason: "no-path",
  };
}

function compactCell(cell: Cell | null): string {
  return cell === null ? "无" : `(${cell[0]},${cell[1]})`;
}

function formatRoutePreview(route: readonly Cell[]): string {
  if (route.length === 0) return "无";
  if (route.length <= 16) return route.map((cell) => compactCell(cell)).join("→");
  const head = route
    .slice(0, 8)
    .map((cell) => compactCell(cell))
    .join("→");
  const tail = route
    .slice(-4)
    .map((cell) => compactCell(cell))
    .join("→");
  return `${head}→…(${route.length - 12}格)…→${tail}`;
}

function formatAttempt(attempt: WalkAttemptLog, index: number): string {
  const extra =
    attempt.kind === "blocked" && attempt.next !== undefined && attempt.next !== null
      ? `→${compactCell(attempt.next)}`
      : attempt.reason !== undefined && attempt.reason !== ""
        ? `:${attempt.reason}`
        : "";
  return `#${index + 1} 目标${compactCell(attempt.target)}→回${compactCell(attempt.replyCell)}[${attempt.kind}${extra}]`;
}

function formatWalkAttempts(attempts: readonly WalkAttemptLog[]): string {
  if (attempts.length === 0) return "无";
  if (attempts.length <= 10) {
    return attempts.map((attempt, index) => formatAttempt(attempt, index)).join("，");
  }
  const head = attempts.slice(0, 4).map((attempt, index) => formatAttempt(attempt, index));
  const tail = attempts
    .slice(-4)
    .map((attempt, offset) => formatAttempt(attempt, attempts.length - 4 + offset));
  return `${head.join("，")}，…(${attempts.length - 8}次)…，${tail.join("，")}`;
}

function buildWalkFailedEvent(
  mapId: number | null,
  goal: Cell,
  reason: string,
  lastRoute: readonly Cell[],
  attempts: readonly WalkAttemptLog[],
): WalkFailedEvent {
  const copiedRoute = lastRoute.map((cell): Cell => [cell[0], cell[1]]);
  const copiedAttempts = attempts.map((attempt) => ({ ...attempt }));
  return {
    kind: "walk-failed",
    mapId,
    goal: [goal[0], goal[1]],
    reason,
    lastRoute: copiedRoute,
    attempts: copiedAttempts,
    detail: `最后规划路线:${formatRoutePreview(copiedRoute)};walkpath(${copiedAttempts.length}次):${formatWalkAttempts(copiedAttempts)}`,
  };
}

/** Exposed for the cross-map travel layer: a lift ride is separate from walking. */
export { rideAt };
