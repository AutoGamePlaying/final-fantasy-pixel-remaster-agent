import assert from "node:assert/strict";
import { mkdir, mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { after, test } from "node:test";
import { loadFlagGraph, loadGameData } from "../../src/data/index.ts";
import { GameState } from "../../src/io/sim/index.ts";
import {
  chapterEndStatePath,
  latestChapterEndNumber,
  loadPreflightStart,
  preflightRunFile,
  SimChapterPreflight,
} from "../../src/host/preflight.ts";
import {
  readRunEvents,
  runFile,
  type ChapterPlan,
  type EventReference,
  type PlanStation,
} from "../../src/runner/index.ts";
import { data, FIXTURE_DEPS as GATE_DEPS, graph } from "../planner/gate/helpers.ts";

const temp = await mkdtemp(join(tmpdir(), "ffpr-preflight-"));
after(async () => {
  await rm(temp, { recursive: true, force: true });
});
await mkdir(join(temp, "sim"), { recursive: true });
await writeFile(
  join(temp, "sim", "ff5-start.json"),
  await readFile(join(GATE_DEPS, "sim", "ff5-start.json"), "utf8"),
);
const env: NodeJS.ProcessEnv = { FFPR_DEPS: temp, FFPR_GAME_EXPORT: GATE_DEPS };

function event(entityId: number): EventReference {
  return { kind: "event", mapId: 501, file: "ev_gate.json", entityId };
}

function plan(stationEntityId: number): ChapterPlan {
  return {
    version: 2,
    chapter: 1,
    goal: "预跑测试章",
    endEvent: event(15),
    segments: [
      {
        version: 2,
        index: 0,
        section: "预跑",
        goal: "走到预跑剧情",
        prep: { jobs: [], equip: "optimize", buy: [], rows: [] },
        stations: [{ index: 0, target: event(stationEntityId), do: "story" }],
        battle: [],
        bosses: [],
        turnBack: [],
      },
    ],
    growth: [],
    fallback: {
      retries: 1,
      bossLost: { levels: 1, where: null, tries: 1 },
      skipOptional: true,
      healBelowPct: 30,
    },
  };
}

void test("完整计划在假游戏里跑完，章目标核对通过并保存终局状态", async () => {
  const preflight = new SimChapterPreflight({ game: "ff5", data, graph, env });
  const start = await loadPreflightStart({ game: "ff5", chapter: 1, data, env });
  assert.equal(start.kind, "new-game");
  const result = await preflight.run({ plan: plan(15), start, timeoutMs: 30_000 });
  assert.equal(result.ok, true, result.problems.join("\n"));
  assert.equal(result.goal.status, "met", result.goal.detail);
  assert.deepEqual(result.problems, []);
  assert.equal(result.stations.length, 1);
  assert.equal(result.stations[0]?.result, "done");

  const snapshot = await loadPreflightStart({ game: "ff5", chapter: 2, data, env });
  assert.equal(snapshot.kind, "snapshot");
  assert.match(snapshot.label, /第 1 章/u);
  assert.equal(chapterEndStatePath("ff5", 1, env).startsWith(temp), true);
  assert.equal(await latestChapterEndNumber("ff5", env), 1);
  assert.ok((await readRunEvents(preflightRunFile("ff5", env))).length > 0);
  assert.deepEqual(await readRunEvents(runFile("ff5", env)), []);
});

void test("漏了必经剧情站时预跑退回，问题里带站号和原因", async () => {
  const preflight = new SimChapterPreflight({ game: "ff5", data, graph, env });
  const start = await loadPreflightStart({ game: "ff5", chapter: 1, data, env });
  const result = await preflight.run({ plan: plan(2), start, timeoutMs: 30_000 });
  assert.equal(result.ok, false);
  const stationProblem = result.problems.find((problem) => problem.includes("第 1 段第 1 站"));
  assert.ok(stationProblem, result.problems.join("\n"));
  assert.match(stationProblem, /剧情接|事件/u);
  assert.ok(stationProblem.length > "第 1 段第 1 站".length);
  assert.equal(result.goal.status, "unmet", result.goal.detail);
  assert.match(result.goal.detail, /未置位/u);
  assert.doesNotMatch(result.goal.detail, /没有返回|读不出/u);
});

void test("没有上一章快照时照实报缺状态，不拿新游戏凑", async () => {
  const fresh = await mkdtemp(join(tmpdir(), "ffpr-preflight-missing-"));
  try {
    const missingEnv: NodeJS.ProcessEnv = { FFPR_DEPS: fresh };
    await assert.rejects(
      loadPreflightStart({ game: "ff5", chapter: 2, data, env: missingEnv }),
      /缺上一章（第 1 章）的假游戏状态，无法预跑/u,
    );
  } finally {
    await rm(fresh, { recursive: true, force: true });
  }
});

void test("漏写 NPC 开门对话时预跑退回并给出门与开门办法，补上 choose 站后通过", async () => {
  const fixtureRoot = await mkdtemp(join(tmpdir(), "ffpr-preflight-npcdoor-"));
  const prevDeps = process.env.FFPR_DEPS;
  const prevExport = process.env.FFPR_GAME_EXPORT;
  try {
    const exportRoot = join(fixtureRoot, "game-export");
    const filesRoot = join(exportRoot, "ff2", "export");
    const masterDir = join(filesRoot, "Data", "Master");
    const messageDir = join(filesRoot, "Data", "Message");
    const scriptDir = join(filesRoot, "Res", "Map", "Map_DoorGate", "Map_DoorGate");
    const mapsDir = join(fixtureRoot, "knowledge", "ff2", "files", "maps");
    const staticDir = join(fixtureRoot, "knowledge", "ff2", "static");
    await Promise.all([
      mkdir(masterDir, { recursive: true }),
      mkdir(messageDir, { recursive: true }),
      mkdir(scriptDir, { recursive: true }),
      mkdir(mapsDir, { recursive: true }),
      mkdir(staticDir, { recursive: true }),
    ]);
    const writeJson = (path: string, value: unknown) =>
      writeFile(path, `${JSON.stringify(value, null, 2)}\n`, "utf8");

    await writeJson(join(filesRoot, "manifest.json"), {
      tool: "ffpr-export",
      toolVersion: "0.0.0-test",
      command: "export",
      status: "completed",
      game: { id: "ff2" },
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
      "id,script_name\n5001,sc_npc_preflight_door\n5002,sc_e_preflight_end\n",
      "utf8",
    );
    await writeFile(
      join(messageDir, "system_zhc.txt"),
      "MSG_SYSTEM_099\t是\nMSG_SYSTEM_100\t否\n",
      "utf8",
    );
    await writeFile(
      join(messageDir, "story_mes_zhc.txt"),
      "TEST_PREFLIGHT_ASK\t要进馆吗？\nTEST_PREFLIGHT_OK\t请进！\n",
      "utf8",
    );
    await writeJson(join(scriptDir, "sc_npc_preflight_door.json"), {
      Name: "sc_npc_preflight_door",
      Segments: [
        { Label: "Main", EntryPoint: 0, Count: 11 },
        { Label: "HideDoor", EntryPoint: 11, Count: 3 },
      ],
      Mnemonics: [
        { label: "Main", mnemonic: "Nop", type: 1, comment: "", operands: {} },
        {
          label: "",
          mnemonic: "Msg",
          type: 1,
          comment: "",
          operands: { iValues: [], rValues: [], sValues: ["TEST_PREFLIGHT_ASK"] },
        },
        {
          label: "",
          mnemonic: "Select",
          type: 1,
          comment: "",
          operands: { iValues: [0, 0], rValues: [], sValues: [] },
        },
        {
          label: "",
          mnemonic: "Branch",
          type: 1,
          comment: "",
          operands: { iValues: [0, 1, 9], rValues: [], sValues: ["MessageSelection", "＝", "imm"] },
        },
        {
          label: "",
          mnemonic: "Msg",
          type: 1,
          comment: "",
          operands: { iValues: [], rValues: [], sValues: ["TEST_PREFLIGHT_OK"] },
        },
        {
          label: "",
          mnemonic: "SetPuppet",
          type: 1,
          comment: "",
          operands: { iValues: [0, 40, 11], rValues: [], sValues: [] },
        },
        {
          label: "",
          mnemonic: "ExecPuppet",
          type: 1,
          comment: "",
          operands: { iValues: [0], rValues: [], sValues: [] },
        },
        {
          label: "",
          mnemonic: "SetFlag",
          type: 1,
          comment: "",
          operands: { iValues: [1], rValues: [], sValues: ["ScenarioFlag3"] },
        },
        { label: "", mnemonic: "Exit", type: 1, comment: "", operands: {} },
        { label: "", mnemonic: "Exit", type: 1, comment: "", operands: {} },
        { label: "", mnemonic: "Exit", type: 1, comment: "", operands: {} },
        { label: "HideDoor", mnemonic: "Nop", type: 2, comment: "", operands: {} },
        { label: "", mnemonic: "Hide", type: 2, comment: "", operands: {} },
        { label: "", mnemonic: "Exit", type: 2, comment: "", operands: {} },
      ],
    });
    await writeJson(join(scriptDir, "sc_e_preflight_end.json"), {
      Name: "sc_e_preflight_end",
      Segments: [{ Label: "Main", EntryPoint: 0, Count: 3 }],
      Mnemonics: [
        { label: "Main", mnemonic: "Nop", type: 1, comment: "", operands: {} },
        {
          label: "",
          mnemonic: "SetFlag",
          type: 1,
          comment: "",
          operands: { iValues: [1], rValues: [], sValues: ["ScenarioFlag1"] },
        },
        { label: "", mnemonic: "Exit", type: 1, comment: "", operands: {} },
      ],
    });
    await writeJson(join(mapsDir, "550.json"), {
      id: 550,
      name: "Map_DoorGate",
      title: { ja: "テスト館", en: "Door Gate", zhc: "测试门馆" },
      packageName: "Map_DoorGate",
      assetName: "map_door_gate",
      titleKey: "TEST_DOOR_GATE",
      areaId: 550,
      saveAvailable: true,
      width: 7,
      height: 5,
      chests: [],
      exits: [],
      events: [
        {
          file: "entity_default.json",
          name: "通关事件",
          cell: [5, 1],
          rect: { x1: 5, y1: 1, x2: 5, y2: 1 },
          scriptId: 5002,
          objectType: 2,
          entityId: 90,
          solid: false,
          encounterGroupId: null,
          monsterIds: null,
          layer: "entity_default",
          condition: null,
          inline: false,
        },
      ],
      jumps: [],
      npcs: [
        {
          cell: [2, 1],
          name: "测试接待员",
          objectType: 6,
          file: "entity_default.json",
          entityId: 8,
          messageKey: null,
          scriptId: 5001,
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
          width: 7,
          height: 5,
          rows: ["1111111", "1000001", "1111001", "1000001", "1111111"],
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
          name: "测试柜台门",
          objectType: 5,
          scriptId: 0,
          file: "entity_default.json",
          layer: "entity_default",
        },
      ],
      doors: [
        {
          door: { entityId: 40, cell: [4, 3], name: "测试柜台门" },
          switch: null,
          scriptId: 5001,
          scriptName: "sc_npc_preflight_door",
          self: false,
        },
      ],
    });
    await writeJson(join(fixtureRoot, "knowledge", "ff2", "files", "items.json"), { items: [] });
    await writeJson(join(fixtureRoot, "knowledge", "ff2", "files", "summary.json"), {
      game: "ff2",
      maps: 1,
    });
    for (const name of ["encounters", "items", "magic", "maps", "monsters", "shops", "treasures"]) {
      await writeJson(join(staticDir, `${name}.json`), { game: "ff2", table: name, rows: [] });
    }

    const fixtureEnv: NodeJS.ProcessEnv = {
      ...process.env,
      FFPR_DEPS: fixtureRoot,
      FFPR_GAME_EXPORT: exportRoot,
    };
    process.env.FFPR_DEPS = fixtureRoot;
    process.env.FFPR_GAME_EXPORT = exportRoot;
    const doorData = await loadGameData("ff2", { env: fixtureEnv });
    const doorGraph = await loadFlagGraph("ff2", fixtureEnv);
    const makeState = () =>
      new GameState({
        position: { mapId: 550, cell: [2, 3], layer: 1, facing: "Right" },
        party: [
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
        ],
      });
    const endTarget: EventReference = {
      kind: "event",
      mapId: 550,
      file: "entity_default.json",
      entityId: 90,
    };
    const makeDoorPlan = (stations: readonly PlanStation[]): ChapterPlan => ({
      version: 2,
      chapter: 1,
      goal: "测试 NPC 门预跑",
      endEvent: endTarget,
      segments: [
        {
          version: 2,
          index: 0,
          section: "门馆",
          goal: "穿过门触发通关事件",
          prep: { jobs: [], equip: "keep", buy: [], rows: [] },
          stations,
          battle: [],
          bosses: [],
          turnBack: [],
        },
      ],
      growth: [],
      fallback: {
        retries: 0,
        bossLost: { levels: 1, where: null, tries: 1 },
        skipOptional: false,
        healBelowPct: 30,
      },
    });

    const preflight = new SimChapterPreflight({
      game: "ff2",
      data: doorData,
      graph: doorGraph,
      env: fixtureEnv,
    });

    // Missing the NPC dialog: preflight rejects and explains the door + NPC + choice.
    const rejected = await preflight.run({
      plan: makeDoorPlan([{ index: 0, target: endTarget, do: "story" }]),
      start: { kind: "new-game", label: "测试起跑", state: makeState() },
      timeoutMs: 30_000,
    });
    assert.equal(rejected.ok, false);
    const problem = rejected.problems.find((line) => line.includes("第 1 段第 1 站"));
    assert.ok(problem, rejected.problems.join("\n"));
    assert.match(problem, /\(4,3\)「测试柜台门」/u);
    assert.match(problem, /"kind":"npc","mapId":550,"file":"entity_default\.json","entityId":8/u);
    assert.match(problem, /选第 1 项「是」（do: "choose", choose: 0）/u);

    // Adding the choose station for NPC #8 before the story station makes preflight pass.
    const passed = await preflight.run({
      plan: makeDoorPlan([
        {
          index: 0,
          target: { kind: "npc", mapId: 550, file: "entity_default.json", entityId: 8 },
          do: "choose",
          choose: 0,
        },
        { index: 1, target: endTarget, do: "story" },
      ]),
      start: { kind: "new-game", label: "测试起跑", state: makeState() },
      timeoutMs: 30_000,
    });
    assert.equal(passed.ok, true, passed.problems.join("\n"));
    assert.equal(passed.goal.status, "met", passed.goal.detail);
  } finally {
    if (prevDeps === undefined) delete process.env.FFPR_DEPS;
    else process.env.FFPR_DEPS = prevDeps;
    if (prevExport === undefined) delete process.env.FFPR_GAME_EXPORT;
    else process.env.FFPR_GAME_EXPORT = prevExport;
    await rm(fixtureRoot, { recursive: true, force: true });
  }
});
