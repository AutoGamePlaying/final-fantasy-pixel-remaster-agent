import assert from "node:assert/strict";
import test from "node:test";
import { fixtureRepository } from "./helpers.ts";

void test("indoor cells use collision per layer and world cells use walk terrain", async () => {
  const repository = await fixtureRepository();

  assert.equal(repository.canWalk(2, [1, 1], 1).walkable, false);
  assert.match(repository.canWalk(2, [1, 1], 1).reason ?? "", /实心物件/);
  assert.equal(repository.canWalk(2, [1, 1]).walkable, false, "null means the search layer");
  assert.equal(repository.canWalk(2, [0, 0], 1).walkable, false);
  assert.match(repository.canWalk(2, [0, 0], 1).reason ?? "", /是墙/);
  assert.equal(repository.canWalk(2, [2, 2], 1).walkable, false);
  assert.equal(repository.canWalk(2, [1, 1], 9).walkable, false);
  assert.match(repository.canWalk(2, [1, 1], 9).reason ?? "", /没有第 9 层/);
  assert.equal(
    repository.canWalk(2, [1, 3], 2).walkable,
    repository.canWalk(2, [1, 3], 1).walkable,
    "a single-collision-layer map treats a script layer as that floor",
  );

  assert.equal(repository.canWalk(1, [2, 2]).walkable, true);
  assert.equal(repository.canWalk(1, [0, 0]).walkable, false);
  assert.equal(repository.canWalk(99, [0, 0]).walkable, false);
  assert.match(repository.canWalk(99, [0, 0]).reason ?? "", /没有找到地图 99/);
});

void test("world travel modes follow their own terrain grids", async () => {
  const repository = await fixtureRepository();

  assert.equal(repository.canTravel(1, [0, 0], "walk").passable, false);
  assert.equal(repository.canTravel(1, [0, 0], "ship").passable, true);
  assert.equal(repository.canTravel(1, [2, 2], "chocobo").passable, true);
  assert.equal(repository.canTravel(1, [2, 2], "ship").passable, false);
  assert.equal(repository.canTravel(1, [0, 0], "airship").passable, true);
  assert.equal(repository.canTravel(1, [0, 0], "drake").passable, false);
  assert.match(repository.canTravel(1, [0, 0], "drake").reason ?? "", /没有飞龙的世界地形数据/);
  assert.equal(repository.canTravel(2, [1, 1], "ship").passable, false);
  assert.match(repository.canTravel(2, [1, 1], "ship").reason ?? "", /不是世界地图/);
});

void test("exit landing comes from world points and from target PointIn tables", async () => {
  const repository = await fixtureRepository();

  const world = repository.exitLanding(2, [1, 3]);
  assert.equal(world.reason, null);
  assert.deepEqual(world.landing?.cell, [2, 2]);
  assert.equal(world.exit?.toMap, 1);

  const town = repository.exitLanding(2, [3, 1]);
  assert.equal(town.reason, null);
  assert.ok(town.landing);
  assert.deepEqual(town.landing.cell, [2, 2]);
  assert.equal(town.landing.layer, 1);

  const missing = repository.exitLanding(4, [0, 0]);
  assert.equal(missing.landing, null);
  assert.match(missing.reason ?? "", /没有落点数据/);

  assert.equal(repository.worldPoint(1, 1000).cell?.[0], 2);
  assert.match(repository.worldPoint(1, 999).reason ?? "", /没有世界落点 999/);
});

void test("cell objects list events, chests, NPCs, exits, save and restore points", async () => {
  const repository = await fixtureRepository();

  const chest = repository.objectsOn(2, [1, 1]);
  assert.equal(chest.reason, null);
  assert.equal(chest.chests[0]?.flagId, 11);
  assert.equal(chest.hiddenItems[0]?.flagId, 12);

  assert.equal(repository.objectsOn(2, [2, 3]).events[0]?.entityId, 7);
  assert.equal(repository.objectsOn(2, [3, 1]).npcs[0]?.name, "测试 NPC");
  assert.equal(repository.objectsOn(2, [3, 3]).savePoints[0]?.kind, "save");
  assert.equal(repository.objectsOn(2, [1, 3]).restorePoints[0]?.kind, "restore");
  assert.equal(repository.objectsOn(2, [1, 3]).exits[0]?.toMap, 1);

  const empty = repository.objectsOn(2, [0, 0]);
  assert.deepEqual(empty.events, []);
  assert.deepEqual(empty.chests, []);
  assert.match(empty.reason ?? "", /没有找到/);
});

void test("preflight accepts complete maps and reports missing maps, collision and landings", async () => {
  const repository = await fixtureRepository();

  const good = repository.preflight([2, 3]);
  assert.equal(good.ok, true, JSON.stringify(good.problems));
  assert.deepEqual(good.maps, [2, 3]);

  const report = repository.preflight([1, 2, 3, 4, 99]);
  assert.equal(report.ok, false);
  const kinds = report.problems.map((problem) => `${problem.kind}:${problem.mapId}`);
  assert.ok(kinds.includes("missing-map:99"));
  assert.ok(kinds.includes("missing-collision:4"));
  assert.ok(kinds.includes("missing-exit-target:4"));
  assert.ok(kinds.includes("missing-exit-landing:4"));
});
