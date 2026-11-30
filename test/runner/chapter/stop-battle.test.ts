import assert from "node:assert/strict";
import test from "node:test";
import { createRunnerContext, settleBattleBeforeStop } from "../../../src/runner/station/index.ts";
import { chapter, fallback, segment, station } from "./plan.ts";
import { createChapterGame } from "./fake-game.ts";
import { harness } from "./helpers.ts";

void test("停下时还在战斗，先用当前段规则打完再 blocked", async () => {
  const game = await createChapterGame({
    start: { mapId: 12, cell: [3, 1], facing: "Right" },
    encounterEverySteps: 1,
  });
  await game.io.send("walkpath", { path: [[4, 1]] });
  assert.equal(game.state.snapshot().scene, "battle");

  const h = await harness(game.io, game.data, game.graph);
  const plan = chapter([segment(0, "停下", [station(0, "move", { kind: "map", mapId: 999 })])], {
    fallback: fallback({ retries: 0 }),
  });

  const result = await h.run(plan, null);

  assert.equal(result.status, "blocked");
  assert.equal(game.state.snapshot().scene, "free");
  assert.match(result.detail, /战斗/u);
  const battle = h.log.byType("battle").at(-1);
  assert.equal(battle?.won, true);
  const battleAt = h.log.events.findIndex((event) => event.type === "battle" && event.won);
  const blockedAt = h.log.events.findIndex((event) => event.type === "blocked");
  assert.ok(battleAt >= 0);
  assert.ok(blockedAt > battleAt);
});

void test("读不到战斗菜单时照实报告双方血量和倒下的人", async () => {
  const game = await createChapterGame({
    start: { mapId: 12, cell: [3, 1], facing: "Right" },
    encounterEverySteps: 1,
  });
  await game.io.send("walkpath", { path: [[4, 1]] });
  assert.equal(game.state.snapshot().scene, "battle");
  const io = {
    ...game.io,
    query: async (query: string, fields?: Parameters<typeof game.io.query>[1]) => {
      if (query === "battlemenu") throw new Error("测试读不到战斗菜单");
      return await game.io.query(query, fields);
    },
  };
  const context = createRunnerContext({
    io,
    data: game.data,
    log: { record: () => undefined },
  });

  const settlement = await settleBattleBeforeStop(context, null);

  assert.equal(settlement.fought, true);
  assert.equal(settlement.won, false);
  assert.match(settlement.detail, /读不到战斗菜单/u);
  assert.match(settlement.detail, /当时敌人：/u);
  assert.match(settlement.detail, /队伍：/u);
});
