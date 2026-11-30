/**
 * Cross-map travel types (docs/game-split.md §1 `travelMaxHops`/`travelMaxMinutes`, §2.2
 * `goCell`/`isExitCell`/`worldEntrance`/`planTravelOptions`, §3.2 `skills/travel.ts`, §4
 * `skills/travel` and §5 task H). Static connectivity always comes from data; only the
 * observations of one trip are mutable.
 */

import type { Cell, FlagState, GameData, ScriptMapEdge, WorldMode } from "../../data/index.ts";
import type { GameIO, Vehicle } from "../../io/index.ts";
import type { BattleHooks } from "../battle/fight/index.ts";
import type { InteractHandoff } from "../interact/index.ts";
import type { MoveSession, NavigateOptions, NavigateResult, RideOutcome } from "../move/index.ts";
import type { StoryChoice } from "../story/index.ts";

/** The old `travelMaxHops` default: a route longer than this is not a maze any more. */
export const DEFAULT_TRAVEL_MAX_HOPS = 12;
/** The old `travelMaxMinutes` default: one map-travel call's wall-clock budget. */
export const DEFAULT_TRAVEL_MAX_MINUTES = 10;
/**
 * 11-24 live (task 99): max mid-walk event-map cutscenes (e.g. map 578 camp scene) settled and
 * replanned within one travel trip before failing explicitly.
 */
export const DEFAULT_TRAVEL_MAX_STORY_REDIRECTS = 3;

export interface TravelLimits {
  readonly maxHops: number;
  readonly maxMinutes: number;
  readonly maxStoryRedirects?: number;
}

/** One explicit default, instead of the old Game fields. */
export const DEFAULT_TRAVEL_LIMITS: TravelLimits = {
  maxHops: DEFAULT_TRAVEL_MAX_HOPS,
  maxMinutes: DEFAULT_TRAVEL_MAX_MINUTES,
  maxStoryRedirects: DEFAULT_TRAVEL_MAX_STORY_REDIRECTS,
};

/** Where an exit or lift actually put the party, on which floor (old task 75). */
export interface ObservedLanding {
  readonly cell: Cell;
  readonly layer: number | null;
}

/**
 * A caller-supplied lift/lift-like map change. Script-driven ChangeMap edges now come from
 * data/script and travel through `TravelOptions.scriptEdges`; this type stays for gimmicks the
 * data layer does not export.
 */
export interface TravelRide {
  readonly from: number;
  readonly to: number;
  readonly cell: Cell;
  readonly direction: string;
  readonly press?: Cell;
  readonly landing: Cell | null;
  readonly landingLayer: number | null;
}

/** One edge of a planned map path, before it is executed. */
export interface MapHop {
  readonly from: number;
  /** Where the data says this exit or lift leads. */
  readonly to: number;
  readonly cell: Cell;
  readonly kind: "exit" | "ride" | "script";
  readonly name: string;
  /** The single vehicle the entrance requires; null when walking is allowed or unrepresentable. */
  readonly requiredMode: WorldMode | null;
  /**
   * The exit object's full `target_transportation_ids` allow-list, mapped to travel modes.
   * Absent for an object without a list. `["walk"]` means the party must be on foot.
   */
  readonly allowedModes?: readonly WorldMode[];
  /**
   * The vehicle the exit script puts the party on before `ChangeMap` (`vehicleAfterExit`).
   * It predicts how the next hop travels, not whether this one can be entered.
   */
  readonly afterMode: WorldMode | null;
  /** The static landing, or null when the data could not resolve one. */
  readonly landing: Cell | null;
  readonly landingLayer: number | null;
  /** False when the data could not prove the last landing reaches the goal. */
  readonly verified: boolean;
  readonly direction?: string;
  readonly press?: Cell;
  /** How a script edge starts: walk onto the object, or stand beside it and confirm. */
  readonly trigger?: "step" | "interact";
  /** The data/script edge id, used to key the landing observed on this trip. */
  readonly scriptId?: number;
}

/** One map change that really happened. */
export interface TravelHop {
  readonly from: number;
  /** Where the data said it would lead. */
  readonly to: number;
  /** Where the game actually put the party. */
  readonly actual: number;
  readonly cell: Cell;
  readonly kind: "exit" | "ride" | "script";
  readonly landing: Cell | null;
  readonly landingLayer: number | null;
  readonly changed: boolean;
  readonly direction?: string;
  readonly press?: Cell;
  readonly trigger?: "step" | "interact";
}

export type TravelBlockedReason =
  | "unreachable"
  | "no-map-change"
  | "walk-failed"
  | "ride-failed"
  | "wrong-landing"
  | "no-vehicle"
  | "repeated";

/** An edge that failed in this trip only; never written to a persistent file (§7 item 3). */
export interface TravelBlocked {
  readonly from: number;
  readonly cell: Cell;
  readonly to: number;
  readonly kind: "exit" | "ride" | "script";
  readonly reason: TravelBlockedReason;
  readonly detail: string;
}

export type TravelStop =
  | { readonly kind: "arrived" }
  | { readonly kind: "position-unknown"; readonly detail: string }
  | {
      readonly kind: "no-path";
      readonly detail: string;
      readonly gaps: readonly string[];
    }
  | { readonly kind: "hop-limit"; readonly maxHops: number }
  | { readonly kind: "time-limit"; readonly maxMinutes: number }
  | {
      readonly kind: "vehicle";
      readonly mode: WorldMode | null;
      readonly detail: string;
    }
  | { readonly kind: "vehicle-state"; readonly detail: string }
  | {
      readonly kind: "story";
      readonly state: string;
      readonly detail: string;
      readonly choice?: StoryChoice;
    }
  | {
      /** An examined script edge opened a choice/shop/battle; the caller handles it, not travel. */
      readonly kind: "interact-handoff";
      readonly handoff: InteractHandoff;
    }
  | { readonly kind: "battle-failed"; readonly detail: string }
  | {
      readonly kind: "wrong-landing";
      readonly mapId: number;
      readonly cell: Cell;
      readonly goal: Cell;
      readonly detail: string;
    }
  | { readonly kind: "repeated-route"; readonly detail: string };

export interface TravelResult {
  readonly kind: "arrived" | "blocked" | "unknown";
  readonly reached: boolean;
  readonly mapId: number | null;
  readonly cell: Cell | null;
  readonly hops: readonly TravelHop[];
  readonly blocked: readonly TravelBlocked[];
  readonly stop: TravelStop;
  /** Chinese display text; control flow uses `kind`/`stop`, never this line. */
  readonly detail: string;
  /** Data notes from planning, e.g. conditional script edges skipped without flags. */
  readonly notes?: readonly string[];
}

/** The vehicle reply plus whether this bridge can answer it at all. */
export interface VehicleTable {
  /** False at the title screen or while a save is loading. */
  readonly ready: boolean;
  /** False when the bridge has no `vehicles` op; callers keep the walking default. */
  readonly available: boolean;
  readonly list: readonly Vehicle[];
  /** Why the query failed, for the report; null when it succeeded. */
  readonly detail: string | null;
}

export type TravelWalk = (
  io: GameIO,
  goal: Cell,
  options: NavigateOptions,
) => Promise<NavigateResult>;

export type TravelRideAction = (io: GameIO, cell: Cell, direction: string) => Promise<RideOutcome>;

export type BlockedExitHandler = (
  from: number,
  cell: Cell,
  to: number,
  at: Cell | null,
) => Promise<boolean>;

export interface TravelOptions {
  readonly data: GameData;
  /** Live cuts and observations of this move; omitted means a throwaway session. */
  readonly session?: MoveSession;
  readonly limits?: Partial<TravelLimits>;
  /** The cell the caller walks to after arriving; the last hop must land in its block. */
  readonly goal?: Cell | null;
  readonly goalLayer?: number | null;
  /** World terrain mode the caller knows (a ship-only trigger); omitted means walking. */
  readonly mode?: "walk" | "ship" | "flying";
  readonly battle?: BattleHooks;
  readonly saveSlot?: number;
  readonly flee?: boolean;
  readonly say?: (line: string) => void;
  /** Test/host seam for walking; defaults to `skills/move/navigate.navigate`. */
  readonly walk?: TravelWalk;
  /** Test/host seam for a battle met during travel; defaults to `skills/battle/fight.regular`. */
  readonly fight?: NavigateOptions["fight"];
  /** Test/host seam for story paging during travel; defaults to `skills/story.advanceStory`. */
  readonly story?: NavigateOptions["story"];
  /** Test/host seam for lifts; defaults to `skills/move/gimmicks.rideAt`. */
  readonly ride?: TravelRideAction;
  /** Caller-supplied lifts the data layer does not export. */
  readonly rides?: readonly TravelRide[];
  /** Script-driven map changes from `data/script.loadScriptMapEdges`. */
  readonly scriptEdges?: readonly ScriptMapEdge[];
  /**
   * Story flags the caller read before planning, keyed like `data/script.flagKey`
   * (`flag[1]`). Absent or null means unreadable: conditional script edges are not used.
   */
  readonly flags?: FlagState | null;
  /** Try a switch/mechanism once before closing an exit that did not work. */
  readonly onBlockedExit?: BlockedExitHandler;
  /** The cells of the final step event; a battle there belongs to its script. */
  readonly stepEventCells?: readonly Cell[];
}

export interface TravelToCellOptions extends TravelOptions {
  /** The map the cell is on; omitted means the current map. */
  readonly mapId?: number;
}

export interface DetourEntrance {
  readonly mapId: number;
  readonly exits: readonly {
    readonly cell: Cell;
    readonly landing: Cell | null;
  }[];
}

export type DetourResult =
  | { readonly kind: "not-needed"; readonly detail: string }
  | {
      readonly kind: "detoured";
      readonly mapId: number;
      readonly cell: Cell;
      readonly hops: readonly TravelHop[];
      readonly detail: string;
    }
  | {
      readonly kind: "no-entrance";
      readonly reachable: readonly ObservedLanding[];
      readonly sources: readonly DetourEntrance[];
      readonly detail: string;
    }
  | { readonly kind: "unknown"; readonly detail: string };
