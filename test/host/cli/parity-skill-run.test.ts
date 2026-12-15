import assert from "node:assert/strict";
import { join } from "node:path";
import test from "node:test";
import { dumpParitySkillRun, parseParityDumpArguments } from "../../../src/host/cli/parity-dump.ts";

const FIXTURE_DEPS = join(import.meta.dirname, "..", "..", "fixtures", "planner", "gate", "deps");
const SCENARIO = join(
  import.meta.dirname,
  "..",
  "..",
  "fixtures",
  "host",
  "cli",
  "parity-skill-scenario.json",
);
const env: NodeJS.ProcessEnv = {
  ...process.env,
  FFPR_DEPS: FIXTURE_DEPS,
  FFPR_GAME_EXPORT: FIXTURE_DEPS,
};

void test("skill-run 对拍层在 fixture 假游戏上按顺序记录结果、报错、GameIO 调用和状态", async () => {
  assert.deepEqual(parseParityDumpArguments(["skill-run", SCENARIO]), {
    layer: "skill-run",
    scenarioFile: SCENARIO,
    help: false,
  });

  const first = await dumpParitySkillRun(SCENARIO, env);
  const second = await dumpParitySkillRun(SCENARIO, env);
  assert.equal(first, second);
  const parsed = JSON.parse(first) as {
    steps: {
      step: number;
      skill: string;
      result?: { kind: string };
      error?: string;
      calls: { kind: string; op?: string; query?: string; ms?: number }[];
    }[];
    state: { position: { mapId: number; cell: [number, number] }; clockMs: number };
  };
  assert.deepEqual(
    parsed.steps.map((step) => [step.step, step.skill]),
    [
      [0, "readPosition"],
      [1, "navigate"],
      [2, "chooseOption"],
    ],
  );
  const [readStep, walkStep, choiceStep] = parsed.steps;
  if (readStep === undefined || walkStep === undefined || choiceStep === undefined) {
    assert.fail("场景结果缺少步骤");
  }
  assert.equal(readStep.result?.kind, "ready");
  assert.equal(walkStep.result?.kind, "arrived");
  assert.ok(choiceStep.error?.includes("现在没有打开的选项"));
  assert.ok(readStep.calls.some((call) => call.kind === "send" && call.op === "pos"));
  assert.ok(readStep.calls.some((call) => call.kind === "sleep" && call.ms === 150));
  assert.ok(walkStep.calls.some((call) => call.kind === "send" && call.op === "walkpath"));
  assert.equal(parsed.state.position.mapId, 501);
  assert.deepEqual(parsed.state.position.cell, [0, 0]);
});
