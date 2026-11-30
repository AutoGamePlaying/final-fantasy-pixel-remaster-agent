import assert from "node:assert/strict";
import test from "node:test";
import { layerCondition, parsePackageEntityLayers, parseSubmap } from "../../../src/data/index.ts";
import { fixtureMap, tileObject } from "./helpers.ts";

const MAP_SCRIPT = {
  Mnemonics: [
    { mnemonic: "Branch", operands: { iValues: [8, 1, 2], sValues: ["ScenarioFlagTest", "＝"] } },
    { mnemonic: "Exit", operands: {} },
    { mnemonic: "SetEntities", operands: { sValues: ["ev_e_9200"] } },
  ],
};

function packageWith(layer: unknown): unknown {
  return {
    map: [
      {
        name: "Map_70001",
        entity: [
          { name: "ev_e_9200", inline: Buffer.from(JSON.stringify(layer)).toString("base64") },
        ],
      },
    ],
  };
}

void test("inline layers decode, carry conditions, and lose to a same-named disk layer", async () => {
  const layer = {
    layers: [
      { objects: [tileObject("sc_test_inline:测试内嵌事件", [6, 3], 2, { script_id: 902 }, 60)] },
    ],
  };
  const decoded = parsePackageEntityLayers(packageWith(layer), "Map_70001");
  assert.equal(decoded[0]?.name, "ev_e_9200");
  const input = {
    map: await fixtureMap(),
    entity: { layers: [] },
    collision: null,
    damage: null,
    hiddenPassage: null,
    events: [],
    inlineEvents: decoded,
    packageScripts: [{ name: "sc_map_70001", value: MAP_SCRIPT }],
    scriptNames: new Map([[902, "sc_test_event"]]),
  };
  const inline = parseSubmap(input);
  assert.deepEqual(
    inline.events.map((event) => [event.cell, event.inline, event.condition]),
    [[[6, 3], true, [{ flag: "ScenarioFlagTest", index: 8, value: 1 }]]],
  );
  const disk = parseSubmap({ ...input, events: [{ file: "ev_e_9200.json", value: layer }] });
  assert.equal(disk.events.length, 1);
  assert.equal(disk.events[0]?.inline, false);
});

void test("unreadable opening flows return null instead of guessed conditions", () => {
  assert.equal(
    layerCondition(
      {
        Mnemonics: [
          { mnemonic: "SetEntities", operands: { sValues: ["ev_e_9200"] } },
          { mnemonic: "SetEntities", operands: { sValues: ["ev_e_9200"] } },
        ],
      },
      "ev_e_9200",
    ),
    null,
  );
  assert.equal(
    layerCondition(
      {
        Mnemonics: [
          {
            mnemonic: "Branch",
            operands: { iValues: [8, 1, 0], sValues: ["ScenarioFlagTest", "＝"] },
          },
          { mnemonic: "SetEntities", operands: { sValues: ["ev_e_9200"] } },
        ],
      },
      "ev_e_9200",
    ),
    null,
  );
  assert.equal(layerCondition(MAP_SCRIPT, "ev_missing"), null);
});

void test("entity events deduplicate by entity id and align stale event cells", async () => {
  const entity = {
    layers: [{ objects: [tileObject("sc_test_door:测试门", [8, 2], 5, { script_id: 902 }, 60)] }],
  };
  const event = { layers: [{ objects: [tileObject("sc_test_door:测试门", [2, 4], 5, {}, 60)] }] };
  const parsed = parseSubmap({
    map: { ...(await fixtureMap()), name: "Map_70002" },
    entity,
    collision: null,
    damage: null,
    hiddenPassage: null,
    events: [{ file: "ev_e_9201.json", value: event }],
    scriptNames: new Map([[902, "sc_test_event"]]),
  });
  assert.equal(parsed.events.length, 1);
  const trigger = parsed.events[0];
  assert.ok(trigger);
  assert.deepEqual(trigger.cell, [8, 2]);
  assert.equal(trigger.layer, "ev_e_9201");
});
