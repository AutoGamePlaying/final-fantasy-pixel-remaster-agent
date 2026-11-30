/**
 * Tiled layers, world transportation grids and whole-map assembly for M2a. The JSON writer uses
 * gameMapFileFromParsed so exported field names, order and values stay stable for later layers.
 */

import { isRecord, list, records, text } from "../../shared/index.ts";
import { csvInteger, parseCsvTable } from "./csv.ts";
import { dedupeSolidObjects, parseDoorSwitches, parseSolidObjects } from "./doors.ts";
import {
  alignEventTriggerCells,
  dedupeNpcs,
  dedupePoints,
  hiddenItemsOf,
  layerCondition,
  npcInteractionCells,
  parseEntity,
  parseEntityEvents,
  parseEventExits,
  parseEntityPoints,
  parseEventFile,
  parseEventNpcs,
  type HiddenItemTrigger,
} from "./entities.ts";
import { parseJumps } from "./jumps.ts";
import { footAttributeId } from "./world-encounters.ts";
import {
  mapSizeOf,
  objectCell,
  objectName,
  objectType,
  propertyValue,
  tileLayerSize,
  tileLayers,
} from "./tiled.ts";
import type {
  CollisionLayer,
  EventTrigger,
  MapFileSet,
  ParsedMap,
  TrilingualNames,
  ValueLayer,
  WorldArrival,
  WorldExit,
  WorldMapData,
  WorldMode,
} from "./types.ts";

export interface WorldAttribute {
  readonly width: number;
  readonly height: number;
  readonly values: readonly number[];
}

export function parseCollisionLayers(value: unknown): CollisionLayer[] {
  const layers: CollisionLayer[] = [];
  for (const layer of tileLayers(value)) {
    if (layer.type !== "tilelayer" || !Array.isArray(layer.data)) continue;
    const size = tileLayerSize(layer);
    if (size === null) continue;
    const [width, height] = size;
    const data = layer.data;
    const rows: string[] = [];
    for (let y = 0; y < height; y += 1) {
      let row = "";
      for (let x = 0; x < width; x += 1) {
        row += String(csvInteger(data[y * width + x]) ?? 0);
      }
      rows.push(row);
    }
    layers.push({ name: text(layer.name) ?? "", width, height, rows });
  }
  return layers;
}

/** Damage and hidden-passage layers keep only non-zero cells. */
export function parseValueLayers(value: unknown): ValueLayer[] {
  const layers: ValueLayer[] = [];
  for (const layer of tileLayers(value)) {
    if (layer.type !== "tilelayer" || !Array.isArray(layer.data)) continue;
    const size = tileLayerSize(layer);
    if (size === null) continue;
    const [width, height] = size;
    const data = layer.data;
    const cells: (readonly [number, number, number])[] = [];
    for (let y = 0; y < height; y += 1) {
      for (let x = 0; x < width; x += 1) {
        const cell = csvInteger(data[y * width + x]);
        if (cell !== null && cell !== 0) cells.push([x, y, cell]);
      }
    }
    layers.push({ name: text(layer.name) ?? "", width, height, cells });
  }
  return layers;
}

/** The first tile layer of attribute.json holds one terrain value per world cell. */
export function parseAttributeLayer(value: unknown): WorldAttribute | null {
  for (const layer of tileLayers(value)) {
    if (layer.type !== "tilelayer" || !Array.isArray(layer.data)) continue;
    const size = tileLayerSize(layer);
    if (size === null) continue;
    const [width, height] = size;
    const values: number[] = [];
    for (let index = 0; index < width * height; index += 1) {
      values.push(csvInteger(layer.data[index]) ?? 0);
    }
    return { width, height, values };
  }
  return null;
}

export const WORLD_GROUP_MODES: ReadonlyMap<number, WorldMode> = new Map([
  [1, "walk"],
  [2, "ship"],
  [3, "chocobo"],
  [4, "drake"],
  [5, "blackChocobo"],
  [6, "airship"],
  [7, "submarine"],
]);

function groupColumn(row: Record<string, string>, index: number): string {
  return row[`type${index}`] ?? row[`type_${index}`] ?? "0";
}

/** Each row's 32 flags say which attribute values that transportation group may enter. */
export function parseTransportationGroups(csvText: string): Map<number, ReadonlySet<number>> {
  const groups = new Map<number, ReadonlySet<number>>();
  for (const row of parseCsvTable(csvText)) {
    const id = csvInteger(row.id);
    if (id === null) continue;
    const allowed = new Set<number>();
    for (let index = 1; index <= 32; index += 1) {
      if (groupColumn(row, index).trim() === "1") allowed.add(index);
    }
    groups.set(id, allowed);
  }
  return groups;
}

export function parseWorldArrivals(value: unknown): WorldArrival[] {
  const found: WorldArrival[] = [];
  for (const layer of tileLayers(value)) {
    for (const object of records(layer.objects)) {
      if (objectType(object) !== 0) continue;
      const point = csvInteger(propertyValue(object, "object_id"));
      const cell = objectCell(object);
      const name = objectName(object);
      if (point === null || point <= 0 || cell === null) continue;
      found.push({ point, cell, name });
    }
  }
  return found;
}

export function parseWorldExitScripts(
  scripts: readonly { readonly file: string; readonly value: unknown }[],
  worldIds: ReadonlySet<number>,
): WorldExit[] {
  const found: WorldExit[] = [];
  const seen = new Set<string>();
  for (const script of scripts) {
    if (!isRecord(script.value)) continue;
    for (const mnemonic of records(script.value.Mnemonics)) {
      if (text(mnemonic.mnemonic) !== "ChangeMap") continue;
      const operands = mnemonic.operands;
      if (!isRecord(operands)) continue;
      const values = list(operands.iValues);
      const to = csvInteger(values[0]);
      const point = csvInteger(values[1]);
      if (to === null || point === null || point <= 0 || !worldIds.has(to)) continue;
      const key = `${to}:${point}`;
      if (seen.has(key)) continue;
      seen.add(key);
      found.push({ to, point });
    }
  }
  return found;
}

export function buildWorldMap(
  attribute: WorldAttribute,
  groups: ReadonlyMap<number, ReadonlySet<number>>,
  points: readonly WorldArrival[],
): WorldMapData {
  // 11-23: attribute values 33..64 are the same foot as 1..32 with the high bit set (Walse
  // Tower's landing is 44 = 32 + 12). The bridge reports the raw value; group membership uses
  // the foot id, exactly as the encounter export does.
  const rowsOf = (values: readonly number[]): string[] => {
    const rows: string[] = [];
    for (let y = 0; y < attribute.height; y += 1) {
      const row: number[] = [];
      for (let x = 0; x < attribute.width; x += 1) row.push(values[y * attribute.width + x] ?? 0);
      rows.push(row.join(","));
    }
    return rows;
  };
  const terrain = rowsOf(attribute.values);
  const modes: Partial<Record<WorldMode, readonly string[]>> = {};
  for (const [groupId, mode] of WORLD_GROUP_MODES) {
    const allowed = groups.get(groupId);
    if (allowed === undefined) continue;
    const rows: string[] = [];
    for (let y = 0; y < attribute.height; y += 1) {
      let row = "";
      for (let x = 0; x < attribute.width; x += 1) {
        const value = attribute.values[y * attribute.width + x] ?? 0;
        row += allowed.has(footAttributeId(value)) ? "1" : "0";
      }
      rows.push(row);
    }
    modes[mode] = rows;
  }
  return { width: attribute.width, height: attribute.height, terrain, modes, points };
}

export function isWorldMapResource(map: { readonly name: string }): boolean {
  return map.name.startsWith("Map_100");
}

function mapScriptName(files: MapFileSet): string {
  return `sc_map_${files.map.name.replace(/^Map_/u, "")}`;
}

function eventLayers(files: MapFileSet): {
  name: string;
  file: string;
  value: unknown;
  inline: boolean;
}[] {
  // Disk event files win over same-named inline layers on both world and ordinary maps.
  const diskLayers = files.events.map((event) => ({
    name: event.file.replace(/\.json$/u, ""),
    file: event.file,
    value: event.value,
    inline: false,
  }));
  const diskLayerNames = new Set(diskLayers.map((layer) => layer.name));
  const inlineLayers = (files.inlineEvents ?? [])
    .filter((layer) => !diskLayerNames.has(layer.name))
    .map((layer) => ({
      name: layer.name,
      file: `${layer.name}.json`,
      value: layer.value,
      inline: true,
    }));
  return [...diskLayers, ...inlineLayers];
}

function eventCellKey(event: EventTrigger): string {
  return event.cell === null ? "?" : `${event.cell[0]},${event.cell[1]}`;
}

/**
 * A stale ev-layer row may carry script_id 0 while entity_default has the real script (live map
 * 193: `sc_e_0206:扉が開く` is script 2003 in entity_default). Keep one row per entity/name and
 * fill only the fields the ev row lacks; the ev row still owns its condition and cell.
 */
function mergeEventRows(rows: readonly EventTrigger[]): EventTrigger[] {
  const merged: EventTrigger[] = [];
  for (const row of rows) {
    const match = merged.find(
      (known) =>
        known.name === row.name &&
        (known.entityId === row.entityId || eventCellKey(known) === eventCellKey(row)),
    );
    if (match === undefined) {
      merged.push(row);
      continue;
    }
    const index = merged.indexOf(match);
    // Prefer entity_default as the script owner when the ev row repeats the same object under a
    // stale id (live map 195: ev id 36 vs the real door entity 148). Interaction and puppet
    // hiding must target the id the real bridge lists.
    const owner = row.file === "entity_default.json" ? row : match;
    merged[index] = {
      ...match,
      entityId: owner.entityId ?? match.entityId,
      scriptId: match.scriptId === null || match.scriptId <= 0 ? row.scriptId : match.scriptId,
      solid: match.solid ?? row.solid,
    };
  }
  return merged;
}

export function parseSubmap(files: MapFileSet): ParsedMap {
  const scriptList = [
    ...(files.jumpScripts ?? []),
    ...(files.scripts ?? []),
    ...(files.packageScripts ?? []).map((script) => ({ file: script.name, value: script.value })),
  ];
  const entity = parseEntity(files.entity, files.treasureTypes, {
    transportationKinds: files.transportationKinds,
    scriptNames: files.scriptNames,
    scripts: scriptList,
  });
  const collision = parseCollisionLayers(files.collision);
  const jumpParse = parseJumps(files.entity, files.jumpScripts ?? [], files.scriptNames, collision);
  const layers = eventLayers(files);
  const wantedMapScript = mapScriptName(files);
  const mapScript =
    files.packageScripts?.find((script) => script.name === wantedMapScript) ??
    files.jumpScripts?.find(
      (script) => script.file === `${wantedMapScript}.json` || script.file === wantedMapScript,
    );
  const conditions = new Map(
    layers.map((layer) => [
      layer.name,
      mapScript === undefined ? null : layerCondition(mapScript.value, layer.name),
    ]),
  );
  const layerEvents = layers.flatMap((layer) =>
    parseEventFile(
      layer.file,
      layer.value,
      {
        scripts: scriptList,
        scriptNames: files.scriptNames,
        monsterParties: files.monsterParties,
        transportationKinds: files.transportationKinds,
      },
      layer.name,
      conditions.get(layer.name) ?? null,
      layer.inline,
    ),
  );
  const entityEvents = parseEntityEvents(files.entity, {
    scripts: scriptList,
    scriptNames: files.scriptNames,
    monsterParties: files.monsterParties,
    transportationKinds: files.transportationKinds,
  });
  const events = mergeEventRows(
    alignEventTriggerCells([...layerEvents, ...entityEvents], files.entity),
  );
  const solids = dedupeSolidObjects([
    ...parseSolidObjects(files.entity, "entity_default.json", "entity_default"),
    ...layers.flatMap((layer) =>
      parseSolidObjects(layer.value, layer.file, layer.name, conditions.get(layer.name) ?? null),
    ),
  ]);
  const doors = parseDoorSwitches(solids, events, scriptList, files.scriptNames ?? new Map());
  const eventNpcs = layers.flatMap((layer) => parseEventNpcs(layer.file, layer.value));
  const inlineLayers = layers.filter((layer) => layer.inline);
  const points = dedupePoints([
    ...entity.points,
    ...inlineLayers.flatMap((layer) => parseEntityPoints(layer.value)),
  ]);
  const inlineExits =
    files.scriptNames === undefined || files.packageScripts === undefined
      ? []
      : inlineLayers.flatMap((layer) =>
          parseEventExits(
            layer.value,
            files.scriptNames ?? new Map(),
            files.packageScripts ?? [],
            files.transportationKinds,
          ).map((exit) => ({
            ...exit,
            layer: layer.name,
            condition: conditions.get(layer.name) ?? null,
          })),
        );
  const hiddenScripts = files.jumpScripts ?? files.scripts ?? [];
  const bounds =
    mapSizeOf(files.entity) ??
    mapSizeOf(files.collision) ??
    mapSizeOf(files.damage) ??
    mapSizeOf(files.hiddenPassage);
  const triggers: HiddenItemTrigger[] = events.flatMap((event) => {
    if (event.scriptId === null) return [];
    const cell =
      event.cell ?? (event.rect === null ? null : ([event.rect.x1, event.rect.y1] as const));
    return [{ scriptId: event.scriptId, cell }];
  });
  const hidden = hiddenItemsOf(
    entity.chests,
    files.entity,
    hiddenScripts,
    files.scriptNames,
    bounds ?? undefined,
    triggers,
  );
  const world = (() => {
    if (
      !isWorldMapResource(files.map) ||
      files.attribute === undefined ||
      files.transportationGroups === undefined
    ) {
      return undefined;
    }
    const parsed = parseAttributeLayer(files.attribute);
    return parsed === null
      ? undefined
      : buildWorldMap(parsed, files.transportationGroups, parseWorldArrivals(files.entity));
  })();
  const worldExits =
    files.scripts !== undefined && files.worldIds !== undefined
      ? parseWorldExitScripts(files.scripts, files.worldIds)
      : [];
  const entityExits =
    files.scriptNames === undefined
      ? []
      : parseEventExits(
          files.entity,
          files.scriptNames,
          scriptList.map((script) => ({
            name: script.file.replace(/\.json$/u, ""),
            value: script.value,
          })),
          files.transportationKinds,
        ).map((exit) => ({ ...exit, layer: "entity_default", condition: null }));
  const exits = [...entity.exits];
  for (const exit of [...inlineExits, ...entityExits]) {
    if (
      exits.some(
        (known) =>
          known.cell[0] === exit.cell[0] &&
          known.cell[1] === exit.cell[1] &&
          known.toMap === exit.toMap &&
          known.toPoint === exit.toPoint,
      )
    ) {
      continue;
    }
    exits.push(exit);
  }
  return {
    map: files.map,
    ...entity,
    points,
    exits,
    npcs: npcInteractionCells(
      dedupeNpcs([...entity.npcs, ...eventNpcs]),
      scriptList,
      files.scriptNames,
      bounds ?? undefined,
    ),
    events,
    hiddenItems: hidden.items,
    hiddenItemSkipped: hidden.skipped,
    ...(solids.length === 0 ? {} : { solids }),
    ...(doors.length === 0 ? {} : { doors }),
    ...(bounds === null ? {} : { width: bounds.width, height: bounds.height }),
    jumps: jumpParse.jumps,
    jumpSkipped: jumpParse.skipped,
    collision,
    damage: parseValueLayers(files.damage),
    hiddenPassages: parseValueLayers(files.hiddenPassage),
    ...(world === undefined ? {} : { world }),
    ...(worldExits.length === 0 ? {} : { worldExits }),
  };
}

/** Exact on-disk map shape and field order of the original exporter. */
export function gameMapFileFromParsed(
  map: ParsedMap,
  title: TrilingualNames,
): Record<string, unknown> {
  return {
    id: map.map.id,
    name: map.map.name,
    title,
    packageName: map.map.packageName,
    assetName: map.map.assetName,
    titleKey: map.map.titleKey,
    areaId: map.map.areaId,
    saveAvailable: map.map.saveAvailable,
    requiredStepsMin: map.map.requiredStepsMin ?? null,
    requiredStepsMax: map.map.requiredStepsMax ?? null,
    subtractSteps: map.map.subtractSteps ?? null,
    width: map.width ?? null,
    height: map.height ?? null,
    chests: map.chests,
    exits: map.exits,
    events: map.events,
    jumps: map.jumps,
    npcs: map.npcs,
    hiddenItems: map.hiddenItems,
    hiddenItemSkipped: map.hiddenItemSkipped,
    savePoints: map.savePoints,
    restorePoints: map.restorePoints,
    moveAreas: map.moveAreas,
    collision: map.collision,
    damage: map.damage,
    hiddenPassages: map.hiddenPassages,
    toLayers: map.toLayers,
    unresolved: map.unresolved,
    ...(map.solids === undefined ? {} : { solids: map.solids }),
    ...(map.doors === undefined ? {} : { doors: map.doors }),
    ...(map.world === undefined ? {} : { world: map.world }),
    ...(map.worldExits === undefined ? {} : { worldExits: map.worldExits }),
    points: map.points,
  };
}
