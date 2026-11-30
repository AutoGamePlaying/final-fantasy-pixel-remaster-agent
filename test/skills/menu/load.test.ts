import assert from "node:assert/strict";
import test from "node:test";
import { loadGame, loadSlotFromMenu } from "../../../src/skills/menu/load.ts";
import { FakeSaveWorld } from "../../fixtures/skills/menu/fake-save-world.ts";

const COMMANDS = [
  "Item",
  "Magic",
  "Equipment",
  "Job",
  "Ability",
  "Status",
  "Sort",
  "Config",
  "Interruption",
  "Save",
  "Load",
];
const SLOTS = Array.from({ length: 20 }, (_, index) => index + 1);

void test("load slot 20 through the field menu, list and default-No confirmation", async () => {
  const world = new FakeSaveWorld({
    mode: "load",
    commands: COMMANDS,
    slots: SLOTS,
    saves: 5,
  });
  assert.equal(await loadSlotFromMenu(world, 20), "已读取 20 号位(第 5 次存档):地图 30 (12,8)");
  const keys = world.keys();
  assert.deepEqual(keys[0], ["Tab"]);
  assert.deepEqual(keys.at(-1), ["Left", "Enter"]);
  assert.deepEqual(
    keys.slice(1, 11),
    Array.from({ length: 10 }, () => ["Down"]),
  );
  assert.deepEqual(keys[11], ["Enter"]);
});

void test("a slot other than 20 is refused before any key", async () => {
  const world = new FakeSaveWorld({ mode: "load", commands: COMMANDS, slots: SLOTS });
  await assert.rejects(loadSlotFromMenu(world, 19), /只允许读取 20 号位/);
  assert.deepEqual(world.calls, []);
});

void test("an unreadable menu cursor stops without pressing Enter", async () => {
  const world = new FakeSaveWorld({
    mode: "load",
    commands: COMMANDS,
    slots: SLOTS,
    menuCursor: null,
  });
  await assert.rejects(loadSlotFromMenu(world, 20), /光标没能移到「读取」/);
  assert.deepEqual(world.keys(), [["Tab"]]);
});

void test("a cursor stuck away from Load stops without pressing Enter", async () => {
  const world = new FakeSaveWorld({
    mode: "load",
    commands: COMMANDS,
    slots: SLOTS,
    menuMoves: false,
  });
  await assert.rejects(loadSlotFromMenu(world, 20), /光标没能移到「读取」/);
  assert.ok(!world.keys().some((keys) => keys.includes("Enter")));
});

void test("a menu without Load stops without pressing Enter", async () => {
  const world = new FakeSaveWorld({
    mode: "load",
    commands: COMMANDS.filter((id) => id !== "Load"),
    slots: SLOTS,
  });
  await assert.rejects(loadSlotFromMenu(world, 20), /Load/);
  assert.deepEqual(world.keys(), [["Tab"]]);
});

void test("a load list without slot 20 stops before confirming", async () => {
  const world = new FakeSaveWorld({
    mode: "load",
    commands: COMMANDS,
    slots: [1, 2, 3],
  });
  await assert.rejects(loadSlotFromMenu(world, 20), /没有 20 号位/);
  const enters = world.keys().filter((keys) => keys.includes("Enter"));
  assert.equal(enters.length, 1); // opening the list only
  assert.equal(world.stage, "list");
});

void test("loadGame presses Enter on the title until the list opens, then reads slot 20", async () => {
  const world = new FakeSaveWorld({
    mode: "load",
    titlePresses: 2,
    slots: SLOTS,
    saves: 3,
  });
  assert.equal(await loadGame(world, 20), "已读取 20 号位(第 3 次存档):地图 30 (12,8)");
  assert.deepEqual(world.keys().slice(0, 2), [["Enter"], ["Enter"]]);
});

void test("loadGame refuses a slot other than 20 before any key", async () => {
  const world = new FakeSaveWorld({ mode: "load", titlePresses: 1, slots: SLOTS });
  await assert.rejects(loadGame(world, 1), /只允许读取 20 号位/);
  assert.deepEqual(world.calls, []);
});

void test("loadGame stops when the title list has no slot 20", async () => {
  const world = new FakeSaveWorld({ mode: "load", titlePresses: 1, slots: [1, 2, 3] });
  await assert.rejects(loadGame(world, 20), /没有 20 号位/);
  const enters = world.keys().filter((keys) => keys.includes("Enter"));
  assert.ok(enters.length >= 1);
  assert.equal(world.stage, "list");
});
