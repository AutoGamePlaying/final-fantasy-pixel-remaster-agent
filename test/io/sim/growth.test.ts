import assert from "node:assert/strict";
import test from "node:test";
import {
  type CharacterExport,
  type GameCharacter,
  type GameData,
} from "../../../src/data/index.ts";
import { buildIndexes } from "../../../src/data/query/indexes.ts";
import { GameState } from "../../../src/io/sim/state.ts";
import type { PartyMemberState } from "../../../src/io/sim/types.ts";

const STATS = {
  strength: 26,
  vitality: 25,
  agility: 27,
  intelligence: 0,
  spirit: 0,
  magic: 28,
  luck: 0,
};

function character(id: number): GameCharacter {
  return {
    id,
    names: { ja: `テスト${id}`, en: `Test ${id}`, zhc: `测试${id}` },
    initialJobId: 3,
    initialJobNames: { ja: "テスト職", en: "Test Job", zhc: "测试职" },
    initialLevel: 1,
    initialExperience: 0,
    initialHp: 35,
    initialMp: 5,
    initialStats: STATS,
    growthCurveGroupId: 5,
    experienceTableGroupId: 1,
    baseHp: 0,
    baseMp: 0,
    baseStats: {
      strength: 2,
      vitality: 1,
      agility: 3,
      intelligence: 0,
      spirit: 0,
      magic: 4,
      luck: 0,
    },
    jobStats: {
      strength: 24,
      vitality: 24,
      agility: 24,
      intelligence: 0,
      spirit: 0,
      magic: 24,
      luck: 0,
    },
  };
}

function growth(level: number, hp: number, mp: number, strength = 0) {
  return {
    groupId: 5,
    level,
    hp,
    mp,
    stats: { strength, vitality: 0, agility: 0, intelligence: 0, spirit: 0, magic: 0, luck: 0 },
  };
}

function data(): GameData {
  const characters: CharacterExport = {
    characters: [character(1), character(2), character(3)],
    growth: [growth(1, 20, 3), growth(2, 25, 5, 1), growth(3, 30, 8, 1)],
    experience: [
      { groupId: 1, level: 1, totalExperience: 0 },
      { groupId: 1, level: 2, totalExperience: 10 },
      { groupId: 1, level: 3, totalExperience: 33 },
    ],
  };
  return buildIndexes(
    "ff1",
    { maps: [], items: [], characters, summary: { game: "ff1", maps: 0 } },
    { encounters: [], items: [], magic: [], maps: [], monsters: [], shops: [], treasures: [] },
  );
}

function member(characterId: number | undefined, hp = 30): PartyMemberState {
  return {
    ...(characterId === undefined ? {} : { characterId }),
    name: characterId === undefined ? "无编号" : `测试${characterId}`,
    jobId: 3,
    job: "测试职",
    level: 1,
    hp,
    maxHp: 35,
    mp: 5,
    maxMp: 5,
    statuses: [],
    skills: [],
    experience: 0,
    stats: STATS,
  };
}

function state(party: readonly PartyMemberState[]): GameState {
  return new GameState({
    position: { mapId: 1, cell: [0, 0], layer: null, facing: "Down" },
    party,
  });
}

void test("battle experience is floored and split among living members only", () => {
  const game = state([member(1), member(2, 10), member(3, 0)]);
  game.addExperience(25, data());

  const party = game.snapshot().party;
  assert.equal(party[0]?.experience, 12);
  assert.equal(party[1]?.experience, 12);
  assert.equal(party[2]?.experience, 0);
  assert.equal(party[0].level, 2);
  assert.equal(party[0].maxHp, 44);
  assert.equal(party[0].maxMp, 9);
  assert.equal(party[0].hp, 30);
  assert.equal(party[0].mp, 5);
  assert.equal(party[2].level, 1);
  assert.equal(party[2].maxHp, 35);
});

void test("one reward can cross several levels and raises maxima without healing", () => {
  const game = state([member(1, 17)]);
  game.updatePartyMember(1, { mp: 2 });
  game.addExperience(50, data());

  const grown = game.snapshot().party[0];
  assert.equal(grown?.level, 3);
  assert.equal(grown.experience, 50);
  assert.equal(grown.hp, 17);
  assert.equal(grown.maxHp, 53);
  assert.equal(grown.mp, 2);
  assert.equal(grown.maxMp, 15);
  assert.equal(grown.stats?.strength, 27);
});

void test("growth rejects members or master rows that have no character id", () => {
  assert.throws(() => {
    state([member(undefined)]).addExperience(10, data());
  }, /缺少 characterId/);
  assert.throws(() => {
    state([member(99)]).addExperience(10, data());
  }, /没有找到角色 99/);
});
