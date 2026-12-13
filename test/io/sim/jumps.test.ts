import assert from "node:assert/strict";
import { join } from "node:path";
import test from "node:test";
import {
  loadGameData,
  type EventNode,
  type FlagGraph,
  type PathCondition,
} from "../../../src/data/index.ts";
import { parsePos } from "../../../src/io/replies/index.ts";
import { createSimGameIO } from "../../../src/io/sim/game-io.ts";
import { GameRepository } from "../../../src/io/sim/repository.ts";
import { GameState } from "../../../src/io/sim/state.ts";
import type { CellTuple, Facing } from "../../../src/io/sim/types.ts";

const FIXTURE = join(import.meta.dirname, "..", "..", "fixtures", "io", "sim", "jumps");
const MAP_ID = 10;

async function fixture(): Promise<GameRepository> {
  process.env.FFPR_DEPS = FIXTURE;
  process.env.FFPR_GAME_EXPORT = FIXTURE;
  return new GameRepository(await loadGameData("ff1"));
}

function stateAt(cell: CellTuple, facing: Facing = "Down"): GameState {
  return new GameState({
    position: { mapId: MAP_ID, cell, layer: 1, facing },
    party: [
      {
        name: "测试勇者",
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
}

function conditionGraph(availability: PathCondition): FlagGraph {
  const node: EventNode = {
    id: "10:event:9003:5,2:0",
    mapId: MAP_ID,
    mapName: "Map_JumpFixture",
    objectKind: "event",
    objectName: "条件跳石",
    cell: [5, 2],
    entityId: 901,
    scriptId: 9003,
    scriptName: "sc_jump_condition",
    scriptLocation: "test/sc_jump_condition.json",
    layer: null,
    availability,
    effects: [],
    writes: [],
    reads: [],
  };
  return { nodes: [node], edges: [], bindings: [], issues: [], layerStats: [] };
}

const FLAG_ON: PathCondition = {
  kind: "atom",
  condition: {
    kind: "comparison",
    left: { kind: "state", stateKind: "flag", name: "ScenarioFlag1", index: 7 },
    operator: "＝",
    right: { kind: "immediate", value: 1 },
  },
};

void test("stepping onto a step stone lands on its exported cell and advances the clock", async () => {
  const repository = await fixture();
  const state = stateAt([3, 3], "Up");
  const io = createSimGameIO(state, repository, { encounterEverySteps: 0 });

  const reply = await io.send("keys", { keys: ["Up:90"] });
  assert.equal(reply.ok, true);
  const pos = parsePos(await io.send("pos"));
  assert.deepEqual(pos.cell, [6, 6]);
  assert.equal(pos.dir, "Up");
  assert.equal(state.snapshot().position.layer, 1);
  assert.equal(state.snapshot().clockMs, 400);
});

void test("a walk path that steps on a stone reports the landing as off the planned cells", async () => {
  const repository = await fixture();
  const state = stateAt([3, 3], "Up");
  const io = createSimGameIO(state, repository, { encounterEverySteps: 0 });

  const walked = await io.send("walkpath", {
    path: [
      [3, 3],
      [3, 2],
    ],
  });
  assert.equal(walked.reason, "off_path");
  assert.deepEqual(parsePos(await io.send("pos")).cell, [6, 6]);

  const after = await io.send("walkpath", {
    path: [
      [6, 6],
      [6, 7],
    ],
  });
  assert.equal(after.reason, "arrived");
  assert.deepEqual(parsePos(await io.send("pos")).cell, [6, 7]);
});

void test("confirm in front of a touch stone jumps and the stone cell stays a wall", async () => {
  const repository = await fixture();
  const state = stateAt([2, 3], "Down");
  const io = createSimGameIO(state, repository, { encounterEverySteps: 0 });

  const blocked = await io.send("keys", { keys: ["Up:60"] });
  assert.equal(blocked.ok, true);
  assert.deepEqual(parsePos(await io.send("pos")).cell, [2, 3]);
  assert.equal(parsePos(await io.send("pos")).dir, "Up");

  // The stone is an object, not floor: a walk command cannot route onto it.
  const walked = await io.send("walk", { to: [2, 2] });
  assert.equal(walked.reason, "no_path");

  await io.send("keys", { keys: ["Enter"] });
  const pos = parsePos(await io.send("pos"));
  assert.deepEqual(pos.cell, [6, 1]);
  assert.equal(pos.dir, "Up");
});

void test("a jump whose flag condition is not met does not fire", async () => {
  const repository = await fixture();
  const state = stateAt([5, 3], "Up");
  const io = createSimGameIO(state, repository, {
    encounterEverySteps: 0,
    graph: conditionGraph(FLAG_ON),
  });

  await io.send("keys", { keys: ["Enter"] });
  assert.deepEqual(parsePos(await io.send("pos")).cell, [5, 3]);

  state.setFlag("ScenarioFlag1", 7, 1);
  await io.send("keys", { keys: ["Enter"] });
  assert.deepEqual(parsePos(await io.send("pos")).cell, [6, 4]);
});

void test("a jump with an unknown condition is not taken and is explained in debug", async () => {
  const repository = await fixture();
  const state = stateAt([5, 3], "Up");
  const io = createSimGameIO(state, repository, {
    encounterEverySteps: 0,
    graph: conditionGraph({ kind: "unknown", reason: "测试条件读不懂" }),
  });

  await io.send("keys", { keys: ["Enter"] });
  assert.deepEqual(parsePos(await io.send("pos")).cell, [5, 3]);
  assert.ok(
    state.snapshot().debug.some((note) => note.includes("跳石条件不明确")),
    "debug 里应说明条件不明确",
  );
});
