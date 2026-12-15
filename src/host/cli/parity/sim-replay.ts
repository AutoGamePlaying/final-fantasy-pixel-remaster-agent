/**
 * Replay a recorded fake-game `GameIO` sequence on a fresh TS fake game (`docs/rust-plan.md` §3).
 * `now` observations stay in the recording but are not replayed. Every replayed reply is checked
 * against its recording before the next state-changing call, and returned as canonical-dump data.
 */

import { join } from "node:path";
import { isDeepStrictEqual } from "node:util";
import type { GameIO, Reply } from "../../../io/index.ts";
import { depsDir } from "../../../shared/index.ts";
import { loadRuntimeData } from "../../chapter-exec.ts";
import { openSimGame } from "../../sim-io.ts";
import {
  DEFAULT_SIM_SEED,
  loadChapterSnapshot,
  readSimRecording,
  type SimCall,
  type SimRecordedCall,
  type SimRecording,
  type SimReplayCall,
  type SimReplayStep,
} from "./sim-recording.ts";

export interface ReplaySimRecordingOptions {
  readonly env?: NodeJS.ProcessEnv;
  readonly signal?: AbortSignal;
}

function shortJson(value: unknown): string {
  const body = JSON.stringify(value);
  return body.length <= 500 ? body : `${body.slice(0, 500)}…`;
}

async function replayCall(io: GameIO, call: SimReplayCall): Promise<Reply | null> {
  switch (call.method) {
    case "send":
      return await io.send(call.op, call.fields, call.waitMs);
    case "query":
      return await io.query(call.query, call.fields);
    case "sleep":
      await io.sleep(call.ms);
      return null;
  }
}

/** Replay calls on an already opened IO; this small seam also tests the recorder with fixtures. */
export async function replayGameIO(
  io: GameIO,
  calls: readonly SimRecordedCall[],
): Promise<SimReplayStep[]> {
  const output: SimReplayStep[] = [];
  for (const [index, recorded] of calls.entries()) {
    const call: SimCall = recorded.call;
    if (call.method === "now") continue;
    const reply = await replayCall(io, call);
    if (!isDeepStrictEqual(reply, recorded.reply)) {
      throw new Error(
        `假游戏重放第 ${index + 1} 步（${call.method}）回复不一致：` +
          `录像 ${shortJson(recorded.reply)}，重放 ${shortJson(reply)}`,
      );
    }
    output.push({ step: index + 1, call, reply });
  }
  return output;
}

async function openReplayGame(
  recording: SimRecording,
  env: NodeJS.ProcessEnv,
  signal: AbortSignal,
): Promise<GameIO> {
  const { opening } = recording;
  if (opening.seed !== DEFAULT_SIM_SEED) {
    throw new Error(
      `当前 openSimGame 只支持默认种子 ${DEFAULT_SIM_SEED}，录像种子是 ${opening.seed}`,
    );
  }
  const { data, graph: loadedGraph } = await loadRuntimeData(opening.game, env, signal);
  if (opening.withFlagGraph && loadedGraph === null) {
    throw new Error("录像带旗标图，但当前假游戏读不到旗标图，无法重放");
  }
  const graph = opening.withFlagGraph ? loadedGraph : null;
  const deps = depsDir(env);
  const snapshot =
    opening.start.kind === "snapshot"
      ? await loadChapterSnapshot(join(deps, opening.start.path), opening.game, signal)
      : null;
  const opened = await openSimGame({
    game: opening.game,
    data,
    graph,
    ...(snapshot === null ? {} : { state: snapshot.state }),
    signal,
    millisecondsPerCell: opening.millisecondsPerCell,
    encounters: opening.encounters,
    env,
  });
  return opened.io;
}

export async function replaySimRecording(
  path: string,
  options: ReplaySimRecordingOptions = {},
): Promise<SimReplayStep[]> {
  const controller = new AbortController();
  const signal = options.signal ?? controller.signal;
  const recording = await readSimRecording(path, signal);
  const io = await openReplayGame(recording, options.env ?? process.env, signal);
  return await replayGameIO(io, recording.calls);
}
