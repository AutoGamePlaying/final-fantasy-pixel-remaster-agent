import assert from "node:assert/strict";
import { test } from "node:test";
import { parseBattle } from "../../../src/io/replies/battle.ts";

void test("battle keeps the press count, seconds and the field it returned to", () => {
  const battle = parseBattle({
    ok: true,
    presses: 12,
    seconds: 8.5,
    pos: { state: "Player", map: 7, cell: [1, 2] },
  });
  assert.equal(battle.ok, true);
  assert.equal(battle.presses, 12);
  assert.equal(battle.seconds, 8.5);
  const pos = battle.pos;
  assert.ok(pos);
  assert.equal(pos.state, "Player");
  assert.equal(pos.map, 7);
  assert.deepEqual(pos.cell, [1, 2]);
  assert.equal(battle.error, null);
});

void test("a battle reply without counters or position keeps them null", () => {
  const battle = parseBattle({ ok: true });
  assert.equal(battle.ok, true);
  assert.equal(battle.presses, null);
  assert.equal(battle.seconds, null);
  assert.equal(battle.pos, null);
  assert.equal(battle.error, null);
});

void test("a battle timeout keeps what it managed before stopping", () => {
  const battle = parseBattle({
    ok: false,
    error: "timeout",
    presses: 3,
    pos: { state: "Battle" },
  });
  assert.equal(battle.ok, false);
  assert.equal(battle.error, "timeout");
  assert.equal(battle.presses, 3);
  assert.equal(battle.pos?.state, "Battle");
});
