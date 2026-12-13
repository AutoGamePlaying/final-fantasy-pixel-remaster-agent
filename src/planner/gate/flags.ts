/**
 * Event-level submit checks: walk the flag graph in plan order, decide whether a story event's
 * conditions hold, name the flag that is missing and the events that set it, verify that a boss
 * group has a real `EncountBoss` object, and read the `Select` branches of a choice station.
 * A missing graph or an incomplete script summary is a `无法确认` (unverifiable) warning, never a
 * pass and never a rejection (docs/migration-plan.md §2 principles 2–3, §4 chapter plan).
 */

import {
  evaluatePath,
  eventsSettingFlag,
  flagKey,
  flagReads,
  formatPath,
  type EventNode,
  type FlagGraph,
  type MapEvent,
  type PathCondition,
  type Truth,
} from "../../data/index.ts";
import type { PlanStationAction } from "../../runner/index.ts";
import type { GateContext, GateLocation } from "./context.ts";
import { flagState, pushProblem } from "./context.ts";
import { checkBossCell } from "./reachability.ts";
import { cellText, referenceLabel, resolveReference, type ResolvedReference } from "./reference.ts";

const MAX_CANDIDATES = 6;

interface NodeLookup {
  readonly node: EventNode | null;
  readonly reason: string;
}

function sameCell(
  left: readonly [number, number] | null,
  right: readonly [number, number] | null,
): boolean {
  if (left === null || right === null) return left === right;
  return left[0] === right[0] && left[1] === right[1];
}

function locateNode(context: GateContext, resolved: ResolvedReference): NodeLookup {
  const graph = context.graph;
  if (graph === null) return { node: null, reason: "没有提供旗标图。" };
  const object = resolved.event ?? resolved.npc;
  if (object === null) return { node: null, reason: "目标不是事件或 NPC。" };
  if (object.scriptId === null) {
    return { node: null, reason: `${referenceLabel(resolved.target)}没有 scriptId。` };
  }
  const matches = graph.nodes.filter(
    (node) =>
      node.mapId === object.mapId &&
      node.entityId === object.entityId &&
      node.scriptId === object.scriptId &&
      sameCell(node.cell, object.cell),
  );
  if (matches.length === 1) {
    const node = matches[0];
    return node === undefined
      ? { node: null, reason: "旗标图节点读取失败。" }
      : { node, reason: "" };
  }
  if (matches.length === 0) {
    return {
      node: null,
      reason: `旗标图里没有${referenceLabel(resolved.target)}的脚本节点（脚本绑定缺失或脚本名对不上）。`,
    };
  }
  return {
    node: null,
    reason: `旗标图里${referenceLabel(resolved.target)}有 ${matches.length} 个节点，不能确定是哪一个。`,
  };
}

function graphIssueCandidates(graph: FlagGraph, node: EventNode): readonly string[] {
  const issues = graph.issues.filter(
    (issue) =>
      issue.mapId === node.mapId &&
      (issue.scriptName === node.scriptName || issue.objectName === node.objectName),
  );
  return issues.slice(0, MAX_CANDIDATES).map((issue) => issue.reason);
}

function warnIncompleteScript(context: GateContext, location: GateLocation, node: EventNode): void {
  if (context.graph === null) return;
  const candidates = graphIssueCandidates(context.graph, node);
  if (candidates.length === 0) return;
  pushProblem(
    context,
    "警告",
    location,
    `无法确认：${node.scriptName} 的脚本分析不完整，旗标推进可能缺效果。`,
    candidates,
  );
}

function writerText(node: EventNode): string {
  const cell = node.cell === null ? "无格" : cellText(node.cell);
  return `地图 ${node.mapId} ${cell}「${node.objectName}」${node.scriptName}`;
}

interface MissingFlags {
  readonly keys: readonly string[];
  readonly reason: string;
  readonly candidates: readonly string[];
}

function unsatisfiedPositiveFlags(path: PathCondition, context: GateContext): string[] {
  if (evaluatePath(path, flagState(context)) === "true") return [];
  switch (path.kind) {
    case "all":
    case "any":
      return path.values.flatMap((value) => unsatisfiedPositiveFlags(value, context));
    case "atom": {
      if (path.condition.kind !== "comparison") return [];
      const condition = path.condition;
      if (
        (condition.operator !== "=" && condition.operator !== "＝") ||
        condition.left.kind !== "state" ||
        condition.left.stateKind !== "flag" ||
        condition.right.kind !== "immediate" ||
        condition.right.value !== 1
      ) {
        return [];
      }
      return [flagKey(condition.left.name, condition.left.index)];
    }
    default:
      return [];
  }
}

function plannedFlagWrites(context: GateContext): ReadonlySet<string> {
  if (context.graph === null) return new Set();
  const nodes: EventNode[] = [];
  for (const segment of context.plan.segments) {
    for (const station of segment.stations) {
      const target = station.target;
      if (station.do !== "story" && station.do !== "choose" && station.do !== "boss") continue;
      const resolved = resolveReference(context.data, target, context.graph).value;
      if (resolved === null) continue;
      if (target.kind === "boss") {
        nodes.push(
          ...context.graph.nodes.filter((node) =>
            node.effects.some(
              (entry) =>
                entry.effect.kind === "battle" &&
                entry.effect.boss &&
                entry.effect.group === target.groupId,
            ),
          ),
        );
      } else {
        const node = locateNode(context, resolved).node;
        if (node !== null) nodes.push(node);
      }
    }
  }
  const writes = new Set<string>();
  for (const node of nodes) {
    for (const write of node.writes) {
      if (write.value) writes.add(flagKey(write.flag, write.index));
    }
  }
  for (const node of context.graph.nodes) {
    const keys = new Set(
      node.writes
        .filter((write) => write.value && /^ScenarioFlag\d+$/u.test(write.flag))
        .map((write) => flagKey(write.flag, write.index)),
    );
    if (keys.size === 0) continue;
    const automatic = nodes.some((planned) =>
      flagReads(planned.availability).some((read) => keys.has(flagKey(read.flag, read.index))),
    );
    if (automatic) for (const key of keys) writes.add(key);
  }
  return writes;
}

function conditionFlagState(context: GateContext, path: PathCondition): string {
  const keys = new Set(flagReads(path).map((read) => flagKey(read.flag, read.index)));
  if (keys.size === 0) return "没有可读取的旗标";
  const flags = flagState(context);
  return [...keys].map((key) => `${key}=${flags[key] ?? 0}`).join("、");
}

function missingFlags(context: GateContext, path: PathCondition): MissingFlags {
  const graph = context.graph;
  const seen = new Set<string>();
  const missing: string[] = [];
  const candidates = new Set<string>();
  for (const key of unsatisfiedPositiveFlags(path, context)) {
    if (seen.has(key)) continue;
    seen.add(key);
    const [flag, rawIndex] = key.split("[");
    const index = Number(rawIndex?.slice(0, -1));
    const writers =
      graph === null || flag === undefined || !Number.isInteger(index)
        ? []
        : eventsSettingFlag(graph, flag, index, true);
    missing.push(key);
    if (writers.length === 0) {
      candidates.add(`没有事件会设置 ${key}`);
    } else {
      for (const writer of writers.slice(0, MAX_CANDIDATES)) candidates.add(writerText(writer));
      if (writers.length > MAX_CANDIDATES) {
        candidates.add(`还有 ${writers.length - MAX_CANDIDATES} 个事件会设置 ${key}`);
      }
    }
  }
  const wanted =
    missing.length === 0
      ? "不是单独缺“旗标 = 1”，要核对 =0、≠、否定条件和非旗标状态"
      : `缺旗标 ${missing.join("、")}，把候选中能设置它的事件作为 story/choose/boss 站放在本站之前`;
  return {
    keys: missing,
    reason:
      `条件 ${formatPath(path)} 不满足（当前 ${conditionFlagState(context, path)}），${wanted}。` +
      "请调整前置剧情站的引用或先后顺序，不要发明 do，也不要用 turnBack 跳过失败站；" +
      "若当前值和顺序确实符合整个条件仍被退回，属于关口对脚本条件的解析缺口",
    candidates: [...candidates].slice(0, MAX_CANDIDATES + 2),
  };
}

function applyNodeWrites(context: GateContext, location: GateLocation, node: EventNode): void {
  let unknown = 0;
  for (const write of node.writes) {
    const truth: Truth = evaluatePath(write.path, flagState(context));
    if (truth === "true") {
      context.flags.set(flagKey(write.flag, write.index), write.value ? 1 : 0);
    } else if (truth === "unknown") {
      if (write.value && /^ScenarioFlag\d+$/u.test(write.flag)) {
        context.flags.set(flagKey(write.flag, write.index), 1);
      }
      unknown += 1;
    }
  }
  if (unknown > 0) {
    pushProblem(
      context,
      "警告",
      location,
      `无法确认：${node.scriptName} 有 ${unknown} 个旗标效果的条件未知；主线置位按该站已执行推进，其余效果没有推进。`,
    );
  }
}

function checkAvailability(
  context: GateContext,
  location: GateLocation,
  node: EventNode,
  action: PlanStationAction | null,
): Truth {
  const truth = evaluatePath(node.availability, flagState(context));
  if (truth === "true") return truth;
  if (truth === "false") {
    const missing = missingFlags(context, node.availability);
    const eventual = plannedFlagWrites(context);
    if (missing.keys.length > 0 && missing.keys.every((key) => eventual.has(key))) {
      pushProblem(
        context,
        "警告",
        location,
        `${node.scriptName} 的 ${missing.keys.join("、")} 由计划后续站或其显式自动前置设置，按完整剧情链继续核对。`,
        missing.candidates,
      );
      return "true";
    }
    pushProblem(
      context,
      action === "story" ? "退回" : "警告",
      location,
      `${node.scriptName} 现在触发不了：${missing.reason}`,
      missing.candidates,
    );
    return truth;
  }
  pushProblem(
    context,
    "警告",
    location,
    `无法确认：${node.scriptName} 的触发条件 ${formatPath(node.availability)} 有无法解析的部分。`,
  );
  return truth;
}

/** Check a story/talk/open event or NPC station, then advance flags when it can run. */
export function checkEventStation(
  context: GateContext,
  location: GateLocation,
  resolved: ResolvedReference,
): void {
  const lookup = locateNode(context, resolved);
  if (lookup.node === null) {
    pushProblem(context, "警告", location, `无法确认：${lookup.reason}`);
    return;
  }
  warnIncompleteScript(context, location, lookup.node);
  const truth = checkAvailability(context, location, lookup.node, location.action);
  if (truth === "true") applyNodeWrites(context, location, lookup.node);
}

function bossNodeText(node: EventNode, groupId: number): string {
  const cell = node.cell === null ? "无格" : cellText(node.cell);
  return `地图 ${node.mapId} ${cell}「${node.objectName}」${node.scriptName}（EncountBoss 组 ${groupId}）`;
}

/** The map object behind a flag-graph node, which carries the trigger mode fields. */
function triggerForNode(context: GateContext, node: EventNode): MapEvent | null {
  const matches = context.data.events.filter(
    (event) =>
      event.mapId === node.mapId &&
      event.entityId === node.entityId &&
      event.scriptId === node.scriptId &&
      sameCell(event.cell, node.cell),
  );
  return matches.length === 1 ? (matches[0] ?? null) : null;
}

function bossCandidates(context: GateContext, groupId: number): readonly string[] {
  const candidates = new Set<string>();
  for (const event of context.data.events) {
    if (event.encounterGroupId !== groupId) continue;
    const cell = event.cell === null ? "无格" : cellText(event.cell);
    candidates.add(`地图 ${event.mapId} ${cell}「${event.name}」有遇敌组 ${groupId}`);
  }
  const graph = context.graph;
  if (graph !== null) {
    for (const node of graph.nodes) {
      for (const effect of node.effects) {
        if (effect.effect.kind !== "battle" || !effect.effect.boss) continue;
        const group = effect.effect.group;
        if (group === undefined) continue;
        candidates.add(bossNodeText(node, group));
      }
    }
  }
  return [...candidates].slice(0, MAX_CANDIDATES + 2);
}

interface BossCandidate {
  readonly node: EventNode;
  readonly truth: Truth;
  readonly cell: ReturnType<typeof checkBossCell>;
}

/**
 * BossReference must name an existing encounter group and that group must be triggered by a
 * bound `EncountBoss` effect. A boss battle is stepped on, so its own cell must be standable.
 */
export function checkBossStation(
  context: GateContext,
  location: GateLocation,
  resolved: ResolvedReference,
  applyWrites: boolean,
): void {
  const group = resolved.boss;
  if (group === null) return;
  if (context.graph === null) {
    pushProblem(
      context,
      "警告",
      location,
      `无法确认：没有提供旗标图，不知道遇敌组 ${group.groupId} 是否由 EncountBoss 事件触发（遇敌组本身存在）。`,
    );
    return;
  }
  const nodes = context.graph.nodes.filter((node) =>
    node.effects.some(
      (effect) =>
        effect.effect.kind === "battle" &&
        effect.effect.boss &&
        effect.effect.group === group.groupId,
    ),
  );
  if (nodes.length === 0) {
    pushProblem(
      context,
      "退回",
      location,
      `遇敌组 ${group.groupId} 存在，但没有任何事件用 EncountBoss 触发它；不能当首领站。`,
      bossCandidates(context, group.groupId),
    );
    return;
  }
  const evaluated: BossCandidate[] = nodes.map((node) => ({
    node,
    truth: evaluatePath(node.availability, flagState(context)),
    cell: checkBossCell(context, node.mapId, node.cell, triggerForNode(context, node)),
  }));
  const cellBlocked = evaluated.filter((candidate) => candidate.cell.reachable === false);
  const feasible = evaluated.filter(
    (candidate) => candidate.truth !== "false" && candidate.cell.reachable !== false,
  );
  if (feasible.length === 0) {
    const conditionBlocked = evaluated.filter((candidate) => candidate.truth === "false");
    if (conditionBlocked.length > 0) {
      const first = conditionBlocked[0];
      const missing = first === undefined ? null : missingFlags(context, first.node.availability);
      pushProblem(
        context,
        "退回",
        location,
        `首领事件 ${first?.node.scriptName ?? ""} 的条件不满足${missing === null ? "。" : `：${missing.reason}`}`,
        missing?.candidates ?? bossCandidates(context, group.groupId),
      );
      return;
    }
    const first = cellBlocked[0];
    pushProblem(
      context,
      "退回",
      location,
      `首领事件 ${first?.node.scriptName ?? ""} 的格子站不上去：${first?.cell.reason ?? "碰撞数据不可用。"}`,
      cellBlocked.flatMap((candidate) => candidate.cell.candidates).slice(0, MAX_CANDIDATES),
    );
    return;
  }
  const unknown = feasible.filter(
    (candidate) => candidate.truth === "unknown" || candidate.cell.reachable === null,
  );
  if (unknown.length > 0) {
    pushProblem(
      context,
      "警告",
      location,
      `无法确认：首领事件 ${unknown[0]?.node.scriptName ?? ""} 的条件或格子不完整。`,
    );
  }
  if (!applyWrites) return;
  const first = feasible[0];
  if (first?.truth === "true") {
    applyNodeWrites(context, location, first.node);
  }
}

interface SelectionSites {
  readonly names: readonly { readonly name: string; readonly index: number }[];
  readonly values: readonly number[];
}

interface MutableSelectionSites {
  readonly names: { name: string; index: number }[];
  readonly values: number[];
}

function collectSelection(path: PathCondition, sites: MutableSelectionSites): void {
  switch (path.kind) {
    case "always":
    case "unknown":
      return;
    case "not":
      collectSelection(path.value, sites);
      return;
    case "all":
    case "any":
      for (const value of path.values) collectSelection(value, sites);
      return;
    case "atom": {
      if (path.condition.kind !== "comparison") return;
      const sides = [path.condition.left, path.condition.right];
      for (const [index, side] of sides.entries()) {
        if (side.kind !== "state" || side.stateKind !== "selection") continue;
        const other = sides[index === 0 ? 1 : 0];
        sites.names.push({ name: side.name, index: side.index });
        if (other?.kind === "immediate") sites.values.push(other.value);
      }
    }
  }
}

function selectionSites(node: EventNode): SelectionSites {
  const sites: MutableSelectionSites = { names: [], values: [] };
  for (const effect of node.effects) collectSelection(effect.path, sites);
  for (const read of node.reads) collectSelection(read.path, sites);
  return {
    names: [
      ...new Map(sites.names.map((entry) => [flagKey(entry.name, entry.index), entry])).values(),
    ],
    values: [...new Set(sites.values)].sort((left, right) => left - right),
  };
}

function optionCandidates(options: readonly number[]): readonly string[] {
  return options.length === 0
    ? ["脚本里没读出选项序号"]
    : [`脚本里的选项序号：${options.join("、")}`];
}

/** A choose station must land on a real Select plus at least one MessageSelection branch. */
export function checkChoiceStation(
  context: GateContext,
  location: GateLocation,
  resolved: ResolvedReference,
  choose: number | string | undefined,
): void {
  const lookup = locateNode(context, resolved);
  if (lookup.node === null) {
    pushProblem(context, "警告", location, `无法确认：${lookup.reason}`);
    return;
  }
  const node = lookup.node;
  warnIncompleteScript(context, location, node);
  const choices = node.effects.filter((effect) => effect.effect.kind === "choice");
  if (choices.length === 0) {
    pushProblem(context, "退回", location, `${node.scriptName} 里没有 Select，选项站没有可选项。`);
    return;
  }
  // Select(0) or omitted mode is the engine's ordinary 2-option yes/no prompt (0/1). Scripts
  // often branch only on `MessageSelection == 1` and fall through for 0, so `sites.values` alone
  // omits 0 (e.g. FF5 map 31 `sc_npc_20011_1_1`).
  const mode = choices.reduce((largest, effect) => {
    if (effect.effect.kind !== "choice") return largest;
    const count =
      effect.effect.mode === undefined || effect.effect.mode === 0 ? 2 : effect.effect.mode;
    return Math.max(largest, count);
  }, 0);
  const sites = selectionSites(node);
  const allowed = mode > 0 ? Array.from({ length: mode }, (_, index) => index) : [...sites.values];
  if (sites.names.length === 0) {
    pushProblem(
      context,
      "退回",
      location,
      `${node.scriptName} 有 Select，但找不到 MessageSelection 分支，选项落点无法确定。`,
      optionCandidates(allowed),
    );
    return;
  }
  const truth = checkAvailability(context, location, node, location.action);
  if (truth === "false") return;
  if (typeof choose === "number") {
    if (!Number.isInteger(choose) || (allowed.length > 0 && !allowed.includes(choose))) {
      pushProblem(
        context,
        "退回",
        location,
        `选项序号 ${choose} 不在 ${node.scriptName} 的 Select 分支里。`,
        optionCandidates(allowed),
      );
      return;
    }
    for (const site of sites.names) {
      context.flags.set(flagKey(site.name, site.index), choose);
    }
  } else if (typeof choose === "string") {
    pushProblem(
      context,
      "警告",
      location,
      `无法确认：脚本里没有选项文字，核对不了「${choose}」；只确认了 ${node.scriptName} 有 Select 和分支。`,
      optionCandidates(allowed),
    );
  } else {
    pushProblem(context, "警告", location, "无法确认：选项站没有写 choose。");
  }
  if (truth === "true") applyNodeWrites(context, location, node);
}
