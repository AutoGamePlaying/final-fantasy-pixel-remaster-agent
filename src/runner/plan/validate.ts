/**
 * Structural checks for chapter plan v2. This module deliberately has no game-data input: it
 * checks required fields, action/reference compatibility, reference-key shapes, contiguous
 * indexes and battle-rule syntax. Existence, walkability and trigger conditions belong to the
 * planner's data-backed submit gate. Problems are Chinese and locate the segment/station/field.
 */

import { isRecord } from "../../shared/index.ts";
import { parseStrategy } from "../../skills/index.ts";
import {
  PLAN_EQUIP_MODES,
  PLAN_REFERENCE_KINDS,
  PLAN_ROW_MODES,
  PLAN_SKIPPED_KINDS,
  PLAN_STATION_ACTIONS,
  PLAN_STATION_ACTION_NAMES,
  PLAN_TURN_BACK_THENS,
} from "./guide.ts";
import type { ChapterPlan, PlanStationAction, SegmentPlan, StationTarget } from "./types.ts";

export interface ChapterValidation {
  readonly ok: boolean;
  readonly problems: readonly string[];
}

const ACTIONS: ReadonlySet<string> = new Set(PLAN_STATION_ACTION_NAMES);
const REFERENCE_KINDS: ReadonlySet<string> = new Set(PLAN_REFERENCE_KINDS);

function actionTargets(action: PlanStationAction): readonly StationTarget["kind"][] {
  return PLAN_STATION_ACTIONS.find((entry) => entry.action === action)?.targets ?? [];
}

function legalValues(values: readonly string[]): string {
  return `合法值：${values.join("、")}`;
}

function unknownActionProblem(where: string, value: unknown): string {
  const type = value === undefined ? "；do 是必填字符串" : "";
  return `${where}.do 不认识:${String(value)}${type}；${legalValues(PLAN_STATION_ACTION_NAMES)}`;
}
const TURN_BACK =
  /^\s*(party\.lowest_hp_pct|party\.mp_pct|party\.dead|item\.(.+?))\s*(<=|>=|==|!=|<|>)\s*(-?\d+(?:\.\d+)?)\s*$/u;

function isPositiveInteger(value: unknown): value is number {
  return typeof value === "number" && Number.isInteger(value) && value > 0;
}

function isNonNegativeInteger(value: unknown): value is number {
  return typeof value === "number" && Number.isInteger(value) && value >= 0;
}

function isPositiveNumber(value: unknown): value is number {
  return typeof value === "number" && Number.isFinite(value) && value > 0;
}

function isNonEmptyText(value: unknown): value is string {
  return typeof value === "string" && value.trim() !== "";
}

function checkOptionalText(value: unknown, where: string, problems: string[]): void {
  if (value !== undefined && typeof value !== "string") problems.push(`${where} 要是字符串`);
}

function checkDisplayName(value: unknown, where: string, problems: string[]): void {
  if (!isRecord(value) || value.name === undefined) return;
  if (!isNonEmptyText(value.name)) problems.push(`${where}.name 要是非空字符串`);
}

function checkIntegerField(
  value: unknown,
  field: string,
  where: string,
  problems: string[],
  positive: boolean,
): void {
  const valid = positive ? isPositiveInteger(value) : isNonNegativeInteger(value);
  if (!valid) problems.push(`${where}.${field} 要是${positive ? "正" : "0 以上的"}整数`);
}

function checkCell(value: unknown, where: string, problems: string[]): void {
  if (
    !Array.isArray(value) ||
    value.length !== 2 ||
    !(value as unknown[]).every((coordinate) => isNonNegativeInteger(coordinate))
  ) {
    problems.push(`${where}.cell 要写成两个 0 以上整数组成的 [x,y]`);
  }
}

function checkReference(
  value: unknown,
  where: string,
  allowed: readonly string[],
  problems: string[],
): void {
  if (!isRecord(value)) {
    problems.push(`${where}要写成游戏数据引用对象`);
    return;
  }
  checkDisplayName(value, where, problems);
  if (typeof value.kind !== "string" || !REFERENCE_KINDS.has(value.kind)) {
    problems.push(
      `${where}.kind 不认识:${String(value.kind)}；${legalValues(PLAN_REFERENCE_KINDS)}`,
    );
    return;
  }
  if (!allowed.includes(value.kind)) {
    problems.push(`${where}.kind 不能用 ${value.kind};这里能用:${allowed.join("、")}`);
    return;
  }
  switch (value.kind) {
    case "map":
      checkIntegerField(value.mapId, "mapId", where, problems, true);
      break;
    case "event":
    case "npc":
      checkIntegerField(value.mapId, "mapId", where, problems, true);
      checkIntegerField(value.entityId, "entityId", where, problems, false);
      if (typeof value.file !== "string" || !/^[^/\\]+\.json$/u.test(value.file)) {
        problems.push(`${where}.file 要写成不带路径的事件层 .json 文件名`);
      }
      break;
    case "chest":
      checkIntegerField(value.mapId, "mapId", where, problems, true);
      checkIntegerField(value.flagId, "flagId", where, problems, false);
      break;
    case "hiddenItem": {
      checkIntegerField(value.mapId, "mapId", where, problems, true);
      const hasFlag = value.flagId !== undefined;
      const hasCell = value.cell !== undefined;
      if (hasFlag === hasCell) {
        problems.push(`${where}要在 flagId 和 cell 中恰写一个;无旗标的隐藏道具才用 cell`);
      }
      if (hasFlag) checkIntegerField(value.flagId, "flagId", where, problems, false);
      if (hasCell) checkCell(value.cell, where, problems);
      if (value.contentId !== undefined) {
        if (hasFlag) problems.push(`${where}.contentId 只能和无旗标的 cell 键一起写`);
        checkIntegerField(value.contentId, "contentId", where, problems, true);
      }
      break;
    }
    case "shop":
      checkIntegerField(value.shopId, "shopId", where, problems, true);
      break;
    case "boss":
      checkIntegerField(value.groupId, "groupId", where, problems, true);
      break;
    case "exit":
      checkIntegerField(value.mapId, "mapId", where, problems, true);
      checkCell(value.cell, where, problems);
      if (value.toMap !== undefined) {
        checkIntegerField(value.toMap, "toMap", where, problems, true);
      }
      if (value.toPoint !== undefined) {
        checkIntegerField(value.toPoint, "toPoint", where, problems, false);
        if (value.toMap === undefined) problems.push(`${where}.toPoint 必须和 toMap 一起写`);
      }
      break;
    case "savePoint":
    case "restorePoint":
      checkIntegerField(value.mapId, "mapId", where, problems, true);
      checkCell(value.cell, where, problems);
      break;
  }
}

export function isStationTarget(value: unknown): value is StationTarget {
  const problems: string[] = [];
  checkReference(value, "target", [...REFERENCE_KINDS], problems);
  return problems.length === 0;
}

function checkMapList(value: unknown, where: string, problems: string[]): void {
  if (!Array.isArray(value)) {
    problems.push(`${where}.maps 要写成数组`);
    return;
  }
  for (const [index, mapId] of value.entries()) {
    if (!isPositiveInteger(mapId)) problems.push(`${where}.maps[${index}] 要是正整数地图号`);
  }
}

function checkTables(value: unknown, where: string, problems: string[]): void {
  if (!Array.isArray(value)) {
    problems.push(`${where}.tables 要写成数组`);
    return;
  }
  if (value.length < 1 || value.length > 3) {
    problems.push(`${where}.tables 要有 1 到 3 套规则表,实际 ${value.length} 套`);
  }
  for (const [index, table] of value.entries()) {
    const parsed = parseStrategy(table);
    if (Array.isArray(parsed)) {
      for (const problem of parsed) problems.push(`${where}.tables[${index}]:${problem}`);
    }
  }
}

function checkPurchases(value: unknown, where: string, problems: string[]): void {
  if (!Array.isArray(value)) {
    problems.push(`${where}要写成数组`);
    return;
  }
  for (const [index, raw] of value.entries()) {
    const label = `${where}[${index}]`;
    if (!isRecord(raw)) {
      problems.push(`${label}不是对象`);
      continue;
    }
    if (!isNonEmptyText(raw.item)) problems.push(`${label}.item 要是非空字符串`);
    if (!isPositiveInteger(raw.count)) problems.push(`${label}.count 要是正整数`);
  }
}

/** Departure purchases must name their shop; the optional clerk must be an NPC reference. */
function checkPrepPurchases(value: unknown, where: string, problems: string[]): void {
  if (!Array.isArray(value)) {
    problems.push(`${where}要写成数组`);
    return;
  }
  for (const [index, raw] of value.entries()) {
    const label = `${where}[${index}]`;
    if (!isRecord(raw)) {
      problems.push(`${label}不是对象`);
      continue;
    }
    if (!isNonEmptyText(raw.item)) problems.push(`${label}.item 要是非空字符串`);
    if (!isPositiveInteger(raw.count)) problems.push(`${label}.count 要是正整数`);
    checkReference(raw.shop, `${label}.shop`, ["shop"], problems);
    if (raw.clerk !== undefined) checkReference(raw.clerk, `${label}.clerk`, ["npc"], problems);
  }
}

function checkPrep(value: unknown, where: string, problems: string[]): void {
  if (!isRecord(value)) {
    problems.push(`${where}.prep 要写成对象`);
    return;
  }
  if (!Array.isArray(value.jobs)) {
    problems.push(`${where}.prep.jobs 要写成数组`);
  } else {
    for (const [index, raw] of value.jobs.entries()) {
      const label = `${where}.prep.jobs[${index}]`;
      if (!isRecord(raw)) {
        problems.push(`${label}不是对象`);
        continue;
      }
      if (!isNonEmptyText(raw.member)) problems.push(`${label}.member 要是非空字符串`);
      if (!isNonEmptyText(raw.job)) problems.push(`${label}.job 要是非空字符串`);
      if (
        raw.abilities !== undefined &&
        (!Array.isArray(raw.abilities) || raw.abilities.some((entry) => !isNonEmptyText(entry)))
      ) {
        problems.push(`${label}.abilities 要是非空字符串的数组`);
      }
    }
  }
  if (value.equip !== "optimize" && value.equip !== "keep") {
    problems.push(
      `${where}.prep.equip 只能是 optimize 或 keep；收到 ${String(value.equip)}；${legalValues(PLAN_EQUIP_MODES)}`,
    );
  }
  checkPrepPurchases(value.buy, `${where}.prep.buy`, problems);
  if (!Array.isArray(value.rows)) {
    problems.push(`${where}.prep.rows 要写成数组`);
  } else {
    for (const [index, raw] of value.rows.entries()) {
      const label = `${where}.prep.rows[${index}]`;
      if (!isRecord(raw)) {
        problems.push(`${label}不是对象`);
        continue;
      }
      if (!isNonEmptyText(raw.member)) problems.push(`${label}.member 要是非空字符串`);
      if (raw.row !== "front" && raw.row !== "back") {
        problems.push(
          `${label}.row 只能是 front 或 back；收到 ${String(raw.row)}；${legalValues(PLAN_ROW_MODES)}`,
        );
      }
    }
  }
}

function checkIdArray(value: unknown, where: string, problems: string[]): number {
  if (!Array.isArray(value) || value.length === 0) {
    problems.push(`${where} 要写成非空数组`);
    return 0;
  }
  for (const [index, id] of value.entries()) {
    if (!isPositiveInteger(id)) problems.push(`${where}[${index}] 要是正整数编号`);
  }
  return 1;
}

function checkUntil(value: unknown, where: string, problems: string[]): void {
  if (!isRecord(value)) {
    problems.push(`${where}.until 要写成对象`);
    return;
  }
  let targets = 0;
  if (value.bestiary !== undefined) {
    targets += checkIdArray(value.bestiary, `${where}.until.bestiary`, problems);
  }
  if (value.blueMagic !== undefined) {
    targets += checkIdArray(value.blueMagic, `${where}.until.blueMagic`, problems);
  }
  if (value.battles !== undefined) {
    if (!isPositiveInteger(value.battles)) problems.push(`${where}.until.battles 要是正整数`);
    else targets += 1;
  }
  if (value.minutes !== undefined) {
    if (!isPositiveNumber(value.minutes)) problems.push(`${where}.until.minutes 要是正数`);
    else targets += 1;
  }
  if (targets === 0) {
    problems.push(`${where}.until 至少要写 bestiary、blueMagic、battles、minutes 中的一项`);
  }
}

function actionOf(value: unknown): PlanStationAction | null {
  return typeof value === "string" && ACTIONS.has(value) ? (value as PlanStationAction) : null;
}

function checkStation(value: unknown, where: string, index: number, problems: string[]): void {
  if (!isRecord(value)) {
    problems.push(`${where}不是对象`);
    return;
  }
  if (value.index !== index)
    problems.push(`${where}.index 要是 ${index},实际 ${String(value.index)}`);
  const action = actionOf(value.do);
  if (action === null) problems.push(unknownActionProblem(where, value.do));
  checkReference(
    value.target,
    `${where}.target`,
    action === null ? [...REFERENCE_KINDS] : actionTargets(action),
    problems,
  );
  checkOptionalText(value.why, `${where}.why`, problems);
  if (value.choose !== undefined && action !== "choose") {
    problems.push(`${where}.choose 只有 do=choose 才能写`);
  }
  if (action === "choose") {
    const valid =
      isNonNegativeInteger(value.choose) ||
      (typeof value.choose === "string" && value.choose.trim() !== "");
    if (!valid) problems.push(`${where}.choose 要写 0 开始的选项序号或非空选项文字`);
  }
  if (value.until !== undefined && action !== "grind") {
    problems.push(`${where}.until 只有 do=grind 才能写`);
  }
  if (action === "grind") checkUntil(value.until, where, problems);
  if (action === "buy") {
    if (!Array.isArray(value.items) || value.items.length === 0) {
      problems.push(`${where}.items 在 do=buy 时要写成非空数组`);
    } else {
      checkPurchases(value.items, `${where}.items`, problems);
    }
  } else if (value.items !== undefined) {
    problems.push(`${where}.items 只有 do=buy 才能写`);
  }
  if (value.optional !== undefined && typeof value.optional !== "boolean") {
    problems.push(`${where}.optional 要是布尔值`);
  }
  if (value.book !== undefined) {
    if (!isRecord(value.book)) {
      problems.push(`${where}.book 要写成 {section,index}`);
    } else {
      if (!isNonEmptyText(value.book.section)) {
        problems.push(`${where}.book.section 要是非空字符串`);
      }
      checkIntegerField(value.book.index, "index", `${where}.book`, problems, false);
    }
  }
}

function checkBattles(value: unknown, where: string, problems: string[]): void {
  if (!Array.isArray(value)) {
    problems.push(`${where}.battle 要写成数组`);
    return;
  }
  for (const [index, raw] of value.entries()) {
    const label = `${where}.battle[${index}]`;
    if (!isRecord(raw)) {
      problems.push(`${label}不是对象`);
      continue;
    }
    checkMapList(raw.maps, label, problems);
    checkTables(raw.tables, label, problems);
  }
}

function checkBosses(value: unknown, where: string, problems: string[]): void {
  if (!Array.isArray(value)) {
    problems.push(`${where}.bosses 要写成数组`);
    return;
  }
  for (const [index, raw] of value.entries()) {
    const label = `${where}.bosses[${index}]`;
    if (!isRecord(raw)) {
      problems.push(`${label}不是对象`);
      continue;
    }
    checkReference(raw.target, `${label}.target`, ["boss"], problems);
    if (typeof raw.healFirst !== "boolean") problems.push(`${label}.healFirst 要是布尔值`);
    if (raw.saveFirst !== null) {
      checkReference(raw.saveFirst, `${label}.saveFirst`, ["savePoint"], problems);
    }
    checkTables(raw.tables, label, problems);
    checkOptionalText(raw.notes, `${label}.notes`, problems);
  }
}

function checkTurnBack(value: unknown, where: string, problems: string[]): void {
  if (!Array.isArray(value)) {
    problems.push(`${where}.turnBack 要写成数组`);
    return;
  }
  for (const [index, raw] of value.entries()) {
    const label = `${where}.turnBack[${index}]`;
    if (!isRecord(raw)) {
      problems.push(`${label}不是对象`);
      continue;
    }
    if (!isNonEmptyText(raw.when)) {
      problems.push(`${label}.when 要是非空字符串`);
    } else {
      const match = TURN_BACK.exec(raw.when);
      if (match === null) {
        problems.push(
          `${label}.when 看不懂:${raw.when}；要写成「左值 比较符 数字」，左值只能是 ` +
            "party.lowest_hp_pct、party.mp_pct、party.dead 或 item.道具名，比较符为 " +
            "<=、>=、==、!=、<、>；例如 party.lowest_hp_pct < 30。turnBack 只用于回头治疗，" +
            "不能写 station-error，也不能跳过失败站",
        );
      } else {
        const number = Number(match[4]);
        const kind = match[1];
        if (
          (kind === "party.lowest_hp_pct" || kind === "party.mp_pct") &&
          (number < 0 || number > 100)
        ) {
          problems.push(`${label}.when 的百分比要在 0 到 100 之间`);
        }
        if (kind === "party.dead" && !isNonNegativeInteger(number)) {
          problems.push(`${label}.when 的倒下人数要是 0 以上的整数`);
        }
        if (kind?.startsWith("item.") === true && number < 0) {
          problems.push(`${label}.when 的道具数量不能是负数`);
        }
      }
    }
    if (raw.then !== "heal-and-continue") {
      problems.push(
        `${label}.then 只能是 heal-and-continue；收到 ${String(raw.then)}；` +
          `${legalValues(PLAN_TURN_BACK_THENS)}；整章执行不会重规划`,
      );
    }
  }
}

function checkDropped(value: unknown, where: string, problems: string[]): void {
  if (value === undefined) return;
  if (!Array.isArray(value)) {
    problems.push(`${where}.dropped 要写成数组`);
    return;
  }
  for (const [index, raw] of value.entries()) {
    const label = `${where}.dropped[${index}]`;
    if (!isRecord(raw)) {
      problems.push(`${label}不是对象`);
      continue;
    }
    const action = actionOf(raw.do);
    if (action === null) problems.push(unknownActionProblem(label, raw.do));
    checkReference(
      raw.target,
      `${label}.target`,
      action === null ? [...REFERENCE_KINDS] : actionTargets(action),
      problems,
    );
    if (!isNonEmptyText(raw.why)) problems.push(`${label}.why 要写清楚为什么不做这一站`);
  }
}

const SEGMENT_REQUIRED_FIELDS = [
  ["version", "数值 2"],
  ["index", "从 0 连续的整数段下标"],
  ["section", "非空字符串"],
  ["goal", "非空字符串"],
  ["prep", "对象"],
  ["stations", "数组"],
  ["battle", "数组"],
  ["bosses", "数组"],
  ["turnBack", "数组"],
] as const;

function checkSegment(value: unknown, index: number, problems: string[]): void {
  const where = `第 ${index + 1} 段`;
  if (!isRecord(value)) {
    problems.push(`${where}不是对象`);
    return;
  }
  const missing = SEGMENT_REQUIRED_FIELDS.filter(([field]) => value[field] === undefined);
  if (missing.length > 0) {
    problems.push(
      `${where}缺 ${missing.map(([field, type]) => `${field}（${type}）`).join("、")}，` +
        "每段的结构见 submit_chapter_plan 工具说明",
    );
  }
  if (value.version !== undefined && value.version !== 2) {
    problems.push(`${where}.version 要是 2`);
  }
  if (value.index !== undefined && value.index !== index) {
    problems.push(`${where}.index 要是 ${index},实际 ${JSON.stringify(value.index)}`);
  }
  if (value.section !== undefined && !isNonEmptyText(value.section)) {
    problems.push(`${where}.section 要是非空字符串`);
  }
  if (value.goal !== undefined && !isNonEmptyText(value.goal)) {
    problems.push(`${where}.goal 要是非空字符串`);
  }
  checkOptionalText(value.notes, `${where}.notes`, problems);
  if (value.prep !== undefined) checkPrep(value.prep, where, problems);
  if (value.stations !== undefined) {
    if (!Array.isArray(value.stations)) {
      problems.push(`${where}.stations 要写成数组`);
    } else {
      for (const [stationIndex, raw] of value.stations.entries()) {
        checkStation(raw, `${where}第 ${stationIndex + 1} 站`, stationIndex, problems);
      }
    }
  }
  if (value.battle !== undefined) checkBattles(value.battle, where, problems);
  if (value.bosses !== undefined) checkBosses(value.bosses, where, problems);
  if (value.turnBack !== undefined) checkTurnBack(value.turnBack, where, problems);
  checkDropped(value.dropped, where, problems);
}

function checkGrowth(value: unknown, segmentCount: number, problems: string[]): void {
  if (!Array.isArray(value)) {
    problems.push("growth 要写成数组");
    return;
  }
  for (const [index, raw] of value.entries()) {
    const where = `growth[${index}]`;
    if (!isRecord(raw)) {
      problems.push(`${where}不是对象`);
      continue;
    }
    if (!isNonNegativeInteger(raw.before) || raw.before >= segmentCount) {
      problems.push(`${where}.before 要在 0 到 ${Math.max(0, segmentCount - 1)} 之间`);
    }
    if (raw.level === undefined && raw.gil === undefined) {
      problems.push(`${where}至少要写 level 或 gil 一个目标`);
    }
    if (raw.level !== undefined && !isPositiveInteger(raw.level)) {
      problems.push(`${where}.level 要是正整数`);
    }
    if (raw.gil !== undefined && !isPositiveInteger(raw.gil)) {
      problems.push(`${where}.gil 要是正整数`);
    }
    checkReference(raw.where, `${where}.where`, ["map"], problems);
    if (!isNonEmptyText(raw.why)) problems.push(`${where}.why 要写清楚为什么刷`);
    if (!isPositiveNumber(raw.maxMinutes)) problems.push(`${where}.maxMinutes 要是正数`);
  }
}

function checkFallback(value: unknown, problems: string[]): void {
  if (!isRecord(value)) {
    problems.push("fallback 要写成对象");
    return;
  }
  if (!isNonNegativeInteger(value.retries) || value.retries > 3) {
    problems.push("fallback.retries 要是 0 到 3 的整数");
  }
  if (!isRecord(value.bossLost)) {
    problems.push("fallback.bossLost 要写成对象");
  } else {
    if (!isPositiveInteger(value.bossLost.levels)) {
      problems.push("fallback.bossLost.levels 要是正整数");
    }
    if (value.bossLost.where !== null) {
      checkReference(value.bossLost.where, "fallback.bossLost.where", ["map"], problems);
    }
    if (!isNonNegativeInteger(value.bossLost.tries) || value.bossLost.tries > 3) {
      problems.push("fallback.bossLost.tries 要是 0 到 3 的整数");
    }
  }
  if (typeof value.skipOptional !== "boolean") problems.push("fallback.skipOptional 要是布尔值");
  if (
    typeof value.healBelowPct !== "number" ||
    value.healBelowPct < 10 ||
    value.healBelowPct > 60
  ) {
    problems.push("fallback.healBelowPct 要是 10 到 60 之间的数");
  }
}

function checkSkipped(value: unknown, problems: string[]): void {
  if (value === undefined) return;
  if (!Array.isArray(value)) {
    problems.push("skipped 要写成数组");
    return;
  }
  for (const [index, raw] of value.entries()) {
    const where = `skipped[${index}]`;
    if (!isRecord(raw)) {
      problems.push(`${where}不是对象`);
      continue;
    }
    if (!isNonEmptyText(raw.why)) problems.push(`${where}.why 要写清楚为什么跳过`);
    checkDisplayName(raw, where, problems);
    switch (raw.kind) {
      case "bestiary":
        checkIntegerField(raw.monsterId, "monsterId", where, problems, true);
        break;
      case "blueMagic":
        checkIntegerField(raw.contentId, "contentId", where, problems, true);
        break;
      case "hidden":
        checkReference(raw.target, `${where}.target`, ["hiddenItem"], problems);
        break;
      case "chest":
        checkReference(raw.target, `${where}.target`, ["chest"], problems);
        break;
      case "shop":
        checkReference(raw.target, `${where}.target`, ["shop"], problems);
        break;
      case "boss":
        checkReference(raw.target, `${where}.target`, ["boss"], problems);
        break;
      default:
        problems.push(
          `${where}.kind 不认识:${String(raw.kind)}；${legalValues(PLAN_SKIPPED_KINDS)}`,
        );
    }
  }
}

export function validateSegmentPlan(plan: unknown, index: number): ChapterValidation {
  const problems: string[] = [];
  if (!isNonNegativeInteger(index)) problems.push("段下标要是 0 以上的整数");
  else checkSegment(plan, index, problems);
  return { ok: problems.length === 0, problems };
}

export function isSegmentPlan(value: unknown): value is SegmentPlan {
  return (
    isRecord(value) &&
    isNonNegativeInteger(value.index) &&
    validateSegmentPlan(value, value.index).ok
  );
}

/** Validate only what can be decided without loading any game data. */
export function validateChapterPlan(plan: unknown): ChapterValidation {
  if (!isRecord(plan)) return { ok: false, problems: ["章计划要是 JSON 对象"] };
  const problems: string[] = [];
  if (plan.version !== 2) problems.push("version 要是 2");
  if (!isPositiveInteger(plan.chapter)) problems.push("chapter 要是正整数");
  if (!isNonEmptyText(plan.goal)) problems.push("goal 要是非空字符串");
  checkReference(plan.endEvent, "endEvent", ["event"], problems);
  checkOptionalText(plan.notes, "notes", problems);
  if (!Array.isArray(plan.segments)) {
    problems.push("segments 要写成数组");
  } else {
    if (plan.segments.length === 0) problems.push("segments 至少要有一段");
    for (const [index, segment] of plan.segments.entries()) checkSegment(segment, index, problems);
  }
  checkGrowth(plan.growth, Array.isArray(plan.segments) ? plan.segments.length : 0, problems);
  checkFallback(plan.fallback, problems);
  checkSkipped(plan.skipped, problems);
  return { ok: problems.length === 0, problems };
}

export function isChapterPlan(value: unknown): value is ChapterPlan {
  return validateChapterPlan(value).ok;
}
