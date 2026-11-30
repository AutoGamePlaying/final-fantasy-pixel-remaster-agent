/**
 * Print one chapter's fact sheet for the model (M7):
 *
 *   node src/host/cli/chapter-facts.ts ff5 --chapter 1 [--json] [--deps <dir>]
 *
 * Reads only offline data: the exported game files, the cached walkthrough, its local aliases
 * and the script flag graph. The text is the prompt-sized Chinese sheet; `--json` prints the
 * structured facts. No real-machine progress is read, so chest/hidden-item opened state is
 * unknown here unless a caller passes it to the planner API.
 */

import { byKey } from "../../shared/index.ts";
import { loadChapterFacts, chapterFactsText } from "../../planner/index.ts";

function arg(args: readonly string[], name: string): string | null {
  const index = args.indexOf(name);
  return index < 0 ? null : (args[index + 1] ?? null);
}

async function main(): Promise<void> {
  const args = process.argv.slice(2);
  if (args.includes("--help") || args.includes("-h")) {
    console.log("node src/host/cli/chapter-facts.ts <ffN> --chapter N [--json] [--deps <dir>]");
    return;
  }
  const game = args[0];
  if (game === undefined || game.startsWith("--")) {
    throw new Error("用法：node src/host/cli/chapter-facts.ts <ffN> --chapter N [--json]");
  }
  byKey(game);
  const rawChapter = arg(args, "--chapter");
  if (rawChapter === null) throw new Error("--chapter 必须写 1–23 的章号");
  const chapter = Number(rawChapter);
  if (!Number.isInteger(chapter) || chapter <= 0) {
    throw new Error(`--chapter 要写正整数，收到「${rawChapter}」`);
  }
  const deps = arg(args, "--deps");
  const env = deps === null ? process.env : { ...process.env, FFPR_DEPS: deps };
  const facts = await loadChapterFacts({ game, chapter, env });
  console.log(args.includes("--json") ? JSON.stringify(facts, null, 2) : chapterFactsText(facts));
}

await main().catch((error: unknown) => {
  console.error(error instanceof Error ? error.message : String(error));
  process.exitCode = 1;
});
