/**
 * Parity dump for the `data-manifest` layer (`docs/rust-plan.md` §3): the result of
 * `verifyGameExport` with directory paths made relative to the export root.
 */

import { relative, sep } from "node:path";
import { verifyGameExport, type VerifiedGameExport } from "../../../data/index.ts";
import { gameExportRoot } from "../../../shared/index.ts";

export interface ParityManifest {
  readonly game: string;
  readonly directory: string;
  readonly manifestPath: string;
  readonly tool: string;
  readonly toolVersion: string | null;
  readonly command: string;
  readonly status: string;
  readonly steamBuildId: string | null;
}

function portableRelative(root: string, path: string): string {
  const value = relative(root, path);
  return (value === "" ? "." : value).split(sep).join("/");
}

export async function loadManifestLayer(
  game: string,
  env: NodeJS.ProcessEnv = process.env,
): Promise<ParityManifest> {
  const verified: VerifiedGameExport = await verifyGameExport(game, { env });
  const root = gameExportRoot(env);
  return {
    game: verified.game,
    directory: portableRelative(root, verified.directory),
    manifestPath: portableRelative(root, verified.manifestPath),
    tool: verified.tool,
    toolVersion: verified.toolVersion,
    command: verified.command,
    status: verified.status,
    steamBuildId: verified.steamBuildId,
  };
}
