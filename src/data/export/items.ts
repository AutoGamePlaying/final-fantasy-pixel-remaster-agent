/**
 * Item effects from `Data/Master/item.csv` and the ability row named by its effect asset and
 * function group. Function groups 23/24 are `Unique`; the concrete recovery amount lives on the
 * matching `ability.csv` row (`process_prog` plus data_a/b/c), not in `standard_value`.
 *
 * 11-23 task 63: potions and ethers use `Unique`, so the bridge's Recovery/RecoveryEx inference
 * returned null. These rows also carry the revive share (`CURE_DEAD` data_c, sixteenths of max
 * HP) and the full-restore flags (`ELIXIR` data_a bitmask).
 */

import { csvInteger, noneAsNull, parseCsvTable } from "./csv.ts";
import type { MessageTables } from "./internal-types.ts";
import type { ContentEntry, GameItem, ItemRestores, ItemRevive } from "./types.ts";

export interface ItemMasterRow {
  readonly id: number;
  readonly typeId: number | null;
  readonly battleEffectAssetId: number | null;
  readonly battleFunctionGroupId: number | null;
  readonly menuFunctionGroupId: number | null;
  readonly conditionGroupId: number | null;
}

export interface AbilityMasterRow {
  readonly id: number;
  readonly typeId: number | null;
  readonly battleEffectAssetId: number | null;
  readonly battleFunctionGroupId: number | null;
  readonly menuFunctionGroupId: number | null;
  readonly processProg: string;
  readonly dataA: number;
  readonly dataB: number;
  readonly dataC: number;
}

export interface FunctionGroupSlot {
  readonly id: number;
  readonly values: readonly number[];
}

export interface ItemMasterTables {
  readonly items: readonly ItemMasterRow[];
  readonly abilities: readonly AbilityMasterRow[];
  readonly functionGroups: ReadonlyMap<number, readonly FunctionGroupSlot[]>;
  /** function.csv id → type_id (11/12/43 are RecoveryCondition variants). */
  readonly functions: ReadonlyMap<number, number>;
  readonly conditions: ReadonlyMap<number, ConditionMasterRow>;
  /** condition_group.csv group id → condition ids. */
  readonly conditionGroups: ReadonlyMap<number, readonly number[]>;
}

export interface ConditionMasterRow {
  readonly id: number;
  readonly conditionType: number | null;
  readonly nameKey: string | null;
}

export interface ItemEffect {
  readonly restores: ItemRestores | null;
  readonly revive: ItemRevive | null;
  readonly cures: readonly string[];
}

export const EMPTY_ITEM_MASTER_TABLES: ItemMasterTables = {
  items: [],
  abilities: [],
  functionGroups: new Map(),
  functions: new Map(),
  conditions: new Map(),
  conditionGroups: new Map(),
};

const EMPTY_EFFECT: ItemEffect = { restores: null, revive: null, cures: [] };
const CURE_FUNCTION_TYPES = new Set([11, 12, 43]);
const UNIQUE_ABILITY_TYPE = 505;

function integer(value: string | undefined): number | null {
  return csvInteger(value);
}

export function parseItemMasterCsv(csvText: string): ItemMasterRow[] {
  return parseCsvTable(csvText).flatMap((row) => {
    const id = integer(row.id);
    if (id === null || id <= 0) return [];
    return [
      {
        id,
        typeId: integer(row.type_id),
        battleEffectAssetId: integer(row.battle_effect_asset_id),
        battleFunctionGroupId: integer(row.battle_function_group_id),
        menuFunctionGroupId: integer(row.menu_function_group_id),
        conditionGroupId: integer(row.condition_group_id),
      },
    ];
  });
}

export function parseAbilityMasterCsv(csvText: string): AbilityMasterRow[] {
  return parseCsvTable(csvText).flatMap((row) => {
    const id = integer(row.id);
    if (id === null || id <= 0) return [];
    return [
      {
        id,
        typeId: integer(row.type_id),
        battleEffectAssetId: integer(row.battle_effect_asset_id),
        battleFunctionGroupId: integer(row.battle_function_group_id),
        menuFunctionGroupId: integer(row.menu_function_group_id),
        processProg: (row.process_prog ?? "").trim(),
        dataA: integer(row.data_a) ?? 0,
        dataB: integer(row.data_b) ?? 0,
        dataC: integer(row.data_c) ?? 0,
      },
    ];
  });
}

export function parseFunctionGroupCsv(csvText: string): Map<number, FunctionGroupSlot[]> {
  const groups = new Map<number, FunctionGroupSlot[]>();
  for (const row of parseCsvTable(csvText)) {
    const id = integer(row.id);
    if (id === null || id <= 0) continue;
    const slots: FunctionGroupSlot[] = [];
    for (const slot of [1, 2, 3]) {
      const functionId = integer(row[`function${String(slot)}_id`]);
      if (functionId === null || functionId <= 0) continue;
      const values: number[] = [];
      for (const value of [1, 2, 3]) {
        const parsed = integer(row[`function${String(slot)}_value${String(value)}`]);
        if (parsed !== null && parsed > 0) values.push(parsed);
      }
      slots.push({ id: functionId, values });
    }
    groups.set(id, slots);
  }
  return groups;
}

export function parseFunctionCsv(csvText: string): Map<number, number> {
  const functions = new Map<number, number>();
  for (const row of parseCsvTable(csvText)) {
    const id = integer(row.id);
    const typeId = integer(row.type_id);
    if (id !== null && id > 0 && typeId !== null) functions.set(id, typeId);
  }
  return functions;
}

export function parseConditionCsv(csvText: string): Map<number, ConditionMasterRow> {
  const conditions = new Map<number, ConditionMasterRow>();
  for (const row of parseCsvTable(csvText)) {
    const id = integer(row.id);
    if (id === null || id <= 0) continue;
    conditions.set(id, {
      id,
      conditionType: integer(row.condition_type),
      nameKey: noneAsNull(row.mes_id_name),
    });
  }
  return conditions;
}

export function parseConditionGroupCsv(csvText: string): Map<number, readonly number[]> {
  const groups = new Map<number, number[]>();
  for (const row of parseCsvTable(csvText)) {
    const groupId = integer(row.group_id);
    const conditionId = integer(row.condition_id);
    if (groupId === null || groupId <= 0 || conditionId === null || conditionId <= 0) continue;
    const list = groups.get(groupId) ?? [];
    list.push(conditionId);
    groups.set(groupId, list);
  }
  return groups;
}

function localized(messages: MessageTables, key: string | null): string | null {
  if (key === null) return null;
  return messages.zhc.get(key) ?? messages.en.get(key) ?? messages.ja.get(key) ?? null;
}

function addCondition(
  id: number,
  tables: ItemMasterTables,
  messages: MessageTables,
  names: string[],
  seen: Set<string>,
): void {
  const condition = tables.conditions.get(id);
  if (condition !== undefined) {
    const name = localized(messages, condition.nameKey);
    if (name !== null && !seen.has(name)) {
      seen.add(name);
      names.push(name);
    }
    return;
  }
  for (const child of tables.conditionGroups.get(id) ?? [])
    addCondition(child, tables, messages, names, seen);
}

function cureNames(
  groupIds: readonly (number | null)[],
  tables: ItemMasterTables,
  messages: MessageTables,
): string[] {
  const names: string[] = [];
  const seen = new Set<string>();
  for (const groupId of groupIds) {
    if (groupId === null || groupId <= 0) continue;
    for (const slot of tables.functionGroups.get(groupId) ?? []) {
      const typeId = tables.functions.get(slot.id);
      if (typeId === undefined || !CURE_FUNCTION_TYPES.has(typeId)) continue;
      for (const value of slot.values) addCondition(value, tables, messages, names, seen);
    }
  }
  return names;
}

function effectAbility(
  item: ItemMasterRow,
  abilities: readonly AbilityMasterRow[],
): AbilityMasterRow | null {
  const candidates = abilities.filter(
    (ability) =>
      ability.typeId === UNIQUE_ABILITY_TYPE &&
      ability.battleEffectAssetId === item.battleEffectAssetId &&
      ability.battleFunctionGroupId === item.battleFunctionGroupId,
  );
  const only = candidates[0];
  return candidates.length === 1 && only !== undefined ? only : null;
}

function recoveryOf(ability: AbilityMasterRow): {
  readonly restores: ItemRestores | null;
  readonly revive: ItemRevive | null;
} {
  switch (ability.processProg) {
    case "HEALING_POTION": {
      // data_a is the base and data_b the level bracket; the game rounds the bracket up.
      const hp = ability.dataA * Math.round((ability.dataB + 1) / 2);
      return { restores: hp > 0 ? { hp } : null, revive: null };
    }
    case "ETHER": {
      const mp = Math.floor((ability.dataA * ability.dataB) / 2);
      return { restores: mp > 0 ? { mp } : null, revive: null };
    }
    case "ELIXIR": {
      const fullHp = (ability.dataA & 1) !== 0 || ability.dataA === 4;
      const fullMp = (ability.dataA & 2) !== 0 || ability.dataA === 4;
      return {
        restores:
          fullHp || fullMp
            ? { ...(fullHp ? { fullHp } : {}), ...(fullMp ? { fullMp } : {}) }
            : null,
        revive: null,
      };
    }
    case "CURE_DEAD":
    case "CURE_DEAD_MP": {
      const hpPercent = (ability.dataC * 100) / 16;
      return { restores: null, revive: hpPercent > 0 ? { hpPercent } : null };
    }
    case "HEAL_AND_CURE": {
      const hp = ability.dataB;
      return { restores: hp > 0 ? { hp } : null, revive: null };
    }
    default:
      return { restores: null, revive: null };
  }
}

function itemEffect(
  item: ItemMasterRow,
  tables: ItemMasterTables,
  messages: MessageTables,
): ItemEffect {
  const ability = effectAbility(item, tables.abilities);
  const recovery = ability === null ? { restores: null, revive: null } : recoveryOf(ability);
  const cures = cureNames(
    [
      item.conditionGroupId,
      item.menuFunctionGroupId,
      item.battleFunctionGroupId,
      ability?.menuFunctionGroupId ?? null,
      ability?.battleFunctionGroupId ?? null,
    ],
    tables,
    messages,
  );
  if (recovery.restores === null && recovery.revive === null && cures.length === 0)
    return EMPTY_EFFECT;
  return { restores: recovery.restores, revive: recovery.revive, cures };
}

/** Content id → effect. Only `kind === "item"` rows use item.csv; other kinds stay untouched. */
export function buildItemEffects(
  contents: readonly ContentEntry[],
  messages: MessageTables,
  tables: ItemMasterTables,
): Map<number, ItemEffect> {
  const itemsById = new Map(tables.items.map((item) => [item.id, item]));
  const effects = new Map<number, ItemEffect>();
  for (const content of contents) {
    if (content.kind !== "item" || content.typeValue === null) continue;
    const item = itemsById.get(content.typeValue);
    if (item === undefined) continue;
    effects.set(content.id, itemEffect(item, tables, messages));
  }
  return effects;
}

/** Apply the effect map while keeping the three existing name fields untouched. */
export function applyItemEffects(
  items: readonly GameItem[],
  effects: ReadonlyMap<number, ItemEffect>,
): GameItem[] {
  return items.map((item) => {
    const effect = effects.get(item.id);
    if (effect === undefined) return item;
    return {
      ...item,
      restores: effect.restores,
      revive: effect.revive,
      cures: effect.cures,
    };
  });
}
