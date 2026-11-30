import assert from "node:assert/strict";
import { mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";
import {
  CHAPTER_RANGES,
  chapterByNumber,
  chapterForSection,
  chapterSections,
  chapterTitle,
  currentChapter,
  loadChapterTitle,
  readCurrentChapter,
} from "../../../src/planner/index.ts";
import { writeChapterProgress, type ChapterProgress } from "../../../src/runner/index.ts";

const FIXTURES = join(import.meta.dirname, "..", "..", "fixtures", "planner", "chapters");
const GUIDE_ENV: NodeJS.ProcessEnv = { FFPR_DEPS: join(FIXTURES, "deps") };

function progressOf(chapter: number, status: ChapterProgress["status"]): ChapterProgress {
  const done = status === "done";
  return {
    game: "ff5",
    chapter,
    goal: "编造的章目标",
    revision: 1,
    startedAt: "2026-11-23T00:00:00.000Z",
    updatedAt: "2026-11-23T00:10:00.000Z",
    finishedAt: done ? "2026-11-23T00:10:00.000Z" : null,
    status,
    segment: 0,
    segments: [],
    fallbacks: [],
    previousException: null,
  };
}

async function temporaryDirectory(context: test.TestContext): Promise<string> {
  const directory = await mkdtemp(join(tmpdir(), "ffpr-chapters-"));
  context.after(async () => {
    await rm(directory, { recursive: true, force: true });
  });
  return directory;
}

void test("23 章的节号范围与旧表一致，1–75 完整、连续、不重叠", () => {
  assert.deepEqual(
    CHAPTER_RANGES.map((range) => [range.chapter, range.from, range.to]),
    [
      [1, 1, 3],
      [2, 4, 7],
      [3, 8, 10],
      [4, 11, 14],
      [5, 15, 16],
      [6, 17, 20],
      [7, 21, 23],
      [8, 24, 25],
      [9, 26, 27],
      [10, 28, 31],
      [11, 32, 33],
      [12, 34, 36],
      [13, 37, 40],
      [14, 41, 44],
      [15, 45, 47],
      [16, 48, 51],
      [17, 52, 53],
      [18, 54, 58],
      [19, 59, 61],
      [20, 62, 64],
      [21, 65, 67],
      [22, 68, 71],
      [23, 72, 75],
    ],
  );
  const covered = CHAPTER_RANGES.flatMap((range) => chapterSections(range));
  assert.deepEqual(
    covered,
    Array.from({ length: 75 }, (_, index) => index + 1),
  );
  for (const range of CHAPTER_RANGES) {
    assert.ok(range.from <= range.to);
    assert.equal(chapterForSection(range.from), range);
    assert.equal(chapterForSection(range.to), range);
  }
});

void test("某节属于第几章，序和结局不属于任何章", () => {
  assert.deepEqual(chapterForSection(4), { chapter: 2, from: 4, to: 7 });
  assert.deepEqual(chapterForSection(27), { chapter: 9, from: 26, to: 27 });
  assert.deepEqual(chapterForSection(75), { chapter: 23, from: 72, to: 75 });
  assert.equal(chapterForSection(0), null);
  assert.equal(chapterForSection(76), null);
  assert.equal(chapterForSection(1.5), null);
});

void test("某章包含哪些节，未知章没有节", () => {
  assert.deepEqual(chapterSections(1), [1, 2, 3]);
  assert.deepEqual(chapterSections(5), [15, 16]);
  assert.deepEqual(chapterSections(23), [72, 73, 74, 75]);
  assert.deepEqual(chapterSections(24), []);
  assert.deepEqual(chapterByNumber(24), null);
});

void test("章名从自编的攻略缓存读第一节和最后一节标题", async () => {
  const chapter = chapterByNumber(9);
  assert.ok(chapter);
  assert.equal(await loadChapterTitle(chapter, { env: GUIDE_ENV }), "Test Shrine → Test Cave");
  const first = chapterByNumber(1);
  assert.ok(first);
  assert.equal(await loadChapterTitle(first, { env: GUIDE_ENV }), "Test Place 1 → Test Place 3");
});

void test("攻略缓存缺失时章名返回中文范围说明而不抛错", async () => {
  const chapter = chapterByNumber(9);
  assert.ok(chapter);
  assert.equal(
    await loadChapterTitle(chapter, { env: { FFPR_DEPS: join(FIXTURES, "missing-deps") } }),
    "第 9 章(攻略第 26–27 节)",
  );
  assert.equal(chapterTitle(chapter, null), "第 9 章(攻略第 26–27 节)");
});

void test("当前章没有进度时是第 1 章，进行中的章是它自己", () => {
  assert.deepEqual(currentChapter(null), { chapter: 1, from: 1, to: 3 });
  assert.deepEqual(currentChapter(progressOf(5, "running")), { chapter: 5, from: 15, to: 16 });
  assert.deepEqual(currentChapter(progressOf(9, "blocked")), { chapter: 9, from: 26, to: 27 });
});

void test("当前章的上一章完成后是下一章，最后一章完成后没有下一章", () => {
  assert.deepEqual(currentChapter(progressOf(5, "done")), { chapter: 6, from: 17, to: 20 });
  assert.equal(currentChapter(progressOf(23, "done")), null);
});

void test("readCurrentChapter 读章进度文件，没有文件时按第 1 章", async (context) => {
  const directory = await temporaryDirectory(context);
  const path = join(directory, "chapter-progress-ff5.json");
  assert.deepEqual(await readCurrentChapter("ff5", path), {
    chapter: 1,
    from: 1,
    to: 3,
  });
  await writeChapterProgress("ff5", progressOf(5, "done"), path);
  assert.deepEqual(await readCurrentChapter("ff5", path), { chapter: 6, from: 17, to: 20 });
});
