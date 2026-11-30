/** Final chapter-goal verification against the ending event's writes and live scenario flags. */

import { flagGraphNodes, flagKey, type EventFlagWrite } from "../data/index.ts";
import { parseScenarioFlags, type ScenarioFlags } from "../io/index.ts";
import type { GameIO } from "../io/types.ts";
import type { ChapterPlan } from "./plan/index.ts";
import type { RunnerContext } from "./station/index.ts";

export type ChapterGoalCheck =
  | { readonly status: "met"; readonly detail: string }
  | { readonly status: "unmet" | "unavailable"; readonly detail: string };

function errorText(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

async function readScenarioFlags(io: GameIO): Promise<ScenarioFlags> {
  return parseScenarioFlags(await io.query("scenarioflags"));
}

function expectedWrites(plan: ChapterPlan, context: RunnerContext): EventFlagWrite[] {
  const end = plan.endEvent;
  if (end === undefined || context.graph === null || context.graph === undefined) return [];
  const nodes = flagGraphNodes(context.graph, end);
  if (nodes.length !== 1) return [];
  const writes = new Map<string, EventFlagWrite>();
  for (const write of nodes[0]?.writes ?? []) {
    if (write.value) writes.set(flagKey(write.flag, write.index), write);
  }
  return [...writes.values()];
}

/**
 * Completion is never inferred from station statuses alone. Missing graph data, an unsupported
 * bridge query and an unreadable flag are all “unavailable”, not a successful verification.
 */
export async function verifyChapterGoal(
  context: RunnerContext,
  plan: ChapterPlan,
): Promise<ChapterGoalCheck> {
  const end = plan.endEvent;
  if (end === undefined) return { status: "unavailable", detail: "计划没有写 endEvent" };
  if (context.graph === null || context.graph === undefined) {
    return { status: "unavailable", detail: "没有旗标图" };
  }
  const endNodes = flagGraphNodes(context.graph, end);
  if (endNodes.length !== 1) {
    return {
      status: "unavailable",
      detail: `收尾事件在旗标图里对应 ${endNodes.length} 个节点`,
    };
  }
  const expected = expectedWrites(plan, context);
  if (expected.length === 0) {
    return { status: "unavailable", detail: "收尾事件没有可核对的置位旗标" };
  }
  let current: ScenarioFlags;
  try {
    current = await readScenarioFlags(context.io);
  } catch (error) {
    return { status: "unavailable", detail: `读 scenarioflags 失败：${errorText(error)}` };
  }
  if (!current.ready) {
    return { status: "unavailable", detail: "scenarioflags 尚未就绪或旧版桥插件不支持" };
  }
  const missing: string[] = [];
  const unreadable: string[] = [];
  for (const write of expected) {
    const key = flagKey(write.flag, write.index);
    const value = current.flags[key];
    if (value === undefined) unreadable.push(key);
    else if (value !== 1) missing.push(`${key}（当前 ${value}）`);
  }
  const name = endNodes[0]?.objectName ?? "收尾事件";
  if (unreadable.length > 0) {
    return { status: "unavailable", detail: `scenarioflags 没有返回 ${unreadable.join("、")}` };
  }
  if (missing.length > 0) {
    return {
      status: "unmet",
      detail: `「${name}」应置位的 ${missing.join("、")} 未置位`,
    };
  }
  return {
    status: "met",
    detail: `「${name}」的 ${expected.map((write) => flagKey(write.flag, write.index)).join("、")} 已置位`,
  };
}
