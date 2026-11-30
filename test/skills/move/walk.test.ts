import assert from "node:assert/strict";
import test from "node:test";
import { createMoveSession } from "../../../src/skills/move/index.ts";
import { walkPath } from "../../../src/skills/move/index.ts";
import type { MoveStep } from "../../../src/skills/move/index.ts";
import { FakeWalkIO } from "../../fixtures/skills/move/fake-walk-io.ts";

function steps(
  cells: readonly (readonly [number, number])[],
  kind: MoveStep["kind"] = "walk",
): MoveStep[] {
  return cells.map((cell) => ({ cell, layer: 1, kind }));
}

function straight(count: number): [number, number][] {
  return Array.from({ length: count }, (_, x) => [x, 0] as [number, number]);
}

void test("walkPath sends the whole adjacent route and reports the bridge arrival", async () => {
  const io = new FakeWalkIO();
  const session = createMoveSession();

  const outcome = await walkPath(io, steps(straight(4)), {
    session,
    from: { mapId: 100, cell: [0, 0] },
    goal: [3, 0],
  });

  assert.equal(outcome.kind, "arrived");
  assert.deepEqual(outcome.cell, [3, 0]);
  assert.deepEqual(io.walkCalls()[0]?.path, straight(4));
  assert.deepEqual(io.walkCalls()[0]?.fields.goal, [3, 0]);
});

void test("walkPath reports the blocked edge and its height from the plan", async () => {
  const io = new FakeWalkIO();
  io.onWalk = () => ({ ok: false, reason: "blocked", index: 0, next: [1, 0] });

  const outcome = await walkPath(io, steps(straight(3)), {
    from: { mapId: 100, cell: [0, 0] },
    goal: [2, 0],
  });

  assert.equal(outcome.kind, "blocked");
  assert.deepEqual(outcome.cell, [0, 0]);
  assert.deepEqual(outcome.next, [1, 0]);
  assert.equal(outcome.layer, 1);
});

void test("an Event frame that turns back into Player is a short event, not a story stop", async () => {
  const io = new FakeWalkIO();
  let reads = 0;
  io.onWalk = () => {
    io.state = "Event";
    return { ok: false, reason: "state:Event", index: 1 };
  };
  io.onPos = () => {
    if (io.state === "Event") {
      reads += 1;
      if (reads >= 2) io.state = "Player";
    }
  };

  const outcome = await walkPath(io, steps(straight(3)), {
    from: { mapId: 100, cell: [0, 0] },
    goal: [2, 0],
  });

  assert.equal(outcome.kind, "stopped");
  assert.equal(outcome.reason, "short-event");
});

void test("an Event frame that becomes a battle is handed back for the battle step", async () => {
  const io = new FakeWalkIO();
  let reads = 0;
  io.onWalk = () => {
    io.state = "Event";
    return { ok: false, reason: "state:Event", index: 1 };
  };
  io.onPos = () => {
    if (io.state === "Event") {
      reads += 1;
      if (reads >= 2) {
        io.state = "Battle";
        io.battle = true;
      }
    }
  };

  const outcome = await walkPath(io, steps(straight(3)), {
    from: { mapId: 100, cell: [0, 0] },
    goal: [2, 0],
  });

  assert.equal(outcome.kind, "battle");
});

void test("an unfinished story stays interrupted instead of walking away from it", async () => {
  const io = new FakeWalkIO();
  io.onWalk = () => {
    io.state = "Message";
    io.dialog = true;
    return { ok: false, reason: "dialog", index: 1 };
  };

  const outcome = await walkPath(io, steps(straight(3)), {
    from: { mapId: 100, cell: [0, 0] },
    goal: [2, 0],
  });

  assert.equal(outcome.kind, "interrupted");
  assert.equal(outcome.reason, "dialog");
});

void test("a story on the goal cell keeps the trigger cell after the map changes", async () => {
  const io = new FakeWalkIO();
  io.onWalk = () => {
    io.mapId = 102;
    io.cell = [4, 4];
    io.state = "Event";
    io.dialog = true;
    return { ok: false, reason: "state:Event", index: 2 };
  };

  const outcome = await walkPath(io, steps(straight(3)), {
    from: { mapId: 100, cell: [0, 0] },
    goal: [2, 0],
  });

  assert.equal(outcome.kind, "interrupted");
  assert.equal(outcome.mapId, 102);
  assert.deepEqual(outcome.cell, [4, 4]);
  assert.deepEqual(outcome.triggerCell, [2, 0]);
});

void test("a real map change is waited out and reported with the cell before it", async () => {
  const io = new FakeWalkIO();
  io.onWalk = () => {
    io.mapId = 102;
    io.cell = [4, 4];
    return { ok: false, reason: "map_changed", index: 1 };
  };

  const outcome = await walkPath(io, steps(straight(3)), {
    from: { mapId: 100, cell: [0, 0] },
    goal: [2, 0],
  });

  assert.equal(outcome.kind, "map-changed");
  assert.equal(outcome.mapId, 102);
  assert.deepEqual(outcome.cell, [4, 4]);
  assert.deepEqual(outcome.from, [1, 0]);
});

void test("a belt that lands off the path is reported as a carry from its own cell", async () => {
  const io = new FakeWalkIO();
  io.onWalk = () => {
    io.cell = [4, 0];
    return { ok: false, reason: "off_path", index: 1 };
  };
  const route: MoveStep[] = [
    { cell: [0, 0], layer: 1, kind: "walk" },
    { cell: [1, 0], layer: 1, kind: "conveyor" },
    { cell: [2, 0], layer: 1, kind: "walk" },
  ];

  const outcome = await walkPath(io, route, {
    from: { mapId: 100, cell: [0, 0] },
    goal: [2, 0],
  });

  assert.equal(outcome.kind, "carried");
  assert.deepEqual(outcome.from, [1, 0]);
  assert.deepEqual(outcome.to, [4, 0]);
  assert.equal(outcome.how, "conveyor");
});

void test("a carry that starts on the requested goal still counts as the arrival", async () => {
  const io = new FakeWalkIO();
  io.onWalk = () => {
    io.cell = [4, 0];
    return { ok: false, reason: "off_path", index: 1 };
  };
  const route: MoveStep[] = [
    { cell: [0, 0], layer: 1, kind: "walk" },
    { cell: [1, 0], layer: 1, kind: "conveyor" },
  ];

  const outcome = await walkPath(io, route, {
    from: { mapId: 100, cell: [0, 0] },
    goal: [1, 0],
  });

  assert.equal(outcome.kind, "arrived");
  assert.equal(outcome.goalReached, true);
  assert.deepEqual(outcome.cell, [4, 0]);
});

void test("a planner danger cell is watched the same way as a typed conveyor step", async () => {
  const io = new FakeWalkIO();
  io.onWalk = () => {
    io.cell = [4, 0];
    return { ok: false, reason: "off_path", index: 1 };
  };

  const outcome = await walkPath(io, steps(straight(3)), {
    from: { mapId: 100, cell: [0, 0] },
    goal: [2, 0],
    dangers: [[1, 0]],
  });

  assert.equal(outcome.kind, "carried");
  assert.deepEqual(outcome.from, [1, 0]);
});

void test("an unreadable walking reply becomes unknown, not a silent success", async () => {
  const io = new FakeWalkIO();
  io.onWalk = () => ({ ok: false, reason: null, error: "奇怪回复" });

  const outcome = await walkPath(io, steps(straight(3)), {
    from: { mapId: 100, cell: [0, 0] },
    goal: [2, 0],
  });

  assert.equal(outcome.kind, "unknown");
  assert.equal(outcome.reason.kind, "walkpath-unreadable");
});
