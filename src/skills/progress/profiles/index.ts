/**
 * Reading one title's profile from <deps>/profiles/<ffN>.json. The profile is public-page and
 * guide data, so it is a runtime file and never part of the source tree (docs/migration-plan.md
 * §2 principle 6). A missing or unusable file is not an error: the caller gets an empty profile
 * plus a Chinese explanation to show, so progress pages still open before the data is exported.
 */

import { readFile } from "node:fs/promises";
import { join } from "node:path";
import { byKey, depsDir, describeError, isMissingFile, isRecord } from "../../../shared/index.ts";
import type {
  AchievementInfo,
  AreaGoal,
  GameProfile,
  MissableRule,
  OneTimePlace,
} from "./types.ts";

export type {
  AchievementInfo,
  AreaGoal,
  GameProfile,
  MissableRule,
  OneTimePlace,
} from "./types.ts";

/** One profile read: the data, or an empty profile and the reason it is empty. */
export interface ProfileRead {
  readonly profile: GameProfile;
  /** null when the file was read and checked; otherwise a Chinese explanation. */
  readonly message: string | null;
}

/** The profile of a title before any data file is available. */
export function emptyProfile(key: string): GameProfile {
  return {
    key,
    achievements: [],
    oneTimePlaces: [],
    bestiaryMissables: [],
    areaGoals: [],
    elements: {},
  };
}

/**
 * Read <deps>/profiles/<ffN>.json. A missing file returns an empty profile with a Chinese
 * message; an unreadable, non-JSON or wrongly shaped file does the same, so a bad file never
 * stops the panel from opening. An unknown game key still throws, as the shared registry does.
 */
export async function readProfile(
  key: string,
  env: NodeJS.ProcessEnv = process.env,
  signal?: AbortSignal,
): Promise<ProfileRead> {
  const game = byKey(key);
  const path = join(depsDir(env), "profiles", `${game.key}.json`);
  let raw: string;
  try {
    raw = await readFile(path, { encoding: "utf8", signal });
  } catch (error) {
    if (isMissingFile(error)) {
      return {
        profile: emptyProfile(game.key),
        message: `没有 ${game.label} 的档案 ${path};成就、一次性宝箱和限定图鉴按空处理。`,
      };
    }
    signal?.throwIfAborted();
    return {
      profile: emptyProfile(game.key),
      message: `读不了 ${game.label} 的档案 ${path}:${describeError(error)}`,
    };
  }

  let value: unknown;
  try {
    value = JSON.parse(raw);
  } catch (error) {
    signal?.throwIfAborted();
    return {
      profile: emptyProfile(game.key),
      message: `档案 ${path} 不是合法 JSON:${describeError(error)}`,
    };
  }

  try {
    return { profile: parseProfile(value, game.key), message: null };
  } catch (error) {
    signal?.throwIfAborted();
    return {
      profile: emptyProfile(game.key),
      message: `档案 ${path} 格式不对:${describeError(error)}`,
    };
  }
}

interface Narrow {
  readonly value: unknown;
  readonly path: string;
}

function recordOf({ value, path }: Narrow): Record<string, unknown> {
  if (!isRecord(value)) throw new Error(`${path} 不是对象`);
  return value;
}

function stringOf({ value, path }: Narrow): string {
  if (typeof value !== "string") throw new Error(`${path} 不是字符串`);
  return value;
}

function booleanOf({ value, path }: Narrow): boolean {
  if (typeof value !== "boolean") throw new Error(`${path} 不是布尔值`);
  return value;
}

function numberOf({ value, path }: Narrow): number {
  if (typeof value !== "number" || !Number.isFinite(value)) {
    throw new Error(`${path} 不是数字`);
  }
  return value;
}

/** A missing list is empty; a present field of another type is an error. */
function listAt(value: unknown, path: string): unknown[] {
  if (value === undefined || value === null) return [];
  if (!Array.isArray(value)) throw new Error(`${path} 不是数组`);
  return value;
}

function numbersAt(value: unknown, path: string): number[] {
  return listAt(value, path).map((item, index) =>
    numberOf({ value: item, path: `${path}[${index}]` }),
  );
}

function parseAchievement(value: unknown, path: string): AchievementInfo {
  const row = recordOf({ value, path });
  return {
    api: stringOf({ value: row.api, path: `${path}.api` }),
    name: stringOf({ value: row.name, path: `${path}.name` }),
    description: stringOf({ value: row.description, path: `${path}.description` }),
    hidden: booleanOf({ value: row.hidden, path: `${path}.hidden` }),
  };
}

function parseOneTimePlace(value: unknown, path: string): OneTimePlace {
  const row = recordOf({ value, path });
  const past = row.past;
  return {
    area: numberOf({ value: row.area, path: `${path}.area` }),
    until: stringOf({ value: row.until, path: `${path}.until` }),
    ...(past === undefined ? {} : { past: stringOf({ value: past, path: `${path}.past` }) }),
  };
}

function parseMissableRule(value: unknown, path: string): MissableRule {
  const row = recordOf({ value, path });
  const past = row.past;
  return {
    numbers: numbersAt(row.numbers, `${path}.numbers`),
    areas: numbersAt(row.areas, `${path}.areas`),
    until: stringOf({ value: row.until, path: `${path}.until` }),
    ...(past === undefined ? {} : { past: stringOf({ value: past, path: `${path}.past` }) }),
  };
}

function parseAreaGoal(value: unknown, path: string): AreaGoal {
  const row = recordOf({ value, path });
  const kind = row.kind;
  if (kind !== "chest" && kind !== "hidden") {
    throw new Error(`${path}.kind 不是 chest 或 hidden`);
  }
  return {
    api: stringOf({ value: row.api, path: `${path}.api` }),
    area: numberOf({ value: row.area, path: `${path}.area` }),
    kind,
  };
}

function parseElements(value: unknown, path: string): Record<number, string> {
  if (value === undefined || value === null) return {};
  const row = recordOf({ value, path });
  const elements: Record<number, string> = {};
  for (const [key, name] of Object.entries(row)) {
    const id = Number(key);
    if (!Number.isInteger(id) || id < 0) throw new Error(`${path}.${key} 不是属性编号`);
    elements[id] = stringOf({ value: name, path: `${path}.${key}` });
  }
  return elements;
}

/** Check one JSON value against the profile shape; the requested key wins over the file's. */
export function parseProfile(value: unknown, key: string): GameProfile {
  const body = recordOf({ value, path: "档案" });
  const hiddenItemAchievement = body.hiddenItemAchievement;
  const chestCompletionAchievement = body.chestCompletionAchievement;
  return {
    key,
    ...(hiddenItemAchievement === undefined
      ? {}
      : {
          hiddenItemAchievement: stringOf({
            value: hiddenItemAchievement,
            path: "hiddenItemAchievement",
          }),
        }),
    ...(chestCompletionAchievement === undefined
      ? {}
      : {
          chestCompletionAchievement: stringOf({
            value: chestCompletionAchievement,
            path: "chestCompletionAchievement",
          }),
        }),
    achievements: listAt(body.achievements, "achievements").map((item, index) =>
      parseAchievement(item, `achievements[${index}]`),
    ),
    oneTimePlaces: listAt(body.oneTimePlaces, "oneTimePlaces").map((item, index) =>
      parseOneTimePlace(item, `oneTimePlaces[${index}]`),
    ),
    bestiaryMissables: listAt(body.bestiaryMissables, "bestiaryMissables").map((item, index) =>
      parseMissableRule(item, `bestiaryMissables[${index}]`),
    ),
    areaGoals: listAt(body.areaGoals, "areaGoals").map((item, index) =>
      parseAreaGoal(item, `areaGoals[${index}]`),
    ),
    elements: parseElements(body.elements, "elements"),
  };
}
