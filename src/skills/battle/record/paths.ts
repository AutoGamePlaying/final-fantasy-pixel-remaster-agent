/**
 * Where one game's battle records, element knowledge and save-local bestiary live (task 11).
 * All three moved out of the old `.deps/ds/` into runDir(), keeping their old file names so
 * existing tools can still recognise them: battles-<game>.jsonl, elements-<game>.json and
 * bestiary-save-<game>.json. Corresponds to docs/migration-plan.md §3 and §6 M5.
 */

import { join } from "node:path";
import { runDir } from "../../../shared/index.ts";

/** <run>/battles-<game>.jsonl: one JSON line per completed battle. */
export function battleLogPath(game: string, env: NodeJS.ProcessEnv = process.env): string {
  return join(runDir(env), `battles-${game}.jsonl`);
}

/** <run>/elements-<game>.json: the absorb elements battles have taught us. */
export function elementsPath(game: string, env: NodeJS.ProcessEnv = process.env): string {
  return join(runDir(env), `elements-${game}.json`);
}

/** <run>/bestiary-save-<game>.json: this save's bestiary numbers, snapshotted by save count. */
export function bestiarySavePath(game: string, env: NodeJS.ProcessEnv = process.env): string {
  return join(runDir(env), `bestiary-save-${game}.json`);
}
