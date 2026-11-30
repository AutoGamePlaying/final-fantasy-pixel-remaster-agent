/**
 * Reachability checks for the submit gate. A cell is standable when any collision layer has a
 * component there. How an object is reached comes from the data layer's `triggerModeOf`, the
 * same answer the fake game uses: `step` needs the object's own cell, `confirm` needs a standable
 * neighbour on any layer, `auto` is started by a map change and needs no walk, and `unknown`
 * only produces a `无法确认` (unverifiable) warning. No solidity is inferred from whether the
 * object's own cell happens to be a wall.
 */

import {
  buildMapRegion,
  buildRegionFromSnapshot,
  collisionSnapshotFromMap,
  dangerCellsFromMap,
  mapById,
  triggerBasisOf,
  triggerModeOf,
  type GameMap,
  type MapRegion,
  type TriggerMode,
  type TriggerObject,
} from "../../data/index.ts";
import type { PlanCell } from "../../runner/index.ts";
import type { GateContext, GateLocation } from "./context.ts";
import { pushProblem } from "./context.ts";
import { cellText, referenceLabel, type ResolvedReference } from "./reference.ts";

interface RegionLookup {
  readonly map: GameMap | null;
  readonly region: MapRegion | null;
  /** Chinese reason when the region is unavailable; null when it was built. */
  readonly reason: string | null;
}

const NEIGHBOUR_OFFSETS: readonly PlanCell[] = [
  [1, 0],
  [-1, 0],
  [0, 1],
  [0, -1],
];

function lookupMap(context: GateContext, mapId: number): GameMap | null {
  return mapById(context.data, mapId).value ?? null;
}

function normalRegion(context: GateContext, mapId: number): RegionLookup {
  const map = lookupMap(context, mapId);
  if (map === null) return { map, region: null, reason: `地图 ${mapId} 不存在。` };
  if (context.regions.has(mapId)) {
    return { map, region: context.regions.get(mapId) ?? null, reason: null };
  }
  let region: MapRegion | null;
  try {
    region = buildMapRegion(map);
  } catch (error) {
    context.regions.set(mapId, null);
    const message = error instanceof Error ? error.message : String(error);
    return { map, region: null, reason: `地图 ${mapId} 的碰撞数据读不懂：${message}` };
  }
  context.regions.set(mapId, region);
  return {
    map,
    region,
    reason: region === null ? `地图 ${mapId} 没有碰撞数据。` : null,
  };
}

/** Raw collision region: event cells are not forced open, so `step` really tests the cell. */
function rawRegion(context: GateContext, mapId: number): RegionLookup {
  const map = lookupMap(context, mapId);
  if (map === null) return { map, region: null, reason: `地图 ${mapId} 不存在。` };
  if (context.wallRegions.has(mapId)) {
    return { map, region: context.wallRegions.get(mapId) ?? null, reason: null };
  }
  const snapshot = collisionSnapshotFromMap(map);
  if (snapshot === null) {
    context.wallRegions.set(mapId, null);
    return { map, region: null, reason: `地图 ${mapId} 没有碰撞数据。` };
  }
  let region: MapRegion | null;
  try {
    region = buildRegionFromSnapshot(map.id, snapshot, [-1, -1], {
      dangers: dangerCellsFromMap(map),
      jumps: map.jumps,
      transitions: map.toLayers.map((item) => ({ cell: item.cell, to: item.layer })),
    });
  } catch (error) {
    context.wallRegions.set(mapId, null);
    const message = error instanceof Error ? error.message : String(error);
    return { map, region: null, reason: `地图 ${mapId} 的碰撞数据读不懂：${message}` };
  }
  context.wallRegions.set(mapId, region);
  return {
    map,
    region,
    reason: region === null ? `地图 ${mapId} 没有碰撞数据。` : null,
  };
}

function standable(region: MapRegion, cell: PlanCell): boolean {
  return region.blocksAt(cell, null).length > 0;
}

function neighbours(cell: PlanCell): readonly PlanCell[] {
  return NEIGHBOUR_OFFSETS.map(([dx, dy]) => [cell[0] + dx, cell[1] + dy] as const);
}

function standableCandidates(region: MapRegion, cell: PlanCell): readonly string[] {
  const found = neighbours(cell)
    .filter((neighbour) => standable(region, neighbour))
    .map((neighbour) => `${cellText(neighbour)} 可站`);
  return found.length === 0 ? [] : [`附近可站：${found.join("、")}`];
}

function rectCells(rect: {
  readonly x1: number;
  readonly y1: number;
  readonly x2: number;
  readonly y2: number;
}): PlanCell[] {
  const cells: PlanCell[] = [];
  for (let y = Math.min(rect.y1, rect.y2); y <= Math.max(rect.y1, rect.y2); y += 1) {
    for (let x = Math.min(rect.x1, rect.x2); x <= Math.max(rect.x1, rect.x2); x += 1) {
      cells.push([x, y]);
    }
  }
  return cells;
}

function targetCells(resolved: ResolvedReference): readonly PlanCell[] {
  if (resolved.event !== null) {
    if (resolved.event.cell !== null) return [resolved.event.cell];
    return resolved.event.rect === null ? [] : rectCells(resolved.event.rect);
  }
  if (resolved.cell !== null) return [resolved.cell];
  return [];
}

function reachable(
  region: MapRegion,
  cells: readonly PlanCell[],
  confirm: boolean,
): PlanCell | null {
  if (!confirm) {
    for (const cell of cells) {
      if (standable(region, cell)) return cell;
    }
    return null;
  }
  for (const cell of cells) {
    for (const neighbour of neighbours(cell)) {
      if (standable(region, neighbour)) return neighbour;
    }
  }
  return null;
}

function layersText(map: GameMap | null): string {
  if (map === null || map.collision.length === 0) return "无碰撞层";
  return map.collision.map((layer) => layer.name).join("、");
}

function checkCells(
  context: GateContext,
  location: GateLocation,
  resolved: ResolvedReference,
  cells: readonly PlanCell[],
  mode: Exclude<TriggerMode, "unknown" | "auto">,
  raw: boolean,
): void {
  if (cells.length === 0) {
    pushProblem(
      context,
      "警告",
      location,
      `无法确认：${referenceLabel(resolved.target)}没有格子，数据里也读不出触发格。`,
    );
    return;
  }
  const mapId = resolved.map?.id ?? null;
  if (mapId === null) {
    pushProblem(
      context,
      "警告",
      location,
      `无法确认：${referenceLabel(resolved.target)}所属地图不在导出数据里。`,
    );
    return;
  }
  const lookup = raw ? rawRegion(context, mapId) : normalRegion(context, mapId);
  if (lookup.region === null) {
    pushProblem(context, "警告", location, `无法确认：${lookup.reason ?? "碰撞数据不可用。"}`);
    return;
  }
  const confirm = mode === "confirm";
  if (reachable(lookup.region, cells, confirm) !== null) return;
  const mapName = lookup.map === null ? `地图 ${mapId}` : `地图 ${mapId}「${lookup.map.name}」`;
  const where = cells.map(cellText).join("、");
  pushProblem(
    context,
    "退回",
    location,
    `${mapName} 的 ${referenceLabel(resolved.target)} 在 ${where}，这一格是墙${confirm ? "，四邻也不可站" : "，站不上去"}（${layersText(lookup.map)}）。`,
    standableCandidates(lookup.region, cells[0] ?? [0, 0]),
  );
}

function npcTrigger(npc: NonNullable<ResolvedReference["npc"]>): TriggerObject {
  return { objectType: npc.objectType, scriptId: npc.scriptId, inline: false, solid: null };
}

/**
 * Check the object a station interacts with. `map` targets, boss references and shop clerks are
 * handled elsewhere; a chest, hidden item, exit, save point or restore point is a confirm-like
 * interaction and keeps the old neighbour rule.
 */
export function checkReferenceReachability(
  context: GateContext,
  location: GateLocation,
  resolved: ResolvedReference,
): void {
  switch (resolved.target.kind) {
    case "map":
    case "shop":
    case "boss":
      return;
    case "event":
    case "npc": {
      const trigger = resolved.event ?? (resolved.npc === null ? null : npcTrigger(resolved.npc));
      if (trigger === null) {
        pushProblem(
          context,
          "警告",
          location,
          `无法确认：${referenceLabel(resolved.target)}不是事件或 NPC 对象。`,
        );
        return;
      }
      const mode = triggerModeOf(trigger);
      if (mode === "auto") return;
      if (mode === "unknown") {
        pushProblem(
          context,
          "警告",
          location,
          `无法确认：${referenceLabel(resolved.target)}的触发方式判断不了（${triggerBasisOf(trigger)}）。`,
        );
        return;
      }
      checkCells(context, location, resolved, targetCells(resolved), mode, true);
      return;
    }
    case "chest":
    case "hiddenItem":
      checkCells(context, location, resolved, targetCells(resolved), "confirm", false);
      return;
    case "savePoint":
      // A save point is a floor cell the party must stand on; raw collision does not open
      // event cells, so a point whose cell is a real wall is rejected.
      checkCells(context, location, resolved, targetCells(resolved), "step", true);
      return;
    case "exit":
    case "restorePoint":
      checkCells(context, location, resolved, targetCells(resolved), "step", false);
      return;
  }
}

/** A shop is buyable when at least one clerk is reachable; the static product row has no cell. */
export function checkShopClerks(
  context: GateContext,
  location: GateLocation,
  resolved: ResolvedReference,
): void {
  const shop = resolved.shop;
  if (shop === null) return;
  if (shop.clerks.length === 0) {
    pushProblem(
      context,
      "警告",
      location,
      `无法确认：商店 ${shop.shopId} 在导出数据里没有店员，判断不了位置。`,
    );
    return;
  }
  let unknown: string | null = null;
  const cells: string[] = [];
  for (const clerk of shop.clerks) {
    cells.push(`${cellText(clerk.cell)}「${clerk.name}」`);
    const lookup = normalRegion(context, clerk.mapId);
    if (lookup.region === null) {
      unknown ??= lookup.reason ?? "碰撞数据不可用。";
      continue;
    }
    if (reachable(lookup.region, [clerk.cell], true) !== null) return;
  }
  if (unknown !== null) {
    pushProblem(context, "警告", location, `无法确认：${unknown}`);
    return;
  }
  pushProblem(
    context,
    "退回",
    location,
    `商店 ${shop.shopId} 的店员都够不到：${cells.join("、")}。`,
  );
}

export interface BossCellCheck {
  /** Null means the trigger mode or collision data is unknown, not that the boss is unreachable. */
  readonly reachable: boolean | null;
  readonly reason: string;
  readonly candidates: readonly string[];
}

/**
 * A boss battle event uses the same trigger answer as any other event object: `step` needs a
 * standable own cell, `confirm` needs a standable neighbour, `auto` needs no walk, and `unknown`
 * leaves reachability unconfirmed.
 */
export function checkBossCell(
  context: GateContext,
  mapId: number,
  cell: PlanCell | null,
  trigger: TriggerObject | null,
): BossCellCheck {
  if (cell === null) {
    return { reachable: null, reason: "首领战斗事件没有格子。", candidates: [] };
  }
  if (trigger === null) {
    return {
      reachable: null,
      reason: "找不到首领战斗事件的在地图对象，判断不了触发方式。",
      candidates: [],
    };
  }
  const mode = triggerModeOf(trigger);
  if (mode === "unknown") {
    return {
      reachable: null,
      reason: `无法确认触发方式：${triggerBasisOf(trigger)}。`,
      candidates: [],
    };
  }
  if (mode === "auto") return { reachable: true, reason: "", candidates: [] };
  const lookup = rawRegion(context, mapId);
  if (lookup.region === null) {
    return { reachable: null, reason: lookup.reason ?? "碰撞数据不可用。", candidates: [] };
  }
  const confirm = mode === "confirm";
  if (reachable(lookup.region, [cell], confirm) !== null) {
    return { reachable: true, reason: "", candidates: [] };
  }
  return {
    reachable: false,
    reason: `地图 ${mapId} 的 ${cellText(cell)} 是墙${confirm ? "，四邻也不可站" : "，站不上去"}（${layersText(lookup.map)}）。`,
    candidates: standableCandidates(lookup.region, cell),
  };
}
