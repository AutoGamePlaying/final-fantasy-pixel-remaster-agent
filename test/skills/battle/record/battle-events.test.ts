import assert from "node:assert/strict";
import test from "node:test";
import type {
  BattleActEvent,
  BattleAiEvent,
  BattleHitEvent,
  BattleUnitRef,
} from "../../../../src/io/index.ts";
import {
  BattleLog,
  RESULT_TEXT,
  type BattleStart,
} from "../../../../src/skills/battle/record/index.ts";

const START: BattleStart = {
  mapId: 9002,
  mapName: "测试神殿",
  boss: true,
  enemies: [
    {
      name: "测试首领",
      id: 9201,
      book: 9201,
      maxHp: 500,
      hp: 480,
      mp: null,
      status: [],
      boss: true,
    },
  ],
  party: [
    {
      name: "角色甲",
      id: 9001,
      book: null,
      maxHp: 100,
      hp: 97,
      mp: 10,
      status: [],
      boss: false,
    },
  ],
  table: { kind: "boss", mapId: 9002 },
  startedAt: "2026-11-03T10:00:00.000Z",
  startedMs: 0,
};

const HEADER = { seq: null, t: null, frame: null, error: null } as const;

function unit(overrides: Partial<BattleUnitRef> = {}): BattleUnitRef {
  return {
    side: null,
    name: null,
    id: null,
    book: null,
    hp: null,
    maxHp: null,
    ...overrides,
  };
}

function battleAct(overrides: Partial<BattleActEvent> = {}): BattleActEvent {
  return {
    ...HEADER,
    type: "battle.act",
    actor: null,
    command: null,
    abilities: null,
    items: null,
    targets: null,
    act: null,
    use: null,
    targetType: null,
    auto: null,
    counter: null,
    counterCount: null,
    ...overrides,
  };
}

function battleHit(overrides: Partial<BattleHitEvent> = {}): BattleHitEvent {
  return {
    ...HEADER,
    type: "battle.hit",
    act: null,
    target: null,
    value: null,
    hit: null,
    hitCount: null,
    miss: false,
    heal: false,
    conditions: [],
    ...overrides,
  };
}

void test("battle.act and battle.hit are kept in the record and shown in the live timeline", async () => {
  const battle = await BattleLog.load("ff5", undefined);
  const session = battle.start(START);
  battle.noteEvent(
    battleAct({
      actor: unit({ side: "enemy", name: "测试首领", id: 9201 }),
      command: { id: 1, name: "攻击" },
      abilities: null,
      targets: [unit({ side: "player", name: "角色甲", id: 9001 })],
      counter: false,
    }),
    12_000,
  );
  battle.noteEvent(
    battleHit({
      act: {
        actor: unit({ side: "enemy", name: "测试首领", id: 9201 }),
        command: { id: 1, name: "攻击" },
        abilities: null,
        counter: true,
      },
      target: unit({ side: "player", name: "角色甲", id: 9001 }),
      value: 3,
      hit: "Hit",
      hitCount: 1,
      miss: false,
      heal: false,
      conditions: [{ name: "毒", change: "add" }],
    }),
    12_500,
  );
  const live = battle.currentView();
  assert.ok(live);
  assert.equal(live.events.length, 2);
  assert.match(live.events[0]?.line ?? "", /00:12 测试首领 → 攻击 → 角色甲/u);
  const hit = live.events[1];
  assert.ok(hit);
  assert.match(hit.line, /00:12 测试首领 → 攻击 → 角色甲 -3 \(Hit·毒\)（反击）/u);
  assert.equal(hit.counter, true);

  const record = await session.finish(20_000, "hard", "角色甲倒下");
  assert.equal(record.events.length, 2);
  assert.equal(record.events[0]?.kind, "battle.act");
  assert.equal(record.events[1]?.kind, "battle.hit");
  assert.equal(RESULT_TEXT.ok, "赢");
  assert.equal(RESULT_TEXT.wipe, "全灭");
});

void test("unknown bridge records are ignored instead of breaking the battle", async () => {
  const battle = await BattleLog.load("ff5", undefined);
  battle.start(START);
  const ai: BattleAiEvent = {
    ...HEADER,
    type: "battle.ai",
    monster: null,
    scriptId: null,
    scriptName: null,
    length: null,
  };
  assert.equal(battle.noteEvent(ai, 1000), null);
  assert.equal(battle.noteEvent({ type: "future.event" }, 1000), null);
  assert.equal(battle.currentView()?.events.length, 0);
});

void test("an event without a time uses the pilot clock, and magic is recognised", async () => {
  const battle = await BattleLog.load("ff5", undefined);
  const session = battle.start(START);
  const act = battle.noteEvent(
    battleAct({
      actor: unit({ side: "enemy", name: "测试首领", id: 9201 }),
      command: { id: 9, name: "白魔法" },
      abilities: [{ id: 1, name: "测试治疗术", nameKey: null }],
      targets: [unit({ side: "enemy", name: "测试首领" })],
      counter: false,
    }),
    65_000,
  );
  assert.ok(act);
  assert.equal(act.at, 65);
  assert.equal(act.action, "测试治疗术");
  assert.equal(act.magic, true);
  const view = battle.currentView();
  assert.match(view?.events[0]?.line ?? "", /^01:05 测试首领 → 测试治疗术 → 测试首领/u);
  assert.equal(session.recentEvents().length, 1);
});

void test("a battle.hit with no act falls back to no actor and is ignored", async () => {
  const battle = await BattleLog.load("ff5", undefined);
  battle.start(START);
  assert.equal(
    battle.noteEvent(
      battleHit({
        target: unit({ side: "player", name: "角色甲" }),
        value: 1,
      }),
      1000,
    ),
    null,
  );
});
