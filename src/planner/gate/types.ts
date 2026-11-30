/**
 * Submit-gate result types for docs/migration-plan.md §2 principles 2–4 and §4 chapter plan.
 * The gate answers only what the game data can decide: a missing or ambiguous reference, an
 * object that cannot be reached, a story flag that cannot be set, a shop without the item, a
 * script without the option, or a skipped one-time reward. `退回` (reject) rejects the submission;
 * `警告` (warning) is either a real concern or `无法确认` (unverifiable) when export is incomplete.
 */

import type { FlagGraph, FlagState } from "../../data/index.ts";
import type { PlanStationAction } from "../../runner/index.ts";

export type GateSeverity = "退回" | "警告";

export interface GateProblem {
  readonly severity: GateSeverity;
  /** Zero-based segment index, or null for a chapter-level problem. */
  readonly segment: number | null;
  /** Zero-based station index, or null for segment/chapter-level problems. */
  readonly station: number | null;
  readonly section: string | null;
  readonly action: PlanStationAction | null;
  /** Chinese location, e.g. `第 1 段 Tule 第 3 站（open 宝箱 地图 501 旗标 11）`. */
  readonly where: string;
  readonly reason: string;
  /** Concrete alternatives, for example the cells of the real boss battle event. */
  readonly candidates: readonly string[];
}

export interface GateResult {
  /** A submission is acceptable only when no problem has severity `退回` (reject). */
  readonly ok: boolean;
  readonly problems: readonly GateProblem[];
  readonly blocking: number;
  readonly warnings: number;
}

export interface GateOptions {
  /**
   * The event flag graph, from `data/script`'s `loadFlagGraph` or a fixture. Without it story,
   * boss-binding and choice checks can only report `无法确认` (unverifiable) warnings.
   */
  readonly flagGraph?: FlagGraph;
  /** Flags the chapter starts with. Empty means a fresh game. */
  readonly initialFlags?: FlagState;
}
