/**
 * Convert a v1 chapter plan (walkthrough sites written as `map:x,y`) into chapter plan v2, whose
 * station targets are game-data references (docs/migration-plan.md §2 principle 4 and §4 chapter plan).
 * Only a uniquely resolved object becomes a station; a missing object, an ambiguous cell or a wall
 * is reported in Chinese with the original site and the candidates instead of guessing.
 * Rules tables are checked with `skills/battle/rules`; growth, skipped entries and fallback
 * settings are carried over with their free-form maps and names turned into references.
 */

import { isRecord, num, records, text } from "../../shared/index.ts";
import {
  OPEN,
  buildMapRegion,
  itemsNamed,
  mapById,
  monstersByBookId,
  objectsAt,
  type GameData,
  type GameMap,
  type MapChest,
  type MapEvent,
  type MapHiddenItem,
  type MapNpc,
  type CellTuple as PlanCell,
  type Marker,
  type ShopClerk,
} from "../../data/index.ts";
import { fromLegacy, parseStrategy } from "../../skills/index.ts";
import { isStationTarget } from "./validate.ts";
import type {
  BossReference,
  ChapterFallback,
  ChapterGrowthTarget,
  ChapterPlan,
  ChapterSkipped,
  ChestReference,
  EventReference,
  GrindUntil,
  HiddenItemReference,
  MapReference,
  NpcReference,
  PlanBattle,
  PlanBoss,
  PlanDroppedStation,
  PlanPrep,
  PlanPrepPurchase,
  PlanPurchase,
  PlanStation,
  PlanStationAction,
  PlanTurnBack,
  SavePointReference,
  SegmentPlan,
  ShopReference,
  StationTarget,
} from "./types.ts";

export const CONVERSION_ISSUE_KINDS = [
  "invalid",
  "unknown-action",
  "map-missing",
  "wall",
  "not-found",
  "ambiguous",
  "unsupported",
  "rules",
  "boss",
  "skipped",
] as const;

export type ConversionIssueKind = (typeof CONVERSION_ISSUE_KINDS)[number];

export const CONVERSION_ISSUE_LABELS: Readonly<Record<ConversionIssueKind, string>> = {
  invalid: "旧站格式读不懂",
  "unknown-action": "不认识的动作",
  "map-missing": "地图不存在",
  wall: "格子是墙",
  "not-found": "找不到对象",
  ambiguous: "候选不唯一",
  unsupported: "v2 无法表示",
  rules: "规则表解析失败",
  boss: "首领表对不上",
  skipped: "跳过项对不上",
};

export interface ConversionIssue {
  readonly kind: ConversionIssueKind;
  /** Zero-based segment index, or null for a chapter-level issue. */
  readonly segment: number | null;
  /** Zero-based station index in the v1 plan, or null for segment/chapter-level issues. */
  readonly station: number | null;
  readonly section: string | null;
  readonly action: string | null;
  readonly to: string | null;
  /** Chinese: what the old plan wrote, why it cannot convert, and what was looked for. */
  readonly reason: string;
  readonly candidates: readonly string[];
}

export interface SegmentConversionStats {
  readonly index: number;
  readonly section: string;
  readonly stations: number;
  readonly converted: number;
  readonly issues: number;
}

export interface ConversionStats {
  readonly segments: readonly SegmentConversionStats[];
  /** Station entries read from the v1 plan. */
  readonly stations: number;
  /** Stations written to the v2 plan (all resolved uniquely). */
  readonly converted: number;
  readonly issues: Readonly<Record<ConversionIssueKind, number>>;
}

export interface PlanConversion {
  readonly plan: ChapterPlan;
  readonly issues: readonly ConversionIssue[];
  readonly stats: ConversionStats;
}

interface V1Target {
  readonly mapId: number;
  readonly cell: PlanCell | null;
}

interface IssueContext {
  readonly segment: number | null;
  readonly station: number | null;
  readonly section: string | null;
  readonly action: string | null;
  readonly to: string | null;
}

type PushIssue = (
  kind: ConversionIssueKind,
  context: IssueContext,
  reason: string,
  candidates?: readonly string[],
) => void;

const V2_ACTION = {
  move: "move",
  open: "open",
  save: "save",
  heal: "heal",
  talk: "talk",
  switch: "talk",
  story: "story",
  choose: "choose",
  grind: "grind",
  boss: "boss",
  buy: "buy",
} as const satisfies Readonly<Record<string, PlanStationAction>>;

type V1Action = keyof typeof V2_ACTION;

const V1_ACTIONS: ReadonlySet<string> = new Set(Object.keys(V2_ACTION));
const CELL_ACTIONS: ReadonlySet<V1Action> = new Set(["open", "talk", "switch", "boss"]);
const MECHANISM_NAME = /扉|開錠|鍵|スイッチ|仕掛け|仕掛|ドクロ|隠し|開門/iu;
const BATTLE_NAME = /戦闘|バトル|战斗|首领/iu;
const MAX_CANDIDATES = 12;

function isV1Action(value: string): value is V1Action {
  return V1_ACTIONS.has(value);
}

function isPositiveInteger(value: number | undefined): value is number {
  return value !== undefined && Number.isInteger(value) && value > 0;
}

function isNonNegativeInteger(value: number | undefined): value is number {
  return value !== undefined && Number.isInteger(value) && value >= 0;
}

function cellText(cell: PlanCell): string {
  return `(${cell[0]},${cell[1]})`;
}

function parseTarget(value: string): V1Target | string {
  const raw = value.trim();
  if (raw === "") return "to 是空的";
  const match = /^(?:地图\s*)?(\d+)(?:\s*:\s*(-?\d+)\s*,\s*(-?\d+))?$/u.exec(raw);
  if (match === null) return "to 要写成「地图号:x,y」或「地图号」，不能写地图名或单独的坐标";
  const mapId = Number(match[1]);
  if (!Number.isInteger(mapId) || mapId <= 0) return `地图号「${match[1] ?? ""}」不合理`;
  if (match[2] === undefined || match[3] === undefined) return { mapId, cell: null };
  const x = Number(match[2]);
  const y = Number(match[3]);
  if (!isNonNegativeInteger(x) || !isNonNegativeInteger(y)) {
    return "坐标要写成 0 以上的整数 x,y";
  }
  return { mapId, cell: [x, y] };
}

function uniqueIds(values: readonly number[]): readonly number[] {
  return [...new Set(values)];
}

function limitCandidates(items: readonly string[]): readonly string[] {
  if (items.length <= MAX_CANDIDATES) return items;
  return [...items.slice(0, MAX_CANDIDATES), `等 ${items.length} 个`];
}

function mapName(map: GameMap): string {
  return map.title?.zhc ?? map.name;
}

function mapReference(map: GameMap): MapReference {
  return { kind: "map", mapId: map.id, name: mapName(map) };
}

function eventText(event: MapEvent): string {
  const cell = event.cell === null ? "无格" : cellText(event.cell);
  const group = event.encounterGroupId === null ? "" : `，遇敌组 ${event.encounterGroupId}`;
  return `${cell}「${event.name}」${event.file}#${String(event.entityId)}${group}`;
}

function npcText(npc: MapNpc): string {
  const shop = npc.shopId === null ? "" : `，商店 ${npc.shopId}`;
  return `${cellText(npc.cell)}「${npc.name}」${npc.file}#${String(npc.entityId)}${shop}`;
}

function chestText(chest: MapChest): string {
  return `${cellText(chest.cell)}「${chest.name}」旗标 ${String(chest.flagId)}`;
}

function hiddenText(item: MapHiddenItem): string {
  const flag = item.flagId === null ? "无旗标" : `旗标 ${item.flagId}`;
  return `${cellText(item.cell)}内容 ${item.contentId}，${flag}`;
}

function pointText(point: Marker): string {
  return `${cellText(point.cell)}「${point.name}」`;
}

interface ObjectSource {
  readonly chests: readonly MapChest[];
  readonly hiddenItems: readonly MapHiddenItem[];
  readonly events: readonly MapEvent[];
  readonly npcs: readonly MapNpc[];
  readonly exits: GameMap["exits"];
  readonly savePoints: readonly Marker[];
  readonly restorePoints: readonly Marker[];
}

function mapSource(map: GameMap): ObjectSource {
  return {
    chests: map.chests
      .filter((chest) => !chest.hidden && chest.flagId !== null)
      .map((chest) => ({ mapId: map.id, ...chest })),
    hiddenItems: map.hiddenItems.map((item) => ({ mapId: map.id, ...item })),
    events: map.events.map((event) => ({ mapId: map.id, ...event })),
    npcs: map.npcs.map((npc) => ({ mapId: map.id, ...npc })),
    exits: map.exits,
    savePoints: map.savePoints,
    restorePoints: map.restorePoints,
  };
}

function cellSource(data: GameData, map: GameMap, cell: PlanCell): ObjectSource | null {
  const found = objectsAt(data, map.id, cell).value;
  if (found === undefined) return null;
  return {
    chests: found.chests,
    hiddenItems: found.hiddenItems,
    events: found.events,
    npcs: found.npcs,
    exits: found.exits,
    savePoints: found.savePoints,
    restorePoints: found.restorePoints,
  };
}

const EMPTY_SOURCE: ObjectSource = {
  chests: [],
  hiddenItems: [],
  events: [],
  npcs: [],
  exits: [],
  savePoints: [],
  restorePoints: [],
};

function sourceFor(data: GameData, map: GameMap, cell: PlanCell | null): ObjectSource {
  return cell === null ? mapSource(map) : (cellSource(data, map, cell) ?? EMPTY_SOURCE);
}

function uniqueCandidate<T>(
  items: readonly T[],
  label: string,
  describe: (item: T) => string,
  context: IssueContext,
  push: PushIssue,
): T | null {
  if (items.length === 1) return items[0] ?? null;
  if (items.length === 0) return null;
  push(
    "ambiguous",
    context,
    `同格或同图有 ${items.length} 个${label}，引用键不唯一，不能任选一条。`,
    items.map(describe),
  );
  return null;
}

function shopIds(npcs: readonly { readonly shopId: number | null }[]): readonly number[] {
  return uniqueIds(npcs.flatMap((npc) => (npc.shopId === null ? [] : [npc.shopId])));
}

function shopReference(shopId: number): ShopReference {
  return { kind: "shop", shopId };
}

function chestReference(chest: MapChest): ChestReference | null {
  if (chest.flagId === null) return null;
  return { kind: "chest", mapId: chest.mapId, flagId: chest.flagId, name: chest.name };
}

function hiddenReference(item: MapHiddenItem): HiddenItemReference | null {
  if (item.flagId !== null) {
    return { kind: "hiddenItem", mapId: item.mapId, flagId: item.flagId };
  }
  return {
    kind: "hiddenItem",
    mapId: item.mapId,
    cell: item.cell,
    contentId: item.contentId,
  };
}

function eventReference(event: MapEvent): EventReference | null {
  if (event.entityId === null) return null;
  return {
    kind: "event",
    mapId: event.mapId,
    file: event.file,
    entityId: event.entityId,
    name: event.name,
  };
}

function npcReference(npc: MapNpc): NpcReference | null {
  if (npc.entityId === null) return null;
  return {
    kind: "npc",
    mapId: npc.mapId,
    file: npc.file,
    entityId: npc.entityId,
    name: npc.name,
  };
}

function bossReference(groupId: number, name: string): BossReference {
  return { kind: "boss", groupId, name };
}

const WALL_NEIGHBOUR_ACTIONS: ReadonlySet<V1Action> = new Set(["open", "talk", "switch", "choose"]);

/** The old ground-layer collision check for a boss trigger, which is stepped on itself. */
function groundWallAt(map: GameMap, cell: PlanCell): boolean {
  const layer =
    map.collision.find((candidate) => /ground/iu.test(candidate.name)) ?? map.collision[0];
  if (layer === undefined) return false;
  const row = layer.rows[cell[1]];
  if (row === undefined) return true;
  return !OPEN.has(row[cell[0]] ?? "");
}

/**
 * Whether an interaction station cannot be used. A boss keeps the old "own cell is a wall"
 * check. Everything else is decided by `data/world`'s layered region: a cell is standable when
 * any layer has a component block there, and a chest, NPC or mechanism on a wall cell is
 * reachable from any standable neighbour on any layer (216's treasure at (6,9) is beside
 * BottomCollision floor, not the GroundCollision wall). No collision data means "unknown",
 * never a wall.
 */
function wallBlocks(map: GameMap, action: V1Action, cell: PlanCell): boolean {
  if (action === "boss") return groundWallAt(map, cell);
  const region = buildMapRegion(map);
  if (region === null) return false;
  if (region.blocksAt(cell, null).length > 0) return false;
  if (!WALL_NEIGHBOUR_ACTIONS.has(action)) return false;
  const neighbours: readonly PlanCell[] = [
    [cell[0] + 1, cell[1]],
    [cell[0] - 1, cell[1]],
    [cell[0], cell[1] + 1],
    [cell[0], cell[1] - 1],
  ];
  return !neighbours.some((neighbour) => region.blocksAt(neighbour, null).length > 0);
}

function candidatesForMap(map: GameMap, action: V1Action): readonly string[] {
  const source = mapSource(map);
  switch (action) {
    case "move":
      return limitCandidates(
        source.exits.map((exit) => `${cellText(exit.cell)}→地图 ${exit.toMap}`),
      );
    case "open":
      return limitCandidates([
        ...source.chests.map(chestText),
        ...source.hiddenItems.map(hiddenText),
      ]);
    case "talk":
    case "choose":
      return limitCandidates([...source.npcs.map(npcText), ...source.events.map(eventText)]);
    case "switch":
      return limitCandidates([
        ...source.events.filter((event) => MECHANISM_NAME.test(event.name)).map(eventText),
        ...source.npcs.filter((npc) => MECHANISM_NAME.test(npc.name)).map(npcText),
      ]);
    case "story":
      return limitCandidates(source.events.map(eventText));
    case "save":
      return limitCandidates(source.savePoints.map(pointText));
    case "heal":
      return limitCandidates(source.restorePoints.map(pointText));
    case "buy":
      return limitCandidates(
        source.npcs.filter((npc) => npc.shopId !== null).map((npc) => npcText(npc)),
      );
    case "boss":
      return limitCandidates(
        source.events
          .filter((event) => event.encounterGroupId !== null || BATTLE_NAME.test(event.name))
          .map(eventText),
      );
    case "grind":
      return [];
  }
}

function resolveOpen(
  source: ObjectSource,
  context: IssueContext,
  push: PushIssue,
): StationTarget | null {
  if (source.chests.length > 0) {
    const chest = uniqueCandidate(source.chests, "宝箱", chestText, context, push);
    return chest === null ? null : chestReference(chest);
  }
  if (source.hiddenItems.length > 0) {
    const item = uniqueCandidate(source.hiddenItems, "隐藏道具", hiddenText, context, push);
    return item === null ? null : hiddenReference(item);
  }
  if (source.events.length > 0) {
    const event = uniqueCandidate(source.events, "事件", eventText, context, push);
    return event === null ? null : eventReference(event);
  }
  push("not-found", context, "格子上没有宝箱、隐藏道具或可开事件。", []);
  return null;
}

function resolveInteraction(
  source: ObjectSource,
  preferNpc: boolean,
  context: IssueContext,
  push: PushIssue,
): StationTarget | null {
  const npcFirst = (): StationTarget | null => {
    const npc = uniqueCandidate(source.npcs, "NPC", npcText, context, push);
    if (npc === null) return null;
    const reference = npcReference(npc);
    if (reference === null) {
      push("unsupported", context, "NPC 没有 entityId，v2 的 NPC 引用写不出来。", []);
    }
    return reference;
  };
  const eventFirst = (): StationTarget | null => {
    const event = uniqueCandidate(source.events, "事件", eventText, context, push);
    if (event === null) return null;
    const reference = eventReference(event);
    if (reference === null) {
      push("unsupported", context, "事件没有 entityId，v2 的事件引用写不出来。", []);
    }
    return reference;
  };
  if (preferNpc) {
    if (source.npcs.length > 0) return npcFirst();
    if (source.events.length > 0) return eventFirst();
  } else {
    if (source.events.length > 0) return eventFirst();
    if (source.npcs.length > 0) return npcFirst();
  }
  push("not-found", context, "格子上没有可对话的 NPC 或事件。", []);
  return null;
}

function resolveMove(
  map: GameMap,
  target: V1Target,
  source: ObjectSource,
  context: IssueContext,
  push: PushIssue,
): StationTarget | null {
  if (target.cell === null) return mapReference(map);
  if (source.exits.length === 0) {
    push("not-found", context, "格子上没有出口；v2 的普通格子没有引用键（只有出口能写格子）。", []);
    return null;
  }
  const exit = uniqueCandidate(
    source.exits,
    "出口",
    (row) => `${cellText(row.cell)}→地图 ${row.toMap}`,
    context,
    push,
  );
  if (exit === null) return null;
  return {
    kind: "exit",
    mapId: map.id,
    cell: exit.cell,
    ...(exit.name === "" ? {} : { name: exit.name }),
    toMap: exit.toMap,
    ...(exit.toPoint === null ? {} : { toPoint: exit.toPoint }),
  };
}

function resolveSave(
  map: GameMap,
  target: V1Target,
  source: ObjectSource,
  context: IssueContext,
  push: PushIssue,
): StationTarget | null {
  if (target.cell === null) return mapReference(map);
  if (source.savePoints.length === 0) {
    push("not-found", context, "格子上没有存档点。", candidatesForMap(map, "save"));
    return null;
  }
  const point = uniqueCandidate(source.savePoints, "存档点", pointText, context, push);
  if (point === null) return null;
  const reference: SavePointReference = {
    kind: "savePoint",
    mapId: map.id,
    cell: point.cell,
    name: point.name,
  };
  return reference;
}

function resolveHeal(
  map: GameMap,
  target: V1Target,
  source: ObjectSource,
  context: IssueContext,
  push: PushIssue,
): StationTarget | null {
  const points = source.restorePoints;
  if (points.length > 0) {
    const point = uniqueCandidate(points, "回复点", pointText, context, push);
    if (point === null) return null;
    return {
      kind: "restorePoint",
      mapId: map.id,
      cell: point.cell,
      name: point.name,
    };
  }
  const ids = shopIds(source.npcs);
  const only = ids[0];
  if (ids.length === 1 && only !== undefined) return shopReference(only);
  if (ids.length > 1) {
    push(
      "ambiguous",
      context,
      `格子上没有回复点，但有 ${ids.length} 家商店，不能确定在哪家回复。`,
      ids.map((id) => `商店 ${id}`),
    );
    return null;
  }
  push(
    "not-found",
    context,
    target.cell === null
      ? "这张图上没有回复点，也没有能当旅店的商店。"
      : "格子上没有回复点，也没有能当旅店的商店。",
    [],
  );
  return null;
}

function resolveBuy(
  source: ObjectSource,
  context: IssueContext,
  push: PushIssue,
): StationTarget | null {
  const ids = shopIds(source.npcs);
  const only = ids[0];
  if (ids.length === 1 && only !== undefined) return shopReference(only);
  if (ids.length > 1) {
    push(
      "ambiguous",
      context,
      `有 ${ids.length} 家商店，不能确定在哪家买。`,
      ids.map((id) => `商店 ${id}`),
    );
    return null;
  }
  push("not-found", context, "格子上没有带商店编号的店员。", []);
  return null;
}

function resolveSwitch(
  map: GameMap,
  source: ObjectSource,
  context: IssueContext,
  push: PushIssue,
): StationTarget | null {
  const events = source.events.filter((event) => MECHANISM_NAME.test(event.name));
  const npcs = source.npcs.filter((npc) => MECHANISM_NAME.test(npc.name));
  if (events.length === 0 && npcs.length === 0) {
    push("not-found", context, "格子上没有机关事件。", candidatesForMap(map, "switch"));
    return null;
  }
  return resolveInteraction({ ...source, events, npcs }, false, context, push);
}

function resolveBoss(
  map: GameMap,
  source: ObjectSource,
  context: IssueContext,
  push: PushIssue,
): StationTarget | null {
  const events = source.events.filter((event) => event.encounterGroupId !== null);
  if (events.length === 0) {
    push("not-found", context, "格子上没有带遇敌组的首领事件。", candidatesForMap(map, "boss"));
    return null;
  }
  const event = uniqueCandidate(events, "首领事件", eventText, context, push);
  if (event?.encounterGroupId == null) return null;
  return bossReference(event.encounterGroupId, event.name);
}

function resolveStation(
  action: V1Action,
  map: GameMap,
  target: V1Target,
  data: GameData,
  context: IssueContext,
  push: PushIssue,
): StationTarget | null {
  const source = sourceFor(data, map, target.cell);
  switch (action) {
    case "move":
      return resolveMove(map, target, source, context, push);
    case "open":
      return resolveOpen(source, context, push);
    case "save":
      return resolveSave(map, target, source, context, push);
    case "heal":
      return resolveHeal(map, target, source, context, push);
    case "talk":
      return resolveInteraction(source, true, context, push);
    case "switch":
      return resolveSwitch(map, source, context, push);
    case "story":
      if (source.events.length === 0) {
        push("not-found", context, "格子上没有剧情事件。", []);
        return null;
      }
      return resolveInteraction(source, false, context, push);
    case "choose":
      return resolveInteraction(source, true, context, push);
    case "buy":
      return resolveBuy(source, context, push);
    case "boss":
      return resolveBoss(map, source, context, push);
    case "grind":
      return mapReference(map);
  }
}

interface RawPurchase {
  readonly item: string;
  readonly count: number;
}

function purchaseRows(
  value: unknown,
  context: IssueContext,
  push: PushIssue,
): readonly RawPurchase[] {
  if (value === undefined) return [];
  if (!Array.isArray(value)) {
    push("invalid", context, "items/buy 要写成数组。", []);
    return [];
  }
  const result: RawPurchase[] = [];
  for (const raw of value) {
    if (!isRecord(raw) || text(raw.item) === undefined || !isPositiveInteger(num(raw.count))) {
      push("invalid", context, `购买项「${JSON.stringify(raw)}」读不懂。`, []);
      continue;
    }
    result.push({ item: text(raw.item) ?? "", count: num(raw.count) ?? 1 });
  }
  return result;
}

function purchasesOf(
  value: unknown,
  context: IssueContext,
  push: PushIssue,
): readonly PlanPurchase[] {
  return purchaseRows(value, context, push).map((row) => ({ item: row.item, count: row.count }));
}

function clerkReference(clerk: ShopClerk): NpcReference | null {
  if (clerk.entityId === null) return null;
  return {
    kind: "npc",
    mapId: clerk.mapId,
    file: clerk.file,
    entityId: clerk.entityId,
    name: clerk.name,
  };
}

function shopText(data: GameData, shopId: number): string {
  const shop = data.shops.find((row) => row.shopId === shopId);
  if (shop === undefined) return `商店 ${shopId}`;
  const places = shop.clerks.map(
    (clerk) => `地图 ${clerk.mapId} (${clerk.cell[0]},${clerk.cell[1]})`,
  );
  return `商店 ${shopId}${shop.areaName === null ? "" : `「${shop.areaName}」`}${
    places.length === 0 ? "" : `（${places.join("、")}）`
  }`;
}

/**
 * Fill `prep.buy[i].shop` from the item and, when the segment has a buy station selling it, from
 * that station's shop. One item sold by several shops without a matching buy station stays
 * unconverted: the old plan named no shop and choosing one would be a guess.
 */
function prepBuyOf(
  value: unknown,
  data: GameData,
  stations: readonly PlanStation[],
  context: IssueContext,
  push: PushIssue,
): readonly PlanPrepPurchase[] {
  const rows = purchaseRows(value, context, push);
  if (rows.length === 0) return [];
  const stationShopIds = uniqueIds(
    stations.flatMap((station) =>
      station.do === "buy" && station.target.kind === "shop" ? [station.target.shopId] : [],
    ),
  );
  const result: PlanPrepPurchase[] = [];
  for (const row of rows) {
    const item = itemsNamed(data, row.item).values;
    if (item.length !== 1) {
      push(
        "not-found",
        context,
        item.length === 0
          ? `采购项「${row.item}」在道具表里没有精确同名的道具，填不了商店引用。`
          : `采购项「${row.item}」对到 ${item.length} 个道具，填不了商店引用。`,
        item.map((entry) => `道具 ${entry.id}`),
      );
      continue;
    }
    const itemId = item[0]?.id;
    if (itemId === undefined) continue;
    const soldBy = data.shops.filter((shop) =>
      shop.products.some((product) => product.itemId === itemId),
    );
    const preferred = soldBy.filter((shop) => stationShopIds.includes(shop.shopId));
    const candidates = preferred.length > 0 ? preferred : soldBy;
    if (candidates.length !== 1) {
      push(
        candidates.length === 0 ? "not-found" : "ambiguous",
        context,
        candidates.length === 0
          ? `没有商店卖采购项「${row.item}」，填不了商店引用。`
          : `采购项「${row.item}」有 ${candidates.length} 家商店卖，旧计划没写是哪家，不能任选。`,
        candidates.map((shop) => shopText(data, shop.shopId)),
      );
      continue;
    }
    const shop = candidates[0];
    if (shop === undefined) continue;
    const clerk = shop.clerks.length === 1 ? shop.clerks[0] : undefined;
    const reference = clerk === undefined ? null : clerkReference(clerk);
    result.push({
      item: row.item,
      count: row.count,
      shop: shopReference(shop.shopId),
      ...(reference === null ? {} : { clerk: reference }),
    });
  }
  return result;
}

function prepOf(
  value: unknown,
  data: GameData,
  stations: readonly PlanStation[],
  context: IssueContext,
  push: PushIssue,
): PlanPrep {
  if (!isRecord(value)) {
    push("invalid", context, "prep 要写成对象，已用空设置。", []);
    return { jobs: [], equip: "optimize", buy: [], rows: [] };
  }
  const jobs: PlanPrep["jobs"][number][] = [];
  for (const raw of records(value.jobs)) {
    const member = text(raw.member);
    const job = text(raw.job);
    if (member === undefined || job === undefined) {
      push("invalid", context, "prep.jobs 里有一项缺 member 或 job。", []);
      continue;
    }
    const abilities = Array.isArray(raw.abilities)
      ? raw.abilities.filter((entry): entry is string => typeof entry === "string")
      : undefined;
    jobs.push({ member, job, ...(abilities === undefined ? {} : { abilities }) });
  }
  const rows: PlanPrep["rows"][number][] = [];
  for (const raw of records(value.rows)) {
    const member = text(raw.member);
    if (member === undefined || (raw.row !== "front" && raw.row !== "back")) {
      push("invalid", context, "prep.rows 里有一项缺 member 或 row。", []);
      continue;
    }
    rows.push({ member, row: raw.row });
  }
  return {
    jobs,
    equip: value.equip === "keep" ? "keep" : "optimize",
    buy: prepBuyOf(value.buy, data, stations, context, push),
    rows,
  };
}

function tablesOf(
  value: unknown,
  context: IssueContext,
  push: PushIssue,
): readonly PlanBattle["tables"][number][] {
  if (!Array.isArray(value)) {
    push("rules", context, "tables 要写成 1 到 3 套规则表。", []);
    return [];
  }
  const tables = value.length > 3 ? value.slice(0, 3) : value;
  if (value.length > 3)
    push("rules", context, `规则表有 ${value.length} 套，v2 只允许 3 套，已截断。`, []);
  const parsed: PlanBattle["tables"][number][] = [];
  for (const [index, raw] of tables.entries()) {
    const direct = parseStrategy(raw);
    if (!Array.isArray(direct)) {
      parsed.push(direct);
      continue;
    }
    if (isRecord(raw) && raw.version !== undefined) {
      push("rules", context, `第 ${index + 1} 套规则表解析不了，已丢弃。`, direct);
      continue;
    }
    let legacy: string[];
    try {
      const converted = parseStrategy(fromLegacy(raw));
      if (!Array.isArray(converted)) {
        parsed.push(converted);
        continue;
      }
      legacy = converted;
    } catch (error) {
      legacy = [`旧规则表转换失败：${error instanceof Error ? error.message : String(error)}`];
    }
    push("rules", context, `第 ${index + 1} 套规则表解析不了，已丢弃。`, [...direct, ...legacy]);
  }
  return parsed;
}

function battlesOf(value: unknown, context: IssueContext, push: PushIssue): readonly PlanBattle[] {
  if (value === undefined) return [];
  if (!Array.isArray(value)) {
    push("invalid", context, "battle 要写成数组。", []);
    return [];
  }
  const battles: PlanBattle[] = [];
  for (const raw of value) {
    if (!isRecord(raw)) {
      push("invalid", context, "battle 里有一项不是对象。", []);
      continue;
    }
    const maps: number[] = [];
    if (Array.isArray(raw.maps)) {
      for (const mapId of raw.maps) {
        if (isPositiveInteger(num(mapId))) maps.push(num(mapId) ?? 0);
        else
          push("invalid", context, `battle.maps 里的「${JSON.stringify(mapId)}」不是地图号。`, []);
      }
    } else {
      push("invalid", context, "battle.maps 要写成数组。", []);
    }
    const tables = tablesOf(raw.tables, context, push);
    if (tables.length === 0) continue;
    battles.push({ maps, tables });
  }
  return battles;
}

function turnBackOf(
  value: unknown,
  context: IssueContext,
  push: PushIssue,
): readonly PlanTurnBack[] {
  if (value === undefined) return [];
  if (!Array.isArray(value)) {
    push("invalid", context, "turnBack 要写成数组。", []);
    return [];
  }
  const entries: PlanTurnBack[] = [];
  for (const raw of value) {
    if (!isRecord(raw) || text(raw.when)?.trim() === undefined || text(raw.when)?.trim() === "") {
      push("invalid", context, "turnBack 里有一项缺 when。", []);
      continue;
    }
    if (raw.then === "replan") {
      push(
        "unsupported",
        context,
        "旧计划要求 replan；v2 整章执行不会再叫模型，已改成 heal-and-continue。",
        [],
      );
    }
    entries.push({ when: text(raw.when) ?? "", then: "heal-and-continue" });
  }
  return entries;
}

function bestiaryIdOf(
  bookId: number,
  data: GameData,
  context: IssueContext,
  push: PushIssue,
): number | null {
  const rows = monstersByBookId(data, bookId).values.filter((row) => row.name !== "？？？？");
  const ids = uniqueIds(rows.map((row) => row.id));
  if (ids.length === 1) return ids[0] ?? null;
  if (ids.length === 0) {
    push("not-found", context, `图鉴 ${bookId} 号没有怪物。`, []);
    return null;
  }
  push(
    "ambiguous",
    context,
    `图鉴 ${bookId} 号对到 ${ids.length} 个怪物编号，不能任选一条。`,
    rows.map((row) => `${row.id}「${row.name ?? ""}」`),
  );
  return null;
}

function magicIdOf(
  name: string,
  data: GameData,
  context: IssueContext,
  push: PushIssue,
): number | null {
  const magicIds = new Set(data.magic.map((row) => row.id));
  const rows = itemsNamed(data, name).values.filter(
    (item) => item.kind === "magic" && magicIds.has(item.id),
  );
  const ids = uniqueIds(rows.map((item) => item.id));
  if (ids.length === 1) return ids[0] ?? null;
  if (ids.length === 0) {
    push("not-found", context, `道具表里没有叫「${name}」的魔法。`, []);
    return null;
  }
  push(
    "ambiguous",
    context,
    `「${name}」对到 ${ids.length} 个魔法编号，不能任选一条。`,
    rows.map((item) => `${item.id}「${item.names.zhc ?? item.names.en ?? ""}」`),
  );
  return null;
}

function untilOf(
  value: unknown,
  data: GameData,
  context: IssueContext,
  push: PushIssue,
): GrindUntil | null {
  if (!isRecord(value)) {
    push("invalid", context, "grind 站缺 until。", []);
    return null;
  }
  const bestiary: number[] = [];
  if (Array.isArray(value.bestiary)) {
    for (const entry of value.bestiary) {
      const bookId = num(entry);
      if (!isPositiveInteger(bookId)) {
        push("invalid", context, `until.bestiary 里的「${JSON.stringify(entry)}」不是图鉴号。`, []);
        continue;
      }
      const monsterId = bestiaryIdOf(bookId, data, context, push);
      if (monsterId !== null) bestiary.push(bookId);
    }
  }
  const blueMagic: number[] = [];
  if (Array.isArray(value.blueMagic)) {
    for (const entry of value.blueMagic) {
      if (typeof entry === "number" && isPositiveInteger(entry)) {
        blueMagic.push(entry);
        continue;
      }
      const name = text(entry);
      if (name === undefined) {
        push("invalid", context, `until.blueMagic 里的「${JSON.stringify(entry)}」读不懂。`, []);
        continue;
      }
      const id = magicIdOf(name, data, context, push);
      if (id !== null) blueMagic.push(id);
    }
  }
  const battles = num(value.battles);
  const minutes = num(value.minutes);
  const until: GrindUntil = {
    ...(bestiary.length === 0 ? {} : { bestiary }),
    ...(blueMagic.length === 0 ? {} : { blueMagic }),
    ...(isPositiveInteger(battles) ? { battles } : {}),
    ...(minutes !== undefined && minutes > 0 ? { minutes } : {}),
  };
  if (
    until.bestiary === undefined &&
    until.blueMagic === undefined &&
    until.battles === undefined &&
    until.minutes === undefined
  ) {
    push("invalid", context, "until 里没有能用的停止条件。", []);
    return null;
  }
  return until;
}

function copyBook(value: unknown): PlanStation["book"] | undefined {
  if (
    !isRecord(value) ||
    text(value.section) === undefined ||
    !isNonNegativeInteger(num(value.index))
  ) {
    return undefined;
  }
  return { section: text(value.section) ?? "", index: num(value.index) ?? 0 };
}

function convertStation(
  raw: unknown,
  data: GameData,
  context: IssueContext,
  push: PushIssue,
  index: number,
): PlanStation | null {
  if (!isRecord(raw)) {
    push("invalid", context, "站不是对象。", []);
    return null;
  }
  const actionText = text(raw.do);
  const toText = text(raw.to);
  const contextWithSource: IssueContext = {
    ...context,
    action: actionText ?? null,
    to: toText ?? null,
  };
  if (actionText === undefined) {
    push("invalid", contextWithSource, "站缺 do。", []);
    return null;
  }
  if (!isV1Action(actionText)) {
    push("unknown-action", contextWithSource, `动作「${actionText}」v1/v2 都不认识。`, []);
    return null;
  }
  if (toText === undefined) {
    push("invalid", contextWithSource, "站缺 to。", []);
    return null;
  }
  const target = parseTarget(toText);
  if (typeof target === "string") {
    push("invalid", contextWithSource, `to 读不懂：${target}`, []);
    return null;
  }
  const map = mapById(data, target.mapId).value;
  if (map === undefined) {
    push("map-missing", contextWithSource, `游戏数据里没有地图 ${target.mapId}。`, []);
    return null;
  }
  if (
    target.cell !== null &&
    CELL_ACTIONS.has(actionText) &&
    wallBlocks(map, actionText, target.cell)
  ) {
    const layers = map.collision.map((layer) => layer.name).join("、") || "无碰撞层";
    push(
      "wall",
      contextWithSource,
      actionText === "boss"
        ? `首领格 ${cellText(target.cell)} 是墙（${layers}），不能站上去。`
        : `格子 ${cellText(target.cell)} 是墙，四邻也不可站（${layers}）。`,
      candidatesForMap(map, actionText),
    );
    return null;
  }
  const stationTarget = resolveStation(actionText, map, target, data, contextWithSource, push);
  if (stationTarget === null) return null;
  const doAction = V2_ACTION[actionText];
  const choose = raw.choose;
  if (actionText === "choose") {
    if (!(
      isNonNegativeInteger(num(choose)) ||
      (typeof choose === "string" && choose.trim() !== "")
    )) {
      push("invalid", contextWithSource, "choose 站要写 0 开始的选项序号或非空选项文字。", []);
      return null;
    }
  }
  const until =
    actionText === "grind" ? untilOf(raw.until, data, contextWithSource, push) : undefined;
  if (actionText === "grind" && until === null) return null;
  const items = actionText === "buy" ? purchasesOf(raw.items, contextWithSource, push) : [];
  if (actionText === "buy" && items.length === 0) {
    push("invalid", contextWithSource, "buy 站没有可买的 items。", []);
    return null;
  }
  const book = copyBook(raw.book);
  const station: PlanStation = {
    index,
    target: stationTarget,
    do: doAction,
    ...(text(raw.why) === undefined ? {} : { why: text(raw.why) ?? "" }),
    ...(actionText === "choose"
      ? { choose: typeof choose === "string" ? choose : (num(choose) ?? 0) }
      : {}),
    ...(until === undefined || until === null ? {} : { until }),
    ...(actionText === "buy" ? { items } : {}),
    ...(typeof raw.optional === "boolean" ? { optional: raw.optional } : {}),
    ...(book === undefined ? {} : { book }),
  };
  return station;
}

function droppedOf(
  value: unknown,
  data: GameData,
  context: IssueContext,
  push: PushIssue,
): readonly PlanDroppedStation[] {
  if (value === undefined) return [];
  if (!Array.isArray(value)) {
    push("invalid", context, "dropped 要写成数组。", []);
    return [];
  }
  const dropped: PlanDroppedStation[] = [];
  for (const [index, raw] of value.entries()) {
    const station = convertStation(raw, data, { ...context, station: index }, push, index);
    if (station === null) continue;
    dropped.push({
      target: station.target,
      do: station.do,
      why: station.why ?? "旧计划标为不再做",
    });
  }
  return dropped;
}

interface BossGroupCandidate {
  readonly groupId: number;
  readonly mapIds: ReadonlySet<number>;
  readonly names: readonly string[];
}

function bossGroups(data: GameData): readonly BossGroupCandidate[] {
  const found = new Map<number, { maps: Set<number>; names: Set<string> }>();
  for (const event of data.events) {
    const groupId = event.encounterGroupId;
    if (groupId === null) continue;
    const entry = found.get(groupId) ?? { maps: new Set<number>(), names: new Set<string>() };
    entry.maps.add(event.mapId);
    for (const monsterId of event.monsterIds ?? []) {
      const name = data.indexes.monsters.get(monsterId)?.[0]?.name;
      if (name !== null && name !== undefined) entry.names.add(name);
    }
    found.set(groupId, entry);
  }
  return [...found.entries()].map(([groupId, value]) => ({
    groupId,
    mapIds: value.maps,
    names: [...value.names],
  }));
}

function bossGroupForName(
  candidates: readonly BossGroupCandidate[],
  name: string,
  mapId: number | null,
  context: IssueContext,
  push: PushIssue,
): BossReference | null {
  const matching = candidates.filter(
    (candidate) =>
      candidate.names.includes(name) && (mapId === null || candidate.mapIds.has(mapId)),
  );
  if (matching.length === 1) {
    const group = matching[0];
    return group === undefined ? null : bossReference(group.groupId, name);
  }
  if (matching.length === 0) {
    const elsewhere = candidates.filter((candidate) => candidate.names.includes(name));
    push(
      "boss",
      context,
      mapId === null
        ? `没有遇敌组含怪物「${name}」。`
        : `地图 ${mapId} 上没有含「${name}」的遇敌组。`,
      elsewhere.map(
        (candidate) => `遇敌组 ${candidate.groupId}（地图 ${[...candidate.mapIds].join("、")}）`,
      ),
    );
    return null;
  }
  push(
    "ambiguous",
    context,
    `「${name}」对到 ${matching.length} 个遇敌组，不能任选一条。`,
    matching.map(
      (candidate) => `遇敌组 ${candidate.groupId}（地图 ${[...candidate.mapIds].join("、")}）`,
    ),
  );
  return null;
}

function savePointReference(point: {
  readonly mapId: number;
  readonly cell: PlanCell;
  readonly name?: string | null;
}): SavePointReference {
  return {
    kind: "savePoint",
    mapId: point.mapId,
    cell: point.cell,
    ...(point.name === undefined || point.name === null ? {} : { name: point.name }),
  };
}

/**
 * The save point a boss's `saveFirst` can name without guessing. A unique same-map point wins;
 * otherwise a unique earlier `save` station in the segment is used, which is the “before entering
 * the boss map” point the old plan already walked to. Several candidates stay unresolved.
 */
function saveFirstOf(
  target: BossReference,
  groups: readonly BossGroupCandidate[],
  stations: readonly PlanStation[],
  data: GameData,
  context: IssueContext,
  push: PushIssue,
): SavePointReference | null {
  const group = groups.find((candidate) => candidate.groupId === target.groupId);
  const sameMap =
    group === undefined ? [] : data.savePoints.filter((point) => group.mapIds.has(point.mapId));
  if (sameMap.length === 1) {
    const point = sameMap[0];
    return point === undefined ? null : savePointReference(point);
  }
  const savedStations = stations.flatMap((station) =>
    station.do === "save" && station.target.kind === "savePoint" ? [station.target] : [],
  );
  // A unique earlier save station is evidence the old plan already chose a point, even when
  // the boss map itself has several.
  if (savedStations.length === 1) {
    const point = savedStations[0];
    return point === undefined ? null : savePointReference(point);
  }
  if (sameMap.length > 1) {
    push(
      "ambiguous",
      { ...context, action: "boss" },
      `首领 ${target.groupId} 所在图有 ${sameMap.length} 个存档点，不能任选一个。`,
      sameMap.map((point) => `存档点 地图 ${point.mapId} ${cellText(point.cell)}「${point.name}」`),
    );
    return null;
  }
  if (savedStations.length > 1) {
    push(
      "ambiguous",
      { ...context, action: "boss" },
      `段内有 ${savedStations.length} 个存档站，不能确定首领前用哪一个。`,
      savedStations.map((point) => `存档点 地图 ${point.mapId} ${cellText(point.cell)}`),
    );
    return null;
  }
  push(
    "not-found",
    { ...context, action: "boss" },
    `首领 ${target.groupId} 的图及其之前没有能唯一确定的存档点，saveFirst 填不了。`,
    [],
  );
  return null;
}

function bossesOf(
  value: unknown,
  groups: readonly BossGroupCandidate[],
  stations: readonly PlanStation[],
  data: GameData,
  context: IssueContext,
  push: PushIssue,
): readonly PlanBoss[] {
  if (value === undefined) return [];
  if (!Array.isArray(value)) {
    push("invalid", context, "bosses 要写成数组。", []);
    return [];
  }
  const bosses: PlanBoss[] = [];
  for (const raw of value) {
    if (!isRecord(raw)) {
      push("invalid", context, "bosses 里有一项不是对象。", []);
      continue;
    }
    const name = text(raw.name);
    const mapId = num(raw.map);
    if (name === undefined) {
      push("invalid", context, "首领表缺 name。", []);
      continue;
    }
    if (mapId !== undefined && !isPositiveInteger(mapId)) {
      push("invalid", context, `首领「${name}」的 map 不是地图号。`, []);
      continue;
    }
    const target = bossGroupForName(
      groups,
      name,
      isPositiveInteger(mapId) ? mapId : null,
      context,
      push,
    );
    if (target === null) continue;
    const tables = tablesOf(raw.tables, context, push);
    if (tables.length === 0) continue;
    const saveFirst =
      raw.saveFirst === true ? saveFirstOf(target, groups, stations, data, context, push) : null;
    bosses.push({
      target,
      healFirst: raw.healFirst === true,
      saveFirst,
      tables,
      ...(text(raw.notes) === undefined ? {} : { notes: text(raw.notes) ?? "" }),
    });
  }
  return bosses;
}

function growthOf(
  value: unknown,
  data: GameData,
  context: IssueContext,
  push: PushIssue,
): readonly ChapterGrowthTarget[] {
  if (value === undefined) return [];
  if (!Array.isArray(value)) {
    push("invalid", context, "growth 要写成数组。", []);
    return [];
  }
  const growth: ChapterGrowthTarget[] = [];
  for (const raw of value) {
    if (!isRecord(raw)) {
      push("invalid", context, "growth 里有一项不是对象。", []);
      continue;
    }
    const before = num(raw.before);
    const level = num(raw.level);
    const gil = num(raw.gil);
    const maxMinutes = num(raw.maxMinutes);
    const whereText = text(raw.where);
    if (!isNonNegativeInteger(before) || whereText === undefined) {
      push("invalid", context, "growth 缺 before 或 where。", []);
      continue;
    }
    if (level === undefined && gil === undefined) {
      push("invalid", context, "growth 至少要写 level 或 gil。", []);
      continue;
    }
    const target = parseTarget(whereText);
    if (typeof target === "string") {
      push("invalid", context, `growth.where 读不懂：${target}`, []);
      continue;
    }
    const map = mapById(data, target.mapId).value;
    if (map === undefined) {
      push("map-missing", context, `growth 的地图 ${target.mapId} 不存在。`, []);
      continue;
    }
    growth.push({
      before,
      ...(isPositiveInteger(level) ? { level } : {}),
      ...(isPositiveInteger(gil) ? { gil } : {}),
      where: mapReference(map),
      why: text(raw.why) ?? "",
      maxMinutes: maxMinutes !== undefined && maxMinutes > 0 ? maxMinutes : 10,
    });
  }
  return growth;
}

function fallbackOf(
  value: unknown,
  data: GameData,
  context: IssueContext,
  push: PushIssue,
): ChapterFallback {
  if (!isRecord(value)) {
    push("invalid", context, "fallback 要写成对象，已用保守默认值。", []);
    return {
      retries: 0,
      bossLost: { levels: 1, where: null, tries: 0 },
      skipOptional: true,
      healBelowPct: 30,
    };
  }
  const bossLost = isRecord(value.bossLost) ? value.bossLost : {};
  const whereText = text(bossLost.where);
  let where: MapReference | null = null;
  if (whereText !== undefined) {
    const target = parseTarget(whereText);
    if (typeof target === "string") {
      push("invalid", context, `fallback.bossLost.where 读不懂：${target}`, []);
    } else {
      const map = mapById(data, target.mapId).value;
      if (map === undefined) {
        push("map-missing", context, `fallback 的地图 ${target.mapId} 不存在。`, []);
      } else {
        where = mapReference(map);
      }
    }
  }
  const retries = num(value.retries);
  const levels = num(bossLost.levels);
  const tries = num(bossLost.tries);
  const healBelowPct = num(value.healBelowPct);
  return {
    retries: isNonNegativeInteger(retries) ? retries : 0,
    bossLost: {
      levels: isPositiveInteger(levels) ? levels : 1,
      where,
      tries: isNonNegativeInteger(tries) ? tries : 0,
    },
    skipOptional: value.skipOptional !== false,
    healBelowPct:
      healBelowPct !== undefined && healBelowPct >= 10 && healBelowPct <= 60 ? healBelowPct : 30,
  };
}

function skippedOf(
  value: unknown,
  data: GameData,
  groups: readonly BossGroupCandidate[],
  context: IssueContext,
  push: PushIssue,
): readonly ChapterSkipped[] {
  if (value === undefined) return [];
  if (!Array.isArray(value)) {
    push("invalid", context, "skipped 要写成数组。", []);
    return [];
  }
  const skipped: ChapterSkipped[] = [];
  for (const raw of value) {
    if (!isRecord(raw)) {
      push("skipped", context, "skipped 里有一项不是对象。", []);
      continue;
    }
    const kind = text(raw.kind);
    const name = text(raw.name);
    const why = text(raw.why) ?? "";
    const whereText = text(raw.where);
    if (kind === "bestiary") {
      if (name === undefined) {
        push("skipped", context, "bestiary 跳过项缺 name。", []);
        continue;
      }
      const match = /^(\d+)\s+(.+)$/u.exec(name.trim());
      const bookId = match === null ? null : Number(match[1]);
      const monsterName = match === null ? name.trim() : (match[2] ?? "").trim();
      const rows =
        bookId === null
          ? data.monsters.filter((monster) => monster.name === monsterName)
          : monstersByBookId(data, bookId).values.filter(
              (monster) => monsterName === "" || monster.name === monsterName,
            );
      const ids = uniqueIds(rows.map((row) => row.id));
      // The export repeats one bestiary number as a normal row and a boss/unused variant; the
      // normal rows are the ones a skip entry means. Still report multiple normal ids.
      const normalIds =
        ids.length > 1
          ? uniqueIds(rows.filter((row) => row.boss !== true).map((row) => row.id))
          : ids;
      const only = normalIds[0];
      if (normalIds.length === 1 && only !== undefined) {
        skipped.push({ kind: "bestiary", monsterId: only, name, why });
      } else {
        push(
          normalIds.length === 0 ? "not-found" : "ambiguous",
          context,
          normalIds.length === 0
            ? `图鉴「${name}」在游戏数据里找不到。`
            : `图鉴「${name}」对到 ${normalIds.length} 个普通怪物编号，不能任选一条。`,
          rows.map((row) => `${row.id}「${row.name ?? ""}」`),
        );
      }
      continue;
    }
    if (kind === "blueMagic") {
      if (name === undefined) {
        push("skipped", context, "blueMagic 跳过项缺 name。", []);
        continue;
      }
      const contentId = magicIdOf(name, data, context, push);
      if (contentId !== null) skipped.push({ kind: "blueMagic", contentId, name, why });
      continue;
    }
    if (kind === "shop") {
      if (whereText === undefined) {
        push("skipped", context, `商店跳过项「${name ?? ""}」缺 where。`, []);
        continue;
      }
      const target = parseTarget(whereText);
      if (typeof target === "string") {
        push("skipped", context, `商店跳过项的 where 读不懂：${target}`, []);
        continue;
      }
      const map = mapById(data, target.mapId).value;
      if (map === undefined) {
        push("map-missing", context, `商店跳过项的地图 ${target.mapId} 不存在。`, []);
        continue;
      }
      const ids =
        target.cell === null
          ? shopIds(map.npcs)
          : shopIds(cellSource(data, map, target.cell)?.npcs ?? []);
      const only = ids[0];
      if (ids.length === 1 && only !== undefined) {
        skipped.push({ kind: "shop", target: shopReference(only), why });
      } else {
        push(
          ids.length === 0 ? "not-found" : "ambiguous",
          context,
          ids.length === 0
            ? `地图 ${target.mapId} 上没有带商店编号的店员。`
            : `地图 ${target.mapId} 上有 ${ids.length} 家商店，不能任选一条。`,
          ids.map((id) => `商店 ${id}`),
        );
      }
      continue;
    }
    if (kind === "boss") {
      if (name === undefined) {
        push("skipped", context, "boss 跳过项缺 name。", []);
        continue;
      }
      const target = bossGroupForName(groups, name, null, context, push);
      if (target !== null) skipped.push({ kind: "boss", target, why });
      continue;
    }
    if (kind === "chest" || kind === "hidden") {
      push(
        "unsupported",
        context,
        `旧跳过项只有名字「${name ?? ""}」和位置「${whereText ?? "无"}」，没有旗标、格子或内容编号，v2 的 ${kind} 引用对不上。`,
        [],
      );
      continue;
    }
    push("skipped", context, `跳过项的 kind「${kind ?? ""}」不认识。`, []);
  }
  return skipped;
}

function segmentOf(
  raw: unknown,
  index: number,
  data: GameData,
  groups: readonly BossGroupCandidate[],
  push: PushIssue,
  sourceCounts: number[],
): SegmentPlan {
  if (!isRecord(raw)) {
    push(
      "invalid",
      { segment: index, station: null, section: null, action: null, to: null },
      "段不是对象。",
      [],
    );
    sourceCounts[index] = 0;
    return {
      version: 2,
      index,
      section: `第 ${index + 1} 段`,
      goal: "旧计划段读不懂",
      prep: { jobs: [], equip: "optimize", buy: [], rows: [] },
      stations: [],
      battle: [],
      bosses: [],
      turnBack: [],
    };
  }
  const section = text(raw.section) ?? `第 ${index + 1} 段`;
  const context: IssueContext = {
    segment: index,
    station: null,
    section,
    action: null,
    to: null,
  };
  const stationValues = Array.isArray(raw.stations) ? raw.stations : [];
  if (!Array.isArray(raw.stations)) {
    push("invalid", context, "stations 要写成数组。", []);
  }
  sourceCounts[index] = stationValues.length;
  const stations: PlanStation[] = [];
  for (const [stationIndex, station] of stationValues.entries()) {
    const converted = convertStation(
      station,
      data,
      { ...context, station: stationIndex },
      push,
      stations.length,
    );
    if (converted !== null) stations.push(converted);
  }
  const battle = battlesOf(raw.battle, context, push);
  const bosses = bossesOf(raw.bosses, groups, stations, data, context, push);
  const turnBack = turnBackOf(raw.turnBack, context, push);
  const dropped = droppedOf(raw.dropped, data, context, push);
  return {
    version: 2,
    index,
    section,
    goal: text(raw.goal) ?? section,
    prep: prepOf(raw.prep, data, stations, context, push),
    stations,
    battle,
    bosses,
    turnBack,
    ...(text(raw.notes) === undefined ? {} : { notes: text(raw.notes) ?? "" }),
    ...(dropped.length === 0 ? {} : { dropped }),
  };
}

function emptyCounts(): Record<ConversionIssueKind, number> {
  return {
    invalid: 0,
    "unknown-action": 0,
    "map-missing": 0,
    wall: 0,
    "not-found": 0,
    ambiguous: 0,
    unsupported: 0,
    rules: 0,
    boss: 0,
    skipped: 0,
  };
}

/** Convert one v1 chapter plan. Throws only when the top-level plan itself is unreadable. */
export function convertV1Plan(v1: unknown, data: GameData): PlanConversion {
  if (!isRecord(v1)) throw new Error("旧章计划不是 JSON 对象。");
  if (v1.version !== 1)
    throw new Error(`旧章计划的 version 要不是 1，收到 ${String(v1.version)}。`);
  const chapter = num(v1.chapter);
  if (!isPositiveInteger(chapter)) throw new Error("旧章计划缺有效的 chapter。");
  const goal = text(v1.goal);
  if (goal === undefined || goal.trim() === "") throw new Error("旧章计划缺 goal。");
  if (!Array.isArray(v1.segments) || v1.segments.length === 0) {
    throw new Error("旧章计划没有 segments。");
  }

  const issues: ConversionIssue[] = [];
  const push: PushIssue = (kind, context, reason, candidates = []) => {
    issues.push({ kind, ...context, reason, candidates });
  };
  const groups = bossGroups(data);
  const sourceCounts: number[] = [];
  const segments = v1.segments.map((raw, index) =>
    segmentOf(raw, index, data, groups, push, sourceCounts),
  );

  const chapterContext: IssueContext = {
    segment: null,
    station: null,
    section: null,
    action: null,
    to: null,
  };
  const growth = growthOf(v1.growth, data, chapterContext, push);
  const fallback = fallbackOf(v1.fallback, data, chapterContext, push);
  const skipped = skippedOf(v1.skipped, data, groups, chapterContext, push);
  const endEvent =
    isStationTarget(v1.endEvent) && v1.endEvent.kind === "event" ? v1.endEvent : undefined;
  if (endEvent === undefined) {
    push("invalid", chapterContext, "旧计划转 v2 必须补 endEvent（本章收尾剧情引用）。", []);
  }

  const plan: ChapterPlan = {
    version: 2,
    chapter,
    goal,
    ...(endEvent === undefined ? {} : { endEvent }),
    segments,
    growth,
    fallback,
    ...(skipped.length === 0 ? {} : { skipped }),
    ...(text(v1.notes) === undefined ? {} : { notes: text(v1.notes) ?? "" }),
  };
  const counts = emptyCounts();
  for (const issue of issues) counts[issue.kind] += 1;
  const segmentStats = segments.map((segment, index) => ({
    index,
    section: segment.section,
    stations: sourceCounts[index] ?? 0,
    converted: segment.stations.length,
    issues: issues.filter((issue) => issue.segment === index).length,
  }));
  const stats: ConversionStats = {
    segments: segmentStats,
    stations: segmentStats.reduce((sum, segment) => sum + segment.stations, 0),
    converted: segmentStats.reduce((sum, segment) => sum + segment.converted, 0),
    issues: counts,
  };
  return { plan, issues, stats };
}
