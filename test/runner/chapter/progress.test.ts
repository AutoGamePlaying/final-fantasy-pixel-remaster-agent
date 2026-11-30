import assert from "node:assert/strict";
import { mkdtemp } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";
import {
  addFallback,
  blockChapter,
  compareProgressToPlan,
  finishChapter,
  firstUnfinishedStation,
  markStation,
  newChapterProgress,
  saveChapterProgress,
  stationKey,
  targetKey,
  trustedStation,
} from "../../../src/runner/progress.ts";
import { readChapterProgress } from "../../../src/runner/plan/index.ts";
import { parseResumePosition, resumeChapter } from "../../../src/runner/resume.ts";
import { chapterOne } from "./plan.ts";

const NOW = "2026-01-01T00:00:00.000Z";

void test("新进度全是 pending，站和目标的身份稳定", () => {
  const plan = chapterOne();
  const progress = newChapterProgress(plan, { game: "ff1", now: NOW });
  assert.equal(progress.status, "running");
  assert.equal(progress.segments.length, 2);
  assert.equal(progress.segments[0]?.stations[1]?.status, "pending");
  assert.equal(targetKey({ kind: "chest", mapId: 10, flagId: 11 }), "chest:10:11");
  assert.equal(stationKey({ kind: "map", mapId: 12 }, "move"), "move:map:12");
  assert.equal(progress.game, "ff1");
});

void test("没有可信备注的 done 不算完成，续跑会重做", () => {
  const plan = chapterOne();
  let progress = newChapterProgress(plan, { game: "ff1", now: NOW });
  progress = markStation(progress, 0, 0, "done", "", NOW);
  const first = progress.segments[0]?.stations[0];
  assert.ok(first);
  assert.equal(trustedStation(first), false);
  assert.deepEqual(firstUnfinishedStation(progress), {
    segment: 0,
    station: 0,
  });
  progress = markStation(progress, 0, 0, "done", "宝箱旗标 11 已开", NOW);
  const second = progress.segments[0]?.stations[0];
  assert.ok(second);
  assert.equal(trustedStation(second), true);
  assert.deepEqual(firstUnfinishedStation(progress), {
    segment: 0,
    station: 1,
  });
});

void test("progress 写盘后能读回，blocked 和 done 终态保留原因", async () => {
  const dir = await mkdtemp(join(tmpdir(), "ffpr-progress-"));
  const path = join(dir, "progress.json");
  const plan = chapterOne();
  let progress = newChapterProgress(plan, { game: "ff1", now: NOW });
  progress = addFallback(progress, "测试兜底");
  progress = blockChapter(progress, "第 1 段第 2 站阻塞：测试原因", NOW);
  await saveChapterProgress("ff1", progress, path);
  const read = await readChapterProgress("ff1", path);
  assert.ok(read);
  assert.equal(read.status, "blocked");
  assert.match(read.blockedText ?? "", /测试原因/u);
  assert.deepEqual(read.fallbacks, ["测试兜底"]);
  const done = finishChapter(read, NOW);
  assert.equal(done.status, "done");
  assert.equal(done.finishedAt, NOW);
});

void test("计划目标或站变了就不能续跑", () => {
  const plan = chapterOne();
  const progress = newChapterProgress(plan, { game: "ff1", now: NOW });
  assert.equal(compareProgressToPlan(progress, plan).ok, true);
  const changedGoal = compareProgressToPlan(progress, {
    ...plan,
    goal: "另一个目标",
  });
  assert.equal(changedGoal.ok, false);
  assert.match(changedGoal.problems.join("；"), /章目标/u);
  const first = plan.segments[0];
  assert.ok(first);
  const firstStation = first.stations[0];
  assert.ok(firstStation);
  const changed = {
    ...plan,
    segments: [
      {
        ...first,
        stations: [{ ...firstStation, index: 0, do: "move" as const }],
      },
      ...plan.segments.slice(1),
    ],
  };
  assert.equal(compareProgressToPlan(progress, changed).ok, false);
});

void test("--from 解析 1 起的段站，越界和畸形都报错", () => {
  assert.deepEqual(parseResumePosition("2:3"), { segment: 1, station: 2 });
  assert.throws(() => parseResumePosition("0:1"), /从 1 开始/u);
  assert.throws(() => parseResumePosition("x"), /段:站/u);
  const plan = chapterOne();
  const progress = newChapterProgress(plan, { game: "ff1", now: NOW });
  assert.throws(
    () => resumeChapter(plan, progress, { from: { segment: 2, station: 0 } }),
    /超出计划/u,
  );
  assert.throws(() => resumeChapter(plan, progress, { from: { segment: 0, station: 9 } }), /超出/u);
});

void test("续跑选第一个未完成站，--from 返回要跳过的站", () => {
  const plan = chapterOne();
  let progress = newChapterProgress(plan, { game: "ff1", now: NOW });
  progress = markStation(progress, 0, 0, "done", "已开", NOW);
  progress = markStation(progress, 0, 1, "done", "已打赢", NOW);
  const start = resumeChapter(plan, progress);
  assert.deepEqual({ segment: start.segment, station: start.station }, { segment: 0, station: 2 });
  assert.equal(start.resumed, true);
  assert.equal(start.forced, false);

  const forced = resumeChapter(plan, progress, {
    from: { segment: 1, station: 1 },
  });
  assert.deepEqual(forced.skippedBefore, [0]);
  assert.equal(forced.forced, true);
  assert.match(forced.note, /续跑从第 2 段/u);
});
