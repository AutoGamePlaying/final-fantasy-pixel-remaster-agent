import assert from "node:assert/strict";
import { join } from "node:path";
import test from "node:test";
import { loadGameData } from "../../../src/data/index.ts";
import { createSimGameIO, GameRepository, GameState } from "../../../src/io/sim/index.ts";
import { createMoveSession, navigate } from "../../../src/skills/move/index.ts";
import { walkToTerrain } from "../../../src/skills/travel/index.ts";

const FIXTURE = join(import.meta.dirname, "..", "..", "fixtures", "io", "sim");

async function setup(): Promise<{
  data: Awaited<ReturnType<typeof loadGameData>>;
  repository: GameRepository;
  io: ReturnType<typeof createSimGameIO>;
  state: GameState;
}> {
  process.env.FFPR_DEPS = FIXTURE;
  process.env.FFPR_GAME_EXPORT = FIXTURE;
  const data = await loadGameData("ff1");
  const repository = new GameRepository(data);
  const state = new GameState({
    position: { mapId: 6, cell: [1, 1], layer: 0, facing: "Right" },
    party: [
      {
        name: "测试",
        job: "自由人",
        level: 1,
        hp: 30,
        maxHp: 30,
        mp: 0,
        maxMp: 0,
        statuses: [],
        skills: [],
      },
    ],
    vehicle: { kind: "ship", mapId: 6, cell: [1, 1], riding: true },
  });
  const io = createSimGameIO(state, repository, { encounterEverySteps: 0 });
  return { data, repository, io, state };
}

void test("a ship reaches a sea goal directly and keeps its battle hooks", async () => {
  const { data, io, state } = await setup();
  const battle = {} as never;
  const seenModes: (string | undefined)[] = [];
  let seenBattle: unknown;
  const walked = await walkToTerrain(
    io,
    [2, 1],
    {
      data,
      walk: async (inner, goal, move) => {
        seenModes.push(move.mode);
        seenBattle = move.battle;
        return await navigate(inner, goal, move);
      },
      battle,
    },
    createMoveSession(),
    () => undefined,
  );
  assert.equal(walked.kind, "arrived");
  assert.ok(seenModes.includes("ship"));
  assert.equal(seenBattle, battle);
  assert.deepEqual(state.snapshot().position.cell, [2, 1]);
  assert.equal(state.snapshot().vehicle?.riding, true);
});

void test("a ship docks beside a land goal and walks the last cells", async () => {
  const { data, io, state } = await setup();
  state.moveTo([3, 1], 0);
  state.setVehicle({ kind: "ship", mapId: 6, cell: [3, 1], riding: true });
  const walked = await walkToTerrain(io, [4, 1], { data }, createMoveSession(), () => undefined);
  assert.equal(walked.kind, "arrived");
  assert.deepEqual(state.snapshot().position.cell, [4, 1]);
  assert.equal(state.snapshot().vehicle?.riding, false);
  assert.notDeepEqual(state.snapshot().vehicle?.cell, [4, 1]);
});
