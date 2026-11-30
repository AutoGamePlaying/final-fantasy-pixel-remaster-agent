/**
 * Shapes shared by the offline fake game (docs/migration-plan.md §2 principle 1, §6 M4). The
 * fake game keeps exactly the facts a chapter run can change: where the party is, what the game
 * is showing, what the party owns, and which game flags are set. Repository result types live in
 * repository.ts so this file only holds the state contract.
 */

import type { CellTuple, CharacterStats } from "../../data/index.ts";

export type { CellTuple };

export type Facing = "Up" | "Right" | "Down" | "Left";
export const FACINGS: readonly Facing[] = ["Up", "Right", "Down", "Left"];

/** The coarse game screen state the executor can observe; dialog pages are not modeled yet. */
export type GameScene =
  "free" | "dialog" | "choice" | "battle" | "menu" | "shop" | "nameInput" | "gameOver";
export const GAME_SCENES: readonly GameScene[] = [
  "free",
  "dialog",
  "choice",
  "battle",
  "menu",
  "shop",
  "nameInput",
  "gameOver",
];

/** Vehicles that can appear on the world map. `walk` is the absence of a vehicle. */
export type VehicleKind = "chocobo" | "blackChocobo" | "ship" | "drake" | "airship" | "submarine";
export const VEHICLE_KINDS: readonly VehicleKind[] = [
  "chocobo",
  "blackChocobo",
  "ship",
  "drake",
  "airship",
  "submarine",
];

/** A world-map travel mode, matching data/export's WorldMode. */
export type TravelMode = "walk" | VehicleKind;
export const TRAVEL_MODES: readonly TravelMode[] = ["walk", ...VEHICLE_KINDS];

export interface PositionState {
  readonly mapId: number;
  readonly cell: CellTuple;
  /** 0 bottom, 1 ground, 2 upper; null when the map has no layers. */
  readonly layer: number | null;
  readonly facing: Facing;
}

export interface VehicleState {
  readonly kind: VehicleKind;
  /** -1 while the vehicle is disabled off-map, matching the live bridge. */
  readonly mapId: number;
  readonly cell: CellTuple;
  /** True while the party is riding this vehicle. */
  readonly riding: boolean;
  /** Script-controlled entity availability; absent means the initial enabled state. */
  readonly enabled?: boolean;
  /** `transportation.csv` row id when a script (`SetVehicle`) created it; null when unknown. */
  readonly transportationId?: number | null;
}

/** A map entity moved or hidden by a puppet program. */
export interface EntityRuntimeState {
  readonly mapId: number;
  readonly entityId: number;
  readonly cell: CellTuple;
  readonly active: boolean;
}

export type EquipmentSlot = "Weapon" | "Shield" | "Head" | "Body" | "Accessory";
export const EQUIPMENT_SLOTS: readonly EquipmentSlot[] = [
  "Weapon",
  "Shield",
  "Head",
  "Body",
  "Accessory",
];

export interface EquippedItem {
  readonly slot: EquipmentSlot;
  readonly itemId: number;
}

export interface PartyMemberState {
  /** character_status.csv id; script names are resolved to this before party operations. */
  readonly characterId?: number;
  readonly name: string;
  readonly jobId?: number;
  readonly job: string;
  readonly level: number;
  readonly hp: number;
  readonly maxHp: number;
  readonly mp: number;
  readonly maxMp: number;
  /** Abnormal status names, e.g. `毒` (poison), `石化` (petrify). */
  readonly statuses: readonly string[];
  /** Learned skills/spells that the party can use now. */
  readonly skills: readonly string[];
  /** Equipped content ids by equipment slot; absent means every slot is empty. */
  readonly equipment?: readonly EquippedItem[];
  /**
   * Experience earned in this fake game. Optional so start files and older fixtures keep
   * working; state reports 0 when it was never set.
   */
  readonly experience?: number;
  /** Natural stats from character/job/growth data, excluding equipment and temporary effects. */
  readonly stats?: CharacterStats;
}

/** One inventory stack; state keeps counts in a map internally. */
export interface ItemStack {
  readonly itemId: number;
  readonly count: number;
}

/** A chest or hidden-item flag, scoped by map like data/query's chest key. */
export interface ChestFlag {
  readonly mapId: number;
  readonly flagId: number;
}

/** One story flag bit; `kind` is the game's flag table name, e.g. ScenarioFlag1. */
export interface FlagEntry {
  readonly kind: string;
  readonly index: number;
  readonly value: number;
}

/** One script variable bit; `kind` is the game's variable table name, e.g. MapLocalVariable. */
export interface VariableEntry {
  readonly kind: string;
  readonly index: number;
  readonly value: number;
}

/** One running fake-clock timer, keyed by the script the game would run when it expires. */
export interface TimerEntry {
  readonly script: string;
  readonly milliseconds: number;
  readonly remainingMs: number;
  readonly repeating: boolean;
}

/** A runtime script change, keyed by the event object whose script it replaces. */
export interface ScriptOverride {
  readonly eventId: string;
  readonly script: string;
}

export interface GameStateInit {
  readonly position: PositionState;
  readonly scene?: GameScene;
  readonly vehicle?: VehicleState | null;
  readonly party?: readonly PartyMemberState[];
  readonly items?: readonly ItemStack[];
  readonly money?: number;
  readonly openedChests?: readonly ChestFlag[];
  readonly bestiary?: readonly number[];
  readonly flags?: readonly FlagEntry[];
  readonly triggeredEvents?: readonly string[];
  readonly variables?: readonly VariableEntry[];
  readonly unlockedJobs?: readonly string[];
  readonly timers?: readonly TimerEntry[];
  readonly scriptOverrides?: readonly ScriptOverride[];
  readonly entities?: readonly EntityRuntimeState[];
  readonly debug?: readonly string[];
  readonly clockMs?: number;
}

/**
 * A deep, frozen copy for tests and logs. It has no Map/Set because those would still be
 * mutable behind a readonly type, and logs need plain JSON.
 */
export interface SimDialog {
  readonly open: boolean;
  readonly playing: boolean;
  readonly speaker: string | null;
  readonly lines: readonly string[];
}

export type SavedStateSnapshot = Omit<GameStateSnapshot, "saves" | "savedGame">;

export interface SavedGame {
  readonly slot: 20;
  readonly state: SavedStateSnapshot;
}

export interface GameStateSnapshot {
  readonly position: PositionState;
  readonly scene: GameScene;
  readonly dialog: SimDialog | null;
  readonly vehicle: VehicleState | null;
  readonly party: readonly PartyMemberState[];
  readonly items: readonly ItemStack[];
  readonly money: number;
  readonly openedChests: readonly ChestFlag[];
  readonly bestiary: readonly number[];
  readonly flags: readonly FlagEntry[];
  readonly triggeredEvents: readonly string[];
  readonly variables: readonly VariableEntry[];
  readonly unlockedJobs: readonly string[];
  readonly timers: readonly TimerEntry[];
  readonly scriptOverrides: readonly ScriptOverride[];
  readonly entities: readonly EntityRuntimeState[];
  /** Default text of the open naming box; null when no naming box is open. */
  readonly nameInput: string | null;
  /** Debug notes, e.g. map objects whose trigger mode is unknown. Sorted and deduplicated. */
  readonly debug: readonly string[];
  readonly clockMs: number;
  readonly saves: number;
  /** The only fake save this project may write, always slot 20. */
  readonly savedGame: SavedGame | null;
}
