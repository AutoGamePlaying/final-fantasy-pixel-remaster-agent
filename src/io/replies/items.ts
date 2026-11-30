/**
 * `query("items")`: normal and important items with their counts (bridge 0.3.0). Rows come in
 * the order the game keeps them; the old code reads only names and counts, because the ids
 * change between games and the tools match the displayed names.
 */

import { listOrEmpty, nameOrNull, numberOrNull, recordOrNull, replyMember } from "./common.ts";

export interface ItemRow {
  /** The game's display name for the item. */
  readonly name: string | null;
  /** How many are held; null when the count cannot be read. */
  readonly count: number | null;
}

export interface Items {
  /** Ordinary bag items. */
  readonly normal: ItemRow[];
  /** Key items and other non-consumables. */
  readonly important: ItemRow[];
}

export function parseItems(reply: unknown): Items {
  const body = recordOrNull(replyMember(reply, "items", "查道具"), "items", "查道具");
  if (body === null) return { normal: [], important: [] };
  return {
    normal: parseRows(body.normal, "items.normal"),
    important: parseRows(body.important, "items.important"),
  };
}

function parseRows(value: unknown, path: string): ItemRow[] {
  return listOrEmpty(value, path, "查道具").map((item, index) => {
    const row = recordOrNull(item, `${path}[${index}]`, "查道具");
    if (row === null) throw new Error(`查道具失败:${path}[${index}] 不是对象`);
    return {
      name: nameOrNull(row.name, `${path}[${index}].name`, "查道具"),
      count: numberOrNull(row.count, `${path}[${index}].count`, "查道具"),
    };
  });
}
