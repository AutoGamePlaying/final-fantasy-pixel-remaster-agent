/**
 * The FF5 chapter table: the walkthrough's 77 sections (0 is the prologue, 76 the ending)
 * grouped into the 23 chapters planned one at a time. It corresponds to
 * docs/migration-plan.md §2 principle 3, §3 and M7; ported from
 * ../FFPR-Agent/dsh/src/engine/plan/chapters.ts.
 *
 * The section ranges are this project's design data, not guide text, so they may live in code.
 * 11-11: the user fixed one chapter as everything up to the next story milestone, so the model
 * plans a whole chapter once instead of patching one section at a time. A chapter's title is the
 * first section's title → the last section's title, read at run time from the guide cache by
 * planner/guide; without the cache the fallback names the range instead of inventing a place name.
 *
 * 11-11: old facts.ts `chooseDefaultSection` is deliberately not migrated. It picked the first
 * unfinished route-book section covering the party's map, because standing in a finished shrine
 * still needed the next plan and "no current section" must not make the facts sheet fail. The
 * stage layer's route book is not migrated (docs/migration-plan.md §5), so there is no route
 * order to pick from; runner/plan's chapter progress records how far execution actually got.
 */

import { loadGuide, type Guide } from "./guide/index.ts";
import { chapterProgressPath, readChapterProgress, type ChapterProgress } from "../runner/index.ts";

/** One chapter's inclusive, 1-based walkthrough section indexes. */
export interface ChapterRange {
  /** 1-based chapter number. */
  readonly chapter: number;
  readonly from: number;
  readonly to: number;
}

/** The 23 chapter ranges, in walkthrough order; both ends are inclusive section indexes. */
export const CHAPTER_RANGES: readonly ChapterRange[] = [
  { chapter: 1, from: 1, to: 3 },
  { chapter: 2, from: 4, to: 7 },
  { chapter: 3, from: 8, to: 10 },
  { chapter: 4, from: 11, to: 14 },
  { chapter: 5, from: 15, to: 16 },
  { chapter: 6, from: 17, to: 20 },
  { chapter: 7, from: 21, to: 23 },
  { chapter: 8, from: 24, to: 25 },
  { chapter: 9, from: 26, to: 27 },
  { chapter: 10, from: 28, to: 31 },
  { chapter: 11, from: 32, to: 33 },
  { chapter: 12, from: 34, to: 36 },
  { chapter: 13, from: 37, to: 40 },
  { chapter: 14, from: 41, to: 44 },
  { chapter: 15, from: 45, to: 47 },
  { chapter: 16, from: 48, to: 51 },
  { chapter: 17, from: 52, to: 53 },
  { chapter: 18, from: 54, to: 58 },
  { chapter: 19, from: 59, to: 61 },
  { chapter: 20, from: 62, to: 64 },
  { chapter: 21, from: 65, to: 67 },
  { chapter: 22, from: 68, to: 71 },
  { chapter: 23, from: 72, to: 75 },
];

/** The chapter containing a walkthrough section index; 0 and 76 are outside every chapter. */
export function chapterForSection(index: number): ChapterRange | null {
  if (!Number.isInteger(index)) return null;
  return CHAPTER_RANGES.find((range) => index >= range.from && index <= range.to) ?? null;
}

/** A chapter by its 1-based number (1–23). */
export function chapterByNumber(chapter: number): ChapterRange | null {
  return CHAPTER_RANGES.find((range) => range.chapter === chapter) ?? null;
}

/** Every section index of a chapter, in order; an unknown chapter has none. */
export function chapterSections(chapter: number | ChapterRange): readonly number[] {
  const range = typeof chapter === "number" ? chapterByNumber(chapter) : chapter;
  if (range === null) return [];
  return Array.from({ length: range.to - range.from + 1 }, (_, offset) => range.from + offset);
}

function guideTitle(guide: Guide | null | undefined, index: number): string | null {
  const title = guide?.walkthrough[index]?.title;
  return title === undefined || title.trim() === "" ? null : title.trim();
}

/**
 * The chapter title: the first section's title → the last section's. Without the guide (tests,
 * a missing `.deps`) the fallback names the range instead of inventing a place name.
 */
export function chapterTitle(chapter: ChapterRange, guide: Guide | null | undefined): string {
  const first = guideTitle(guide, chapter.from);
  const last = guideTitle(guide, chapter.to);
  if (first !== null && last !== null) {
    return first === last ? first : `${first} → ${last}`;
  }
  if (first !== null) return first;
  if (last !== null) return last;
  return `第 ${chapter.chapter} 章(攻略第 ${chapter.from}–${chapter.to} 节)`;
}

export interface LoadChapterTitleOptions {
  readonly game?: string;
  readonly env?: NodeJS.ProcessEnv;
  readonly signal?: AbortSignal;
}

/**
 * The chapter title from the cached guide. A missing cache is normal before the download: the
 * fallback describes the range and no error is raised. A malformed cache still raises, like
 * every other guide read.
 */
export async function loadChapterTitle(
  chapter: ChapterRange,
  options: LoadChapterTitleOptions = {},
): Promise<string> {
  const { guide } = await loadGuide(options.game ?? "ff5", {
    env: options.env,
    signal: options.signal,
  });
  return chapterTitle(chapter, guide);
}

/**
 * The chapter to plan now, from runner/plan's chapter progress: a finished chapter means the
 * next one, any in-progress chapter (running, blocked, exception, aborted) means itself, and no
 * progress means chapter 1. After chapter 23 is done there is no next chapter, so `null`.
 */
export function currentChapter(progress: ChapterProgress | null): ChapterRange | null {
  if (progress === null) return chapterByNumber(1);
  if (progress.status === "done") return chapterByNumber(progress.chapter + 1);
  return chapterByNumber(progress.chapter);
}

/** Read the chapter progress file and return the chapter to plan now. */
export async function readCurrentChapter(
  game: string,
  path = chapterProgressPath(game),
  signal?: AbortSignal,
): Promise<ChapterRange | null> {
  return currentChapter(await readChapterProgress(game, path, signal));
}
