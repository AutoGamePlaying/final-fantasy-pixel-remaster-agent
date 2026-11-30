import assert from "node:assert/strict";
import test from "node:test";
import { isRecord } from "../../../src/shared/index.ts";
import {
  CHAPTER_PLAN_STRUCTURE_GUIDE,
  MINIMAL_CHAPTER_PLAN_EXAMPLE,
  PLAN_REFERENCE_KINDS,
  PLAN_SKIPPED_KINDS,
  PLAN_STATION_ACTION_NAMES,
  validateChapterPlan,
} from "../../../src/runner/index.ts";
import { segmentOf, stationOf, validPlanValue } from "./helpers.ts";

function problemsOf(plan: unknown): readonly string[] {
  return validateChapterPlan(plan).problems;
}

function assertProblem(plan: unknown, expected: string): void {
  const problems = problemsOf(plan);
  assert.ok(
    problems.some((problem) => problem.includes(expected)),
    `没有找到「${expected}」:\n${problems.join("\n")}`,
  );
}

function arrayRecord(value: unknown, index = 0): Record<string, unknown> {
  assert.ok(Array.isArray(value));
  const entry: unknown = (value as unknown[])[index];
  assert.ok(isRecord(entry));
  return entry;
}

void test("合法的自编 v2 章计划通过结构校验", async () => {
  const plan = await validPlanValue();
  assert.deepEqual(validateChapterPlan(plan), { ok: true, problems: [] });
});

void test("非对象和章级必填字段得到中文问题", async () => {
  assert.deepEqual(problemsOf(null), ["章计划要是 JSON 对象"]);
  const plan = await validPlanValue();
  plan.version = 1;
  plan.chapter = 0;
  plan.goal = "";
  plan.notes = 3;
  for (const field of [
    "version 要是 2",
    "chapter 要是正整数",
    "goal 要是非空字符串",
    "notes 要是字符串",
  ]) {
    assertProblem(plan, field);
  }
});

void test("章计划必须写收尾事件引用", async () => {
  const plan = await validPlanValue();
  delete plan.endEvent;
  assertProblem(plan, "endEvent要写成游戏数据引用对象");
  plan.endEvent = { kind: "boss", groupId: 9 };
  assertProblem(plan, "endEvent.kind 不能用 boss");
});

void test("段号和站号必须从 0 开始连续", async () => {
  const plan = await validPlanValue();
  segmentOf(plan, 1).index = 2;
  stationOf(plan, 1).index = 0;
  assertProblem(plan, "第 2 段.index 要是 1");
  assertProblem(plan, "第 1 段第 2 站.index 要是 1");
});

void test("站点动作和引用种类必须合法且互相匹配", async () => {
  const plan = await validPlanValue();
  stationOf(plan, 0).do = "switch";
  stationOf(plan, 1).target = { kind: "npc", mapId: 9001, file: "ev_test.json", entityId: 1 };
  assertProblem(plan, "第 1 段第 1 站.do 不认识:switch");
  assertProblem(plan, "第 1 段第 2 站.target.kind 不能用 npc");
});

void test("每种引用键都检查自己的编号和文件格式", async (context) => {
  const cases = [
    { name: "地图号", station: 0, target: { kind: "map", mapId: 0 }, field: "mapId" },
    {
      name: "事件层文件",
      station: 2,
      target: { kind: "event", mapId: 9001, file: "../ev_test.json", entityId: 7 },
      field: "file",
    },
    {
      name: "NPC 实体号",
      station: 6,
      target: { kind: "npc", mapId: 9001, file: "ev_test.json", entityId: -1 },
      field: "entityId",
    },
    {
      name: "宝箱旗标",
      station: 3,
      target: { kind: "chest", mapId: 9002, flagId: -1 },
      field: "flagId",
    },
    {
      name: "隐藏道具键二选一",
      station: 4,
      target: { kind: "hiddenItem", mapId: 9002, flagId: 8, cell: [4, 6] },
      field: "恰写一个",
    },
    {
      name: "无旗标隐藏道具的内容号",
      station: 5,
      target: { kind: "hiddenItem", mapId: 9002, cell: [4, 6], contentId: 0 },
      field: "contentId",
    },
    { name: "商店号", station: 8, target: { kind: "shop", shopId: 0 }, field: "shopId" },
    { name: "遇敌组号", station: 13, target: { kind: "boss", groupId: 0 }, field: "groupId" },
    {
      name: "出口格子",
      station: 1,
      target: { kind: "exit", mapId: 9001, cell: [10, -1] },
      field: "cell",
    },
    {
      name: "出口落点必须依附目标地图",
      station: 1,
      target: { kind: "exit", mapId: 9001, cell: [10, 20], toPoint: 2 },
      field: "toPoint 必须和 toMap 一起写",
    },
    {
      name: "存档点地图",
      station: 10,
      target: { kind: "savePoint", mapId: 0, cell: [8, 9] },
      field: "mapId",
    },
    {
      name: "回复点格子",
      station: 9,
      target: { kind: "restorePoint", mapId: 9002, cell: [3] },
      field: "cell",
    },
  ];
  for (const entry of cases) {
    await context.test(entry.name, async () => {
      const plan = await validPlanValue();
      stationOf(plan, entry.station).target = entry.target;
      assertProblem(plan, `第 1 段第 ${entry.station + 1} 站`);
      assertProblem(plan, entry.field);
    });
  }
});

void test("选择、购买和可选标记只能带适合自己动作的字段", async () => {
  const plan = await validPlanValue();
  stationOf(plan, 0).choose = 0;
  stationOf(plan, 7).choose = -1;
  stationOf(plan, 0).items = [];
  stationOf(plan, 8).items = [{ item: "", count: 0 }];
  stationOf(plan, 0).optional = "yes";
  assertProblem(plan, "第 1 段第 1 站.choose 只有 do=choose 才能写");
  assertProblem(plan, "第 1 段第 8 站.choose 要写 0 开始的选项序号或非空选项文字");
  assertProblem(plan, "第 1 段第 1 站.items 只有 do=buy 才能写");
  assertProblem(plan, "第 1 段第 9 站.items[0].count 要是正整数");
  assertProblem(plan, "第 1 段第 1 站.optional 要是布尔值");
});

void test("刷怪站必须有可解析的停止目标", async () => {
  const plan = await validPlanValue();
  const grind = stationOf(plan, 12);
  grind.until = { bestiary: [], battles: 0, minutes: -1 };
  stationOf(plan, 0).until = { battles: 1 };
  assertProblem(plan, "第 1 段第 13 站.until.bestiary 要写成非空数组");
  assertProblem(plan, "第 1 段第 13 站.until.battles 要是正整数");
  assertProblem(plan, "第 1 段第 13 站.until.minutes 要是正数");
  assertProblem(plan, "第 1 段第 1 站.until 只有 do=grind 才能写");
});

void test("普通战斗规则表复用 strategy 解析并报告段内位置", async () => {
  const plan = await validPlanValue();
  const battle = arrayRecord(segmentOf(plan).battle);
  const table = arrayRecord(battle.tables);
  table.rules = [{ who: "all", if: "self.hass(毒)", do: "攻击" }];
  assertProblem(plan, "第 1 段.battle[0].tables[0]");
  assertProblem(plan, "不认识的方法 hass");
});

void test("首领引用、准备开关和首领规则表都检查结构", async () => {
  const plan = await validPlanValue();
  const boss = arrayRecord(segmentOf(plan).bosses);
  boss.target = { kind: "map", mapId: 9002 };
  boss.healFirst = "yes";
  boss.tables = [];
  assertProblem(plan, "第 1 段.bosses[0].target.kind 不能用 map");
  assertProblem(plan, "第 1 段.bosses[0].healFirst 要是布尔值");
  assertProblem(plan, "第 1 段.bosses[0].tables 要有 1 到 3 套规则表");
});

void test("出发准备的职业、采购和队列字段完整", async () => {
  const plan = await validPlanValue();
  const prep = segmentOf(plan).prep;
  assert.ok(isRecord(prep));
  const job = arrayRecord(prep.jobs);
  job.job = "";
  job.abilities = [""];
  prep.equip = "auto";
  prep.buy = [{ item: "测试药水", count: -1 }];
  assertProblem(plan, "第 1 段.prep.jobs[0].job 要是非空字符串");
  assertProblem(plan, "第 1 段.prep.jobs[0].abilities 要是非空字符串的数组");
  assertProblem(plan, "第 1 段.prep.equip 只能是 optimize 或 keep");
  assertProblem(plan, "第 1 段.prep.buy[0].count 要是正整数");
});

void test("回头条件和删除站点说明都能静态检查", async () => {
  const plan = await validPlanValue();
  const segment = segmentOf(plan);
  segment.turnBack = [{ when: "party.lowest_hp_pct < 101", then: "replan" }];
  const dropped = arrayRecord(segmentOf(plan, 1).dropped);
  dropped.why = "";
  assertProblem(plan, "第 1 段.turnBack[0].when 的百分比要在 0 到 100 之间");
  assertProblem(plan, "第 1 段.turnBack[0].then 只能是 heal-and-continue");
  assertProblem(plan, "第 2 段.dropped[0].why 要写清楚为什么不做这一站");
});

void test("成长目标和兜底设置只接受可执行的数值与地图引用", async () => {
  const plan = await validPlanValue();
  const growth = arrayRecord(plan.growth);
  growth.before = 9;
  growth.where = { kind: "exit", mapId: 9003, index: 0 };
  growth.maxMinutes = 0;
  const fallback = plan.fallback;
  assert.ok(isRecord(fallback));
  fallback.retries = 4;
  fallback.healBelowPct = 80;
  const bossLost = fallback.bossLost;
  assert.ok(isRecord(bossLost));
  bossLost.where = { kind: "shop", shopId: 91 };
  assertProblem(plan, "growth[0].before 要在 0 到 1 之间");
  assertProblem(plan, "growth[0].where.kind 不能用 exit");
  assertProblem(plan, "growth[0].maxMinutes 要是正数");
  assertProblem(plan, "fallback.retries 要是 0 到 3 的整数");
  assertProblem(plan, "fallback.healBelowPct 要是 10 到 60 之间的数");
  assertProblem(plan, "fallback.bossLost.where.kind 不能用 shop");
});

void test("每个跳过项都有合法种类、引用和中文原因", async () => {
  const plan = await validPlanValue();
  const skipped = arrayRecord(plan.skipped, 2);
  skipped.why = " ";
  skipped.target = { kind: "chest", mapId: 9002, flagId: 9 };
  assertProblem(plan, "skipped[2].why 要写清楚为什么跳过");
  assertProblem(plan, "skipped[2].target.kind 不能用 chest");
});

void test("出发采购必须带商店引用，店员引用只能指向 NPC", async () => {
  const plan = await validPlanValue();
  const prep = segmentOf(plan).prep;
  assert.ok(isRecord(prep));
  prep.buy = [
    { item: "测试药水", count: 1 },
    {
      item: "测试药水",
      count: 1,
      shop: { kind: "shop", shopId: 91 },
      clerk: { kind: "shop", shopId: 91 },
    },
  ];
  assertProblem(plan, "第 1 段.prep.buy[0].shop要写成游戏数据引用对象");
  assertProblem(plan, "第 1 段.prep.buy[1].clerk.kind 不能用 shop");
});

void test("首领前存档要么为空，要么是存档点引用", async () => {
  const plan = await validPlanValue();
  const boss = arrayRecord(segmentOf(plan).bosses);
  boss.saveFirst = { kind: "restorePoint", mapId: 9002, cell: [3, 4] };
  assertProblem(plan, "第 1 段.bosses[0].saveFirst.kind 不能用 restorePoint");
  boss.saveFirst = "true";
  assertProblem(plan, "第 1 段.bosses[0].saveFirst要写成游戏数据引用对象");
});

void test("工具说明内嵌的一段两站最小示例通过结构校验", () => {
  assert.deepEqual(validateChapterPlan(MINIMAL_CHAPTER_PLAN_EXAMPLE), {
    ok: true,
    problems: [],
  });
  assert.ok(
    CHAPTER_PLAN_STRUCTURE_GUIDE.includes(JSON.stringify(MINIMAL_CHAPTER_PLAN_EXAMPLE, null, 2)),
  );
});

void test("同一段缺的必填字段合成一条并说明类型", async () => {
  const plan = await validPlanValue();
  plan.segments = [{}];
  const segmentProblems = problemsOf(plan).filter((problem) => problem.startsWith("第 1 段"));
  assert.equal(segmentProblems.length, 1);
  const problem = segmentProblems[0];
  assert.ok(problem !== undefined);
  assert.match(problem, /第 1 段缺 version（数值 2）、index（从 0 连续的整数段下标）/u);
  assert.match(problem, /section（非空字符串）、goal（非空字符串）、prep（对象）/u);
  assert.match(problem, /stations（数组）、battle（数组）、bosses（数组）、turnBack（数组）/u);
  assert.match(problem, /submit_chapter_plan 工具说明/u);
});

void test("枚举字段退回时列出全部合法值，缺 do 时说明是必填字符串", async () => {
  const plan = await validPlanValue();
  delete stationOf(plan, 0).do;
  stationOf(plan, 1).target = { kind: "unknown" };
  const prep = segmentOf(plan).prep;
  assert.ok(isRecord(prep));
  prep.equip = "auto";
  prep.rows = [{ member: "角色甲", row: "middle" }];
  segmentOf(plan).turnBack = [{ when: "party.dead > 0", then: "replan" }];
  plan.skipped = [{ kind: "other", why: "测试" }];

  const problems = problemsOf(plan);
  for (const action of PLAN_STATION_ACTION_NAMES) {
    assert.ok(
      problems.some(
        (problem) => problem.includes("do 不认识:undefined") && problem.includes(action),
      ),
    );
  }
  assertProblem(plan, "do 是必填字符串");
  for (const kind of PLAN_REFERENCE_KINDS) assertProblem(plan, kind);
  assertProblem(plan, "prep.equip 只能是 optimize 或 keep");
  assertProblem(plan, "row 只能是 front 或 back");
  assertProblem(plan, "then 只能是 heal-and-continue");
  for (const kind of PLAN_SKIPPED_KINDS) {
    assert.ok(
      problems.some(
        (problem) => problem.startsWith("skipped[0].kind 不认识:other") && problem.includes(kind),
      ),
    );
  }
});

void test("turnBack 的条件错误说明语法且不能拿 station-error 跳过失败", async () => {
  const plan = await validPlanValue();
  segmentOf(plan).turnBack = [{ when: "station-error", then: "heal-and-continue" }];
  assertProblem(plan, "左值只能是 party.lowest_hp_pct、party.mp_pct、party.dead 或 item.道具名");
  assertProblem(plan, "不能写 station-error，也不能跳过失败站");
});
