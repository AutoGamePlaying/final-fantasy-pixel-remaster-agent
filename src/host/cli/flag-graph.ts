/** Inspect map-object bindings, event effects, layer conditions and flag producers in Chinese. */

import { byKey } from "../../shared/index.ts";
import {
  eventsSettingFlag,
  findEvents,
  formatPath,
  loadFlagGraph,
  queryEvents,
  triggerableEvents,
  type EventEffect,
  type EventNode,
  type FlagGraph,
  type FlagState,
  type PathCondition,
  type ValueOperand,
} from "../../data/index.ts";

interface Arguments {
  readonly game: string;
  readonly mapId?: number;
  readonly event?: string;
  readonly flag?: { readonly name: string; readonly index: number };
  readonly layers: boolean;
  readonly state: FlagState;
}

async function main(): Promise<void> {
  const args = parseArguments(process.argv.slice(2));
  const graph = await loadFlagGraph(args.game);
  if (args.layers) {
    if (args.mapId === undefined) throw new Error("--layers 必须同时指定 --map <地图号>");
    printLayers(graph, args.mapId);
    return;
  }
  if (args.flag) {
    const nodes = eventsSettingFlag(graph, args.flag.name, args.flag.index);
    console.log(`设置 ${args.flag.name}[${args.flag.index}] 的事件：${nodes.length} 个`);
    for (const node of nodes) printNode(node, true);
    return;
  }
  if (args.mapId !== undefined || args.event !== undefined) {
    const selector = eventSelector(args.event);
    const nodes = findEvents(graph, { mapId: args.mapId, ...selector });
    console.log(`匹配事件：${nodes.length} 个`);
    for (const node of nodes) printNode(node, true);
    printIssues(graph, args.mapId);
    return;
  }
  console.log(
    `事件节点：${graph.nodes.length}，旗标依赖边：${graph.edges.length}，绑定问题：${graph.issues.length}`,
  );
  const sites = graph.layerStats.reduce((sum, stat) => sum + stat.sites, 0);
  const solved = graph.layerStats.reduce((sum, stat) => sum + stat.solved, 0);
  console.log(`主脚本 SetEntities 条件：${solved}/${sites} 个已求出`);
  if (Object.keys(args.state).length > 0) {
    const available = triggerableEvents(graph, args.state);
    console.log(`当前旗标下可触发：${available.length} 个`);
    for (const result of available) printNode(result.node, true);
    const unreachable = queryEvents(graph, args.state).filter(
      (result) => result.availability === "unknown",
    );
    console.log(`条件未知、不能判定可触发：${unreachable.length} 个`);
  }
}

function printLayers(graph: FlagGraph, mapId: number): void {
  const binding = graph.bindings.find((candidate) => candidate.map.id === mapId);
  if (!binding) throw new Error(`找不到地图 ${mapId}`);
  console.log(
    `地图 ${mapId} ${binding.map.name}：${binding.mainScript?.file.location ?? "主脚本未绑定"}`,
  );
  console.log(`  事件层 ${binding.layers.length} 个：`);
  for (const layer of binding.layers) {
    console.log(`    ${layer.layer} @${layer.instructionIndex}：${pathText(layer.path)}`);
  }
  console.log(`  显隐指令 ${binding.puppets.length} 个：`);
  for (const puppet of binding.puppets) {
    console.log(
      `    ${puppet.visible ? "显示" : "隐藏"} @${puppet.instructionIndex}（段 ${puppet.segment}）：${pathText(puppet.path)}`,
    );
  }
  for (const issue of binding.issues) console.log(`  问题：${issue.reason}`);
}

function printNode(node: EventNode, detailed: boolean): void {
  const cell = node.cell ? `(${node.cell.join(",")})` : "无固定格";
  console.log(`${node.id}：地图 ${node.mapId} ${cell} ${node.objectName}，脚本 ${node.scriptName}`);
  console.log(
    `  类型：${nodeTypeLabel(node.objectKind)}，层：${node.layer ?? "无"}，位置：${node.scriptLocation}`,
  );
  console.log(`  可触发条件：${pathText(node.availability)}`);
  console.log(
    `  写旗标：${node.writes.map((write) => `${write.flag}[${write.index}]=${write.value ? 1 : 0}`).join("，") || "无"}`,
  );
  if (!detailed) return;
  for (const effect of node.effects) printEffect(effect);
}

function pathText(path: PathCondition): string {
  const text = formatPath(path);
  return text.length <= 240 ? text : `${text.slice(0, 240)}……`;
}

function printEffect(event: EventEffect): void {
  const prefix = `  效果 ${event.scriptName}#${event.instructionIndex}${event.afterBattle ? "（战后）" : ""}`;
  console.log(`${prefix}：${formatEffect(event.effect)}；条件 ${pathText(event.path)}`);
}

function formatEffect(effect: EventEffect["effect"]): string {
  switch (effect.kind) {
    case "flag-write":
      return `写旗标 ${operandText(effect.flag)}=${effect.value ? 1 : 0}`;
    case "variable-write":
      return `写变量 ${operandText(effect.variable)} ${effect.operator} ${operandText(effect.value)}`;
    case "map-change":
      return `换图 ${effect.mapId ?? "?"} 到达点 ${effect.arrivalPoint ?? "?"}${effect.continuation ? `，接续 ${effect.continuation}` : ""}`;
    case "battle":
      return `${effect.boss ? "首领战" : "战斗"} ${effect.group ?? "?"}${effect.continuation ? `，战后接续 ${effect.continuation}` : ""}`;
    case "item":
      return `道具${itemOperation(effect.operation)} ${effect.itemId ?? "?"}，数量 ${effect.quantity ?? 1}`;
    case "entity":
      return `实体${entityOperation(effect.operation)} ${entityTarget(effect.target)}`;
    case "choice":
      return `选项 模式 ${effect.mode ?? "?"} 默认 ${effect.defaultChoice ?? "?"}`;
    case "timer":
      return `计时器${timerOperation(effect.operation)} ${effect.seconds ?? "?"} 秒${effect.script ? `，接续 ${effect.script}` : ""}`;
    case "script-change":
      return `改脚本 ${effect.script ?? "?"}${effect.onTrigger ? "（触发时）" : ""}`;
    case "sys-call":
      return `引擎调用 ${effect.name}（${sysCallKind(effect.meaning.kind)}）`;
    case "state-change":
      return `其他状态 ${effect.operation}`;
    case "message":
      return `对话 ${effect.key}${effect.funfare ? "（Funfare）" : ""}`;
    case "unknown":
      return `未知指令 ${effect.mnemonic}（${effect.reason}）`;
  }
}

function operandText(operand: ValueOperand): string {
  if (operand.kind === "immediate") return String(operand.value);
  if (operand.kind === "state") return `${operand.name}[${operand.index}]`;
  return operand.name;
}

function entityTarget(
  target: Extract<EventEffect["effect"], { kind: "entity" }>["target"],
): string {
  switch (target.kind) {
    case "layer":
      return `层 ${target.name}`;
    case "unknown":
      return `未知（${target.reason}）`;
    case "player":
      return "玩家";
    case "puppet":
      return "实体子程序";
    case "mob":
      return "怪物";
  }
}

function entityOperation(
  operation: Extract<EventEffect["effect"], { kind: "entity" }>["operation"],
): string {
  return { show: "显示", hide: "隐藏", "activate-layer": "切换层", restore: "恢复" }[operation];
}

function itemOperation(
  operation: Extract<EventEffect["effect"], { kind: "item" }>["operation"],
): string {
  return { get: "获得", treasure: "宝箱", use: "使用", remove: "失去" }[operation];
}

function timerOperation(
  operation: Extract<EventEffect["effect"], { kind: "timer" }>["operation"],
): string {
  return { set: "设置", finish: "结束", reset: "重置" }[operation];
}

function sysCallKind(
  kind: Extract<EventEffect["effect"], { kind: "sys-call" }>["meaning"]["kind"],
): string {
  switch (kind) {
    case "party":
      return "队伍";
    case "job-unlock":
      return "职业开放";
    case "vehicle":
      return "载具";
    case "battle-result":
      return "战斗结果";
    case "name-input":
      return "姓名输入";
    case "leader-change":
      return "换队长";
    case "shop":
      return "商店";
    case "tutorial":
      return "教程";
    case "bestiary":
      return "图鉴";
    case "party-save":
      return "队伍保存";
    case "party-restore":
      return "队伍恢复";
    case "presentation":
      return "表现";
    case "unknown":
      return "未知";
  }
}

function nodeTypeLabel(kind: EventNode["objectKind"]): string {
  return { event: "事件", npc: "NPC", exit: "出口" }[kind];
}

function eventSelector(event: string | undefined): { scriptName?: string; eventId?: string } {
  if (event === undefined) return {};
  return /^\d+:/u.test(event) ? { eventId: event } : { scriptName: event };
}

function printIssues(graph: FlagGraph, mapId: number | undefined): void {
  const issues = graph.issues.filter((issue) => mapId === undefined || issue.mapId === mapId);
  if (issues.length === 0) return;
  console.log(`绑定问题：${issues.length} 个`);
  for (const issue of issues.slice(0, 20)) console.log(`  ${issue.mapId}：${issue.reason}`);
  if (issues.length > 20) console.log(`  ……另有 ${issues.length - 20} 个未展开`);
}

function parseArguments(argv: readonly string[]): Arguments {
  const game = argv[0];
  if (!game || game.startsWith("--")) {
    throw new Error(
      "用法：node src/host/cli/flag-graph.ts <ffN> [--map 地图号] [--event 脚本名或事件ID] [--layers] [--flag 旗标:位号] [--set '旗标[位号]=值']",
    );
  }
  byKey(game);
  let mapId: number | undefined;
  let event: string | undefined;
  let flag: Arguments["flag"];
  let layers = false;
  const state: Record<string, number> = {};
  for (let index = 1; index < argv.length; index += 1) {
    const argument = argv[index];
    const value = argv[index + 1];
    if (argument === "--layers") {
      layers = true;
    } else if (argument === "--map" && value) {
      mapId = Number(value);
      if (!Number.isInteger(mapId)) throw new Error("--map 必须是整数");
      index += 1;
    } else if (argument === "--event" && value) {
      event = value;
      index += 1;
    } else if (argument === "--flag" && value) {
      const match = /^([^:]+):(\d+)$/u.exec(value);
      if (!match) throw new Error("--flag 格式应为 ScenarioFlag1:29");
      flag = { name: match[1] ?? "", index: Number(match[2]) };
      index += 1;
    } else if (argument === "--set" && value) {
      const match = /^(.+\[\d+\])=(-?\d+)$/u.exec(value);
      if (!match) throw new Error("--set 格式应为 ScenarioFlag1[3]=1");
      state[match[1] ?? ""] = Number(match[2]);
      index += 1;
    } else {
      throw new Error(`不认识或不完整的参数 ${argument ?? ""}`);
    }
  }
  return { game, mapId, event, flag, layers, state };
}

await main().catch((error: unknown) => {
  console.error(error instanceof Error ? error.message : String(error));
  process.exitCode = 1;
});
