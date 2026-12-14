/**
 * CLI entry point for running FFPR as an AGP external game module over JSON-RPC 2.0 stdio:
 *
 *   node src/host/cli/agp-module.ts <game> [--execute none|sim|live] [--deps <dir>]
 *
 * Protocol lines are the ONLY output written to stdout. Console stdout methods (`log`, `info`,
 * `debug`) are redirected to stderr at startup so no library call can pollute the JSON-RPC
 * stream, and stderr diagnostics redact any secret-like environment values.
 */

import { resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { parseResumePosition, type ResumePosition } from "../../runner/index.ts";
import { byKey, describeError, Redactor } from "../../shared/index.ts";
import { assertAgpExecuteMode, createAgpGameModule, serveAgpStdio } from "../agp/index.ts";
import type { ExecuteMode } from "../chapter-exec.ts";

export interface AgpCliArguments {
  readonly game: string;
  readonly execute: ExecuteMode;
  readonly deps: string | null;
  /** `--from 段:站` (1-based): resume execution there, like `chapter-run.ts --from`. */
  readonly from: ResumePosition | null;
  readonly help: boolean;
}

const USAGE =
  "用法：node src/host/cli/agp-module.ts <ffN> [--execute none|sim|live] [--deps <目录>] [--from 段:站]";

function redirectConsoleStdoutToStderr(): void {
  const writeStderr = (...args: unknown[]): void => {
    console.error(...args);
  };
  console.log = writeStderr;
  console.info = writeStderr;
  console.debug = writeStderr;
}

function valueAfter(argv: readonly string[], index: number, flag: string): string {
  const next = argv[index + 1];
  if (next === undefined || next.startsWith("--")) {
    throw new Error(`${flag} 必须跟一个值`);
  }
  return next;
}

export function parseAgpCliArguments(argv: readonly string[]): AgpCliArguments {
  if (argv.includes("--help") || argv.includes("-h")) {
    return { game: "ff5", execute: "none", deps: null, from: null, help: true };
  }
  const rawGame = argv[0];
  if (rawGame === undefined || rawGame.startsWith("-")) {
    throw new Error(USAGE);
  }
  const game = byKey(rawGame).key;
  let rawExecute: string | undefined;
  let deps: string | null = null;
  let from: ResumePosition | null = null;

  for (let index = 1; index < argv.length; index += 1) {
    const arg = argv[index];
    if (arg === undefined) continue;
    if (arg === "--execute") {
      rawExecute = valueAfter(argv, index, "--execute");
      index += 1;
    } else if (arg.startsWith("--execute=")) {
      rawExecute = arg.slice("--execute=".length);
    } else if (arg === "--deps") {
      deps = valueAfter(argv, index, "--deps");
      index += 1;
    } else if (arg.startsWith("--deps=")) {
      deps = arg.slice("--deps=".length);
    } else if (arg === "--from") {
      from = parseResumePosition(valueAfter(argv, index, "--from"));
      index += 1;
    } else {
      throw new Error(`不认识的参数「${arg}」；${USAGE}`);
    }
  }

  const execute = assertAgpExecuteMode(rawExecute);
  if (from !== null && execute === "none") {
    throw new Error("--from 只用于执行（--execute sim 或 live）");
  }
  return { game, execute, deps, from, help: false };
}

function buildEnvRedactor(env: NodeJS.ProcessEnv): Redactor {
  const redactor = new Redactor();
  for (const [key, value] of Object.entries(env)) {
    if (typeof value === "string" && /(?:KEY|TOKEN|SECRET|PASSWORD)/iu.test(key)) {
      redactor.add(value);
    }
  }
  return redactor;
}

function writeDiagnostic(redactor: Redactor, message: string): void {
  process.stderr.write(`[ffpr-agp] ${redactor.redact(message)}\n`);
}

async function main(): Promise<void> {
  redirectConsoleStdoutToStderr();
  const redactor = buildEnvRedactor(process.env);
  try {
    const parsed = parseAgpCliArguments(process.argv.slice(2));
    if (parsed.help) {
      writeDiagnostic(redactor, USAGE);
      return;
    }
    if (parsed.deps !== null) {
      process.env.FFPR_DEPS = parsed.deps;
    }
    const env = parsed.deps === null ? process.env : { ...process.env, FFPR_DEPS: parsed.deps };
    const gameModule = createAgpGameModule({
      game: parsed.game,
      execute: parsed.execute,
      env,
      ...(parsed.from === null ? {} : { from: parsed.from }),
      log: (message) => {
        writeDiagnostic(redactor, message);
      },
    });
    const controller = new AbortController();
    const abort = (): void => {
      controller.abort();
    };
    process.once("SIGINT", abort);
    process.once("SIGTERM", abort);
    try {
      await serveAgpStdio(process.stdin, process.stdout, gameModule, controller.signal);
    } finally {
      await gameModule.dispose();
      process.off("SIGINT", abort);
      process.off("SIGTERM", abort);
    }
  } catch (error) {
    writeDiagnostic(redactor, describeError(error));
    process.exitCode = 1;
  }
}

const isEntryPoint =
  process.argv[1] !== undefined && resolve(process.argv[1]) === fileURLToPath(import.meta.url);

if (isEntryPoint) {
  await main();
}
