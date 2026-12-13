/**
 * Walking model shared by the reader, session and planner (docs/game-split.md §1, §3.1 and §5
 * task B). Static geometry comes from data/world; every mutable value here belongs to one move.
 * Execution budgets, battle/story hooks and vehicle state deliberately belong to later tasks.
 */

import type {
  Cell,
  CellGrid,
  CellValue,
  GameData,
  LayeredGrid,
  MapJump,
  ObservedMove,
} from "../../data/index.ts";
import type { Collision, GameEntity, Position } from "../../io/index.ts";

export type MoveMode = "walk" | "ship" | "flying";

export interface PlanStart {
  readonly cell: Cell;
  /** Null asks the planner to use the collision reply's current layer. */
  readonly layer?: number | null;
}

export interface MoveOptions {
  /** Static game data the host loaded; the current map is looked up in it by id. */
  readonly data: GameData;
  readonly mode?: MoveMode;
  /** A hypothetical landing, used by reachability checks; defaults to the live position. */
  readonly start?: PlanStart;
  /** Bridge cells radius, at most 24 (default 24). */
  readonly worldRadius?: number;
  /** Total world windows read by one plan, including the player's (default 40). */
  readonly maxWorldWindows?: number;
  /** Live deviations and cuts for this move; omitted means a throwaway session. */
  readonly session?: MoveSession;
  /** Expected map id; a position elsewhere becomes map-mismatch instead of a route. */
  readonly expectedMapId?: number;
}

export interface ReadFeaturesOptions extends MoveOptions {
  /** World terrain is read toward this goal; omitted reads only the player's window. */
  readonly goal?: Cell;
}

export interface ReadPositionOptions {
  readonly timeoutMs?: number;
  readonly pollMs?: number;
  /** Identical, stationary reads required before a position is stable (default 2). */
  readonly stableReads?: number;
}

export interface PositionReady {
  readonly kind: "ready";
  readonly position: Position;
}

export interface PositionUnknown {
  readonly kind: "unknown";
  readonly reason: Extract<MoveUnknownReason, { readonly kind: "position-unreadable" }>;
  readonly position: Position | null;
}

export type ReadPositionResult = PositionReady | PositionUnknown;

export interface SessionCut {
  readonly mapId: number;
  readonly from: Cell;
  readonly to: Cell;
  /** Null is used only by unlayered world search; an unknown indoor layer never cuts every floor. */
  readonly layer: number | null;
  /** Confirmed cuts survive replans; unverified ones may be checked against a fresh live grid. */
  readonly confidence: "confirmed" | "unverified";
}

export interface LiveWorldGrid {
  readonly cells: Map<string, CellValue>;
  minX: number;
  maxX: number;
  minY: number;
  maxY: number;
  /**
   * The windows actually read. Bounds alone are not proof of coverage: after a far window the
   * rectangle between it and the first one is still unread (11-23: the drake plan stopped at
   * the south edge of the start window and a later window expanded the bounds over the gap).
   */
  known: {
    readonly minX: number;
    readonly maxX: number;
    readonly minY: number;
    readonly maxY: number;
  }[];
}

/** The latest live observations, never an atlas or a second persistent world model. */
export interface LiveMapGrid {
  readonly mapId: number;
  world: LiveWorldGrid | null;
  collision: Collision | null;
  entities: readonly GameEntity[];
  /** Latest indoor layered grid built from `collision` and `entities` for door-block checks. */
  grid?: LayeredGrid | null;
}

export interface MoveSession {
  readonly liveGrids: Map<number, LiveMapGrid>;
  readonly cuts: SessionCut[];
  readonly observations: Map<number, ObservedMove[]>;
  readonly movingGimmicks: Set<number>;
}

export interface BlockedStep {
  readonly mapId: number;
  readonly from: Cell;
  readonly to: Cell;
  readonly layer: number | null;
  readonly confidence?: "confirmed" | "unverified";
  /** Event/entrance refusals are timing information and are never converted into walls. */
  readonly target?: "floor" | "event" | "entrance";
}

interface MapFeaturesBase {
  readonly mapId: number;
  readonly position: Position;
  readonly start: PlanStart;
  readonly blocked: readonly Cell[];
  readonly entrances: readonly Cell[];
  readonly events: ReadonlySet<string>;
  readonly landings: readonly { readonly cell: Cell; readonly layer: number | null }[];
  readonly movingGimmick: boolean;
  readonly windowsRead: number;
}

export interface WorldMapFeatures extends MapFeaturesBase {
  readonly kind: "world";
  readonly grid: CellGrid;
}

export interface IndoorMapFeatures extends MapFeaturesBase {
  readonly kind: "indoor";
  readonly grid: LayeredGrid;
  readonly jumps: readonly MapJump[];
}

export type MoveMapFeatures = WorldMapFeatures | IndoorMapFeatures;

export interface MapFeaturesReady {
  readonly kind: "features";
  readonly features: MoveMapFeatures;
}

export interface MapFeaturesUnknown {
  readonly kind: "unknown";
  readonly mapId: number | null;
  readonly reason: MoveUnknownReason;
}

export type ReadMapFeaturesResult = MapFeaturesReady | MapFeaturesUnknown;

export type MoveUnknownReason =
  | { readonly kind: "position-unreadable"; readonly detail: string }
  | {
      readonly kind: "map-mismatch";
      readonly expected: number;
      readonly actual: number | null;
    }
  | {
      readonly kind: "cells-unreadable" | "collision-unreadable" | "entities-unreadable";
      readonly detail: string;
    }
  | { readonly kind: "static-map-missing"; readonly mapId: number; readonly detail: string }
  | { readonly kind: "start-outside-grid"; readonly start: Cell; readonly layer: number | null }
  | { readonly kind: "world-window-limit"; readonly windows: number }
  | { readonly kind: "incomplete-terrain"; readonly goal: Cell; readonly detail?: string };

export interface NoPathReason {
  readonly kind: "no-path";
  readonly goal: Cell;
  readonly closest: Cell;
}

export type MoveFailure = MoveUnknownReason | NoPathReason;

export type MoveStepKind = "walk" | "jump" | "conveyor" | "fall" | "layer";

export interface MoveStep {
  readonly cell: Cell;
  readonly layer: number | null;
  readonly kind: MoveStepKind;
}

interface MoveResultBase {
  readonly mapId: number | null;
  readonly goal: Cell;
  readonly windowsRead: number;
}

export interface PlannedMove extends MoveResultBase {
  readonly kind: "planned";
  /** Whether this map uses world terrain; walk execution uses the larger world time budget. */
  readonly world: boolean;
  /** Live event cells, so a refused step onto one stays timing evidence, not a wall. */
  readonly events: ReadonlySet<string>;
  /** Live GotoMap cells, for the same reason as `events`. */
  readonly entrances: ReadonlySet<string>;
  /** False for a partial world route toward a goal outside the terrain read so far. */
  readonly complete: boolean;
  readonly path: readonly MoveStep[];
  readonly cells: readonly Cell[];
  readonly dangers: readonly Cell[];
  readonly passages: readonly Cell[];
  readonly jumps: readonly MapJump[];
}

export interface UnreachableMove extends MoveResultBase {
  readonly kind: "unreachable";
  readonly world: boolean;
  readonly events: ReadonlySet<string>;
  readonly entrances: ReadonlySet<string>;
  readonly reason: NoPathReason;
}

export interface UnknownMove extends MoveResultBase {
  readonly kind: "unknown";
  readonly reason: MoveUnknownReason;
}

export type MoveResult = PlannedMove | UnreachableMove | UnknownMove;
export type Reachability = boolean | "unknown";
