import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { join } from "node:path";
import { isRecord } from "../../../src/shared/index.ts";
import type { ChapterPlan, ChapterProgress, SegmentPlan } from "../../../src/runner/index.ts";
import { isChapterPlan, validateChapterPlan } from "../../../src/runner/index.ts";

const VALID_PLAN = join(
  import.meta.dirname,
  "..",
  "..",
  "fixtures",
  "runner",
  "plan",
  "valid-plan.json",
);

export async function validPlanValue(): Promise<Record<string, unknown>> {
  const parsed: unknown = JSON.parse(await readFile(VALID_PLAN, "utf8"));
  assert.ok(isRecord(parsed));
  return parsed;
}

export async function validPlan(): Promise<ChapterPlan> {
  const parsed = await validPlanValue();
  const validation = validateChapterPlan(parsed);
  assert.ok(validation.ok, validation.problems.join("\n"));
  assert.ok(isChapterPlan(parsed));
  return parsed;
}

export function segmentOf(plan: Record<string, unknown>, index = 0): Record<string, unknown> {
  assert.ok(Array.isArray(plan.segments));
  const segment: unknown = (plan.segments as unknown[])[index];
  assert.ok(isRecord(segment));
  return segment;
}

export function stationOf(
  plan: Record<string, unknown>,
  stationIndex: number,
  segmentIndex = 0,
): Record<string, unknown> {
  const segment = segmentOf(plan, segmentIndex);
  assert.ok(Array.isArray(segment.stations));
  const station: unknown = (segment.stations as unknown[])[stationIndex];
  assert.ok(isRecord(station));
  return station;
}

export function firstSegment(plan: ChapterPlan): SegmentPlan {
  const segment = plan.segments[0];
  assert.ok(segment !== undefined);
  return segment;
}

export function progressOf(plan: ChapterPlan): ChapterProgress {
  return {
    game: "ff5",
    chapter: plan.chapter,
    goal: plan.goal,
    revision: 1,
    startedAt: "2026-01-01T00:00:00.000Z",
    updatedAt: "2026-01-01T00:01:00.000Z",
    finishedAt: null,
    status: "running",
    segment: 0,
    segments: plan.segments.map((segment) => ({
      section: segment.section,
      stations: segment.stations.map((station, index) => ({
        index,
        target: station.target,
        do: station.do,
        status: index === 0 ? ("current" as const) : ("pending" as const),
        note: index === 0 ? "正在执行测试站" : "",
      })),
    })),
    fallbacks: [],
    previousException: null,
  };
}
