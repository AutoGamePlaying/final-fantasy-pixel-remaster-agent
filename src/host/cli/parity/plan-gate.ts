/**
 * Parity dump for the `plan-gate` layer (`docs/rust-plan.md` §3, R4): the submit check in the
 * exact order used by `submit_chapter_plan` (`host/dsh/planning.ts`) — structural validation
 * (`validateChapterPlan`) -> data gate (`checkPlanAgainstData`) -> fake-game pre-run
 * (`SimChapterPreflight`) — recording each step's conclusion, full structured result and the
 * model-facing text. The pre-run runs for real, in an isolated run directory so parity dumps
 * do not touch the caller's `.deps/run/`. The plan is saved only into that temporary directory
 * when every check passes, matching the submit pass text with `execute=none`.
 *
 * Time normalization: `PreflightResult.durationMs` is wall-clock time and is omitted; station
 * `ms` values come from the fake game's deterministic clock and stay.
 */

import { join } from "node:path";
import { chapterStartFlags, executeLabel } from "../../dsh/planning.ts";
import { loadFlagGraph, loadGameData } from "../../../data/index.ts";
import {
  checkPlanAgainstData,
  clarifyPreflightText,
  formatGateProblem,
  loadChapterFacts,
  type GateProblem,
  type GateResult,
  type PreflightResult,
} from "../../../planner/index.ts";
import { ChapterPlanStore, isChapterPlan, validateChapterPlan } from "../../../runner/index.ts";
import { loadPreflightStart, SimChapterPreflight } from "../../preflight.ts";
import { isolateRunDir, readParityPlanValue } from "./support.ts";

export type ParityPreflightResult = Omit<PreflightResult, "durationMs">;

export interface PlanGateFormatStep {
  readonly ok: boolean;
  readonly problems: readonly string[];
  /** Model-facing rejection text, or null when this step passed. */
  readonly text: string | null;
}

export interface PlanGateDataStep {
  readonly ok: boolean | null;
  readonly result: GateResult | null;
  /** Model-facing rejection or load-error text, or null when this step passed/skipped. */
  readonly text: string | null;
}

export interface PlanGatePreflightStep {
  readonly ok: boolean | null;
  readonly result: ParityPreflightResult | null;
  /** Model-facing rejection or error text, or null when this step passed/skipped. */
  readonly text: string | null;
}

export interface PlanGateLayer {
  readonly game: string;
  readonly accepted: boolean;
  /** Final model-facing text, after the same `clarifyPreflightText` step as the tool wrapper. */
  readonly text: string;
  /** Static data-gate warnings plus pre-run warnings, in submit order. */
  readonly warnings: readonly string[];
  readonly format: PlanGateFormatStep;
  readonly data: PlanGateDataStep;
  readonly preflight: PlanGatePreflightStep;
}

function errorText(error: unknown): string {
  return error instanceof Error ? error.message || error.name : String(error);
}

function problemLines(problems: readonly GateProblem[]): string {
  return problems.map((problem) => `- ${formatGateProblem(problem)}`).join("\n");
}

function warningSection(lines: readonly string[]): string {
  if (lines.length === 0) return "";
  return `\n提醒（不影响提交）：\n${lines.map((line) => `- ${line}`).join("\n")}`;
}

function normalizePreflight(result: PreflightResult): ParityPreflightResult {
  return {
    ok: result.ok,
    stations: result.stations,
    goal: result.goal,
    problems: result.problems,
    warnings: result.warnings,
    timeout: result.timeout,
  };
}

function skippedData(text: string | null = null): PlanGateDataStep {
  return { ok: null, result: null, text };
}

function skippedPreflight(): PlanGatePreflightStep {
  return { ok: null, result: null, text: null };
}

function rejectedFormat(game: string, problems: readonly string[], text: string): PlanGateLayer {
  return {
    game,
    accepted: false,
    text,
    warnings: [],
    format: { ok: false, problems, text },
    data: skippedData(),
    preflight: skippedPreflight(),
  };
}

export async function runPlanGateLayer(
  game: string,
  planFile: string,
  env: NodeJS.ProcessEnv = process.env,
): Promise<PlanGateLayer> {
  const value = await readParityPlanValue(planFile);
  const validation = validateChapterPlan(value);
  if (!validation.ok) {
    const problems = validation.problems.map((problem) => `- ${problem}`).join("\n");
    return rejectedFormat(
      game,
      validation.problems,
      `章计划没有通过结构校验，请改好再交：\n${problems}`,
    );
  }
  if (!isChapterPlan(value)) {
    return rejectedFormat(game, [], "章计划没有通过结构校验，请改好再交。");
  }
  const plan = value;
  let data: Awaited<ReturnType<typeof loadGameData>>;
  let facts: Awaited<ReturnType<typeof loadChapterFacts>>;
  let graph: Awaited<ReturnType<typeof loadFlagGraph>>;
  try {
    [data, facts, graph] = await Promise.all([
      loadGameData(game, { env }),
      loadChapterFacts({ game, chapter: plan.chapter, env }),
      loadFlagGraph(game, env),
    ]);
  } catch (error) {
    const text = `取游戏数据做关口失败，计划没有保存：${errorText(error)}`;
    return {
      game,
      accepted: false,
      text,
      warnings: [],
      format: { ok: true, problems: [], text: null },
      data: { ok: false, result: null, text },
      preflight: skippedPreflight(),
    };
  }

  const result = checkPlanAgainstData(plan, data, {
    flagGraph: graph,
    initialFlags: chapterStartFlags(facts),
  });
  const blocking = result.problems.filter((problem) => problem.severity === "退回");
  const staticWarnings = result.problems
    .filter((problem) => problem.severity === "警告")
    .map(formatGateProblem);
  if (!result.ok) {
    const text =
      `章计划被退回，按下面的问题改好再交：\n${problemLines(blocking)}` +
      warningSection(staticWarnings);
    return {
      game,
      accepted: false,
      text,
      warnings: staticWarnings,
      format: { ok: true, problems: [], text: null },
      data: { ok: false, result, text },
      preflight: skippedPreflight(),
    };
  }

  const isolated = await isolateRunDir(env);
  try {
    const preflightEnv = isolated.env;
    const factory = new SimChapterPreflight({ game, data, graph, env: preflightEnv });
    let preflight: PreflightResult;
    try {
      const start = await loadPreflightStart({
        game,
        chapter: plan.chapter,
        data,
        env: preflightEnv,
      });
      preflight = await factory.run({ plan, start });
    } catch (error) {
      const text = `章计划没有通过假游戏预跑，计划没有保存：${errorText(error)}`;
      return {
        game,
        accepted: false,
        text,
        warnings: staticWarnings,
        format: { ok: true, problems: [], text: null },
        data: { ok: true, result, text: null },
        preflight: { ok: false, result: null, text },
      };
    }
    const warningText = warningSection([...staticWarnings, ...preflight.warnings]);
    const warnings = [...staticWarnings, ...preflight.warnings];
    const normalized = normalizePreflight(preflight);
    if (!preflight.ok) {
      const lines = preflight.problems.map((problem) => `- ${problem}`).join("\n");
      const raw = `章计划被退回：假游戏预跑没通过，按下面的问题改好再交：\n${lines}` + warningText;
      const text = raw.startsWith("章计划被退回：假游戏预跑没通过")
        ? clarifyPreflightText(raw)
        : raw;
      return {
        game,
        accepted: false,
        text,
        warnings,
        format: { ok: true, problems: [], text: null },
        data: { ok: true, result, text: null },
        preflight: { ok: false, result: normalized, text },
      };
    }

    try {
      const store = await ChapterPlanStore.load(game, join(isolated.rootDir, "plan.json"));
      await store.save(plan);
    } catch (error) {
      const text = `章计划通过了检查，但保存失败：${errorText(error)}`;
      return {
        game,
        accepted: false,
        text,
        warnings,
        format: { ok: true, problems: [], text: null },
        data: { ok: true, result, text: null },
        preflight: { ok: true, result: normalized, text: null },
      };
    }
    const text =
      `第 ${plan.chapter} 章计划已通过并保存：未执行（${executeLabel("none")}）。` +
      "没有执行器会接手；可以接着读下一章的事实单，继续规划。" +
      warningText;
    return {
      game,
      accepted: true,
      text,
      warnings,
      format: { ok: true, problems: [], text: null },
      data: { ok: true, result, text: null },
      preflight: { ok: true, result: normalized, text: null },
    };
  } finally {
    await isolated.cleanup();
  }
}
