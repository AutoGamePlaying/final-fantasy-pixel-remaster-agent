/**
 * Self-made game data for the grind tests: one indoor map with two encounter rows, three
 * monsters (two in the area, one only elsewhere) and one blue-magic ability. No exported game
 * data is used; every id, name and weight is invented for the test.
 */

import { parseGameMapFile, type GameData, type GameMapFile } from "../../../../src/data/index.ts";
import { buildIndexes } from "../../../../src/data/query/indexes.ts";
import type { StaticTables } from "../../../../src/data/query/static.ts";
import type { MonsterMoveRow, MonsterRow } from "../../../../src/data/query/types.ts";

export const GRIND_MAP = 500;
export const GRIND_AREA = 7;
export const EMPTY_MAP = 501;
/** A self-made map carrying one stepped and one confirmed restore point for recovery tests. */
export const POINT_MAP = 502;
export const POINT_STEP_CELL = [3, 1] as const;
export const POINT_CONFIRM_CELL = [4, 1] as const;
export const SLIME_ID = 10;
export const GOBLIN_ID = 11;
export const SEA_SERPENT_ID = 12;
export const SLIME_BOOK = 101;
export const GOBLIN_BOOK = 102;
export const SERPENT_BOOK = 103;
export const BLUE_MAGIC_ID = 77;

function makeMap(id: number, fields: Record<string, unknown> = {}): GameMapFile {
  const parsed = parseGameMapFile({
    id,
    name: `GrindMap_${id}`,
    title: null,
    packageName: `grind_${id}`,
    assetName: `grind_${id}`,
    titleKey: null,
    areaId: GRIND_AREA,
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

function monster(
  id: number,
  bookId: number,
  name: string,
  moves: readonly MonsterMoveRow[] = [],
): MonsterRow {
  return {
    id,
    name,
    bookId,
    level: 1,
    hp: 10,
    mp: 0,
    weak: [],
    absorb: [],
    nullify: [],
    statusImmune: [],
    drops: [],
    steal: [],
    boss: false,
    scriptId: null,
    moves,
  };
}

export function grindGameData(): GameData {
  const pointEvent = (
    name: string,
    cell: readonly [number, number],
    objectType: number,
    scriptId: number,
    solid: boolean | null,
  ) => ({
    file: "ev_point.json",
    name,
    cell,
    rect: { x1: cell[0], y1: cell[1], x2: cell[0], y2: cell[1] },
    scriptId,
    objectType,
    entityId: scriptId,
    solid,
    encounterGroupId: null,
    monsterIds: null,
    layer: null,
    condition: null,
    inline: false,
  });
  const maps = [
    makeMap(GRIND_MAP),
    makeMap(EMPTY_MAP),
    makeMap(POINT_MAP, {
      restorePoints: [
        { cell: POINT_STEP_CELL, name: "踩上回复点", objectType: 2 },
        { cell: POINT_CONFIRM_CELL, name: "调查回复点", objectType: 5 },
      ],
      events: [
        pointEvent("踩上回复点", POINT_STEP_CELL, 2, 9001, null),
        pointEvent("调查回复点", POINT_CONFIRM_CELL, 5, 9002, true),
      ],
    }),
  ];
  const tables: StaticTables = {
    maps: [
      {
        id: GRIND_MAP,
        name: "GrindMap_500",
        areaId: GRIND_AREA,
        areaName: "测试区域",
        areaType: "field",
      },
      {
        id: EMPTY_MAP,
        name: "GrindMap_501",
        areaId: GRIND_AREA,
        areaName: "测试区域",
        areaType: "field",
      },
      {
        id: POINT_MAP,
        name: "GrindMap_502",
        areaId: GRIND_AREA,
        areaName: "测试区域",
        areaType: "field",
      },
    ],
    encounters: [
      {
        scope: "map",
        mapId: GRIND_MAP,
        areaId: GRIND_AREA,
        groupId: 1,
        weight: 100,
        monsterIds: [SLIME_ID, GOBLIN_ID],
      },
      {
        scope: "map",
        mapId: GRIND_MAP,
        areaId: GRIND_AREA,
        groupId: 2,
        weight: 20,
        monsterIds: [GOBLIN_ID],
      },
      // The sea serpent is only on a different map; targeting it on GRIND_MAP must fail early.
      {
        scope: "map",
        mapId: EMPTY_MAP,
        areaId: GRIND_AREA,
        groupId: 3,
        weight: 100,
        monsterIds: [SEA_SERPENT_ID],
      },
    ],
    items: [],
    magic: [
      {
        id: BLUE_MAGIC_ID,
        name: "测试青魔法",
        school: "BlueMagic",
        mp: 4,
        cures: [],
      },
      { id: 78, name: "测试白魔法", school: "WhiteMagic", mp: 4, cures: [] },
    ],
    monsters: [
      monster(SLIME_ID, SLIME_BOOK, "测试史莱姆"),
      monster(GOBLIN_ID, GOBLIN_BOOK, "测试哥布林", [
        {
          abilityId: BLUE_MAGIC_ID,
          name: "测试青魔法",
          blueMagic: true,
          conditions: [],
          rate: 100,
        },
      ]),
      monster(SEA_SERPENT_ID, SERPENT_BOOK, "测试海蛇"),
    ],
    shops: [],
    treasures: [],
  };
  return buildIndexes(
    "grind-fixture",
    { maps, items: [], summary: { game: "grind-fixture", maps: maps.length } },
    tables,
  );
}
