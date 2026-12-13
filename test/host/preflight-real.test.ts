import assert from "node:assert/strict";
import { access, readFile } from "node:fs/promises";
import { join } from "node:path";
import test from "node:test";
import { hasVerifiedGameExport, loadFlagGraph, loadGameData } from "../../src/data/index.ts";
import { loadPreflightStart, SimChapterPreflight } from "../../src/host/preflight.ts";
import type { ChapterPlan } from "../../src/runner/index.ts";

async function exists(path: string): Promise<boolean> {
  try {
    await access(path);
    return true;
  } catch {
    return false;
  }
}

const DEPS = process.env.FFPR_DEPS;
const PLAN_PATH = DEPS === undefined ? null : join(DEPS, "run", "accept-ch1", "plan-round5.json");
const AVAILABLE =
  DEPS !== undefined &&
  PLAN_PATH !== null &&
  (await hasVerifiedGameExport("ff5")) &&
  (await exists(PLAN_PATH)) &&
  (await exists(join(DEPS, "sim", "ff5-start.json"))) &&
  (await exists(join(DEPS, "knowledge", "ff5", "files", "summary.json")));

const data = AVAILABLE ? await loadGameData("ff5") : null;
const graph = AVAILABLE ? await loadFlagGraph("ff5") : null;

void test("真实第 1 章计划副本在假游戏预跑里通过", { timeout: 180_000 }, async (t) => {
  if (PLAN_PATH === null || data === null || graph === null) {
    t.skip("没有通过核对的 FF5 游戏导出，或缺少 FFPR_DEPS / 真实计划副本，跳过");
    return;
  }
  const parsed: unknown = JSON.parse(await readFile(PLAN_PATH, "utf8"));
  const plan = parsed as ChapterPlan;
  assert.equal(plan.chapter, 1);
  const preflight = new SimChapterPreflight({ game: "ff5", data, graph });
  const start = await loadPreflightStart({ game: "ff5", chapter: 1, data });
  const startedMs = Date.now();
  const result = await preflight.run({ plan, start, timeoutMs: 120_000 });
  const seconds = ((Date.now() - startedMs) / 1_000).toFixed(1);
  t.diagnostic(`第 1 章计划副本预跑${result.ok ? "通过" : "没通过"}，用时 ${seconds} 秒`);
  assert.equal(result.timeout, false);
  assert.equal(result.ok, true, result.problems.join("\n"));
  assert.equal(result.goal.status, "met", result.goal.detail);
  assert.ok(
    result.stations.every((station) => station.result === "done"),
    result.problems.join("\n"),
  );
});
