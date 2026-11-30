/**
 * Chapter-level fallback (docs/game-split.md §3.6 `walkTo`/`runGrowth`/`grindForBoss`/
 * `goRestore`/`checkpoint`, §4 `runner/fallback`, §5 task K and §7 item 5). The station and
 * segment layers already retry one retryable station and skip optional ones; this module
 * handles what one segment cannot: walk to a planned growth spot, grind until a level, sleep
 * or investigate the exact planned restore point, return to where the run stopped, and recover
 * from the game-over prompt by loading slot 20.
 *
 * Every attempt is bounded (attempt count in the plan, minutes for walking/grinding). A failed
 * chapter-level recovery is a chapter block, never the next station's failure (C:912). The
 * caller only gets structured outcomes; it writes the `fallback`/`blocked` log events and the
 * chapter progress itself.
 */

import type { Cell, FlagGraph, GameData } from "../data/index.ts";
import type { GameIO } from "../io/index.ts";
import type { ChapterGrowthTarget, ChapterPlan, MapReference, SegmentPlan } from "./plan/index.ts";
import {
  healParty,
  readSnapshot,
  recoverFromGameover,
  restAt,
  travelToCell,
  type RestTarget,
} from "../skills/index.ts";
import type { StationRun } from "./station/index.ts";
import {
  observe,
  readPartyHealth,
  resolveTarget,
  runGrowth,
  type RunnerContext,
} from "./station/index.ts";

/** Old `GROWTH_WALK_BUDGET_MS` / `RESTORE_WALK_BUDGET_MS` and `BOSS_GRIND_MINUTES`. */
export const DEFAULT_CHAPTER_LIMITS: ChapterLimits = {
  retries: 2,
  bossTries: 1,
  bossLevels: 1,
  growthRetries: 2,
  growthWalkMinutes: 15,
  restoreWalkMinutes: 15,
  bossGrindMinutes: 30,
  maxRestoreTries: 4,
  maxGameoverRecoveries: 2,
};

export interface ChapterLimits {
  /** Route retries after a whole segment failed at a station. */
  readonly retries: number;
  /** `fallback.bossLost.tries`: how many grind-and-retry rounds a boss gets. */
  readonly bossTries: number;
  /** `fallback.bossLost.levels`: levels gained before a boss retry. */
  readonly bossLevels: number;
  /** Deferred growth targets are retried at this many later segment boundaries. */
  readonly growthRetries: number;
  readonly growthWalkMinutes: number;
  readonly restoreWalkMinutes: number;
  readonly bossGrindMinutes: number;
  /** Restore/inn candidates tried before the chapter blocks. */
  readonly maxRestoreTries: number;
  readonly maxGameoverRecoveries: number;
}

function errorText(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

function isAbortError(error: unknown): boolean {
  return error instanceof Error && (error.name === "AbortError" || error.name === "TimeoutError");
}

function nonNegative(value: number, label: string): number {
  if (!Number.isFinite(value) || value < 0) {
    throw new Error(`${label} 不能是负数，收到 ${String(value)}`);
  }
  return Math.trunc(value);
}

/** Plan fallback values win; test/host overrides only replace named bounds. */
export function chapterLimits(
  plan: ChapterPlan,
  overrides: Partial<ChapterLimits> = {},
): ChapterLimits {
  return {
    ...DEFAULT_CHAPTER_LIMITS,
    retries: nonNegative(plan.fallback.retries, "fallback.retries"),
    bossTries: nonNegative(plan.fallback.bossLost.tries, "fallback.bossLost.tries"),
    bossLevels: nonNegative(plan.fallback.bossLost.levels, "fallback.bossLost.levels"),
    ...overrides,
  };
}

export type CheckpointResult =
  | { readonly kind: "ok"; readonly healed: boolean; readonly detail: string }
  | { readonly kind: "blocked"; readonly detail: string };

interface RestCandidate {
  readonly target: RestTarget;
  readonly mapId: number;
  readonly cell: Cell;
  readonly label: string;
}

function sameCell(left: readonly [number, number], right: readonly [number, number]): boolean {
  return left[0] === right[0] && left[1] === right[1];
}

function plannedMaps(plan: ChapterPlan): Set<number> {
  const maps = new Set<number>();
  for (const segment of plan.segments) {
    for (const station of segment.stations) {
      if ("mapId" in station.target) maps.add(station.target.mapId);
    }
  }
  for (const growth of plan.growth) maps.add(growth.where.mapId);
  const bossWhere = plan.fallback.bossLost.where;
  if (bossWhere !== null) maps.add(bossWhere.mapId);
  return maps;
}

function pointCandidate(
  data: GameData,
  target: {
    readonly kind: "save" | "restore";
    readonly mapId: number;
    readonly cell: Cell;
  },
  label: string,
): RestCandidate | null {
  if (target.kind === "restore") {
    const point = data.restorePoints.find(
      (row) => row.mapId === target.mapId && sameCell(row.cell, target.cell),
    );
    if (point === undefined) return null;
    return {
      target: {
        kind: "restore",
        mapId: target.mapId,
        cell: point.cell,
        entityId: point.objectType,
        name: point.name,
      },
      mapId: target.mapId,
      cell: point.cell,
      label,
    };
  }
  const point = data.savePoints.find(
    (row) => row.mapId === target.mapId && sameCell(row.cell, target.cell),
  );
  if (point === undefined) return null;
  return {
    target: {
      kind: "save",
      mapId: target.mapId,
      cell: point.cell,
      name: point.name,
    },
    mapId: target.mapId,
    cell: point.cell,
    label,
  };
}

/**
 * Restore points the plan names come first; static restore points on a map this chapter already
 * uses are the fallback. 11-12 (C:964): a restore point must be the planned exact point, so a
 * save point is never silently used for a restore-point requirement.
 */
function restCandidates(
  data: GameData,
  plan: ChapterPlan,
  currentMap: number | null,
): readonly RestCandidate[] {
  const found: RestCandidate[] = [];
  const seen = new Set<string>();
  const add = (candidate: RestCandidate | null): void => {
    if (candidate === null) return;
    const key = `${candidate.target.kind}:${candidate.mapId}:${candidate.cell.join(",")}`;
    if (seen.has(key)) return;
    seen.add(key);
    found.push(candidate);
  };
  for (const segment of plan.segments) {
    for (const station of segment.stations) {
      if (station.target.kind === "restorePoint") {
        add(
          pointCandidate(
            data,
            {
              kind: "restore",
              mapId: station.target.mapId,
              cell: station.target.cell,
            },
            station.target.name ?? "计划回复点",
          ),
        );
      } else if (station.target.kind === "savePoint") {
        add(
          pointCandidate(
            data,
            {
              kind: "save",
              mapId: station.target.mapId,
              cell: station.target.cell,
            },
            station.target.name ?? "计划存档点",
          ),
        );
      }
    }
  }
  const planned = plannedMaps(plan);
  for (const point of data.restorePoints) {
    if (planned.has(point.mapId)) {
      add(
        pointCandidate(data, { kind: "restore", mapId: point.mapId, cell: point.cell }, point.name),
      );
    }
  }
  for (const point of data.savePoints) {
    if (planned.has(point.mapId)) {
      add(pointCandidate(data, { kind: "save", mapId: point.mapId, cell: point.cell }, point.name));
    }
  }
  const order = (candidate: RestCandidate): number => {
    const here = candidate.mapId === currentMap ? 0 : 1;
    const kind = candidate.target.kind === "restore" ? 0 : 1;
    return here * 2 + kind;
  };
  return [...found].sort((left, right) => order(left) - order(right));
}

export interface StopPosition {
  readonly mapId: number;
  readonly cell: Cell;
}

async function currentStop(io: GameIO): Promise<StopPosition | null> {
  const here = await observe(io);
  if (!here.positionKnown || here.mapId === null || here.cell === null) return null;
  return { mapId: here.mapId, cell: here.cell };
}

export async function returnToStop(
  io: GameIO,
  context: RunnerContext,
  stop: StopPosition | null,
): Promise<string | null> {
  if (stop === null) return null;
  const here = await observe(io);
  if (
    here.positionKnown &&
    here.mapId === stop.mapId &&
    here.cell !== null &&
    sameCell(here.cell, stop.cell)
  ) {
    return null;
  }
  const back = await travelToCell(io, stop.cell, {
    data: context.data,
    mapId: stop.mapId,
    session: context.session,
    goal: stop.cell,
    ...(context.say === undefined ? {} : { say: context.say }),
  });
  if (back.reached) return null;
  return `回复后回不到停下的地方 ${stop.mapId}:${stop.cell.join(",")}：${back.detail}`;
}

function lowHealth(percent: number | null, floor: number): boolean {
  return percent === null || percent < floor;
}

/**
 * Make the party ready before a segment or a retry. Field recovery is tried first; if it cannot
 * reach the plan's threshold, the runner walks to an exact restore point and sleeps or
 * investigates it, then walks back to the recorded stop (11-11 live: the old resume went back
 * to the world map instead of the stopped cell). A failed recovery blocks the chapter.
 */
export async function checkpoint(
  context: RunnerContext,
  plan: ChapterPlan,
  limits: ChapterLimits,
  stopOverride: StopPosition | null = null,
): Promise<CheckpointResult> {
  const before = await readPartyHealth(context.io).catch(() => null);
  const floor = Math.max(1, Math.min(100, Math.trunc(plan.fallback.healBelowPct)));
  const lowest = before?.lowestHpPercent ?? null;
  if (lowest !== null && lowest >= floor) {
    return {
      kind: "ok",
      healed: false,
      detail: `队伍最低 HP ${lowest}%，不用回复`,
    };
  }
  if (lowest === null) {
    return {
      kind: "ok",
      healed: false,
      detail: "读不到队伍最低 HP，跳过站前回复",
    };
  }
  const stop = stopOverride ?? (await currentStop(context.io));
  let fieldDetail: string;
  try {
    const healed = await healParty(context.io, {
      minimumHpPercent: floor,
      fullHpPercent: 100,
      allowTent: false,
      ...(context.say === undefined ? {} : { say: context.say }),
    });
    fieldDetail = healed.detail;
  } catch (error) {
    if (isAbortError(error)) throw error;
    fieldDetail = `野外回复出错：${errorText(error)}`;
  }
  const afterField = await readPartyHealth(context.io).catch(() => null);
  if (afterField !== null && !lowHealth(afterField.lowestHpPercent, floor)) {
    return {
      kind: "ok",
      healed: afterField.lowestHpPercent !== lowest,
      detail: `野外回复后最低 HP ${afterField.lowestHpPercent}%：${fieldDetail}`,
    };
  }
  const here = await observe(context.io).catch(() => null);
  const candidates = restCandidates(context.data, plan, here?.mapId ?? stop?.mapId ?? null);
  if (candidates.length === 0) {
    return {
      kind: "blocked",
      detail:
        `队伍最低 HP ${lowest}% 需要回复，野外回复没解决（${fieldDetail}），` +
        "计划路线附近也没有回复点",
    };
  }
  const reasons: string[] = [];
  for (const candidate of candidates.slice(0, limits.maxRestoreTries)) {
    const reached = await travelToCell(context.io, candidate.cell, {
      data: context.data,
      mapId: candidate.mapId,
      session: context.session,
      goal: candidate.cell,
      limits: { maxMinutes: limits.restoreWalkMinutes },
      ...(context.say === undefined ? {} : { say: context.say }),
    });
    if (!reached.reached) {
      reasons.push(`走不到「${candidate.label}」：${reached.detail}`);
      continue;
    }
    const rested = await restAt(context.io, candidate.target, {
      data: context.data,
      session: context.session,
      ...(context.say === undefined ? {} : { say: context.say }),
    });
    if (rested.kind !== "rested") {
      reasons.push(`「${candidate.label}」没回复成：${rested.detail}`);
      continue;
    }
    const after = await readPartyHealth(context.io).catch(() => null);
    if (after === null || lowHealth(after.lowestHpPercent, floor)) {
      reasons.push(`「${candidate.label}」回复后最低 HP ${after?.lowestHpPercent ?? "读不到"}%`);
      continue;
    }
    const back = await returnToStop(context.io, context, stop);
    if (back !== null) return { kind: "blocked", detail: back };
    return {
      kind: "ok",
      healed: true,
      detail: `最低 HP ${lowest}% → ${after.lowestHpPercent}%：${rested.detail}`,
    };
  }
  return {
    kind: "blocked",
    detail:
      `队伍最低 HP ${lowest}% 需要回复，没有可用的回复点：` +
      (reasons.slice(0, 3).join("；") || "计划路线附近没有回复点"),
  };
}

export type BossGrindResult =
  | {
      readonly kind: "ok";
      readonly detail: string;
      readonly targetLevel: number;
    }
  | { readonly kind: "blocked"; readonly detail: string };

function bossWhere(
  data: GameData,
  graph: FlagGraph | null,
  plan: ChapterPlan,
  segment: SegmentPlan,
  failed: StationRun,
): MapReference | null {
  const configured = plan.fallback.bossLost.where;
  if (configured !== null) return configured;
  const resolved = resolveTarget(data, failed.station.target, graph);
  if (resolved.kind === "resolved") {
    return { kind: "map", mapId: resolved.target.mapId, name: segment.section };
  }
  return null;
}

/**
 * `fallback.bossLost`: grind `levels` levels at the configured map (or where the boss lives) and
 * return. A plan without any boss growth target blocks instead of retrying blindly. C:788: the
 * growth check happens in `runGrowth` before walking, so a met target does not walk out again.
 */
export async function grindForBoss(
  context: RunnerContext,
  plan: ChapterPlan,
  segment: SegmentPlan,
  failed: StationRun,
  limits: ChapterLimits,
): Promise<BossGrindResult> {
  const configured = plan.fallback.bossLost;
  const growthLevels = plan.growth.flatMap((growth) =>
    growth.level === undefined || growth.before < segment.index ? [] : [growth],
  );
  if (configured.levels <= 0 && growthLevels.length === 0) {
    return {
      kind: "blocked",
      detail: "首领打不过，但计划没有写首领失败后的成长目标",
    };
  }
  const where = bossWhere(context.data, context.graph ?? null, plan, segment, failed);
  if (where === null) {
    return { kind: "blocked", detail: "首领打不过，也找不到可以刷级的地图" };
  }
  const snapshot = await readSnapshot(context.io);
  const current = snapshot.kind === "ok" ? snapshot.snapshot.minLevel : null;
  if (current === null) {
    return {
      kind: "blocked",
      detail: "首领打不过，但读不到队伍等级，不能定刷级目标",
    };
  }
  const plannedLevel = growthLevels[0]?.level;
  const targetLevel =
    configured.levels > 0
      ? current + Math.max(1, configured.levels)
      : Math.max(current + 1, plannedLevel ?? current + 1);
  const extra = targetLevel - current;
  const growth: ChapterGrowthTarget = {
    before: segment.index,
    level: targetLevel,
    where,
    why: `首领「${segment.section}」失败后刷级`,
    maxMinutes: limits.bossGrindMinutes,
  };
  let outcome: Awaited<ReturnType<typeof runGrowth>>;
  try {
    outcome = await runGrowth(context, segment, growth);
  } catch (error) {
    if (isAbortError(error)) throw error;
    return {
      kind: "blocked",
      detail: `首领失败后刷到 Lv${targetLevel}（加 ${extra} 级）出错：${errorText(error)}`,
    };
  }
  if (outcome.kind === "done" || outcome.kind === "already-done") {
    return { kind: "ok", detail: outcome.detail, targetLevel };
  }
  return {
    kind: "blocked",
    detail: `首领失败后刷到 Lv${targetLevel}（加 ${extra} 级）没成功：${outcome.detail}`,
  };
}

export type GameoverRecovery =
  | { readonly kind: "recovered"; readonly detail: string }
  | { readonly kind: "blocked"; readonly detail: string };

export type GameoverRecover = (io: GameIO) => Promise<string | null>;

/**
 * 11-10 rule: never load the automatic save. The game-over prompts go back to the title and load
 * slot 20, then the chapter resumes at the station that stopped. Anything the recovery cannot
 * prove is a block with the actual prompt text.
 */
export async function recoverGameover(
  io: GameIO,
  recover: GameoverRecover = recoverFromGameover,
): Promise<GameoverRecovery> {
  try {
    const detail = await recover(io);
    if (detail === null) {
      return {
        kind: "recovered",
        detail: "游戏结束弹窗已经不在，按原进度继续",
      };
    }
    return { kind: "recovered", detail };
  } catch (error) {
    if (isAbortError(error)) throw error;
    return {
      kind: "blocked",
      detail: `游戏结束后读 20 号档失败：${errorText(error)}`,
    };
  }
}
