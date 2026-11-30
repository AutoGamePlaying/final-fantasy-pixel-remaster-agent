/**
 * One-screen chapter run summary (task 158, 11-12; moved to `host/cli` as task 22):
 *
 *   node src/host/cli/chapter-report.ts [--run <id>|--last] [--chapter N] [--game ff5] [--json]
 *
 * Reads `runDir()/run-<game>.jsonl` (written by the executors), the v2 chapter plan and the
 * chapter progress, and prints every station's result/time/attempts/reason, chests and hidden
 * items, fallbacks by kind, the blocked spot, battles, levels, heals and the §7 metrics.
 * `--json` prints the same data as JSON. `--deps <dir>` is for tests and alternate checkouts.
 */

import {
  buildChapterRunReport,
  ChapterPlanStore,
  chapterPlanPath,
  chapterProgressPath,
  formatChapterRunReport,
  readChapterProgress,
  readRunEvents,
  runFile,
} from "../../runner/index.ts";

function arg(args: readonly string[], name: string): string | null {
  const index = args.indexOf(name);
  return index < 0 ? null : (args[index + 1] ?? null);
}

function numberArg(args: readonly string[], name: string): number | null {
  const value = arg(args, name);
  if (value === null) return null;
  const parsed = Number(value);
  if (!Number.isInteger(parsed) || parsed <= 0) {
    throw new Error(`${name} 要写正整数，收到「${value}」`);
  }
  return parsed;
}

async function main(): Promise<void> {
  const args = process.argv.slice(2);
  if (args.includes("--help") || args.includes("-h")) {
    console.log(
      "node src/host/cli/chapter-report.ts [--run <id>|--last] [--chapter N] [--game ff5] [--json]",
    );
    return;
  }
  const game = (arg(args, "--game") ?? "ff5").toLowerCase();
  if (!/^ff[1-6]$/u.test(game)) throw new Error(`--game 要写 ff1–ff6，收到「${game}」`);
  const depsArg = arg(args, "--deps");
  const env = depsArg === null ? process.env : { ...process.env, FFPR_DEPS: depsArg };
  const requestedRun = arg(args, "--run");
  const last = args.includes("--last");
  const chapterFilter = numberArg(args, "--chapter");
  if (requestedRun !== null && last) throw new Error("--run 和 --last 只能写一个");
  const json = args.includes("--json");

  const file = runFile(game, env);
  const all = await readRunEvents(file);
  if (all.length === 0) {
    throw new Error(`没有执行日志 ${file}（先执行一章，再来看汇总）`);
  }
  const candidates =
    chapterFilter === null ? all : all.filter((event) => event.chapter === chapterFilter);
  if (candidates.length === 0) {
    throw new Error(`执行日志里没有第 ${chapterFilter ?? "?"} 章的记录`);
  }

  const run = requestedRun ?? candidates[candidates.length - 1]?.run ?? null;
  if (run === null) throw new Error("执行日志里没有可用的 run id");
  let events = candidates.filter((event) => event.run === run);
  if (events.length === 0) {
    const recent = [...new Set(all.map((event) => event.run))].slice(-5).join("、");
    throw new Error(`找不到 run「${run}」；最近的 run:${recent}`);
  }
  const chapter = chapterFilter ?? events.find((event) => event.chapter !== null)?.chapter ?? null;
  if (chapter !== null) events = events.filter((event) => event.chapter === chapter);
  // §7 metrics are per chapter, so they see every run of it, not only the selected one.
  const chapterEvents =
    chapter === null ? events : all.filter((event) => event.chapter === chapter);

  const planStore = await ChapterPlanStore.load(game, chapterPlanPath(game, env));
  const plan =
    chapter === null
      ? null
      : planStore.current?.chapter === chapter
        ? planStore.current
        : (planStore.historyFor(chapter).at(-1) ?? null);
  let progress = await readChapterProgress(game, chapterProgressPath(game, env));
  if (progress !== null && (chapter === null || progress.chapter !== chapter)) progress = null;

  const report = buildChapterRunReport({
    game,
    run,
    events,
    plan,
    progress,
    chapter,
    chapterEvents,
  });
  console.log(json ? JSON.stringify(report, null, 2) : formatChapterRunReport(report));
}

try {
  await main();
} catch (error) {
  console.error(error instanceof Error ? error.message : String(error));
  process.exitCode = 1;
}
