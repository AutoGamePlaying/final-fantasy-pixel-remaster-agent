import assert from "node:assert/strict";
import { appendFile, mkdtemp, readFile, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { basename, join } from "node:path";
import test from "node:test";
import { parseBattleMenu } from "../../../../src/io/index.ts";
import {
  battleLogPath,
  battleUnits,
  BattleLog,
  RESULT_TEXT,
  ruleStats,
  type BattleRecord,
  type BattleStart,
  type BattleUnit,
} from "../../../../src/skills/battle/record/index.ts";

interface ReplyFixture {
  readonly battlemenu: Record<string, unknown>;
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
      "record",
      "battle-menu.json",
    ),
    "utf8",
  ),
) as ReplyFixture;

const MENU = parseBattleMenu({ battlemenu: raw.battlemenu });
const PARTY = battleUnits(MENU.players ?? []);
const ENEMIES = battleUnits(MENU.enemies ?? []);

function withHp(unit: BattleUnit, hp: number): BattleUnit {
  return { ...unit, hp };
}

function start(overrides: Partial<BattleStart> = {}): BattleStart {
  return {
    mapId: 9001,
    mapName: "测试山道",
    boss: false,
    enemies: ENEMIES,
    party: PARTY,
    table: { kind: "map", mapId: 9001, table: 2 },
    startedAt: "2026-11-03T10:00:00.000Z",
    startedMs: 0,
    ...overrides,
  };
}

void test("battleUnits uses io's typed rows and drops an unnamed enemy", () => {
  assert.deepEqual(
    PARTY.map((unit) => unit.name),
    ["角色甲", "角色乙"],
  );
  assert.deepEqual(PARTY[0]?.status, ["毒"]);
  assert.deepEqual(PARTY[1]?.status, ["战斗不能"]);
  assert.equal(ENEMIES.length, 1);
  const enemy = ENEMIES[0];
  assert.ok(enemy);
  assert.equal(enemy.name, "测试小怪");
  assert.equal(enemy.book, 9101);
});

void test("a fight records every turn, the skipped rule and HP changes into one JSON line", async () => {
  const directory = await mkdtemp(join(tmpdir(), "ffpr-battles-"));
  const path = battleLogPath("ff5", { FFPR_DEPS: directory });
  try {
    assert.equal(path, join(directory, "run", "battles-ff5.jsonl"));
    const log = await BattleLog.load("ff5", path);
    const session = log.start(start());
    const enemy = ENEMIES[0];
    const actor = PARTY[0];
    const ally = PARTY[1];
    assert.ok(enemy);
    assert.ok(actor);
    assert.ok(ally);

    session.turn(
      {
        actor: actor.name,
        rule: 2,
        condition: "",
        skipped: [
          {
            rule: 1,
            condition: "ally.hp_pct(50) < 90",
            why: "没有这个指令",
          },
        ],
        command: "攻击",
        ability: "",
        targetName: enemy.name,
        done: "攻击→测试小怪",
        item: null,
        beforeEnemies: [withHp(enemy, 200)],
        afterEnemies: [withHp(enemy, 190)],
        beforePlayers: [withHp(actor, 50), withHp(ally, 80)],
        afterPlayers: [withHp(actor, 48), withHp(ally, 80)],
      },
      1000,
    );
    session.turn(
      {
        actor: ally.name,
        rule: 1,
        condition: "enemy.hp_pct(95) < 100",
        skipped: [],
        command: "攻击",
        ability: "",
        targetName: enemy.name,
        done: "攻击→测试小怪",
        item: null,
        beforeEnemies: [withHp(enemy, 190)],
        afterEnemies: [withHp(enemy, 180)],
        beforePlayers: [withHp(actor, 48), withHp(ally, 80)],
        afterPlayers: [withHp(actor, 48), withHp(ally, 80)],
      },
      2000,
    );

    const live = log.currentView();
    assert.ok(live);
    assert.equal(live.turns.length, 2);
    assert.equal(live.enemies[0]?.hp, 180);
    assert.equal(live.party[0]?.hp, 48);
    assert.match(live.turns[0]?.line ?? "", /角色甲 → 攻击 → 测试小怪\(HP -10; 角色甲 HP -2\)/u);

    const record = await session.finish(3000, "ok", "全队 HP 64%");
    const again = await session.finish(9000, "wipe", "不该再写一条");
    assert.equal(again, record);
    assert.equal(record.id, 1);
    assert.equal(record.game, "ff5");
    assert.equal(record.mapId, 9001);
    assert.equal(record.mapName, "测试山道");
    assert.equal(record.kind, "regular");
    assert.deepEqual(record.table, { kind: "map", mapId: 9001, table: 2 });
    assert.equal(record.result, "ok");
    assert.equal(record.seconds, 3);
    assert.equal(record.turns.length, 2);
    const first = record.turns[0];
    assert.ok(first);
    assert.equal(first.actor, "角色甲");
    assert.equal(first.rule, 2);
    assert.equal(first.condition, "");
    const firstSkip = first.skipped[0];
    assert.ok(firstSkip);
    assert.equal(firstSkip.rule, 1);
    assert.match(firstSkip.condition, /ally\.hp_pct\(50\) < 90/u);
    assert.deepEqual(first.changes, [
      { side: "party", name: "角色甲", id: 9001, hp: { from: 50, to: 48 } },
      { side: "enemy", name: "测试小怪", id: 9101, hp: { from: 200, to: 190 } },
    ]);
    assert.deepEqual(record.summary.rules, [
      { actor: "角色甲", rule: 2, count: 1 },
      { actor: "角色乙", rule: 1, count: 1 },
    ]);
    assert.equal(record.summary.damageDealt, 20);
    assert.equal(record.summary.damageTaken, 2);
    assert.deepEqual(record.summary.items, {});
    assert.deepEqual(record.events, []);

    const lines = (await readFile(path, "utf8")).trim().split("\n");
    assert.equal(lines.length, 1);
    assert.equal(basename(path), "battles-ff5.jsonl");
    const saved = JSON.parse(lines[0] ?? "") as BattleRecord;
    assert.equal(saved.id, 1);
    assert.equal(RESULT_TEXT.ok, "赢");

    const view = await log.recordView(1);
    assert.ok(view);
    assert.match(view.title, /第 1 场/u);
    assert.match(view.summaryText, /造成伤害 20,受到伤害 2/u);
    assert.deepEqual(view.hits, ["角色甲 规则 2:1 次", "角色乙 规则 1:1 次"]);
    assert.match(log.recentViews()[0]?.line ?? "", /测试小怪 赢 3 秒/u);

    const stats = ruleStats([record], 9001, 2);
    assert.equal(stats.get("角色甲\u00002")?.hits, 1);
    assert.deepEqual(stats.get("角色甲\u00001")?.skips, [{ why: "没有这个指令", count: 1 }]);
  } finally {
    await rm(directory, { recursive: true, force: true });
  }
});

void test("the summary counts items separately from damage", async () => {
  const log = await BattleLog.load("ff5", undefined);
  const enemy = ENEMIES[0];
  const actor = PARTY[0];
  const ally = PARTY[1];
  assert.ok(enemy);
  assert.ok(actor);
  assert.ok(ally);
  const session = log.start(start());
  session.turn(
    {
      actor: ally.name,
      rule: 1,
      condition: "ally.hp_pct(30) < 50",
      skipped: [],
      command: "道具",
      ability: "测试药",
      targetName: actor.name,
      done: "道具:测试药→角色甲",
      item: "测试药",
      beforeEnemies: [withHp(enemy, 200)],
      afterEnemies: [withHp(enemy, 180)],
      beforePlayers: [withHp(actor, 30), withHp(ally, 50)],
      afterPlayers: [withHp(actor, 60), withHp(ally, 50)],
    },
    1000,
  );
  const record = await session.finish(2000, "ok", "全队 HP 55%");
  assert.deepEqual(record.summary.items, { 测试药: 1 });
  assert.equal(record.summary.damageDealt, 20);
  assert.equal(record.summary.damageTaken, 0);
  assert.equal(record.seconds, 2);
});

void test("loading skips a half-written line, keeps counting ids and only keeps 30 records", async () => {
  const directory = await mkdtemp(join(tmpdir(), "ffpr-battles-"));
  const path = battleLogPath("ff5", { FFPR_DEPS: directory });
  try {
    const log = await BattleLog.load("ff5", path);
    for (let index = 1; index <= 35; index++) {
      const session = log.start(start());
      await session.finish(index * 1000, "ok", `第 ${index} 场`);
    }
    await appendFile(path, '{"id": 99, "half":\n', "utf8");

    const reloaded = await BattleLog.load("ff5", path);
    assert.equal(reloaded.recentRecords().length, 30);
    assert.equal(reloaded.recentRecords()[0]?.id, 6);
    assert.equal((await reloaded.allRecords()).length, 35);
    const next = reloaded.start(start());
    assert.equal(next.id, 36);
    await next.finish(36_000, "ok", "续跑");
    assert.equal((await reloaded.allRecords()).length, 36);
    assert.match((await reloaded.recordView(36))?.title ?? "", /第 36 场/u);
  } finally {
    await rm(directory, { recursive: true, force: true });
  }
});

void test("a missing battle file is an empty log", async () => {
  const directory = await mkdtemp(join(tmpdir(), "ffpr-battles-"));
  try {
    const log = await BattleLog.load("ff5", join(directory, "run", "battles-ff5.jsonl"));
    assert.deepEqual(log.recentRecords(), []);
    assert.equal(await log.recordView(1), null);
    assert.deepEqual(await log.allRecords(), []);
  } finally {
    await rm(directory, { recursive: true, force: true });
  }
});
