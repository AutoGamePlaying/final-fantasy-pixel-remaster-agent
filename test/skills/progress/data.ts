/**
 * Invented progress data shared by the progress tests: a small profile JSON under
 * test/fixtures/skills/progress/profiles and matching achievement master rows, account entries
 * and a save. No real achievement, monster or place name is used.
 */

import { join } from "node:path";
import { readProfile } from "../../../src/skills/progress/profiles/index.ts";
import type { GameProfile } from "../../../src/skills/progress/profiles/index.ts";

export const PROFILE_ROOT = join(import.meta.dirname, "..", "..", "fixtures", "skills", "progress");

export async function loadProfile(): Promise<GameProfile> {
  const read = await readProfile("ff5", { FFPR_DEPS: PROFILE_ROOT });
  if (read.message !== null) throw new Error(read.message);
  return read.profile;
}

export const DEFS = [
  {
    id: 1,
    api: "scenario_1",
    type: 1,
    typeName: "Scenario",
    value: 1,
    condition: 6,
    platform: 1,
  },
  {
    id: 2,
    api: "scenario_2",
    type: 1,
    typeName: "Scenario",
    value: 1,
    condition: 7,
    platform: 1,
  },
  {
    id: 3,
    api: "chest_2",
    type: 8,
    typeName: "ChestComplete",
    value: 2,
    condition: 0,
    platform: 1,
  },
  {
    id: 4,
    api: "chest_5",
    type: 8,
    typeName: "ChestComplete",
    value: 5,
    condition: 0,
    platform: 1,
  },
  {
    id: 5,
    api: "picture_2",
    type: 4,
    typeName: "PictureBookComplete",
    value: 2,
    condition: 0,
    platform: 1,
  },
  {
    id: 6,
    api: "kill_50",
    type: 3,
    typeName: "MonsterSubjugationCount",
    value: 50,
    condition: 0,
    platform: 1,
  },
  {
    id: 7,
    api: "level_10",
    type: 6,
    typeName: "MemberLevel",
    value: 10,
    condition: 0,
    platform: 1,
  },
  {
    id: 8,
    api: "job_1",
    type: 19,
    typeName: "JobMasters",
    value: 1,
    condition: 0,
    platform: 1,
  },
  {
    id: 9,
    api: "all_achievement",
    type: 9,
    typeName: "AllComplete",
    value: 11,
    condition: 0,
    platform: 1,
  },
  {
    id: 10,
    api: "total_gil",
    type: 18,
    typeName: "SlotTotalGil",
    value: 100,
    condition: 0,
    platform: 1,
  },
  {
    id: 11,
    api: "hidden_2",
    type: 15,
    typeName: "HiddenItems",
    value: 1,
    condition: 0,
    platform: 1,
  },
  {
    id: 12,
    api: "chest_2",
    type: 8,
    typeName: "ChestComplete",
    value: 99,
    condition: 0,
    platform: 2,
  },
];

export const ACCOUNT = [
  { api: "all_achievement", achieved: true, current: 0, max: 0 },
  { api: "scenario_1", achieved: true, current: 1, max: 1 },
  { api: "scenario_2", achieved: false, current: 0, max: 1 },
  { api: "chest_2", achieved: true, current: 2, max: 2 },
  { api: "picture_2", achieved: true, current: 3, max: 2 },
  { api: "kill_50", achieved: false, current: 60, max: 50 },
  { api: "total_gil", achieved: true, current: 150, max: 100 },
];

export const SAVE = {
  playTime: 2 * 3600 + 3 * 60 + 4,
  saveCount: 7,
  gil: 1234,
  totalGil: 150,
  kills: 60,
  battles: 50,
  chests: 2,
  openChestCount: 2,
  hiddenItems: 1,
  treasure: [
    { area: 1, name: "测试神殿", type: 1, total: 4, open: 2 },
    { area: 12, name: "测试城", type: 1, total: 3, open: 1 },
    { area: 12, name: "测试城", type: 2, total: 2, open: 1 },
    { area: 55, name: "测试封印之间", type: 2, total: 1, open: 0 },
    { area: 71, name: "测试塔", type: 1, total: 4, open: 2 },
    { area: 24, name: "测试城二", type: 1, total: 5, open: 0 },
    { area: 80, name: "普通地点", type: 1, total: 4, open: 3 },
  ],
  members: [
    {
      id: 1,
      name: "测试甲",
      level: 8,
      jobs: [
        { id: 1, level: 3, mastered: true },
        { id: 2, level: 1, mastered: false },
      ],
    },
    {
      id: 2,
      name: "测试乙",
      level: 12,
      jobs: [
        { id: 1, level: 2, mastered: true },
        { id: 3, level: 1, mastered: null },
      ],
    },
  ],
  releasedJobs: [1, 2, 3],
  flags: { "6": [1, 0, 0, 0], "7": [0, 0, 0, 0] },
};

/** One raw achievements query reply as the bridge sends it. */
export function reply(
  overrides: {
    defs?: unknown;
    account?: unknown;
    save?: unknown;
    treasure?: unknown;
    bestiary?: unknown;
  } = {},
): Record<string, unknown> {
  return {
    ok: true,
    achievements: {
      defs: overrides.defs === undefined ? DEFS : overrides.defs,
      account: overrides.account === undefined ? ACCOUNT : overrides.account,
      save: overrides.save === undefined ? SAVE : overrides.save,
      ...(overrides.treasure === undefined ? {} : { treasure: overrides.treasure }),
      bestiary: overrides.bestiary ?? null,
    },
  };
}
