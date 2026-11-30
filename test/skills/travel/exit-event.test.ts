import assert from "node:assert/strict";
import test from "node:test";
import type { MapEvent } from "../../../src/data/index.ts";
import type { NavigateResult } from "../../../src/skills/move/index.ts";
import { travelToMap } from "../../../src/skills/travel/index.ts";
import { travelGameData } from "../../fixtures/skills/travel/maps.ts";
import { travelPilot } from "../../fixtures/skills/travel/fake-world.ts";

void test("出口换到本跳目标图时最后一格有事件也算成功换图", async () => {
  const data = travelGameData();
  const event: MapEvent = {
    mapId: 30,
    file: "ev_exit.json",
    name: "测试出口旁事件",
    cell: [0, 0],
    rect: { x1: 0, y1: 0, x2: 0, y2: 0 },
    scriptId: null,
    objectType: 2,
    entityId: 300,
    solid: null,
    encounterGroupId: null,
    monsterIds: null,
    layer: null,
    condition: [],
    inline: false,
  };
  (data.events as MapEvent[]).push(event);
  const script = travelPilot(
    { map: 30, cell: [0, 0], moveState: "", ready: true, vehicles: [] },
    new Map(),
  );

  const result = await travelToMap(script.pilot, 31, {
    data,
    walk: () => {
      script.state.map = 31;
      script.state.cell = [0, 0];
      const changed: NavigateResult = {
        kind: "map-changed",
        goal: [0, 0],
        mapId: 31,
        cell: [0, 0],
        fromMapId: 30,
        fromCell: [0, 0],
        byEntrance: true,
        detail: "测试出口换图",
        tally: { plans: 1, turns: 1, elapsedMs: 0, carries: 0, storyStops: 0 },
        events: [],
      };
      return Promise.resolve(changed);
    },
  });

  assert.equal(result.kind, "arrived", result.detail);
  assert.equal(result.mapId, 31);
  assert.equal(result.hops.length, 1);
  assert.doesNotMatch(result.detail, /路上触发了事件/u);
});
