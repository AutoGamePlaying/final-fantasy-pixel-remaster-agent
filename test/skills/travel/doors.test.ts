import assert from "node:assert/strict";
import { join } from "node:path";
import test from "node:test";
import {
  loadFlagGraph,
  loadGameData,
  type GameData,
  type FlagGraph,
} from "../../../src/data/index.ts";
import { createSimGameIO } from "../../../src/io/sim/game-io.ts";
import { GameRepository } from "../../../src/io/sim/repository.ts";
import { GameState } from "../../../src/io/sim/state.ts";
import type { PartyMemberState } from "../../../src/io/sim/types.ts";
import { travelToMap } from "../../../src/skills/travel/index.ts";

const FIXTURE = join(import.meta.dirname, "..", "..", "fixtures", "io", "sim", "events");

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

async function setup(): Promise<{
  data: GameData;
  graph: FlagGraph;
  repository: GameRepository;
  state: GameState;
  io: ReturnType<typeof createSimGameIO>;
}> {
  process.env.FFPR_DEPS = FIXTURE;
  process.env.FFPR_GAME_EXPORT = FIXTURE;
  const data = await loadGameData("ff1");
  const graph = await loadFlagGraph("ff1", {
    ...process.env,
    FFPR_DEPS: FIXTURE,
    FFPR_GAME_EXPORT: FIXTURE,
  });
  const repository = new GameRepository(data);
  const state = new GameState({
    position: { mapId: 13, cell: [1, 2], layer: 1, facing: "Right" },
    party: party(),
    money: 100,
  });
  const io = createSimGameIO(state, repository, { graph, encounterEverySteps: 0 });
  return { data, graph, repository, state, io };
}

void test("a unique switch opens the door collision and travel continues through the exit", async () => {
  const { data, repository, state, io } = await setup();
  assert.equal(repository.canWalk(13, [2, 2], 1, state).walkable, false);
  const result = await travelToMap(io, 10, { data, say: () => undefined });
  assert.equal(result.reached, true, result.detail);
  assert.equal(result.mapId, 10);
  assert.equal(state.entityState(13, 200)?.active, false);
  assert.equal(state.entityState(13, 201)?.active, false);
  assert.equal(repository.canWalk(13, [2, 2], 1, state).walkable, true);
});

void test("an unknown switch reports the blocked door instead of guessing", async () => {
  const { data, io } = await setup();
  const unknown: GameData = {
    ...data,
    maps: data.maps.map((map) =>
      map.id === 13
        ? {
            ...map,
            doors: (map.doors ?? []).map((door) => ({ ...door, switch: null })),
          }
        : map,
    ),
    indexes: {
      ...data.indexes,
      maps: new Map(
        [...data.indexes.maps].map(([id, rows]) => [
          id,
          rows.map((row) =>
            row.id === 13
              ? {
                  ...row,
                  doors: (row.doors ?? []).map((door) => ({ ...door, switch: null })),
                }
              : row,
          ),
        ]),
      ),
    },
  };
  const result = await travelToMap(io, 10, { data: unknown, say: () => undefined });
  assert.equal(result.reached, false);
  assert.match(result.detail, /被门/);
  assert.match(result.detail, /开关不唯一或未知/);
});
