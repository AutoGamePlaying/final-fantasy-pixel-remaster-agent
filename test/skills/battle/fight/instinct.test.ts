import assert from "node:assert/strict";
import test from "node:test";
import { fight } from "../../../../src/skills/battle/fight/index.ts";
import * as gambit from "../../../../src/skills/battle/rules/index.ts";
import type { Strategy } from "../../../../src/skills/battle/rules/index.ts";
import { FakeBattle } from "../../../fixtures/skills/battle/fight/fake-battle.ts";

const ATTACK: Strategy = {
  version: 2,
  roles: {},
  reactions: [],
  phases: [],
  rules: [{ who: "all", do: "攻击" }],
};

void test("fight flees an ordinary battle under the timer and holds L1+R1", async () => {
  const sim = new FakeBattle({
    party: [{ name: "角色甲", hp: 100, maxHp: 100, mp: 0, status: [] }],
    enemies: [{ name: "测试犬", id: 9001, hp: 60, maxHp: 60 }],
    timerActive: true,
    timerSeconds: 400,
    fleeAfterMs: 3000,
    maxTurns: 10,
  });
  const result = await fight(sim, ATTACK, 300);
  assert.equal(result.fled, true);
  assert.equal(sim.actions.length, 0);
});

void test("a boss battle under the timer fights instead of fleeing", async () => {
  const sim = new FakeBattle({
    party: [{ name: "角色甲", hp: 100, maxHp: 100, mp: 0, status: [] }],
    enemies: [{ name: "测试首领", id: 9002, hp: 300, maxHp: 300, boss: true }],
    timerActive: true,
    fleeAfterMs: 3000,
    maxTurns: 1,
  });
  const result = await fight(sim, ATTACK, 30);
  assert.equal(result.fled, undefined);
  assert.deepEqual(
    sim.actions.map((action) => action.command),
    ["攻击"],
  );
});

void test("a NotEscape formation under the timer fights instead of fleeing", async () => {
  const sim = new FakeBattle({
    party: [{ name: "角色甲", hp: 100, maxHp: 100, mp: 0, status: [] }],
    enemies: [{ name: "测试犬", id: 9001, hp: 60, maxHp: 60 }],
    timerActive: true,
    notEscape: true,
    fleeAfterMs: 3000,
    maxTurns: 1,
  });
  const result = await fight(sim, ATTACK, 30);
  assert.equal(result.fled, undefined);
  assert.deepEqual(
    sim.actions.map((action) => action.command),
    ["攻击"],
  );
});

void test("a sample without a timer never flees on the countdown", async () => {
  const sim = new FakeBattle({
    party: [{ name: "角色甲", hp: 100, maxHp: 100, mp: 0, status: [] }],
    enemies: [{ name: "测试犬", id: 9001, hp: 60, maxHp: 60 }],
    fleeAfterMs: 3000,
    maxTurns: 1,
  });
  const result = await fight(sim, ATTACK, 30);
  assert.equal(result.fled, undefined);
  assert.deepEqual(
    sim.actions.map((action) => action.command),
    ["攻击"],
  );
});

void test("a fight with no white mage uses a potion on the ally at 25%", async () => {
  const sim = new FakeBattle({
    party: [{ name: "角色甲", jobName: "骑士", hp: 25, maxHp: 100, mp: 0, status: [] }],
    enemies: [{ name: "测试小怪", id: 9001, hp: 100, maxHp: 100 }],
    items: [{ name: "恢复药", count: 1 }],
    maxTurns: 1,
  });
  const result = await fight(sim, gambit.defaultTable(sim.party), 30);
  assert.equal(result.ok, true);
  assert.deepEqual(
    sim.actions.map((action) => `${action.command}:${action.item}:${action.target}`),
    ["道具:恢复药:角色甲"],
  );
});

void test("a fight with a white mage still has the white mage heal at 25%", async () => {
  const sim = new FakeBattle({
    party: [
      {
        name: "角色乙",
        jobName: "白魔法师",
        hp: 100,
        maxHp: 100,
        mp: 20,
        status: [],
        spells: ["治疗"],
        abilities: [{ name: "治疗", mp: 4, type: 1 }],
      },
      { name: "角色甲", jobName: "骑士", hp: 25, maxHp: 100, mp: 0, status: [] },
    ],
    enemies: [{ name: "测试小怪", id: 9001, hp: 100, maxHp: 100 }],
    items: [{ name: "恢复药", count: 1 }],
    maxTurns: 1,
  });
  const result = await fight(sim, gambit.defaultTable(sim.party), 30);
  assert.equal(result.ok, true);
  assert.deepEqual(
    sim.actions.map((action) => `${action.command}:${action.ability}:${action.target}`),
    ["白魔法:治疗:角色甲"],
  );
});
