/**
 * One-station execution results and the station context (docs/game-split.md §4 `runner`,
 * §5 task J, §7 items 1, 4, 5, 6 and 8). The runner owns the verse of the chapter tree:
 * `runStation` dispatches one plan station to the existing skills, `runSegment` walks the
 * stations in plan order, and `prepareSegment` does the departure preparation. Results are
 * discriminated unions, never Chinese text that another layer parses, and every "done" carries
 * evidence read from the game.
 */

import type { Cell, FlagGraph, GameData } from "../../data/index.ts";
import type { GameIO } from "../../io/index.ts";
import type {
  BattleHooks,
  BattleLog,
  MoveSession,
  StoryChoice,
  Strategy,
} from "../../skills/index.ts";
import type { RunLogSink } from "../log.ts";
import type { ChapterFallback, PlanStation, SegmentPlan } from "../plan/index.ts";

/** Why a station could not be executed. The strings are stable; details are display text. */
export type StationFailureReason =
  | "target-unresolved"
  | "wrong-map"
  | "unreachable"
  | "no-path"
  | "move-failed"
  | "interact-failed"
  | "no-effect"
  | "battle-failed"
  | "boss-lost"
  | "story-failed"
  | "choice-failed"
  | "save-failed"
  | "heal-failed"
  | "buy-failed"
  | "grind-failed"
  | "growth-incomplete"
  | "invalid-station"
  | "read-failed"
  | "station-error";

/** A scene the station must hand back instead of deciding it (game over, plan gap, menu). */
export type StationHandlingNeed =
  "gameover" | "title" | "loading" | "menu" | "shop" | "unanswered-choice" | "off-plan";

export type StationEvidenceKind =
  | "chest"
  | "item"
  | "battle"
  | "position"
  | "map"
  | "dialog"
  | "choice"
  | "save"
  | "heal"
  | "buy"
  | "job"
  | "equipment"
  | "menu";

/** One fact read from the game that proves the station reached its goal. */
export interface StationEvidence {
  readonly kind: StationEvidenceKind;
  readonly detail: string;
}

export interface StationDone {
  readonly kind: "done";
  readonly evidence: readonly StationEvidence[];
  readonly detail: string;
}

/** The requested state already held, e.g. a chest was open before the station ran. */
export interface StationAlreadyDone {
  readonly kind: "already-done";
  readonly evidence: readonly StationEvidence[];
  readonly detail: string;
}

/** An optional station that could not be done; `runSegment` continues with the next station. */
export interface StationSkipped {
  readonly kind: "skipped";
  readonly reason: StationFailureReason;
  readonly detail: string;
}

export interface StationFailed {
  readonly kind: "failed";
  readonly reason: StationFailureReason;
  readonly detail: string;
  readonly retryable: boolean;
}

export interface StationNeedsHandling {
  readonly kind: "needs-handling";
  readonly need: StationHandlingNeed;
  readonly detail: string;
  readonly evidence: readonly StationEvidence[];
  /** The visible options when `need` is `unanswered-choice`. */
  readonly choice?: StoryChoice;
}

export type StationOutcome =
  StationDone | StationAlreadyDone | StationSkipped | StationFailed | StationNeedsHandling;

export interface StationPolicy {
  /** Retries for a required station whose failure says it is retryable (default 2). */
  readonly retries: number;
  /** Skip an optional station after its first failure instead of retrying it. */
  readonly skipOptional: boolean;
  /** Fake-clock pause before a retry. */
  readonly retryDelayMs: number;
  /** Below this party HP percentage the chapter layer should consider healing (plan fallback). */
  readonly healBelowPct: number;
}

/**
 * A segment's battle rules for the walking/battle steps. `tables` are the plan's per-map tables;
 * `defaultTable` is consulted only when no map row matches, never in place of one
 * (docs/game-split.md §2.3 `planBattleEntry`/`battleTableFor`).
 */
export interface BattleRules {
  readonly tables: readonly {
    readonly maps: readonly number[];
    readonly tables: readonly Strategy[];
  }[];
  readonly bossTables: readonly {
    readonly groupId: number;
    readonly tables: readonly Strategy[];
  }[];
}

export interface RunnerContext {
  readonly io: GameIO;
  readonly data: GameData;
  /** The script flag graph; boss groups and deep battle continuations are resolved from it. */
  readonly graph?: FlagGraph | null;
  /** Per-battle records; absent means the host did not wire the battle log. */
  readonly battles?: BattleLog | null;
  /** Structured run log; a failed append is the logger's problem, never a station failure. */
  readonly log: RunLogSink;
  readonly policy: StationPolicy;
  /** One move session per segment; live cuts and observations stay scoped to this run. */
  readonly session: MoveSession;
  readonly chapter?: number | null;
  /** Display-only progress lines. */
  readonly say?: (line: string) => void;
}

export interface StationContext extends RunnerContext {
  readonly segment: SegmentPlan;
}

export interface StationRun {
  readonly station: PlanStation;
  readonly result: StationOutcome;
  readonly attempts: number;
}

export interface PrepareAction {
  readonly kind: "menu" | "job" | "equipment" | "buy" | "rows";
  readonly ok: boolean;
  readonly detail: string;
  readonly evidence: readonly StationEvidence[];
}

export interface PrepareOutcome {
  readonly kind: "done" | "partial" | "skipped";
  readonly actions: readonly PrepareAction[];
  readonly warnings: readonly string[];
}

export type SegmentOutcome =
  | {
      readonly kind: "done";
      readonly prep: PrepareOutcome;
      readonly stations: readonly StationRun[];
    }
  | {
      readonly kind: "failed";
      readonly prep: PrepareOutcome;
      readonly stations: readonly StationRun[];
      readonly failed: StationRun;
    }
  | {
      readonly kind: "needs-handling";
      readonly prep: PrepareOutcome;
      readonly stations: readonly StationRun[];
      readonly needs: StationRun;
    };

/** What an approaching action needs from the station layer. */
export interface ApproachOptions {
  readonly kind: "normal" | "boss";
  readonly battle?: BattleHooks;
  readonly bossTables?: readonly Strategy[];
}

/** Evidence helper shared by the station modules. */
export function evidence(kind: StationEvidenceKind, detail: string): StationEvidence {
  return { kind, detail };
}

export function failure(
  reason: StationFailureReason,
  detail: string,
  retryable = false,
): StationFailed {
  return { kind: "failed", reason, detail, retryable };
}

export function skipped(reason: StationFailureReason, detail: string): StationSkipped {
  return { kind: "skipped", reason, detail };
}

export function done(evidenceRows: readonly StationEvidence[], detail: string): StationDone {
  return { kind: "done", evidence: evidenceRows, detail };
}

export function alreadyDone(
  evidenceRows: readonly StationEvidence[],
  detail: string,
): StationAlreadyDone {
  return { kind: "already-done", evidence: evidenceRows, detail };
}

export function needsHandling(
  need: StationHandlingNeed,
  detail: string,
  evidenceRows: readonly StationEvidence[] = [],
  choice?: StoryChoice,
): StationNeedsHandling {
  return {
    kind: "needs-handling",
    need,
    detail,
    evidence: evidenceRows,
    ...(choice === undefined ? {} : { choice }),
  };
}

/** Build the segment's map tables from the plan; no model, no second rule syntax. */
export function battleRulesOf(segment: SegmentPlan): BattleRules {
  return {
    tables: segment.battle.map((row) => ({ maps: row.maps, tables: row.tables })),
    bossTables: segment.bosses.map((row) => ({
      groupId: row.target.groupId,
      tables: row.tables,
    })),
  };
}

/**
 * The fallback block is the only source of retry/skip policy. The chapter layer may override
 * it, but the station layer never invents a second default in a different place.
 */
export function policyFromFallback(fallback: ChapterFallback): StationPolicy {
  return {
    retries: Math.max(0, Math.trunc(fallback.retries)),
    skipOptional: fallback.skipOptional,
    retryDelayMs: 500,
    healBelowPct: fallback.healBelowPct,
  };
}

/** Resolved object plus the cell the plan referenced; used by logging and approach code. */
export interface ResolvedLocation {
  readonly mapId: number;
  readonly cell: Cell | null;
}
