import assert from "node:assert/strict";
import { test } from "node:test";
import { parseTitle } from "../../../src/io/replies/title.ts";

void test("title keeps the commands, the greyed flag and the cursor", () => {
  const title = parseTitle({
    ok: true,
    title: {
      open: true,
      cursor: 1,
      commands: [
        { id: "NewGame", name: "<IC_MENU>测试新游戏", defaultColor: true },
        { id: "LoadGame", name: "测试读取", defaultColor: false },
      ],
    },
  });
  assert.equal(title.open, true);
  assert.equal(title.cursor, 1);
  assert.deepEqual(title.commands, [
    { id: "NewGame", name: "测试新游戏", defaultColor: true },
    { id: "LoadGame", name: "测试读取", defaultColor: false },
  ]);
});

void test("a title reply without a menu is closed and empty", () => {
  const title = parseTitle({ ok: true });
  assert.deepEqual(title, { open: false, commands: [], cursor: null });
});

void test("a title command with a wrong type names the field", () => {
  assert.throws(
    () => parseTitle({ ok: true, title: { commands: "x" } }),
    /查标题失败:title\.commands 不是数组/,
  );
});
