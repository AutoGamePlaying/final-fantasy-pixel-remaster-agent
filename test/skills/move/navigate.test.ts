import assert from "node:assert/strict";
import test from "node:test";
import { moveGameData } from "../../fixtures/skills/move/maps.ts";
import { FakeWalkIO } from "../../fixtures/skills/move/fake-walk-io.ts";
import {
  createMoveSession,
  navigate,
  type WalkFailedEvent,
} from "../../../src/skills/move/index.ts";

const game = moveGameData();

function setCellAtLastPath(io: FakeWalkIO, path: readonly (readonly [number, number])[]): void {
  const last = path[path.length - 1];
  if (last !== undefined) io.cell = [last[0], last[1]];
}

void test("a blocked step is cut once and the next plan walks around it", async () => {
  const io = new FakeWalkIO();
  io.layers = [{ name: "GroundCollision", rows: ["000", "000"] }];
  let walks = 0;
  io.onWalk = (path) => {
    walks += 1;
    if (walks === 1) return { ok: false, reason: "blocked", index: 0, next: [1, 0] };
    setCellAtLastPath(io, path);
    return { ok: true, reason: "arrived", index: path.length - 1 };
  };

  const result = await navigate(io, [2, 0], { data: game });

  assert.equal(result.kind, "arrived");
  assert.equal(io.walkCalls().length, 2);
  const second = io.walkCalls()[1]?.path ?? [];
  assert.ok(second.some((cell) => cell[0] === 0 && cell[1] === 1));
  assert.ok(!second.some((cell) => cell[0] === 1 && cell[1] === 0));
});

void test("a belt carry is kept in the move session and walking resumes from its landing", async () => {
  const io = new FakeWalkIO();
  io.layers = [{ name: "GroundCollision", rows: ["0000", "1110", "0000"] }];
  io.entities = [
    { active: true, kind: "Event", name: "测试流される床", cell: [1, 0], myLayer: 10 },
  ];
  let walks = 0;
  io.onWalk = (path) => {
    walks += 1;
    if (walks === 1) {
      io.cell = [1, 2];
      return { ok: false, reason: "off_path", index: 1 };
    }
    setCellAtLastPath(io, path);
    return { ok: true, reason: "arrived", index: path.length - 1 };
  };

  const result = await navigate(io, [3, 0], { data: game });

  assert.equal(result.kind, "arrived");
  assert.equal(io.walkCalls().length, 2);
  const carried = result.events.find((event) => event.kind === "carried");
  assert.deepEqual(carried?.kind === "carried" ? [carried.from, carried.to] : null, [
    [1, 0],
    [1, 2],
  ]);
});

void test("an encounter's Event frame is waited out, then the walk continues", async () => {
  const io = new FakeWalkIO();
  io.layers = [{ name: "GroundCollision", rows: ["0000"] }];
  let walks = 0;
  let reads = 0;
  io.onWalk = (path) => {
    walks += 1;
    if (walks === 1) {
      io.state = "Event";
      return { ok: false, reason: "state:Event", index: 1 };
    }
    setCellAtLastPath(io, path);
    return { ok: true, reason: "arrived", index: path.length - 1 };
  };
  io.onPos = () => {
    if (io.state === "Event") {
      reads += 1;
      if (reads >= 2) io.state = "Player";
    }
  };

  const result = await navigate(io, [3, 0], { data: game });

  assert.equal(result.kind, "arrived");
  assert.equal(io.walkCalls().length, 2);
  assert.deepEqual(io.keys(), []);
});

void test("a story choice stops the move and is not answered by this layer", async () => {
  const io = new FakeWalkIO();
  io.layers = [{ name: "GroundCollision", rows: ["0000"] }];
  io.onWalk = () => {
    io.state = "Message";
    io.dialog = true;
    io.choiceOpen = true;
    io.choiceOptions = ["选项甲", "选项乙"];
    return { ok: false, reason: "dialog", index: 0 };
  };

  const result = await navigate(io, [3, 0], { data: game });

  assert.equal(result.kind, "interrupted");
  assert.equal(result.stop, "choice");
  assert.deepEqual(result.choice?.options, ["选项甲", "选项乙"]);
  assert.deepEqual(io.keys(), []);
});

void test("a dialog opened on the goal cell is the expected arrival, not a story interruption", async () => {
  const io = new FakeWalkIO();
  io.layers = [{ name: "GroundCollision", rows: ["0000"] }];
  let stories = 0;
  io.onWalk = () => {
    io.cell = [3, 0];
    io.state = "Event";
    io.dialog = true;
    return { ok: false, reason: "state:Event", index: 3 };
  };

  const result = await navigate(io, [3, 0], {
    data: game,
    story: () => {
      stories += 1;
      io.state = "Player";
      io.dialog = false;
      return Promise.resolve({
        pages: 1,
        notes: [],
        stop: "free" as const,
        scene: { kind: "free" as const, state: "Player", map: 100, cell: [3, 0] },
      });
    },
  });

  assert.equal(result.kind, "arrived");
  assert.equal(stories, 1);
  assert.deepEqual(result.triggerCell, [3, 0]);
  assert.equal(result.tally.storyStops, 0, "the destination's own dialog is not an interruption");
});

void test("a jump on the planned path is used, then the landing is replanned", async () => {
  const io = new FakeWalkIO();
  io.mapId = 104;
  io.layers = [{ name: "GroundCollision", rows: ["010"] }];
  io.onKeys = (keys) => {
    if (keys.includes("Enter")) io.cell = [2, 0];
  };

  const result = await navigate(io, [2, 0], { data: game });

  assert.equal(result.kind, "arrived");
  assert.ok(result.events.some((event) => event.kind === "jumped"));
  assert.deepEqual(io.keys()[0], ["Right:60", "Enter"]);
});

void test("a counter that does not open leaves the goal blocked, not magically reached", async () => {
  const io = new FakeWalkIO();
  io.layers = [{ name: "GroundCollision", rows: ["010", "010", "010"] }];
  io.entities = [{ active: true, kind: "Collider", name: "カウンター開閉", cell: [1, 0] }];

  const result = await navigate(io, [2, 0], { data: game });

  assert.equal(result.kind, "blocked");
  assert.deepEqual(io.keys()[0], ["Right:60", "Enter"]);
});

void test("a story already playing wins over an unreachable plan", async () => {
  const io = new FakeWalkIO();
  io.layers = [{ name: "GroundCollision", rows: ["010", "111", "111"] }];
  io.state = "Event";
  io.dialog = true;
  io.choiceOpen = true;
  io.choiceOptions = ["选项甲", "选项乙"];

  const result = await navigate(io, [2, 0], { data: game });

  assert.equal(result.kind, "interrupted");
  assert.equal(result.stop, "choice");
  assert.equal(io.walkCalls().length, 0);
});

void test("a real map change ends this move as map-changed, not as a wrong arrival", async () => {
  const io = new FakeWalkIO();
  io.layers = [{ name: "GroundCollision", rows: ["0000"] }];
  io.onWalk = () => {
    io.mapId = 102;
    io.cell = [4, 4];
    return { ok: false, reason: "map_changed", index: 0 };
  };

  const result = await navigate(io, [3, 0], { data: game });

  assert.equal(result.kind, "map-changed");
  assert.equal(result.mapId, 102);
  assert.equal(result.fromMapId, 100);
});

void test("a closed counter is pressed, then the route behind it is planned again", async () => {
  const io = new FakeWalkIO();
  io.layers = [{ name: "GroundCollision", rows: ["010", "010", "010"] }];
  io.entities = [{ active: true, kind: "Collider", name: "カウンター開閉", cell: [1, 0] }];
  io.onKeys = (keys) => {
    if (keys.includes("Enter")) {
      io.layers = [{ name: "GroundCollision", rows: ["000", "010", "010"] }];
    }
  };

  const result = await navigate(io, [2, 0], { data: game });

  assert.equal(result.kind, "arrived");
  assert.deepEqual(io.keys()[0], ["Right:60", "Enter"]);
  assert.equal(io.walkCalls().length, 1);
});

void test("the plan budget stops a walk that keeps stopping short of the goal", async () => {
  const io = new FakeWalkIO();
  io.layers = [{ name: "GroundCollision", rows: ["0000"] }];
  io.onWalk = () => ({ ok: true, reason: "arrived", index: 0 });

  const result = await navigate(io, [3, 0], {
    data: game,
    budget: { maxPlans: 1 },
  });

  assert.equal(result.kind, "budget-exhausted");
  assert.equal(result.budget, "plans");
  assert.equal(io.walkCalls().length, 1);
});

void test("a battle met on the way is fought with the caller's hook, then the walk continues", async () => {
  const io = new FakeWalkIO();
  io.layers = [{ name: "GroundCollision", rows: ["0000"] }];
  let walks = 0;
  let fights = 0;
  io.onWalk = (path) => {
    walks += 1;
    if (walks === 1) {
      io.state = "Battle";
      io.battle = true;
      return { ok: false, reason: "battle", index: 0 };
    }
    setCellAtLastPath(io, path);
    return { ok: true, reason: "arrived", index: path.length - 1 };
  };

  const result = await navigate(io, [3, 0], {
    data: game,
    fight: () => {
      fights += 1;
      io.state = "Player";
      io.battle = false;
      return Promise.resolve({ ok: true, detail: "测试战斗结束" });
    },
  });

  assert.equal(fights, 1);
  assert.equal(result.kind, "arrived");
  assert.ok(result.events.some((event) => event.kind === "battle"));
});

void test("a battle on a step event's cell is resumed as that event, not as a random encounter", async () => {
  const io = new FakeWalkIO();
  io.layers = [{ name: "GroundCollision", rows: ["0000"] }];
  let walks = 0;
  let fights = 0;
  io.onWalk = (path) => {
    walks += 1;
    if (walks === 1) {
      io.state = "Battle";
      io.battle = true;
      return { ok: false, reason: "battle", index: 1 };
    }
    setCellAtLastPath(io, path);
    return { ok: true, reason: "arrived", index: path.length - 1 };
  };

  const result = await navigate(io, [3, 0], {
    data: game,
    stepEventCells: [[1, 0]],
    fight: () => {
      fights += 1;
      io.state = "Player";
      io.battle = false;
      io.cell = [2, 0];
      return Promise.resolve({ ok: true, detail: "测试剧情战结束" });
    },
  });

  assert.equal(fights, 1);
  assert.equal(result.kind, "arrived");
  assert.ok(result.events.some((event) => event.kind === "story"));
});

void test("a walled-off goal is blocked, not unknown", async () => {
  const io = new FakeWalkIO();
  io.layers = [{ name: "GroundCollision", rows: ["010", "111", "111"] }];

  const result = await navigate(io, [2, 0], { data: game });

  assert.equal(result.kind, "blocked");
  assert.equal(result.reason, "no-path");
});

void test("unreadable collision is unknown, never a claim that the goal is disconnected", async () => {
  const io = new FakeWalkIO();
  io.layers = [];

  const result = await navigate(io, [2, 0], { data: game });

  assert.equal(result.kind, "unknown");
  assert.equal(result.reason.kind, "collision-unreadable");
});

void test("an NPC blocking once is waited for, then the same route goes through", async () => {
  const io = new FakeWalkIO();
  io.layers = [{ name: "GroundCollision", rows: ["000", "000"] }];
  io.entities = [{ active: true, kind: "Npc", name: "测试路人", cell: [1, 0] }];
  let walks = 0;
  io.onWalk = (path) => {
    walks += 1;
    if (walks === 1) return { ok: false, reason: "blocked", index: 0, next: [1, 0] };
    setCellAtLastPath(io, path);
    return { ok: true, reason: "arrived", index: path.length - 1 };
  };
  io.onPos = () => {
    if (io.now() >= 2_500) io.entities = [];
  };

  const result = await navigate(io, [2, 0], { data: game });

  assert.equal(result.kind, "arrived");
  assert.equal(io.walkCalls().length, 2);
  const waits = result.events.filter((event) => event.kind === "npc-wait");
  assert.equal(waits.length, 1);
  assert.equal(waits[0]?.detail, "等 NPC 走开(第 1/3 次)");
  assert.ok(io.now() >= 2_500);
});

void test("an NPC that never moves is cut as a temporary block after three waits", async () => {
  const io = new FakeWalkIO();
  io.layers = [{ name: "GroundCollision", rows: ["0000", "0000"] }];
  io.entities = [{ active: true, kind: "Npc", name: "测试守卫", cell: [1, 0] }];
  const session = createMoveSession();
  let walks = 0;
  io.onWalk = (path) => {
    walks += 1;
    if (walks <= 4) return { ok: false, reason: "blocked", index: 0, next: [1, 0] };
    setCellAtLastPath(io, path);
    return { ok: true, reason: "arrived", index: path.length - 1 };
  };

  const result = await navigate(io, [3, 0], { data: game, session });

  assert.equal(result.kind, "arrived");
  const waits = result.events.filter((event) => event.kind === "npc-wait");
  assert.equal(waits.length, 3);
  assert.deepEqual(
    waits.map((event) => event.detail),
    ["等 NPC 走开(第 1/3 次)", "等 NPC 走开(第 2/3 次)", "等 NPC 走开(第 3/3 次)"],
  );
  assert.equal(session.cuts.length, 1);
  assert.deepEqual(
    session.cuts[0] === undefined ? null : [session.cuts[0].from, session.cuts[0].to],
    [
      [0, 0],
      [1, 0],
    ],
  );
  assert.equal(io.walkCalls().length, 5);
  assert.ok(io.walkCalls()[4]?.path.some((cell) => cell[1] === 1));
});

void test("each new stationary NPC edge allows another detour until a route is found", async () => {
  const io = new FakeWalkIO();
  io.cell = [0, 1];
  io.layers = [{ name: "GroundCollision", rows: ["0000", "0000", "0000", "0000"] }];
  io.entities = [
    { active: true, kind: "Npc", name: "测试守卫甲", cell: [1, 1] },
    { active: true, kind: "Npc", name: "测试守卫乙", cell: [2, 1] },
    { active: true, kind: "Npc", name: "测试守卫丙", cell: [1, 2] },
  ];
  io.onWalk = (path) => {
    const blocked = path.findIndex(
      (cell, index) =>
        index > 0 &&
        io.entities.some((entity) => {
          const occupied = entity.cell as readonly number[] | undefined;
          return occupied?.[0] === cell[0] && occupied[1] === cell[1];
        }),
    );
    const next = blocked < 0 ? undefined : path[blocked];
    if (next !== undefined) {
      const previous = path[blocked - 1];
      if (previous !== undefined) io.cell = [previous[0], previous[1]];
      return { ok: false, reason: "blocked", index: blocked - 1, next };
    }
    setCellAtLastPath(io, path);
    return { ok: true, reason: "arrived", index: path.length - 1 };
  };
  const session = createMoveSession();

  const result = await navigate(io, [3, 1], { data: game, session });

  assert.equal(result.kind, "arrived");
  assert.equal(
    session.cuts.length,
    2,
    JSON.stringify({ paths: io.walkCalls().map((call) => call.path), cuts: session.cuts }),
  );
  assert.ok(
    io
      .walkCalls()
      .at(-1)
      ?.path.some((cell) => cell[1] === 2),
  );
});

void test("a treasure box in the way blocks immediately without an NPC wait", async () => {
  const io = new FakeWalkIO();
  io.layers = [{ name: "GroundCollision", rows: ["0000", "0000"] }];
  io.entities = [{ active: true, kind: "TresureBox", name: "测试宝箱", cell: [1, 0] }];
  let walks = 0;
  io.onWalk = (path) => {
    walks += 1;
    if (walks === 1) return { ok: false, reason: "blocked", index: 0, next: [1, 0] };
    setCellAtLastPath(io, path);
    return { ok: true, reason: "arrived", index: path.length - 1 };
  };

  const result = await navigate(io, [3, 0], { data: game });

  assert.equal(result.kind, "arrived");
  assert.equal(
    result.events.some((event) => event.kind === "npc-wait"),
    false,
  );
  assert.equal(io.walkCalls().length, 2);
  assert.ok(io.now() < 2_500);
});

void test("detouring around an obstacle directly in front of the goal tracks path steps rather than straight-line distance", async () => {
  const io = new FakeWalkIO();
  io.cell = [2, 3];
  io.layers = [
    {
      name: "GroundCollision",
      rows: ["11111", "10001", "10101", "10001", "11111"],
    },
  ];
  // Advance only one cell per walkpath so every replan checks progress along the detour,
  // including cells whose Manhattan distance to (2,1) is larger than the start's 2.
  io.onWalk = (path) => {
    const step = path[1];
    if (step !== undefined) io.cell = [step[0], step[1]];
    if (io.cell[0] === 2 && io.cell[1] === 1) {
      return { ok: true, reason: "arrived", index: path.length - 1 };
    }
    return { ok: true, reason: "arrived", index: 1 };
  };

  const result = await navigate(io, [2, 1], { data: game, budget: { stallLimit: 2 } });

  assert.equal(result.kind, "arrived", result.detail);
  assert.deepEqual(result.cell, [2, 1]);
  assert.equal(io.walkCalls().length, 4);
  assert.ok(io.walkCalls().every((call) => !call.path.some(([x, y]) => x === 2 && y === 2)));
});

void test("discovering an unmapped barrier resets best path distance so a longer detour does not stall", async () => {
  const io = new FakeWalkIO();
  io.cell = [3, 2];
  // Collision claims (3,1) is open (2-step path), while the real detour through (0,1) is 8 steps.
  io.layers = [
    {
      name: "GroundCollision",
      rows: ["0000000", "0110111", "0000000"],
    },
  ];
  io.onWalk = (path) => {
    const next = path[1];
    if (next?.[0] === 3 && next[1] === 1) {
      return { ok: false, reason: "blocked", index: 0, next };
    }
    if (next !== undefined) io.cell = [next[0], next[1]];
    if (io.cell[0] === 3 && io.cell[1] === 0) {
      return { ok: true, reason: "arrived", index: path.length - 1 };
    }
    return { ok: true, reason: "arrived", index: 1 };
  };

  const result = await navigate(io, [3, 0], {
    data: game,
    budget: { maxPlans: 12, stallLimit: 2 },
  });

  assert.equal(result.kind, "arrived", result.detail);
  assert.deepEqual(result.cell, [3, 0]);
  assert.equal(io.walkCalls().length, 9);
});

void test("an unexpectedly blocking event cell is cut after eventTryCount refusals and detoured around", async () => {
  const io = new FakeWalkIO();
  io.cell = [2, 3];
  io.layers = [
    {
      name: "GroundCollision",
      rows: ["11111", "10001", "10001", "10001", "11111"],
    },
  ];
  io.entities = [{ active: true, kind: "Event", id: 99, name: "意外挡路事件", cell: [2, 2] }];
  io.onWalk = (path) => {
    const hit = path.findIndex(([x, y], index) => index > 0 && x === 2 && y === 2);
    if (hit > 0) {
      const before = path[hit - 1];
      if (before !== undefined) io.cell = [before[0], before[1]];
      return { ok: false, reason: "blocked", index: hit - 1, next: [2, 2] };
    }
    setCellAtLastPath(io, path);
    return { ok: true, reason: "arrived", index: path.length - 1 };
  };

  const result = await navigate(io, [2, 1], {
    data: game,
    budget: { eventTryCount: 2, eventTryWaitMs: 0 },
  });

  assert.equal(result.kind, "arrived", result.detail);
  assert.deepEqual(result.cell, [2, 1]);
  assert.equal(io.walkCalls().length, 5);
  assert.ok(
    io
      .walkCalls()
      .at(-1)
      ?.path.every(([x, y]) => !(x === 2 && y === 2)),
  );
});

void test("a failed walk records one walk-failed event with the last planned route and every walkpath reply", async () => {
  const io = new FakeWalkIO();
  io.cell = [0, 0];
  io.layers = [{ name: "GroundCollision", rows: ["0000"] }];
  let calls = 0;
  io.onWalk = () => {
    calls += 1;
    io.cell = calls === 1 ? [1, 0] : [1, 0];
    return { ok: true, reason: "arrived", index: 1 };
  };
  const hooked: WalkFailedEvent[] = [];

  const result = await navigate(io, [3, 0], {
    data: game,
    budget: { maxPlans: 2 },
    onWalkFailed: (event) => hooked.push(event),
  });

  assert.equal(result.kind, "budget-exhausted");
  const failedEvents = result.events.filter((event) => event.kind === "walk-failed");
  assert.equal(failedEvents.length, 1);
  const trace = failedEvents[0];
  assert.ok(trace !== undefined);
  assert.deepEqual(trace.lastRoute, [
    [1, 0],
    [2, 0],
    [3, 0],
  ]);
  assert.equal(trace.attempts.length, 2);
  const [first, second] = trace.attempts;
  assert.ok(first !== undefined && second !== undefined);
  assert.deepEqual(first.target, [3, 0]);
  assert.deepEqual(first.replyCell, [1, 0]);
  assert.deepEqual(second.target, [3, 0]);
  assert.deepEqual(second.replyCell, [1, 0]);
  assert.equal(hooked.length, 1);
  assert.match(result.detail, /最后规划路线:/u);
  assert.match(result.detail, /walkpath\(2次\)/u);
});
