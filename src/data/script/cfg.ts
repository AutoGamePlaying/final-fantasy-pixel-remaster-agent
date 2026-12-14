/**
 * Control-flow graph and path-condition primitives for script IR. Local jumps use instruction
 * indices; battle, timer, and script changes are external edges and are never inlined implicitly.
 */

import { integerOperand, stringOperand, type Script, type ScriptInstruction } from "./ir.ts";

export type StateKind = "flag" | "variable" | "selection" | "unknown";

export type ValueOperand =
  | { readonly kind: "immediate"; readonly value: number }
  | {
      readonly kind: "state";
      readonly stateKind: StateKind;
      readonly name: string;
      readonly index: number;
    }
  | { readonly kind: "unknown"; readonly name: string };

export type Condition =
  | {
      readonly kind: "comparison";
      readonly left: ValueOperand;
      readonly operator: string;
      readonly right: ValueOperand;
    }
  | { readonly kind: "player-direction"; readonly targetSlot: number }
  | { readonly kind: "entity-active"; readonly entityId: number; readonly active: number }
  | { readonly kind: "leader"; readonly leaderId: number }
  | { readonly kind: "original-audio-type" }
  | { readonly kind: "unknown"; readonly reason: string };

export type PathCondition =
  | { readonly kind: "always" }
  | { readonly kind: "atom"; readonly condition: Condition }
  | { readonly kind: "not"; readonly value: PathCondition }
  | { readonly kind: "all" | "any"; readonly values: readonly PathCondition[] }
  | { readonly kind: "unknown"; readonly reason: string };

export type ControlFlowEdgeKind =
  | "next"
  | "jump"
  | "branch"
  | "call"
  | "return"
  | "exit"
  | "change-script"
  | "trigger-script-change"
  | "battle-continuation"
  | "timer"
  | "unknown";

export interface ControlFlowEdge {
  readonly from: number;
  readonly kind: ControlFlowEdgeKind;
  readonly to?: number;
  readonly condition?: PathCondition;
  readonly script?: string;
  readonly returnTo?: number;
  readonly asynchronous?: boolean;
}

export interface ControlFlowIssue {
  readonly instructionIndex: number;
  readonly kind: "invalid-target" | "missing-target" | "dynamic-target";
  readonly reason: string;
}

export interface ControlFlow {
  readonly edges: readonly ControlFlowEdge[];
  readonly issues: readonly ControlFlowIssue[];
}

export const ALWAYS: PathCondition = { kind: "always" };

export function atom(condition: Condition): PathCondition {
  return { kind: "atom", condition };
}

export function negate(value: PathCondition): PathCondition {
  if (value.kind === "not") return value.value;
  return { kind: "not", value };
}

export function allConditions(values: readonly PathCondition[]): PathCondition {
  const flattened = values.flatMap((value) => (value.kind === "all" ? value.values : [value]));
  const unique = uniqueConditions(flattened.filter((value) => value.kind !== "always"));
  if (unique.length === 0) return ALWAYS;
  if (unique.length === 1) return unique[0] ?? ALWAYS;
  return { kind: "all", values: unique };
}

export function anyConditions(values: readonly PathCondition[]): PathCondition {
  const flattened = values.flatMap((value) => (value.kind === "any" ? value.values : [value]));
  if (flattened.some((value) => value.kind === "always")) return ALWAYS;
  const unique = uniqueConditions(flattened);
  if (unique.length === 0) return ALWAYS;
  if (unique.length === 1) return unique[0] ?? ALWAYS;
  return { kind: "any", values: unique };
}

export function buildControlFlow(script: Script): ControlFlow {
  const edges: ControlFlowEdge[] = [];
  const issues: ControlFlowIssue[] = [];
  const localTargets = branchJumpTargets(script);
  for (const instruction of script.instructions) {
    const index = instruction.index;
    const next = index + 1 < script.instructions.length ? index + 1 : undefined;
    switch (instruction.mnemonic) {
      case "Branch":
      case "BranchByLeader":
      case "BranchByEntityActive":
      case "BranchByOriginalAudioType":
        addBinaryBranch(script, instruction, next, edges, issues);
        break;
      case "BranchByPlayerDirection":
        addDirectionBranches(script, instruction, next, edges, issues);
        break;
      case "Jump":
        addLocalEdge(script, instruction, integerOperand(instruction, 0), "jump", edges, issues);
        break;
      case "Call":
        addLocalEdge(
          script,
          instruction,
          integerOperand(instruction, 0),
          "call",
          edges,
          issues,
          next,
        );
        break;
      case "Return":
        edges.push({ from: index, kind: "return" });
        break;
      case "Exit":
      case "GoToTitle":
      case "ShowHelpAndExit":
        edges.push({ from: index, kind: "exit" });
        break;
      case "ChangeMap":
        // 12-15 (task 110): in FFPR scripts, ChangeMap ends the current script; 91 FF5 scripts
        // (e.g. sc_20020_to_world, sc_20050_to_20051_1) place the next branch label directly
        // after ChangeMap without Exit. Do not fall through into another branch/jump target.
        if (next !== undefined && localTargets.has(next)) {
          edges.push({ from: index, kind: "exit" });
        } else {
          addNext(next, index, edges);
        }
        break;
      case "ChangeScript":
        addExternalEdge(instruction, "change-script", edges, issues);
        addNext(next, index, edges);
        break;
      case "ChangeScriptAtOnTrigger":
        edges.push({ from: index, kind: "trigger-script-change", asynchronous: true });
        issues.push({
          instructionIndex: index,
          kind: "dynamic-target",
          reason: "ChangeScriptAtOnTrigger 的目标要由触发对象绑定确定",
        });
        addNext(next, index, edges);
        break;
      case "Encount":
      case "EncountBoss":
        addExternalEdge(instruction, "battle-continuation", edges, issues, false, true);
        addNext(next, index, edges);
        break;
      case "SetTimer":
        addExternalEdge(instruction, "timer", edges, issues, true);
        addNext(next, index, edges);
        break;
      default:
        addNext(next, index, edges);
        break;
    }
  }
  return { edges, issues };
}

export function conditionOf(instruction: ScriptInstruction): PathCondition {
  switch (instruction.mnemonic) {
    case "Branch":
      return atom(comparisonCondition(instruction));
    case "BranchByLeader": {
      const leaderId = integerOperand(instruction, 0);
      return leaderId === undefined
        ? unknownCondition("BranchByLeader 缺少队长编号")
        : atom({ kind: "leader", leaderId });
    }
    case "BranchByEntityActive": {
      const entityId = integerOperand(instruction, 0);
      const active = integerOperand(instruction, 1);
      return entityId === undefined || active === undefined
        ? unknownCondition("BranchByEntityActive 缺少实体编号或状态值")
        : atom({ kind: "entity-active", entityId, active });
    }
    case "BranchByOriginalAudioType":
      return atom({ kind: "original-audio-type" });
    default:
      return unknownCondition(`${instruction.mnemonic} 不是二元条件分支`);
  }
}

function addBinaryBranch(
  script: Script,
  instruction: ScriptInstruction,
  next: number | undefined,
  edges: ControlFlowEdge[],
  issues: ControlFlowIssue[],
): void {
  const targetIndex =
    instruction.mnemonic === "Branch"
      ? 2
      : instruction.mnemonic === "BranchByOriginalAudioType"
        ? 0
        : instruction.mnemonic === "BranchByLeader"
          ? 1
          : 2;
  const condition = conditionOf(instruction);
  addLocalEdge(
    script,
    instruction,
    integerOperand(instruction, targetIndex),
    "branch",
    edges,
    issues,
    undefined,
    condition,
  );
  if (next !== undefined) {
    edges.push({ from: instruction.index, kind: "branch", to: next, condition: negate(condition) });
  }
}

function addDirectionBranches(
  script: Script,
  instruction: ScriptInstruction,
  next: number | undefined,
  edges: ControlFlowEdge[],
  issues: ControlFlowIssue[],
): void {
  for (let slot = 0; slot < 4; slot += 1) {
    const rawTarget = integerOperand(instruction, slot);
    const target = rawTarget === 0 ? next : rawTarget;
    addLocalEdge(
      script,
      instruction,
      target,
      "branch",
      edges,
      issues,
      undefined,
      atom({ kind: "player-direction", targetSlot: slot }),
    );
  }
}

function addLocalEdge(
  script: Script,
  instruction: ScriptInstruction,
  target: number | undefined,
  kind: "jump" | "branch" | "call",
  edges: ControlFlowEdge[],
  issues: ControlFlowIssue[],
  returnTo?: number,
  condition?: PathCondition,
): void {
  if (target === undefined) {
    issues.push({
      instructionIndex: instruction.index,
      kind: "missing-target",
      reason: `${instruction.mnemonic} 缺少目标指令下标`,
    });
    edges.push({ from: instruction.index, kind: "unknown" });
    return;
  }
  if (!Number.isInteger(target) || target < 0 || target >= script.instructions.length) {
    issues.push({
      instructionIndex: instruction.index,
      kind: "invalid-target",
      reason: `${instruction.mnemonic} 的目标 ${target} 不在 0..${script.instructions.length - 1} 内`,
    });
    edges.push({ from: instruction.index, kind: "unknown" });
    return;
  }
  edges.push({
    from: instruction.index,
    kind,
    to: target,
    ...(returnTo === undefined ? {} : { returnTo }),
    ...(condition === undefined ? {} : { condition }),
  });
}

function addExternalEdge(
  instruction: ScriptInstruction,
  kind: "change-script" | "battle-continuation" | "timer",
  edges: ControlFlowEdge[],
  issues: ControlFlowIssue[],
  asynchronous = false,
  optional = false,
): void {
  const target = stringOperand(instruction, 0);
  if (!target && optional) return;
  if (!target) {
    issues.push({
      instructionIndex: instruction.index,
      kind: "missing-target",
      reason: `${instruction.mnemonic} 缺少接续脚本名`,
    });
    edges.push({ from: instruction.index, kind: "unknown" });
    return;
  }
  edges.push({ from: instruction.index, kind, script: target, asynchronous });
}

function addNext(next: number | undefined, from: number, edges: ControlFlowEdge[]): void {
  if (next !== undefined) edges.push({ from, kind: "next", to: next });
}

function comparisonCondition(instruction: ScriptInstruction): Condition {
  const leftName = stringOperand(instruction, 0);
  const operator = stringOperand(instruction, 1);
  const rightName = stringOperand(instruction, 2);
  const leftIndex = integerOperand(instruction, 0);
  const rightIndex = integerOperand(instruction, 1);
  if (!leftName || !operator || !rightName || leftIndex === undefined || rightIndex === undefined) {
    return { kind: "unknown", reason: "Branch 的比较类型、运算符或操作数不完整" };
  }
  return {
    kind: "comparison",
    left: stateOperand(leftName, leftIndex),
    operator,
    right:
      rightName === "imm"
        ? { kind: "immediate", value: rightIndex }
        : stateOperand(rightName, rightIndex),
  };
}

function stateOperand(name: string, index: number): ValueOperand {
  const stateKind: StateKind = /flag/i.test(name)
    ? "flag"
    : /variable/i.test(name)
      ? "variable"
      : name === "MessageSelection"
        ? "selection"
        : "unknown";
  return { kind: "state", stateKind, name, index };
}

function unknownCondition(reason: string): PathCondition {
  return { kind: "unknown", reason };
}

function uniqueConditions(values: readonly PathCondition[]): PathCondition[] {
  const seen = new Set<string>();
  const result: PathCondition[] = [];
  for (const value of values) {
    const key = JSON.stringify(value);
    if (!seen.has(key)) {
      seen.add(key);
      result.push(value);
    }
  }
  return result;
}

function branchJumpTargets(script: Script): ReadonlySet<number> {
  const targets = new Set<number>();
  for (const instruction of script.instructions) {
    switch (instruction.mnemonic) {
      case "Jump":
      case "BranchByOriginalAudioType": {
        const target = integerOperand(instruction, 0);
        if (target !== undefined) targets.add(target);
        break;
      }
      case "BranchByLeader": {
        const target = integerOperand(instruction, 1);
        if (target !== undefined) targets.add(target);
        break;
      }
      case "Branch":
      case "BranchByEntityActive": {
        const target = integerOperand(instruction, 2);
        if (target !== undefined) targets.add(target);
        break;
      }
      case "BranchByPlayerDirection": {
        for (let slot = 0; slot < 4; slot += 1) {
          const target = integerOperand(instruction, slot);
          if (target !== undefined && target !== 0) targets.add(target);
        }
        break;
      }
    }
  }
  return targets;
}
