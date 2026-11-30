import assert from "node:assert/strict";
import { test } from "node:test";
import { parseLeave } from "../../../src/io/replies/leave.ts";

void test("leave keeps the presses, last position and error", () => {
  const leave = parseLeave({
    ok: true,
    presses: 2,
    pos: { state: "Player", map: 41, cell: [6, 7] },
    error: null,
  });
  assert.equal(leave.ok, true);
  assert.equal(leave.presses, 2);
  const pos = leave.pos;
  assert.ok(pos);
  assert.equal(pos.state, "Player");
  assert.equal(pos.map, 41);
  assert.deepEqual(pos.cell, [6, 7]);
  assert.equal(leave.error, null);
});

void test("a leave reply without presses or position keeps them null", () => {
  const leave = parseLeave({ ok: true });
  assert.equal(leave.ok, true);
  assert.equal(leave.presses, null);
  assert.equal(leave.pos, null);
  assert.equal(leave.error, null);
});

void test("a leave failure keeps the blocker text and the state it stopped on", () => {
  const leave = parseLeave({
    ok: false,
    error: "locked",
    pos: { state: "Menu" },
  });
  assert.equal(leave.ok, false);
  assert.equal(leave.error, "locked");
  assert.equal(leave.pos?.state, "Menu");
});
