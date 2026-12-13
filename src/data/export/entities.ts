/**
 * Entities, event layers, conditional openings, NPCs, treasure and script-granted hidden items
 * (docs/migration-plan.md §6, M2a). These functions only transform already-read JSON values.
 */

import { isRecord, list, records, text } from "../../shared/index.ts";
import { actionDirectionFields } from "./action-direction.ts";
import { csvInteger, noneAsNull } from "./csv.ts";
import type {
  EntityConditions,
  EntityParse,
  CellTuple,
  EventTrigger,
  GameHiddenItem,
  GameMapChest,
  GameMapPointEntry,
  InlineEventLayer,
  InlineScript,
  MapExit,
  Marker,
  MoveArea,
  Npc,
  NamedJsonFile,
  ToLayer,
  TransportKind,
  UnresolvedObject,
  VehicleKind,
} from "./types.ts";
import type { MapBounds } from "./internal-types.ts";
import {
  transportFieldsForObject,
  vehicleAfterExitForObject,
  vehicleFromScript,
  type ExitVehicleContext,
  type ObjectTransportFields,
} from "./vehicles.ts";
import {
  objectCell,
  objectName,
  objectRect,
  objectType,
  propertyValue,
  tileLayers,
} from "./tiled.ts";

const WORLD_MAP_ID = 1;
/** PointIn objects sit in one of these object groups; their names carry the floor height. */
const OBJECT_LAYER_Z: ReadonlyMap<string, number> = new Map([
  ["BottomObject", 0],
  ["GroundObject", 1],
  ["UpperObject", 2],
]);
const KNOWN_OBJECT_TYPES = new Set([
  0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 16, 17, 18, 19, 20, 22, 23, 25, 26, 28,
]);

function entityObjects(value: unknown): {
  objects: unknown[];
  unresolved: UnresolvedObject[];
} {
  const objects: unknown[] = [];
  const unresolved: UnresolvedObject[] = [];
  for (const layer of tileLayers(value)) {
    for (const object of records(layer.objects)) {
      objects.push(object);
      const type = objectType(object);
      if (type === null) {
        unresolved.push({
          file: "entity_default.json",
          objectType: null,
          name: objectName(object),
          reason: "缺少 object_type",
        });
      } else if (!KNOWN_OBJECT_TYPES.has(type)) {
        unresolved.push({
          file: "entity_default.json",
          objectType: type,
          name: objectName(object),
          reason: `未知 object_type ${type}`,
        });
      }
    }
  }
  return { objects, unresolved };
}

export function dedupePoints(points: readonly GameMapPointEntry[]): GameMapPointEntry[] {
  const seen = new Set<string>();
  return points.filter((point) => {
    const key = `${point.id}:${point.cell[0]},${point.cell[1]}:${point.layer ?? "-"}`;
    if (seen.has(key)) return false;
    seen.add(key);
    return true;
  });
}

/**
 * PointIn is object_type 0 and its object_id is the number a GotoMap point_id names.
 * 11-23: the number is not the array index; some maps skip ids (map 1 has 20 then 31).
 */
export function parseEntityPoints(value: unknown): GameMapPointEntry[] {
  const points: GameMapPointEntry[] = [];
  for (const layer of tileLayers(value)) {
    const layerZ = OBJECT_LAYER_Z.get(text(layer.name) ?? "");
    for (const object of records(layer.objects)) {
      if (objectType(object) !== 0) continue;
      const id = csvInteger(propertyValue(object, "object_id"));
      const cell = objectCell(object);
      if (id === null || cell === null) continue;
      const direction = csvInteger(propertyValue(object, "direction"));
      points.push({
        id,
        cell,
        ...(layerZ === undefined ? {} : { layer: layerZ }),
        ...(direction === null ? {} : { direction }),
      });
    }
  }
  return dedupePoints(points);
}

function isWorldMapName(name: string): boolean {
  return /ワールドマップ|第[一二三]世界/u.test(name);
}

function dedupeMarkers(markers: readonly Marker[]): Marker[] {
  const seen = new Set<string>();
  return markers.filter((marker) => {
    const key = `${marker.cell[0]},${marker.cell[1]}`;
    if (seen.has(key)) return false;
    seen.add(key);
    return true;
  });
}

function npcObject(object: unknown, file: string): Npc | null {
  const type = objectType(object);
  const cell = objectCell(object);
  const name = objectName(object);
  if ((type !== 6 && type !== 17) || cell === null || name === "") return null;
  return {
    cell,
    name,
    objectType: type,
    file,
    entityId: csvInteger(propertyValue(object, "entity_id")),
    messageKey: noneAsNull(text(propertyValue(object, "message_key"))),
    scriptId: csvInteger(propertyValue(object, "script_id")),
    shopId: type === 17 ? csvInteger(propertyValue(object, "product_group_id")) : null,
    ...actionDirectionFields(object),
  };
}

function dedupeNpcs(npcs: readonly Npc[]): Npc[] {
  const seen = new Set<string>();
  return npcs.filter((npc) => {
    const key =
      npc.entityId === null
        ? `${npc.cell[0]},${npc.cell[1]},${npc.name}`
        : `entity:${npc.entityId}`;
    if (seen.has(key)) return false;
    seen.add(key);
    return true;
  });
}

function requirementFields(
  object: unknown,
  transportationKinds: ReadonlyMap<number, TransportKind> | undefined,
): ObjectTransportFields {
  return transportFieldsForObject(object, transportationKinds);
}

function afterExitField(
  object: unknown,
  vehicles: ExitVehicleContext,
): {
  readonly vehicleAfterExit?: VehicleKind;
  readonly vehicleSource?: "script";
} {
  const vehicle = vehicleAfterExitForObject(object, vehicles);
  return vehicle === null ? {} : { vehicleAfterExit: vehicle, vehicleSource: "script" };
}

/**
 * Real FF5 restore points (healing pots, springs, and free sleepable beds such as
 * `sc_sty_marineship` / `sc_e_0432:休息できる`) are scripted `Entity` (object_type 5) or `Event`
 * (object_type 2) objects with `action_id=2` (`RunScript`) and `script_id>0`.
 *
 * 11-25 live map 39 (4,9) `ベッド頭(左)`: decompiled `MapConstants.ObjectType` shows 10 is
 * `AnimEntity` (`Last.Map.PropertyDefaultAnimEntity` / `Last.Entity.Field.FieldMapObjectAnimDefault`),
 * and `Data/Master/action.csv` / `Last.Map.EventActionDefine.NoneActionId` shows `action_id=0`
 * performs no action. All 24 `ベッド頭` sprites across FF5 have `object_type=10`, `action_id=0`,
 * `script_id=0`, `collision=false`, `front=true` — decorative foreground overlays for sleep
 * cutscenes, never interactable beds. `object_type=0` (`PointIn`) arrival markers named `休憩所`
 * are not restore points either.
 */
const RESTORE_POINT_NAME = /回復|休憩|休息|少し眠る|HP\/MP完全回復/u;

function isRestorePointObject(object: unknown, type: number | null, name: string): boolean {
  if (!RESTORE_POINT_NAME.test(name) || name.includes("制御用")) return false;
  if (type === 0 || type === 1) return false;
  const actionId = csvInteger(propertyValue(object, "action_id"));
  const scriptId = csvInteger(propertyValue(object, "script_id"));
  if (actionId === 0 || scriptId === 0) return false;
  if (type === 10 && (scriptId === null || scriptId <= 0)) return false;
  return true;
}

/** treasure_box.csv is authoritative; pick_up/icon are fallbacks when that table is absent. */
export function parseEntity(
  value: unknown,
  treasureTypes?: ReadonlyMap<number, number>,
  vehicles: ExitVehicleContext = {},
): EntityParse {
  const { objects, unresolved } = entityObjects(value);
  const chests: GameMapChest[] = [];
  const exits: MapExit[] = [];
  const npcs: Npc[] = [];
  const savePoints: Marker[] = [];
  const restorePoints: Marker[] = [];
  const moveAreas: MoveArea[] = [];
  const toLayers: ToLayer[] = [];
  const points = parseEntityPoints(value);

  for (const object of objects) {
    const type = objectType(object);
    const cell = objectCell(object);
    const name = objectName(object);
    if (type === 7 && cell !== null) {
      const contentId = csvInteger(propertyValue(object, "content_id"));
      if (contentId !== null) {
        const icon = csvInteger(propertyValue(object, "interactive_icon_type"));
        const flagId = csvInteger(propertyValue(object, "flag_id"));
        const treasureType = flagId === null ? undefined : treasureTypes?.get(flagId);
        chests.push({
          cell,
          name,
          contentId,
          contentNum: csvInteger(propertyValue(object, "content_num")),
          flagId,
          hidden:
            treasureType !== undefined
              ? treasureType === 2
              : propertyValue(object, "pick_up") === true || icon === 6,
          ...actionDirectionFields(object),
        });
      }
    } else if (type === 3 && cell !== null) {
      const toMap = csvInteger(propertyValue(object, "map_id"));
      if (toMap !== null && toMap > 0) {
        exits.push({
          cell,
          name,
          toMap,
          toPoint: csvInteger(propertyValue(object, "point_id")),
          kind: "goto",
          ...requirementFields(object, vehicles.transportationKinds),
          ...afterExitField(object, vehicles),
        });
      }
    } else if (type === 2 && cell !== null && isWorldMapName(name)) {
      exits.push({
        cell,
        name,
        toMap: WORLD_MAP_ID,
        toPoint: null,
        kind: "world",
        ...requirementFields(object, vehicles.transportationKinds),
        ...afterExitField(object, vehicles),
      });
    } else if (type === 4 && cell !== null) {
      toLayers.push({
        cell,
        layer: csvInteger(propertyValue(object, "layer")),
      });
    } else if (type === 6 || type === 17) {
      const npc = npcObject(object, "entity_default.json");
      if (npc !== null) npcs.push(npc);
      // 12-14 live: Wind Shrine 2F (map 203) has type-0 `セーブポイント_1/_2` objects. They are the
      // arrival points next to the same-named GotoMap into the sanctuary (map 204, the real type-9
      // `SavePoint`), so the save menu stayed grey there. Eight such decoys exist in FF5.
    } else if (type !== 0 && cell !== null && /セーブポイント|SavePoint/u.test(name)) {
      savePoints.push({
        cell,
        name,
        objectType: type,
        ...actionDirectionFields(object),
      });
    } else if (cell !== null && isRestorePointObject(object, type, name)) {
      restorePoints.push({
        cell,
        name,
        objectType: type,
        ...actionDirectionFields(object),
      });
    } else if (type === 13) {
      const rect = objectRect(object);
      if (rect !== null && cell !== null) moveAreas.push({ cell, rect, name });
    }
  }

  return {
    chests,
    exits,
    points,
    npcs,
    savePoints: dedupeMarkers(savePoints),
    restorePoints: dedupeMarkers(restorePoints),
    moveAreas,
    toLayers,
    unresolved,
  };
}

/**
 * A scripted world event whose script runs ChangeMap is an entrance that GotoMap objects do not
 * expose. 11-11: omitting one such entrance made route analysis scan the whole world map.
 */
export function parseEventExits(
  entities: unknown,
  scriptNames: ReadonlyMap<number, string>,
  scripts: readonly InlineScript[],
  transportationKinds?: ReadonlyMap<number, TransportKind>,
): MapExit[] {
  const found: MapExit[] = [];
  const seen = new Set<string>();
  for (const object of entityObjects(entities).objects) {
    if (objectType(object) !== 2) continue;
    const scriptId = csvInteger(propertyValue(object, "script_id"));
    const cell = objectCell(object);
    if (scriptId === null || cell === null) continue;
    const scriptName = scriptNames.get(scriptId);
    if (scriptName === undefined) continue;
    const script = scripts.find((entry) => entry.name === scriptName);
    if (script === undefined || !isRecord(script.value)) continue;
    const name = objectName(object);
    const afterExit = vehicleFromScript(script.value, transportationKinds);
    for (const mnemonic of records(script.value.Mnemonics)) {
      if (text(mnemonic.mnemonic) !== "ChangeMap") continue;
      const operands = mnemonic.operands;
      if (!isRecord(operands)) continue;
      const values = list(operands.iValues);
      const toMap = csvInteger(values[0]);
      if (toMap === null || toMap <= 0 || toMap === WORLD_MAP_ID) continue;
      const point = csvInteger(values[1]);
      const toPoint = point !== null && point > 0 ? point : null;
      const key = `${cell[0]},${cell[1]}:${toMap}:${toPoint ?? "-"}`;
      if (seen.has(key)) continue;
      seen.add(key);
      found.push({
        cell,
        name,
        toMap,
        toPoint,
        kind: "event",
        ...requirementFields(object, transportationKinds),
        ...(afterExit === null
          ? {}
          : { vehicleAfterExit: afterExit, vehicleSource: "script" as const }),
      });
    }
  }
  return found;
}

/** Decode one map's package entity entries; one bad inline entry does not drop the others. */
export function parsePackageEntityLayers(value: unknown, mapName: string): InlineEventLayer[] {
  if (!isRecord(value) || !Array.isArray(value.map)) return [];
  const maps = value.map.filter((entry): entry is Record<string, unknown> => isRecord(entry));
  const map = maps.find((entry) => text(entry.name) === mapName) ?? maps[0];
  if (map === undefined) return [];
  const layers: InlineEventLayer[] = [];
  for (const entity of records(map.entity)) {
    const name = text(entity.name) ?? "";
    const inline = text(entity.inline) ?? "";
    if (name === "" || inline === "") continue;
    try {
      layers.push({
        name,
        value: JSON.parse(Buffer.from(inline, "base64").toString("utf8")) as unknown,
      });
    } catch {
      // One unreadable inline layer must not drop the rest of the map.
    }
  }
  return layers;
}

interface FlowInstruction {
  readonly mnemonic: string;
  readonly values: readonly number[];
  readonly flag: string | null;
  readonly op: string | null;
}

function flowInstructions(value: unknown): FlowInstruction[] | null {
  if (!isRecord(value) || !Array.isArray(value.Mnemonics)) return null;
  const out: FlowInstruction[] = [];
  for (const entry of records(value.Mnemonics)) {
    const operands = isRecord(entry.operands) ? entry.operands : {};
    const strings = list(operands.sValues).map((item) => text(item) ?? "");
    out.push({
      mnemonic: text(entry.mnemonic) ?? "",
      values: list(operands.iValues).map((item) => csvInteger(item) ?? 0),
      flag: strings[0] === undefined || strings[0] === "" ? null : strings[0],
      op: strings[1] === undefined || strings[1] === "" ? null : strings[1],
    });
  }
  return out;
}

/**
 * Read one SetEntities layer's opening flow. A Branch [flag, value, target] with `＝` jumps when
 * equal, so the straight-line path wants value on a taken branch and its boolean opposite on
 * fallthrough. Merges, loops, unknown operators and repeated SetEntities return null, not a guess.
 */
export function layerCondition(value: unknown, layerName: string): EntityConditions {
  const code = flowInstructions(value);
  if (code === null || layerName === "") return null;
  const sets = code.flatMap((instruction, index) =>
    instruction.mnemonic === "SetEntities" && instruction.flag === layerName ? [index] : [],
  );
  if (sets.length !== 1) return null;
  const target = sets[0];
  if (target === undefined) return null;
  const conditions: { flag: string; index: number; value: number }[] = [];
  const seen = new Set<number>();
  let current = target;
  for (let guard = 0; guard < 500; guard += 1) {
    if (seen.has(current)) return null;
    seen.add(current);
    const instruction = code[current];
    if (instruction === undefined) return conditions.reverse();
    if (["Call", "Exit", "Return", "ChangeScript"].includes(instruction.mnemonic)) {
      return conditions.reverse();
    }
    const predecessors: {
      readonly index: number;
      readonly kind: "branch" | "jump" | "fall";
    }[] = [];
    const previous = current - 1;
    if (previous >= 0) {
      const before = code[previous];
      if (
        before !== undefined &&
        !["Exit", "Return", "Jump", "ChangeScript"].includes(before.mnemonic)
      ) {
        predecessors.push({ index: previous, kind: "fall" });
      }
    }
    code.forEach((candidate, index) => {
      if (candidate.mnemonic === "Branch" && candidate.values[2] === current) {
        predecessors.push({ index, kind: "branch" });
      } else if (candidate.mnemonic === "Jump" && candidate.values[0] === current) {
        predecessors.push({ index, kind: "jump" });
      }
    });
    if (predecessors.length === 0) return conditions.reverse();
    if (predecessors.length > 1) return conditions.reverse();
    const predecessor = predecessors[0];
    if (predecessor === undefined) return null;
    const before = code[predecessor.index];
    if (before === undefined) return null;
    if (predecessor.kind === "branch") {
      if (before.op !== "＝" || before.flag === null) return null;
      const flagIndex = before.values[0];
      const flagValue = before.values[1];
      if (flagIndex === undefined || flagValue === undefined) return null;
      if (current === before.values[2]) {
        conditions.push({
          flag: before.flag,
          index: flagIndex,
          value: flagValue,
        });
      } else if (current === predecessor.index + 1) {
        if (flagValue !== 0 && flagValue !== 1) return null;
        conditions.push({
          flag: before.flag,
          index: flagIndex,
          value: flagValue === 1 ? 0 : 1,
        });
      } else {
        return null;
      }
    } else if (predecessor.kind === "fall" && before.mnemonic === "Branch") {
      if (before.op !== "＝" || before.flag === null) return null;
      const flagIndex = before.values[0];
      const flagValue = before.values[1];
      if (flagIndex === undefined || flagValue === undefined) return null;
      if (flagValue !== 0 && flagValue !== 1) return null;
      conditions.push({
        flag: before.flag,
        index: flagIndex,
        value: flagValue === 1 ? 0 : 1,
      });
    }
    current = predecessor.index;
  }
  return null;
}

/** The object's own collision flag; `undefined` is kept distinct from an explicit false. */
function objectSolid(object: unknown): boolean | null {
  const value = propertyValue(object, "collision");
  return typeof value === "boolean" ? value : null;
}

function encounterGroupOf(value: unknown): number | null {
  if (!isRecord(value)) return null;
  for (const entry of records(value.Mnemonics)) {
    if (!/^Encount/iu.test(text(entry.mnemonic) ?? "")) continue;
    const operands = isRecord(entry.operands) ? entry.operands : {};
    const group = list(operands.iValues)
      .map((item) => csvInteger(item) ?? 0)
      .find((item) => item > 0);
    if (group !== undefined) return group;
  }
  return null;
}

export interface EventScripts {
  readonly scripts?: readonly NamedJsonFile[];
  readonly scriptNames?: ReadonlyMap<number, string>;
  readonly monsterParties?: ReadonlyMap<number, readonly number[]>;
  readonly transportationKinds?: ReadonlyMap<number, TransportKind>;
}

function encounterFor(
  scriptId: number | null,
  scripts: EventScripts | undefined,
): { groupId: number | null; monsterIds: readonly number[] | null } {
  if (scriptId === null || scripts === undefined) return { groupId: null, monsterIds: null };
  const name = scripts.scriptNames?.get(scriptId);
  if (name === undefined) return { groupId: null, monsterIds: null };
  const script = scripts.scripts?.find(
    (entry) => entry.file === name || entry.file === `${name}.json`,
  );
  if (script === undefined) return { groupId: null, monsterIds: null };
  const groupId = encounterGroupOf(script.value);
  if (groupId === null) return { groupId: null, monsterIds: null };
  return { groupId, monsterIds: scripts.monsterParties?.get(groupId) ?? null };
}

export function parseEventFile(
  file: string,
  value: unknown,
  scripts?: EventScripts,
  layerName: string | null = null,
  condition: EntityConditions = null,
  inline = false,
): EventTrigger[] {
  const triggers: EventTrigger[] = [];
  for (const layer of tileLayers(value)) {
    for (const object of records(layer.objects)) {
      const name = objectName(object);
      const type = objectType(object);
      const scriptId = csvInteger(propertyValue(object, "script_id"));
      const named = /^(?:sc_|ev_e_)/u.test(name);
      const boss = type === 10;
      // A solid type 5 with a script can be a door or switch, not merely decoration.
      const scriptedSolid = type === 5 && scriptId !== null && scriptId > 0;
      if (!named && !boss && !scriptedSolid && !(type === 2 && scriptId !== null && scriptId > 0)) {
        continue;
      }
      if (name === "" && !boss) continue;
      const encounter = encounterFor(scriptId, scripts);
      triggers.push({
        file,
        name,
        cell: objectCell(object),
        rect: objectRect(object),
        scriptId,
        objectType: type,
        entityId: csvInteger(propertyValue(object, "entity_id")),
        solid: objectSolid(object),
        encounterGroupId: encounter.groupId,
        monsterIds: encounter.monsterIds,
        layer: layerName,
        condition,
        inline,
        ...requirementFields(object, scripts?.transportationKinds),
        ...actionDirectionFields(object),
      });
    }
  }
  return triggers;
}

/** Scripted type 2 and 5 objects can live directly in entity_default without an ev_e file. */
export function parseEntityEvents(
  entity: unknown,
  scripts?: EventScripts,
  layerName = "entity_default",
): EventTrigger[] {
  const triggers: EventTrigger[] = [];
  for (const object of entityObjects(entity).objects) {
    const type = objectType(object);
    if (type !== 2 && type !== 5) continue;
    const scriptId = csvInteger(propertyValue(object, "script_id"));
    if (scriptId === null || scriptId <= 0) continue;
    const name = objectName(object);
    if (name === "") continue;
    const encounter = encounterFor(scriptId, scripts);
    triggers.push({
      file: "entity_default.json",
      name,
      cell: objectCell(object),
      rect: objectRect(object),
      scriptId,
      objectType: type,
      entityId: csvInteger(propertyValue(object, "entity_id")),
      solid: objectSolid(object),
      encounterGroupId: encounter.groupId,
      monsterIds: encounter.monsterIds,
      layer: layerName,
      condition: null,
      inline: false,
      ...requirementFields(object, scripts?.transportationKinds),
      ...actionDirectionFields(object),
    });
  }
  return triggers;
}

/** A same entity_id and name in entity_default supplies the authoritative event cell. */
export function alignEventTriggerCells(
  events: readonly EventTrigger[],
  entity: unknown,
): EventTrigger[] {
  const objects = entityObjects(entity).objects;
  const byId = new Map<number, unknown[]>();
  for (const object of objects) {
    const id = csvInteger(propertyValue(object, "entity_id"));
    if (id !== null) byId.set(id, [...(byId.get(id) ?? []), object]);
  }
  const sameName = (candidates: readonly unknown[], name: string): unknown[] =>
    candidates.filter((object) => objectName(object) === name);
  return events.map((event) => {
    if (event.entityId === null) return event;
    const match = sameName(byId.get(event.entityId) ?? [], event.name)[0];
    if (match === undefined) return event;
    const cell = objectCell(match);
    if (cell === null) return event;
    return { ...event, cell, rect: objectRect(match) };
  });
}

export function parseEventNpcs(file: string, value: unknown): Npc[] {
  const npcs: Npc[] = [];
  for (const layer of tileLayers(value)) {
    for (const object of records(layer.objects)) {
      const npc = npcObject(object, file);
      if (npc !== null) npcs.push(npc);
    }
  }
  return npcs;
}

function puppetSetPositions(value: unknown): Map<number, CellTuple[]> {
  const found = new Map<number, CellTuple[]>();
  if (!isRecord(value)) return found;
  const instructions = records(value.Mnemonics);
  const integerValues = (entry: Record<string, unknown>): number[] => {
    const operands = isRecord(entry.operands) ? entry.operands : {};
    return list(operands.iValues).map((item) => csvInteger(item) ?? 0);
  };
  for (const instruction of instructions) {
    if (text(instruction.mnemonic) !== "SetPuppet") continue;
    const values = integerValues(instruction);
    const entityId = values[1];
    const entry = values[2];
    if (entityId === undefined || entityId <= 0 || entry === undefined) continue;
    const end = instructions.findIndex(
      (candidate, candidateIndex) => candidateIndex > entry && (text(candidate.label) ?? "") !== "",
    );
    for (const move of instructions.slice(entry, end < 0 ? instructions.length : end)) {
      if (text(move.mnemonic) !== "SetPos") continue;
      const operands = integerValues(move);
      if (operands[3] !== 0) continue;
      const x = operands[0];
      const y = operands[1];
      if (x === undefined || y === undefined) continue;
      const cells = found.get(entityId) ?? [];
      if (!cells.some((cell) => cell[0] === x && cell[1] === y)) cells.push([x, y]);
      found.set(entityId, cells);
    }
  }
  return found;
}

/**
 * An off-screen NPC is interactable only after its script moves it on-map. If its own script has
 * exactly one direct SetPos bound to that entity, expose that as the plan cell and retain the
 * Tiled spawn cell for the simulator. Multiple/unknown positions stay unresolved, never guessed.
 */
export function npcInteractionCells(
  npcs: readonly Npc[],
  scripts: readonly NamedJsonFile[],
  scriptNames: ReadonlyMap<number, string> | undefined,
  bounds: MapBounds | undefined,
): Npc[] {
  if (scriptNames === undefined || bounds === undefined) return [...npcs];
  const byName = scriptByName(scripts);
  return npcs.map((npc) => {
    if (npc.scriptId === null || npc.entityId === null || cellInside(npc.cell, bounds)) return npc;
    const scriptName = scriptNames.get(npc.scriptId);
    const positions =
      scriptName === undefined ? undefined : puppetSetPositions(byName.get(scriptName));
    const onMap = (positions?.get(npc.entityId) ?? []).filter((cell) => cellInside(cell, bounds));
    const cell = onMap.length === 1 ? onMap[0] : undefined;
    return cell === undefined ? npc : { ...npc, spawnCell: npc.cell, cell };
  });
}

const ITEM_GRANT_PATTERN =
  /(?:get|add|give|receive|obtain|pick|take).*(?:item|treasure|content|present)|(?:item|treasure|content|present).*(?:get|add|give|receive|obtain|pick|take)/iu;
const ITEM_GRANT_EXCLUDE =
  /check|has|have|count|num|exist|select|use|sell|buy|menu|window|kind|name|info|condition|flag/iu;

export function isItemGrantMnemonic(name: string): boolean {
  return ITEM_GRANT_PATTERN.test(name) && !ITEM_GRANT_EXCLUDE.test(name);
}

interface ScriptItemGrant {
  readonly contentId: number;
  readonly contentNum: number | null;
}

/** The first positive operand is the content id and the next positive operand is its count. */
export function scriptItemGrants(value: unknown): ScriptItemGrant[] {
  const grants: ScriptItemGrant[] = [];
  if (!isRecord(value)) return grants;
  const seen = new Set<string>();
  for (const entry of records(value.Mnemonics)) {
    const mnemonic = text(entry.mnemonic) ?? "";
    if (!isItemGrantMnemonic(mnemonic)) continue;
    const operands = isRecord(entry.operands) ? entry.operands : {};
    const values = list(operands.iValues).map((item) => csvInteger(item) ?? 0);
    const idIndex = values.findIndex((item) => item > 0);
    if (idIndex < 0) continue;
    const contentId = values[idIndex] ?? 0;
    if (contentId <= 0) continue;
    const next = values[idIndex + 1];
    const contentNum = next !== undefined && next > 0 ? next : null;
    const key = `${contentId}:${contentNum ?? "-"}`;
    if (seen.has(key)) continue;
    seen.add(key);
    grants.push({ contentId, contentNum });
  }
  return grants;
}

function scriptByName(scripts: readonly NamedJsonFile[]): Map<string, unknown> {
  const byName = new Map<string, unknown>();
  for (const script of scripts) {
    byName.set(script.file, script.value);
    if (script.file.endsWith(".json")) {
      byName.set(script.file.slice(0, -".json".length), script.value);
    }
  }
  return byName;
}

function mergeHiddenItems(items: readonly GameHiddenItem[]): GameHiddenItem[] {
  const seen = new Set<string>();
  return items.filter((item) => {
    const key = `${item.cell[0]},${item.cell[1]}:${item.contentId}:${item.script ?? ""}`;
    if (seen.has(key)) return false;
    seen.add(key);
    return true;
  });
}

export interface ScriptHiddenParse {
  readonly items: GameHiddenItem[];
  readonly skipped: number;
}

export type HiddenItemsParse = ScriptHiddenParse;

export interface HiddenItemTrigger {
  readonly scriptId: number;
  readonly cell: readonly [number, number] | null;
}

function cellInside(cell: readonly [number, number], bounds: MapBounds | undefined): boolean {
  if (bounds === undefined) return true;
  return cell[0] >= 0 && cell[1] >= 0 && cell[0] < bounds.width && cell[1] < bounds.height;
}

function scriptTriggerCells(
  entity: unknown,
  scriptNames: ReadonlyMap<number, string> | undefined,
  extra: readonly HiddenItemTrigger[],
): Map<string, (readonly [number, number])[]> {
  const out = new Map<string, (readonly [number, number])[]>();
  if (scriptNames === undefined) return out;
  const add = (scriptId: number | null, cell: readonly [number, number] | null): void => {
    if (scriptId === null || cell === null) return;
    const name = scriptNames.get(scriptId);
    if (name === undefined) return;
    const found = out.get(name) ?? [];
    if (!found.some((known) => known[0] === cell[0] && known[1] === cell[1])) found.push(cell);
    out.set(name, found);
  };
  for (const object of entityObjects(entity).objects) {
    add(csvInteger(propertyValue(object, "script_id")), objectCell(object));
  }
  for (const trigger of extra) add(trigger.scriptId, trigger.cell);
  return out;
}

/**
 * Group rewards by script and item. Keep one in-map entity cell, else an in-map trigger, else
 * count the item as skipped; this removes duplicate and off-map placeholders.
 */
export function parseScriptHiddenItemsDetailed(
  entity: unknown,
  scripts: readonly NamedJsonFile[],
  scriptNames: ReadonlyMap<number, string> | undefined,
  bounds?: MapBounds,
  triggers: readonly HiddenItemTrigger[] = [],
): ScriptHiddenParse {
  if (scriptNames === undefined) return { items: [], skipped: 0 };
  const byName = scriptByName(scripts);
  const triggerCells = scriptTriggerCells(entity, scriptNames, triggers);
  const groups = new Map<
    string,
    {
      readonly script: string;
      readonly contentId: number;
      readonly contentNum: number | null;
      readonly cell: readonly [number, number];
    }[]
  >();
  for (const object of entityObjects(entity).objects) {
    if (objectType(object) === 7) continue;
    const cell = objectCell(object);
    const scriptId = csvInteger(propertyValue(object, "script_id"));
    if (cell === null || scriptId === null) continue;
    const scriptName = scriptNames.get(scriptId);
    if (scriptName === undefined) continue;
    const value = byName.get(scriptName) ?? byName.get(`${scriptName}.json`);
    if (value === undefined) continue;
    for (const grant of scriptItemGrants(value)) {
      const key = `${scriptName}\u0000${grant.contentId}`;
      const group = groups.get(key) ?? [];
      group.push({
        script: scriptName,
        contentId: grant.contentId,
        contentNum: grant.contentNum,
        cell,
      });
      groups.set(key, group);
    }
  }
  const items: GameHiddenItem[] = [];
  let skipped = 0;
  for (const group of groups.values()) {
    const first = group[0];
    if (first === undefined) continue;
    const inside = group.find((entry) => cellInside(entry.cell, bounds));
    let cell = inside?.cell;
    let contentNum = inside?.contentNum ?? first.contentNum;
    if (cell === undefined) {
      const trigger = (triggerCells.get(first.script) ?? []).find((entry) =>
        cellInside(entry, bounds),
      );
      if (trigger !== undefined) {
        cell = trigger;
        contentNum = first.contentNum;
      }
    }
    if (cell === undefined) {
      skipped += 1;
      continue;
    }
    items.push({
      cell,
      contentId: first.contentId,
      contentNum,
      flagId: null,
      script: first.script,
    });
  }
  return { items: mergeHiddenItems(items), skipped };
}

export function parseScriptHiddenItems(
  entity: unknown,
  scripts: readonly NamedJsonFile[],
  scriptNames: ReadonlyMap<number, string> | undefined,
): GameHiddenItem[] {
  return parseScriptHiddenItemsDetailed(entity, scripts, scriptNames).items;
}

export function hiddenItemsOf(
  chests: readonly GameMapChest[],
  entity: unknown,
  scripts: readonly NamedJsonFile[],
  scriptNames: ReadonlyMap<number, string> | undefined,
  bounds?: MapBounds,
  triggers: readonly HiddenItemTrigger[] = [],
): HiddenItemsParse {
  let skipped = 0;
  const hiddenChests = chests
    .filter((chest) => chest.hidden)
    .flatMap((chest) => {
      if (!cellInside(chest.cell, bounds)) {
        skipped += 1;
        return [];
      }
      return [
        {
          cell: chest.cell,
          contentId: chest.contentId,
          contentNum: chest.contentNum,
          flagId: chest.flagId,
          script: null,
          ...(chest.acceptActionDirection === undefined
            ? {}
            : { acceptActionDirection: chest.acceptActionDirection }),
        },
      ];
    });
  const scriptItems = parseScriptHiddenItemsDetailed(
    entity,
    scripts,
    scriptNames,
    bounds,
    triggers,
  );
  return {
    items: mergeHiddenItems([...hiddenChests, ...scriptItems.items]),
    skipped: skipped + scriptItems.skipped,
  };
}

export function parseHiddenItemsDetailed(
  entity: unknown,
  scripts: readonly NamedJsonFile[],
  scriptNames: ReadonlyMap<number, string> | undefined,
  treasureTypes?: ReadonlyMap<number, number>,
  bounds?: MapBounds,
  triggers: readonly HiddenItemTrigger[] = [],
): HiddenItemsParse {
  const chests = parseEntity(entity, treasureTypes).chests;
  return hiddenItemsOf(chests, entity, scripts, scriptNames, bounds, triggers);
}

export function parseHiddenItems(
  entity: unknown,
  scripts: readonly NamedJsonFile[],
  scriptNames: ReadonlyMap<number, string> | undefined,
  treasureTypes?: ReadonlyMap<number, number>,
): GameHiddenItem[] {
  return parseHiddenItemsDetailed(entity, scripts, scriptNames, treasureTypes).items;
}

export function entityObjectList(value: unknown): unknown[] {
  return entityObjects(value).objects;
}

export { dedupeNpcs };
