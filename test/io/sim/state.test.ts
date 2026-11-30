import assert from "node:assert/strict";
import test from "node:test";
import { GameState } from "../../../src/io/sim/state.ts";
import type { GameStateInit } from "../../../src/io/sim/types.ts";

function initialState(overrides: Partial<GameStateInit> = {}): GameState {
  return new GameState({
    position: { mapId: 2, cell: [1, 1], layer: 1, facing: "Down" },
    party: [
      {
        name: "测试勇者",
        job: "自由人",
        level: 1,
        hp: 30,
        maxHp: 30,
        mp: 5,
        maxMp: 5,
        statuses: [],
        skills: [],
      },
    ],
    items: [{ itemId: 10, count: 1 }],
    money: 100,
    ...overrides,
  });
}

void test("position, facing, scene and vehicle changes appear in the snapshot", () => {
  const state = initialState();
  state.moveTo([2, 2]);
  state.setFacing("Left");
  state.setScene("dialog");
  state.setVehicle({ kind: "chocobo", mapId: 2, cell: [2, 2], riding: false });
  state.setRiding(true);
  state.changeMap(3, [2, 2], 1);

  const snapshot = state.snapshot();
  assert.deepEqual(snapshot.position, {
    mapId: 3,
    cell: [2, 2],
    layer: 1,
    facing: "Left",
  });
  assert.equal(snapshot.scene, "dialog");
  assert.deepEqual(snapshot.vehicle, {
    kind: "chocobo",
    mapId: 2,
    cell: [2, 2],
    riding: true,
  });
});

void test("setting and clearing one flag keeps other bits and kinds independent", () => {
  const state = initialState();
  state.setFlag("ScenarioFlag1", 0, 1);
  state.setFlag("ScenarioFlag1", 3, 2);
  state.setFlag("ScenarioFlag2", 0, 1);
  assert.equal(state.flagValue("ScenarioFlag1", 0), 1);
  assert.equal(state.flagValue("ScenarioFlag1", 3), 2);

  state.clearFlag("ScenarioFlag1", 0);
  assert.equal(state.flagValue("ScenarioFlag1", 0), undefined);
  assert.equal(state.flagValue("ScenarioFlag1", 3), 2);
  assert.deepEqual(state.snapshot().flags, [
    { kind: "ScenarioFlag1", index: 3, value: 2 },
    { kind: "ScenarioFlag2", index: 0, value: 1 },
  ]);
});

void test("opening the same chest twice adds the reward only once", () => {
  const state = initialState();
  assert.equal(state.openChest(2, 11, { itemId: 10, count: 2 }), true);
  assert.equal(state.openChest(2, 11, { itemId: 10, count: 2 }), false);

  const snapshot = state.snapshot();
  assert.deepEqual(snapshot.items, [{ itemId: 10, count: 3 }]);
  assert.deepEqual(snapshot.openedChests, [{ mapId: 2, flagId: 11 }]);
  assert.equal(state.isChestOpen(2, 11), true);
  assert.equal(state.isChestOpen(2, 12), false);
});

void test("items and money add, remove and reject spending more than held", () => {
  const state = initialState();
  state.addItem(20, 2);
  state.addItem(10, 1);
  state.removeItem(10, 2);
  state.addMoney(50);
  state.removeMoney(120);
  assert.deepEqual(state.snapshot().items, [{ itemId: 20, count: 2 }]);
  assert.equal(state.snapshot().money, 30);

  assert.throws(() => {
    state.removeItem(20, 3);
  }, /只有 2 个/);
  assert.throws(() => {
    state.removeMoney(31);
  }, /只有 30 金币/);
});

void test("party members can join, change status, learn skills and leave", () => {
  const state = initialState();
  state.addPartyMember({
    name: "测试法师",
    job: "白魔导士",
    level: 1,
    hp: 20,
    maxHp: 20,
    mp: 12,
    maxMp: 12,
    statuses: [],
    skills: [],
  });
  state.updatePartyMember("测试勇者", {
    hp: 12,
    statuses: ["中毒"],
    skills: ["治疗"],
  });
  state.updatePartyMember("测试法师", { level: 2, mp: 20, maxMp: 24 });
  state.removePartyMember("测试勇者");

  const party = state.snapshot().party;
  assert.equal(party.length, 1);
  const member = party[0];
  assert.ok(member);
  assert.equal(member.name, "测试法师");
  assert.equal(member.level, 2);
  assert.throws(() => {
    state.addPartyMember({
      name: "测试法师",
      job: "白魔导士",
      level: 2,
      hp: 20,
      maxHp: 20,
      mp: 20,
      maxMp: 24,
      statuses: [],
      skills: [],
    });
  }, /已经有/);
});

void test("bestiary, one-off events and the fake clock only move forward", () => {
  const state = initialState();
  assert.equal(state.registerBestiary(500), true);
  assert.equal(state.registerBestiary(500), false);
  assert.equal(state.triggerEvent("2:ev_test.json:7"), true);
  assert.equal(state.triggerEvent("2:ev_test.json:7"), false);
  state.advanceClock(250);
  state.advanceClock(500);

  const snapshot = state.snapshot();
  assert.deepEqual(snapshot.bestiary, [500]);
  assert.deepEqual(snapshot.triggeredEvents, ["2:ev_test.json:7"]);
  assert.equal(snapshot.clockMs, 750);
  assert.throws(() => {
    state.advanceClock(-1);
  }, /不能为负数/);
});

void test("a snapshot is a frozen copy unaffected by later state changes", () => {
  const state = initialState();
  const snapshot = state.snapshot();
  state.addItem(20, 1);
  state.addMoney(50);
  state.setFlag("ScenarioFlag1", 0, 1);
  state.updatePartyMember("测试勇者", { hp: 1, statuses: ["石化"] });
  state.advanceClock(100);

  assert.deepEqual(snapshot.items, [{ itemId: 10, count: 1 }]);
  assert.equal(snapshot.money, 100);
  assert.deepEqual(snapshot.flags, []);
  const member = snapshot.party[0];
  assert.ok(member);
  assert.equal(member.hp, 30);
  assert.deepEqual(member.statuses, []);
  assert.equal(snapshot.clockMs, 0);
  assert.equal(Object.isFrozen(snapshot), true);
  assert.equal(Object.isFrozen(snapshot.party), true);
  assert.equal(Object.isFrozen(snapshot.party[0]), true);
  assert.equal(Object.isFrozen(snapshot.position.cell), true);
});
