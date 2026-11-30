/** Narrow the seven bridge `export` tables documented in bridge/README.md (M2c). */

import { isRecord, list, num, records, text } from "../../shared/index.ts";
import type {
  EncounterRow,
  ItemRestores,
  ItemRevive,
  MagicRow,
  MonsterDropRow,
  MonsterMoveRow,
  MonsterRow,
  ShopProductRow,
  ShopRow,
  StaticItemRow,
  StaticMapRow,
  TreasureRow,
} from "./types.ts";

export const STATIC_TABLES = [
  "encounters",
  "items",
  "magic",
  "maps",
  "monsters",
  "shops",
  "treasures",
] as const;

export type StaticTable = (typeof STATIC_TABLES)[number];

export interface StaticTables {
  readonly encounters: readonly EncounterRow[];
  readonly items: readonly StaticItemRow[];
  readonly magic: readonly MagicRow[];
  readonly maps: readonly StaticMapRow[];
  readonly monsters: readonly MonsterRow[];
  readonly shops: readonly ShopRow[];
  readonly treasures: readonly TreasureRow[];
}

function numberOrNull(value: unknown): number | null {
  return num(value) ?? null;
}

function textOrNull(value: unknown): string | null {
  return text(value) ?? null;
}

function booleanOrNull(value: unknown): boolean | null {
  return typeof value === "boolean" ? value : null;
}

function strings(value: unknown): readonly string[] {
  return list(value).filter((item): item is string => typeof item === "string");
}

function numbers(value: unknown): readonly number[] {
  return list(value).filter((item): item is number => typeof item === "number");
}

function cell(value: unknown): readonly [number, number] | null {
  if (!Array.isArray(value)) return null;
  const x = num(value[0]);
  const y = num(value[1]);
  return x === undefined || y === undefined ? null : [x, y];
}

function drops(value: unknown): readonly MonsterDropRow[] {
  return records(value).map((row) => ({
    itemId: numberOrNull(row.itemId),
    name: textOrNull(row.name),
    rate: numberOrNull(row.rate),
  }));
}

function move(value: unknown): MonsterMoveRow {
  const row = isRecord(value) ? value : {};
  return {
    abilityId: numberOrNull(row.abilityId),
    name: textOrNull(row.name),
    blueMagic: booleanOrNull(row.blueMagic),
    conditions: strings(row.conditions),
    rate: numberOrNull(row.rate),
  };
}

export function parseStaticMaps(value: unknown): readonly StaticMapRow[] {
  return records(value).flatMap((row) => {
    const id = numberOrNull(row.id);
    if (id === null) return [];
    return [
      {
        id,
        name: textOrNull(row.name),
        areaId: numberOrNull(row.areaId),
        areaName: textOrNull(row.areaName),
        areaType: textOrNull(row.areaType),
      },
    ];
  });
}

export function parseStaticMonsters(value: unknown): readonly MonsterRow[] {
  return records(value).flatMap((row) => {
    const id = numberOrNull(row.id);
    if (id === null) return [];
    return [
      {
        id,
        name: textOrNull(row.name),
        bookId: numberOrNull(row.bookId),
        level: numberOrNull(row.level),
        hp: numberOrNull(row.hp),
        mp: numberOrNull(row.mp),
        weak: strings(row.weak),
        absorb: strings(row.absorb),
        nullify: strings(row.nullify),
        statusImmune: strings(row.statusImmune),
        drops: drops(row.drops),
        steal: drops(row.steal),
        boss: booleanOrNull(row.boss),
        scriptId: textOrNull(row.scriptId),
        moves: Array.isArray(row.moves) ? row.moves.map(move) : null,
      },
    ];
  });
}

export function parseStaticEncounters(value: unknown): readonly EncounterRow[] {
  return records(value).flatMap((row) => {
    const groupId = numberOrNull(row.groupId);
    if (groupId === null) return [];
    const scope = row.scope === "map" || row.scope === "area" ? row.scope : null;
    return [
      {
        scope,
        mapId: numberOrNull(row.mapId),
        areaId: numberOrNull(row.areaId),
        groupId,
        weight: numberOrNull(row.weight),
        monsterIds: numbers(row.monsterIds),
      },
    ];
  });
}

export function parseStaticTreasures(value: unknown): readonly TreasureRow[] {
  return records(value).map((row) => ({
    id: numberOrNull(row.id),
    areaId: numberOrNull(row.areaId),
    mapId: numberOrNull(row.mapId),
    cell: cell(row.cell),
    hidden: booleanOrNull(row.hidden),
    contentId: numberOrNull(row.contentId),
    contentName: textOrNull(row.contentName),
    count: numberOrNull(row.count),
    flag: textOrNull(row.flag),
  }));
}

function products(value: unknown): readonly ShopProductRow[] {
  return records(value).map((row) => ({
    itemId: numberOrNull(row.itemId),
    name: textOrNull(row.name),
    price: numberOrNull(row.price),
  }));
}

export function parseStaticShops(value: unknown): readonly ShopRow[] {
  return records(value).flatMap((row) => {
    const id = numberOrNull(row.id);
    if (id === null) return [];
    return [
      {
        id,
        mapId: numberOrNull(row.mapId),
        areaName: textOrNull(row.areaName),
        kind: textOrNull(row.kind),
        products: products(row.products),
      },
    ];
  });
}

function restores(value: unknown): ItemRestores | null {
  if (!isRecord(value)) return null;
  const hp = numberOrNull(value.hp);
  const mp = numberOrNull(value.mp);
  const hpPercent = numberOrNull(value.hpPercent);
  const mpPercent = numberOrNull(value.mpPercent);
  const fullHp = booleanOrNull(value.fullHp);
  const fullMp = booleanOrNull(value.fullMp);
  if (
    hp === null &&
    mp === null &&
    hpPercent === null &&
    mpPercent === null &&
    fullHp === null &&
    fullMp === null
  )
    return null;
  return {
    ...(hp === null ? {} : { hp }),
    ...(mp === null ? {} : { mp }),
    ...(hpPercent === null ? {} : { hpPercent }),
    ...(mpPercent === null ? {} : { mpPercent }),
    ...(fullHp === null ? {} : { fullHp }),
    ...(fullMp === null ? {} : { fullMp }),
  };
}

function revive(value: unknown): ItemRevive | null {
  if (!isRecord(value)) return null;
  const hp = numberOrNull(value.hp);
  const hpPercent = numberOrNull(value.hpPercent);
  const fullHp = booleanOrNull(value.fullHp);
  if (hp === null && hpPercent === null && fullHp === null) return null;
  return {
    ...(hp === null ? {} : { hp }),
    ...(hpPercent === null ? {} : { hpPercent }),
    ...(fullHp === null ? {} : { fullHp }),
  };
}

export function parseStaticItems(value: unknown): readonly StaticItemRow[] {
  return records(value).flatMap((row) => {
    const id = numberOrNull(row.id);
    if (id === null) return [];
    return [
      {
        id,
        name: textOrNull(row.name),
        kind: textOrNull(row.kind),
        price: numberOrNull(row.price),
        cures: strings(row.cures),
        restores: restores(row.restores),
        revive: revive(row.revive),
      },
    ];
  });
}

export function parseStaticMagic(value: unknown): readonly MagicRow[] {
  return records(value).flatMap((row) => {
    const id = numberOrNull(row.id);
    if (id === null) return [];
    return [
      {
        id,
        name: textOrNull(row.name),
        school: textOrNull(row.school),
        mp: numberOrNull(row.mp),
        cures: strings(row.cures),
      },
    ];
  });
}
