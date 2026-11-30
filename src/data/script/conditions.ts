/** Three-valued flag conditions and the object format used by flag-graph queries. */

import type { EntityCondition } from "../export/index.ts";
import { atom, type Condition, type PathCondition, type ValueOperand } from "./cfg.ts";

export type FlagState = Readonly<Record<string, number>>;
export type Truth = "true" | "false" | "unknown";

export function flagKey(flag: string, index: number): string {
  return `${flag}[${index}]`;
}

export function conditionOfEntity(condition: EntityCondition): PathCondition {
  return atom({
    kind: "comparison",
    left: { kind: "state", stateKind: "flag", name: condition.flag, index: condition.index },
    operator: "＝",
    right: { kind: "immediate", value: condition.value },
  });
}

export function evaluatePath(path: PathCondition, flags: FlagState): Truth {
  switch (path.kind) {
    case "always":
      return "true";
    case "unknown":
      return "unknown";
    case "not":
      return invert(evaluatePath(path.value, flags));
    case "all":
      return evaluateAll(path.values, flags);
    case "any":
      return evaluateAny(path.values, flags);
    case "atom":
      return evaluateCondition(path.condition, flags);
  }
}

export function flagReads(path: PathCondition): { flag: string; index: number }[] {
  switch (path.kind) {
    case "always":
    case "unknown":
      return [];
    case "not":
      return flagReads(path.value);
    case "all":
    case "any":
      return path.values.flatMap(flagReads);
    case "atom":
      if (path.condition.kind !== "comparison") return [];
      return [path.condition.left, path.condition.right].flatMap(flagOperand);
  }
}

export function formatFlagState(flags: FlagState): string {
  return Object.entries(flags)
    .sort(([left], [right]) => left.localeCompare(right))
    .map(([key, value]) => `${key}=${value}`)
    .join("，");
}

export function formatPath(path: PathCondition): string {
  switch (path.kind) {
    case "always":
      return "无条件";
    case "unknown":
      return `未知（${path.reason}）`;
    case "not":
      return `非（${formatPath(path.value)}）`;
    case "all":
      return path.values.map((value) => `（${formatPath(value)}）`).join(" 且 ");
    case "any":
      return path.values.map((value) => `（${formatPath(value)}）`).join(" 或 ");
    case "atom":
      return formatCondition(path.condition);
  }
}

function evaluateCondition(condition: Condition, flags: FlagState): Truth {
  if (condition.kind !== "comparison") return "unknown";
  const left = operandValue(condition.left, flags);
  const right = operandValue(condition.right, flags);
  if (left === null || right === null) return "unknown";
  const operator = condition.operator;
  if (operator === "＝" || operator === "=") return booleanTruth(left === right);
  if (operator === "≠" || operator === "!=") return booleanTruth(left !== right);
  if (operator === "＜" || operator === "<") return booleanTruth(left < right);
  if (operator === "＞" || operator === ">") return booleanTruth(left > right);
  if (operator === "≤" || operator === "<=") return booleanTruth(left <= right);
  if (operator === "≥" || operator === ">=") return booleanTruth(left >= right);
  return "unknown";
}

function formatCondition(condition: Condition): string {
  if (condition.kind === "comparison") {
    return `${formatOperand(condition.left)} ${condition.operator} ${formatOperand(condition.right)}`;
  }
  if (condition.kind === "player-direction") return `玩家朝向分支 ${condition.targetSlot}`;
  if (condition.kind === "entity-active") {
    return `实体 ${condition.entityId} 活动状态=${condition.active}`;
  }
  if (condition.kind === "leader") return `队长=${condition.leaderId}`;
  if (condition.kind === "original-audio-type") return "原声音频分支";
  return `未知条件（${condition.reason}）`;
}

function formatOperand(operand: ValueOperand): string {
  if (operand.kind === "immediate") return String(operand.value);
  if (operand.kind === "state") return flagKey(operand.name, operand.index);
  return `未知操作数 ${operand.name}`;
}

function operandValue(operand: ValueOperand, flags: FlagState): number | null {
  if (operand.kind === "immediate") return operand.value;
  if (operand.kind !== "state" || operand.stateKind !== "flag") return null;
  return flags[flagKey(operand.name, operand.index)] ?? null;
}

function flagOperand(operand: ValueOperand): { flag: string; index: number }[] {
  return operand.kind === "state" && operand.stateKind === "flag"
    ? [{ flag: operand.name, index: operand.index }]
    : [];
}

function evaluateAll(values: readonly PathCondition[], flags: FlagState): Truth {
  let unknown = false;
  for (const value of values) {
    const result = evaluatePath(value, flags);
    if (result === "false") return "false";
    if (result === "unknown") unknown = true;
  }
  return unknown ? "unknown" : "true";
}

function evaluateAny(values: readonly PathCondition[], flags: FlagState): Truth {
  let unknown = false;
  for (const value of values) {
    const result = evaluatePath(value, flags);
    if (result === "true") return "true";
    if (result === "unknown") unknown = true;
  }
  return unknown ? "unknown" : "false";
}

function invert(value: Truth): Truth {
  return value === "true" ? "false" : value === "false" ? "true" : "unknown";
}

function booleanTruth(value: boolean): Truth {
  return value ? "true" : "false";
}
