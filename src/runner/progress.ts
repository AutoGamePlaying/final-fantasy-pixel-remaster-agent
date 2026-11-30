/**
 * Chapter progress state and its one writer (docs/game-split.md §3.6 file writes, §4
 * `runner/progress`, §5 task K and §7 item 6). Progress is scoped to one chapter run: the v2
 * plan supplies every station row up front, and only this module changes a row's status. The
 * atomic file write itself stays in `runner/plan/store.writeChapterProgress`.
 *
 * The old `chapter-execute.ts` kept `ChapterProgress` as a mutable object and wrote it from
 * several closures; a crash between two writes could leave a station labelled done before it
 * ran. Here every transition returns a new value and the caller persists it after the station
 * event, so a later resume can trust each done/skipped row (11-11: blanket done notes are not
 * trusted; see `trustedStation`).
 */

import type { ChapterPlan, ChapterProgress, StationTarget } from "./plan/index.ts";
import { chapterProgressPath, writeChapterProgress } from "./plan/index.ts";

/** The old run wrote this note when it marked every station done without running them. */
export const BLANKET_DONE_NOTE = "之前的运行已完成";

export type ProgressStationStatus =
  ChapterProgress["segments"][number]["stations"][number]["status"];

export interface ProgressStartOptions {
  readonly game: string;
  readonly now: string;
  readonly revision?: number;
}

function cloneTarget(target: StationTarget): StationTarget {
  return structuredClone(target);
}

/** Stable identity of a v2 target; display names may change without changing the station. */
export function targetKey(target: StationTarget): string {
  switch (target.kind) {
    case "map":
      return `map:${target.mapId}`;
    case "event":
    case "npc":
      return `${target.kind}:${target.mapId}:${target.file}#${target.entityId}`;
    case "chest":
      return `chest:${target.mapId}:${target.flagId}`;
    case "hiddenItem":
      return [
        "hiddenItem",
        target.mapId,
        target.flagId ?? "",
        target.cell?.join(",") ?? "",
        target.contentId ?? "",
      ].join(":");
    case "shop":
      return `shop:${target.shopId}`;
    case "boss":
      return `boss:${target.groupId}`;
    case "exit":
      return `exit:${target.mapId}:${target.cell.join(",")}:${target.toMap ?? ""}:${
        target.toPoint ?? ""
      }`;
    case "savePoint":
      return `savePoint:${target.mapId}:${target.cell.join(",")}`;
    case "restorePoint":
      return `restorePoint:${target.mapId}:${target.cell.join(",")}`;
  }
}

export function stationKey(target: StationTarget, action: string): string {
  return `${action}:${targetKey(target)}`;
}

/** A new chapter run: every station pending, no fallback recorded yet. */
export function newChapterProgress(
  plan: ChapterPlan,
  options: ProgressStartOptions,
): ChapterProgress {
  return {
    game: options.game,
    chapter: plan.chapter,
    goal: plan.goal,
    revision: options.revision ?? 1,
    startedAt: options.now,
    updatedAt: options.now,
    finishedAt: null,
    status: "running",
    segment: 0,
    segments: plan.segments.map((segment) => ({
      section: segment.section,
      stations: segment.stations.map((station) => ({
        index: station.index,
        target: cloneTarget(station.target),
        do: station.do,
        status: "pending",
        note: "",
      })),
    })),
    fallbacks: [],
    previousException: null,
  };
}

/**
 * A station is only trusted as finished when its status says so and it has a real note. Empty
 * notes and the old blanket note are deliberately not enough after a crash (11-11 live).
 */
export function trustedStation(
  station: ChapterProgress["segments"][number]["stations"][number],
): boolean {
  if (station.status !== "done" && station.status !== "skipped") return false;
  const note = station.note.trim();
  return note !== "" && note !== BLANKET_DONE_NOTE;
}

export interface PlanMismatch {
  readonly ok: boolean;
  readonly problems: readonly string[];
}

/**
 * A progress file belongs to exactly one plan. A changed goal, section, station target or
 * action is a different plan, so resuming it would pair completed rows with other work. The
 * caller must start over with `abandon` or submit a matching plan.
 */
export function compareProgressToPlan(progress: ChapterProgress, plan: ChapterPlan): PlanMismatch {
  const problems: string[] = [];
  if (progress.chapter !== plan.chapter) {
    problems.push(`章号 ${progress.chapter} ≠ 计划第 ${plan.chapter} 章`);
  }
  if (progress.goal !== plan.goal) problems.push("章目标文字变了");
  if (progress.segments.length !== plan.segments.length) {
    problems.push(`段数 ${progress.segments.length} ≠ 计划的 ${plan.segments.length}`);
  }
  const count = Math.min(progress.segments.length, plan.segments.length);
  for (let segment = 0; segment < count; segment += 1) {
    const old = progress.segments[segment];
    const next = plan.segments[segment];
    if (old === undefined || next === undefined) continue;
    if (old.section !== next.section) {
      problems.push(`第 ${segment + 1} 段节名「${old.section}」≠「${next.section}」`);
    }
    if (old.stations.length !== next.stations.length) {
      problems.push(`第 ${segment + 1} 段站数 ${old.stations.length} ≠ ${next.stations.length}`);
      continue;
    }
    for (let station = 0; station < old.stations.length; station += 1) {
      const seen = old.stations[station];
      const planned = next.stations[station];
      if (seen === undefined || planned === undefined) continue;
      if (seen.do !== planned.do) {
        problems.push(`第 ${segment + 1} 段第 ${station + 1} 站动作 ${seen.do} ≠ ${planned.do}`);
      }
      if (targetKey(seen.target) !== targetKey(planned.target)) {
        problems.push(`第 ${segment + 1} 段第 ${station + 1} 站目标变了`);
      }
    }
  }
  return { ok: problems.length === 0, problems };
}

/** The first station a normal resume must execute, or null when every station finished. */
export function firstUnfinishedStation(
  progress: ChapterProgress,
): { readonly segment: number; readonly station: number } | null {
  for (let segment = 0; segment < progress.segments.length; segment += 1) {
    const row = progress.segments[segment];
    if (row === undefined) continue;
    for (let station = 0; station < row.stations.length; station += 1) {
      const entry = row.stations[station];
      if (entry !== undefined && !trustedStation(entry)) return { segment, station };
    }
  }
  return null;
}

function replaceStation(
  progress: ChapterProgress,
  segment: number,
  station: number,
  update: (
    entry: ChapterProgress["segments"][number]["stations"][number],
  ) => ChapterProgress["segments"][number]["stations"][number],
  now: string,
): ChapterProgress {
  const rows = progress.segments.map((row, rowIndex) =>
    rowIndex === segment
      ? {
          ...row,
          stations: row.stations.map((entry, stationIndex) =>
            stationIndex === station ? update(entry) : entry,
          ),
        }
      : row,
  );
  return { ...progress, segments: rows, updatedAt: now };
}

export function markStation(
  progress: ChapterProgress,
  segment: number,
  station: number,
  status: ProgressStationStatus,
  note: string,
  now: string,
): ChapterProgress {
  return replaceStation(progress, segment, station, (entry) => ({ ...entry, status, note }), now);
}

export function markResumed(progress: ChapterProgress, now: string): ChapterProgress {
  return {
    ...progress,
    status: "running",
    finishedAt: null,
    updatedAt: now,
    blockedText: undefined,
    previousException:
      progress.status === "blocked" && progress.blockedText !== undefined
        ? { kind: "other", detail: progress.blockedText }
        : progress.previousException,
  };
}

export function blockChapter(
  progress: ChapterProgress,
  blockedText: string,
  now: string,
): ChapterProgress {
  return {
    ...progress,
    status: "blocked",
    blockedText,
    finishedAt: now,
    updatedAt: now,
  };
}

export function finishChapter(progress: ChapterProgress, now: string): ChapterProgress {
  return { ...progress, status: "done", finishedAt: now, updatedAt: now };
}

export function abortChapter(
  progress: ChapterProgress,
  detail: string,
  now: string,
): ChapterProgress {
  return {
    ...progress,
    status: "aborted",
    blockedText: detail,
    finishedAt: now,
    updatedAt: now,
  };
}

export function addFallback(progress: ChapterProgress, line: string): ChapterProgress {
  const value = line.trim();
  if (value === "" || progress.fallbacks.includes(value)) return progress;
  return { ...progress, fallbacks: [...progress.fallbacks, value] };
}

/** Save one chapter progress file through the plan store's atomic writer. */
export async function saveChapterProgress(
  game: string,
  progress: ChapterProgress,
  path: string | undefined,
  signal?: AbortSignal,
): Promise<void> {
  await writeChapterProgress(game, progress, path ?? chapterProgressPath(game), signal);
}
