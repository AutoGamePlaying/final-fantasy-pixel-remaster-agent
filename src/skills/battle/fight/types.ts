/**
 * Battle execution loop types (task 14; control plan §4.6). The rule table decides what each
 * character does; this module only describes the loop's inputs, the small cross-turn state it
 * keeps explicitly, and what a finished fight reports. No I/O and no key presses live here.
 * Corresponds to docs/migration-plan.md §3 and §6 M5; migrated from the old repository's
 * engine/skills/battle.ts.
 */

import type { BattleUnit } from "../../../io/index.ts";
import type {
  BattleGap,
  BattleLog,
  BattleRecordEvent,
  BattleSkipped,
  BattleTurnInput,
  BattleSession,
  ElementLearner,
} from "../record/index.ts";
import type {
  Action,
  BattleCatalog,
  BattleSnapshot,
  Element,
  ElementKnowledge,
  InstinctOptions,
  StrategyRuntime,
} from "../rules/index.ts";

/** The user-facing line sink the old battle code passed around (`say`). */
export type Say = (line: string) => void;

/** One completed turn, for a caller watching the battle (records and table checks). */
export interface FightTurn extends BattleTurnInput {
  readonly target: string;
}

/** What act() decided and why, kept for the battle record. */
export interface ActDecision {
  readonly action: Action;
  readonly condition: string;
  /** Rule origin label, e.g. `对策 1` / `阶段「合翅膀」第 2 条` / `规则 3` / `兜底` (task 41). */
  readonly basis: string;
  /** The rule in Chinese, as describeRule / describeReaction wrote it. */
  readonly text: string;
  readonly skipped: readonly BattleSkipped[];
  readonly done: boolean;
  /** 11-05: this turn's `逃跑` (Flee) rule got the party out. */
  readonly fled?: boolean;
  readonly fledSeconds?: number;
}

/** What one elemental spell is expected to hit, remembered until the next menu reading. */
export interface ElementalCast {
  readonly element: Element;
  readonly name: string;
  readonly book: number | null;
  readonly slot: number;
  readonly beforeHp: number;
}

/**
 * The small state the old loop kept in local variables or on the Game: how often each actor
 * has acted, what was ordered from the bag, what the bag held at the start, the pending casts,
 * the last rows read and how long the menu has been idle. Passed explicitly instead.
 */
export interface FightState {
  readonly turns: string[];
  readonly learned: string[];
  readonly counts: Map<string, number>;
  /** Items ordered this battle: ATB queues commands before they act, so the bag still shows
   * them (10-20: three potions went where one was meant). */
  readonly ordered: Map<string, number>;
  readonly bag: Readonly<Record<string, number>>;
  readonly pending: ElementalCast[];
  idleSince: number;
  lastPlayers: readonly BattleUnit[];
  lastEnemies: readonly BattleUnit[];
}

/** Both sides of one battle reading, after the menu or the older sample fallback. */
export interface BattleRows {
  readonly players: readonly BattleUnit[];
  readonly enemies: readonly BattleUnit[];
}

/** What the loop needs to read a strategy snapshot and the record's legacy condition text. */
export interface ActContext {
  readonly snapshot: BattleSnapshot;
  /** The typed battle-menu rows, kept for element knowledge keyed by bestiary number. */
  readonly rows: BattleRows;
  readonly elements?: ElementKnowledge | null;
  readonly runtime?: StrategyRuntime;
  readonly instinct?: InstinctOptions;
}

export interface FightResult {
  readonly ok: boolean;
  readonly turns: readonly string[];
  readonly error?: string;
  /** What this battle learned about enemy elements, for the result text. */
  readonly learned: readonly string[];
  /** The last party and enemies read from the battle menu, for judging without another query. */
  readonly players: readonly BattleUnit[];
  readonly enemies: readonly BattleUnit[];
  /** Rules that kept hitting a missing item (task 41). */
  readonly gaps: readonly BattleGap[];
  /** 11-05: the party escaped; no result judging and no patch-up after it. */
  readonly fled?: boolean;
  readonly fledSeconds?: number;
}

/**
 * Let the caller watch the battle. `onTurn` must not await: the ATB keeps moving. The recorder
 * gets each turn as it is read. The tactician's live table rewrite and hold branch are not
 * migrated (docs/migration-plan.md §5).
 */
export interface FightOptions {
  onTurn?: (turn: FightTurn) => void;
  /** The live record this battle writes to; each turn is added as it is read. */
  record?: BattleSession;
  /** Bridge battle.act / battle.hit pushes for the strategy snapshot; the record supplies them. */
  events?: () => readonly BattleRecordEvent[];
  /** Task 104: timer flee and the emergency potion, from Config. */
  instinct?: InstinctOptions;
  /** Item and spell ids for the rule table (task 66); absent uses the FF5 default catalog. */
  catalog?: BattleCatalog;
}

/** Task 91's after-battle and pre-boss healing knobs (Config; the defaults are the request's). */
export interface PatchUpOptions {
  /** Heal anyone below this HP percentage (70 by default). */
  readonly hpTarget?: number;
  /** Keep at least this share of a caster's max MP (30 by default); 0 before a boss/save point. */
  readonly mpReservePercent?: number;
  /** Use a healing item only below this HP percentage (40 by default). */
  readonly itemHpPercent?: number;
  /** At a save point a tent/cottage may restore everyone, MP included. */
  readonly allowTent?: boolean;
}

/** 11-05 (go/explore flee): try to run before the rule table fights. */
export interface RegularOptions {
  readonly flee?: boolean;
}

/**
 * The old Game's battle hooks: the table in use for a map's monsters, where the result goes,
 * and what battles learned about enemy elements. The tactician's rewrite hook is not migrated.
 */
export interface BattleHooks {
  tableFor?: (mapId: number | null) => unknown;
  /** Which of the map's tables tableFor returned, 0-based; null when it is not a player table. */
  tableIndexFor?: (mapId: number | null) => number | null;
  /** Where battle records go (task 36); absent in tests that only drive the keys. */
  recorder?: BattleLog;
  report?: (mapId: number | null, verdict: string, detail: string) => string | Promise<string>;
  /** Task 82: the activity log sink for a refused item-cursor move after battle. */
  onIncident?: (message: string) => void;
  elements?: ElementLearner | null;
  /** Task 91: the after-battle HP/MP thresholds and reserve from Config. */
  heal?: PatchUpOptions;
  /** Task 104: the in-battle instinct knobs. */
  instinct?: InstinctOptions;
}

export interface FleeOptions {
  /** Close an open magic/item list before holding, when FLEE_CLOSE_MENU is tuned to true. */
  readonly closeMenu?: boolean;
}

export interface FleeResult {
  readonly fled: boolean;
  /** Seconds from the first hold to the battle scene ending. */
  readonly seconds: number;
  /** Why it did not escape; "" when it did. */
  readonly reason: string;
}
