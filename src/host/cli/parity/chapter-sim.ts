/**
 * Parity dump for the `chapter-sim` layer (`docs/rust-plan.md` §3, R4): execute one whole
 * chapter on the fake game through `runChapterExecution` (execute=sim) and output the run log
 * events, the final progress file, and the final fake-game state snapshot.
 *
 * Normalization:
 * - Log events omit `at`, `run` and `ms` (wall-clock timestamp, per-process run id, elapsed
 *   time). No other time-varying field appears in the run log.
 * - The runner's clock is pinned to `PARITY_FIXED_NOW_ISO`, so progress `startedAt` /
 *   `updatedAt` / `finishedAt` are deterministic and included as stored on disk.
 * - Run-directory writes go to a temporary isolated deps tree; the caller's `.deps/` is only
 *   read (data, start state and previous-chapter end snapshots).
 */

import {
  chapterRunLogFile,
  openSimRuntime,
  runChapterExecution,
  type ChapterRuntimeFactory,
} from "../../chapter-exec.ts";
import { GameState, type GameStateSnapshot } from "../../../io/sim/index.ts";
import {
  chapterProgressPath,
  readChapterProgress,
  readRunEvents,
  type ChapterProgress,
  type ChapterRunResult,
  type ResumePosition,
  type RunEvent,
} from "../../../runner/index.ts";
import { isolateRunDir, parityFixedNow, readParityChapterPlan } from "./support.ts";

export type ParityRunEvent = Omit<RunEvent, "at" | "run" | "ms">;

export interface ChapterSimLayer {
  readonly events: readonly ParityRunEvent[];
  readonly progress: ChapterProgress;
  readonly state: GameStateSnapshot;
}

function stripRunEvent(event: RunEvent): ParityRunEvent {
  const copy: Record<string, unknown> = {};
  for (const [key, value] of Object.entries(event)) {
    if (key === "at" || key === "run" || key === "ms") continue;
    copy[key] = value;
  }
  return copy as unknown as ParityRunEvent;
}

export async function runChapterSimLayer(
  game: string,
  planFile: string,
  from?: ResumePosition,
  env: NodeJS.ProcessEnv = process.env,
): Promise<ChapterSimLayer> {
  const plan = await readParityChapterPlan(planFile);
  const isolated = await isolateRunDir(env);
  try {
    let finalState: GameState | undefined;
    const runtime: ChapterRuntimeFactory = async ({ plan: runtimePlan, signal }) => {
      const assembled = await openSimRuntime(game, runtimePlan.chapter, isolated.env, signal);
      if (!(assembled.state instanceof GameState)) {
        throw new Error(`第 ${runtimePlan.chapter} 章的假游戏起始状态不是 GameState`);
      }
      finalState = assembled.state;
      return assembled;
    };
    const progressPath = chapterProgressPath(game, isolated.env);
    const logFile = chapterRunLogFile(game, "sim", isolated.env);
    const controller = new AbortController();
    const result: ChapterRunResult = await runChapterExecution({
      game,
      execute: "sim",
      plan,
      progress: null,
      signal: controller.signal,
      env: isolated.env,
      progressPath,
      logFile,
      runtime,
      now: parityFixedNow,
      ...(from === undefined ? {} : { from }),
    });
    const events = (await readRunEvents(logFile)).map(stripRunEvent);
    const progress = await readChapterProgress(game, progressPath);
    if (progress === null) throw new Error(`章执行结束却没写出进度文件：${progressPath}`);
    if (finalState === undefined) throw new Error("章执行没有装配假游戏状态");
    if (result.progress.status !== progress.status) {
      throw new Error(
        `章进度文件状态「${progress.status}」和返回结果「${result.progress.status}」不一致`,
      );
    }
    return { events, progress, state: finalState.snapshot() };
  } finally {
    await isolated.cleanup();
  }
}
