import assert from "node:assert/strict";
import { execFile } from "node:child_process";
import { mkdtemp, readFile, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";
import { promisify } from "node:util";
import { isRecord } from "../../../src/shared/index.ts";
import { selectV1Plan } from "../../../src/host/cli/convert-plan.ts";

const run = promisify(execFile);
const ROOT = join(import.meta.dirname, "..", "..", "..");
const FIXTURE_DEPS = join(ROOT, "test", "fixtures", "runner", "plan", "convert");
const PLAN_PATH = join(FIXTURE_DEPS, "v1-plan.json");
const CLI = join(ROOT, "src", "host", "cli", "convert-plan.ts");

void test("--chapter 取 history[N][0]，--current 取 current", () => {
  const plan = { version: 1, chapter: 1, segments: [] };
  const other = { version: 1, chapter: 2, segments: [] };
  const store = {
    game: "ff5",
    current: other,
    history: { "1": [plan, { version: 1, chapter: 1, segments: [], notes: "第二版" }] },
  };
  assert.equal(selectV1Plan(store, 1, false), plan);
  assert.equal(selectV1Plan(store, null, true), other);
});

void test("命令行把 v1 文件转换成 --out 下的 v2 计划、问题清单和统计", async () => {
  const directory = await mkdtemp(join(tmpdir(), "ffpr-convert-plan-"));
  const input = join(directory, "chapter-plan-ff1.json");
  const output = join(directory, "out");
  const plan = JSON.parse(await readFile(PLAN_PATH, "utf8")) as unknown;
  assert.ok(isRecord(plan));
  await writeFile(
    input,
    JSON.stringify({ game: "ff1", current: plan, history: { "1": [plan] } }, null, 2),
    "utf8",
  );
  const result = await run(process.execPath, [CLI, input, "--chapter", "1", "--out", output], {
    cwd: ROOT,
    env: { ...process.env, FFPR_DEPS: FIXTURE_DEPS, FFPR_GAME_EXPORT: FIXTURE_DEPS },
  });
  assert.match(result.stdout, /第 1 章：25 站，转成 16 站/);
  assert.match(result.stdout, /格子是墙 1/);
  const written: unknown = JSON.parse(await readFile(join(output, "plan.json"), "utf8"));
  assert.ok(isRecord(written));
  assert.equal(written.version, 2);
  assert.equal(written.chapter, 1);
  const issues: unknown = JSON.parse(await readFile(join(output, "issues.json"), "utf8"));
  assert.ok(Array.isArray(issues));
  assert.ok(issues.length > 0);
  const stats: unknown = JSON.parse(await readFile(join(output, "stats.json"), "utf8"));
  assert.ok(isRecord(stats));
  assert.equal(stats.converted, 16);
});
