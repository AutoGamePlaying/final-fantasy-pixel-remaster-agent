import assert from "node:assert/strict";
import test from "node:test";
import { pick, steer } from "../../../src/skills/menu/cursor.ts";

void test("pick matches an exact name before a contained one", () => {
  const names = ["测试短剑", "测试长剑", "测试盾"];
  assert.equal(pick(names, "测试长剑"), 1);
  assert.equal(pick(names, "长剑"), 1);
  assert.equal(pick(names, "测试"), 0);
  assert.equal(pick(names, "没有的东西"), null);
  assert.equal(pick([null, undefined, "测试盾"], "测试盾"), 2);
});

/** A cursor over `count` entries laid out in rows of `columns`; keys it does not use stay put. */
class FakeMenu {
  at = 0;
  pressed: string[] = [];
  readonly count: number;
  readonly columns: number;
  readonly keys: readonly string[];

  constructor(count: number, columns: number, keys: readonly string[]) {
    this.count = count;
    this.columns = columns;
    this.keys = keys;
  }

  press(key: string): void {
    this.pressed.push(key);
    if (!this.keys.includes(key)) return;
    const step = { Down: this.columns, Up: -this.columns, Right: 1, Left: -1 }[key] ?? 0;
    this.at = (this.at + step) % this.count;
  }
}

void test("steer walks a one-column list with Down and Up", async () => {
  const menu = new FakeMenu(6, 1, ["Down", "Up"]);
  const ok = await steer(
    () => menu.at,
    (key) => {
      menu.press(key);
    },
    4,
  );
  assert.equal(ok, true);
  assert.equal(menu.at, 4);
  assert.deepEqual(menu.pressed, ["Down", "Down", "Down", "Down"]);
});

void test("steer switches to Right when Down overshoots a two-column grid", async () => {
  const menu = new FakeMenu(8, 2, ["Down", "Up", "Right", "Left"]);
  const ok = await steer(
    () => menu.at,
    (key) => {
      menu.press(key);
    },
    3,
  );
  assert.equal(ok, true);
  assert.equal(menu.at, 3);
  assert.deepEqual(menu.pressed, ["Down", "Down", "Left"]);
});

void test("steer gives up when the cursor cannot be read or stays put in a command row", async () => {
  assert.equal(
    await steer(
      () => null,
      () => undefined,
      2,
    ),
    false,
  );
  let at = 0;
  const ok = await steer(
    () => at,
    () => {
      at = 0;
    },
    3,
    8,
  );
  assert.equal(ok, false);
  assert.equal(at, 0);
});
