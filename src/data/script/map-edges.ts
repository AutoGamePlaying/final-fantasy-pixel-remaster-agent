/**
 * Script-driven map edges for M2b: an object (step plate, switch, lever, elevator, teleport) whose
 * script effect is `ChangeMap(map, point)`. The start cell and trigger kind come from the bound
 * event, the landing from data/world's PointIn rules, and the condition from the flag graph.
 * Exits already in the exported map's `exits` are counted but not repeated.
 */

import type {
  CellTuple,
  EntityConditions,
  EventTrigger,
  GameMapFile,
  MapExit,
} from "../export/index.ts";
import { findExitLanding } from "../world/index.ts";
import type { PathCondition } from "./cfg.ts";
import { flagReads } from "./conditions.ts";
import type { EventNode, FlagGraph } from "./graph.ts";

export type ScriptMapEdgeTrigger = "step" | "interact";

export interface ScriptMapEdge {
  readonly mapId: number;
  readonly mapName: string;
  readonly cell: CellTuple | null;
  readonly trigger: ScriptMapEdgeTrigger;
  readonly objectName: string;
  readonly scriptName: string;
  readonly scriptId: number;
  readonly layer: string | null;
  readonly toMap: number | null;
  readonly toPoint: number | null;
  readonly landing: CellTuple | null;
  readonly landingLayer: number | null;
  readonly condition: PathCondition;
  /** The exported event's own flags, unchanged; null means the opening flow was unreadable. */
  readonly entityCondition: EntityConditions;
  readonly uncertain: boolean;
  readonly reason: string | null;
}

export interface ScriptMapEdges {
  /** Only edges not already present in the exported map's exits. */
  readonly edges: readonly ScriptMapEdge[];
  /** Every ChangeMap effect seen before de-duplication, including already exported exits. */
  readonly candidateCount: number;
  readonly exportedCount: number;
}

interface EventSource {
  readonly node: EventNode;
  readonly map: GameMapFile;
  readonly event: EventTrigger | undefined;
  readonly objectType: number | null;
}

function sameCell(
  left: readonly [number, number] | null,
  right: readonly [number, number] | null,
): boolean {
  return left !== null && right !== null && left[0] === right[0] && left[1] === right[1];
}

function sourceOf(graph: FlagGraph, maps: ReadonlyMap<number, GameMapFile>): EventSource[] {
  const nodes = new Map(graph.nodes.map((node) => [node.id, node]));
  const sources: EventSource[] = [];
  for (const binding of graph.bindings) {
    const map = maps.get(binding.map.id);
    if (map === undefined) continue;
    for (const object of binding.objects) {
      const node = nodes.get(object.id);
      if (node === undefined) continue;
      const event = binding.map.events.find(
        (candidate) =>
          candidate.scriptId === node.scriptId &&
          sameCell(candidate.cell, node.cell) &&
          candidate.layer === node.layer &&
          (node.entityId === null || candidate.entityId === node.entityId),
      );
      sources.push({ node, map, event, objectType: object.objectType });
    }
  }
  return sources;
}

function triggerOf(
  objectType: number | null,
  objectKind: EventNode["objectKind"],
): ScriptMapEdgeTrigger {
  if (objectType === 2) return "step";
  if (objectKind === "npc") return "interact";
  return "interact";
}

function cellOf(event: EventTrigger | undefined, node: EventNode): CellTuple | null {
  if (node.cell !== null) return node.cell;
  if (event?.cell !== undefined && event.cell !== null) return event.cell;
  if (event?.rect !== undefined && event.rect !== null) return [event.rect.x1, event.rect.y1];
  return null;
}

function pathUnknown(path: PathCondition): boolean {
  if (path.kind === "unknown") return true;
  if (path.kind === "atom") return path.condition.kind === "unknown";
  if (path.kind === "not") return pathUnknown(path.value);
  if (path.kind === "all" || path.kind === "any") return path.values.some(pathUnknown);
  return false;
}

function exportedExit(
  map: GameMapFile,
  cell: CellTuple | null,
  toMap: number | null,
  toPoint: number | null,
): boolean {
  if (cell === null || toMap === null) return false;
  return map.exits.some(
    (exit) =>
      exit.cell[0] === cell[0] &&
      exit.cell[1] === cell[1] &&
      exit.toMap === toMap &&
      exit.toPoint === toPoint,
  );
}

function landingOf(
  maps: ReadonlyMap<number, GameMapFile>,
  sourceMap: number,
  cell: CellTuple | null,
  toMap: number | null,
  toPoint: number | null,
): { readonly cell: CellTuple; readonly layer: number | null } | null {
  if (toMap === null || toMap <= 0) return null;
  const target = maps.get(toMap);
  if (target === undefined) return null;
  const exit: MapExit = {
    cell: cell ?? [0, 0],
    name: "",
    toMap,
    toPoint,
    kind: "event",
  };
  const landing = findExitLanding(maps, sourceMap, exit);
  return landing === null ? null : { cell: landing.cell, layer: landing.layer };
}

function reasonsFor(
  cell: CellTuple | null,
  toMap: number | null,
  toPoint: number | null,
  maps: ReadonlyMap<number, GameMapFile>,
  landing: { readonly cell: CellTuple } | null,
  path: PathCondition,
  occurrence: string,
): string[] {
  const reasons: string[] = [];
  if (cell === null) reasons.push("触发格查不到");
  if (toMap === null || toMap <= 0) reasons.push("ChangeMap 没有目标地图");
  else if (!maps.has(toMap)) reasons.push(`目标地图 ${toMap} 不在导出里`);
  if (toPoint === null || toPoint <= 0) reasons.push("ChangeMap 没有到达点");
  if (toMap !== null && maps.has(toMap) && landing === null) {
    reasons.push(`目标地图 ${toMap} 的到达点 ${toPoint ?? "?"} 查不到落点`);
  }
  if (pathUnknown(path)) reasons.push("触发条件不完整");
  if (occurrence === "unknown") reasons.push("效果出现条件未知");
  return reasons;
}

/** Build one edge per ChangeMap effect, keeping uncertain edges with their reasons. */
export function scriptMapEdges(graph: FlagGraph, maps: readonly GameMapFile[]): ScriptMapEdges {
  const byId = new Map(maps.map((map) => [map.id, map]));
  const edges: ScriptMapEdge[] = [];
  const seen = new Set<string>();
  let candidateCount = 0;
  let exportedCount = 0;
  for (const source of sourceOf(graph, byId)) {
    const cell = cellOf(source.event, source.node);
    const trigger = triggerOf(source.objectType, source.node.objectKind);
    const entityCondition = source.event?.condition ?? null;
    for (const item of source.node.effects) {
      if (item.effect.kind !== "map-change") continue;
      candidateCount += 1;
      const toMap = item.effect.mapId ?? null;
      const toPoint =
        item.effect.arrivalPoint !== undefined && item.effect.arrivalPoint > 0
          ? item.effect.arrivalPoint
          : null;
      if (exportedExit(source.map, cell, toMap, toPoint)) {
        exportedCount += 1;
        continue;
      }
      const landing = landingOf(byId, source.node.mapId, cell, toMap, toPoint);
      const path = item.path;
      const reason = reasonsFor(
        cell,
        toMap,
        toPoint,
        byId,
        landing,
        path,
        item.effect.occurrence,
      ).join("；");
      const key = JSON.stringify([
        source.node.mapId,
        cell,
        trigger,
        toMap,
        toPoint,
        item.scriptName,
      ]);
      if (seen.has(key)) continue;
      seen.add(key);
      edges.push({
        mapId: source.node.mapId,
        mapName: source.node.mapName,
        cell,
        trigger,
        objectName: source.node.objectName,
        scriptName: item.scriptName,
        scriptId: source.node.scriptId,
        layer: source.node.layer,
        toMap,
        toPoint,
        landing: landing?.cell ?? null,
        landingLayer: landing?.layer ?? null,
        condition: path,
        entityCondition,
        uncertain: reason !== "",
        reason: reason === "" ? null : reason,
      });
    }
  }
  return { edges, candidateCount, exportedCount };
}

/** Flags a caller can use to reason about the edge condition; the raw path stays on the edge. */
export function scriptMapEdgeFlags(
  edge: ScriptMapEdge,
): readonly { flag: string; index: number }[] {
  return flagReads(edge.condition);
}
