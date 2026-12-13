/**
 * Run or resume one v2 chapter offline or on the real machine (task 47 / M6):
 *
 *   node src/host/cli/chapter-run.ts <ffN> --sim --plan <v2.json>
 *   node src/host/cli/chapter-run.ts <ffN> --sim --plan <v2.json> --resume
 *   node src/host/cli/chapter-run.ts <ffN> --sim --plan <v2.json> --from 2:3 --abandon
 *
 * `--sim` uses io/sim and stops at the first op the fake game does not model. `--live` builds the
 * bridge and SSH IO; it is deliberately not exercised by unit tests. The command never calls a
 * model: it prints the structured run log summary and the chapter report.
 */

import { readFile } from "node:fs/promises";
import { byKey, isMissingFile } from "../../shared/index.ts";
import { loadFlagGraph, loadGameData } from "../../data/index.ts";
import type { Cell, GameData, FlagGraph } from "../../data/index.ts";
import { createLiveGameIO } from "../../io/live/live-io.ts";
import { BridgeLink } from "../../io/live/bridge.ts";
import { loadMachine } from "../../io/live/machine.ts";
import type { GameIO } from "../../io/index.ts";
import { openSimGame } from "../sim-io.ts";
import {
  buildChapterRunReport,
  chapterProgressPath,
  createRunnerContext,
  executeChapter,
  formatChapterRunReport,
  isChapterPlan,
  parseResumePosition,
  readChapterProgress,
  readRunEvents,
  RunLogger,
  runFile,
  validateChapterPlan,
  type ResumePosition,
} from "../../runner/index.ts";
import type { ChapterPlan, ChapterProgress } from "../../runner/index.ts";

interface Arguments {
  readonly game: string;
  readonly sim: boolean;
  readonly live: boolean;
  readonly plan: string;
  readonly resume: boolean;
  readonly abandon: boolean;
  readonly from: ResumePosition | null;
  readonly deps: string | null;
  readonly start: { readonly mapId: number; readonly cell: Cell } | null;
  readonly encounters: number | null;
  readonly progressPath: string | null;
}

function valueAfter(argv: readonly string[], index: number, name: string): string {
  const value = argv[index + 1];
  if (value === undefined || value.startsWith("--")) throw new Error(`${name} 必须跟一个值`);
  return value;
}

function parseStart(text: string): {
  readonly mapId: number;
  readonly cell: Cell;
} {
  const match = /^(\d+)\s*:\s*(\d+)\s*,\s*(\d+)$/u.exec(text.trim());
  if (match === null) throw new Error(`--start 要写「地图:x,y」，收到「${text}」`);
  const mapId = Number(match[1]);
  const cell: Cell = [Number(match[2]), Number(match[3])];
  if (!Number.isSafeInteger(mapId) || mapId <= 0) {
    throw new Error(`--start 的地图号要从 1 开始，收到「${text}」`);
  }
  return { mapId, cell };
}

export function parseChapterArguments(argv: readonly string[]): Arguments {
  const game = argv[0];
  if (game === undefined || game.startsWith("--")) {
    throw new Error(
      "用法：node src/host/cli/chapter-run.ts <ffN> (--sim|--live) --plan <v2.json> " +
        "[--resume] [--from 段:站] [--abandon] [--start 地图:x,y] [--deps <目录>]",
    );
  }
  byKey(game);
  let sim = false;
  let live = false;
  let plan: string | null = null;
  let resume = false;
  let abandon = false;
  let from: ResumePosition | null = null;
  let deps: string | null = null;
  let start: Arguments["start"] = null;
  let encounters: number | null = null;
  let progressPath: string | null = null;
  for (let index = 1; index < argv.length; index += 1) {
    const argument = argv[index];
    if (argument === "--sim") sim = true;
    else if (argument === "--live") live = true;
    else if (argument === "--resume") resume = true;
    else if (argument === "--abandon") abandon = true;
    else if (argument === "--plan") {
      plan = valueAfter(argv, index, "--plan");
      index += 1;
    } else if (argument === "--from") {
      from = parseResumePosition(valueAfter(argv, index, "--from"));
      index += 1;
    } else if (argument === "--deps") {
      deps = valueAfter(argv, index, "--deps");
      index += 1;
    } else if (argument === "--start") {
      start = parseStart(valueAfter(argv, index, "--start"));
      index += 1;
    } else if (argument === "--encounters") {
      const raw = valueAfter(argv, index, "--encounters");
      const parsed = Number(raw);
      if (!Number.isInteger(parsed) || parsed < 0) {
        throw new Error(`--encounters 要写 0 以上的整数，收到「${raw}」`);
      }
      encounters = parsed;
      index += 1;
    } else if (argument === "--progress") {
      progressPath = valueAfter(argv, index, "--progress");
      index += 1;
    } else {
      throw new Error(`不认识的参数「${argument}」`);
    }
  }
  if (sim === live) throw new Error("--sim 和 --live 必须且只能写一个");
  if (plan === null) throw new Error("--plan 必须写一份 v2 章计划");
  return {
    game,
    sim,
    live,
    plan,
    resume,
    abandon,
    from,
    deps,
    start,
    encounters,
    progressPath,
  };
}

async function readPlan(path: string, signal: AbortSignal): Promise<ChapterPlan> {
  const body = await readFile(path, { encoding: "utf8", signal });
  let parsed: unknown;
  try {
    parsed = JSON.parse(body) as unknown;
  } catch (error) {
    throw new Error(
      `读不懂章计划 ${path}：${error instanceof Error ? error.message : String(error)}`,
      {
        cause: error,
      },
    );
  }
  if (!isChapterPlan(parsed)) {
    const validation = validateChapterPlan(parsed);
    throw new Error(
      `章计划 ${path} 不是 v2 章计划：${validation.problems.slice(0, 5).join("；") || "字段不对"}`,
    );
  }
  return parsed;
}

/**
 * The fake game starts from `<deps>/sim/<game>-start.json`, including the opening vehicle, party
 * and flags. Starting at the first plan station instead hid the whole opening route: on map 189
 * the only way out needs the chocobo, so a fabricated start could never reach station 2.
 * `--start map:x,y` keeps that state (party, bag, money) but teleports it to the given cell;
 * a riding vehicle comes along, so a later segment can still use exits that require it. The
 * assembly lives in `host/sim-io.ts` because the submit gate's pre-run uses the same one.
 */
async function simIO(
  args: Arguments,
  signal: AbortSignal,
  data: GameData,
  graph: FlagGraph | null,
): Promise<GameIO> {
  if (graph === null) {
    console.warn("离线假游戏读不到脚本图，剧情/首领站会在没有脚本事件时停下");
  }
  const opened = await openSimGame({
    game: args.game,
    data,
    graph,
    signal,
    start: args.start,
    ...(args.encounters === null ? {} : { encounters: args.encounters }),
  });
  return opened.io;
}

async function loadGraph(game: string, signal: AbortSignal): Promise<FlagGraph | null> {
  try {
    return await loadFlagGraph(game);
  } catch (error) {
    signal.throwIfAborted();
    if (isMissingFile(error)) return null;
    throw error;
  }
}

async function liveIO(
  game: string,
  signal: AbortSignal,
): Promise<{ readonly io: GameIO; readonly link: BridgeLink | undefined }> {
  const machine = await loadMachine(undefined, signal);
  const link = await BridgeLink.load({ signal });
  return { io: createLiveGameIO(machine, link, signal, { game }), link };
}

async function main(): Promise<void> {
  const args = parseChapterArguments(process.argv.slice(2));
  if (args.deps !== null) process.env.FFPR_DEPS = args.deps;
  const controller = new AbortController();
  const onSignal = (): void => {
    controller.abort();
  };
  process.once("SIGINT", onSignal);
  process.once("SIGTERM", onSignal);
  // 12-13 live: the run logged run.end but the process stayed alive for 25 minutes, because the
  // bridge's kept-open WebSockets were never closed.
  let link: BridgeLink | null = null;
  try {
    const signal = controller.signal;
    const plan = await readPlan(args.plan, signal);
    const data = await loadGameData(args.game, { signal });
    const graph = await loadGraph(args.game, signal);
    let io: GameIO;
    if (args.sim) {
      io = await simIO(args, signal, data, graph);
    } else {
      const live = await liveIO(args.game, signal);
      link = live.link ?? null;
      io = live.io;
    }
    let progress: ChapterProgress | null = null;
    if (args.resume || args.from !== null || args.abandon) {
      try {
        progress = await readChapterProgress(
          args.game,
          args.progressPath ?? chapterProgressPath(args.game),
          signal,
        );
      } catch (error) {
        if (!args.abandon) throw error;
        console.warn(
          `放弃旧进度时读到坏文件，按没有进度继续：${
            error instanceof Error ? error.message : String(error)
          }`,
        );
      }
    }
    if (args.resume && progress === null) {
      throw new Error(
        `没有可续跑的章进度 ${chapterProgressPath(args.game)}；先完整跑一次或去掉 --resume`,
      );
    }
    const logger = new RunLogger({
      game: args.game,
      chapter: plan.chapter,
      warn: (message) => {
        console.warn(message);
      },
    });
    const context = createRunnerContext({
      io,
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
    const result = await executeChapter(context, plan, progress, {
      signal,
      ...(args.from === null ? {} : { from: args.from }),
      abandon: args.abandon,
      ...(args.progressPath === null ? {} : { progressPath: args.progressPath }),
      say: (line) => {
        console.log(line);
      },
    });
    await logger.flush();
    const events = await readRunEvents(runFile(args.game));
    const current = events.filter((event) => event.run === logger.run);
    const saved = await readChapterProgress(
      args.game,
      args.progressPath ?? chapterProgressPath(args.game),
      signal,
    );
    const report = buildChapterRunReport({
      game: args.game,
      run: logger.run,
      events: current,
      plan,
      progress: saved,
    });
    console.log(result.detail);
    console.log(formatChapterRunReport(report));
    if (result.status !== "done") process.exitCode = 1;
  } finally {
    link?.close();
    process.off("SIGINT", onSignal);
    process.off("SIGTERM", onSignal);
  }
}

await main().catch((error: unknown) => {
  console.error(error instanceof Error ? error.message : String(error));
  process.exitCode = 1;
});
