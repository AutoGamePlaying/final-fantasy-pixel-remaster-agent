/**
 * Game-data-only query types for docs/migration-plan.md §2 principles 2 and 4. No walkthrough,
 * save progress, atlas, or live observation is part of this repository.
 */

import type {
  CharacterExperienceRow,
  CharacterGrowthRow,
  GameCharacter,
} from "../export/characters.ts";
import type {
  CellTuple,
  EventTrigger,
  GameHiddenItem,
  GameItem,
  GameMapChest,
  ItemRestores,
  ItemRevive,
  GameMapFile,
  GameMapPointEntry,
  MapExit,
  Marker,
  MonsterReward,
  Npc,
  WorldEncounterGroup,
  WorldEncounters,
} from "../export/types.ts";
import type { NpcDoorOpener } from "../script/npc-doors.ts";
import type { TriggerMode } from "../script/triggers.ts";

export type {
  CellTuple,
  ItemRestores,
  ItemRevive,
  TrilingualNames,
  WorldEncounters,
  WorldEncounterGroup,
} from "../export/types.ts";

export interface QueryResult<T> {
  readonly value: T | undefined;
  /** Null on a unique hit; otherwise a Chinese missing or ambiguous-key explanation. */
  readonly reason: string | null;
}

export interface QueryList<T> {
  readonly values: readonly T[];
  /** Null when non-empty; an empty result always explains which key had no rows. */
  readonly reason: string | null;
}

export interface StaticMapRow {
  readonly id: number;
  readonly name: string | null;
  readonly areaId: number | null;
  readonly areaName: string | null;
  readonly areaType: string | null;
}

export interface MonsterDropRow {
  readonly itemId: number | null;
  readonly name: string | null;
  readonly rate: number | null;
}

export interface MonsterMoveRow {
  readonly abilityId: number | null;
  readonly name: string | null;
  readonly blueMagic: boolean | null;
  readonly conditions: readonly string[];
  readonly rate: number | null;
}

export interface MonsterRow {
  readonly id: number;
  readonly name: string | null;
  readonly bookId: number | null;
  readonly level: number | null;
  readonly hp: number | null;
  readonly mp: number | null;
  readonly weak: readonly string[];
  readonly absorb: readonly string[];
  readonly nullify: readonly string[];
  readonly statusImmune: readonly string[];
  readonly drops: readonly MonsterDropRow[];
  readonly steal: readonly MonsterDropRow[];
  readonly boss: boolean | null;
  readonly scriptId: string | null;
  readonly moves: readonly MonsterMoveRow[] | null;
}

export interface EncounterRow {
  /** "map" is `map.csv`'s own `monster_set_id`; "area" is a world-map grid cell. */
  readonly scope: "map" | "area" | null;
  readonly mapId: number | null;
  /** For "map" rows this is `map.csv`'s area id; for "area" rows it is `encount_area.csv`'s id. */
  readonly areaId: number | null;
  readonly groupId: number;
  readonly weight: number | null;
  readonly monsterIds: readonly number[];
}

/** One world-map cell's encounter source: grid -> area -> foot column -> weighted parties. */
export interface WorldCellEncounter {
  readonly mapId: number;
  readonly cell: CellTuple;
  readonly gridId: number;
  readonly gridNumber: number;
  readonly areaId: number;
  /** Foot/terrain attribute id 1..32 from the cell's attribute value. */
  readonly foot: number;
  readonly monsterSetId: number;
  readonly groups: readonly WorldEncounterGroup[];
}

export interface TreasureRow {
  readonly id: number | null;
  readonly areaId: number | null;
  readonly mapId: number | null;
  readonly cell: CellTuple | null;
  readonly hidden: boolean | null;
  readonly contentId: number | null;
  readonly contentName: string | null;
  readonly count: number | null;
  readonly flag: string | null;
}

export interface ShopProductRow {
  readonly itemId: number | null;
  readonly name: string | null;
  readonly price: number | null;
}

export interface ShopRow {
  readonly id: number;
  readonly mapId: number | null;
  readonly areaName: string | null;
  readonly kind: string | null;
  readonly products: readonly ShopProductRow[];
}

export interface StaticItemRow {
  readonly id: number;
  readonly name: string | null;
  readonly kind: string | null;
  readonly price: number | null;
  readonly cures: readonly string[];
  readonly restores: ItemRestores | null;
  readonly revive: ItemRevive | null;
}

export interface MagicRow {
  readonly id: number;
  readonly name: string | null;
  readonly school: string | null;
  readonly mp: number | null;
  readonly cures: readonly string[];
}

export interface GameMap extends GameMapFile {
  readonly areaName: string | null;
  readonly areaType: string | null;
}

export interface GameItemDetails extends GameItem {
  readonly price: number | null;
  readonly cures: readonly string[];
  readonly restores: ItemRestores | null;
  readonly revive?: ItemRevive | null;
}

export interface MapEvent extends EventTrigger {
  readonly mapId: number;
}

export interface MapNpc extends Npc {
  readonly mapId: number;
}

export interface MapChest extends GameMapChest {
  readonly mapId: number;
}

export interface MapHiddenItem extends GameHiddenItem {
  readonly mapId: number;
}

export interface LocatedExit extends MapExit {
  readonly mapId: number;
}

export interface LocatedPoint extends Marker {
  readonly mapId: number;
  readonly kind: "save" | "restore";
  /** From the same-cell event object; `unknown` when no unique event matches the marker. */
  readonly triggerMode: TriggerMode;
  readonly triggerBasis: string;
}

export interface MapPoint extends GameMapPointEntry {
  readonly mapId: number;
}

export interface ShopClerk {
  readonly mapId: number;
  readonly cell: CellTuple;
  readonly file: string;
  readonly entityId: number | null;
  readonly name: string;
  /** `accept_action_direction` of the clerk NPC; absent when the source did not set it. */
  readonly acceptActionDirection?: number | null;
}

export interface ShopDetails {
  readonly shopId: number;
  /** The static product group's area, which can name another town; use `clerks` for location. */
  readonly areaName: string | null;
  readonly kind: string | null;
  readonly products: readonly ShopProductRow[];
  /** Every clerk is retained; callers choose when several clerks share one product group. */
  readonly clerks: readonly ShopClerk[];
}

/** Where one encounter group is used: terrain rows and/or a scripted event battle. */
export type EncounterGroupOrigin =
  | {
      readonly kind: "random";
      /** Terrain rows never mark a boss by themselves. */
      readonly boss: false;
      readonly rows: readonly EncounterRow[];
    }
  | {
      readonly kind: "event";
      /** True only for `EncountBoss`; a story `Encount` stays false. */
      readonly boss: boolean;
      readonly mapId: number;
      readonly eventId: string;
      readonly objectName: string;
      readonly scriptName: string;
    };

export interface EncounterGroup {
  readonly groupId: number;
  readonly monsterIds: readonly number[];
  /** Names aligned with `monsterIds`; null when the monster row has no name. */
  readonly monsterNames?: readonly (string | null)[];
  readonly rows: readonly EncounterRow[];
  /** Every place the group appears. Optional so older callers keep their plain shape. */
  readonly origins?: readonly EncounterGroupOrigin[];
  readonly boss?: boolean;
}

export interface CellObjects {
  readonly mapId: number;
  readonly cell: CellTuple;
  readonly events: readonly MapEvent[];
  readonly npcs: readonly MapNpc[];
  /** Visible chests only; a hidden chest is listed in `hiddenItems` so it appears once. */
  readonly chests: readonly MapChest[];
  readonly hiddenItems: readonly MapHiddenItem[];
  readonly exits: readonly LocatedExit[];
  readonly savePoints: readonly LocatedPoint[];
  readonly restorePoints: readonly LocatedPoint[];
}

export interface GameDataSummary {
  readonly game: string;
  readonly maps: number;
}

export interface GameDataIndexes {
  readonly maps: ReadonlyMap<number, readonly GameMap[]>;
  readonly events: ReadonlyMap<string, readonly MapEvent[]>;
  readonly npcs: ReadonlyMap<string, readonly MapNpc[]>;
  /** Non-hidden chests keyed by (mapId, flagId), like runner's ChestReference. */
  readonly chests: ReadonlyMap<string, readonly MapChest[]>;
  readonly hiddenItemsByFlag: ReadonlyMap<string, readonly MapHiddenItem[]>;
  readonly hiddenItemsByCell: ReadonlyMap<string, readonly MapHiddenItem[]>;
  readonly exits: ReadonlyMap<string, readonly LocatedExit[]>;
  readonly points: ReadonlyMap<string, readonly MapPoint[]>;
  readonly savePoints: ReadonlyMap<string, readonly LocatedPoint[]>;
  readonly restorePoints: ReadonlyMap<string, readonly LocatedPoint[]>;
  readonly objects: ReadonlyMap<string, CellObjects>;
  readonly shops: ReadonlyMap<number, readonly ShopDetails[]>;
  readonly monsters: ReadonlyMap<number, readonly MonsterRow[]>;
  readonly monstersByBookId: ReadonlyMap<number, readonly MonsterRow[]>;
  readonly encounterGroups: ReadonlyMap<number, readonly EncounterRow[]>;
  readonly items: ReadonlyMap<number, readonly GameItemDetails[]>;
  readonly characters: ReadonlyMap<number, readonly GameCharacter[]>;
  /** `Data/Master/monster.csv` id → battle reward; an absent row means "unknown". */
  readonly monsterRewards: ReadonlyMap<number, MonsterReward>;
  /** `monster_party.csv` party id → monster ids, including groups used only by scripts. */
  readonly monsterParties?: ReadonlyMap<number, readonly number[]>;
}

export interface GameData {
  readonly game: string;
  readonly summary: GameDataSummary;
  readonly maps: readonly GameMap[];
  readonly staticMaps: readonly StaticMapRow[];
  readonly events: readonly MapEvent[];
  readonly npcs: readonly MapNpc[];
  /** Every exported chest, including hidden ones; `indexes.chests` holds visible ones only. */
  readonly chests: readonly MapChest[];
  readonly hiddenItems: readonly MapHiddenItem[];
  readonly exits: readonly LocatedExit[];
  readonly points: readonly MapPoint[];
  readonly savePoints: readonly LocatedPoint[];
  readonly restorePoints: readonly LocatedPoint[];
  readonly shops: readonly ShopDetails[];
  readonly monsters: readonly MonsterRow[];
  readonly encounters: readonly EncounterRow[];
  /** World-map grids joined with their foot columns; absent in older exports without the file. */
  readonly worldEncounters?: WorldEncounters;
  readonly items: readonly GameItemDetails[];
  readonly magic: readonly MagicRow[];
  readonly treasures: readonly TreasureRow[];
  readonly characters: readonly GameCharacter[];
  readonly characterGrowth: readonly CharacterGrowthRow[];
  readonly characterExperience: readonly CharacterExperienceRow[];
  /** Doors opened by a unique same-map NPC script, derived at load time from map scripts. */
  readonly npcDoorOpeners?: readonly NpcDoorOpener[];
  readonly indexes: GameDataIndexes;
}
