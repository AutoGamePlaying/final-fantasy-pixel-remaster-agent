/**
 * Parity dump for the `data-gamedata` layer (`docs/rust-plan.md` §3): the complete result of
 * `loadGameData`.
 */

import { loadGameData, type GameData } from "../../../data/index.ts";

export async function loadGameDataLayer(
  game: string,
  env: NodeJS.ProcessEnv = process.env,
): Promise<GameData> {
  return await loadGameData(game, { env });
}
