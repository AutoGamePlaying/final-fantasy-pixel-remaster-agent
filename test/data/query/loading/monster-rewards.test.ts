import assert from "node:assert/strict";
import { cp, mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";
import { loadGameData } from "../../../../src/data/index.ts";
import { FIXTURE_DEPS } from "../helpers.ts";

void test("a missing monster.csv is a Chinese error, not an empty reward table", async () => {
  const root = await mkdtemp(join(tmpdir(), "ffpr-rewards-"));
  await cp(join(FIXTURE_DEPS, "knowledge"), join(root, "knowledge"), { recursive: true });
  process.env.FFPR_DEPS = root;
  try {
    await assert.rejects(loadGameData("ff1"), (error: unknown) => {
      assert.ok(error instanceof Error);
      assert.match(error.message, /缺少怪物奖励表/);
      assert.match(error.message, /monster\.csv/);
      return true;
    });
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});
