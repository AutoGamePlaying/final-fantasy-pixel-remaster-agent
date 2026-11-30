import type { CharacterStats, GameCharacter, GameData } from "../../../../src/data/index.ts";

export const TEST_CHARACTER_ID = 1;

const STATS: CharacterStats = {
  strength: 0,
  vitality: 0,
  agility: 0,
  intelligence: 0,
  spirit: 0,
  magic: 0,
  luck: 0,
};

const CHARACTER: GameCharacter = {
  id: TEST_CHARACTER_ID,
  names: { ja: "テスト勇者", en: "Test Hero", zhc: "测试勇者" },
  initialJobId: 1,
  initialJobNames: { ja: "すっぴん", en: "Freelancer", zhc: "自由人" },
  initialLevel: 1,
  initialExperience: 0,
  initialHp: 30,
  initialMp: 5,
  initialStats: STATS,
  growthCurveGroupId: 1,
  experienceTableGroupId: 1,
  baseHp: 0,
  baseMp: 0,
  baseStats: STATS,
  jobStats: STATS,
};

/** Keep runner fixtures on one unchanged level while testing stations, not character growth. */
export function withTestCharacterData(data: GameData): GameData {
  return {
    ...data,
    characters: [CHARACTER],
    characterGrowth: [{ groupId: 1, level: 1, hp: 30, mp: 5, stats: STATS }],
    characterExperience: [
      { groupId: 1, level: 1, totalExperience: 0 },
      { groupId: 1, level: 2, totalExperience: 1_000_000_000 },
    ],
    indexes: { ...data.indexes, characters: new Map([[TEST_CHARACTER_ID, [CHARACTER]]]) },
  };
}

export const TEST_CHARACTER_STATS = STATS;
