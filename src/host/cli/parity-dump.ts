/**
 * Read-only parity dump CLI for comparing TypeScript reference outputs against the Rust rewrite
 * (`docs/rust-plan.md` §3):
 *
 *   node src/host/cli/parity-dump.ts tools <ffN> [--execute none|sim|live]
 *   node src/host/cli/parity-dump.ts data-manifest <ffN>
 *   node src/host/cli/parity-dump.ts data-messages <ffN>
 *   node src/host/cli/parity-dump.ts data-gamedata <ffN> [--part <字段名>]
 *   node src/host/cli/parity-dump.ts script-summaries <ffN> [--part <脚本名>]
 *   node src/host/cli/parity-dump.ts flag-graph <ffN> [--part <字段名>]
 *   node src/host/cli/parity-dump.ts chapter-facts <ffN> <章>
 *   node src/host/cli/parity-dump.ts plan-gate <ffN> <计划文件>
 *   node src/host/cli/parity-dump.ts chapter-sim <ffN> <计划文件> [--from 段:站]
 *   node src/host/cli/parity-dump.ts sim-replay <录像文件>
 *   node src/host/cli/parity-dump.ts skill-run <场景文件>
 *
 * Canonical JSON rules (mirrored in `crates/ffpr-data/src/parity.rs`):
 * - Object keys are sorted recursively by Unicode code point order.
 * - Array order is preserved.
 * - Non-empty objects and arrays use 2-space indentation; empty ones render as `{}` and `[]`.
 * - Numbers and strings follow JavaScript `JSON.stringify` formatting (Chinese stays unescaped).
 * - `Map` becomes a JSON object with its keys converted to strings; `Set` becomes a JSON array in
 *   insertion order.
 * - Object fields whose value is `undefined` are omitted; `undefined` array elements become
 *   `null` like `JSON.stringify`. `NaN`/`Infinity`/`-Infinity` are errors because they must never
 *   appear in real layer output.
 * - `--part <name>` on the large layers (`data-gamedata`, `script-summaries`, `flag-graph`)
 *   outputs only that top-level field; every top-level field is a part.
 * - Compact mode (`{ compact: true }`) shares the same sorting and number rules without
 *   indentation or a trailing newline.
 * - `flag-graph` replaces every typed `PathCondition` with `{"$path": id}` and adds a top-level
 *   `paths` table mapping SHA-256 ids to shallow condition nodes (`docs/rust-plan.md` §3).
 * - Output always ends with a single `\n`.
 */

import { resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { byKey, describeError, isRecord } from "../../shared/index.ts";
import { assertAgpExecuteMode, createAgpGameModule } from "../agp/index.ts";
import type { ExecuteMode } from "../chapter-exec.ts";
import { parseResumePosition, type ResumePosition } from "../../runner/index.ts";
import { CanonicalFormatter, canonicalJson, OUTPUT_CHUNK_SIZE } from "./parity/canonical.ts";
import { loadChapterFactsLayer } from "./parity/chapter-facts.ts";
import { runChapterSimLayer } from "./parity/chapter-sim.ts";
import { loadFlagGraphLayer } from "./parity/flag-graph.ts";
import { loadGameDataLayer } from "./parity/gamedata.ts";
import { loadManifestLayer } from "./parity/manifest.ts";
import { loadMessagesLayer } from "./parity/messages.ts";
import { runPlanGateLayer } from "./parity/plan-gate.ts";
import { loadScriptSummariesLayer } from "./parity/script-summaries.ts";
import { replaySimRecording } from "./parity/sim-replay.ts";
import { dumpParitySkillRun } from "./parity/skill-run.ts";

export { canonicalJson, compareUnicodeCodePoints } from "./parity/canonical.ts";

export const PARITY_DATA_LAYERS = [
  "data-manifest",
  "data-messages",
  "data-gamedata",
  "script-summaries",
  "flag-graph",
] as const;

export const PARITY_LAYERS = [
  "tools",
  ...PARITY_DATA_LAYERS,
  "chapter-facts",
  "plan-gate",
  "chapter-sim",
  "sim-replay",
  "skill-run",
] as const;

export type ParityLayer = (typeof PARITY_LAYERS)[number];

export type ParityDataLayer = (typeof PARITY_DATA_LAYERS)[number];

export interface ParityToolsCommand {
  readonly layer: "tools";
  readonly game: string;
  readonly execute: ExecuteMode;
  readonly help: false;
}

export interface ParityDataCommand {
  readonly layer: ParityDataLayer;
  readonly game: string;
  readonly part?: string;
  readonly help: false;
}

export interface ParityChapterFactsCommand {
  readonly layer: "chapter-facts";
  readonly game: string;
  readonly chapter: number;
  readonly help: false;
}

export interface ParityPlanGateCommand {
  readonly layer: "plan-gate";
  readonly game: string;
  readonly planFile: string;
  readonly help: false;
}

export interface ParityChapterSimCommand {
  readonly layer: "chapter-sim";
  readonly game: string;
  readonly planFile: string;
  readonly from?: ResumePosition;
  readonly help: false;
}

export interface ParitySimReplayCommand {
  readonly layer: "sim-replay";
  readonly recording: string;
  readonly help: false;
}

export interface ParitySkillRunCommand {
  readonly layer: "skill-run";
  readonly scenarioFile: string;
  readonly help: false;
}

export interface ParityHelpCommand {
  readonly help: true;
}

export type ParityDumpCommand =
  | ParityToolsCommand
  | ParityDataCommand
  | ParityChapterFactsCommand
  | ParityPlanGateCommand
  | ParityChapterSimCommand
  | ParitySimReplayCommand
  | ParitySkillRunCommand
  | ParityHelpCommand;

const USAGE = [
  "用法：node src/host/cli/parity-dump.ts tools <ffN> [--execute none|sim|live]",
  "      node src/host/cli/parity-dump.ts <data-manifest|data-messages|data-gamedata|script-summaries|flag-graph> <ffN> [--part <名字>]",
  "      node src/host/cli/parity-dump.ts chapter-facts <ffN> <章>",
  "      node src/host/cli/parity-dump.ts plan-gate <ffN> <计划文件>",
  "      node src/host/cli/parity-dump.ts chapter-sim <ffN> <计划文件> [--from 段:站]",
  "      node src/host/cli/parity-dump.ts sim-replay <录像文件>",
  "      node src/host/cli/parity-dump.ts skill-run <场景文件>",
].join("\n");

function writeAll(stream: NodeJS.WritableStream, text: string): Promise<void> {
  return new Promise<void>((resolveWrite, rejectWrite) => {
    stream.write(text, "utf8", (error) => {
      if (error) rejectWrite(error);
      else resolveWrite();
    });
  });
}

class ChunkWriter {
  private readonly stream: NodeJS.WritableStream;
  private buffer = "";

  constructor(stream: NodeJS.WritableStream) {
    this.stream = stream;
  }

  push(text: string): Promise<void> | undefined {
    this.buffer += text;
    if (this.buffer.length < OUTPUT_CHUNK_SIZE) return undefined;
    return this.flush();
  }

  flush(): Promise<void> {
    if (this.buffer === "") return Promise.resolve();
    const text = this.buffer;
    this.buffer = "";
    return writeAll(this.stream, text);
  }
}

function valueAfter(argv: readonly string[], index: number, flag: string): string {
  const next = argv[index + 1];
  if (next === undefined || next.startsWith("--")) {
    throw new Error(`${flag} 必须跟一个值`);
  }
  return next;
}

function isParityLayer(value: string): value is ParityLayer {
  return (PARITY_LAYERS as readonly string[]).includes(value);
}

function parseToolsArguments(argv: readonly string[], game: string): ParityToolsCommand {
  let rawExecute: string | undefined;
  for (let index = 2; index < argv.length; index += 1) {
    const arg = argv[index];
    if (arg === undefined) continue;
    if (arg === "--execute") {
      rawExecute = valueAfter(argv, index, "--execute");
      index += 1;
    } else if (arg.startsWith("--execute=")) {
      rawExecute = arg.slice("--execute=".length);
    } else {
      throw new Error(`不认识的参数「${arg}」；${USAGE}`);
    }
  }
  const execute = assertAgpExecuteMode(rawExecute);
  return { layer: "tools", game, execute, help: false };
}

function parseDataArguments(
  argv: readonly string[],
  layer: ParityDataLayer,
  game: string,
): ParityDataCommand {
  let part: string | undefined;
  for (let index = 2; index < argv.length; index += 1) {
    const arg = argv[index];
    if (arg === undefined) continue;
    if (arg === "--part") {
      part = valueAfter(argv, index, "--part");
      index += 1;
    } else if (arg.startsWith("--part=")) {
      part = arg.slice("--part=".length);
    } else {
      throw new Error(`不认识的参数「${arg}」；${USAGE}`);
    }
  }
  return part === undefined ? { layer, game, help: false } : { layer, game, part, help: false };
}

function positionalArgument(argv: readonly string[], index: number, label: string): string {
  const value = argv[index];
  if (value === undefined || value.startsWith("--"))
    throw new Error(`${label} 必须写一个值；${USAGE}`);
  return value;
}

function parseChapterFactsArguments(
  argv: readonly string[],
  game: string,
): ParityChapterFactsCommand {
  const rawChapter = positionalArgument(argv, 2, "章号");
  if (argv.length > 3) throw new Error(`不认识的参数「${argv[3] ?? ""}」；${USAGE}`);
  const chapter = Number(rawChapter);
  if (!Number.isInteger(chapter) || chapter <= 0) {
    throw new Error(`章号要写正整数，收到「${rawChapter}」`);
  }
  return { layer: "chapter-facts", game, chapter, help: false };
}

function parsePlanGateArguments(argv: readonly string[], game: string): ParityPlanGateCommand {
  const planFile = positionalArgument(argv, 2, "计划文件");
  if (argv.length > 3) throw new Error(`不认识的参数「${argv[3] ?? ""}」；${USAGE}`);
  return { layer: "plan-gate", game, planFile, help: false };
}

function parseSkillRunArguments(argv: readonly string[]): ParitySkillRunCommand {
  const scenarioFile = positionalArgument(argv, 1, "场景文件");
  if (argv.length > 2) throw new Error(`不认识的参数「${argv[2] ?? ""}」；${USAGE}`);
  return { layer: "skill-run", scenarioFile, help: false };
}

function parseChapterSimArguments(argv: readonly string[], game: string): ParityChapterSimCommand {
  const planFile = positionalArgument(argv, 2, "计划文件");
  let from: ResumePosition | undefined;
  for (let index = 3; index < argv.length; index += 1) {
    const arg = argv[index];
    if (arg === undefined) continue;
    if (arg === "--from") {
      from = parseResumePosition(valueAfter(argv, index, "--from"));
      index += 1;
    } else if (arg.startsWith("--from=")) {
      from = parseResumePosition(arg.slice("--from=".length));
    } else {
      throw new Error(`不认识的参数「${arg}」；${USAGE}`);
    }
  }
  return from === undefined
    ? { layer: "chapter-sim", game, planFile, help: false }
    : { layer: "chapter-sim", game, planFile, from, help: false };
}

export function parseParityDumpArguments(argv: readonly string[]): ParityDumpCommand {
  if (argv.includes("--help") || argv.includes("-h")) {
    return { help: true };
  }
  const layer = argv[0];
  if (layer === undefined) {
    throw new Error(USAGE);
  }
  if (!isParityLayer(layer)) {
    throw new Error(`不支持的对拍层「${layer}」，当前支持：${PARITY_LAYERS.join("、")}`);
  }
  if (layer === "skill-run") return parseSkillRunArguments(argv);
  if (layer === "sim-replay") {
    const recording = argv[1];
    if (recording === undefined || recording.startsWith("-") || argv.length !== 2) {
      throw new Error(USAGE);
    }
    return { layer, recording, help: false };
  }

  const rawGame = argv[1];
  if (rawGame === undefined || rawGame.startsWith("-")) {
    throw new Error(USAGE);
  }
  const game = byKey(rawGame).key;
  if (layer === "tools") return parseToolsArguments(argv, game);
  if (layer === "chapter-facts") return parseChapterFactsArguments(argv, game);
  if (layer === "plan-gate") return parsePlanGateArguments(argv, game);
  if (layer === "chapter-sim") return parseChapterSimArguments(argv, game);
  return parseDataArguments(argv, layer, game);
}

/** Dump the TS AGP module's `tools/list` result in canonical parity JSON. */
export async function dumpParityTools(game: string, execute: ExecuteMode): Promise<string> {
  const gameModule = createAgpGameModule({ game, execute });
  try {
    const result = await gameModule.listTools();
    return canonicalJson(result);
  } finally {
    await gameModule.dispose();
  }
}

async function loadParityLayer(
  layer: ParityDataLayer,
  game: string,
  env: NodeJS.ProcessEnv,
): Promise<unknown> {
  switch (layer) {
    case "data-manifest":
      return await loadManifestLayer(game, env);
    case "data-messages":
      return await loadMessagesLayer(game, env);
    case "data-gamedata":
      return await loadGameDataLayer(game, env);
    case "script-summaries":
      return await loadScriptSummariesLayer(game, env);
    case "flag-graph":
      return await loadFlagGraphLayer(game, env);
  }
}

function selectPart(layer: ParityDataLayer, value: unknown, part: string | undefined): unknown {
  if (part === undefined) return value;
  if (value instanceof Map) {
    if (!value.has(part)) throw new Error(`对拍层「${layer}」没有 part「${part}」`);
    return value.get(part);
  }
  if (isRecord(value) && Object.hasOwn(value, part)) return value[part];
  throw new Error(`对拍层「${layer}」没有 part「${part}」`);
}

/** Dump one data-layer result (or its `--part`) in canonical parity JSON. */
export async function dumpParityDataLayer(
  layer: ParityDataLayer,
  game: string,
  part?: string,
  env: NodeJS.ProcessEnv = process.env,
): Promise<string> {
  const value = await loadParityLayer(layer, game, env);
  return canonicalJson(selectPart(layer, value, part));
}

/** Dump one `chapter-facts` layer result in canonical parity JSON. */
export async function dumpParityChapterFacts(
  game: string,
  chapter: number,
  env: NodeJS.ProcessEnv = process.env,
): Promise<string> {
  return canonicalJson(await loadChapterFactsLayer(game, chapter, env));
}

/** Dump one `plan-gate` layer result in canonical parity JSON. */
export async function dumpParityPlanGate(
  game: string,
  planFile: string,
  env: NodeJS.ProcessEnv = process.env,
): Promise<string> {
  return canonicalJson(await runPlanGateLayer(game, planFile, env));
}

/** Dump one `chapter-sim` layer result in canonical parity JSON. */
export async function dumpParityChapterSim(
  game: string,
  planFile: string,
  from?: ResumePosition,
  env: NodeJS.ProcessEnv = process.env,
): Promise<string> {
  return canonicalJson(await runChapterSimLayer(game, planFile, from, env));
}

/** Dump one `skill-run` layer result in canonical parity JSON. */
export { dumpParitySkillRun };

/** Stream one data-layer result (or its `--part`) as canonical parity JSON to `stream`. */
export async function writeParityDataLayer(
  stream: NodeJS.WritableStream,
  layer: ParityDataLayer,
  game: string,
  part?: string,
  env: NodeJS.ProcessEnv = process.env,
): Promise<void> {
  const value = await loadParityLayer(layer, game, env);
  const formatter = new CanonicalFormatter(selectPart(layer, value, part));
  const writer = new ChunkWriter(stream);
  for (;;) {
    const chunk = formatter.next();
    if (chunk === null) break;
    const pending = writer.push(chunk);
    if (pending !== undefined) await pending;
  }
  const pending = writer.push("\n");
  if (pending !== undefined) await pending;
  await writer.flush();
}

async function main(): Promise<void> {
  try {
    const parsed = parseParityDumpArguments(process.argv.slice(2));
    if (parsed.help) {
      await writeAll(process.stderr, `${USAGE}\n`);
      return;
    }
    if (parsed.layer === "tools") {
      await writeAll(process.stdout, await dumpParityTools(parsed.game, parsed.execute));
    } else if (parsed.layer === "chapter-facts") {
      await writeAll(process.stdout, await dumpParityChapterFacts(parsed.game, parsed.chapter));
    } else if (parsed.layer === "plan-gate") {
      await writeAll(process.stdout, await dumpParityPlanGate(parsed.game, parsed.planFile));
    } else if (parsed.layer === "chapter-sim") {
      await writeAll(
        process.stdout,
        await dumpParityChapterSim(parsed.game, parsed.planFile, parsed.from),
      );
    } else if (parsed.layer === "skill-run") {
      await writeAll(process.stdout, await dumpParitySkillRun(parsed.scenarioFile));
    } else if (parsed.layer === "sim-replay") {
      await writeAll(process.stdout, canonicalJson(await replaySimRecording(parsed.recording)));
    } else {
      await writeParityDataLayer(process.stdout, parsed.layer, parsed.game, parsed.part);
    }
  } catch (error) {
    await writeAll(process.stderr, `[parity-dump] ${describeError(error)}\n`);
    process.exitCode = 1;
  }
}

const isEntryPoint =
  process.argv[1] !== undefined && resolve(process.argv[1]) === fileURLToPath(import.meta.url);

if (isEntryPoint) {
  await main();
}
