/** Self-made map files and GameData for the walking-model tests; no exported game data is used. */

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
    name: `TestMap_${id}`,
    title: null,
    packageName: `Test_${id}`,
    assetName: `test_${id}`,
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

/** One world map with an arrival point at (0, 0). */
export function worldMap(id = 1, fields: Record<string, unknown> = {}): GameMapFile {
  return makeMap(id, {
    world: {
      width: 5,
      height: 1,
      terrain: ["3,3,3,3,3"],
      modes: { walk: ["11111"], ship: ["00000"] },
      points: [{ point: 1, cell: [0, 0], name: "测试到达点" }],
    },
    worldExits: [{ to: 2, point: 1 }],
    ...fields,
  });
}

/**
 * Static data for the tests: one generic indoor map per scenario plus a world map. The live
 * collision still comes from the fake bridge; only passages, jumps, damage and ToLayer cells
 * come from these files.
 */
export function moveGameData(): GameData {
  const maps = [
    makeMap(100),
    makeMap(101, { toLayers: [{ cell: [2, 0], layer: 1 }] }),
    makeMap(102),
    makeMap(103, {
      hiddenPassages: [{ name: "GroundHiddenPassage", width: 3, height: 3, cells: [[1, 1, 1]] }],
    }),
    makeMap(104, {
      jumps: [{ cell: [1, 0], kind: "touch", facing: "Right", land: [2, 0], script: "test-jump" }],
    }),
    makeMap(105),
    makeMap(106),
    makeMap(107),
    makeMap(108),
    makeMap(109, {
      damage: [{ name: "GroundDamage", width: 3, height: 3, cells: [[1, 1, 1]] }],
    }),
    makeMap(110, {
      events: [
        {
          file: "entity.json",
          name: "实心跳石",
          cell: [1, 1],
          rect: null,
          scriptId: 1,
          objectType: 5,
          entityId: 51,
          solid: true,
          encounterGroupId: null,
          monsterIds: null,
          layer: "entity_default",
          condition: null,
          inline: false,
        },
        {
          file: "entity.json",
          name: "踩格剧情",
          cell: [2, 1],
          rect: null,
          scriptId: 2,
          objectType: 2,
          entityId: 52,
          solid: null,
          encounterGroupId: null,
          monsterIds: null,
          layer: "entity_default",
          condition: null,
          inline: false,
        },
        {
          file: "entity.json",
          name: "条件不成立的实心事件",
          cell: [2, 2],
          rect: null,
          scriptId: 3,
          objectType: 5,
          entityId: 53,
          solid: true,
          encounterGroupId: null,
          monsterIds: null,
          layer: "entity_default",
          condition: null,
          inline: false,
        },
      ],
    }),
    makeMap(111, {
      events: [
        {
          file: "ev_test_solid.json",
          name: "方向限制实心机关",
          cell: [2, 2],
          rect: null,
          scriptId: 4,
          objectType: 5,
          entityId: 61,
          solid: true,
          encounterGroupId: null,
          monsterIds: null,
          layer: "ev_test_solid",
          condition: null,
          inline: false,
          acceptActionDirection: 1,
        },
        {
          file: "ev_test_solid.json",
          name: "实心动画物件",
          cell: [1, 2],
          rect: null,
          scriptId: 5,
          objectType: 10,
          entityId: 62,
          solid: true,
          encounterGroupId: null,
          monsterIds: null,
          layer: "ev_test_solid",
          condition: null,
          inline: false,
        },
      ],
      solids: [
        {
          entityId: 61,
          cell: [2, 2],
          name: "方向限制实心机关",
          objectType: 5,
          scriptId: 4,
          file: "ev_test_solid.json",
          layer: "ev_test_solid",
          acceptActionDirection: 1,
        },
        {
          entityId: 63,
          cell: [3, 2],
          name: "测试实心门碰撞",
          objectType: 5,
          scriptId: 0,
          file: "entity_default.json",
          layer: "entity_default",
        },
      ],
    }),
    worldMap(),
  ];
  return buildIndexes(
    "move-fixture",
    {
      maps,
      items: [],
      summary: { game: "move-fixture", maps: maps.length },
    },
    EMPTY_STATIC_TABLES,
  );
}
