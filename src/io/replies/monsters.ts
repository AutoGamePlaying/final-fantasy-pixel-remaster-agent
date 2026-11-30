/**
 * `query("monsters")`: static monster data for the bestiary, one row per bestiary number
 * (bridge 0.7.9). `number` is the book number guides use; `monster` is the master monster id.
 * `types` on attributes are the game's resistance types (1 weak, 3 nullify, 4 absorb ...).
 */

import { cleanName } from "../../shared/index.ts";
import {
  booleanOrNull,
  listOrEmpty,
  listOrNull,
  nameOrNull,
  numberOrNull,
  recordOrNull,
  replyMember,
} from "./common.ts";

export interface MonsterAttribute {
  readonly id: number | null;
  /** The bridge's sentence for the row ("对冰属性抵抗力低") or the attribute's name. */
  readonly name: string | null;
  /** Resistance type: 1 weak, 3 nullify, 4 absorb, 401 double weak ... */
  readonly type: number | null;
}

export interface MonsterInfo {
  /** Bestiary number the book shows. */
  readonly number: number | null;
  /** Monster master id. */
  readonly monster: number | null;
  readonly name: string | null;
  readonly lv: number | null;
  readonly hp: number | null;
  readonly mp: number | null;
  /** Experience awarded. */
  readonly exp: number | null;
  /** Gil awarded. */
  readonly gil: number | null;
  /** The master's boss flag; null when unreadable. */
  readonly boss: boolean | null;
  /** Species id. */
  readonly species: number | null;
  /** ResistanceAttribute group id. */
  readonly resistanceAttribute: number | null;
  /** ResistanceCondition group id. */
  readonly resistanceCondition: number | null;
  /** Null when the attribute group could not be read; [] means it has no attributes. */
  readonly attributes: MonsterAttribute[] | null;
  /** Status names it is immune to; null when the group could not be read. */
  readonly conditions: string[] | null;
  /** Drop item names; null when the drops could not be read. */
  readonly drops: string[] | null;
  /** Steal item names; null when the steals could not be read. */
  readonly steals: string[] | null;
}

export function parseMonsters(reply: unknown): MonsterInfo[] {
  const value = replyMember(reply, "monsters", "查怪物");
  return listOrEmpty(value, "monsters", "查怪物").map((item, index) => {
    const row = recordOrNull(item, `monsters[${index}]`, "查怪物");
    if (row === null) throw new Error(`查怪物失败:monsters[${index}] 不是对象`);
    return {
      number: numberOrNull(row.number, `monsters[${index}].number`, "查怪物"),
      monster: numberOrNull(row.monster, `monsters[${index}].monster`, "查怪物"),
      name: nameOrNull(row.name, `monsters[${index}].name`, "查怪物"),
      lv: numberOrNull(row.lv, `monsters[${index}].lv`, "查怪物"),
      hp: numberOrNull(row.hp, `monsters[${index}].hp`, "查怪物"),
      mp: numberOrNull(row.mp, `monsters[${index}].mp`, "查怪物"),
      exp: numberOrNull(row.exp, `monsters[${index}].exp`, "查怪物"),
      gil: numberOrNull(row.gil, `monsters[${index}].gil`, "查怪物"),
      boss: booleanOrNull(row.boss, `monsters[${index}].boss`, "查怪物"),
      species: numberOrNull(row.species, `monsters[${index}].species`, "查怪物"),
      resistanceAttribute: numberOrNull(
        row.resistanceAttribute,
        `monsters[${index}].resistanceAttribute`,
        "查怪物",
      ),
      resistanceCondition: numberOrNull(
        row.resistanceCondition,
        `monsters[${index}].resistanceCondition`,
        "查怪物",
      ),
      attributes: parseAttributes(row.attributes, `monsters[${index}].attributes`),
      conditions: nullableNames(row.conditions, `monsters[${index}].conditions`),
      drops: nullableNames(row.drops, `monsters[${index}].drops`),
      steals: nullableNames(row.steals, `monsters[${index}].steals`),
    };
  });
}

function parseAttributes(value: unknown, path: string): MonsterAttribute[] | null {
  const rows = listOrNull(value, path, "查怪物");
  if (rows === null) return null;
  return rows.map((attribute, at) => {
    const parsed = recordOrNull(attribute, `${path}[${at}]`, "查怪物");
    if (parsed === null) throw new Error(`查怪物失败:${path}[${at}] 不是对象`);
    return {
      id: numberOrNull(parsed.id, `${path}[${at}].id`, "查怪物"),
      name: nameOrNull(parsed.name, `${path}[${at}].name`, "查怪物"),
      type: numberOrNull(parsed.type, `${path}[${at}].type`, "查怪物"),
    };
  });
}

function nullableNames(value: unknown, path: string): string[] | null {
  const rows = listOrNull(value, path, "查怪物");
  if (rows === null) return null;
  return rows.map((item, index) => {
    if (typeof item !== "string") throw new Error(`查怪物失败:${path}[${index}] 不是字符串`);
    return cleanName(item);
  });
}
