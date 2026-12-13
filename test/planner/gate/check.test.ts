import assert from "node:assert/strict";
import test from "node:test";
import type {
  BossReference,
  ChapterSkipped,
  NpcReference,
  PlanPrepPurchase,
  SavePointReference,
  ShopReference,
  StationTarget,
} from "../../../src/runner/index.ts";
import { formatGateProblem, type GateResult } from "../../../src/planner/gate/index.ts";
import type { FlagGraph } from "../../../src/data/index.ts";
import {
  DEFAULT_FALLBACK,
  check,
  graph,
  makePlan,
  reasons,
  severityProblems,
  type StationInput,
} from "./helpers.ts";

function map(mapId: number): StationTarget {
  return { kind: "map", mapId };
}

function chest(flagId: number, mapId = 501): StationTarget {
  return { kind: "chest", mapId, flagId };
}

function event(entityId: number, mapId = 501, file = "ev_gate.json"): StationTarget {
  return { kind: "event", mapId, file, entityId };
}

function npc(entityId: number, mapId = 501, file = "entity_default.json"): NpcReference {
  return { kind: "npc", mapId, file, entityId };
}

function hidden(flagId: number): StationTarget {
  return { kind: "hiddenItem", mapId: 501, flagId };
}

function boss(groupId: number): BossReference {
  return { kind: "boss", groupId };
}

function shop(shopId: number): ShopReference {
  return { kind: "shop", shopId };
}

function station(
  target: StationTarget,
  doAction: StationInput["do"],
  extra: Omit<StationInput, "target" | "do"> = {},
): StationInput {
  return { target, do: doAction, ...extra };
}

function failure(result: GateResult, fragment: string) {
  const match = severityProblems(result, "退回").find((problem) =>
    problem.reason.includes(fragment),
  );
  assert.ok(match, `没有找到含「${fragment}」的退回：\n${reasons(result)}`);
  return match;
}

function warning(result: GateResult, fragment: string) {
  const match = severityProblems(result, "警告").find((problem) =>
    problem.reason.includes(fragment),
  );
  assert.ok(match, `没有找到含「${fragment}」的警告：\n${reasons(result)}`);
  return match;
}

void test("所有引用唯一解析时关口通过", () => {
  const result = check(
    makePlan({
      stations: [station(map(501), "move"), station(chest(11), "open")],
    }),
  );
  assert.equal(result.ok, true, reasons(result));
  assert.deepEqual(result.problems, []);
});

void test("引用的地图不存在时退回", () => {
  const result = check(makePlan({ stations: [station(map(999), "move")] }));
  assert.equal(result.ok, false);
  failure(result, "地图 999");
});

void test("引用的对象不存在时退回", () => {
  const result = check(makePlan({ stations: [station(chest(77), "open")] }));
  assert.equal(result.ok, false);
  failure(result, "没有找到");
});

void test("同键对象不唯一时退回并列出候选", () => {
  const result = check(makePlan({ stations: [station(event(8), "story")] }));
  assert.equal(result.ok, false);
  const problem = failure(result, "引用键不唯一");
  assert.ok(problem.candidates.some((candidate) => candidate.includes("重复甲")));
  assert.ok(problem.candidates.some((candidate) => candidate.includes("重复乙")));
});

void test("无旗标隐藏道具要用格子加内容号才能唯一解析", () => {
  const pass = check(
    makePlan({
      stations: [station({ kind: "hiddenItem", mapId: 501, cell: [4, 4], contentId: 76 }, "open")],
    }),
  );
  assert.equal(pass.ok, true, reasons(pass));
  const fail = check(
    makePlan({ stations: [station({ kind: "hiddenItem", mapId: 501, cell: [4, 4] }, "open")] }),
  );
  assert.equal(fail.ok, false);
  failure(fail, "引用键不唯一");
});

void test("墙上的宝箱能从相邻可站格够到", () => {
  const result = check(makePlan({ stations: [station(chest(12), "open")] }));
  assert.equal(result.ok, true, reasons(result));
});

void test("四邻都是墙的宝箱退回并给出附近可站格", () => {
  const result = check(makePlan({ stations: [station(chest(13), "open")] }));
  assert.equal(result.ok, false);
  const problem = failure(result, "四邻也不可站");
  assert.equal(problem.station, 0);
});

void test("没有碰撞数据的地图只给无法确认警告", () => {
  const result = check(makePlan({ stations: [station(chest(21, 502), "open")] }));
  assert.equal(result.ok, true, reasons(result));
  warning(result, "没有碰撞数据");
});

void test("剧情旗标按前面站点的效果推进后可以触发", () => {
  const result = check(
    makePlan({
      stations: [station(event(1), "story"), station(event(2), "story")],
    }),
  );
  assert.equal(result.ok, true, reasons(result));
});

void test("缺旗标时退回并给出能设它的事件", () => {
  const result = check(makePlan({ stations: [station(event(2), "story")] }));
  assert.equal(result.ok, false);
  const problem = failure(result, "缺旗标 GateFlag[1]");
  assert.match(problem.reason, /当前 GateFlag\[1\]=0/u);
  assert.match(problem.reason, /放在本站之前/u);
  assert.ok(problem.candidates.some((candidate) => candidate.includes("剧情起")));
});

void test("收尾事件的必经剧情缺站才退回，完整主线通过", () => {
  const parsed = JSON.parse(
    JSON.stringify(graph).replaceAll("GateFlag", "ScenarioFlag1"),
  ) as FlagGraph;
  const firstWrite = parsed.nodes.find((node) => node.entityId === 1)?.writes[0];
  assert.ok(firstWrite);
  const scenarioGraph: FlagGraph = {
    ...parsed,
    nodes: parsed.nodes.map((node) => {
      const withLayer = { ...node, layer: node.layer ?? "ev_gate" };
      return node.entityId === 2
        ? { ...withLayer, writes: [{ ...firstWrite, index: 2 }] }
        : withLayer;
    }),
  };
  const full = check(
    makePlan({ stations: [station(event(1), "story"), station(event(2), "story")] }),
    { flagGraph: scenarioGraph },
  );
  assert.equal(full.ok, true, reasons(full));
  assert.equal(
    full.problems.some((problem) => problem.reason.includes("必经剧情缺少")),
    false,
  );

  const missing = check(makePlan({ stations: [] }), { flagGraph: scenarioGraph });
  assert.equal(missing.ok, false);
  const problem = failure(missing, "必经剧情缺少对应的剧情站或选项站");
  assert.match(problem.reason, /ev_gate\.json#1/u);
  assert.match(problem.reason, /剧情起/u);
  assert.match(problem.reason, /补 do=story 站/u);
  assert.match(problem.reason, /do=choose 和 choose/u);
});

void test("没有旗标图时剧情站只给无法确认警告", () => {
  const result = check(makePlan({ stations: [station(event(2), "story")] }), {});
  assert.equal(result.ok, true, reasons(result));
  warning(result, "没有提供旗标图");
});

void test("脚本缺失的剧情站只给无法确认警告", () => {
  const result = check(makePlan({ stations: [station(event(5), "story")] }));
  assert.equal(result.ok, true, reasons(result));
  warning(result, "无法确认");
});

void test("首领组有 EncountBoss 事件时通过", () => {
  const result = check(makePlan({ stations: [station(boss(901), "boss")] }));
  assert.equal(result.ok, true, reasons(result));
});

void test("实心首领事件本格是墙时从相邻格调查", () => {
  const result = check(makePlan({ stations: [station(boss(904), "boss")] }));
  assert.equal(result.ok, true, reasons(result));
});

void test("实心剧情事件本格是墙时从相邻格调查", () => {
  const result = check(makePlan({ stations: [station(event(9), "story")] }));
  assert.equal(result.ok, true, reasons(result));
});

void test("遇敌组存在但没有 EncountBoss 时退回并给出候选战斗事件", () => {
  const result = check(makePlan({ stations: [station(boss(903), "boss")] }));
  assert.equal(result.ok, false);
  const problem = failure(result, "EncountBoss");
  assert.ok(problem.candidates.some((candidate) => candidate.includes("EncountBoss 组 901")));
});

void test("首领事件在墙上时退回", () => {
  const result = check(makePlan({ stations: [station(boss(902), "boss")] }));
  assert.equal(result.ok, false);
  failure(result, "是墙");
});

void test("首领组不存在时退回", () => {
  const result = check(makePlan({ stations: [station(boss(999), "boss")] }));
  assert.equal(result.ok, false);
  failure(result, "没有找到遇敌组 999");
});

void test("没有旗标图的首领站只给无法确认警告", () => {
  const result = check(makePlan({ stations: [station(boss(901), "boss")] }), {});
  assert.equal(result.ok, true, reasons(result));
  warning(result, "没有提供旗标图");
});

void test("商店卖的东西可以买", () => {
  const result = check(
    makePlan({
      stations: [
        station(shop(601), "buy", {
          items: [
            { item: "测试药水", count: 2 },
            { item: "72", count: 1 },
          ],
        }),
      ],
    }),
  );
  assert.equal(result.ok, true, reasons(result));
});

void test("商店不卖的东西退回并列出货架", () => {
  const result = check(
    makePlan({
      stations: [station(shop(601), "buy", { items: [{ item: "测试以太", count: 1 }] })],
    }),
  );
  assert.equal(result.ok, false);
  const problem = failure(result, "不卖「测试以太」");
  assert.ok(problem.candidates.some((candidate) => candidate.includes("测试药水")));
});

void test("没有店员的商店只给无法确认警告", () => {
  const result = check(
    makePlan({
      stations: [station(shop(602), "buy", { items: [{ item: "测试以太", count: 1 }] })],
    }),
  );
  assert.equal(result.ok, true, reasons(result));
  warning(result, "没有店员");
});

void test("脚本分支里的选项序号通过", () => {
  for (const plan of [
    makePlan({ stations: [station(event(4), "choose", { choose: 0 })] }),
    makePlan({ stations: [station(npc(20), "choose", { choose: 1 })] }),
  ]) {
    const result = check(plan);
    assert.equal(result.ok, true, reasons(result));
  }
});

void test("Select(mode=0) 只写分支 1 时选项 0（是）同样通过，越界序号 2 退回", () => {
  const modified = structuredClone(graph);
  const singleBranchGraph: FlagGraph = {
    ...modified,
    nodes: modified.nodes.map((node) => {
      if (node.entityId !== 20 || node.objectKind !== "npc") return node;
      return {
        ...node,
        effects: node.effects.map((entry) =>
          entry.effect.kind === "choice"
            ? { ...entry, effect: { ...entry.effect, mode: 0 } }
            : entry,
        ),
        reads: node.reads.filter(
          (read) =>
            !(
              read.path.kind === "atom" &&
              read.path.condition.kind === "comparison" &&
              read.path.condition.right.kind === "immediate" &&
              read.path.condition.right.value === 0
            ),
        ),
      };
    }),
  };
  const passZero = check(makePlan({ stations: [station(npc(20), "choose", { choose: 0 })] }), {
    flagGraph: singleBranchGraph,
  });
  assert.equal(passZero.ok, true, reasons(passZero));

  const rejectTwo = check(makePlan({ stations: [station(npc(20), "choose", { choose: 2 })] }), {
    flagGraph: singleBranchGraph,
  });
  assert.equal(rejectTwo.ok, false);
  failure(rejectTwo, "选项序号 2");
});

void test("分支里没有的选项序号退回并列出可用序号", () => {
  const result = check(makePlan({ stations: [station(event(4), "choose", { choose: 5 })] }));
  assert.equal(result.ok, false);
  const problem = failure(result, "选项序号 5");
  assert.ok(problem.candidates.some((candidate) => candidate.includes("0、1")));
});

void test("选项文字无法从脚本核对时警告", () => {
  const result = check(makePlan({ stations: [station(event(4), "choose", { choose: "是" })] }));
  assert.equal(result.ok, true, reasons(result));
  warning(result, "没有选项文字");
});

void test("没有 Select 的脚本做选项站时退回", () => {
  const result = check(makePlan({ stations: [station(event(1), "choose", { choose: 0 })] }));
  assert.equal(result.ok, false);
  failure(result, "没有 Select");
});

void test("跳过还能买到的宝箱不警告", () => {
  const skipped: ChapterSkipped = {
    kind: "chest",
    target: { kind: "chest", mapId: 501, flagId: 11 },
    why: "以后再说",
  };
  const result = check(makePlan({ skipped: [skipped] }));
  assert.equal(result.ok, true, reasons(result));
  assert.deepEqual(result.problems, []);
});

void test("跳过唯一的宝箱来源时警告", () => {
  const skipped: ChapterSkipped = {
    kind: "chest",
    target: { kind: "chest", mapId: 501, flagId: 14 },
    why: "以后再说",
  };
  const result = check(makePlan({ skipped: [skipped] }));
  assert.equal(result.ok, true, reasons(result));
  warning(result, "唯一来源");
});

void test("跳过首领、首领图鉴和首领青魔法时警告", () => {
  const skipped: readonly ChapterSkipped[] = [
    { kind: "boss", target: { kind: "boss", groupId: 901 }, why: "不打" },
    { kind: "bestiary", monsterId: 61, why: "不登记" },
    { kind: "blueMagic", contentId: 900, why: "不学" },
  ];
  const result = check(makePlan({ skipped }));
  assert.equal(result.ok, true, reasons(result));
  assert.equal(severityProblems(result, "警告").length, 3);
  warning(result, "首领战通常只打一次");
  warning(result, "它是首领");
  warning(result, "只有首领");
});

void test("跳过非首领教的青魔法不警告", () => {
  const result = check(makePlan({ skipped: [{ kind: "blueMagic", contentId: 901, why: "不学" }] }));
  assert.equal(result.ok, true, reasons(result));
  assert.deepEqual(result.problems, []);
});

void test("跳过的图鉴或魔法编号不存在时退回", () => {
  const result = check(
    makePlan({
      skipped: [
        { kind: "bestiary", monsterId: 999, why: "不登记" },
        { kind: "blueMagic", contentId: 999, why: "不学" },
      ],
    }),
  );
  assert.equal(result.ok, false);
  failure(result, "怪物 999");
  failure(result, "魔法 999");
});

void test("章节级地图、成长和战斗引用都能解析时通过", () => {
  const result = check(
    makePlan({
      stations: [
        station(map(501), "grind", {
          until: { bestiary: [961], blueMagic: [900], battles: 1 },
        }),
      ],
      segment: { battle: [{ maps: [501], tables: [] }] },
      growth: [
        {
          before: 0,
          level: 5,
          where: { kind: "map", mapId: 501 },
          why: "测试刷级",
          maxMinutes: 10,
        },
      ],
      fallback: {
        ...DEFAULT_FALLBACK,
        bossLost: { levels: 1, where: { kind: "map", mapId: 501 }, tries: 1 },
      },
    }),
  );
  assert.equal(result.ok, true, reasons(result));
});

void test("刷怪误写怪物 id 时退回并列出图鉴号、名字和怪物 id 候选", () => {
  const result = check(
    makePlan({
      stations: [station(map(501), "grind", { until: { bestiary: [61], minutes: 1 } })],
    }),
  );

  const problem = result.problems.find((entry) => entry.reason.includes("误写了怪物 id"));
  assert.ok(problem);
  assert.ok(problem.candidates.some((entry) => entry.includes("图鉴 961")));
  assert.ok(problem.candidates.some((entry) => entry.includes("测试首领")));
  assert.ok(problem.candidates.some((entry) => entry.includes("怪物 id 61")));
});

void test("章节级地图、成长、战斗和刷怪引用不存在时退回", () => {
  const result = check(
    makePlan({
      stations: [
        station(map(501), "grind", {
          until: { bestiary: [999], blueMagic: [999], battles: 1 },
        }),
      ],
      segment: { battle: [{ maps: [999], tables: [] }] },
      growth: [
        {
          before: 0,
          level: 5,
          where: { kind: "map", mapId: 999 },
          why: "测试刷级",
          maxMinutes: 10,
        },
      ],
      fallback: {
        ...DEFAULT_FALLBACK,
        bossLost: { levels: 1, where: { kind: "map", mapId: 999 }, tries: 1 },
      },
    }),
  );
  assert.equal(result.ok, false);
  failure(result, "图鉴 999");
  failure(result, "魔法 999");
  failure(result, "地图 999");
  assert.ok(result.blocking >= 4);
});

void test("问题格式化带严重程度、段站和候选", () => {
  const result = check(makePlan({ stations: [station(event(8), "story")] }));
  const problem = result.problems[0];
  assert.ok(problem !== undefined);
  const line = formatGateProblem(problem);
  assert.ok(line.startsWith("退回 第 1 段 Gate 第 1 站"));
  assert.ok(line.includes("候选："));
});

void test("隐藏道具格子上的墙也按相邻格判断", () => {
  const pass = check(makePlan({ stations: [station(hidden(15), "open")] }));
  assert.equal(pass.ok, true, reasons(pass));
});

void test("step 事件要本格可站，踩在墙上的退回", () => {
  const pass = check(makePlan({ stations: [station(event(11), "talk")] }));
  assert.equal(pass.ok, true, reasons(pass));
  const fail = check(makePlan({ stations: [station(event(12), "talk")] }));
  assert.equal(fail.ok, false);
  failure(fail, "站不上去");
});

void test("confirm 事件只要相邻格可站，本格是墙也能调查", () => {
  const result = check(makePlan({ stations: [station(event(9), "talk")] }));
  assert.equal(result.ok, true, reasons(result));
});

void test("auto 事件不要求可达，也不给可达警告", () => {
  const result = check(makePlan({ stations: [station(event(13), "talk")] }));
  assert.equal(result.ok, true, reasons(result));
  assert.ok(
    result.problems.every((problem) => !problem.reason.includes("站不上去")),
    reasons(result),
  );
});

void test("触发方式未知时给无法确认警告，不退回", () => {
  const result = check(makePlan({ stations: [station(event(14), "talk")] }));
  assert.equal(result.ok, true, reasons(result));
  warning(result, "触发方式判断不了");
});

void test("出发采购要按商店引用核对库存、店员和可达性", () => {
  const prep = (buy: readonly PlanPrepPurchase[]) => ({
    prep: {
      jobs: [],
      equip: "keep" as const,
      buy,
      rows: [],
    },
  });
  const pass = check(
    makePlan({
      segment: prep([
        {
          item: "测试药水",
          count: 2,
          shop: shop(601),
          clerk: npc(35),
        },
      ]),
    }),
  );
  assert.equal(pass.ok, true, reasons(pass));

  const missing = check(
    makePlan({ segment: prep([{ item: "测试以太", count: 1, shop: shop(601) }]) }),
  );
  assert.equal(missing.ok, false);
  failure(missing, "不卖采购项「测试以太」");

  const wrongClerk = check(
    makePlan({
      segment: prep([{ item: "测试药水", count: 1, shop: shop(601), clerk: npc(36) }]),
    }),
  );
  assert.equal(wrongClerk.ok, false);
  failure(wrongClerk, "不是商店 601 的店员");

  const unreachable = check(
    makePlan({ segment: prep([{ item: "测试药水", count: 1, shop: shop(603) }]) }),
  );
  assert.equal(unreachable.ok, false);
  failure(unreachable, "店员都够不到");
});

void test("首领前存档按存档点引用核对存在和踩踏可达", () => {
  const bossPlan = (saveFirst: SavePointReference | null) => ({
    bosses: [
      {
        target: boss(901),
        healFirst: false,
        saveFirst,
        tables: [{ version: 2 as const, roles: {}, reactions: [], phases: [], rules: [] }],
      },
    ],
  });
  const pass = check(
    makePlan({
      segment: bossPlan({ kind: "savePoint", mapId: 501, cell: [0, 0] }),
    }),
  );
  assert.equal(pass.ok, true, reasons(pass));

  const missing = check(
    makePlan({
      segment: bossPlan({ kind: "savePoint", mapId: 501, cell: [1, 2] }),
    }),
  );
  assert.equal(missing.ok, false);
  failure(missing, "没有找到");

  const wall = check(
    makePlan({
      segment: bossPlan({ kind: "savePoint", mapId: 501, cell: [7, 7] }),
    }),
  );
  assert.equal(wall.ok, false);
  failure(wall, "站不上去");
});

void test("非缺置位旗标的条件失败给出当前值和可执行的调整方法", () => {
  const changed = structuredClone(graph);
  assert.ok(changed.nodes.some((candidate) => candidate.entityId === 2));
  const flaggedGraph: FlagGraph = {
    ...changed,
    nodes: changed.nodes.map((candidate) =>
      candidate.entityId === 2
        ? {
            ...candidate,
            availability: {
              kind: "atom",
              condition: {
                kind: "comparison",
                left: { kind: "state", stateKind: "flag", name: "GateFlag", index: 1 },
                operator: "＝",
                right: { kind: "immediate", value: 0 },
              },
            },
          }
        : candidate,
    ),
  };
  const result = check(makePlan({ stations: [station(event(2), "story")] }), {
    flagGraph: flaggedGraph,
    initialFlags: { "GateFlag[1]": 1 },
  });
  assert.equal(result.ok, false);
  const problem = failure(result, "不是单独缺“旗标 = 1”");
  assert.match(problem.reason, /当前 GateFlag\[1\]=1/u);
  assert.match(problem.reason, /调整前置剧情站的引用或先后顺序/u);
  assert.match(problem.reason, /不要发明 do/u);
});
