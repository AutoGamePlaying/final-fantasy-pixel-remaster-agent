import { join } from "node:path";
import { loadGameData, type GameData } from "../../../src/data/index.ts";

/** Self-written fixture export, never real game data. */
export const FIXTURE_DEPS = join(import.meta.dirname, "..", "..", "fixtures", "data", "query");

export async function fixtureGameData(): Promise<GameData> {
  process.env.FFPR_DEPS = FIXTURE_DEPS;
  process.env.FFPR_GAME_EXPORT = FIXTURE_DEPS;
  return await loadGameData("ff1");
}
