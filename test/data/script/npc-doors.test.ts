import assert from "node:assert/strict";
import { access, mkdir, mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";
import {
  analyzeNpcDoorScript,
  hasVerifiedGameExport,
  loadGameData,
  loadNpcDoorOpenersForMaps,
  npcDoorOpeners,
  npcDoorOpenersForMap,
  parseGameMapFile,
  parseScript,
  type GameMapFile,
  type ScriptFile,
  type ScriptFileIndex,
} from "../../../src/data/index.ts";
import { depsDir } from "../../../src/shared/index.ts";

interface RawInstruction {
  readonly mnemonic: string;
  readonly type?: 1 | 2;
  readonly label?: string;
  readonly iValues?: readonly number[];
  readonly rValues?: readonly number[];
  readonly sValues?: readonly string[];
}

function makeRawScript(
  name: string,
  segments: readonly {
    readonly Label: string;
    readonly EntryPoint: number;
    readonly Count: number;
  }[],
  mnemonics: readonly RawInstruction[],
): Record<string, unknown> {
  return {
    Name: name,
    Segments: segments,
    Mnemonics: mnemonics.map((item) => ({
      label: item.label ?? "",
      mnemonic: item.mnemonic,
      type: item.type ?? 1,
      comment: "",
      operands: {
        iValues: item.iValues ?? [],
        rValues: item.rValues ?? [],
        sValues: item.sValues ?? [],
      },
    })),
  };
}

function makeScriptIndex(
  packageName: string,
  mapName: string,
  entries: readonly { readonly name: string; readonly value: unknown }[],
): ScriptFileIndex {
  const files: ScriptFile[] = entries.map((entry) => ({
    name: entry.name,
    aliases: [entry.name],
    source: "disk",
    location: `Res/Map/${packageName}/${mapName}/${entry.name}.json`,
    value: entry.value,
  }));
  const byName = new Map<string, ScriptFile[]>();
  for (const file of files) {
    const key = file.name.toLowerCase();
    const list = byName.get(key) ?? [];
    list.push(file);
    byName.set(key, list);
  }
  return { files, byName };
}

function makeTestMap(fields: Record<string, unknown>): GameMapFile {
  const parsed = parseGameMapFile({
    id: 500,
    name: "Map_TestHall",
    title: null,
    packageName: "Map_TestPkg",
    assetName: "test_hall",
    titleKey: null,
    areaId: null,
    saveAvailable: null,
    width: 10,
    height: 10,
    chests: [],
    exits: [],
    events: [],
    jumps: [],
    npcs: [],
    doors: [],
    solids: [],
    hiddenItems: [],
    hiddenItemSkipped: 0,
    savePoints: [],
    restorePoints: [],
    moveAreas: [],
    collision: [],
    damage: [],
    hiddenPassages: [],
    toLayers: [],
    unresolved: [],
    ...fields,
  });
  if (parsed === null) throw new Error("测试地图解析失败");
  return parsed;
}

/** Choice 0 calls a hide subroutine and sets a scenario flag; choice 1 leaves via ChangeMap. */
function choiceZeroOpensScript(name: string, doorEntityId: number): Record<string, unknown> {
  return makeRawScript(
    name,
    [
      { Label: "Main", EntryPoint: 0, Count: 11 },
      { Label: "OpenDoor", EntryPoint: 11, Count: 6 },
    ],
    [
      // 0: already-open guard
      { mnemonic: "Branch", iValues: [7, 1, 9], sValues: ["ScenarioFlag3", "＝", "imm"] },
      // 1: question + Select (mode 0 => 2 choices)
      { mnemonic: "Msg", sValues: ["TEST_ASK_01"] },
      { mnemonic: "Select", iValues: [0, 0] },
      // 3: choice 1 jumps to ChangeMap at 7; fallthrough is choice 0
      { mnemonic: "Branch", iValues: [0, 1, 7], sValues: ["MessageSelection", "＝", "imm"] },
      // 4: choice 0 calls OpenDoor, sets ScenarioFlag3[7], exits
      { mnemonic: "Call", iValues: [11] },
      { mnemonic: "SetFlag", iValues: [7], sValues: ["ScenarioFlag3"] },
      { mnemonic: "Exit" },
      // 7: choice 1 changes map
      { mnemonic: "ChangeMap", iValues: [499, 1], sValues: ["sc_test_out"] },
      { mnemonic: "Exit" },
      // 9: already-open message
      { mnemonic: "Msg", sValues: ["TEST_OPENED_01"] },
      { mnemonic: "Exit" },
      // 11: OpenDoor subroutine -> SetPuppet doorEntityId -> Hide
      { mnemonic: "Nop", type: 2, label: "OpenDoor" },
      { mnemonic: "SetPuppet", type: 2, iValues: [0, doorEntityId, 15] },
      { mnemonic: "ExecPuppet", type: 2, iValues: [0] },
      { mnemonic: "Return", type: 2 },
      // 15: puppet hide program
      { mnemonic: "Hide", type: 2 },
      { mnemonic: "Exit", type: 2 },
    ],
  );
}

/** Hides the door directly on talk without any Select instruction. */
function noChoiceOpensScript(name: string, doorEntityId: number): Record<string, unknown> {
  return makeRawScript(
    name,
    [
      { Label: "Main", EntryPoint: 0, Count: 5 },
      { Label: "OpenDoor", EntryPoint: 5, Count: 6 },
    ],
    [
      { mnemonic: "Msg", sValues: ["TEST_GREET"] },
      { mnemonic: "Call", iValues: [5] },
      { mnemonic: "SetFlag", iValues: [9], sValues: ["ScenarioFlag2"] },
      { mnemonic: "Exit" },
      { mnemonic: "Exit" },
      { mnemonic: "Nop", type: 2, label: "OpenDoor" },
      { mnemonic: "SetPuppet", type: 2, iValues: [0, doorEntityId, 9] },
      { mnemonic: "ExecPuppet", type: 2, iValues: [0] },
      { mnemonic: "Return", type: 2 },
      { mnemonic: "Hide", type: 2 },
      { mnemonic: "Exit", type: 2 },
    ],
  );
}

/** Both branches after Select call the hiding subroutine -> ambiguous, must be excluded. */
function bothBranchesHideScript(name: string, doorEntityId: number): Record<string, unknown> {
  return makeRawScript(
    name,
    [
      { Label: "Main", EntryPoint: 0, Count: 7 },
      { Label: "OpenDoor", EntryPoint: 7, Count: 6 },
    ],
    [
      { mnemonic: "Select", iValues: [0, 0] },
      { mnemonic: "Branch", iValues: [0, 1, 4], sValues: ["MessageSelection", "＝", "imm"] },
      { mnemonic: "Call", iValues: [7] },
      { mnemonic: "Exit" },
      { mnemonic: "Call", iValues: [7] },
      { mnemonic: "Exit" },
      { mnemonic: "Exit" },
      { mnemonic: "Nop", type: 2, label: "OpenDoor" },
      { mnemonic: "SetPuppet", type: 2, iValues: [0, doorEntityId, 11] },
      { mnemonic: "ExecPuppet", type: 2, iValues: [0] },
      { mnemonic: "Return", type: 2 },
      { mnemonic: "Hide", type: 2 },
      { mnemonic: "Exit", type: 2 },
    ],
  );
}

/** Three-option Select where only option 1 hides the door. */
function threeChoiceMiddleOpensScript(name: string, doorEntityId: number): Record<string, unknown> {
  return makeRawScript(
    name,
    [
      { Label: "Main", EntryPoint: 0, Count: 9 },
      { Label: "OpenDoor", EntryPoint: 9, Count: 6 },
    ],
    [
      { mnemonic: "Select", iValues: [3, 0] },
      { mnemonic: "Branch", iValues: [0, 0, 7], sValues: ["MessageSelection", "＝", "imm"] },
      { mnemonic: "Branch", iValues: [0, 1, 5], sValues: ["MessageSelection", "＝", "imm"] },
      // option 2: do nothing
      { mnemonic: "Exit" },
      { mnemonic: "Exit" },
      // 5: option 1 opens door
      { mnemonic: "Call", iValues: [9] },
      { mnemonic: "Exit" },
      // 7: option 0 changes map
      { mnemonic: "ChangeMap", iValues: [499, 1] },
      { mnemonic: "Exit" },
      { mnemonic: "Nop", type: 2, label: "OpenDoor" },
      { mnemonic: "SetPuppet", type: 2, iValues: [0, doorEntityId, 13] },
      { mnemonic: "ExecPuppet", type: 2, iValues: [0] },
      { mnemonic: "Return", type: 2 },
      { mnemonic: "Hide", type: 2 },
      { mnemonic: "Exit", type: 2 },
    ],
  );
}

void test("Select 后第 0 项调用子程序隐藏门、第 1 项换图时，算出选项 0 和置位旗标", () => {
  const map = makeTestMap({
    doors: [
      {
        door: { entityId: 40, cell: [4, 3], name: "测试柜台" },
        switch: null,
        scriptId: 901,
        scriptName: "sc_npc_test_door",
        self: false,
      },
    ],
    npcs: [
      {
        cell: [2, 1],
        name: "测试引导员",
        objectType: 6,
        file: "entity_default.json",
        entityId: 8,
        messageKey: null,
        scriptId: 901,
        shopId: null,
        acceptActionDirection: 15,
      },
    ],
  });
  const scripts = makeScriptIndex("Map_TestPkg", "Map_TestHall", [
    { name: "sc_npc_test_door", value: choiceZeroOpensScript("sc_npc_test_door", 40) },
  ]);

  const found = npcDoorOpeners([map], scripts);
  assert.equal(found.length, 1);
  assert.deepEqual(found[0], {
    mapId: 500,
    door: { entityId: 40, cell: [4, 3], name: "测试柜台" },
    npc: {
      entityId: 8,
      cell: [2, 1],
      name: "测试引导员",
      file: "entity_default.json",
      acceptActionDirection: 15,
    },
    scriptId: 901,
    scriptName: "sc_npc_test_door",
    choiceIndex: 0,
    choiceCount: 2,
    setsFlags: [{ flag: "ScenarioFlag3", index: 7 }],
  });
});

void test("不经过 Select 就隐藏门时选项号为 null，表示对话即可开门", () => {
  const map = makeTestMap({
    doors: [
      {
        door: { entityId: 50, cell: [5, 5], name: "测试木门" },
        switch: null,
        scriptId: 902,
        scriptName: "sc_npc_test_direct",
        self: false,
      },
    ],
    npcs: [
      {
        cell: [4, 5],
        name: "测试门卫",
        objectType: 6,
        file: "entity_default.json",
        entityId: 12,
        messageKey: null,
        scriptId: 902,
        shopId: null,
      },
    ],
  });
  const scripts = makeScriptIndex("Map_TestPkg", "Map_TestHall", [
    { name: "sc_npc_test_direct", value: noChoiceOpensScript("sc_npc_test_direct", 50) },
  ]);

  const found = npcDoorOpeners([map], scripts);
  assert.equal(found.length, 1);
  const opener = found[0];
  assert.ok(opener !== undefined);
  assert.equal(opener.choiceIndex, null);
  assert.equal(opener.choiceCount, null);
  assert.deepEqual(opener.setsFlags, [{ flag: "ScenarioFlag2", index: 9 }]);
});

void test("两个选项分支都隐藏门时不算", () => {
  const map = makeTestMap({
    doors: [
      {
        door: { entityId: 60, cell: [3, 3], name: "测试双开门" },
        switch: null,
        scriptId: 903,
        scriptName: "sc_npc_test_both",
        self: false,
      },
    ],
    npcs: [
      {
        cell: [2, 3],
        name: "测试守门人",
        objectType: 6,
        file: "entity_default.json",
        entityId: 13,
        messageKey: null,
        scriptId: 903,
        shopId: null,
      },
    ],
  });
  const scripts = makeScriptIndex("Map_TestPkg", "Map_TestHall", [
    { name: "sc_npc_test_both", value: bothBranchesHideScript("sc_npc_test_both", 60) },
  ]);

  assert.deepEqual(npcDoorOpeners([map], scripts), []);
});

void test("同一地图有两个 NPC 共用同一个开门脚本时不算", () => {
  const map = makeTestMap({
    doors: [
      {
        door: { entityId: 70, cell: [4, 4], name: "测试闸门" },
        switch: null,
        scriptId: 904,
        scriptName: "sc_npc_test_shared",
        self: false,
      },
    ],
    npcs: [
      {
        cell: [2, 2],
        name: "测试甲",
        objectType: 6,
        file: "entity_default.json",
        entityId: 21,
        messageKey: null,
        scriptId: 904,
        shopId: null,
      },
      {
        cell: [2, 3],
        name: "测试乙",
        objectType: 6,
        file: "entity_default.json",
        entityId: 22,
        messageKey: null,
        scriptId: 904,
        shopId: null,
      },
    ],
  });
  const scripts = makeScriptIndex("Map_TestPkg", "Map_TestHall", [
    { name: "sc_npc_test_shared", value: choiceZeroOpensScript("sc_npc_test_shared", 70) },
  ]);

  assert.deepEqual(npcDoorOpeners([map], scripts), []);
});

void test("三选一脚本能算出唯一开门项和选项个数，带 switch 的门链接不会被重复当成 NPC 门", () => {
  const script = parseScript(threeChoiceMiddleOpensScript("sc_npc_three", 80));
  const analysis = analyzeNpcDoorScript(script, 80);
  assert.deepEqual(analysis, { choiceIndex: 1, choiceCount: 3, setsFlags: [] });

  const withSwitch = makeTestMap({
    doors: [
      {
        door: { entityId: 80, cell: [4, 4], name: "带开关的门" },
        switch: { entityId: 9, file: "entity_default.json", cell: [3, 4], name: "拉杆" },
        scriptId: 905,
        scriptName: "sc_npc_three",
        self: false,
      },
    ],
    npcs: [
      {
        cell: [2, 4],
        name: "测试旁观者",
        objectType: 6,
        file: "entity_default.json",
        entityId: 25,
        messageKey: null,
        scriptId: 905,
        shopId: null,
      },
    ],
  });
  const scripts = makeScriptIndex("Map_TestPkg", "Map_TestHall", [
    { name: "sc_npc_three", value: threeChoiceMiddleOpensScript("sc_npc_three", 80) },
  ]);
  assert.deepEqual(npcDoorOpeners([withSwitch], scripts), []);
});

void test("loadNpcDoorOpenersForMaps 按候选地图按需加载磁盘脚本", async () => {
  const root = await mkdtemp(join(tmpdir(), "ffpr-npc-doors-"));
  try {
    const dir = join(root, "Res", "Map", "Map_TestPkg", "Map_TestHall");
    await mkdir(dir, { recursive: true });
    await writeFile(
      join(dir, "sc_npc_test_disk.json"),
      JSON.stringify(choiceZeroOpensScript("sc_npc_test_disk", 41)),
      "utf8",
    );
    const map = makeTestMap({
      doors: [
        {
          door: { entityId: 41, cell: [4, 3], name: "测试磁盘柜台" },
          switch: null,
          scriptId: 906,
          scriptName: "sc_npc_test_disk",
          self: false,
        },
      ],
      npcs: [
        {
          cell: [2, 1],
          name: "测试磁盘引导员",
          objectType: 6,
          file: "entity_default.json",
          entityId: 31,
          messageKey: null,
          scriptId: 906,
          shopId: null,
        },
      ],
    });
    const loaded = await loadNpcDoorOpenersForMaps([map], root);
    assert.equal(loaded.length, 1);
    const opener = loaded[0];
    assert.ok(opener !== undefined);
    assert.equal(opener.npc.entityId, 31);
    assert.equal(opener.choiceIndex, 0);
    assert.equal(opener.choiceCount, 2);
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});

async function exists(path: string): Promise<boolean> {
  try {
    await access(path);
    return true;
  } catch {
    return false;
  }
}

const DEPS = depsDir();
const HAS_FF5_REAL_DATA =
  (await exists(join(DEPS, "knowledge", "ff5", "files", "summary.json"))) &&
  (await hasVerifiedGameExport("ff5"));

void test("真实 FF5 数据：地图 31 的两个柜台都得到 NPC entity 8 和选项 0", async (t) => {
  if (!HAS_FF5_REAL_DATA) {
    t.skip(
      "没有真实 FF5 数据（缺少 knowledge/ff5，或没有核对过的 FF5 导出，见 FFPR_GAME_EXPORT），跳过",
    );
    return;
  }
  const data = await loadGameData("ff5");
  const openers = npcDoorOpenersForMap(data, 31);
  assert.equal(openers.length, 2);
  const byDoorId = new Map(openers.map((item) => [item.door.entityId, item]));
  for (const [doorEntityId, cell] of [
    [104, [11, 12]],
    [105, [11, 13]],
  ] as const) {
    const opener = byDoorId.get(doorEntityId);
    assert.ok(opener !== undefined, `缺少门实体 ${doorEntityId}`);
    assert.deepEqual(opener.door.cell, cell);
    assert.equal(opener.npc.entityId, 8);
    assert.deepEqual(opener.npc.cell, [9, 10]);
    assert.equal(opener.scriptName, "sc_npc_20011_1_1");
    assert.equal(opener.choiceIndex, 0);
    assert.equal(opener.choiceCount, 2);
    assert.ok(
      opener.setsFlags.some((flag) => flag.flag === "ScenarioFlag3" && flag.index === 1),
      "应记录开门分支置位的 ScenarioFlag3[1]",
    );
  }
});
