import { join } from "node:path";
import { loadGameData, type GameData } from "../../../src/data/index.ts";
import { GameRepository } from "../../../src/io/sim/repository.ts";
import { GameState } from "../../../src/io/sim/state.ts";
import { loadStartState } from "../../../src/io/sim/start.ts";

/** Self-written export under test/fixtures/io/sim, never real game data. */
export const SIM_FIXTURE_DEPS = join(import.meta.dirname, "..", "..", "fixtures", "io", "sim");

export function fixtureEnv(): NodeJS.ProcessEnv {
  return { ...process.env, FFPR_DEPS: SIM_FIXTURE_DEPS, FFPR_GAME_EXPORT: SIM_FIXTURE_DEPS };
}

export async function fixtureGameData(): Promise<GameData> {
  process.env.FFPR_DEPS = SIM_FIXTURE_DEPS;
  process.env.FFPR_GAME_EXPORT = SIM_FIXTURE_DEPS;
  return await loadGameData("ff1");
}

export async function fixtureRepository(): Promise<GameRepository> {
  return new GameRepository(await fixtureGameData());
}

export async function fixtureStartState(): Promise<GameState> {
  return await loadStartState("ff1", {
    data: await fixtureGameData(),
    env: fixtureEnv(),
  });
}
