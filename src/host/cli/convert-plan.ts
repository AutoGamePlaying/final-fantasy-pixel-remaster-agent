/**
 * Convert an old v1 chapter plan into chapter plan v2 (docs/migration-plan.md §2 principle 4 and
 * §4 chapter plan):
 *
 *   node src/host/cli/convert-plan.ts <v1.json> [--chapter N | --current] --out <dir>
 *
 * The old file is read-only. `--out` receives `plan.json`, `issues.json` and `stats.json`; the
 * screen shows per-segment station counts and the issue classification. Offline only.
 */

import { mkdir, readFile, writeFile } from "node:fs/promises";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { isRecord, text } from "../../shared/index.ts";
import { loadGameData } from "../../data/index.ts";
import {
  CONVERSION_ISSUE_KINDS,
  CONVERSION_ISSUE_LABELS,
  convertV1Plan,
  type ConversionIssueKind,
} from "../../runner/index.ts";

export interface ConvertPlanArguments {
  readonly input: string;
  readonly chapter: number | null;
  readonly current: boolean;
  readonly output: string;
}

function valueAfter(argv: readonly string[], index: number, name: string): string {
  const value = argv[index + 1];
  if (value === undefined || value.startsWith("--")) throw new Error(`${name} 必须跟一个值`);
  return value;
}

export function parseConvertArguments(argv: readonly string[]): ConvertPlanArguments {
  const input = argv[0];
  if (input === undefined || input.startsWith("--")) {
    throw new Error(
      "用法：node src/host/cli/convert-plan.ts <v1.json> [--chapter N | --current] --out <目录>",
    );
  }
  let chapter: number | null = null;
  let current = false;
  let output: string | null = null;
  for (let index = 1; index < argv.length; index += 1) {
    const argument = argv[index];
    if (argument === "--chapter") {
      const raw = valueAfter(argv, index, "--chapter");
      const parsed = Number(raw);
      if (!Number.isInteger(parsed) || parsed <= 0) {
        throw new Error(`--chapter 要写正整数，收到「${raw}」`);
      }
      chapter = parsed;
      index += 1;
    } else if (argument === "--current") {
      current = true;
    } else if (argument === "--out") {
      output = valueAfter(argv, index, "--out");
      index += 1;
    } else {
      throw new Error(`不认识的参数 ${argument ?? ""}`);
    }
  }
  if ((chapter === null) === !current) {
    throw new Error("--chapter 和 --current 必须且只能写一个");
  }
  if (output === null) throw new Error("--out 是必填参数");
  return { input, chapter, current, output };
}

function chapterOf(value: unknown): number | null {
  if (!isRecord(value)) return null;
  return typeof value.chapter === "number" && Number.isInteger(value.chapter)
    ? value.chapter
    : null;
}

/**
 * Select the requested plan from the old store (`{game, current, history}`) or from a bare v1
 * chapter plan. `--chapter N` takes the first history revision, matching history["N"][0].
 */
export function selectV1Plan(value: unknown, chapter: number | null, current: boolean): unknown {
  if (!isRecord(value)) throw new Error("旧计划文件不是 JSON 对象。");
  if (isRecord(value.current) || isRecord(value.history)) {
    if (current) {
      if (!isRecord(value.current)) throw new Error("旧计划文件没有 current。");
      return value.current;
    }
    const wanted = chapter ?? 0;
    const history = isRecord(value.history) ? value.history[String(wanted)] : undefined;
    if (Array.isArray(history) && history.length > 0) return history[0];
    if (isRecord(value.current) && chapterOf(value.current) === wanted) return value.current;
    throw new Error(`旧计划文件里没有第 ${wanted} 章。`);
  }
  if (value.version !== 1)
    throw new Error("旧计划文件既不是章计划仓库，也不是 version 1 的章计划。");
  if (chapter !== null && chapterOf(value) !== chapter) {
    throw new Error(`旧计划文件里写的是第 ${String(chapterOf(value))} 章，不是第 ${chapter} 章。`);
  }
  return value;
}

function gameOf(value: unknown): string {
  const game = isRecord(value) ? text(value.game)?.toLowerCase() : undefined;
  return game !== undefined && /^ff[1-6]$/u.test(game) ? game : "ff5";
}

function issueKindLabel(kind: ConversionIssueKind): string {
  return CONVERSION_ISSUE_LABELS[kind];
}

async function main(): Promise<void> {
  const args = process.argv.slice(2);
  if (args.includes("--help") || args.includes("-h")) {
    console.log(
      "node src/host/cli/convert-plan.ts <v1.json> [--chapter N | --current] --out <目录>",
    );
    return;
  }
  const parsed = parseConvertArguments(args);
  let root: unknown;
  try {
    root = JSON.parse(await readFile(parsed.input, "utf8")) as unknown;
  } catch (error) {
    throw new Error(
      `读不了旧计划 ${parsed.input}：${error instanceof Error ? error.message : String(error)}`,
      { cause: error },
    );
  }
  const selected = selectV1Plan(root, parsed.chapter, parsed.current);
  const game = gameOf(root);
  const data = await loadGameData(game);
  const conversion = convertV1Plan(selected, data);

  const output = resolve(parsed.output);
  const planPath = join(output, "plan.json");
  const issuesPath = join(output, "issues.json");
  const statsPath = join(output, "stats.json");
  const inputPath = resolve(parsed.input);
  if ([planPath, issuesPath, statsPath].includes(inputPath)) {
    throw new Error("输出会覆盖旧计划文件；--out 换一个目录");
  }
  await mkdir(output, { recursive: true });
  await writeFile(planPath, `${JSON.stringify(conversion.plan, null, 2)}\n`, "utf8");
  await writeFile(issuesPath, `${JSON.stringify(conversion.issues, null, 2)}\n`, "utf8");
  await writeFile(statsPath, `${JSON.stringify(conversion.stats, null, 2)}\n`, "utf8");

  console.log(
    `第 ${conversion.plan.chapter} 章：${conversion.stats.stations} 站，` +
      `转成 ${conversion.stats.converted} 站，问题 ${conversion.issues.length} 条`,
  );
  for (const segment of conversion.stats.segments) {
    console.log(
      `  第 ${segment.index + 1} 段「${segment.section}」：` +
        `${segment.stations} 站，转成 ${segment.converted} 站，问题 ${segment.issues} 条`,
    );
  }
  const counts = CONVERSION_ISSUE_KINDS.flatMap((kind) => {
    const count = conversion.stats.issues[kind];
    return count === 0 ? [] : [`${issueKindLabel(kind)} ${count}`];
  });
  console.log(counts.length === 0 ? "问题：无" : `问题：${counts.join("、")}`);
  console.log(`输出：${planPath}、${issuesPath}、${statsPath}`);
}

if (process.argv[1] !== undefined && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  try {
    await main();
  } catch (error) {
    console.error(error instanceof Error ? error.message : String(error));
    process.exitCode = 1;
  }
}
