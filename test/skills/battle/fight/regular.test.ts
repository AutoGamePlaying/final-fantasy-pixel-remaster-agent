import assert from "node:assert/strict";
import test from "node:test";
import { BattleLog } from "../../../../src/skills/battle/record/index.ts";
import { regular } from "../../../../src/skills/battle/fight/index.ts";
import { FakeBattle } from "../../../fixtures/skills/battle/fight/fake-battle.ts";
import { FakeIO } from "../../../fixtures/skills/battle/fight/fake-io.ts";

const DEAD_PARTY = [
  { name: "角色甲", hp: 0, maxHp: 222, status: ["UnableFight"] },
  { name: "角色乙", hp: 0, maxHp: 142, status: ["UnableFight"] },
  { name: "角色丙", hp: 0, maxHp: 215, status: ["UnableFight"] },
  { name: "角色丁", hp: 0, maxHp: 140, status: ["UnableFight"] },
];
const ENEMY = [{ name: "测试小怪", id: 9001, hp: 10, maxHp: 10 }];

void test("a regular battle fights the default table and records the turns", async () => {
  const sim = new FakeBattle({
    party: [
      { name: "角色甲", jobName: "骑士", hp: 100, maxHp: 100, mp: 0, status: [] },
      { name: "角色乙", jobName: "骑士", hp: 100, maxHp: 100, mp: 0, status: [] },
    ],
    enemies: ENEMY,
    maxTurns: 2,
  });
  const log = await BattleLog.load("ff5", undefined);
  const text = await regular(sim, { recorder: log });
  assert.match(text, /按默认规则打完/u);
  assert.match(text, /敌人:测试小怪/u);
  const record = await log.recordView(1);
  assert.ok(record);
  assert.equal(record.result, "ok");
  assert.equal(record.turns.length, 2);
});

void test("regular does not load after a wipe that puts the party back on the map", async () => {
  const io = new FakeIO();
  let onMap = false;
  const before = {
    user: { mapId: 229, areaText: "测试洞窟" },
    party: DEAD_PARTY,
    battle: { active: true, enemies: ENEMY, players: DEAD_PARTY },
  };
  const after = {
    scene: { state: "Player" },
    user: { mapId: 229, areaText: "测试洞窟" },
    party: [
      { name: "角色甲", hp: 73, maxHp: 222, status: ["Poison"] },
      { name: "角色乙", hp: 50, maxHp: 142, status: [] },
      { name: "角色丙", hp: 88, maxHp: 215, status: [] },
      { name: "角色丁", hp: 60, maxHp: 140, status: ["Poison"] },
    ],
    battle: { active: false },
  };
  io.onQuery("items", { items: { normal: [] } });
  io.onQuery("battlemenu", () => ({
    battlemenu: onMap
      ? { battle: false }
      : {
          battle: true,
          menuState: "Waiting",
          actor: null,
          players: DEAD_PARTY,
          enemies: ENEMY,
        },
  }));
  io.onQuery("sample", () => ({ sample: onMap ? after : before }));
  io.on("keys", () => {
    onMap = true;
    return { ok: true };
  });
  io.on("pos", () => ({
    pos: onMap
      ? { state: "Player", map: 229, cell: [20, 12], battle: false }
      : { state: "Battle", map: 229, cell: [10, 10], battle: true },
  }));
  const report = await regular(io, {}, () => undefined, 20);
  assert.match(report, /全灭\(敌人:测试小怪\)/u);
  assert.match(report, /游戏把队伍放回了地图 229 的 \(20,12\)/u);
  assert.match(report, /角色甲 73\/222\[毒\]/u);
  assert.match(report, /没有读档/u);
  assert.equal(
    io.calls.some((call) => call.kind === "query" && call.q === "saveui"),
    false,
  );
});

void test("regular still loads when a wipe returns to the title screen", async () => {
  const io = new FakeIO();
  let phase: "battle" | "title" | "loaded" = "battle";
  const before = {
    user: { mapId: 229, areaText: "测试洞窟" },
    party: DEAD_PARTY,
    battle: { active: true, enemies: ENEMY, players: DEAD_PARTY },
  };
  const title = {
    scene: { name: "Title", state: null },
    user: { mapId: 0 },
    party: [],
    battle: { active: false },
  };
  const loaded = {
    scene: { name: "Field", state: "Player" },
    user: { mapId: 229, areaText: "测试洞窟" },
    party: [{ name: "角色甲", hp: 73, maxHp: 222 }],
    battle: { active: false },
  };
  io.onQuery("items", { items: { normal: [] } });
  io.onQuery("battlemenu", () => ({
    battlemenu:
      phase === "battle"
        ? { battle: true, menuState: "Waiting", actor: null, players: DEAD_PARTY, enemies: ENEMY }
        : { battle: false },
  }));
  io.onQuery("sample", () => ({
    sample: phase === "battle" ? before : phase === "title" ? title : loaded,
  }));
  io.onQuery("saveui", () => ({
    saveui:
      phase === "title"
        ? { open: true, slots: [20], cursor: 0, current: 20 }
        : { open: false, slots: [], cursor: null, current: null },
  }));
  io.on("keys", () => {
    if (phase === "battle") phase = "title";
    else if (phase === "title") phase = "loaded";
    return { ok: true };
  });
  io.on("pos", () => ({
    pos:
      phase === "battle"
        ? { state: "Battle", map: 229, cell: [10, 10], battle: true }
        : phase === "title"
          ? { state: "GotoTitle", map: 0, cell: [0, 0], battle: false }
          : { state: "Player", map: 229, cell: [20, 12], battle: false, saves: 1 },
  }));
  const report = await regular(io, {}, () => undefined, 20);
  assert.match(report, /游戏回到了标题画面/u);
  assert.match(report, /已读取 20 号位/u);
  assert.equal(
    io.calls.some((call) => call.kind === "query" && call.q === "saveui"),
    true,
  );
});

void test("regular runs from an ordinary battle when asked to flee", async () => {
  const sim = new FakeBattle({
    party: [{ name: "角色甲", hp: 100, maxHp: 100, mp: 0, status: [] }],
    enemies: ENEMY,
    fleeAfterMs: 1000,
    maxTurns: 10,
  });
  const text = await regular(sim, {}, () => undefined, 20, { flee: true });
  assert.match(text, /逃跑成功/u);
  assert.equal(sim.actions.length, 0);
});

void test("regular refuses to flee a boss or a NotEscape formation", async () => {
  for (const options of [
    { enemies: [{ name: "测试首领", id: 9002, hp: 100, maxHp: 100, boss: true }] },
    { enemies: ENEMY, notEscape: true },
  ]) {
    const sim = new FakeBattle({
      party: [{ name: "角色甲", hp: 100, maxHp: 100, mp: 0, status: [] }],
      enemies: options.enemies,
      ...(options.notEscape === undefined ? {} : { notEscape: options.notEscape }),
      fleeAfterMs: 1000,
      maxTurns: 1,
    });
    const text = await regular(sim, {}, () => undefined, 20, { flee: true });
    assert.match(text, /这场逃不了/u);
    assert.equal(sim.holds.length, 0);
  }
});
