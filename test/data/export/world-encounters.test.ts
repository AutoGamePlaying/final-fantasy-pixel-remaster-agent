import assert from "node:assert/strict";
import test from "node:test";
import {
  buildWorldEncounterExport,
  footAttributeId,
  parseEncounterGrid,
  parseMonsterPartySlots,
  parseNonEncountAreas,
  parseWorldEncounters,
} from "../../../src/data/index.ts";

void test("the foot attribute packs 1..32 directly and 33..64 as 32 + foot", () => {
  assert.equal(footAttributeId(0), 0);
  assert.equal(footAttributeId(5), 5);
  assert.equal(footAttributeId(32), 32);
  assert.equal(footAttributeId(33), 1);
  assert.equal(footAttributeId(64), 32);
  assert.equal(footAttributeId(65), 0);
});

void test("encounter grids keep cells[y * width + x] and the area feet stay in column order", () => {
  const grid = parseEncounterGrid(
    { width: 3, height: 2, cells: [400, 401, 401, 402, 402, 402] },
    4,
  );
  assert.deepEqual(grid, { id: 4, width: 3, height: 2, rows: ["400,401,401", "402,402,402"] });
  const exported = buildWorldEncounterExport({
    game: "ff5",
    grids: [grid],
    maps: [
      {
        mapId: 1,
        gridId: 4,
        width: 3,
        height: 2,
        values: [5, 17, 33, 64, 0, 5],
        nonEncountAreas: [{ x1: 1, y1: 0, x2: 2, y2: 0 }],
      },
    ],
    areas: [
      {
        id: 9,
        gridNumber: 400,
        feet: [
          { foot: 1, monsterSetId: 30 },
          { foot: 5, monsterSetId: 0 },
        ],
      },
    ],
    monsterSets: [{ id: 30, slots: [{ partyId: 800, rate: 7 }] }],
    monsterParties: parseMonsterPartySlots(
      "id,monster1,monster2,monster3,get_ap\n800,71,72,71,4\n",
    ),
  });
  assert.deepEqual(exported.maps[0]?.feet, ["5,17,1", "32,0,5"]);
  assert.deepEqual(exported.maps[0].nonEncountAreas, [{ x1: 1, y1: 0, x2: 2, y2: 0 }]);
  assert.deepEqual(exported.areas[0]?.feet[0]?.groups, [
    { partyId: 800, weight: 7, monsterIds: [71, 72, 71] },
  ]);
  const parsed = parseWorldEncounters(exported, "ff5");
  assert.equal(parsed.grids.get(4)?.cells[1], 401);
  assert.equal(parsed.areas.get(400)?.feet[0]?.groups[0]?.monsterIds[1], 72);
  assert.deepEqual(parsed.maps.get(1)?.nonEncountAreas, [{ x1: 1, y1: 0, x2: 2, y2: 0 }]);
});

void test("NonEncountArea object_type 23 becomes an inclusive cell rectangle", () => {
  const areas = parseNonEncountAreas({
    layers: [
      {
        objects: [
          {
            x: 16,
            y: 32,
            width: 32,
            height: 16,
            properties: [{ name: "object_type", value: 23 }],
          },
          { x: 0, y: 0, width: 16, height: 16, properties: [{ name: "object_type", value: 13 }] },
        ],
      },
    ],
  });
  assert.deepEqual(areas, [{ x1: 1, y1: 2, x2: 2, y2: 2 }]);
});
