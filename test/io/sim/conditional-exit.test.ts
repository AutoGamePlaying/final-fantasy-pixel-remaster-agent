import assert from "node:assert/strict";
import test from "node:test";
import type { CellObjects, GameData, GameMap, LocatedExit } from "../../../src/data/index.ts";
import { GameRepository } from "../../../src/io/sim/repository.ts";
import { GameState } from "../../../src/io/sim/state.ts";
import { repositoryAndData } from "./field-helpers.ts";

void test("a conditional event exit wins when active and the ordinary exit wins otherwise", async () => {
  const { data } = await repositoryAndData();
  const withBoth = addConditionalEventExit(data);
  const state = new GameState({
    position: { mapId: 2, cell: [1, 3], layer: 1, facing: "Down" },
    flags: [{ kind: "ScenarioFlag1", index: 99, value: 1 }],
  });

  assert.equal(new GameRepository(withBoth).exitLanding(2, [1, 3], {}, state).exit?.kind, "event");
  state.setFlag("ScenarioFlag1", 99, 0);
  assert.equal(new GameRepository(withBoth).exitLanding(2, [1, 3], {}, state).exit?.kind, "world");
});

function addConditionalEventExit(data: GameData): GameData {
  const cell: readonly [number, number] = [1, 3];
  const sourceMap = data.maps.find((map) => map.id === 2);
  const sourceEvent = sourceMap?.events[0];
  const sourceExit = sourceMap?.exits.find((exit) => exit.kind === "goto");
  assert.ok(sourceMap);
  assert.ok(sourceEvent);
  assert.ok(sourceExit);
  const event = {
    ...sourceEvent,
    name: "测试条件事件出口",
    cell,
    rect: { x1: 1, y1: 3, x2: 1, y2: 3 },
    entityId: 999,
    condition: [{ flag: "ScenarioFlag1", index: 99, value: 1 }],
  };
  const eventExit: LocatedExit = {
    ...sourceExit,
    mapId: 2,
    name: "测试事件出口",
    cell,
    kind: "event",
  };
  const maps = data.maps.map((map): GameMap => {
    if (map.id !== 2) return map;
    return { ...map, events: [...map.events, event], exits: [...map.exits, eventExit] };
  });
  const key = "2:1,3";
  const exits = new Map(data.indexes.exits);
  exits.set(key, [...(exits.get(key) ?? []), eventExit]);
  const objects = new Map(data.indexes.objects);
  const oldObjects = objects.get(key);
  assert.ok(oldObjects);
  const changedObjects: CellObjects = {
    ...oldObjects,
    events: [...oldObjects.events, { ...event, mapId: 2 }],
    exits: [...oldObjects.exits, eventExit],
  };
  objects.set(key, changedObjects);
  return {
    ...data,
    maps,
    events: [...data.events, { ...event, mapId: 2 }],
    exits: [...data.exits, eventExit],
    indexes: { ...data.indexes, exits, objects },
  };
}
