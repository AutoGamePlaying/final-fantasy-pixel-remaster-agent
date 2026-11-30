import assert from "node:assert/strict";
import { mkdtemp, readFile, readdir, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";
import {
  CHAPTER_PLAN_HISTORY_LIMIT,
  ChapterDraftStore,
  ChapterPlanStore,
  chapterDraftPath,
  chapterPlanPath,
  chapterProgressPath,
  readChapterPlan,
  readChapterProgress,
  writeChapterProgress,
} from "../../../src/runner/index.ts";
import { firstSegment, progressOf, validPlan } from "./helpers.ts";

async function temporaryDirectory(context: test.TestContext): Promise<string> {
  const directory = await mkdtemp(join(tmpdir(), "ffpr-plan-store-"));
  context.after(async () => {
    await rm(directory, { recursive: true, force: true });
  });
  return directory;
}

void test("路径按作品放在 runDir 下", () => {
  const env = { FFPR_DEPS: "/tmp/ffpr-test-deps" };
  assert.equal(chapterPlanPath("ff5", env), "/tmp/ffpr-test-deps/run/chapter-plan-ff5.json");
  assert.equal(chapterDraftPath("ff5", env), "/tmp/ffpr-test-deps/run/chapter-draft-ff5.json");
  assert.equal(
    chapterProgressPath("ff5", env),
    "/tmp/ffpr-test-deps/run/chapter-progress-ff5.json",
  );
});

void test("缺少计划、草稿和进度文件时得到空存储", async (context) => {
  const directory = await temporaryDirectory(context);
  const plans = await ChapterPlanStore.load("ff5", join(directory, "plans.json"));
  const draft = await ChapterDraftStore.load("ff5", join(directory, "draft.json"));
  assert.equal(plans.current, null);
  assert.deepEqual(plans.historyFor(1), []);
  assert.equal(draft.chapter, null);
  assert.deepEqual(draft.toPlan().plan, null);
  assert.equal(await readChapterProgress("ff5", join(directory, "progress.json")), null);
});

void test("章计划读写往返并保留每章最近五版", async (context) => {
  const directory = await temporaryDirectory(context);
  const path = join(directory, "plans.json");
  const plan = await validPlan();
  const store = await ChapterPlanStore.load("ff5", path);
  for (let revision = 0; revision < 6; revision++) await store.save(plan);
  const loaded = await ChapterPlanStore.load("ff5", path);
  assert.deepEqual(loaded.current, plan);
  assert.equal(loaded.historyFor(1).length, CHAPTER_PLAN_HISTORY_LIMIT);
  assert.deepEqual(await readChapterPlan("ff5", path), plan);
  assert.deepEqual(loaded.problems, []);
});

void test("草稿按段写入后能组装成同一份章计划并清空", async (context) => {
  const directory = await temporaryDirectory(context);
  const path = join(directory, "draft.json");
  const plan = await validPlan();
  assert.ok(plan.endEvent);
  const draft = await ChapterDraftStore.load("ff5", path);
  await draft.setMeta({
    chapter: plan.chapter,
    goal: plan.goal,
    endEvent: plan.endEvent,
    growth: plan.growth,
    fallback: plan.fallback,
    skipped: plan.skipped,
    notes: plan.notes,
  });
  for (const segment of plan.segments) await draft.setSegment(segment.index, segment);
  const loaded = await ChapterDraftStore.load("ff5", path);
  assert.deepEqual(loaded.toPlan(), { plan, problems: [] });
  assert.deepEqual(loaded.segmentAt(0), firstSegment(plan));
  await loaded.clear();
  const cleared = await ChapterDraftStore.load("ff5", path);
  assert.equal(cleared.chapter, null);
  assert.equal(cleared.goal, null);
  assert.equal(cleared.fallback, null);
  assert.deepEqual(cleared.segmentEntries(), []);
});

void test("章进度读写往返保留续跑所需的 target 和 do", async (context) => {
  const directory = await temporaryDirectory(context);
  const path = join(directory, "progress.json");
  const plan = await validPlan();
  const progress = progressOf(plan);
  await writeChapterProgress("ff5", progress, path);
  assert.deepEqual(await readChapterProgress("ff5", path), progress);
  assert.deepEqual(
    (await readChapterProgress("ff5", path))?.segments[0]?.stations[0]?.target,
    plan.segments[0]?.stations[0]?.target,
  );
});

void test("写入中断不会破坏旧计划且临时文件会清理", async (context) => {
  const directory = await temporaryDirectory(context);
  const path = join(directory, "plans.json");
  const plan = await validPlan();
  const store = await ChapterPlanStore.load("ff5", path);
  await store.save(plan);
  const before = await readFile(path, "utf8");
  const controller = new AbortController();
  controller.abort();
  await assert.rejects(
    store.save({ ...plan, goal: "不应落盘" }, controller.signal),
    /写不了章计划/u,
  );
  assert.equal(await readFile(path, "utf8"), before);
  assert.deepEqual((await ChapterPlanStore.load("ff5", path)).current, plan);
  assert.equal((await readdir(directory)).filter((file) => file.endsWith(".tmp")).length, 0);
});

void test("崩溃留下的半写临时文件不会影响读取旧计划", async (context) => {
  const directory = await temporaryDirectory(context);
  const path = join(directory, "plans.json");
  const plan = await validPlan();
  const store = await ChapterPlanStore.load("ff5", path);
  await store.save(plan);
  await writeFile(`${path}.interrupted.tmp`, "{", "utf8");
  assert.deepEqual((await ChapterPlanStore.load("ff5", path)).current, plan);
});

void test("单个坏草稿段被记录且不会丢掉其他段", async (context) => {
  const directory = await temporaryDirectory(context);
  const path = join(directory, "draft.json");
  const plan = await validPlan();
  await writeFile(
    path,
    JSON.stringify({
      version: 2,
      game: "ff5",
      chapter: null,
      goal: null,
      growth: [],
      fallback: null,
      skipped: [],
      segments: { 0: firstSegment(plan), 1: { version: 2, index: 1 } },
    }),
    "utf8",
  );
  const draft = await ChapterDraftStore.load("ff5", path);
  assert.deepEqual(draft.segmentAt(0), firstSegment(plan));
  assert.equal(draft.segmentAt(1), undefined);
  assert.ok(draft.problems.some((problem) => problem.includes("第 2 段格式不对")));
});
