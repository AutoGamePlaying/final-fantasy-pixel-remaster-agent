import assert from "node:assert/strict";
import { mkdtemp, readFile, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";
import {
  ALWAYS,
  buildFlagGraph,
  type FlagGraph,
  type GameData,
  type ScriptFile,
  type ScriptFileIndex,
  type ShopDetails,
} from "../../../src/data/index.ts";
import { BattleLog, type Strategy } from "../../../src/skills/index.ts";
import {
  grindTargets,
  prepareSegment,
  runSegment,
  runStation,
} from "../../../src/runner/station/index.ts";
import { fightCurrent } from "../../../src/runner/station/battle.ts";
import type { GameIO } from "../../../src/io/index.ts";
import {
  MemoryLog,
  segment,
  station,
  stationContext,
  runnerContext,
  type ContextOptions,
} from "./helpers.ts";
import {
  cellKey,
  createFakeGame,
  emptyBehaviors,
  fixtureGameData,
  type FakeGameOptions,
  type StationBehaviors,
} from "./fake-game.ts";

const HERO = "测试勇者";
const NPC = { kind: "npc" as const, mapId: 10, file: "entity_default.json", entityId: 8 };
const STORY = { kind: "event" as const, mapId: 10, file: "ev_story.json", entityId: 7 };
const STEP = { kind: "event" as const, mapId: 10, file: "ev_step.json", entityId: 21 };
const AUTO = { kind: "event" as const, mapId: 10, file: "ev_auto.json", entityId: 22 };
const UNKNOWN = { kind: "event" as const, mapId: 10, file: "ev_unknown.json", entityId: 23 };
const CHEST = { kind: "chest" as const, mapId: 10, flagId: 11 };
const SAVE = { kind: "savePoint" as const, mapId: 10, cell: [1, 3] as const };
const RESTORE = { kind: "restorePoint" as const, mapId: 13, cell: [2, 1] as const };
const BOSS = { kind: "boss" as const, groupId: 900 };
const INN = { kind: "map" as const, mapId: 13 };

const BOSS_TABLE: Strategy = {
  version: 2,
  roles: {},
  reactions: [],
  phases: [],
  rules: [],
};

function instruction(mnemonic: string, iValues: readonly number[] = []) {
  return { mnemonic, type: 1, operands: { iValues, rValues: [], sValues: [] } };
}

/** A made-up fight reached only after a continuation script. */
function bossGraph(data: GameData, withAfterBattle = false): FlagGraph {
  const name = "sc_e_boss";
  const next = "sc_e_boss_next";
  const location = "Res/Map/Map_StationBoss/Map_StationBoss";
  const start: ScriptFile = {
    name,
    aliases: [name],
    source: "disk",
    location: `${location}/sc_e_boss.json`,
    value: {
      Name: name,
      Segments: [{ Label: "Main", EntryPoint: 0, Count: 2 }],
      Mnemonics: [
        instruction("Nop"),
        {
          mnemonic: "ChangeScript",
          type: 1,
          operands: { iValues: [], rValues: [], sValues: [next] },
        },
      ],
    },
  };
  const continuation: ScriptFile = {
    name: next,
    aliases: [next],
    source: "disk",
    location: `${location}/sc_e_boss_next.json`,
    value: {
      Name: next,
      Segments: [{ Label: "Main", EntryPoint: 0, Count: withAfterBattle ? 4 : 2 }],
      Mnemonics: [
        instruction("Nop"),
        instruction("EncountBoss", [900]),
        ...(withAfterBattle
          ? [
              {
                mnemonic: "Msg",
                type: 1,
                operands: {
                  iValues: [0],
                  rValues: [0],
                  sValues: ["TEST_BOSS_AFTER"],
                },
              },
              {
                mnemonic: "SetFlag",
                type: 1,
                operands: {
                  iValues: [29],
                  rValues: [0],
                  sValues: ["ScenarioFlag1"],
                },
              },
            ]
          : []),
      ],
    },
  };
  const scripts: ScriptFileIndex = {
    files: [start, continuation],
    byName: new Map([
      [name, [start]],
      [next, [continuation]],
    ]),
  };
  return buildFlagGraph(data.maps, scripts, new Map([[77, name]]));
}

async function fakeWithGraph(
  start: { readonly mapId: number; readonly cell: readonly [number, number] },
  options: FakeGameOptions = {},
) {
  const data = await fixtureGameData();
  const graph = bossGraph(data);
  const fake = await createFakeGame(start, emptyBehaviors(), {
    ...options,
    graph,
  });
  return { fake, graph };
}

function dialogAt(
  mapId: number,
  cell: readonly [number, number],
  lines: readonly string[],
): Map<string, { speaker: string; lines: readonly string[] }> {
  return new Map([[cellKey(mapId, cell), { speaker: "测试旅人", lines }]]);
}

function chooseAt(
  mapId: number,
  cell: readonly [number, number],
  options: readonly string[],
): Map<string, { options: readonly string[] }> {
  return new Map([[cellKey(mapId, cell), { options }]]);
}

function choiceGraph(): FlagGraph {
  return {
    nodes: [
      {
        id: "test-choice",
        mapId: 10,
        mapName: "测试地图",
        objectKind: "exit",
        objectName: "测试选项",
        cell: [2, 3],
        entityId: 7,
        scriptId: 1,
        scriptName: "sc_test_choice",
        scriptLocation: "Test/sc_test_choice.json",
        layer: "ev_story",
        availability: ALWAYS,
        effects: [
          {
            scriptName: "sc_test_choice",
            scriptLocation: "Test/sc_test_choice.json",
            instructionIndex: 1,
            path: ALWAYS,
            afterBattle: false,
            effect: {
              instructionIndex: 1,
              entryPoint: 0,
              segment: "Main",
              path: ALWAYS,
              occurrence: "unconditional",
              kind: "choice",
              mode: 0,
              defaultChoice: 0,
            },
          },
        ],
        writes: [],
        reads: [],
      },
    ],
    edges: [],
    bindings: [],
    issues: [],
    layerStats: [],
  };
}

function behaviorsWith(parts: Partial<StationBehaviors>): StationBehaviors {
  return { ...emptyBehaviors(), ...parts };
}

async function harness(
  start: { readonly mapId: number; readonly cell: readonly [number, number] },
  behaviors: StationBehaviors = emptyBehaviors(),
  options: { readonly encounterEverySteps?: number } = {},
  contextOptions: ContextOptions = {},
) {
  const fake = await createFakeGame(start, behaviors, options);
  const log = new MemoryLog();
  return { fake, log, contextOptions };
}

void test("an open station proves a chest by its flag and the item it gained", async () => {
  const { fake, log, contextOptions } = await harness({ mapId: 10, cell: [2, 1] });
  const ctx = stationContext(
    fake.io,
    fake.data,
    log,
    segment([station(0, "open", CHEST)]),
    contextOptions,
  );
  const result = await runStation(ctx, station(0, "open", CHEST));

  assert.equal(result.kind, "done");
  assert.ok(result.evidence.some((row) => row.kind === "chest"));
  assert.ok(result.evidence.some((row) => row.kind === "item"));
  assert.equal(fake.state.isChestOpen(10, 11), true);
  assert.equal(fake.state.snapshot().items.find((item) => item.itemId === 10)?.count, 2);
  const chest = log.byType("chest")[0];
  assert.ok(chest);
  assert.equal(chest.opened, true);
  assert.equal(chest.count, 2);
  assert.equal(log.byType("station.start")[0]?.do, "open");
  assert.equal(log.byType("station.end")[0]?.result, "done");
});

void test("a chest that was already open is reported as already done without another reward", async () => {
  const { fake, log } = await harness({ mapId: 10, cell: [2, 1] });
  fake.state.openChest(10, 11, { itemId: 10, count: 2 });
  const before = fake.state.snapshot().items.find((item) => item.itemId === 10)?.count;
  const ctx = stationContext(fake.io, fake.data, log, segment([station(0, "open", CHEST)]));
  const result = await runStation(ctx, station(0, "open", CHEST));

  assert.equal(result.kind, "already-done");
  assert.ok(result.evidence.some((row) => row.kind === "chest"));
  assert.equal(fake.state.snapshot().items.find((item) => item.itemId === 10)?.count, before);
});

void test("talking to an NPC is done only after the dialog evidence", async () => {
  const { fake, log } = await harness(
    { mapId: 10, cell: [2, 1] },
    behaviorsWith({ dialogs: dialogAt(10, [3, 1], ["你好", "路上小心"]) }),
  );
  const ctx = stationContext(fake.io, fake.data, log, segment([station(0, "talk", NPC)]));
  const result = await runStation(ctx, station(0, "talk", NPC));

  assert.equal(result.kind, "done");
  assert.ok(result.evidence.some((row) => row.kind === "dialog"));
  assert.match(result.detail, /对话/u);
});

void test("an answered choice is selected and the plan's option is consumed once", async () => {
  const { fake, log } = await harness(
    { mapId: 10, cell: [2, 2] },
    behaviorsWith({ choices: chooseAt(10, [2, 3], ["继续", "离开"]) }),
  );
  const plan = station(0, "choose", STORY, { choose: 1 });
  const ctx = stationContext(fake.io, fake.data, log, segment([plan]));
  const result = await runStation(ctx, plan);

  assert.equal(result.kind, "done");
  assert.ok(result.evidence.some((row) => row.kind === "choice" && row.detail.includes("离开")));
  assert.deepEqual(fake.extras.chosen, { index: 1, option: "离开" });
  assert.equal(fake.state.snapshot().scene, "free");
});

void test("an option the plan did not answer stops the station with the visible options", async () => {
  const { fake, log } = await harness(
    { mapId: 10, cell: [2, 2] },
    behaviorsWith({ choices: chooseAt(10, [2, 3], ["继续", "离开"]) }),
  );
  const plan = station(0, "choose", STORY);
  const ctx = stationContext(fake.io, fake.data, log, segment([plan]));
  const result = await runStation(ctx, plan);

  assert.equal(result.kind, "needs-handling");
  assert.equal(result.need, "unanswered-choice");
  assert.deepEqual(result.choice?.options, ["继续", "离开"]);
  assert.match(result.detail, /计划没回答这个选项/u);
  assert.equal(fake.extras.chosen, null);
  assert.equal(fake.state.snapshot().scene, "choice");
  const end = log.byType("station.end")[0];
  assert.equal(end?.result, "blocked");
});

void test("未回答选项的报告带出来源事件引用、问题和选项", async () => {
  const fake = await createFakeGame(
    { mapId: 10, cell: [2, 2] },
    behaviorsWith({ choices: chooseAt(10, [2, 3], ["继续", "离开"]) }),
    { graph: choiceGraph() },
  );
  const log = new MemoryLog();
  const plan = station(0, "choose", STORY);
  const ctx = stationContext(fake.io, fake.data, log, segment([plan]), {
    graph: choiceGraph(),
  });

  const result = await runStation(ctx, plan);

  assert.equal(result.kind, "needs-handling");
  assert.match(
    result.detail,
    /来源事件:\{"kind":"event","mapId":10,"file":"ev_story.json","entityId":7\}（sc_test_choice）/u,
  );
  assert.match(result.detail, /测试问题;选项:继续、离开/u);
  assert.equal(log.byType("station.end")[0]?.note, result.detail);
});

void test("grind targets resolve the plan's bestiary book ids to monster ids", async () => {
  const data = await fixtureGameData();
  const plan = station(
    0,
    "grind",
    { kind: "map", mapId: 12 },
    {
      until: { bestiary: [600], minutes: 1 },
    },
  );

  const targets = grindTargets(data, plan);

  assert.deepEqual(targets[0], { kind: "bestiary", monsterIds: [60] });
});

void test("a boss station finds the deep EncountBoss event and records a boss battle", async () => {
  const { fake, graph } = await fakeWithGraph(
    { mapId: 11, cell: [1, 1] },
    { encounterEverySteps: 0 },
  );
  const log = new MemoryLog();
  const directory = await mkdtemp(join(tmpdir(), "station-boss-"));
  const path = join(directory, "battles-ff1.jsonl");
  const battles = await BattleLog.load("ff1", path);
  const plan = station(0, "boss", BOSS);
  const segmentPlan = segment([plan], {
    bosses: [
      {
        target: BOSS,
        healFirst: false,
        saveFirst: null,
        tables: [BOSS_TABLE],
      },
    ],
  });
  try {
    const ctx = stationContext(fake.io, fake.data, log, segmentPlan, { graph, battles });
    const result = await runStation(ctx, plan);

    assert.equal(result.kind, "done");
    assert.ok(result.evidence.some((row) => row.kind === "battle"));
    const lines = log.byType("battle");
    assert.ok(lines.length >= 1);
    assert.ok(lines[0]);
    assert.equal(lines[0].kind, "boss");
    assert.equal(lines[0].won, true);
    assert.equal(fake.state.snapshot().scene, "free");
    const records = battles.recentRecords();
    assert.equal(records.length, 1);
    const record = records[0];
    assert.ok(record);
    assert.equal(record.kind, "boss");
    assert.equal(record.mapId, 11);
    const written = (await readFile(path, "utf8")).trim().split("\n");
    assert.equal(written.length, 1);
    const parsed: unknown = JSON.parse(written[0] ?? "{}");
    assert.ok(typeof parsed === "object" && parsed !== null && "kind" in parsed);
    assert.equal((parsed as { kind?: unknown }).kind, "boss");
  } finally {
    await rm(directory, { recursive: true, force: true });
  }
});

void test("a confirm boss finishes its after-battle dialog and flag writes before completing", async () => {
  const data = await fixtureGameData();
  const graph = bossGraph(data, true);
  const fake = await createFakeGame({ mapId: 11, cell: [1, 1] }, emptyBehaviors(), {
    encounterEverySteps: 0,
    graph,
  });
  const log = new MemoryLog();
  const plan = station(0, "boss", BOSS);
  const segmentPlan = segment([plan], {
    bosses: [{ target: BOSS, healFirst: false, saveFirst: null, tables: [BOSS_TABLE] }],
  });
  const ctx = stationContext(fake.io, fake.data, log, segmentPlan, { graph });

  const result = await runStation(ctx, plan);

  assert.equal(result.kind, "done", result.kind === "failed" ? result.detail : "");
  assert.equal(fake.state.snapshot().scene, "free");
  assert.equal(fake.state.flagValue("ScenarioFlag1", 29), 1);
});

/** Flip only the bridge's `sample.battle.boss` bit, leaving every other reply untouched. */
function withSampleBoss(io: GameIO, boss: boolean): GameIO {
  return {
    ...io,
    query: async (query, fields) => {
      const reply = await io.query(query, fields);
      if (query !== "sample") return reply;
      const sample = reply.sample;
      if (typeof sample !== "object" || sample === null) return reply;
      const body = sample as Record<string, unknown>;
      const battle = body.battle;
      if (typeof battle !== "object" || battle === null) return reply;
      const battleBody = battle as Record<string, unknown>;
      return { ...reply, sample: { ...body, battle: { ...battleBody, boss } } };
    },
  };
}

async function walkIntoBattle(
  fake: Awaited<ReturnType<typeof fakeWithGraph>>["fake"],
  path: readonly (readonly [number, number])[],
): Promise<void> {
  await fake.io.send("walkpath", { path: path.map((cell) => [...cell]) });
  assert.equal(fake.state.snapshot().scene, "battle");
}

void test("战斗分类按游戏数据：普通遇敌即使站说是首领也记普通", async () => {
  const { fake, graph } = await fakeWithGraph(
    { mapId: 12, cell: [1, 1] },
    { encounterEverySteps: 1 },
  );
  await walkIntoBattle(fake, [[2, 1]]);
  const log = new MemoryLog();
  const ctx = stationContext(fake.io, fake.data, log, segment([]), { graph });

  const result = await fightCurrent(ctx.io, ctx, { kind: "boss" });

  assert.equal(result.kind, "normal");
  assert.equal(log.byType("battle")[0]?.kind, "normal");
});

void test("怪物的 Boss 位让普通意图的战斗记为首领", async () => {
  const { fake, graph } = await fakeWithGraph(
    { mapId: 12, cell: [1, 1] },
    { encounterEverySteps: 1 },
  );
  await walkIntoBattle(fake, [[2, 1]]);
  const log = new MemoryLog();
  const io = withSampleBoss(fake.io, true);
  const ctx = stationContext(io, fake.data, log, segment([]), { graph });

  const result = await fightCurrent(io, ctx, { kind: "normal" });

  assert.equal(result.kind, "boss");
  const battle = log.byType("battle")[0];
  assert.ok(battle !== undefined);
  assert.equal(battle.kind, "boss");
  assert.ok(battle.enemies !== undefined && battle.enemies.length > 0);
});

void test("EncountBoss 组即使读不到怪物 Boss 位也记首领，并留下敌人名", async () => {
  const { fake, graph } = await fakeWithGraph(
    { mapId: 11, cell: [1, 1] },
    { encounterEverySteps: 0 },
  );
  const log = new MemoryLog();
  const plan = station(0, "boss", BOSS);
  const segmentPlan = segment([plan], {
    bosses: [{ target: BOSS, healFirst: false, saveFirst: null, tables: [BOSS_TABLE] }],
  });
  const io = withSampleBoss(fake.io, false);
  const ctx = stationContext(io, fake.data, log, segmentPlan, { graph });

  const result = await runStation(ctx, plan);

  assert.equal(result.kind, "done", result.kind === "failed" ? result.detail : "");
  assert.equal(log.byType("battle")[0]?.kind, "boss");
  assert.match(result.detail, /敌人:测试首领/u);
});

void test("a restore station travels to the point's map before restAt investigates it", async () => {
  const { fake, log } = await harness({ mapId: 12, cell: [1, 1] }, emptyBehaviors(), {
    encounterEverySteps: 0,
  });
  const plan = station(0, "heal", RESTORE);
  const ctx = stationContext(fake.io, fake.data, log, segment([plan]));
  const result = await runStation(ctx, plan);

  assert.equal(result.kind, "done", result.detail);
  assert.equal(fake.state.snapshot().position.mapId, 13);
  assert.match(result.detail, /回复点/u);
  const heal = log.byType("heal")[0];
  assert.ok(heal);
  assert.equal(heal.used, "restorePoint");
});

void test("a move station crosses maps through data exits", async () => {
  const { fake, log } = await harness({ mapId: 12, cell: [1, 1] }, emptyBehaviors(), {
    encounterEverySteps: 0,
  });
  const ctx = stationContext(fake.io, fake.data, log, segment([station(0, "move", INN)]));
  const result = await runStation(ctx, station(0, "move", INN));

  assert.equal(result.kind, "done");
  assert.ok(result.evidence.some((row) => row.kind === "map"));
  assert.equal(fake.state.snapshot().position.mapId, 13);
});

void test("a normal battle on the way is fought with the plan table and the walk continues", async () => {
  const { fake, log } = await harness({ mapId: 12, cell: [1, 1] }, emptyBehaviors(), {
    encounterEverySteps: 2,
  });
  const plan = station(0, "move", INN);
  const segmentPlan = segment([plan], {
    battle: [{ maps: [12], tables: [BOSS_TABLE] }],
  });
  const battles = await BattleLog.load("ff1", undefined);
  const ctx = stationContext(fake.io, fake.data, log, segmentPlan, { battles });
  const result = await runStation(ctx, plan);

  assert.equal(result.kind, "done");
  const lines = log.byType("battle");
  assert.ok(lines.length >= 1);
  assert.ok(lines[0]);
  assert.equal(lines[0].kind, "normal");
  assert.equal(lines[0].won, true);
  assert.equal(fake.state.snapshot().position.mapId, 13);
  const records = battles.recentRecords();
  assert.equal(records.length, lines.length);
  assert.ok(records.every((record) => record.kind === "regular"));
});

void test("an optional save station whose menu cannot open becomes a skip", async () => {
  const { fake, log } = await harness({ mapId: 10, cell: [1, 1] });
  const plan = station(0, "save", SAVE, { optional: true });
  const segmentPlan = segment([plan]);
  const ctx = runnerContext(fake.io, fake.data, log, {
    policy: { ...defaultPolicy(), retries: 0 },
  });
  const result = await runSegment(ctx, segmentPlan);

  assert.equal(result.kind, "done");
  const first = result.stations[0];
  assert.ok(first);
  assert.equal(first.attempts, 1);
  assert.equal(first.result.kind, "skipped");
  assert.equal(first.result.reason, "save-failed");
  assert.equal(log.byType("fallback")[0]?.kind, "skip");
});

void test("a required save failure is retried by policy and returned as a structured failure", async () => {
  const { fake, log } = await harness({ mapId: 10, cell: [1, 1] });
  const plan = station(0, "save", SAVE);
  const ctx = runnerContext(fake.io, fake.data, log, {
    policy: { ...defaultPolicy(), retries: 1 },
  });
  const result = await runSegment(ctx, segment([plan]));

  assert.equal(result.kind, "failed");
  assert.equal(result.failed.attempts, 2);
  assert.equal(result.failed.result.kind, "failed");
  assert.equal(result.failed.result.reason, "save-failed");
  assert.equal(log.byType("fallback").filter((event) => event.kind === "retry").length, 1);
});

void test("an unresolved reference fails with a structured reason and no guessed cell", async () => {
  const { fake, log } = await harness({ mapId: 10, cell: [1, 1] });
  const missing = { kind: "chest" as const, mapId: 10, flagId: 999 };
  const plan = station(0, "open", missing);
  const ctx = stationContext(fake.io, fake.data, log, segment([plan]));
  const result = await runStation(ctx, plan);

  assert.equal(result.kind, "failed");
  assert.equal(result.reason, "target-unresolved");
  assert.equal(result.retryable, false);
  assert.match(result.detail, /没有找到/u);
});

void test("prepare logs failed job/equipment/supply steps and does not abort the segment", async () => {
  const { fake, log } = await harness({ mapId: 10, cell: [1, 1] });
  const plan = segment([station(0, "talk", NPC)], {
    prep: {
      jobs: [{ member: HERO, job: "骑士" }],
      equip: "optimize",
      buy: [{ item: "测试药水", count: 1, shop: { kind: "shop", shopId: 100 } }],
      rows: [{ member: HERO, row: "front" }],
    },
  });
  const ctx = runnerContext(fake.io, fake.data, log);
  const prep = await prepareSegment(ctx, plan);

  assert.equal(prep.kind, "partial");
  assert.ok(prep.actions.some((action) => action.kind === "job" && !action.ok));
  assert.ok(prep.actions.some((action) => action.kind === "equipment" && !action.ok));
  assert.ok(prep.actions.some((action) => action.kind === "buy" && !action.ok));
  assert.ok(prep.actions.some((action) => action.kind === "rows" && !action.ok));
  assert.ok(prep.warnings.length >= 3);
  assert.ok(log.byType("warn").length >= 3);
});

void test("segment preparation finishes a residual dialog before changing equipment", async () => {
  const { fake, log } = await harness({ mapId: 10, cell: [1, 1] });
  fake.state.openDialog("准备前的残留对话");
  const plan = segment([], {
    prep: { jobs: [], equip: "keep", buy: [], rows: [] },
  });
  const ctx = runnerContext(fake.io, fake.data, log);

  const prep = await prepareSegment(ctx, plan);

  assert.equal(prep.kind, "done");
  assert.equal(fake.state.snapshot().scene, "free");
  assert.ok(prep.actions.some((action) => action.ok && action.detail.includes("翻完残留对话")));
  assert.equal(log.byType("warn").length, 0);
});

void test("a step event is reached by walking onto its cell without pressing confirm", async () => {
  const { fake, log } = await harness({ mapId: 10, cell: [2, 2] });
  const plan = station(0, "talk", STEP);
  const ctx = stationContext(fake.io, fake.data, log, segment([plan]));
  const result = await runStation(ctx, plan);

  assert.equal(result.kind, "done");
  assert.deepEqual(fake.state.snapshot().position.cell, [2, 1]);
  assert.match(result.detail, /踩上/u);
});

void test("a confirm event is examined from a neighbouring cell and the party stays there", async () => {
  const { fake, log } = await harness(
    { mapId: 10, cell: [2, 2] },
    behaviorsWith({ dialogs: dialogAt(10, [2, 3], ["确认测试"]) }),
  );
  const plan = station(0, "talk", STORY);
  const ctx = stationContext(fake.io, fake.data, log, segment([plan]));
  const result = await runStation(ctx, plan);

  assert.equal(result.kind, "done");
  assert.deepEqual(fake.state.snapshot().position.cell, [2, 2]);
  assert.ok(result.evidence.some((row) => row.kind === "dialog"));
});

void test("an auto event is not walked onto and the station waits after the map change", async () => {
  const { fake, log } = await harness({ mapId: 10, cell: [2, 2] });
  const plan = station(0, "story", AUTO);
  const ctx = stationContext(fake.io, fake.data, log, segment([plan]));
  const result = await runStation(ctx, plan);

  assert.equal(result.kind, "done");
  assert.match(result.detail, /触发方式是自动/u);
  assert.deepEqual(fake.state.snapshot().position.cell, [2, 2]);
});

void test("an unknown trigger mode fails the station and names the data-layer gap", async () => {
  const { fake, log } = await harness({ mapId: 10, cell: [3, 2] });
  const plan = station(0, "talk", UNKNOWN);
  const ctx = stationContext(fake.io, fake.data, log, segment([plan]));
  const result = await runStation(ctx, plan);

  assert.equal(result.kind, "failed");
  assert.equal(result.retryable, false);
  assert.match(result.detail, /触发方式数据层判不了/u);
  assert.deepEqual(fake.state.snapshot().position.cell, [3, 2]);
});

void test("同一张图的另一块不连通区域先绕出去再回来", async () => {
  const { fake, log } = await harness({ mapId: 14, cell: [0, 1] });
  const plan = station(0, "open", { kind: "chest", mapId: 14, flagId: 90 });
  const ctx = stationContext(fake.io, fake.data, log, segment([plan]));
  const result = await runStation(ctx, plan);

  assert.equal(result.kind, "done");
  assert.equal(fake.state.isChestOpen(14, 90), true);
});

void test("采购按计划给的商店引用去走，不再要求全游戏唯一一家店", async () => {
  const { fake, log } = await harness({ mapId: 10, cell: [1, 1] });
  const second: ShopDetails = {
    shopId: 101,
    areaName: "另一家店",
    kind: "Item",
    products: [{ itemId: 10, name: "测试药水", price: 30 }],
    clerks: [],
  };
  (fake.data.shops as ShopDetails[]).push(second);
  const plan = segment([station(0, "talk", NPC)], {
    prep: {
      jobs: [],
      equip: "keep",
      buy: [{ item: "测试药水", count: 1, shop: { kind: "shop", shopId: 100 } }],
      rows: [],
    },
  });
  const ctx = runnerContext(fake.io, fake.data, log);
  const prep = await prepareSegment(ctx, plan);
  const buy = prep.actions.find((action) => action.kind === "buy");

  assert.ok(buy);
  assert.equal(buy.ok, false);
  assert.ok(!buy.detail.includes("计划没有给商店引用"));
  assert.match(buy.detail, /商店|店员/u);
});

void test("首领前按 saveFirst 引用去存档，沿途普通战不误报成首领", async () => {
  const { fake, graph } = await fakeWithGraph(
    { mapId: 11, cell: [0, 1] },
    {
      encounterEverySteps: 1,
    },
  );
  const log = new MemoryLog();
  const plan = station(0, "boss", BOSS);
  const segmentPlan = segment([plan], {
    bosses: [
      {
        target: BOSS,
        healFirst: false,
        saveFirst: { kind: "savePoint", mapId: 11, cell: [1, 2] },
        tables: [BOSS_TABLE],
      },
    ],
  });
  const ctx = stationContext(fake.io, fake.data, log, segmentPlan, { graph });
  const result = await runStation(ctx, plan);

  assert.equal(result.kind, "done", result.kind === "failed" ? result.detail : "");
  const warning = log.byType("warn").find((event) => event.note?.includes("首领前存档"));
  assert.ok(warning);
  const battles = log.byType("battle");
  assert.ok(battles.length >= 2, JSON.stringify({ battles, warnings: log.byType("warn") }));
  assert.equal(battles.at(-1)?.kind, "boss");
  assert.ok(battles.slice(0, -1).every((battle) => battle.kind === "normal"));
});

function defaultPolicy() {
  return {
    retries: 2,
    skipOptional: true,
    retryDelayMs: 0,
    healBelowPct: 30,
  };
}
