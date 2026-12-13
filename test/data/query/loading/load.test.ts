import assert from "node:assert/strict";
import test from "node:test";
import { loadGameData } from "../../../../src/data/index.ts";
import { FIXTURE_DEPS, fixtureGameData } from "../helpers.ts";

void test("loadGameData caches one parsed repository per game", async () => {
  const first = await fixtureGameData();
  const second = await fixtureGameData();
  assert.equal(first, second);
  assert.equal(first.summary.game, "ff1");
  assert.equal(first.maps.length, 3);
  assert.equal(first.staticMaps.length, 3);
});

void test("a missing export explains which command generates it", async () => {
  process.env.FFPR_DEPS = FIXTURE_DEPS;
  process.env.FFPR_GAME_EXPORT = FIXTURE_DEPS;
  await assert.rejects(loadGameData("ff9"), (error: unknown) => {
    assert.ok(error instanceof Error);
    assert.match(error.message, /没有导出，先跑 export-game-files/);
    return true;
  });
});
