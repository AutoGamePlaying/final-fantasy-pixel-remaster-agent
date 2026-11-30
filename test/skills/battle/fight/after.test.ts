import assert from "node:assert/strict";
import test from "node:test";
import type { PartyMember } from "../../../../src/io/index.ts";
import { judge, patchUp } from "../../../../src/skills/battle/fight/index.ts";
import { healParty, healSpellsOf } from "../../../../src/skills/recovery/index.ts";
import { FakeBattle } from "../../../fixtures/skills/battle/fight/fake-battle.ts";
import { FakeRecovery } from "../../../fixtures/skills/battle/fight/fake-recovery.ts";

void test("judge reads the party after a battle", async () => {
  const sim = new FakeBattle({
    party: [
      { name: "角色甲", hp: 0, maxHp: 100, mp: 0, status: ["战斗不能"] },
      { name: "角色乙", hp: 50, maxHp: 100, mp: 0, status: [] },
    ],
    enemies: [{ name: "测试小怪", id: 9001, hp: 10, maxHp: 10 }],
    maxTurns: 0,
  });
  assert.deepEqual(await judge(sim), ["hard", "角色甲倒下"]);
});

function eyeDropMenu(): FakeRecovery {
  return new FakeRecovery({
    items: [{ name: "眼药", count: 2 }],
    members: [
      { name: "角色甲", hp: 100, maxHp: 100 },
      { name: "角色乙", hp: 100, maxHp: 100, status: ["测试黑暗"] },
    ],
    target: "角色乙",
    targetStatus: "测试黑暗",
  });
}

void test("patchUp uses eye drops when no one can cast the cure", async () => {
  const result = await patchUp(eyeDropMenu());
  assert.notEqual(result.kind, "unreadable");
  assert.deepEqual(
    result.actions.map((action) => action.detail),
    ["给 角色乙 用了「眼药」:测试黑暗 治好了"],
  );
  assert.equal(result.before?.members[1]?.statuses[0], "测试黑暗");
  assert.equal(result.after?.members[1]?.statuses.length, 0);
});

void test("patchUp waits once and takes every healing action from healParty", async () => {
  const patched = eyeDropMenu();
  const said: string[] = [];
  const patchedResult = await patchUp(patched, (line) => {
    said.push(line);
  });
  const direct = eyeDropMenu();
  const result = await healParty(direct, {
    fullHpPercent: 70,
    mpReservePercent: 30,
    itemHpPercent: 40,
    attempts: 4,
  });

  assert.deepEqual(
    patchedResult.actions.map((action) => action.detail),
    result.actions.map((action) => action.detail),
  );
  assert.deepEqual(
    said,
    patchedResult.actions.map((action) => `  ${action.detail}`),
  );
  const waits = patched.calls.filter((call) => call.kind === "send" && call.op === "wait");
  assert.equal(waits.length, 1);
  assert.deepEqual(patched.keys(), direct.keys());
});

void test("patchUp writes a failed item-cursor move to the activity log", async () => {
  const menu = new FakeRecovery({
    items: [
      { name: "恢复药", count: 2 },
      { name: "眼药", count: 1 },
    ],
    members: [
      { name: "角色甲", hp: 100, maxHp: 100 },
      { name: "角色乙", hp: 100, maxHp: 100, status: ["测试黑暗"] },
    ],
    target: "角色乙",
    targetStatus: "测试黑暗",
    stuck: true,
  });
  const reports: string[] = [];
  const done = await patchUp(
    menu,
    () => undefined,
    4,
    (message) => reports.push(message),
  );
  assert.equal(done.actions.length, 1);
  assert.match(done.actions[0]?.detail ?? "", /光标没能移到/u);
  const text = reports.join("\n");
  assert.match(text, /use_item 定位失败:目标「眼药」第 1 行/u);
  assert.match(text, /listCursor=0/u);
  assert.match(text, /道具行 1:0:恢复药×2,1:眼药×1/u);
});

void test("patchUp uses Elixir on the lowest member when field healing is still critical", async () => {
  const menu = new FakeRecovery({
    items: [{ name: "圣灵药", count: 2 }],
    members: [{ name: "角色甲", hp: 29, maxHp: 271, mp: 10, maxMp: 30 }],
    target: "角色甲",
    heal: 200,
  });
  const healed = await patchUp(menu);
  assert.ok(healed.actions.some((action) => action.detail.includes("圣灵药")));
  assert.equal(menu.items[0]?.count, 1);
  assert.ok(menu.members.every((member) => member.hp / member.maxHp >= 0.35));
});

void test("patchUp presses nothing when neither spell nor item cures", async () => {
  const menu = new FakeRecovery({
    items: [],
    members: [{ name: "角色甲", hp: 100, maxHp: 100, status: ["测试黑暗"] }],
    target: "角色甲",
  });
  const result = await patchUp(menu);
  assert.deepEqual(result.actions, []);
  assert.equal(result.kind, "no-means");
  assert.deepEqual(menu.keys(), []);
});

function member(overrides: Partial<PartyMember> = {}): PartyMember {
  return {
    id: null,
    name: "角色甲",
    job: null,
    jobName: "白魔法师",
    lv: 1,
    hp: 100,
    maxHp: 100,
    mp: 20,
    maxMp: 20,
    status: [],
    abilities: null,
    ...overrides,
  };
}

void test("heal spells never fall back to the job when the ability list was not read", () => {
  assert.deepEqual(healSpellsOf(member()), []);
  assert.deepEqual(healSpellsOf(member({ abilities: null })), []);
  assert.deepEqual(healSpellsOf(member({ abilities: [] })), []);
  assert.deepEqual(healSpellsOf(member({ abilities: [{ name: "治疗", type: 1, mp: 5 }] })), [
    { spell: "治疗", cost: 5 },
  ]);
  assert.deepEqual(
    healSpellsOf(member({ abilities: [{ name: "测试火球术", type: 1, mp: 5 }] })),
    [],
  );
  assert.deepEqual(
    healSpellsOf(member({ jobName: "骑士", abilities: [{ name: "治疗", type: 1, mp: 5 }] })),
    [{ spell: "治疗", cost: 5 }],
  );
  assert.deepEqual(healSpellsOf(member({ jobName: "骑士" })), []);
});
