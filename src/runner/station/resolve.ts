/**
 * Resolve a v2 station reference to a game object and its cell with `data/query`
 * (docs/game-split.md §2.3 `parseTarget/waypointOf/reachOf`, §3.5, §4 `runner/station` and §7
 * item 2). A reference that does not resolve to exactly one row is a structured station
 * failure; no display name, nearest object or guessed cell is tried.
 */

import {
  bossGroupById,
  chestByFlag,
  eventBattleGroups,
  eventById,
  exitAt,
  hiddenItemAt,
  hiddenItemByFlag,
  mapById,
  npcById,
  restorePointAt,
  savePointAt,
  shopById,
  triggerBasisOf,
  triggerModeOf,
  type Cell,
  type EncounterGroup,
  type EventNode,
  type FlagGraph,
  type GameData,
  type LocatedExit,
  type LocatedPoint,
  type MapEvent,
  type ShopClerk,
  type ShopDetails,
  type TriggerMode,
} from "../../data/index.ts";
import type { StationTarget } from "../plan/index.ts";
import type { InteractionKind, InteractionTarget } from "../../skills/index.ts";

interface ResolvedBase {
  readonly reference: StationTarget;
  readonly mapId: number;
  readonly cell: Cell;
  readonly name: string | null;
}

export interface ResolvedMap {
  readonly kind: "map";
  readonly reference: StationTarget;
  readonly mapId: number;
  readonly cell: null;
  readonly name: string | null;
}

export interface ResolvedInteract extends ResolvedBase {
  readonly kind: "interact";
  readonly interaction: InteractionTarget;
  /** Data-layer trigger mode for an event object; absent for chests, NPCs and shops. */
  readonly triggerMode?: TriggerMode;
  readonly triggerBasis?: string;
  /** Every cell a step event covers; a rect event can fire on more than its plan cell. */
  readonly triggerCells?: readonly Cell[];
}

export interface ResolvedSavePoint extends ResolvedBase {
  readonly kind: "savePoint";
  readonly point: LocatedPoint;
}

export interface ResolvedRestorePoint extends ResolvedBase {
  readonly kind: "restorePoint";
  readonly point: LocatedPoint;
}

export interface ResolvedShop extends ResolvedBase {
  readonly kind: "shop";
  readonly shop: ShopDetails;
  readonly clerk: ShopClerk;
  /** The clerk as an adjacent interaction target; E:548 never steps onto the clerk's cell. */
  readonly interaction: InteractionTarget;
}

export interface ResolvedExit extends ResolvedBase {
  readonly kind: "exit";
  readonly exit: LocatedExit;
}

/**
 * A boss group resolves to the one script event that starts it. 11-12 (E:2640/2661): a boss can
 * be a
 * step event or a solid object; the event data decides which, never whether the cell looks like
 * a wall. `P:104`/`G:9707`: the group and entity ids identify it, not the display name.
 */
export interface ResolvedBoss extends ResolvedBase {
  readonly kind: "boss";
  readonly group: EncounterGroup;
  readonly event: MapEvent;
  readonly interaction: InteractionTarget;
  /** How the starting object fires, from `triggerModeOf`; `unknown` stops the station. */
  readonly triggerMode: TriggerMode;
  readonly triggerBasis: string;
  /** Every cell the boss's step event covers. */
  readonly triggerCells?: readonly Cell[];
}

export type ResolvedTarget =
  | ResolvedMap
  | ResolvedInteract
  | ResolvedSavePoint
  | ResolvedRestorePoint
  | ResolvedShop
  | ResolvedExit
  | ResolvedBoss;

export type ResolveOutcome =
  | { readonly kind: "resolved"; readonly target: ResolvedTarget }
  | { readonly kind: "failed"; readonly detail: string };

function failed(detail: string): ResolveOutcome {
  return { kind: "failed", detail };
}

function cellOfRect(cell: Cell | null, rect: MapEvent["rect"]): Cell | null {
  if (cell !== null) return cell;
  return rect === null ? null : [rect.x1, rect.y1];
}

/** Every cell a step event can fire on; a point event has one. */
function cellsOfRect(cell: Cell | null, rect: MapEvent["rect"]): readonly Cell[] {
  if (rect === null) return cell === null ? [] : [cell];
  const cells: Cell[] = [];
  for (let y = rect.y1; y <= rect.y2; y += 1) {
    for (let x = rect.x1; x <= rect.x2; x += 1) cells.push([x, y]);
  }
  return cells.length === 0 && cell !== null ? [cell] : cells;
}

/** A step-on object is walked onto; every other object is confirmed from a neighbouring cell. */
function eventInteractionKind(event: MapEvent): InteractionKind {
  return triggerModeOf(event) === "step" ? "trigger" : "event";
}

function eventName(event: MapEvent): string {
  return event.name;
}

function sameCell(left: Cell | null, right: Cell | null): boolean {
  return left !== null && right !== null && left[0] === right[0] && left[1] === right[1];
}

/** The exported object a graph node started from; no cell or name heuristic is used alone. */
function eventOfNode(data: GameData, node: EventNode): MapEvent | null {
  const matches = data.events.filter((event) => {
    if (event.mapId !== node.mapId) return false;
    if (node.entityId !== null && event.entityId !== node.entityId) return false;
    if (node.cell !== null && event.cell !== null && !sameCell(event.cell, node.cell)) return false;
    if (node.scriptId > 0 && event.scriptId !== node.scriptId) return false;
    return true;
  });
  return matches.length === 1 ? (matches[0] ?? null) : null;
}

/**
 * The map objects whose script chain reaches this group's `EncountBoss`. The battle may be in a
 * continuation script (`sc_e_0026_4`), so the event object's own `encounterGroupId` is not used.
 */
function bossEventsFor(data: GameData, graph: FlagGraph, groupId: number): MapEvent[] {
  const nodes = eventBattleGroups(graph)
    .filter((battle) => battle.groupId === groupId && battle.boss)
    .flatMap((battle) => {
      const node = graph.nodes.find((candidate) => candidate.id === battle.eventId);
      return node === undefined ? [] : [node];
    });
  const events: MapEvent[] = [];
  for (const node of nodes) {
    const event = eventOfNode(data, node);
    if (event !== null) events.push(event);
  }
  return events;
}

function resolveEvent(data: GameData, target: Extract<StationTarget, { kind: "event" }>) {
  const found = eventById(data, target.mapId, target.file, target.entityId);
  if (found.value === undefined) return failed(found.reason ?? "事件没有解析出来");
  const event = found.value;
  const cell = cellOfRect(event.cell, event.rect);
  if (cell === null) return failed(`事件 ${target.file}#${target.entityId} 没有格子`);
  const interaction: InteractionTarget = {
    kind: eventInteractionKind(event),
    mapId: target.mapId,
    cell,
    entityId: event.entityId,
    name: eventName(event),
  };
  return {
    kind: "resolved" as const,
    target: {
      kind: "interact" as const,
      reference: target,
      mapId: target.mapId,
      cell,
      name: eventName(event),
      interaction,
      triggerMode: triggerModeOf(event),
      triggerBasis: triggerBasisOf(event),
      triggerCells: cellsOfRect(event.cell, event.rect),
    },
  };
}

function resolveNpc(data: GameData, target: Extract<StationTarget, { kind: "npc" }>) {
  const found = npcById(data, target.mapId, target.file, target.entityId);
  if (found.value === undefined) return failed(found.reason ?? "NPC 没有解析出来");
  const npc = found.value;
  const interaction: InteractionTarget = {
    kind: "npc",
    mapId: target.mapId,
    cell: npc.cell,
    entityId: npc.entityId,
    name: npc.name,
  };
  return {
    kind: "resolved" as const,
    target: {
      kind: "interact" as const,
      reference: target,
      mapId: target.mapId,
      cell: npc.cell,
      name: npc.name,
      interaction,
    },
  };
}

function resolveChest(data: GameData, target: Extract<StationTarget, { kind: "chest" }>) {
  const found = chestByFlag(data, target.mapId, target.flagId);
  if (found.value === undefined) return failed(found.reason ?? "宝箱没有解析出来");
  const chest = found.value;
  const interaction: InteractionTarget = {
    kind: "chest",
    mapId: target.mapId,
    cell: chest.cell,
    flagId: chest.flagId,
    name: chest.name,
    content: String(chest.contentId),
  };
  return {
    kind: "resolved" as const,
    target: {
      kind: "interact" as const,
      reference: target,
      mapId: target.mapId,
      cell: chest.cell,
      name: chest.name,
      interaction,
    },
  };
}

function resolveHiddenItem(data: GameData, target: Extract<StationTarget, { kind: "hiddenItem" }>) {
  const found =
    target.flagId !== undefined
      ? hiddenItemByFlag(data, target.mapId, target.flagId)
      : target.cell === undefined
        ? { value: undefined, reason: "无旗标隐藏道具需要 cell 引用" }
        : hiddenItemAt(data, target.mapId, target.cell, target.contentId);
  if (found.value === undefined) return failed(found.reason ?? "隐藏道具没有解析出来");
  const item = found.value;
  const interaction: InteractionTarget = {
    kind: "hiddenItem",
    mapId: target.mapId,
    cell: item.cell,
    flagId: item.flagId,
    content: String(item.contentId),
  };
  return {
    kind: "resolved" as const,
    target: {
      kind: "interact" as const,
      reference: target,
      mapId: target.mapId,
      cell: item.cell,
      name: null,
      interaction,
    },
  };
}

/**
 * Resolve a shop and one clerk. A plan purchase may name the exact clerk; without it a shop
 * with several clerks stays ambiguous, exactly like a buy station. The static product row's
 * mapId is never used for location.
 */
export function resolveShopReference(
  data: GameData,
  target: Extract<StationTarget, { kind: "shop" }>,
  wantedClerk?: Extract<StationTarget, { kind: "npc" }>,
): ResolveOutcome {
  const found = shopById(data, target.shopId);
  if (found.value === undefined) return failed(found.reason ?? "商店没有解析出来");
  const shop = found.value;
  if (shop.clerks.length === 0) {
    return failed(`商店 ${target.shopId} 在地图数据里没有店员，不能猜位置`);
  }
  let clerk = shop.clerks[0];
  if (wantedClerk !== undefined) {
    const npc = npcById(data, wantedClerk.mapId, wantedClerk.file, wantedClerk.entityId);
    if (npc.value === undefined) {
      return failed(npc.reason ?? "店员引用没有解析出来");
    }
    const foundNpc = npc.value;
    const match = shop.clerks.find(
      (row) =>
        row.mapId === foundNpc.mapId &&
        row.cell[0] === foundNpc.cell[0] &&
        row.cell[1] === foundNpc.cell[1],
    );
    if (match === undefined) {
      const places = shop.clerks
        .map((row) => `地图 ${row.mapId} (${row.cell[0]},${row.cell[1]})`)
        .join("、");
      return failed(`店员引用不是商店 ${target.shopId} 的店员；这家店在 ${places}`);
    }
    clerk = match;
  }
  if (clerk === undefined) {
    return failed(`商店 ${target.shopId} 在地图数据里没有店员，不能猜位置`);
  }
  if (wantedClerk === undefined && shop.clerks.length > 1) {
    const places = shop.clerks
      .map((row) => `地图 ${row.mapId} (${row.cell[0]},${row.cell[1]})`)
      .join("、");
    return failed(
      `商店 ${target.shopId} 有 ${shop.clerks.length} 个店员(${places})，计划没有指定是哪一个`,
    );
  }
  const interaction: InteractionTarget = {
    kind: "shop",
    mapId: clerk.mapId,
    cell: clerk.cell,
    entityId: clerk.entityId,
    name: clerk.name,
  };
  return {
    kind: "resolved" as const,
    target: {
      kind: "shop" as const,
      reference: target,
      mapId: clerk.mapId,
      cell: clerk.cell,
      name: clerk.name,
      shop,
      clerk,
      interaction,
    },
  };
}

function resolveShop(data: GameData, target: Extract<StationTarget, { kind: "shop" }>) {
  return resolveShopReference(data, target);
}

function resolveBoss(
  data: GameData,
  target: Extract<StationTarget, { kind: "boss" }>,
  graph: FlagGraph | null,
) {
  const found = bossGroupById(data, target.groupId, graph);
  if (found.value === undefined) return failed(found.reason ?? "首领组没有解析出来");
  const group = found.value;
  if (graph === null) return failed(`首领组 ${target.groupId} 没有旗标图，找不到发起战斗的事件`);
  const events = bossEventsFor(data, graph, target.groupId);
  if (events.length === 0) {
    const detail =
      `首领组 ${target.groupId} 的 EncountBoss 触发事件不在旗标图里；` +
      "不能只看事件对象的 encounterGroupId";
    return failed(detail);
  }
  if (events.length > 1) {
    const places = events
      .map((event) => `${event.mapId}:${event.file}#${event.entityId ?? "?"}`)
      .join("、");
    return failed(
      `首领组 ${target.groupId} 有 ${events.length} 个发起事件(${places})，不能任选一个`,
    );
  }
  const event = events[0];
  if (event === undefined) return failed(`首领组 ${target.groupId} 没有发起事件`);
  const cell = cellOfRect(event.cell, event.rect);
  if (cell === null) return failed(`首领组 ${target.groupId} 的发起事件没有格子`);
  const interaction: InteractionTarget = {
    kind: eventInteractionKind(event),
    mapId: event.mapId,
    cell,
    entityId: event.entityId,
    name: event.name,
  };
  return {
    kind: "resolved" as const,
    target: {
      kind: "boss" as const,
      reference: target,
      mapId: event.mapId,
      cell,
      name: target.name ?? event.name,
      group,
      event,
      interaction,
      triggerMode: triggerModeOf(event),
      triggerBasis: triggerBasisOf(event),
      triggerCells: cellsOfRect(event.cell, event.rect),
    },
  };
}

/** Resolve one plan reference; never tries another row when the key is missing or ambiguous. */
export function resolveTarget(
  data: GameData,
  target: StationTarget,
  graph: FlagGraph | null = null,
): ResolveOutcome {
  switch (target.kind) {
    case "map": {
      const found = mapById(data, target.mapId);
      if (found.value === undefined) return failed(found.reason ?? "地图没有解析出来");
      return {
        kind: "resolved",
        target: {
          kind: "map",
          reference: target,
          mapId: target.mapId,
          cell: null,
          name: target.name ?? null,
        },
      };
    }
    case "event":
      return resolveEvent(data, target);
    case "npc":
      return resolveNpc(data, target);
    case "chest":
      return resolveChest(data, target);
    case "hiddenItem":
      return resolveHiddenItem(data, target);
    case "shop":
      return resolveShop(data, target);
    case "boss":
      return resolveBoss(data, target, graph);
    case "exit": {
      const found = exitAt(data, target.mapId, target.cell, target.toMap, target.toPoint);
      if (found.value === undefined) return failed(found.reason ?? "出口没有解析出来");
      return {
        kind: "resolved",
        target: {
          kind: "exit",
          reference: target,
          mapId: target.mapId,
          cell: found.value.cell,
          name: found.value.name,
          exit: found.value,
        },
      };
    }
    case "savePoint": {
      const found = savePointAt(data, target.mapId, target.cell);
      const point = found.value;
      if (point === undefined) return failed(found.reason ?? "存档点没有解析出来");
      return {
        kind: "resolved",
        target: {
          kind: "savePoint",
          reference: target,
          mapId: point.mapId,
          cell: point.cell,
          name: point.name,
          point,
        },
      };
    }
    case "restorePoint": {
      const found = restorePointAt(data, target.mapId, target.cell);
      if (found.value === undefined) return failed(found.reason ?? "回复点没有解析出来");
      return {
        kind: "resolved",
        target: {
          kind: "restorePoint",
          reference: target,
          mapId: target.mapId,
          cell: found.value.cell,
          name: found.value.name,
          point: found.value,
        },
      };
    }
  }
}

/** Short stable label for logs; display names stay out of matching. */
export function describeReference(target: StationTarget): string {
  switch (target.kind) {
    case "map":
      return `map:${target.mapId}`;
    case "event":
      return `event:${target.mapId}/${target.file}#${target.entityId}`;
    case "npc":
      return `npc:${target.mapId}/${target.file}#${target.entityId}`;
    case "chest":
      return `chest:${target.mapId}/${target.flagId}`;
    case "hiddenItem":
      return `hidden:${target.mapId}/${target.flagId ?? `${target.cell?.[0]},${target.cell?.[1]}`}`;
    case "shop":
      return `shop:${target.shopId}`;
    case "boss":
      return `boss:${target.groupId}`;
    case "exit":
      return `exit:${target.mapId}/${target.cell[0]},${target.cell[1]}`;
    case "savePoint":
      return `save:${target.mapId}/${target.cell[0]},${target.cell[1]}`;
    case "restorePoint":
      return `restore:${target.mapId}/${target.cell[0]},${target.cell[1]}`;
  }
}
