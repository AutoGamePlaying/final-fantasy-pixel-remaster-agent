import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { join } from "node:path";
import test from "node:test";
import { parseBattleMenu, parseSample } from "../../../../src/io/index.ts";
import { battleSnapshot } from "../../../../src/skills/index.ts";

interface ReplyFixture {
  readonly menu: Record<string, unknown>;
  readonly sample: Record<string, unknown>;
  readonly fallbackMenu: Record<string, unknown>;
  readonly fallbackSample: Record<string, unknown>;
}

const raw = JSON.parse(
  await readFile(
    join(
      import.meta.dirname,
      "..",
      "..",
      "..",
      "fixtures",
      "skills",
      "battle",
      "rules",
      "battle-replies.json",
    ),
    "utf8",
  ),
) as ReplyFixture;

void test("the battle menu and sample build one snapshot, with party job and spells", () => {
  const menu = parseBattleMenu({ battlemenu: raw.menu });
  const sample = parseSample({ sample: raw.sample });
  const snapshot = battleSnapshot({
    menu,
    sample,
    turn: 2,
    seconds: 5,
    items: { 测试药: 1 },
    events: [{ at: 3, actor: "角色甲", ability: "防御" }],
  });
  assert.equal(snapshot.actor, "角色甲");
  assert.equal(snapshot.turn, 2);
  assert.equal(snapshot.seconds, 5);
  assert.deepEqual(snapshot.items, { 测试药: 1 });
  assert.equal(snapshot.boss, true);
  assert.equal(snapshot.notEscape, false);
  assert.equal(snapshot.timerActive, true);
  assert.equal(snapshot.events?.[0]?.ability, "防御");

  assert.equal(snapshot.allies.length, 2);
  const ally = snapshot.allies[0];
  assert.ok(ally);
  assert.equal(ally.name, "角色甲");
  assert.equal(ally.hp, 40);
  assert.equal(ally.maxHp, 100);
  assert.equal(ally.mp, 10);
  assert.deepEqual(ally.status, ["毒"]);
  assert.equal(ally.jobName, "白魔法师");
  assert.deepEqual(ally.abilities, [{ name: "测试治疗术", mp: 4, type: 1 }]);
  const fallen = snapshot.allies[1];
  assert.ok(fallen);
  assert.equal(fallen.name, "角色乙");
  assert.equal(fallen.hp, 0);

  assert.equal(snapshot.enemies.length, 1);
  const boss = snapshot.enemies[0];
  assert.ok(boss);
  assert.equal(boss.name, "测试首领");
  assert.equal(boss.id, 9001);
  assert.equal(boss.boss, true);
});

void test("an older sample without abilities leaves the snapshot list unset", () => {
  const menu = parseBattleMenu({ battlemenu: raw.menu });
  const older = parseSample({
    ok: true,
    sample: { party: [{ name: "角色甲", jobName: "测试职业" }] },
  });
  const snapshot = battleSnapshot({ menu, sample: older });
  const ally = snapshot.allies[0];
  assert.ok(ally);
  assert.equal(ally.jobName, "测试职业");
  assert.equal(ally.abilities, undefined);

  const empty = parseSample({
    ok: true,
    sample: { party: [{ name: "角色甲", abilities: [] }] },
  });
  const emptySnapshot = battleSnapshot({ menu, sample: empty });
  const emptyAlly = emptySnapshot.allies[0];
  assert.ok(emptyAlly);
  assert.deepEqual(emptyAlly.abilities, []);
});

void test("an empty menu falls back to sample.battle and unions the flags", () => {
  const menu = parseBattleMenu({ battlemenu: raw.fallbackMenu });
  const sample = parseSample({ sample: raw.fallbackSample });
  const snapshot = battleSnapshot({ menu, sample });
  assert.deepEqual(
    snapshot.allies.map((unit) => unit.name),
    ["角色丙"],
  );
  assert.deepEqual(
    snapshot.enemies.map((unit) => unit.name),
    ["测试小怪"],
  );
  assert.equal(snapshot.notEscape, true);
  assert.equal(snapshot.boss, true);
  assert.equal(snapshot.timerActive, false);
  assert.equal(snapshot.actor, undefined);
});

void test("an empty menu side is real, a null side falls back, and unknown flags cannot flee", () => {
  const sample = parseSample({
    ok: true,
    sample: {
      battle: {
        active: true,
        players: [{ name: "角色丙", hp: 80, maxHp: 80 }],
        enemies: [{ name: "测试小怪", hp: 20, maxHp: 20 }],
        boss: false,
        notEscape: false,
      },
    },
  });
  const empty = parseBattleMenu({
    battlemenu: { battle: true, players: [], enemies: [] },
  });
  const noFallback = battleSnapshot({ menu: empty, sample });
  assert.deepEqual(noFallback.allies, []);
  assert.deepEqual(noFallback.enemies, []);

  const unreadable = parseBattleMenu({
    battlemenu: { battle: true, players: null, enemies: null },
  });
  const fallback = battleSnapshot({ menu: unreadable, sample });
  assert.deepEqual(
    fallback.allies.map((unit) => unit.name),
    ["角色丙"],
  );
  assert.deepEqual(
    fallback.enemies.map((unit) => unit.name),
    ["测试小怪"],
  );

  const unknown = parseBattleMenu({
    battlemenu: {
      battle: true,
      players: [{ name: "角色甲", hp: 40 }],
      enemies: [{ name: "测试小怪", hp: 20 }],
    },
  });
  const flags = battleSnapshot({ menu: unknown });
  assert.equal(flags.boss, false);
  assert.equal(flags.notEscape, true);
});
