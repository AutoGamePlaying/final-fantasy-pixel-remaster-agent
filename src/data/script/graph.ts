/**
 * Event-level flag graph. Each node starts at a bound map object; battle continuations,
 * ChangeScript chains and post-ChangeMap scripts are followed and their effects attributed to the
 * starting event. Edges go from a flag writer to every event condition that reads that flag.
 */

import type { GameMapFile } from "../export/index.ts";
import {
  bindMapScripts,
  resolveMapScript,
  type BindingIssue,
  type BoundObject,
  type MapBinding,
  type ResolvedScript,
} from "./bindings.ts";
import { allConditions, type PathCondition, type ValueOperand } from "./cfg.ts";
import { flagKey, flagReads } from "./conditions.ts";
import type { ScriptEffect, ScriptSummary } from "./effects.ts";
import { summarizeScript } from "./effects.ts";
import { mainEntryPoint } from "./ir.ts";
import type { ScriptFileIndex } from "./files.ts";
import { analyzeVisibility } from "./paths.ts";

export interface EventEffect {
  readonly scriptName: string;
  readonly scriptLocation: string;
  readonly instructionIndex: number;
  readonly path: PathCondition;
  readonly afterBattle: boolean;
  readonly effect: ScriptEffect;
}

export interface EventFlagWrite {
  readonly flag: string;
  readonly index: number;
  readonly value: boolean;
  readonly path: PathCondition;
  readonly afterBattle: boolean;
  readonly scriptName: string;
}

export interface EventFlagRead {
  readonly flag: string;
  readonly index: number;
  readonly path: PathCondition;
  readonly kind: "availability" | "effect-path" | "condition";
  readonly scriptName: string;
}

export interface EventNode {
  readonly id: string;
  readonly mapId: number;
  readonly mapName: string;
  readonly objectKind: "event" | "npc" | "exit";
  readonly objectName: string;
  readonly cell: readonly [number, number] | null;
  readonly entityId: number | null;
  readonly scriptId: number;
  readonly scriptName: string;
  readonly scriptLocation: string;
  readonly layer: string | null;
  readonly availability: PathCondition;
  readonly effects: readonly EventEffect[];
  readonly writes: readonly EventFlagWrite[];
  readonly reads: readonly EventFlagRead[];
}

export interface FlagDependencyEdge {
  readonly fromEventId: string;
  readonly toEventId: string;
  readonly flag: string;
  readonly index: number;
  readonly valueWritten: boolean;
  readonly readKind: EventFlagRead["kind"];
}

export interface GraphIssue extends BindingIssue {
  readonly eventId?: string;
}

export interface MapLayerConditionStat {
  readonly mapId: number;
  readonly mapName: string;
  readonly scriptName: string | null;
  readonly sites: number;
  readonly solved: number;
  readonly issues: readonly string[];
}

export interface FlagGraph {
  readonly nodes: readonly EventNode[];
  readonly edges: readonly FlagDependencyEdge[];
  readonly bindings: readonly MapBinding[];
  readonly issues: readonly GraphIssue[];
  readonly layerStats: readonly MapLayerConditionStat[];
}

interface ChainContext {
  readonly path: PathCondition;
  readonly afterBattle: boolean;
  readonly selectionOffset: number;
}

interface CollectOutput {
  readonly effects: EventEffect[];
  readonly reads: EventFlagRead[];
}

interface CollectState {
  readonly effects: EventEffect[];
  readonly reads: EventFlagRead[];
  readonly issues: GraphIssue[];
  readonly eventId: string;
}

export function buildFlagGraph(
  maps: readonly GameMapFile[],
  scripts: ScriptFileIndex,
  scriptNames: ReadonlyMap<number, string>,
): FlagGraph {
  const bound = bindMapScripts(maps, scripts, scriptNames);
  const mapsById = new Map(maps.map((map) => [map.id, map]));
  const issues: GraphIssue[] = [...bound.issues];
  const summaries = new Map<string, ScriptSummary>();
  const summaryOf = (resolved: ResolvedScript): ScriptSummary => {
    const cached = summaries.get(resolved.file.location);
    if (cached) return cached;
    const summary = summarizeScript(resolved.script);
    summaries.set(resolved.file.location, summary);
    return summary;
  };
  const nodes = bound.maps.flatMap((binding) =>
    binding.objects.map((object) =>
      buildNode(object, binding, mapsById, scripts, summaryOf, issues),
    ),
  );
  const edges = buildEdges(nodes);
  return {
    nodes,
    edges,
    bindings: bound.maps,
    issues: uniqueGraphIssues(issues),
    layerStats: bound.maps.map(layerStat),
  };
}

function buildNode(
  object: BoundObject,
  binding: MapBinding,
  mapsById: ReadonlyMap<number, GameMapFile>,
  scripts: ScriptFileIndex,
  summaryOf: (resolved: ResolvedScript) => ScriptSummary,
  issues: GraphIssue[],
): EventNode {
  const output: CollectOutput = { effects: [], reads: [] };
  const chainState: CollectState = {
    effects: output.effects,
    reads: output.reads,
    issues,
    eventId: object.id,
  };
  collectEffects(
    object.resolved,
    object.mapId,
    { path: object.availability, afterBattle: false, selectionOffset: 0 },
    mapsById,
    scripts,
    summaryOf,
    chainState,
    new Set(),
    0,
  );
  const writes = output.effects.flatMap(eventWrite);
  const availabilityReads = flagReads(object.availability).map((read) => ({
    ...read,
    path: object.availability,
    kind: "availability" as const,
    scriptName: object.scriptName,
  }));
  const objectKind = isExitObject(object, binding.map, output.effects) ? "exit" : object.objectKind;
  return {
    id: object.id,
    mapId: object.mapId,
    mapName: object.mapName,
    objectKind,
    objectName: object.objectName,
    cell: object.cell,
    entityId: object.entityId,
    scriptId: object.scriptId,
    scriptName: object.scriptName,
    scriptLocation: object.resolved.file.location,
    layer: object.layer,
    availability: object.availability,
    effects: output.effects,
    writes,
    reads: [...availabilityReads, ...output.reads],
  };
}

function collectEffects(
  resolved: ResolvedScript,
  mapId: number,
  context: ChainContext,
  mapsById: ReadonlyMap<number, GameMapFile>,
  scripts: ScriptFileIndex,
  summaryOf: (resolved: ResolvedScript) => ScriptSummary,
  state: CollectState,
  visited: ReadonlySet<string>,
  depth: number,
): void {
  const visitKey = `${mapId}:${resolved.file.location}:${context.afterBattle}`;
  if (visited.has(visitKey) || depth >= 64) {
    state.issues.push({
      eventId: state.eventId,
      mapId,
      scriptName: resolved.name,
      kind: "invalid-condition",
      reason: `事件 ${state.eventId} 的接续链在 ${resolved.name} 形成循环或超过 64 层`,
      candidates: [],
    });
    return;
  }
  const nextVisited = new Set(visited);
  nextVisited.add(visitKey);
  const summary = summaryOf(resolved);
  const mainEntry = mainEntryPoint(resolved.script);
  const effects = summary.effects.filter((effect) => effect.entryPoint === mainEntry);
  for (const condition of summary.conditions) {
    if (condition.entryPoint !== mainEntry) continue;
    const shifted =
      context.selectionOffset > 0
        ? shiftSelectionPath(condition.path, context.selectionOffset)
        : condition.path;
    const path = allConditions([context.path, shifted]);
    for (const read of flagReads(condition.condition)) {
      state.reads.push({
        ...read,
        path,
        kind: "condition",
        scriptName: resolved.name,
      });
    }
  }
  for (const effect of effects) {
    const shifted =
      context.selectionOffset > 0
        ? shiftSelectionPath(effect.path, context.selectionOffset)
        : effect.path;
    const path = allConditions([context.path, shifted]);
    state.effects.push({
      scriptName: resolved.name,
      scriptLocation: resolved.file.location,
      instructionIndex: effect.instructionIndex,
      path,
      afterBattle: context.afterBattle,
      effect,
    });
    for (const read of flagReads(effect.path)) {
      state.reads.push({ ...read, path, kind: "effect-path", scriptName: resolved.name });
    }
    const continuation = continuationOfEffect(effect, mapId, state);
    if (!continuation) continue;
    const targetMap = mapsById.get(continuation.mapId);
    if (!targetMap) {
      state.issues.push({
        eventId: state.eventId,
        mapId,
        scriptName: continuation.name,
        kind: "missing-script",
        reason: `接续地图 ${continuation.mapId} 不在导出地图中`,
        candidates: [],
      });
      continue;
    }
    const target = resolveMapScript(scripts, targetMap, continuation.name);
    if (!("script" in target)) {
      state.issues.push({ ...target, eventId: state.eventId });
      continue;
    }
    const nextOffset = Math.max(context.selectionOffset, maxSelectionIndex(path) + 1);
    collectEffects(
      target,
      continuation.mapId,
      {
        path,
        afterBattle: context.afterBattle || continuation.afterBattle,
        selectionOffset: nextOffset,
      },
      mapsById,
      scripts,
      summaryOf,
      state,
      nextVisited,
      depth + 1,
    );
  }
}

function continuationOfEffect(
  effect: ScriptEffect,
  mapId: number,
  state: CollectState,
): { name: string; mapId: number; afterBattle: boolean } | null {
  if (effect.kind === "battle" && effect.continuation) {
    return { name: effect.continuation, mapId, afterBattle: true };
  }
  if (effect.kind === "map-change" && effect.continuation) {
    return { name: effect.continuation, mapId: effect.mapId ?? mapId, afterBattle: false };
  }
  if (effect.kind === "script-change") {
    if (effect.onTrigger) {
      state.issues.push({
        eventId: state.eventId,
        mapId,
        kind: "dynamic-continuation",
        reason: "ChangeScriptAtOnTrigger 的目标在运行时绑定，未纳入当前旗标图",
        candidates: effect.script ? [effect.script] : [],
      });
      return null;
    }
    if (effect.script) return { name: effect.script, mapId, afterBattle: false };
  }
  return null;
}

function eventWrite(effect: EventEffect): EventFlagWrite[] {
  if (effect.effect.kind !== "flag-write" || effect.effect.flag.kind !== "state") return [];
  return [
    {
      flag: effect.effect.flag.name,
      index: effect.effect.flag.index,
      value: effect.effect.value,
      path: effect.path,
      afterBattle: effect.afterBattle,
      scriptName: effect.scriptName,
    },
  ];
}

function buildEdges(nodes: readonly EventNode[]): FlagDependencyEdge[] {
  const producers = new Map<string, { node: EventNode; write: EventFlagWrite }[]>();
  for (const node of nodes) {
    for (const write of node.writes) {
      const key = flagKey(write.flag, write.index);
      producers.set(key, [...(producers.get(key) ?? []), { node, write }]);
    }
  }
  const edges: FlagDependencyEdge[] = [];
  const seen = new Set<string>();
  for (const node of nodes) {
    for (const read of node.reads) {
      for (const producer of producers.get(flagKey(read.flag, read.index)) ?? []) {
        if (producer.node.id === node.id) continue;
        const edge: FlagDependencyEdge = {
          fromEventId: producer.node.id,
          toEventId: node.id,
          flag: read.flag,
          index: read.index,
          valueWritten: producer.write.value,
          readKind: read.kind,
        };
        const key = JSON.stringify(edge);
        if (seen.has(key)) continue;
        seen.add(key);
        edges.push(edge);
      }
    }
  }
  return edges;
}

function isExitObject(
  object: BoundObject,
  map: GameMapFile,
  effects: readonly EventEffect[],
): boolean {
  if (object.objectKind === "exit") return true;
  const cell = object.cell;
  if (!cell) return false;
  return map.exits.some(
    (exit) =>
      exit.cell[0] === cell[0] &&
      exit.cell[1] === cell[1] &&
      effects.some(
        (effect) =>
          effect.effect.kind === "map-change" &&
          (effect.effect.mapId === exit.toMap || effect.scriptName === object.scriptName),
      ),
  );
}

function layerStat(binding: MapBinding): MapLayerConditionStat {
  return {
    mapId: binding.map.id,
    mapName: binding.map.name,
    scriptName: binding.mainScript?.name ?? null,
    sites: binding.layers.length,
    solved: binding.layers.filter((layer) => knownPath(layer.path)).length,
    issues: binding.mainScript ? analyzeIssueStrings(binding) : ["地图主脚本未绑定"],
  };
}

function analyzeIssueStrings(binding: MapBinding): string[] {
  if (!binding.mainScript) return [];
  return [...analyzeVisibility(binding.mainScript.script).issues];
}

function knownPath(path: PathCondition): boolean {
  if (path.kind === "unknown") return false;
  if (path.kind === "not") return knownPath(path.value);
  if (path.kind === "all" || path.kind === "any") return path.values.every(knownPath);
  if (path.kind === "atom") return path.condition.kind !== "unknown";
  return true;
}

function uniqueGraphIssues(issues: readonly GraphIssue[]): GraphIssue[] {
  const seen = new Set<string>();
  return issues.filter((issue) => {
    const key = JSON.stringify(issue);
    if (seen.has(key)) return false;
    seen.add(key);
    return true;
  });
}

function shiftSelectionOperand(operand: ValueOperand, offset: number): ValueOperand {
  if (operand.kind === "state" && operand.stateKind === "selection") {
    return { ...operand, index: operand.index + offset };
  }
  return operand;
}

function shiftSelectionPath(path: PathCondition, offset: number): PathCondition {
  switch (path.kind) {
    case "always":
    case "unknown":
      return path;
    case "not":
      return { kind: "not", value: shiftSelectionPath(path.value, offset) };
    case "all":
    case "any":
      return {
        kind: path.kind,
        values: path.values.map((value) => shiftSelectionPath(value, offset)),
      };
    case "atom": {
      if (path.condition.kind !== "comparison") return path;
      return {
        kind: "atom",
        condition: {
          ...path.condition,
          left: shiftSelectionOperand(path.condition.left, offset),
          right: shiftSelectionOperand(path.condition.right, offset),
        },
      };
    }
  }
}

function maxSelectionIndex(path: PathCondition): number {
  switch (path.kind) {
    case "always":
    case "unknown":
      return -1;
    case "not":
      return maxSelectionIndex(path.value);
    case "all":
    case "any":
      return path.values.reduce((best, value) => Math.max(best, maxSelectionIndex(value)), -1);
    case "atom": {
      if (path.condition.kind !== "comparison") return -1;
      const left =
        path.condition.left.kind === "state" && path.condition.left.stateKind === "selection"
          ? path.condition.left.index
          : -1;
      const right =
        path.condition.right.kind === "state" && path.condition.right.stateKind === "selection"
          ? path.condition.right.index
          : -1;
      return Math.max(left, right);
    }
  }
}
