/**
 * Record every `GameIO` call made by one complete fake-game chapter (`docs/rust-plan.md` §3):
 *
 *   node src/host/cli/parity/sim-record.ts <ffN> <名字> --plan <v2.json>
 *   node src/host/cli/parity/sim-record.ts <ffN> <名字> --plan <v2.json> --snapshot <终局.json>
 *
 * The recording, its isolated run log and progress are written below `.deps/parity/sim/`. Chapter
 * 1 starts from the usual new-game file; later chapters need an explicit previous-chapter snapshot.
 */

import { mkdir, readFile, writeFile } from "node:fs/promises";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { loadRuntimeData } from "../../chapter-exec.ts";
import { openSimGame } from "../../sim-io.ts";
import { startFilePath } from "../../../io/sim/index.ts";
import {
  createRunnerContext,
  executeChapter,
  isChapterPlan,
  RunLogger,
  validateChapterPlan,
  type ChapterPlan,
  type ChapterRunResult,
} from "../../../runner/index.ts";
import { byKey, depsDir, describeError } from "../../../shared/index.ts";
import {
  DEFAULT_SIM_MILLISECONDS_PER_CELL,
  DEFAULT_SIM_SEED,
  loadChapterSnapshot,
  pathRelativeToDeps,
  recordGameIO,
  SIM_RECORDING_VERSION,
  type SimRecording,
} from "./sim-recording.ts";

interface Arguments {
  readonly game: string;
  readonly name: string;
  readonly plan: string;
  readonly snapshot: string | null;
  readonly encounters: number | null;
  readonly segments: number | null;
  readonly deps: string | null;
}

export interface RecordSimChapterOptions {
  readonly game: string;
  readonly name: string;
  readonly planPath: string;
  readonly snapshotPath?: string;
  readonly encounters?: number | null;
  /** Stop cleanly before the segment at this zero-based index. */
  readonly stopBeforeSegment?: number;
  readonly env?: NodeJS.ProcessEnv;
  readonly signal?: AbortSignal;
}

export interface RecordSimChapterResult {
  readonly path: string;
  readonly recording: SimRecording;
  readonly result: ChapterRunResult;
  readonly stoppedEarly: boolean;
}

const USAGE =
  "用法：node src/host/cli/parity/sim-record.ts <ffN> <名字> --plan <v2.json> " +
  "[--snapshot <上一章终局.json>] [--encounters <步数>] [--segments <段数>] [--deps <目录>]";

function valueAfter(argv: readonly string[], index: number, flag: string): string {
  const value = argv[index + 1];
  if (value === undefined || value.startsWith("--")) throw new Error(`${flag} 必须跟一个值`);
  return value;
}

function parseName(value: string | undefined): string {
  if (value === undefined || !/^[A-Za-z0-9][A-Za-z0-9._-]*$/u.test(value)) {
    throw new Error("录像名字只能用字母、数字、点、下划线和连字符，且不能带目录");
  }
  return value;
}

export function parseSimRecordArguments(argv: readonly string[]): Arguments {
  const game = byKey(argv[0] ?? "").key;
  const name = parseName(argv[1]);
  let plan: string | null = null;
  let snapshot: string | null = null;
  let encounters: number | null = null;
  let segments: number | null = null;
  let deps: string | null = null;
  for (let index = 2; index < argv.length; index += 1) {
    const argument = argv[index];
    if (argument === "--plan") {
      plan = valueAfter(argv, index, "--plan");
      index += 1;
    } else if (argument === "--snapshot") {
      snapshot = valueAfter(argv, index, "--snapshot");
      index += 1;
    } else if (argument === "--encounters") {
      const raw = valueAfter(argv, index, "--encounters");
      encounters = Number(raw);
      if (!Number.isInteger(encounters) || encounters < 0) {
        throw new Error(`--encounters 要写 0 以上的整数，收到「${raw}」`);
      }
      index += 1;
    } else if (argument === "--segments") {
      const raw = valueAfter(argv, index, "--segments");
      segments = Number(raw);
      if (!Number.isInteger(segments) || segments <= 0) {
        throw new Error(`--segments 要写 1 以上的整数，收到「${raw}」`);
      }
      index += 1;
    } else if (argument === "--deps") {
      deps = valueAfter(argv, index, "--deps");
      index += 1;
    } else {
      throw new Error(`不认识的参数「${String(argument)}」；${USAGE}`);
    }
  }
  if (plan === null) throw new Error(`--plan 必须写一份 v2 章计划；${USAGE}`);
  return { game, name, plan, snapshot, encounters, segments, deps };
}

async function readPlan(path: string, signal: AbortSignal): Promise<ChapterPlan> {
  let parsed: unknown;
  try {
    const body = await readFile(path, { encoding: "utf8", signal });
    parsed = JSON.parse(body) as unknown;
  } catch (error) {
    throw new Error(`读不了章计划 ${path}：${describeError(error)}`, { cause: error });
  }
  if (!isChapterPlan(parsed)) {
    const validation = validateChapterPlan(parsed);
    throw new Error(
      `章计划 ${path} 不是 v2 章计划：${validation.problems.slice(0, 5).join("；") || "字段不对"}`,
    );
  }
  return parsed;
}

export async function recordSimChapter(
  options: RecordSimChapterOptions,
): Promise<RecordSimChapterResult> {
  const stopController = new AbortController();
  const signal =
    options.signal === undefined
      ? stopController.signal
      : AbortSignal.any([options.signal, stopController.signal]);
  const env = options.env ?? process.env;
  const deps = depsDir(env);
  const outputDirectory = join(deps, "parity", "sim");
  const plan = await readPlan(options.planPath, signal);
  if (plan.chapter > 1 && options.snapshotPath === undefined) {
    throw new Error(`第 ${plan.chapter} 章录像必须用 --snapshot 指定上一章终局快照`);
  }
  if (
    options.stopBeforeSegment !== undefined &&
    options.stopBeforeSegment >= plan.segments.length
  ) {
    throw new Error(
      `部分录像的段数要少于计划的 ${plan.segments.length} 段，` +
        `收到 ${options.stopBeforeSegment}`,
    );
  }
  const { data, graph } = await loadRuntimeData(options.game, env, signal);
  const snapshot =
    options.snapshotPath === undefined
      ? null
      : await loadChapterSnapshot(options.snapshotPath, options.game, signal);
  if (snapshot !== null && snapshot.chapter !== plan.chapter - 1) {
    throw new Error(
      `第 ${plan.chapter} 章要从第 ${plan.chapter - 1} 章终局开始，` +
        `实际快照属于第 ${snapshot.chapter} 章`,
    );
  }
  const start =
    snapshot === null
      ? { kind: "new-game" as const, path: startFilePath(options.game, env) }
      : { kind: "snapshot" as const, path: options.snapshotPath ?? "" };
  const opened = await openSimGame({
    game: options.game,
    data,
    graph,
    ...(snapshot === null ? {} : { state: snapshot.state }),
    signal,
    millisecondsPerCell: DEFAULT_SIM_MILLISECONDS_PER_CELL,
    encounters: options.encounters ?? null,
    env,
  });
  const recorded = recordGameIO(opened.io);
  const logger = new RunLogger({
    game: options.game,
    file: join(outputDirectory, `${options.name}.run.jsonl`),
    chapter: plan.chapter,
    warn: (message) => {
      console.warn(message);
    },
  });
  const context = createRunnerContext({
    io: recorded.io,
    data,
    log: logger,
    policy: {
      retries: plan.fallback.retries,
      skipOptional: plan.fallback.skipOptional,
      retryDelayMs: 500,
      healBelowPct: plan.fallback.healBelowPct,
    },
    chapter: plan.chapter,
    graph,
  });
  let result: ChapterRunResult;
  const runState = { stoppedEarly: false };
  try {
    result = await executeChapter(context, plan, null, {
      signal,
      progressPath: join(outputDirectory, `${options.name}.progress.json`),
      ...(options.stopBeforeSegment === undefined
        ? {}
        : {
            beforeStation: (at) => {
              if (at.segment === options.stopBeforeSegment) {
                runState.stoppedEarly = true;
                stopController.abort();
              }
              return Promise.resolve();
            },
          }),
    });
  } finally {
    await logger.flush();
  }
  const recording: SimRecording = {
    version: SIM_RECORDING_VERSION,
    opening: {
      game: options.game,
      start: { kind: start.kind, path: pathRelativeToDeps(start.path, deps) },
      millisecondsPerCell: DEFAULT_SIM_MILLISECONDS_PER_CELL,
      encounters: options.encounters ?? null,
      seed: DEFAULT_SIM_SEED,
      withFlagGraph: graph !== null,
    },
    calls: recorded.calls,
  };
  const path = join(outputDirectory, `${options.name}.json`);
  await mkdir(outputDirectory, { recursive: true });
  await writeFile(path, `${JSON.stringify(recording, null, 2)}\n`, {
    encoding: "utf8",
    // The requested partial stop aborts the run signal; the completed recording still needs saving.
    ...(runState.stoppedEarly ? {} : { signal }),
  });
  return { path, recording, result, stoppedEarly: runState.stoppedEarly };
}

async function main(): Promise<void> {
  const args = parseSimRecordArguments(process.argv.slice(2));
  const env = args.deps === null ? process.env : { ...process.env, FFPR_DEPS: resolve(args.deps) };
  const controller = new AbortController();
  const onSignal = (): void => {
    controller.abort();
  };
  process.once("SIGINT", onSignal);
  process.once("SIGTERM", onSignal);
  try {
    const recorded = await recordSimChapter({
      game: args.game,
      name: args.name,
      planPath: args.plan,
      ...(args.snapshot === null ? {} : { snapshotPath: args.snapshot }),
      encounters: args.encounters,
      ...(args.segments === null ? {} : { stopBeforeSegment: args.segments }),
      env,
      signal: controller.signal,
    });
    console.log(recorded.result.detail);
    console.log(`录像 ${recorded.path}：${recorded.recording.calls.length} 次 GameIO 调用`);
    if (recorded.result.status !== "done" && !recorded.stoppedEarly) process.exitCode = 1;
  } finally {
    process.off("SIGINT", onSignal);
    process.off("SIGTERM", onSignal);
  }
}

const isEntryPoint =
  process.argv[1] !== undefined && resolve(process.argv[1]) === fileURLToPath(import.meta.url);

if (isEntryPoint) {
  await main().catch((error: unknown) => {
    console.error(error instanceof Error ? error.message : String(error));
    process.exitCode = 1;
  });
}
