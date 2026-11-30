import assert from "node:assert/strict";
import test from "node:test";
import type { GameData, GameItemDetails } from "../../../src/data/index.ts";
import { GameRepository } from "../../../src/io/sim/repository.ts";
import { GameState } from "../../../src/io/sim/state.ts";
import type { PartyMemberState } from "../../../src/io/sim/types.ts";
import { cast, useItem } from "../../../src/skills/index.ts";
import { repositoryAndData, simIO, testParty } from "./field-helpers.ts";

function member(overrides: Partial<PartyMemberState> = {}): PartyMemberState {
  const base = testParty()[0];
  assert.ok(base);
  return { ...base, name: "测试勇者", ...overrides };
}

function stateWith(
  party: PartyMemberState[],
  items: { itemId: number; count: number }[],
): GameState {
  return new GameState({
    position: { mapId: 5, cell: [1, 1], layer: 1, facing: "Right" },
    party,
    items,
  });
}

function dataWithItem(data: GameData, item: GameItemDetails): GameData {
  const items = new Map(data.indexes.items);
  items.set(item.id, [item]);
  return { ...data, items: [...data.items, item], indexes: { ...data.indexes, items } };
}

void test("using a recovery potion from the field menu raises HP by the data value and spends one", async () => {
  const { repository } = await repositoryAndData();
  const state = stateWith([member({ hp: 30, maxHp: 200 })], [{ itemId: 10, count: 2 }]);
  const io = simIO(state, repository);

  assert.equal(await useItem(io, "测试药水", "测试勇者"), "给 测试勇者 用了「测试药水」:HP 30→130");
  const after = state.snapshot();
  assert.equal(after.party[0]?.hp, 130);
  assert.deepEqual(after.items, [{ itemId: 10, count: 1 }]);
});

void test("a phoenix down revives a fallen member and leaves the bag with one fewer", async () => {
  const { data } = await repositoryAndData();
  const potion = data.items.find((item) => item.id === 10);
  assert.ok(potion);
  const phoenix: GameItemDetails = {
    ...potion,
    id: 55,
    typeValue: 3,
    names: { ja: "フェニックスの尾", en: "Phoenix Down", zhc: "不死鸟之尾" },
    cures: [],
    restores: null,
    revive: { hpPercent: 25 },
  };
  const repository = new GameRepository(dataWithItem(data, phoenix));
  const state = stateWith([member({ hp: 0, maxHp: 100 })], [{ itemId: 55, count: 1 }]);
  const io = simIO(state, repository);

  assert.equal(
    await useItem(io, "不死鸟之尾", "测试勇者"),
    "给 测试勇者 用了「不死鸟之尾」:HP 0→25",
  );
  const after = state.snapshot();
  assert.equal(after.party[0]?.hp, 25);
  assert.deepEqual(after.items, []);
});

void test("white healing magic spends MP and raises the target's HP through the field menu", async () => {
  const { data } = await repositoryAndData();
  const original = data.magic[0];
  assert.ok(original);
  const cure = { ...original, id: 902, name: "治疗", school: "White", mp: 4, cures: [] };
  const repository = new GameRepository({ ...data, magic: [...data.magic, cure] });
  const state = stateWith(
    [member({ hp: 50, maxHp: 100, mp: 10, maxMp: 10, skills: ["治疗"] })],
    [],
  );
  const io = simIO(state, repository);

  assert.match(await cast(io, "测试勇者", "治疗", "测试勇者"), /HP 50→98,MP 10→6/);
  const after = state.snapshot();
  const healed = after.party[0];
  assert.ok(healed);
  assert.equal(healed.hp, 98);
  assert.equal(healed.mp, 6);
});
