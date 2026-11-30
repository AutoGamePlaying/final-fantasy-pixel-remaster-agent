import assert from "node:assert/strict";
import test from "node:test";
import { Elements } from "../../../../src/skills/battle/record/index.ts";
import { fight } from "../../../../src/skills/battle/fight/index.ts";
import { FakeBattle } from "../../../fixtures/skills/battle/fight/fake-battle.ts";

const CASTER = {
  name: "角色甲",
  hp: 100,
  maxHp: 100,
  mp: 20,
  status: [],
  jobName: "黑魔法师",
  spells: ["火炎", "冰结", "闪雷"],
  abilities: [
    { name: "火炎", mp: 4, type: 1 },
    { name: "冰结", mp: 4, type: 1 },
    { name: "闪雷", mp: 4, type: 1 },
  ],
  magicCommand: "黑魔法",
};

void test("an enemy-name target moves the cursor to that living enemy", async () => {
  const sim = new FakeBattle({
    party: [CASTER],
    enemies: [
      { name: "测试小怪甲", id: 9001, book: 9001, hp: 100, maxHp: 100 },
      { name: "测试小怪乙", id: 9002, book: 9002, hp: 100, maxHp: 100 },
      { name: "测试小怪丙", id: 9003, book: 9003, hp: 100, maxHp: 100 },
    ],
    maxTurns: 1,
  });
  const result = await fight(
    sim,
    { 角色甲: [{ do: "黑魔法:火炎", target: "敌人:测试小怪丙" }] },
    30,
  );
  assert.equal(result.ok, true);
  assert.equal(sim.actions[0]?.target, "测试小怪丙");
  assert.deepEqual(result.turns, ["角色甲→黑魔法:火炎→测试小怪丙"]);
});

void test("an all-enemy spell leaves the cursor alone", async () => {
  const sim = new FakeBattle({
    party: [CASTER],
    enemies: [
      { name: "测试小怪甲", id: 9001, book: 9001, hp: 100, maxHp: 100 },
      { name: "测试小怪乙", id: 9002, book: 9002, hp: 100, maxHp: 100 },
    ],
    maxTurns: 1,
    targetAll: true,
  });
  const result = await fight(
    sim,
    { 角色甲: [{ do: "黑魔法:火炎", target: "敌人:测试小怪乙" }] },
    30,
  );
  assert.equal(result.ok, true);
  assert.equal(sim.actions[0]?.target, "全体敌人");
  assert.deepEqual(
    sim.enemies.map((enemy) => enemy.hp),
    [90, 90],
  );
});

void test("最强 chooses the spell against the chosen enemy's resistance", async () => {
  const sim = new FakeBattle({
    party: [CASTER],
    enemies: [
      {
        name: "测试火吸收怪",
        id: 9002,
        book: 9002,
        hp: 100,
        maxHp: 100,
        absorb: ["火"],
      },
      {
        name: "测试冰吸收怪",
        id: 9003,
        book: 9003,
        hp: 100,
        maxHp: 100,
        absorb: ["冰"],
      },
    ],
    maxTurns: 1,
  });
  const elements = Elements.fromPrior([
    { book: 9002, name: "测试火吸收怪", weak: [], absorb: ["火"], immune: [] },
    { book: 9003, name: "测试冰吸收怪", weak: ["火"], absorb: ["冰"], immune: [] },
  ]);
  const result = await fight(
    sim,
    { 角色甲: [{ do: "黑魔法:最强", target: "敌人:测试冰吸收怪" }] },
    30,
    () => undefined,
    elements,
  );
  assert.equal(result.ok, true);
  assert.deepEqual(result.turns, ["角色甲→黑魔法:火炎→测试冰吸收怪"]);
  assert.equal(sim.actions[0]?.target, "测试冰吸收怪");
});

void test("an enemy whose HP rose after a spell is learned as absorbing that element", async () => {
  const sim = new FakeBattle({
    party: [CASTER, { ...CASTER, name: "角色乙" }],
    enemies: [
      {
        name: "测试吸火怪",
        id: 9004,
        book: 9004,
        hp: 90,
        maxHp: 100,
        absorb: ["火"],
      },
    ],
    maxTurns: 2,
  });
  const elements = Elements.fromPrior([
    { book: 9004, name: "测试吸火怪", weak: [], absorb: [], immune: [] },
  ]);
  const result = await fight(
    sim,
    { 角色甲: [{ do: "黑魔法:火炎" }], 角色乙: [{ do: "黑魔法:火炎" }] },
    30,
    () => undefined,
    elements,
  );
  assert.equal(result.ok, true);
  assert.deepEqual(result.learned, ["测试吸火怪 吸收火,以后不对它用火"]);
  assert.deepEqual(elements.lookup({ book: 9004 }), {
    weak: [],
    absorb: ["火"],
    immune: [],
  });
});
