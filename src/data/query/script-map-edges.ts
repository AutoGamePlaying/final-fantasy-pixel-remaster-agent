/** Map-scoped queries over data/script's script-driven ChangeMap edges (M2c, task 34). */

import type { ScriptMapEdge } from "../script/index.ts";
import type { QueryList } from "./types.ts";

/**
 * Every script edge whose start map is `mapId`. Edges already exported as ordinary exits are not
 * part of this list; `loadScriptMapEdges` keeps that de-duplication in data/script.
 */
export function scriptMapEdgesForMap(
  edges: readonly ScriptMapEdge[],
  mapId: number,
): QueryList<ScriptMapEdge> {
  const values = edges.filter((edge) => edge.mapId === mapId);
  return values.length > 0
    ? { values, reason: null }
    : { values, reason: `没有找到地图 ${mapId} 的脚本换图边。` };
}

/** Uncertain script edges for one map, with their reasons already stored on each edge. */
export function uncertainScriptMapEdgesForMap(
  edges: readonly ScriptMapEdge[],
  mapId: number,
): QueryList<ScriptMapEdge> {
  const values = edges.filter((edge) => edge.mapId === mapId && edge.uncertain);
  return values.length > 0
    ? { values, reason: null }
    : { values, reason: `地图 ${mapId} 没有不确定的脚本换图边。` };
}
