import assert from "node:assert/strict";
import test from "node:test";
import {
  gameMapFileFromParsed,
  parseEntity,
  parseEntityEvents,
  parseEventExits,
  parseGameMapFile,
  parseSubmap,
  parseTransportationKinds,
  parseTransportationModes,
  type NamedJsonFile,
} from "../../../src/data/index.ts";
import { tileObject } from "./helpers.ts";

const SCRIPT_NAMES = new Map([
  [1, "sc_ship_exit"],
  [2, "sc_plain_exit"],
]);

const CSV = ["id,type_id", "1,1", "2,2", "3,11", "4,7", "6,8"].join("\n");
const KINDS = parseTransportationModes(CSV);

const SCRIPTS: readonly NamedJsonFile[] = [
  {
    file: "sc_ship_exit.json",
    value: {
      Name: "sc_ship_exit",
      Mnemonics: [
        { mnemonic: "SetVehicle", operands: { iValues: [2, 1, 0, 0], sValues: [] } },
        { mnemonic: "ChangeMap", operands: { iValues: [9, 1], sValues: [] } },
      ],
    },
  },
  {
    file: "sc_plain_exit.json",
    value: {
      Name: "sc_plain_exit",
      Mnemonics: [{ mnemonic: "Exit", operands: { iValues: [], sValues: [] } }],
    },
  },
];

function entityWith(objects: readonly Record<string, unknown>[]): unknown {
  return { layers: [{ name: "Objects", type: "objectgroup", objects }] };
}

void test("transportation.csv type 1 is walking while parseTransportationKinds keeps vehicles only", () => {
  assert.deepEqual(
    [...KINDS],
    [
      [1, "walk"],
      [2, "ship"],
      [3, "chocobo"],
      [4, "drake"],
      [6, "airship"],
    ],
  );
  assert.deepEqual(
    [...parseTransportationKinds(CSV)],
    [
      [2, "ship"],
      [3, "chocobo"],
      [4, "drake"],
      [6, "airship"],
    ],
  );
});

void test("a SetVehicle script records the ride after the exit, not an entrance requirement", () => {
  const entity = entityWith([
    tileObject("测试船入口", [4, 2], 3, { map_id: 9, point_id: 1, script_id: 1 }, 10),
    tileObject("普通出口", [5, 2], 3, { map_id: 9, point_id: 2, script_id: 2 }, 11),
  ]);
  const parsed = parseEntity(entity, undefined, {
    transportationKinds: KINDS,
    scriptNames: SCRIPT_NAMES,
    scripts: SCRIPTS,
  });
  const ship = parsed.exits.find((exit) => exit.name === "测试船入口");
  const plain = parsed.exits.find((exit) => exit.name === "普通出口");
  assert.ok(ship);
  assert.ok(plain);
  assert.equal(ship.requiresVehicle, undefined, "a script effect is not an entrance condition");
  assert.equal(ship.vehicleAfterExit, "ship");
  assert.equal(ship.vehicleSource, "script");
  assert.equal(plain.requiresVehicle, undefined);
  assert.equal(plain.vehicleAfterExit, undefined);
  assert.equal(plain.toMap, 9);
});

void test("a script-only event exit gets vehicleAfterExit, never requiresVehicle", () => {
  const exits = parseEventExits(
    entityWith([tileObject("事件出口", [6, 2], 2, { script_id: 1 }, 30)]),
    SCRIPT_NAMES,
    [{ name: "sc_ship_exit", value: SCRIPTS[0]?.value }],
    KINDS,
  );
  assert.deepEqual(exits, [
    {
      cell: [6, 2],
      name: "事件出口",
      toMap: 9,
      toPoint: 1,
      kind: "event",
      vehicleAfterExit: "ship",
      vehicleSource: "script",
    },
  ]);
});

void test("target_transportation_ids keeps walking in the allow-list and never requires the bird", () => {
  const entity = entityWith([
    tileObject(
      "任意名字的ワールドマップ出口",
      [7, 3],
      2,
      { target_transportation_ids: "1,3", script_id: 2 },
      20,
    ),
  ]);
  const exits = parseSubmap({
    map: {
      id: 8,
      name: "Map_Test",
      assetName: "map_test",
      packageName: "Map_Test",
      titleKey: null,
      areaId: null,
      saveAvailable: null,
      monsterSetId: null,
      encountAreaGridId: null,
    },
    entity,
    collision: null,
    damage: null,
    hiddenPassage: null,
    events: [],
    scriptNames: SCRIPT_NAMES,
    scripts: SCRIPTS,
    transportationKinds: KINDS,
  }).exits;
  assert.deepEqual(exits, [
    {
      cell: [7, 3],
      name: "任意名字的ワールドマップ出口",
      toMap: 1,
      toPoint: null,
      kind: "world",
      allowedTransport: ["walk", "chocobo"],
    },
  ]);
});

void test("a one-vehicle allow-list without walking still exports requiresVehicle", () => {
  const parsed = parseEntity(
    entityWith([
      tileObject("只能骑鸟", [3, 3], 3, { map_id: 9, target_transportation_ids: "3" }, 30),
      tileObject("只能步行", [4, 3], 3, { map_id: 9, target_transportation_ids: "1" }, 31),
    ]),
    undefined,
    { transportationKinds: KINDS },
  );
  const bird = parsed.exits.find((exit) => exit.name === "只能骑鸟");
  const walk = parsed.exits.find((exit) => exit.name === "只能步行");
  assert.ok(bird);
  assert.ok(walk);
  assert.deepEqual(bird.allowedTransport, ["chocobo"]);
  assert.equal(bird.requiresVehicle, "chocobo");
  assert.deepEqual(walk.allowedTransport, ["walk"]);
  assert.equal(walk.requiresVehicle, undefined);
});

void test("an unreadable id keeps the allow-list unrepresentable instead of guessing", () => {
  const parsed = parseEntity(
    entityWith([
      tileObject(
        "名单里有不认识的 id",
        [5, 3],
        3,
        { map_id: 9, target_transportation_ids: "2,99" },
        32,
      ),
    ]),
    undefined,
    { transportationKinds: KINDS },
  );
  assert.equal(parsed.exits[0]?.allowedTransport, undefined);
  assert.equal(parsed.exits[0]?.requiresVehicle, undefined);
});

void test("an event trigger object keeps its own allow-list", () => {
  const events = parseEntityEvents(
    entityWith([
      tileObject("哥布林触发", [9, 4], 2, { script_id: 2, target_transportation_ids: "3" }, 40),
    ]),
    { transportationKinds: KINDS },
  );
  const event = events[0];
  assert.ok(event);
  assert.deepEqual(event.allowedTransport, ["chocobo"]);
  assert.equal(event.requiresVehicle, "chocobo");
});

void test("an object requirement and a script ride are exported as different fields", () => {
  const entity = entityWith([
    tileObject(
      "乘船入口",
      [2, 1],
      3,
      { map_id: 9, point_id: 1, target_transportation_ids: "1,3", script_id: 1 },
      1,
    ),
  ]);
  const parsed = parseEntity(entity, undefined, {
    transportationKinds: KINDS,
    scriptNames: SCRIPT_NAMES,
    scripts: SCRIPTS,
  });
  const exit = parsed.exits[0];
  assert.ok(exit);
  assert.deepEqual(exit.allowedTransport, ["walk", "chocobo"]);
  assert.equal(
    exit.requiresVehicle,
    undefined,
    "walking is allowed, so the object property is not a requirement",
  );
  assert.equal(exit.vehicleAfterExit, "ship", "the script only says what ride follows");
  assert.equal(exit.vehicleSource, "script");
});

void test("exported exit JSON keeps the allow-list and requiresVehicle, older files need neither", () => {
  const parsed = parseEntity(
    entityWith([
      tileObject(
        "乘船入口",
        [1, 1],
        3,
        { map_id: 9, point_id: 1, target_transportation_ids: "2" },
        1,
      ),
    ]),
    undefined,
    { transportationKinds: KINDS },
  );
  const file = gameMapFileFromParsed(
    {
      map: {
        id: 8,
        name: "Map_Test",
        assetName: "map_test",
        packageName: "Map_Test",
        titleKey: null,
        areaId: null,
        saveAvailable: null,
        monsterSetId: null,
        encountAreaGridId: null,
      },
      ...parsed,
      events: [],
      hiddenItems: [],
      hiddenItemSkipped: 0,
      jumps: [],
      jumpSkipped: [],
      collision: [],
      damage: [],
      hiddenPassages: [],
      worldExits: [],
    },
    { ja: null, en: null, zhc: null },
  );
  const exportValue = JSON.parse(JSON.stringify(file)) as unknown;
  const loaded = parseGameMapFile(exportValue);
  const loadedExit = loaded?.exits[0];
  assert.ok(loadedExit);
  assert.deepEqual(loadedExit.allowedTransport, ["ship"]);
  assert.equal(loadedExit.requiresVehicle, "ship");

  const old = parseGameMapFile({
    id: 8,
    exits: [{ cell: [0, 0], name: "旧", toMap: 9, toPoint: 1, kind: "goto" }],
  });
  assert.equal(old?.exits[0]?.requiresVehicle, undefined);
  assert.equal(old?.exits[0]?.allowedTransport, undefined);
});

void test("vehicleAfterExit and vehicleSource survive an export round trip", () => {
  const parsed = parseEntity(
    entityWith([tileObject("上船出口", [3, 1], 3, { map_id: 9, point_id: 2, script_id: 1 }, 2)]),
    undefined,
    { transportationKinds: KINDS, scriptNames: SCRIPT_NAMES, scripts: SCRIPTS },
  );
  const file = gameMapFileFromParsed(
    {
      map: {
        id: 8,
        name: "Map_Test",
        assetName: "map_test",
        packageName: "Map_Test",
        titleKey: null,
        areaId: null,
        saveAvailable: null,
        monsterSetId: null,
        encountAreaGridId: null,
      },
      ...parsed,
      events: [],
      hiddenItems: [],
      hiddenItemSkipped: 0,
      jumps: [],
      jumpSkipped: [],
      collision: [],
      damage: [],
      hiddenPassages: [],
      worldExits: [],
    },
    { ja: null, en: null, zhc: null },
  );
  const loaded = parseGameMapFile(JSON.parse(JSON.stringify(file)) as unknown);
  const loadedExit = loaded?.exits[0];
  assert.ok(loadedExit);
  assert.equal(loadedExit.requiresVehicle, undefined);
  assert.equal(loadedExit.vehicleAfterExit, "ship");
  assert.equal(loadedExit.vehicleSource, "script");
});
