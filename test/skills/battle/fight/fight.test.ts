import assert from "node:assert/strict";
import test from "node:test";
import { BattleLog, gapText } from "../../../../src/skills/battle/record/index.ts";
import type { BattleRecordEvent } from "../../../../src/skills/battle/record/index.ts";
import { fight } from "../../../../src/skills/battle/fight/index.ts";
import type { FightTurn } from "../../../../src/skills/battle/fight/index.ts";
import type { Strategy } from "../../../../src/skills/battle/rules/index.ts";
import { FakeBattle, startRows } from "../../../fixtures/skills/battle/fight/fake-battle.ts";
import { FakeIO } from "../../../fixtures/skills/battle/fight/fake-io.ts";

const PARTY = [
  { name: "角色甲", hp: 100, maxHp: 100, mp: 10, status: [] },
  { name: "角色乙", hp: 100, maxHp: 100, mp: 10, status: [] },
];

void test("fight sees a wipe and confirms until the battle scene is gone", async () => {
  const io = new FakeIO();
  let inBattle = true;
  let presses = 0;
  const dead = [
    { name: "角色甲", hp: 0, maxHp: 100, status: ["UnableFight"] },
    { name: "角色乙", hp: 0, maxHp: 100, status: ["UnableFight"] },
  ];
  io.onQuery("items", { items: { normal: [] } });
  io.onQuery("battlemenu", () => ({
    battlemenu: inBattle
      ? {
          battle: true,
          menuState: "Waiting",
          actor: null,
          players: dead,
          enemies: [{ name: "测试小怪", id: 9001, hp: 10, maxHp: 10 }],
        }
      : { battle: false },
  }));
  io.on("keys", () => {
    presses += 1;
    if (presses >= 2) inBattle = false;
    return { ok: true };
  });
  const result = await fight(io, {}, 300);
  assert.equal(result.ok, false);
  assert.equal(result.error, "wiped");
  assert.ok(presses >= 1);
  assert.ok(io.now() < 10_000, `waited ${io.now()} ms`);
  for (const keys of io.keys()) assert.deepEqual(keys, ["Enter"]);
});

void test("a fight records each completed turn with its target", async () => {
  const sim = new FakeBattle({
    party: PARTY,
    enemies: [{ name: "测试小怪", id: 9001, hp: 10, maxHp: 10 }],
    maxTurns: 2,
  });
  const log = await BattleLog.load("ff5", undefined);
  const rows = startRows(sim);
  const session = log.start({
    mapId: 1,
    mapName: "测试原野",
    boss: false,
    enemies: rows.enemies,
    party: rows.party,
    table: { kind: "manual", mapId: 1 },
    startedMs: sim.now(),
  });
  const seen: FightTurn[] = [];
  const result = await fight(
    sim,
    { 角色甲: [{ do: "攻击" }], 角色乙: [{ do: "攻击" }] },
    30,
    () => undefined,
    null,
    { record: session, onTurn: (turn) => seen.push(turn) },
  );
  assert.equal(result.ok, true);
  assert.equal(sim.actions.length, 2);
  assert.equal(seen.length, 2);
  assert.equal(seen[0]?.targetName, "测试小怪");
  await session.finish(sim.now(), "ok", "测试");
  const view = session.view();
  assert.equal(view.turns.length, 2);
  assert.match(view.turns[0]?.line ?? "", /角色甲 → 攻击 → 测试小怪/u);
});

const GIANT_STRATEGY: Strategy = {
  version: 2,
  roles: {},
  reactions: [],
  phases: [],
  rules: [
    { who: "all", if: "enemy(282).alive", do: "防御" },
    { who: "all", do: "攻击" },
  ],
};

void test("the giant bird is defended against at id 282 and attacked at 281", async () => {
  for (const [id, command] of [
    [282, "防御"],
    [281, "攻击"],
  ] as const) {
    const sim = new FakeBattle({
      party: [
        { name: "角色甲", hp: 100, maxHp: 100, mp: 20, status: [], spells: ["治疗"] },
        { name: "角色乙", hp: 100, maxHp: 100, mp: 10, status: [] },
        { name: "角色丙", hp: 100, maxHp: 100, mp: 10, status: [] },
      ],
      enemies: [{ name: "测试巨鸟", id, hp: 300, maxHp: 300, boss: true }],
      maxTurns: 2,
    });
    const result = await fight(sim, GIANT_STRATEGY, 30);
    assert.equal(result.ok, true);
    assert.deepEqual(
      sim.actions.map((action) => action.command),
      [command, command],
    );
  }
});

const REVIVE_WITHOUT_TARGET: Strategy = {
  version: 2,
  roles: {},
  reactions: [],
  phases: [],
  rules: [
    { who: "all", do: "道具:不死鸟之尾", to: "self" },
    { who: "all", do: "攻击" },
  ],
};

void test("a revive rule with no target never uses the item on a living actor", async () => {
  const sim = new FakeBattle({
    party: PARTY,
    enemies: [{ name: "测试小怪", id: 9001, hp: 100, maxHp: 100 }],
    items: [{ name: "不死鸟之尾", count: 2 }],
    maxTurns: 1,
  });
  const seen: FightTurn[] = [];
  const result = await fight(sim, REVIVE_WITHOUT_TARGET, 30, () => undefined, null, {
    onTurn: (turn) => seen.push(turn),
  });
  assert.equal(result.ok, true);
  assert.equal(sim.actions[0]?.command, "攻击");
  assert.equal(sim.itemCount("不死鸟之尾"), 2);
  assert.ok(seen[0]?.skipped.some((skip) => skip.why === "没有倒下的人"));
});

void test("the same fallen ally is not revived twice while the first command is queued", async () => {
  const sim = new FakeBattle({
    party: [
      { name: "角色甲", hp: 100, maxHp: 100, mp: 10, status: [] },
      { name: "角色乙", hp: 0, maxHp: 100, mp: 0, status: ["战斗不能"] },
    ],
    enemies: [{ name: "测试小怪", id: 9001, hp: 100, maxHp: 100 }],
    items: [{ name: "不死鸟之尾", count: 3 }],
    maxTurns: 3,
    reviveOnUse: false,
  });
  const strategy: Strategy = {
    version: 2,
    roles: {},
    reactions: [
      {
        who: "all",
        on: "ally.count(not alive) > 0 and item(不死鸟之尾) > 0",
        do: "道具:不死鸟之尾",
        to: "ally.first(not alive)",
      },
    ],
    phases: [],
    rules: [{ who: "all", do: "攻击" }],
  };
  const result = await fight(sim, strategy, 30);
  assert.equal(result.ok, true);
  assert.equal(sim.itemCount("不死鸟之尾"), 2, "only one phoenix down was ordered");
  assert.equal(sim.actions[0]?.command, "道具");
  assert.equal(sim.actions[1]?.command, "攻击");
  assert.equal(sim.actions[2]?.command, "攻击");
});

void test("an item list that never opens is retried once, then the next rule takes the turn", async () => {
  const sim = new FakeBattle({
    party: [
      { name: "角色甲", hp: 100, maxHp: 100, mp: 10, status: [] },
      { name: "角色乙", hp: 0, maxHp: 100, mp: 0, status: ["战斗不能"] },
    ],
    enemies: [{ name: "测试小怪", id: 9001, hp: 100, maxHp: 100 }],
    items: [{ name: "不死鸟之尾", count: 1 }],
    maxTurns: 1,
    itemOpenFailures: 99,
  });
  const strategy: Strategy = {
    version: 2,
    roles: {},
    reactions: [],
    phases: [],
    rules: [
      {
        who: "all",
        if: "item(不死鸟之尾) > 0",
        do: "道具:不死鸟之尾",
        to: "ally.first(not alive)",
      },
      { who: "all", do: "攻击" },
    ],
  };
  const result = await fight(sim, strategy, 30);
  assert.equal(result.ok, true);
  assert.equal(sim.itemOpens, 2, "one press plus one retry");
  assert.equal(sim.itemCount("不死鸟之尾"), 1);
  assert.equal(sim.actions[0]?.command, "攻击");
  assert.match(result.turns[0] ?? "", /道具列表没有打开/u);
  for (const turn of result.turns) assert.doesNotMatch(turn, /回合已经轮到别人/u);
});

void test("a rule skipped twice for a missing item becomes a gap in the record", async () => {
  const sim = new FakeBattle({
    party: [
      { name: "角色甲", hp: 100, maxHp: 100, mp: 10, status: [] },
      { name: "角色乙", hp: 100, maxHp: 100, mp: 10, status: [] },
      { name: "角色丙", hp: 0, maxHp: 100, mp: 0, status: ["战斗不能"] },
    ],
    enemies: [{ name: "测试小怪", id: 9001, hp: 100, maxHp: 100 }],
    items: [{ name: "不死鸟之尾", count: 0 }],
    maxTurns: 2,
  });
  const log = await BattleLog.load("ff5", undefined);
  const rows = startRows(sim);
  const session = log.start({
    mapId: 1,
    mapName: "测试原野",
    boss: false,
    enemies: rows.enemies,
    party: rows.party,
    table: { kind: "manual", mapId: 1 },
    startedMs: sim.now(),
  });
  const missingItem: Strategy = {
    version: 2,
    roles: {},
    reactions: [
      {
        who: "all",
        on: "ally.count(not alive) > 0",
        do: "道具:不死鸟之尾",
        to: "ally.first(not alive)",
      },
    ],
    phases: [],
    rules: [{ who: "all", do: "攻击" }],
  };
  const result = await fight(sim, missingItem, 30, () => undefined, null, {
    record: session,
  });
  assert.equal(result.ok, true);
  assert.deepEqual(result.gaps, [{ item: "不死鸟之尾", held: 0, basis: "对策 1", skips: 2 }]);
  assert.match(gapText(result.gaps), /缺口:不死鸟之尾 0 个,对策 1 跳过了 2 次/u);
  await session.finish(0, "ok", "测试");
  assert.match(session.view().turns[0]?.skippedText ?? "", /想用「不死鸟之尾」,包里没有/u);
});

void test("a table that failed the static check falls back to attacking and says why", async () => {
  const sim = new FakeBattle({
    party: [{ name: "角色甲", hp: 100, maxHp: 100, mp: 10, status: [] }],
    enemies: [{ name: "测试小怪", id: 9001, hp: 100, maxHp: 100 }],
    maxTurns: 1,
  });
  const bad: Strategy = {
    version: 2,
    roles: {},
    reactions: [],
    phases: [],
    rules: [{ who: "all", if: "enemy.lowest(hp) < 30", do: "防御" }],
  };
  const result = await fight(sim, bad, 30);
  assert.equal(result.ok, true);
  assert.equal(sim.actions[0]?.command, "攻击");
  assert.equal(result.gaps.length, 1);
  assert.match(result.gaps[0]?.item ?? "", /策略表出错:.*不是数/u);
});

void test("bridge battle events reach the strategy snapshot", async () => {
  const sim = new FakeBattle({
    party: [
      {
        name: "角色甲",
        hp: 100,
        maxHp: 100,
        mp: 20,
        status: [],
        spells: ["测试护盾术"],
        abilities: [{ name: "测试护盾术", mp: 4, type: 1 }],
      },
      { name: "角色乙", hp: 100, maxHp: 100, mp: 0, status: [] },
    ],
    enemies: [{ name: "测试首领", id: 9002, hp: 300, maxHp: 300, boss: true }],
    maxTurns: 1,
  });
  const events: BattleRecordEvent[] = [
    {
      at: 1,
      kind: "battle.act",
      actor: "测试首领",
      action: "测试魔法",
      target: "角色甲",
      counter: false,
      value: null,
      heal: false,
      magic: true,
    },
  ];
  const strategy: Strategy = {
    version: 2,
    roles: {},
    reactions: [
      {
        who: "all",
        on: "enemy(测试首领).used(any_magic)",
        do: "白魔法:测试护盾术",
        to: "ally.first(not has(魔法护盾))",
      },
    ],
    phases: [],
    rules: [{ who: "all", do: "攻击" }],
  };
  const result = await fight(sim, strategy, 30, () => undefined, null, {
    events: () => events,
  });
  assert.equal(result.ok, true);
  const first = sim.actions[0];
  assert.ok(first);
  assert.equal(first.command, "白魔法");
  assert.equal(first.ability, "测试护盾术");
  assert.equal(first.target, "角色甲");
  const shielded = sim.party[0];
  assert.ok(shielded);
  assert.ok(shielded.status.includes("魔法护盾"));
});

void test("a null menuState never presses a key", async () => {
  const io = new FakeIO();
  io.onQuery("items", { items: { normal: [] } });
  io.onQuery("battlemenu", {
    battlemenu: {
      battle: true,
      menuState: null,
      actor: null,
      commands: [],
      target: { state: "Enemys", cursor: 0 },
      itemState: "UseSelect",
      items: [{ name: "恢复药", count: 1 }],
      players: [
        { name: "角色甲", hp: 100, maxHp: 100, mp: 0, status: [] },
        { name: "角色乙", hp: 100, maxHp: 100, mp: 0, status: [] },
      ],
      enemies: [{ name: "测试小怪", id: 9001, hp: 10, maxHp: 10 }],
    },
  });
  const result = await fight(io, {}, 4000);
  assert.equal(result.error, "timeout");
  assert.deepEqual(io.keys(), []);
});

void test("with every enemy down a null menuState pages the result screen with Enter", async () => {
  const io = new FakeIO();
  io.onQuery("items", { items: { normal: [] } });
  io.onQuery("battlemenu", {
    battlemenu: {
      battle: true,
      menuState: null,
      players: [{ name: "角色甲", hp: 90, maxHp: 100, mp: 0, status: [] }],
      enemies: [
        { name: "测试小怪", id: 9001, hp: 0, maxHp: 10, status: ["无法战斗"] },
        { name: "测试小怪", id: 9001, hp: 0, maxHp: 10, status: ["无法战斗"] },
      ],
    },
  });
  io.on("keys", () => ({ ok: true }));
  await fight(io, {}, 4000);
  assert.ok(io.keys().some((keys) => JSON.stringify(keys).includes("Enter")));
});
