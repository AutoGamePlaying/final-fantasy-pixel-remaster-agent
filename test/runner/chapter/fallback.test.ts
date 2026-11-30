import assert from "node:assert/strict";
import test from "node:test";
import { createRunnerContext } from "../../../src/runner/index.ts";
import {
  chapterLimits,
  checkpoint,
  grindForBoss,
  recoverGameover,
  type GameoverRecover,
} from "../../../src/runner/fallback.ts";
import type { StationRun } from "../../../src/runner/station/index.ts";
import { createChapterGame, BOSS_START } from "./fake-game.ts";
import { boss, chapter, fallback, segment, station } from "./plan.ts";
import { TestLog } from "./helpers.ts";

function contextOf(game: Awaited<ReturnType<typeof createChapterGame>>, log = new TestLog()) {
  return createRunnerContext({
    io: game.io,
    data: game.data,
    log,
    chapter: 1,
    graph: game.graph,
  });
}

void test("站前回复走到计划回复点，回满后回到停下的格子", async () => {
  const game = await createChapterGame({
    encounterEverySteps: 0,
    start: BOSS_START,
  });
  game.state.updatePartyMember("测试勇者", { hp: 1 });
  const plan = chapter([
    segment(0, "营地", [station(0, "heal", { kind: "restorePoint", mapId: 10, cell: [3, 3] })]),
  ]);
  const result = await checkpoint(contextOf(game), plan, chapterLimits(plan));

  assert.equal(result.kind, "ok");
  assert.equal(result.healed, true);
  const member = game.state.snapshot().party[0];
  assert.equal(member?.hp, member?.maxHp);
  assert.deepEqual(game.state.snapshot().position.cell, [2, 2]);
});

void test("首领兜底按计划地图刷到更高等级", async () => {
  const game = await createChapterGame({
    encounterEverySteps: 1,
    start: BOSS_START,
    seed: 2,
  });
  const plan = chapter([segment(0, "首领", [station(0, "boss", { kind: "boss", groupId: 900 })])], {
    fallback: fallback({
      bossLost: { levels: 1, where: { kind: "map", mapId: 12 }, tries: 1 },
    }),
  });
  const segmentPlan = plan.segments[0];
  assert.ok(segmentPlan);
  const failed: StationRun = {
    station: station(0, "boss", { kind: "boss", groupId: 900 }),
    result: {
      kind: "failed",
      reason: "boss-lost",
      detail: "测试首领没打赢",
      retryable: false,
    },
    attempts: 1,
  };
  const result = await grindForBoss(
    contextOf(game),
    plan,
    segmentPlan,
    failed,
    chapterLimits(plan),
  );

  assert.equal(result.kind, "ok");
  assert.ok((game.state.snapshot().party[0]?.level ?? 0) >= 2);
});

void test("首领兜底没有成长目标时直接 blocked", async () => {
  const game = await createChapterGame({
    encounterEverySteps: 0,
    start: BOSS_START,
  });
  const plan = chapter([segment(0, "首领", [station(0, "boss", { kind: "boss", groupId: 900 })])], {
    fallback: fallback({ bossLost: { levels: 0, where: null, tries: 1 } }),
  });
  const segmentPlan = plan.segments[0];
  assert.ok(segmentPlan);
  const failed: StationRun = {
    station: station(0, "boss", { kind: "boss", groupId: 900 }),
    result: {
      kind: "failed",
      reason: "boss-lost",
      detail: "测试首领没打赢",
      retryable: false,
    },
    attempts: 1,
  };
  const result = await grindForBoss(
    contextOf(game),
    plan,
    segmentPlan,
    failed,
    chapterLimits(plan),
  );

  assert.equal(result.kind, "blocked");
  assert.match(result.detail, /没有写首领失败后的成长目标/u);
});

void test("游戏结束读档成功或失败都返回结构化结果", async () => {
  const game = await createChapterGame({ encounterEverySteps: 0 });
  const ok: GameoverRecover = () => Promise.resolve("已读 20 号位");
  assert.deepEqual(await recoverGameover(game.io, ok), {
    kind: "recovered",
    detail: "已读 20 号位",
  });
  const failed: GameoverRecover = () => {
    throw new Error("读档列表没有打开");
  };
  const result = await recoverGameover(game.io, failed);
  assert.equal(result.kind, "blocked");
  assert.match(result.detail, /20 号档/u);
});

void test("兜底上限来自计划，测试可以覆盖", () => {
  const plan = chapter([segment(0, "首领", [station(0, "boss", { kind: "boss", groupId: 900 })])], {
    fallback: fallback({
      retries: 3,
      bossLost: { levels: 2, where: { kind: "map", mapId: 12 }, tries: 4 },
    }),
  });
  const limits = chapterLimits(plan);
  assert.equal(limits.retries, 3);
  assert.equal(limits.bossTries, 4);
  assert.equal(limits.bossLevels, 2);
  assert.equal(limits.bossGrindMinutes, 30);
  assert.equal(chapterLimits(plan, { maxRestoreTries: 1 }).maxRestoreTries, 1);
  assert.equal(boss().tables.length, 1);
});
