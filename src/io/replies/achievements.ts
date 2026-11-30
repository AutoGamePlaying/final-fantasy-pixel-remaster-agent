/**
 * `query("achievements")`: achievement master rows, the account layer and this save's progress
 * (bridge/README.md `查询通道` achievements). A missing master/account/save/bestiary section
 * stays null; a null row inside the master/account arrays is skipped (the bridge can write those
 * holes), while a row of the wrong type or with a bad field is an error, not silently dropped.
 */

import {
  booleanOrNull,
  listOrEmpty,
  listOrNull,
  nameOrNull,
  nullableNumbersOrEmpty,
  numberOrNull,
  recordOrNull,
  replyMember,
  stringOrNull,
} from "./common.ts";

export interface AchievementTreasure {
  /** GpsAreaId the chests belong to. */
  readonly area: number | null;
  /** Area display name. */
  readonly name: string | null;
  /** TreasureType: 1 chest, 2 hidden item. */
  readonly type: number | null;
  /** How many boxes of this kind/area exist. */
  readonly total: number | null;
  /** How many are open; null when a flag read threw. */
  readonly open: number | null;
}

export interface AchievementBestiaryEntry {
  /** Bestiary number the book shows. */
  readonly number: number | null;
  readonly name: string | null;
  /** True when any master form of this number has a positive defeat count. */
  readonly registered: boolean | null;
  /** Habitat area ids. */
  readonly areas: number[];
}

export interface AchievementBestiary {
  readonly entries: AchievementBestiaryEntry[];
  /** Area id (as a string key) → area name. */
  readonly areas: Readonly<Record<string, string | null>>;
}

export interface AchievementDefinition {
  readonly id: number | null;
  /** Steam API name. */
  readonly api: string | null;
  readonly type: number | null;
  readonly typeName: string | null;
  /** Target value; 0 means "read it from the API name's suffix". */
  readonly value: number | null;
  readonly condition: number | null;
  /** PlatformType: 1 Steam, 2 Google Play, 3 iOS. */
  readonly platform: number | null;
}

export interface AchievementAccount {
  readonly api: string | null;
  readonly achieved: boolean | null;
  readonly current: number | null;
  readonly max: number | null;
  readonly name: string | null;
  readonly description: string | null;
}

export interface AchievementJob {
  readonly id: number | null;
  readonly level: number | null;
  /** The game's own job-mastery test; null outside FF5. */
  readonly mastered: boolean | null;
}

export interface AchievementMember {
  readonly id: number | null;
  readonly name: string | null;
  readonly level: number | null;
  readonly jobs: AchievementJob[];
}

export interface AchievementSave {
  /** Play time in seconds. */
  readonly playTime: number | null;
  readonly saveCount: number | null;
  readonly gil: number | null;
  /** FF1-FF3 have no total gil, so this is null there. */
  readonly totalGil: number | null;
  readonly kills: number | null;
  readonly battles: number | null;
  readonly chests: number | null;
  readonly openChestCount: number | null;
  readonly hiddenItems: number | null;
  /** Per-area treasure totals; null when the read failed. */
  readonly treasure: AchievementTreasure[] | null;
  readonly members: AchievementMember[] | null;
  readonly releasedJobs: number[] | null;
  /** Condition id → four scenario-flag banks. */
  readonly flags: Readonly<Record<string, (number | null)[]>> | null;
}

export interface Achievements {
  /** Null when the achievement master could not be read; rows with a null id are skipped. */
  readonly defs: AchievementDefinition[] | null;
  /** Null before the account layer exists (title screen); null rows are skipped. */
  readonly account: AchievementAccount[] | null;
  /** Null when no save is loaded. */
  readonly save: AchievementSave | null;
  /** Top-level per-area treasure totals; the bridge writes it when no save is loaded. */
  readonly treasure: AchievementTreasure[] | null;
  /** Null when the bestiary read failed. */
  readonly bestiary: AchievementBestiary | null;
}

const ACTION = "查成就";

export function parseAchievements(reply: unknown): Achievements {
  const body = recordOrNull(replyMember(reply, "achievements", ACTION), "achievements", ACTION);
  if (body === null) {
    return { defs: null, account: null, save: null, treasure: null, bestiary: null };
  }
  return {
    defs: parseNullableRows(body.defs, "achievements.defs", parseDefinition),
    account: parseNullableRows(body.account, "achievements.account", parseAccount),
    save: parseSave(body.save),
    treasure: parseTreasureRows(body.treasure, "achievements.treasure"),
    bestiary: parseBestiary(body.bestiary),
  };
}

/** Rows that must be a list when present; null/absent stays null. Null rows are skipped. */
function parseNullableRows<T>(
  value: unknown,
  path: string,
  parse: (value: unknown, path: string) => T,
): T[] | null {
  const rows = listOrNull(value, path, ACTION);
  return rows === null ? null : parseRows(rows, path, parse);
}

function parseRows<T>(
  value: unknown,
  path: string,
  parse: (value: unknown, path: string) => T,
): T[] {
  const rows = listOrEmpty(value, path, ACTION);
  const out: T[] = [];
  rows.forEach((row, index) => {
    // The bridge's master arrays can carry null holes; that row carries no data.
    if (row === null || row === undefined) return;
    out.push(parse(row, `${path}[${index}]`));
  });
  return out;
}

function parseTreasureRows(value: unknown, path: string): AchievementTreasure[] | null {
  return parseNullableRows(value, path, parseTreasure);
}

function parseDefinition(value: unknown, path: string): AchievementDefinition {
  const body = recordOrNull(value, path, ACTION);
  if (body === null) throw new Error(`${ACTION}失败:${path} 不是对象`);
  return {
    id: numberOrNull(body.id, `${path}.id`, ACTION),
    api: stringOrNull(body.api, `${path}.api`, ACTION),
    type: numberOrNull(body.type, `${path}.type`, ACTION),
    typeName: nameOrNull(body.typeName, `${path}.typeName`, ACTION),
    value: numberOrNull(body.value, `${path}.value`, ACTION),
    condition: numberOrNull(body.condition, `${path}.condition`, ACTION),
    platform: numberOrNull(body.platform, `${path}.platform`, ACTION),
  };
}

function parseAccount(value: unknown, path: string): AchievementAccount {
  const body = recordOrNull(value, path, ACTION);
  if (body === null) throw new Error(`${ACTION}失败:${path} 不是对象`);
  return {
    api: stringOrNull(body.api, `${path}.api`, ACTION),
    achieved: booleanOrNull(body.achieved, `${path}.achieved`, ACTION),
    current: numberOrNull(body.current, `${path}.current`, ACTION),
    max: numberOrNull(body.max, `${path}.max`, ACTION),
    name: nameOrNull(body.name, `${path}.name`, ACTION),
    description: stringOrNull(body.description, `${path}.description`, ACTION),
  };
}

function parseJob(value: unknown, path: string): AchievementJob {
  const body = recordOrNull(value, path, ACTION);
  if (body === null) throw new Error(`${ACTION}失败:${path} 不是对象`);
  return {
    id: numberOrNull(body.id, `${path}.id`, ACTION),
    level: numberOrNull(body.level, `${path}.level`, ACTION),
    mastered: booleanOrNull(body.mastered, `${path}.mastered`, ACTION),
  };
}

function parseMember(value: unknown, path: string): AchievementMember {
  const body = recordOrNull(value, path, ACTION);
  if (body === null) throw new Error(`${ACTION}失败:${path} 不是对象`);
  return {
    id: numberOrNull(body.id, `${path}.id`, ACTION),
    name: nameOrNull(body.name, `${path}.name`, ACTION),
    level: numberOrNull(body.level, `${path}.level`, ACTION),
    jobs: listOrEmpty(body.jobs, `${path}.jobs`, ACTION).map((item, index) =>
      parseJob(item, `${path}.jobs[${index}]`),
    ),
  };
}

function parseTreasure(value: unknown, path: string): AchievementTreasure {
  const body = recordOrNull(value, path, ACTION);
  if (body === null) throw new Error(`${ACTION}失败:${path} 不是对象`);
  return {
    area: numberOrNull(body.area, `${path}.area`, ACTION),
    name: nameOrNull(body.name, `${path}.name`, ACTION),
    type: numberOrNull(body.type, `${path}.type`, ACTION),
    total: numberOrNull(body.total, `${path}.total`, ACTION),
    open: numberOrNull(body.open, `${path}.open`, ACTION),
  };
}

function parseSave(value: unknown): AchievementSave | null {
  const body = recordOrNull(value, "achievements.save", ACTION);
  if (body === null) return null;
  return {
    playTime: numberOrNull(body.playTime, "achievements.save.playTime", ACTION),
    saveCount: numberOrNull(body.saveCount, "achievements.save.saveCount", ACTION),
    gil: numberOrNull(body.gil, "achievements.save.gil", ACTION),
    totalGil: numberOrNull(body.totalGil, "achievements.save.totalGil", ACTION),
    kills: numberOrNull(body.kills, "achievements.save.kills", ACTION),
    battles: numberOrNull(body.battles, "achievements.save.battles", ACTION),
    chests: numberOrNull(body.chests, "achievements.save.chests", ACTION),
    openChestCount: numberOrNull(body.openChestCount, "achievements.save.openChestCount", ACTION),
    hiddenItems: numberOrNull(body.hiddenItems, "achievements.save.hiddenItems", ACTION),
    treasure:
      body.treasure === undefined || body.treasure === null
        ? null
        : listOrEmpty(body.treasure, "achievements.save.treasure", ACTION).map((item, index) =>
            parseTreasure(item, `achievements.save.treasure[${index}]`),
          ),
    members:
      body.members === undefined || body.members === null
        ? null
        : listOrEmpty(body.members, "achievements.save.members", ACTION).map((item, index) =>
            parseMember(item, `achievements.save.members[${index}]`),
          ),
    releasedJobs:
      body.releasedJobs === undefined || body.releasedJobs === null
        ? null
        : nullableNumbersOrEmpty(
            body.releasedJobs,
            "achievements.save.releasedJobs",
            ACTION,
          ).filter((id): id is number => id !== null),
    flags: parseFlags(body.flags),
  };
}

function parseFlags(value: unknown): Record<string, (number | null)[]> | null {
  const source = recordOrNull(value, "achievements.save.flags", ACTION);
  if (source === null) return null;
  const out: Record<string, (number | null)[]> = {};
  for (const [key, item] of Object.entries(source)) {
    out[key] = listOrEmpty(item, `achievements.save.flags.${key}`, ACTION).map((bank, index) =>
      numberOrNull(bank, `achievements.save.flags.${key}[${index}]`, ACTION),
    );
  }
  return out;
}

function parseBestiary(value: unknown): AchievementBestiary | null {
  const body = recordOrNull(value, "achievements.bestiary", ACTION);
  if (body === null) return null;
  const rawAreas = recordOrNull(body.areas, "achievements.bestiary.areas", ACTION);
  const areas: Record<string, string | null> = {};
  if (rawAreas !== null) {
    for (const [key, item] of Object.entries(rawAreas)) {
      areas[key] = nameOrNull(item, `achievements.bestiary.areas.${key}`, ACTION);
    }
  }
  return {
    entries: listOrEmpty(body.entries, "achievements.bestiary.entries", ACTION).map((item, index) =>
      parseBestiaryEntry(item, `achievements.bestiary.entries[${index}]`),
    ),
    areas,
  };
}

function parseBestiaryEntry(value: unknown, path: string): AchievementBestiaryEntry {
  const body = recordOrNull(value, path, ACTION);
  if (body === null) throw new Error(`${ACTION}失败:${path} 不是对象`);
  return {
    number: numberOrNull(body.number, `${path}.number`, ACTION),
    name: nameOrNull(body.name, `${path}.name`, ACTION),
    registered: booleanOrNull(body.registered, `${path}.registered`, ACTION),
    areas: numbers(body.areas, `${path}.areas`),
  };
}

function numbers(value: unknown, path: string): number[] {
  return listOrEmpty(value, path, ACTION).map((item, index) => {
    if (typeof item !== "number" || !Number.isFinite(item)) {
      throw new Error(`${ACTION}失败:${path}[${index}] 不是数字`);
    }
    return item;
  });
}
