import assert from "node:assert/strict";
import test from "node:test";
import { parseSubmap, type NamedJsonFile } from "../../../src/data/index.ts";
import { fixtureMap, tileObject } from "./helpers.ts";

function script(name: string, instructions: readonly unknown[]): NamedJsonFile {
  return {
    file: `${name}.json`,
    value: {
      Name: name,
      Segments: [{ Label: "Main", EntryPoint: 0, Count: instructions.length }],
      Mnemonics: instructions,
    },
  };
}

function instruction(mnemonic: string, iValues: readonly number[] = []): unknown {
  return { mnemonic, operands: { iValues, sValues: [] }, type: mnemonic === "Nop" ? 2 : 1 };
}

function hideSubroutine(): unknown[] {
  return [instruction("Nop"), instruction("Hide"), instruction("Exit")];
}

void test("solid door objects and their hiding scripts export a door-to-switch link", async () => {
  const switchName = "sc_test_switch:测试开关";
  const entity = {
    layers: [
      {
        objects: [
          tileObject(switchName, [8, 2], 5, { collision: true, script_id: 902 }, 60),
          tileObject("测试门碰撞", [7, 2], 5, { collision: true }, 61),
          tileObject("sc_test_self:自开测试门", [6, 2], 5, { collision: true, script_id: 903 }, 62),
        ],
      },
    ],
  };
  const stale = {
    layers: [
      {
        objects: [tileObject(switchName, [2, 4], 5, { collision: true }, 60)],
      },
    ],
  };
  const switchScript = script("sc_test_switch", [
    instruction("Nop"),
    instruction("SetPuppet", [0, 61, 5]),
    instruction("SetPuppet", [1, 60, 8]),
    instruction("ExecPuppet", [0]),
    instruction("Exit"),
    ...hideSubroutine(),
    ...hideSubroutine(),
  ]);
  const selfScript: NamedJsonFile = {
    file: "sc_test_self.json",
    value: {
      Name: "sc_test_self",
      Segments: [
        { Label: "Main", EntryPoint: 0, Count: 4 },
        { Label: "Door", EntryPoint: 4, Count: 3 },
      ],
      Mnemonics: [
        instruction("Nop"),
        instruction("SetPuppet", [0, 62, 4]),
        instruction("ExecPuppet", [0]),
        instruction("Exit"),
        ...hideSubroutine(),
      ],
    },
  };
  const parsed = parseSubmap({
    map: await fixtureMap(),
    entity,
    collision: null,
    damage: null,
    hiddenPassage: null,
    events: [{ file: "ev_e_test.json", value: stale }],
    scripts: [switchScript, selfScript],
    jumpScripts: [switchScript, selfScript],
    scriptNames: new Map([
      [902, "sc_test_switch"],
      [903, "sc_test_self"],
    ]),
  });
  assert.deepEqual(
    parsed.events.map((event) => [event.entityId, event.cell, event.scriptId]),
    [
      [60, [8, 2], 902],
      [62, [6, 2], 903],
    ],
  );
  assert.deepEqual(
    parsed.solids?.map((solid) => [solid.entityId, solid.cell]),
    [
      [60, [8, 2]],
      [61, [7, 2]],
      [62, [6, 2]],
    ],
  );
  assert.deepEqual(
    parsed.doors?.map((door) => [door.door.entityId, door.switch?.entityId ?? null, door.self]),
    [
      [61, 60, false],
      [62, 62, true],
    ],
  );
});
