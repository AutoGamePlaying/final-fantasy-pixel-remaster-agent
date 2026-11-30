import assert from "node:assert/strict";
import test from "node:test";
import { flee } from "../../../../src/skills/battle/fight/index.ts";
import { FakeBattle } from "../../../fixtures/skills/battle/fight/fake-battle.ts";

void test("flee holds L1+R1 until the battle scene is gone", async () => {
  const sim = new FakeBattle({
    party: [{ name: "角色甲", hp: 100, maxHp: 100, mp: 0, status: [] }],
    enemies: [{ name: "测试小怪", id: 9001, hp: 60, maxHp: 60 }],
    fleeAfterMs: 3000,
    maxTurns: 10,
  });
  const result = await flee(sim);
  assert.equal(result.fled, true);
  assert.ok(result.seconds >= 3);
  assert.ok(sim.holds.some((hold) => hold.key === "PadL1" && hold.down));
  assert.ok(sim.holds.some((hold) => hold.key === "PadR1" && hold.down));
  assert.equal(sim.actions.length, 0);
});

void test("flee says the battle is already over instead of holding", async () => {
  const sim = new FakeBattle({
    party: [{ name: "角色甲", hp: 100, maxHp: 100, mp: 0, status: [] }],
    enemies: [{ name: "测试小怪", id: 9001, hp: 60, maxHp: 60 }],
    maxTurns: 0,
  });
  const result = await flee(sim);
  assert.deepEqual(result, { fled: false, seconds: 0, reason: "战斗已经结束" });
  assert.deepEqual(sim.holds, []);
});

void test("a hold that never escapes reports how long it tried", async () => {
  const sim = new FakeBattle({
    party: [{ name: "角色甲", hp: 100, maxHp: 100, mp: 0, status: [] }],
    enemies: [{ name: "测试小怪", id: 9001, hp: 60, maxHp: 60 }],
    maxTurns: 10,
  });
  const result = await flee(sim, 1000);
  assert.equal(result.fled, false);
  assert.match(result.reason, /按了 1 秒还没逃掉/u);
});
