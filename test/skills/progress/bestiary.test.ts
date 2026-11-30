import assert from "node:assert/strict";
import test from "node:test";
import { parseMonsters } from "../../../src/io/index.ts";
import type { MonsterInfo } from "../../../src/io/index.ts";
import {
  BestiaryAreaCache,
  MonsterCache,
  elementNames,
  formatMonsterDetails,
  monsterStatus,
} from "../../../src/skills/progress/bestiary.ts";
import { loadProfile } from "./data.ts";
import { FakePilot } from "../../fixtures/io/fake-pilot.ts";

const PROFILE = await loadProfile();

const MONSTER: MonsterInfo = {
  number: 38,
  monster: 121,
  name: "测试喧嚣鬼",
  lv: 17,
  hp: 240,
  mp: 0,
  exp: 300,
  gil: 120,
  boss: true,
  species: 3,
  resistanceAttribute: 12,
  resistanceCondition: 5,
  attributes: [
    { id: 2, name: null, type: 1 },
    { id: 3, name: null, type: 1 },
    { id: 1, name: null, type: 2 },
    { id: 5, name: null, type: 3 },
    { id: 4, name: null, type: 4 },
    { id: 8, name: null, type: 401 },
    { id: 6, name: null, type: 402 },
    { id: 7, name: null, type: 403 },
  ],
  conditions: [
    "状态甲",
    "状态乙",
    "状态丙",
    "状态丁",
    "状态戊",
    "状态己",
    "状态庚",
    "状态辛",
    "状态壬",
  ],
  drops: ["测试药", "测试药", "测试尾"],
  steals: ["测试尾"],
};

void test("a monster introduction has the stats, resistances, immunities and loot", () => {
  const lines = formatMonsterDetails(
    MONSTER,
    ["测试火船", "测试塔"],
    "测试提示。",
    "不可再获得",
    elementNames([], PROFILE.elements),
  );
  assert.equal(lines.length, 7);
  assert.equal(lines[0], "Lv 17 · HP 240 · MP 0 · 经验 300 · 金钱 120 · 首领");
  assert.equal(
    lines[1],
    "弱点：乙、丙 · 双倍弱点：辛 · 减半：甲 · 大幅减半：己 · 无效：戊 · 吸收：丁 · 吸收(物理为弱点)：庚",
  );
  assert.equal(
    lines[2],
    "状态免疫：状态甲、状态乙、状态丙、状态丁、状态戊、状态己、状态庚、状态辛等 9 种",
  );
  assert.equal(lines[3], "掉落：测试药、测试尾 · 偷窃：测试尾");
  assert.equal(lines[4], "出没：测试火船、测试塔");
  assert.equal(lines[5], "攻略：测试提示。");
  assert.equal(lines[6], "不可再获得");
});

void test("a monster with nothing to say contributes no empty lines", () => {
  const empty: MonsterInfo = {
    ...MONSTER,
    lv: null,
    hp: null,
    mp: null,
    exp: null,
    gil: null,
    boss: false,
    attributes: [],
    conditions: [],
    drops: [],
    steals: [],
  };
  assert.deepEqual(formatMonsterDetails(empty, [], null, null, null), []);
});

void test("a passed flag and only the guide's area means the monster is gone", () => {
  assert.equal(
    monsterStatus(28, [71], () => true, PROFILE.bestiaryMissables),
    "不可再获得",
  );
  assert.equal(
    monsterStatus(28, [71], () => false, PROFILE.bestiaryMissables),
    "限时:打倒测试塔首领前",
  );
  assert.equal(
    monsterStatus(28, [71, 72], () => true, PROFILE.bestiaryMissables),
    null,
  );
  assert.equal(
    monsterStatus(64, [99], () => false, PROFILE.bestiaryMissables),
    "限时:打倒测试遗迹首领前(游戏记录别处也出现)",
  );
});

void test("a rule without a past flag only warns, and an unknown number is unmarked", () => {
  assert.equal(
    monsterStatus(64, [34, 74], () => true, PROFILE.bestiaryMissables),
    "限时:打倒测试遗迹首领前",
  );
  assert.equal(
    monsterStatus(999, [1], () => true, PROFILE.bestiaryMissables),
    null,
  );
});

void test("element names are read from both weak-row sentence shapes", () => {
  const monsters = parseMonsters({
    ok: true,
    monsters: [
      {
        number: 1,
        name: "测试魔物甲",
        attributes: [
          { id: 6, name: "弱点是己属性", type: 1 },
          { id: 1, name: "对甲属性抵抗力低", type: 1 },
          { id: 4, name: "对丁抵抗力低", type: 1 },
        ],
      },
    ],
  });
  assert.deepEqual(
    [...elementNames(monsters, {})],
    [
      [6, "己"],
      [1, "甲"],
      [4, "丁"],
    ],
  );
});

void test("element names come from the id, not only the bridge's sentence", () => {
  const [monster] = parseMonsters({
    ok: true,
    monsters: [
      {
        number: 38,
        name: "测试魔物乙",
        attributes: [
          { id: 5, name: "对戊属性抵抗力低", type: 1 },
          { id: 2, name: null, type: 4 },
        ],
        conditions: [],
        drops: [],
        steals: [],
      },
    ],
  });
  assert.ok(monster);
  assert.deepEqual(
    formatMonsterDetails(monster, [], null, null, elementNames([monster], PROFILE.elements)),
    ["弱点：戊 · 吸收：乙"],
  );
});

void test("another game never borrows this profile's element names", () => {
  const [monster] = parseMonsters({
    ok: true,
    monsters: [
      {
        number: 1,
        name: "测试魔物丙",
        attributes: [{ id: 4, name: null, type: 4 }],
        conditions: [],
        drops: [],
        steals: [],
      },
    ],
  });
  assert.ok(monster);
  assert.deepEqual(formatMonsterDetails(monster, [], null, null, elementNames([monster], {})), [
    "吸收：属性 4",
  ]);
});

void test("a zero level is left out of the stats line", () => {
  const [line] = formatMonsterDetails({ ...MONSTER, lv: 0, boss: false }, [], null, null, null);
  assert.equal(line, "HP 240 · MP 0 · 经验 300 · 金钱 120");
});

void test("the monster cache retries a failed read and queries once after success", async () => {
  let calls = 0;
  const pilot = new FakePilot().onQuery("monsters", [
    () => {
      calls += 1;
      throw new Error("暂时读不到");
    },
    () => {
      calls += 1;
      return { ok: true, monsters: [{ number: 1, name: "测试魔物甲" }] };
    },
  ]);
  const cache = new MonsterCache();
  const signal = AbortSignal.timeout(1000);
  assert.equal(await cache.load(pilot, signal), null);
  assert.equal(calls, 1);
  const first = await cache.load(pilot, signal);
  assert.equal(first?.[0]?.name, "测试魔物甲");
  assert.equal(calls, 2);
  const second = await cache.load(pilot, signal);
  assert.equal(second, first);
  assert.equal(calls, 2);
});

void test("the monster cache keeps one read per game", async () => {
  const pilot = new FakePilot().onQuery("monsters", [
    () => ({ ok: true, monsters: [{ number: 1, name: "测试魔物甲" }] }),
    () => ({ ok: true, monsters: [{ number: 1, name: "测试魔物乙" }] }),
  ]);
  const cache = new MonsterCache();
  const signal = AbortSignal.timeout(1000);
  assert.equal((await cache.load(pilot, signal, "ff5"))?.[0]?.name, "测试魔物甲");
  assert.equal((await cache.load(pilot, signal, "ff6"))?.[0]?.name, "测试魔物乙");
  assert.equal((await cache.load(pilot, signal, "ff5"))?.[0]?.name, "测试魔物甲");
});

void test("the bestiary area cache reads achievements once and keeps null on failure", async () => {
  const pilot = new FakePilot().onQuery("achievements", [
    () => ({ ok: true, achievements: { bestiary: null } }),
    () => ({
      ok: true,
      achievements: {
        bestiary: {
          entries: [{ number: 1, name: "测试魔物甲", registered: true, areas: [8] }],
          areas: { "8": "测试神殿" },
        },
      },
    }),
  ]);
  const cache = new BestiaryAreaCache();
  const signal = AbortSignal.timeout(1000);
  assert.equal(await cache.load(pilot, signal, "ff5"), null);
  const first = await cache.load(pilot, signal, "ff5");
  assert.equal(first?.entries.length, 1);
  assert.equal(await cache.load(pilot, signal, "ff5"), first);
  assert.equal(pilot.calls.length, 2);
});

void test("unreadable monster lists say so instead of showing empty sections", () => {
  const info: MonsterInfo = {
    ...MONSTER,
    attributes: null,
    conditions: null,
    drops: null,
    steals: null,
  };
  const lines = formatMonsterDetails(info, [], null, null, null);
  assert.ok(lines.includes("属性、状态免疫、掉落/偷窃资料读不到"));
  assert.equal(
    lines.some((line) => line.startsWith("状态免疫：")),
    false,
  );
  assert.equal(
    lines.some((line) => line.startsWith("掉落：")),
    false,
  );
  assert.deepEqual(elementNames([info], { 2: "冰" }), new Map([[2, "冰"]]));
});
