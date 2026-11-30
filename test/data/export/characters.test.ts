import assert from "node:assert/strict";
import test from "node:test";
import {
  buildCharacterExport,
  characterById,
  characterLevelAt,
  characterLevelForExperience,
  charactersNamed,
  parseMessageTable,
} from "../../../src/data/index.ts";
import { buildIndexes } from "../../../src/data/query/indexes.ts";

const STATUS = [
  "id,lv,exp,growth_curve_group_id,job_id,mes_id_name,hp,mp,strength,vitality,agility,intelligence,spirit,magic,luck",
  "7,1,0,23,3,CHAR_TEST,0,0,2,1,3,0,0,4,0",
].join("\n");
const DEFAULT_NAMES = "id,character_id,mes_id_name\n1,7,CHAR_DEFAULT\n";
const JOB = ["id,mes_id_name,strength,vitality,agility,magic", "3,JOB_TEST,24,24,24,24"].join("\n");
const INTERMEDIATE = [
  "id,character_id,job_id,growth_curve_group_id,exp_table_group_id",
  "23,7,3,5,1",
].join("\n");
const GROWTH = [
  "id,group_id,lv,insert_type_1,hp_value1,mp_value1,strength,vitality,agility,intelligence,spirit,magic,luck",
  "1,5,1,3,20,3,0,0,0,0,0,0,0",
  "2,5,2,3,25,5,1,0,0,0,0,0,0",
  "3,5,3,3,30,8,1,0,0,0,0,0,0",
].join("\n");
const EXPERIENCE = [
  "id,type_id,group_id,lv,total_exp",
  "1,1,1,1,0",
  "2,1,1,2,10",
  "3,1,1,3,33",
].join("\n");

function messages(text: string): Map<string, string> {
  return parseMessageTable(text);
}

function characterExport() {
  return buildCharacterExport(STATUS, DEFAULT_NAMES, JOB, INTERMEDIATE, GROWTH, EXPERIENCE, {
    ja: messages("CHAR_DEFAULT\tテスト子\nJOB_TEST\tテスト職\n"),
    en: messages("CHAR_DEFAULT\tTest Child\nJOB_TEST\tTest Job\n"),
    zhc: messages("CHAR_DEFAULT\t测试子\nJOB_TEST\t测试职\n"),
  });
}

void test("character export derives initial HP, MP and stats from master tables", () => {
  const exported = characterExport();
  const character = exported.characters[0];
  assert.ok(character);
  assert.equal(character.id, 7);
  assert.equal(character.initialLevel, 1);
  assert.equal(character.initialHp, 35);
  assert.equal(character.initialMp, 5);
  assert.deepEqual(character.initialStats, {
    strength: 26,
    vitality: 25,
    agility: 27,
    intelligence: 0,
    spirit: 0,
    magic: 28,
    luck: 0,
  });
  assert.equal(character.initialJobNames.zhc, "测试职");
});

void test("trilingual character names resolve one id and experience selects exact table levels", () => {
  const data = buildIndexes(
    "ff1",
    { maps: [], items: [], characters: characterExport(), summary: { game: "ff1", maps: 0 } },
    { encounters: [], items: [], magic: [], maps: [], monsters: [], shops: [], treasures: [] },
  );
  for (const name of ["テスト子", "测试子", "Test Child"]) {
    assert.equal(charactersNamed(data, name).values[0]?.id, 7);
  }
  assert.equal(characterById(data, 7).value?.names.en, "Test Child");
  assert.equal(characterLevelForExperience(data, 7, 9).value, 1);
  assert.equal(characterLevelForExperience(data, 7, 10).value, 2);
  assert.equal(characterLevelForExperience(data, 7, 50).value, 3);
  assert.deepEqual(characterLevelAt(data, 7, 3).value, {
    level: 3,
    maxHp: 53,
    maxMp: 15,
    stats: {
      strength: 27,
      vitality: 25,
      agility: 27,
      intelligence: 0,
      spirit: 0,
      magic: 28,
      luck: 0,
    },
  });
  assert.equal(characterById(data, 999).value, undefined);
});
