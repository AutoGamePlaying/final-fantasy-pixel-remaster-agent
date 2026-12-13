/** Build stable reference-key and reverse-cell indexes without importing runner plan types. */

import type {
  CharacterExperienceRow,
  CharacterGrowthRow,
  GameCharacter,
  GameItem,
  GameMapFile,
  ItemRestores,
  ItemRevive,
  Marker,
  MonsterReward,
  WorldEncounters,
} from "../export/index.ts";
import type { NpcDoorOpener } from "../script/npc-doors.ts";
import { triggerBasisOfPoint, triggerModeOfPoint } from "../script/triggers.ts";
import type {
  CellObjects,
  CellTuple,
  GameData,
  GameDataIndexes,
  GameItemDetails,
  GameMap,
  LocatedExit,
  LocatedPoint,
  MapChest,
  MapPoint,
  MapEvent,
  MapHiddenItem,
  MapNpc,
  ShopClerk,
  ShopDetails,
} from "./types.ts";
import type { StaticTables } from "./static.ts";

interface ExportInput {
  readonly maps: readonly GameMapFile[];
  readonly items: readonly GameItem[];
  readonly characters?: {
    readonly characters: readonly GameCharacter[];
    readonly growth: readonly CharacterGrowthRow[];
    readonly experience: readonly CharacterExperienceRow[];
  };
  readonly summary: { readonly game: string; readonly maps: number };
}

interface MutableCellObjects {
  mapId: number;
  cell: CellTuple;
  events: MapEvent[];
  npcs: MapNpc[];
  chests: MapChest[];
  hiddenItems: MapHiddenItem[];
  exits: LocatedExit[];
  savePoints: LocatedPoint[];
  restorePoints: LocatedPoint[];
}

export function entityKey(mapId: number, file: string, entityId: number): string {
  return JSON.stringify([mapId, file, entityId]);
}

export function flagKey(mapId: number, flagId: number): string {
  return `${mapId}:${flagId}`;
}

export function cellKey(mapId: number, cell: CellTuple): string {
  return `${mapId}:${cell[0]},${cell[1]}`;
}

export function pointKey(mapId: number, pointId: number): string {
  return `${mapId}:${pointId}`;
}

/**
 * A save/restore marker plus the trigger answer its same-cell event gives. The marker's own
 * object_type is not enough for `triggerModeOf`; the event row supplies script_id/collision.
 */
function locatedPoint(map: GameMap, point: Marker, kind: LocatedPoint["kind"]): LocatedPoint {
  return {
    mapId: map.id,
    kind,
    triggerMode: triggerModeOfPoint(point, map.events),
    triggerBasis: triggerBasisOfPoint(point, map.events),
    ...point,
  };
}

function add<Key, Value>(index: Map<Key, Value[]>, key: Key, value: Value): void {
  const rows = index.get(key);
  if (rows === undefined) index.set(key, [value]);
  else rows.push(value);
}

function mapIndexes(maps: readonly GameMap[]): {
  readonly maps: Map<number, GameMap[]>;
  readonly events: Map<string, MapEvent[]>;
  readonly npcs: Map<string, MapNpc[]>;
  readonly chests: Map<string, MapChest[]>;
  readonly hiddenItemsByFlag: Map<string, MapHiddenItem[]>;
  readonly hiddenItemsByCell: Map<string, MapHiddenItem[]>;
  readonly exits: Map<string, LocatedExit[]>;
  readonly points: Map<string, MapPoint[]>;
  readonly savePoints: Map<string, LocatedPoint[]>;
  readonly restorePoints: Map<string, LocatedPoint[]>;
} {
  const indexes = {
    maps: new Map<number, GameMap[]>(),
    events: new Map<string, MapEvent[]>(),
    npcs: new Map<string, MapNpc[]>(),
    chests: new Map<string, MapChest[]>(),
    hiddenItemsByFlag: new Map<string, MapHiddenItem[]>(),
    hiddenItemsByCell: new Map<string, MapHiddenItem[]>(),
    exits: new Map<string, LocatedExit[]>(),
    points: new Map<string, MapPoint[]>(),
    savePoints: new Map<string, LocatedPoint[]>(),
    restorePoints: new Map<string, LocatedPoint[]>(),
  };
  for (const map of maps) {
    add(indexes.maps, map.id, map);
    for (const event of map.events) {
      if (event.entityId !== null) {
        add(indexes.events, entityKey(map.id, event.file, event.entityId), {
          mapId: map.id,
          ...event,
        });
      }
    }
    for (const npc of map.npcs) {
      if (npc.entityId !== null) {
        add(indexes.npcs, entityKey(map.id, npc.file, npc.entityId), {
          mapId: map.id,
          ...npc,
        });
      }
    }
    for (const chest of map.chests) {
      if (!chest.hidden && chest.flagId !== null) {
        add(indexes.chests, flagKey(map.id, chest.flagId), {
          mapId: map.id,
          ...chest,
        });
      }
    }
    for (const item of map.hiddenItems) {
      const entry = { mapId: map.id, ...item };
      if (item.flagId !== null) add(indexes.hiddenItemsByFlag, flagKey(map.id, item.flagId), entry);
      add(indexes.hiddenItemsByCell, cellKey(map.id, item.cell), entry);
    }
    for (const exit of map.exits) {
      add(indexes.exits, cellKey(map.id, exit.cell), {
        mapId: map.id,
        ...exit,
      });
    }
    for (const point of map.points ?? []) {
      add(indexes.points, pointKey(map.id, point.id), {
        mapId: map.id,
        ...point,
      });
    }
    for (const point of map.savePoints) {
      const located = locatedPoint(map, point, "save");
      add(indexes.savePoints, cellKey(map.id, point.cell), located);
    }
    for (const point of map.restorePoints) {
      const located = locatedPoint(map, point, "restore");
      add(indexes.restorePoints, cellKey(map.id, point.cell), located);
    }
  }
  return indexes;
}

function objectCell(
  objects: Map<string, MutableCellObjects>,
  mapId: number,
  cell: CellTuple,
): MutableCellObjects {
  const key = cellKey(mapId, cell);
  const existing = objects.get(key);
  if (existing !== undefined) return existing;
  const created: MutableCellObjects = {
    mapId,
    cell,
    events: [],
    npcs: [],
    chests: [],
    hiddenItems: [],
    exits: [],
    savePoints: [],
    restorePoints: [],
  };
  objects.set(key, created);
  return created;
}

function buildObjectIndex(maps: readonly GameMap[]): Map<string, CellObjects> {
  const objects = new Map<string, MutableCellObjects>();
  for (const map of maps) {
    for (const event of map.events) {
      if (event.cell !== null) {
        objectCell(objects, map.id, event.cell).events.push({
          mapId: map.id,
          ...event,
        });
      }
    }
    for (const npc of map.npcs) {
      objectCell(objects, map.id, npc.cell).npcs.push({
        mapId: map.id,
        ...npc,
      });
    }
    for (const chest of map.chests) {
      // Hidden chests are exported both as chests and as hidden items; keep the reverse-cell
      // list free of duplicates by listing them only as hidden items, like chestByFlag does.
      if (!chest.hidden)
        objectCell(objects, map.id, chest.cell).chests.push({
          mapId: map.id,
          ...chest,
        });
    }
    for (const item of map.hiddenItems) {
      objectCell(objects, map.id, item.cell).hiddenItems.push({
        mapId: map.id,
        ...item,
      });
    }
    for (const exit of map.exits) {
      objectCell(objects, map.id, exit.cell).exits.push({
        mapId: map.id,
        ...exit,
      });
    }
    for (const point of map.savePoints) {
      objectCell(objects, map.id, point.cell).savePoints.push(locatedPoint(map, point, "save"));
    }
    for (const point of map.restorePoints) {
      objectCell(objects, map.id, point.cell).restorePoints.push(
        locatedPoint(map, point, "restore"),
      );
    }
  }
  return new Map([...objects].map(([key, value]) => [key, { ...value }]));
}

function clerksByShop(npcs: readonly MapNpc[]): Map<number, ShopClerk[]> {
  const result = new Map<number, ShopClerk[]>();
  for (const npc of npcs) {
    if (npc.shopId === null) continue;
    add(result, npc.shopId, {
      mapId: npc.mapId,
      cell: npc.cell,
      file: npc.file,
      entityId: npc.entityId,
      name: npc.name,
      ...(npc.acceptActionDirection === undefined
        ? {}
        : { acceptActionDirection: npc.acceptActionDirection }),
    });
  }
  return result;
}

function mergeRestores(
  exported: ItemRestores | null | undefined,
  staticRestores: ItemRestores | null | undefined,
): ItemRestores | null {
  const base = exported ?? null;
  const override = staticRestores ?? null;
  if (base === null) return override;
  if (override === null) return base;
  return { ...base, ...override };
}

function mergeCures(
  staticCures: readonly string[] | undefined,
  exportedCures: readonly string[] | undefined,
): string[] {
  const out: string[] = [];
  const seen = new Set<string>();
  for (const cure of [...(staticCures ?? []), ...(exportedCures ?? [])]) {
    if (seen.has(cure)) continue;
    seen.add(cure);
    out.push(cure);
  }
  return out;
}

function mergeRevive(
  exported: ItemRevive | null | undefined,
  staticRevive: ItemRevive | null | undefined,
): ItemRevive | null {
  return staticRevive ?? exported ?? null;
}

/** Content type_value is the Ability id; use it to fill the bridge table's empty magic names. */
function exportedMagicNames(items: readonly GameItem[]): Map<number, string> {
  const candidates = new Map<number, Map<string, number>>();
  for (const item of items) {
    if (item.kind !== "magic" || item.typeValue === null) continue;
    const name = item.names.zhc ?? item.names.en ?? item.names.ja;
    if (name === null) continue;
    const names = candidates.get(item.typeValue) ?? new Map<string, number>();
    names.set(name, (names.get(name) ?? 0) + 1);
    candidates.set(item.typeValue, names);
  }
  const unique = new Map<number, string>();
  for (const [id, names] of candidates) {
    if (names.size === 1) unique.set(id, [...names.keys()][0] ?? "");
  }
  return unique;
}

export function buildIndexes(
  game: string,
  exported: ExportInput,
  staticTables: StaticTables,
  monsterRewards: ReadonlyMap<number, MonsterReward> = new Map(),
  monsterParties: ReadonlyMap<number, readonly number[]> = new Map(),
  worldEncounters: WorldEncounters = {
    maps: new Map(),
    grids: new Map(),
    areas: new Map(),
  },
  npcDoorOpeners: readonly NpcDoorOpener[] = [],
): GameData {
  const staticMaps = new Map<number, (typeof staticTables.maps)[number][]>();
  for (const map of staticTables.maps) add(staticMaps, map.id, map);
  const maps: GameMap[] = exported.maps.map((map) => {
    const staticRows = staticMaps.get(map.id) ?? [];
    const staticMap = staticRows.length === 1 ? staticRows[0] : undefined;
    return {
      ...map,
      areaId: map.areaId ?? staticMap?.areaId ?? null,
      areaName: staticMap?.areaName ?? null,
      areaType: staticMap?.areaType ?? null,
    };
  });
  const mapData = mapIndexes(maps);
  const npcs = maps.flatMap((map) => map.npcs.map((npc) => ({ mapId: map.id, ...npc })));
  const clerks = clerksByShop(npcs);
  const shops: ShopDetails[] = staticTables.shops.map((shop) => ({
    shopId: shop.id,
    areaName: shop.areaName,
    kind: shop.kind,
    products: shop.products,
    clerks: clerks.get(shop.id) ?? [],
  }));
  const shopIndex = new Map<number, ShopDetails[]>();
  for (const shop of shops) add(shopIndex, shop.shopId, shop);
  const monsterIndex = new Map<number, (typeof staticTables.monsters)[number][]>();
  const bookIndex = new Map<number, (typeof staticTables.monsters)[number][]>();
  for (const monster of staticTables.monsters) {
    add(monsterIndex, monster.id, monster);
    if (monster.bookId !== null) add(bookIndex, monster.bookId, monster);
  }
  const encounterIndex = new Map<number, (typeof staticTables.encounters)[number][]>();
  for (const encounter of staticTables.encounters)
    add(encounterIndex, encounter.groupId, encounter);
  const staticItems = new Map<number, (typeof staticTables.items)[number][]>();
  for (const item of staticTables.items) add(staticItems, item.id, item);
  const magicNames = exportedMagicNames(exported.items);
  const magic = staticTables.magic.map((row) => ({
    ...row,
    name: row.name ?? magicNames.get(row.id) ?? null,
  }));
  const items: GameItemDetails[] = exported.items.map((item) => {
    const rows = staticItems.get(item.id) ?? [];
    const staticItem = rows.length === 1 ? rows[0] : undefined;
    return {
      ...item,
      price: staticItem?.price ?? null,
      cures: mergeCures(staticItem?.cures, item.cures),
      restores: mergeRestores(item.restores, staticItem?.restores),
      revive: mergeRevive(item.revive, staticItem?.revive),
    };
  });
  const itemIndex = new Map<number, GameItemDetails[]>();
  for (const item of items) add(itemIndex, item.id, item);
  const characterIndex = new Map<number, GameCharacter[]>();
  for (const character of exported.characters?.characters ?? []) {
    add(characterIndex, character.id, character);
  }
  const indexes: GameDataIndexes = {
    ...mapData,
    objects: buildObjectIndex(maps),
    shops: shopIndex,
    monsters: monsterIndex,
    monstersByBookId: bookIndex,
    encounterGroups: encounterIndex,
    items: itemIndex,
    characters: characterIndex,
    monsterRewards,
    monsterParties,
  };
  return {
    game,
    summary: exported.summary,
    maps,
    staticMaps: staticTables.maps,
    events: maps.flatMap((map) => map.events.map((event) => ({ mapId: map.id, ...event }))),
    npcs,
    chests: maps.flatMap((map) => map.chests.map((chest) => ({ mapId: map.id, ...chest }))),
    hiddenItems: maps.flatMap((map) => map.hiddenItems.map((item) => ({ mapId: map.id, ...item }))),
    exits: maps.flatMap((map) => map.exits.map((exit) => ({ mapId: map.id, ...exit }))),
    points: maps.flatMap((map) => (map.points ?? []).map((point) => ({ mapId: map.id, ...point }))),
    savePoints: maps.flatMap((map) =>
      map.savePoints.map((point) => locatedPoint(map, point, "save")),
    ),
    restorePoints: maps.flatMap((map) =>
      map.restorePoints.map((point) => locatedPoint(map, point, "restore")),
    ),
    shops,
    monsters: staticTables.monsters,
    encounters: staticTables.encounters,
    worldEncounters,
    items,
    magic,
    treasures: staticTables.treasures,
    characters: exported.characters?.characters ?? [],
    characterGrowth: exported.characters?.growth ?? [],
    characterExperience: exported.characters?.experience ?? [],
    npcDoorOpeners,
    indexes,
  };
}
