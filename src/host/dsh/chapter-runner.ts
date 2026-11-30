/**
 * The execution half of the dsh plugin (task 70 / M8): once a plan has passed the submit gate,
 * this module owns it. `start` launches the runner's `executeChapter` in the background, `resume`
 * continues the same plan from its progress file, and `abandon` stops it and hands planning back
 * to the model. It is the new home of the old `ChapterRunner`
 * (dsh/src/plugin/player.ts, task 155/160); the panel and player preset find the one instance
 * through the process-wide table below (old: `registerChapterRunner`).
 *
 * Task 72 adds the execution switch. `execute=none` never starts a run; `execute=sim` assembles
 * the fake game from the previous chapter's end snapshot, runs the chapter, and refreshes that
 * chapter's snapshot; only `execute=live` opens io/live and connects to the game host.
 * Fake-game execution appends to `preflight-<game>.jsonl`, never the real-run log used by reports.
 *
 * The executor never calls a model. The only model-facing events are the explicit hand-back
 * after a finished chapter or an operator abandon; a blocked run stays owned by the executor so
 * a stale goal round cannot resubmit the plan (old task 160 rule). While a run is active the
 * runner disarms the dsh goal's automatic continuation (`ctx.goals.disarm`, see dsh-goal
 * README.zh `驱动生命周期`) and rearms the exact revision it disarmed when it hands back.
 *
 * 11-11: the AI plans once and leaves; execution never calls a model.
 */

import type { Agent } from "@deepseek-ai/dsh-agent";
import type { GoalId, GoalView } from "@deepseek-ai/dsh-goal/types";
import { createUserMessage, type ContextFormed } from "@deepseek-ai/dsh-llm";
import { loadFlagGraph, loadGameData, type FlagGraph, type GameData } from "../../data/index.ts";
import type { GameIO } from "../../io/index.ts";
import { BridgeLink } from "../../io/live/bridge.ts";
import { createLiveGameIO } from "../../io/live/live-io.ts";
import { loadMachine } from "../../io/live/machine.ts";
import { GameState } from "../../io/sim/index.ts";
import {
  abortChapter,
  blockChapter,
  chapterPlanPath,
  chapterProgressPath,
  createRunnerContext,
  executeChapter,
  newChapterProgress,
  readChapterPlan,
  readChapterProgress,
  RunLogger,
  runFile,
  saveChapterProgress,
  type ChapterPlan,
  type ChapterProgress,
  type ChapterRunResult,
} from "../../runner/index.ts";
import { describeError, isMissingFile } from "../../shared/index.ts";
import { loadPreflightStart, preflightRunFile, saveChapterEndState } from "../preflight.ts";
import { openSimGame } from "../sim-io.ts";
import { ChapterGate, type ChapterOwner } from "./gate.ts";
import type { ExecuteMode } from "./config.ts";

declare module "@deepseek-ai/dsh-llm" {
  interface MessageSourceMap {
    "ffpr-chapter": { kind: "ffpr-chapter" } & ContextFormed;
  }
}

/** The documented read/activation half of `ctx.goals` (dsh-goal README.zh `观察 goal`). */
export interface GoalServiceLike {
  get(agent: Agent): GoalView | undefined;
  disarm(agent: Agent): GoalView | undefined;
  resume(agent: Agent, ref: { readonly id: GoalId; readonly revision: number }): GoalView;
}

/** What `executeChapter` needs from the game: the IO, loaded data and script flags. */
export interface ChapterRuntime {
  readonly io: GameIO;
  readonly data: GameData;
  readonly graph: FlagGraph | null;
  /** Present for a fake-game run; the runner writes it as the chapter's end snapshot. */
  readonly state?: GameState;
}

export interface ChapterRuntimeContext {
  readonly plan: ChapterPlan;
  readonly signal: AbortSignal;
}

/** One IO assembly per run; production uses io/live or host/sim-io, tests may inject either. */
export type ChapterRuntimeFactory = (
  context: ChapterRuntimeContext,
) => Promise<ChapterRuntime> | ChapterRuntime;

/** The two IO assemblies; `execute=none` uses neither. */
export interface ChapterRuntimeAssembly {
  readonly sim: ChapterRuntimeFactory;
  readonly live: ChapterRuntimeFactory;
}

export interface ChapterRunnerOptions {
  readonly game: string;
  readonly gate: ChapterGate;
  /** Task 72's switch; `none` refuses to start any run. */
  readonly execute: ExecuteMode;
  readonly env?: NodeJS.ProcessEnv;
  /** Test seam; production uses runner/plan's `chapter-plan-<game>.json`. */
  readonly planPath?: string;
  /** Test seam; production uses runner/plan's `chapter-progress-<game>.json`. */
  readonly progressPath?: string;
  /** Test seam: one factory for every mode, replacing both assemblies. */
  readonly runtime?: ChapterRuntimeFactory;
  /** Test seam: replace only the mode-specific assembly; production never connects in tests. */
  readonly assembly?: ChapterRuntimeAssembly;
  /** Read at call time: the goal service may register after the plugin loads (11-09). */
  readonly goals?: () => GoalServiceLike | undefined;
  readonly warn?: (message: string) => void;
  readonly now?: () => Date;
}

export interface ChapterResumeResult {
  readonly chapter: number;
  readonly text: string;
}

/** The panel's and the preset's view of one game's executor. */
export interface ChapterRunner {
  readonly game: string;
  /** Queue the plan and run it in the background; never awaits the chapter itself. */
  start(
    plan: ChapterPlan,
    options?: { readonly agent?: Agent; readonly signal?: AbortSignal },
  ): Promise<void>;
  /** Continue the saved plan from its progress file (operator action, not a model tool). */
  resume(signal: AbortSignal, agent?: Agent): Promise<ChapterResumeResult>;
  /** Stop the run, mark the chapter aborted, and hand planning back to the model. */
  abandon(signal: AbortSignal): Promise<string>;
  /** Running while the executor runs, blocked while it waits, null when the model owns it. */
  state(): ChapterOwner | null;
  runningChapter(): number | null;
  /** Keep an armed goal from starting another model round while this run is active. */
  disarmGoal(agent: Agent): void;
  /** Session end: abort only when the run belongs to that exact agent. */
  abortAgent(agent: Agent): void;
  /** Wait for the current background run to settle (test and host teardown interface). */
  wait(): Promise<void>;
  /** Abort the run and wait for it; safe to call more than once. */
  dispose(): Promise<void>;
}

const CHAPTER_RUNNERS = Symbol.for("@autogameplaying/ffpr/chapter-runners");
const runnerHolder = globalThis as unknown as Record<symbol, unknown>;

function runnerTable(): Map<string, ChapterRunner> {
  const existing = runnerHolder[CHAPTER_RUNNERS];
  if (existing instanceof Map) return existing as Map<string, ChapterRunner>;
  const created = new Map<string, ChapterRunner>();
  runnerHolder[CHAPTER_RUNNERS] = created;
  return created;
}

/** The root panel and a player preset may be different module instances; use globalThis. */
export function registerChapterRunner(runner: ChapterRunner): () => void {
  const game = runner.game.toLowerCase();
  runnerTable().set(game, runner);
  return () => {
    if (runnerTable().get(game) === runner) runnerTable().delete(game);
  };
}

export function chapterRunnerFor(game: string): ChapterRunner | undefined {
  return runnerTable().get(game.toLowerCase());
}

function errorText(error: unknown): string {
  return error instanceof Error ? error.message || error.name : String(error);
}

function abortText(signal: AbortSignal, fallback: string): string {
  const reason: unknown = signal.reason;
  if (reason instanceof Error && reason.message !== "") return reason.message;
  return fallback;
}

async function loadRuntimeData(
  game: string,
  env: NodeJS.ProcessEnv,
  signal: AbortSignal,
): Promise<{ readonly data: GameData; readonly graph: FlagGraph | null }> {
  const graphPromise = loadFlagGraph(game, env).catch((error: unknown) => {
    signal.throwIfAborted();
    if (isMissingFile(error)) return null;
    throw error;
  });
  const [data, graph] = await Promise.all([loadGameData(game, { signal }), graphPromise]);
  signal.throwIfAborted();
  return { data, graph };
}

async function openLiveRuntime(
  game: string,
  env: NodeJS.ProcessEnv,
  signal: AbortSignal,
): Promise<ChapterRuntime> {
  const [{ data, graph }, machine, link] = await Promise.all([
    loadRuntimeData(game, env, signal),
    loadMachine(undefined, signal),
    BridgeLink.load({ signal }),
  ]);
  signal.throwIfAborted();
  return { io: createLiveGameIO(machine, link, signal, { game }), data, graph };
}

/**
 * A fake-game run starts where the previous chapter ended: chapter 1 from the new-game file,
 * later chapters from `<deps>/run/chapter-<n-1>-end-<game>.json`. There is no new-game fallback
 * for a later chapter, so a missing snapshot fails instead of running the wrong world.
 */
async function openSimRuntime(
  game: string,
  chapter: number,
  env: NodeJS.ProcessEnv,
  signal: AbortSignal,
): Promise<ChapterRuntime> {
  const { data, graph } = await loadRuntimeData(game, env, signal);
  const start = await loadPreflightStart({ game, chapter, data, env, signal });
  if (!(start.state instanceof GameState)) {
    throw new Error(`第 ${chapter} 章的假游戏起始状态不是 GameState：${start.label}`);
  }
  const opened = await openSimGame({ game, data, graph, state: start.state, signal, env });
  return { io: opened.io, data, graph, state: opened.state };
}

function defaultAssembly(game: string, env: NodeJS.ProcessEnv): ChapterRuntimeAssembly {
  return {
    sim: ({ plan, signal }) => openSimRuntime(game, plan.chapter, env, signal),
    live: ({ signal }) => openLiveRuntime(game, env, signal),
  };
}

/**
 * One executor per game. `this.run` is the whole background lifetime, including the settle
 * step, so `abandon` and `dispose` can never leave a zombie promise behind.
 */
export function createChapterRunner(options: ChapterRunnerOptions): ChapterRunner {
  const game = options.game;
  const gate = options.gate;
  const execute = options.execute;
  const env = options.env ?? process.env;
  const assembly = options.assembly ?? defaultAssembly(game, env);
  const planPath = options.planPath ?? chapterPlanPath(game, env);
  const progressPath = options.progressPath ?? chapterProgressPath(game, env);
  const now = options.now ?? (() => new Date());
  const warn = options.warn ?? (() => undefined);
  let run: Promise<void> | null = null;
  let controller: AbortController | null = null;
  let agent: Agent | undefined;
  let goalRef: { readonly agent: Agent; readonly id: GoalId; readonly revision: number } | null =
    null;
  let abandoned = false;
  let disposed = false;

  const goals = (): GoalServiceLike | undefined => {
    try {
      return options.goals?.();
    } catch (error) {
      warn(`读目标服务失败：${describeError(error)}`);
      return undefined;
    }
  };

  const disarmGoal = (owner: Agent | undefined): void => {
    if (owner === undefined) return;
    const service = goals();
    if (service === undefined) return;
    try {
      const view = service.get(owner);
      if (view?.phase !== "active") return;
      // Only an armed goal would auto-continue after this turn. An already disarmed goal (for
      // example after a session resume) stays off; the operator keeps that authority.
      if (view.activation === "armed") {
        service.disarm(owner);
        goalRef = { agent: owner, id: view.id, revision: view.revision };
      }
    } catch (error) {
      warn(`执行期间停自动续轮失败：${describeError(error)}`);
    }
  };

  const rearm = (owner: Agent | undefined): void => {
    const ref = goalRef;
    if (ref === null || owner === undefined || ref.agent !== owner) return;
    const service = goals();
    if (service === undefined) return;
    try {
      service.resume(owner, { id: ref.id, revision: ref.revision });
      goalRef = null;
    } catch (error) {
      warn(`章跑完后恢复自动续轮失败：${describeError(error)}`);
    }
  };

  const followup = (owner: Agent | undefined, text: string): void => {
    if (owner === undefined) {
      warn("章执行结束，但没有可叫的模型会话；请在新会话里继续");
      return;
    }
    try {
      owner.followup(
        createUserMessage({
          content: [{ type: "text", text }],
          source: {
            kind: "ffpr-chapter",
            form: "snapshot",
            sections: [{ name: "ffpr:chapter", text }],
          },
        }),
      );
    } catch (error) {
      warn(`章执行结束后叫模型失败：${describeError(error)}`);
    }
  };

  const chapterDoneText = (result: ChapterRunResult): string =>
    `第 ${result.progress.chapter} 章已跑完：${result.detail}。请规划第 ${
      result.progress.chapter + 1
    } 章。`;

  const chapterAbandonText = (chapter: number): string =>
    `操作员已结束第 ${chapter} 章的自动执行，规划权交回你。` +
    "只有操作员主动结束本章（不是执行器出例外）才会发生这种情况。" +
    "请先 chapter_status 看进度和报告，再决定是否重新规划；" +
    "计划确实要改时，改好后用 submit_chapter_plan 重新提交，执行器会接手重跑。";

  const recordFailure = async (
    plan: ChapterPlan,
    prior: ChapterProgress | null,
    signal: AbortSignal,
    error: unknown,
  ): Promise<ChapterRunResult> => {
    const stamp = now().toISOString();
    let persisted = prior;
    try {
      persisted = await readChapterProgress(game, progressPath);
    } catch (readError) {
      warn(`读章进度失败，按内存状态记录中止/阻塞：${describeError(readError)}`);
    }
    const base = persisted ?? newChapterProgress(plan, { game, now: stamp });
    const detail = signal.aborted
      ? `执行被打断：${abortText(signal, errorText(error))}`
      : `执行器出错：${errorText(error)}`;
    const next = signal.aborted
      ? abortChapter(base, detail, stamp)
      : blockChapter(base, detail, stamp);
    try {
      // The run signal is already aborted here; a final local write without it is the only
      // way to leave the on-disk state truthful. The write stays atomic in the plan store.
      await saveChapterProgress(game, next, progressPath);
    } catch (writeError) {
      warn(`章进度没写成：${describeError(writeError)}`);
    }
    const blocked = signal.aborted
      ? null
      : { segment: base.segment, station: null, reason: detail };
    return {
      status: signal.aborted ? "aborted" : "blocked",
      progress: next,
      blocked,
      detail,
      resumed: prior !== null,
    };
  };

  const settle = (plan: ChapterPlan, result: ChapterRunResult, owner: Agent | undefined): void => {
    gate.adopt(plan, result.progress);
    if (abandoned) return;
    if (disposed) {
      gate.clear();
      return;
    }
    if (result.status === "done") {
      gate.clear();
      rearm(owner);
      followup(owner, chapterDoneText(result));
      return;
    }
    if (result.status === "blocked") {
      // Waiting for repair still means the executor owns the chapter; no model round is called.
      warn(`第 ${plan.chapter} 章停在等待修复：${result.detail}`);
      return;
    }
    gate.clear();
    warn(`第 ${plan.chapter} 章中止：${result.detail}`);
  };

  const runChapter = async (
    plan: ChapterPlan,
    progress: ChapterProgress | null,
    owner: Agent | undefined,
    stop: AbortController,
  ): Promise<void> => {
    let result: ChapterRunResult;
    try {
      const runtime =
        options.runtime !== undefined
          ? await options.runtime({ plan, signal: stop.signal })
          : await (execute === "live" ? assembly.live : assembly.sim)({
              plan,
              signal: stop.signal,
            });
      stop.signal.throwIfAborted();
      const logger = new RunLogger({
        game,
        file: execute === "sim" ? preflightRunFile(game, env) : runFile(game, env),
        chapter: plan.chapter,
        now,
        warn,
      });
      try {
        const context = createRunnerContext({
          io: runtime.io,
          data: runtime.data,
          log: logger,
          policy: {
            retries: plan.fallback.retries,
            skipOptional: plan.fallback.skipOptional,
            retryDelayMs: 500,
            healBelowPct: plan.fallback.healBelowPct,
          },
          chapter: plan.chapter,
          graph: runtime.graph,
        });
        result = await executeChapter(context, plan, progress, {
          signal: stop.signal,
          progressPath,
        });
      } finally {
        await logger.flush();
      }
      // The pre-run already saved a snapshot when the plan passed, so offline planning can
      // advance with execute=none. A fake-game execution refreshes it with the state the whole
      // chapter really ended in; `live` has no serializable fake-game state.
      if (result.status === "done" && execute === "sim" && runtime.state !== undefined) {
        try {
          await saveChapterEndState({
            game,
            chapter: plan.chapter,
            state: runtime.state,
            env,
            signal: stop.signal,
            now,
          });
        } catch (error) {
          warn(`第 ${plan.chapter} 章跑完，但终局快照没写成：${describeError(error)}`);
        }
      }
    } catch (error) {
      result = await recordFailure(plan, progress, stop.signal, error);
    }
    try {
      settle(plan, result, owner);
    } finally {
      if (controller === stop) controller = null;
      run = null;
    }
  };

  const launch = (
    plan: ChapterPlan,
    progress: ChapterProgress | null,
    owner: Agent | undefined,
  ): void => {
    const stop = new AbortController();
    controller = stop;
    gate.executing(plan.chapter);
    const task = runChapter(plan, progress, owner, stop).catch((error: unknown) => {
      warn(`章执行收尾失败：${describeError(error)}`);
    });
    run = task;
  };

  const currentRun = (): Promise<void> => run ?? Promise.resolve();

  return {
    game,
    start: (plan, startOptions = {}) => {
      if (execute === "none") {
        return Promise.reject(
          new Error("execute=none：这份配置只保存计划，不在后台执行章；要执行请设成 sim 或 live"),
        );
      }
      if (disposed) return Promise.reject(new Error("章执行器已经卸载，不能开始新的执行"));
      if (run !== null) {
        const chapter = gate.current()?.chapter ?? plan.chapter;
        return Promise.reject(new Error(`第 ${chapter} 章还在执行，同一游戏同时只跑一章`));
      }
      startOptions.signal?.throwIfAborted();
      const owner = startOptions.agent ?? agent;
      if (owner !== undefined) agent = owner;
      abandoned = false;
      disarmGoal(owner);
      launch(plan, null, owner);
      return Promise.resolve();
    },
    resume: async (signal, owner) => {
      if (execute === "none") {
        throw new Error("execute=none：这份配置只保存计划，不能续跑；要执行请设成 sim 或 live");
      }
      if (disposed) throw new Error("章执行器已经卸载，不能续跑");
      if (run !== null) {
        return {
          chapter: gate.current()?.chapter ?? 0,
          text: "执行器已经在跑这一章",
        };
      }
      const plan = await readChapterPlan(game, planPath, signal);
      if (plan === null) throw new Error("没有存盘的章计划，没法续跑；先让模型提交计划");
      const progress = await readChapterProgress(game, progressPath, signal);
      if (progress === null) {
        throw new Error(`没有第 ${plan.chapter} 章的进度文件，没法续跑；先完整跑一次`);
      }
      signal.throwIfAborted();
      const target = owner ?? agent;
      if (target !== undefined) agent = target;
      abandoned = false;
      if (goalRef === null) disarmGoal(target);
      launch(plan, progress, target);
      return { chapter: plan.chapter, text: `已开始续跑第 ${plan.chapter} 章` };
    },
    abandon: async (signal) => {
      abandoned = true;
      controller?.abort(new Error("操作员用 --abandon 结束本章执行"));
      await currentRun();
      const plan = await readChapterPlan(game, planPath, signal);
      if (plan === null) throw new Error("没有存盘的章计划，没有可放弃的章");
      const stamp = now().toISOString();
      let progress: ChapterProgress | null = null;
      try {
        progress = await readChapterProgress(game, progressPath, signal);
      } catch (error) {
        signal.throwIfAborted();
        warn(`放弃旧进度时读到坏文件，按没有进度记录：${describeError(error)}`);
      }
      const text =
        `操作员用 --abandon 结束第 ${plan.chapter} 章执行；` +
        `第 ${plan.chapter} 章的执行已结束，规则文件可以重新提交`;
      const base = progress ?? newChapterProgress(plan, { game, now: stamp });
      await saveChapterProgress(game, abortChapter(base, text, stamp), progressPath, signal);
      gate.clear();
      rearm(agent);
      followup(agent, chapterAbandonText(plan.chapter));
      return text;
    },
    state: () => gate.current(),
    runningChapter: () => {
      const owner = gate.current();
      return owner?.phase === "running" ? owner.chapter : null;
    },
    disarmGoal: (owner) => {
      disarmGoal(owner);
    },
    abortAgent: (owner) => {
      if (agent !== owner || run === null) return;
      controller?.abort(new Error("会话结束，章执行中止"));
    },
    wait: currentRun,
    dispose: async () => {
      disposed = true;
      controller?.abort(new Error("dsh 插件卸载，章执行中止"));
      await currentRun();
      gate.clear();
    },
  };
}
