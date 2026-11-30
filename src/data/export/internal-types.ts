/** Shared types re-exported through types.ts without creating module cycles. */

export type {
  CellRect,
  CellTuple,
  ContentEntry,
  EntityCondition,
  EntityConditions,
  EntityParse,
  EventTrigger,
  GameHiddenItem,
  GameItem,
  GameMapChest,
  GameMapFile,
  GameMapNpc,
  GameMapPoint,
  GameMapPointEntry,
  InlineEventLayer,
  InlineScript,
  ItemKind,
  JumpFacing,
  JumpKind,
  JumpSkip,
  MapExit,
  MapFileSet,
  MapJump,
  MapResource,
  Marker,
  MoveArea,
  Npc,
  ParsedMap,
  NamedJsonFile,
  ToLayer,
  TrilingualNames,
  UnresolvedObject,
  ValueLayer,
  VehicleKind,
  WorldArrival,
  WorldExit,
  WorldMapData,
  WorldMode,
} from "./types.ts";

export interface MapBounds {
  readonly width: number;
  readonly height: number;
}

export interface MessageTables {
  readonly ja: ReadonlyMap<string, string>;
  readonly en: ReadonlyMap<string, string>;
  readonly zhc: ReadonlyMap<string, string>;
}
