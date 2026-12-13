/**
 * Chapter execution: one plan, segments in order, chapter-level fallbacks, a durable
 * checkpoint after every station, and resuming from the same plan (docs/game-split.md §3.6
 * `executeChapterPlan`, §4 `runner/chapter`, §5 task K and §7 item 1). The tree is chapter →
 * segment → station; this module only adds what lives above one segment: growth targets before
 * a segment, the pre-segment checkpoint, boss retries, segment tails after a failure, and the
 * one chapter/abort/blocked decision.
 *
 * `runSegment` logs `station.start`/`station.end` synchronously. The tracker below listens to
 * those lines and writes progress atomically after each one, so a crash after a station keeps
 * that station's completion (`C:788`, old resume walked out of the area when a met growth target
 * was re-run). No model interface is reachable from here.
 */

import { createMoveSession, recoverFromGameover } from "../skills/index.ts";
import type { ChapterPlan, ChapterProgress, SegmentPlan } from "./plan/index.ts";
import { validateChapterPlan } from "./plan/index.ts";
import type { RunEventInput, RunLogSink } from "./log.ts";
import {
  chapterLimits,
  checkpoint,
  grindForBoss,
  recoverGameover,
  returnToStop,
  type ChapterLimits,
  type GameoverRecover,
} from "./fallback.ts";
import {
  abortChapter,
  addFallback,
  blockChapter,
  finishChapter,
  markResumed,
  markStation,
  newChapterProgress,
  saveChapterProgress,
  trustedStation,
} from "./progress.ts";
import { resumeChapter, type ResumePosition } from "./resume.ts";
import { verifyChapterGoal } from "./goal.ts";
import {
  policyFromFallback,
  observe,
  runGrowth,
  runSegment,
  settleBattleBeforeStop,
  type RunnerContext,
} from "./station/index.ts";

const RETRYABLE_REASONS: ReadonlySet<string> = new Set([
  "unreachable",
  "no-path",
  "move-failed",
  "station-error",
  "read-failed",
]);

export interface StationGateAt {
  readonly segment: number;
  readonly station: number;
}

export interface ChapterOptions {
  readonly signal?: AbortSignal;
  readonly from?: ResumePosition | null;
  readonly abandon?: boolean;
  /** Test/host alternate progress file; omitted uses `runDir()/chapter-progress-<game>.json`. */
  readonly progressPath?: string;
  readonly limits?: Partial<ChapterLimits>;
  readonly now?: () => Date;
  /** Test seam; production loads slot 20 through `skills/menu/gameover`. */
  readonly recoverGameover?: GameoverRecover;
  readonly say?: (line: string) => void;
  /**
   * Optional pre-station gate awaited before every station starts (including the first station
   * and the first station of a resumed run). Aborting `signal` while waiting ends the chapter as
   * `aborted` without marking that station failed, so the next resume starts at the same station.
   */
  readonly beforeStation?: (at: StationGateAt, signal?: AbortSignal) => Promise<void>;
}

export interface ChapterBlocked {
  readonly segment: number;
  readonly station: number | null;
  readonly reason: string;
}

export interface ChapterRunResult {
  readonly status: "done" | "blocked" | "aborted";
  readonly progress: ChapterProgress;
  readonly blocked: ChapterBlocked | null;
  readonly detail: string;
  readonly resumed: boolean;
}

function errorText(error: unknown): string {
  return error instanceof Error ? error.message || error.name : String(error);
}

function isSignalAborted(signal: AbortSignal | undefined): boolean {
  return signal?.aborted === true;
}

function isAbort(error: unknown, signal: AbortSignal | undefined): boolean {
  if (isSignalAborted(signal)) return true;
  return error instanceof Error && (error.name === "AbortError" || error.name === "TimeoutError");
}

function tailSegment(segment: SegmentPlan, from: number): SegmentPlan {
  return from <= 0 ? segment : { ...segment, stations: segment.stations.slice(from) };
}

function sectionAt(plan: ChapterPlan, segment: number): string | null {
  return plan.segments[segment]?.section ?? null;
}

/** Maps a logged station result to the one progress status a resumed run trusts. */
function resultStatus(result: string | undefined): "done" | "failed" | "skipped" {
  if (result === "done") return "done";
  if (result === "skipped") return "skipped";
  return "failed";
}

/**
 * Progress written from the station events themselves. `record` is synchronous, so the status
 * is updated before the event goes to the real sink; the atomic file write is queued and
 * flushed before the chapter returns.
 */
class ChapterTracker implements RunLogSink {
  private readonly sink: RunLogSink;
  private readonly game: string;
  private readonly path: string | undefined;
  private readonly signal: AbortSignal | undefined;
  private readonly now: () => Date;
  private current: ChapterProgress;
  private queue: Promise<void> = Promise.resolve();
  private activeSegment: number | null = null;
  private activeStation: number | null = null;
  readonly warnings: string[] = [];

  constructor(options: {
    readonly sink: RunLogSink;
    readonly game: string;
    readonly path: string | undefined;
    readonly signal: AbortSignal | undefined;
    readonly now: () => Date;
    readonly progress: ChapterProgress;
  }) {
    this.sink = options.sink;
    this.game = options.game;
    this.path = options.path;
    this.signal = options.signal;
    this.now = options.now;
    this.current = options.progress;
  }

  get progress(): ChapterProgress {
    return this.current;
  }

  setProgress(progress: ChapterProgress): void {
    this.current = progress;
    this.schedule();
  }

  /**
   * Commit the terminal progress in `finish()` even when the run signal is already aborted, so
   * the on-disk file reflects `aborted`/`blocked`/`done` instead of failing with AbortError.
   */
  setFinalProgress(progress: ChapterProgress): void {
    this.current = progress;
    this.schedule(true);
  }

  record(input: RunEventInput): void {
    // Station helpers log chest/battle/heal/buy lines without the surrounding segment/station;
    // the report keys such a line by "?:?" and then counts it a second time. Fill the context
    // here, where the current station is known.
    const stationEvent =
      input.type === "chest" ||
      input.type === "battle" ||
      input.type === "heal" ||
      input.type === "buy" ||
      input.type === "level";
    const event: RunEventInput =
      stationEvent && (input.segment === undefined || input.segment === null)
        ? {
            ...input,
            segment: this.activeSegment,
            station: input.station ?? this.activeStation,
          }
        : input;
    this.apply(event);
    this.sink.record(event);
  }

  private stamp(): string {
    return this.now().toISOString();
  }

  private apply(event: RunEventInput): void {
    if (event.segment === null || event.segment === undefined) return;
    const segment = event.segment;
    if (event.type === "segment.start") {
      this.activeSegment = segment;
      this.activeStation = null;
      this.current = { ...this.current, segment };
      this.schedule();
      return;
    }
    if (event.station === null || event.station === undefined) return;
    const station = event.station;
    if (event.type === "station.start") {
      this.activeSegment = segment;
      this.activeStation = station;
      this.current = markStation(this.current, segment, station, "current", "", this.stamp());
      this.schedule();
      return;
    }
    if (event.type === "station.end") {
      this.current = markStation(
        this.current,
        segment,
        station,
        resultStatus(event.result),
        event.note ?? event.reason ?? "",
        this.stamp(),
      );
      this.schedule();
      return;
    }
    if (event.type === "fallback") {
      if (event.kind === "skip") {
        this.current = markStation(
          this.current,
          segment,
          station,
          "skipped",
          event.note ?? event.reason ?? "按兜底跳过",
          this.stamp(),
        );
      }
      const line = (event.note ?? event.reason ?? "").trim();
      if (line !== "") this.current = addFallback(this.current, line);
      this.schedule();
    }
  }

  /** Record a station status the segment loop did not log itself (forced `from`, blocks). */
  mark(
    segment: number,
    station: number,
    status: "pending" | "failed" | "skipped",
    note: string,
  ): void {
    this.current = markStation(this.current, segment, station, status, note, this.stamp());
    this.schedule();
  }

  /** Stations the forced `from` skipped; a normal resume leaves trusted rows alone. */
  markSkippedBefore(
    start: { readonly segment: number; readonly station: number },
    reason: string,
  ): void {
    for (let segment = 0; segment < this.current.segments.length; segment += 1) {
      const row = this.current.segments[segment];
      if (row === undefined) continue;
      for (let station = 0; station < row.stations.length; station += 1) {
        if (segment > start.segment || (segment === start.segment && station >= start.station)) {
          continue;
        }
        const entry = row.stations[station];
        if (entry === undefined || trustedStation(entry)) continue;
        this.current = markStation(this.current, segment, station, "skipped", reason, this.stamp());
      }
    }
    this.schedule();
  }

  private schedule(ignoreSignal = false): void {
    if (!ignoreSignal && this.signal?.aborted === true) return;
    this.queue = this.queue.then(async () => {
      if (!ignoreSignal && this.signal?.aborted === true) return;
      try {
        await saveChapterProgress(
          this.game,
          this.current,
          this.path,
          ignoreSignal ? undefined : this.signal,
        );
      } catch (error) {
        this.warnings.push(`章进度没写成：${errorText(error)}`);
      }
    });
  }

  async flush(): Promise<void> {
    await this.queue;
  }

  async persist(): Promise<void> {
    this.schedule();
    await this.flush();
  }
}

interface GrowthAttempt {
  readonly growth: ChapterPlan["growth"][number];
  readonly index: number;
  attempts: number;
  reason: string;
}

function pendingGrowthTargets(
  plan: ChapterPlan,
  segment: number,
  start: { readonly segment: number; readonly station: number },
): readonly {
  readonly growth: ChapterPlan["growth"][number];
  readonly index: number;
}[] {
  const out: { growth: ChapterPlan["growth"][number]; index: number }[] = [];
  for (let index = 0; index < plan.growth.length; index += 1) {
    const growth = plan.growth[index];
    if (growth?.before !== segment) continue;
    // A resumed run has already passed this boundary unless it stopped before the segment's
    // first station. Re-running a met target made the old run walk out of the cave (C:788).
    if (segment < start.segment) continue;
    if (segment === start.segment && start.station > 0) continue;
    out.push({ growth, index });
  }
  return out;
}

/**
 * Run one chapter from `progress` (or from scratch). `progress` is the file's decoded value,
 * already tied to the same game; this function never re-plans and never calls a model.
 */
export async function executeChapter(
  context: RunnerContext,
  plan: ChapterPlan,
  progress: ChapterProgress | null = null,
  options: ChapterOptions = {},
): Promise<ChapterRunResult> {
  const validation = validateChapterPlan(plan);
  if (!validation.ok) {
    throw new Error(`章计划没通过结构校验，不能执行：${validation.problems.join(";")}`);
  }
  const now = options.now ?? (() => new Date());
  const stamp = (): string => now().toISOString();
  const game = context.data.game;
  const limits = chapterLimits(plan, options.limits);
  const start = resumeChapter(plan, progress, {
    from: options.from ?? null,
    abandon: options.abandon === true,
  });
  const revision = (progress?.revision ?? 0) + 1;
  const base =
    progress === null || options.abandon === true
      ? newChapterProgress(plan, { game, now: stamp(), revision })
      : markResumed(progress, stamp());
  const tracker = new ChapterTracker({
    sink: context.log,
    game,
    path: options.progressPath,
    signal: options.signal,
    now,
    progress: {
      ...base,
      segment: Math.min(start.segment, Math.max(0, plan.segments.length - 1)),
    },
  });
  if (start.forced) {
    tracker.markSkippedBefore(
      start,
      `用 --from 从 ${start.segment + 1}:${start.station + 1} 开始，这站没有执行`,
    );
  }
  let chapterContext: RunnerContext = {
    ...context,
    chapter: plan.chapter,
    log: tracker,
    policy: {
      ...policyFromFallback(plan.fallback),
      retryDelayMs: context.policy.retryDelayMs,
    },
    ...(options.say === undefined ? {} : { say: options.say }),
  };
  const startedMs = context.io.now();
  tracker.record({
    type: "run.start",
    chapter: plan.chapter,
    segment: start.segment,
    section: sectionAt(plan, start.segment),
    note: plan.goal,
    count: plan.segments.length,
    modelCalls: 0,
    fallbacks: tracker.progress.fallbacks.length,
  });
  if (start.resumed || start.forced) {
    tracker.record({
      type: "resume",
      chapter: plan.chapter,
      segment: start.segment,
      section: sectionAt(plan, start.segment),
      from: start.station,
      skipped: [...start.skippedBefore],
      note: start.note,
    });
  }
  const finish = async (
    status: ChapterRunResult["status"],
    detail: string,
    blocked: ChapterBlocked | null,
  ): Promise<ChapterRunResult> => {
    // 11-24 live: a state read failed while a battle was still running. Every blocked/failed stop
    // and every non-cancel abort comes through here, so this is the one place that settles the
    // battle before the chapter freezes. A user cancellation does not start a new fight.
    let finalDetail = detail;
    let finalBlocked = blocked;
    if (status !== "done" && !(status === "aborted" && options.signal?.aborted === true)) {
      // Use the segment the tracker last entered; a catch may still carry `start.segment`.
      const current = tracker.progress.segment;
      const segmentIndex =
        plan.segments[current] === undefined ? (blocked?.segment ?? start.segment) : current;
      const settled = await settleBattleBeforeStop(
        chapterContext,
        plan.segments[segmentIndex] ?? null,
      );
      if (settled.detail !== "") {
        finalDetail = `${detail}${settled.detail}`;
        finalBlocked =
          finalBlocked === null
            ? null
            : { ...finalBlocked, reason: `${finalBlocked.reason}${settled.detail}` };
      }
    }
    const result = tracker.progress;
    if (status === "done") tracker.setFinalProgress(finishChapter(result, stamp()));
    else if (status === "aborted") {
      tracker.setFinalProgress(abortChapter(result, finalDetail, stamp()));
    } else {
      const tried =
        result.fallbacks.length === 0 ? "" : `；已试兜底：${result.fallbacks.join("；")}`;
      tracker.setFinalProgress(blockChapter(result, `${finalDetail}${tried}`, stamp()));
    }
    if (status === "blocked" && finalBlocked !== null) {
      tracker.record({
        type: "blocked",
        chapter: plan.chapter,
        segment: finalBlocked.segment,
        section: sectionAt(plan, finalBlocked.segment),
        station: finalBlocked.station,
        reason: finalBlocked.reason,
        note: finalDetail,
      });
    }
    tracker.record({
      type: "run.end",
      chapter: plan.chapter,
      segment: finalBlocked?.segment ?? start.segment,
      section: sectionAt(plan, finalBlocked?.segment ?? start.segment),
      station: finalBlocked?.station ?? null,
      status,
      ms: Math.max(0, context.io.now() - startedMs),
      fallbacks: tracker.progress.fallbacks.length,
      modelCalls: 0,
      note: finalDetail,
    });
    await tracker.flush();
    if (tracker.warnings.length > 0) {
      tracker.record({
        type: "warn",
        chapter: plan.chapter,
        note: tracker.warnings.join("；"),
      });
      await tracker.flush();
    }
    return {
      status,
      progress: tracker.progress,
      blocked: finalBlocked,
      detail: finalDetail,
      resumed: start.resumed || start.forced,
    };
  };
  const block = async (
    segment: number,
    station: number | null,
    reason: string,
  ): Promise<ChapterRunResult> => {
    if (station !== null) tracker.mark(segment, station, "failed", reason);
    return await finish("blocked", reason, { segment, station, reason });
  };
  const finishWithGoal = async (): Promise<ChapterRunResult> => {
    const goal = await verifyChapterGoal(chapterContext, plan);
    if (goal.status === "met") {
      return await finish(
        "done",
        `整章完成（${plan.segments.length} 段；章目标已核对：${goal.detail}）`,
        null,
      );
    }
    const segment = Math.max(0, plan.segments.length - 1);
    const prefix = goal.status === "unmet" ? "章目标没达成" : "章目标无法核对";
    return await block(segment, null, `${prefix}：${goal.detail}`);
  };

  let activeGateAt: StationGateAt | null = null;
  try {
    await tracker.persist();
    if (start.segment >= plan.segments.length) {
      return await finishWithGoal();
    }
    let segmentIndex = start.segment;
    let stationCursor = start.station;
    let routeRetries = 0;
    let bossTries = 0;
    const deferred = new Map<number, GrowthAttempt>();
    const gameoverRecoveries = new Map<string, number>();

    const runGrowthEntry = async (
      entry: {
        readonly growth: ChapterPlan["growth"][number];
        readonly index: number;
      },
      segmentIndex: number,
    ): Promise<string | null> => {
      const segment = plan.segments[segmentIndex];
      if (segment === undefined) return "成长目标找不到所在段";
      try {
        const outcome = await runGrowth(chapterContext, segment, entry.growth);
        if (outcome.kind === "done" || outcome.kind === "already-done") return null;
        return outcome.detail;
      } catch (error) {
        if (error instanceof Error && error.name === "AbortError") throw error;
        return errorText(error);
      }
    };

    const tryGrowthAt = async (segment: number): Promise<void> => {
      // Deferred growth from an earlier segment gets another bounded chance at each boundary.
      for (const [index, entry] of [...deferred]) {
        if (entry.attempts >= limits.growthRetries) continue;
        const reason = await runGrowthEntry(entry, segment);
        if (reason === null) {
          deferred.delete(index);
          tracker.record({
            type: "fallback",
            chapter: plan.chapter,
            segment,
            section: sectionAt(plan, segment),
            station: null,
            kind: "growth",
            reason: `成长目标 ${index + 1} 后面能刷了，已完成`,
            note: `成长目标 ${index + 1} 后面能刷了，已完成`,
          });
          continue;
        }
        entry.attempts += 1;
        entry.reason = reason;
        tracker.record({
          type: "fallback",
          chapter: plan.chapter,
          segment,
          section: sectionAt(plan, segment),
          station: null,
          kind: "defer-growth",
          attempt: entry.attempts,
          reason,
          note: `成长目标 ${index + 1} 再试还是不成：${reason}`,
        });
      }
      for (const entry of pendingGrowthTargets(plan, segment, start)) {
        if (deferred.has(entry.index)) continue;
        const reason = await runGrowthEntry(entry, segment);
        if (reason === null) continue;
        const attempt: GrowthAttempt = {
          growth: entry.growth,
          index: entry.index,
          attempts: 1,
          reason,
        };
        deferred.set(entry.index, attempt);
        tracker.record({
          type: "fallback",
          chapter: plan.chapter,
          segment,
          section: sectionAt(plan, segment),
          station: null,
          kind: "defer-growth",
          attempt: 1,
          reason,
          note: `成长目标 ${entry.index + 1} 没刷成，往后挪到下一段再试：${reason}`,
        });
      }
    };

    while (segmentIndex < plan.segments.length) {
      if (options.signal?.aborted === true) {
        return await finish("aborted", "收到取消，停在最后完成的站", {
          segment: segmentIndex,
          station: stationCursor,
          reason: "已取消",
        });
      }
      const segment = plan.segments[segmentIndex];
      if (segment === undefined) break;
      const firstStation = segment.stations[stationCursor];
      if (options.beforeStation !== undefined && firstStation !== undefined) {
        activeGateAt = { segment: segmentIndex, station: firstStation.index };
        await tracker.flush();
        await options.beforeStation(activeGateAt, options.signal);
        if (isSignalAborted(options.signal)) {
          return await finish("aborted", "收到取消，停在最后完成的站", {
            segment: activeGateAt.segment,
            station: activeGateAt.station,
            reason: "已取消",
          });
        }
        activeGateAt = null;
      }
      tracker.setProgress({ ...tracker.progress, segment: segmentIndex });
      await tryGrowthAt(segmentIndex);
      const ready = await checkpoint(chapterContext, plan, limits);
      if (ready.kind === "blocked") {
        return await block(segmentIndex, stationCursor, ready.detail);
      }
      if (ready.healed) {
        tracker.record({
          type: "fallback",
          chapter: plan.chapter,
          segment: segmentIndex,
          section: segment.section,
          station: stationCursor,
          kind: "heal",
          reason: ready.detail,
          note: ready.detail,
        });
      }
      const segmentGate =
        options.beforeStation === undefined
          ? undefined
          : async (at: StationGateAt, signal?: AbortSignal): Promise<void> => {
              activeGateAt = at;
              await tracker.flush();
              await options.beforeStation?.(at, signal);
              if (signal?.aborted !== true) {
                activeGateAt = null;
              }
            };
      const outcome = await runSegment(
        chapterContext,
        tailSegment(segment, stationCursor),
        segmentGate === undefined
          ? undefined
          : {
              beforeStation: segmentGate,
              ...(options.signal === undefined ? {} : { signal: options.signal }),
              firstStationGated: firstStation !== undefined,
            },
      );
      if (outcome.kind === "done") {
        segmentIndex += 1;
        stationCursor = 0;
        routeRetries = 0;
        bossTries = 0;
        continue;
      }
      if (outcome.kind === "needs-handling") {
        const run = outcome.needs;
        const station = run.station.index;
        if (run.result.kind === "needs-handling" && run.result.need === "gameover") {
          const key = `${segmentIndex}:${station}`;
          const recoveries = (gameoverRecoveries.get(key) ?? 0) + 1;
          gameoverRecoveries.set(key, recoveries);
          if (recoveries > limits.maxGameoverRecoveries) {
            return await block(segmentIndex, station, "游戏结束后连续读档仍没有恢复");
          }
          tracker.record({
            type: "fallback",
            chapter: plan.chapter,
            segment: segmentIndex,
            section: segment.section,
            station,
            kind: "gameover",
            reason: run.result.detail,
            note: `游戏结束，按 11-10 的规矩回到标题读 20 号档：${run.result.detail}`,
          });
          const recovered = await recoverGameover(
            chapterContext.io,
            options.recoverGameover ?? recoverFromGameover,
          );
          if (recovered.kind === "blocked") {
            return await block(segmentIndex, station, recovered.detail);
          }
          tracker.mark(segmentIndex, station, "pending", "游戏结束读档后从这里重跑");
          chapterContext = { ...chapterContext, session: createMoveSession() };
          stationCursor = station;
          continue;
        }
        return await block(
          segmentIndex,
          station,
          run.result.kind === "needs-handling"
            ? `站停在需要人处理的场面（${run.result.need}）：${run.result.detail}`
            : run.result.detail,
        );
      }
      const failedRun = outcome.failed;
      const planStation = failedRun.station;
      const stationIndex = planStation.index;
      const failureDetail = failedRun.result.detail;
      const failureReason =
        failedRun.result.kind === "failed" ? failedRun.result.reason : "station-error";
      if (planStation.do === "boss") {
        if (limits.bossTries <= bossTries) {
          return await block(
            segmentIndex,
            stationIndex,
            `首领站失败，兜底 ${bossTries} 次都没打赢：${failureDetail}`,
          );
        }
        tracker.record({
          type: "fallback",
          chapter: plan.chapter,
          segment: segmentIndex,
          section: segment.section,
          station: stationIndex,
          kind: "boss-retry",
          attempt: bossTries + 1,
          reason: failureDetail,
          note:
            `第 ${segmentIndex + 1} 段第 ${stationIndex + 1} 站首领没打赢，` +
            `按兜底刷级再打（第 ${bossTries + 1}/${limits.bossTries} 次）`,
        });
        const stopped = await observe(chapterContext.io);
        const bossStop =
          stopped.positionKnown && stopped.mapId !== null && stopped.cell !== null
            ? { mapId: stopped.mapId, cell: stopped.cell }
            : null;
        const firstHeal = await checkpoint(chapterContext, plan, limits);
        if (firstHeal.kind === "blocked") {
          return await block(segmentIndex, stationIndex, firstHeal.detail);
        }
        const ground = await grindForBoss(chapterContext, plan, segment, failedRun, limits);
        if (ground.kind === "blocked") {
          return await block(segmentIndex, stationIndex, ground.detail);
        }
        const secondHeal = await checkpoint(chapterContext, plan, limits);
        if (secondHeal.kind === "blocked") {
          return await block(segmentIndex, stationIndex, secondHeal.detail);
        }
        const back = await returnToStop(chapterContext.io, chapterContext, bossStop);
        if (back !== null) return await block(segmentIndex, stationIndex, back);
        bossTries += 1;
        stationCursor = stationIndex;
        chapterContext = { ...chapterContext, session: createMoveSession() };
        continue;
      }
      if (RETRYABLE_REASONS.has(failureReason) && routeRetries < limits.retries) {
        routeRetries += 1;
        tracker.record({
          type: "fallback",
          chapter: plan.chapter,
          segment: segmentIndex,
          section: segment.section,
          station: stationIndex,
          kind: "retry",
          attempt: routeRetries,
          reason: failureDetail,
          note:
            `第 ${segmentIndex + 1} 段第 ${stationIndex + 1} 站失败，` +
            `换新路线重试 ${routeRetries}/${limits.retries}`,
        });
        stationCursor = stationIndex;
        chapterContext = { ...chapterContext, session: createMoveSession() };
        continue;
      }
      if (planStation.optional && plan.fallback.skipOptional) {
        tracker.mark(segmentIndex, stationIndex, "skipped", `可选站做不成：${failureDetail}`);
        tracker.record({
          type: "fallback",
          chapter: plan.chapter,
          segment: segmentIndex,
          section: segment.section,
          station: stationIndex,
          kind: "skip",
          reason: failureDetail,
          note: `第 ${segmentIndex + 1} 段第 ${stationIndex + 1} 站可选，跳过：${failureDetail}`,
        });
        stationCursor = stationIndex + 1;
        continue;
      }
      return await block(segmentIndex, stationIndex, failureDetail);
    }
    for (const [index, entry] of deferred) {
      tracker.record({
        type: "warn",
        chapter: plan.chapter,
        segment: segmentIndex,
        section: sectionAt(plan, segmentIndex),
        note: `成长目标 ${index + 1} 到章末还没刷成，跳过：${entry.reason}`,
      });
    }
    const unfinished: string[] = [];
    for (let segment = 0; segment < tracker.progress.segments.length; segment += 1) {
      const row = tracker.progress.segments[segment];
      for (const station of row?.stations ?? []) {
        if (!trustedStation(station) && station.status !== "skipped") {
          unfinished.push(`第 ${segment + 1} 段第 ${station.index + 1} 站`);
        }
      }
    }
    if (unfinished.length > 0) {
      return await block(
        Math.min(segmentIndex, Math.max(0, plan.segments.length - 1)),
        null,
        `章末还有没完成的站：${unfinished.slice(0, 5).join("、")}`,
      );
    }
    return await finishWithGoal();
  } catch (error) {
    if (isAbort(error, options.signal)) {
      const at = activeGateAt ?? { segment: start.segment, station: start.station };
      return await finish("aborted", `执行被打断：${errorText(error)}`, {
        segment: at.segment,
        station: at.station,
        reason: errorText(error),
      });
    }
    return await block(start.segment, start.station, `执行器出错：${errorText(error)}`);
  }
}
