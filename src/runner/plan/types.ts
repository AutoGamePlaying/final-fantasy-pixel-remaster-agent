/**
 * Chapter plan v2: the model writes one rule file for a whole chapter and the runner executes it
 * without another model call. Station targets are game-data references, never free-form cells or
 * display names; data queries resolve the cell, trigger conditions and connectivity later.
 * Corresponds to docs/migration-plan.md §2 principles 3–4, §4 chapter plan, and M6/M7.
 */

import type { Strategy } from "../../skills/index.ts";

interface DisplayName {
  /** Human-readable label for panels and logs only. The runner never matches on this field. */
  readonly name?: string;
}

export type PlanCell = readonly [number, number];

/** `static/maps.json` and `files/maps/<mapId>.json` both contain exactly one row for this id. */
export interface MapReference extends DisplayName {
  readonly kind: "map";
  readonly mapId: number;
}

/**
 * One row in a map's `events` array. `file` is the event-layer filename including `.json`;
 * (mapId, file, entityId) is unique because entity ids are scoped to one layer of one map.
 */
export interface EventReference extends DisplayName {
  readonly kind: "event";
  readonly mapId: number;
  readonly file: string;
  readonly entityId: number;
}

/** One row in a map's `npcs` array, keyed like an event but resolved in `npcs`, not `events`. */
export interface NpcReference extends DisplayName {
  readonly kind: "npc";
  readonly mapId: number;
  readonly file: string;
  readonly entityId: number;
}

/** A non-hidden row in `chests`; (mapId, flagId) identifies its treasure flag and cell. */
export interface ChestReference extends DisplayName {
  readonly kind: "chest";
  readonly mapId: number;
  readonly flagId: number;
}

/**
 * One row in `hiddenItems`. Flagged rows resolve by (mapId, flagId); the twelve unflagged FF5
 * rows resolve by (mapId, cell), adding contentId only when several rewards share that cell.
 * Array indexes are deliberately excluded: reordering an export must not silently change a plan.
 */
export interface HiddenItemReference extends DisplayName {
  readonly kind: "hiddenItem";
  readonly mapId: number;
  readonly flagId?: number;
  readonly cell?: PlanCell;
  readonly contentId?: number;
}

/** One row in `static/shops.json`; `shopId` also joins clerks to their stock. */
export interface ShopReference extends DisplayName {
  readonly kind: "shop";
  readonly shopId: number;
}

/**
 * One encounter group in `static/encounters.json`. Repeated area/weight rows are one logical
 * group; `groupId` uniquely determines `monsterIds`. Script queries find where it is triggered.
 */
export interface BossReference extends DisplayName {
  readonly kind: "boss";
  readonly groupId: number;
}

/**
 * Resolve in `exits` by (mapId, cell). Add toMap when one cell leads to several maps, then
 * toPoint when those rows also share toMap. No array index: export reordering must be harmless.
 */
export interface ExitReference extends DisplayName {
  readonly kind: "exit";
  readonly mapId: number;
  readonly cell: PlanCell;
  readonly toMap?: number;
  readonly toPoint?: number;
}

/** Resolve in `savePoints` by (mapId, cell), unique throughout FF5; no export-order index. */
export interface SavePointReference extends DisplayName {
  readonly kind: "savePoint";
  readonly mapId: number;
  readonly cell: PlanCell;
}

/** Resolve in `restorePoints` by (mapId, cell), unique throughout FF5; no objectType is needed. */
export interface RestorePointReference extends DisplayName {
  readonly kind: "restorePoint";
  readonly mapId: number;
  readonly cell: PlanCell;
}

export type StationTarget =
  | MapReference
  | EventReference
  | NpcReference
  | ChestReference
  | HiddenItemReference
  | ShopReference
  | BossReference
  | ExitReference
  | SavePointReference
  | RestorePointReference;

export type PlanStationAction =
  "story" | "open" | "move" | "grind" | "heal" | "save" | "talk" | "buy" | "choose" | "boss";

export interface GrindUntil {
  /** Bestiary book ids shown by the facts sheet and old chapter-plan format. */
  readonly bestiary?: readonly number[];
  /** Magic content ids from `static/magic.json`, not localized names. */
  readonly blueMagic?: readonly number[];
  readonly battles?: number;
  readonly minutes?: number;
}

/** One line bought inside an already-resolved shop station; the station target is the shop. */
export interface PlanPurchase {
  readonly item: string;
  readonly count: number;
}

/**
 * One departure purchase: the item, its count and the shop that sells it. The optional clerk
 * is the exact NPC to walk to when the shop has several; without it any clerk of the shop is
 * acceptable. The converter fills both only when the old plan or game data makes it unique.
 */
export interface PlanPrepPurchase extends PlanPurchase {
  readonly shop: ShopReference;
  readonly clerk?: NpcReference;
}

export interface PlanStation {
  /** Zero-based and contiguous within the segment. */
  readonly index: number;
  readonly target: StationTarget;
  readonly do: PlanStationAction;
  readonly why?: string;
  /** `choose`: a zero-based option index or its exact text. */
  readonly choose?: number | string;
  readonly until?: GrindUntil;
  readonly items?: readonly PlanPurchase[];
  readonly optional?: boolean;
  readonly book?: { readonly section: string; readonly index: number };
}

export interface PlanPrep {
  readonly jobs: readonly {
    readonly member: string;
    readonly job: string;
    readonly abilities?: readonly string[];
  }[];
  readonly equip: "optimize" | "keep";
  readonly buy: readonly PlanPrepPurchase[];
  readonly rows: readonly { readonly member: string; readonly row: "front" | "back" }[];
}

export interface PlanBattle {
  /** Empty means every map in the segment. */
  readonly maps: readonly number[];
  /** One to three strategy 2.0 tables, tried in order. */
  readonly tables: readonly Strategy[];
}

export interface PlanBoss {
  readonly target: BossReference;
  readonly healFirst: boolean;
  /**
   * The exact save point to use before the fight, or null when the plan does not save first.
   * The executor never picks a nearby point on its own.
   */
  readonly saveFirst: SavePointReference | null;
  readonly tables: readonly Strategy[];
  readonly notes?: string;
}

export interface PlanTurnBack {
  readonly when: string;
  /** A chapter never calls the model again, so v2 has no `replan` outcome. */
  readonly then: "heal-and-continue";
}

export interface PlanDroppedStation {
  readonly target: StationTarget;
  readonly do: PlanStationAction;
  readonly why: string;
}

export interface SegmentPlan {
  readonly version: 2;
  /** Zero-based and contiguous within the chapter; growth and progress use the same index. */
  readonly index: number;
  readonly section: string;
  readonly goal: string;
  readonly prep: PlanPrep;
  readonly stations: readonly PlanStation[];
  readonly battle: readonly PlanBattle[];
  readonly bosses: readonly PlanBoss[];
  readonly turnBack: readonly PlanTurnBack[];
  readonly notes?: string;
  readonly dropped?: readonly PlanDroppedStation[];
}

export interface ChapterGrowthTarget {
  /** Zero-based segment index before which code grinds until the targets hold. */
  readonly before: number;
  readonly level?: number;
  readonly gil?: number;
  readonly where: MapReference;
  readonly why: string;
  readonly maxMinutes: number;
}

export interface ChapterFallback {
  readonly retries: number;
  readonly bossLost: {
    readonly levels: number;
    readonly where: MapReference | null;
    readonly tries: number;
  };
  readonly skipOptional: boolean;
  readonly healBelowPct: number;
}

export type ChapterSkipped =
  | {
      readonly kind: "bestiary";
      readonly monsterId: number;
      readonly name?: string;
      readonly why: string;
    }
  | {
      readonly kind: "blueMagic";
      readonly contentId: number;
      readonly name?: string;
      readonly why: string;
    }
  | { readonly kind: "hidden"; readonly target: HiddenItemReference; readonly why: string }
  | { readonly kind: "chest"; readonly target: ChestReference; readonly why: string }
  | { readonly kind: "shop"; readonly target: ShopReference; readonly why: string }
  | { readonly kind: "boss"; readonly target: BossReference; readonly why: string };

export interface ChapterPlan {
  readonly version: 2;
  readonly chapter: number;
  readonly goal: string;
  /**
   * The main-story event whose flag writes prove this chapter's goal. Required for execution;
   * optional in the TypeScript shape only so the v1 converter can report an old plan's omission.
   */
  readonly endEvent?: EventReference;
  readonly segments: readonly SegmentPlan[];
  readonly growth: readonly ChapterGrowthTarget[];
  readonly fallback: ChapterFallback;
  readonly skipped?: readonly ChapterSkipped[];
  readonly notes?: string;
}

export type PlanExceptionKind =
  | "unreachable"
  | "boss-lost"
  | "gameover"
  | "story-choice"
  | "stuck"
  | "turn-back"
  | "invalid"
  | "other";

export type ChapterStationStatus = "pending" | "current" | "done" | "failed" | "skipped";

export interface ChapterProgress {
  readonly game: string;
  readonly chapter: number;
  /** Distinguishes the executed plan from a newer submitted revision of the same chapter. */
  readonly goal: string;
  readonly revision: number;
  readonly startedAt: string;
  readonly updatedAt: string;
  readonly finishedAt: string | null;
  readonly status: "running" | "done" | "exception" | "blocked" | "aborted";
  readonly segment: number;
  readonly segments: readonly {
    readonly section: string;
    readonly stations: readonly {
      readonly index: number;
      /**
       * Resume pairs stations by target+do in order, using each old station once. A revised
       * station count must not make an unrelated completed station look finished.
       */
      readonly target: StationTarget;
      readonly do: PlanStationAction;
      readonly status: ChapterStationStatus;
      /** 11-11: blanket done notes and empty notes are not trusted when resuming after a crash. */
      readonly note: string;
    }[];
  }[];
  readonly fallbacks: readonly string[];
  readonly previousException: {
    readonly kind: PlanExceptionKind;
    readonly detail: string;
  } | null;
  readonly blockedText?: string;
}
