import type { FlagGraph, GameData } from "../../../src/data/index.ts";
import type { GameIO } from "../../../src/io/index.ts";
import type { RunEventInput, RunLogSink } from "../../../src/runner/log.ts";
import type { BattleLog } from "../../../src/skills/index.ts";
import type {
  PlanPrep,
  PlanStation,
  PlanStationAction,
  SegmentPlan,
  StationTarget,
} from "../../../src/runner/plan/index.ts";
import {
  createRunnerContext,
  withSegment,
  type RunnerContext,
  type StationContext,
  type StationPolicy,
} from "../../../src/runner/station/index.ts";
import { DEFAULT_STATION_POLICY } from "../../../src/runner/station/policy.ts";

export class MemoryLog implements RunLogSink {
  readonly events: RunEventInput[] = [];

  record(event: RunEventInput): void {
    this.events.push(event);
  }

  byType(type: RunEventInput["type"]): RunEventInput[] {
    return this.events.filter((event) => event.type === type);
  }
}

export function emptyPrep(): PlanPrep {
  return { jobs: [], equip: "keep", buy: [], rows: [] };
}

export function station(
  index: number,
  doAction: PlanStationAction,
  target: StationTarget,
  extra: Omit<PlanStation, "index" | "do" | "target"> = {},
): PlanStation {
  return { index, do: doAction, target, ...extra };
}

export function segment(
  stations: readonly PlanStation[],
  extra: Partial<SegmentPlan> = {},
): SegmentPlan {
  return {
    version: 2,
    index: 0,
    section: "测试段",
    goal: "跑通测试站",
    prep: emptyPrep(),
    stations,
    battle: [],
    bosses: [],
    turnBack: [],
    ...extra,
  };
}

export interface ContextOptions {
  readonly policy?: StationPolicy;
  readonly chapter?: number;
  readonly graph?: FlagGraph | null;
  readonly battles?: BattleLog | null;
}

export function runnerContext(
  io: GameIO,
  data: GameData,
  log: MemoryLog,
  options: ContextOptions = {},
): RunnerContext {
  return createRunnerContext({
    io,
    data,
    log,
    policy: options.policy ?? DEFAULT_STATION_POLICY,
    ...(options.graph === undefined ? {} : { graph: options.graph }),
    ...(options.battles === undefined ? {} : { battles: options.battles }),
    ...(options.chapter === undefined ? {} : { chapter: options.chapter }),
  });
}

export function stationContext(
  io: GameIO,
  data: GameData,
  log: MemoryLog,
  segmentPlan: SegmentPlan,
  options: ContextOptions = {},
): StationContext {
  return withSegment(runnerContext(io, data, log, options), segmentPlan);
}
