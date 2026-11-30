import assert from "node:assert/strict";
import test from "node:test";
import {
  classifyTreasureFlags,
  readTreasureFlags,
} from "../../../src/skills/progress/treasure-flags.ts";
import { FakePilot } from "../../fixtures/io/fake-pilot.ts";

void test("a flag table keeps true, false and an unreadable null", async () => {
  const pilot = new FakePilot().onQuery("treasureflags", {
    ok: true,
    treasureflags: { ready: true, flags: { "12": true, "13": false, "14": null }, total: 3 },
  });
  const read = await readTreasureFlags(pilot);
  assert.equal(read.kind, "flags");
  assert.deepEqual(
    [...read.flags],
    [
      [12, true],
      [13, false],
      [14, null],
    ],
  );
  assert.equal(read.total, 3);
});

void test("the title screen or a loading save is not an error", () => {
  assert.deepEqual(classifyTreasureFlags({ ready: false, flags: new Map(), total: 0 }), {
    kind: "not-ready",
  });
});

void test("an old bridge's unknown op asks for the entity fallback, not an error", async () => {
  const unknown = (): never => {
    throw new Error("bridge_error:未知的 op:treasureflags");
  };
  const english = (): never => {
    throw new Error("bridge_error:Unknown op:treasureflags");
  };
  assert.deepEqual(await readTreasureFlags(new FakePilot().onQuery("treasureflags", unknown)), {
    kind: "unsupported",
  });
  assert.deepEqual(await readTreasureFlags(new FakePilot().onQuery("treasureflags", english)), {
    kind: "unsupported",
  });
});

void test("a broken reply is an error, not a silently empty table", async () => {
  const pilot = new FakePilot().onQuery("treasureflags", {
    ok: true,
    treasureflags: { ready: true, flags: [] },
  });
  const read = await readTreasureFlags(pilot);
  assert.equal(read.kind, "error");
  assert.match(read.error, /查宝箱旗标失败/);
});

void test("the typed client reads the flag table through one query", async () => {
  const pilot = new FakePilot().onQuery("treasureflags", {
    ok: true,
    treasureflags: { ready: true, flags: { "1": false }, total: 1 },
  });
  await readTreasureFlags(pilot);
  assert.deepEqual(pilot.calls, [{ kind: "query", q: "treasureflags", fields: {} }]);
});
