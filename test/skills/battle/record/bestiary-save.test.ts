import assert from "node:assert/strict";
import { mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";
import {
  BestiarySave,
  bestiarySavePath,
  hitKill,
  recordKills,
  type BattleRecord,
  type BattleUnit,
} from "../../../../src/skills/battle/record/index.ts";

function enemy(book: number | null, name = "测试小怪"): BattleUnit {
  return {
    name,
    id: book,
    book,
    maxHp: 10,
    hp: 0,
    mp: null,
    status: [],
    boss: false,
  };
}

function battle(overrides: Partial<BattleRecord> = {}): BattleRecord {
  return {
    id: 1,
    game: "ff5",
    startedAt: "2026-11-03T10:00:00.000Z",
    endedAt: "2026-11-03T10:01:00.000Z",
    mapId: 9001,
    mapName: "测试山道",
    kind: "regular",
    enemies: [],
    table: { kind: "default", mapId: null },
    rewrites: [],
    result: "ok",
    detail: "测试",
    seconds: 60,
    turns: [],
    summary: { rules: [], items: {}, damageTaken: 0, damageDealt: 0 },
    events: [],
    ...overrides,
  };
}

void test("a won battle counts its enemies' bestiary numbers, a lost one counts nothing", () => {
  assert.deepEqual(recordKills(battle({ enemies: [enemy(9001), enemy(9002)] })), [9001, 9002]);
  assert.deepEqual(recordKills(battle({ result: "wipe", enemies: [enemy(9001)] })), []);
  assert.deepEqual(recordKills(battle({ result: "timeout", enemies: [enemy(9001)] })), []);
  assert.deepEqual(recordKills(battle({ result: "hard", enemies: [enemy(null)] })), []);
});

void test("old records without a book are counted through a monster-name map", () => {
  const old = battle({ enemies: [enemy(null, "测试小怪"), enemy(null, "测试幽灵")] });
  assert.deepEqual(recordKills(old, new Map([["测试小怪", 9001]])), [9001]);
});

void test("a battle.hit that leaves an enemy at 0 HP is a kill", () => {
  assert.equal(hitKill({ type: "battle.hit", target: { side: "enemy", hp: 0, book: 9001 } }), 9001);
  assert.equal(hitKill({ type: "battle.hit", target: { side: "enemy", hp: 3, book: 9001 } }), null);
  assert.equal(
    hitKill({ type: "battle.hit", target: { side: "player", hp: 0, book: 9001 } }),
    null,
  );
  assert.equal(hitKill({ type: "battle.act", target: { side: "enemy", hp: 0, book: 9001 } }), null);
  assert.equal(hitKill({ type: "battle.hit", target: { side: "enemy", hp: 0, book: 0 } }), null);
  assert.equal(hitKill({ type: "battle.hit" }), null);
});

void test("the bestiary restores from the save-count snapshot and adds later wins", async () => {
  const directory = await mkdtemp(join(tmpdir(), "ffpr-bestiary-"));
  const path = bestiarySavePath("ff5", { FFPR_DEPS: directory });
  try {
    assert.equal(path, join(directory, "run", "bestiary-save-ff5.json"));
    const store = await BestiarySave.load("ff5", path);
    store.observeHit({ type: "battle.hit", target: { side: "enemy", hp: 0, book: 9001 } });
    store.observeRecords([battle({ enemies: [enemy(9002)] })]);
    assert.equal(store.has(9001), true);
    assert.equal(store.has(9002), true);

    await store.snapshot(3, "2026-11-04T00:00:00.000Z");
    const reloaded = await BestiarySave.load("ff5", path);
    assert.deepEqual(reloaded.snapshotFor(3), {
      at: "2026-11-04T00:00:00.000Z",
      numbers: [9001, 9002],
    });
    reloaded.restore(3, [
      battle({
        startedAt: "2026-11-03T23:00:00.000Z",
        enemies: [enemy(9003)],
      }),
      battle({
        startedAt: "2026-11-04T01:00:00.000Z",
        enemies: [enemy(9004)],
      }),
    ]);
    assert.deepEqual(
      [...reloaded.numbers].sort((left, right) => left - right),
      [9001, 9002, 9004],
    );
    assert.equal(reloaded.has(9003), false);
    assert.equal(reloaded.backfill, null);

    const file = JSON.parse(await readFile(path, "utf8")) as {
      game: string;
      snapshots: Record<string, unknown>;
    };
    assert.equal(file.game, "ff5");
    assert.ok(file.snapshots["3"]);
  } finally {
    await rm(directory, { recursive: true, force: true });
  }
});

void test("no snapshot means a one-time backfill from all battle records", async () => {
  const store = await BestiarySave.load("ff5", undefined);
  store.restore(1, [
    battle({ startedAt: "2026-11-03T10:00:00.000Z", enemies: [enemy(9001)] }),
    battle({ startedAt: "2026-11-03T11:00:00.000Z", enemies: [enemy(9002), enemy(9001)] }),
  ]);
  assert.deepEqual(
    [...store.numbers].sort((left, right) => left - right),
    [9001, 9002],
  );
  assert.deepEqual(store.backfill, { records: 2, numbers: 2 });
  store.restore(1, []);
  assert.equal(store.numbers.size, 2);
});

void test("observing records folds in old records without a book by name", async () => {
  const store = await BestiarySave.load("ff5", undefined);
  store.observeRecords(
    [battle({ enemies: [enemy(null, "测试小怪")] }), battle({ result: "wipe" })],
    new Map([["测试小怪", 9001]]),
  );
  assert.deepEqual([...store.numbers], [9001]);
  assert.equal(store.has(null), false);
});

void test("reload rereads the file and clears the live set for a restore", async () => {
  const directory = await mkdtemp(join(tmpdir(), "ffpr-bestiary-"));
  const path = join(directory, "bestiary-save-ff5.json");
  try {
    const store = await BestiarySave.load("ff5", path);
    store.observeHit({ type: "battle.hit", target: { side: "enemy", hp: 0, book: 9001 } });
    await store.snapshot(1, "2026-11-04T00:00:00.000Z");
    await writeFile(
      path,
      JSON.stringify({
        game: "ff5",
        snapshots: { 2: { at: "2026-11-05T00:00:00.000Z", numbers: [9002] } },
      }),
      "utf8",
    );
    await store.reload();
    assert.equal(store.numbers.size, 0);
    assert.equal(store.saves, null);
    assert.equal(store.backfill, null);
    assert.deepEqual(store.snapshotFor(2)?.numbers, [9002]);
    store.restore(2, []);
    assert.deepEqual([...store.numbers], [9002]);
  } finally {
    await rm(directory, { recursive: true, force: true });
  }
});

void test("a malformed bestiary file reports what could not be read", async () => {
  const directory = await mkdtemp(join(tmpdir(), "ffpr-bestiary-"));
  const path = join(directory, "bestiary-save-ff5.json");
  try {
    await writeFile(path, "{not json", "utf8");
    await assert.rejects(BestiarySave.load("ff5", path), /读不懂本档图鉴/u);
    await writeFile(path, "[]", "utf8");
    await assert.rejects(BestiarySave.load("ff5", path), /不是 JSON 对象/u);
  } finally {
    await rm(directory, { recursive: true, force: true });
  }
});
