/**
 * Bind exported map objects to scripts within the object's own package and submap. Duplicate script
 * names are never resolved by global order; missing and ambiguous candidates remain explicit issues.
 */

import type { EventTrigger, GameMapFile, Npc } from "../export/index.ts";
import { conditionOfEntity } from "./conditions.ts";
import { ALWAYS, allConditions, anyConditions, negate, type PathCondition } from "./cfg.ts";
import { summarizeScript, type ScriptEffect } from "./effects.ts";
import type { ScriptFile, ScriptFileIndex } from "./files.ts";
import { mainEntryPoint, parseScript, type Script } from "./ir.ts";
import { analyzeVisibility, type LayerVisibility, type PuppetVisibility } from "./paths.ts";

export interface ResolvedScript {
  readonly name: string;
  readonly file: ScriptFile;
  readonly script: Script;
}

export interface BindingIssue {
  readonly mapId: number;
  readonly objectName?: string;
  readonly scriptId?: number;
  readonly scriptName?: string;
  readonly kind:
    "missing-script" | "ambiguous-script" | "invalid-condition" | "dynamic-continuation";
  readonly reason: string;
  readonly candidates: readonly string[];
}

export interface BoundObject {
  readonly id: string;
  readonly mapId: number;
  readonly mapName: string;
  readonly objectKind: "event" | "npc" | "exit";
  readonly objectName: string;
  readonly cell: readonly [number, number] | null;
  readonly entityId: number | null;
  readonly objectType: number | null;
  readonly scriptId: number;
  readonly scriptName: string;
  readonly resolved: ResolvedScript;
  readonly layer: string | null;
  readonly availability: PathCondition;
}

/** Show/Hide paths bound to one entity by the map main script's SetPuppet calls. */
export interface PuppetEntityVisibility {
  readonly show: readonly PathCondition[];
  readonly hide: readonly PathCondition[];
}

export interface MapBinding {
  readonly map: GameMapFile;
  readonly mainScript: ResolvedScript | null;
  /** Main-entry effects, including effects reached through static Call edges. */
  readonly mainEffects: readonly ScriptEffect[];
  readonly layers: readonly LayerVisibility[];
  readonly puppets: readonly PuppetVisibility[];
  /** Per entity id: the map-load Show/Hide paths that decide whether it is visible. */
  readonly puppetVisibility: ReadonlyMap<number, PuppetEntityVisibility>;
  readonly objects: readonly BoundObject[];
  readonly issues: readonly BindingIssue[];
}

export interface MapBindings {
  readonly maps: readonly MapBinding[];
  readonly issues: readonly BindingIssue[];
}

export function bindMapScripts(
  maps: readonly GameMapFile[],
  scripts: ScriptFileIndex,
  scriptNames: ReadonlyMap<number, string>,
): MapBindings {
  const bindings = maps.map((map) => bindMap(map, scripts, scriptNames));
  return { maps: bindings, issues: bindings.flatMap((binding) => binding.issues) };
}

export function resolveMapScript(
  index: ScriptFileIndex,
  map: Pick<GameMapFile, "id" | "name" | "packageName">,
  scriptName: string,
): ResolvedScript | BindingIssue {
  const diskPrefix = `Res/Map/${map.packageName}/${map.name}/`;
  const inlinePrefix = `Res/Map/${map.packageName}/package.json:${map.name}:`;
  const candidates = (index.byName.get(scriptName.toLowerCase()) ?? []).filter(
    (file) => file.location.startsWith(diskPrefix) || file.location.startsWith(inlinePrefix),
  );
  if (candidates.length !== 1) {
    return {
      mapId: map.id,
      scriptName,
      kind: candidates.length === 0 ? "missing-script" : "ambiguous-script",
      reason:
        candidates.length === 0
          ? `地图 ${map.id}（${map.packageName}/${map.name}）找不到脚本 ${scriptName}`
          : `地图 ${map.id} 的脚本 ${scriptName} 有 ${candidates.length} 份同包候选，不能猜测`,
      candidates: candidates.map((file) => file.location),
    };
  }
  const file = candidates[0];
  if (!file) throw new Error(`脚本 ${scriptName} 的候选读取失败`);
  return { name: scriptName, file, script: parseScript(file.value, file.name) };
}

function bindMap(
  map: GameMapFile,
  scripts: ScriptFileIndex,
  scriptNames: ReadonlyMap<number, string>,
): MapBinding {
  const issues: BindingIssue[] = [];
  const mainName = `sc_map_${map.name.replace(/^Map_/u, "")}`;
  const mainResolution = resolveMapScript(scripts, map, mainName);
  const resolvedMain = isResolved(mainResolution) ? mainResolution : null;
  const mainNeeded = map.events.some(
    (event) => event.layer !== null && event.layer !== "entity_default",
  );
  if (!isResolved(mainResolution) && mainNeeded) issues.push(mainResolution);
  const visibility = resolvedMain
    ? analyzeVisibility(resolvedMain.script)
    : { layers: [], puppets: [], issues: [] };
  const mainEffects =
    resolvedMain === null
      ? []
      : summarizeScript(resolvedMain.script).effects.filter(
          (effect) => effect.entryPoint === mainEntryPoint(resolvedMain.script),
        );
  const puppetVisibility =
    resolvedMain === null
      ? new Map<number, PuppetEntityVisibility>()
      : entityVisibility(resolvedMain.script, visibility.puppets);
  const objects: BoundObject[] = [];
  for (const [index, event] of map.events.entries()) {
    bindEvent(
      map,
      event,
      index,
      scripts,
      scriptNames,
      visibility.layers,
      puppetVisibility,
      objects,
      issues,
    );
  }
  for (const [index, npc] of map.npcs.entries()) {
    bindNpc(map, npc, index, scripts, scriptNames, objects, issues);
  }
  return {
    map,
    mainScript: resolvedMain,
    mainEffects,
    layers: visibility.layers,
    puppets: visibility.puppets,
    puppetVisibility,
    objects,
    issues,
  };
}

function bindEvent(
  map: GameMapFile,
  event: EventTrigger,
  ordinal: number,
  scripts: ScriptFileIndex,
  scriptNames: ReadonlyMap<number, string>,
  layers: readonly LayerVisibility[],
  puppetVisibility: ReadonlyMap<number, PuppetEntityVisibility>,
  objects: BoundObject[],
  issues: BindingIssue[],
): void {
  if (event.scriptId === null || event.scriptId <= 0) return;
  const scriptName = scriptNames.get(event.scriptId);
  if (!scriptName) {
    issues.push({
      mapId: map.id,
      objectName: event.name,
      scriptId: event.scriptId,
      kind: "missing-script",
      reason: `script.csv 没有脚本 ID ${event.scriptId}`,
      candidates: [],
    });
    return;
  }
  const resolved = resolveMapScript(scripts, map, scriptName);
  if (!isResolved(resolved)) {
    issues.push({ ...resolved, objectName: event.name, scriptId: event.scriptId });
    return;
  }
  const availability = eventAvailability(event, layers, puppetVisibility, map.id, issues);
  objects.push({
    id: objectId(map.id, "event", event.scriptId, event.cell, ordinal),
    mapId: map.id,
    mapName: map.name,
    objectKind: isEventExit(map, event.cell) ? "exit" : event.objectType === 6 ? "npc" : "event",
    objectName: event.name,
    cell: event.cell,
    entityId: event.entityId,
    objectType: event.objectType,
    scriptId: event.scriptId,
    scriptName,
    resolved,
    layer: event.layer,
    availability,
  });
}

function bindNpc(
  map: GameMapFile,
  npc: Npc,
  ordinal: number,
  scripts: ScriptFileIndex,
  scriptNames: ReadonlyMap<number, string>,
  objects: BoundObject[],
  issues: BindingIssue[],
): void {
  if (npc.scriptId === null || npc.scriptId <= 0) return;
  if (objects.some((object) => object.scriptId === npc.scriptId && sameCell(object.cell, npc.cell)))
    return;
  const scriptName = scriptNames.get(npc.scriptId);
  if (!scriptName) {
    issues.push({
      mapId: map.id,
      objectName: npc.name,
      scriptId: npc.scriptId,
      kind: "missing-script",
      reason: `script.csv 没有脚本 ID ${npc.scriptId}`,
      candidates: [],
    });
    return;
  }
  const resolved = resolveMapScript(scripts, map, scriptName);
  if (!isResolved(resolved)) {
    issues.push({ ...resolved, objectName: npc.name, scriptId: npc.scriptId });
    return;
  }
  objects.push({
    id: objectId(map.id, "npc", npc.scriptId, npc.cell, ordinal),
    mapId: map.id,
    mapName: map.name,
    objectKind: "npc",
    objectName: npc.name,
    cell: npc.cell,
    entityId: npc.entityId,
    objectType: npc.objectType,
    scriptId: npc.scriptId,
    scriptName,
    resolved,
    layer: null,
    availability: ALWAYS,
  });
}

function visiblePath(visibility: PuppetEntityVisibility | undefined): PathCondition | null {
  if (visibility === undefined) return null;
  if (visibility.show.length === 0 && visibility.hide.length === 0) return null;
  const branches: PathCondition[] = [...visibility.show];
  for (const hide of visibility.hide) branches.push(negate(hide));
  return anyConditions(branches);
}

function entityVisibility(
  script: Script,
  puppets: readonly PuppetVisibility[],
): Map<number, PuppetEntityVisibility> {
  const entries = new Map<number, number[]>();
  for (const instruction of script.instructions) {
    if (instruction.mnemonic !== "SetPuppet") continue;
    const entityId = instruction.operands.iValues[1];
    const entryPoint = instruction.operands.iValues[2];
    if (entityId === undefined || entryPoint === undefined) continue;
    entries.set(entryPoint, [...(entries.get(entryPoint) ?? []), entityId]);
  }
  const found = new Map<number, { show: PathCondition[]; hide: PathCondition[] }>();
  for (const puppet of puppets) {
    for (const entityId of entries.get(puppet.entryPoint) ?? []) {
      const entry = found.get(entityId) ?? { show: [], hide: [] };
      if (puppet.visible) entry.show.push(puppet.path);
      else entry.hide.push(puppet.path);
      found.set(entityId, entry);
    }
  }
  return found;
}

function eventAvailability(
  event: EventTrigger,
  layers: readonly LayerVisibility[],
  puppetVisibility: ReadonlyMap<number, PuppetEntityVisibility>,
  mapId: number,
  issues: BindingIssue[],
): PathCondition {
  const own =
    event.condition === null ? null : allConditions(event.condition.map(conditionOfEntity));
  if (event.layer === null || event.layer === "entity_default") return own ?? ALWAYS;
  const sites = layers.filter((layer) => layer.layer === event.layer);
  const layerPath = sites.length > 0 ? anyConditions(sites.map((site) => site.path)) : null;
  if (own && layerPath) return allConditions([own, layerPath]);
  if (layerPath) return layerPath;
  // 11-24 live map 195: a map main script can show/hide the event's own solid entity with
  // SetPuppet + Show/Hide instead of SetEntities. The event layer condition then has no direct
  // SetEntities site, but the entity's visibility paths still decide whether to interact.
  const entityPath =
    event.entityId === null ? null : visiblePath(puppetVisibility.get(event.entityId));
  if (own && entityPath) return allConditions([own, entityPath]);
  if (entityPath) return entityPath;
  if (own) return own;
  issues.push({
    mapId,
    objectName: event.name,
    scriptId: event.scriptId ?? undefined,
    kind: "invalid-condition",
    reason: `事件层 ${event.layer} 的显隐条件无法求出`,
    candidates: [],
  });
  return { kind: "unknown", reason: `事件层 ${event.layer} 的显隐条件未知` };
}

function isResolved(value: ResolvedScript | BindingIssue): value is ResolvedScript {
  return "script" in value;
}

function isEventExit(map: GameMapFile, cell: readonly [number, number] | null): boolean {
  return (
    cell !== null &&
    map.exits.some(
      (exit) => exit.kind === "event" && exit.cell[0] === cell[0] && exit.cell[1] === cell[1],
    )
  );
}

function objectId(
  mapId: number,
  kind: string,
  scriptId: number,
  cell: readonly [number, number] | null,
  ordinal: number,
): string {
  return `${mapId}:${kind}:${scriptId}:${cell?.join(",") ?? "?"}:${ordinal}`;
}

function sameCell(
  left: readonly [number, number] | null,
  right: readonly [number, number],
): boolean {
  return left !== null && left[0] === right[0] && left[1] === right[1];
}
