/**
 * Per-agent wiring for the planning-only plugin (M8). The plugin mounts its four tools, two
 * monotonic guards (chapter ownership and the model allow-list), a prompt section and an
 * inherited-tool restriction on each agent. The restriction keeps only the plugin's own tools:
 * every host tool (bash, files, goals, direct-play leftovers) is hidden, because the AI player
 * plans and never acts (docs/migration-plan.md §5).
 *
 * Only documented dsh extension points are used: `agent.ctx.tools.*`, `agent.ctx.systemPrompt`,
 * `agent/created`, `agent/pre-step`, `agent/disposed` and `ctx.goals` (@deepseek-ai/dsh-tools,
 * dsh-system-prompt, dsh-agent, dsh-goal).
 */

import type { Context } from "@deepseek-ai/cordis";
import type { Agent } from "@deepseek-ai/dsh-agent";
import { isAllowedModel, modelBlockedText, modelToolGuard } from "./model-guard.ts";
import { chapterToolGuard, ChapterGate } from "./gate.ts";
import { installChapterPanel } from "./chapter-panel.ts";
import {
  createChapterRunner,
  registerChapterRunner,
  type ChapterRunner,
  type GoalServiceLike,
} from "./chapter-runner.ts";
import { planningPrompt } from "./prompt.ts";
import { SimChapterPreflight } from "../preflight.ts";
import { PlanningService, type ChapterHandoff } from "./planning.ts";
import { planningTools, PLANNING_TOOL_NAMES, type PlanningToolLimits } from "./tools.ts";
import type { Config } from "./config.ts";

/** Section name for the "how planning works" text; stable for prompt assembly diagnostics. */
export const PLANNING_PROMPT_SECTION = "ffpr:planning";

export interface PluginLog {
  info(message: string): void;
  warn(message: string): void;
}

/**
 * Mount the planning surface on one agent from `agent/created`. Everything is registered inside
 * the agent scope, so disposal on `agent/disposed` is automatic.
 */
export function mountPlanningAgent(
  agentCtx: Context,
  agent: Agent,
  service: PlanningService,
  config: Config,
): () => Promise<void> {
  return agentCtx.effect(() => {
    const limits: PlanningToolLimits = {
      toolTimeoutMs: config.toolTimeoutMs,
      submitTimeoutMs: config.submitTimeoutMs,
      execute: config.execute,
    };
    const owned: (() => void)[] = [];
    for (const definition of planningTools(service, limits)) {
      owned.push(agentCtx.tools.register(definition));
    }
    // While a chapter is waiting/running/blocked, only chapter_status passes; a session on a
    // model other than deepseek-flash gets every call refused.
    owned.push(agentCtx.tools.guard(chapterToolGuard(() => service.owner())));
    owned.push(agentCtx.tools.guard(modelToolGuard(agent)));
    // A restriction filters only INHERITED tools; the four registered above are scope-local.
    // `allow: []` is rejected by dsh-tools, so deny every inherited name explicitly.
    const ownNames = new Set(PLANNING_TOOL_NAMES);
    const inherited = agentCtx.tools
      .schemas(agent)
      .map((schema) => schema.name)
      // `run_code` is the PTC transport (dsh-tools): a restriction may not deny reserved
      // transport names, and this preset uses native mode, so leave it alone if a host has it.
      .filter((name) => !ownNames.has(name) && name !== "run_code");
    if (inherited.length > 0) owned.push(agentCtx.tools.restrict({ deny: inherited }));
    owned.push(
      agentCtx.systemPrompt.section({
        name: PLANNING_PROMPT_SECTION,
        order: agentCtx.systemPrompt.getSectionOrder("PLAN_POLICY"),
        text: planningPrompt(config.game, config.execute),
      }),
    );
    // The model sees only tool results and this section; working directory and sandbox facts
    // stay out of the prompt (10-27: the old player called working_directory from context).
    owned.push(agentCtx.systemPrompt.suppressRuntimeContext());
    return () => {
      for (const dispose of owned.reverse()) dispose();
    };
  });
}

export interface InstallOptions {
  readonly env?: NodeJS.ProcessEnv;
  readonly logger?: PluginLog;
  /** Test seam: share the gate/service with a test or a future executor. */
  readonly gate?: ChapterGate;
  readonly service?: PlanningService;
  /** Task 70's background executor; tests may override it, production creates one. */
  readonly handoff?: ChapterHandoff;
  /** Test seam for the default executor; ignored when `handoff` is supplied. */
  readonly runner?: ChapterRunner;
}

/**
 * Install the plugin on the host context. Loading touches no game data and no game host: the service
 * is lazy, and the durable owner is adopted at the first step of a turn.
 */
export function installDshPlugin(ctx: Context, config: Config, options: InstallOptions = {}): void {
  installChapterPanel(ctx, config);
  const gate = options.gate ?? new ChapterGate();
  const goals = (): GoalServiceLike | undefined => {
    try {
      return typeof ctx.get === "function"
        ? (ctx.get("goals") as GoalServiceLike | undefined)
        : undefined;
    } catch {
      return undefined;
    }
  };
  const runner =
    options.runner ??
    createChapterRunner({
      game: config.game,
      gate,
      execute: config.execute,
      ...(options.env === undefined ? {} : { env: options.env }),
      goals,
      ...(options.logger === undefined ? {} : { warn: (message) => options.logger?.warn(message) }),
    });
  const handoff = options.handoff ?? runner;
  if (options.handoff === undefined) {
    ctx.effect(() => {
      const unregister = registerChapterRunner(runner);
      return async () => {
        unregister();
        await runner.dispose();
      };
    });
    ctx.on("agent/disposed", ({ agent }) => {
      runner.abortAgent(agent);
    });
  }
  const service =
    options.service ??
    new PlanningService({
      game: config.game,
      gate,
      execute: config.execute,
      ...(options.env === undefined ? {} : { env: options.env }),
      factsLimit: config.factsLimit,
      guideLimit: config.guideLimit,
      handoff,
      preflight: ({ data, graph }) =>
        new SimChapterPreflight({
          game: config.game,
          data,
          graph,
          ...(options.env === undefined ? {} : { env: options.env }),
        }),
      preflightTimeoutMs: config.preflightTimeoutMs,
      ...(options.logger === undefined ? {} : { warn: (message) => options.logger?.warn(message) }),
    });

  ctx.on("agent/created", ({ agent }) => {
    const model = agent.options.model;
    if (!isAllowedModel(model)) {
      options.logger?.warn(
        `会话 ${agent.id} 的模型是 ${model ?? "未指定"}，${modelBlockedText(model)}`,
      );
    }
    mountPlanningAgent(agent.ctx, agent, service, config);
  });

  // 11-11: adopt the saved plan/progress before the model's first tool call, so a restart cannot
  // let a stale round resubmit a chapter the executor already owns.
  ctx.on("agent/pre-step", async ({ step, signal }, next) => {
    if (step === 1) await service.refreshOwner(signal);
    return next();
  });
}
