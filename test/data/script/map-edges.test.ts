import assert from "node:assert/strict";
import test from "node:test";
import {
  buildFlagGraph,
  evaluatePath,
  flagReads,
  scriptMapEdges,
  vehicleMountEvents,
  type ScriptFile,
  type ScriptFileIndex,
} from "../../../src/data/index.ts";
import {
  scriptMapEdgesForMap,
  uncertainScriptMapEdgesForMap,
} from "../../../src/data/query/index.ts";
import { parseGameMapFile, type GameMapFile } from "../../../src/data/export/index.ts";

function script(name: string, value: unknown): ScriptFile {
  return {
    name,
    aliases: [name],
    source: "disk",
    location: `Res/Map/Map_Test/Map_90010/${name}.json`,
    value,
  };
}

function instruction(
  mnemonic: string,
  iValues: readonly number[] = [],
  sValues: readonly string[] = [],
) {
  return { mnemonic, type: 1, operands: { iValues, rValues: [], sValues } };
}

function program(name: string, instructions: readonly unknown[]): unknown {
  return {
    Name: name,
    Segments: [{ Label: "main", EntryPoint: 0, Count: instructions.length }],
    Mnemonics: instructions,
  };
}

function index(files: readonly ScriptFile[]): ScriptFileIndex {
  const byName = new Map<string, ScriptFile[]>();
  for (const file of files) {
    for (const alias of file.aliases) {
      const key = alias.toLowerCase();
      byName.set(key, [...(byName.get(key) ?? []), file]);
    }
  }
  return { files, byName };
}

function map(id: number, name: string, extra: Record<string, unknown>): GameMapFile {
  const parsed = parseGameMapFile({
    id,
    name,
    packageName: "Map_Test",
    assetName: name.toLowerCase(),
    width: 20,
    height: 20,
    events: [],
    exits: [],
    points: [],
    npcs: [],
    chests: [],
    jumps: [],
    hiddenItems: [],
    savePoints: [],
    restorePoints: [],
    moveAreas: [],
    collision: [],
    damage: [],
    hiddenPassages: [],
    toLayers: [],
    unresolved: [],
    ...extra,
  });
  if (parsed === null) throw new Error(`测试地图 ${id} 无效`);
  return parsed;
}

function event(
  name: string,
  cell: readonly [number, number],
  scriptId: number,
  objectType: number,
  condition: unknown = null,
) {
  return {
    file: "entity_default.json",
    name,
    cell,
    rect: { x1: cell[0], y1: cell[1], x2: cell[0], y2: cell[1] },
    scriptId,
    objectType,
    entityId: scriptId,
    encounterGroupId: null,
    monsterIds: null,
    layer: "entity_default",
    condition,
    inline: false,
  };
}

function built() {
  const scripts = index([
    script(
      "sc_step",
      program("sc_step", [instruction("ChangeMap", [90020, 1]), instruction("Exit")]),
    ),
    script(
      "sc_interact",
      program("sc_interact", [instruction("ChangeMap", [90020, 2]), instruction("Exit")]),
    ),
    script(
      "sc_missing",
      program("sc_missing", [instruction("ChangeMap", [90020, 99]), instruction("Exit")]),
    ),
    script(
      "sc_exported",
      program("sc_exported", [instruction("ChangeMap", [90020, 3]), instruction("Exit")]),
    ),
    script("sc_no_change", program("sc_no_change", [instruction("Exit")])),
  ]);
  const names = new Map([
    [1, "sc_step"],
    [2, "sc_interact"],
    [3, "sc_missing"],
    [4, "sc_exported"],
    [5, "sc_no_change"],
  ]);
  const maps = [
    map(90010, "Map_90010", {
      events: [
        event("踩上换图", [2, 2], 1, 2, [{ flag: "ScenarioFlagTest", index: 5, value: 1 }]),
        event("调查换图", [3, 3], 2, 5),
        event("点查不到", [5, 5], 3, 2),
        event("普通出口重复", [4, 4], 4, 2),
        event("没有换图", [6, 6], 5, 5),
      ],
      exits: [{ cell: [4, 4], name: "普通出口", toMap: 90020, toPoint: 3, kind: "goto" }],
    }),
    map(90020, "Map_90020", {
      points: [
        { id: 1, cell: [10, 10] },
        { id: 2, cell: [11, 11] },
        { id: 3, cell: [12, 12] },
      ],
    }),
  ];
  return scriptMapEdges(buildFlagGraph(maps, scripts, names), maps);
}

void test("踩上和调查两类脚本 ChangeMap 都成为边并带上旗标条件", () => {
  const result = built();
  const step = result.edges.find((edge) => edge.objectName === "踩上换图");
  const interact = result.edges.find((edge) => edge.objectName === "调查换图");
  assert.ok(step);
  assert.ok(interact);
  assert.equal(step.trigger, "step");
  assert.equal(interact.trigger, "interact");
  assert.deepEqual(step.cell, [2, 2]);
  assert.equal(step.toMap, 90020);
  assert.equal(step.toPoint, 1);
  assert.deepEqual(step.landing, [10, 10]);
  assert.equal(step.uncertain, false);
  assert.deepEqual(step.entityCondition, [{ flag: "ScenarioFlagTest", index: 5, value: 1 }]);
  assert.deepEqual(flagReads(step.condition), [{ flag: "ScenarioFlagTest", index: 5 }]);
  assert.equal(evaluatePath(step.condition, { "ScenarioFlagTest[5]": 1 }), "true");
  assert.equal(evaluatePath(step.condition, { "ScenarioFlagTest[5]": 0 }), "false");
  assert.deepEqual(interact.landing, [11, 11]);
  assert.equal(interact.uncertain, false);
});

void test("目标点查不到时仍列边但标不确定并写原因", () => {
  const result = built();
  const missing = result.edges.find((edge) => edge.objectName === "点查不到");
  assert.ok(missing);
  assert.equal(missing.toPoint, 99);
  assert.equal(missing.landing, null);
  assert.equal(missing.uncertain, true);
  assert.match(missing.reason ?? "", /99.*查不到落点/u);
});

void test("导出里已有的普通出口不重复，候选数和跳过数仍然保留", () => {
  const result = built();
  assert.equal(
    result.edges.some((edge) => edge.objectName === "普通出口重复"),
    false,
  );
  assert.equal(result.candidateCount, 4);
  assert.equal(result.exportedCount, 1);
  assert.equal(result.edges.length, 3);
  assert.equal(
    result.edges.some((edge) => edge.objectName === "没有换图"),
    false,
  );
});

void test("按地图查边只返回该地图的起点，不确定查询单独列出", () => {
  const result = built();
  const edges = scriptMapEdgesForMap(result.edges, 90010);
  assert.equal(edges.reason, null);
  assert.equal(edges.values.length, 3);
  const uncertain = uncertainScriptMapEdgesForMap(result.edges, 90010);
  assert.deepEqual(
    uncertain.values.map((edge) => edge.objectName),
    ["点查不到"],
  );
  const none = scriptMapEdgesForMap(result.edges, 90020);
  assert.equal(none.values.length, 0);
  assert.match(none.reason ?? "", /90020/u);
});

void test("骑乘事件只从 SetVehicle 与实际上车指令识别并保留 NPC 引用", () => {
  const scripts = index([
    script(
      "sc_mount",
      program("sc_mount", [
        instruction("SetVehicle", [3, 90010, 4, 5]),
        instruction("SysCall", [0], ["乗り物に乗る：チョコボ"]),
        instruction("Exit"),
      ]),
    ),
  ]);
  const bound = map(90010, "Map_90010", {
    events: [event("测试坐骑", [4, 5], 14, 6)],
    npcs: [
      {
        cell: [4, 5],
        name: "测试坐骑",
        objectType: 6,
        file: "entity_default.json",
        entityId: 14,
        messageKey: null,
        scriptId: 14,
        shopId: null,
      },
    ],
  });
  const graph = buildFlagGraph([bound], scripts, new Map([[14, "sc_mount"]]));
  assert.deepEqual(vehicleMountEvents(graph, [bound], new Map([[3, "chocobo"]])), [
    {
      mapId: 90010,
      objectName: "测试坐骑",
      objectKind: "npc",
      entityId: 14,
      file: "entity_default.json",
      cell: [4, 5],
      scriptId: 14,
      trigger: "confirm",
      vehicle: "chocobo",
    },
  ]);
  assert.deepEqual(vehicleMountEvents(graph, [bound], new Map([[99, "chocobo"]])), []);
});
