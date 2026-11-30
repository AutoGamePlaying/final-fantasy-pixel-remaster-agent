/**
 * Self-made map files and GameData for the cross-map travel tests. No exported game data is
 * used; every exit, landing, collision row and world zone here is invented for the test.
 */

import { parseGameMapFile, type GameData, type GameMapFile } from "../../../../src/data/index.ts";
import { buildIndexes } from "../../../../src/data/query/indexes.ts";
import type { StaticTables } from "../../../../src/data/query/static.ts";

const EMPTY_STATIC_TABLES: StaticTables = {
  encounters: [],
  items: [],
  magic: [],
  maps: [],
  monsters: [],
  shops: [],
  treasures: [],
};

export function makeMap(id: number, fields: Record<string, unknown> = {}): GameMapFile {
  const parsed = parseGameMapFile({
    id,
    name: `TravelMap_${id}`,
    title: null,
    packageName: `Travel_${id}`,
    assetName: `travel_${id}`,
    titleKey: null,
    areaId: null,
    saveAvailable: null,
    width: null,
    height: null,
    chests: [],
    exits: [],
    events: [],
    jumps: [],
    npcs: [],
    hiddenItems: [],
    hiddenItemSkipped: 0,
    savePoints: [],
    restorePoints: [],
    moveAreas: [],
    collision: [],
    damage: [],
    hiddenPassages: [],
    toLayers: [],
    unresolved: [],
    ...fields,
  });
  if (parsed === null) throw new Error(`测试地图 ${id} 解析失败`);
  return parsed;
}

function ground(rows: readonly string[]): readonly {
  name: string;
  width: number;
  height: number;
  rows: string[];
}[] {
  return [
    {
      name: "GroundCollision",
      width: rows[0]?.length ?? 0,
      height: rows.length,
      rows: [...rows],
    },
  ];
}

function exit(
  cell: readonly [number, number],
  toMap: number,
  toPoint: number | null,
  name = "",
  kind: "goto" | "world" | "event" = "goto",
  fields: Record<string, unknown> = {},
): Record<string, unknown> {
  return { cell, name, toMap, toPoint, kind, ...fields };
}

function point(id: number, cell: readonly [number, number]): Record<string, unknown> {
  return { id, cell, layer: 1 };
}

/** The world map: two land blocks (x0-1, x5) joined by a sea road (x2-4). */
export function travelWorld(fields: Record<string, unknown> = {}): GameMapFile {
  return makeMap(1, {
    world: {
      width: 6,
      height: 1,
      terrain: ["3,3,16,16,16,4"],
      modes: { walk: ["110001"], ship: ["001110"], drake: ["111111"] },
      points: [
        { point: 1, cell: [0, 0], name: "world arrival" },
        { point: 2, cell: [2, 0], name: "sea arrival" },
      ],
    },
    // The entrance name says nothing about the vehicle; only requiresVehicle does.
    exits: [
      exit([5, 0], 20, 1, "港", "goto", { allowedTransport: ["walk"] }),
      exit([5, 0], 21, 1, "港口の入口", "world", { requiresVehicle: "ship" }),
      exit([5, 0], 22, 1, "水陆两用入口", "event", {
        allowedTransport: ["walk", "ship"],
        vehicleAfterExit: "ship",
      }),
    ],
    ...fields,
  });
}

export function travelGameData(): GameData {
  const maps = [
    travelWorld(),
    // 10 is split by the wall column x2; the same-map detour leaves by 11 and comes back.
    makeMap(10, {
      collision: ground(["00100", "00100"]),
      points: [point(1, [0, 0]), point(2, [4, 0])],
      exits: [exit([0, 0], 11, 1), exit([1, 0], 12, 1), exit([1, 1], 12, 2)],
    }),
    makeMap(11, {
      collision: ground(["000"]),
      points: [point(1, [0, 0])],
      exits: [exit([0, 0], 10, 2)],
    }),
    // 12 is split too; only the entrance landing on (4,0) can reach the goal (4,0).
    makeMap(12, {
      collision: ground(["00100", "00100"]),
      points: [point(1, [0, 0]), point(2, [4, 0])],
    }),
    makeMap(20, {
      collision: ground(["000"]),
      points: [point(1, [1, 0])],
    }),
    makeMap(21, {
      collision: ground(["000"]),
      points: [point(1, [1, 0])],
    }),
    makeMap(22, {
      collision: ground(["000"]),
      points: [point(1, [1, 0])],
    }),
    // 23 leaves to the world map at its arrival point (0,0).
    makeMap(23, {
      collision: ground(["000"]),
      points: [point(1, [0, 0])],
      exits: [exit([0, 0], 1, null, "world exit", "world")],
      worldExits: [{ to: 1, point: 1 }],
    }),
    // 26 is the goal map; 27 lands in its west half, 28 in the east half.
    makeMap(26, {
      collision: ground(["00100"]),
      points: [point(1, [0, 0]), point(2, [4, 0])],
    }),
    makeMap(27, {
      collision: ground(["000"]),
      points: [point(1, [0, 0])],
      exits: [exit([0, 0], 26, 1)],
    }),
    makeMap(28, {
      collision: ground(["000"]),
      points: [point(1, [0, 0])],
      exits: [exit([0, 0], 26, 2)],
    }),
    makeMap(29, {
      collision: ground(["000"]),
      points: [point(1, [0, 0])],
      exits: [exit([0, 0], 27, 1), exit([1, 0], 28, 1)],
    }),
    // 30 -> 31 -> 33 is the planned route; 31's exit actually lands on 32.
    makeMap(30, {
      collision: ground(["000"]),
      points: [point(1, [0, 0])],
      exits: [exit([0, 0], 31, 1)],
    }),
    makeMap(31, {
      collision: ground(["000"]),
      points: [point(1, [0, 0])],
      exits: [exit([0, 0], 33, 1)],
    }),
    makeMap(32, {
      collision: ground(["000"]),
      points: [point(1, [0, 0])],
      exits: [exit([0, 0], 33, 1)],
    }),
    makeMap(33, {
      collision: ground(["000"]),
      points: [point(1, [0, 0])],
    }),
    // 40 leaves onto the world map's sea point and its script puts the party on a ship.
    makeMap(40, {
      collision: ground(["000"]),
      points: [point(1, [0, 0])],
      exits: [exit([0, 0], 1, 2, "船で出る", "world", { vehicleAfterExit: "ship" })],
      worldExits: [{ to: 1, point: 2 }],
    }),
    // 50-52 are joined only by script-driven map changes.
    makeMap(50, {
      collision: ground(["000"]),
      points: [point(1, [0, 0])],
    }),
    makeMap(51, {
      collision: ground(["000"]),
      points: [point(1, [0, 0])],
    }),
    makeMap(52, {
      collision: ground(["000"]),
      points: [point(1, [0, 0])],
    }),
    // 35 is split with no other map entering its east half: a detour with no entrance.
    makeMap(35, {
      collision: ground(["00100"]),
      points: [point(1, [0, 0]), point(2, [4, 0])],
    }),
    // 60's only exit allows the bird (list without walking); 61 is where it leads.
    makeMap(60, {
      collision: ground(["00000"]),
      points: [point(1, [0, 0])],
      exits: [
        exit([4, 0], 61, 1, "骑鸟出口", "goto", {
          allowedTransport: ["chocobo"],
          requiresVehicle: "chocobo",
        }),
      ],
    }),
    makeMap(61, {
      collision: ground(["000"]),
      points: [point(1, [0, 0])],
    }),
    // 62's only exit allows walking; a party on a bird must get off first.
    makeMap(62, {
      collision: ground(["00000"]),
      points: [point(1, [0, 0])],
      exits: [exit([4, 0], 63, 1, "只能步行", "goto", { allowedTransport: ["walk"] })],
    }),
    makeMap(63, {
      collision: ground(["000"]),
      points: [point(1, [0, 0])],
    }),
    // 64 has a step trigger that only fires while riding the bird.
    makeMap(64, {
      collision: ground(["00000"]),
      points: [point(1, [0, 0])],
      events: [
        {
          file: "ev_test.json",
          name: "骑鸟触发",
          cell: [4, 0],
          rect: { x1: 4, y1: 0, x2: 4, y2: 0 },
          scriptId: 1,
          objectType: 2,
          entityId: 1,
          solid: null,
          encounterGroupId: null,
          monsterIds: null,
          layer: null,
          condition: [],
          inline: false,
          allowedTransport: ["chocobo"],
          requiresVehicle: "chocobo",
        },
      ],
    }),
    // 65's allow-list includes walking, so it is not a vehicle-only entrance.
    makeMap(65, {
      collision: ground(["00000"]),
      points: [point(1, [0, 0])],
      exits: [
        exit([4, 0], 66, 1, "徒步或骑鸟", "goto", {
          allowedTransport: ["walk", "chocobo"],
        }),
      ],
    }),
    makeMap(66, {
      collision: ground(["000"]),
      points: [point(1, [0, 0])],
    }),
    // 70 has a 3 (HALF_RIGHT) and a 5 (HALF_LEFT) on row 0. A party on GroundCollision's
    // height 1 must walk around the walled sides, not treat either cell as a wall.
    makeMap(70, {
      collision: ground(["00350", "00000"]),
      points: [point(1, [0, 0]), point(2, [4, 0])],
      exits: [exit([4, 0], 71, 1, "半墙后的出口", "goto")],
    }),
    makeMap(71, {
      collision: ground(["000"]),
      points: [point(1, [0, 0])],
    }),
  ];
  return buildIndexes(
    "travel-fixture",
    {
      maps,
      items: [],
      summary: { game: "travel-fixture", maps: maps.length },
    },
    EMPTY_STATIC_TABLES,
  );
}

/** Collision rows by map, for a fake bridge that follows the party. */
export const TRAVEL_COLLISION: ReadonlyMap<number, readonly string[]> = new Map([
  [10, ["00100", "00100"]],
  [11, ["000"]],
  [12, ["00100", "00100"]],
  [20, ["000"]],
  [21, ["000"]],
  [23, ["000"]],
  [26, ["00100"]],
  [27, ["000"]],
  [28, ["000"]],
  [29, ["000"]],
  [30, ["000"]],
  [31, ["000"]],
  [32, ["000"]],
  [33, ["000"]],
  [35, ["00100"]],
  [40, ["000"]],
  [50, ["000"]],
  [51, ["000"]],
  [52, ["000"]],
  [70, ["00350", "00000"]],
  [71, ["000"]],
]);
