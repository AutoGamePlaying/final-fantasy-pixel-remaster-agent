/**
 * Build one chapter's structured fact sheet from game data. The event flag graph decides the
 * story order and which story maps are in the chapter; the walkthrough only names the chapter's
 * boundary sections and supplies optional boss/blue-magic notes. Every station target is emitted
 * as the runner/plan v2 reference object, never as a free-form cell or display name.
 * Corresponds to docs/migration-plan.md §2 principles 2–4, §4 chapter plan, and M7.
 */

import {
  bossGroupById,
  encounterGroupById,
  encountersForMap,
  npcDoorOpenersForMap,
  triggerModeOf,
  type EncounterRow,
  type EventEffect,
  type EventNode,
  type FlagGraph,
  type GameData,
  type GameMap,
  type MapDoorSwitch,
  type NpcDoorOpener,
  type PathCondition,
  type ScriptEffect,
  type ShopDetails,
  type ValueOperand,
} from "../../data/index.ts";
import type { GameProfile, MissableRule } from "../../skills/index.ts";
import type { Guide, GuideAliasTable } from "../guide/index.ts";
import { steamAreaTables } from "../guide/steam-monsters.ts";
import { chapterTitle } from "../chapters.ts";
import type { EventReference, HiddenItemReference, NpcReference } from "../../runner/index.ts";
import { selectChapterMaps } from "./select.ts";
import { simplifyPath } from "./conditions.ts";
import type {
  BossFact,
  ChapterFacts,
  ChapterFactsRange,
  ChestFact,
  ChapterMapFacts,
  ChoiceEventFact,
  ChoiceQuestionFact,
  DoorNpcOpenerFact,
  DoorSwitchFact,
  HiddenItemFact,
  MonsterFact,
  RestorePointFact,
  SavePointFact,
  ShopFact,
  ShopProductFact,
  StoryEventFact,
  StoryFlagWriteFact,
  WorldEncounterSiteFact,
} from "./types.ts";

export interface BuildChapterFactsInput {
  readonly game: string;
  readonly range: ChapterFactsRange;
  readonly data: GameData;
  readonly guide: Guide | null;
  readonly aliases: GuideAliasTable;
  readonly nodes: readonly EventNode[];
  /** Flag graph; a script-only boss group needs it to find its `EncountBoss` origin. */
  readonly graph?: FlagGraph | null;
  /** Title profile; undefined means it could not be read, so missable status stays unknown. */
  readonly profile?: GameProfile;
  /** Chinese reason the profile is unavailable, shown in the sheet's notes. */
  readonly profileMessage?: string | null;
  /** Caller-supplied story window, overriding the guide-derived one (used when the guide is absent). */
  readonly flagRange?: { readonly start: number; readonly endExclusive: number };
  /** Caller-read treasure flags. Undefined means the caller did not read progress. */
  readonly openedTreasureFlags?: ReadonlySet<number>;
  /** Story message table used to show the text immediately before each Select. */
  readonly messages?: ReadonlyMap<string, string>;
}

const STORY_FLAG = "ScenarioFlag1";
const INN_NAME = /旅店|宿屋|\binn\b/iu;

function chineseName(names: {
  zhc: string | null;
  en: string | null;
  ja: string | null;
}): string | null {
  return names.zhc ?? names.en ?? names.ja;
}

function contentName(data: GameData, contentId: number | null): string | null {
  if (contentId === null) return null;
  const item = data.items.find((row) => row.id === contentId);
  const fromItem = item === undefined ? null : chineseName(item.names);
  if (fromItem !== null) return fromItem;
  const magic = data.magic.find((row) => row.id === contentId);
  return magic?.name ?? null;
}

function mapDisplayName(map: GameMap): string {
  const room = map.title === null ? null : chineseName(map.title);
  const parts = [map.areaName, room].filter(
    (part): part is string => part !== null && part.trim() !== "",
  );
  return parts.length === 0 ? `地图 ${map.id}` : parts.join("·");
}

function openedOf(flagId: number | null, opened: ReadonlySet<number> | undefined): boolean | null {
  if (flagId === null || opened === undefined) return null;
  return opened.has(flagId);
}

function chestMissable(profile: GameProfile | undefined, areaId: number | null): boolean | null {
  if (profile === undefined) return null;
  if (areaId === null) return false;
  return profile.oneTimePlaces.some((place) => place.area === areaId);
}

function missableRule(
  profile: GameProfile | undefined,
  bookId: number | null,
  areas: ReadonlySet<number>,
): MissableRule | null {
  if (profile === undefined || bookId === null) return null;
  return (
    profile.bestiaryMissables.find(
      (rule) => rule.numbers.includes(bookId) && rule.areas.some((area) => areas.has(area)),
    ) ?? null
  );
}

function chestFacts(
  data: GameData,
  map: GameMap,
  opened: ReadonlySet<number> | undefined,
  profile: GameProfile | undefined,
): readonly ChestFact[] {
  return map.chests
    .filter((chest) => chest.flagId !== null && !chest.hidden)
    .map((chest) => {
      const flagId = chest.flagId ?? 0; // the filter above excludes null flags
      return {
        reference: { kind: "chest", mapId: map.id, flagId },
        contentName: contentName(data, chest.contentId),
        count: chest.contentNum,
        opened: openedOf(flagId, opened),
        missable: chestMissable(profile, map.areaId),
      };
    });
}

function hiddenItemFacts(
  data: GameData,
  map: GameMap,
  opened: ReadonlySet<number> | undefined,
): readonly HiddenItemFact[] {
  const unflagged = new Map<string, number>();
  for (const item of map.hiddenItems) {
    if (item.flagId !== null) continue;
    const key = `${item.cell[0]},${item.cell[1]}`;
    unflagged.set(key, (unflagged.get(key) ?? 0) + 1);
  }
  return map.hiddenItems.map((item) => {
    const base = {
      contentName: contentName(data, item.contentId),
      count: item.contentNum,
      opened: openedOf(item.flagId, opened),
      script: item.script,
    };
    if (item.flagId !== null) {
      return { reference: { kind: "hiddenItem", mapId: map.id, flagId: item.flagId }, ...base };
    }
    const key = `${item.cell[0]},${item.cell[1]}`;
    const reference: HiddenItemReference = {
      kind: "hiddenItem",
      mapId: map.id,
      cell: [item.cell[0], item.cell[1]],
      ...((unflagged.get(key) ?? 0) > 1 ? { contentId: item.contentId } : {}),
    };
    return { reference, ...base };
  });
}

function productName(data: GameData, itemId: number | null, name: string | null): string {
  return name ?? contentName(data, itemId) ?? (itemId === null ? "未知商品" : `道具 ${itemId}`);
}

function shopFacts(data: GameData, map: GameMap): readonly ShopFact[] {
  // 11-11 live: a product group's areaName/kind can name another town (mithril weapons in a
  // wrong shop), so location comes only from the map files' clerks and room titles. The old
  // facts.ts chapter sheet already switched to this source; products still come from shopId.
  const shopByMap = new Map<number, ShopDetails>();
  for (const shop of data.shops) {
    if (shop.clerks.some((clerk) => clerk.mapId === map.id)) shopByMap.set(shop.shopId, shop);
  }
  return [...shopByMap.values()].map((shop: ShopDetails) => {
    const room = map.title === null ? null : chineseName(map.title);
    const kind = room ?? shop.kind ?? "商店";
    const products: ShopProductFact[] = shop.products.map((product) => ({
      itemId: product.itemId,
      name: productName(data, product.itemId, product.name),
      price: product.price,
    }));
    return {
      reference: { kind: "shop", shopId: shop.shopId },
      kind,
      inn: INN_NAME.test(kind) || INN_NAME.test(shop.kind ?? ""),
      clerks: shop.clerks
        .filter((clerk) => clerk.mapId === map.id)
        .map((clerk) => ({
          mapId: clerk.mapId,
          cell: clerk.cell,
          name: clerk.name,
          reference:
            clerk.entityId === null
              ? null
              : {
                  kind: "npc",
                  mapId: clerk.mapId,
                  file: clerk.file,
                  entityId: clerk.entityId,
                },
        })),
      products,
    };
  });
}

function savePointFacts(map: GameMap): readonly SavePointFact[] {
  return map.savePoints.map((point) => ({
    reference: { kind: "savePoint", mapId: map.id, cell: point.cell },
    name: point.name,
  }));
}

function restorePointFacts(map: GameMap): readonly RestorePointFact[] {
  return map.restorePoints.map((point) => ({
    reference: { kind: "restorePoint", mapId: map.id, cell: point.cell },
    name: point.name,
  }));
}

const YES_NO_MESSAGE_KEYS = ["MSG_SYSTEM_099", "MSG_SYSTEM_100"] as const;

function choiceOptionText(
  choiceIndex: number | null,
  choiceCount: number | null,
  messages: ReadonlyMap<string, string> | undefined,
): string | null {
  if (choiceIndex === null || choiceCount !== 2 || messages === undefined) return null;
  const key = YES_NO_MESSAGE_KEYS[choiceIndex];
  return key === undefined ? null : (messages.get(key) ?? null);
}

function choiceOptions(
  optionCount: number,
  messages: ReadonlyMap<string, string> | undefined,
): readonly string[] {
  if (optionCount !== 2 || messages === undefined) return [];
  const labels = YES_NO_MESSAGE_KEYS.map((key) => messages.get(key));
  return labels.every((label): label is string => label !== undefined) ? labels : [];
}

function uniqueNpcOpenersByDoor(
  openers: readonly NpcDoorOpener[],
): ReadonlyMap<string, NpcDoorOpener> {
  const grouped = new Map<string, NpcDoorOpener[]>();
  for (const opener of openers) {
    const key = `${opener.door.entityId}:${opener.door.cell[0]},${opener.door.cell[1]}`;
    const list = grouped.get(key) ?? [];
    list.push(opener);
    grouped.set(key, list);
  }
  const unique = new Map<string, NpcDoorOpener>();
  for (const [key, group] of grouped) {
    const first = group[0];
    if (first === undefined) continue;
    const agrees = group.every(
      (entry) =>
        entry.npc.entityId === first.npc.entityId &&
        entry.scriptId === first.scriptId &&
        entry.choiceIndex === first.choiceIndex &&
        entry.choiceCount === first.choiceCount,
    );
    if (agrees) unique.set(key, first);
  }
  return unique;
}

function doorNpcOpenerFact(
  mapId: number,
  opener: NpcDoorOpener,
  messages: ReadonlyMap<string, string> | undefined,
): DoorNpcOpenerFact {
  return {
    npc: { kind: "npc", mapId, file: opener.npc.file, entityId: opener.npc.entityId },
    npcName: opener.npc.name,
    npcCell: [opener.npc.cell[0], opener.npc.cell[1]],
    scriptName: opener.scriptName,
    choiceIndex: opener.choiceIndex,
    choiceCount: opener.choiceCount,
    choiceText: choiceOptionText(opener.choiceIndex, opener.choiceCount, messages),
  };
}

function doorFacts(
  data: GameData,
  map: GameMap,
  messages: ReadonlyMap<string, string> | undefined,
): readonly DoorSwitchFact[] {
  const groups = new Map<string, MapDoorSwitch[]>();
  for (const link of map.doors ?? []) {
    const key = `${link.door.entityId ?? "?"}:${link.door.cell[0]},${link.door.cell[1]}`;
    const rows = groups.get(key) ?? [];
    rows.push(link);
    groups.set(key, rows);
  }
  const npcOpeners = uniqueNpcOpenersByDoor(npcDoorOpenersForMap(data, map.id));
  const facts: DoorSwitchFact[] = [];
  const emitted = new Set<string>();
  for (const [key, links] of groups) {
    const first = links[0];
    if (first === undefined) continue;
    emitted.add(key);
    const switches = new Set<string>();
    let switchFact: DoorSwitchFact["switch"] = null;
    let switchName: string | null = null;
    let switchCell: readonly [number, number] | null = null;
    for (const link of links) {
      const reference = link.switch;
      if (reference === null) continue;
      switches.add(`${reference.file}#${reference.entityId}`);
      const event = map.events.find(
        (row) =>
          row.file === reference.file &&
          row.entityId === reference.entityId &&
          row.cell !== null &&
          row.cell[0] === reference.cell[0] &&
          row.cell[1] === reference.cell[1],
      );
      if (event !== undefined) {
        switchFact = {
          kind: "event",
          mapId: map.id,
          file: event.file,
          entityId: reference.entityId,
        };
        switchName = event.name;
        switchCell = [reference.cell[0], reference.cell[1]];
      }
    }
    const unique =
      links.every((link) => link.switch !== null) && switches.size === 1 && switchFact !== null;
    if (unique) {
      facts.push({
        door: {
          entityId: first.door.entityId,
          cell: [first.door.cell[0], first.door.cell[1]],
          name: first.door.name,
        },
        switch: switchFact,
        switchName,
        switchCell,
        scripts: [...new Set(links.map((link) => link.scriptName))],
        self: links.every((link) => link.self),
      });
      continue;
    }
    const opener = npcOpeners.get(key);
    if (opener !== undefined) {
      const npcOpener = doorNpcOpenerFact(map.id, opener, messages);
      facts.push({
        door: {
          entityId: first.door.entityId,
          cell: [first.door.cell[0], first.door.cell[1]],
          name: first.door.name,
        },
        switch: npcOpener.npc,
        switchName: npcOpener.npcName,
        switchCell: npcOpener.npcCell,
        scripts: [...new Set(links.map((link) => link.scriptName))],
        self: links.every((link) => link.self),
        npcOpener,
      });
      continue;
    }
    facts.push({
      door: {
        entityId: first.door.entityId,
        cell: [first.door.cell[0], first.door.cell[1]],
        name: first.door.name,
      },
      switch: null,
      switchName: null,
      switchCell: null,
      scripts: [...new Set(links.map((link) => link.scriptName))],
      self: links.every((link) => link.self),
    });
  }
  for (const [key, opener] of npcOpeners) {
    if (emitted.has(key)) continue;
    const npcOpener = doorNpcOpenerFact(map.id, opener, messages);
    facts.push({
      door: {
        entityId: opener.door.entityId,
        cell: [opener.door.cell[0], opener.door.cell[1]],
        name: opener.door.name,
      },
      switch: npcOpener.npc,
      switchName: npcOpener.npcName,
      switchCell: npcOpener.npcCell,
      scripts: [opener.scriptName],
      self: false,
      npcOpener,
    });
  }
  return facts;
}

function mapFacts(
  data: GameData,
  map: GameMap,
  opened: ReadonlySet<number> | undefined,
  profile: GameProfile | undefined,
  messages: ReadonlyMap<string, string> | undefined,
): ChapterMapFacts {
  const room = map.title === null ? null : chineseName(map.title);
  return {
    reference: { kind: "map", mapId: map.id },
    name: mapDisplayName(map),
    areaName: map.areaName,
    roomTitle: room,
    chests: chestFacts(data, map, opened, profile),
    hiddenItems: hiddenItemFacts(data, map, opened),
    shops: shopFacts(data, map),
    savePoints: savePointFacts(map),
    restorePoints: restorePointFacts(map),
    doors: doorFacts(data, map, messages),
  };
}

/**
 * Only the map's own `monster_set_id` rows. "area" rows are world-map grid cells whose `areaId`
 * is `encount_area.csv`'s id, not `map.csv`'s area id; joining them by map area put the sea table
 * on Tule village and the meteor cave (11-23 task 62). World-map encounters stay out until the
 * cell-to-area mapping is implemented, so the sheet says the world map's area is unknown.
 */
function encounterRowsFor(data: GameData, map: GameMap): readonly EncounterRow[] {
  return encountersForMap(data, map.id).values;
}

/**
 * Task 69: for each monster the chapter already lists, find world-map areas that can roll it.
 * A representative cell is chosen per (grid number, foot) once, so the sheet never prints a
 * cell whose terrain selects a different `footNN` column. One area is listed once even when
 * several of its feet (or several parties) contain the same monster.
 */
function worldEncounterSites(
  data: GameData,
): ReadonlyMap<number, readonly WorldEncounterSiteFact[]> {
  const found = new Map<number, WorldEncounterSiteFact[]>();
  const world = data.worldEncounters;
  if (world === undefined || world.areas.size === 0) return found;
  const cells = new Map<
    string,
    { readonly mapId: number; readonly cell: readonly [number, number] }
  >();
  for (const mapping of world.maps.values()) {
    const grid = world.grids.get(mapping.gridId);
    if (grid === undefined) continue;
    for (let y = 0; y < mapping.height; y += 1) {
      for (let x = 0; x < mapping.width; x += 1) {
        const index = y * mapping.width + x;
        const gridNumber = grid.cells[index] ?? 0;
        const foot = mapping.feet[index] ?? 0;
        if (gridNumber <= 0 || foot <= 0) continue;
        const key = `${gridNumber}:${foot}`;
        if (!cells.has(key)) cells.set(key, { mapId: mapping.mapId, cell: [x, y] });
      }
    }
  }
  for (const area of world.areas.values()) {
    for (const foot of area.feet) {
      const representative = cells.get(`${area.gridNumber}:${foot.foot}`);
      if (representative === undefined) continue;
      for (const group of foot.groups) {
        for (const monsterId of group.monsterIds) {
          const list = found.get(monsterId) ?? [];
          if (list.some((site) => site.areaId === area.id)) continue;
          list.push({
            mapId: representative.mapId,
            areaId: area.id,
            gridNumber: area.gridNumber,
            foot: foot.foot,
            cell: representative.cell,
          });
          found.set(monsterId, list);
        }
      }
    }
  }
  for (const list of found.values()) list.sort((left, right) => left.areaId - right.areaId);
  return found;
}

function guideBlueMagic(guide: Guide | null): ReadonlyMap<number, readonly string[]> {
  const found = new Map<number, Set<string>>();
  for (const table of steamAreaTables(guide)) {
    for (const monster of table.monsters) {
      if (monster.blueMagic.length === 0) continue;
      const names = found.get(monster.book) ?? new Set<string>();
      for (const name of monster.blueMagic) names.add(name);
      found.set(monster.book, names);
    }
  }
  return new Map([...found].map(([book, names]) => [book, [...names]]));
}

function monsterFacts(
  data: GameData,
  guide: Guide | null,
  maps: readonly GameMap[],
  profile: GameProfile | undefined,
): readonly MonsterFact[] {
  const blueByGuide = guideBlueMagic(guide);
  const worldSites = worldEncounterSites(data);
  const byMonster = new Map<
    number,
    {
      readonly maps: Set<number>;
      readonly groups: Set<number>;
      readonly areas: Set<number>;
    }
  >();
  for (const map of maps) {
    for (const row of encounterRowsFor(data, map)) {
      for (const monsterId of row.monsterIds) {
        const entry = byMonster.get(monsterId) ?? {
          maps: new Set<number>(),
          groups: new Set<number>(),
          areas: new Set<number>(),
        };
        entry.maps.add(map.id);
        entry.groups.add(row.groupId);
        if (map.areaId !== null) entry.areas.add(map.areaId);
        byMonster.set(monsterId, entry);
      }
    }
  }
  return [...byMonster.entries()]
    .map(([monsterId, entry]): MonsterFact => {
      const monster = data.monsters.find((row) => row.id === monsterId);
      const bookId = monster?.bookId ?? null;
      const dataBlue =
        monster?.moves === null || monster?.moves === undefined
          ? null
          : monster.moves
              .filter((move) => move.blueMagic === true)
              .flatMap((move) => (move.name === null ? [] : [move.name]));
      const guideBlue = bookId === null ? [] : (blueByGuide.get(bookId) ?? []);
      let blueMagic: MonsterFact["blueMagic"] = null;
      if (dataBlue !== null) {
        blueMagic = { names: [...new Set(dataBlue)], source: "data" };
      } else if (guideBlue.length > 0) {
        blueMagic = { names: [...guideBlue], source: "guide" };
      }
      const missable =
        profile === undefined ? null : missableRule(profile, bookId, entry.areas) !== null;
      return {
        monsterId,
        bookId,
        name: monster?.name ?? `怪物 ${monsterId}`,
        maps: [...entry.maps].sort((left, right) => left - right),
        groupIds: [...entry.groups].sort((left, right) => left - right),
        blueMagic,
        missable,
        boss: monster?.boss ?? null,
        worldEncounters: worldSites.get(monsterId) ?? [],
      };
    })
    .sort(
      (left, right) =>
        (left.bookId ?? Number.MAX_SAFE_INTEGER) - (right.bookId ?? Number.MAX_SAFE_INTEGER) ||
        left.name.localeCompare(right.name),
    );
}

function referenceForNode(data: GameData, node: EventNode): EventReference | NpcReference | null {
  if (node.entityId === null) return null;
  if (node.objectKind === "event") {
    if (node.layer === null) return null;
    return {
      kind: "event",
      mapId: node.mapId,
      file: `${node.layer}.json`,
      entityId: node.entityId,
    };
  }
  if (node.objectKind === "npc") {
    const npc = data.maps
      .find((map) => map.id === node.mapId)
      ?.npcs.find((row) => row.entityId === node.entityId);
    if (npc === undefined) return null;
    return { kind: "npc", mapId: node.mapId, file: npc.file, entityId: node.entityId };
  }
  return null;
}

function precedingMessageKey(
  effects: readonly EventEffect[],
  choiceIndex: number,
  scriptName: string,
): string | null {
  const before = effects.slice(0, choiceIndex).reverse();
  const sameScript = before.find(
    (candidate) => candidate.effect.kind === "message" && candidate.scriptName === scriptName,
  )?.effect;
  if (sameScript?.kind === "message") return sameScript.key;
  const anyScript = before.find((candidate) => candidate.effect.kind === "message")?.effect;
  return anyScript?.kind === "message" ? anyScript.key : null;
}

function selectionIndexOf(operand: ValueOperand): number {
  return operand.kind === "state" && operand.stateKind === "selection" ? operand.index : -1;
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
    case "atom":
      if (path.condition.kind !== "comparison") return -1;
      return Math.max(
        selectionIndexOf(path.condition.left),
        selectionIndexOf(path.condition.right),
      );
  }
}

function questionRoundOf(path: PathCondition): number {
  return maxSelectionIndex(path) + 1;
}

/**
 * Step/confirm events with one or more `Select` instructions (same script, intra-script `Call`,
 * or inlined continuations). Questions are grouped under each event ordered by round, then
 * script name and instruction index; pass `mapIds: null` to scan every map in the graph.
 */
export function choiceEventFacts(
  data: GameData,
  nodes: readonly EventNode[],
  mapIds: ReadonlySet<number> | null,
  messages: ReadonlyMap<string, string> | undefined,
): readonly ChoiceEventFact[] {
  const found: ChoiceEventFact[] = [];
  for (const node of nodes) {
    if (mapIds !== null && !mapIds.has(node.mapId)) continue;
    const map = data.maps.find((candidate) => candidate.id === node.mapId);
    const object = map?.events.find(
      (candidate) =>
        candidate.entityId === node.entityId &&
        candidate.layer === node.layer &&
        candidate.cell?.[0] === node.cell?.[0] &&
        candidate.cell?.[1] === node.cell?.[1],
    );
    const trigger =
      node.objectKind === "npc"
        ? "confirm"
        : object === undefined
          ? "unknown"
          : triggerModeOf(object);
    if (trigger !== "step" && trigger !== "confirm") continue;
    const collected: {
      readonly scriptName: string;
      readonly instructionIndex: number;
      readonly question: ChoiceQuestionFact;
    }[] = [];
    for (const [index, entry] of node.effects.entries()) {
      if (entry.effect.kind !== "choice") continue;
      const questionKey = precedingMessageKey(node.effects, index, entry.scriptName);
      const optionCount =
        entry.effect.mode === undefined || entry.effect.mode === 0 ? 2 : entry.effect.mode;
      collected.push({
        scriptName: entry.scriptName,
        instructionIndex: entry.instructionIndex,
        question: {
          round: questionRoundOf(entry.path),
          questionKey,
          question: questionKey === null ? null : (messages?.get(questionKey) ?? null),
          optionCount,
          options: choiceOptions(optionCount, messages),
        },
      });
    }
    if (collected.length === 0) continue;
    collected.sort(
      (left, right) =>
        left.question.round - right.question.round ||
        left.scriptName.localeCompare(right.scriptName) ||
        left.instructionIndex - right.instructionIndex,
    );
    const questions = collected.map((entry) => entry.question);
    const reference =
      node.objectKind !== "npc" && object !== undefined && node.entityId !== null
        ? { kind: "event" as const, mapId: node.mapId, file: object.file, entityId: node.entityId }
        : referenceForNode(data, node);
    found.push({
      reference,
      mapId: node.mapId,
      scriptName: node.scriptName,
      eventName: node.objectName,
      trigger,
      questions,
    });
  }
  return found;
}

function dedupeWrites(
  writes: readonly { readonly flag: string; readonly index: number; readonly value: boolean }[],
): readonly StoryFlagWriteFact[] {
  const seen = new Set<string>();
  return writes.flatMap((write) => {
    const key = `${write.flag}[${write.index}]=${write.value ? 1 : 0}`;
    if (seen.has(key)) return [];
    seen.add(key);
    return [{ flag: write.flag, index: write.index, value: write.value }];
  });
}

function operandText(operand: ValueOperand): string {
  if (operand.kind === "immediate") return String(operand.value);
  if (operand.kind === "state") return `${operand.name}[${operand.index}]`;
  return operand.name;
}

const ITEM_OPERATION: Readonly<Record<string, string>> = {
  get: "获得",
  treasure: "宝箱",
  use: "使用",
  remove: "失去",
};

function effectText(data: GameData, effect: ScriptEffect): string | null {
  switch (effect.kind) {
    case "flag-write":
      return `写旗标 ${operandText(effect.flag)}=${effect.value ? 1 : 0}`;
    case "battle":
      return `${effect.boss ? "首领战" : "战斗"} 组${effect.group ?? "?"}`;
    case "item":
      return `${ITEM_OPERATION[effect.operation] ?? effect.operation} ${contentName(data, effect.itemId ?? null) ?? `道具 ${effect.itemId ?? "?"}`}${effect.quantity === undefined ? "" : ` x${effect.quantity}`}`;
    case "map-change":
      return `换图到 ${effect.mapId ?? "?"}`;
    case "sys-call":
      if (effect.meaning.kind === "job-unlock") return "开放职业";
      if (effect.meaning.kind === "vehicle" && effect.meaning.operation === "mount") {
        return "骑乘交通工具";
      }
      return null;
    case "state-change":
      if (effect.operation === "SetVehicle") return "设置交通工具";
      if (effect.operation === "OnTheVehicle") return "骑乘交通工具";
      if (effect.operation === "LoseVehicle") return "停用交通工具";
      return null;
    case "choice":
      return "剧情选项";
    case "timer":
      return effect.script === undefined ? null : `计时器接续 ${effect.script}`;
    case "script-change":
      return effect.script === undefined ? null : `改脚本 ${effect.script}`;
    default:
      return null;
  }
}

function storyTrigger(data: GameData, node: EventNode) {
  if (node.objectKind === "npc") return "confirm" as const;
  const object = data.maps
    .find((map) => map.id === node.mapId)
    ?.events.find(
      (candidate) =>
        candidate.entityId === node.entityId &&
        candidate.layer === node.layer &&
        candidate.cell?.[0] === node.cell?.[0] &&
        candidate.cell?.[1] === node.cell?.[1],
    );
  return object === undefined ? ("unknown" as const) : triggerModeOf(object);
}

function storyFacts(
  data: GameData,
  nodes: readonly EventNode[],
  flagRange: { readonly start: number; readonly endExclusive: number },
): readonly StoryEventFact[] {
  const selected: (StoryEventFact & { readonly order: number; readonly key: string })[] = [];
  const seen = new Set<string>();
  for (const node of nodes) {
    const storyWrites = node.writes.filter(
      (write) =>
        write.flag === STORY_FLAG &&
        write.value &&
        write.index >= flagRange.start &&
        write.index < flagRange.endExclusive,
    );
    if (storyWrites.length === 0) continue;
    const flags = dedupeWrites(storyWrites);
    const key = `${node.mapId}|${node.objectName}|${flags.map((write) => write.index).join(",")}`;
    if (seen.has(key)) continue;
    seen.add(key);
    const effects = [
      ...new Set(
        node.effects
          .map((entry) => effectText(data, entry.effect))
          .filter((text): text is string => text !== null),
      ),
    ];
    const prerequisites = [
      simplifyPath(node.availability),
      ...node.effects
        .filter((entry) => entry.effect.kind === "flag-write")
        .map((entry) => simplifyPath(entry.path)),
    ];
    selected.push({
      key,
      reference: referenceForNode(data, node),
      mapId: node.mapId,
      eventName: node.objectName,
      objectKind: node.objectKind,
      trigger: storyTrigger(data, node),
      flags,
      allWrites: dedupeWrites(node.writes),
      prerequisites,
      effects,
      order: Math.min(...storyWrites.map((write) => write.index)),
    });
  }
  return selected
    .sort(
      (left, right) =>
        left.order - right.order ||
        left.mapId - right.mapId ||
        left.eventName.localeCompare(right.eventName),
    )
    .map((fact) => ({
      reference: fact.reference,
      mapId: fact.mapId,
      eventName: fact.eventName,
      objectKind: fact.objectKind,
      trigger: fact.trigger,
      flags: fact.flags,
      allWrites: fact.allWrites,
      prerequisites: fact.prerequisites,
      effects: fact.effects,
    }));
}

function nearbySavePoints(
  mapFacts: readonly ChapterMapFacts[],
  bossMapId: number,
): readonly SavePointFact[] {
  const index = mapFacts.findIndex((map) => map.reference.mapId === bossMapId);
  if (index < 0) return [];
  const own = mapFacts[index]?.savePoints ?? [];
  if (own.length > 0) return own;
  for (let before = index - 1; before >= 0; before -= 1) {
    const points = mapFacts[before]?.savePoints ?? [];
    if (points.length > 0) return points;
  }
  return [];
}

/**
 * 11-11 live: a boss row could lack its guide number, and the bestiary was not a reliable
 * "defeated" marker. This sheet does not mark bosses defeated at all: save progress is not an
 * input, while the story-flag order tells the model which fight comes next. The old
 * markDefeatedBosses/`bossStoryFlagDefeated` code is therefore not migrated.
 */
function bossFacts(
  data: GameData,
  guide: Guide | null,
  nodes: readonly EventNode[],
  mapIds: ReadonlySet<number>,
  maps: readonly ChapterMapFacts[],
  flagRange: { readonly start: number; readonly endExclusive: number } | null,
  graph: FlagGraph | null | undefined,
): readonly BossFact[] {
  const found: BossFact[] = [];
  const seen = new Set<string>();
  for (const node of nodes) {
    if (!mapIds.has(node.mapId)) continue;
    if (
      flagRange === null ||
      !node.writes.some(
        (write) =>
          write.flag === STORY_FLAG &&
          write.value &&
          write.index >= flagRange.start &&
          write.index < flagRange.endExclusive,
      )
    ) {
      continue;
    }
    for (const entry of node.effects) {
      if (entry.effect.kind !== "battle" || !entry.effect.boss) continue;
      const groupId = entry.effect.group;
      if (groupId === undefined) continue;
      const key = `${node.id}|${groupId}`;
      if (seen.has(key)) continue;
      seen.add(key);
      const group = groupFacts(data, groupId, graph);
      const guideNote = bossGuideNote(data, guide, group.monsterIds);
      found.push({
        reference: { kind: "boss", groupId },
        mapId: node.mapId,
        event: referenceForNode(data, node),
        eventName: node.objectName,
        monsterIds: group.monsterIds,
        monsterNames: group.monsterNames,
        availability: simplifyPath(node.availability),
        trigger: simplifyPath(entry.path),
        nearbySavePoints: nearbySavePoints(maps, node.mapId),
        guideNote: guideNote?.text ?? null,
        guideSource: guideNote?.source ?? null,
      });
    }
  }
  return found.sort(
    (left, right) => left.mapId - right.mapId || left.reference.groupId - right.reference.groupId,
  );
}

/**
 * The group's real monster ids and names. `bossGroupById` includes groups that exist only in an
 * `EncountBoss` script; without a graph the terrain/event lists are still read by
 * `encounterGroupById`. A missing or inconsistent group leaves both lists empty (unknown).
 */
function groupFacts(
  data: GameData,
  groupId: number,
  graph: FlagGraph | null | undefined,
): { readonly monsterIds: readonly number[]; readonly monsterNames: readonly string[] } {
  const result =
    graph === null || graph === undefined
      ? encounterGroupById(data, groupId)
      : bossGroupById(data, groupId, graph);
  const group = result.value;
  if (group === undefined) return { monsterIds: [], monsterNames: [] };
  const names = group.monsterIds.map(
    (id, index) =>
      group.monsterNames?.[index] ??
      data.monsters.find((row) => row.id === id)?.name ??
      `怪物 ${id}`,
  );
  return { monsterIds: group.monsterIds, monsterNames: names };
}

function bossGuideNote(
  data: GameData,
  guide: Guide | null,
  monsterIds: readonly number[],
): { readonly text: string; readonly source: string } | null {
  if (guide === null) return null;
  for (const monsterId of monsterIds) {
    const bookId = data.monsters.find((row) => row.id === monsterId)?.bookId ?? null;
    if (bookId === null) continue;
    const note = guide.monsterNote(bookId, 300);
    if (note !== "") {
      return { text: note, source: guide.sources.walkthrough ?? "攻略" };
    }
  }
  return null;
}

/**
 * Build the sheet. Missing guide or missing flags degrade to fewer facts with a Chinese note;
 * they never make the builder throw or invent a map/flag.
 */
export function buildChapterFacts(input: BuildChapterFactsInput): ChapterFacts {
  const { data, guide, aliases, nodes, range, openedTreasureFlags, graph, profile } = input;
  const selection = selectChapterMaps({
    data,
    guide,
    aliases,
    nodes,
    chapter: range.chapter,
    ...(input.flagRange === undefined ? {} : { flagRange: input.flagRange }),
  });
  const mapsById = new Map(data.maps.map((map) => [map.id, map]));
  const maps = selection.mapIds.flatMap((mapId) => {
    const map = mapsById.get(mapId);
    return map === undefined
      ? []
      : [mapFacts(data, map, openedTreasureFlags, profile, input.messages)];
  });
  const selectedMaps = maps
    .map((fact) => mapsById.get(fact.reference.mapId))
    .filter((map): map is GameMap => map !== undefined);
  const story = selection.flagRange === null ? [] : storyFacts(data, nodes, selection.flagRange);
  const choices = choiceEventFacts(data, nodes, new Set(selection.mapIds), input.messages);
  const completionCandidates = story.filter((event) => event.reference?.kind === "event");
  const bosses = bossFacts(
    data,
    guide,
    nodes,
    new Set(selection.mapIds),
    maps,
    selection.flagRange,
    graph,
  );
  const monsters = monsterFacts(data, guide, selectedMaps, profile);
  const notes = [...selection.notes];
  // 11-23 task 69: world-map cells now resolve through encount_grid + footNN, so the sheet
  // lists real areas on each monster instead of saying the world-map area is unknown.
  if (
    selectedMaps.some((map) => map.areaType === "0") &&
    (data.worldEncounters === undefined || data.worldEncounters.areas.size === 0)
  ) {
    notes.push("没有世界地图遇敌格数据，事实单不列世界地图遇敌。");
  }
  if (
    profile === undefined &&
    (input.profileMessage === null || input.profileMessage === undefined)
  ) {
    notes.push("没有读到作品档案，会不会错过写未知；一次性宝箱地点也不判断。");
  }
  if (input.profileMessage !== null && input.profileMessage !== undefined) {
    notes.push(input.profileMessage);
  }
  if (guide === null) notes.push("攻略缓存缺失，首领打法提示和攻略青魔法不会出现。");
  if (monsters.some((monster) => monster.blueMagic === null)) {
    notes.push("部分怪物没有招式数据，青魔法写未知；攻略表里的 BM 名字不能当 contentId 用。");
  }
  if (maps.length === 0) notes.push("本章没有可选地图，事实单仍按结构输出。");
  return {
    game: input.game,
    chapter: range.chapter,
    from: range.from,
    to: range.to,
    title: chapterTitle(range, guide),
    guideAvailable: guide !== null,
    flagRange: selection.flagRange,
    maps,
    story,
    choices,
    completionCandidates,
    bosses,
    monsters,
    notes,
  };
}
