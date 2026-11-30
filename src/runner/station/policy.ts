/**
 * Station policy: which plan table a map uses, how many times a required station is retried,
 * and when an optional station is skipped (docs/game-split.md §3.5 `evaluateTurnBack`/
 * `healLogged`/`prepareBoss`/`maybeWorldSave`, §4 `runner/policy`, §5 task J and §7 item 5).
 * The chapter-level fallback (growth targets, recovery trips, boss re-tries) is task K; this
 * module only holds the small decisions one station/segment needs.
 */

import type { GameIO } from "../../io/index.ts";
import { createGameClient } from "../../io/index.ts";
import { defaultTable, type Strategy } from "../../skills/index.ts";
import type { PlanStation, SegmentPlan } from "../plan/index.ts";
import type { StationFailed, StationOutcome, StationPolicy } from "./types.ts";

export const DEFAULT_STATION_POLICY: StationPolicy = {
  retries: 2,
  skipOptional: true,
  retryDelayMs: 500,
  healBelowPct: 30,
};

/** The first plan table matching this map; an empty `maps` row covers the whole segment. */
export function battleTableForMap(segment: SegmentPlan, mapId: number | null): Strategy | null {
  if (mapId === null) return null;
  for (const row of segment.battle) {
    if (row.maps.length === 0 || row.maps.includes(mapId)) {
      return row.tables[0] ?? null;
    }
  }
  return null;
}

/** The boss plan table for an encounter group, if the segment wrote one. */
export function bossTablesForGroup(segment: SegmentPlan, groupId: number): readonly Strategy[] {
  return segment.bosses.find((boss) => boss.target.groupId === groupId)?.tables ?? [];
}

/** Which map table was chosen, for the battle log; null means the default table. */
export function battleTableIndexForMap(segment: SegmentPlan, mapId: number | null): number | null {
  if (mapId === null) return null;
  const row = segment.battle.findIndex(
    (battle) => battle.maps.length === 0 || battle.maps.includes(mapId),
  );
  return row < 0 ? null : row + 1;
}

/**
 * The default rule table is the old fallback, not a second plan: it is built from the party's
 * jobs and learned spells when no map row matched (docs/game-split.md §2.3 `planBattleEntry`).
 */
export async function defaultBattleTable(io: GameIO): Promise<unknown> {
  const sample = await createGameClient(io).sample();
  return defaultTable(sample.party);
}

/** The plan table for a map, else the party-derived default. */
export async function battleTableFor(
  io: GameIO,
  segment: SegmentPlan,
  mapId: number | null,
): Promise<{ readonly table: unknown; readonly source: "plan" | "default" }> {
  const planned = battleTableForMap(segment, mapId);
  if (planned !== null) return { table: planned, source: "plan" };
  return { table: await defaultBattleTable(io), source: "default" };
}

/** Whether `runSegment` should try this failure again. Never retries an optional skip. */
export function shouldRetry(
  station: PlanStation,
  result: StationOutcome,
  attempts: number,
  policy: StationPolicy,
): result is StationFailed {
  if (result.kind !== "failed" || !result.retryable) return false;
  if (station.optional) return false;
  return attempts <= Math.max(0, Math.trunc(policy.retries));
}

/**
 * `C:912`: a failed recovery before a station is a chapter-level problem, not the next
 * station's failure. Recording it as a policy warning keeps it from silently becoming a skip.
 * `C:1589`: a growth target the current story has not unlocked may be retried later, so its
 * failure stays retryable instead of closing the chapter.
 */
export function recoveryWarning(detail: string): string {
  return `站前恢复失败(这是章级问题,不算下一站失败):${detail}`;
}

/** Small pure lookup used by `runSegment` to report a station's display target. */
export function stationLabel(station: PlanStation): string {
  return `${station.do} ${station.target.kind}`;
}
