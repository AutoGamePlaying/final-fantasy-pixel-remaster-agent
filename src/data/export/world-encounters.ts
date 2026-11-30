/**
 * World-map encounter export (task 69). `encount_grid.json` says which encounter-area grid
 * number every cell belongs to; the map's `attribute.json` says which foot/terrain attribute
 * the cell has. `encount_area.csv`'s `footNN_monster_set` columns are indexed by that foot id
 * (not by a probability slot), so one area can roll different sets on land and at sea.
 *
 * The exported `world-encounters.json` keeps both grids separate: `cells` is the grid-number
 * table and `feet` is the normalized foot id 1..32 per cell. `areas` maps a grid number to its
 * foot columns and their `monster_set.csv` parties.
 */

import { isRecord, list, records, text } from "../../shared/index.ts";
import { csvInteger } from "./csv.ts";
import { objectRect, objectType } from "./tiled.ts";
import type {
  EncounterAreaResource,
  MonsterPartyResource,
  MonsterSetResource,
  WorldEncounterArea,
  WorldEncounterAreaResource,
  WorldEncounterExport,
  WorldEncounterFoot,
  WorldEncounterGrid,
  WorldEncounterGridResource,
  WorldEncounterGroup,
  WorldEncounterMap,
  WorldEncounters,
  CellRect,
} from "./types.ts";

export interface WorldEncounterSourceMap {
  readonly mapId: number;
  readonly gridId: number;
  readonly width: number;
  readonly height: number;
  readonly values: readonly number[];
  /** `NonEncountArea` rectangles from the map's `entity_default.json`; optional for old callers. */
  readonly nonEncountAreas?: readonly CellRect[];
}

export interface BuildWorldEncounterExportInput {
  readonly game: string;
  readonly grids: readonly WorldEncounterGridResource[];
  readonly maps: readonly WorldEncounterSourceMap[];
  readonly areas: readonly EncounterAreaResource[];
  readonly monsterSets: readonly MonsterSetResource[];
  readonly monsterParties: readonly MonsterPartyResource[];
}

/**
 * The attribute layer packs the foot id into the low bits: values 1..32 already are the foot,
 * and 33..64 are `32 + foot` (the high bit marks the same terrain through a special entry).
 * Anything else is not a foot and gets 0 so the caller never rolls a table for it.
 */
export function footAttributeId(value: number): number {
  if (!Number.isInteger(value) || value <= 0) return 0;
  if (value <= 32) return value;
  const foot = value - 32;
  return foot >= 1 && foot <= 32 ? foot : 0;
}

/**
 * `object_type` 23 is the map object the game calls `NonEncountArea`; its rectangle is inclusive.
 * World map 1 carries 95 of them over the Tule inland sea (the `ev_e_encount_off` event files
 * elsewhere are the same object type). They are map data, not a story flag.
 */
export function parseNonEncountAreas(value: unknown): CellRect[] {
  const found: CellRect[] = [];
  const walk = (node: unknown): void => {
    if (isRecord(node)) {
      for (const object of records(node.objects)) {
        if (objectType(object) !== 23) continue;
        const rect = objectRect(object);
        if (rect !== null) found.push(rect);
      }
      for (const child of Object.values(node)) walk(child);
    } else if (Array.isArray(node)) {
      for (const child of node) walk(child);
    }
  };
  walk(value);
  return found;
}

function rowsOf(values: readonly number[], width: number, height: number): string[] {
  const rows: string[] = [];
  for (let y = 0; y < height; y += 1) {
    const row: number[] = [];
    for (let x = 0; x < width; x += 1) row.push(values[y * width + x] ?? 0);
    rows.push(row.join(","));
  }
  return rows;
}

/** Parse `encount_grid.json`; the caller supplies the grid id from `map.csv`. */
export function parseEncounterGrid(value: unknown, id: number): WorldEncounterGridResource | null {
  if (!isRecord(value)) return null;
  const width = csvInteger(value.width);
  const height = csvInteger(value.height);
  if (width === null || width <= 0 || height === null || height <= 0) return null;
  if (!Array.isArray(value.cells)) return null;
  const cells: number[] = [];
  for (let index = 0; index < width * height; index += 1) {
    const cell = csvInteger(value.cells[index]);
    if (cell === null) return null;
    cells.push(cell);
  }
  return { id, width, height, rows: rowsOf(cells, width, height) };
}

function groupsOf(
  setId: number,
  sets: ReadonlyMap<number, MonsterSetResource>,
  parties: ReadonlyMap<number, MonsterPartyResource>,
): WorldEncounterGroup[] {
  if (setId <= 0) return [];
  const set = sets.get(setId);
  if (set === undefined) return [];
  const groups: WorldEncounterGroup[] = [];
  for (const slot of set.slots) {
    const party = parties.get(slot.partyId);
    groups.push({
      partyId: slot.partyId,
      weight: slot.rate ?? 0,
      monsterIds: party?.monsterIds ?? [],
    });
  }
  return groups;
}

/**
 * Join the master tables into the file the query layer reads. The `footNN` column order is
 * preserved, and a set is expanded through `monster_set.csv`/`monster_party.csv` here so a
 * query never has to guess a set from an area's aggregate rows.
 */
export function buildWorldEncounterExport(
  input: BuildWorldEncounterExportInput,
): WorldEncounterExport {
  const sets = new Map(input.monsterSets.map((set) => [set.id, set] as const));
  const parties = new Map(input.monsterParties.map((party) => [party.id, party] as const));
  const grids = new Map<number, WorldEncounterGridResource>();
  for (const grid of input.grids) grids.set(grid.id, grid);
  const areas: WorldEncounterAreaResource[] = input.areas.map((area) => ({
    id: area.id,
    gridNumber: area.gridNumber,
    feet: area.feet.map((foot) => ({
      foot: foot.foot,
      monsterSetId: foot.monsterSetId,
      groups: groupsOf(foot.monsterSetId, sets, parties),
    })),
  }));
  return {
    game: input.game,
    grids: [...grids.values()].sort((left, right) => left.id - right.id),
    maps: input.maps
      .map((map) => ({
        mapId: map.mapId,
        gridId: map.gridId,
        width: map.width,
        height: map.height,
        feet: rowsOf(map.values.map(footAttributeId), map.width, map.height),
        nonEncountAreas: [...(map.nonEncountAreas ?? [])],
      }))
      .sort((left, right) => left.mapId - right.mapId),
    areas: areas.sort((left, right) => left.gridNumber - right.gridNumber),
  };
}

function numberRows(value: unknown, width: number, height: number, label: string): number[] {
  if (!Array.isArray(value) || value.length !== height) {
    throw new Error(`${label} 的 rows 必须是 ${height} 行`);
  }
  const rows = value as readonly unknown[];
  const cells: number[] = [];
  for (let y = 0; y < height; y += 1) {
    const row = rows[y];
    if (typeof row !== "string") throw new Error(`${label} 的 rows[${y}] 不是字符串`);
    const parts = row.split(",");
    if (parts.length !== width) {
      throw new Error(`${label} 的 rows[${y}] 应有 ${width} 个格号，实际 ${parts.length} 个`);
    }
    for (const part of parts) {
      const parsed = csvInteger(part);
      if (parsed === null) throw new Error(`${label} 的 rows[${y}] 含有不是整数的 ${part}`);
      cells.push(parsed);
    }
  }
  return cells;
}

function parseRects(value: unknown): CellRect[] {
  return records(value).flatMap((entry) => {
    const x1 = csvInteger(entry.x1);
    const y1 = csvInteger(entry.y1);
    const x2 = csvInteger(entry.x2);
    const y2 = csvInteger(entry.y2);
    if (x1 === null || y1 === null || x2 === null || y2 === null) return [];
    return [{ x1, y1, x2, y2 }];
  });
}

function resourceNumber(value: unknown, label: string): number {
  const parsed = csvInteger(value);
  if (parsed === null) throw new Error(`${label} 不是整数`);
  return parsed;
}

function parseGroups(value: unknown): WorldEncounterGroup[] {
  return records(value).flatMap((entry) => {
    const partyId = csvInteger(entry.partyId);
    if (partyId === null) return [];
    const weight = csvInteger(entry.weight) ?? 0;
    const monsterIds = list(entry.monsterIds).flatMap((item) => {
      const id = csvInteger(item);
      return id === null ? [] : [id];
    });
    return [{ partyId, weight, monsterIds }];
  });
}

function parseFeet(value: unknown): WorldEncounterFoot[] {
  return records(value).flatMap((entry) => {
    const foot = csvInteger(entry.foot);
    const monsterSetId = csvInteger(entry.monsterSetId);
    if (foot === null || foot < 1 || foot > 32 || monsterSetId === null) return [];
    return [{ foot, monsterSetId, groups: parseGroups(entry.groups) }];
  });
}

/** Read `world-encounters.json` into lookup maps; malformed input is an error, never empty. */
export function parseWorldEncounters(value: unknown, game?: string): WorldEncounters {
  if (!isRecord(value)) throw new Error("world-encounters.json 不是 JSON 对象");
  const fileGame = text(value.game);
  if (game !== undefined && fileGame !== undefined && fileGame !== game) {
    throw new Error(`world-encounters.json 属于 ${fileGame}，不是 ${game}`);
  }
  const grids = new Map<number, WorldEncounterGrid>();
  for (const entry of records(value.grids)) {
    const id = resourceNumber(entry.id, "world-encounters 的 grid.id");
    const width = resourceNumber(entry.width, `world-encounters 的 grid ${id}.width`);
    const height = resourceNumber(entry.height, `world-encounters 的 grid ${id}.height`);
    const cells = numberRows(entry.rows, width, height, `world-encounters 的 grid ${id}`);
    grids.set(id, { id, width, height, cells });
  }
  const maps = new Map<number, WorldEncounterMap>();
  for (const entry of records(value.maps)) {
    const mapId = resourceNumber(entry.mapId, "world-encounters 的 map.mapId");
    const gridId = resourceNumber(entry.gridId, `world-encounters 的 map ${mapId}.gridId`);
    const width = resourceNumber(entry.width, `world-encounters 的 map ${mapId}.width`);
    const height = resourceNumber(entry.height, `world-encounters 的 map ${mapId}.height`);
    const feet = numberRows(entry.feet, width, height, `world-encounters 的 map ${mapId}`);
    maps.set(mapId, {
      mapId,
      gridId,
      width,
      height,
      feet,
      nonEncountAreas: parseRects(entry.nonEncountAreas),
    });
  }
  const areas = new Map<number, WorldEncounterArea>();
  for (const entry of records(value.areas)) {
    const id = resourceNumber(entry.id, "world-encounters 的 area.id");
    const gridNumber = resourceNumber(
      entry.gridNumber,
      `world-encounters 的 area ${id}.gridNumber`,
    );
    areas.set(gridNumber, { id, gridNumber, feet: parseFeet(entry.feet) });
  }
  return { maps, grids, areas };
}

export function emptyWorldEncounters(): WorldEncounters {
  return { maps: new Map(), grids: new Map(), areas: new Map() };
}
