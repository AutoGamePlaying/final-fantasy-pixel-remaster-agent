import assert from "node:assert/strict";
import test from "node:test";
import { findMapPath, type MapPathResult } from "../../../src/skills/travel/index.ts";
import { travelGameData } from "../../fixtures/skills/travel/maps.ts";
import { scriptEdge, storyFlagCondition } from "../../fixtures/skills/travel/script-edges.ts";

const game = travelGameData();

function found(result: MapPathResult): Extract<MapPathResult, { kind: "found" }> {
  if (result.kind !== "found") assert.fail(`期望找到路线，实际失败:${result.reason.detail}`);
  return result;
}

function failed(result: MapPathResult): Extract<MapPathResult, { kind: "failed" }> {
  if (result.kind !== "failed") assert.fail("期望找不到路线，实际找到了");
  return result;
}

void test("a split map detours out and back through a landing in the goal block", () => {
  const path = found(
    findMapPath({
      data: game,
      from: 10,
      to: 10,
      start: [0, 0],
      goal: [4, 0],
      worldModes: ["walk", "ship"],
    }),
  );

  assert.equal(path.sameMap, true);
  assert.equal(path.hops.length, 2);
  assert.deepEqual(
    path.hops.map((hop) => [hop.from, hop.to, hop.cell]),
    [
      [10, 11, [0, 0]],
      [11, 10, [0, 0]],
    ],
  );
  const second = path.hops[1];
  assert.ok(second !== undefined);
  assert.deepEqual(second.landing, [4, 0]);
  assert.equal(second.verified, true);
});

void test("the last hop into the goal map must land in the goal block", () => {
  const path = found(
    findMapPath({
      data: game,
      from: 29,
      to: 26,
      start: [0, 0],
      goal: [4, 0],
      worldModes: ["walk", "ship"],
    }),
  );

  assert.deepEqual(
    path.hops.map((hop) => [hop.from, hop.to]),
    [
      [29, 28],
      [28, 26],
    ],
  );
  const goalHop = path.hops[1];
  assert.ok(goalHop !== undefined);
  assert.deepEqual(goalHop.landing, [4, 0]);
});

void test("a map with two exits into the goal map picks the entrance in the goal block", () => {
  const path = found(
    findMapPath({
      data: game,
      from: 10,
      to: 12,
      start: [0, 0],
      goal: [4, 0],
      worldModes: ["walk", "ship"],
    }),
  );

  assert.equal(path.hops.length, 1);
  const first = path.hops[0];
  assert.ok(first !== undefined);
  assert.deepEqual(first.cell, [1, 1]);
  assert.deepEqual(first.landing, [4, 0]);
});

void test("a world hop needs a mode that crosses its sea, and ship-only entrances need the ship", () => {
  const withShip = found(
    findMapPath({
      data: game,
      from: 23,
      to: 20,
      start: [0, 0],
      goal: [1, 0],
      worldModes: ["walk", "ship"],
    }),
  );
  assert.deepEqual(
    withShip.hops.map((hop) => [hop.from, hop.to]),
    [
      [23, 1],
      [1, 20],
    ],
  );

  const onFoot = failed(
    findMapPath({
      data: game,
      from: 23,
      to: 20,
      start: [0, 0],
      goal: [1, 0],
      worldModes: ["walk"],
    }),
  );
  assert.equal(onFoot.reason.kind, "no-route");

  const shipOnly = found(
    findMapPath({
      data: game,
      from: 23,
      to: 21,
      start: [0, 0],
      goal: [1, 0],
      worldModes: ["walk", "ship"],
    }),
  );
  const shipHop = shipOnly.hops[1];
  assert.ok(shipHop !== undefined);
  assert.equal(shipHop.requiredMode, "ship");

  const noShip = failed(
    findMapPath({
      data: game,
      from: 23,
      to: 21,
      start: [0, 0],
      goal: [1, 0],
      worldModes: ["walk"],
    }),
  );
  assert.ok(noShip.reason.gaps.some((gap) => gap.detail.includes("需要 ship")));
});

void test("a map with no route fails with a structured reason instead of throwing", () => {
  const result = failed(
    findMapPath({
      data: game,
      from: 11,
      to: 20,
      start: [0, 0],
      worldModes: ["walk", "ship"],
    }),
  );

  assert.equal(result.reason.kind, "no-route");
  assert.match(result.reason.detail, /11 到 20/u);
});

void test("unknown maps are missing data, not no route", () => {
  const result = failed(
    findMapPath({
      data: game,
      from: 999,
      to: 20,
      start: [0, 0],
      worldModes: ["walk", "ship"],
    }),
  );

  assert.equal(result.reason.kind, "missing-data");
  assert.match(result.reason.detail, /999/u);
});

void test("a vehicle-only entrance comes from requiresVehicle, not from its name", () => {
  const withShip = found(
    findMapPath({
      data: game,
      from: 23,
      to: 21,
      start: [0, 0],
      goal: [1, 0],
      worldModes: ["walk", "ship"],
    }),
  );
  const shipHop = withShip.hops[1];
  assert.ok(shipHop !== undefined);
  assert.equal(shipHop.name, "港口の入口");
  assert.equal(shipHop.requiredMode, "ship");

  const onFoot = failed(
    findMapPath({
      data: game,
      from: 23,
      to: 21,
      start: [0, 0],
      goal: [1, 0],
      worldModes: ["walk"],
    }),
  );
  assert.ok(onFoot.reason.gaps.some((gap) => gap.detail.includes("需要 ship")));
});

void test("an allow-list containing walking is not planned as a vehicle-only entrance", () => {
  const path = found(
    findMapPath({
      data: game,
      from: 65,
      to: 66,
      start: [0, 0],
      worldModes: ["walk"],
    }),
  );
  const hop = path.hops[0];
  assert.ok(hop !== undefined);
  assert.equal(hop.requiredMode, null);
  assert.deepEqual(hop.allowedModes, ["walk", "chocobo"]);
});

void test("vehicleAfterExit predicts the next hop's vehicle but never blocks entry", () => {
  const path = found(
    findMapPath({
      data: game,
      from: 40,
      to: 21,
      start: [0, 0],
      worldModes: ["walk"],
    }),
  );

  assert.deepEqual(
    path.hops.map((hop) => [hop.from, hop.to]),
    [
      [40, 1],
      [1, 21],
    ],
  );
  const first = path.hops[0];
  const second = path.hops[1];
  assert.ok(first !== undefined && second !== undefined);
  assert.equal(first.requiredMode, null);
  assert.equal(first.afterMode, "ship");
  assert.equal(second.requiredMode, "ship");
  // worldModes has no ship; the sea crossing is only possible because the first exit puts the
  // party on one, and that prediction is not an entry condition for the first exit.
  assert.equal(path.hops.length, 2);
});

void test("an interact script edge is recognised as stand-beside-and-confirm", () => {
  const edge = scriptEdge({
    mapId: 50,
    cell: [1, 0],
    toMap: 51,
    landing: [0, 0],
    trigger: "interact",
  });
  const path = found(
    findMapPath({
      data: game,
      from: 50,
      to: 51,
      start: [0, 0],
      worldModes: ["walk"],
      scriptEdges: [edge],
    }),
  );

  const hop = path.hops[0];
  assert.ok(hop !== undefined);
  assert.equal(hop.kind, "script");
  assert.equal(hop.trigger, "interact");
});

void test("a step script edge is used when its flag condition is true", () => {
  const edge = scriptEdge({
    mapId: 50,
    cell: [1, 0],
    toMap: 51,
    landing: [0, 0],
    condition: storyFlagCondition(),
  });
  const path = found(
    findMapPath({
      data: game,
      from: 50,
      to: 51,
      start: [0, 0],
      worldModes: ["walk"],
      scriptEdges: [edge],
      flags: { "story[1]": 1 },
    }),
  );

  const hop = path.hops[0];
  assert.ok(hop !== undefined);
  assert.equal(hop.kind, "script");
  assert.equal(hop.trigger, "step");
  assert.deepEqual(hop.landing, [0, 0]);
});

void test("a conditional script edge is not used when its flag condition is false", () => {
  const edge = scriptEdge({
    mapId: 50,
    cell: [1, 0],
    toMap: 51,
    landing: [0, 0],
    condition: storyFlagCondition(),
  });
  const result = failed(
    findMapPath({
      data: game,
      from: 50,
      to: 51,
      start: [0, 0],
      worldModes: ["walk"],
      scriptEdges: [edge],
      flags: { "story[1]": 0 },
    }),
  );

  assert.equal(result.reason.kind, "no-route");
  assert.equal(result.reason.gaps.length, 0);
});

void test("conditional script edges without readable flags stay unused and are explained", () => {
  const edge = scriptEdge({
    mapId: 50,
    cell: [1, 0],
    toMap: 51,
    landing: [0, 0],
    condition: storyFlagCondition(),
  });
  const result = failed(
    findMapPath({
      data: game,
      from: 50,
      to: 51,
      start: [0, 0],
      worldModes: ["walk"],
      scriptEdges: [edge],
      flags: null,
    }),
  );

  assert.equal(result.reason.kind, "no-route");
  const gap = result.reason.gaps[0];
  assert.ok(gap !== undefined);
  assert.equal(gap.kind, "script-edge");
  assert.match(gap.detail, /旗标/u);
});

void test("uncertain script edges are not used by default", () => {
  const edge = scriptEdge({
    mapId: 50,
    cell: [1, 0],
    toMap: 51,
    landing: [0, 0],
    uncertain: true,
    reason: "条件不完整",
  });
  const result = failed(
    findMapPath({
      data: game,
      from: 50,
      to: 51,
      start: [0, 0],
      worldModes: ["walk"],
      scriptEdges: [edge],
    }),
  );

  assert.equal(result.reason.kind, "no-route");
  assert.ok(result.reason.gaps.some((gap) => gap.detail.includes("不确定")));
});

void test("a layer-1 start walks around 3/5 half-wall cells to the exit", () => {
  const path = found(
    findMapPath({
      data: game,
      from: 70,
      to: 71,
      start: [0, 0],
      startLayer: 1,
      worldModes: ["walk"],
    }),
  );

  const hop = path.hops[0];
  assert.ok(hop !== undefined);
  assert.deepEqual([hop.from, hop.to, hop.cell], [70, 71, [4, 0]]);
});

void test("a stale wall-centered start is unproven, not a one-cell region", () => {
  // (2,0) on map 10 is a wall with no open neighbour: the cell a stale post-map-change
  // position left behind. It must not hide the exits that are reachable from the real map.
  const path = found(
    findMapPath({
      data: game,
      from: 10,
      to: 12,
      start: [2, 0],
      startLayer: 1,
      goal: [4, 0],
      worldModes: ["walk"],
    }),
  );

  assert.ok(path.hops.length > 0);
});
