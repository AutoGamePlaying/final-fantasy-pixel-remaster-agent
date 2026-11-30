import assert from "node:assert/strict";
import test from "node:test";
import {
  actionDirectionAllows,
  actionSideOfFacing,
  ALL_ACTION_SIDES,
  parseEntity,
  parseEventFile,
  parseGameMapFile,
} from "../../../src/data/index.ts";
import { tileObject } from "./helpers.ts";

function layer(objects: unknown[]): unknown {
  return { layers: [{ name: "GroundObject", type: "objectgroup", objects }] };
}

void test("chest, NPC and event exports carry accept_action_direction", () => {
  const chest = tileObject(
    "测试宝箱",
    [2, 2],
    7,
    { content_id: 10, content_num: 1, flag_id: 11, accept_action_direction: 2 },
    1,
  );
  const npc = tileObject(
    "测试 NPC",
    [3, 2],
    6,
    { accept_action_direction: 15, message_key: "MSG_TEST" },
    2,
  );
  const parsed = parseEntity(layer([chest, npc]));
  assert.equal(parsed.chests[0]?.acceptActionDirection, 2);
  assert.equal(parsed.npcs[0]?.acceptActionDirection, 15);

  const event = tileObject(
    "sc_test:测试事件",
    [4, 2],
    5,
    { script_id: 33, accept_action_direction: 1, collision: true },
    3,
  );
  const events = parseEventFile("ev_e_test.json", layer([event]));
  assert.equal(events[0]?.acceptActionDirection, 1);
});

void test("an absent direction stays absent and an unknown value is null", () => {
  const absent = tileObject("sc_test:踩格", [1, 1], 2, { script_id: 40 });
  const unknown = tileObject(
    "sc_test:未知方向",
    [2, 1],
    5,
    { script_id: 41, accept_action_direction: 16, collision: true },
    9,
  );
  const events = parseEventFile("ev_e_test.json", layer([absent, unknown]));
  assert.equal(events.find((event) => event.objectType === 2)?.acceptActionDirection, undefined);
  assert.equal(events.find((event) => event.objectType === 5)?.acceptActionDirection, null);
});

void test("the exported map JSON reader keeps a known value and null for an unknown one", () => {
  const map = parseGameMapFile({
    id: 10,
    name: "Map_Test",
    events: [
      {
        file: "ev_e_test.json",
        name: "sc_test:事件",
        cell: [2, 2],
        scriptId: 33,
        objectType: 5,
        entityId: 1,
        acceptActionDirection: 4,
        encounterGroupId: null,
        monsterIds: null,
        layer: null,
        condition: null,
        inline: false,
      },
      {
        file: "ev_e_test.json",
        name: "sc_test:未知",
        cell: [3, 2],
        scriptId: 34,
        objectType: 5,
        entityId: 2,
        acceptActionDirection: 0,
        encounterGroupId: null,
        monsterIds: null,
        layer: null,
        condition: null,
        inline: false,
      },
    ],
    chests: [],
    exits: [],
    jumps: [],
    npcs: [
      {
        cell: [4, 2],
        name: "店员",
        objectType: 17,
        entityId: 3,
        acceptActionDirection: 8,
      },
    ],
    hiddenItems: [],
    savePoints: [],
    restorePoints: [],
    moveAreas: [],
    collision: [],
    damage: [],
    hiddenPassages: [],
    toLayers: [],
    unresolved: [],
    worldExits: [],
  });
  assert.ok(map);
  assert.equal(map.events[0]?.acceptActionDirection, 4);
  assert.equal(map.events[1]?.acceptActionDirection, null);
  assert.equal(map.npcs[0]?.acceptActionDirection, 8);
});

void test("bit 1 means the player above and 4 means below", () => {
  assert.equal(ALL_ACTION_SIDES, 15);
  assert.equal(actionSideOfFacing("Down"), "Up");
  assert.equal(actionSideOfFacing("Up"), "Down");
  assert.equal(actionDirectionAllows(1, "Up"), true);
  assert.equal(actionDirectionAllows(1, "Down"), false);
  assert.equal(actionDirectionAllows(4, "Down"), true);
  assert.equal(actionDirectionAllows(2, "Right"), true);
  assert.equal(actionDirectionAllows(8, "Left"), true);
  assert.equal(actionDirectionAllows(undefined, "Left"), true);
  assert.equal(actionDirectionAllows(null, "Left"), true);
});
