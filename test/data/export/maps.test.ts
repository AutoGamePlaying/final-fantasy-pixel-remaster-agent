import assert from "node:assert/strict";
import test from "node:test";
import {
  buildWorldMap,
  isWorldMapResource,
  npcInteractionCells,
  objectCell,
  objectRect,
  parseAttributeLayer,
  parseCollisionLayers,
  parseEntity,
  parseGameMapFile,
  parseMonsterParties,
  parsePackageEntityLayers,
  parseScriptNames,
  parseSubmap,
  parseTransportationGroups,
  parseTreasureBoxCsv,
  parseValueLayers,
  parseWorldArrivals,
  parseWorldExitScripts,
  type NamedJsonFile,
} from "../../../src/data/index.ts";
import { fixtureJson, fixtureMap, fixturePackageScripts, fixtureText } from "./helpers.ts";

void test("gid objects use bottom-left cells and rectangles use inclusive top-left spans", () => {
  const gid = { gid: 7, x: 64, y: 80, width: 16, height: 16 };
  assert.deepEqual(objectCell(gid), [4, 4]);
  assert.deepEqual(objectRect(gid), { x1: 4, y1: 4, x2: 4, y2: 4 });
  const rectangle = { x: 32, y: 48, width: 48, height: 32 };
  assert.deepEqual(objectCell(rectangle), [2, 3]);
  assert.deepEqual(objectRect(rectangle), { x1: 2, y1: 3, x2: 4, y2: 4 });
});

void test("recursive Tiled layers retain collision values and sparse non-zero value cells", async () => {
  assert.deepEqual(
    parseCollisionLayers(await fixtureJson("Res/Map/Map_70001/Map_70001/collision.json")),
    [{ name: "GroundCollision", width: 10, height: 5, rows: Array(5).fill("0000000000") }],
  );
  assert.deepEqual(
    parseValueLayers(await fixtureJson("Res/Map/Map_70001/Map_70001/damage.json"))[0]?.cells,
    [[2, 3, 2]],
  );
  assert.deepEqual(
    parseValueLayers(await fixtureJson("Res/Map/Map_70001/Map_70001/hidden_passage.json"))[0]
      ?.cells,
    [[3, 3, 1]],
  );
});

void test("entities expose chests, hidden treasure, exits, clerks, points and move areas", async () => {
  const entity = await fixtureJson("Res/Map/Map_70001/Map_70001/entity_default.json");
  const types = parseTreasureBoxCsv(await fixtureText("Data/Master/treasure_box.csv"));
  const parsed = parseEntity(entity, types);
  assert.deepEqual(
    parsed.chests.map((chest) => [chest.cell, chest.contentId, chest.hidden]),
    [
      [[2, 2], 101, false],
      [[4, 2], 102, true],
    ],
  );
  assert.deepEqual(parsed.exits[0], {
    cell: [5, 2],
    name: "测试门",
    toMap: 2,
    toPoint: 7,
    kind: "goto",
  });
  assert.deepEqual(parsed.npcs[0], {
    cell: [1, 2],
    name: "测试店员",
    objectType: 17,
    file: "entity_default.json",
    entityId: 31,
    messageKey: null,
    scriptId: null,
    shopId: 9,
  });
  assert.deepEqual(
    parsed.savePoints.map((point) => point.cell),
    [[0, 1]],
  );
  assert.deepEqual(
    parsed.restorePoints.map((point) => point.cell),
    [[1, 1]],
  );
  assert.deepEqual(parsed.moveAreas[0]?.rect, { x1: 6, y1: 2, x2: 7, y2: 3 });
  assert.deepEqual(parsed.toLayers, [{ cell: [6, 1], layer: 2 }]);
  assert.deepEqual(
    parsed.unresolved.map((entry) => entry.reason),
    ["缺少 object_type"],
  );
});

void test("parseEntity excludes unscripted object_type 10 bed sprites and PointIn markers from restorePoints", () => {
  const entity = {
    layers: [
      {
        name: "GroundObject",
        type: "objectgroup",
        objects: [
          {
            gid: 1,
            x: 16,
            y: 32,
            width: 16,
            height: 16,
            name: "ベッド頭(左)",
            properties: [
              { name: "object_type", value: 10 },
              { name: "action_id", value: 0 },
              { name: "script_id", value: 0 },
              { name: "collision", value: false },
              { name: "accept_action_direction", value: 15 },
            ],
          },
          {
            gid: 2,
            x: 32,
            y: 32,
            width: 16,
            height: 16,
            name: "休憩所",
            properties: [
              { name: "object_type", value: 0 },
              { name: "object_id", value: 1 },
            ],
          },
          {
            gid: 3,
            x: 48,
            y: 32,
            width: 16,
            height: 16,
            name: "少し眠る",
            properties: [
              { name: "object_type", value: 5 },
              { name: "action_id", value: 2 },
              { name: "script_id", value: 718 },
              { name: "collision", value: true },
              { name: "accept_action_direction", value: 4 },
            ],
          },
          {
            gid: 4,
            x: 64,
            y: 32,
            width: 16,
            height: 16,
            name: "sc_test:休息できる",
            properties: [
              { name: "object_type", value: 2 },
              { name: "action_id", value: 2 },
              { name: "script_id", value: 901 },
            ],
          },
        ],
      },
    ],
  };
  const parsed = parseEntity(entity);
  assert.deepEqual(parsed.restorePoints, [
    { cell: [3, 1], name: "少し眠る", objectType: 5, acceptActionDirection: 4 },
    { cell: [4, 1], name: "sc_test:休息できる", objectType: 2 },
  ]);
});

void test("a submap combines hidden script items, events, boss parties and duplicate NPCs", async () => {
  const directory = "Res/Map/Map_70001/Map_70001";
  const scripts: NamedJsonFile[] = [];
  for (const name of ["sc_test_item", "sc_test_event", "sc_test_boss"]) {
    scripts.push({ file: `${name}.json`, value: await fixtureJson(`${directory}/${name}.json`) });
  }
  const parsed = parseSubmap({
    map: await fixtureMap(),
    entity: await fixtureJson(`${directory}/entity_default.json`),
    treasureTypes: parseTreasureBoxCsv(await fixtureText("Data/Master/treasure_box.csv")),
    collision: await fixtureJson(`${directory}/collision.json`),
    damage: await fixtureJson(`${directory}/damage.json`),
    hiddenPassage: await fixtureJson(`${directory}/hidden_passage.json`),
    events: [{ file: "ev_e_9001.json", value: await fixtureJson(`${directory}/ev_e_9001.json`) }],
    inlineEvents: parsePackageEntityLayers(
      await fixtureJson("Res/Map/Map_70001/package.json"),
      "Map_70001",
    ),
    packageScripts: await fixturePackageScripts("Res/Map/Map_70001/package.json"),
    jumpScripts: scripts,
    scriptNames: parseScriptNames(await fixtureText("Data/Master/script.csv")),
    monsterParties: new Map(
      parseMonsterParties(await fixtureText("Data/Master/monster_party.csv")).map((party) => [
        party.id,
        party.monsterIds,
      ]),
    ),
  });
  assert.equal(parsed.width, 10);
  assert.equal(parsed.height, 5);
  assert.deepEqual(parsed.hiddenItems, [
    { cell: [4, 2], contentId: 102, contentNum: null, flagId: 501, script: null },
    { cell: [3, 1], contentId: 102, contentNum: 2, flagId: null, script: "sc_test_item" },
  ]);
  assert.equal(parsed.events.length, 4);
  const boss = parsed.events.find((event) => event.objectType === 10);
  assert.ok(boss);
  assert.deepEqual(boss.monsterIds, [71, 72]);
  assert.equal(boss.encounterGroupId, 800);
  assert.equal(boss.solid, true, "the object's own collision property is exported");
  const stepped = parsed.events.find((event) => event.objectType === 2);
  assert.equal(stepped?.solid, null, "a stepped event region does not set collision");
  assert.equal(parsed.npcs.length, 1);
  const inline = parsed.events.find((event) => event.inline);
  assert.deepEqual(inline?.condition, [{ flag: "ScenarioFlagTest", index: 4, value: 1 }]);
  assert.ok(
    parsed.exits.some(
      (exit) => exit.kind === "event" && exit.toMap === 12 && exit.layer === "ev_e_9101",
    ),
  );
});

void test("world attributes become per-mode rows and arrivals and ChangeMap points stay numeric", async () => {
  const attribute = parseAttributeLayer(
    await fixtureJson("Res/Map/Map_10090/Map_10090/attribute.json"),
  );
  assert.ok(attribute);
  const groups = parseTransportationGroups(
    await fixtureText("Data/Master/transportation_group.csv"),
  );
  const entity = await fixtureJson("Res/Map/Map_10090/Map_10090/entity_default.json");
  const world = buildWorldMap(attribute, groups, parseWorldArrivals(entity));
  assert.deepEqual(world.terrain, ["5,17,6", "6,5,17"]);
  assert.deepEqual(world.modes.walk, ["101", "110"]);
  assert.deepEqual(world.modes.ship, ["010", "001"]);
  assert.deepEqual(world.points, [{ point: 5, cell: [1, 1], name: "5:测试落脚点" }]);
  assert.deepEqual(
    parseWorldExitScripts(
      [
        {
          file: "sc_world.json",
          value: { Mnemonics: [{ mnemonic: "ChangeMap", operands: { iValues: [1, 5] } }] },
        },
      ],
      new Set([1]),
    ),
    [{ to: 1, point: 5 }],
  );
  assert.equal(isWorldMapResource(await fixtureMap("Map_10090")), true);
});

void test("world modes read 33..64 attributes as their foot while terrain keeps the raw value", () => {
  // Walse Tower's real landing cell is attribute 44 = 32 + 12 (the chocobo/landing foot).
  const world = buildWorldMap(
    { width: 2, height: 1, values: [44, 19] },
    new Map([
      [1, new Set([12])],
      [3, new Set([12])],
    ]),
    [],
  );

  assert.deepEqual(world.terrain, ["44,19"]);
  assert.deepEqual(world.modes.walk, ["10"]);
  assert.deepEqual(world.modes.chocobo, ["10"]);
});

void test("the unknown map reader preserves the complete export rather than a query subset", async () => {
  const directory = "Res/Map/Map_70001/Map_70001";
  const parsed = parseSubmap({
    map: await fixtureMap(),
    entity: await fixtureJson(`${directory}/entity_default.json`),
    collision: await fixtureJson(`${directory}/collision.json`),
    damage: null,
    hiddenPassage: null,
    events: [],
  });
  const value = JSON.parse(
    JSON.stringify({
      id: parsed.map.id,
      name: parsed.map.name,
      title: null,
      packageName: "Map_70001",
      assetName: "map_70001",
      titleKey: "MAP_TEST",
      areaId: 3,
      saveAvailable: true,
      width: 10,
      height: 5,
      chests: parsed.chests,
      exits: parsed.exits,
      events: parsed.events,
      jumps: [],
      npcs: parsed.npcs,
      hiddenItems: [],
      hiddenItemSkipped: 0,
      savePoints: parsed.savePoints,
      restorePoints: parsed.restorePoints,
      moveAreas: parsed.moveAreas,
      collision: parsed.collision,
      damage: [],
      hiddenPassages: [],
      toLayers: parsed.toLayers,
      unresolved: parsed.unresolved,
    }),
  ) as unknown;
  const map = parseGameMapFile(value);
  assert.ok(map);
  assert.equal(map.id, 7);
  assert.equal(map.toLayers[0]?.layer, 2);
  assert.equal(map.collision[0]?.rows.length, 5);
  assert.equal(parseGameMapFile({ id: "bad" }), null);
});

void test("off-screen NPC interaction cells come only from their own unique puppet SetPos", () => {
  const instruction = (mnemonic: string, iValues: number[], label = "") => ({
    mnemonic,
    label,
    operands: { iValues, rValues: [], sValues: [] },
  });
  const script = {
    Mnemonics: [
      instruction("SetPuppet", [0, 12, 2], "Puppet_0000"),
      instruction("Return", [], ""),
      instruction("SetPos", [4, 5, 0, 0, 0], "Puppet_0000_00"),
      instruction("Exit", [], ""),
      instruction("SetPuppet", [0, -1001, 5], "Puppet_0001"),
      instruction("SetPos", [8, 9, 0, 0, 0], "Puppet_0001_00"),
    ],
  };
  const npc = {
    cell: [-2, 2] as const,
    name: "测试坐骑",
    objectType: 6,
    file: "ev_test.json",
    entityId: 12,
    messageKey: null,
    scriptId: 14,
    shopId: null,
  };
  const scripts: NamedJsonFile[] = [{ file: "sc_test", value: script }];
  assert.deepEqual(
    npcInteractionCells([npc], scripts, new Map([[14, "sc_test"]]), { width: 20, height: 20 }),
    [{ ...npc, spawnCell: [-2, 2], cell: [4, 5] }],
  );
  assert.deepEqual(
    npcInteractionCells(
      [npc],
      [
        {
          file: "sc_test",
          value: {
            Mnemonics: [
              ...script.Mnemonics,
              instruction("SetPuppet", [0, 12, 7], "Puppet_0002"),
              instruction("SetPos", [7, 8, 0, 0, 0], "Puppet_0002_00"),
            ],
          },
        },
      ],
      new Map([[14, "sc_test"]]),
      { width: 20, height: 20 },
    ),
    [npc],
    "unbound or multiple positions must not be guessed",
  );
});
