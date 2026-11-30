import assert from "node:assert/strict";
import test from "node:test";
import {
  ALWAYS,
  flagGraphNodes,
  requiredStoryEvents,
  type EventNode,
  type FlagGraph,
  type PathCondition,
} from "../../../src/data/script/index.ts";

function needsFlag(index: number): PathCondition {
  return {
    kind: "atom",
    condition: {
      kind: "comparison",
      left: { kind: "state", stateKind: "flag", name: "ScenarioFlag1", index },
      operator: "＝",
      right: { kind: "immediate", value: 1 },
    },
  };
}

function storyNode(
  index: number,
  availability = ALWAYS,
  entityId = index,
  effects: EventNode["effects"] = [],
): EventNode {
  return {
    id: `10:event:${entityId}:1,1:0`,
    mapId: 10,
    mapName: "自编地图",
    objectKind: "event",
    objectName: `剧情 ${entityId}`,
    cell: [1, 1],
    entityId,
    scriptId: entityId,
    scriptName: `sc_${entityId}`,
    scriptLocation: `fixture/sc_${entityId}`,
    layer: "ev_story",
    availability,
    effects,
    writes: [
      {
        flag: "ScenarioFlag1",
        index,
        value: true,
        path: ALWAYS,
        afterBattle: false,
        scriptName: `sc_${entityId}`,
      },
    ],
    reads: [],
  };
}

function fixture(): FlagGraph {
  const nodes = [storyNode(1), storyNode(2), storyNode(3, needsFlag(2)), storyNode(4)];
  return { nodes, edges: [], bindings: [], issues: [], layerStats: [] };
}

void test("必经剧情先追显式前置，再补没有条件的主线序列，开场事件不拉入", () => {
  const graph = fixture();
  const end = graph.nodes[3];
  assert.ok(end);
  const result = requiredStoryEvents(graph, end);
  assert.deepEqual(
    result.events.map((event) => event.index),
    [2, 3, 4],
  );
  assert.deepEqual(
    result.events[0]?.automaticBefore.map((node) => node.scriptName),
    ["sc_3"],
  );
});

void test("Or 条件按起始旗标排除为假的分支，唯一可能分支仍补主线前置", () => {
  const graph = fixture();
  const third = graph.nodes[2];
  assert.ok(third);
  const nodes = graph.nodes.map((node) =>
    node === third
      ? {
          ...node,
          availability: {
            kind: "any" as const,
            values: [
              needsFlag(99),
              { kind: "atom" as const, condition: { kind: "leader" as const, leaderId: 1 } },
            ],
          },
        }
      : node,
  );
  const end = nodes[3];
  assert.ok(end);

  const result = requiredStoryEvents({ ...graph, nodes }, end);

  assert.deepEqual(result.issues, []);
  assert.deepEqual(
    result.events.map((event) => event.index),
    [2, 3, 4],
  );
});

void test("起始旗标已满足的前置停止递归，重复实体引用按地图事件层和实体号查找", () => {
  const graph = fixture();
  const end = flagGraphNodes(graph, { mapId: 10, file: "ev_story.json", entityId: 4 })[0];
  assert.ok(end);
  const result = requiredStoryEvents(graph, end, { "ScenarioFlag1[2]": 1 });
  assert.deepEqual(
    result.events.map((event) => event.index),
    [3, 4],
  );
});

void test("同一旗标的多个置位者只递归本章已可达候选，不硬选另一个候选的前置", () => {
  const nodes = [
    storyNode(2, needsFlag(1), 20),
    storyNode(2, needsFlag(99), 21),
    storyNode(3, needsFlag(2)),
  ];
  const end = nodes[2];
  assert.ok(end);
  const result = requiredStoryEvents({ ...fixture(), nodes }, end, { "ScenarioFlag1[1]": 1 });

  assert.deepEqual(
    result.events.map((event) => event.index),
    [2, 3],
  );
  assert.deepEqual(
    result.events[0]?.nodes.map((node) => node.entityId),
    [20, 21],
  );
  assert.deepEqual(result.issues, []);
});

void test("置位者条件与起始旗标矛盾时不算候选，只报告无法确认", () => {
  const nodes = [storyNode(2, { kind: "not", value: needsFlag(1) }), storyNode(3, needsFlag(2))];
  const end = nodes[1];
  assert.ok(end);
  const result = requiredStoryEvents({ ...fixture(), nodes }, end, { "ScenarioFlag1[1]": 1 });

  assert.deepEqual(
    result.events.map((event) => event.index),
    [3],
  );
  assert.ok(result.issues.some((issue) => issue.includes("ScenarioFlag1[2]")));
});

void test("多个候选的前置剧情不唯一时不把任意一条链当成必经", () => {
  const nodes = [
    storyNode(1),
    storyNode(2),
    storyNode(3, needsFlag(1), 30),
    storyNode(3, needsFlag(2), 31),
    storyNode(4, needsFlag(3)),
  ];
  const end = nodes[4];
  assert.ok(end);
  const result = requiredStoryEvents({ ...fixture(), nodes }, end);

  assert.deepEqual(
    result.events.map((event) => event.index),
    [3, 4],
  );
  assert.ok(result.issues.some((issue) => issue.includes("前置剧情不唯一")));
});

void test("置位路径必须消耗道具时不把该事件当成可达必经站", () => {
  const nodes = [
    storyNode(2, ALWAYS, 20, [
      {
        scriptName: "sc_20",
        scriptLocation: "fixture/sc_20",
        instructionIndex: 1,
        path: ALWAYS,
        afterBattle: false,
        effect: {
          kind: "item",
          operation: "use",
          itemId: 57,
          quantity: 1,
          entryPoint: 0,
          segment: "Main",
          path: ALWAYS,
          instructionIndex: 1,
          occurrence: "unconditional",
        },
      },
    ]),
    storyNode(3, needsFlag(2)),
  ];
  const end = nodes[1];
  assert.ok(end);
  const result = requiredStoryEvents({ ...fixture(), nodes }, end);

  assert.deepEqual(
    result.events.map((event) => event.index),
    [3],
  );
  assert.ok(result.issues.some((issue) => issue.includes("道具")));
});
