/**
 * Battle record shapes (task 36): one JSON line per battle under runDir(), the live battle kept
 * in memory for the sidebar, and the last 30 records as summaries. The record says which table
 * fought the battle, every rule hit and skipped rule, and the HP/MP/status changes each turn
 * saw, so a wipe can be explained without reading probe logs afterwards. Corresponds to
 * docs/migration-plan.md §6 M5; migrated from the old repository's engine/battle-record.ts.
 *
 * Data comes from the battle menu the battle loop already reads; nothing here queries a bridge.
 * The bridge may later push enemy actions as `events`; the shape is fixed now and the array
 * stays empty until then.
 */

/** One enemy or party member as the battle menu showed it; `hp` etc. are the starting readings. */
export interface BattleUnit {
  readonly name: string;
  readonly id: number | null;
  /** Bestiary number, when the bridge sent one (0.6.9+); old records may lack it. */
  readonly book?: number | null;
  readonly maxHp: number;
  readonly hp: number;
  readonly mp: number | null;
  readonly status: readonly string[];
  readonly boss: boolean;
}

export type BattleResult = "ok" | "hard" | "wipe" | "timeout";

export const RESULT_TEXT: Readonly<Record<BattleResult, string>> = {
  ok: "赢",
  hard: "吃力",
  wipe: "全灭",
  timeout: "超时",
};

/** Which table fought the battle: a map's numbered table, the boss table, or a fallback. */
export type BattleTable =
  | {
      readonly kind: "map";
      readonly mapId: number | null;
      readonly table: number | null;
    }
  | { readonly kind: "default"; readonly mapId: number | null }
  | { readonly kind: "boss"; readonly mapId: number | null }
  | { readonly kind: "manual"; readonly mapId: number | null };

/** A condition as it read at that turn, e.g. `ally.hp_pct(38) < 50`; "" for the fallback. */
export interface BattleSkipped {
  readonly rule: number;
  readonly condition: string;
  readonly why: string;
  /** Rule origin label, e.g. `对策 1` / `阶段「合翅膀」第 2 条` / `规则 3` (task 41); absent on older records. */
  readonly basis?: string;
  /** The rule in Chinese. */
  readonly text?: string;
}

/** What the battle loop hands the session for one completed turn. */
export interface BattleTurnInput {
  readonly actor: string;
  readonly rule: number;
  readonly condition: string;
  /** Which reaction / phase rule / fallback was used (task 41). */
  readonly basis?: string;
  /** The rule in Chinese, as describeRule / describeReaction wrote it. */
  readonly text?: string;
  readonly skipped: readonly BattleSkipped[];
  readonly command: string;
  readonly ability: string;
  readonly targetName: string;
  readonly done: string;
  /** The item actually used, already resolved from the bag name; null for other actions. */
  readonly item: string | null;
  readonly beforeEnemies: readonly BattleUnit[];
  readonly afterEnemies: readonly BattleUnit[];
  readonly beforePlayers: readonly BattleUnit[];
  readonly afterPlayers: readonly BattleUnit[];
}

/** Field changes of one unit in one turn; a field is absent when it did not change. */
export interface UnitChange {
  readonly side: "party" | "enemy";
  readonly name: string;
  readonly id: number | null;
  readonly hp?: { readonly from: number; readonly to: number };
  readonly mp?: { readonly from: number; readonly to: number };
  readonly status?: {
    readonly from: readonly string[];
    readonly to: readonly string[];
  };
}

export interface BattleTurnRecord {
  /** Seconds since the battle started, one decimal. */
  readonly at: number;
  readonly actor: string;
  /** 1-based rule that chose the action; 0 for the fallback attack. */
  readonly rule: number;
  readonly condition: string;
  /** Rule origin label, e.g. `对策 1` / `阶段「合翅膀」第 2 条` / `规则 3` / `兜底`; absent on older records. */
  readonly basis?: string;
  /** The rule in Chinese; absent on older records. */
  readonly text?: string;
  readonly action: string;
  readonly target: string;
  readonly item: string | null;
  readonly done: string;
  readonly skipped: readonly BattleSkipped[];
  readonly changes: readonly UnitChange[];
}

export interface BattleRuleHit {
  readonly actor: string;
  readonly rule: number;
  readonly count: number;
}

export interface BattleSummary {
  readonly rules: readonly BattleRuleHit[];
  readonly items: Readonly<Record<string, number>>;
  /** HP lost by the party this battle, as a positive number. */
  readonly damageTaken: number;
  /** HP lost by enemies this battle, as a positive number. */
  readonly damageDealt: number;
  /** Rules whose item ran out at least twice; absent on records from before task 41. */
  readonly gaps?: readonly BattleGap[];
}

/**
 * A bridge push folded into the battle record (task 40, bridge 0.13): `battle.act` when an
 * action starts and `battle.hit` for each target it settles. The record keeps both so the
 * live timeline can show the enemy's actions between the party's turns and mark counters.
 */
export interface BattleRecordEvent {
  /** Seconds since the battle started. */
  readonly at: number;
  readonly kind: "battle.act" | "battle.hit";
  readonly actor: string;
  readonly action: string;
  readonly target: string;
  /** Hit type / conditions, already one short Chinese line. */
  readonly detail?: string;
  readonly counter: boolean;
  /** HP/MP number from `battle.hit`; positive values, sign chosen by `heal`. */
  readonly value: number | null;
  readonly heal: boolean;
  /** Whether the action was magic, for strategy `used(any_magic)` (task 41). */
  readonly magic?: boolean;
}

/** A rule skipped twice because its item ran out (task 41); shown in the record and the result. */
export interface BattleGap {
  readonly item: string;
  readonly held: number;
  readonly basis: string;
  readonly skips: number;
}

export interface BattleRewrite {
  readonly reason: string;
  readonly ok: boolean;
  readonly summary: string;
}

export interface BattleRecord {
  readonly id: number;
  readonly game: string;
  readonly startedAt: string;
  readonly endedAt: string;
  readonly mapId: number | null;
  readonly mapName: string;
  readonly kind: "regular" | "boss";
  readonly enemies: readonly BattleUnit[];
  readonly table: BattleTable;
  readonly rewrites: readonly BattleRewrite[];
  readonly result: BattleResult;
  readonly detail: string;
  readonly seconds: number;
  readonly turns: readonly BattleTurnRecord[];
  readonly summary: BattleSummary;
  readonly events: readonly BattleRecordEvent[];
}

export interface BattleStart {
  readonly mapId: number | null;
  readonly mapName: string;
  readonly boss: boolean;
  readonly enemies: readonly BattleUnit[];
  readonly party: readonly BattleUnit[];
  readonly table: BattleTable;
  readonly startedAt?: string;
  readonly startedMs?: number;
}

export interface BattleUnitView {
  readonly name: string;
  readonly idText: string;
  readonly hp: number;
  readonly maxHp: number;
  readonly hpText: string;
  readonly mpText: string;
  readonly statusText: string;
}

export interface BattleTurnView {
  readonly atText: string;
  readonly line: string;
  readonly basis: string;
  readonly skippedText: string;
}

export interface BattleEventView {
  readonly atText: string;
  readonly line: string;
  readonly counter: boolean;
}

export interface BattleLiveView {
  readonly id: number;
  readonly title: string;
  readonly enemies: readonly BattleUnitView[];
  readonly party: readonly BattleUnitView[];
  readonly turns: readonly BattleTurnView[];
  /** Enemy pushes, interleaved with `turns` by the page's timeline. */
  readonly events: readonly BattleEventView[];
}

export interface BattleSummaryView {
  readonly id: number;
  readonly atText: string;
  readonly line: string;
  readonly result: BattleResult;
  readonly resultText: string;
  readonly seconds: number;
}

export interface BattleRecordView {
  readonly id: number;
  readonly title: string;
  readonly result: BattleResult;
  readonly resultText: string;
  readonly tableText: string;
  readonly summaryText: string;
  readonly turns: readonly BattleTurnView[];
  readonly events: readonly BattleEventView[];
  readonly hits: readonly string[];
}

/** One rule's hit/skip counts for one map table, keyed by `actor\0rule` (1-based). */
export interface RuleStat {
  readonly hits: number;
  readonly skips: readonly { readonly why: string; readonly count: number }[];
}
