import assert from "node:assert/strict";
import test from "node:test";
import { isItemGrantMnemonic, parseSubmap, scriptItemGrants } from "../../../src/data/index.ts";
import { fixtureMap, tileObject } from "./helpers.ts";

void test("item grants accept rewards but reject count and predicate mnemonics", () => {
  assert.equal(isItemGrantMnemonic("GetItem"), true);
  assert.equal(isItemGrantMnemonic("AddTreasure"), true);
  assert.equal(isItemGrantMnemonic("GetItemCount"), false);
  assert.equal(isItemGrantMnemonic("HasItem"), false);
  assert.deepEqual(
    scriptItemGrants({
      Mnemonics: [
        { mnemonic: "GetItem", operands: { iValues: [0, 90, 3] } },
        { mnemonic: "GetItem", operands: { iValues: [0, 90, 3] } },
      ],
    }),
    [{ contentId: 90, contentNum: 3 }],
  );
});

void test("off-map reward duplicates collapse to an entity or event cell and count omissions", async () => {
  const scripts = ["sc_reward_a", "sc_reward_b", "sc_reward_c"].map((name, index) => ({
    file: `${name}.json`,
    value: { Mnemonics: [{ mnemonic: "GetItem", operands: { iValues: [90 + index, 1] } }] },
  }));
  const entity = {
    layers: [
      {
        objects: [
          tileObject("测试壶甲", [-2, 3], 9, { script_id: 301 }),
          tileObject("测试壶乙", [5, 2], 9, { script_id: 301 }),
          tileObject("测试壶丙", [-2, 3], 9, { script_id: 302 }),
          tileObject("测试壶丁", [-2, 3], 9, { script_id: 303 }),
        ],
      },
    ],
  };
  const event = {
    layers: [{ objects: [tileObject("sc_reward_b", [7, 3], 2, { script_id: 302 })] }],
  };
  const parsed = parseSubmap({
    map: await fixtureMap(),
    entity,
    events: [{ file: "ev_e_reward.json", value: event }],
    collision: {
      layers: [
        {
          name: "GroundCollision",
          type: "tilelayer",
          width: 10,
          height: 5,
          data: Array.from({ length: 50 }, () => 0),
        },
      ],
    },
    damage: null,
    hiddenPassage: null,
    jumpScripts: scripts,
    scriptNames: new Map([
      [301, "sc_reward_a"],
      [302, "sc_reward_b"],
      [303, "sc_reward_c"],
    ]),
  });
  assert.deepEqual(
    parsed.hiddenItems.map((item) => [item.script, item.contentId, item.cell]),
    [
      ["sc_reward_a", 90, [5, 2]],
      ["sc_reward_b", 91, [7, 3]],
    ],
  );
  assert.equal(parsed.hiddenItemSkipped, 1);
});
