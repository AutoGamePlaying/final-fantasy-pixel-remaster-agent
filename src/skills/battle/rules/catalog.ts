/**
 * Items and spells by their data ids (task 66). The rules used to recognise `不死鸟之尾`
 * (Phoenix Down), `治疗` (Cure), and `复活` (Raise) by their localized names; the same content has
 * Japanese, Chinese and English names and a fan translation may change the Chinese one. The data
 * layer exports content ids with all three names (`data/query`), so the battle rules carry ids and
 * use names only for display and for the
 * menu keys the game draws.
 *
 * `catalogFromData` builds the catalog from a loaded GameData. `defaultCatalog` is the small FF5
 * set the default rule tables need; it keeps every existing caller working without loading data
 * just to fight one battle, and can be replaced with the data-backed catalog where the caller has
 * one. The fallback in gambit/execute still recognises old plans by name; the default tables no
 * longer depend on that path.
 */

import type { GameData, GameItemDetails, MagicRow, TrilingualNames } from "../../../data/index.ts";

export type ItemEffect = "heal" | "ether" | "elixir" | "revive" | "cure";
export type MagicEffect = "heal" | "revive" | "cure" | "haste";

export interface CatalogItem {
  readonly id: number;
  readonly names: TrilingualNames;
  /** What using it does in battle, strongest meaning first where several apply. */
  readonly effects: readonly ItemEffect[];
  /** Ailments it removes, in the game's own words (e.g. `Poison` / `毒`, ...). */
  readonly cures: readonly string[];
  /** Larger restores more HP or MP; used to pick the strongest held healing item. */
  readonly power: number;
}

export interface CatalogMagic {
  readonly id: number;
  readonly names: TrilingualNames;
  readonly effects: readonly MagicEffect[];
  readonly cures: readonly string[];
  readonly power: number;
}

const NO_NAMES: TrilingualNames = { ja: null, en: null, zhc: null };

function namesOf(ja: string | null, en: string | null, zhc: string | null): TrilingualNames {
  return { ja, en, zhc };
}

function allNames(names: TrilingualNames): readonly string[] {
  return [names.ja, names.en, names.zhc].filter(
    (name): name is string => name !== null && name !== "",
  );
}

/** One item or spell lookup; names are display aliases, ids are the truth. */
export class BattleCatalog {
  private readonly itemsById: ReadonlyMap<number, CatalogItem>;
  private readonly itemsByName: ReadonlyMap<string, CatalogItem>;
  private readonly magicById: ReadonlyMap<number, CatalogMagic>;
  private readonly magicNames: ReadonlyMap<string, CatalogMagic>;

  constructor(items: readonly CatalogItem[], magic: readonly CatalogMagic[]) {
    const itemsById = new Map<number, CatalogItem>();
    const itemsByName = new Map<string, CatalogItem>();
    for (const item of items) {
      if (!itemsById.has(item.id)) itemsById.set(item.id, item);
      for (const name of allNames(item.names)) {
        if (!itemsByName.has(name)) itemsByName.set(name, item);
      }
    }
    const magicById = new Map<number, CatalogMagic>();
    const magicNames = new Map<string, CatalogMagic>();
    for (const spell of magic) {
      if (!magicById.has(spell.id)) magicById.set(spell.id, spell);
      for (const name of allNames(spell.names)) {
        if (!magicNames.has(name)) magicNames.set(name, spell);
      }
    }
    this.itemsById = itemsById;
    this.itemsByName = itemsByName;
    this.magicById = magicById;
    this.magicNames = magicNames;
  }

  item(id: number): CatalogItem | null {
    return this.itemsById.get(id) ?? null;
  }

  itemByName(name: string): CatalogItem | null {
    return this.itemsByName.get(name.trim()) ?? null;
  }

  magic(id: number): CatalogMagic | null {
    return this.magicById.get(id) ?? null;
  }

  magicByName(name: string): CatalogMagic | null {
    return this.magicNames.get(name.trim()) ?? null;
  }

  itemsWith(effect: ItemEffect): readonly CatalogItem[] {
    return [...this.itemsById.values()]
      .filter((item) => item.effects.includes(effect))
      .sort((left, right) => right.power - left.power || left.id - right.id);
  }

  magicWith(effect: MagicEffect): readonly CatalogMagic[] {
    return [...this.magicById.values()]
      .filter((spell) => spell.effects.includes(effect))
      .sort((left, right) => right.power - left.power || left.id - right.id);
  }
}

// FF5's content type value on the item rows: 1/2 restore HP, 3 revives, 4 restores MP and 13 is
// an Elixir. The numbers come from the exported content/static tables, not from a name.
const ITEM_EFFECTS: ReadonlyMap<number, readonly ItemEffect[]> = new Map([
  [1, ["heal"]],
  [2, ["heal"]],
  [3, ["revive"]],
  [4, ["ether"]],
  [13, ["elixir"]],
]);

// FF5 magic ability ids the default tables use. These are the ids the battle menu reports for a
// spell slot, so a Japanese or Chinese client still presses the same slot.
const MAGIC_EFFECTS: ReadonlyMap<
  number,
  { readonly effects: readonly MagicEffect[]; readonly power: number }
> = new Map([
  [108, { effects: ["heal"], power: 1 }],
  [114, { effects: ["heal"], power: 2 }],
  [120, { effects: ["heal"], power: 3 }],
  [115, { effects: ["revive"], power: 1 }],
  [123, { effects: ["revive"], power: 2 }],
  [110, { effects: ["cure"], power: 1 }],
  [119, { effects: ["cure"], power: 2 }],
  [148, { effects: ["haste"], power: 1 }],
]);

function itemPower(restores: GameItemDetails["restores"]): number {
  return (restores?.hp ?? 0) + (restores?.mp ?? 0);
}

function itemEffects(
  typeValue: number | null,
  cures: readonly string[],
  restores: GameItemDetails["restores"],
): readonly ItemEffect[] {
  const effects = new Set<ItemEffect>(ITEM_EFFECTS.get(typeValue ?? -1) ?? []);
  if (cures.length > 0) effects.add("cure");
  if ((restores?.hp ?? 0) > 0) effects.add("heal");
  if ((restores?.mp ?? 0) > 0) effects.add("ether");
  return [...effects];
}

function magicRows(data: Pick<GameData, "magic">): ReadonlyMap<number, MagicRow> {
  return new Map(data.magic.map((row) => [row.id, row]));
}

/**
 * The data-backed catalog. Item rows carry all three names and the effect fields; magic names
 * come from the same content export, falling back to the static magic table. A row without a
 * known effect still resolves by id and name, so callers can display it and the fallback can
 * recognise old plans.
 */
export function catalogFromData(data: Pick<GameData, "items" | "magic">): BattleCatalog {
  const magicRowsById = magicRows(data);
  const items: CatalogItem[] = [];
  const magic: CatalogMagic[] = [];
  for (const item of data.items) {
    if (item.kind === "item") {
      items.push({
        id: item.id,
        names: item.names,
        effects: itemEffects(item.typeValue, item.cures, item.restores),
        cures: item.cures,
        power: itemPower(item.restores),
      });
      continue;
    }
    if (item.kind !== "magic") continue;
    const effect = MAGIC_EFFECTS.get(item.id);
    const row = magicRowsById.get(item.id);
    const names =
      allNames(item.names).length > 0 ? item.names : { ja: null, en: null, zhc: row?.name ?? null };
    magic.push({
      id: item.id,
      names,
      effects: effect?.effects ?? [],
      cures: row?.cures ?? [],
      power: effect?.power ?? 0,
    });
  }
  // A static magic row that is not in the content export still has an id, name and cures.
  for (const row of data.magic) {
    if (magic.some((spell) => spell.id === row.id)) continue;
    const effect = MAGIC_EFFECTS.get(row.id);
    magic.push({
      id: row.id,
      names: namesOf(null, null, row.name),
      effects: effect?.effects ?? [],
      cures: row.cures,
      power: effect?.power ?? 0,
    });
  }
  return new BattleCatalog(items, magic);
}

function defaultItems(): CatalogItem[] {
  return [
    {
      id: 2,
      names: namesOf("ポーション", "Potion", "恢复药"),
      effects: ["heal"],
      cures: [],
      power: 1,
    },
    {
      id: 3,
      names: namesOf("ハイポーション", "Hi-Potion", "高级恢复药"),
      effects: ["heal"],
      cures: [],
      power: 2,
    },
    {
      id: 4,
      names: namesOf("フェニックスの尾", "Phoenix Down", "不死鸟之尾"),
      effects: ["revive"],
      cures: [],
      power: 1,
    },
    {
      id: 5,
      names: namesOf("エーテル", "Ether", "以太药"),
      effects: ["ether"],
      cures: [],
      power: 1,
    },
    {
      id: 6,
      names: namesOf("毒消し", "Antidote", "解毒药"),
      effects: ["cure"],
      cures: ["毒", "Poison"],
      power: 1,
    },
    {
      id: 7,
      names: namesOf("目薬", "Eye Drops", "眼药"),
      effects: ["cure"],
      cures: ["黑暗", "Blind"],
      power: 1,
    },
    {
      id: 8,
      names: namesOf("金の針", "Gold Needle", "金针"),
      effects: ["cure"],
      cures: ["石化", "Mineralization"],
      power: 1,
    },
    {
      id: 9,
      names: namesOf("乙女のキッス", "Maiden's Kiss", "少女之吻"),
      effects: ["cure"],
      cures: ["青蛙", "Frog"],
      power: 1,
    },
    {
      id: 10,
      names: namesOf("うちでのこづち", "Mallet", "万宝槌"),
      effects: ["cure"],
      cures: ["迷你", "Child"],
      power: 1,
    },
    {
      id: 12,
      names: namesOf("テント", "Tent", "帐篷"),
      effects: [],
      cures: [],
      power: 1,
    },
    {
      id: 13,
      names: namesOf("コテージ", "Cottage", "小屋"),
      effects: [],
      cures: [],
      power: 1,
    },
    {
      id: 14,
      names: namesOf("エリクサー", "Elixir", "圣灵药"),
      effects: ["elixir"],
      cures: [],
      power: 1,
    },
  ];
}

function defaultMagic(): CatalogMagic[] {
  return [
    {
      id: 108,
      names: namesOf("ケアル", "Cure", "治疗"),
      effects: ["heal"],
      cures: [],
      power: 1,
    },
    {
      id: 114,
      names: namesOf("ケアルラ", "Cura", "救疗"),
      effects: ["heal"],
      cures: [],
      power: 2,
    },
    {
      id: 120,
      names: namesOf("ケアルガ", "Curaga", "愈疗"),
      effects: ["heal"],
      cures: [],
      power: 3,
    },
    {
      id: 115,
      names: namesOf("レイズ", "Raise", "复活"),
      effects: ["revive"],
      cures: [],
      power: 1,
    },
    {
      id: 123,
      names: namesOf("アレイズ", "Arise", "完全复活"),
      effects: ["revive"],
      cures: [],
      power: 2,
    },
    {
      id: 110,
      names: namesOf("ポイゾナ", "Poisona", "解毒"),
      effects: ["cure"],
      cures: ["毒", "Poison"],
      power: 1,
    },
    {
      id: 119,
      names: namesOf("エスナ", "Esuna", "康复"),
      effects: ["cure"],
      cures: ["毒", "沉默", "睡眠", "麻痹", "黑暗", "石化", "混乱", "迷你", "青蛙", "老化"],
      power: 2,
    },
    {
      id: 148,
      names: namesOf("ヘイスト", "Haste", "加速"),
      effects: ["haste"],
      cures: [],
      power: 1,
    },
  ];
}

let cachedDefault: BattleCatalog | null = null;

/** The FF5 ids the default rule tables are built from. */
export function defaultCatalog(): BattleCatalog {
  cachedDefault ??= new BattleCatalog(defaultItems(), defaultMagic());
  return cachedDefault;
}

/** The name to show and to press in the menu; Chinese first, then English and Japanese. */
export function displayName(names: TrilingualNames): string {
  return names.zhc ?? names.en ?? names.ja ?? "";
}

export { NO_NAMES };
