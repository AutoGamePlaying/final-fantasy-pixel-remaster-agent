import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { join } from "node:path";
import test from "node:test";
import { loadGameData } from "../../../src/data/index.ts";
import { records } from "../../../src/shared/index.ts";
import {
  CONVERSION_ISSUE_KINDS,
  convertV1Plan,
  validateChapterPlan,
  type PlanConversion,
} from "../../../src/runner/index.ts";

const FIXTURE_DEPS = join(import.meta.dirname, "..", "..", "fixtures", "runner", "plan", "convert");
const PLAN_PATH = join(FIXTURE_DEPS, "v1-plan.json");

process.env.FFPR_DEPS = FIXTURE_DEPS;
process.env.FFPR_GAME_EXPORT = FIXTURE_DEPS;

async function fixturePlan(): Promise<Record<string, unknown>> {
  const parsed: unknown = JSON.parse(await readFile(PLAN_PATH, "utf8"));
  assert.ok(typeof parsed === "object" && parsed !== null && !Array.isArray(parsed));
  return parsed as Record<string, unknown>;
}

const data = await loadGameData("ff1");
const plan = await fixturePlan();
const conversion: PlanConversion = convertV1Plan(plan, data);

function stationByWhy(result: PlanConversion, why: string) {
  for (const segment of result.plan.segments) {
    const station = segment.stations.find((candidate) => candidate.why === why);
    if (station !== undefined) return station;
  }
  assert.fail(`没有找到测试站「${why}」`);
}

function issueAt(result: PlanConversion, station: number) {
  return result.issues.find((issue) => issue.station === station);
}

void test("唯一命中各类站时转成对应的游戏数据引用", () => {
  assert.equal(conversion.plan.version, 2);
  assert.equal(conversion.plan.chapter, 1);
  assert.deepEqual(stationByWhy(conversion, "唯一宝箱").target, {
    kind: "chest",
    mapId: 1,
    flagId: 11,
    name: "测试宝箱甲",
  });
  assert.deepEqual(stationByWhy(conversion, "多层地图宝箱").target, {
    kind: "chest",
    mapId: 1,
    flagId: 15,
    name: "测试多层宝箱",
  });
  assert.deepEqual(stationByWhy(conversion, "隐藏宝箱").target, {
    kind: "hiddenItem",
    mapId: 1,
    flagId: 14,
  });
  assert.deepEqual(stationByWhy(conversion, "无旗标隐藏道具").target, {
    kind: "hiddenItem",
    mapId: 1,
    cell: [4, 4],
    contentId: 41,
  });
  assert.deepEqual(stationByWhy(conversion, "唯一 NPC").target, {
    kind: "npc",
    mapId: 1,
    file: "entity_default.json",
    entityId: 42,
    name: "测试路人丙",
  });
  assert.deepEqual(stationByWhy(conversion, "唯一剧情事件").target, {
    kind: "event",
    mapId: 1,
    file: "ev_town.json",
    entityId: 7,
    name: "测试剧情甲",
  });
  const mechanism = stationByWhy(conversion, "机关事件");
  assert.equal(mechanism.do, "talk");
  assert.deepEqual(mechanism.target, {
    kind: "event",
    mapId: 1,
    file: "ev_switch.json",
    entityId: 30,
    name: "测试机关扉",
  });
  assert.deepEqual(stationByWhy(conversion, "首领事件").target, {
    kind: "boss",
    groupId: 701,
    name: "测试首领战",
  });
  assert.deepEqual(stationByWhy(conversion, "存档点").target, {
    kind: "savePoint",
    mapId: 1,
    cell: [0, 1],
    name: "测试存档点",
  });
  assert.deepEqual(stationByWhy(conversion, "回复点").target, {
    kind: "restorePoint",
    mapId: 1,
    cell: [0, 2],
    name: "测试回复点",
  });
  assert.deepEqual(stationByWhy(conversion, "商店").target, {
    kind: "shop",
    shopId: 100,
  });
  assert.deepEqual(stationByWhy(conversion, "唯一出口").target, {
    kind: "exit",
    mapId: 1,
    cell: [15, 15],
    name: "去测试洞窟",
    toMap: 2,
    toPoint: 3,
  });
  assert.deepEqual(stationByWhy(conversion, "整张地图移动").target, {
    kind: "map",
    mapId: 2,
    name: "测试洞窟",
  });
  assert.deepEqual(stationByWhy(conversion, "整张地图存档").target, {
    kind: "map",
    mapId: 1,
    name: "测试镇",
  });
  const grind = stationByWhy(conversion, "刷图鉴和青魔法");
  assert.equal(grind.do, "grind");
  assert.deepEqual(grind.until, { bestiary: [500], blueMagic: [30], minutes: 5 });
  const choose = stationByWhy(conversion, "回答 NPC 选项");
  assert.equal(choose.do, "choose");
  assert.equal(choose.choose, "是");
});

void test("同格多个、空格子、墙、缺地图和读不懂的站都不转并带中文原因", () => {
  for (const station of [3, 4, 6, 15]) {
    const issue = issueAt(conversion, station);
    assert.ok(issue, `第 ${station} 站要有问题记录`);
    assert.equal(issue.kind, "ambiguous");
    assert.ok(issue.candidates.length >= 2, `第 ${station} 站要列出候选`);
    assert.equal(issue.segment, 0);
  }
  const wall = issueAt(conversion, 10);
  assert.ok(wall);
  assert.equal(wall.kind, "wall");
  assert.ok(wall.candidates.some((candidate) => candidate.includes("测试首领战")));
  assert.equal(issueAt(conversion, 19)?.kind, "not-found");
  assert.equal(issueAt(conversion, 21)?.kind, "map-missing");
  assert.equal(issueAt(conversion, 22)?.kind, "unknown-action");
  assert.equal(issueAt(conversion, 23)?.kind, "invalid");
  assert.equal(issueAt(conversion, 24), undefined);
  assert.equal(conversion.plan.segments[0]?.stations.length, 16);
  const segmentStats = conversion.stats.segments[0];
  assert.ok(segmentStats);
  assert.equal(segmentStats.stations, 25);
  assert.equal(conversion.stats.converted, 16);
  assert.equal(segmentStats.issues, 9);
});

void test("规则表照搬、成长目标和兜底改成地图引用、跳过项改成编号", () => {
  const segment = conversion.plan.segments[0];
  assert.ok(segment);
  assert.deepEqual(segment.battle[0]?.tables[0], {
    version: 2,
    summary: "测试普攻",
    roles: {},
    reactions: [],
    phases: [],
    rules: [{ who: "all", do: "攻击" }],
  });
  assert.deepEqual(segment.bosses[0]?.target, {
    kind: "boss",
    groupId: 701,
    name: "测试怪影",
  });
  const boss = segment.bosses[0];
  assert.ok(boss);
  assert.equal(boss.healFirst, true);
  assert.deepEqual(boss.saveFirst, {
    kind: "savePoint",
    mapId: 1,
    cell: [0, 1],
    name: "测试存档点",
  });
  assert.deepEqual(segment.prep.buy, [
    {
      item: "测试药水",
      count: 1,
      shop: { kind: "shop", shopId: 100 },
      clerk: {
        kind: "npc",
        mapId: 1,
        file: "entity_default.json",
        entityId: 35,
        name: "测试店员",
      },
    },
  ]);
  assert.equal(segment.turnBack.length, 2);
  assert.deepEqual(segment.dropped?.[0]?.target, {
    kind: "chest",
    mapId: 1,
    flagId: 11,
    name: "测试宝箱甲",
  });
  assert.deepEqual(conversion.plan.growth[0]?.where, {
    kind: "map",
    mapId: 2,
    name: "测试洞窟",
  });
  assert.deepEqual(conversion.plan.fallback.bossLost.where, {
    kind: "map",
    mapId: 2,
    name: "测试洞窟",
  });
  assert.equal(conversion.plan.fallback.retries, 2);
  const skipped = conversion.plan.skipped;
  assert.ok(skipped);
  assert.deepEqual(
    skipped.map((entry) => entry.kind),
    ["bestiary", "blueMagic", "shop", "boss"],
  );
  assert.deepEqual(skipped[0], {
    kind: "bestiary",
    monsterId: 50,
    name: "500 测试怪",
    why: "测试跳过图鉴",
  });
  assert.deepEqual(skipped[1], {
    kind: "blueMagic",
    contentId: 30,
    name: "Test Spark",
    why: "测试跳过青魔法",
  });
  assert.deepEqual(skipped[2], {
    kind: "shop",
    target: { kind: "shop", shopId: 100 },
    why: "测试跳过商店",
  });
  assert.equal(skipped[3]?.kind, "boss");
  assert.equal(conversion.stats.issues.unsupported, 2);
});

void test("转换出的 v2 计划通过结构校验", () => {
  const validation = validateChapterPlan(conversion.plan);
  assert.ok(validation.ok, validation.problems.join("\n"));
  assert.equal(conversion.plan.segments[0]?.stations.length, conversion.stats.converted);
  for (const kind of CONVERSION_ISSUE_KINDS) {
    assert.equal(typeof conversion.stats.issues[kind], "number");
  }
});

void test("旧格式的按角色规则表转成 v2 规则表", () => {
  const clone = structuredClone(plan);
  const segment = records(clone.segments)[0];
  assert.ok(segment);
  const entry = records(segment.battle)[0];
  assert.ok(entry);
  entry.tables = [{ 角色甲: [{ do: "攻击" }] }];
  const result = convertV1Plan(clone, data);
  assert.deepEqual(result.plan.segments[0]?.battle[0]?.tables[0], {
    version: 2,
    roles: {},
    reactions: [],
    phases: [],
    rules: [{ who: "角色甲", do: "攻击" }],
  });
  assert.equal(result.issues.filter((issue) => issue.kind === "rules").length, 0);
});

void test("解析不了的规则表会报问题并丢掉", () => {
  const clone = structuredClone(plan);
  const segment = records(clone.segments)[0];
  assert.ok(segment);
  const entry = records(segment.battle)[0];
  assert.ok(entry);
  entry.tables = [{ version: 1 }];
  const result = convertV1Plan(clone, data);
  const issue = result.issues.find((candidate) => candidate.kind === "rules");
  assert.ok(issue);
  assert.match(issue.reason, /规则表解析不了/);
  assert.equal(result.plan.segments[0]?.battle.length, 0);
});

void test("采购项没有商店卖时记问题且不猜商店", () => {
  const clone = structuredClone(plan);
  const segment = records(clone.segments)[0];
  assert.ok(segment);
  const prep = segment.prep;
  assert.ok(typeof prep === "object" && prep !== null && !Array.isArray(prep));
  (prep as Record<string, unknown>).buy = [{ item: "测试闪光", count: 1 }];
  const result = convertV1Plan(clone, data);
  const issue = result.issues.find((candidate) => candidate.reason.includes("测试闪光"));
  assert.ok(issue);
  assert.equal(issue.kind, "not-found");
  assert.deepEqual(result.plan.segments[0]?.prep.buy, []);
});

void test("首领要存档但找不到唯一存档点时 saveFirst 留空并记问题", () => {
  const clone = structuredClone(plan);
  const segment = records(clone.segments)[0];
  assert.ok(segment);
  const bosses = records(segment.bosses);
  const boss = bosses[0];
  assert.ok(boss);
  boss.saveFirst = true;
  segment.stations = records(segment.stations).filter((entry) => entry.do !== "save");
  const withoutSavePoints = structuredClone(data);
  const result = convertV1Plan(clone, {
    ...withoutSavePoints,
    savePoints: [],
  });
  const issue = result.issues.find((candidate) => candidate.reason.includes("saveFirst 填不了"));
  assert.ok(issue);
  assert.equal(issue.kind, "not-found");
  assert.equal(result.plan.segments[0]?.bosses[0]?.saveFirst, null);
});
