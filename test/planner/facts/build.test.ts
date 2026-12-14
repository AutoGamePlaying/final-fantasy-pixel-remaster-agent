import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { join } from "node:path";
import test from "node:test";
import {
  loadFlagGraph,
  loadGameData,
  parseMessageTable,
  type PathCondition,
} from "../../../src/data/index.ts";
import { buildChapterFacts, choiceEventFacts } from "../../../src/planner/facts/build.ts";
import { chapterFactsText } from "../../../src/planner/facts/text.ts";
import type { GameProfile } from "../../../src/skills/index.ts";
import { validateSegmentPlan } from "../../../src/runner/plan/validate.ts";
import type { PlanStation } from "../../../src/runner/plan/types.ts";
import {
  syntheticAliases,
  syntheticData,
  syntheticGuide,
  syntheticMessages,
  syntheticNodes,
  syntheticRange,
} from "../../fixtures/planner/facts/synthetic.ts";

function build(openedTreasureFlags?: ReadonlySet<number>, profile?: GameProfile) {
  return buildChapterFacts({
    game: "ff5",
    range: syntheticRange,
    data: syntheticData,
    guide: syntheticGuide,
    aliases: syntheticAliases,
    nodes: syntheticNodes,
    messages: syntheticMessages,
    ...(openedTreasureFlags === undefined ? {} : { openedTreasureFlags }),
    ...(profile === undefined ? {} : { profile }),
  });
}

const syntheticProfile: GameProfile = {
  key: "ff5",
  achievements: [],
  oneTimePlaces: [{ area: 3, until: "离开测试洞窟前" }],
  bestiaryMissables: [{ numbers: [3], areas: [3], until: "离开测试洞窟前" }],
  areaGoals: [],
  elements: {},
};

void test("事实单只列非隐藏宝箱和全部隐藏道具，已开状态由调用方传入", () => {
  const facts = build(new Set([1]));
  const town = facts.maps.find((map) => map.reference.mapId === 10);
  assert.ok(town);
  assert.deepEqual(
    town.chests.map((chest) => chest.reference.flagId),
    [1],
  );
  const firstChest = town.chests[0];
  assert.ok(firstChest);
  assert.equal(firstChest.opened, true);
  assert.equal(firstChest.contentName, "恢复药");
  assert.deepEqual(
    town.hiddenItems.map((item) => item.reference),
    [
      { kind: "hiddenItem", mapId: 10, flagId: 2 },
      { kind: "hiddenItem", mapId: 10, cell: [6, 6] },
    ],
  );
  assert.equal(town.hiddenItems[0]?.opened, false);
  assert.equal(town.hiddenItems[1]?.opened, null);
});

void test("商店用店员所在图定位，旅店标记和商品价格来自数据", () => {
  const inn = build().maps.find((map) => map.reference.mapId === 11);
  assert.ok(inn);
  assert.equal(inn.shops.length, 1);
  const shop = inn.shops[0];
  assert.ok(shop);
  assert.deepEqual(shop.reference, { kind: "shop", shopId: 500 });
  assert.equal(shop.kind, "旅店");
  assert.equal(shop.inn, true);
  assert.deepEqual(shop.clerks, [
    {
      mapId: 11,
      cell: [7, 6],
      name: "店主",
      reference: { kind: "npc", mapId: 11, file: "entity_default.json", entityId: 2 },
    },
  ]);
  assert.deepEqual(shop.products, [
    { itemId: 1, name: "恢复药", price: 30 },
    { itemId: null, name: "住宿", price: 20 },
  ]);
});

void test("存档点、回复点、首领和怪物带 v2 编号或图鉴号", () => {
  const facts = build();
  const sanctum = facts.maps.find((map) => map.reference.mapId === 14);
  assert.ok(sanctum);
  assert.deepEqual(sanctum.savePoints[0]?.reference, {
    kind: "savePoint",
    mapId: 14,
    cell: [3, 4],
  });
  const cave = facts.maps.find((map) => map.reference.mapId === 13);
  assert.ok(cave);
  assert.deepEqual(cave.restorePoints[0]?.reference, {
    kind: "restorePoint",
    mapId: 13,
    cell: [6, 6],
  });

  assert.deepEqual(
    facts.bosses.map((boss) => boss.reference),
    [{ kind: "boss", groupId: 900 }],
  );
  assert.deepEqual(facts.bosses[0]?.monsterNames, ["测试首领"]);
  const bossFact = facts.bosses[0];
  assert.ok(bossFact);
  assert.deepEqual(bossFact.nearbySavePoints, [
    {
      reference: { kind: "savePoint", mapId: 13, cell: [4, 4] },
      name: "洞窟存档点",
    },
  ]);
  const bat = facts.monsters.find((monster) => monster.bookId === 3);
  assert.ok(bat);
  assert.deepEqual(bat.blueMagic, { names: ["Test Spark"], source: "guide" });
  assert.equal(bat.missable, null);
  const glow = facts.monsters.find((monster) => monster.bookId === 4);
  assert.deepEqual(glow?.blueMagic, { names: ["测试闪光"], source: "data" });
});

void test("地图区域 id 相同的 area 遇敌行不列进事实单，世界地图按格号列出遇敌区", () => {
  const facts = build();
  assert.ok(facts.maps.some((map) => map.reference.mapId === 1));
  // The cave map's own rows (groups 701/900) stay; the area row (group 700, sea monster 103)
  // shares the cave's map area id 3 and must not be joined by it.
  assert.ok(facts.monsters.some((monster) => monster.monsterId === 100));
  assert.ok(facts.monsters.some((monster) => monster.monsterId === 101));
  assert.equal(
    facts.monsters.some((monster) => monster.monsterId === 103),
    false,
  );
  assert.equal(
    facts.monsters.some((monster) => monster.groupIds.includes(700)),
    false,
  );
  const bat = facts.monsters.find((monster) => monster.monsterId === 100);
  assert.deepEqual(bat?.worldEncounters, [
    { mapId: 1, areaId: 990, gridNumber: 900, foot: 2, cell: [0, 0] },
  ]);
  assert.equal(
    facts.notes.some((note) => note.includes("世界地图的遇敌区未知")),
    false,
  );
});

void test("档案里的会错过图鉴规则和一次性宝箱地点填进事实单", () => {
  const facts = build(undefined, syntheticProfile);
  const bat = facts.monsters.find((monster) => monster.bookId === 3);
  assert.equal(bat?.missable, true);
  const glow = facts.monsters.find((monster) => monster.bookId === 4);
  assert.equal(glow?.missable, false);
  const town = facts.maps.find((map) => map.reference.mapId === 10);
  assert.equal(town?.chests[0]?.missable, false);
  const cave = facts.maps.find((map) => map.reference.mapId === 13);
  assert.equal(cave?.chests[0]?.missable, true);
});

void test("没有档案时会不会错过写未知", () => {
  const facts = build();
  assert.equal(
    facts.monsters.every((monster) => monster.missable === null),
    true,
  );
  assert.equal(
    facts.maps.every((map) => map.chests.every((chest) => chest.missable === null)),
    true,
  );
});

void test("剧情事件按旗标先后排列，并带前置和效果", () => {
  const facts = build();
  assert.deepEqual(
    facts.story.map((event) => event.flags[0]?.index),
    [5, 6, 12],
  );
  assert.equal(facts.story[0]?.reference?.kind, "event");
  assert.deepEqual(
    facts.story.map((event) => event.trigger),
    ["unknown", "unknown", "unknown"],
  );
  assert.ok(facts.story[1]?.effects.includes("首领战 组900"));
  assert.equal(facts.story[1]?.prerequisites.length, 1);
  assert.deepEqual(
    facts.completionCandidates.map((event) => event.reference),
    facts.story
      .filter((event) => event.reference?.kind === "event")
      .map((event) => event.reference),
  );
  assert.equal(facts.completionCandidates.at(-1)?.eventName, "打开水晶");
  assert.ok(facts.completionCandidates.at(-1)?.prerequisites);
});

void test("不写主线旗标的踩格选项事件也带引用、触发方式和问题", () => {
  const facts = build();
  assert.deepEqual(facts.choices, [
    {
      reference: { kind: "event", mapId: 10, file: "entity_default.json", entityId: 9 },
      mapId: 10,
      scriptName: "sc_e_0009",
      eventName: "测试离开",
      trigger: "step",
      questions: [
        {
          round: 0,
          questionKey: "TEST_LEAVE",
          question: "要离开测试镇吗？",
          optionCount: 2,
          options: [],
        },
      ],
    },
  ]);
  assert.equal(
    facts.story.some((event) => event.eventName === "测试离开"),
    false,
  );
});

void test("含连问 Select 的事件按轮次区分并在事实单里标出第几问", () => {
  const baseEffect = {
    instructionIndex: 1,
    entryPoint: 0,
    segment: "main",
    path: { kind: "always" as const },
    occurrence: "unconditional" as const,
  };
  const secondPath: PathCondition = {
    kind: "all",
    values: [
      {
        kind: "not",
        value: {
          kind: "atom",
          condition: {
            kind: "comparison",
            left: { kind: "state", stateKind: "selection", name: "MessageSelection", index: 0 },
            operator: "＝",
            right: { kind: "immediate", value: 1 },
          },
        },
      },
      {
        kind: "not",
        value: {
          kind: "atom",
          condition: {
            kind: "comparison",
            left: { kind: "state", stateKind: "flag", name: "ScenarioFlag1", index: 5 },
            operator: "＝",
            right: { kind: "immediate", value: 1 },
          },
        },
      },
    ],
  };
  const makeEventEffect = (
    instructionIndex: number,
    effect: (typeof syntheticNodes)[number]["effects"][number]["effect"],
    path: PathCondition = { kind: "always" },
  ) => ({
    scriptName: "sc_e_0009",
    scriptLocation: "Test/test.json",
    instructionIndex,
    path,
    afterBattle: false,
    effect,
  });
  const multiNodes = syntheticNodes.map((node) =>
    node.mapId === 10 && node.entityId === 9
      ? {
          ...node,
          effects: [
            makeEventEffect(1, {
              ...baseEffect,
              instructionIndex: 1,
              kind: "message",
              key: "TEST_LEAVE",
              funfare: false,
            }),
            makeEventEffect(2, {
              ...baseEffect,
              instructionIndex: 2,
              kind: "choice",
              mode: 0,
              defaultChoice: 0,
            }),
            makeEventEffect(
              8,
              {
                ...baseEffect,
                instructionIndex: 8,
                kind: "message",
                key: "TEST_TUTORIAL",
                funfare: false,
              },
              secondPath,
            ),
            makeEventEffect(
              9,
              {
                ...baseEffect,
                instructionIndex: 9,
                kind: "choice",
                mode: 0,
                defaultChoice: 0,
              },
              secondPath,
            ),
          ],
        }
      : node,
  );
  const messages = new Map([
    ...syntheticMessages,
    ["TEST_TUTORIAL", "要听系统说明吗？"],
    ["MSG_SYSTEM_099", "是"],
    ["MSG_SYSTEM_100", "否"],
  ]);
  const facts = buildChapterFacts({
    game: "ff5",
    range: syntheticRange,
    data: syntheticData,
    guide: syntheticGuide,
    aliases: syntheticAliases,
    nodes: multiNodes,
    messages,
  });
  assert.deepEqual(facts.choices, [
    {
      reference: { kind: "event", mapId: 10, file: "entity_default.json", entityId: 9 },
      mapId: 10,
      scriptName: "sc_e_0009",
      eventName: "测试离开",
      trigger: "step",
      questions: [
        {
          round: 0,
          questionKey: "TEST_LEAVE",
          question: "要离开测试镇吗？",
          optionCount: 2,
          options: ["是", "否"],
        },
        {
          round: 1,
          questionKey: "TEST_TUTORIAL",
          question: "要听系统说明吗？",
          optionCount: 2,
          options: ["是", "否"],
        },
      ],
    },
  ]);

  const text = chapterFactsText(facts);
  assert.match(
    text,
    /选项事件 \{"kind":"event","mapId":10,"file":"entity_default\.json","entityId":9\} 测试离开；触发：踩上；最多连问 2 个问题：后一问在答完前一问后、条件满足时才出现；每个出现的问题一个 choose 站，同一事件按顺序连着写/u,
  );
  assert.match(text, / {2}- 第 1 问：要离开测试镇吗？；选项：0「是」、1「否」/u);
  assert.match(text, / {2}- 第 2 问：要听系统说明吗？；选项：0「是」、1「否」/u);
});

void test("按旗标互斥的两问事件两问都是第 0 轮且按指令下标稳定排序", () => {
  const baseEffect = {
    instructionIndex: 1,
    entryPoint: 0,
    segment: "main",
    path: { kind: "always" as const },
    occurrence: "unconditional" as const,
  };
  const flagOn: PathCondition = {
    kind: "atom",
    condition: {
      kind: "comparison",
      left: { kind: "state", stateKind: "flag", name: "ScenarioFlag1", index: 125 },
      operator: "＝",
      right: { kind: "immediate", value: 1 },
    },
  };
  const flagOff: PathCondition = { kind: "not", value: flagOn };
  const makeEventEffect = (
    instructionIndex: number,
    effect: (typeof syntheticNodes)[number]["effects"][number]["effect"],
    path: PathCondition,
  ) => ({
    scriptName: "sc_e_0009",
    scriptLocation: "Test/test.json",
    instructionIndex,
    path,
    afterBattle: false,
    effect,
  });
  const branchNodes = syntheticNodes.map((node) =>
    node.mapId === 10 && node.entityId === 9
      ? {
          ...node,
          effects: [
            makeEventEffect(
              14,
              {
                ...baseEffect,
                instructionIndex: 14,
                kind: "message",
                key: "TEST_LATE",
                funfare: false,
              },
              flagOn,
            ),
            makeEventEffect(
              15,
              {
                ...baseEffect,
                instructionIndex: 15,
                kind: "choice",
                mode: 0,
                defaultChoice: 0,
              },
              flagOn,
            ),
            makeEventEffect(
              3,
              {
                ...baseEffect,
                instructionIndex: 3,
                kind: "message",
                key: "TEST_EARLY",
                funfare: false,
              },
              flagOff,
            ),
            makeEventEffect(
              4,
              {
                ...baseEffect,
                instructionIndex: 4,
                kind: "choice",
                mode: 0,
                defaultChoice: 0,
              },
              flagOff,
            ),
          ],
        }
      : node,
  );
  const messages = new Map([
    ...syntheticMessages,
    ["TEST_EARLY", "前期提问？"],
    ["TEST_LATE", "后期提问？"],
    ["MSG_SYSTEM_099", "是"],
    ["MSG_SYSTEM_100", "否"],
  ]);
  const facts = buildChapterFacts({
    game: "ff5",
    range: syntheticRange,
    data: syntheticData,
    guide: syntheticGuide,
    aliases: syntheticAliases,
    nodes: branchNodes,
    messages,
  });
  assert.deepEqual(facts.choices[0]?.questions, [
    {
      round: 0,
      questionKey: "TEST_EARLY",
      question: "前期提问？",
      optionCount: 2,
      options: ["是", "否"],
    },
    {
      round: 0,
      questionKey: "TEST_LATE",
      question: "后期提问？",
      optionCount: 2,
      options: ["是", "否"],
    },
  ]);

  const text = chapterFactsText(facts);
  assert.match(
    text,
    /选项事件 \{"kind":"event","mapId":10,"file":"entity_default\.json","entityId":9\} 测试离开；触发：踩上；共 2 个问题，按剧情进度只会问其中一个（写一个 choose 站）/u,
  );
  assert.match(text, / {2}- 前期提问？；选项：0「是」、1「否」/u);
  assert.match(text, / {2}- 后期提问？；选项：0「是」、1「否」/u);
});

void test("真实脚本 fixture 的连问与旗标互斥两问分别产出不同轮次和事实单文字", async () => {
  const fixtureDir = join(import.meta.dirname, "..", "..", "fixtures", "io", "sim", "events");
  const env: NodeJS.ProcessEnv = {
    ...process.env,
    FFPR_DEPS: fixtureDir,
    FFPR_GAME_EXPORT: fixtureDir,
  };
  const [data, graph, systemTable, storyTable] = await Promise.all([
    loadGameData("ff1", { env }),
    loadFlagGraph("ff1", env),
    readFile(join(fixtureDir, "ff1", "export", "Data", "Message", "system_zhc.txt"), "utf8"),
    readFile(join(fixtureDir, "ff1", "export", "Data", "Message", "story_mes_zhc.txt"), "utf8"),
  ]);
  const messages = new Map<string, string>([
    ...parseMessageTable(systemTable),
    ...parseMessageTable(storyTable),
  ]);
  const choices = choiceEventFacts(data, graph.nodes, new Set([20]), messages);

  const sequential = choices.find((fact) => fact.scriptName === "sc_flow_multi_choice");
  assert.ok(sequential);
  assert.deepEqual(sequential.questions, [
    {
      round: 0,
      questionKey: "TEST_MULTI_Q1",
      question: "第一问：要继续吗？",
      optionCount: 2,
      options: ["是", "否"],
    },
    {
      round: 1,
      questionKey: "TEST_MULTI_Q2",
      question: "第二问：要看说明吗？",
      optionCount: 2,
      options: ["是", "否"],
    },
  ]);

  const exclusive = choices.find((fact) => fact.scriptName === "sc_flow_branch_choice");
  assert.ok(exclusive);
  assert.deepEqual(exclusive.questions, [
    {
      round: 0,
      questionKey: "TEST_BRANCH_Q1",
      question: "旗标未置位时的提问？",
      optionCount: 2,
      options: ["是", "否"],
    },
    {
      round: 0,
      questionKey: "TEST_BRANCH_Q2",
      question: "旗标已置位时的提问？",
      optionCount: 2,
      options: ["是", "否"],
    },
  ]);

  const text = chapterFactsText({ ...build(), choices: [sequential, exclusive] });
  assert.match(
    text,
    /流程多选项事件；触发：踩上；最多连问 2 个问题：后一问在答完前一问后、条件满足时才出现；每个出现的问题一个 choose 站，同一事件按顺序连着写/u,
  );
  assert.match(text, / {2}- 第 1 问：第一问：要继续吗？；选项：0「是」、1「否」/u);
  assert.match(text, / {2}- 第 2 问：第二问：要看说明吗？；选项：0「是」、1「否」/u);
  assert.match(
    text,
    /流程分支选项事件；触发：踩上；共 2 个问题，按剧情进度只会问其中一个（写一个 choose 站）/u,
  );
  assert.match(text, / {2}- 旗标未置位时的提问？；选项：0「是」、1「否」/u);
  assert.match(text, / {2}- 旗标已置位时的提问？；选项：0「是」、1「否」/u);
});

void test("事实单里的引用键能通过 runner/plan 的结构校验", () => {
  const facts = build(new Set([1]));
  const town = facts.maps.find((map) => map.reference.mapId === 10);
  const inn = facts.maps.find((map) => map.reference.mapId === 11);
  const cave = facts.maps.find((map) => map.reference.mapId === 13);
  const sanctum = facts.maps.find((map) => map.reference.mapId === 14);
  assert.ok(town && inn && cave && sanctum && facts.bosses[0] && facts.story[0]?.reference);
  const targets = [
    facts.maps[0]?.reference,
    town.chests[0]?.reference,
    town.hiddenItems[0]?.reference,
    town.hiddenItems[1]?.reference,
    inn.shops[0]?.reference,
    cave.restorePoints[0]?.reference,
    sanctum.savePoints[0]?.reference,
    facts.bosses[0].reference,
    facts.story[0].reference,
  ];
  const actions = ["move", "open", "open", "open", "buy", "heal", "save", "boss", "story"] as const;
  const stations: PlanStation[] = targets.flatMap((target, index) => {
    if (target === undefined) return [];
    const action = actions[index] ?? "talk";
    return [
      {
        index,
        target,
        do: action,
        ...(action === "buy" ? { items: [{ item: "恢复药", count: 1 }] } : {}),
      },
    ];
  });
  const result = validateSegmentPlan(
    {
      version: 2,
      index: 0,
      section: "测试",
      goal: "走完测试章",
      prep: { jobs: [], equip: "keep", buy: [], rows: [] },
      stations,
      battle: [],
      bosses: [],
      turnBack: [],
    },
    0,
  );
  assert.deepEqual(result.problems, []);
});

void test("攻略缺失时事实单照样生成，只是没有攻略补充", () => {
  const facts = buildChapterFacts({
    game: "ff5",
    range: syntheticRange,
    data: syntheticData,
    guide: null,
    aliases: {},
    nodes: syntheticNodes,
    flagRange: { start: 1, endExclusive: 20 },
  });
  assert.equal(facts.guideAvailable, false);
  assert.deepEqual(
    facts.maps.map((map) => map.reference.mapId),
    [1, 13, 14],
  );
  assert.deepEqual(
    facts.bosses.map((boss) => boss.guideNote),
    [null],
  );
  assert.ok(facts.notes.some((note) => note.includes("攻略缓存缺失")));
});

void test("机关门事实带唯一开关事件引用并出现在文本里", () => {
  const maps = syntheticData.maps.map((map) =>
    map.id === 10
      ? {
          ...map,
          doors: [
            {
              door: { entityId: 60, cell: [2, 2] as const, name: "测试门碰撞" },
              switch: {
                entityId: 9,
                file: "entity_default.json",
                cell: [1, 1] as const,
                name: "测试离开",
              },
              scriptId: 9,
              scriptName: "sc_test_door",
              self: false,
            },
          ],
        }
      : map,
  );
  const facts = buildChapterFacts({
    game: "ff5",
    range: syntheticRange,
    data: { ...syntheticData, maps },
    guide: syntheticGuide,
    aliases: syntheticAliases,
    nodes: syntheticNodes,
    messages: syntheticMessages,
  });
  const town = facts.maps.find((map) => map.reference.mapId === 10);
  assert.deepEqual(town?.doors, [
    {
      door: { entityId: 60, cell: [2, 2], name: "测试门碰撞" },
      switch: { kind: "event", mapId: 10, file: "entity_default.json", entityId: 9 },
      switchName: "测试离开",
      switchCell: [1, 1],
      scripts: ["sc_test_door"],
      self: false,
    },
  ]);
  assert.match(chapterFactsText(facts), /机关门 \(2,2\)「测试门碰撞」/);
});

void test("由 NPC 脚本打开的门在事实文本里写清门位置、NPC 引用、选项或对话即可", () => {
  const maps = syntheticData.maps.map((map) =>
    map.id === 10
      ? {
          ...map,
          doors: [
            {
              door: { entityId: 71, cell: [4, 3] as const, name: "测试柜台门" },
              switch: null,
              scriptId: 901,
              scriptName: "sc_npc_test_counter",
              self: false,
            },
            {
              door: { entityId: 72, cell: [5, 3] as const, name: "测试城门" },
              switch: null,
              scriptId: 902,
              scriptName: "sc_npc_test_gate",
              self: false,
            },
            {
              door: { entityId: 73, cell: [6, 3] as const, name: "测试未知门" },
              switch: null,
              scriptId: 903,
              scriptName: "sc_npc_test_unknown",
              self: false,
            },
          ],
        }
      : map,
  );
  const npcDoorOpeners = [
    {
      mapId: 10,
      door: { entityId: 71, cell: [4, 3] as const, name: "测试柜台门" },
      npc: {
        entityId: 8,
        cell: [2, 1] as const,
        name: "测试接待员",
        file: "entity_default.json",
        acceptActionDirection: 15,
      },
      scriptId: 901,
      scriptName: "sc_npc_test_counter",
      choiceIndex: 0,
      choiceCount: 2,
      setsFlags: [{ flag: "ScenarioFlag3", index: 1 }],
    },
    {
      mapId: 10,
      door: { entityId: 72, cell: [5, 3] as const, name: "测试城门" },
      npc: {
        entityId: 10,
        cell: [5, 1] as const,
        name: "测试卫兵",
        file: "entity_default.json",
        acceptActionDirection: 15,
      },
      scriptId: 902,
      scriptName: "sc_npc_test_gate",
      choiceIndex: null,
      choiceCount: null,
      setsFlags: [{ flag: "ScenarioFlag3", index: 2 }],
    },
  ];
  const messages = new Map([
    ...syntheticMessages,
    ["MSG_SYSTEM_099", "是"],
    ["MSG_SYSTEM_100", "否"],
  ]);
  const facts = buildChapterFacts({
    game: "ff5",
    range: syntheticRange,
    data: { ...syntheticData, maps, npcDoorOpeners },
    guide: syntheticGuide,
    aliases: syntheticAliases,
    nodes: syntheticNodes,
    messages,
  });
  const town = facts.maps.find((map) => map.reference.mapId === 10);
  assert.ok(town);
  assert.equal(town.doors.length, 3);
  assert.deepEqual(town.doors[0]?.npcOpener, {
    npc: { kind: "npc", mapId: 10, file: "entity_default.json", entityId: 8 },
    npcName: "测试接待员",
    npcCell: [2, 1],
    scriptName: "sc_npc_test_counter",
    choiceIndex: 0,
    choiceCount: 2,
    choiceText: "是",
  });
  assert.deepEqual(town.doors[1]?.npcOpener, {
    npc: { kind: "npc", mapId: 10, file: "entity_default.json", entityId: 10 },
    npcName: "测试卫兵",
    npcCell: [5, 1],
    scriptName: "sc_npc_test_gate",
    choiceIndex: null,
    choiceCount: null,
    choiceText: null,
  });
  assert.equal(town.doors[2]?.npcOpener, undefined);
  assert.equal(town.doors[2]?.switch, null);

  const text = chapterFactsText(facts);
  assert.match(
    text,
    /机关门 \(4,3\)「测试柜台门」：先和 NPC \{"kind":"npc","mapId":10,"file":"entity_default\.json","entityId":8\}「测试接待员」\(2,1\) 对话，选第 1 项「是」（choose: 0）才打开（脚本 sc_npc_test_counter）/u,
  );
  assert.match(
    text,
    /机关门 \(5,3\)「测试城门」：先和 NPC \{"kind":"npc","mapId":10,"file":"entity_default\.json","entityId":10\}「测试卫兵」\(5,1\) 对话即可打开（脚本 sc_npc_test_gate）/u,
  );
  assert.match(text, /脚本隐藏的实心物件 \(6,3\)「测试未知门」；开关未知/u);
});
