import assert from "node:assert/strict";
import test from "node:test";
import type { Reply } from "../../../src/io/types.ts";
import type { SaveUi } from "../../../src/io/index.ts";
import { saveGame } from "../../../src/skills/menu/save.ts";
import { highlightedSlot } from "../../../src/skills/menu/slots.ts";
import { FakeMenuIO } from "../../fixtures/skills/menu/fake-menu-io.ts";
import { FakeSaveWorld } from "../../fixtures/skills/menu/fake-save-world.ts";

const SLOTS = [21, 22, ...Array.from({ length: 20 }, (_, index) => index + 1)];

void test("highlightedSlot maps the cursor through the display order", () => {
  const ui: SaveUi = { open: true, current: null, cursor: 12, slots: SLOTS };
  assert.equal(highlightedSlot(ui), 11);
  assert.equal(highlightedSlot({ open: true, current: 3, cursor: null, slots: [] }), 3);
});

void test("saveGame writes slot 20 and reports the save counter", async () => {
  const world = new FakeSaveWorld({ mode: "save" });
  assert.equal(await saveGame(world), "已存到 20 号位(第 1 次存档)");
  const entries = world.keys().filter((keys) => keys.includes("Enter"));
  assert.ok(entries.length >= 2);
});

// 10-29: a list that stops at 19 must not confirm on slot 20. The old code moved the cursor
// only when the slot was present; this list does not have it, so no confirming Enter is sent.
void test("a save whose cursor cannot reach slot 20 does not press confirm", async () => {
  const world = new FakeSaveWorld({
    mode: "save",
    slots: [21, 22, ...Array.from({ length: 19 }, (_, index) => index + 1)],
  });
  await assert.rejects(saveGame(world), /光标没能移到存档位 20/);
  const enters = world.keys().filter((keys) => keys.includes("Enter"));
  assert.equal(enters.length, 1); // only the Enter that opened the list
  assert.equal(world.saves, 0);
});

void test("save under a countdown with 200 seconds left is refused before a key", async () => {
  const world = new FakeSaveWorld({
    mode: "save",
    timer: { active: true, seconds: 200 },
  });
  await assert.rejects(saveGame(world, 300), /倒计时只剩 200 秒/);
  assert.deepEqual(world.keys(), []);
});

void test("save under a countdown with 400 seconds left still saves", async () => {
  const world = new FakeSaveWorld({
    mode: "save",
    timer: { active: true, seconds: 400 },
  });
  assert.equal(await saveGame(world, 300), "已存到 20 号位(第 1 次存档)");
});

void test("an old bridge without a timer field still saves", async () => {
  const world = new FakeSaveWorld({ mode: "save" });
  assert.equal(await saveGame(world, 300), "已存到 20 号位(第 1 次存档)");
});

void test("an occupied slot 20 asks to overwrite and moves the cursor to 是", async () => {
  const world = new FakeSaveWorld({ mode: "save", occupied: true });
  assert.equal(await saveGame(world), "已存到 20 号位(第 1 次存档)");
  assert.ok(world.allKeys().includes("Left"));
  assert.equal(world.saves, 1);
});

void test("a save from outside the field is refused", async () => {
  class BusyWorld extends FakeMenuIO {
    protected answerSend(op: string): Reply {
      if (op === "pos") return { pos: { state: "Event" } };
      throw new Error(`忙的假世界不该收到 op「${op}」`);
    }

    protected answerQuery(q: string): Reply {
      throw new Error(`忙的假世界不该收到 query「${q}」`);
    }
  }
  const world = new BusyWorld();
  await assert.rejects(saveGame(world), /现在不能打开菜单\(状态 Event\)/);
  assert.deepEqual(world.keys(), []);
});
