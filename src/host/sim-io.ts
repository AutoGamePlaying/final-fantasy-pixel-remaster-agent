/**
 * The shared fake-game assembly (task 67). `host/cli/chapter-run.ts` used to build the simulated
 * `GameIO` itself; the submit gate now needs exactly the same pieces, so both call this function.
 * New-game state comes from `<deps>/sim/<game>-start.json`; callers may pass an already loaded
 * `GameState` (the previous chapter's end snapshot) instead. `--start` keeps the state's party,
 * bag and flags and only moves the position, as the old command line did.
 */

import type { Cell, FlagGraph, GameData } from "../data/index.ts";
import type { GameIO } from "../io/index.ts";
import { createSimGameIO, GameRepository, GameState, loadStartState } from "../io/sim/index.ts";

export interface SimStartPosition {
  readonly mapId: number;
  readonly cell: Cell;
}

export interface OpenSimGameOptions {
  readonly game: string;
  readonly data: GameData;
  readonly graph: FlagGraph | null;
  readonly signal?: AbortSignal;
  /** Preloaded state; omitted loads the new-game file. */
  readonly state?: GameState;
  /** Test/host teleport that keeps the rest of the loaded state. */
  readonly start?: SimStartPosition | null;
  /** Walked cells between normal battles; omitted uses the sim default. */
  readonly encounters?: number | null;
  /** Fake-clock cost of one walked cell; omitted uses 20 like the command line. */
  readonly millisecondsPerCell?: number;
  /** Seed shared by encounter and story random picks; omitted uses the sim default 1. */
  readonly seed?: number;
  readonly env?: NodeJS.ProcessEnv;
}

export interface OpenSimGame {
  readonly io: GameIO;
  /** The same mutable state the IO drives; the pre-run saves its final snapshot. */
  readonly state: GameState;
  /** Read-only repository behind the fake game, used to format preflight door hints. */
  readonly repository: GameRepository;
}

/** One fake-game state and its `GameIO`; the only place host composes these two modules. */
export async function openSimGame(options: OpenSimGameOptions): Promise<OpenSimGame> {
  const state =
    options.state ??
    (await loadStartState(options.game, {
      data: options.data,
      ...(options.env === undefined ? {} : { env: options.env }),
      ...(options.signal === undefined ? {} : { signal: options.signal }),
    }));
  if (options.start !== null && options.start !== undefined) {
    const cell: Cell = [options.start.cell[0], options.start.cell[1]];
    state.changeMap(options.start.mapId, cell, null);
    const vehicle = state.snapshot().vehicle;
    if (vehicle?.riding === true) {
      state.setVehicle({ ...vehicle, mapId: options.start.mapId, cell });
    }
  }
  const repository = new GameRepository(options.data, options.env);
  const io = createSimGameIO(state, repository, {
    ...(options.signal === undefined ? {} : { signal: options.signal }),
    millisecondsPerCell: options.millisecondsPerCell ?? 20,
    ...(options.encounters === null || options.encounters === undefined
      ? {}
      : { encounterEverySteps: options.encounters }),
    ...(options.seed === undefined ? {} : { seed: options.seed }),
    ...(options.graph === null ? {} : { graph: options.graph }),
  });
  return { io, state, repository };
}
