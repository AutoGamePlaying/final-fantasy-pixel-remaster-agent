import assert from "node:assert/strict";
import test from "node:test";
import { jumpOnPath, rideAt, takeJump } from "../../../src/skills/move/index.ts";
import type { MapJump } from "../../../src/data/index.ts";
import { FakeWalkIO } from "../../fixtures/skills/move/fake-walk-io.ts";

function jump(fields: Partial<MapJump> = {}): MapJump {
  return {
    cell: [2, 0],
    kind: "touch",
    facing: "Right",
    land: [3, 1],
    script: "test-jump",
    ...fields,
  };
}

void test("jumpOnPath recognizes a step jump from its stand and trigger cells", () => {
  const stone = jump({ kind: "step", land: [3, 0] });
  for (const from of [
    [1, 0],
    [2, 0],
  ] as const) {
    const found = jumpOnPath(
      [
        { cell: from, layer: 0, kind: "walk" },
        { cell: [3, 0], layer: 0, kind: "jump" },
      ],
      [stone],
    );
    assert.ok(found);
    assert.equal(found.index, 0);
    assert.equal(found.jump, stone);
  }
});

void test("a touch jump turns, confirms, and waits for the exported landing", async () => {
  const io = new FakeWalkIO();
  io.cell = [1, 0];
  io.onKeys = (keys) => {
    if (keys.includes("Enter")) io.cell = [3, 1];
  };

  const outcome = await takeJump(io, jump());

  assert.equal(outcome.kind, "landed");
  assert.deepEqual(outcome.cell, [3, 1]);
  assert.deepEqual(io.keys()[0], ["Right:60", "Enter"]);
});

void test("a step stone needs no key and still waits for the script's landing", async () => {
  const io = new FakeWalkIO();
  io.cell = [1, 0];
  let reads = 0;
  io.onPos = () => {
    reads += 1;
    if (reads >= 3) io.cell = [3, 0];
  };

  const outcome = await takeJump(io, jump({ cell: [1, 0], kind: "step", land: [3, 0] }));

  assert.equal(outcome.kind, "landed");
  assert.deepEqual(io.keys(), []);
  assert.deepEqual(outcome.cell, [3, 0]);
});

void test("a jump used from the wrong cell fails without pressing anything", async () => {
  const io = new FakeWalkIO();
  io.cell = [0, 0];

  const outcome = await takeJump(io, jump());

  assert.equal(outcome.kind, "failed");
  assert.equal(outcome.reason, "not-at-stand");
  assert.deepEqual(io.keys(), []);
});

void test("a jump that stops on another cell reports the wrong landing", async () => {
  const io = new FakeWalkIO();
  io.cell = [1, 0];
  io.onKeys = () => {
    io.cell = [2, 1];
  };

  const outcome = await takeJump(io, jump(), { timeoutMs: 300, pollMs: 50 });

  assert.equal(outcome.kind, "failed");
  assert.equal(outcome.reason, "wrong-landing");
  assert.deepEqual(outcome.cell, [2, 1]);
});

void test("rideAt presses confirm on the lift cell and waits for the real map change", async () => {
  const io = new FakeWalkIO();
  io.cell = [0, 0];
  io.onKeys = (keys) => {
    if (keys.includes("Enter")) {
      io.mapId = 101;
      io.cell = [5, 5];
    }
  };

  const outcome = await rideAt(io, [0, 0], "Up");

  assert.equal(outcome.kind, "rode");
  assert.equal(outcome.mapId, 101);
  assert.deepEqual(outcome.cell, [5, 5]);
  assert.deepEqual(io.keys()[0], ["Up:60", "Enter"]);
});

void test("rideAt refuses to press from another cell", async () => {
  const io = new FakeWalkIO();
  io.cell = [1, 1];

  const outcome = await rideAt(io, [0, 0], "Up");

  assert.equal(outcome.kind, "failed");
  assert.deepEqual(io.keys(), []);
});
