/**
 * In-segment station order (docs/game-split.md §3.6 `runSegment` retries/optional skips,
 * §4 `runner`, §5 task J and §7 item 1). The chapter tree is chapter → segment → station;
 * this module owns only the segment loop: preparation, station order, bounded retries for a
 * required station, optional-station skips, and returning a structured stop. Chapter fallback,
 * resuming and reports are task K.
 */

import type { PlanStation, SegmentPlan } from "../plan/index.ts";
import { prepareSegment } from "./prepare.ts";
import { shouldRetry } from "./policy.ts";
import { runStation } from "./station.ts";
import { withSegment } from "./context.ts";
import type {
  SegmentOutcome,
  StationOutcome,
  StationRun,
  StationSkipped,
  RunnerContext,
} from "./types.ts";
import { skipped } from "./types.ts";

function skipOf(result: StationOutcome): StationSkipped {
  if (result.kind === "skipped") return result;
  return skipped(
    result.kind === "failed" ? result.reason : "station-error",
    `可选站做不成:${result.detail}`,
  );
}

function logContext(
  context: RunnerContext,
  segment: SegmentPlan,
  station: PlanStation,
): {
  readonly chapter: number | null;
  readonly segment: number;
  readonly section: string;
  readonly station: number;
} {
  return {
    chapter: context.chapter ?? null,
    segment: segment.index,
    section: segment.section,
    station: station.index,
  };
}

export interface SegmentRunOptions {
  /** Awaited before each station starts (excluding the first when already gated by chapter). */
  readonly beforeStation?: (
    at: { readonly segment: number; readonly station: number },
    signal?: AbortSignal,
  ) => Promise<void>;
  readonly signal?: AbortSignal;
  /** True when the chapter loop already awaited `beforeStation` for this segment's first station. */
  readonly firstStationGated?: boolean;
}

/**
 * Run one segment's stations in plan order. A required station's retryable failure is retried
 * up to the policy's count; an optional failure becomes a skip and the next station runs. A
 * needs-handling result (game over, unanswered option, off-plan) stops the segment without
 * retrying; the chapter layer decides what to do next.
 *
 * `C:912`: a station's failure is not silently turned into a recovery skip. The fallback log
 * line and the returned failure keep the reason visible to task K.
 */
export async function runSegment(
  context: RunnerContext,
  segment: SegmentPlan,
  options: SegmentRunOptions = {},
): Promise<SegmentOutcome> {
  const stationContext = withSegment(context, segment);
  context.log.record({
    type: "segment.start",
    chapter: context.chapter ?? null,
    segment: segment.index,
    section: segment.section,
    note: segment.goal,
  });
  const prep = await prepareSegment(context, segment);
  const stations: StationRun[] = [];
  for (const [position, station] of segment.stations.entries()) {
    if (
      options.beforeStation !== undefined &&
      !(position === 0 && options.firstStationGated === true)
    ) {
      await options.beforeStation(
        { segment: segment.index, station: station.index },
        options.signal,
      );
      if (options.signal?.aborted === true) {
        const error = new Error("站前闸门等待期间收到取消");
        error.name = "AbortError";
        throw error;
      }
    }
    let attempts = 0;
    let result: StationOutcome;
    // 11-24 live: the pirate ship scene (a story station) ends in the helm offer, a choice the
    // plan answers in its very next `choose` station. That is a hand-over, not a block; the
    // station turns it into done so its own end line is not written as blocked.
    const next = segment.stations[position + 1];
    do {
      attempts += 1;
      result = await runStation(stationContext, station, {
        ...(next?.do === "choose" ? { handoffTo: next } : {}),
      });
      if (!shouldRetry(station, result, attempts, context.policy)) break;
      context.log.record({
        type: "fallback",
        ...logContext(context, segment, station),
        kind: "retry",
        attempt: attempts,
        reason: result.reason,
        note: result.detail,
      });
      if (context.policy.retryDelayMs > 0) await context.io.sleep(context.policy.retryDelayMs);
    } while (attempts <= context.policy.retries + 1);

    if (result.kind === "failed" && station.optional) {
      result = skipOf(result);
      context.log.record({
        type: "fallback",
        ...logContext(context, segment, station),
        kind: "skip",
        attempt: attempts,
        reason: result.reason,
        note: result.detail,
      });
    }
    const run: StationRun = { station, result, attempts };
    stations.push(run);
    if (result.kind === "needs-handling") {
      context.log.record({
        type: "segment.end",
        chapter: context.chapter ?? null,
        segment: segment.index,
        section: segment.section,
        status: "blocked",
        result: "blocked",
        note: result.detail,
        station: station.index,
      });
      return { kind: "needs-handling", prep, stations, needs: run };
    }
    if (result.kind === "failed") {
      context.log.record({
        type: "fallback",
        ...logContext(context, segment, station),
        kind: "stop",
        attempt: attempts,
        reason: result.reason,
        note: result.detail,
      });
      context.log.record({
        type: "segment.end",
        chapter: context.chapter ?? null,
        segment: segment.index,
        section: segment.section,
        status: "failed",
        result: "failed",
        note: result.detail,
        station: station.index,
      });
      return { kind: "failed", prep, stations, failed: run };
    }
  }
  context.log.record({
    type: "segment.end",
    chapter: context.chapter ?? null,
    segment: segment.index,
    section: segment.section,
    status: "done",
    result: "done",
    note: `完成 ${stations.length} 站`,
  });
  return { kind: "done", prep, stations };
}
