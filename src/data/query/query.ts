/**
 * Pure indexed lookups corresponding to runner/plan/types.ts reference keys, expressed only as
 * numbers, filenames and cells so data never imports runner. Missing and ambiguous keys never
 * select a nearest or first row. Name lookups are for display/manual debugging only: execution
 * code must resolve ids, not names (docs/migration-plan.md §2 principle 4).
 */

import {
  characterLevelFromGrowth,
  type CharacterLevelStats,
  type GameCharacter,
} from "../export/characters.ts";
import type { MonsterReward } from "../export/types.ts";
import type { FlagGraph, NpcDoorOpener } from "../script/index.ts";
import { eventBattleGroups } from "./event-battles.ts";
import { cellKey, entityKey, flagKey, pointKey } from "./indexes.ts";
import type {
  CellObjects,
  CellTuple,
  EncounterGroup,
  EncounterGroupOrigin,
  EncounterRow,
  WorldCellEncounter,
  GameData,
  GameItemDetails,
  GameMap,
  LocatedExit,
  LocatedPoint,
  MapChest,
  MapEvent,
  MapHiddenItem,
  MapNpc,
  MagicRow,
  MapPoint,
  MonsterRow,
  QueryList,
  QueryResult,
  ShopDetails,
  TrilingualNames,
} from "./types.ts";

function unique<T>(rows: readonly T[], description: string): QueryResult<T> {
  if (rows.length === 1) return { value: rows[0], reason: null };
  if (rows.length === 0) return { value: undefined, reason: `没有找到${description}。` };
  return {
    value: undefined,
    reason: `${description}有 ${rows.length} 条，引用键不唯一，不能任选一条。`,
  };
}

function nonEmpty<T>(values: readonly T[], description: string): QueryList<T> {
  return values.length > 0
    ? { values, reason: null }
    : { values, reason: `没有找到${description}。` };
}

/** MapReference: mapId resolves exactly one exported map. */
export function mapById(data: GameData, mapId: number): QueryResult<GameMap> {
  return unique(data.indexes.maps.get(mapId) ?? [], `地图 ${mapId}`);
}

/** EventReference: (mapId, file, entityId), with entityId scoped to that map layer. */
export function eventById(
  data: GameData,
  mapId: number,
  file: string,
  entityId: number,
): QueryResult<MapEvent> {
  const key = entityKey(mapId, file, entityId);
  return unique(data.indexes.events.get(key) ?? [], `地图 ${mapId} 的事件 ${file}#${entityId}`);
}

/** NpcReference: the same key as EventReference, but resolved only in the npcs array. */
export function npcById(
  data: GameData,
  mapId: number,
  file: string,
  entityId: number,
): QueryResult<MapNpc> {
  const key = entityKey(mapId, file, entityId);
  return unique(data.indexes.npcs.get(key) ?? [], `地图 ${mapId} 的 NPC ${file}#${entityId}`);
}

/** ChestReference: (mapId, flagId), restricted to non-hidden rows in chests. */
export function chestByFlag(data: GameData, mapId: number, flagId: number): QueryResult<MapChest> {
  const key = flagKey(mapId, flagId);
  return unique(data.indexes.chests.get(key) ?? [], `地图 ${mapId} 旗标 ${flagId} 的宝箱`);
}

/** HiddenItemReference flagged form: (mapId, flagId) in hiddenItems. */
export function hiddenItemByFlag(
  data: GameData,
  mapId: number,
  flagId: number,
): QueryResult<MapHiddenItem> {
  const key = flagKey(mapId, flagId);
  return unique(
    data.indexes.hiddenItemsByFlag.get(key) ?? [],
    `地图 ${mapId} 旗标 ${flagId} 的隐藏道具`,
  );
}

/** HiddenItemReference unflagged form: (mapId, cell), adding contentId if needed. */
export function hiddenItemAt(
  data: GameData,
  mapId: number,
  cell: CellTuple,
  contentId?: number,
): QueryResult<MapHiddenItem> {
  const rows = (data.indexes.hiddenItemsByCell.get(cellKey(mapId, cell)) ?? []).filter(
    (item) => item.flagId === null && (contentId === undefined || item.contentId === contentId),
  );
  const suffix = contentId === undefined ? "" : `、内容 ${contentId}`;
  return unique(rows, `地图 ${mapId} 格子 (${cell[0]},${cell[1]})${suffix} 的无旗标隐藏道具`);
}

/**
 * ExitReference: (mapId, cell), then optional toMap and toPoint narrow repeated exits. No array
 * position is accepted, so export reordering cannot change a reference's meaning.
 */
export function exitAt(
  data: GameData,
  mapId: number,
  cell: CellTuple,
  toMap?: number,
  toPoint?: number,
): QueryResult<LocatedExit> {
  const rows = (data.indexes.exits.get(cellKey(mapId, cell)) ?? []).filter(
    (exit) =>
      (toMap === undefined || exit.toMap === toMap) &&
      (toPoint === undefined || exit.toPoint === toPoint),
  );
  const suffix =
    (toMap === undefined ? "" : `、目的地图 ${toMap}`) +
    (toPoint === undefined ? "" : `、落点 ${toPoint}`);
  return unique(rows, `地图 ${mapId} 格子 (${cell[0]},${cell[1]})${suffix} 的出口`);
}

/** PointInReference: (mapId, point id), the number an exit's toPoint names. */
export function pointById(data: GameData, mapId: number, pointId: number): QueryResult<MapPoint> {
  return unique(
    data.indexes.points.get(pointKey(mapId, pointId)) ?? [],
    `地图 ${mapId} 的到达点 ${pointId}`,
  );
}

/** SavePointReference: (mapId, cell), with no dependence on marker ordering. */
export function savePointAt(
  data: GameData,
  mapId: number,
  cell: CellTuple,
): QueryResult<LocatedPoint> {
  const found = unique(
    data.indexes.savePoints.get(cellKey(mapId, cell)) ?? [],
    `地图 ${mapId} 格子 (${cell[0]},${cell[1]}) 的存档点`,
  );
  if (found.value !== undefined) return found;
  const room = saveRoomPoint(data, mapId, cell);
  return room === undefined ? found : { value: room, reason: null };
}

/**
 * 12-14 live: the export no longer lists the type-0 `セーブポイント` decoys (the arrival cell next
 * to the same-named GotoMap into a sanctuary, e.g. Wind Shrine 2F map 203 (16,10)). Plans written
 * against the old knowledge still name that cell; it means the sanctuary's single real save point
 * (map 204 (6,7)), so resolve to it only when the entrance link and the save point are unique.
 */
function saveRoomPoint(data: GameData, mapId: number, cell: CellTuple): LocatedPoint | undefined {
  const map = mapById(data, mapId).value;
  if (map === undefined) return undefined;
  const doors = map.exits.filter(
    (exit) =>
      exit.kind === "goto" &&
      /セーブポイント|SavePoint/u.test(exit.name) &&
      Math.abs(exit.cell[0] - cell[0]) + Math.abs(exit.cell[1] - cell[1]) <= 1,
  );
  const door = doors[0];
  if (doors.length !== 1 || door === undefined) return undefined;
  const room = mapById(data, door.toMap).value;
  const only = room?.savePoints.length === 1 ? room.savePoints[0] : undefined;
  if (room === undefined || only === undefined) return undefined;
  return unique(data.indexes.savePoints.get(cellKey(room.id, only.cell)) ?? [], "").value;
}

/** RestorePointReference: (mapId, cell), independently of any save point on that cell. */
export function restorePointAt(
  data: GameData,
  mapId: number,
  cell: CellTuple,
): QueryResult<LocatedPoint> {
  return unique(
    data.indexes.restorePoints.get(cellKey(mapId, cell)) ?? [],
    `地图 ${mapId} 格子 (${cell[0]},${cell[1]}) 的回复点`,
  );
}

/**
 * ShopReference: shopId joins static products to every clerk carrying that shopId. 11-11: a
 * product group's own mapId/kind can point at another town; the map files' clerk shopId and map
 * titles are the reliable place, so location comes only from clerks.
 */
export function shopById(data: GameData, shopId: number): QueryResult<ShopDetails> {
  return unique(data.indexes.shops.get(shopId) ?? [], `商店 ${shopId}`);
}

export function monsterById(data: GameData, monsterId: number): QueryResult<MonsterRow> {
  return unique(data.indexes.monsters.get(monsterId) ?? [], `怪物 ${monsterId}`);
}

/**
 * Battle reward from `Data/Master/monster.csv`. A missing row stays missing: callers must not
 * turn it into zero exp or zero gil (docs/migration-plan.md §9's "unknown is not no effect").
 */
export function monsterRewardById(data: GameData, monsterId: number): QueryResult<MonsterReward> {
  const reward = data.indexes.monsterRewards.get(monsterId);
  if (reward === undefined) {
    return { value: undefined, reason: `没有找到怪物 ${monsterId} 的 monster.csv 奖励。` };
  }
  return { value: reward, reason: null };
}

/**
 * Bestiary numbers are not unique in the FF5 export: the same book id can cover a normal row,
 * an unused variant and a `？？？？` row. Return every row and let the caller choose; never pick
 * the first one.
 */
export function monstersByBookId(data: GameData, bookId: number): QueryList<MonsterRow> {
  return nonEmpty(data.indexes.monstersByBookId.get(bookId) ?? [], `图鉴 ${bookId} 号怪物`);
}

/**
 * Map-scoped random encounters only (`map.csv`'s `monster_set_id`). Rows with scope "area" are
 * world-map grid cells from `encount_area.csv`; their `areaId` is that table's id, not
 * `map.csv`'s `area_id`. Falling back by map area put the level-20 sea table on Tule village and
 * the meteor cave and doubled the fake game's levels (11-23 task 62). World-map encounters need
 * the party's world cell, which is a position query, not a map query.
 */
export function encountersForMap(data: GameData, mapId: number): QueryList<EncounterRow> {
  const map = mapById(data, mapId);
  if (map.value === undefined) return { values: [], reason: map.reason };
  const values = data.encounters.filter((row) => row.mapId === mapId);
  return nonEmpty(values, `地图 ${mapId} 的遇敌`);
}

/** Rows of one encounter area from `encount_area.csv`; use a real area id, never map.areaId. */
export function encountersForArea(data: GameData, areaId: number): QueryList<EncounterRow> {
  return nonEmpty(
    data.encounters.filter((row) => row.areaId === areaId),
    `遇敌区 ${areaId} 的遇敌`,
  );
}

/**
 * Task 69: the world-map chain for one cell. `encount_grid.json` selects the area grid
 * number, the map's attribute layer selects the foot/terrain column 1..32, and that column's
 * `monster_set.csv` row supplies the weighted parties. A cell with no grid, no area or no
 * foot table is a miss with a Chinese reason, never an empty success. A cell inside an
 * `object_type` 23 `NonEncountArea` is a deliberate no-encounter cell (task 71).
 */
export function encountersForWorldCell(
  data: GameData,
  mapId: number,
  cell: CellTuple,
): QueryResult<WorldCellEncounter> {
  const map = mapById(data, mapId);
  if (map.value === undefined) return { value: undefined, reason: map.reason };
  const world = data.worldEncounters;
  if (world === undefined || world.maps.size === 0) {
    return { value: undefined, reason: `没有 ${data.game} 的世界地图遇敌导出。` };
  }
  const mapping = world.maps.get(mapId);
  if (mapping === undefined) {
    return { value: undefined, reason: `地图 ${mapId} 不是带遇敌格的世界地图。` };
  }
  const grid = world.grids.get(mapping.gridId);
  if (grid === undefined) {
    return { value: undefined, reason: `地图 ${mapId} 的遇敌格 ${mapping.gridId} 没有导出。` };
  }
  const x = cell[0];
  const y = cell[1];
  if (!Number.isInteger(x) || !Number.isInteger(y) || x < 0 || y < 0) {
    return { value: undefined, reason: `格 (${x},${y}) 不是世界地图上的整数格。` };
  }
  if (x >= mapping.width || y >= mapping.height) {
    return {
      value: undefined,
      reason: `格 (${x},${y}) 超出地图 ${mapId} 的遇敌格范围 ${mapping.width}×${mapping.height}。`,
    };
  }
  const stopped = mapping.nonEncountAreas.some(
    (rect) => x >= rect.x1 && x <= rect.x2 && y >= rect.y1 && y <= rect.y2,
  );
  if (stopped) {
    return {
      value: undefined,
      reason: `格 (${x},${y}) 在世界地图 ${mapId} 的遇敌停止区里。`,
    };
  }
  const index = y * mapping.width + x;
  const gridNumber = grid.cells[index];
  if (gridNumber === undefined || gridNumber <= 0) {
    return { value: undefined, reason: `格 (${x},${y}) 没有遇敌区格号。` };
  }
  const area = world.areas.get(gridNumber);
  if (area === undefined) {
    return {
      value: undefined,
      reason: `格 (${x},${y}) 的格号 ${gridNumber} 没有对应的遇敌区。`,
    };
  }
  const foot = mapping.feet[index] ?? 0;
  if (foot <= 0) {
    return { value: undefined, reason: `格 (${x},${y}) 没有地形属性，不能选 foot 表。` };
  }
  const footRow = area.feet.find((row) => row.foot === foot);
  if (footRow === undefined || footRow.monsterSetId <= 0 || footRow.groups.length === 0) {
    return {
      value: undefined,
      reason: `格 (${x},${y}) 的 foot${String(foot).padStart(2, "0")} 没有遇敌组。`,
    };
  }
  return {
    value: {
      mapId,
      cell: [x, y],
      gridId: mapping.gridId,
      gridNumber,
      areaId: area.id,
      foot,
      monsterSetId: footRow.monsterSetId,
      groups: footRow.groups,
    },
    reason: null,
  };
}

/**
 * BossReference: groupId determines one monsterIds list, from terrain rows, `monster_party.csv`
 * and scripted `Encount`/`EncountBoss` effects. Passing the flag graph adds event-only groups
 * (FF5 441/442/443); without it only terrain rows are visible. Repeated terrain rows stay in rows.
 */
export function encounterGroupById(
  data: GameData,
  groupId: number,
  graph: FlagGraph | null = null,
): QueryResult<EncounterGroup> {
  const rows = data.indexes.encounterGroups.get(groupId) ?? [];
  const battles =
    graph === null ? [] : eventBattleGroups(graph).filter((b) => b.groupId === groupId);
  if (rows.length === 0 && battles.length === 0) {
    return { value: undefined, reason: `没有找到遇敌组 ${groupId}。` };
  }
  const party = data.indexes.monsterParties?.get(groupId) ?? [];
  const eventLists = data.events
    .filter(
      (event) =>
        event.encounterGroupId === groupId &&
        event.monsterIds !== null &&
        event.monsterIds.length > 0,
    )
    .map((event) => event.monsterIds ?? []);
  const candidates = [
    ...(party.length > 0 ? [party] : []),
    ...rows.map((row) => row.monsterIds),
    ...eventLists,
  ];
  const first = candidates[0];
  if (first !== undefined && candidates.some((ids) => !sameMonsterIds(ids, first))) {
    return {
      value: undefined,
      reason: `遇敌组 ${groupId} 的怪物列表在遇敌表、怪物编组和事件脚本之间不一致，不能确定编组。`,
    };
  }
  const monsterIds = rows[0]?.monsterIds ?? first ?? [];
  const origins: EncounterGroupOrigin[] = [
    ...(rows.length === 0 ? [] : [{ kind: "random" as const, boss: false as const, rows }]),
    ...battles.map((battle) => ({
      kind: "event" as const,
      boss: battle.boss,
      mapId: battle.mapId,
      eventId: battle.eventId,
      objectName: battle.objectName,
      scriptName: battle.scriptName,
    })),
  ];
  return {
    value: {
      groupId,
      monsterIds,
      monsterNames: monsterIds.map((monsterId) => monsterNameOf(data, monsterId)),
      rows,
      origins,
      boss: battles.some((battle) => battle.boss),
    },
    reason: null,
  };
}

/**
 * BossReference that must be started by `EncountBoss`. A story `Encount` group is still returned
 * by `encounterGroupById`, but not here: the gate must not accept an ordinary scripted battle.
 */
export function bossGroupById(
  data: GameData,
  groupId: number,
  graph: FlagGraph | null,
): QueryResult<EncounterGroup> {
  const group = encounterGroupById(data, groupId, graph);
  if (group.value === undefined) return group;
  if (graph === null) {
    return {
      value: undefined,
      reason: `没有提供旗标图，不知道遇敌组 ${groupId} 是否由 EncountBoss 触发。`,
    };
  }
  const boss = group.value.origins?.some((origin) => origin.kind === "event" && origin.boss);
  if (boss !== true) {
    return {
      value: undefined,
      reason: `遇敌组 ${groupId} 不是由 EncountBoss 触发，不能当首领战。`,
    };
  }
  return group;
}

function sameMonsterIds(left: readonly number[], right: readonly number[]): boolean {
  const sortedLeft = [...new Set(left)].sort((a, b) => a - b);
  const sortedRight = [...new Set(right)].sort((a, b) => a - b);
  return (
    sortedLeft.length === sortedRight.length &&
    sortedLeft.every((value, index) => value === sortedRight[index])
  );
}

/** One monster id's display name, or null when the row is missing or ambiguous. */
function monsterNameOf(data: GameData, monsterId: number): string | null {
  const names = new Set(
    (data.indexes.monsters.get(monsterId) ?? [])
      .map((row) => row.name)
      .filter((name): name is string => name !== null && name !== ""),
  );
  return names.size === 1 ? ([...names][0] ?? null) : null;
}

export function itemById(data: GameData, itemId: number): QueryResult<GameItemDetails> {
  return unique(data.indexes.items.get(itemId) ?? [], `道具 ${itemId}`);
}

/** Magic rows are keyed by the Ability id the game's magic menu reports. */
export function magicById(data: GameData, magicId: number): QueryResult<MagicRow> {
  return unique(
    data.magic.filter((row) => row.id === magicId),
    `魔法 ${magicId}`,
  );
}

/** Exact name match; a null name in the bridge table can now be filled from the content export. */
export function magicNamed(data: GameData, name: string): QueryList<MagicRow> {
  return nonEmpty(
    data.magic.filter((row) => row.name === name),
    `名称为「${name}」的魔法`,
  );
}

export function characterById(data: GameData, characterId: number): QueryResult<GameCharacter> {
  return unique(data.indexes.characters.get(characterId) ?? [], `角色 ${characterId}`);
}

export function charactersNamed(data: GameData, name: string): QueryList<GameCharacter> {
  return nonEmpty(
    data.characters.filter((character) => matchesNames(character.names, name)),
    `三语名为「${name}」的角色`,
  );
}

export function characterLevelAt(
  data: GameData,
  characterId: number,
  level: number,
): QueryResult<CharacterLevelStats> {
  const character = characterById(data, characterId);
  if (character.value === undefined) return { value: undefined, reason: character.reason };
  const rows = data.characterGrowth.filter(
    (row) => row.groupId === character.value?.growthCurveGroupId && row.level === level,
  );
  const growth = unique(rows, `角色 ${characterId} 的 ${level} 级成长`);
  if (growth.value === undefined) return { value: undefined, reason: growth.reason };
  return {
    value: characterLevelFromGrowth(character.value, growth.value),
    reason: null,
  };
}

export function characterLevelForExperience(
  data: GameData,
  characterId: number,
  experience: number,
): QueryResult<number> {
  const character = characterById(data, characterId);
  if (character.value === undefined) return { value: undefined, reason: character.reason };
  const rows = data.characterExperience
    .filter(
      (row) =>
        row.groupId === character.value?.experienceTableGroupId &&
        row.totalExperience <= experience,
    )
    .sort((left, right) => right.level - left.level);
  if (rows.length === 0) {
    return {
      value: undefined,
      reason: `角色 ${characterId} 的经验 ${experience} 在 exp_table.csv 里找不到等级。`,
    };
  }
  const first = rows[0];
  if (first !== undefined && rows.some((row) => row.level === first.level && row !== first)) {
    return { value: undefined, reason: `角色 ${characterId} 的经验表有重复等级 ${first.level}。` };
  }
  return { value: first?.level, reason: null };
}

function matchesNames(names: TrilingualNames | null, wanted: string): boolean {
  return (
    names !== null &&
    [names.ja, names.en, names.zhc].some((candidate) => candidate !== null && candidate === wanted)
  );
}

/** Exact trilingual title match for display/debugging; execution must use mapId instead. */
export function mapsNamed(data: GameData, name: string): QueryList<GameMap> {
  return nonEmpty(
    data.maps.filter((map) => matchesNames(map.title, name)),
    `三语名为「${name}」的地图`,
  );
}

/** Exact trilingual content-name match for display/debugging; execution must use item id. */
export function itemsNamed(data: GameData, name: string): QueryList<GameItemDetails> {
  return nonEmpty(
    data.items.filter((item) => matchesNames(item.names, name)),
    `三语名为「${name}」的道具`,
  );
}

/**
 * Return every object exactly on the cell, grouped by kind; several objects of one kind stay in
 * their arrays and the caller decides what to do. No event rectangle is expanded into nearby
 * cells: this answers "what is on this cell", not "what could trigger from here".
 */
export function objectsAt(
  data: GameData,
  mapId: number,
  cell: CellTuple,
): QueryResult<CellObjects> {
  const value = data.indexes.objects.get(cellKey(mapId, cell));
  return unique(
    value === undefined ? [] : [value],
    `地图 ${mapId} 格子 (${cell[0]},${cell[1]}) 的对象`,
  );
}

/** Doors on `mapId` opened by a unique same-map NPC script (empty when none are known). */
export function npcDoorOpenersForMap(data: GameData, mapId: number): readonly NpcDoorOpener[] {
  return (data.npcDoorOpeners ?? []).filter((opener) => opener.mapId === mapId);
}
