/**
 * Resolve chapter-plan references through `data/query` and build candidate lists for problems.
 * Every lookup demands one unique row: zero rows and several rows are both reported, and no
 * closest or first row is ever selected (docs/migration-plan.md §2 principle 4).
 */

import {
  bossGroupById,
  chestByFlag,
  encounterGroupById,
  eventById,
  exitAt,
  hiddenItemAt,
  hiddenItemByFlag,
  mapById,
  npcById,
  restorePointAt,
  savePointAt,
  shopById,
  type EncounterGroup,
  type FlagGraph,
  type GameData,
  type GameMap,
  type MapChest,
  type MapEvent,
  type MapHiddenItem,
  type MapNpc,
  type ShopDetails,
} from "../../data/index.ts";
import type { CellTuple } from "../../data/index.ts";
import type { PlanCell, StationTarget } from "../../runner/index.ts";

export interface ResolvedReference {
  readonly target: StationTarget;
  readonly map: GameMap | null;
  readonly cell: PlanCell | null;
  readonly event: MapEvent | null;
  readonly npc: MapNpc | null;
  readonly chest: MapChest | null;
  readonly hiddenItem: MapHiddenItem | null;
  readonly shop: ShopDetails | null;
  readonly boss: EncounterGroup | null;
}

export interface ReferenceResolution {
  readonly value: ResolvedReference | null;
  /** Chinese reason when `value` is null; empty when the reference resolved uniquely. */
  readonly reason: string;
}

const MAX_CANDIDATES = 6;

function empty(target: StationTarget): ResolvedReference {
  return {
    target,
    map: null,
    cell: null,
    event: null,
    npc: null,
    chest: null,
    hiddenItem: null,
    shop: null,
    boss: null,
  };
}

function found(target: StationTarget, changes: Partial<ResolvedReference>): ResolvedReference {
  return { ...empty(target), ...changes };
}

export function cellText(cell: CellTuple): string {
  return `(${cell[0]},${cell[1]})`;
}

function mapText(map: GameMap): string {
  return `地图 ${map.id}`;
}

export function referenceLabel(target: StationTarget): string {
  switch (target.kind) {
    case "map":
      return `地图 ${target.mapId}`;
    case "event":
      return `事件 ${target.file}#${target.entityId}`;
    case "npc":
      return `NPC ${target.file}#${target.entityId}`;
    case "chest":
      return `宝箱 地图 ${target.mapId} 旗标 ${target.flagId}`;
    case "hiddenItem":
      return target.flagId !== undefined
        ? `隐藏道具 地图 ${target.mapId} 旗标 ${target.flagId}`
        : `隐藏道具 地图 ${target.mapId} ${target.cell === undefined ? "未知格" : cellText(target.cell)}`;
    case "shop":
      return `商店 ${target.shopId}`;
    case "boss":
      return `遇敌组 ${target.groupId}`;
    case "exit":
      return `出口 地图 ${target.mapId} ${cellText(target.cell)}`;
    case "savePoint":
      return `存档点 地图 ${target.mapId} ${cellText(target.cell)}`;
    case "restorePoint":
      return `回复点 地图 ${target.mapId} ${cellText(target.cell)}`;
  }
}

/** Resolve one station target; the returned reason is the query module's Chinese explanation. */
export function resolveReference(
  data: GameData,
  target: StationTarget,
  graph: FlagGraph | null = null,
): ReferenceResolution {
  switch (target.kind) {
    case "map": {
      const map = mapById(data, target.mapId);
      if (map.value === undefined) return { value: null, reason: map.reason ?? "地图不存在。" };
      return { value: found(target, { map: map.value }), reason: "" };
    }
    case "event": {
      const event = eventById(data, target.mapId, target.file, target.entityId);
      if (event.value === undefined) return { value: null, reason: event.reason ?? "事件不存在。" };
      return {
        value: found(target, {
          map: mapById(data, target.mapId).value ?? null,
          cell: event.value.cell,
          event: event.value,
        }),
        reason: "",
      };
    }
    case "npc": {
      const npc = npcById(data, target.mapId, target.file, target.entityId);
      if (npc.value === undefined) return { value: null, reason: npc.reason ?? "NPC 不存在。" };
      return {
        value: found(target, {
          map: mapById(data, target.mapId).value ?? null,
          cell: npc.value.cell,
          npc: npc.value,
        }),
        reason: "",
      };
    }
    case "chest": {
      const chest = chestByFlag(data, target.mapId, target.flagId);
      if (chest.value === undefined) return { value: null, reason: chest.reason ?? "宝箱不存在。" };
      return {
        value: found(target, {
          map: mapById(data, target.mapId).value ?? null,
          cell: chest.value.cell,
          chest: chest.value,
        }),
        reason: "",
      };
    }
    case "hiddenItem": {
      if (target.flagId === undefined && target.cell === undefined) {
        return { value: null, reason: "隐藏道具引用既没有 flagId 也没有 cell。" };
      }
      const hidden =
        target.flagId !== undefined
          ? hiddenItemByFlag(data, target.mapId, target.flagId)
          : hiddenItemAt(data, target.mapId, target.cell ?? [0, 0], target.contentId);
      if (hidden.value === undefined)
        return { value: null, reason: hidden.reason ?? "隐藏道具不存在。" };
      return {
        value: found(target, {
          map: mapById(data, target.mapId).value ?? null,
          cell: hidden.value.cell,
          hiddenItem: hidden.value,
        }),
        reason: "",
      };
    }
    case "shop": {
      const shop = shopById(data, target.shopId);
      if (shop.value === undefined) return { value: null, reason: shop.reason ?? "商店不存在。" };
      return { value: found(target, { shop: shop.value }), reason: "" };
    }
    case "boss": {
      // Without a graph the EncountBoss origin cannot be known; resolve the group itself so the
      // boss check can still give its `没有提供旗标图` warning instead of a false rejection.
      const boss =
        graph === null
          ? encounterGroupById(data, target.groupId)
          : bossGroupById(data, target.groupId, graph);
      if (boss.value === undefined) {
        return { value: null, reason: boss.reason ?? `没有找到遇敌组 ${target.groupId}。` };
      }
      return { value: found(target, { boss: boss.value }), reason: "" };
    }
    case "exit": {
      const exit = exitAt(data, target.mapId, target.cell, target.toMap, target.toPoint);
      if (exit.value === undefined) return { value: null, reason: exit.reason ?? "出口不存在。" };
      return {
        value: found(target, {
          map: mapById(data, target.mapId).value ?? null,
          cell: exit.value.cell,
        }),
        reason: "",
      };
    }
    case "savePoint": {
      const point = savePointAt(data, target.mapId, target.cell);
      if (point.value === undefined)
        return { value: null, reason: point.reason ?? "存档点不存在。" };
      return {
        value: found(target, {
          // 12-14: a sanctuary-entrance decoy resolves to the save point on the room's map.
          map: mapById(data, point.value.mapId).value ?? null,
          cell: point.value.cell,
        }),
        reason: "",
      };
    }
    case "restorePoint": {
      const point = restorePointAt(data, target.mapId, target.cell);
      if (point.value === undefined)
        return { value: null, reason: point.reason ?? "回复点不存在。" };
      return {
        value: found(target, {
          map: mapById(data, target.mapId).value ?? null,
          cell: point.value.cell,
        }),
        reason: "",
      };
    }
  }
}

function sameCell(left: PlanCell | undefined, right: PlanCell): boolean {
  if (left === undefined) return false;
  return left[0] === right[0] && left[1] === right[1];
}

function limit(items: readonly string[]): readonly string[] {
  if (items.length <= MAX_CANDIDATES) return items;
  return [...items.slice(0, MAX_CANDIDATES), `等 ${items.length} 个`];
}

function eventText(event: MapEvent): string {
  const cell = event.cell === null ? "无格" : cellText(event.cell);
  return `${cell}「${event.name}」${event.file}#${event.entityId ?? "?"}`;
}

function npcText(npc: MapNpc): string {
  return `${cellText(npc.cell)}「${npc.name}」${npc.file}#${npc.entityId ?? "?"}`;
}

function chestText(chest: MapChest): string {
  return `地图 ${chest.mapId} 旗标 ${chest.flagId ?? "?"} ${cellText(chest.cell)}「${chest.name}」`;
}

function hiddenText(item: MapHiddenItem): string {
  const flag = item.flagId === null ? "无旗标" : `旗标 ${item.flagId}`;
  return `地图 ${item.mapId} ${cellText(item.cell)} ${flag} 内容 ${item.contentId}`;
}

/**
 * Rows that share the reference's own key or name. These are strings for the problem's
 * `candidates`, not a resolution mechanism: a candidate is never silently used.
 */
export function referenceCandidates(
  data: GameData,
  target: StationTarget,
  graph: FlagGraph | null = null,
): readonly string[] {
  switch (target.kind) {
    case "map":
      return [];
    case "event":
      return limit(
        data.events
          .filter(
            (event) =>
              event.mapId === target.mapId &&
              (event.entityId === target.entityId ||
                (target.name !== undefined && event.name === target.name)),
          )
          .map(eventText),
      );
    case "npc":
      return limit(
        data.npcs
          .filter(
            (npc) =>
              npc.mapId === target.mapId &&
              (npc.entityId === target.entityId ||
                (target.name !== undefined && npc.name === target.name)),
          )
          .map(npcText),
      );
    case "chest":
      return limit(
        data.chests
          .filter((chest) => chest.mapId === target.mapId && chest.flagId === target.flagId)
          .map(chestText),
      );
    case "hiddenItem":
      return limit(
        data.hiddenItems
          .filter(
            (item) =>
              item.mapId === target.mapId &&
              (target.flagId === undefined
                ? sameCell(target.cell, item.cell)
                : item.flagId === target.flagId),
          )
          .map(hiddenText),
      );
    case "shop":
      return [];
    case "boss": {
      const bossNodes =
        graph === null
          ? []
          : graph.nodes.flatMap((node) =>
              node.effects.flatMap((effect) => {
                if (effect.effect.kind !== "battle" || !effect.effect.boss) return [];
                const group = effect.effect.group;
                if (group === undefined) return [];
                const own = group === target.groupId;
                return [
                  {
                    own,
                    text: `地图 ${node.mapId} ${node.cell === null ? "无格" : cellText(node.cell)}「${node.objectName}」${node.scriptName} EncountBoss 组 ${group}`,
                  },
                ];
              }),
            );
      const own = [
        ...bossNodes.filter((node) => node.own).map((node) => node.text),
        ...data.events
          .filter((event) => event.encounterGroupId === target.groupId)
          .map((event) => `${eventText(event)} 遇敌组 ${target.groupId}`),
        ...data.encounters
          .filter((row) => row.groupId === target.groupId)
          .map(
            (row) =>
              `遇敌组 ${row.groupId} ${row.scope === "area" ? `区域 ${row.areaId ?? "?"}` : `地图 ${row.mapId ?? "?"}`}`,
          ),
      ];
      // For a group that is not an EncountBoss, keep its own rows but also show the real boss
      // events so the plan can switch to the group it probably meant.
      return limit(
        own.length > 0
          ? [...own, ...bossNodes.map((node) => node.text)]
          : bossNodes.map((node) => node.text),
      );
    }
    case "exit":
      return limit(
        data.exits
          .filter(
            (exit) =>
              exit.mapId === target.mapId &&
              exit.cell[0] === target.cell[0] &&
              exit.cell[1] === target.cell[1],
          )
          .map((exit) => `${cellText(exit.cell)}→地图 ${exit.toMap}:${exit.toPoint ?? "?"}`),
      );
    case "savePoint":
      return limit(
        data.savePoints
          .filter(
            (point) =>
              point.mapId === target.mapId &&
              point.cell[0] === target.cell[0] &&
              point.cell[1] === target.cell[1],
          )
          .map((point) => `存档点 ${cellText(point.cell)}「${point.name}」`),
      );
    case "restorePoint":
      return limit(
        data.restorePoints
          .filter(
            (point) =>
              point.mapId === target.mapId &&
              point.cell[0] === target.cell[0] &&
              point.cell[1] === target.cell[1],
          )
          .map((point) => `回复点 ${cellText(point.cell)}「${point.name}」`),
      );
  }
}

/** A compact map label for Chinese problem text. */
export function mapLabel(map: GameMap | null, mapId: number | null): string {
  if (map !== null) return `${mapText(map)}${map.title?.zhc ? `「${map.title.zhc}」` : ""}`;
  return mapId === null ? "地图未知" : `地图 ${mapId}`;
}
