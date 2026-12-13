/**
 * The grind loop (docs/game-split.md §3.3 `grind`, §4 `skills/grind/loop` and §5 task I). Walk
 * inside one map/area, fight every encounter with the ordinary battle entry, recover through
 * `skills/recovery`, and stop on a target or an explicit budget. The loop is code: no model call
 * per step.
 *
 * The result distinguishes "target reached", "budget used up", "blocked by the game" and
 * "progress could not be read" (docs/migration-plan.md §7 item 8). A bestiary target that this
 * area's data cannot meet is reported before the first step; a chocobo is left before walking
 * (11-10); a ship is only ground when the live sea region really has formations (11-11/11-12).
 */

import { createGameClient, type EncounterTable, type GameIO } from "../../io/index.ts";
import type { Cell, GameData } from "../../data/index.ts";
import { healParty, type HealPartyResult } from "../recovery/index.ts";
import { sleepAtInn, type InnPoint, type SleepAtInnResult } from "../recovery/index.ts";
import { regular, type BattleHooks } from "../battle/fight/index.ts";
import {
  createMoveSession,
  readPosition,
  navigate,
  type MoveMode,
  type MoveSession,
  type NavigateResult,
} from "../move/index.ts";
import type { NavigateOptions } from "../move/index.ts";
import { travelToCell } from "../travel/index.ts";
import { readSnapshot, needsRest, type GrindSnapshot } from "./state.ts";
import {
  availability,
  bestiaryBudgetStop,
  planBestiaryBudget,
  readProgress,
  refreshBestiaryBudget,
  type BestiaryBudgetItem,
  type GrindTarget,
  type TargetProgress,
} from "./targets.ts";
import { ensureOnFoot, GrindPacer } from "./walk.ts";

export const DEFAULT_GRIND_MINUTES = 20;
export const DEFAULT_GRIND_REST_HP_PERCENT = 40;
export const DEFAULT_GRIND_REST_MP_PERCENT = 25;
export const DEFAULT_GRIND_NO_PROGRESS_BATTLES = 20;
export const DEFAULT_GRIND_BLOCKED_STEPS = 8;

const WIPE = /全灭|全员倒下/u;

export interface GrindOptions {
  /** The one map to stay on; a map change stops the grind. */
  readonly mapId: number;
  /** The data area id whose encounter rows are the target set; null uses the map's own rows. */
  readonly areaId?: number | null;
  readonly targets: readonly GrindTarget[];
  /** Wall-clock cap (default 20 minutes, the old tool's default). */
  readonly maxMinutes?: number;
  /** Battle cap for this call (default no cap); checked before the next step. */
  readonly maxBattles?: number;
  /** Consecutive battles without any target progress before stopping (default 20). */
  readonly maxNoProgressBattles?: number;
  /** Consecutive steps the walker cannot take before stopping (default 8). */
  readonly maxBlockedSteps?: number;
  readonly restHpPercent?: number;
  readonly restMpPercent?: number;
  /**
   * An inn near the grind area. 11-04: when short of money or a bestiary entry, farm near a town
   * with an inn and sleep instead of selling gear in use; without one a hurt party stops.
   */
  readonly inn?: InnPoint | null;
  /** Task 68 cap for an ordinary low-probability monster (default 15 battles). */
  readonly bestiaryDeferBattles?: number;
  /** Task 68 cap for a missable monster (default 40 minutes). */
  readonly bestiaryMissableMinutes?: number;
  /** Monsters the caller knows are missable (profile data; optional). */
  readonly missableMonsterIds?: readonly number[];
  readonly battle?: BattleHooks;
  readonly session?: MoveSession;
  readonly say?: (line: string) => void;
}

export interface TravelStep {
  readonly reached: boolean;
  readonly detail: string;
}

export type RecoverStep =
  | { readonly kind: "recovered"; readonly detail: string }
  | { readonly kind: "needs-rest"; readonly detail: string }
  | { readonly kind: "unknown"; readonly detail: string };

/** The Game's side of the loop; every dependency is injected explicitly (old `grindContext`). */
export interface GrindContext {
  readonly data: GameData;
  /** Ordinary battle entry; default wraps `skills/battle/fight.regular` with a wipe check. */
  readonly fight?: (io: GameIO, hooks: BattleHooks) => Promise<{ ok: boolean; detail: string }>;
  /** One walking step; default `skills/move.navigate` limited to this map. */
  readonly move?: (io: GameIO, goal: Cell, options: NavigateOptions) => Promise<NavigateResult>;
  /** Cross-map travel to the inn and back; default `skills/travel.detour.travelToCell`. */
  readonly travel?: (io: GameIO, goal: Cell, mapId: number) => Promise<TravelStep>;
  /** Field recovery pass; default `skills/recovery.field.healParty`. */
  readonly recover?: (io: GameIO, options: GrindOptions) => Promise<RecoverStep>;
  /** Sleep at the resolved inn; default `skills/recovery/inn.sleepAtInn`. */
  readonly rest?: (io: GameIO, inn: InnPoint) => Promise<SleepAtInnResult>;
  readonly say?: (line: string) => void;
}

export type GrindUnknownStage =
  "position" | "party" | "encounters" | "bestiary" | "blueMagic" | "level" | "gil" | "data";

export type GrindBlockedReason =
  | "not-in-area"
  | "no-encounters"
  | "ride"
  | "story"
  | "map-changed"
  | "no-step"
  | "battle-failed"
  | "wiped"
  | "rest"
  | "return-failed"
  | "bestiary-deferred"
  | "bestiary-missable"
  | "error";

interface GrindBase {
  readonly minutes: number;
  readonly battles: number;
  readonly gold: number | null;
  readonly goldGained: number | null;
  readonly minLevel: number | null;
  readonly levelGained: number;
  readonly bestiary: readonly string[];
  readonly blueMagic: readonly string[];
  readonly rests: number;
  /** Chinese display text; control flow uses `kind`/`reason`/`stage`. */
  readonly detail: string;
  readonly progress: TargetProgress | null;
}

export interface GrindDone extends GrindBase {
  readonly kind: "done";
  readonly reason: "targets";
}

export interface GrindBudget extends GrindBase {
  readonly kind: "budget";
  readonly reason: "minutes" | "battles" | "no-progress";
}

export interface GrindBlocked extends GrindBase {
  readonly kind: "blocked";
  readonly reason: GrindBlockedReason;
}

export interface GrindUnknown extends GrindBase {
  readonly kind: "unknown";
  readonly stage: GrindUnknownStage;
  readonly error: string;
}

export type GrindReport = GrindDone | GrindBudget | GrindBlocked | GrindUnknown;

function errorText(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

function sameCell(left: Cell | null, right: Cell | null): boolean {
  return left !== null && right !== null && left[0] === right[0] && left[1] === right[1];
}

function positive(value: number, name: string, allowZero = false): number {
  if (!Number.isFinite(value) || value < 0 || (!allowZero && value === 0)) {
    throw new Error(`${name} 要是${allowZero ? "0 以上的数" : "正数"}:${value}`);
  }
  return value;
}

function validate(options: GrindOptions): void {
  if (options.targets.length === 0) throw new Error("刷怪至少要有一个目标");
  for (const target of options.targets) {
    switch (target.kind) {
      case "bestiary":
        if (target.monsterIds.length === 0) throw new Error("图鉴目标没有怪物编号");
        break;
      case "blueMagic":
        if (target.magicIds.length === 0) throw new Error("青魔法目标没有魔法编号");
        break;
      case "battles":
        positive(target.count, "场数目标");
        break;
      case "level":
        positive(target.level, "等级目标");
        break;
      case "gil":
        positive(target.amount, "金钱目标");
        break;
    }
  }
  positive(options.maxMinutes ?? DEFAULT_GRIND_MINUTES, "maxMinutes");
  positive(options.maxBattles ?? 1, "maxBattles", true);
  positive(
    options.maxNoProgressBattles ?? DEFAULT_GRIND_NO_PROGRESS_BATTLES,
    "maxNoProgressBattles",
  );
  positive(options.maxBlockedSteps ?? DEFAULT_GRIND_BLOCKED_STEPS, "maxBlockedSteps");
  for (const [name, value] of [
    ["restHpPercent", options.restHpPercent ?? DEFAULT_GRIND_REST_HP_PERCENT],
    ["restMpPercent", options.restMpPercent ?? DEFAULT_GRIND_REST_MP_PERCENT],
  ] as const) {
    if (!Number.isFinite(value) || value < 0 || value > 100) {
      throw new Error(`${name} 要在 0 到 100 之间:${value}`);
    }
  }
}

function hasFormations(
  parties: readonly {
    readonly rate: number;
    readonly monsters: readonly unknown[];
  }[],
): boolean {
  return parties.some((party) => party.rate > 0 && party.monsters.length > 0);
}

async function defaultFight(
  io: GameIO,
  hooks: BattleHooks,
  say: (line: string) => void,
): Promise<{ ok: boolean; detail: string }> {
  const detail = await regular(io, hooks, say, 20, { flee: false });
  return { ok: !WIPE.test(detail) && !detail.includes("战斗没打完"), detail };
}

async function defaultTravel(
  io: GameIO,
  goal: Cell,
  mapId: number,
  data: GameData,
  say: (line: string) => void,
): Promise<TravelStep> {
  const result = await travelToCell(io, goal, { data, mapId, say });
  return { reached: result.reached, detail: result.detail };
}

async function defaultRecover(
  io: GameIO,
  options: GrindOptions,
  say: (line: string) => void,
): Promise<RecoverStep> {
  let result: HealPartyResult;
  try {
    result = await healParty(io, {
      minimumHpPercent: options.restHpPercent ?? DEFAULT_GRIND_REST_HP_PERCENT,
      fullHpPercent: 95,
      allowTent: false,
      say,
    });
  } catch (error) {
    return { kind: "unknown", detail: `野外补血出错:${errorText(error)}` };
  }
  switch (result.kind) {
    case "healed":
    case "not-needed":
      return { kind: "recovered", detail: result.detail };
    case "no-means":
      return {
        kind: "needs-rest",
        detail: `没有道具或魔法补血:${result.detail}`,
      };
    case "incomplete":
      return { kind: "needs-rest", detail: `野外补血不够:${result.detail}` };
    case "unreadable":
      return { kind: "unknown", detail: `野外补血读不到队伍:${result.detail}` };
  }
}

interface Counters {
  battles: number;
  blockedSteps: number;
  noProgressBattles: number;
  rests: number;
}

function newBestiaryNames(before: TargetProgress | null, after: TargetProgress | null): string[] {
  const beforeMissing = new Set(before?.bestiary?.missingBookIds ?? []);
  if (beforeMissing.size === 0 || after?.bestiary === null || after?.bestiary === undefined) {
    return [];
  }
  const stillMissing = new Set(after.bestiary.missingBookIds);
  return (before?.bestiary?.missing ?? [])
    .filter((item) => beforeMissing.has(item.bookId) && !stillMissing.has(item.bookId))
    .map((item) => item.name);
}

function newBlueMagicNames(before: TargetProgress | null, after: TargetProgress | null): string[] {
  const beforeMissing = new Set(before?.blueMagic?.missingMagicIds ?? []);
  if (beforeMissing.size === 0 || after?.blueMagic === null || after?.blueMagic === undefined) {
    return [];
  }
  const stillMissing = new Set(after.blueMagic.missingMagicIds);
  return (before?.blueMagic?.missing ?? [])
    .filter((item) => beforeMissing.has(item.magicId) && !stillMissing.has(item.magicId))
    .map((item) => item.name);
}

function minutesText(minutes: number): string {
  return `${minutes < 10 ? minutes.toFixed(1) : Math.round(minutes)} 分钟`;
}

function reportDetail(parts: readonly string[]): string {
  return parts.filter((part) => part !== "").join(";");
}

/**
 * The loop itself. Throws only for an invalid option set; every in-game failure is a structured
 * stop. `context` supplies battle, walking, travel and recovery seams (also used by tests).
 */
export async function grind(
  io: GameIO,
  options: GrindOptions,
  context: GrindContext,
): Promise<GrindReport> {
  validate(options);
  const say = context.say ?? options.say ?? (() => undefined);
  const startedMs = io.now();
  const maxMinutes = options.maxMinutes ?? DEFAULT_GRIND_MINUTES;
  const deadline = startedMs + maxMinutes * 60_000;
  const restHp = options.restHpPercent ?? DEFAULT_GRIND_REST_HP_PERCENT;
  const restMp = options.restMpPercent ?? DEFAULT_GRIND_REST_MP_PERCENT;
  const maxBattles = options.maxBattles;
  const maxNoProgress = options.maxNoProgressBattles ?? DEFAULT_GRIND_NO_PROGRESS_BATTLES;
  const maxBlocked = options.maxBlockedSteps ?? DEFAULT_GRIND_BLOCKED_STEPS;
  const counters: Counters = {
    battles: 0,
    blockedSteps: 0,
    noProgressBattles: 0,
    rests: 0,
  };
  let start: GrindSnapshot | null = null;
  const reports = makeReports(io, options, startedMs, counters, () => start);

  const onFoot = await ensureOnFoot(io);
  if (onFoot.kind === "failed") {
    return reports.blocked(null, "ride", onFoot.detail, null);
  }
  if (onFoot.kind === "unknown") {
    return reports.unknown(null, "party", onFoot.detail);
  }
  if (onFoot.dismounted) say(onFoot.detail);

  const startRead = await readSnapshot(io);
  if (startRead.kind !== "ok") {
    return reports.unknown(null, startRead.stage, startRead.detail);
  }
  let snapshot = startRead.snapshot;
  start = startRead.snapshot;
  let liveTable: EncounterTable | null = null;
  let liveError: string | null = null;
  try {
    liveTable = await createGameClient(io).encounters();
  } catch (error) {
    liveError = errorText(error);
  }
  const ride = await rideState(io);
  if (ride === "Ship") {
    if (liveTable === null) {
      return reports.unknown(
        snapshot,
        "encounters",
        `坐船时读不到这片海的遇敌表(${liveError ?? "没有回复"}),不能确认有没有敌人`,
      );
    }
    if (liveTable.enabled === false || liveTable.vehicle?.encounter === false) {
      return reports.blocked(snapshot, "no-encounters", "这里坐船遇不到敌人,没有开刷", null);
    }
    if (!hasFormations(liveTable.parties)) {
      return reports.blocked(
        snapshot,
        "no-encounters",
        "这片海现在没有有效的遇敌组,坐船刷不出战斗",
        null,
      );
    }
  }
  if (liveTable?.enabled === false) {
    return reports.blocked(
      snapshot,
      "no-encounters",
      "游戏现在把遇敌关了(剧情或设置),刷不出战斗",
      null,
    );
  }
  // 11-12: an empty or failed encounter read is not proof of "no monsters" (G:4367/4389/
  // 4398/4413). Only a ship needs live proof, and `enabled:false` is definitive everywhere.
  const liveUnknown =
    liveTable === null
      ? `读不到遇敌表(${liveError ?? "没有回复"}),按 data 的区域继续`
      : liveTable.parties.length === 0
        ? "遇敌表读出来是空的,按 data 的区域继续(空表不等于无怪)"
        : null;
  if (liveUnknown !== null) say(`  ${liveUnknown}`);

  const firstProgress = await readProgress(
    io,
    options.targets,
    context.data,
    snapshot,
    counters.battles,
  );
  if (firstProgress.kind !== "ok") {
    return reports.unknown(snapshot, firstProgress.stage, firstProgress.detail);
  }
  let progress: TargetProgress | null = firstProgress.progress;
  // C:788: a growth target already met stops before the first step, not after walking out of
  // the area and finding nothing to do.
  if (progress.done) {
    return reports.done(snapshot, progress, progress);
  }
  const area = availability(context.data, options.mapId, options.areaId ?? null, options.targets);
  if (area.kind === "unknown") {
    return reports.unknown(snapshot, "data", area.detail);
  }
  if (area.kind === "no-encounters") {
    return reports.blocked(snapshot, "no-encounters", area.detail, progress);
  }
  if (area.kind === "not-in-area") {
    return reports.blocked(snapshot, "not-in-area", area.detail, progress);
  }
  // A landing can be next to the stair back to the previous floor. Stepping onto that exit
  // changed maps mid-grind (map 192→193), so exits are never chosen as a walking target.
  const exitCells = new Set(
    context.data.exits
      .filter((exit) => exit.mapId === options.mapId)
      .map((exit) => `${exit.cell[0]},${exit.cell[1]}`),
  );

  const bestiaryTarget = options.targets.find(
    (target): target is Extract<GrindTarget, { kind: "bestiary" }> => target.kind === "bestiary",
  );
  let budget: readonly BestiaryBudgetItem[] =
    bestiaryTarget === undefined
      ? []
      : planBestiaryBudget(context.data, area.area, bestiaryTarget.monsterIds, {
          ...(options.bestiaryDeferBattles === undefined
            ? {}
            : { deferBattles: options.bestiaryDeferBattles }),
          ...(options.bestiaryMissableMinutes === undefined
            ? {}
            : { missableMinutes: options.bestiaryMissableMinutes }),
          ...(options.missableMonsterIds === undefined
            ? {}
            : { missableMonsterIds: options.missableMonsterIds }),
        });
  let lastScore = progress.score;
  const session = options.session ?? createMoveSession();
  const moveMode: MoveMode = ride === "Ship" ? "ship" : "walk";
  const pacer = new GrindPacer();
  const move = context.move ?? navigate;
  const recover = context.recover ?? ((game, opts) => defaultRecover(game, opts, say));
  const travel =
    context.travel ?? ((game, goal, mapId) => defaultTravel(game, goal, mapId, context.data, say));
  const rest = context.rest ?? ((game, inn) => sleepAtInn(game, inn, { data: context.data, say }));
  const home: Cell = [snapshot.cell[0], snapshot.cell[1]];

  for (;;) {
    if (io.now() >= deadline) {
      return reports.budget(snapshot, progress, "minutes", maxMinutes);
    }
    if (maxBattles !== undefined && counters.battles >= maxBattles) {
      return reports.budget(snapshot, progress, "battles", maxBattles);
    }
    if (counters.noProgressBattles >= maxNoProgress) {
      return reports.budget(snapshot, progress, "no-progress", maxNoProgress);
    }

    if (needsRest(snapshot, restHp, restMp)) {
      const recovered = await recover(io, options);
      if (recovered.kind === "unknown") {
        return reports.unknown(snapshot, "party", recovered.detail);
      }
      if (recovered.kind === "recovered") {
        const read = await readSnapshot(io);
        if (read.kind !== "ok") {
          return reports.unknown(snapshot, read.stage, read.detail);
        }
        snapshot = read.snapshot;
        if (!needsRest(snapshot, restHp, restMp)) continue;
      }
      const rested = await restAtInnForGrind(io, options, snapshot, home, rest, travel, say);
      if (rested.kind === "unknown") {
        return reports.unknown(snapshot, "party", rested.detail);
      }
      if (rested.kind === "blocked") {
        // The sleep itself happened even when the walk back failed; the report must show it.
        if (rested.reason === "return-failed") counters.rests += 1;
        return reports.blocked(snapshot, rested.reason, rested.detail, progress);
      }
      snapshot = rested.snapshot;
      counters.rests += 1;
      pacer.resetLine();
      continue;
    }

    const position = await readPosition(io);
    if (position.kind === "unknown") {
      return reports.unknown(snapshot, "position", position.reason.detail);
    }
    if (position.position.map !== options.mapId) {
      return reports.blocked(
        snapshot,
        "map-changed",
        `走到地图 ${position.position.map},不在刷怪的 ${options.mapId};先停下`,
        progress,
      );
    }
    const here = position.position.cell;
    if (here === null) {
      return reports.unknown(snapshot, "position", "位置回复里没有格子");
    }
    const plan = await pacer.chooseTarget(io, {
      mapId: options.mapId,
      here,
      data: context.data,
      exitCells,
      region: liveTable?.region ?? null,
      mode: moveMode,
      session,
      say,
    });
    if (plan === null) {
      return reports.blocked(snapshot, "no-step", "附近没有能走的格子,走不过去,先停下", progress);
    }
    const target = plan.target;

    let fightCalls = 0;
    const battle = { wiped: false };
    const fight = async (
      game: GameIO,
      hooks: BattleHooks,
    ): Promise<{ ok: boolean; detail: string }> => {
      fightCalls += 1;
      const result = await (context.fight ?? ((g, h) => defaultFight(g, h, say)))(game, hooks);
      if (!result.ok && WIPE.test(result.detail)) battle.wiped = true;
      return result;
    };
    let moved: NavigateResult;
    try {
      moved = await move(io, target, {
        data: context.data,
        expectedMapId: options.mapId,
        session,
        ...(options.battle === undefined ? {} : { battle: options.battle }),
        fight,
        say,
        budget: {
          timeLimitMs: Math.max(0, deadline - io.now()),
          worldTimeLimitMs: Math.max(0, deadline - io.now()),
        },
      });
    } catch (error) {
      return reports.blocked(snapshot, "error", `刷怪走路出错:${errorText(error)}`, progress);
    }

    const battleEvents = moved.events.filter((event) => event.kind === "battle").length;
    const battlesThisMove = Math.max(fightCalls, battleEvents);
    if (battle.wiped) {
      return reports.blocked(snapshot, "wiped", "战斗里全员倒下,停下", progress);
    }
    if (battlesThisMove > 0) {
      pacer.recordOutcome({
        mode: plan.mode,
        target,
        reached: moved.kind === "arrived" && sameCell(moved.cell, target),
        blocked: false,
        battles: battlesThisMove,
      });
      counters.battles += battlesThisMove;
      counters.blockedSteps = 0;
      const read = await readSnapshot(io);
      if (read.kind !== "ok") {
        return reports.unknown(snapshot, read.stage, read.detail);
      }
      snapshot = read.snapshot;
      const refreshed = await readProgress(
        io,
        options.targets,
        context.data,
        snapshot,
        counters.battles,
      );
      if (refreshed.kind !== "ok") {
        return reports.unknown(snapshot, refreshed.stage, refreshed.detail);
      }
      progress = refreshed.progress;
      if (bestiaryTarget !== undefined) {
        budget = refreshBestiaryBudget(budget, progress.bestiary);
      }
      if (progress.done) {
        return reports.done(snapshot, firstProgress.progress, progress);
      }
      if (bestiaryTarget !== undefined) {
        const budgetStop = bestiaryBudgetStop(
          budget,
          counters.battles,
          (io.now() - startedMs) / 60_000,
          {
            ...(options.bestiaryDeferBattles === undefined
              ? {}
              : { deferBattles: options.bestiaryDeferBattles }),
            ...(options.bestiaryMissableMinutes === undefined
              ? {}
              : { missableMinutes: options.bestiaryMissableMinutes }),
            ...(options.missableMonsterIds === undefined
              ? {}
              : { missableMonsterIds: options.missableMonsterIds }),
          },
        );
        if (budgetStop !== null) {
          return reports.blocked(
            snapshot,
            budgetStop.kind === "deferred" ? "bestiary-deferred" : "bestiary-missable",
            budgetStop.detail,
            progress,
          );
        }
      }
      if (progress.score > lastScore) {
        lastScore = progress.score;
        counters.noProgressBattles = 0;
      } else {
        counters.noProgressBattles += battlesThisMove;
      }
      continue;
    }

    // F:470: walkpath's stop reason is already a discriminated union in NavigateResult; the
    // loop switches on `kind`, never on a missing reason string that could be read as success.
    switch (moved.kind) {
      case "arrived":
        if (moved.mapId !== options.mapId) {
          return reports.blocked(
            snapshot,
            "map-changed",
            `走一步后到了地图 ${moved.mapId},不在刷怪的 ${options.mapId}`,
            progress,
          );
        }
        pacer.recordOutcome({
          mode: plan.mode,
          target,
          reached: sameCell(moved.cell, target),
          blocked: false,
          battles: 0,
        });
        counters.blockedSteps = 0;
        continue;
      case "blocked": {
        if (moved.reason === "battle-failed") {
          return reports.blocked(snapshot, "battle-failed", moved.detail, progress);
        }
        pacer.recordOutcome({
          mode: plan.mode,
          target,
          reached: false,
          blocked: true,
          battles: 0,
        });
        counters.blockedSteps += 1;
        if (counters.blockedSteps >= maxBlocked) {
          return reports.blocked(
            snapshot,
            "no-step",
            `连续 ${counters.blockedSteps} 次走不过去,先停下:${moved.detail}`,
            progress,
          );
        }
        continue;
      }
      case "interrupted":
        return reports.blocked(
          snapshot,
          "story",
          `被剧情或对话打断,先停下:${moved.detail}`,
          progress,
        );
      case "map-changed":
        return reports.blocked(
          snapshot,
          "map-changed",
          `走到了地图 ${moved.mapId},不在刷怪的 ${options.mapId};先停下`,
          progress,
        );
      case "carried":
        return reports.blocked(
          snapshot,
          "no-step",
          `被传送带/落下带走后停住,先停下:${moved.detail}`,
          progress,
        );
      case "budget-exhausted":
        return reports.budget(snapshot, progress, "minutes", maxMinutes);
      case "unknown":
        return reports.unknown(snapshot, "position", moved.detail);
    }
  }
}

type RestOutcome =
  | {
      readonly kind: "rested";
      readonly snapshot: GrindSnapshot;
      readonly detail: string;
    }
  | {
      readonly kind: "blocked";
      readonly reason: "rest" | "return-failed";
      readonly detail: string;
    }
  | { readonly kind: "unknown"; readonly detail: string };

async function restAtInnForGrind(
  io: GameIO,
  options: GrindOptions,
  hurt: GrindSnapshot,
  home: Cell,
  rest: (io: GameIO, inn: InnPoint) => Promise<SleepAtInnResult>,
  travel: (io: GameIO, goal: Cell, mapId: number) => Promise<TravelStep>,
  say: (line: string) => void,
): Promise<RestOutcome> {
  const inn = options.inn ?? null;
  if (inn === null) {
    return {
      kind: "blocked",
      reason: "rest",
      detail: `队伍需要休息(HP ${hurt.minHpPercent.toFixed(0)}%,MP ${hurt.minMpPercent.toFixed(0)}%),但没有给旅店位置`,
    };
  }
  say(`  去旅店恢复(地图 ${inn.mapId})`);
  const there = await travel(io, inn.cell, inn.mapId);
  if (!there.reached) {
    return {
      kind: "blocked",
      reason: "rest",
      detail: `去旅店失败:${there.detail}`,
    };
  }
  const slept = await rest(io, inn);
  if (slept.kind === "unknown") return { kind: "unknown", detail: slept.detail };
  if (slept.kind !== "slept") {
    return { kind: "blocked", reason: "rest", detail: slept.detail };
  }
  say(`  ${slept.detail}`);
  const back = await travel(io, home, options.mapId);
  if (!back.reached) {
    return {
      kind: "blocked",
      reason: "return-failed",
      detail: `住店成功但没能回到刷怪点:${back.detail}`,
    };
  }
  const read = await readSnapshot(io);
  if (read.kind !== "ok") {
    return { kind: "unknown", detail: read.detail };
  }
  return { kind: "rested", snapshot: read.snapshot, detail: slept.detail };
}

async function rideState(io: GameIO): Promise<string> {
  try {
    return (await createGameClient(io).sample()).field?.moveState ?? "";
  } catch {
    return "";
  }
}

function baseOf(
  context: ReportContext,
  end: GrindSnapshot | null,
  before: TargetProgress | null,
  after: TargetProgress | null,
  counters: Counters,
): GrindBase {
  const minutes = Math.max(0, (context.io.now() - context.startedMs) / 60_000);
  const start = context.start();
  const gold = end?.gil ?? start?.gil ?? null;
  const beforeGold = start?.gil ?? null;
  const minLevel = end?.minLevel ?? start?.minLevel ?? null;
  const beforeLevel = start?.minLevel ?? null;
  return {
    minutes,
    battles: counters.battles,
    gold,
    goldGained: gold !== null && beforeGold !== null ? gold - beforeGold : null,
    minLevel,
    levelGained:
      minLevel !== null && beforeLevel !== null ? Math.max(0, minLevel - beforeLevel) : 0,
    bestiary: newBestiaryNames(before, after),
    blueMagic: newBlueMagicNames(before, after),
    rests: counters.rests,
    detail: "",
    progress: after,
  };
}

interface ReportContext {
  readonly io: GameIO;
  readonly options: GrindOptions;
  readonly startedMs: number;
  readonly start: () => GrindSnapshot | null;
}

function summary(
  report: GrindBase,
  stop: string,
  start: GrindSnapshot | null,
  end: GrindSnapshot | null,
): string {
  const goldText =
    report.gold === null
      ? "钱读不到"
      : `${start?.gil ?? "?"}→${report.gold}` +
        (report.goldGained === null
          ? ""
          : `(${report.goldGained >= 0 ? "+" : ""}${report.goldGained})`);
  const levelText =
    report.minLevel === null
      ? "等级读不到"
      : `全队最低等级 ${start?.minLevel ?? "?"}→${report.minLevel}` +
        (report.levelGained > 0 ? `(+${report.levelGained})` : "");
  return reportDetail([
    `刷了 ${minutesText(report.minutes)}:打了 ${report.battles} 场`,
    goldText,
    levelText,
    report.bestiary.length > 0 ? `图鉴新登记 ${report.bestiary.join("、")}` : "",
    report.blueMagic.length > 0 ? `学会青魔法 ${report.blueMagic.join("、")}` : "",
    report.rests > 0 ? `自动住店 ${report.rests} 次` : "",
    `停:${stop}`,
    end === null ? "" : `结束位置 ${end.mapId} (${end.cell[0]}, ${end.cell[1]})`,
  ]);
}

interface Reports {
  done(
    end: GrindSnapshot | null,
    before: TargetProgress | null,
    after: TargetProgress | null,
  ): GrindDone;
  budget(
    end: GrindSnapshot | null,
    progress: TargetProgress | null,
    reason: GrindBudget["reason"],
    limit: number,
  ): GrindBudget;
  blocked(
    end: GrindSnapshot | null,
    reason: GrindBlockedReason,
    text: string,
    progress: TargetProgress | null,
  ): GrindBlocked;
  unknown(end: GrindSnapshot | null, stage: GrindUnknownStage, error: string): GrindUnknown;
}

function makeReports(
  io: GameIO,
  options: GrindOptions,
  startedMs: number,
  counters: Counters,
  start: () => GrindSnapshot | null,
): Reports {
  const context: ReportContext = { io, options, startedMs, start };
  return {
    done(end, before, after) {
      const base = baseOf(context, end, before, after, counters);
      return {
        ...base,
        kind: "done",
        reason: "targets",
        detail: summary(base, "目标达成", start(), end),
      };
    },
    budget(end, progress, reason, limit) {
      const base = baseOf(context, end, null, progress, counters);
      const stop =
        reason === "minutes"
          ? `到 ${limit} 分钟了`
          : reason === "battles"
            ? `到 ${limit} 场预算了`
            : `连续 ${limit} 场没有进展,先停下`;
      return {
        ...base,
        kind: "budget",
        reason,
        detail: summary(base, stop, start(), end),
      };
    },
    blocked(end, reason, text, progress) {
      const base = baseOf(context, end, null, progress, counters);
      return {
        ...base,
        kind: "blocked",
        reason,
        detail: summary(base, text, start(), end),
      };
    },
    unknown(end, stage, error) {
      const base = baseOf(context, end, null, null, counters);
      return {
        ...base,
        kind: "unknown",
        stage,
        error,
        detail: summary(base, `读不到(${stage}):${error}`, start(), end),
      };
    },
  };
}
