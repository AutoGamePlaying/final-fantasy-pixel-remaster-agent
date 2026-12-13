/**
 * Where the checkout and its runtime data live. src/shared/ and lib/shared/ are both two levels
 * below the repository root. Exported raw game files come from ffpr-export under gameExportRoot()
 * (overridable via FFPR_GAME_EXPORT); knowledge exports and run logs stay in .deps/ by default
 * and are never committed; FFPR_DEPS moves that directory when needed.
 */

import { homedir } from "node:os";
import { join, resolve } from "node:path";

export const REPO = resolve(import.meta.dirname, "..", "..");

/** The bridge and game-host settings file, never committed. */
export const MACHINE_ENV = join(REPO, "machine", "machine.env");

/** $FFPR_DEPS, else <REPO>/.deps. */
export function depsDir(env: NodeJS.ProcessEnv = process.env): string {
  return env.FFPR_DEPS || join(REPO, ".deps");
}

/** $FFPR_GAME_EXPORT, else <$AGP_HOME or ~/.agp>/final-fantasy-pixel-remaster-export/export. */
export function gameExportRoot(env: NodeJS.ProcessEnv = process.env): string {
  const override = env.FFPR_GAME_EXPORT;
  if (override) return override;
  return join(
    env.AGP_HOME || join(homedir(), ".agp"),
    "final-fantasy-pixel-remaster-export",
    "export",
  );
}

/** <gameExportRoot>/<game>/export: raw game files exported by ffpr-export for one title. */
export function gameFilesDir(game: string, env: NodeJS.ProcessEnv = process.env): string {
  return join(gameExportRoot(env), game, "export");
}

/** <deps>/knowledge/<game>: exported data for one title. */
export function knowledgeDir(game: string, env: NodeJS.ProcessEnv = process.env): string {
  return join(depsDir(env), "knowledge", game);
}

/** <deps>/run: logs and other per-run state. */
export function runDir(env: NodeJS.ProcessEnv = process.env): string {
  return join(depsDir(env), "run");
}

/** $FFPR_CONFIG_DIR, else $XDG_CONFIG_HOME/ffpr-agent, else ~/.config/ffpr-agent. */
export function configDir(env: NodeJS.ProcessEnv = process.env): string {
  const override = env.FFPR_CONFIG_DIR;
  if (override) return override;
  return join(env.XDG_CONFIG_HOME || join(homedir(), ".config"), "ffpr-agent");
}

/** $FFPR_SECRETS, else secrets.env in the config dir. */
export function secretsPath(env: NodeJS.ProcessEnv = process.env): string {
  return env.FFPR_SECRETS || join(configDir(env), "secrets.env");
}
