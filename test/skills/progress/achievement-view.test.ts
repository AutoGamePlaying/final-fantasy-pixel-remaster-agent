import assert from "node:assert/strict";
import test from "node:test";
import { parseAchievements } from "../../../src/io/index.ts";
import type { MonsterInfo } from "../../../src/io/index.ts";
import { achievementView, formatAchievements } from "../../../src/skills/progress/achievements.ts";
import { readProfile, type GameProfile } from "../../../src/skills/progress/profiles/index.ts";
import { loadProfile, PROFILE_ROOT, reply, SAVE } from "./data.ts";

const PROFILE = await loadProfile();

const MONSTER: MonsterInfo = {
  number: 28,
  monster: 1,
  name: "测试魔物",
  lv: 5,
  hp: 40,
  mp: 0,
  exp: 12,
  gil: 6,
  boss: true,
  species: 1,
  resistanceAttribute: 1,
  resistanceCondition: 1,
  attributes: [{ id: 2, name: "对乙属性抵抗力低", type: 1 }],
  conditions: ["测试状态甲"],
  drops: ["测试药"],
  steals: ["测试尾"],
};

function bestiaryReply(bestiary: unknown): Record<string, unknown> {
  return reply({ account: [], save: null, bestiary });
}

void test("one number in two areas is counted in both", () => {
  const data = parseAchievements(
    bestiaryReply({
      entries: [
        { number: 10, name: "测试魔物甲", registered: false, areas: [8, 12] },
        { number: 12, name: "测试魔物乙", registered: true, areas: [8] },
        { number: 20, name: "测试魔物丙", registered: true, areas: [20] },
        { number: 21, name: "测试魔物丁", registered: true, areas: [20] },
      ],
      areas: { "8": "测试神殿", "12": "测试城", "20": "测试镇" },
    }),
  );
  const view = achievementView(data, PROFILE);
  assert.ok(!("message" in view.bestiary));
  if ("message" in view.bestiary) return;
  assert.equal(view.bestiary.header, "魔物图鉴(全账号共用) 已登记 3 / 4");
  assert.deepEqual(
    view.bestiary.areas.map((area) => [area.name, area.count]),
    [
      ["测试神殿", "1 / 2"],
      ["测试城", "0 / 1"],
      ["测试镇", "2 / 2 ✓"],
    ],
  );
  const text = formatAchievements(data, PROFILE);
  assert.ok(text.includes("| 地点 | 已登记 | 未登记 | 不可再获得 |"));
  assert.ok(text.includes("| 测试神殿 | 1 / 2 | No.010 测试魔物甲 |  |"));
  assert.ok(text.includes("| 测试镇 | 2 / 2 ✓ |  |  |"));
});

void test("two areas with one bestiary name share a row", () => {
  const data = parseAchievements(
    bestiaryReply({
      entries: [{ number: 10, name: "测试魔物甲", registered: true, areas: [8, 12] }],
      areas: { "8": "测试神殿", "12": "测试神殿" },
    }),
  );
  const view = achievementView(data, PROFILE);
  assert.ok(!("message" in view.bestiary));
  if ("message" in view.bestiary) return;
  assert.deepEqual(view.bestiary.areas, [
    {
      name: "测试神殿",
      count: "1 / 1 ✓",
      done: true,
      monsters: [{ label: "No.010 测试魔物甲", registered: true, status: null, details: [] }],
    },
  ]);
});

void test("a missing bestiary says the bridge cannot read it", () => {
  const data = parseAchievements(bestiaryReply(null));
  const view = achievementView(data, PROFILE);
  assert.deepEqual(view.bestiary, { message: "桥插件还读不到图鉴" });
  assert.ok(formatAchievements(data, PROFILE).includes("桥插件还读不到图鉴"));
});

void test("area 0 without a name is the world map", () => {
  const data = parseAchievements(
    bestiaryReply({
      entries: [{ number: 5, name: "测试魔物戊", registered: false, areas: [0] }],
      areas: { "0": null },
    }),
  );
  const view = achievementView(data, PROFILE);
  assert.ok(!("message" in view.bestiary));
  if ("message" in view.bestiary) return;
  assert.deepEqual(view.bestiary.areas[0]?.name, "世界地图");
});

function missableReply(registered: boolean): Record<string, unknown> {
  return reply({
    defs: [
      {
        id: 1,
        api: "scenario_1",
        type: 1,
        typeName: "Scenario",
        value: 1,
        condition: 6,
        platform: 1,
      },
    ],
    account: [],
    save: { ...SAVE, flags: { "6": [1, 0, 0, 0] } },
    bestiary: {
      entries: [{ number: 28, name: "测试魔物", registered, areas: [71] }],
      areas: { "71": "测试塔" },
    },
  });
}

void test("an unregistered missable carries its status and introduction into the view", () => {
  const view = achievementView(parseAchievements(missableReply(false)), PROFILE, [MONSTER], {
    monsterNote: (book) => (book === 28 ? "测试提示。" : ""),
  });
  assert.ok(!("message" in view.bestiary));
  if ("message" in view.bestiary) return;
  assert.equal(view.bestiary.header, "魔物图鉴(全账号共用) 已登记 0 / 1 · 这个存档已错过 1 只");
  const monster = view.bestiary.areas[0]?.monsters[0];
  assert.ok(monster);
  assert.equal(monster.status, "不可再获得");
  assert.ok(monster.details.includes("出没：测试塔"));
  assert.ok(monster.details.includes("攻略：测试提示。"));
  assert.equal(monster.details.at(-1), "不可再获得");
  assert.ok(
    formatAchievements(parseAchievements(missableReply(false)), PROFILE).includes(
      "| 测试塔 | 0 / 1 · 已错过 1 | No.028 测试魔物 | No.028 |",
    ),
  );
});

void test("a registered monster is never marked missable", () => {
  const view = achievementView(parseAchievements(missableReply(true)), PROFILE, [MONSTER]);
  assert.ok(!("message" in view.bestiary));
  if ("message" in view.bestiary) return;
  assert.equal(view.bestiary.header, "魔物图鉴(全账号共用) 已登记 1 / 1");
  assert.equal(view.bestiary.areas[0]?.monsters[0]?.status, null);
});

void test("the treasure view groups by place and warns about lost chests", () => {
  const view = achievementView(parseAchievements(reply()), PROFILE);
  assert.ok(!("message" in view.treasure));
  if ("message" in view.treasure) return;
  assert.equal(view.treasure.header, "宝箱和隐藏道具(按地点) 宝箱 2 / 20 · 隐藏道具 1 / 3");
  assert.match(view.treasure.warning ?? "", /已错过 2 个宝箱/);
  assert.deepEqual(
    view.treasure.places.find((place) => place.name === "测试塔"),
    { name: "测试塔", chests: "2 / 4", hidden: "—", lost: "已错过 2", done: false },
  );
  assert.deepEqual(
    view.treasure.places.find((place) => place.name === "测试城"),
    { name: "测试城", chests: "1 / 3", hidden: "1 / 2", lost: "—", done: false },
  );
});

void test("the profile's hiddenItemAchievement keeps the hidden column without a type-2 row", () => {
  const save = {
    ...SAVE,
    hiddenItems: 0,
    treasure: [{ area: 1, name: "测试神殿", type: 1, total: 5, open: 2 }],
  };
  const view = achievementView(parseAchievements(reply({ save })), PROFILE);
  assert.ok(!("message" in view.treasure));
  if ("message" in view.treasure) return;
  assert.equal(view.treasure.hidden, true);
  assert.equal(view.treasure.header, "宝箱和隐藏道具(按地点) 宝箱 2 / 5 · 隐藏道具 0 / 0");
});

void test("a game without hidden items has no hidden column", () => {
  const profile: GameProfile = {
    ...PROFILE,
    key: "ff1",
    hiddenItemAchievement: undefined,
    chestCompletionAchievement: undefined,
    achievements: PROFILE.achievements.filter((info) => info.api !== "hidden_2"),
  };
  const save = {
    ...SAVE,
    chests: 2,
    hiddenItems: 0,
    treasure: [{ area: 1, name: "测试神殿", type: 1, total: 5, open: 2 }],
  };
  const view = achievementView(parseAchievements(reply({ save })), profile);
  assert.ok(!("message" in view.treasure));
  if ("message" in view.treasure) return;
  assert.equal(view.title, "FF1 成就 · 当前存档");
  assert.equal(view.treasure.hidden, false);
  assert.equal(view.treasure.header, "宝箱(按地点) 宝箱 2 / 5");
  assert.ok(
    formatAchievements(parseAchievements(reply({ save })), profile).includes(
      "| 地点 | 宝箱 | 不可回收 |",
    ),
  );
});

void test("an api containing hidden is not treated as the hidden-item achievement", async () => {
  const read = await readProfile("ff2", { FFPR_DEPS: PROFILE_ROOT });
  assert.equal(read.message, null);
  assert.equal(read.profile.hiddenItemAchievement, undefined);
  assert.equal(read.profile.chestCompletionAchievement, "treasure_box_1");
  const save = {
    ...SAVE,
    treasure: [{ area: 71, name: "测试塔", type: 1, total: 4, open: 2 }],
  };
  const view = achievementView(parseAchievements(reply({ save })), read.profile);
  assert.ok(!("message" in view.treasure));
  if ("message" in view.treasure) return;
  assert.equal(view.treasure.hidden, false);
  assert.match(view.treasure.warning ?? "", /「测试全宝箱」/);
});

void test("a save-less view has one summary line and no treasure table", () => {
  const view = achievementView(parseAchievements(reply({ save: null })), PROFILE);
  assert.deepEqual(view.summary, ["还没读档，只能看 Steam 的解锁情况。"]);
  assert.deepEqual(view.treasure, { message: "桥插件还读不到按地点的宝箱数" });
  assert.ok(view.rows.every((row) => row.save === "—"));
});
