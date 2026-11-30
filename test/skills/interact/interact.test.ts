import assert from "node:assert/strict";
import test from "node:test";
import { moveGameData } from "../../fixtures/skills/move/maps.ts";
import { FakeInteractIO } from "../../fixtures/skills/interact/fake-interact-io.ts";
import { interactAt } from "../../../src/skills/interact/index.ts";
import type { InteractionTarget } from "../../../src/skills/interact/index.ts";

const game = moveGameData();

function target(fields: Partial<InteractionTarget> = {}): InteractionTarget {
  return { kind: "chest", mapId: 100, cell: [2, 2], ...fields };
}

function openField(io: FakeInteractIO): void {
  io.layers = [
    {
      name: "GroundCollision",
      rows: ["00000", "00000", "00000", "00000", "00000"],
    },
  ];
}

void test("a clerk behind a counter is talked to from the relay's far side", async () => {
  const io = new FakeInteractIO();
  openField(io);
  io.cell = [0, 3];
  io.entities = [
    { id: 7, kind: "Npc", name: "测试店员", cell: [2, 1] },
    { id: 8, kind: "RelayInteraction", name: "测试柜台", cell: [2, 2] },
  ];
  io.onKeys = (keys, fake) => {
    if (!keys.includes("Enter")) return;
    fake.state = "Event";
    fake.dialog = true;
    fake.dialogLines = ["测试台词"];
  };

  const result = await interactAt(
    io,
    target({ kind: "npc", cell: [2, 1], entityId: 7, name: "测试店员" }),
    { data: game },
  );

  assert.equal(result.kind, "done");
  assert.deepEqual(io.keys()[0], ["Up:60"]);
  assert.deepEqual(io.keys()[1], ["Enter"]);
  assert.ok(result.effects.some((effect) => effect.kind === "dialog-pages"));
});

void test("an unreachable side falls back to another side before pressing", async () => {
  const io = new FakeInteractIO();
  openField(io);
  io.cell = [0, 2];
  io.entities = [{ id: 11, kind: "TresureBox", name: "测试宝箱", cell: [2, 2], flag: 12 }];
  io.flags.set(12, false);
  io.onWalk = (path) => {
    const last = path[path.length - 1];
    const x = last?.[0];
    const y = last?.[1];
    if (x === 1 && y === 2) {
      return { ok: false, reason: "blocked", index: 0, next: [1, 2] };
    }
    return undefined;
  };
  io.onKeys = (keys, fake) => {
    if (keys.includes("Enter")) fake.flags.set(12, true);
  };

  const result = await interactAt(io, target({ entityId: 11, flagId: 12 }), {
    data: game,
  });

  assert.equal(result.kind, "done");
  assert.ok(io.walkCalls().some((path) => path[path.length - 1]?.[0] === 1));
  assert.ok(io.walkCalls().some((path) => path[path.length - 1]?.[0] !== 1));
  assert.match(io.keys()[0]?.[0] ?? "", /^(?:Up|Down|Left|Right):60$/u);
  assert.equal(io.enterPresses(), 1);
});

void test("a chest flag change is the evidence that the chest opened on the first confirm", async () => {
  const io = new FakeInteractIO();
  openField(io);
  io.cell = [1, 2];
  io.entities = [
    {
      id: 11,
      kind: "TresureBox",
      name: "测试宝箱",
      cell: [2, 2],
      flag: 12,
      opened: false,
    },
  ];
  io.flags.set(12, false);
  io.onKeys = (keys, fake) => {
    if (keys.includes("Enter")) fake.flags.set(12, true);
  };

  const result = await interactAt(io, target({ entityId: 11, flagId: 12 }), {
    data: game,
  });

  assert.equal(result.kind, "done");
  assert.equal(result.attempts, 1);
  assert.equal(io.enterPresses(), 1);
  assert.ok(
    result.effects.some(
      (effect) => effect.kind === "chest-flag" && effect.flagId === 12 && effect.after === true,
    ),
  );
});

void test("a chest that needs a second confirm reports two attempts", async () => {
  const io = new FakeInteractIO();
  openField(io);
  io.cell = [1, 2];
  io.entities = [
    {
      id: 11,
      kind: "TresureBox",
      name: "测试宝箱",
      cell: [2, 2],
      flag: 12,
      opened: false,
    },
  ];
  io.flags.set(12, false);
  let presses = 0;
  io.onKeys = (keys, fake) => {
    if (!keys.includes("Enter")) return;
    presses += 1;
    if (presses === 2) fake.flags.set(12, true);
  };

  const result = await interactAt(io, target({ entityId: 11, flagId: 12 }), {
    data: game,
  });

  assert.equal(result.kind, "done");
  assert.equal(result.attempts, 2);
  assert.equal(io.enterPresses(), 2);
  assert.ok(result.effects.some((effect) => effect.kind === "chest-flag"));
});

void test("an action with no readable change is uncertain, not done", async () => {
  const io = new FakeInteractIO();
  openField(io);
  io.cell = [1, 2];
  io.entities = [
    { id: 21, kind: "Event", name: "测试机关", cell: [2, 2] },
    { id: 22, kind: "Npc", name: "附近的人", cell: [2, 3] },
  ];

  const result = await interactAt(
    io,
    target({ kind: "mechanism", cell: [2, 2], entityId: 21, name: "测试机关" }),
    { data: game },
  );

  assert.equal(result.kind, "uncertain");
  assert.equal(result.reason, "no-effect");
  assert.equal(result.attempts, 2);
  assert.ok(result.effects.length === 0);
  assert.ok(result.nearby.some((item) => item.name === "附近的人"));
});

void test("a chest whose flag is already open is already done without walking", async () => {
  const io = new FakeInteractIO();
  openField(io);
  io.cell = [1, 2];
  io.entities = [
    {
      id: 11,
      kind: "TresureBox",
      name: "测试宝箱",
      cell: [2, 2],
      flag: 12,
      opened: true,
    },
  ];
  io.flags.set(12, true);

  const result = await interactAt(io, target({ entityId: 11, flagId: 12 }), {
    data: game,
  });

  assert.equal(result.kind, "already-done");
  assert.deepEqual(io.walkCalls(), []);
  assert.deepEqual(io.keys(), []);
});

void test("a dialog choice after the confirm is handed to the caller, not answered here", async () => {
  const io = new FakeInteractIO();
  openField(io);
  io.cell = [1, 2];
  io.entities = [{ id: 31, kind: "Npc", name: "测试人物", cell: [2, 2] }];
  io.onKeys = (keys, fake) => {
    if (!keys.includes("Enter")) return;
    fake.state = "Event";
    fake.dialog = true;
    fake.dialogLines = ["测试问题"];
    fake.choiceOpen = true;
    fake.choiceOptions = ["甲", "乙"];
  };

  const result = await interactAt(io, target({ kind: "npc", cell: [2, 2], entityId: 31 }), {
    data: game,
  });

  assert.equal(result.kind, "handoff");
  assert.equal(result.reason, "choice");
  assert.deepEqual(result.effects.find((effect) => effect.kind === "choice")?.options, [
    "甲",
    "乙",
  ]);
  assert.ok(!io.flatKeys().includes("Up"));
  assert.ok(!io.flatKeys().includes("Down"));
});

void test("a battle after investigating is handed to the caller and not fought here", async () => {
  const io = new FakeInteractIO();
  openField(io);
  io.cell = [1, 2];
  io.entities = [{ id: 21, kind: "Event", name: "测试机关", cell: [2, 2] }];
  io.onKeys = (keys, fake) => {
    if (!keys.includes("Enter")) return;
    fake.state = "Battle";
    fake.battle = true;
    fake.battleBoss = true;
    fake.battleEnemies = ["测试首领"];
  };

  const result = await interactAt(io, target({ kind: "mechanism", cell: [2, 2], entityId: 21 }), {
    data: game,
  });

  assert.equal(result.kind, "handoff");
  assert.equal(result.reason, "battle");
  assert.ok(!io.calls.some((call) => call.op === "battle"));
});

void test("a missing data entity is a failure before pressing confirm", async () => {
  const io = new FakeInteractIO();
  openField(io);
  io.cell = [1, 2];

  const result = await interactAt(io, target({ kind: "chest", entityId: 404, flagId: 12 }), {
    data: game,
  });

  assert.equal(result.kind, "failed");
  assert.equal(result.reason, "target-missing");
  assert.deepEqual(io.keys(), []);
});

void test("an unreadable collision is a read failure, not an unreachable object", async () => {
  const io = new FakeInteractIO();
  io.cell = [1, 2];
  io.layers = [];

  const result = await interactAt(io, target({ entityId: 11, flagId: 12 }), {
    data: game,
  });

  assert.equal(result.kind, "failed");
  assert.equal(result.reason, "read-failed");
});

void test("an accept_action_direction of 1 stands above the object and faces down", async () => {
  const io = new FakeInteractIO();
  openField(io);
  io.cell = [0, 0];
  io.entities = [{ id: 41, kind: "Event", name: "方向限制机关", cell: [2, 2] }];
  io.onKeys = (keys, fake) => {
    if (!keys.includes("Enter")) return;
    fake.state = "Event";
    fake.dialog = true;
    fake.dialogLines = ["测试台词"];
  };

  const result = await interactAt(
    io,
    target({
      kind: "mechanism",
      cell: [2, 2],
      entityId: 41,
      name: "方向限制机关",
      acceptActionDirection: 1,
    }),
    { data: game },
  );

  assert.equal(result.kind, "done");
  assert.deepEqual(io.walkCalls()[0]?.at(-1), [2, 1]);
  assert.deepEqual(io.keys()[0], ["Down:60"]);
});

void test("an allowed side with no stand cell fails and names the direction", async () => {
  const io = new FakeInteractIO();
  openField(io);
  io.cell = [0, 0];

  const result = await interactAt(
    io,
    target({
      kind: "chest",
      cell: [2, 0],
      entityId: 41,
      acceptActionDirection: 1,
    }),
    { data: game },
  );

  assert.equal(result.kind, "failed");
  assert.equal(result.reason, "unreachable");
  assert.match(result.detail, /上/u);
  assert.deepEqual(io.walkCalls(), []);
  assert.equal(io.enterPresses(), 0);
});

void test("an NPC listed on the allowed side does not hide that stand cell", async () => {
  const io = new FakeInteractIO();
  openField(io);
  io.cell = [0, 0];
  io.entities = [
    { id: 50, kind: "Npc", name: "舵手", cell: [2, 1] },
    { id: 41, kind: "Event", name: "方向限制机关", cell: [2, 2] },
  ];
  io.onKeys = (keys, fake) => {
    if (!keys.includes("Enter")) return;
    fake.state = "Event";
    fake.dialog = true;
    fake.dialogLines = ["测试台词"];
  };

  const result = await interactAt(
    io,
    target({
      kind: "mechanism",
      cell: [2, 2],
      entityId: 41,
      acceptActionDirection: 1,
    }),
    { data: game },
  );

  assert.equal(result.kind, "done");
  assert.deepEqual(io.walkCalls()[0]?.at(-1), [2, 1]);
  assert.deepEqual(io.keys()[0], ["Down:60"]);
});

void test("a solid DefaultEntity with accept_action_direction 1 is detoured around to stand above it", async () => {
  const io = new FakeInteractIO();
  io.mapId = 111;
  io.cell = [2, 3];
  const rows = ["11111", "10001", "10101", "10001", "11111"];
  io.layers = [{ name: "GroundCollision", rows }];
  io.entities = [{ id: 61, kind: "DefaultEntity", name: "方向限制实心机关", cell: [2, 2] }];
  io.onWalk = (path) => {
    for (let index = 1; index < path.length; index += 1) {
      const next = path[index];
      if (next === undefined) continue;
      if (rows[next[1]]?.[next[0]] !== "0") {
        const before = path[index - 1] ?? io.cell;
        io.cell = [before[0], before[1]];
        return { ok: false, reason: "blocked", index: index - 1, next };
      }
      io.cell = [next[0], next[1]];
    }
    return { ok: true, reason: "arrived", index: path.length - 1 };
  };
  io.onKeys = (keys, fake) => {
    if (keys.includes("Enter") && fake.cell[0] === 2 && fake.cell[1] === 1 && fake.dir === "Down") {
      fake.state = "Event";
      fake.dialog = true;
      fake.dialogLines = ["机关已触发"];
    }
  };

  const result = await interactAt(
    io,
    target({
      kind: "event",
      mapId: 111,
      cell: [2, 2],
      entityId: 61,
      name: "方向限制实心机关",
    }),
    { data: game },
  );

  assert.equal(result.kind, "done", result.detail);
  assert.equal(io.walkCalls().length, 1);
  assert.deepEqual(io.walkCalls()[0]?.at(-1), [2, 1]);
  assert.ok(io.walkCalls()[0]?.every(([x, y]) => !(x === 2 && y === 2)));
  assert.deepEqual(io.keys()[0], ["Down:60"]);
  assert.deepEqual(io.keys()[1], ["Enter"]);
});

void test("an unreachable interact target preserves walk-failed traces from stand approaches", async () => {
  const io = new FakeInteractIO();
  io.mapId = 111;
  io.cell = [2, 3];
  const rows = ["11111", "11011", "11111", "11011", "11111"];
  io.layers = [{ name: "GroundCollision", rows }];
  io.entities = [{ id: 61, kind: "DefaultEntity", name: "方向限制实心机关", cell: [2, 2] }];

  const result = await interactAt(
    io,
    target({
      kind: "event",
      mapId: 111,
      cell: [2, 2],
      entityId: 61,
      name: "方向限制实心机关",
    }),
    { data: game },
  );

  assert.equal(result.kind, "failed");
  assert.equal(result.reason, "unreachable");
  assert.ok((result.walkFailures?.length ?? 0) >= 1);
  assert.deepEqual(result.walkFailures?.[0]?.goal, [2, 1]);
});
