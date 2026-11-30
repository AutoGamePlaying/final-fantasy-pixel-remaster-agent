import assert from "node:assert/strict";
import test from "node:test";
import {
  parseBattle,
  parseBattleMenu,
  parseKeys,
  parseMonsters,
  parseSample,
  parseWalkResult,
} from "../../../src/io/replies/index.ts";
import { parseWorldEncounters, type GameData } from "../../../src/data/index.ts";
import { GameRepository } from "../../../src/io/sim/repository.ts";
import { repositoryAndData, simIO, stateAt } from "./field-helpers.ts";

/** A hand-written world table where map 1's cells are all grid 900 on terrain foot 5. */
function withWorldTable(data: GameData): GameData {
  return {
    ...data,
    worldEncounters: parseWorldEncounters({
      game: data.game,
      grids: [
        {
          id: 4,
          width: 8,
          height: 8,
          rows: Array.from({ length: 8 }, () => Array(8).fill("900").join(",")),
        },
      ],
      maps: [
        {
          mapId: 1,
          gridId: 4,
          width: 8,
          height: 8,
          feet: Array.from({ length: 8 }, () => Array(8).fill("5").join(",")),
        },
        {
          mapId: 6,
          gridId: 4,
          width: 8,
          height: 5,
          feet: Array.from({ length: 5 }, () => Array(8).fill("5").join(",")),
        },
      ],
      areas: [
        {
          id: 990,
          gridNumber: 900,
          feet: [
            {
              foot: 5,
              monsterSetId: 30,
              groups: [{ partyId: 701, weight: 100, monsterIds: [51] }],
            },
          ],
        },
      ],
    }),
  };
}

/** Add `map.csv`'s encounter step band and optional no-encounter rectangles to map 1. */
function withWorldSteps(
  data: GameData,
  min: number,
  max: number,
  nonEncountAreas: readonly { x1: number; y1: number; x2: number; y2: number }[] = [],
): GameData {
  const maps = data.maps.map((map) =>
    map.id === 1 || map.id === 6
      ? { ...map, requiredStepsMin: min, requiredStepsMax: max, subtractSteps: 0 }
      : map,
  );
  const world = data.worldEncounters;
  if (world === undefined) throw new Error("test data has no world encounters");
  const worldMaps = new Map(world.maps);
  const mapping = worldMaps.get(1);
  if (mapping === undefined) throw new Error("test data has no world map 1");
  worldMaps.set(1, { ...mapping, nonEncountAreas: [...nonEncountAreas] });
  const byId = new Map(maps.map((map) => [map.id, map]));
  const indexMaps = new Map(
    [...data.indexes.maps].map(([mapId, rows]) => [
      mapId,
      rows.map((row) => byId.get(mapId) ?? row),
    ]),
  );
  return {
    ...data,
    maps,
    indexes: { ...data.indexes, maps: indexMaps },
    worldEncounters: { ...world, maps: worldMaps },
  };
}

void test("a world-map cell rolls the foot column's parties, not the map's area table", async () => {
  const { data } = await repositoryAndData();
  const state = stateAt(1, [1, 2], { layer: 0 });
  const io = simIO(state, new GameRepository(withWorldTable(data)), {
    encounterEverySteps: 1,
    seed: 7,
  });
  const walked = parseWalkResult(
    await io.send("walkpath", {
      path: [
        [1, 2],
        [2, 2],
      ],
    }),
  );
  assert.equal(walked.reason, "battle");
  const menu = parseBattleMenu(await io.query("battlemenu"));
  assert.deepEqual(
    (menu.enemies ?? []).map((enemy) => enemy.id),
    [51],
  );
});

void test("an airship does not roll encounters but a ship does", async () => {
  const { data } = await repositoryAndData();
  const withWorld = new GameRepository(withWorldTable(data));
  const airship = stateAt(1, [1, 2], {
    layer: 0,
    vehicle: { kind: "airship", mapId: 1, cell: [1, 2], riding: true },
  });
  const airshipIo = simIO(airship, withWorld, { encounterEverySteps: 1, seed: 7 });
  const flown = parseWalkResult(await airshipIo.send("walkpath", { path: [[2, 2]] }));
  assert.equal(flown.reason, "arrived");
  assert.equal(airship.snapshot().scene, "free");

  const ship = stateAt(6, [0, 1], {
    layer: 0,
    vehicle: { kind: "ship", mapId: 6, cell: [0, 1], riding: true },
  });
  const shipIo = simIO(ship, withWorld, { encounterEverySteps: 1, seed: 7 });
  const sailed = parseWalkResult(await shipIo.send("walkpath", { path: [[1, 1]] }));
  assert.equal(sailed.reason, "battle");
  assert.equal(ship.snapshot().scene, "battle");
});

const PATH = [
  [1, 1],
  [2, 1],
  [3, 1],
] as const;

async function walkIntoBattle(seed = 7): Promise<{
  readonly io: ReturnType<typeof simIO>;
  readonly state: ReturnType<typeof stateAt>;
}> {
  const { repository } = await repositoryAndData();
  const state = stateAt(5, [1, 1]);
  const io = simIO(state, repository, { encounterEverySteps: 2, seed });
  const walked = parseWalkResult(
    await io.send("walkpath", { path: PATH.map((cell) => [...cell]) }),
  );
  assert.equal(walked.reason, "battle");
  return { io, state };
}

void test("the same seed and walk enter the same battle", async () => {
  const first = await walkIntoBattle(7);
  const second = await walkIntoBattle(7);

  const firstMenu = parseBattleMenu(await first.io.query("battlemenu"));
  const secondMenu = parseBattleMenu(await second.io.query("battlemenu"));
  assert.deepEqual(
    (firstMenu.enemies ?? []).map((enemy) => [enemy.id, enemy.book, enemy.name]),
    (secondMenu.enemies ?? []).map((enemy) => [enemy.id, enemy.book, enemy.name]),
  );
});

void test("a long walk stops on the cell where the encounter starts", async () => {
  const { repository } = await repositoryAndData();
  const state = stateAt(1, [1, 2], { layer: 0 });
  const io = simIO(state, repository, { encounterEverySteps: 4, seed: 7 });
  const path = [
    [1, 2],
    [2, 2],
    [3, 2],
    [4, 2],
    [5, 2],
    [6, 2],
    [7, 2],
    [6, 2],
    [5, 2],
    [4, 2],
    [3, 2],
  ];

  const walked = parseWalkResult(
    await io.send("walkpath", { path: path.map((cell) => [...cell]) }),
  );
  assert.equal(walked.ok, false);
  assert.equal(walked.reason, "battle");
  assert.equal(walked.steps, 4);
  assert.equal(walked.index, 4);
  assert.deepEqual(walked.pos?.cell, [5, 2]);
  assert.deepEqual(state.snapshot().position.cell, [5, 2]);
  assert.equal(state.snapshot().scene, "battle");
});

void test("walking short of the encounter interval keeps the party free", async () => {
  const { repository } = await repositoryAndData();
  const state = stateAt(5, [1, 1]);
  const io = simIO(state, repository, { encounterEverySteps: 3, seed: 7 });

  const walked = parseWalkResult(
    await io.send("walkpath", { path: [PATH[0], PATH[1]].map((cell) => [...cell]) }),
  );
  assert.equal(walked.ok, true);
  assert.equal(walked.reason, "arrived");
  assert.equal(state.snapshot().scene, "free");
});

void test("a map without its own table does not inherit its area's encounter rows", async () => {
  const { repository } = await repositoryAndData();
  // Map 2 is in area 20, which has area rows in the fixture; it has no monster_set_id table, so
  // walking must not roll them. This was the 11-23 task 62 over-levelling bug.
  const state = stateAt(2, [1, 1]);
  const io = simIO(state, repository, { encounterEverySteps: 1, seed: 7 });

  const walked = parseWalkResult(
    await io.send("walkpath", {
      path: [
        [1, 1],
        [2, 1],
      ].map((cell) => [...cell]),
    }),
  );
  assert.equal(walked.ok, true);
  assert.equal(walked.reason, "arrived");
  assert.equal(state.snapshot().scene, "free");
});

void test("a battle menu shows both sides and winning registers and rewards the party", async () => {
  const { io, state } = await walkIntoBattle();
  state.registerBestiary(500);
  const moneyBefore = state.snapshot().money;

  const menu = parseBattleMenu(await io.query("battlemenu"));
  assert.equal(menu.battle, true);
  assert.equal(menu.menuState, "CommandSelecting");
  assert.equal(menu.actor, "测试勇者");
  assert.ok(menu.players);
  assert.ok(menu.enemies);
  assert.equal(menu.players.length, 1);
  assert.equal(menu.players[0]?.name, "测试勇者");
  assert.ok(menu.enemies.length > 0);
  assert.equal(
    menu.boss,
    menu.enemies.some((enemy) => enemy.boss),
  );
  assert.equal(menu.commands[0]?.name, "攻击");

  const sample = parseSample(await io.query("sample"));
  assert.equal(sample.scene?.state, "Battle");
  assert.ok(sample.battle);
  assert.equal(sample.battle.active, true);
  assert.equal(sample.battle.enemies?.length, menu.enemies.length);
  assert.notEqual(sample.battle.groupId, null);

  const monsters = parseMonsters(await io.query("monsters"));
  const byNumber = new Map(monsters.map((monster) => [monster.number, monster]));
  let expectedExp = 0;
  let expectedGil = 0;
  for (const enemy of menu.enemies) {
    assert.notEqual(enemy.book, null);
    if (enemy.book === null) continue;
    const row = byNumber.get(enemy.book);
    assert.ok(row);
    expectedExp += row.exp ?? 0;
    expectedGil += row.gil ?? 0;
  }

  const won = parseBattle(await io.send("battle", {}));
  assert.equal(won.ok, true);
  assert.equal(won.error, null);
  assert.equal(state.snapshot().scene, "free");
  assert.equal(state.snapshot().money, moneyBefore + expectedGil);
  assert.equal(state.snapshot().party[0]?.experience, expectedExp);
  const bestiary = state.snapshot().bestiary;
  for (const enemy of menu.enemies) {
    if (enemy.book !== null) assert.ok(bestiary.includes(enemy.book));
  }

  const closed = parseBattleMenu(await io.query("battlemenu"));
  assert.equal(closed.battle, false);
  const after = parseSample(await io.query("sample"));
  assert.equal(after.battle, null);
  assert.ok(after.user);
  assert.equal(after.user.wins, 1);
  assert.equal(after.user.gil, moneyBefore + expectedGil);
});

void test("Enter in the battle keys also wins and returns to the field", async () => {
  const { io, state } = await walkIntoBattle();
  assert.equal(state.snapshot().scene, "battle");

  const keys = parseKeys(await io.send("keys", { keys: ["Enter"] }));
  assert.equal(keys.ok, true);
  assert.equal(state.snapshot().scene, "free");
});

void test("a monster without a reward is reported instead of inventing exp or gil", async () => {
  const { data } = await repositoryAndData();
  const repository = new GameRepository({
    ...data,
    indexes: { ...data.indexes, monsterRewards: new Map() },
  });
  const state = stateAt(5, [1, 1]);
  const io = simIO(state, repository, { encounterEverySteps: 2, seed: 7 });
  parseWalkResult(await io.send("walkpath", { path: PATH.map((cell) => [...cell]) }));

  const raw = await io.send("battle", {});
  assert.equal(parseBattle(raw).ok, true);
  assert.equal(raw.rewardUnknown, true);
  assert.match(String(raw.rewardError), /奖励未知/);
  assert.equal(state.snapshot().money, 100);
  assert.equal(state.snapshot().party[0]?.experience, 0);
});

void test("the battle op outside a battle reports a failure, not a fake victory", async () => {
  const { repository } = await repositoryAndData();
  const state = stateAt(5, [1, 1]);
  const io = simIO(state, repository);

  const result = parseBattle(await io.send("battle", {}));
  assert.equal(result.ok, false);
  assert.match(result.error ?? "", /不在战斗中/);
  assert.equal(state.snapshot().scene, "free");
  assert.equal(state.snapshot().money, 100);
});

void test("fleeing and a wiped party throw the unsupported message", async () => {
  const fleeing = await walkIntoBattle();
  await assert.rejects(fleeing.io.send("keys", { keys: ["Escape"] }), /假游戏还不支持逃跑/);

  const { repository } = await repositoryAndData();
  const state = stateAt(5, [1, 1]);
  state.updatePartyMember("测试勇者", { hp: 0 });
  const io = simIO(state, repository, { encounterEverySteps: 2, seed: 7 });
  parseWalkResult(await io.send("walkpath", { path: PATH.map((cell) => [...cell]) }));
  assert.equal(state.snapshot().scene, "battle");
  await assert.rejects(io.send("battle", {}), /假游戏还不支持全灭/);
});

void test("a world map draws its encounter target from map.csv's step band", async () => {
  const { data } = await repositoryAndData();
  const state = stateAt(1, [1, 2], { layer: 0 });
  const io = simIO(state, new GameRepository(withWorldSteps(withWorldTable(data), 10, 10)), {
    seed: 7,
  });
  const first = parseWalkResult(await io.send("walkpath", { path: [[2, 2]] }));
  assert.equal(first.reason, "arrived");
  const second = parseWalkResult(await io.send("walkpath", { path: [[3, 2]] }));
  assert.equal(second.reason, "battle");
});

void test("a world-map NonEncountArea pauses the counter instead of rolling", async () => {
  const { data } = await repositoryAndData();
  const state = stateAt(1, [1, 2], { layer: 0 });
  const io = simIO(
    state,
    new GameRepository(
      withWorldSteps(withWorldTable(data), 5, 5, [{ x1: 2, y1: 2, x2: 2, y2: 2 }]),
    ),
    { seed: 7 },
  );
  const stopped = parseWalkResult(await io.send("walkpath", { path: [[2, 2]] }));
  assert.equal(stopped.reason, "arrived");
  assert.equal(state.snapshot().scene, "free");
  const out = parseWalkResult(await io.send("walkpath", { path: [[3, 2]] }));
  assert.equal(out.reason, "battle");
});

void test("a ship row with encounter_flag 0 does not roll, but row 2 does", async () => {
  const { data } = await repositoryAndData();
  const quiet = stateAt(6, [0, 1], {
    layer: 0,
    vehicle: { kind: "ship", mapId: 6, cell: [0, 1], riding: true, transportationId: 12 },
  });
  const quietIo = simIO(quiet, new GameRepository(withWorldSteps(withWorldTable(data), 5, 5)), {
    seed: 7,
  });
  const sailed = parseWalkResult(
    await quietIo.send("walkpath", {
      path: [
        [1, 1],
        [2, 1],
      ],
    }),
  );
  assert.equal(sailed.reason, "arrived");
  assert.equal(quiet.snapshot().scene, "free");

  const loud = stateAt(6, [0, 1], {
    layer: 0,
    vehicle: { kind: "ship", mapId: 6, cell: [0, 1], riding: true, transportationId: 2 },
  });
  const loudIo = simIO(loud, new GameRepository(withWorldSteps(withWorldTable(data), 5, 5)), {
    seed: 7,
  });
  const fought = parseWalkResult(await loudIo.send("walkpath", { path: [[1, 1]] }));
  assert.equal(fought.reason, "battle");
});
