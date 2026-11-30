/**
 * `query("bestiary")`: the bestiary master rows as stored (bridge/README.md `查询通道`
 * bestiary). `group` is the number the book shows (forms/variants share one), while `id` is
 * the master row id; the old engine read achievements.bestiary for progress and this table for
 * static row details.
 */

import { listOrEmpty, nameOrNull, numberOrNull, recordOrNull, replyMember } from "./common.ts";

export interface BestiaryEntry {
  /** PictureBook master row id. */
  readonly id: number | null;
  /** Monster master id behind the row. */
  readonly monster: number | null;
  /** Monster display name. */
  readonly name: string | null;
  /** `ScenarioNumber`: which game/scenario the entry belongs to. */
  readonly scenario: number | null;
  /** `StatusDisplay`: the game's display grouping. */
  readonly display: number | null;
  /** `HabitatPointGroupId`: the habitat group behind the row. */
  readonly habitat: number | null;
  /** Bestiary number the book shows (`PictureBookGroup.Group`). */
  readonly group: number | null;
  /** `PictureBookGroup.GroupType`. */
  readonly groupType: number | null;
}

export function parseBestiary(reply: unknown): BestiaryEntry[] {
  const value = replyMember(reply, "bestiary", "查图鉴");
  return listOrEmpty(value, "bestiary", "查图鉴").map((item, index) => {
    const row = recordOrNull(item, `bestiary[${index}]`, "查图鉴");
    if (row === null) throw new Error(`查图鉴失败:bestiary[${index}] 不是对象`);
    return {
      id: numberOrNull(row.id, `bestiary[${index}].id`, "查图鉴"),
      monster: numberOrNull(row.monster, `bestiary[${index}].monster`, "查图鉴"),
      name: nameOrNull(row.name, `bestiary[${index}].name`, "查图鉴"),
      scenario: numberOrNull(row.scenario, `bestiary[${index}].scenario`, "查图鉴"),
      display: numberOrNull(row.display, `bestiary[${index}].display`, "查图鉴"),
      habitat: numberOrNull(row.habitat, `bestiary[${index}].habitat`, "查图鉴"),
      group: numberOrNull(row.group, `bestiary[${index}].group`, "查图鉴"),
      groupType: numberOrNull(row.groupType, `bestiary[${index}].groupType`, "查图鉴"),
    };
  });
}
