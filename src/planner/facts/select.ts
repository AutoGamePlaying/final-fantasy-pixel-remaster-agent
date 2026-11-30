/**
 * Decide which maps one chapter covers. The chapter table is defined by walkthrough sections,
 * so the guide supplies only the chapter's boundary sections and the area names they mention;
 * the event flag graph supplies every map where a story flag in the chapter's window is written.
 * Game data remains the source of truth: area ids, map ids and flag writes all come from it.
 * This is the "flag graph first, guide supplements" choice explained in the module tests.
 */

import { chapterByNumber, chapterSections } from "../chapters.ts";
import type { Guide, GuideAliasTable } from "../guide/index.ts";
import { isPlace } from "../guide/steam.ts";
import type { EventNode, GameData, GameMap } from "../../data/index.ts";

export interface ChapterMapSelection {
  readonly mapIds: readonly number[];
  readonly flagRange: { readonly start: number; readonly endExclusive: number } | null;
  readonly seedAreaIds: readonly number[];
  readonly notes: readonly string[];
}

/** Story progress uses this flag bank in FF5; other banks carry counters and side flags. */
const STORY_FLAG = "ScenarioFlag1";
/** A jump larger than this between story flags is an optional/side branch, not chapter progress. */
const STORY_GAP = 10;

function normalize(value: string): string {
  return value.toLowerCase().replace(/[\s'’`\-_:：·・.,，!?！？()（）[\]【】]+/gu, "");
}

function addAll(target: Set<number>, values: Iterable<number>): void {
  for (const value of values) target.add(value);
}

interface AreaMatcher {
  readonly aliasAreas: ReadonlyMap<string, ReadonlySet<number>>;
  readonly areaNames: ReadonlyMap<string, ReadonlySet<number>>;
}

function areaMatcher(data: GameData, aliases: GuideAliasTable): AreaMatcher {
  const areaNames = new Map<string, Set<number>>();
  for (const map of data.maps) {
    if (map.areaId === null || map.areaName === null) continue;
    const key = normalize(map.areaName);
    if (key === "") continue;
    const found = areaNames.get(key) ?? new Set<number>();
    found.add(map.areaId);
    areaNames.set(key, found);
  }
  const areasForValue = (value: string): Set<number> => {
    const key = normalize(value);
    const out = new Set<number>();
    if (key === "") return out;
    const exact = areaNames.get(key);
    if (exact !== undefined) addAll(out, exact);
    if (key.length >= 3) {
      for (const [name, areas] of areaNames) {
        if (name.startsWith(key)) addAll(out, areas);
      }
    }
    return out;
  };
  const aliasAreas = new Map<string, Set<number>>();
  for (const [title, values] of Object.entries(aliases)) {
    const out = new Set<number>();
    for (const value of values) addAll(out, areasForValue(value));
    aliasAreas.set(normalize(title), out);
  }
  return { aliasAreas, areaNames };
}

function placeAreas(place: string, matcher: AreaMatcher): Set<number> {
  const segments = [place, ...place.split(/\s+(?:and|&)\s+|\s+-\s+/u)];
  for (const segment of segments) {
    const alias = matcher.aliasAreas.get(normalize(segment));
    if (alias !== undefined && alias.size > 0) return new Set(alias);
    const area = matcher.areaNames.get(normalize(segment));
    if (area !== undefined && area.size > 0) return new Set(area);
  }
  return new Set();
}

/** Area ids named by one walkthrough section's title and its place headings. */
export function sectionAreaIds(
  data: GameData,
  guide: Guide | null,
  aliases: GuideAliasTable,
  sectionIndex: number,
): readonly number[] {
  const section = guide?.walkthrough[sectionIndex];
  if (section === undefined) return [];
  const matcher = areaMatcher(data, aliases);
  const skip = new Set(guide?.bestiary.values() ?? []);
  const places = new Set<string>([section.title]);
  for (const line of section.text.split("\n")) {
    if (isPlace(line, skip)) places.add(line);
  }
  const areas = new Set<number>();
  for (const place of places) addAll(areas, placeAreas(place, matcher));
  return [...areas].sort((left, right) => left - right);
}

function mapsInAreas(data: GameData, areaIds: ReadonlySet<number>): readonly GameMap[] {
  return data.maps.filter((map) => map.areaId !== null && areaIds.has(map.areaId));
}

function storyIndices(nodes: readonly EventNode[], mapIds: ReadonlySet<number>): readonly number[] {
  const found = new Set<number>();
  for (const node of nodes) {
    if (!mapIds.has(node.mapId)) continue;
    for (const write of node.writes) {
      if (write.flag === STORY_FLAG && write.value) found.add(write.index);
    }
  }
  return [...found].sort((left, right) => left - right);
}

function clusterMax(indices: readonly number[], start: number): number | null {
  let previous: number | null = null;
  for (const index of indices) {
    if (index < start) continue;
    if (previous === null) {
      previous = index;
      continue;
    }
    if (index - previous > STORY_GAP) break;
    previous = index;
  }
  return previous;
}

/**
 * The chapter's story-flag window. The first flag is the previous chapter's exclusive end; the
 * end is the smallest story flag of the next chapter's first section that comes after this
 * chapter's last-section cluster. The guide's section range decides those two sections, but the
 * flags themselves are read from the event graph. Null when the guide is missing or too short.
 */
export function chapterFlagRange(
  chapter: number,
  data: GameData,
  guide: Guide | null,
  aliases: GuideAliasTable,
  nodes: readonly EventNode[],
): { readonly start: number; readonly endExclusive: number } | null {
  const range = chapterByNumber(chapter);
  if (range === null || guide === null) return null;
  for (const index of chapterSections(range)) {
    if (guide.walkthrough[index] === undefined) return null;
  }
  const start =
    chapter === 1
      ? 1
      : (chapterFlagRange(chapter - 1, data, guide, aliases, nodes)?.endExclusive ?? 1);
  const lastAreas = new Set(sectionAreaIds(data, guide, aliases, range.to));
  if (lastAreas.size === 0) return { start, endExclusive: start + 1 };
  const lastMaps = new Set(mapsInAreas(data, lastAreas).map((map) => map.id));
  const lastMax = clusterMax(storyIndices(nodes, lastMaps), start) ?? start;
  const next = chapterByNumber(chapter + 1);
  if (next === null) return { start, endExclusive: lastMax + 1 };
  const nextAreas = new Set(sectionAreaIds(data, guide, aliases, next.from));
  const nextMaps = new Set(mapsInAreas(data, nextAreas).map((map) => map.id));
  const nextIndex = storyIndices(nodes, nextMaps).find((index) => index > lastMax);
  return { start, endExclusive: nextIndex ?? lastMax + 1 };
}

function hasFacts(data: GameData, map: GameMap): boolean {
  if (map.chests.length > 0 || map.hiddenItems.length > 0) return true;
  if (map.events.length > 0 || map.npcs.length > 0) return true;
  if (map.savePoints.length > 0 || map.restorePoints.length > 0) return true;
  return data.shops.some((shop) => shop.clerks.some((clerk) => clerk.mapId === map.id));
}

function isWorldMap(map: GameMap | undefined): boolean {
  return map?.areaType === "0";
}

/**
 * The chapter's maps: fact-bearing maps of the guide-named areas, every map that writes a
 * story flag in the chapter window, the previous chapter's final-flag map where this chapter
 * starts, and the world maps those maps lead to. Empty transition rooms stay out, so the model
 * does not plan around maps with nothing to do.
 */
export function selectChapterMaps(input: {
  readonly data: GameData;
  readonly guide: Guide | null;
  readonly aliases: GuideAliasTable;
  readonly nodes: readonly EventNode[];
  readonly chapter: number;
  /** Caller-supplied story window; lets a guide-less call still list flag-graph maps. */
  readonly flagRange?: { readonly start: number; readonly endExclusive: number };
}): ChapterMapSelection {
  const { data, guide, aliases, nodes, chapter } = input;
  const notes: string[] = [];
  const range = chapterByNumber(chapter);
  if (range === null) throw new Error(`没有第 ${chapter} 章，只有 1–23 章`);
  const flagRange = input.flagRange ?? chapterFlagRange(chapter, data, guide, aliases, nodes);
  const seedAreas = new Set<number>();
  for (const index of chapterSections(range)) {
    addAll(seedAreas, sectionAreaIds(data, guide, aliases, index));
  }
  if (guide === null) {
    notes.push("攻略缓存缺失，取不到章节边界和地名；只按旗标图能确定的地图生成事实单。");
  } else if (seedAreas.size === 0) {
    notes.push("攻略里的地名没有对上游戏数据的地图区域名，地图集合可能为空。");
  }
  if (flagRange === null) {
    notes.push("攻略缺少本章的节，推不出剧情旗标范围，旗标图里的故事地图没有列出。");
  }
  const mapIds = new Set<number>();
  for (const map of mapsInAreas(data, seedAreas)) {
    if (hasFacts(data, map)) mapIds.add(map.id);
  }
  if (flagRange !== null) {
    for (const node of nodes) {
      const inRange = node.writes.some(
        (write) =>
          write.flag === STORY_FLAG &&
          write.value &&
          write.index >= flagRange.start &&
          write.index < flagRange.endExclusive,
      );
      const chapterStart =
        chapter > 1 &&
        node.writes.some(
          (write) =>
            write.flag === STORY_FLAG && write.value && write.index === flagRange.start - 1,
        );
      if (inRange || chapterStart) mapIds.add(node.mapId);
    }
  }
  const mapsById = new Map(data.maps.map((map) => [map.id, map]));
  // A town's world exits list every later world map too; the chapter's maps agree on one world
  // map by majority, so add only that one instead of all three overworld variants.
  const worldCounts = new Map<number, number>();
  for (const mapId of mapIds) {
    const map = mapsById.get(mapId);
    if (map === undefined) continue;
    for (const exit of map.worldExits) {
      if (!isWorldMap(mapsById.get(exit.to))) continue;
      worldCounts.set(exit.to, (worldCounts.get(exit.to) ?? 0) + 1);
    }
  }
  const bestWorld = [...worldCounts.entries()].sort(
    ([leftId, leftCount], [rightId, rightCount]) => rightCount - leftCount || leftId - rightId,
  )[0]?.[0];
  if (bestWorld !== undefined) {
    const map = mapsById.get(bestWorld);
    if (map !== undefined && hasFacts(data, map)) mapIds.add(bestWorld);
  }
  // Follow exits inside the same area so a pass-through room with a save/restore point or a
  // chest (the cave between the world map and the pirate hideout) is not lost. Do not walk
  // through world maps or into another area: that would pull in the rest of the game.
  let changed = true;
  while (changed) {
    changed = false;
    for (const mapId of [...mapIds]) {
      const map = mapsById.get(mapId);
      if (map === undefined || map.areaType === "0") continue;
      for (const exit of map.exits) {
        if (mapIds.has(exit.toMap)) continue;
        const target = mapsById.get(exit.toMap);
        if (target === undefined || target.areaType === "0" || target.areaId !== map.areaId)
          continue;
        if (!hasFacts(data, target)) continue;
        mapIds.add(target.id);
        changed = true;
      }
    }
  }
  return {
    mapIds: [...mapIds].sort((left, right) => left - right),
    flagRange,
    seedAreaIds: [...seedAreas].sort((left, right) => left - right),
    notes,
  };
}
