import assert from "node:assert/strict";
import { cp, mkdir, mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";
import { loadGameData } from "../../../../src/data/index.ts";
import { FIXTURE_DEPS } from "../helpers.ts";

void test("a missing monster.csv is a Chinese error, not an empty reward table", async () => {
  const root = await mkdtemp(join(tmpdir(), "ffpr-rewards-"));
  await cp(join(FIXTURE_DEPS, "knowledge"), join(root, "knowledge"), { recursive: true });
  const exportDir = join(root, "ff1", "export");
  await mkdir(exportDir, { recursive: true });
  await writeFile(
    join(exportDir, "manifest.json"),
    `${JSON.stringify(
      {
        tool: "ffpr-export",
        toolVersion: "0.0.0-test",
        command: "export",
        status: "completed",
        game: { id: "ff1" },
        steamBuildId: "test-build-1",
        failures: [],
      },
      null,
      2,
    )}\n`,
    "utf8",
  );
  const previousDeps = process.env.FFPR_DEPS;
  const previousExport = process.env.FFPR_GAME_EXPORT;
  process.env.FFPR_DEPS = root;
  process.env.FFPR_GAME_EXPORT = root;
  try {
    await assert.rejects(loadGameData("ff1"), (error: unknown) => {
      assert.ok(error instanceof Error);
      assert.match(error.message, /缺少怪物奖励表/);
      assert.match(error.message, /monster\.csv/);
      return true;
    });
  } finally {
    if (previousDeps === undefined) delete process.env.FFPR_DEPS;
    else process.env.FFPR_DEPS = previousDeps;
    if (previousExport === undefined) delete process.env.FFPR_GAME_EXPORT;
    else process.env.FFPR_GAME_EXPORT = previousExport;
    await rm(root, { recursive: true, force: true });
  }
});
