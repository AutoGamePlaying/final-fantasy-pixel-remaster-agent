/**
 * Where a chapter resumes from (docs/game-split.md §3.6 `chapterResumeFrom`/
 * `describeChapterResume`/`matchSegmentStations`, §4 `runner/resume`, §5 task K). Old progress
 * is paired with the v2 plan by stable target key plus action, never by a free-text `to` or an
 * array position alone. A changed plan is a hard error: the model planned once, and a resume
 * must execute that same plan (docs/migration-plan.md §2 principle 3). Starting over is an
 * explicit `abandon` decision by the host.
 *
 * `from` is the one deliberate override: the caller says which segment/station to run first.
 * Earlier stations are marked skipped by the chapter, with the reason visible in progress.
 */

import type { ChapterPlan, ChapterProgress } from "./plan/index.ts";
import { compareProgressToPlan, firstUnfinishedStation, trustedStation } from "./progress.ts";

export interface ResumePosition {
  /** Zero-based segment index. */
  readonly segment: number;
  /** Zero-based station index. */
  readonly station: number;
}

export interface ResumeOptions {
  readonly from?: ResumePosition | null;
  readonly abandon?: boolean;
}

export interface ChapterStart extends ResumePosition {
  readonly resumed: boolean;
  /** True when `from` explicitly overruled the recorded cursor. */
  readonly forced: boolean;
  /** Earlier stations in this run that the chapter should record as skipped. */
  readonly skippedBefore: readonly number[];
  readonly note: string;
}

/** Parse `"段:站"` with 1-based numbers, as shown in CLI help and reports. */
export function parseResumePosition(text: string): ResumePosition {
  const match = /^(\d+)\s*:\s*(\d+)$/u.exec(text.trim());
  if (match === null) {
    throw new Error(`--from 要写「段:站」两个从 1 开始的整数，收到「${text}」`);
  }
  const segment = Number(match[1]);
  const station = Number(match[2]);
  if (
    !Number.isSafeInteger(segment) ||
    !Number.isSafeInteger(station) ||
    segment < 1 ||
    station < 1
  ) {
    throw new Error(`--from 的段和站都要从 1 开始，收到「${text}」`);
  }
  return { segment: segment - 1, station: station - 1 };
}

function validateFrom(plan: ChapterPlan, from: ResumePosition): ResumePosition {
  const segment = plan.segments[from.segment];
  if (segment === undefined) {
    throw new Error(`--from 的段 ${from.segment + 1} 超出计划（共 ${plan.segments.length} 段）`);
  }
  if (from.station < 0 || from.station >= segment.stations.length) {
    throw new Error(
      `--from 的站 ${from.station + 1} 超出第 ${from.segment + 1} 段（共 ${
        segment.stations.length
      } 站）`,
    );
  }
  return from;
}

function describe(plan: ChapterPlan, start: ChapterStart): string {
  if (start.segment >= plan.segments.length) return "续跑:所有段都已完成";
  const segment = plan.segments[start.segment];
  const section = segment?.section ?? "?";
  const tail =
    start.skippedBefore.length === 0
      ? ""
      : `;先跳过本段第 ${start.skippedBefore.map((index) => index + 1).join("、")} 站`;
  return `续跑从第 ${start.segment + 1} 段「${section}」第 ${start.station + 1} 站开始${tail}`;
}

/**
 * Decide the first station of this run. With no progress (or `abandon`) a fresh run starts at
 * `from` or the first station; otherwise the recorded plan must match exactly and the first
 * unfinished station is the cursor. All stations before `from` in that segment become skips,
 * so a forced start cannot later look like work this plan completed.
 */
export function resumeChapter(
  plan: ChapterPlan,
  progress: ChapterProgress | null,
  options: ResumeOptions = {},
): ChapterStart {
  const from = options.from ?? null;
  if (progress !== null && !options.abandon) {
    const match = compareProgressToPlan(progress, plan);
    if (!match.ok) {
      throw new Error(
        `章进度和当前计划对不上，不能续跑（${match.problems.slice(0, 3).join("；")}）；` +
          "要用新计划重跑就加 --abandon 放弃旧进度",
      );
    }
  }
  const resumed = (progress !== null && !options.abandon) || from !== null;
  if (from !== null) {
    const start = validateFrom(plan, from);
    const skippedBefore = Array.from({ length: start.station }, (_value, index) => index);
    const base: ChapterStart = {
      segment: start.segment,
      station: start.station,
      resumed,
      forced: true,
      skippedBefore,
      note: "",
    };
    return { ...base, note: describe(plan, base) };
  }
  if (progress === null || options.abandon) {
    return {
      segment: 0,
      station: 0,
      resumed: false,
      forced: false,
      skippedBefore: [],
      note: "从头开始执行整章",
    };
  }
  if (progress.status === "done") {
    throw new Error(`第 ${plan.chapter} 章的进度已经完成；要重跑请加 --abandon`);
  }
  const next = firstUnfinishedStation(progress);
  if (next === null) {
    const base: ChapterStart = {
      segment: plan.segments.length,
      station: 0,
      resumed: true,
      forced: false,
      skippedBefore: [],
      note: "续跑:所有段都已完成",
    };
    return base;
  }
  const skippedBefore: number[] = [];
  for (let station = 0; station < next.station; station += 1) {
    const entry = progress.segments[next.segment]?.stations[station];
    if (entry !== undefined && !trustedStation(entry)) skippedBefore.push(station);
  }
  const base: ChapterStart = {
    segment: next.segment,
    station: next.station,
    resumed: true,
    forced: false,
    skippedBefore,
    note: "",
  };
  return { ...base, note: describe(plan, base) };
}
