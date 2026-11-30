/** Self-made script-driven ChangeMap edges for travel tests; no exported game data is used. */

import {
  ALWAYS,
  conditionOfEntity,
  type Cell,
  type EntityConditions,
  type PathCondition,
  type ScriptMapEdge,
  type ScriptMapEdgeTrigger,
} from "../../../../src/data/index.ts";

/** A flag condition invented for tests: story[1] = 1. */
export function storyFlagCondition(): PathCondition {
  return conditionOfEntity({ flag: "story", index: 1, value: 1 });
}

export interface ScriptEdgeFields {
  readonly mapId: number;
  readonly cell: Cell;
  readonly toMap: number;
  readonly landing: Cell;
  readonly trigger?: ScriptMapEdgeTrigger;
  readonly scriptId?: number;
  readonly condition?: PathCondition;
  readonly entityCondition?: EntityConditions;
  readonly uncertain?: boolean;
  readonly reason?: string | null;
}

export function scriptEdge(fields: ScriptEdgeFields): ScriptMapEdge {
  return {
    mapId: fields.mapId,
    mapName: `TravelMap_${fields.mapId}`,
    cell: fields.cell,
    trigger: fields.trigger ?? "step",
    objectName: `脚本换图_${fields.scriptId ?? 1}`,
    scriptName: `sc_travel_${fields.scriptId ?? 1}`,
    scriptId: fields.scriptId ?? 1,
    layer: null,
    toMap: fields.toMap,
    toPoint: 1,
    landing: fields.landing,
    landingLayer: 1,
    condition: fields.condition ?? ALWAYS,
    entityCondition: fields.entityCondition ?? [],
    uncertain: fields.uncertain ?? false,
    reason: fields.reason ?? null,
  };
}
