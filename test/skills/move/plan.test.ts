import assert from "node:assert/strict";
import test from "node:test";
import { FakePilot } from "../../fixtures/io/fake-pilot.ts";
import {
  cellsReply,
  collisionReply,
  EMPTY_GROUND,
  entitiesReply,
  NO_ENTITIES,
  posReply,
} from "../../fixtures/skills/move/replies.ts";
import { moveGameData } from "../../fixtures/skills/move/maps.ts";
import { canReach, gameRoute, planCell, type MoveResult } from "../../../src/skills/move/index.ts";

const game = moveGameData();

function indoorPilot(
  mapId: number,
  player: readonly [number, number],
  rows: readonly string[],
  entities: readonly Readonly<Record<string, unknown>>[] = [],
  cells = EMPTY_GROUND,
): FakePilot {
  return new FakePilot()
    .on("pos", posReply(mapId, player))
    .on("cells", cells)
    .on("collision", collisionReply(player, [{ name: "GroundCollision", rows }]))
    .on("entities", entitiesReply(entities));
}

function planned(result: MoveResult): Extract<MoveResult, { kind: "planned" }> {
  if (result.kind !== "planned") assert.fail(`期望 planned，实际 ${result.kind}`);
  return result;
}

function unreachable(result: MoveResult): Extract<MoveResult, { kind: "unreachable" }> {
  if (result.kind !== "unreachable") assert.fail(`期望 unreachable，实际 ${result.kind}`);
  return result;
}

function unknown(result: MoveResult): Extract<MoveResult, { kind: "unknown" }> {
  if (result.kind !== "unknown") assert.fail(`期望 unknown，实际 ${result.kind}`);
  return result;
}

void test("planCell walks around a wall and ends on the goal", async () => {
  const rows = ["00000", "01110", "00000"];
  const pilot = indoorPilot(100, [0, 1], rows);

  const result = planned(await planCell(pilot, [4, 1], { data: game }));

  assert.equal(result.complete, true);
  assert.deepEqual(result.cells[0], [0, 1]);
  assert.deepEqual(result.cells.at(-1), [4, 1]);
  assert.ok(!result.cells.some(([x, y]) => x === 1 && y === 1));
  assert.ok(result.path.every((step) => step.kind === "walk"));
});

void test("a layered route changes height only at an explicit ToLayer cell", async () => {
  const bottom = ["0001", "0000"];
  const ground = ["0000", "0000"];
  const pilot = new FakePilot()
    .on("pos", posReply(101, [0, 0]))
    .on("cells", EMPTY_GROUND)
    .on(
      "collision",
      collisionReply(
        [0, 0],
        [
          { name: "BottomCollision", rows: bottom },
          { name: "GroundCollision", rows: ground },
        ],
        0,
      ),
    )
    .on("entities", NO_ENTITIES);

  const result = planned(await planCell(pilot, [3, 0], { data: game }));

  assert.deepEqual(
    result.path.map((step) => [step.cell, step.layer, step.kind]),
    [
      [[0, 0], 0, "walk"],
      [[1, 0], 0, "walk"],
      [[2, 0], 1, "layer"],
      [[3, 0], 1, "walk"],
    ],
  );
});

void test("a half-wall closes its own side but the party can walk around it", async () => {
  const rows = ["050", "000"];
  const pilot = indoorPilot(102, [0, 0], rows);

  const result = planned(await planCell(pilot, [1, 0], { data: game }));

  assert.deepEqual(result.cells[1], [0, 1]);
  assert.deepEqual(result.cells.at(-1), [1, 0]);
});

void test("a hidden passage is used only when ordinary floor cannot reach the goal", async () => {
  const rows = ["101", "101", "101"];
  const pilot = indoorPilot(103, [0, 1], rows);

  const result = planned(await planCell(pilot, [2, 1], { data: game }));

  assert.ok(result.cells.some(([x, y]) => x === 1 && y === 1));
  assert.deepEqual(result.passages, [[1, 1]]);
});

void test("a jump stone crosses a gap the walk search cannot", async () => {
  const rows = ["010"];
  const pilot = indoorPilot(104, [0, 0], rows);

  const result = planned(await planCell(pilot, [2, 0], { data: game }));

  assert.deepEqual(result.cells, [
    [0, 0],
    [2, 0],
  ]);
  assert.deepEqual(
    result.path.map((step) => step.kind),
    ["walk", "jump"],
  );
  assert.equal(result.jumps.length, 1);
});

void test("a static damage cell is used only when no safe route exists", async () => {
  const rows = ["111", "101", "111"];
  const pilot = indoorPilot(109, [0, 1], rows);

  const result = planned(await planCell(pilot, [2, 1], { data: game }));

  assert.deepEqual(result.dangers, [[1, 1]]);
  assert.deepEqual(result.cells, [
    [0, 1],
    [1, 1],
    [2, 1],
  ]);
});

void test("a walled-off indoor goal is unreachable, not unknown", async () => {
  const rows = ["00000", "01110", "01010", "01110", "00000"];
  const pilot = indoorPilot(105, [0, 0], rows);

  const result = unreachable(await planCell(pilot, [2, 2], { data: game }));

  assert.equal(result.reason.kind, "no-path");
  assert.notDeepEqual(result.reason.closest, [2, 2]);
  assert.equal(await canReach(pilot, [2, 2], { data: game }), false);
});

void test("a goal outside the collision grid is unknown, not unreachable", async () => {
  const rows = ["000", "000", "000"];
  const pilot = indoorPilot(106, [0, 0], rows);

  const result = unknown(await planCell(pilot, [9, 9], { data: game }));

  assert.equal(result.reason.kind, "incomplete-terrain");
  assert.equal(await canReach(pilot, [9, 9], { data: game }), "unknown");
});

void test("unreadable collision makes both planCell and canReach unknown", async () => {
  const pilot = new FakePilot()
    .on("pos", posReply(107, [0, 0]))
    .on("cells", EMPTY_GROUND)
    .on("collision", { ok: false, error: "碰撞层没读到" });

  const result = unknown(await planCell(pilot, [1, 1], { data: game }));

  assert.equal(result.reason.kind, "collision-unreadable");
  assert.equal(await canReach(pilot, [1, 1], { data: game }), "unknown");
});

void test("a map missing from static data is unknown, not a live-data-only plan", async () => {
  const pilot = new FakePilot()
    .on("pos", posReply(999, [0, 0]))
    .on("cells", EMPTY_GROUND)
    .on("collision", collisionReply([0, 0], [{ name: "GroundCollision", rows: ["000"] }]));

  const result = unknown(await planCell(pilot, [1, 0], { data: game }));

  assert.equal(result.reason.kind, "static-map-missing");
  assert.equal(await canReach(pilot, [1, 0], { data: game }), "unknown");
});

void test("world planning reads another window and reaches a goal beyond the first", async () => {
  const window = [
    [0, 0, 0, 0, 0],
    [0, 0, 0, 0, 0],
    [0, 0, 0, 0, 0],
    [0, 0, 0, 0, 0],
    [0, 0, 0, 0, 0],
  ];
  const pilot = new FakePilot()
    .on("pos", posReply(1, [0, 0]))
    .when("cells", (fields) => fields.at !== undefined, cellsReply([0, 0], [0, -2], window, [2, 0]))
    .on("cells", cellsReply([0, 0], [-2, -2], window, [0, 0]))
    .on("entities", NO_ENTITIES);

  const result = planned(
    await planCell(pilot, [4, 0], {
      data: game,
      mode: "walk",
      worldRadius: 2,
      maxWorldWindows: 4,
    }),
  );

  assert.equal(result.complete, true);
  assert.equal(result.windowsRead, 2);
  assert.deepEqual(result.cells.at(-1), [4, 0]);
});

void test("a world goal beyond the window limit is partial and canReach says unknown", async () => {
  const window = [
    [0, 0, 0, 0, 0],
    [0, 0, 0, 0, 0],
    [0, 0, 0, 0, 0],
    [0, 0, 0, 0, 0],
    [0, 0, 0, 0, 0],
  ];
  const pilot = new FakePilot()
    .on("pos", posReply(1, [0, 0]))
    .on("cells", cellsReply([0, 0], [-2, -2], window, [0, 0]))
    .on("entities", NO_ENTITIES);

  const result = planned(
    await planCell(pilot, [4, 0], {
      data: game,
      worldRadius: 2,
      maxWorldWindows: 1,
    }),
  );

  assert.equal(result.complete, false);
  assert.equal(result.windowsRead, 1);
  assert.equal(
    await canReach(pilot, [4, 0], {
      data: game,
      worldRadius: 2,
      maxWorldWindows: 1,
    }),
    "unknown",
  );
});

void test("an unreadable world goal cell is unknown, not unreachable", async () => {
  const pilot = new FakePilot()
    .on("pos", posReply(1, [0, 0]))
    .on("cells", cellsReply([0, 0], [0, 0], [[3, 3, null, 3, 3]]))
    .on("entities", NO_ENTITIES);

  const result = unknown(
    await planCell(pilot, [2, 0], {
      data: game,
      worldRadius: 2,
      maxWorldWindows: 1,
    }),
  );

  assert.equal(result.reason.kind, "incomplete-terrain");
  assert.equal(
    await canReach(pilot, [2, 0], {
      data: game,
      worldRadius: 2,
      maxWorldWindows: 1,
    }),
    "unknown",
  );
});

void test("a hypothetical landing can be checked without moving the party", async () => {
  const rows = ["000", "000", "000"];
  const pilot = indoorPilot(108, [0, 0], rows);

  const result = planned(
    await planCell(pilot, [0, 0], { data: game, start: { cell: [2, 2], layer: 1 } }),
  );

  assert.deepEqual(result.cells[0], [2, 2]);
  assert.deepEqual(result.cells.at(-1), [0, 0]);
  assert.equal(
    await canReach(pilot, [0, 0], { data: game, start: { cell: [2, 2], layer: 1 } }),
    true,
  );
  assert.equal(
    await canReach(pilot, [0, 0], { data: game, start: { cell: [9, 9], layer: 1 } }),
    "unknown",
  );
});

void test("gameRoute trusts only the game's collision-aware search, never its straight fallback", async () => {
  const pilot = new FakePilot().on("route", [
    {
      ok: true,
      route: {
        from: [0, 0],
        cells: [
          [0, 0],
          [16, 0],
          [32, 0],
        ],
        tries: { used: "theirs" },
      },
    },
    {
      ok: true,
      route: {
        from: [0, 0],
        cells: [
          [0, 0],
          [16, 0],
          [32, 0],
        ],
        tries: { used: "simple" },
      },
    },
  ]);

  assert.deepEqual(await gameRoute(pilot, [2, 0]), [
    [0, 0],
    [1, 0],
    [2, 0],
  ]);
  assert.deepEqual(await gameRoute(pilot, [2, 0]), []);
});
