/**
 * The fake-game pre-run gate interface (task 67, docs/migration-plan.md §2 principle 3 and §6
 * M7). The data gate answers what the export can decide; the pre-run answers what only a whole
 * chapter execution can show: an event that fires off-plan, a save point that cannot save, a
 * grind stop with no encounters. The planner layer must not import `io/sim`, so this file only
 * defines the contract; `host` assembles the runner and the simulated `GameIO` behind it.
 *
 * A pre-run passes only when every planned station finished `done`, no fallback was used and the
 * chapter goal was verified from the ending event's flags. Skipped stations and warnings are
 * reported, but only the former rejects: warnings are for the model to read, not to repair.
 */

import type { FlagGraph, GameData } from "../../data/index.ts";
import type { ChapterPlan } from "../../runner/index.ts";

/** Wall-clock cap for one whole-chapter pre-run; callers can override it per request. */
export const DEFAULT_PREFLIGHT_TIMEOUT_MS = 120_000;

/** Where the fake game starts: a fresh game, or a saved previous-chapter end state. */
export interface PreflightStart {
  readonly kind: "new-game" | "snapshot";
  /** Chinese source description, for example `第 1 章新游戏状态`. */
  readonly label: string;
  /** Host-owned fake-game state; opaque to the planner. */
  readonly state: unknown;
}

export type PreflightStationStatus =
  "done" | "failed" | "skipped" | "blocked" | "pending" | "current";

/** One planned station's result, taken from the chapter run report. */
export interface PreflightStationResult {
  readonly segment: number;
  readonly station: number;
  readonly section: string;
  readonly action: string | null;
  /** Display name resolved by the report; never used as a data key. */
  readonly target: string | null;
  readonly result: PreflightStationStatus;
  readonly reason: string | null;
  readonly ms: number | null;
}

/** The ending event's flag check, reusing the executor's `verifyChapterGoal` result. */
export interface PreflightGoalResult {
  readonly status: "met" | "unmet" | "unavailable";
  readonly detail: string;
}

export interface PreflightRequest {
  readonly plan: ChapterPlan;
  readonly start: PreflightStart;
  /** Omitted uses `DEFAULT_PREFLIGHT_TIMEOUT_MS`. */
  readonly timeoutMs?: number;
}

export interface PreflightResult {
  /** True only for a finished run, every station done, no fallback, and a verified goal. */
  readonly ok: boolean;
  readonly stations: readonly PreflightStationResult[];
  readonly goal: PreflightGoalResult;
  /** Blocking Chinese lines, one per problem. */
  readonly problems: readonly string[];
  /** Non-blocking Chinese lines; they do not stop the submission. */
  readonly warnings: readonly string[];
  readonly timeout: boolean;
  readonly durationMs: number;
}

/** Implemented by `host`; the plugin submits only through this seam. */
export interface ChapterPreflight {
  run(request: PreflightRequest, signal?: AbortSignal): Promise<PreflightResult>;
}

const PREFLIGHT_STATION = /第 \d+ 段第 \d+ 站/u;

function failureReasons(text: string): ReadonlyMap<string, string> {
  const reasons = new Map<string, string>();
  for (const line of text.split("\n")) {
    const where = PREFLIGHT_STATION.exec(line)?.[0];
    const marker = "：失败，";
    const start = line.indexOf(marker);
    if (where === undefined || start < 0 || reasons.has(where)) continue;
    reasons.set(where, line.slice(start + marker.length));
  }
  return reasons;
}

function stationErrorText(reason: string | undefined): string {
  if (reason === undefined) {
    return "station-error（执行异常，但报告没有关联出具体原因；先看同站失败行，不要用 turnBack 跳过）";
  }
  const advice = /假游戏不支持|还没实现/u.test(reason)
    ? "这是假游戏或脚本支持的缺口，换 do、改 turnBack 或反复重试都不能绕过，应保留此原因交开发修复"
    : "按这个原因修正该站的目标引用、动作或先后顺序，再重新提交";
  return `station-error；具体原因：${reason}。${advice}`;
}

/** Add the station's real exception to generic fallback codes without hiding simulator gaps. */
export function clarifyPreflightText(text: string): string {
  const reasons = failureReasons(text);
  return text
    .split("\n")
    .map((line) => {
      if (line.includes("station-error")) {
        const where = PREFLIGHT_STATION.exec(line)?.[0];
        const reason = where === undefined ? undefined : reasons.get(where);
        return line.replaceAll("station-error", stationErrorText(reason));
      }
      if (line.includes("章目标没有核对通过（unavailable）")) {
        return `${line}。先处理前面的站点失败或假游戏数据缺口；收尾旗标不可读不是靠新 do 或 turnBack 能解决的`;
      }
      return line;
    })
    .join("\n");
}

export interface PreflightEnvironment {
  readonly data: GameData;
  readonly graph: FlagGraph | null;
}

/** Built after the static gate loaded game data and the flag graph. */
export type PreflightFactory = (environment: PreflightEnvironment) => ChapterPreflight;
