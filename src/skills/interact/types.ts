/**
 * Interaction and evidence types (docs/game-split.md §2.3, §4 `skills/interact` and §5 task G).
 * The caller resolves a plan reference through data and passes the object's cell, kind and game
 * data ids; this module never looks an object up by display name. Results are discriminated
 * unions so control flow never parses Chinese text, and evidence is a structured list of what
 * actually changed between two snapshots.
 */

import type { Cell, GameData } from "../../data/index.ts";
import type { GameIO } from "../../io/index.ts";
import type { BattleHooks } from "../battle/fight/index.ts";
import type {
  BattleStepResult,
  MoveSession,
  NavigateOptions,
  WalkFailedEvent,
} from "../move/index.ts";
import type { StoryOutcome, StoryScene } from "../story/index.ts";

export type Facing = "Up" | "Down" | "Left" | "Right";

/**
 * What kind of object the plan points at. The kind decides which live entity proves presence and
 * whether the target is approached from beside it or stepped on. `trigger` is a step-on script
 * event (a boss trigger or exit event); `hiddenItem` is normally investigated in place. The
 * kind, not whether the target cell looks like a wall, comes from data (E:2640/2661); a solid
 * chest, NPC or mechanism is still interacted with from beside it.
 */
export type InteractionKind =
  | "chest"
  | "hiddenItem"
  | "npc"
  | "event"
  | "mechanism"
  | "restorePoint"
  | "savePoint"
  | "shop"
  | "trigger";

/**
 * A data-resolved interaction target. `name`/`content` are display text only; `entityId` and
 * `flagId` are the game data ids used to find the live object and read its save flag (P:104 /
 * G:9707: a boss or trigger is identified by its script/monster id, never by its display name).
 * Keeping a target text out of matching follows docs/migration-plan.md §2 items 2 and 4.
 */
export interface InteractionTarget {
  readonly kind: InteractionKind;
  readonly mapId: number;
  readonly cell: Cell;
  readonly entityId?: number | null;
  /** TreasureBox save flag id, when the data row has one. */
  readonly flagId?: number | null;
  readonly name?: string | null;
  readonly content?: string | null;
  /**
   * `accept_action_direction` from the map object: 1=player above, 2=right, 4=below, 8=left,
   * 15=any. Undefined means the caller did not resolve it; interact then reads the object from
   * `options.data`. Null means the exported value was unknown.
   */
  readonly acceptActionDirection?: number | null;
}

export interface InteractOptions {
  /** Static data the move planner reads; the target itself was already resolved from it. */
  readonly data: GameData;
  /** Adjacent (default) for objects, `on-target` for scripts/items investigated in place. */
  readonly approach?: "adjacent" | "on-target";
  readonly session?: MoveSession;
  readonly move?: Omit<NavigateOptions, "data" | "session">;
  /** Story paging used after the confirm (defaults to skills/story.advanceStory). */
  readonly story?: (io: GameIO) => Promise<StoryOutcome>;
  /** Test/host seam for a fight met on the way; passed through to navigate. */
  readonly fight?: (io: GameIO, hooks: BattleHooks) => Promise<BattleStepResult>;
  /** How many stand cells to try on different sides (default 4). */
  readonly maxStands?: number;
  /** Display-only progress lines. */
  readonly say?: (line: string) => void;
}

export interface FaceAndConfirmOptions {
  /** How long to wait for `pos.dir` to match before refusing to confirm (default 1.5 s). */
  readonly timeoutMs?: number;
  readonly pollMs?: number;
  /** Settle time after the direction before Enter (default 300 ms). */
  readonly settleMs?: number;
  /** Settle time after Enter so the game can open its dialog (default 150 ms). */
  readonly afterConfirmMs?: number;
}

export type FaceAndConfirmResult =
  | {
      readonly kind: "confirmed";
      readonly facing: Facing;
      readonly waitedMs: number;
      readonly detail: string;
    }
  | {
      readonly kind: "failed";
      readonly facing: Facing;
      readonly reason: "keys-failed" | "facing-timeout" | "position-unreadable";
      readonly detail: string;
    };

export interface ConfirmAgainResult {
  readonly kind: "pressed" | "failed";
  readonly detail: string;
}

export interface SnapshotPosition {
  readonly map: number | null;
  readonly cell: Cell | null;
  readonly state: string | null;
  readonly dir: string | null;
  readonly dialog: boolean;
  readonly battle: boolean;
}

/** One live entity reduced to the fields a switch, door or chest can change. */
export interface SnapshotEntity {
  readonly key: string;
  readonly id: number | null;
  readonly kind: string | null;
  readonly name: string | null;
  readonly cell: Cell | null;
  readonly active: boolean;
  /** Chest save flag read from the entity fallback; null when the bridge could not read it. */
  readonly opened: boolean | null;
  readonly script: number | null;
  readonly isAlreadyHit: boolean;
  readonly pos: Cell | null;
}

/**
 * Everything one action can change. A section is null when its read failed, which is unknown,
 * not an empty result (§7 item 8); `issues` keeps the failure text for the caller's diagnostics.
 */
export interface ActionSnapshot {
  readonly position: SnapshotPosition | null;
  readonly entities: ReadonlyMap<string, SnapshotEntity> | null;
  readonly items: ReadonlyMap<string, number> | null;
  readonly flags: ReadonlyMap<number, boolean | null> | null;
  readonly scene: StoryScene | null;
  readonly issues: readonly string[];
}

export interface EvidenceContext {
  /** Cell that was pressed/investigated; entity changes farther away are ignored. */
  readonly cell: Cell;
  readonly pages?: number;
  /** Maximum Manhattan distance for entity evidence (default 3). */
  readonly distance?: number;
}

export type EvidenceEffect =
  | {
      readonly kind: "chest-flag";
      readonly flagId: number;
      readonly before: boolean | null;
      readonly after: boolean | null;
      readonly detail: string;
    }
  | {
      readonly kind: "item-gained";
      readonly item: string;
      readonly count: number;
      readonly detail: string;
    }
  | {
      readonly kind: "item-lost";
      readonly item: string;
      readonly count: number;
      readonly detail: string;
    }
  | {
      readonly kind: "entity-changed";
      readonly change: "changed" | "appeared" | "gone";
      readonly entityId: number | null;
      readonly entityKind: string | null;
      readonly name: string | null;
      readonly cell: Cell | null;
      readonly detail: string;
    }
  | {
      readonly kind: "map-changed";
      readonly fromMap: number | null;
      readonly toMap: number | null;
      readonly fromCell: Cell | null;
      readonly toCell: Cell | null;
      readonly detail: string;
    }
  | {
      readonly kind: "position-changed";
      readonly fromCell: Cell | null;
      readonly toCell: Cell | null;
      readonly detail: string;
    }
  | {
      readonly kind: "dialog";
      readonly speaker: string | null;
      readonly lines: readonly string[];
      readonly playing: boolean;
      readonly detail: string;
    }
  | {
      readonly kind: "dialog-pages";
      readonly pages: number;
      readonly detail: string;
    }
  | {
      readonly kind: "choice";
      readonly choiceKind: "select" | "multiple";
      readonly options: readonly string[];
      readonly defaultIndex: number | null;
      readonly detail: string;
    }
  | {
      readonly kind: "battle";
      readonly boss: boolean;
      readonly enemies: readonly string[];
      readonly detail: string;
    }
  | { readonly kind: "shop"; readonly detail: string }
  | { readonly kind: "menu"; readonly detail: string }
  | {
      readonly kind: "scene-changed";
      readonly from: string | null;
      readonly to: string | null;
      readonly detail: string;
    };

/** A one-step-away interactive, used only to explain an action that changed nothing. */
export interface NearbyInteractive {
  readonly cell: Cell;
  readonly entityId: number | null;
  readonly entityKind: string | null;
  readonly name: string | null;
  readonly detail: string;
}

export type ChestState =
  | {
      readonly kind: "open" | "closed";
      readonly source: "flag" | "entity";
      readonly detail: string;
    }
  | {
      readonly kind: "unknown";
      readonly source: "flag" | "entity";
      readonly detail: string;
    };

interface InteractResultBase {
  readonly target: InteractionTarget;
  readonly effects: readonly EvidenceEffect[];
  readonly pages: number;
  readonly attempts: number;
  readonly detail: string;
}

/** The action did something that its evidence proves. */
export interface InteractDone extends InteractResultBase {
  readonly kind: "done";
}

/** The object was already in the requested state, e.g. its chest flag was already true. */
export interface InteractAlreadyDone extends InteractResultBase {
  readonly kind: "already-done";
}

export type InteractHandoffReason =
  "choice" | "shop" | "battle" | "menu" | "naming" | "gameover" | "title";

/** A scene that only the runner may handle; no answer, purchase or fight is chosen here. */
export interface InteractHandoff extends InteractResultBase {
  readonly kind: "handoff";
  readonly reason: InteractHandoffReason;
  readonly scene: StoryScene;
}

export interface InteractUncertain extends InteractResultBase {
  readonly kind: "uncertain";
  readonly reason: "no-effect" | "story-stuck" | "story-timeout" | "unexpected-scene";
  readonly nearby: readonly NearbyInteractive[];
}

export interface InteractFailed {
  readonly kind: "failed";
  readonly target: InteractionTarget;
  readonly reason:
    | "wrong-map"
    | "unreachable"
    | "target-missing"
    | "keys-failed"
    | "facing-failed"
    | "story-failed"
    | "story-stuck"
    | "story-timeout"
    | "field-help"
    | "unexpected-scene"
    | "read-failed";
  readonly detail: string;
  /** Structured walk failure diagnostics collected from failed stand approaches, if any. */
  readonly walkFailures?: readonly WalkFailedEvent[];
}

export type InteractResult =
  InteractDone | InteractAlreadyDone | InteractHandoff | InteractUncertain | InteractFailed;
