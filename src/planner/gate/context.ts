/**
 * Shared state for one submit-gate run: plan/data/graph, the simulated flag state, the per-map
 * region caches, and the Chinese location strings that make every problem point at a segment and
 * station. Pure: no clock, no I/O.
 */

import type { FlagGraph, FlagState, GameData, MapRegion } from "../../data/index.ts";
import type { ChapterPlan, PlanStationAction } from "../../runner/index.ts";
import type { GateProblem, GateOptions, GateSeverity } from "./types.ts";

export interface GateContext {
  readonly plan: ChapterPlan;
  readonly data: GameData;
  readonly graph: FlagGraph | null;
  /** Unmodified chapter-start flags; required-story recursion must not use simulated writes. */
  readonly initialFlags: FlagState;
  /** Simulated flags after all stations already checked, keyed like `FlagState`. */
  readonly flags: Map<string, number>;
  readonly problems: GateProblem[];
  /** Boss groups already checked at a boss station, so the segment rules table is not rechecked. */
  readonly bossStations: Set<number>;
  /** Normal regions include story-event cells, like the executor walks them. */
  readonly regions: Map<number, MapRegion | null>;
  /** Raw collision regions do not open event cells, so a `step` trigger really tests its cell. */
  readonly wallRegions: Map<number, MapRegion | null>;
}

export interface GateLocation {
  readonly segment: number | null;
  readonly station: number | null;
  readonly section: string | null;
  readonly action: PlanStationAction | null;
  readonly where: string;
}

export function createContext(
  plan: ChapterPlan,
  data: GameData,
  options: GateOptions,
): GateContext {
  const flags = new Map<string, number>();
  for (const [key, value] of Object.entries(options.initialFlags ?? {})) flags.set(key, value);
  return {
    plan,
    data,
    graph: options.flagGraph ?? null,
    initialFlags: Object.fromEntries(flags),
    flags,
    problems: [],
    bossStations: new Set(),
    regions: new Map(),
    wallRegions: new Map(),
  };
}

export function segmentLocation(
  plan: ChapterPlan,
  segmentIndex: number,
  detail: string,
): GateLocation {
  const section = plan.segments[segmentIndex]?.section ?? null;
  return {
    segment: segmentIndex,
    station: null,
    section,
    action: null,
    where: `第 ${segmentIndex + 1} 段${section === null ? "" : ` ${section}`}（${detail}）`,
  };
}

export function stationLocation(
  plan: ChapterPlan,
  segmentIndex: number,
  stationIndex: number,
  detail: string,
): GateLocation {
  const segment = plan.segments[segmentIndex];
  const station = segment?.stations[stationIndex];
  return {
    segment: segmentIndex,
    station: stationIndex,
    section: segment?.section ?? null,
    action: station?.do ?? null,
    where: `第 ${segmentIndex + 1} 段${segment === undefined ? "" : ` ${segment.section}`} 第 ${stationIndex + 1} 站（${detail}）`,
  };
}

export function chapterLocation(detail: string): GateLocation {
  return { segment: null, station: null, section: null, action: null, where: `章节（${detail}）` };
}

export function pushProblem(
  context: GateContext,
  severity: GateSeverity,
  location: GateLocation,
  reason: string,
  candidates: readonly string[] = [],
): void {
  context.problems.push({
    severity,
    segment: location.segment,
    station: location.station,
    section: location.section,
    action: location.action,
    where: location.where,
    reason,
    candidates,
  });
}

/**
 * The simulated flags in the object shape `data/script`'s evaluator expects. A flag the plan
 * never set reads as 0, because a fresh game starts with every flag cleared; unknown conditions
 * still evaluate to “unknown” from the script IR itself.
 */
export function flagState(context: GateContext): Readonly<Record<string, number>> {
  const flags = Object.fromEntries(context.flags);
  return new Proxy(flags, {
    get(target, property, receiver) {
      if (typeof property === "string" && !(property in target)) return 0;
      return Reflect.get(target, property, receiver) as number;
    },
  });
}
