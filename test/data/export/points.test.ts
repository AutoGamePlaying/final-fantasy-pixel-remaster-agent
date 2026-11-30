import assert from "node:assert/strict";
import test from "node:test";
import {
  gameMapFileFromParsed,
  parseEntity,
  parseEntityPoints,
  parsePackageEntityLayers,
  parseSubmap,
} from "../../../src/data/index.ts";
import { fixtureMap, tileObject } from "./helpers.ts";

void test("PointIn objects export their object id, cell, floor and direction", () => {
  const entity = {
    layers: [
      {
        name: "GroundObject",
        type: "objectgroup",
        objects: [
          tileObject("PointIn", [3, 4], 0, { object_id: 12, direction: 4 }),
          tileObject("3:测试村", [5, 1], 0, { object_id: 7, direction: 8 }),
        ],
      },
      {
        name: "UpperObject",
        type: "objectgroup",
        objects: [tileObject("PointIn", [2, 0], 0, { object_id: 20, direction: 2 })],
      },
    ],
  };
  assert.deepEqual(parseEntityPoints(entity), [
    { id: 12, cell: [3, 4], layer: 1, direction: 4 },
    { id: 7, cell: [5, 1], layer: 1, direction: 8 },
    { id: 20, cell: [2, 0], layer: 2, direction: 2 },
  ]);
  assert.deepEqual(parseEntity(entity).points, parseEntityPoints(entity));
});

void test("package inline PointIn objects join the map and exact duplicates collapse", async () => {
  const inline = {
    layers: [
      {
        name: "GroundObject",
        type: "objectgroup",
        objects: [
          tileObject("PointIn", [1, 1], 0, { object_id: 1, direction: 4 }),
          tileObject("PointIn", [1, 1], 0, { object_id: 1, direction: 4 }),
          tileObject("PointIn", [8, 2], 0, { object_id: 9, direction: 1 }),
        ],
      },
    ],
  };
  const inlineEvents = parsePackageEntityLayers(
    {
      map: [
        {
          name: "Map_70001",
          entity: [
            { name: "ev_e_9200", inline: Buffer.from(JSON.stringify(inline)).toString("base64") },
          ],
        },
      ],
    },
    "Map_70001",
  );
  const parsed = parseSubmap({
    map: await fixtureMap(),
    entity: {
      layers: [
        {
          name: "GroundObject",
          type: "objectgroup",
          objects: [tileObject("PointIn", [1, 1], 0, { object_id: 1, direction: 4 })],
        },
      ],
    },
    collision: null,
    damage: null,
    hiddenPassage: null,
    events: [],
    inlineEvents,
  });
  assert.deepEqual(parsed.points, [
    { id: 1, cell: [1, 1], layer: 1, direction: 4 },
    { id: 9, cell: [8, 2], layer: 1, direction: 1 },
  ]);
  const exported = gameMapFileFromParsed(parsed, { ja: null, en: null, zhc: null });
  assert.deepEqual(exported.points, parsed.points);
  assert.equal(Object.keys(exported).at(-1), "points");
});
