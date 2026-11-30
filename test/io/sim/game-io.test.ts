import assert from "node:assert/strict";
import test from "node:test";
import { GameRepository } from "../../../src/io/sim/repository.ts";
import { planCell } from "../../../src/skills/move/plan.ts";
import {
  parseCells,
  parseCollision,
  parseEntities,
  parseHold,
  parseKeys,
  parseLeave,
  parsePos,
  parseSample,
  parseStatus,
  parseStop,
  parseVehicles,
  parseWalkResult,
} from "../../../src/io/replies/index.ts";
import {
  repositoryAndData,
  simIO,
  stateAt,
  withLayerChange,
  withoutExit,
  withoutLanding,
  withWall,
} from "./field-helpers.ts";

void test("every field reply narrows through io/replies", async () => {
  const { repository } = await repositoryAndData();
  const state = stateAt(5, [1, 1]);
  const io = simIO(state, repository, { millisecondsPerCell: 250 });

  parsePos(await io.send("pos"));
  parseCollision(await io.send("collision"));
  parseEntities(await io.send("entities", { kind: "All", max: 400 }));
  parseCells(await io.send("cells", { r: 2 }));
  parseWalkResult(await io.send("walkpath", { path: [[1, 1]] }));
  parseWalkResult(await io.send("walk", { to: [1, 1], timeout: 1_000 }));
  parseWalkResult(await io.send("wait", { timeout: 1_000 }));
  parseKeys(await io.send("keys", { keys: ["Enter"], gap: 120 }));
  parseHold(await io.send("hold", { key: "Right", down: true, ms: 100 }));
  parseStop(await io.send("stop", {}));
  parseStatus(await io.send("status"));
  parseLeave(await io.send("leave", {}));
  parseSample(await io.query("sample"));
  parseVehicles(await io.query("vehicles"));
});

void test("world cells report the map's raw attribute codes, not per-ride 0/1/16/19", async () => {
  const { repository } = await repositoryAndData();
  const state = stateAt(1, [2, 2], { layer: null });
  const io = simIO(state, repository);

  const cells = parseCells(await io.send("cells", { r: 1, at: [1, 1] }));

  assert.deepEqual(cells.attr, [
    [16, 19, 3],
    [19, 3, 3],
    [3, 3, 3],
  ]);
});

void test("sample reports position, scene and party; other sections stay unread", async () => {
  const { repository } = await repositoryAndData();
  const state = stateAt(5, [1, 1]);
  const io = simIO(state, repository);

  const sample = parseSample(await io.query("sample"));
  assert.equal(sample.user?.mapId, 5);
  assert.equal(sample.scene?.state, "Player");
  const field = sample.field;
  assert.ok(field);
  assert.deepEqual(field.cell, [1, 1]);
  assert.equal(field.moveState, "Walk");
  assert.equal(sample.party[0]?.name, "测试勇者");
  assert.equal(sample.dialog, null);
  assert.equal(sample.choice, null);
  assert.equal(sample.battle, null);
  assert.equal(sample.timer, null);
  assert.equal(sample.gameover, null);
});

void test("walkpath walks cell by cell and advances the fake clock", async () => {
  const { repository } = await repositoryAndData();
  const state = stateAt(5, [1, 1], { clockMs: 100 });
  const io = simIO(state, repository, { millisecondsPerCell: 200 });

  const walked = parseWalkResult(
    await io.send("walkpath", {
      path: [
        [1, 1],
        [2, 1],
        [3, 1],
      ],
    }),
  );

  assert.equal(walked.ok, true);
  assert.equal(walked.reason, "arrived");
  assert.equal(walked.index, 2);
  assert.equal(walked.steps, 2);
  assert.deepEqual(walked.pos?.cell, [3, 1]);
  assert.equal(state.snapshot().clockMs, 500);
  assert.deepEqual(state.snapshot().position.cell, [3, 1]);
  assert.equal(parseWalkResult(await io.send("wait", { timeout: 0 })).ok, true);
});

void test("walk plans a short route through the repository and moves there", async () => {
  const { repository } = await repositoryAndData();
  const state = stateAt(5, [1, 1]);
  const io = simIO(state, repository);

  const walked = parseWalkResult(await io.send("walk", { to: [3, 1], timeout: 1_000 }));
  assert.equal(walked.ok, true);
  assert.equal(walked.reason, "arrived");
  assert.deepEqual(state.snapshot().position.cell, [3, 1]);
});

void test("a wall stops the walk before the cell and reports blocked", async () => {
  const { data } = await repositoryAndData();
  const walled = withWall(data, 5, [3, 1]);
  const repository = new GameRepository(walled);
  const state = stateAt(5, [1, 1]);
  const io = simIO(state, repository);

  const walked = parseWalkResult(
    await io.send("walkpath", {
      path: [
        [1, 1],
        [2, 1],
        [3, 1],
        [4, 1],
      ],
    }),
  );

  assert.equal(walked.ok, false);
  assert.equal(walked.reason, "blocked");
  assert.equal(walked.index, 1);
  assert.equal(walked.steps, 1);
  assert.deepEqual(walked.next, [3, 1]);
  assert.deepEqual(walked.pos?.cell, [2, 1]);
  assert.deepEqual(state.snapshot().position.cell, [2, 1]);
  assert.equal(state.snapshot().clockMs, 200);
});

void test("stepping on a ToLayer cell changes the party's floor", async () => {
  const { data } = await repositoryAndData();
  const layered = withLayerChange(data, 5, [3, 1], 0);
  const repository = new GameRepository(layered);
  const state = stateAt(5, [1, 1]);
  const io = simIO(state, repository);

  const walked = parseWalkResult(
    await io.send("walkpath", {
      path: [
        [1, 1],
        [2, 1],
        [3, 1],
      ],
    }),
  );

  assert.equal(walked.ok, true);
  assert.equal(walked.reason, "arrived");
  assert.deepEqual(state.snapshot().position, {
    mapId: 5,
    cell: [3, 1],
    layer: 0,
    facing: "Right",
  });
  assert.equal(parseCollision(await io.send("collision")).searchLayer, 0);
});

void test("a single GroundCollision map reports searchLayer 1 like the real bridge", async () => {
  const { repository } = await repositoryAndData();
  const state = stateAt(5, [1, 1], { layer: 0 });
  const io = simIO(state, repository);

  // A script may leave the party on layer 0; the only collision layer is GroundCollision (1).
  assert.equal(parseCollision(await io.send("collision")).searchLayer, 1);
});

void test("stepping on an exit changes the map through the repository landing", async () => {
  const { repository } = await repositoryAndData();
  const state = stateAt(5, [1, 1]);
  const io = simIO(state, repository);

  const walked = parseWalkResult(
    await io.send("walkpath", {
      path: [
        [1, 1],
        [2, 1],
        [3, 1],
        [4, 1],
        [5, 1],
      ],
    }),
  );

  assert.equal(walked.ok, false);
  assert.equal(walked.reason, "map_changed");
  assert.equal(walked.steps, 4);
  assert.ok(walked.pos);
  assert.deepEqual(walked.pos.cell, [2, 2]);
  assert.equal(walked.pos.map, 3);
  assert.deepEqual(state.snapshot().position, {
    mapId: 3,
    cell: [2, 2],
    layer: 1,
    facing: "Right",
  });
});

void test("an unknown exit landing stops at the exit instead of guessing", async () => {
  const { data } = await repositoryAndData();
  const repository = new GameRepository(withoutLanding(data, 3));
  const state = stateAt(5, [1, 1]);
  const io = simIO(state, repository);

  const walked = parseWalkResult(
    await io.send("walkpath", {
      path: [
        [1, 1],
        [2, 1],
        [3, 1],
        [4, 1],
        [5, 1],
      ],
    }),
  );

  assert.equal(walked.ok, false);
  assert.equal(walked.reason, "exit_landing_unknown");
  assert.match(walked.error ?? "", /落点未知/);
  assert.ok(walked.pos);
  assert.equal(walked.pos.map, 5);
  assert.deepEqual(walked.pos.cell, [5, 1]);
  assert.equal(state.snapshot().position.mapId, 5);
});

void test("boarding and sailing a ship keep it under the party, but Enter on deck is unknown", async () => {
  const { repository } = await repositoryAndData();
  const state = stateAt(6, [1, 1], {
    layer: 0,
    vehicle: { kind: "ship", mapId: 6, cell: [1, 1], riding: false },
  });
  const io = simIO(state, repository);

  assert.equal(parseKeys(await io.send("keys", { keys: ["Enter"] })).ok, true);
  assert.equal(state.snapshot().vehicle?.riding, true);

  assert.equal(parseKeys(await io.send("keys", { keys: ["Right:90"] })).ok, true);
  assert.deepEqual(state.snapshot().position.cell, [2, 1]);
  assert.deepEqual(state.snapshot().vehicle?.cell, [2, 1]);
  assert.equal(parseKeys(await io.send("keys", { keys: ["Right:90"] })).ok, true);
  assert.deepEqual(state.snapshot().position.cell, [3, 1]);

  await assert.rejects(io.send("keys", { keys: ["Enter"] }), /不知道真游戏在船上按确认/u);
  assert.deepEqual(state.snapshot().position.cell, [3, 1]);
  assert.equal(state.snapshot().vehicle?.riding, true);
  assert.deepEqual(state.snapshot().vehicle?.cell, [3, 1]);

  const vehicles = parseVehicles(await io.query("vehicles"));
  assert.equal(vehicles.ready, true);
  const vehicle = vehicles.list[0];
  assert.ok(vehicle);
  assert.equal(vehicle.typeName, "Ship");
  assert.deepEqual(vehicle.cell, [3, 1]);
  assert.equal(vehicle.riding, true);
});

void test("stepping from a ship onto land leaves the ship and walks ashore", async () => {
  const { repository } = await repositoryAndData();
  const state = stateAt(6, [3, 1], {
    layer: 0,
    vehicle: { kind: "ship", mapId: 6, cell: [3, 1], riding: true },
  });
  const io = simIO(state, repository);

  assert.equal(parseKeys(await io.send("keys", { keys: ["Right:90"] })).ok, true);
  assert.deepEqual(state.snapshot().position.cell, [4, 1]);
  assert.equal(state.snapshot().vehicle?.riding, false);
  assert.deepEqual(state.snapshot().vehicle?.cell, [3, 1]);
});

void test("a kind=event exit is not listed as a GotoMap entrance", async () => {
  const { repository } = await repositoryAndData();
  const state = stateAt(12, [2, 2]);
  const io = simIO(state, repository);

  const entities = parseEntities(await io.send("entities", { kind: "GotoMap", max: 400 }));

  const goto = entities.entities.filter((entity) => entity.kind === "GotoMap");
  assert.ok(goto.every((entity) => entity.cell?.join(",") !== "4,1"));
});

void test("a field confirm does not dismount a riding chocobo while a battle is open", async () => {
  const { repository } = await repositoryAndData();
  const state = stateAt(5, [1, 1], {
    vehicle: { kind: "chocobo", mapId: 5, cell: [1, 1], riding: true },
  });
  state.setScene("battle");
  const io = simIO(state, repository);

  assert.equal(parseKeys(await io.send("keys", { keys: ["Enter"] })).ok, true);
  assert.equal(state.snapshot().vehicle?.riding, true);
  assert.deepEqual(state.snapshot().position.cell, [1, 1]);
});

void test("a direction tap turns first and only the next tap walks", async () => {
  const { repository } = await repositoryAndData();
  const state = stateAt(5, [1, 1], { facing: "Up" });
  const io = simIO(state, repository);

  assert.equal(parseKeys(await io.send("keys", { keys: ["Right:60"] })).ok, true);
  assert.deepEqual(state.snapshot().position.cell, [1, 1]);
  assert.equal(state.snapshot().position.facing, "Right");

  assert.equal(parseKeys(await io.send("keys", { keys: ["Right:90"] })).ok, true);
  assert.deepEqual(state.snapshot().position.cell, [2, 1]);
});

void test("a chest cell is solid and cannot be walked onto", async () => {
  const { repository } = await repositoryAndData();
  const state = stateAt(2, [2, 1]);
  const io = simIO(state, repository);

  const walked = parseWalkResult(await io.send("walk", { to: [1, 1] }));
  assert.equal(walked.reason, "no_path");
});

void test("a 61–89 ms direction press is rejected until the caller picks 60 or 90", async () => {
  const { repository } = await repositoryAndData();
  const state = stateAt(5, [1, 1], { facing: "Up" });
  const io = simIO(state, repository);

  await assert.rejects(io.send("keys", { keys: ["Right"] }), /按键时长 70 ms.*:60 或 :90/u);
  await assert.rejects(io.send("keys", { keys: ["Right:75"] }), /按键时长 75 ms.*:60 或 :90/u);
});

void test("stepping onto a waiting chocobo mounts it without pressing confirm", async () => {
  const { repository } = await repositoryAndData();
  const state = stateAt(5, [1, 1], {
    vehicle: { kind: "chocobo", mapId: 5, cell: [2, 1], riding: false },
  });
  const io = simIO(state, repository);

  assert.equal(parseKeys(await io.send("keys", { keys: ["Right:90"] })).ok, true);
  assert.deepEqual(state.snapshot().position.cell, [2, 1]);
  assert.equal(state.snapshot().vehicle?.riding, true);
});

void test("a ship steps ashore and a walker cannot enter the sea", async () => {
  const { repository } = await repositoryAndData();

  const sailing = stateAt(6, [3, 1], {
    layer: 0,
    vehicle: { kind: "ship", mapId: 6, cell: [3, 1], riding: true },
  });
  const sailIO = simIO(sailing, repository);
  assert.equal(parseKeys(await sailIO.send("keys", { keys: ["Right:90"] })).ok, true);
  assert.deepEqual(sailing.snapshot().position.cell, [4, 1]);
  assert.equal(sailing.snapshot().vehicle?.riding, false);
  assert.deepEqual(sailing.snapshot().vehicle?.cell, [3, 1]);

  const walking = stateAt(6, [4, 1], {
    layer: 0,
    vehicle: { kind: "ship", mapId: 6, cell: [3, 1], riding: false },
  });
  const walkIO = simIO(walking, repository);
  const walked = parseWalkResult(
    await walkIO.send("walkpath", {
      path: [
        [4, 1],
        [3, 1],
      ],
    }),
  );
  assert.equal(walked.ok, true);
  assert.deepEqual(walked.pos?.cell, [3, 1]);
  assert.equal(walking.snapshot().vehicle?.riding, true);
});

void test("world plans follow the terrain window on foot and by ship", async () => {
  const { repository, data } = await repositoryAndData();

  const walking = stateAt(6, [4, 1], { layer: 0 });
  const walkPlan = await planCell(simIO(walking, repository), [5, 1], {
    data,
    mode: "walk",
  });
  assert.equal(walkPlan.kind, "planned");

  const sailing = stateAt(6, [1, 1], {
    layer: 0,
    vehicle: { kind: "ship", mapId: 6, cell: [1, 1], riding: true },
  });
  const shipPlan = await planCell(simIO(sailing, repository), [3, 1], {
    data,
    mode: "ship",
  });
  assert.equal(shipPlan.kind, "planned");
});

void test("unsupported ops and queries throw instead of pretending success", async () => {
  const { repository } = await repositoryAndData();
  const io = simIO(stateAt(5, [1, 1]), repository);

  await assert.rejects(io.send("route"), /假游戏还不支持/);
  await assert.rejects(io.query("title"), /假游戏还不支持/);
  await assert.rejects(io.send("keys", { keys: ["Jump"] }), /假游戏还不支持按键/);
  await assert.rejects(io.runPs("Get-Date"), /离线不可用/);
});

void test("sleep advances the fake clock and now reads it back", async () => {
  const { repository } = await repositoryAndData();
  const io = simIO(stateAt(5, [1, 1], { clockMs: 50 }), repository);

  assert.equal(io.now(), 50);
  await io.sleep(150);
  assert.equal(io.now(), 200);
});

void test("reverse acceptance: an exit crosses maps and a removed exit cannot", async () => {
  const { repository, data } = await repositoryAndData();
  const state = stateAt(5, [1, 1]);
  const io = simIO(state, repository);
  const plan = await planCell(io, [5, 1], { data, mode: "walk" });
  assert.equal(plan.kind, "planned");
  assert.equal(plan.complete, true);

  parseWalkResult(await io.send("walkpath", { path: plan.cells }));
  assert.equal(state.snapshot().position.mapId, 3);

  const cut = withoutExit(data, 5, [5, 1]);
  const cutRepository = new GameRepository(cut);
  const cutState = stateAt(5, [1, 1]);
  const cutIO = simIO(cutState, cutRepository);
  const cutPlan = await planCell(cutIO, [5, 1], { data: cut, mode: "walk" });
  assert.equal(cutPlan.kind, "planned");
  parseWalkResult(await cutIO.send("walkpath", { path: cutPlan.cells }));

  assert.equal(cutState.snapshot().position.mapId, 5);
  assert.deepEqual(cutState.snapshot().position.cell, [5, 1]);
});

void test("reverse acceptance: a new wall makes the goal unreachable and stops the walk", async () => {
  const { data } = await repositoryAndData();
  const walled = withWall(data, 5, [3, 1]);
  const repository = new GameRepository(walled);
  const state = stateAt(5, [1, 1]);
  const io = simIO(state, repository);

  const plan = await planCell(io, [5, 1], { data: walled, mode: "walk" });
  assert.equal(plan.kind, "unreachable");

  const walked = parseWalkResult(
    await io.send("walkpath", {
      path: [
        [1, 1],
        [2, 1],
        [3, 1],
      ],
    }),
  );
  assert.equal(walked.ok, false);
  assert.equal(walked.reason, "blocked");
  assert.deepEqual(walked.next, [3, 1]);
  assert.deepEqual(walked.pos?.cell, [2, 1]);
});
