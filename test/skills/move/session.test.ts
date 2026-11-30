import assert from "node:assert/strict";
import test from "node:test";
import {
  clearBlockedSteps,
  createMoveSession,
  cutTouchesCell,
  layeredCuts,
  recordBlockedStep,
  recordObservedMove,
  revalidateBlockedSteps,
  worldCuts,
} from "../../../src/skills/move/index.ts";

void test("event and entrance refusals are timing evidence, never cuts", () => {
  const session = createMoveSession();

  assert.equal(
    recordBlockedStep(session, {
      mapId: 7,
      from: [1, 1],
      to: [1, 2],
      layer: 1,
      target: "event",
    }),
    false,
  );
  assert.equal(
    recordBlockedStep(session, {
      mapId: 7,
      from: [1, 1],
      to: [1, 2],
      layer: 1,
      target: "entrance",
    }),
    false,
  );
  assert.equal(session.cuts.length, 0);
});

void test("a cut is scoped by map, height and direction", () => {
  const session = createMoveSession();
  recordBlockedStep(session, { mapId: 54, from: [4, 4], to: [5, 4], layer: 1 });
  recordBlockedStep(session, { mapId: 55, from: [4, 4], to: [5, 4], layer: 1 });

  const layerOne = layeredCuts(session, 54);
  assert.equal(layerOne.get(1)?.has("4,4>5,4"), true);
  assert.equal(layerOne.has(0), false);
  assert.equal(layeredCuts(session, 55).get(1)?.has("4,4>5,4"), true);
  assert.equal(worldCuts(session, 54).size, 0);
  const cut = session.cuts[0];
  assert.ok(cut !== undefined);
  assert.equal(cutTouchesCell(cut, [5, 4]), true);
});

void test("a confirmed cut survives replanning while an unverified one can be revalidated", () => {
  const session = createMoveSession();
  recordBlockedStep(session, { mapId: 9, from: [0, 0], to: [1, 0], layer: 1 });
  recordBlockedStep(session, {
    mapId: 9,
    from: [0, 1],
    to: [1, 1],
    layer: 1,
    confidence: "unverified",
  });

  const removed = revalidateBlockedSteps(session, 9, (cut) => cut.from[1] === 0);

  assert.equal(removed.length, 1);
  assert.deepEqual(removed[0]?.from, [0, 1]);
  assert.deepEqual(
    session.cuts.map((cut) => cut.from),
    [[0, 0]],
  );
});

void test("observations deduplicate and clearing one map keeps another map's cuts", () => {
  const session = createMoveSession();
  recordObservedMove(session, 5, {
    from: [2, 2],
    to: [3, 2],
    how: "传送带",
    kind: "conveyor",
    layer: 1,
  });
  recordObservedMove(session, 5, {
    from: [2, 2],
    to: [3, 2],
    how: "传送带",
    kind: "conveyor",
    layer: 1,
  });
  recordBlockedStep(session, { mapId: 5, from: [0, 0], to: [1, 0], layer: 1 });
  recordBlockedStep(session, { mapId: 6, from: [0, 0], to: [1, 0], layer: 1 });

  assert.equal(session.observations.get(5)?.length, 1);
  clearBlockedSteps(session, 5);
  assert.deepEqual(
    session.cuts.map((cut) => cut.mapId),
    [6],
  );
  clearBlockedSteps(session);
  assert.equal(session.cuts.length, 0);
});
