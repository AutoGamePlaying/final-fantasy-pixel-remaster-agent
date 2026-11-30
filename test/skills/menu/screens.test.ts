import assert from "node:assert/strict";
import test from "node:test";
import type { Reply } from "../../../src/io/types.ts";
import { pressKeys, pressOnScreen } from "../../../src/skills/menu/screens.ts";
import { FakeMenuIO } from "../../fixtures/skills/menu/fake-menu-io.ts";

class ScreenWorld extends FakeMenuIO {
  protected answerSend(op: string): Reply {
    if (op === "keys") return { ok: true };
    throw new Error(`假画面没有 op「${op}」`);
  }

  protected answerQuery(q: string): Reply {
    throw new Error(`假画面没有 query「${q}」`);
  }
}

void test("press accepts one to six keys from the gamepad list", () => {
  assert.deepEqual(pressKeys(["Down", "Enter"]), ["Down", "Enter"]);
  assert.deepEqual(pressKeys(["PadStart"]), ["PadStart"]);
  for (const bad of [["Select"], ["Enter", "a", "b", "c", "d", "e", "f"], []]) {
    assert.throws(() => pressKeys(bad));
  }
});

void test("pressOnScreen sends the keys through the virtual pad", async () => {
  const world = new ScreenWorld();
  await pressOnScreen(world, ["Down", "Enter"]);
  assert.deepEqual(world.keys(), [["Down", "Enter"]]);
  assert.equal(world.now(), 500);
});
