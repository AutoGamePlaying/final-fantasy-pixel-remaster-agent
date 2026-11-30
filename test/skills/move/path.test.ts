import assert from "node:assert/strict";
import test from "node:test";
import {
  expandCorners,
  moveStepsToCells,
  routeCells,
  walkPathCells,
} from "../../../src/skills/move/index.ts";

void test("expandCorners fills a straight run and rejects a diagonal pair", () => {
  assert.deepEqual(
    expandCorners([
      [0, 0],
      [3, 0],
      [3, 4],
    ]),
    [
      [0, 0],
      [1, 0],
      [2, 0],
      [3, 0],
      [3, 1],
      [3, 2],
      [3, 3],
      [3, 4],
    ],
  );
  assert.equal(
    expandCorners([
      [0, 0],
      [1, 1],
    ]),
    null,
  );
});

void test("walkPathCells stops before a jump and moveStepsToCells keeps the order", () => {
  assert.deepEqual(
    walkPathCells([
      [0, 0],
      [1, 0],
      [2, 0],
      [4, 0],
      [5, 0],
    ]),
    [
      [0, 0],
      [1, 0],
      [2, 0],
    ],
  );
  assert.deepEqual(
    moveStepsToCells([
      { cell: [0, 0], layer: 1, kind: "walk" },
      { cell: [0, 1], layer: 1, kind: "walk" },
    ]),
    [
      [0, 0],
      [0, 1],
    ],
  );
});

void test("routeCells converts every bridge point relative to the first point", () => {
  const cells = routeCells({
    from: [10, 20],
    cells: [
      [100, 200],
      [116, 200],
      [132, 200],
      [132, 216],
    ],
    tries: { used: "theirs" },
  });

  assert.deepEqual(cells, [
    [10, 20],
    [11, 20],
    [12, 20],
    [12, 19],
  ]);
});
