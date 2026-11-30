import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { join } from "node:path";
import test from "node:test";
import { parseStreamEvent } from "../../../src/io/index.ts";
import type { Json } from "../../../src/shared/values.ts";

/**
 * Every event the bridge plugin pushes, from bridge/README.md and the C# sources (`Hooks.cs`,
 * `Probe.cs`, `Requests.cs`, `GameState*.cs`, `Walker.cs`). Adding a bridge event means adding
 * it here; the unknown fallback covers a newer bridge in the meantime.
 */
const TYPES = [
  "hello",
  "sample",
  "dialog.play",
  "dialog.close",
  "choice.open",
  "sysmsg",
  "save.write",
  "bestiary.register",
  "steam.setAchievement",
  "steam.setProgress",
  "achievement.progress",
  "timer.start",
  "timer.end",
  "map.change",
  "pos.change",
  "battle.act",
  "battle.hit",
  "battle.ai",
  "walk.start",
  "walk.progress",
  "walk.end",
] as const;

const fixture = JSON.parse(
  await readFile(
    join(import.meta.dirname, "..", "..", "fixtures", "io", "stream", "events.json"),
    "utf8",
  ),
) as Json[];

void test("every complete pushed event narrows to the same shape", () => {
  assert.deepEqual(fixture.map((record) => record.type).sort(), [...TYPES].sort());
  for (const record of fixture) {
    assert.deepEqual(parseStreamEvent(record), record, String(record.type));
  }
});

void test("a record with only its type gets null or empty fields", () => {
  for (const type of TYPES) {
    const event = parseStreamEvent({ type });
    assert.equal(event.type, type);
  }

  const hello = parseStreamEvent({ type: "hello" });
  if (hello.type === "hello") {
    assert.equal(hello.seq, null);
    assert.equal(hello.t, null);
    assert.equal(hello.plugin, null);
    assert.equal(hello.product, null);
  }

  const sample = parseStreamEvent({ type: "sample" });
  if (sample.type === "sample") {
    assert.equal(sample.user, null);
    assert.deepEqual(sample.party, []);
    assert.deepEqual(sample.errors, {});
    assert.equal(sample.dropped, null);
  }

  const dialog = parseStreamEvent({ type: "dialog.play" });
  if (dialog.type === "dialog.play") {
    assert.equal(dialog.speaker, null);
    assert.deepEqual(dialog.lines, []);
    assert.equal(dialog.field, false);
  }

  const act = parseStreamEvent({ type: "battle.act" });
  if (act.type === "battle.act") {
    assert.equal(act.actor, null);
    assert.equal(act.abilities, null);
    assert.deepEqual(act.targets, null);
  }

  const hit = parseStreamEvent({ type: "battle.hit" });
  if (hit.type === "battle.hit") {
    assert.deepEqual(hit.conditions, []);
    assert.equal(hit.miss, false);
    assert.equal(hit.heal, false);
  }

  const walk = parseStreamEvent({ type: "walk.start" });
  if (walk.type === "walk.start") {
    assert.deepEqual(walk.path, []);
    assert.equal(walk.goal, null);
  }
});

void test("an unknown type keeps the raw record and does not throw", () => {
  const raw = { type: "future.event", seq: 99, payload: { added: true } };
  assert.deepEqual(parseStreamEvent(raw), {
    type: "unknown",
    rawType: "future.event",
    raw,
  });
});

void test("a field of the wrong type throws a Chinese error naming it", () => {
  assert.throws(() => parseStreamEvent(null), /推流事件不是对象/u);
  assert.throws(() => parseStreamEvent({ type: 5 }), /type 不是字符串/u);
  assert.throws(() => parseStreamEvent({ type: "hello", plugin: 1 }), /plugin 不是字符串/u);
  assert.throws(
    () => parseStreamEvent({ type: "walk.start", path: [[1]] }),
    /walk\.start\.path\[0\] 不是 \[x, y\]/u,
  );
  assert.throws(
    () => parseStreamEvent({ type: "battle.act", targets: [{ hp: "3" }] }),
    /battle\.act\.targets\[0\]\.hp 不是数字/u,
  );
  assert.throws(
    () => parseStreamEvent({ type: "sample", party: [{ name: 5 }] }),
    /sample\.party\[0\]\.name 不是字符串/u,
  );
});

void test("unit, command, ability, item, script and speaker names lose icon markers", () => {
  const act = parseStreamEvent({
    type: "battle.act",
    actor: { name: "<IC_TEST>勇者" },
    command: { name: "<IC_CMD>攻击" },
    abilities: [{ id: 1, name: "<IC_AB>火球" }],
    items: [{ id: 2, name: "<IC_ITEM>药水" }],
    targets: [{ name: "<IC_EN>哥布林" }],
  });
  assert.equal(act.type, "battle.act");
  assert.equal(act.actor?.name, "勇者");
  assert.equal(act.command?.name, "攻击");
  assert.equal(act.abilities?.[0]?.name, "火球");
  assert.equal(act.items?.[0]?.name, "药水");
  assert.equal(act.targets?.[0]?.name, "哥布林");

  const hit = parseStreamEvent({
    type: "battle.hit",
    conditions: [{ name: "<IC_ST>中毒", change: "add" }],
  });
  if (hit.type === "battle.hit") assert.equal(hit.conditions[0]?.name, "中毒");

  const dialog = parseStreamEvent({ type: "dialog.play", speaker: "<IC_MSG>甲" });
  if (dialog.type === "dialog.play") assert.equal(dialog.speaker, "甲");

  const ai = parseStreamEvent({ type: "battle.ai", scriptName: "<IC_AI>脚本" });
  if (ai.type === "battle.ai") assert.equal(ai.scriptName, "脚本");

  const hello = parseStreamEvent({ type: "hello", product: "<IC_GAME>测试作品" });
  if (hello.type === "hello") assert.equal(hello.product, "测试作品");
});

void test("a sample event turns a failed section into null and keeps the error", () => {
  const event = parseStreamEvent({
    type: "sample",
    battle: { error: "读不到战斗" },
    party: { error: "读不到队伍" },
  });
  if (event.type !== "sample") assert.fail("expected sample");
  assert.equal(event.battle, null);
  assert.deepEqual(event.party, []);
  assert.deepEqual(event.errors, { battle: "读不到战斗", party: "读不到队伍" });
});
