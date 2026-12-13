import assert from "node:assert/strict";
import { join } from "node:path";
import test from "node:test";
import {
  ALWAYS,
  loadFlagGraph,
  loadGameData,
  type FlagGraph,
  type PathCondition,
} from "../../../src/data/index.ts";
import { createSimGameIO, GameRepository, GameState } from "../../../src/io/sim/index.ts";
import type { NavigateResult } from "../../../src/skills/move/index.ts";
import type { InteractResult } from "../../../src/skills/interact/index.ts";
import { usePoint, type RecoveryPointTarget } from "../../../src/skills/recovery/index.ts";
import {
  grindGameData,
  POINT_CONFIRM_CELL,
  POINT_MAP,
  POINT_STEP_CELL,
} from "../../fixtures/skills/grind/game-data.ts";
import { FakePointWorld } from "../../fixtures/skills/recovery/fake-point-world.ts";

function arrived(goal: readonly [number, number], mapId = 5): NavigateResult {
  return {
    kind: "arrived",
    goal: [goal[0], goal[1]],
    mapId,
    cell: [goal[0], goal[1]],
    enteredMap: false,
    detail: "到了",
    tally: { plans: 1, turns: 1, elapsedMs: 10, carries: 0, storyStops: 0 },
    events: [],
  };
}

function saveTarget(cell: readonly [number, number] = [2, 1]): RecoveryPointTarget {
  return {
    kind: "save",
    mapId: 5,
    cell: [cell[0], cell[1]],
    name: "测试存档点",
  };
}

function restoreTarget(cell: readonly [number, number] = POINT_STEP_CELL): RecoveryPointTarget {
  return {
    kind: "restore",
    mapId: POINT_MAP,
    cell: [cell[0], cell[1]],
    name: "测试回复点",
  };
}

function doneInteract(target: RecoveryPointTarget): InteractResult {
  return {
    kind: "done",
    target:
      target.kind === "restore"
        ? { kind: "restorePoint", mapId: target.mapId, cell: target.cell }
        : { kind: "savePoint", mapId: target.mapId, cell: target.cell },
    effects: [],
    pages: 1,
    attempts: 1,
    detail: "调查了回复点",
  };
}

void test("usePoint stands on the save point and writes slot 20 once", async () => {
  const game = new FakePointWorld();
  const result = await usePoint(game, saveTarget(), {
    data: grindGameData(),
    navigate: (_io, goal) => {
      game.cell = [goal[0], goal[1]];
      return Promise.resolve(arrived(goal));
    },
  });
  if (result.kind !== "saved") assert.fail("unexpected result");
  assert.equal(game.saves, 1);
  assert.equal(result.cell[0], 2);
});

void test("usePoint refuses to save when the list has no slot 20", async () => {
  const game = new FakePointWorld({
    slots: [21, 22, ...Array.from({ length: 19 }, (_, index) => index + 1)],
  });
  const result = await usePoint(game, saveTarget(), {
    data: grindGameData(),
    navigate: (_io, goal) => {
      game.cell = [goal[0], goal[1]];
      return Promise.resolve(arrived(goal));
    },
  });
  if (result.kind !== "failed") assert.fail("unexpected result");
  assert.equal(result.reason, "save");
  assert.equal(game.saves, 0);
});

void test("usePoint rejects a save point reached on the wrong map", async () => {
  const game = new FakePointWorld({ mapId: 9 });
  const result = await usePoint(game, saveTarget(), {
    data: grindGameData(),
    navigate: (_io, goal) => Promise.resolve(arrived(goal, 9)),
  });
  if (result.kind !== "failed") assert.fail("unexpected result");
  assert.equal(result.reason, "wrong-map");
  assert.equal(game.saves, 0);
});

void test("usePoint walks onto a step-triggered restore point and verifies full HP/MP", async () => {
  const game = new FakePointWorld({
    mapId: POINT_MAP,
    party: [{ name: "角色甲", hp: 40, maxHp: 100, mp: 3, maxMp: 20 }],
  });
  const target = restoreTarget();
  let moves = 0;
  let interacts = 0;
  const result = await usePoint(game, target, {
    data: grindGameData(),
    navigate: (_io, goal, options) => {
      moves += 1;
      assert.equal(options.expectedMapId, POINT_MAP);
      assert.deepEqual(options.stepEventCells, [POINT_STEP_CELL]);
      game.cell = [2, 1];
      game.party = [{ name: "角色甲", hp: 100, maxHp: 100, mp: 20, maxMp: 20 }];
      return Promise.resolve({
        ...arrived(goal, POINT_MAP),
        cell: [2, 1],
        triggerCell: [goal[0], goal[1]],
        detail: "目标回复格触发剧情后把队伍放到了 (2, 1)",
      });
    },
    interact: () => {
      interacts += 1;
      return Promise.resolve(doneInteract(target));
    },
  });
  if (result.kind !== "restored") assert.fail("unexpected result");
  assert.equal(moves, 1);
  assert.equal(interacts, 0, "a stepped restore point must not press confirm beside it");
  assert.match(result.detail, /踩上回复点/u);
});

void test("usePoint investigates a confirm-triggered restore point and verifies full HP/MP", async () => {
  const game = new FakePointWorld({
    mapId: POINT_MAP,
    party: [{ name: "角色甲", hp: 40, maxHp: 100, mp: 3, maxMp: 20 }],
  });
  const target = restoreTarget(POINT_CONFIRM_CELL);
  let moves = 0;
  const result = await usePoint(game, target, {
    data: grindGameData(),
    navigate: () => {
      moves += 1;
      return Promise.resolve(arrived(target.cell));
    },
    interact: () => {
      game.party = [{ name: "角色甲", hp: 100, maxHp: 100, mp: 20, maxMp: 20 }];
      return Promise.resolve(doneInteract(target));
    },
  });
  if (result.kind !== "restored") assert.fail("unexpected result");
  assert.equal(moves, 0, "a confirmed object is approached by interact, not walked onto");
  assert.match(result.detail, /调查回复点/u);
  const member = result.after.members[0];
  assert.ok(member !== undefined);
  assert.equal(member.hp, 100);
  assert.equal(member.mp, 20);
});

void test("usePoint reports an incomplete restore when HP/MP did not refill", async () => {
  const game = new FakePointWorld({
    mapId: POINT_MAP,
    party: [{ name: "角色甲", hp: 40, maxHp: 100, mp: 3, maxMp: 20 }],
  });
  const target = restoreTarget(POINT_CONFIRM_CELL);
  const result = await usePoint(game, target, {
    data: grindGameData(),
    interact: () => {
      game.party = [{ name: "角色甲", hp: 60, maxHp: 100, mp: 3, maxMp: 20 }];
      return Promise.resolve(doneInteract(target));
    },
  });
  if (result.kind !== "incomplete") assert.fail("unexpected result");
  assert.ok(result.blockers.length > 0);
});

function choiceBedGraph(
  cell: readonly [number, number],
  scriptId: number,
  yesIndex: number,
): FlagGraph {
  const yesPath: PathCondition = {
    kind: "atom",
    condition: {
      kind: "comparison",
      left: { kind: "state", stateKind: "selection", name: "MessageSelection", index: 0 },
      operator: "＝",
      right: { kind: "immediate", value: yesIndex },
    },
  };
  return {
    nodes: [
      {
        id: `${POINT_MAP}:bed:${scriptId}`,
        mapId: POINT_MAP,
        mapName: "测试旅社",
        objectKind: "event",
        objectName: "测试床",
        cell: [cell[0], cell[1]],
        entityId: scriptId,
        scriptId,
        scriptName: "sc_test_bed",
        scriptLocation: "test/sc_test_bed.json",
        layer: null,
        availability: ALWAYS,
        effects: [
          {
            scriptName: "sc_test_bed",
            scriptLocation: "test/sc_test_bed.json",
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
              mode: 2,
              defaultChoice: 1,
            },
          },
          {
            scriptName: "sc_test_bed",
            scriptLocation: "test/sc_test_bed.json",
            instructionIndex: 2,
            path: yesPath,
            afterBattle: false,
            effect: {
              instructionIndex: 2,
              entryPoint: 0,
              segment: "Main",
              path: yesPath,
              occurrence: "conditional",
              kind: "state-change",
              operation: "RecoveryHP",
              operands: { iValues: [0, 1, 1], rValues: [], sValues: [] },
            },
          },
          {
            scriptName: "sc_test_bed",
            scriptLocation: "test/sc_test_bed.json",
            instructionIndex: 3,
            path: yesPath,
            afterBattle: false,
            effect: {
              instructionIndex: 3,
              entryPoint: 0,
              segment: "Main",
              path: yesPath,
              occurrence: "conditional",
              kind: "state-change",
              operation: "RecoveryMP",
              operands: { iValues: [0, 1, 1, 1], rValues: [], sValues: [] },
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

function choiceHandoff(target: RecoveryPointTarget): InteractResult {
  return {
    kind: "handoff",
    reason: "choice",
    scene: {
      kind: "choice",
      state: "Message",
      map: target.mapId,
      choice: {
        kind: "select",
        options: ["是", "否"],
        defaultIndex: 1,
        question: { speaker: null, lines: ["要睡一会儿吗？"], playing: false },
      },
    },
    target: { kind: "restorePoint", mapId: target.mapId, cell: target.cell },
    effects: [],
    pages: 1,
    attempts: 1,
    detail: "出现休息选项",
  };
}

void test("usePoint answers a confirm bed choice using the FlagGraph MessageSelection index", async () => {
  const game = new FakePointWorld({
    mapId: POINT_MAP,
    party: [{ name: "角色甲", hp: 20, maxHp: 100, mp: 1, maxMp: 20 }],
  });
  const target = restoreTarget(POINT_CONFIRM_CELL);
  const chosen: (number | string)[] = [];
  const result = await usePoint(game, target, {
    data: grindGameData(),
    graph: choiceBedGraph(POINT_CONFIRM_CELL, 9002, 0),
    interact: () => Promise.resolve(choiceHandoff(target)),
    choose: (_io, option) => {
      chosen.push(option);
      game.party = [{ name: "角色甲", hp: 100, maxHp: 100, mp: 20, maxMp: 20 }];
      return Promise.resolve();
    },
    advance: () =>
      Promise.resolve({
        stop: "free",
        pages: 1,
        notes: [],
        scene: { kind: "free", state: "Player", map: POINT_MAP, cell: [1, 1] },
        detail: "结束",
      }),
  });
  if (result.kind !== "restored") assert.fail(`unexpected result: ${result.detail}`);
  assert.deepEqual(chosen, [0]);
});

void test("usePoint refuses to blindly guess a bed choice when no graph or target choice is provided", async () => {
  const game = new FakePointWorld({
    mapId: POINT_MAP,
    party: [{ name: "角色甲", hp: 20, maxHp: 100, mp: 1, maxMp: 20 }],
  });
  const target = restoreTarget(POINT_CONFIRM_CELL);
  let chose = 0;
  const result = await usePoint(game, target, {
    data: grindGameData(),
    interact: () => Promise.resolve(choiceHandoff(target)),
    choose: () => {
      chose += 1;
      return Promise.resolve();
    },
  });
  if (result.kind !== "failed") assert.fail("expected failure without data-backed choice");
  assert.equal(result.reason, "story");
  assert.equal(chose, 0);
  assert.match(result.detail, /不能盲按/u);
});

void test("usePoint answers a step-triggered bed choice when navigation stops on choice", async () => {
  const game = new FakePointWorld({
    mapId: POINT_MAP,
    party: [{ name: "角色甲", hp: 20, maxHp: 100, mp: 1, maxMp: 20 }],
  });
  const target = restoreTarget(POINT_STEP_CELL);
  const chosen: (number | string)[] = [];
  const result = await usePoint(game, target, {
    data: grindGameData(),
    graph: choiceBedGraph(POINT_STEP_CELL, 9001, 0),
    navigate: (_io, goal) =>
      Promise.resolve({
        kind: "interrupted",
        goal: [goal[0], goal[1]],
        mapId: POINT_MAP,
        cell: [goal[0], goal[1]],
        stop: "choice",
        detail: "停在休息选项",
        tally: { plans: 1, turns: 1, elapsedMs: 10, carries: 0, storyStops: 1 },
        events: [],
      }),
    choose: (_io, option) => {
      chosen.push(option);
      game.party = [{ name: "角色甲", hp: 100, maxHp: 100, mp: 20, maxMp: 20 }];
      return Promise.resolve();
    },
    advance: () =>
      Promise.resolve({
        stop: "free",
        pages: 1,
        notes: [],
        scene: { kind: "free", state: "Player", map: POINT_MAP, cell: [1, 1] },
        detail: "结束",
      }),
  });
  if (result.kind !== "restored") assert.fail(`unexpected result: ${result.detail}`);
  assert.deepEqual(chosen, [0]);
});

const SIM_FIXTURE = join(import.meta.dirname, "..", "..", "fixtures", "io", "sim", "events");

void test("usePoint walks to the acceptActionDirection side of a scripted bed, chooses Yes from data and heals", async () => {
  const prevDeps = process.env.FFPR_DEPS;
  const prevExport = process.env.FFPR_GAME_EXPORT;
  process.env.FFPR_DEPS = SIM_FIXTURE;
  process.env.FFPR_GAME_EXPORT = SIM_FIXTURE;
  try {
    const data = await loadGameData("ff1");
    const graph = await loadFlagGraph("ff1", {
      ...process.env,
      FFPR_DEPS: SIM_FIXTURE,
      FFPR_GAME_EXPORT: SIM_FIXTURE,
    });
    const repository = new GameRepository(data);
    await repository.prepare();
    const state = new GameState({
      position: { mapId: 11, cell: [0, 1], layer: 1, facing: "Right" },
      party: [
        {
          characterId: 1,
          name: "测试勇者",
          job: "自由人",
          level: 1,
          hp: 9,
          maxHp: 30,
          mp: 1,
          maxMp: 5,
          statuses: ["无法战斗"],
          skills: [],
        },
      ],
      money: 50,
    });
    const io = createSimGameIO(state, repository, { graph });

    const result = await usePoint(
      io,
      { kind: "restore", mapId: 11, cell: [1, 1], name: "测试旅社床" },
      { data, graph },
    );
    if (result.kind !== "restored") assert.fail(`expected restored: ${result.detail}`);
    assert.deepEqual(state.snapshot().position.cell, [1, 2], "must stand on allowed South side");
    assert.equal(state.snapshot().position.facing, "Up");
    assert.equal(state.snapshot().party[0]?.hp, 30);
    assert.equal(state.snapshot().party[0]?.mp, 5);
    assert.deepEqual(state.snapshot().party[0]?.statuses, []);
    assert.equal(state.snapshot().money, 40);

    const bogus = await usePoint(
      io,
      { kind: "restore", mapId: 11, cell: [3, 1], name: "装饰床头" },
      { data, graph },
    );
    if (bogus.kind !== "failed") assert.fail("unscripted object_type 10 must fail");
    assert.equal(bogus.reason, "trigger");
    assert.match(bogus.detail, /AnimEntity/u);
  } finally {
    if (prevDeps === undefined) delete process.env.FFPR_DEPS;
    else process.env.FFPR_DEPS = prevDeps;
    if (prevExport === undefined) delete process.env.FFPR_GAME_EXPORT;
    else process.env.FFPR_GAME_EXPORT = prevExport;
  }
});
