import assert from "node:assert/strict";
import test from "node:test";
import { parseAchievements } from "../../../src/io/index.ts";
import {
  achievementView,
  formatAchievements,
  missedTreasureByArea,
  progressRows,
  readAchievements,
  type AchievementProgress,
  type AchievementView,
} from "../../../src/skills/progress/achievements.ts";
import type { GameProfile } from "../../../src/skills/progress/profiles/index.ts";
import { FakePilot } from "../../fixtures/io/fake-pilot.ts";
import { DEFS, loadProfile, reply, SAVE } from "./data.ts";

const PROFILE = await loadProfile();

function rows(
  data = parseAchievements(reply()),
  profile: GameProfile = PROFILE,
): AchievementProgress[] {
  return progressRows(data, profile);
}

function rowFor(api: string, data = parseAchievements(reply())): AchievementProgress {
  const row = rows(data).find((item) => item.api === api);
  assert.ok(row, `no row for ${api}`);
  return row;
}

function text(data = parseAchievements(reply()), profile: GameProfile = PROFILE): string {
  return formatAchievements(data, profile);
}

function view(data = parseAchievements(reply())): AchievementView {
  return achievementView(data, PROFILE);
}

void test("a raised scenario flag is done and a clear one is not", () => {
  assert.deepEqual([rowFor("scenario_1").current, rowFor("scenario_1").done], [1, true]);
  assert.deepEqual([rowFor("scenario_2").current, rowFor("scenario_2").done], [0, false]);
  const table = text();
  assert.ok(table.includes("| 测试的第一步 | 踏出了测试的第一步。 | ✓ | ✓ |"));
  assert.ok(table.includes("| 测试的第二步 | 踏出了测试的第二步。 | 未达成 |"));
});

void test("the save's chest count can trail Steam's unlocked flag", () => {
  const table = text();
  assert.ok(table.includes("| 测试开箱者 | 打开了两个测试宝箱。 | 2 / 2 ✓ | ✓ |"));
  assert.ok(table.includes("| 测试收藏家 | 打开了五个测试宝箱。 | 2 / 5 | — |"));
});

void test("the bestiary is marked as account-wide", () => {
  const row = rowFor("picture_2");
  assert.equal(row.current, 3);
  assert.equal(row.done, true);
  assert.equal(row.accountWide, true);
  const table = text();
  assert.ok(table.includes("3 / 2 ✓(全账号)"));
  assert.ok(table.includes("图鉴全账号共用，没有本档进度"));
});

void test("a type outside the save table is unreadable and says so", () => {
  const profile: GameProfile = {
    ...PROFILE,
    achievements: [
      ...PROFILE.achievements,
      {
        api: "magic_10",
        name: "测试青魔法",
        description: "学会了十个测试青魔法。",
        hidden: false,
      },
    ],
  };
  const defs = [
    ...DEFS,
    {
      id: 12,
      api: "magic_10",
      type: 20,
      typeName: "LearningBlueMagic",
      value: 10,
      condition: 0,
      platform: 1,
    },
  ];
  const data = parseAchievements(reply({ defs }));
  const row = rows(data, profile).find((item) => item.api === "magic_10");
  assert.ok(row);
  assert.equal(row.current, null);
  assert.equal(row.done, false);
  assert.ok(text(data, profile).includes("桥插件还读不到这些成就的本档进度"));
});

void test("no save shows only Steam's flags and a dash in the save column", () => {
  const table = text(parseAchievements(reply({ save: null })));
  assert.ok(table.includes("还没读档，只能看 Steam 的解锁情况。"));
  assert.ok(table.includes("| 测试的第一步 | 踏出了测试的第一步。 | — | ✓ |"));
  assert.equal(table.includes("还没读档，只能看 Steam 的解锁情况。\n本档达成"), false);
});

void test("no account data still formats the save's progress", () => {
  const data = parseAchievements(reply({ account: null }));
  assert.equal(data.account, null);
  const table = text(data);
  assert.ok(table.includes("Steam 进度读不到"));
  assert.ok(table.includes("本档达成"));
});

void test("a missing master value falls back to the number at the end of the API name", () => {
  const defs = DEFS.map((definition) =>
    definition.api === "chest_5" ? { ...definition, value: null } : definition,
  );
  const row = rowFor("chest_5", parseAchievements(reply({ defs })));
  assert.equal(row.target, 5);
});

void test("a tier is matched to its stat row by target, and other platforms are ignored", () => {
  const gil = rowFor("total_gil_100");
  assert.deepEqual([gil.current, gil.target, gil.done, gil.steam], [150, 100, true, true]);
  const chest = rows().filter((row) => row.api === "chest_2");
  assert.equal(chest.length, 1);
  assert.equal(chest[0]?.target, 2);
});

void test("all achievements counts the other rows, not its own account flag", () => {
  const row = rowFor("all_achievement");
  assert.equal(row.steam, false);
  assert.deepEqual([row.current, row.target, row.done], [6, 11, false]);
});

void test("hidden items aim at every hidden item and the area goal at its place", () => {
  const hidden = rowFor("hidden_2");
  const sealed = rowFor("sealed_3");
  assert.deepEqual([hidden.current, hidden.target], [1, 3]);
  assert.deepEqual([sealed.current, sealed.target], [0, 1]);
});

void test("two areas with one name share a row", () => {
  const save = {
    ...SAVE,
    treasure: [
      { area: 79, name: "测试森林", type: 1, total: 12, open: 2 },
      { area: 86, name: "测试森林", type: 1, total: 12, open: 1 },
    ],
  };
  const table = text(parseAchievements(reply({ save })));
  assert.ok(table.includes("| 测试森林 | 3 / 24 | — |"));
  assert.equal(table.split("测试森林").length, 2);
});

void test("boxes left in a one-time place are missed once its story flag is set", () => {
  const table = text();
  assert.ok(table.includes("| 测试塔 | 2 / 4 | — | 已错过 2 |"));
  assert.ok(table.includes("已错过 2 个宝箱，这个存档拿不到宝箱全收集成就(100%)"));
  assert.ok(table.includes("| 测试城二 | 0 / 5 | — | 限时:测试城逃脱结束前 |"));
});

void test("a one-time place taken in full and an ordinary place show no loss", () => {
  const save = {
    ...SAVE,
    treasure: [
      { area: 71, name: "测试塔", type: 1, total: 4, open: 4 },
      { area: 80, name: "普通地点", type: 1, total: 4, open: 3 },
    ],
  };
  const table = text(parseAchievements(reply({ save })));
  assert.ok(table.includes("| 测试塔 | 4 / 4 ✓ | — | — |"));
  assert.ok(table.includes("| 普通地点 | 3 / 4 | — | — |"));
});

void test("missedTreasureByArea reports each lost place with its name", () => {
  assert.deepEqual(missedTreasureByArea(parseAchievements(reply()), PROFILE), [
    { area: 71, place: "测试塔", missed: 2 },
  ]);
});

void test("readAchievements reads the typed client's achievements query", async () => {
  const pilot = new FakePilot().onQuery("achievements", reply());
  const data = await readAchievements(pilot);
  assert.equal(data.defs?.length, DEFS.length);
  assert.equal(data.save?.chests, 2);
  assert.deepEqual(pilot.calls, [{ kind: "query", q: "achievements", fields: {} }]);
});

void test("the view summary and treasure rows come from the same data", () => {
  const current = view();
  assert.equal(current.title, "FF5 成就 · 当前存档");
  assert.equal(current.summary[0], "游戏时间 02:03:04,存过 7 次");
  assert.match(current.summary[1] ?? "", /^本档达成 6 \/ 12 · Steam 已解锁 4 \/ 12$/);
  assert.equal(current.rows.length, 12);
});

void test("a null master is retried and then reported as not loaded", async () => {
  const pilot = new FakePilot().onQuery("achievements", [reply({ defs: null }), reply()]);
  const data = await readAchievements(pilot);
  assert.equal(data.defs?.length, DEFS.length);
  assert.equal(pilot.calls.length, 2);

  const stuck = parseAchievements(reply({ defs: null }));
  const viewWithoutMaster = view(stuck);
  assert.ok(viewWithoutMaster.summary.includes("成就主数据还没载入，稍后重试。"));
});

void test("the title screen shows the top-level treasure totals", () => {
  const data = parseAchievements(
    reply({
      save: null,
      treasure: [{ area: 7, name: "测试村", type: 1, total: 4, open: null }],
    }),
  );
  const current = view(data);
  assert.ok("header" in current.treasure);
  assert.match(current.treasure.header, /按地点/);
  const place = current.treasure.places[0];
  assert.ok(place);
  assert.equal(place.name, "测试村");
  assert.equal(place.chests, "读不到 / 4");
});
