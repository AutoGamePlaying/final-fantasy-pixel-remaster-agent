import assert from "node:assert/strict";
import test from "node:test";
import { parseBattleMenu } from "../../../src/io/replies/battlemenu.ts";
import { parseSample } from "../../../src/io/replies/sample.ts";

const ENEMIES = [
  { name: "整数首领", boss: 1 },
  { name: "整数普通", boss: 0 },
  { name: "布尔首领", boss: true },
  { name: "布尔普通", boss: false },
];
const EXPECTED = [true, false, true, false];

void test("sample 敌人的 boss 整数 1/0 和布尔 true/false 都能解析", () => {
  const sample = parseSample({ sample: { battle: { enemies: ENEMIES } } });

  assert.deepEqual(
    sample.battle?.enemies?.map((enemy) => enemy.boss),
    EXPECTED,
  );
});

void test("battlemenu 敌人的 boss 整数 1/0 和布尔 true/false 都能解析", () => {
  const menu = parseBattleMenu({ battlemenu: { battle: true, enemies: ENEMIES } });

  assert.deepEqual(
    menu.enemies?.map((enemy) => enemy.boss),
    EXPECTED,
  );
});
