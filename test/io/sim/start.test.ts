import assert from "node:assert/strict";
import { join } from "node:path";
import test from "node:test";
import { loadStartState } from "../../../src/io/sim/start.ts";
import { fixtureGameData, fixtureStartState, SIM_FIXTURE_DEPS } from "./helpers.ts";

void test("a new game starts at the world arrival point with party, bag and flags", async () => {
  const state = await fixtureStartState();
  const snapshot = state.snapshot();

  assert.deepEqual(snapshot.position, {
    mapId: 1,
    cell: [2, 2],
    layer: 0,
    facing: "Right",
  });
  assert.equal(snapshot.scene, "free");
  assert.deepEqual(snapshot.vehicle, {
    kind: "chocobo",
    mapId: 1,
    cell: [2, 2],
    riding: true,
  });
  assert.deepEqual(
    snapshot.party.map((member) => [member.name, member.job, member.level, member.hp]),
    [["测试勇者", "自由人", 1, 30]],
  );
  assert.deepEqual(snapshot.items, [
    { itemId: 10, count: 1 },
    { itemId: 20, count: 2 },
  ]);
  assert.equal(snapshot.money, 500);
  assert.deepEqual(snapshot.flags, [{ kind: "ScenarioFlag1", index: 0, value: 1 }]);
  assert.deepEqual(snapshot.bestiary, [500]);
  assert.deepEqual(snapshot.openedChests, [{ mapId: 2, flagId: 11 }]);
  assert.deepEqual(snapshot.triggeredEvents, ["2:ev_test.json:7"]);
  assert.equal(snapshot.clockMs, 1000);
});

void test("a missing start file is reported in Chinese with the expected path", async () => {
  const data = await fixtureGameData();
  const env = { FFPR_DEPS: join(SIM_FIXTURE_DEPS, "missing") };
  await assert.rejects(loadStartState("ff1", { data, env }), (error: unknown) => {
    assert.ok(error instanceof Error);
    assert.match(error.message, /找不到开局状态文件/);
    assert.match(error.message, /ff1-start\.json/);
    return true;
  });
});

void test("an arrival point that disagrees with the file's cell is rejected", async () => {
  const data = await fixtureGameData();
  const env = { FFPR_DEPS: join(SIM_FIXTURE_DEPS, "bad") };
  await assert.rejects(loadStartState("ff1", { data, env }), /两者不一致/);
});

void test("a start file without source notes is rejected", async () => {
  const data = await fixtureGameData();
  const env = { FFPR_DEPS: join(SIM_FIXTURE_DEPS, "nosource") };
  await assert.rejects(loadStartState("ff1", { data, env }), /sources\.position/);
});
