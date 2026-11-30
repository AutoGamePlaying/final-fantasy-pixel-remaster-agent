import assert from "node:assert/strict";
import test from "node:test";
import { FakePilot } from "../../fixtures/io/fake-pilot.ts";
import {
  cellsReply,
  collisionReply,
  EMPTY_GROUND,
  entitiesReply,
  entity,
  NO_ENTITIES,
  posReply,
} from "../../fixtures/skills/move/replies.ts";
import { moveGameData } from "../../fixtures/skills/move/maps.ts";
import {
  createMoveSession,
  readMapFeatures,
  readPosition,
} from "../../../src/skills/move/index.ts";

const game = moveGameData();

void test("readPosition waits for two identical stationary reads", async () => {
  const pilot = new FakePilot().on("pos", [
    posReply(7, [1, 2], { moving: true }),
    posReply(7, [1, 2]),
    posReply(7, [1, 2]),
  ]);

  const result = await readPosition(pilot, { timeoutMs: 1_000, pollMs: 50 });

  assert.equal(result.kind, "ready");
  assert.equal(result.position.map, 7);
  assert.deepEqual(result.position.cell, [1, 2]);
  assert.equal(pilot.calls.filter((call) => call.kind === "send" && call.op === "pos").length, 3);
});

void test("readPosition reports an unreadable position instead of inventing a cell", async () => {
  const pilot = new FakePilot().on("pos", { ok: false, error: "桥没回位置" });

  const result = await readPosition(pilot, { timeoutMs: 200, pollMs: 50 });

  assert.equal(result.kind, "unknown");
  assert.equal(result.reason.kind, "position-unreadable");
  assert.match(result.reason.detail, /桥没回位置/u);
  assert.equal(result.position, null);
});

void test("readMapFeatures keeps live collision and entities in the move session only", async () => {
  const rows = ["000", "000", "000"];
  const pilot = new FakePilot()
    .on("pos", posReply(100, [0, 0]))
    .on("cells", EMPTY_GROUND)
    .on("collision", collisionReply([0, 0], [{ name: "GroundCollision", rows }]))
    .on(
      "entities",
      entitiesReply([
        entity({ kind: "TresureBox", name: "木箱", cell: [1, 1], myLayer: 10 }),
        entity({ kind: "Npc", name: "临时路人", cell: [1, 2], myLayer: 10 }),
        entity({ kind: "Gimmick", name: "滑动地板", cell: [2, 2], myLayer: 10 }),
      ]),
    );
  const session = createMoveSession();

  const result = await readMapFeatures(pilot, { data: game, session });

  assert.equal(result.kind, "features");
  assert.equal(result.features.kind, "indoor");
  assert.deepEqual(result.features.blocked, [[1, 1]]);
  assert.equal(result.features.movingGimmick, true);
  assert.equal(session.movingGimmicks.has(100), true);
  assert.equal(session.liveGrids.get(100)?.collision?.layers.length, 1);
  assert.equal(session.liveGrids.get(100)?.entities.length, 3);
});

void test("readMapFeatures blocks active solid events without hiding step events", async () => {
  const rows = ["000", "000", "000"];
  const pilot = new FakePilot()
    .on("pos", posReply(110, [0, 0]))
    .on("cells", EMPTY_GROUND)
    .on("collision", collisionReply([0, 0], [{ name: "GroundCollision", rows }]))
    .on(
      "entities",
      entitiesReply([
        entity({ id: 51, kind: "Event", name: "实心跳石", cell: [1, 1], myLayer: 10 }),
        entity({ id: 52, kind: "Event", name: "踩格剧情", cell: [2, 1], myLayer: 10 }),
        entity({
          id: 53,
          kind: "Event",
          name: "条件不成立的实心事件",
          cell: [2, 2],
          myLayer: 10,
          active: false,
        }),
      ]),
    );

  const result = await readMapFeatures(pilot, { data: game });

  assert.equal(result.kind, "features");
  assert.equal(result.features.kind, "indoor");
  assert.equal(result.features.blocked.length, 1);
  assert.deepEqual(result.features.blocked, [[1, 1]]);
  assert.equal(result.features.events.has("1,1"), false);
  assert.equal(result.features.events.has("2,1"), true);
});

void test("readMapFeatures blocks active DefaultEntity and DefaultAnimEntity solids instead of opening them as step events", async () => {
  const rows = ["11111", "10001", "10101", "10001", "11111"];
  const pilot = new FakePilot()
    .on("pos", posReply(111, [2, 3]))
    .on("cells", EMPTY_GROUND)
    .on("collision", collisionReply([2, 3], [{ name: "GroundCollision", rows }]))
    .on(
      "entities",
      entitiesReply([
        entity({ id: 61, kind: "DefaultEntity", name: "方向限制实心机关", cell: [2, 2] }),
        entity({ id: 62, kind: "DefaultAnimEntity", name: "实心动画物件", cell: [1, 2] }),
        entity({ id: 63, kind: "DefaultEntity", name: "测试实心门碰撞", cell: [3, 2] }),
      ]),
    );

  const result = await readMapFeatures(pilot, { data: game });

  assert.equal(result.kind, "features");
  assert.equal(result.features.kind, "indoor");
  assert.deepEqual(result.features.blocked, [
    [2, 2],
    [1, 2],
    [3, 2],
  ]);
  assert.equal(result.features.events.has("2,2"), false);
  assert.equal(result.features.events.has("1,2"), false);
  assert.equal(result.features.events.has("3,2"), false);
});

void test("readMapFeatures turns unreadable terrain into unknown, not an empty map", async () => {
  const pilot = new FakePilot()
    .on("pos", posReply(100, [0, 0]))
    .on("cells", { ok: true, cells: { center: null, at: null, origin: null, attr: [] } });

  const result = await readMapFeatures(pilot, { data: game });

  assert.equal(result.kind, "unknown");
  assert.equal(result.reason.kind, "cells-unreadable");
});

void test("readMapFeatures reports unreadable collision as unknown", async () => {
  const pilot = new FakePilot()
    .on("pos", posReply(100, [0, 0]))
    .on("cells", EMPTY_GROUND)
    .on("collision", { ok: false, error: "碰撞层没读到" });

  const result = await readMapFeatures(pilot, { data: game });

  assert.equal(result.kind, "unknown");
  assert.equal(result.reason.kind, "collision-unreadable");
});

void test("readMapFeatures reports unreadable entities as unknown", async () => {
  const rows = ["000", "000", "000"];
  const pilot = new FakePilot()
    .on("pos", posReply(100, [0, 0]))
    .on("cells", EMPTY_GROUND)
    .on("collision", collisionReply([0, 0], [{ name: "GroundCollision", rows }]))
    .on("entities", { ok: false, error: "实体没读到" });

  const result = await readMapFeatures(pilot, { data: game });

  assert.equal(result.kind, "unknown");
  assert.equal(result.reason.kind, "entities-unreadable");
});

void test("a map missing from static data is unknown, not planned from live data alone", async () => {
  const pilot = new FakePilot().on("pos", posReply(999, [0, 0]));

  const result = await readMapFeatures(pilot, { data: game });

  assert.equal(result.kind, "unknown");
  assert.equal(result.reason.kind, "static-map-missing");
  assert.equal(result.reason.mapId, 999);
});

void test("readMapFeatures rejects a position on another map than the expected one", async () => {
  const pilot = new FakePilot().on("pos", posReply(100, [0, 0]));

  const result = await readMapFeatures(pilot, { data: game, expectedMapId: 101 });

  assert.equal(result.kind, "unknown");
  assert.deepEqual(result.reason, { kind: "map-mismatch", expected: 101, actual: 100 });
});

void test("a world map is recognised from data/world even when the window holds only zeros", async () => {
  const pilot = new FakePilot()
    .on("pos", posReply(1, [0, 0]))
    .on(
      "cells",
      cellsReply(
        [0, 0],
        [-1, -1],
        [
          [0, 0, 0],
          [0, 0, 0],
          [0, 0, 0],
        ],
      ),
    )
    .on("entities", NO_ENTITIES);

  const result = await readMapFeatures(pilot, { data: game, worldRadius: 2 });

  assert.equal(result.kind, "features");
  assert.equal(result.features.kind, "world");
});
