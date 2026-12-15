import assert from "node:assert/strict";
import { join } from "node:path";
import test from "node:test";
import { dumpParityPlanGate, parseParityDumpArguments } from "../../../src/host/cli/parity-dump.ts";

const FIXTURE_DEPS = join(import.meta.dirname, "..", "..", "fixtures", "planner", "gate", "deps");
const FIXTURE_PLANS = join(import.meta.dirname, "..", "..", "fixtures", "host", "cli");
const env: NodeJS.ProcessEnv = {
  ...process.env,
  FFPR_DEPS: FIXTURE_DEPS,
  FFPR_GAME_EXPORT: FIXTURE_DEPS,
};

void test("plan-gate 对拍层按结构、数据、预跑顺序给结论，退回落原文，通过只写临时目录", async () => {
  const rejectedPlan = join(FIXTURE_PLANS, "parity-rejected-plan.json");
  assert.deepEqual(parseParityDumpArguments(["plan-gate", "ff5", rejectedPlan]), {
    layer: "plan-gate",
    game: "ff5",
    planFile: rejectedPlan,
    help: false,
  });

  const rejectedFirst = await dumpParityPlanGate("ff5", rejectedPlan, env);
  const rejectedSecond = await dumpParityPlanGate("ff5", rejectedPlan, env);
  assert.equal(rejectedFirst, rejectedSecond);
  const rejected = JSON.parse(rejectedFirst) as {
    accepted: boolean;
    text: string;
    format: { ok: boolean; text: string | null };
    data: { ok: boolean | null; text: string | null; result: { ok: boolean } | null };
    preflight: { ok: boolean | null; result: unknown };
  };
  assert.equal(rejected.accepted, false);
  assert.equal(rejected.format.ok, true);
  assert.equal(rejected.data.ok, false);
  assert.equal(rejected.data.result?.ok, false);
  assert.match(rejected.data.text ?? "", /章计划被退回/u);
  assert.equal(rejected.preflight.ok, null);
  assert.equal(rejected.text, rejected.data.text);

  const passedPlan = join(FIXTURE_PLANS, "parity-chapter-plan.json");
  const passedFirst = await dumpParityPlanGate("ff5", passedPlan, env);
  const passedSecond = await dumpParityPlanGate("ff5", passedPlan, env);
  assert.equal(passedFirst, passedSecond);
  const passed = JSON.parse(passedFirst) as {
    accepted: boolean;
    text: string;
    format: { ok: boolean };
    data: { ok: boolean | null };
    preflight: { ok: boolean | null; result: { ok: boolean } | null };
  };
  assert.equal(passed.accepted, true, passed.text);
  assert.equal(passed.format.ok, true);
  assert.equal(passed.data.ok, true);
  assert.equal(passed.preflight.ok, true);
  assert.equal(passed.preflight.result?.ok, true);
  assert.match(passed.text, /已通过并保存/u);
});
