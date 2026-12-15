/**
 * Parity dump for the `script-summaries` layer (`docs/rust-plan.md` §3): every script file of a
 * title, keyed and sorted by script name, with its `summarizeScript` result.
 */

import {
  loadScripts,
  parseScript,
  summarizeScript,
  type ScriptSummary,
} from "../../../data/index.ts";

function compareScriptNames(left: string, right: string): number {
  return left < right ? -1 : left > right ? 1 : 0;
}

export async function loadScriptSummariesLayer(
  game: string,
  env: NodeJS.ProcessEnv = process.env,
): Promise<Map<string, ScriptSummary>> {
  const index = await loadScripts(game, env);
  const entries = index.files.map((file) => {
    const summary = summarizeScript(parseScript(file.value, file.name));
    return [file.name, summary] as const;
  });
  entries.sort(([left], [right]) => compareScriptNames(left, right));
  return new Map(entries);
}
