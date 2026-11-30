import assert from "node:assert/strict";
import test from "node:test";
import {
  detourToCell,
  ensureEntryTransport,
  travelToCell,
  travelToMap,
} from "../../../src/skills/travel/index.ts";
import { createMoveSession } from "../../../src/skills/move/index.ts";
import { travelGameData } from "../../fixtures/skills/travel/maps.ts";
import {
  addRoute,
  chocobo,
  ship,
  travelPilot,
  type RouteStep,
} from "../../fixtures/skills/travel/fake-world.ts";
import { interactWorld } from "../../fixtures/skills/travel/interact-world.ts";
import { scriptEdge, storyFlagCondition } from "../../fixtures/skills/travel/script-edges.ts";

const game = travelGameData();

void test("travelToMap leaves a split map and comes back through a landing in the goal block", async () => {
  const routes = new Map<string, RouteStep>();
  addRoute(routes, 10, [0, 0], 11, [0, 0]);
  addRoute(routes, 11, [0, 0], 10, [4, 0]);
  const script = travelPilot(
    { map: 10, cell: [0, 0], moveState: "", ready: true, vehicles: [] },
    routes,
  );

  const result = await travelToMap(script.pilot, 10, {
    data: game,
    goal: [4, 0],
    walk: script.walk,
  });

  assert.equal(result.kind, "arrived");
  assert.deepEqual(result.cell, [4, 0]);
  assert.deepEqual(
    result.hops.map((hop) => [hop.from, hop.actual]),
    [
      [10, 11],
      [11, 10],
    ],
  );
});

void test("a stale pos cell after a map change is corrected from the collision reply", async () => {
  const routes = new Map<string, RouteStep>();
  // The bridge can report the old map's exit cell with the new map id for a moment.
  addRoute(routes, 30, [0, 0], 31, [0, 0], undefined, [4, 0]);
  const script = travelPilot(
    { map: 30, cell: [0, 0], moveState: "", ready: true, vehicles: [] },
    routes,
  );

  const result = await travelToMap(script.pilot, 31, {
    data: game,
    walk: script.walk,
  });

  assert.equal(result.kind, "arrived");
  assert.deepEqual(result.cell, [0, 0]);
  const hop = result.hops[0];
  assert.ok(hop !== undefined);
  assert.deepEqual(hop.landing, [0, 0]);
});

void test("an unexpected landing is reported and the route is replanned from where the party is", async () => {
  const routes = new Map<string, RouteStep>();
  addRoute(routes, 30, [0, 0], 32, [0, 0]);
  addRoute(routes, 32, [0, 0], 33, [0, 0]);
  const script = travelPilot(
    { map: 30, cell: [0, 0], moveState: "", ready: true, vehicles: [] },
    routes,
  );

  const result = await travelToMap(script.pilot, 33, {
    data: game,
    walk: script.walk,
  });

  assert.equal(result.kind, "arrived");
  assert.deepEqual(
    result.hops.map((hop) => [hop.from, hop.actual, hop.changed]),
    [
      [30, 32, true],
      [32, 33, false],
    ],
  );
  assert.ok(result.blocked.some((entry) => entry.reason === "wrong-landing"));
});

void test("an exit that reaches its cell but changes no map is closed for this trip", async () => {
  const routes = new Map<string, RouteStep>();
  routes.set("30:0,0", { map: 30, cell: [0, 0], entered: false });
  const script = travelPilot(
    { map: 30, cell: [0, 0], moveState: "", ready: true, vehicles: [] },
    routes,
  );

  const result = await travelToMap(script.pilot, 33, {
    data: game,
    walk: script.walk,
  });

  assert.equal(result.kind, "blocked");
  assert.equal(result.stop.kind, "no-path");
  assert.ok(result.blocked.some((entry) => entry.reason === "no-map-change"));
});

void test("travel on the world map boards a parked ship, sails to the shore and walks in", async () => {
  const routes = new Map<string, RouteStep>();
  addRoute(routes, 23, [0, 0], 1, [0, 0]);
  addRoute(routes, 1, [4, 0], 1, [4, 0], "Ship");
  addRoute(routes, 1, [5, 0], 20, [1, 0], "Ship");
  const script = travelPilot(
    {
      map: 23,
      cell: [0, 0],
      moveState: "",
      ready: true,
      vehicles: [ship(1, [2, 0], false)],
    },
    routes,
  );

  const result = await travelToMap(script.pilot, 20, {
    data: game,
    goal: [1, 0],
    walk: script.walk,
  });

  assert.equal(result.kind, "arrived");
  assert.deepEqual(
    result.hops.map((hop) => [hop.from, hop.actual]),
    [
      [23, 1],
      [1, 20],
    ],
  );
  assert.ok(
    script.calls.some((call) => call.map === 1 && call.goal[0] === 2 && call.goal[1] === 0),
  );
  assert.ok(script.calls.some((call) => call.map === 1 && call.mode === "ship"));
});

void test("a riding ship steps ashore for a walk-only world exit without pressing Enter", async () => {
  const routes = new Map<string, RouteStep>();
  addRoute(routes, 1, [5, 0], 20, [1, 0], "");
  const script = travelPilot(
    {
      map: 1,
      cell: [4, 0],
      moveState: "Ship",
      ready: true,
      vehicles: [ship(1, [4, 0])],
    },
    routes,
  );
  script.pilot.on("keys", () => {
    throw new Error("船靠岸前不应按确认");
  });

  const result = await travelToMap(script.pilot, 20, {
    data: game,
    goal: [1, 0],
    walk: script.walk,
  });

  assert.equal(result.kind, "arrived");
  assert.equal(script.state.moveState, "");
  assert.ok(script.calls.some((call) => call.map === 1 && call.mode === "walk"));
});

void test("a mixed walk-and-ship entrance keeps sailing instead of dismounting", async () => {
  const routes = new Map<string, RouteStep>();
  addRoute(routes, 1, [5, 0], 22, [1, 0], "Ship");
  const script = travelPilot(
    {
      map: 1,
      cell: [4, 0],
      moveState: "Ship",
      ready: true,
      vehicles: [ship(1, [4, 0])],
    },
    routes,
  );

  const result = await travelToMap(script.pilot, 22, {
    data: game,
    goal: [1, 0],
    walk: script.walk,
  });

  assert.equal(result.kind, "arrived");
  assert.equal(script.calls.at(-1)?.mode, "ship");
});

void test("a ship-only world entrance stops when the ship table is not ready", async () => {
  const routes = new Map<string, RouteStep>();
  addRoute(routes, 23, [0, 0], 1, [0, 0]);
  const script = travelPilot(
    {
      map: 23,
      cell: [0, 0],
      moveState: "",
      ready: false,
      vehicles: [ship(1, [2, 0])],
    },
    routes,
  );

  const result = await travelToMap(script.pilot, 20, {
    data: game,
    goal: [1, 0],
    walk: script.walk,
  });

  assert.equal(result.kind, "unknown");
  assert.equal(result.stop.kind, "vehicle-state");
  assert.equal(result.hops.length, 0);
  assert.equal(script.calls.length, 0);
});

void test("a flying party flies over the sea and lands before walking to the exit", async () => {
  const routes = new Map<string, RouteStep>();
  addRoute(routes, 1, [5, 0], 20, [1, 0]);
  const script = travelPilot(
    { map: 1, cell: [0, 0], moveState: "LowFlying", ready: true, vehicles: [] },
    routes,
  );

  const result = await travelToMap(script.pilot, 20, {
    data: game,
    goal: [1, 0],
    walk: script.walk,
  });

  assert.equal(result.kind, "arrived");
  const flying = script.calls.find((call) => call.mode === "flying");
  assert.deepEqual(flying?.goal, [4, 0], "fly beside the entrance, never onto its exit cell");
});

void test("a split map with no entrance into the goal half reports a data gap, not a route", async () => {
  const script = travelPilot(
    { map: 35, cell: [0, 0], moveState: "", ready: true, vehicles: [] },
    new Map(),
  );

  const detour = await detourToCell(script.pilot, [4, 0], {
    data: game,
    walk: script.walk,
  });
  assert.equal(detour.kind, "no-entrance");
  assert.ok(detour.reachable.some((landing) => landing.cell[0] === 4 && landing.cell[1] === 0));

  const result = await travelToCell(script.pilot, [4, 0], {
    data: game,
    mapId: 35,
    walk: script.walk,
  });
  assert.equal(result.kind, "blocked");
  assert.equal(result.stop.kind, "no-path");
});

void test("unreadable vehicle state is unknown and never plans a sea route", async () => {
  const script = travelPilot(
    {
      map: 23,
      cell: [0, 0],
      moveState: "",
      ready: true,
      vehicles: [ship(1, [2, 0])],
    },
    new Map(),
  );
  script.pilot.onQuery("vehicles", () => {
    throw new Error("vehicles 读不到");
  });

  const result = await travelToMap(script.pilot, 20, {
    data: game,
    goal: [1, 0],
    walk: script.walk,
  });

  assert.equal(result.kind, "unknown");
  assert.equal(result.stop.kind, "vehicle-state");
  assert.equal(result.hops.length, 0);
  assert.equal(script.calls.length, 0);
});

void test("travelToCell walks normally when the goal is already in the same block", async () => {
  const script = travelPilot(
    { map: 33, cell: [0, 0], moveState: "", ready: true, vehicles: [] },
    new Map(),
  );

  const result = await travelToCell(script.pilot, [0, 0], {
    data: game,
    walk: script.walk,
  });

  assert.equal(result.kind, "arrived");
  assert.equal(result.reached, true);
});

void test("travel executes a step script edge by walking onto its trigger cell", async () => {
  const routes = new Map<string, RouteStep>();
  addRoute(routes, 50, [1, 0], 51, [0, 0]);
  const script = travelPilot(
    { map: 50, cell: [0, 0], moveState: "", ready: true, vehicles: [] },
    routes,
  );
  const edge = scriptEdge({
    mapId: 50,
    cell: [1, 0],
    toMap: 51,
    landing: [0, 0],
  });

  const result = await travelToMap(script.pilot, 51, {
    data: game,
    walk: script.walk,
    scriptEdges: [edge],
  });

  assert.equal(result.kind, "arrived");
  const hop = result.hops[0];
  assert.ok(hop !== undefined);
  assert.equal(hop.kind, "script");
  assert.equal(hop.trigger, "step");
  assert.ok(script.calls.some((call) => call.goal[0] === 1 && call.goal[1] === 0));
});

void test("an examined script edge pages two dialogs before its map change", async () => {
  const world = interactWorld(50, [0, 0], {
    toMap: 51,
    toCell: [0, 0],
    pages: ["第一页", "第二页"],
  });
  const edge = scriptEdge({
    mapId: 50,
    cell: [1, 0],
    toMap: 51,
    landing: [0, 0],
    trigger: "interact",
  });

  const result = await travelToMap(world.io, 51, {
    data: game,
    scriptEdges: [edge],
  });

  assert.equal(result.kind, "arrived");
  const hop = result.hops[0];
  assert.ok(hop !== undefined);
  assert.equal(hop.trigger, "interact");
  assert.equal(world.base.storyPages, 2);
  assert.ok(world.base.flatKeys().includes("Right:60"));
});

void test("an examined script edge that opens a choice stops travel and carries the choice", async () => {
  const world = interactWorld(51, [0, 0], {
    toMap: 52,
    toCell: [0, 0],
    choice: { question: "要走吗?", options: ["是", "否"] },
  });
  const edge = scriptEdge({
    mapId: 51,
    cell: [1, 0],
    toMap: 52,
    landing: [0, 0],
    trigger: "interact",
  });

  const result = await travelToMap(world.io, 52, {
    data: game,
    scriptEdges: [edge],
  });

  assert.equal(result.kind, "blocked");
  if (result.stop.kind !== "interact-handoff") assert.fail("期望交给上层处理选项");
  assert.equal(result.stop.handoff.scene.kind, "choice");
  assert.deepEqual(result.stop.handoff.scene.choice.options, ["是", "否"]);
});

void test("travel does not use a conditional script edge without readable flags", async () => {
  const script = travelPilot(
    { map: 50, cell: [0, 0], moveState: "", ready: true, vehicles: [] },
    new Map(),
  );
  const edge = scriptEdge({
    mapId: 50,
    cell: [1, 0],
    toMap: 51,
    landing: [0, 0],
    condition: storyFlagCondition(),
  });

  const result = await travelToMap(script.pilot, 51, {
    data: game,
    walk: script.walk,
    scriptEdges: [edge],
    flags: null,
  });

  assert.equal(result.kind, "blocked");
  if (result.stop.kind !== "no-path") assert.fail("期望 no-path");
  assert.ok(result.stop.gaps.some((gap) => gap.includes("旗标")));
  assert.equal(script.calls.length, 0);
});

void test("travel does not use uncertain script edges by default", async () => {
  const script = travelPilot(
    { map: 50, cell: [0, 0], moveState: "", ready: true, vehicles: [] },
    new Map(),
  );
  const edge = scriptEdge({
    mapId: 50,
    cell: [1, 0],
    toMap: 51,
    landing: [0, 0],
    uncertain: true,
    reason: "条件不完整",
  });

  const result = await travelToMap(script.pilot, 51, {
    data: game,
    walk: script.walk,
    scriptEdges: [edge],
  });

  assert.equal(result.kind, "blocked");
  if (result.stop.kind !== "no-path") assert.fail("期望 no-path");
  assert.ok(result.stop.gaps.some((gap) => gap.includes("不确定")));
});

void test("a vehicle-only exit walks to the waiting bird and boards it before the exit", async () => {
  const routes = new Map<string, RouteStep>();
  addRoute(routes, 60, [4, 0], 61, [0, 0]);
  const script = travelPilot(
    {
      map: 60,
      cell: [0, 0],
      moveState: "",
      ready: true,
      vehicles: [chocobo(60, [2, 0])],
    },
    routes,
  );

  const result = await travelToMap(script.pilot, 61, { data: game, walk: script.walk });

  assert.equal(result.kind, "arrived");
  assert.deepEqual(
    script.calls.map((call) => call.goal),
    [
      [2, 0],
      [4, 0],
    ],
  );
  assert.equal(script.state.moveState, "Chocobo");
});

void test("a walking-only exit dismounts a riding party before walking in", async () => {
  const routes = new Map<string, RouteStep>();
  addRoute(routes, 62, [4, 0], 63, [0, 0]);
  const script = travelPilot(
    {
      map: 62,
      cell: [0, 0],
      moveState: "Chocobo",
      ready: true,
      vehicles: [chocobo(62, [0, 0])],
    },
    routes,
  );

  const result = await travelToMap(script.pilot, 63, { data: game, walk: script.walk });

  assert.equal(result.kind, "arrived");
  assert.equal(script.state.moveState, "", "confirm leaves the bird before the walking-only exit");
  assert.deepEqual(
    script.calls.map((call) => call.goal),
    [[4, 0]],
  );
});

void test("an exit whose required vehicle is parked on another map reports it, never walks", async () => {
  const script = travelPilot(
    {
      map: 60,
      cell: [0, 0],
      moveState: "",
      ready: true,
      vehicles: [chocobo(1, [2, 0])],
    },
    new Map(),
  );

  const result = await travelToMap(script.pilot, 61, { data: game, walk: script.walk });

  assert.equal(result.kind, "blocked");
  if (result.stop.kind !== "vehicle") assert.fail("期望 vehicle");
  assert.equal(result.stop.mode, "chocobo");
  assert.match(result.stop.detail, /没有停着的陆行鸟/u);
});

void test("a step trigger that only allows the bird is boarded before walking onto it", async () => {
  const script = travelPilot(
    {
      map: 64,
      cell: [0, 0],
      moveState: "",
      ready: true,
      vehicles: [chocobo(64, [2, 0])],
    },
    new Map(),
  );

  const result = await travelToCell(script.pilot, [4, 0], {
    data: game,
    mapId: 64,
    walk: script.walk,
  });

  assert.equal(result.kind, "arrived");
  assert.deepEqual(
    script.calls.map((call) => call.goal),
    [
      [2, 0],
      [4, 0],
    ],
  );
  assert.equal(script.state.moveState, "Chocobo");
});

void test("boarding for a trigger on another map is deferred instead of walking to its cell here", async () => {
  const script = travelPilot(
    {
      map: 60,
      cell: [0, 0],
      moveState: "",
      ready: true,
      vehicles: [chocobo(64, [2, 0])],
    },
    new Map(),
  );

  const stop = await ensureEntryTransport(
    script.pilot,
    { data: game, walk: script.walk },
    createMoveSession(),
    () => undefined,
    64,
    [4, 0],
  );

  assert.equal(stop, null);
  assert.deepEqual(script.calls, []);
  assert.equal(script.state.moveState, "");
});
