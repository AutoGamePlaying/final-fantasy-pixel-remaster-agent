/** Chapter-ending reference and main-story coverage checks for the data-backed submit gate. */

import {
  flagGraphNodes,
  requiredStoryEvents,
  type EventNode,
  type RequiredStoryEvent,
} from "../../data/index.ts";
import type { ChapterPlan, EventReference, PlanStation } from "../../runner/index.ts";
import { chapterLocation, pushProblem, type GateContext } from "./context.ts";
import { checkReferenceReachability } from "./reachability.ts";
import { referenceLabel, resolveReference } from "./reference.ts";

function eventText(node: EventNode, required: RequiredStoryEvent): string {
  const file = node.layer === null ? "无事件层" : `${node.layer}.json`;
  return (
    `地图 ${node.mapId} ${file}#${node.entityId ?? "?"}「${node.objectName}」` +
    `（${required.flag}[${required.index}]）`
  );
}

function sameNode(node: EventNode, target: EventReference): boolean {
  const layer = target.file.endsWith(".json") ? target.file.slice(0, -5) : target.file;
  return node.mapId === target.mapId && node.entityId === target.entityId && node.layer === layer;
}

function stationCovers(station: PlanStation, required: RequiredStoryEvent): boolean {
  const target = station.target;
  if ((station.do === "story" || station.do === "choose") && target.kind === "event") {
    return (
      required.nodes.some((node) => sameNode(node, target)) ||
      required.automaticBefore.some((node) => sameNode(node, target))
    );
  }
  if (station.do === "boss" && target.kind === "boss") {
    return required.nodes.some((node) =>
      node.effects.some(
        (entry) =>
          entry.effect.kind === "battle" &&
          entry.effect.boss &&
          entry.effect.group === target.groupId,
      ),
    );
  }
  return false;
}

function plannedStations(plan: ChapterPlan): readonly PlanStation[] {
  return plan.segments.flatMap((segment) => segment.stations);
}

/** Every required story-flag group needs one matching story/choice station (or its boss station). */
export function checkRequiredStory(context: GateContext): void {
  const end = context.plan.endEvent;
  if (end === undefined) return;
  const location = chapterLocation(`endEvent ${referenceLabel(end)}`);
  const resolved = resolveReference(context.data, end, context.graph);
  if (resolved.value === null) {
    pushProblem(context, "退回", location, `收尾事件引用解析不了：${resolved.reason}`);
    return;
  }
  checkReferenceReachability(context, location, resolved.value);
  if (context.graph === null) {
    pushProblem(context, "警告", location, "无法确认必经剧情：没有提供旗标图。");
    return;
  }
  const hasStoryFlags = context.graph.nodes.some((node) =>
    node.writes.some((write) => /^ScenarioFlag\d+$/u.test(write.flag)),
  );
  if (!hasStoryFlags) return;
  const endNodes = flagGraphNodes(context.graph, end);
  const endNode = endNodes[0];
  if (endNodes.length !== 1 || endNode === undefined) {
    pushProblem(
      context,
      "警告",
      location,
      `无法确认必经剧情：收尾引用在旗标图里对应 ${endNodes.length} 个节点。`,
    );
    return;
  }
  const required = requiredStoryEvents(context.graph, endNode, context.initialFlags);
  for (const issue of required.issues) {
    pushProblem(context, "警告", location, `无法完整确认必经剧情：${issue}。`);
  }
  const stations = plannedStations(context.plan);
  for (const event of required.events) {
    if (stations.some((station) => stationCovers(station, event))) continue;
    const node = event.nodes[0];
    if (node === undefined) continue;
    pushProblem(
      context,
      "退回",
      location,
      `必经剧情缺少对应的剧情站或选项站：${eventText(node, event)}。` +
        "给该事件补 do=story 站；有剧情选项就写 do=choose 和 choose，并放在 endEvent 之前。" +
        "候选列出的是同旗标的其他可引用事件，可替换 target，不要发明动作",
      event.nodes.slice(1).map((alternative) => eventText(alternative, event)),
    );
  }
}
