/**
 * The data-backed submit gate for chapter plan v2 (task 33, docs/migration-plan.md §2
 * principles 2–4 and §4 chapter plan). It runs before the executor: every reference must resolve in
 * the game export, the object must be reachable by the data layer's trigger mode (`step` on its
 * own cell, `confirm` from a standable neighbour, `auto` without walking), story flags are
 * walked in plan order, bosses must have a real `EncountBoss` object, shops must
 * sell what the plan buys, choices must exist in the script, and skips of one-time rewards warn.
 *
 * Only `退回` (reject) blocks a submission. Missing data (no flag graph, no collision, incomplete
 * script analysis) produces `无法确认` (unverifiable) warnings instead of pretending the plan
 * passed or failed.
 */

import {
  itemById,
  mapById,
  monsterById,
  monstersByBookId,
  encountersForMap,
  type GameData,
} from "../../data/index.ts";
import type {
  ChapterPlan,
  PlanBoss,
  PlanPrepPurchase,
  PlanStation,
  StationTarget,
} from "../../runner/index.ts";
import {
  chapterLocation,
  createContext,
  pushProblem,
  segmentLocation,
  stationLocation,
  type GateContext,
  type GateLocation,
} from "./context.ts";
import { checkBossStation, checkChoiceStation, checkEventStation } from "./flags.ts";
import { checkReferenceReachability, checkShopClerks } from "./reachability.ts";
import { checkRequiredStory } from "./required.ts";
import {
  cellText,
  referenceCandidates,
  referenceLabel,
  resolveReference,
  type ResolvedReference,
} from "./reference.ts";
import { checkSkippedRetention } from "./skipped.ts";
import type { GateOptions, GateResult } from "./types.ts";

const MAX_SHOP_CANDIDATES = 8;

function checkReference(
  context: GateContext,
  location: GateLocation,
  target: StationTarget,
): ResolvedReference | null {
  const resolution = resolveReference(context.data, target, context.graph);
  if (resolution.value !== null) return resolution.value;
  pushProblem(
    context,
    "退回",
    location,
    `引用解析不了：${referenceLabel(target)}。${resolution.reason}`,
    referenceCandidates(context.data, target, context.graph),
  );
  return null;
}

function productMatches(context: GateContext, shopId: number, wanted: string): boolean {
  const shop = context.data.shops.find((row) => row.shopId === shopId);
  if (shop === undefined) return false;
  const text = wanted.trim();
  const numeric = /^\d+$/u.test(text) ? Number(text) : null;
  return shop.products.some((product) => {
    if (numeric !== null && product.itemId === numeric) return true;
    if (product.name !== null && product.name === text) return true;
    if (product.itemId === null) return false;
    const item = itemById(context.data, product.itemId).value;
    if (item === undefined) return false;
    return [item.names.ja, item.names.en, item.names.zhc].some((name) => name === text);
  });
}

function shopCandidates(context: GateContext, shopId: number): readonly string[] {
  const shop = context.data.shops.find((row) => row.shopId === shopId);
  if (shop === undefined) return [];
  return shop.products
    .slice(0, MAX_SHOP_CANDIDATES)
    .map((product) => `${product.itemId ?? "?"}「${product.name ?? "?"}」`);
}

function checkBuyStation(
  context: GateContext,
  location: GateLocation,
  station: PlanStation,
  resolved: ResolvedReference,
): void {
  const shop = resolved.shop;
  if (shop === null) return;
  const wanted = station.items ?? [];
  if (wanted.length === 0) {
    pushProblem(context, "警告", location, `无法确认：买站没有写 items。`);
    return;
  }
  for (const purchase of wanted) {
    if (productMatches(context, shop.shopId, purchase.item)) continue;
    pushProblem(
      context,
      "退回",
      location,
      `商店 ${shop.shopId} 不卖「${purchase.item}」，买了也拿不到。`,
      shopCandidates(context, shop.shopId),
    );
  }
}

/**
 * One departure purchase: the named shop must exist and sell the item, and the optional clerk
 * must really be one of that shop's clerks and reachable. Without a clerk the shop check uses
 * the same “at least one clerk is reachable” rule as a buy station.
 */
function checkPrepPurchase(
  context: GateContext,
  segmentIndex: number,
  index: number,
  purchase: PlanPrepPurchase,
): void {
  const location = segmentLocation(
    context.plan,
    segmentIndex,
    `prep.buy[${index}] ${purchase.item}×${purchase.count}`,
  );
  const shop = checkReference(context, location, purchase.shop);
  if (shop === null) return;
  if (shop.shop === null) return;
  if (!productMatches(context, shop.shop.shopId, purchase.item)) {
    pushProblem(
      context,
      "退回",
      location,
      `商店 ${shop.shop.shopId} 不卖采购项「${purchase.item}」，买了也拿不到。`,
      shopCandidates(context, shop.shop.shopId),
    );
  }
  if (purchase.clerk === undefined) {
    checkShopClerks(context, location, shop);
    return;
  }
  const clerk = checkReference(context, location, purchase.clerk);
  if (clerk === null) return;
  const npc = clerk.npc;
  if (npc === null) return;
  const matches = shop.shop.clerks.some(
    (row) => row.mapId === npc.mapId && row.cell[0] === npc.cell[0] && row.cell[1] === npc.cell[1],
  );
  if (!matches) {
    pushProblem(
      context,
      "退回",
      location,
      `店员引用不是商店 ${shop.shop.shopId} 的店员，走错柜台买不到东西。`,
      shop.shop.clerks.map((row) => `${cellText(row.cell)}「${row.name}」`),
    );
    return;
  }
  checkReferenceReachability(context, location, clerk);
}

function checkBossSave(
  context: GateContext,
  segmentIndex: number,
  index: number,
  boss: PlanBoss,
): void {
  if (boss.saveFirst === null) return;
  const location = segmentLocation(
    context.plan,
    segmentIndex,
    `bosses[${index}].saveFirst 存档点 地图 ${boss.saveFirst.mapId} ${cellText(boss.saveFirst.cell)}`,
  );
  const resolved = checkReference(context, location, boss.saveFirst);
  if (resolved !== null) checkReferenceReachability(context, location, resolved);
}

function bestiaryCandidate(data: GameData, monsterId: number): string | null {
  const monster = monsterById(data, monsterId).value;
  if (monster === undefined || monster.bookId === null) return null;
  return `图鉴 ${monster.bookId}「${monster.name ?? ""}」（怪物 id ${monster.id}）`;
}

function encounterBestiary(data: GameData, mapId: number) {
  const monsterIds = new Set(
    encountersForMap(data, mapId).values.flatMap((row) =>
      (row.weight ?? 0) > 0 ? row.monsterIds : [],
    ),
  );
  const rows = [...monsterIds].flatMap((id) => {
    const monster = monsterById(data, id).value;
    return monster === undefined || monster.bookId === null ? [] : [monster];
  });
  return {
    hasEncounters: monsterIds.size > 0,
    books: new Set(rows.map((row) => row.bookId)),
    candidates: rows
      .sort((left, right) => (left.bookId ?? 0) - (right.bookId ?? 0))
      .map((row) => bestiaryCandidate(data, row.id) ?? ""),
  };
}

function checkUntilReferences(
  context: GateContext,
  location: GateLocation,
  station: PlanStation,
): void {
  const mapId =
    station.do === "grind" && station.target.kind === "map" ? station.target.mapId : null;
  const available = mapId === null ? null : encounterBestiary(context.data, mapId);
  for (const [index, bookId] of (station.until?.bestiary ?? []).entries()) {
    const rows = monstersByBookId(context.data, bookId).values.filter(
      (row) => row.name !== "？？？？",
    );
    const unique = new Set(rows.map((row) => row.id)).size === 1;
    const inFacts = available === null || !available.hasEncounters || available.books.has(bookId);
    if (unique && inFacts) continue;
    const intended = bestiaryCandidate(context.data, bookId);
    const reason =
      rows.length === 0
        ? intended === null
          ? `until.bestiary[${index}] 引用的图鉴 ${bookId} 不在怪物表里。`
          : `until.bestiary[${index}] 的 ${bookId} 不是本章事实单里的图鉴号，像是误写了怪物 id。`
        : !unique
          ? `until.bestiary[${index}] 引用的图鉴 ${bookId} 对应多个怪物编号，不能任选一条。`
          : `until.bestiary[${index}] 的图鉴 ${bookId} 不在本站地图 ${String(mapId)} 的遇敌事实里。`;
    const candidates = [...(intended === null ? [] : [intended]), ...(available?.candidates ?? [])];
    pushProblem(context, "退回", location, reason, [...new Set(candidates)].slice(0, 6));
  }
  for (const [index, contentId] of (station.until?.blueMagic ?? []).entries()) {
    if (context.data.magic.some((row) => row.id === contentId)) continue;
    pushProblem(
      context,
      "退回",
      location,
      `until.blueMagic[${index}] 引用的魔法 ${contentId} 不在魔法表里。`,
    );
  }
}

function checkStation(
  context: GateContext,
  segmentIndex: number,
  stationIndex: number,
  station: PlanStation,
): void {
  const detail = `${station.do} ${referenceLabel(station.target)}`;
  const location = stationLocation(context.plan, segmentIndex, stationIndex, detail);
  const resolved = checkReference(context, location, station.target);
  if (resolved === null) return;
  checkReferenceReachability(context, location, resolved);
  checkUntilReferences(context, location, station);
  switch (station.do) {
    case "story":
    case "talk":
    case "open":
      if (station.target.kind === "event" || station.target.kind === "npc") {
        checkEventStation(context, location, resolved);
      }
      return;
    case "choose":
      if (station.target.kind === "event" || station.target.kind === "npc") {
        checkChoiceStation(context, location, resolved, station.choose);
      }
      return;
    case "boss":
      context.bossStations.add(station.target.kind === "boss" ? station.target.groupId : 0);
      checkBossStation(context, location, resolved, true);
      return;
    case "buy":
      checkShopClerks(context, location, resolved);
      checkBuyStation(context, location, station, resolved);
      return;
    default:
      return;
  }
}

function checkDropped(context: GateContext, segmentIndex: number): void {
  const segment = context.plan.segments[segmentIndex];
  if (segment === undefined) return;
  for (const [index, dropped] of (segment.dropped ?? []).entries()) {
    const location = segmentLocation(
      context.plan,
      segmentIndex,
      `dropped[${index}] ${dropped.do} ${referenceLabel(dropped.target)}`,
    );
    checkReference(context, location, dropped.target);
  }
}

function checkSegmentBosses(context: GateContext, segmentIndex: number): void {
  const segment = context.plan.segments[segmentIndex];
  if (segment === undefined) return;
  for (const [index, boss] of segment.bosses.entries()) {
    if (context.bossStations.has(boss.target.groupId)) continue;
    const location = segmentLocation(
      context.plan,
      segmentIndex,
      `bosses[${index}] 遇敌组 ${boss.target.groupId}`,
    );
    const resolved = checkReference(context, location, boss.target);
    if (resolved !== null) checkBossStation(context, location, resolved, false);
  }
}

function checkSegmentBattles(context: GateContext, segmentIndex: number): void {
  const segment = context.plan.segments[segmentIndex];
  if (segment === undefined) return;
  for (const [battleIndex, battle] of segment.battle.entries()) {
    for (const [mapIndex, mapId] of battle.maps.entries()) {
      if (mapById(context.data, mapId).value !== undefined) continue;
      const location = segmentLocation(
        context.plan,
        segmentIndex,
        `battle[${battleIndex}].maps[${mapIndex}]`,
      );
      pushProblem(context, "退回", location, `战斗规则引用的地图 ${mapId} 不在导出数据里。`);
    }
  }
}

function checkGrowth(context: GateContext): void {
  for (const [index, growth] of context.plan.growth.entries()) {
    const location = chapterLocation(`growth[${index}]`);
    checkReference(context, location, growth.where);
  }
}

function checkFallback(context: GateContext): void {
  const where = context.plan.fallback.bossLost.where;
  if (where === null) return;
  const location = chapterLocation("fallback.bossLost.where");
  checkReference(context, location, where);
}

function checkSegmentPrep(context: GateContext, segmentIndex: number): void {
  const segment = context.plan.segments[segmentIndex];
  if (segment === undefined) return;
  for (const [index, purchase] of segment.prep.buy.entries()) {
    checkPrepPurchase(context, segmentIndex, index, purchase);
  }
}

function checkSegmentBossSaves(context: GateContext, segmentIndex: number): void {
  const segment = context.plan.segments[segmentIndex];
  if (segment === undefined) return;
  for (const [index, boss] of segment.bosses.entries()) {
    checkBossSave(context, segmentIndex, index, boss);
  }
}

function checkSkipped(context: GateContext): void {
  for (const [index, skipped] of (context.plan.skipped ?? []).entries()) {
    const location = chapterLocation(`skipped[${index}] ${skipped.kind}`);
    let resolved: ResolvedReference | null = null;
    if (skipped.kind === "hidden" || skipped.kind === "chest" || skipped.kind === "shop") {
      resolved = checkReference(context, location, skipped.target);
      if (resolved === null) continue;
    } else if (skipped.kind === "boss") {
      resolved = checkReference(context, location, skipped.target);
      if (resolved === null) continue;
    } else if (skipped.kind === "bestiary") {
      if (monsterById(context.data, skipped.monsterId).value === undefined) {
        pushProblem(
          context,
          "退回",
          location,
          `skipped[${index}] 引用的怪物 ${skipped.monsterId} 不在怪物表里。`,
        );
        continue;
      }
    } else if (!context.data.magic.some((row) => row.id === skipped.contentId)) {
      pushProblem(
        context,
        "退回",
        location,
        `skipped[${index}] 引用的魔法 ${skipped.contentId} 不在魔法表里。`,
      );
      continue;
    }
    checkSkippedRetention(context, location, skipped, resolved);
  }
}

/** Run every data-backed check; `ok` is false only when at least one problem is `退回` (reject). */
export function checkPlanAgainstData(
  plan: ChapterPlan,
  data: GameData,
  options: GateOptions = {},
): GateResult {
  const context = createContext(plan, data, options);
  for (const [segmentIndex, segment] of plan.segments.entries()) {
    for (const [stationIndex, station] of segment.stations.entries()) {
      checkStation(context, segmentIndex, stationIndex, station);
    }
    checkSegmentPrep(context, segmentIndex);
    checkSegmentBossSaves(context, segmentIndex);
    checkDropped(context, segmentIndex);
    checkSegmentBosses(context, segmentIndex);
    checkSegmentBattles(context, segmentIndex);
  }
  checkGrowth(context);
  checkFallback(context);
  checkSkipped(context);
  checkRequiredStory(context);
  const blocking = context.problems.filter((problem) => problem.severity === "退回").length;
  return {
    ok: blocking === 0,
    problems: context.problems,
    blocking,
    warnings: context.problems.length - blocking,
  };
}

/** Text used in logs: one Chinese line per problem, candidates after the reason. */
export function formatGateProblem(problem: GateResult["problems"][number]): string {
  const suffix = problem.candidates.length === 0 ? "" : `；候选：${problem.candidates.join("；")}`;
  return `${problem.severity} ${problem.where}：${problem.reason}${suffix}`;
}
