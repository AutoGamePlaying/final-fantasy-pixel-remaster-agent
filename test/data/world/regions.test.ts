import assert from "node:assert/strict";
import test from "node:test";
import {
  buildMapRegion,
  buildWorldZones,
  collisionSnapshotFromMap,
  dangerCellsFromMap,
  findExitLanding,
  jumpMoves,
  jumpsFromObserved,
  parseGameMapFile,
  passageCellsFromMap,
  worldPoint,
  worldZoneAt,
  type GameMapFile,
  type MapExit,
} from "../../../src/data/index.ts";

function makeMap(id: number, fields: Record<string, unknown> = {}): GameMapFile {
  const parsed = parseGameMapFile({
    id,
    name: `TestMap_${id}`,
    title: null,
    packageName: `Test_${id}`,
    assetName: `test_${id}`,
    titleKey: null,
    areaId: null,
    saveAvailable: null,
    width: null,
    height: null,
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
    collision: [],
    damage: [],
    hiddenPassages: [],
    toLayers: [],
    unresolved: [],
    ...fields,
  });
  assert.ok(parsed);
  return parsed;
}

function exit(cell: readonly [number, number], toMap: number, toPoint: number | null = 1): MapExit {
  return { cell, name: "测试出口", toMap, toPoint, kind: "goto" };
}

void test("an exported map opens marked hidden passages and derives their floor and damage cells", () => {
  const map = makeMap(10, {
    collision: [{ name: "GroundCollision", width: 3, height: 3, rows: ["000", "111", "000"] }],
    hiddenPassages: [{ name: "GroundHiddenPassage", width: 3, height: 3, cells: [[1, 1, 1]] }],
    damage: [{ name: "GroundDamage", width: 3, height: 3, cells: [[2, 2, 4]] }],
  });
  const snapshot = collisionSnapshotFromMap(map);
  assert.ok(snapshot);
  assert.equal(snapshot.searchLayer, 1);
  assert.deepEqual(snapshot.layers[0]?.rows, ["000", "101", "000"]);
  assert.deepEqual(passageCellsFromMap(map), [{ cell: [1, 1], layer: 1 }]);
  assert.deepEqual(dangerCellsFromMap(map), [{ cell: [2, 2], layer: 1 }]);
});

void test("a damage cell separates safe regions but risky reachability still crosses it", () => {
  const region = buildMapRegion(
    makeMap(11, {
      collision: [
        { name: "GroundCollision", width: 5, height: 3, rows: ["00000", "11111", "00000"] },
      ],
      damage: [{ name: "GroundDamage", width: 5, height: 3, cells: [[2, 2, 2]] }],
    }),
  );
  assert.ok(region);
  const from = region.blocksAt([0, 2], 1);
  assert.deepEqual(region.reachable(from, [4, 2], 1), { ok: true, risky: true });
  assert.deepEqual(region.reachable(from, [0, 0], 1), { ok: false, risky: false });
});

void test("a hidden passage joins safe reachability only with an explicit passage marker", () => {
  const region = buildMapRegion(
    makeMap(12, {
      collision: [{ name: "GroundCollision", width: 3, height: 3, rows: ["000", "111", "000"] }],
      hiddenPassages: [{ name: "GroundHiddenPassage", width: 3, height: 3, cells: [[1, 1, 1]] }],
    }),
  );
  assert.ok(region);
  assert.deepEqual(region.reachable(region.blocksAt([0, 0], 1), [2, 2], 1), {
    ok: true,
    risky: false,
    passage: true,
  });
});

void test("directed exported jumps connect regions one way and expose stand and trigger edges", () => {
  const map = makeMap(13, {
    collision: [
      { name: "GroundCollision", width: 5, height: 3, rows: ["00000", "11111", "00000"] },
    ],
    jumps: [{ cell: [2, 1], kind: "touch", facing: "Up", land: [2, 0], script: "sc_test_jump" }],
  });
  const region = buildMapRegion(map);
  assert.ok(region);
  const south = region.blocksAt([2, 2], 1);
  assert.equal(region.reachable(south, [2, 0], 1).ok, true);
  assert.equal(region.reachable(region.blocksAt([2, 0], 1), [2, 2], 1).ok, false);
  assert.deepEqual(jumpMoves(map.jumps), [
    { from: [2, 2], to: [2, 0], how: "调查后跳", kind: "jump" },
  ]);
});

void test("observed jumps use a standable neighbour and trusted blocked steps split regions", () => {
  const jumps = jumpsFromObserved(
    [{ from: [2, 2], to: [5, 2], how: "调查后跳" }],
    (cell) => cell[0] === 1 || cell[0] === 5,
  );
  assert.deepEqual(jumps, [
    { cell: [2, 2], kind: "touch", facing: "Right", land: [5, 2], script: "atlas-link" },
  ]);
  const region = buildMapRegion(
    makeMap(14, {
      collision: [{ name: "GroundCollision", width: 3, height: 1, rows: ["000"] }],
    }),
    { moves: [{ from: [1, 0], to: [2, 0], how: "走不过去", count: 3, layer: 1 }] },
  );
  assert.ok(region);
  assert.equal(region.reachable(region.blocksAt([0, 0], 1), [2, 0], 1).ok, false);
});

void test("world zones split walking at walls and join ship components at adjacent transfer cells", () => {
  const world = {
    width: 5,
    height: 2,
    terrain: ["3,3,16,3,3", "3,3,16,3,3"],
    modes: { walk: ["11011", "11011"], ship: ["11111", "11111"] },
    points: [{ point: 4, cell: [3, 1] as const, name: "测试点" }],
  };
  const walking = buildWorldZones(world, ["walk"]);
  assert.ok(walking);
  assert.notEqual(worldZoneAt(walking, [0, 0]), worldZoneAt(walking, [4, 0]));
  const combined = buildWorldZones(world, ["walk", "ship"]);
  assert.ok(combined);
  assert.equal(worldZoneAt(combined, [0, 0]), worldZoneAt(combined, [4, 0]));
  assert.equal(worldZoneAt(combined, [-1, 0]), null);
  assert.deepEqual(worldPoint(world, 4), [3, 1]);
  assert.equal(buildWorldZones(world, ["airship"]), null);
});

void test("exit landings prefer explicit points, then a unique reverse exit", () => {
  const source = makeMap(20, { exits: [exit([4, 4], 21, 2)] });
  const target = makeMap(21, {
    collision: [
      {
        name: "GroundCollision",
        width: 8,
        height: 8,
        rows: Array.from({ length: 8 }, () => "00000000"),
      },
    ],
    points: [{ cell: [2, 3], id: 2, layer: 1, direction: 4 }],
  });
  assert.deepEqual(
    findExitLanding(
      new Map([
        [20, source],
        [21, target],
      ]),
      20,
      source.exits[0] ?? exit([0, 0], 21),
    ),
    { cell: [2, 3], layer: 1, source: "point" },
  );
  const reverse = makeMap(22, {
    exits: [exit([6, 5], 20, 2)],
    points: [{ cell: [0, 0], id: 9 }],
  });
  assert.deepEqual(
    findExitLanding(
      new Map([
        [20, source],
        [22, reverse],
      ]),
      20,
      exit([4, 4], 22, 2),
    ),
    { cell: [6, 5], layer: null, source: "rule" },
  );
  assert.equal(findExitLanding(new Map([[20, source]]), 20, exit([4, 4], 99, null)), null);
});

void test("a map with several world exits lands on the point the exit names", () => {
  const source = makeMap(31, {
    worldExits: [
      { to: 1, point: 7 },
      { to: 1, point: 8 },
    ],
  });
  const world = makeMap(1, {
    collision: [{ name: "GroundCollision", width: 4, height: 2, rows: ["0000", "0000"] }],
    world: {
      width: 4,
      height: 2,
      terrain: ["3,3,3,3", "3,3,3,3"],
      modes: { walk: ["1111", "1111"] },
      points: [
        { point: 7, cell: [0, 0], name: "测试点甲" },
        { point: 8, cell: [3, 1], name: "测试点乙" },
      ],
    },
  });
  const maps = new Map([
    [31, source],
    [1, world],
  ]);
  assert.deepEqual(findExitLanding(maps, 31, exit([0, 0], 1, 8)), {
    cell: [3, 1],
    layer: 1,
    source: "point",
  });
  assert.deepEqual(findExitLanding(maps, 31, exit([0, 0], 1, 7)), {
    cell: [0, 0],
    layer: 1,
    source: "point",
  });
});

void test("world exits use the source script point before the exit point", () => {
  const source = makeMap(30, { worldExits: [{ to: 1, point: 8 }] });
  const world = makeMap(1, {
    collision: [{ name: "GroundCollision", width: 4, height: 2, rows: ["0000", "0000"] }],
    world: {
      width: 4,
      height: 2,
      terrain: ["3,3,3,3", "3,3,3,3"],
      modes: { walk: ["1111", "1111"] },
      points: [
        { point: 7, cell: [0, 0], name: "测试点甲" },
        { point: 8, cell: [3, 1], name: "测试点乙" },
      ],
    },
  });
  assert.deepEqual(
    findExitLanding(
      new Map([
        [30, source],
        [1, world],
      ]),
      30,
      exit([0, 0], 1, 7),
    ),
    { cell: [3, 1], layer: 1, source: "point" },
  );
});
