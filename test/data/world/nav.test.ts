import assert from "node:assert/strict";
import test from "node:test";
import {
  cellKey,
  corners,
  edgeKey,
  entityLayer,
  findPath,
  floorRule,
  halfWallBlocks,
  hasTerrain,
  indoorGrid,
  layeredGrid,
  layeredPath,
  layeredRoute,
  layeredRouteAvoiding,
  layeredView,
  passable,
  pathToward,
  renderCells,
  terrainRule,
  type Cell,
  type CellGrid,
  type CellValue,
} from "../../../src/data/index.ts";

void test("ship, walking and flying terrain rules produce distinct shortest paths", () => {
  const cells: CellGrid = {
    origin: [0, 0],
    center: [0, 1],
    attr: [
      [19, 19, 19, 19],
      [16, 16, 16, 3],
      [19, 19, 19, 19],
    ],
  };
  assert.deepEqual(findPath(cells, [3, 1], true), [
    [0, 1],
    [1, 1],
    [2, 1],
    [3, 1],
  ]);
  assert.equal(findPath(cells, [3, 1], false), null);
  const fly = terrainRule(false, true);
  const values: CellValue[] = [16, 19, 27, 4, null];
  assert.deepEqual(
    values.map((value) => fly(value)),
    [true, false, false, true, false],
  );
  assert.equal(passable(16, true), true);
  assert.equal(passable(16, false), false);
  assert.deepEqual(
    corners([
      [0, 0],
      [1, 0],
      [2, 0],
      [2, 1],
    ]),
    [
      [2, 0],
      [2, 1],
    ],
  );
});

void test("pathToward returns the nearest reachable cell and honors one directed cut", () => {
  const cells: CellGrid = { origin: [0, 0], center: [0, 0], attr: [[0, 0, 0, 19, 3]] };
  assert.deepEqual(pathToward(cells, [4, 0], floorRule), [
    [0, 0],
    [1, 0],
    [2, 0],
  ]);
  const open: CellGrid = {
    origin: [0, 0],
    center: [0, 0],
    attr: [
      [0, 0, 0],
      [0, 0, 0],
    ],
  };
  const cut = new Set([edgeKey([1, 0], [2, 0])]);
  assert.deepEqual(pathToward(open, [2, 0], floorRule, cut), [
    [0, 0],
    [1, 0],
    [1, 1],
    [2, 1],
    [2, 0],
  ]);
  assert.equal(cellKey(-2, 4), "-2,4");
  assert.equal(hasTerrain(open), false);
});

void test("indoor merging marks stairs and stairs forbid sideways entry", () => {
  const collision = {
    playerCell: [0, 2],
    layers: [
      { name: "BottomCollision", rows: ["111", "111", "000"] },
      { name: "GroundCollision", rows: ["110", "113", "111"] },
    ],
  };
  const grid = indoorGrid(collision, []);
  assert.ok(grid);
  assert.deepEqual(grid.attr, [
    [1, 1, 0],
    [1, 1, 0],
    [0, 0, 0],
  ]);
  assert.deepEqual([...(grid.stairs ?? [])], ["2,1"]);
  const stairGrid: CellGrid = {
    origin: [0, 0],
    center: [0, 1],
    attr: [
      [0, 0, 0],
      [0, 0, 0],
      [0, 0, 0],
    ],
    stairs: new Set(["1,1"]),
  };
  assert.equal(
    pathToward(stairGrid, [2, 1], floorRule).some((cell) => cellKey(...cell) === "1,1"),
    false,
  );
  assert.deepEqual(pathToward({ ...stairGrid, center: [1, 2] }, [1, 0], floorRule), [
    [1, 2],
    [1, 1],
    [1, 0],
  ]);
});

void test("layered routes change height only at stairs or an explicit ToLayer target", () => {
  const grid = layeredGrid(
    {
      playerCell: [0, 2],
      searchLayer: 0,
      layers: [
        { name: "BottomCollision", rows: ["111", "111", "000"] },
        { name: "GroundCollision", rows: ["000", "013", "111"] },
      ],
    },
    [],
  );
  assert.ok(grid);
  assert.equal(grid.z, 0);
  assert.deepEqual(layeredPath(grid, [0, 0]), [
    [0, 2],
    [1, 2],
    [2, 2],
    [2, 1],
    [2, 0],
    [1, 0],
    [0, 0],
  ]);
  const changed = layeredGrid(
    {
      playerCell: [0, 0],
      searchLayer: 1,
      layers: [
        { name: "GroundCollision", rows: ["00"] },
        { name: "UpperCollision", rows: ["11"] },
      ],
    },
    [],
    [{ cell: [1, 0], to: 2 }],
  );
  assert.ok(changed);
  assert.deepEqual(layeredRoute(changed, [1, 0]).at(-1), [1, 0, 2]);
  assert.equal(entityLayer(11), 2);
  assert.equal(entityLayer(8), null);
});

void test("all four half-wall codes block only their own directed side", () => {
  const path = (rows: string[], start: Cell, goal: Cell) => {
    const grid = layeredGrid(
      { playerCell: start, searchLayer: 0, layers: [{ name: "GroundCollision", rows }] },
      [],
    );
    assert.ok(grid);
    return layeredPath(grid, goal);
  };
  assert.deepEqual(path(["00300"], [0, 0], [4, 0]).at(-1), [2, 0]);
  assert.deepEqual(path(["00300"], [4, 0], [0, 0]).at(-1), [3, 0]);
  assert.deepEqual(path(["00500"], [0, 0], [4, 0]).at(-1), [1, 0]);
  assert.deepEqual(path(["00500"], [4, 0], [0, 0]).at(-1), [2, 0]);
  assert.deepEqual(path(["101", "141", "101"], [1, 0], [1, 2]).at(-1), [1, 1]);
  assert.deepEqual(path(["101", "141", "101"], [1, 2], [1, 0]).at(-1), [1, 2]);
  assert.deepEqual(path(["101", "121", "101"], [1, 2], [1, 0]).at(-1), [1, 1]);
  assert.deepEqual(path(["101", "121", "101"], [1, 0], [1, 2]).at(-1), [1, 0]);
  assert.equal(halfWallBlocks("0", "0", 1, 0), false);
});

void test("forced moves, danger and hidden passages are directed and used only when needed", () => {
  const collision = {
    searchLayer: 1,
    playerCell: [0, 0],
    layers: [{ name: "GroundCollision", rows: ["000", "111", "000"] }],
  };
  const moved = layeredGrid(
    collision,
    [],
    [],
    [{ from: [0, 0], to: [0, 2], how: "测试传送", kind: "conveyor" }],
  );
  assert.ok(moved);
  assert.deepEqual(layeredRoute(moved, [0, 2]), [
    [0, 0, 1],
    [0, 2, 1],
  ]);
  const split = layeredGrid(
    {
      searchLayer: 1,
      playerCell: [0, 0],
      layers: [{ name: "GroundCollision", rows: ["000", "111", "000"] }],
    },
    [],
    [],
    [],
    [{ cell: [1, 1], layer: 1 }],
  );
  assert.ok(split);
  const risky = layeredRouteAvoiding(split, [2, 0]);
  assert.deepEqual(risky.path.at(-1), [2, 0, 1]);
  const passage = layeredGrid(
    {
      searchLayer: 1,
      playerCell: [0, 0],
      passages: [{ cell: [1, 1], layer: 1 }],
      layers: [{ name: "GroundCollision", rows: ["000", "111", "000"] }],
    },
    [],
  );
  assert.ok(passage);
  const through = layeredRouteAvoiding(passage, [2, 2]);
  assert.deepEqual(through.path.at(-1), [2, 2, 1]);
  assert.deepEqual(through.passage, [[1, 1, 1]]);
});

void test("cell and layered views label positions, half-walls and transitions", () => {
  assert.deepEqual(
    renderCells({
      origin: [4, 2],
      center: [5, 3],
      attr: [
        [0, 1],
        [7, null],
      ],
    }).split("\n"),
    ["     4 5", "   2 0 1", "   3 7 @"],
  );
  const grid = layeredGrid(
    { playerCell: [1, 0], searchLayer: 0, layers: [{ name: "GroundCollision", rows: ["12345"] }] },
    [],
    [{ cell: [0, 0], to: 1 }],
  );
  assert.ok(grid);
  assert.deepEqual(layeredView(grid), { center: [1, 0], rows: ["=^>v<"] });
});
