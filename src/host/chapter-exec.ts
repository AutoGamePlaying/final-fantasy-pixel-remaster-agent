/**
 * Host-neutral chapter execution assembly shared by the dsh plugin and the AGP external game
 * module (task 105, docs/migration-plan.md §3 L6).
 *
 * Owns everything that does not depend on dsh:
 * - loading the current approved plan from `chapter-plan-<game>.json` and matching progress;
 * - assembling `io/sim` from the previous chapter's end snapshot (`loadPreflightStart`), writing
 *   structured logs to `preflight-<game>.jsonl`, and refreshing the chapter end snapshot on done;
 * - assembling `io/live` (`loadMachine` + `BridgeLink.load` + `createLiveGameIO`), writing to
 *   `run-<game>.jsonl` and `chapter-progress-<game>.json`;
 * - invoking `runner`'s `executeChapter` with optional `beforeStation` gate and event observer.
 */

import { loadFlagGraph, loadGameData, type FlagGraph, type GameData } from "../data/index.ts";
import type { GameIO } from "../io/index.ts";
import { BridgeLink } from "../io/live/bridge.ts";
import { createLiveGameIO } from "../io/live/live-io.ts";
import { loadMachine } from "../io/live/machine.ts";
import { GameState } from "../io/sim/index.ts";
import {
  abortChapter,
  blockChapter,
  chapterPlanPath,
  chapterProgressPath,
  compareProgressToPlan,
  createRunnerContext,
  executeChapter,
  newChapterProgress,
  readChapterPlan,
  readChapterProgress,
  RunLogger,
  runFile,
  saveChapterProgress,
  type ChapterOptions,
  type ChapterPlan,
  type ChapterProgress,
  type ChapterRunResult,
  type RunEventInput,
  type RunLogSink,
} from "../runner/index.ts";
import { describeError, isMissingFile } from "../shared/index.ts";
import { loadPreflightStart, preflightRunFile, saveChapterEndState } from "./preflight.ts";
import { openSimGame } from "./sim-io.ts";

/**
 * How an accepted chapter plan is executed. `none` keeps an offline planning session offline:
 * the plan is saved and the next chapter can be planned, but no executor starts. `sim` runs the
 * chapter on the fake game and refreshes its end snapshot; `live` is the only mode that connects
 * to the game host.
 */
export const EXECUTE_MODES = ["none", "sim", "live"] as const;
export type ExecuteMode = (typeof EXECUTE_MODES)[number];
export type ActiveExecuteMode = Exclude<ExecuteMode, "none">;

/** What `executeChapter` needs from the game: the IO, loaded data, and script flags. */
export interface ChapterRuntime {
  readonly io: GameIO;
  readonly data: GameData;
  readonly graph: FlagGraph | null;
  /** Present for a fake-game run; the executor writes it as the chapter's end snapshot. */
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

export interface ChapterExecutionOptions {
  readonly game: string;
  readonly execute: ActiveExecuteMode;
  readonly plan: ChapterPlan;
  readonly progress: ChapterProgress | null;
  readonly signal: AbortSignal;
  readonly env?: NodeJS.ProcessEnv;
  readonly progressPath?: string;
  readonly logFile?: string;
  /** Test seam: one factory for every mode, replacing both assemblies. */
  readonly runtime?: ChapterRuntimeFactory;
  /** Test seam: replace only the mode-specific assembly; production never connects in tests. */
  readonly assembly?: ChapterRuntimeAssembly;
  readonly beforeStation?: ChapterOptions["beforeStation"];
  /** Forced resume position (zero-based), as `chapter-run.ts --from`. */
  readonly from?: ChapterOptions["from"];
  readonly onEvent?: (event: RunEventInput) => void;
  readonly now?: () => Date;
  readonly warn?: (message: string) => void;
}

export interface RecordExecutionFailureOptions {
  readonly game: string;
  readonly plan: ChapterPlan;
  readonly prior: ChapterProgress | null;
  readonly progressPath: string;
  readonly signal: AbortSignal;
  readonly error: unknown;
  readonly now?: () => Date;
  readonly warn?: (message: string) => void;
}

function errorText(error: unknown): string {
  return error instanceof Error ? error.message || error.name : String(error);
}

function abortText(signal: AbortSignal, fallback: string): string {
  const reason: unknown = signal.reason;
  if (reason instanceof Error && reason.message !== "") return reason.message;
  return fallback;
}

/** Structured run log path: sim stays in `preflight-<game>.jsonl`, live in `run-<game>.jsonl`. */
export function chapterRunLogFile(
  game: string,
  execute: ActiveExecuteMode,
  env: NodeJS.ProcessEnv = process.env,
): string {
  return execute === "sim" ? preflightRunFile(game, env) : runFile(game, env);
}

/** Load the static game data and optional flag graph for one chapter run. */
export async function loadRuntimeData(
  game: string,
  env: NodeJS.ProcessEnv,
  signal: AbortSignal,
): Promise<{ readonly data: GameData; readonly graph: FlagGraph | null }> {
  const graphPromise = loadFlagGraph(game, env).catch((error: unknown) => {
    signal.throwIfAborted();
    if (isMissingFile(error)) return null;
    throw error;
  });
  const [data, graph] = await Promise.all([loadGameData(game, { env, signal }), graphPromise]);
  signal.throwIfAborted();
  return { data, graph };
}

/** Assemble live GameIO the same way `chapter-run.ts --live` does (`loadMachine` + `BridgeLink`). */
export async function openLiveRuntime(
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
export async function openSimRuntime(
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

/** Default sim/live runtime assembly for one game. */
export function defaultChapterRuntimeAssembly(
  game: string,
  env: NodeJS.ProcessEnv = process.env,
): ChapterRuntimeAssembly {
  return {
    sim: ({ plan, signal }) => openSimRuntime(game, plan.chapter, env, signal),
    live: ({ signal }) => openLiveRuntime(game, env, signal),
  };
}

/** Read the current approved plan from `chapter-plan-<game>.json` (or `planPath`). */
export async function loadCurrentChapterPlan(
  game: string,
  options: {
    readonly env?: NodeJS.ProcessEnv;
    readonly planPath?: string;
    readonly signal?: AbortSignal;
  } = {},
): Promise<ChapterPlan | null> {
  const path = options.planPath ?? chapterPlanPath(game, options.env ?? process.env);
  return await readChapterPlan(game, path, options.signal);
}

/**
 * Return `progress` only when it belongs to `plan`; progress from an earlier chapter or a
 * replaced plan is ignored so the caller starts `plan` from scratch.
 */
export function resumableProgressForPlan(
  plan: ChapterPlan,
  progress: ChapterProgress | null,
): ChapterProgress | null {
  if (progress === null) return null;
  return compareProgressToPlan(progress, plan).ok ? progress : null;
}

function wrapLogSink(
  logger: RunLogger,
  onEvent: ((event: RunEventInput) => void) | undefined,
): RunLogSink {
  if (onEvent === undefined) return logger;
  return {
    record: (event) => {
      logger.record(event);
      onEvent(event);
    },
  };
}

/**
 * Assemble the IO runtime, wire the structured run log, execute `plan` through `executeChapter`,
 * flush the log, and (in `sim` mode) refresh the chapter end-state snapshot on completion.
 */
export async function runChapterExecution(
  options: ChapterExecutionOptions,
): Promise<ChapterRunResult> {
  const env = options.env ?? process.env;
  const assembly = options.assembly ?? defaultChapterRuntimeAssembly(options.game, env);
  const progressPath = options.progressPath ?? chapterProgressPath(options.game, env);
  const now = options.now ?? (() => new Date());
  const warn = options.warn ?? (() => undefined);

  const runtime =
    options.runtime !== undefined
      ? await options.runtime({ plan: options.plan, signal: options.signal })
      : await (options.execute === "live" ? assembly.live : assembly.sim)({
          plan: options.plan,
          signal: options.signal,
        });
  options.signal.throwIfAborted();

  const logger = new RunLogger({
    game: options.game,
    file: options.logFile ?? chapterRunLogFile(options.game, options.execute, env),
    chapter: options.plan.chapter,
    now,
    warn,
  });
  let result: ChapterRunResult;
  try {
    const context = createRunnerContext({
      io: runtime.io,
      data: runtime.data,
      log: wrapLogSink(logger, options.onEvent),
      policy: {
        retries: options.plan.fallback.retries,
        skipOptional: options.plan.fallback.skipOptional,
        retryDelayMs: 500,
        healBelowPct: options.plan.fallback.healBelowPct,
      },
      chapter: options.plan.chapter,
      graph: runtime.graph,
    });
    result = await executeChapter(context, options.plan, options.progress, {
      signal: options.signal,
      progressPath,
      now,
      ...(options.beforeStation === undefined ? {} : { beforeStation: options.beforeStation }),
      ...(options.from === undefined || options.from === null ? {} : { from: options.from }),
    });
  } finally {
    await logger.flush();
  }

  // The pre-run already saved a snapshot when the plan passed, so offline planning can advance
  // with execute=none. A fake-game execution refreshes it with the state the whole chapter
  // really ended in; `live` has no serializable fake-game state.
  if (result.status === "done" && options.execute === "sim" && runtime.state !== undefined) {
    try {
      await saveChapterEndState({
        game: options.game,
        chapter: options.plan.chapter,
        state: runtime.state,
        env,
        signal: options.signal,
        now,
      });
    } catch (error) {
      warn(`第 ${options.plan.chapter} 章跑完，但终局快照没写成：${describeError(error)}`);
    }
  }
  return result;
}

/**
 * Persist an aborted/blocked progress record when runtime setup or `executeChapter` throws
 * unexpectedly before writing its own final state.
 */
export async function recordChapterExecutionFailure(
  options: RecordExecutionFailureOptions,
): Promise<ChapterRunResult> {
  const now = options.now ?? (() => new Date());
  const warn = options.warn ?? (() => undefined);
  const stamp = now().toISOString();
  let persisted = options.prior;
  try {
    persisted = await readChapterProgress(options.game, options.progressPath);
  } catch (readError) {
    warn(`读章进度失败，按内存状态记录中止/阻塞：${describeError(readError)}`);
  }
  const base = persisted ?? newChapterProgress(options.plan, { game: options.game, now: stamp });
  const detail = options.signal.aborted
    ? `执行被打断：${abortText(options.signal, errorText(options.error))}`
    : `执行器出错：${errorText(options.error)}`;
  const next = options.signal.aborted
    ? abortChapter(base, detail, stamp)
    : blockChapter(base, detail, stamp);
  try {
    // The run signal is already aborted here; a final local write without it is the only way
    // to leave the on-disk state truthful. The write stays atomic in the plan store.
    await saveChapterProgress(options.game, next, options.progressPath);
  } catch (writeError) {
    warn(`章进度没写成：${describeError(writeError)}`);
  }
  const blocked = options.signal.aborted
    ? null
    : { segment: base.segment, station: null, reason: detail };
  return {
    status: options.signal.aborted ? "aborted" : "blocked",
    progress: next,
    blocked,
    detail,
    resumed: options.prior !== null,
  };
}
