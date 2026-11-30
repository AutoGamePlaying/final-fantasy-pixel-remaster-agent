/**
 * Exported game-file types and narrowing readers (docs/migration-plan.md §3, M2a). JSON from
 * disk starts as unknown; malformed entries are omitted just as the original readers did.
 */

import { isRecord, list, num, records, text } from "../../shared/index.ts";

export type CellTuple = readonly [number, number];
export type ItemKind = "item" | "weapon" | "armor" | "magic" | "command" | "gil" | "other";
export type WorldMode =
  "walk" | "chocobo" | "blackChocobo" | "ship" | "drake" | "airship" | "submarine";
/**
 * A vehicle named by `TransportationType` rows in transportation.csv. `magicalArmor` is kept
 * separate because it has no world-map terrain grid; all others match `WorldMode`.
 */
export type VehicleKind =
  "ship" | "chocobo" | "blackChocobo" | "drake" | "airship" | "submarine" | "magicalArmor";

export const VEHICLE_KINDS: readonly VehicleKind[] = [
  "ship",
  "chocobo",
  "blackChocobo",
  "drake",
  "airship",
  "submarine",
  "magicalArmor",
];

export function isVehicleKind(value: unknown): value is VehicleKind {
  return typeof value === "string" && VEHICLE_KINDS.some((kind) => kind === value);
}

/**
 * One entry of an object's `target_transportation_ids`: a transportation.csv row type. `walk`
 * is `TransportationType` 1; the rest are vehicle kinds. The game property is an allow-list, so
 * a `["walk", "chocobo"]` entrance accepts either way.
 */
export type TransportKind = "walk" | VehicleKind;

export const TRANSPORT_KINDS: readonly TransportKind[] = ["walk", ...VEHICLE_KINDS];

export function isTransportKind(value: unknown): value is TransportKind {
  return typeof value === "string" && TRANSPORT_KINDS.some((kind) => kind === value);
}

export type JumpKind = "step" | "touch";
export type JumpFacing = "Up" | "Right" | "Down" | "Left";

export interface TrilingualNames {
  readonly ja: string | null;
  readonly en: string | null;
  readonly zhc: string | null;
}

export interface MapResource {
  readonly id: number;
  readonly name: string;
  readonly assetName: string;
  readonly packageName: string;
  readonly titleKey: string | null;
  readonly areaId: number | null;
  readonly saveAvailable: boolean | null;
  readonly monsterSetId: number | null;
  readonly encountAreaGridId: number | null;
  /** `map.csv` encounter step range; null when an older export has no column. */
  readonly requiredStepsMin?: number | null;
  readonly requiredStepsMax?: number | null;
  readonly subtractSteps?: number | null;
}

export interface ContentEntry {
  readonly id: number;
  readonly nameKey: string | null;
  readonly typeId: number | null;
  readonly typeValue: number | null;
  readonly kind: ItemKind;
}

/** Numeric or fractional HP/MP recovery; `fullHp`/`fullMp` mean "raise to maximum". */
export interface ItemRestores {
  readonly hp?: number;
  readonly mp?: number;
  readonly hpPercent?: number;
  readonly mpPercent?: number;
  readonly fullHp?: boolean;
  readonly fullMp?: boolean;
}

/** Revive recovery; `hpPercent` is the share of max HP, floored by the caller. */
export interface ItemRevive {
  readonly hp?: number;
  readonly hpPercent?: number;
  readonly fullHp?: boolean;
}

export interface GameItem {
  readonly id: number;
  readonly kind: ItemKind;
  readonly typeId: number | null;
  readonly typeValue: number | null;
  readonly nameKey: string | null;
  readonly names: TrilingualNames;
  /** `Data/Master/item.csv` plus the matching `ability.csv` row; null when there is no effect. */
  readonly restores?: ItemRestores | null;
  readonly revive?: ItemRevive | null;
  /** Status names cured by the item's RecoveryCondition function group. */
  readonly cures?: readonly string[];
}

export interface GameMapChest {
  readonly cell: CellTuple;
  readonly name: string;
  readonly contentId: number;
  readonly contentNum: number | null;
  readonly flagId: number | null;
  readonly hidden: boolean;
  /** `accept_action_direction`; absent when the object did not set it, null when unknown. */
  readonly acceptActionDirection?: number | null;
}

export interface GameHiddenItem {
  readonly cell: CellTuple;
  readonly contentId: number;
  readonly contentNum: number | null;
  readonly flagId: number | null;
  readonly script: string | null;
  /** Only a hidden chest carries the source object's direction mask. */
  readonly acceptActionDirection?: number | null;
}

export interface GameMapNpc {
  readonly cell: CellTuple;
  readonly name: string;
  readonly shopId: number | null;
}

export interface GameMapPoint {
  readonly cell: CellTuple;
  readonly name: string;
}

export interface CellRect {
  readonly x1: number;
  readonly y1: number;
  readonly x2: number;
  readonly y2: number;
}

/** One map object that sets `collision: true` and has an entity id (a door/switch object). */
export interface MapSolid {
  readonly entityId: number | null;
  readonly cell: CellTuple;
  readonly name: string;
  readonly objectType: number | null;
  readonly scriptId: number | null;
  /** `entity_default.json` or the event-layer file the object came from. */
  readonly file: string;
  readonly layer: string | null;
  /** The opening condition of the event layer that carries this object, when it has one. */
  readonly condition?: EntityConditions;
  /** `accept_action_direction`; absent when the object did not set it, null when unknown. */
  readonly acceptActionDirection?: number | null;
}

/** A map object a script can hide; the switch event that runs the hiding script is separate. */
export interface MapSolidReference {
  readonly entityId: number | null;
  readonly cell: CellTuple;
  readonly name: string;
}

/** The on-map event whose script hides a door collision object. */
export interface MapSwitchReference {
  readonly entityId: number;
  readonly file: string;
  readonly cell: CellTuple;
  readonly name: string;
}

/**
 * One script-derived door link: the solid object whose collision disappears and the event whose
 * script hides it. `switch` is null when the export cannot name one event unambiguously; callers
 * must treat that as unknown rather than guessing a nearby object (task 89).
 */
export interface MapDoorSwitch {
  readonly door: MapSolidReference;
  readonly switch: MapSwitchReference | null;
  readonly scriptId: number;
  readonly scriptName: string;
  /** True when the hidden object is the script event itself (the door is examined directly). */
  readonly self: boolean;
}

export interface CollisionLayer {
  readonly name: string;
  readonly width: number;
  readonly height: number;
  readonly rows: readonly string[];
}

export interface ValueLayer {
  readonly name: string;
  readonly width: number;
  readonly height: number;
  readonly cells: readonly (readonly [number, number, number])[];
}

export interface WorldArrival {
  readonly point: number;
  readonly cell: CellTuple;
  readonly name: string;
}

export interface WorldMapData {
  readonly width: number;
  readonly height: number;
  /**
   * The bridge's `cells.attr` values: the map's own attribute.json terrain code per cell,
   * comma separated. This is what the real bridge returns for every ride, so the fake game
   * reports it too instead of inventing per-mode 0/1/16/19 codes (11-23, task 82).
   */
  readonly terrain: readonly string[];
  readonly modes: Readonly<Partial<Record<WorldMode, readonly string[]>>>;
  readonly points: readonly WorldArrival[];
}

export interface WorldExit {
  readonly to: number;
  readonly point: number;
}

export interface EntityCondition {
  readonly flag: string;
  readonly index: number;
  readonly value: number;
}

/** Null means the opening flow was unreadable; an empty list means unconditional. */
export type EntityConditions = readonly EntityCondition[] | null;

export interface MapExit {
  readonly cell: CellTuple;
  readonly name: string;
  readonly toMap: number;
  readonly toPoint: number | null;
  readonly kind: "goto" | "world" | "event";
  readonly layer?: string | null;
  readonly condition?: EntityConditions;
  /**
   * The exit object's `target_transportation_ids` allow-list, preserving `walk`. Non-empty
   * list: the current transportation type must be one of these. A list containing `walk`
   * never means "must ride". Absent means the object set no list.
   */
  readonly allowedTransport?: readonly TransportKind[];
  /**
   * Entrance condition, only when the object's allow-list excludes `walk` and names one
   * vehicle kind. `vehicleAfterExit` is different: it is an effect after the exit, never a
   * condition. Exit names are never consulted.
   */
  readonly requiresVehicle?: VehicleKind;
  /**
   * Vehicle the exit script puts the party on before `ChangeMap` (11-24: the old code treated
   * this as `requiresVehicle` and wrongly blocked walking entrances, 54 of them airship exits).
   * This is the ride after using the exit, not a requirement for entering it.
   */
  readonly vehicleAfterExit?: VehicleKind;
  /** Where `vehicleAfterExit` came from; currently only a script. */
  readonly vehicleSource?: "script";
}

export interface EventTrigger {
  readonly file: string;
  readonly name: string;
  readonly cell: CellTuple | null;
  readonly rect: CellRect | null;
  readonly scriptId: number | null;
  readonly objectType: number | null;
  readonly entityId: number | null;
  /**
   * The map object's own `collision` property. Null means the object did not set it, which is
   * normal for stepped event regions (object_type 2); the baked collision layer is a different
   * thing and must not be used to guess an object's solidity.
   */
  readonly solid?: boolean | null;
  readonly encounterGroupId: number | null;
  readonly monsterIds: readonly number[] | null;
  readonly layer: string | null;
  readonly condition: EntityConditions;
  readonly inline: boolean;
  /** The trigger object's own `target_transportation_ids` allow-list, as on `MapExit`. */
  readonly allowedTransport?: readonly TransportKind[];
  /** Set only when the trigger object's list excludes `walk` and names one vehicle kind. */
  readonly requiresVehicle?: VehicleKind;
  /** `accept_action_direction`; absent when the object did not set it, null when unknown. */
  readonly acceptActionDirection?: number | null;
}

export interface Npc {
  /** Plan/interaction cell; an off-screen actor's unique scripted on-map anchor when known. */
  readonly cell: CellTuple;
  /** Original Tiled cell when `cell` came from the NPC's puppet script. */
  readonly spawnCell?: CellTuple;
  readonly name: string;
  readonly objectType: number;
  readonly file: string;
  readonly entityId: number | null;
  readonly messageKey: string | null;
  readonly scriptId: number | null;
  readonly shopId: number | null;
  /** `accept_action_direction`; absent when the object did not set it, null when unknown. */
  readonly acceptActionDirection?: number | null;
}

export interface Marker {
  readonly cell: CellTuple;
  readonly name: string;
  readonly objectType: number | null;
  /** `accept_action_direction`; absent when the object did not set it, null when unknown. */
  readonly acceptActionDirection?: number | null;
}

export interface MoveArea {
  readonly cell: CellTuple;
  readonly rect: CellRect;
  readonly name: string;
}

export interface UnresolvedObject {
  readonly file: string;
  readonly objectType: number | null;
  readonly name: string;
  readonly reason: string;
}

export interface ToLayer {
  readonly cell: CellTuple;
  readonly layer: number | null;
}

export interface MapJump {
  readonly cell: CellTuple;
  readonly kind: JumpKind;
  readonly facing: JumpFacing;
  readonly land: CellTuple;
  readonly script: string;
}

export interface JumpSkip {
  readonly cell: CellTuple;
  readonly name: string;
  readonly scriptId: number | null;
  readonly reason: string;
}

export interface GameMapFile {
  readonly id: number;
  readonly name: string;
  readonly title: TrilingualNames | null;
  readonly packageName: string;
  readonly assetName: string;
  readonly titleKey: string | null;
  readonly areaId: number | null;
  readonly saveAvailable: boolean | null;
  /** `map.csv` encounter step range; absent in exports before task 71. */
  readonly requiredStepsMin?: number | null;
  readonly requiredStepsMax?: number | null;
  readonly subtractSteps?: number | null;
  readonly width: number | null;
  readonly height: number | null;
  readonly chests: readonly GameMapChest[];
  readonly exits: readonly MapExit[];
  readonly events: readonly EventTrigger[];
  readonly jumps: readonly MapJump[];
  readonly npcs: readonly Npc[];
  readonly hiddenItems: readonly GameHiddenItem[];
  readonly hiddenItemSkipped: number;
  readonly savePoints: readonly Marker[];
  readonly restorePoints: readonly Marker[];
  readonly moveAreas: readonly MoveArea[];
  readonly collision: readonly CollisionLayer[];
  readonly damage: readonly ValueLayer[];
  readonly hiddenPassages: readonly ValueLayer[];
  readonly toLayers: readonly ToLayer[];
  readonly unresolved: readonly UnresolvedObject[];
  /** Every scripted solid object with an entity id; a door collision is one of these. */
  readonly solids?: readonly MapSolid[];
  /** Script-derived door -> switch links; absent when the map has no such script. */
  readonly doors?: readonly MapDoorSwitch[];
  readonly world?: WorldMapData;
  readonly worldExits: readonly WorldExit[];
  /** PointIn arrival markers keyed by `id`, checked before the reverse-exit rule. */
  readonly points?: readonly GameMapPointEntry[];
}

/** A PointIn arrival marker; `id` is the number GotoMap.point_id names. */
export interface GameMapPointEntry {
  readonly id: number;
  readonly cell: CellTuple;
  readonly layer?: number;
  readonly direction?: number;
}

export interface EntityParse {
  readonly chests: readonly GameMapChest[];
  readonly exits: readonly MapExit[];
  readonly points: readonly GameMapPointEntry[];
  readonly toLayers: readonly ToLayer[];
  readonly npcs: readonly Npc[];
  readonly savePoints: readonly Marker[];
  readonly restorePoints: readonly Marker[];
  readonly moveAreas: readonly MoveArea[];
  readonly unresolved: readonly UnresolvedObject[];
}

export interface ParsedMap extends EntityParse {
  readonly map: MapResource;
  readonly events: readonly EventTrigger[];
  readonly hiddenItems: readonly GameHiddenItem[];
  readonly hiddenItemSkipped: number;
  readonly width?: number;
  readonly height?: number;
  readonly jumps: readonly MapJump[];
  readonly jumpSkipped: readonly JumpSkip[];
  readonly collision: readonly CollisionLayer[];
  readonly damage: readonly ValueLayer[];
  readonly hiddenPassages: readonly ValueLayer[];
  readonly solids?: readonly MapSolid[];
  readonly doors?: readonly MapDoorSwitch[];
  readonly world?: WorldMapData;
  readonly worldExits?: readonly WorldExit[];
}

export interface InlineScript {
  readonly name: string;
  readonly value: unknown;
}

export type InlineEventLayer = InlineScript;

export interface NamedJsonFile {
  readonly file: string;
  readonly value: unknown;
}

export interface MapFileSet {
  readonly map: MapResource;
  readonly entity: unknown;
  readonly treasureTypes?: ReadonlyMap<number, number>;
  readonly collision: unknown;
  readonly damage: unknown;
  readonly hiddenPassage: unknown;
  readonly events: readonly NamedJsonFile[];
  readonly inlineEvents?: readonly InlineEventLayer[];
  readonly attribute?: unknown;
  readonly scripts?: readonly NamedJsonFile[];
  readonly jumpScripts?: readonly NamedJsonFile[];
  readonly scriptNames?: ReadonlyMap<number, string>;
  readonly monsterParties?: ReadonlyMap<number, readonly number[]>;
  readonly packageScripts?: readonly InlineScript[];
  readonly transportationGroups?: ReadonlyMap<number, ReadonlySet<number>>;
  /** transportation.csv row id -> transport kind, from `parseTransportationModes`. */
  readonly transportationKinds?: ReadonlyMap<number, TransportKind>;
  readonly worldIds?: ReadonlySet<number>;
}

export interface MonsterSetSlot {
  readonly partyId: number;
  readonly rate: number | null;
}

export interface MonsterSetResource {
  readonly id: number;
  readonly slots: readonly MonsterSetSlot[];
}

export interface MonsterPartyResource {
  readonly id: number;
  readonly monsterIds: readonly number[];
  readonly getAp: number | null;
}

export interface MonsterResource {
  readonly id: number;
  readonly nameKey: string | null;
  readonly boss: boolean;
}

export interface MonsterReward {
  readonly exp: number | null;
  readonly gil: number | null;
  readonly abp: number | null;
}

/** One `footNN_monster_set` column: `foot` is the terrain/foot attribute id, not a rate slot. */
export interface EncounterAreaFootResource {
  readonly foot: number;
  readonly monsterSetId: number;
}

export interface EncounterAreaResource {
  readonly id: number;
  readonly gridNumber: number;
  /** All 32 columns in `foot` order; a zero set id means that foot has no encounter table. */
  readonly feet: readonly EncounterAreaFootResource[];
}

export interface EncounterAreaGridResource {
  readonly id: number;
  readonly width: number;
  readonly height: number;
  readonly baseNumber: number;
  readonly xStartPoint: number;
  readonly yStartPoint: number;
}

/** One party of a `monster_set.csv` row, with the rate that `EncountTable` uses. */
export interface WorldEncounterGroup {
  readonly partyId: number;
  readonly weight: number;
  readonly monsterIds: readonly number[];
}

/** One foot/terrain column of a world-map encounter area. */
export interface WorldEncounterFoot {
  readonly foot: number;
  readonly monsterSetId: number;
  readonly groups: readonly WorldEncounterGroup[];
}

export interface WorldEncounterArea {
  readonly id: number;
  readonly gridNumber: number;
  readonly feet: readonly WorldEncounterFoot[];
}

/** `encount_grid.json` as exported: `cells[y * width + x]` is the grid number. */
export interface WorldEncounterGrid {
  readonly id: number;
  readonly width: number;
  readonly height: number;
  readonly cells: readonly number[];
}

/**
 * A map that uses one world encounter grid. `feet[y * width + x]` is the normalized foot
 * attribute id (1..32, 0 means no encounter) taken from the map's attribute layer.
 */
export interface WorldEncounterMap {
  readonly mapId: number;
  readonly gridId: number;
  readonly width: number;
  readonly height: number;
  readonly feet: readonly number[];
  /** Inclusive cells where the story/map object turns encounters off (object_type 23). */
  readonly nonEncountAreas: readonly CellRect[];
}

/** Indexed view loaded from the export's `world-encounters.json`. `areas` is keyed by grid number. */
export interface WorldEncounters {
  readonly maps: ReadonlyMap<number, WorldEncounterMap>;
  readonly grids: ReadonlyMap<number, WorldEncounterGrid>;
  readonly areas: ReadonlyMap<number, WorldEncounterArea>;
}

/** The JSON shape written by export-game-files before the index is built. */
export interface WorldEncounterGridResource {
  readonly id: number;
  readonly width: number;
  readonly height: number;
  /** One row per y; each row is comma-separated grid numbers. */
  readonly rows: readonly string[];
}

export interface WorldEncounterMapResource {
  readonly mapId: number;
  readonly gridId: number;
  readonly width: number;
  readonly height: number;
  /** One row per y; each row is comma-separated normalized foot ids. */
  readonly feet: readonly string[];
  readonly nonEncountAreas: readonly CellRect[];
}

export interface WorldEncounterAreaResource {
  readonly id: number;
  readonly gridNumber: number;
  readonly feet: readonly WorldEncounterFoot[];
}

export interface WorldEncounterExport {
  readonly game: string;
  readonly grids: readonly WorldEncounterGridResource[];
  readonly maps: readonly WorldEncounterMapResource[];
  readonly areas: readonly WorldEncounterAreaResource[];
}

function integer(value: unknown): number | null {
  if (typeof value === "number" && Number.isInteger(value)) return value;
  if (typeof value !== "string" || value.trim() === "") return null;
  const parsed = Number(value);
  return Number.isInteger(parsed) ? parsed : null;
}

/** A missing field stays absent; an exported null or an out-of-range value stays unknown. */
function jsonActionDirection(value: unknown): number | null {
  const parsed = integer(value);
  return parsed !== null && parsed >= 1 && parsed <= 15 ? parsed : null;
}

function jsonActionDirectionField(entry: Record<string, unknown>): {
  readonly acceptActionDirection?: number | null;
} {
  return entry.acceptActionDirection === undefined
    ? {}
    : {
        acceptActionDirection: jsonActionDirection(entry.acceptActionDirection),
      };
}

function nullableText(value: unknown): string | null {
  return text(value) ?? null;
}

function jsonBoolean(value: unknown): boolean | null {
  return typeof value === "boolean" ? value : null;
}

function jsonCell(value: unknown): CellTuple | null {
  if (!Array.isArray(value)) return null;
  const x = integer(value[0]);
  const y = integer(value[1]);
  return x === null || y === null ? null : [x, y];
}

function jsonRect(value: unknown): CellRect | null {
  if (!isRecord(value)) return null;
  const x1 = integer(value.x1);
  const y1 = integer(value.y1);
  const x2 = integer(value.x2);
  const y2 = integer(value.y2);
  return x1 === null || y1 === null || x2 === null || y2 === null ? null : { x1, y1, x2, y2 };
}

function jsonTitle(value: unknown): TrilingualNames | null {
  if (!isRecord(value)) return null;
  return {
    ja: nullableText(value.ja),
    en: nullableText(value.en),
    zhc: nullableText(value.zhc),
  };
}

function jsonConditions(value: unknown): EntityConditions {
  if (value === null) return null;
  if (!Array.isArray(value)) return null;
  const conditions: EntityCondition[] = [];
  for (const entry of records(value)) {
    const flag = text(entry.flag);
    const index = integer(entry.index);
    const conditionValue = integer(entry.value);
    if (flag === undefined || index === null || conditionValue === null) return null;
    conditions.push({ flag, index, value: conditionValue });
  }
  return conditions;
}

function jsonChests(value: unknown): GameMapChest[] {
  return records(value).flatMap((entry) => {
    const cell = jsonCell(entry.cell);
    const contentId = integer(entry.contentId);
    if (cell === null || contentId === null) return [];
    return [
      {
        cell,
        name: text(entry.name) ?? "",
        contentId,
        contentNum: integer(entry.contentNum),
        flagId: integer(entry.flagId),
        hidden: entry.hidden === true,
        ...jsonActionDirectionField(entry),
      },
    ];
  });
}

function jsonHiddenItems(value: unknown): GameHiddenItem[] {
  return records(value).flatMap((entry) => {
    const cell = jsonCell(entry.cell);
    const contentId = integer(entry.contentId);
    if (cell === null || contentId === null) return [];
    return [
      {
        cell,
        contentId,
        contentNum: integer(entry.contentNum),
        flagId: integer(entry.flagId),
        script: nullableText(entry.script),
        ...jsonActionDirectionField(entry),
      },
    ];
  });
}

function jsonMarkers(value: unknown): Marker[] {
  return records(value).flatMap((entry) => {
    const cell = jsonCell(entry.cell);
    if (cell === null) return [];
    return [
      {
        cell,
        name: text(entry.name) ?? "",
        objectType: integer(entry.objectType),
        ...jsonActionDirectionField(entry),
      },
    ];
  });
}

function jsonNpcs(value: unknown): Npc[] {
  return records(value).flatMap((entry) => {
    const cell = jsonCell(entry.cell);
    const objectType = integer(entry.objectType);
    const spawnCell = jsonCell(entry.spawnCell);
    if (cell === null || objectType === null) return [];
    return [
      {
        cell,
        ...(spawnCell === null ? {} : { spawnCell }),
        name: text(entry.name) ?? "",
        objectType,
        file: text(entry.file) ?? "",
        entityId: integer(entry.entityId),
        messageKey: nullableText(entry.messageKey),
        scriptId: integer(entry.scriptId),
        shopId: integer(entry.shopId),
        ...jsonActionDirectionField(entry),
      },
    ];
  });
}

function jsonAllowedTransport(value: unknown): readonly TransportKind[] | undefined {
  if (!Array.isArray(value)) return undefined;
  const modes = list(value).flatMap((item) => (isTransportKind(item) ? [item] : []));
  return modes.length === 0 ? undefined : modes;
}

function jsonTransportFields(entry: Record<string, unknown>): {
  readonly allowedTransport?: readonly TransportKind[];
  readonly requiresVehicle?: VehicleKind;
} {
  const allowedTransport = jsonAllowedTransport(entry.allowedTransport);
  const requiresVehicle = text(entry.requiresVehicle);
  return {
    ...(allowedTransport === undefined ? {} : { allowedTransport }),
    ...(requiresVehicle === undefined || !isVehicleKind(requiresVehicle)
      ? {}
      : { requiresVehicle }),
  };
}

function jsonExits(value: unknown): MapExit[] {
  return records(value).flatMap((entry) => {
    const cell = jsonCell(entry.cell);
    const toMap = integer(entry.toMap);
    const kind = text(entry.kind);
    if (
      cell === null ||
      toMap === null ||
      (kind !== "goto" && kind !== "world" && kind !== "event")
    ) {
      return [];
    }
    const vehicleAfterExit = text(entry.vehicleAfterExit);
    const exit: MapExit = {
      cell,
      name: text(entry.name) ?? "",
      toMap,
      toPoint: integer(entry.toPoint),
      kind,
      ...(entry.layer === undefined ? {} : { layer: nullableText(entry.layer) }),
      ...(entry.condition === undefined ? {} : { condition: jsonConditions(entry.condition) }),
      ...jsonTransportFields(entry),
      ...(vehicleAfterExit === undefined || !isVehicleKind(vehicleAfterExit)
        ? {}
        : { vehicleAfterExit }),
      ...(entry.vehicleSource === "script" ? { vehicleSource: "script" as const } : {}),
    };
    return [exit];
  });
}

function jsonEvents(value: unknown): EventTrigger[] {
  return records(value).flatMap((entry) => {
    const monsterIds = Array.isArray(entry.monsterIds)
      ? list(entry.monsterIds).flatMap((item) => {
          const id = integer(item);
          return id === null ? [] : [id];
        })
      : null;
    return [
      {
        file: text(entry.file) ?? "",
        name: text(entry.name) ?? "",
        cell: jsonCell(entry.cell),
        rect: jsonRect(entry.rect),
        scriptId: integer(entry.scriptId),
        objectType: integer(entry.objectType),
        entityId: integer(entry.entityId),
        ...(entry.solid === undefined ? {} : { solid: jsonBoolean(entry.solid) }),
        encounterGroupId: integer(entry.encounterGroupId),
        monsterIds,
        layer: nullableText(entry.layer),
        condition: jsonConditions(entry.condition),
        inline: entry.inline === true,
        ...jsonTransportFields(entry),
        ...jsonActionDirectionField(entry),
      },
    ];
  });
}

function jsonJumps(value: unknown): MapJump[] {
  return records(value).flatMap((entry) => {
    const cell = jsonCell(entry.cell);
    const land = jsonCell(entry.land);
    const kind = text(entry.kind);
    const facing = text(entry.facing);
    if (
      cell === null ||
      land === null ||
      (kind !== "step" && kind !== "touch") ||
      (facing !== "Up" && facing !== "Right" && facing !== "Down" && facing !== "Left")
    ) {
      return [];
    }
    return [{ cell, land, kind, facing, script: text(entry.script) ?? "" }];
  });
}

function jsonMoveAreas(value: unknown): MoveArea[] {
  return records(value).flatMap((entry) => {
    const cell = jsonCell(entry.cell);
    const rect = jsonRect(entry.rect);
    if (cell === null || rect === null) return [];
    return [{ cell, rect, name: text(entry.name) ?? "" }];
  });
}

function jsonCollision(value: unknown): CollisionLayer[] {
  return records(value).flatMap((entry) => {
    const width = integer(entry.width);
    const height = integer(entry.height);
    if (width === null || height === null || !Array.isArray(entry.rows)) return [];
    const rows = entry.rows.filter((row): row is string => typeof row === "string");
    return [{ name: text(entry.name) ?? "", width, height, rows }];
  });
}

function jsonValueLayers(value: unknown): ValueLayer[] {
  return records(value).flatMap((entry) => {
    const width = integer(entry.width);
    const height = integer(entry.height);
    if (width === null || height === null) return [];
    const cells = list(entry.cells).flatMap((item) => {
      if (!Array.isArray(item)) return [];
      const x = integer(item[0]);
      const y = integer(item[1]);
      const cellValue = integer(item[2]);
      return x === null || y === null || cellValue === null ? [] : [[x, y, cellValue] as const];
    });
    return [{ name: text(entry.name) ?? "", width, height, cells }];
  });
}

function jsonToLayers(value: unknown): ToLayer[] {
  return records(value).flatMap((entry) => {
    const cell = jsonCell(entry.cell);
    return cell === null ? [] : [{ cell, layer: integer(entry.layer) }];
  });
}

function jsonUnresolved(value: unknown): UnresolvedObject[] {
  return records(value).map((entry) => ({
    file: text(entry.file) ?? "",
    objectType: integer(entry.objectType),
    name: text(entry.name) ?? "",
    reason: text(entry.reason) ?? "",
  }));
}

const WORLD_MODES: readonly WorldMode[] = [
  "walk",
  "chocobo",
  "blackChocobo",
  "ship",
  "drake",
  "airship",
  "submarine",
];

function jsonWorld(value: unknown): WorldMapData | undefined {
  if (!isRecord(value)) return undefined;
  const width = integer(value.width);
  const height = integer(value.height);
  if (width === null || height === null) return undefined;
  const modes: Partial<Record<WorldMode, readonly string[]>> = {};
  if (isRecord(value.modes)) {
    for (const mode of WORLD_MODES) {
      const rows = value.modes[mode];
      if (!Array.isArray(rows)) continue;
      const strings = rows.filter((row): row is string => typeof row === "string");
      if (strings.length !== height || strings.some((row) => row.length !== width)) continue;
      modes[mode] = strings;
    }
  }
  const points = records(value.points).flatMap((entry) => {
    const point = integer(entry.point);
    const cell = jsonCell(entry.cell);
    if (point === null || cell === null) return [];
    return [{ point, cell, name: text(entry.name) ?? "" }];
  });
  // Old exports have no terrain layer. Keep the world map usable for route data, but give the
  // fake game an explicit empty grid so `cells` reports the missing data instead of guessing.
  const terrainRows = Array.isArray(value.terrain)
    ? value.terrain.filter((row): row is string => typeof row === "string")
    : [];
  const terrain =
    terrainRows.length === height && terrainRows.every((row) => row.split(",").length === width)
      ? terrainRows
      : [];
  return { width, height, terrain, modes, points };
}

function jsonWorldExits(value: unknown): WorldExit[] {
  return records(value).flatMap((entry) => {
    const to = integer(entry.to);
    const point = integer(entry.point);
    return to === null || point === null ? [] : [{ to, point }];
  });
}

function jsonPoints(value: unknown): GameMapPointEntry[] {
  return records(value).flatMap((entry) => {
    const id = integer(entry.id) ?? integer(entry.point);
    const cell = jsonCell(entry.cell);
    if (id === null || cell === null) return [];
    const layer = integer(entry.layer);
    const direction = integer(entry.direction);
    return [
      {
        id,
        cell,
        ...(layer === null ? {} : { layer }),
        ...(direction === null ? {} : { direction }),
      },
    ];
  });
}

function jsonSolids(value: unknown): MapSolid[] {
  return records(value).flatMap((entry) => {
    const cell = jsonCell(entry.cell);
    const name = text(entry.name);
    if (cell === null || name === undefined) return [];
    const objectType = integer(entry.objectType);
    const condition = jsonConditions(entry.condition);
    return [
      {
        entityId: integer(entry.entityId),
        cell,
        name,
        objectType,
        scriptId: integer(entry.scriptId),
        file: text(entry.file) ?? "",
        layer: nullableText(entry.layer),
        ...(condition === null ? {} : { condition }),
        ...jsonActionDirectionField(entry),
      },
    ];
  });
}

function jsonSwitchReference(value: unknown): MapSwitchReference | null {
  if (!isRecord(value)) return null;
  const entityId = integer(value.entityId);
  const cell = jsonCell(value.cell);
  const file = text(value.file);
  if (entityId === null || cell === null || file === undefined) return null;
  return { entityId, file, cell, name: text(value.name) ?? "" };
}

function jsonDoorSwitches(value: unknown): MapDoorSwitch[] {
  return records(value).flatMap((entry) => {
    if (!isRecord(entry.door)) return [];
    const doorCell = jsonCell(entry.door.cell);
    const doorName = text(entry.door.name);
    const scriptId = integer(entry.scriptId);
    const scriptName = text(entry.scriptName);
    if (
      doorCell === null ||
      doorName === undefined ||
      scriptId === null ||
      scriptName === undefined
    ) {
      return [];
    }
    return [
      {
        door: {
          entityId: integer(entry.door.entityId),
          cell: doorCell,
          name: doorName,
        },
        switch: jsonSwitchReference(entry.switch),
        scriptId,
        scriptName,
        self: entry.self === true,
      },
    ];
  });
}

export function parseGameMapFile(value: unknown): GameMapFile | null {
  if (!isRecord(value)) return null;
  const id = integer(value.id);
  if (id === null || id <= 0) return null;
  const world = jsonWorld(value.world);
  return {
    id,
    name: text(value.name) ?? "",
    title: jsonTitle(value.title),
    packageName: text(value.packageName) ?? "",
    assetName: text(value.assetName) ?? "",
    titleKey: nullableText(value.titleKey),
    areaId: integer(value.areaId),
    saveAvailable: typeof value.saveAvailable === "boolean" ? value.saveAvailable : null,
    requiredStepsMin: integer(value.requiredStepsMin),
    requiredStepsMax: integer(value.requiredStepsMax),
    subtractSteps: integer(value.subtractSteps),
    width: integer(value.width),
    height: integer(value.height),
    chests: jsonChests(value.chests),
    exits: jsonExits(value.exits),
    events: jsonEvents(value.events),
    jumps: jsonJumps(value.jumps),
    npcs: jsonNpcs(value.npcs),
    hiddenItems: jsonHiddenItems(value.hiddenItems),
    hiddenItemSkipped: integer(value.hiddenItemSkipped) ?? 0,
    savePoints: jsonMarkers(value.savePoints),
    restorePoints: jsonMarkers(value.restorePoints),
    moveAreas: jsonMoveAreas(value.moveAreas),
    collision: jsonCollision(value.collision),
    damage: jsonValueLayers(value.damage),
    hiddenPassages: jsonValueLayers(value.hiddenPassages),
    toLayers: jsonToLayers(value.toLayers),
    unresolved: jsonUnresolved(value.unresolved),
    ...(Array.isArray(value.solids) ? { solids: jsonSolids(value.solids) } : {}),
    ...(Array.isArray(value.doors) ? { doors: jsonDoorSwitches(value.doors) } : {}),
    ...(world === undefined ? {} : { world }),
    worldExits: jsonWorldExits(value.worldExits),
    ...(Array.isArray(value.points) ? { points: jsonPoints(value.points) } : {}),
  };
}

const ITEM_KINDS: readonly ItemKind[] = [
  "item",
  "weapon",
  "armor",
  "magic",
  "command",
  "gil",
  "other",
];

function jsonRestores(value: unknown): ItemRestores | null {
  if (!isRecord(value)) return null;
  const hp = integer(value.hp);
  const mp = integer(value.mp);
  const hpPercent = num(value.hpPercent);
  const mpPercent = num(value.mpPercent);
  const fullHp = value.fullHp === true ? true : undefined;
  const fullMp = value.fullMp === true ? true : undefined;
  if (
    hp === null &&
    mp === null &&
    hpPercent === undefined &&
    mpPercent === undefined &&
    fullHp === undefined &&
    fullMp === undefined
  )
    return null;
  return {
    ...(hp === null ? {} : { hp }),
    ...(mp === null ? {} : { mp }),
    ...(hpPercent === undefined ? {} : { hpPercent }),
    ...(mpPercent === undefined ? {} : { mpPercent }),
    ...(fullHp === undefined ? {} : { fullHp }),
    ...(fullMp === undefined ? {} : { fullMp }),
  };
}

function jsonRevive(value: unknown): ItemRevive | null {
  if (!isRecord(value)) return null;
  const hp = integer(value.hp);
  const hpPercent = num(value.hpPercent);
  const fullHp = value.fullHp === true ? true : undefined;
  if (hp === null && hpPercent === undefined && fullHp === undefined) return null;
  return {
    ...(hp === null ? {} : { hp }),
    ...(hpPercent === undefined ? {} : { hpPercent }),
    ...(fullHp === undefined ? {} : { fullHp }),
  };
}

function stringArray(value: unknown): string[] {
  return Array.isArray(value)
    ? value.filter((item): item is string => typeof item === "string")
    : [];
}

function jsonItem(value: unknown, fallbackId: number): GameItem | null {
  if (!isRecord(value)) return null;
  const id = integer(value.id) ?? fallbackId;
  if (id <= 0) return null;
  const rawKind = text(value.kind) ?? "other";
  const kind = ITEM_KINDS.find((candidate) => candidate === rawKind) ?? "other";
  return {
    id,
    kind,
    typeId: integer(value.typeId),
    typeValue: integer(value.typeValue),
    nameKey: nullableText(value.nameKey),
    names: jsonTitle(value.names) ?? { ja: null, en: null, zhc: null },
    restores: jsonRestores(value.restores),
    revive: jsonRevive(value.revive),
    cures: stringArray(value.cures),
  };
}

export function parseGameItems(value: unknown): GameItem[] {
  if (!isRecord(value)) return [];
  return Object.entries(value).flatMap(([key, entry]) => {
    const item = jsonItem(entry, integer(key) ?? 0);
    return item === null ? [] : [item];
  });
}
