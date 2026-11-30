/**
 * Scripted solid map objects and the script that makes each one disappear (task 89, live map 193).
 * A door is not guessed from its name: the export records every `object_type 5` object whose own
 * `collision` property is true, then follows the map's scripts' `SetPuppet` bindings and their
 * parsed visibility moves. A script that hides a different entity opens that door; a script that
 * hides only itself is the door's own examine script. A script that hides several entities is a
 * switch (it also hides its own lever), not a self-opening door.
 */

import { records } from "../../shared/index.ts";
import { summarizeScript } from "../script/effects.ts";
import { actionDirectionFields } from "./action-direction.ts";
import { parseScript } from "../script/ir.ts";
import type {
  EntityConditions,
  EventTrigger,
  MapDoorSwitch,
  MapSolid,
  MapSwitchReference,
  NamedJsonFile,
} from "./types.ts";
import { objectCell, objectName, objectType, propertyValue, tileLayers } from "./tiled.ts";

function integerProperty(object: unknown, name: string): number | null {
  const value = propertyValue(object, name);
  return typeof value === "number" && Number.isInteger(value) ? value : null;
}

/** Every entity-id solid in one Tiled layer, including switch/door objects without a script. */
export function parseSolidObjects(
  value: unknown,
  file: string,
  layer: string | null = null,
  condition: EntityConditions = null,
): MapSolid[] {
  const found: MapSolid[] = [];
  for (const tileLayer of tileLayers(value)) {
    for (const object of records(tileLayer.objects)) {
      if (objectType(object) !== 5) continue;
      if (propertyValue(object, "collision") !== true) continue;
      const cell = objectCell(object);
      const name = objectName(object);
      const entityId = integerProperty(object, "entity_id");
      if (cell === null || name === "" || entityId === null) continue;
      found.push({
        entityId,
        cell,
        name,
        objectType: 5,
        scriptId: integerProperty(object, "script_id"),
        file,
        layer,
        ...(condition === null ? {} : { condition }),
        ...actionDirectionFields(object),
      });
    }
  }
  return found;
}

function solidKey(solid: MapSolid): string {
  return solid.entityId === null
    ? `name:${solid.name}|${solid.cell[0]},${solid.cell[1]}`
    : `id:${solid.entityId}`;
}

function preferEntityDefault(left: MapSolid, right: MapSolid): MapSolid {
  const leftDefault = left.file === "entity_default.json";
  const rightDefault = right.file === "entity_default.json";
  if (leftDefault === rightDefault) {
    return {
      ...left,
      condition: right.condition ?? left.condition,
    };
  }
  const preferred = leftDefault ? left : right;
  const other = leftDefault ? right : left;
  return { ...preferred, condition: other.condition ?? preferred.condition };
}

/**
 * The event layer can repeat a stale copy of an entity_default object at another cell (live map
 * 193: entity 11 in `ev_e_0207` vs the real `entity_default` object). Prefer the entity_default
 * row and keep any opening condition the event layer carries. Then collapse rows with the same
 * name and cell but different ids (live map 195 keeps the real door entity 148, not the stale
 * ev-layer id 36).
 */
export function dedupeSolidObjects(solids: readonly MapSolid[]): MapSolid[] {
  const byEntity = new Map<string, MapSolid>();
  for (const solid of solids) {
    const key = solidKey(solid);
    const existing = byEntity.get(key);
    byEntity.set(key, existing === undefined ? solid : preferEntityDefault(existing, solid));
  }
  const byCell = new Map<string, MapSolid>();
  for (const solid of byEntity.values()) {
    const key = `${solid.name}|${solid.cell[0]},${solid.cell[1]}`;
    const existing = byCell.get(key);
    byCell.set(key, existing === undefined ? solid : preferEntityDefault(existing, solid));
  }
  return [...byCell.values()];
}

function scriptFileName(file: string): string {
  return file.replace(/\.json$/u, "");
}

function switchReference(event: EventTrigger): MapSwitchReference | null {
  if (event.entityId === null || event.cell === null) return null;
  return {
    entityId: event.entityId,
    file: event.file,
    cell: event.cell,
    name: event.name,
  };
}

function referenceKey(reference: MapSwitchReference): string {
  return `${reference.entityId}:${reference.file}:${reference.cell[0]},${reference.cell[1]}`;
}

interface HiddenByScript {
  readonly hidden: ReadonlySet<number>;
  readonly scriptId: number;
  readonly scriptName: string;
  readonly switch: MapSwitchReference | null;
}

/** The entities a script's `SetPuppet` programs hide, or null when a program is not decidable. */
function hiddenEntities(script: NamedJsonFile): ReadonlySet<number> | null {
  let summary;
  try {
    summary = summarizeScript(parseScript(script.value, scriptFileName(script.file)));
  } catch {
    return null;
  }
  const hidden = new Set<number>();
  for (const effect of summary.effects) {
    if (effect.kind !== "state-change" || effect.puppet?.kind !== "bind") continue;
    if (effect.puppet.program.issue !== null) return null;
    if (effect.puppet.entity.kind !== "entity") continue;
    const hides = effect.puppet.program.moves.some(
      (move) => move.kind === "visibility" && !move.visible,
    );
    if (hides) hidden.add(effect.puppet.entity.entityId);
  }
  return hidden;
}

/**
 * Pair each hidden solid with the event that runs the hiding script. Every event with the same
 * script id counts as a possible switch; only one distinct event becomes a reference, otherwise
 * the switch is left unknown (never the first row, never a name guess).
 */
export function parseDoorSwitches(
  solids: readonly MapSolid[],
  events: readonly EventTrigger[],
  scripts: readonly NamedJsonFile[],
  scriptNames: ReadonlyMap<number, string>,
): MapDoorSwitch[] {
  const eventsByScript = new Map<number, MapSwitchReference[]>();
  for (const event of events) {
    if (event.scriptId === null || event.scriptId <= 0) continue;
    const reference = switchReference(event);
    if (reference === null) continue;
    const rows = eventsByScript.get(event.scriptId) ?? [];
    if (!rows.some((row) => referenceKey(row) === referenceKey(reference))) rows.push(reference);
    eventsByScript.set(event.scriptId, rows);
  }
  const scriptById = new Map<number, NamedJsonFile>();
  for (const script of scripts) {
    const name = scriptFileName(script.file);
    for (const [id, scriptName] of scriptNames) {
      if (scriptName !== name) continue;
      if (!scriptById.has(id)) scriptById.set(id, script);
    }
  }
  const hidden: HiddenByScript[] = [];
  for (const [scriptId, script] of scriptById) {
    const entities = hiddenEntities(script);
    if (entities === null) continue;
    const candidates = eventsByScript.get(scriptId) ?? [];
    hidden.push({
      hidden: entities,
      scriptId,
      scriptName: scriptFileName(script.file),
      switch: candidates.length === 1 ? (candidates[0] ?? null) : null,
    });
  }
  const links = new Map<string, MapDoorSwitch>();
  for (const entry of hidden) {
    for (const entityId of entry.hidden) {
      for (const solid of solids) {
        if (solid.entityId !== entityId) continue;
        const self = entry.switch?.entityId === entityId;
        // A switch hides its own lever after opening a different door; that is not a door.
        if (self && entry.hidden.size > 1) continue;
        const key = `${solid.entityId}:${entry.scriptId}`;
        if (links.has(key)) continue;
        links.set(key, {
          door: {
            entityId: solid.entityId,
            cell: solid.cell,
            name: solid.name,
          },
          switch: entry.switch,
          scriptId: entry.scriptId,
          scriptName: entry.scriptName,
          self: self && entry.hidden.size === 1,
        });
      }
    }
  }
  return [...links.values()];
}
