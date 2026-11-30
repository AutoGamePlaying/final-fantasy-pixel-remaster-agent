import assert from "node:assert/strict";
import test from "node:test";
import type { Cell, CellGrid } from "../../../src/data/index.ts";
import type { Reply } from "../../../src/io/types.ts";
import {
  board,
  boardingCandidate,
  land,
  landingSpots,
  mapWorld,
  readVehicles,
  routeWorldModes,
  shipApproach,
  surfaceWorldModes,
  vehicleWorldMode,
  worldEntrance,
  worldModesFor,
  worldRide,
} from "../../../src/skills/travel/index.ts";
import { travelGameData } from "../../fixtures/skills/travel/maps.ts";
import { chocobo, drake, ship, travelPilot } from "../../fixtures/skills/travel/fake-world.ts";

const game = travelGameData();
const world = mapWorld(game);

function sample(moveState: string): Reply {
  return { ok: true, sample: { field: { moveState } } };
}

function cellsReply(center: Cell, rows: readonly (readonly number[])[]): Reply {
  return {
    ok: true,
    cells: {
      center,
      at: center,
      origin: [center[0] - 2, center[1] - 2],
      attr: rows.map((row) => [...row]),
    },
  };
}

void test("a ship parked on the current world map counts even before the first save", () => {
  const table = {
    ready: true,
    available: true,
    list: [ship(1, [2, 0], false)],
    detail: null,
  };

  assert.deepEqual(surfaceWorldModes(1, table), ["walk", "ship"]);
  assert.deepEqual(surfaceWorldModes(2, table), ["walk"]);
});

void test("a landed drake is still a route from a town", () => {
  const table = {
    ready: true,
    available: true,
    list: [drake(1, [2, 0])],
    detail: null,
  };

  assert.deepEqual(surfaceWorldModes(1, table), ["walk", "drake"]);
  assert.deepEqual(surfaceWorldModes(2, table), ["walk"]);
});

void test("a vehicle table that is not ready or not available never invents a ship", async () => {
  const notReady = {
    ready: false,
    available: true,
    list: [ship(1, [2, 0])],
    detail: null,
  };
  const unavailable = {
    ready: false,
    available: false,
    list: [],
    detail: "没有 vehicles",
  };
  const script = travelPilot(
    { map: 1, cell: [0, 0], moveState: "", ready: false, vehicles: [] },
    new Map(),
  );

  assert.deepEqual(surfaceWorldModes(1, notReady), []);
  assert.deepEqual(surfaceWorldModes(1, unavailable), []);
  assert.equal(await worldModesFor(script.pilot, 1, unavailable), null);
});

void test("the live ride state decides which world terrain the route may cross", async () => {
  const states = ["LowFlying", "AirShip", "Chocobo", "Ship", ""] as const;
  const expected = [
    ["walk", "drake"],
    ["walk", "airship"],
    ["walk", "chocobo"],
    ["walk", "ship"],
    ["walk", "ship"],
  ];
  for (const [index, state] of states.entries()) {
    const script = travelPilot(
      {
        map: 1,
        cell: [0, 0],
        moveState: state,
        ready: true,
        vehicles: [ship(1, [2, 0])],
      },
      new Map(),
    );
    assert.deepEqual(
      await worldModesFor(script.pilot, 1, await readVehicles(script.pilot)),
      expected[index],
    );
  }
});

void test("readVehicles reports a missing bridge capability instead of inventing an empty list", async () => {
  const script = travelPilot(
    { map: 1, cell: [0, 0], moveState: "", ready: false, vehicles: [] },
    new Map(),
  );
  script.pilot.onQuery("vehicles", () => {
    throw new Error("没有 vehicles 能力");
  });
  const table = await readVehicles(script.pilot);

  assert.equal(table.available, false);
  assert.match(table.detail ?? "", /vehicles/u);
});

void test("a ship must be able to dock near the exit and have a walkable shore", () => {
  const table = {
    ready: true,
    available: true,
    list: [ship(1, [2, 0])],
    detail: null,
  };
  const boarding = boardingCandidate(world, 1, [0, 0], [5, 0], table);

  assert.ok(boarding !== null);
  assert.equal(boarding.mode, "ship");
  assert.deepEqual(boarding.cell, [2, 0]);
  assert.deepEqual(shipApproach(world, 1, [5, 0], [2, 0]), [4, 0]);
});

void test("a parked drake is picked when the exit is unreachable on foot", () => {
  const table = {
    ready: true,
    available: true,
    list: [drake(1, [1, 0])],
    detail: null,
  };
  const boarding = boardingCandidate(world, 1, [0, 0], [5, 0], table);

  assert.ok(boarding !== null);
  assert.equal(boarding.mode, "drake");
  assert.deepEqual(boarding.cell, [1, 0]);
});

void test("a chocobo across the sea is not picked as a ship substitute", () => {
  const table = {
    ready: true,
    available: true,
    list: [chocobo(1, [0, 0])],
    detail: null,
  };

  assert.equal(boardingCandidate(world, 1, [0, 0], [5, 0], table), null);
});

void test("worldEntrance sees the entry at or next to the goal", () => {
  assert.equal(worldEntrance(game, 1, [5, 0]), true);
  assert.equal(worldEntrance(game, 1, [4, 0]), true);
  assert.equal(worldEntrance(game, 1, [0, 0]), false);
});

void test("stepping onto a parked ship boards it and confirms the ride state", async () => {
  const script = travelPilot(
    {
      map: 1,
      cell: [0, 0],
      moveState: "",
      ready: true,
      vehicles: [ship(1, [2, 0])],
    },
    new Map(),
  );
  const result = await board(script.pilot, {
    data: game,
    cell: [2, 0],
    mode: "ship",
    walk: script.walk,
  });

  assert.equal(result.kind, "boarded");
  assert.equal(script.state.moveState, "Ship");
});

void test("a bird left under the party is mounted with confirm before moving on", async () => {
  const script = travelPilot(
    { map: 33, cell: [0, 0], moveState: "", ready: true, vehicles: [chocobo(33, [0, 0])] },
    new Map(),
  );

  const result = await board(script.pilot, {
    data: game,
    cell: [0, 0],
    mode: "chocobo",
    walk: script.walk,
  });

  assert.equal(result.kind, "boarded");
  assert.equal(script.state.moveState, "Chocobo");
});

void test("the drake lands on grass that can walk to the target entrance", async () => {
  const script = travelPilot(
    { map: 1, cell: [0, 0], moveState: "LowFlying", ready: true, vehicles: [] },
    new Map(),
  );
  script.pilot.on(
    "cells",
    cellsReply(
      [0, 0],
      Array.from({ length: 5 }, () => [3, 3, 3, 3, 3]),
    ),
  );
  script.pilot.on("keys", { ok: true });
  script.pilot.onQuery("sample", [
    sample("LowFlying"),
    sample("LowFlying"),
    sample(""),
    sample(""),
  ]);

  const result = await land(script.pilot, {
    data: game,
    near: [0, 0],
    walk: script.walk,
  });

  assert.equal(result.kind, "landed");
  assert.deepEqual(result.cell, [0, 0]);
});

void test("landingSpots only offers grass connected on foot to the entrance", () => {
  const cells: CellGrid = {
    origin: [0, 0],
    center: [0, 0],
    attr: [[0, 3, 6, 44, 19, 4]],
  };

  assert.deepEqual(landingSpots(cells, [0, 0]), [
    [1, 0],
    [2, 0],
    [3, 0],
  ]);
  assert.deepEqual(landingSpots(cells, null), [
    [1, 0],
    [2, 0],
    [3, 0],
    [5, 0],
  ]);
});

void test("the live Boko type is a chocobo even when it is disabled off-map", () => {
  assert.equal(
    vehicleWorldMode({ ...chocobo(-1, [20, 30]), type: 11, typeName: "Boko", enabled: false }),
    "chocobo",
  );
});

void test("a new game on the yellow bird recognizes the real Chocobo state", async () => {
  const script = travelPilot(
    { map: 1, cell: [0, 0], moveState: "Chocobo", ready: true, vehicles: [] },
    new Map(),
  );

  assert.deepEqual(await worldRide(script.pilot), {
    flying: false,
    mode: "chocobo",
    stop: null,
  });
});

void test("a chocobo parked on the current map adds its mode to the route", async () => {
  const script = travelPilot(
    { map: 1, cell: [0, 0], moveState: "", ready: true, vehicles: [chocobo(1, [2, 0])] },
    new Map(),
  );

  assert.deepEqual(await routeWorldModes(script.pilot, game, await readVehicles(script.pilot), 1), [
    "walk",
    "chocobo",
  ]);
});

void test("a ride state travel cannot leave stops the route instead of guessing", async () => {
  const script = travelPilot(
    { map: 1, cell: [0, 0], moveState: "Submarine", ready: true, vehicles: [] },
    new Map(),
  );

  const ride = await worldRide(script.pilot);

  assert.match(ride.stop ?? "", /Submarine/u);
});
