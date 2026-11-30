/** Aggregate counts for one offline export (M2a); runtime atlas/cache comparisons stay out. */

import type { GameItem, ParsedMap } from "./types.ts";

export interface DiskSubmaps {
  readonly count: number;
  readonly unmapped: readonly string[];
}

export interface AtlasSummary {
  readonly mapsCompared: number;
  readonly missingMaps: number;
  readonly chestsCompared: number;
  readonly chestsMatched: number;
  readonly exitsCompared: number;
  readonly exitsMatched: number;
  readonly mismatches: readonly never[];
}

export interface CollisionSummary {
  readonly mapsCompared: number;
  readonly missingMaps: number;
  readonly layersCompared: number;
  readonly cellsCompared: number;
  readonly cellsMatched: number;
  readonly mismatches: readonly never[];
}

export interface ExportSummary {
  readonly game: string;
  readonly maps: number;
  readonly mapsInCsv: number;
  readonly missingMaps: number;
  readonly submapsOnDisk: number;
  readonly unmappedSubmaps: readonly string[];
  readonly chests: number;
  readonly hiddenItems: number;
  readonly hiddenChests: number;
  readonly scriptHiddenItems: number;
  readonly hiddenItemSkipped: number;
  readonly bossTriggers: number;
  readonly bossEncounters: number;
  readonly inlineEvents: number;
  readonly inlineEventMaps: Record<string, number>;
  readonly exits: number;
  readonly eventExits: number;
  readonly events: number;
  readonly jumps: number;
  readonly jumpSkipped: {
    readonly total: number;
    readonly byMap: Record<string, number>;
    readonly examples: readonly string[];
  };
  readonly npcs: number;
  readonly savePoints: number;
  readonly restorePoints: number;
  readonly moveAreas: number;
  readonly collisionLayers: number;
  readonly damageCells: number;
  readonly hiddenPassageCells: number;
  readonly items: number;
  readonly unresolved: {
    readonly total: number;
    readonly byType: Record<string, number>;
    readonly examples: readonly string[];
  };
  readonly atlas: AtlasSummary;
  readonly collisions: CollisionSummary;
}

function sum(values: readonly number[]): number {
  return values.reduce((total, value) => total + value, 0);
}

const EMPTY_ATLAS: AtlasSummary = {
  mapsCompared: 0,
  missingMaps: 0,
  chestsCompared: 0,
  chestsMatched: 0,
  exitsCompared: 0,
  exitsMatched: 0,
  mismatches: [],
};

const EMPTY_COLLISIONS: CollisionSummary = {
  mapsCompared: 0,
  missingMaps: 0,
  layersCompared: 0,
  cellsCompared: 0,
  cellsMatched: 0,
  mismatches: [],
};

export function buildExportSummary(
  game: string,
  maps: readonly ParsedMap[],
  mapsInCsv: number,
  disk: DiskSubmaps,
  items: readonly GameItem[],
): ExportSummary {
  const unresolved = maps.flatMap((map) =>
    map.unresolved.map((entry) => ({ mapId: map.map.id, ...entry })),
  );
  const byType: Record<string, number> = {};
  for (const entry of unresolved) {
    const key = entry.objectType === null ? "none" : String(entry.objectType);
    byType[key] = (byType[key] ?? 0) + 1;
  }
  return {
    game,
    maps: maps.length,
    mapsInCsv,
    missingMaps: mapsInCsv - maps.length,
    submapsOnDisk: disk.count,
    unmappedSubmaps: disk.unmapped,
    chests: sum(maps.map((map) => map.chests.length)),
    hiddenItems: sum(maps.map((map) => map.hiddenItems.length)),
    hiddenChests: sum(
      maps.map((map) => map.hiddenItems.filter((item) => item.script === null).length),
    ),
    scriptHiddenItems: sum(
      maps.map((map) => map.hiddenItems.filter((item) => item.script !== null).length),
    ),
    hiddenItemSkipped: sum(maps.map((map) => map.hiddenItemSkipped)),
    bossTriggers: sum(
      maps.map((map) => map.events.filter((event) => event.objectType === 10).length),
    ),
    bossEncounters: sum(
      maps.map((map) => map.events.filter((event) => event.encounterGroupId !== null).length),
    ),
    inlineEvents: sum(maps.map((map) => map.events.filter((event) => event.inline).length)),
    inlineEventMaps: Object.fromEntries(
      maps
        .map(
          (map) => [String(map.map.id), map.events.filter((event) => event.inline).length] as const,
        )
        .filter(([, count]) => count > 0),
    ),
    exits: sum(maps.map((map) => map.exits.length)),
    eventExits: sum(maps.map((map) => map.exits.filter((exit) => exit.kind === "event").length)),
    events: sum(maps.map((map) => map.events.length)),
    jumps: sum(maps.map((map) => map.jumps.length)),
    jumpSkipped: {
      total: sum(maps.map((map) => map.jumpSkipped.length)),
      byMap: Object.fromEntries(
        maps
          .filter((map) => map.jumpSkipped.length > 0)
          .map((map) => [String(map.map.id), map.jumpSkipped.length]),
      ),
      examples: maps.flatMap((map) =>
        map.jumpSkipped
          .slice(0, 2)
          .map(
            (entry) =>
              `地图 ${map.map.id} ${entry.name || entry.scriptId} ` +
              `(${entry.cell[0]}, ${entry.cell[1]}) ${entry.reason}`,
          ),
      ),
    },
    npcs: sum(maps.map((map) => map.npcs.length)),
    savePoints: sum(maps.map((map) => map.savePoints.length)),
    restorePoints: sum(maps.map((map) => map.restorePoints.length)),
    moveAreas: sum(maps.map((map) => map.moveAreas.length)),
    collisionLayers: sum(maps.map((map) => map.collision.length)),
    damageCells: sum(maps.flatMap((map) => map.damage.map((layer) => layer.cells.length))),
    hiddenPassageCells: sum(
      maps.flatMap((map) => map.hiddenPassages.map((layer) => layer.cells.length)),
    ),
    items: items.length,
    unresolved: {
      total: unresolved.length,
      byType,
      examples: unresolved
        .slice(0, 20)
        .map((entry) => `map ${entry.mapId} ${entry.file} ${entry.name} ${entry.reason}`),
    },
    // The old fields remain for schema compatibility; runtime observations are not read here.
    atlas: EMPTY_ATLAS,
    collisions: EMPTY_COLLISIONS,
  };
}

export function formatExportSummary(summary: ExportSummary): string[] {
  const skippedMaps = Object.entries(summary.jumpSkipped.byMap)
    .map(([id, count]) => `${id}(${count})`)
    .join("，");
  const unresolvedTypes = Object.entries(summary.unresolved.byType)
    .map(([type, count]) => `${type}=${count}`)
    .join("，");
  return [
    `地图 ${summary.maps}/${summary.mapsInCsv} 张（磁盘 ${summary.submapsOnDisk} 张子图，` +
      `${summary.unmappedSubmaps.length} 张无地图编号），宝箱 ${summary.chests} 个，` +
      `隐藏道具 ${summary.hiddenItems} 个，出口 ${summary.exits} 个，事件 ${summary.events} 个，` +
      `跳石 ${summary.jumps} 个，NPC ${summary.npcs} 个`,
    `物品 ${summary.items} 条；碰撞 ${summary.collisionLayers} 层，伤害格 ${summary.damageCells}，` +
      `隐藏通道格 ${summary.hiddenPassageCells}，移动区域 ${summary.moveAreas}`,
    `跳石另跳过 ${summary.jumpSkipped.total} 个候选` +
      (skippedMaps === "" ? "" : `，按图：${skippedMaps}`),
    `解析不了 ${summary.unresolved.total} 个物件：${unresolvedTypes}`,
  ];
}
