import assert from "node:assert/strict";
import { mkdir, mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";
import {
  hasVerifiedGameExport,
  loadFlagGraph,
  loadGameData,
  loadScripts,
  loadVehicleMountEvents,
  verifyGameExport,
} from "../../../src/data/index.ts";
import { GameRepository } from "../../../src/io/sim/index.ts";
import { loadChapterFacts } from "../../../src/planner/index.ts";
import { fixtureGameData as simFixtureGameData, SIM_FIXTURE_DEPS } from "../../io/sim/helpers.ts";

function validManifest(
  game: string,
  overrides: Record<string, unknown> = {},
): Record<string, unknown> {
  return {
    tool: "ffpr-export",
    toolVersion: "0.1.0-test",
    command: "export",
    status: "completed",
    game: { id: game },
    steamBuildId: "12345678",
    failures: [],
    ...overrides,
  };
}

async function createExportRoot(
  t: test.TestContext,
  game?: string,
  manifest?: unknown,
): Promise<string> {
  const root = await mkdtemp(join(tmpdir(), "ffpr-manifest-"));
  t.after(async () => {
    await rm(root, { recursive: true, force: true });
  });
  if (game !== undefined) {
    const dir = join(root, game, "export");
    await mkdir(dir, { recursive: true });
    if (manifest !== undefined) {
      await writeFile(join(dir, "manifest.json"), `${JSON.stringify(manifest, null, 2)}\n`, "utf8");
    }
  }
  return root;
}

void test("目录不存在时报出期望目录、原因和获取方式", async (t) => {
  const root = await createExportRoot(t);
  const expectedDir = join(root, "ff5", "export");
  await assert.rejects(
    verifyGameExport("ff5", { env: { FFPR_GAME_EXPORT: root } }),
    (error: unknown) => {
      assert.ok(error instanceof Error);
      assert.ok(error.message.includes(expectedDir), error.message);
      assert.match(error.message, /不存在/u);
      assert.match(error.message, /ffpr-export build-db --keep-json/u);
      assert.match(error.message, /FFPR_GAME_EXPORT/u);
      return true;
    },
  );
  assert.equal(await hasVerifiedGameExport("ff5", { env: { FFPR_GAME_EXPORT: root } }), false);
});

void test("manifest.json 缺失时报出期望目录、缺少 manifest 和获取方式", async (t) => {
  const root = await createExportRoot(t, "ff5");
  const expectedDir = join(root, "ff5", "export");
  await assert.rejects(
    verifyGameExport("ff5", { env: { FFPR_GAME_EXPORT: root } }),
    (error: unknown) => {
      assert.ok(error instanceof Error);
      assert.ok(error.message.includes(expectedDir), error.message);
      assert.match(error.message, /manifest\.json/u);
      assert.match(error.message, /ffpr-export build-db --keep-json/u);
      assert.match(error.message, /FFPR_GAME_EXPORT/u);
      return true;
    },
  );
});

void test("manifest.json 的 game.id 不符时报出清楚错误", async (t) => {
  const root = await createExportRoot(t, "ff5", validManifest("ff4"));
  const expectedDir = join(root, "ff5", "export");
  await assert.rejects(
    verifyGameExport("ff5", { env: { FFPR_GAME_EXPORT: root } }),
    (error: unknown) => {
      assert.ok(error instanceof Error);
      assert.ok(error.message.includes(expectedDir), error.message);
      assert.match(error.message, /game\.id/u);
      assert.match(error.message, /ff5/u);
      assert.match(error.message, /ff4/u);
      assert.match(error.message, /ffpr-export build-db --keep-json/u);
      return true;
    },
  );
});

void test("manifest.json 的 status 不是 completed 时报出清楚错误", async (t) => {
  const root = await createExportRoot(t, "ff5", validManifest("ff5", { status: "running" }));
  await assert.rejects(
    verifyGameExport("ff5", { env: { FFPR_GAME_EXPORT: root } }),
    (error: unknown) => {
      assert.ok(error instanceof Error);
      assert.match(error.message, /status/u);
      assert.match(error.message, /completed/u);
      assert.match(error.message, /running/u);
      return true;
    },
  );
});

void test("manifest.json 的 failures 非空时报出清楚错误", async (t) => {
  const root = await createExportRoot(
    t,
    "ff5",
    validManifest("ff5", { failures: [{ asset: "map_1", error: "broken" }] }),
  );
  await assert.rejects(
    verifyGameExport("ff5", { env: { FFPR_GAME_EXPORT: root } }),
    (error: unknown) => {
      assert.ok(error instanceof Error);
      assert.match(error.message, /failures/u);
      assert.match(error.message, /非空/u);
      return true;
    },
  );
});

void test("manifest.json 的 tool 或 command 不符时报出清楚错误", async (t) => {
  const wrongTool = await createExportRoot(t, "ff5", validManifest("ff5", { tool: "other-tool" }));
  await assert.rejects(
    verifyGameExport("ff5", { env: { FFPR_GAME_EXPORT: wrongTool } }),
    /tool.*ffpr-export.*other-tool/u,
  );
  const wrongCommand = await createExportRoot(
    t,
    "ff5",
    validManifest("ff5", { command: "build-db" }),
  );
  await assert.rejects(
    verifyGameExport("ff5", { env: { FFPR_GAME_EXPORT: wrongCommand } }),
    /command.*export.*build-db/u,
  );
});

void test("核对通过后返回元数据，并在同一进程里只核对一次；失败结果不缓存", async (t) => {
  const root = await createExportRoot(t, "ff5");
  const env = { FFPR_GAME_EXPORT: root };
  await assert.rejects(verifyGameExport("ff5", { env }), /manifest\.json/u);

  const manifestPath = join(root, "ff5", "export", "manifest.json");
  await writeFile(manifestPath, `${JSON.stringify(validManifest("ff5"), null, 2)}\n`, "utf8");
  const verified = await verifyGameExport("ff5", { env });
  assert.equal(verified.game, "ff5");
  assert.equal(verified.directory, join(root, "ff5", "export"));
  assert.equal(verified.tool, "ffpr-export");
  assert.equal(verified.toolVersion, "0.1.0-test");
  assert.equal(verified.steamBuildId, "12345678");
  assert.equal(await hasVerifiedGameExport("ff5", { env }), true);

  // Removing manifest.json proves the second call hits the per-process cache.
  await rm(manifestPath);
  const cached = await verifyGameExport("ff5", { env });
  assert.equal(cached, verified);
});

void test("读取原始文件的入口都会先经过导出核对，不会绕开", async (t) => {
  const brokenRoot = await createExportRoot(t, "ff1", validManifest("ff1", { status: "failed" }));
  const brokenEnv = { FFPR_DEPS: SIM_FIXTURE_DEPS, FFPR_GAME_EXPORT: brokenRoot };

  await assert.rejects(loadScripts("ff1", brokenEnv), /status.*completed/u);
  await assert.rejects(loadGameData("ff1", { env: brokenEnv }), /status.*completed/u);
  await assert.rejects(loadFlagGraph("ff1", brokenEnv), /status.*completed/u);
  await assert.rejects(loadVehicleMountEvents("ff1", brokenEnv), /status.*completed/u);
  await assert.rejects(
    loadChapterFacts({ game: "ff1", chapter: 1, env: brokenEnv }),
    /status.*completed/u,
  );

  const data = await simFixtureGameData();
  const repository = new GameRepository(data, brokenEnv);
  await assert.rejects(repository.prepare(), /status.*completed/u);
});
