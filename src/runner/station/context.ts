/**
 * Construction of the station context (docs/game-split.md §4 `runner`, §5 task J). The host
 * injects `GameIO`, loaded data and the run log; there is deliberately no model interface here,
 * because a chapter executes without another model call (docs/migration-plan.md §2 item 3).
 */

import { createMoveSession } from "../../skills/index.ts";
import type { SegmentPlan } from "../plan/index.ts";
import { DEFAULT_STATION_POLICY } from "./policy.ts";
import type { RunnerContext, StationContext } from "./types.ts";
import type { GameIO } from "../../io/index.ts";
import type { FlagGraph, GameData } from "../../data/index.ts";
import type { RunLogSink } from "../log.ts";

export interface RunnerContextInput {
  readonly io: GameIO;
  readonly data: GameData;
  readonly log: RunLogSink;
  readonly policy?: RunnerContext["policy"];
  readonly session?: RunnerContext["session"];
  readonly graph?: FlagGraph | null;
  readonly battles?: RunnerContext["battles"];
  readonly chapter?: number | null;
  readonly say?: (line: string) => void;
}

/** One context per chapter/run; `runSegment` adds the segment but never rebuilds the session. */
export function createRunnerContext(input: RunnerContextInput): RunnerContext {
  return {
    io: input.io,
    data: input.data,
    log: input.log,
    policy: input.policy ?? DEFAULT_STATION_POLICY,
    session: input.session ?? createMoveSession(),
    ...(input.graph === undefined ? {} : { graph: input.graph }),
    ...(input.battles === undefined ? {} : { battles: input.battles }),
    chapter: input.chapter ?? null,
    ...(input.say === undefined ? {} : { say: input.say }),
  };
}

export function withSegment(context: RunnerContext, segment: SegmentPlan): StationContext {
  return { ...context, segment };
}
