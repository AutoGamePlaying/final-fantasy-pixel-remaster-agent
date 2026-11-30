import assert from "node:assert/strict";
import test from "node:test";
import type {
  HealedResult,
  HealPartyResult,
  IncompleteResult,
  MemberSnapshot,
  NoMeansResult,
  NotNeededResult,
  RecoveryAction,
  UnreadableResult,
} from "../../../src/skills/recovery/index.ts";
import { healParty, healSpellsOf } from "../../../src/skills/recovery/index.ts";
import {
  FakeRecoveryWorld,
  type FakeRecoveryItem,
  type FakeRecoveryMember,
} from "../../fixtures/skills/recovery/fake-recovery.ts";

function member(overrides: Partial<FakeRecoveryMember> & { name: string }): FakeRecoveryMember {
  return { hp: 100, maxHp: 100, ...overrides };
}

function healed(result: HealPartyResult): HealedResult {
  if (result.kind !== "healed") {
    assert.fail(`期望 healed，实际 ${result.kind}:${result.detail}`);
  }
  return result;
}

function notNeeded(result: HealPartyResult): NotNeededResult {
  if (result.kind !== "not-needed") {
    assert.fail(`期望 not-needed，实际 ${result.kind}:${result.detail}`);
  }
  return result;
}

function noMeans(result: HealPartyResult): NoMeansResult {
  if (result.kind !== "no-means") {
    assert.fail(`期望 no-means，实际 ${result.kind}:${result.detail}`);
  }
  return result;
}

function incomplete(result: HealPartyResult): IncompleteResult {
  if (result.kind !== "incomplete") {
    assert.fail(`期望 incomplete，实际 ${result.kind}:${result.detail}`);
  }
  return result;
}

function unreadable(result: HealPartyResult): UnreadableResult {
  if (result.kind !== "unreadable") {
    assert.fail(`期望 unreadable，实际 ${result.kind}:${result.detail}`);
  }
  return result;
}

function actionAt(result: HealPartyResult, index: number): RecoveryAction {
  const action = result.actions[index];
  if (action === undefined) assert.fail(`没有第 ${index + 1} 次操作`);
  return action;
}

function memberAt(result: HealPartyResult, index: number): MemberSnapshot {
  const member = result.after?.members[index];
  if (member === undefined) assert.fail(`没有第 ${index + 1} 名队员`);
  return member;
}

void test("healParty revives a fallen member with a Phoenix Down and records the HP change", async () => {
  const world = new FakeRecoveryWorld({
    members: [
      member({ name: "角色甲", hp: 0, maxHp: 100 }),
      member({ name: "角色乙", hp: 100, maxHp: 100 }),
    ],
    items: [
      {
        name: "不死鸟之尾",
        count: 1,
        effect: { kind: "revive", amount: 100 },
      },
    ],
  });

  const result = healed(await healParty(world));

  assert.deepEqual(
    result.actions.map((action) => action.purpose),
    ["revive"],
  );
  assert.equal(actionAt(result, 0).verified, true);
  assert.equal(result.before.members[0]?.hp, 0);
  assert.equal(memberAt(result, 0).hp, 100);
  assert.ok(
    result.evidence.some(
      (evidence) =>
        evidence.kind === "hp" &&
        evidence.member === "角色甲" &&
        evidence.before === 0 &&
        evidence.after === 100,
    ),
  );
});

void test("healParty heals with white magic and reports the caster's MP drop", async () => {
  const world = new FakeRecoveryWorld({
    members: [
      member({ name: "角色甲", hp: 40, maxHp: 100 }),
      member({
        name: "角色乙",
        hp: 100,
        maxHp: 100,
        mp: 20,
        maxMp: 20,
        jobName: "白魔法师",
        abilities: [{ name: "治疗", mp: 4 }],
      }),
    ],
    items: [],
  });

  const result = healed(await healParty(world));

  assert.ok(result.actions.length >= 1);
  assert.equal(actionAt(result, 0).purpose, "heal");
  assert.equal(actionAt(result, 0).way, "spell");
  assert.equal(actionAt(result, 0).caster, "角色乙");
  assert.equal(memberAt(result, 0).hp, 100);
  assert.equal(memberAt(result, 1).mp, 12);
  assert.ok(
    result.evidence.some(
      (evidence) => evidence.kind === "mp" && evidence.member === "角色乙" && evidence.after === 12,
    ),
  );
});

void test("healParty cures a status with the matching item after HP is already full", async () => {
  const world = new FakeRecoveryWorld({
    members: [member({ name: "角色甲", hp: 100, maxHp: 100, status: ["毒"] })],
    items: [{ name: "解毒药", count: 1, effect: { kind: "cure", ailment: "毒" } }],
  });

  const result = healed(await healParty(world));

  assert.deepEqual(
    result.actions.map((action) => action.purpose),
    ["cure"],
  );
  assert.deepEqual(memberAt(result, 0).statuses, []);
  assert.ok(
    result.evidence.some(
      (evidence) =>
        evidence.kind === "status" &&
        evidence.member === "角色甲" &&
        Array.isArray(evidence.before) &&
        evidence.before.includes("毒"),
    ),
  );
});

void test("healParty uses Ether on a short-MP healer and then heals", async () => {
  const world = new FakeRecoveryWorld({
    members: [
      member({ name: "角色甲", hp: 20, maxHp: 100 }),
      member({
        name: "角色乙",
        hp: 100,
        maxHp: 100,
        mp: 5,
        maxMp: 50,
        jobName: "白魔法师",
        abilities: [{ name: "治疗", mp: 10 }],
      }),
    ],
    items: [{ name: "测试以太药", count: 1, effect: { kind: "ether", amount: 25 } }],
  });

  const result = healed(await healParty(world));

  assert.deepEqual(
    result.actions.map((action) => action.purpose),
    ["ether", "heal"],
  );
  assert.equal(actionAt(result, 0).target, "角色乙");
  assert.equal(memberAt(result, 1).mp, 20);
  assert.equal(memberAt(result, 0).hp, 50);
  assert.equal(result.fullyHealed, false);
});

void test("healParty spends Elixir only while someone is under the emergency line", async () => {
  const world = new FakeRecoveryWorld({
    members: [member({ name: "角色甲", hp: 10, maxHp: 100 })],
    items: [{ name: "测试圣灵药", count: 1, effect: { kind: "elixir" } }],
  });

  const result = healed(await healParty(world));

  assert.deepEqual(
    result.actions.map((action) => action.purpose),
    ["elixir"],
  );
  assert.equal(memberAt(result, 0).hp, 100);
  assert.equal(result.fullyHealed, true);
});

void test("healParty uses a tent on a save circle when the caller allows it", async () => {
  const world = new FakeRecoveryWorld({
    members: [
      member({ name: "角色甲", hp: 40, maxHp: 100, mp: 5, maxMp: 20 }),
      member({ name: "角色乙", hp: 50, maxHp: 100, mp: 0, maxMp: 10 }),
    ],
    items: [
      {
        name: "测试帐篷",
        count: 1,
        effect: { kind: "tent" },
        targetMode: "All",
      },
    ],
  });

  const result = healed(await healParty(world, { allowTent: true }));

  assert.deepEqual(
    result.actions.map((action) => action.purpose),
    ["tent"],
  );
  assert.equal(memberAt(result, 0).hp, 100);
  assert.equal(memberAt(result, 0).mp, 20);
  assert.equal(memberAt(result, 1).mp, 10);
});

void test("healParty distinguishes an empty bag from an unreadable one", async () => {
  const empty = new FakeRecoveryWorld({
    members: [member({ name: "角色甲", hp: 40, maxHp: 100 })],
    items: [],
  });
  const none = noMeans(await healParty(empty));
  assert.deepEqual(none.actions, []);
  assert.ok(none.missing.includes("heal"));
  assert.match(none.detail, /没有可用手段/);

  const broken = new FakeRecoveryWorld({
    members: [member({ name: "角色甲", hp: 40, maxHp: 100 })],
    items: [],
    unreadableBag: true,
  });
  const unknown = unreadable(await healParty(broken));
  assert.equal(unknown.stage, "bag");
  assert.notEqual(unknown.before, null);
  assert.equal(unknown.after, null);
});

void test("healParty reports an unreadable party instead of pretending nothing is wrong", async () => {
  const world = new FakeRecoveryWorld({
    members: [member({ name: "角色甲", hp: 40, maxHp: 100 })],
    items: [],
    unreadableParty: true,
  });

  const result = unreadable(await healParty(world));

  assert.equal(result.stage, "party");
  assert.equal(result.before, null);
  assert.equal(result.after, null);
  assert.match(result.detail, /读不到队伍状态/);
});

void test("healParty marks an item used without any visible effect as unverified", async () => {
  const item: FakeRecoveryItem = {
    name: "恢复药",
    count: 1,
    effect: { kind: "none" },
  };
  const world = new FakeRecoveryWorld({
    members: [member({ name: "角色甲", hp: 20, maxHp: 100 })],
    items: [item],
  });

  const result = incomplete(await healParty(world));

  assert.equal(actionAt(result, 0).purpose, "heal");
  assert.equal(actionAt(result, 0).verified, false);
  assert.ok(result.evidence.some((evidence) => evidence.kind === "bag"));
  assert.ok(result.blockers.some((blocker) => blocker.kind === "unverified"));
  assert.equal(memberAt(result, 0).hp, 20);
});

void test("healParty says the party needs nothing when HP is already full", async () => {
  const world = new FakeRecoveryWorld({
    members: [member({ name: "角色甲", hp: 100, maxHp: 100 })],
    items: [],
  });

  const result = notNeeded(await healParty(world));

  assert.equal(result.reason, "full");
  assert.deepEqual(result.actions, []);
  assert.deepEqual(world.keys(), []);
});

void test("a zero-spell white mage never guesses a heal spell and uses an item", async () => {
  assert.deepEqual(healSpellsOf({ jobName: "白魔法师", abilities: null }), []);
  assert.deepEqual(healSpellsOf({ jobName: "白魔法师", abilities: [] }), []);

  for (const abilities of [null, []]) {
    const world = new FakeRecoveryWorld({
      members: [
        member({
          name: "角色甲",
          hp: 20,
          maxHp: 100,
          mp: 20,
          maxMp: 20,
          jobName: "白魔法师",
          abilities,
        }),
      ],
      items: [{ name: "恢复药", count: 1, effect: { kind: "heal", amount: 100 } }],
    });

    const result = healed(await healParty(world));

    assert.equal(actionAt(result, 0).way, "item");
    assert.equal(actionAt(result, 0).name, "恢复药");
    assert.equal(memberAt(result, 0).hp, 100);
    assert.equal(memberAt(result, 0).mp, 20);
  }
});
