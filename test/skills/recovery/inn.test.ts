import assert from "node:assert/strict";
import test from "node:test";
import type { InteractResult } from "../../../src/skills/interact/index.ts";
import type { StoryOutcome } from "../../../src/skills/story/index.ts";
import { sleepAtInn, type InnTarget } from "../../../src/skills/recovery/index.ts";
import { grindGameData } from "../../fixtures/skills/grind/game-data.ts";
import { FakePointWorld } from "../../fixtures/skills/recovery/fake-point-world.ts";

const INN: InnTarget = {
  mapId: 5,
  cell: [4, 2],
  entityId: 88,
  name: "测试旅店店主",
};

const FREE_SCENE: StoryOutcome = {
  stop: "free",
  pages: 1,
  notes: [],
  scene: { kind: "free", state: "Player", map: 5, cell: [4, 1] },
};

function handoff(): InteractResult {
  return {
    kind: "handoff",
    target: { kind: "npc", mapId: 5, cell: [4, 2], entityId: 88 },
    effects: [],
    pages: 1,
    attempts: 1,
    reason: "choice",
    detail: "店主问要不要住宿",
    scene: {
      kind: "choice",
      state: "Event",
      map: 5,
      choice: {
        kind: "select",
        options: ["是", "否"],
        defaultIndex: 0,
        question: null,
      },
    },
  };
}

void test("sleepAtInn revives the fallen and verifies full HP/MP", async () => {
  const game = new FakePointWorld({
    party: [
      { name: "角色甲", hp: 0, maxHp: 100, mp: 10, maxMp: 20 },
      { name: "角色乙", hp: 30, maxHp: 80, mp: 2, maxMp: 10 },
    ],
  });
  const result = await sleepAtInn(game, INN, {
    data: grindGameData(),
    interact: () => Promise.resolve(handoff()),
    choose: () => {
      game.party = [
        { name: "角色甲", hp: 100, maxHp: 100, mp: 20, maxMp: 20 },
        { name: "角色乙", hp: 80, maxHp: 80, mp: 10, maxMp: 10 },
      ];
      return Promise.resolve({ index: 0, option: "是" });
    },
    advance: () => Promise.resolve(FREE_SCENE),
  });
  if (result.kind !== "slept") assert.fail("unexpected result");
  assert.equal(result.revived, 1);
  const member = result.after.members[0];
  assert.ok(member !== undefined);
  assert.equal(member.hp, 100);
});

void test("sleepAtInn reports an incomplete stay when the party is not refilled", async () => {
  const game = new FakePointWorld({
    party: [{ name: "角色甲", hp: 30, maxHp: 100, mp: 2, maxMp: 20 }],
  });
  const result = await sleepAtInn(game, INN, {
    data: grindGameData(),
    interact: () => Promise.resolve(handoff()),
    choose: () => Promise.resolve({ index: 0, option: "是" }),
    advance: () => Promise.resolve(FREE_SCENE),
  });
  if (result.kind !== "incomplete") assert.fail("unexpected result");
  assert.ok(result.blockers.length > 0);
});

void test("sleepAtInn reports a failed interaction instead of pretending to sleep", async () => {
  const game = new FakePointWorld();
  const result = await sleepAtInn(game, INN, {
    data: grindGameData(),
    interact: () =>
      Promise.resolve({
        kind: "failed",
        target: { kind: "npc", mapId: 5, cell: [4, 2] },
        reason: "unreachable",
        detail: "找不到店主",
      }),
  });
  if (result.kind !== "failed") assert.fail("unexpected result");
  assert.equal(result.reason, "interact");
});
