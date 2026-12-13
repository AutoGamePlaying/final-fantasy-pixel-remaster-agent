import assert from "node:assert/strict";
import { mkdir, mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { after, test } from "node:test";
import {
  loadFlagGraph,
  loadGameData,
  type FlagGraph,
  type GameData,
} from "../../../src/data/index.ts";
import { createSimGameIO } from "../../../src/io/sim/game-io.ts";
import { GameRepository } from "../../../src/io/sim/repository.ts";
import { GameState } from "../../../src/io/sim/state.ts";
import type { PartyMemberState } from "../../../src/io/sim/types.ts";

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

/**
 * Self-authored 2-option NPC door script:
 * - Already open (`ScenarioFlag3[1] == 1`): says already-open message.
 * - Option 0 ("是"): says welcome, hides door entities 40 & 41, sets `ScenarioFlag3[1] = 1`.
 * - Option 1 ("否"): says kick-out, runs `ChangeMap` to map 51 arrival point 2.
 */
function fullChoiceDoorScript(): Record<string, unknown> {
  return makeRawScript(
    "sc_npc_test_hall",
    [
      { Label: "Main", EntryPoint: 0, Count: 16 },
      { Label: "HideDoor1", EntryPoint: 16, Count: 3 },
      { Label: "HideDoor2", EntryPoint: 19, Count: 3 },
    ],
    [
      { mnemonic: "Nop", label: "Main" }, // 0
      { mnemonic: "Branch", iValues: [1, 1, 14], sValues: ["ScenarioFlag3", "＝", "imm"] }, // 1
      { mnemonic: "Msg", sValues: ["TEST_HALL_ASK"] }, // 2
      { mnemonic: "Select", iValues: [0, 0] }, // 3
      { mnemonic: "Branch", iValues: [0, 1, 11], sValues: ["MessageSelection", "＝", "imm"] }, // 4
      // Option 0 ("是"): welcome, hide 40 & 41, set ScenarioFlag3[1] = 1
      { mnemonic: "Msg", sValues: ["TEST_HALL_WELCOME"] }, // 5
      { mnemonic: "SetPuppet", iValues: [0, 40, 16] }, // 6
      { mnemonic: "SetPuppet", iValues: [1, 41, 19] }, // 7
      { mnemonic: "ExecPuppet", iValues: [0] }, // 8
      { mnemonic: "SetFlag", iValues: [1], sValues: ["ScenarioFlag3"] }, // 9
      { mnemonic: "Exit" }, // 10
      // Option 1 ("否"): kick player out to map 51 arrival point 2
      { mnemonic: "Msg", sValues: ["TEST_HALL_KICK"] }, // 11
      { mnemonic: "ChangeMap", iValues: [51, 2] }, // 12
      { mnemonic: "Exit" }, // 13
      // Already open (14)
      { mnemonic: "Msg", sValues: ["TEST_HALL_ALREADY"] }, // 14
      { mnemonic: "Exit" }, // 15
      // HideDoor1 (16)
      { mnemonic: "Nop", type: 2, label: "HideDoor1" }, // 16
      { mnemonic: "Hide", type: 2 }, // 17
      { mnemonic: "Exit", type: 2 }, // 18
      // HideDoor2 (19)
      { mnemonic: "Nop", type: 2, label: "HideDoor2" }, // 19
      { mnemonic: "Hide", type: 2 }, // 20
      { mnemonic: "Exit", type: 2 }, // 21
    ],
  );
}

/** Both choice branches hide door 42 -> task 107 excludes it as ambiguous/unresolved. */
function ambiguousDoorScript(): Record<string, unknown> {
  return makeRawScript(
    "sc_npc_test_ambiguous",
    [
      { Label: "Main", EntryPoint: 0, Count: 11 },
      { Label: "HideDoor", EntryPoint: 11, Count: 3 },
    ],
    [
      { mnemonic: "Nop", label: "Main" }, // 0
      { mnemonic: "Select", iValues: [0, 0] }, // 1
      { mnemonic: "Branch", iValues: [0, 1, 7], sValues: ["MessageSelection", "＝", "imm"] }, // 2
      { mnemonic: "SetPuppet", iValues: [0, 42, 11] }, // 3
      { mnemonic: "ExecPuppet", iValues: [0] }, // 4
      { mnemonic: "Exit" }, // 5
      { mnemonic: "Nop" }, // 6
      { mnemonic: "SetPuppet", iValues: [0, 42, 11] }, // 7
      { mnemonic: "ExecPuppet", iValues: [0] }, // 8
      { mnemonic: "Exit" }, // 9
      { mnemonic: "Exit" }, // 10
      { mnemonic: "Nop", type: 2, label: "HideDoor" }, // 11
      { mnemonic: "Hide", type: 2 }, // 12
      { mnemonic: "Exit", type: 2 }, // 13
    ],
  );
}

/** No-choice NPC door script: talking alone hides door 45 and sets ScenarioFlag3[2]. */
function noChoiceDoorScript(): Record<string, unknown> {
  return makeRawScript(
    "sc_npc_test_guard",
    [
      { Label: "Main", EntryPoint: 0, Count: 6 },
      { Label: "HideGate", EntryPoint: 6, Count: 3 },
    ],
    [
      { mnemonic: "Nop", label: "Main" }, // 0
      { mnemonic: "Msg", sValues: ["TEST_GUARD_OPEN"] }, // 1
      { mnemonic: "SetPuppet", iValues: [0, 45, 6] }, // 2
      { mnemonic: "ExecPuppet", iValues: [0] }, // 3
      { mnemonic: "SetFlag", iValues: [2], sValues: ["ScenarioFlag3"] }, // 4
      { mnemonic: "Exit" }, // 5
      { mnemonic: "Nop", type: 2, label: "HideGate" }, // 6
      { mnemonic: "Hide", type: 2 }, // 7
      { mnemonic: "Exit", type: 2 }, // 8
    ],
  );
}

async function writeJson(path: string, value: unknown): Promise<void> {
  await writeFile(path, `${JSON.stringify(value, null, 2)}\n`, "utf8");
}

function party(): PartyMemberState[] {
  return [
    {
      characterId: 1,
      name: "测试勇者",
      jobId: 1,
      job: "自由人",
      level: 1,
      hp: 30,
      maxHp: 30,
      mp: 5,
      maxMp: 5,
      statuses: [],
      skills: [],
    },
  ];
}

const tempDeps = await mkdtemp(join(tmpdir(), "ffpr-sim-npc-doors-"));
after(async () => {
  await rm(tempDeps, { recursive: true, force: true });
});

async function buildFixture(): Promise<{
  readonly data: GameData;
  readonly graph: FlagGraph;
  readonly repository: GameRepository;
}> {
  const exportRoot = join(tempDeps, "game-export");
  const filesRoot = join(exportRoot, "ff1", "export");
  const masterDir = join(filesRoot, "Data", "Master");
  const messageDir = join(filesRoot, "Data", "Message");
  const hallScriptDir = join(filesRoot, "Res", "Map", "Map_TestHall", "Map_TestHall");
  const mapsDir = join(tempDeps, "knowledge", "ff1", "files", "maps");
  const staticDir = join(tempDeps, "knowledge", "ff1", "static");
  await Promise.all([
    mkdir(masterDir, { recursive: true }),
    mkdir(messageDir, { recursive: true }),
    mkdir(hallScriptDir, { recursive: true }),
    mkdir(mapsDir, { recursive: true }),
    mkdir(staticDir, { recursive: true }),
  ]);

  await writeJson(join(filesRoot, "manifest.json"), {
    tool: "ffpr-export",
    toolVersion: "0.0.0-test",
    command: "export",
    status: "completed",
    game: { id: "ff1" },
    steamBuildId: "test-build-1",
    failures: [],
  });
  await writeFile(join(masterDir, "monster.csv"), "id,mes_id_name,boss,exp,gil\n", "utf8");
  await writeFile(
    join(masterDir, "monster_party.csv"),
    "id,monster1,monster2,monster3,get_ap\n",
    "utf8",
  );
  await writeFile(
    join(masterDir, "script.csv"),
    [
      "id,script_name",
      "4001,sc_npc_test_hall",
      "4002,sc_npc_test_ambiguous",
      "4003,sc_npc_test_guard",
    ].join("\n") + "\n",
    "utf8",
  );
  await writeFile(
    join(messageDir, "system_zhc.txt"),
    "MSG_SYSTEM_099\t是\nMSG_SYSTEM_100\t否\n",
    "utf8",
  );
  await writeFile(
    join(messageDir, "story_mes_zhc.txt"),
    [
      "TEST_HALL_ASK\t你是新手吗？",
      "TEST_HALL_WELCOME\t请进！",
      "TEST_HALL_KICK\t请出去！",
      "TEST_HALL_ALREADY\t欢迎再来。",
      "TEST_GUARD_OPEN\t门已打开。",
    ].join("\n") + "\n",
    "utf8",
  );

  await writeJson(join(hallScriptDir, "sc_npc_test_hall.json"), fullChoiceDoorScript());
  await writeJson(join(hallScriptDir, "sc_npc_test_ambiguous.json"), ambiguousDoorScript());
  await writeJson(join(hallScriptDir, "sc_npc_test_guard.json"), noChoiceDoorScript());

  /**
   * 8x6 hall:
   *   y=0: 11111111
   *   y=1: 10000001   NPC #8 at (2,1), guard NPC #9 at (5,1)
   *   y=2: 11111001   Counter wall (1..4,2); player talks from (2,3) facing Up across (2,2)
   *   y=3: 10000001   Doors #40 (4,3), ambiguous #42 (6,3), guard gate #45 (5,3)
   *   y=4: 10000001   Door #41 (4,4)
   *   y=5: 11111111
   */
  await writeJson(join(mapsDir, "50.json"), {
    id: 50,
    name: "Map_TestHall",
    title: { ja: "テスト館", en: "Test Hall", zhc: "测试馆" },
    packageName: "Map_TestHall",
    assetName: "map_test_hall",
    titleKey: "TEST_HALL",
    areaId: 50,
    saveAvailable: true,
    width: 8,
    height: 6,
    chests: [],
    exits: [],
    events: [],
    jumps: [],
    npcs: [
      {
        cell: [2, 1],
        name: "测试接待员",
        objectType: 6,
        file: "entity_default.json",
        entityId: 8,
        messageKey: null,
        scriptId: 4001,
        shopId: null,
        acceptActionDirection: 15,
      },
      {
        cell: [6, 1],
        name: "测试模糊员",
        objectType: 6,
        file: "entity_default.json",
        entityId: 9,
        messageKey: null,
        scriptId: 4002,
        shopId: null,
        acceptActionDirection: 15,
      },
      {
        cell: [5, 1],
        name: "测试卫兵",
        objectType: 6,
        file: "entity_default.json",
        entityId: 10,
        messageKey: null,
        scriptId: 4003,
        shopId: null,
        acceptActionDirection: 15,
      },
    ],
    hiddenItems: [],
    hiddenItemSkipped: 0,
    savePoints: [],
    restorePoints: [],
    moveAreas: [],
    collision: [
      {
        name: "GroundCollision",
        width: 8,
        height: 6,
        rows: ["11111111", "10000001", "11111001", "10000001", "10000001", "11111111"],
      },
    ],
    damage: [],
    hiddenPassages: [],
    toLayers: [],
    unresolved: [],
    solids: [
      {
        entityId: 40,
        cell: [4, 3],
        name: "测试柜台门上",
        objectType: 5,
        scriptId: 0,
        file: "entity_default.json",
        layer: "entity_default",
      },
      {
        entityId: 41,
        cell: [4, 4],
        name: "测试柜台门下",
        objectType: 5,
        scriptId: 0,
        file: "entity_default.json",
        layer: "entity_default",
      },
      {
        entityId: 42,
        cell: [6, 3],
        name: "测试未知门",
        objectType: 5,
        scriptId: 0,
        file: "entity_default.json",
        layer: "entity_default",
      },
      {
        entityId: 45,
        cell: [5, 3],
        name: "测试卫兵门",
        objectType: 5,
        scriptId: 0,
        file: "entity_default.json",
        layer: "entity_default",
      },
    ],
    doors: [
      {
        door: { entityId: 40, cell: [4, 3], name: "测试柜台门上" },
        switch: null,
        scriptId: 4001,
        scriptName: "sc_npc_test_hall",
        self: false,
      },
      {
        door: { entityId: 41, cell: [4, 4], name: "测试柜台门下" },
        switch: null,
        scriptId: 4001,
        scriptName: "sc_npc_test_hall",
        self: false,
      },
      {
        door: { entityId: 42, cell: [6, 3], name: "测试未知门" },
        switch: null,
        scriptId: 4002,
        scriptName: "sc_npc_test_ambiguous",
        self: false,
      },
      {
        door: { entityId: 45, cell: [5, 3], name: "测试卫兵门" },
        switch: null,
        scriptId: 4003,
        scriptName: "sc_npc_test_guard",
        self: false,
      },
    ],
  });

  await writeJson(join(mapsDir, "51.json"), {
    id: 51,
    name: "Map_Outside",
    title: { ja: "外", en: "Outside", zhc: "外面" },
    packageName: "Map_Outside",
    assetName: "map_outside",
    titleKey: "TEST_OUTSIDE",
    areaId: 51,
    saveAvailable: true,
    width: 4,
    height: 4,
    chests: [],
    exits: [],
    events: [],
    jumps: [],
    npcs: [],
    hiddenItems: [],
    hiddenItemSkipped: 0,
    savePoints: [],
    restorePoints: [],
    moveAreas: [],
    points: [{ id: 2, name: "馆外落点", cell: [1, 1], layer: 1 }],
    collision: [
      {
        name: "GroundCollision",
        width: 4,
        height: 4,
        rows: ["1111", "1001", "1001", "1111"],
      },
    ],
    damage: [],
    hiddenPassages: [],
    toLayers: [],
    unresolved: [],
  });

  await writeJson(join(tempDeps, "knowledge", "ff1", "files", "items.json"), { items: [] });
  await writeJson(join(tempDeps, "knowledge", "ff1", "files", "summary.json"), {
    game: "ff1",
    maps: 2,
  });
  for (const name of ["encounters", "items", "magic", "maps", "monsters", "shops", "treasures"]) {
    await writeJson(join(staticDir, `${name}.json`), { game: "ff1", table: name, rows: [] });
  }

  const env: NodeJS.ProcessEnv = {
    ...process.env,
    FFPR_DEPS: tempDeps,
    FFPR_GAME_EXPORT: exportRoot,
  };
  const data = await loadGameData("ff1", { env });
  const graph = await loadFlagGraph("ff1", env);
  const repository = new GameRepository(data, env);
  await repository.prepare();
  return { data, graph, repository };
}

const loaded = await buildFixture();

void test("NPC 脚本门在对话前是实心的，107 确定不了的门保持乐观通行", () => {
  const state = new GameState({
    position: { mapId: 50, cell: [3, 3], layer: 1, facing: "Right" },
    party: party(),
  });
  assert.equal(loaded.repository.canWalk(50, [4, 3], 1, state).walkable, false);
  assert.match(loaded.repository.canWalk(50, [4, 3], 1, state).reason ?? "", /测试柜台门上/u);
  assert.equal(loaded.repository.canWalk(50, [4, 4], 1, state).walkable, false);
  assert.equal(loaded.repository.canWalk(50, [5, 3], 1, state).walkable, false);
  assert.equal(
    loaded.repository.canWalk(50, [6, 3], 1, state).walkable,
    true,
    "107 确定不了的门（两条分支都隐藏）保持乐观处理，不变成墙",
  );
});

void test("隔柜台和 NPC 对话并选开门选项后，门消失、旗标置位且可以通过", async () => {
  const state = new GameState({
    position: { mapId: 50, cell: [3, 3], layer: 1, facing: "Right" },
    party: party(),
  });
  const io = createSimGameIO(state, loaded.repository, {
    graph: loaded.graph,
    encounterEverySteps: 0,
  });

  // Counter tile (2,2) in front of NPC #8 (2,1) is exposed as RelayInteraction just like live.
  const listed = (await io.send("entities", { kind: "All", max: 100 })) as {
    entities: { entities: { kind: string; cell: number[] }[] };
  };
  assert.equal(
    listed.entities.entities.some(
      (entity) =>
        entity.kind === "RelayInteraction" && entity.cell[0] === 2 && entity.cell[1] === 2,
    ),
    true,
    "柜台格应作为 RelayInteraction 暴露，方便交互技能直接选隔柜台站位",
  );

  // Walking into the closed counter door is blocked before talking.
  const blocked = await io.send("walkpath", {
    path: [
      [3, 3],
      [4, 3],
    ],
  });
  assert.equal(blocked.ok, false);
  assert.equal(blocked.reason, "blocked");

  // Stand across counter (2,2) at (2,3) facing Up and confirm -> triggers NPC #8 at (2,1).
  state.moveTo([2, 3], 1);
  state.setFacing("Up");
  await io.send("keys", { keys: ["Enter"] });
  assert.equal(state.snapshot().scene, "dialog");
  assert.deepEqual(state.snapshot().dialog?.lines, ["TEST_HALL_ASK"]);

  const toChoice = await io.send("story");
  assert.equal(toChoice.stop, "choice");
  assert.equal(state.snapshot().scene, "choice");
  const sample = (await io.query("sample")) as {
    sample: { choice: { select: { options: string[]; cursor: number } } | null };
  };
  assert.ok(sample.sample.choice !== null);
  assert.deepEqual(sample.sample.choice.select.options, ["是", "否"]);
  assert.equal(sample.sample.choice.select.cursor, 0);

  // Choose option 0 ("是"): welcome dialog -> doors 40 & 41 hidden -> ScenarioFlag3[1] = 1.
  await io.send("keys", { keys: ["Enter"] });
  assert.equal(state.snapshot().scene, "dialog");
  assert.deepEqual(state.snapshot().dialog?.lines, ["TEST_HALL_WELCOME"]);
  const finished = await io.send("story");
  assert.equal(finished.stop, "free");
  assert.equal(state.flagValue("ScenarioFlag3", 1), 1);
  assert.equal(state.entityState(50, 40)?.active, false);
  assert.equal(state.entityState(50, 41)?.active, false);
  assert.equal(loaded.repository.canWalk(50, [4, 3], 1, state).walkable, true);
  assert.equal(loaded.repository.canWalk(50, [4, 4], 1, state).walkable, true);

  const walked = await io.send("walkpath", {
    path: [
      [2, 3],
      [3, 3],
      [4, 3],
      [5, 3],
    ],
  });
  // (4,3) is now passable, and (5,3) is still blocked by the separate guard door #45.
  assert.equal(walked.ok, false);
  assert.equal(walked.reason, "blocked");
  assert.deepEqual(state.snapshot().position.cell, [4, 3]);
});

void test("选另一个选项时照脚本执行换图，门仍关着且旗标未置位", async () => {
  const state = new GameState({
    position: { mapId: 50, cell: [2, 3], layer: 1, facing: "Up" },
    party: party(),
  });
  const io = createSimGameIO(state, loaded.repository, {
    graph: loaded.graph,
    encounterEverySteps: 0,
  });

  await io.send("keys", { keys: ["Enter"] });
  await io.send("story");
  assert.equal(state.snapshot().scene, "choice");

  // Move cursor to option 1 ("否") and confirm -> kick message then ChangeMap to map 51 (1,1).
  await io.send("keys", { keys: ["Down", "Enter"] });
  assert.equal(state.snapshot().scene, "dialog");
  assert.deepEqual(state.snapshot().dialog?.lines, ["TEST_HALL_KICK"]);

  const finished = await io.send("story");
  assert.equal(finished.stop, "free");
  assert.equal(state.snapshot().position.mapId, 51);
  assert.deepEqual(state.snapshot().position.cell, [1, 1]);
  assert.equal(state.flagValue("ScenarioFlag3", 1), undefined);
  assert.equal(loaded.repository.canWalk(50, [4, 3], 1, state).walkable, false);
  assert.equal(loaded.repository.canWalk(50, [4, 4], 1, state).walkable, false);
});

void test("无选项的 NPC 开门脚本对话后门消失且旗标置位", async () => {
  const state = new GameState({
    position: { mapId: 50, cell: [5, 2], layer: 1, facing: "Up" },
    party: party(),
  });
  const io = createSimGameIO(state, loaded.repository, {
    graph: loaded.graph,
    encounterEverySteps: 0,
  });

  assert.equal(loaded.repository.canWalk(50, [5, 3], 1, state).walkable, false);
  await io.send("keys", { keys: ["Enter"] });
  assert.equal(state.snapshot().scene, "dialog");
  const finished = await io.send("story");
  assert.equal(finished.stop, "free");
  assert.equal(state.flagValue("ScenarioFlag3", 2), 1);
  assert.equal(state.entityState(50, 45)?.active, false);
  assert.equal(loaded.repository.canWalk(50, [5, 3], 1, state).walkable, true);
});
