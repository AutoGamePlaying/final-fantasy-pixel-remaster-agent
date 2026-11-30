/**
 * Condition simplification for the chapter fact sheet. The data layer keeps the script's exact
 * condition tree; the model only needs a short, equivalent form. This module folds duplicate
 * terms (including `flag != 1` versus `not(flag = 1)`), drops a term implied by another one in
 * the same all/any, flattens nested groups and renders operators without the original spacing.
 * Corresponds to docs/migration-plan.md §2 principle 4.
 */

import {
  formatPath,
  type Condition,
  type PathCondition,
  type ValueOperand,
} from "../../data/index.ts";

const OPERATOR_TEXT: Readonly<Record<string, string>> = {
  "=": "＝",
  "＝": "＝",
  "!=": "≠",
  "≠": "≠",
  "<": "＜",
  "＜": "＜",
  ">": "＞",
  "＞": "＞",
  "<=": "≤",
  "≤": "≤",
  ">=": "≥",
  "≥": "≥",
};

function canonicalOperator(operator: string): string {
  return OPERATOR_TEXT[operator] ?? operator;
}

function invertOperator(operator: string): string {
  switch (canonicalOperator(operator)) {
    case "＝":
      return "≠";
    case "≠":
      return "＝";
    case "＜":
      return "＞";
    case "＞":
      return "＜";
    case "≤":
      return "≥";
    case "≥":
      return "≤";
    default:
      return operator;
  }
}

function flagOperand(
  operand: ValueOperand,
): { readonly name: string; readonly index: number } | null {
  if (operand.kind !== "state" || operand.stateKind !== "flag") return null;
  return { name: operand.name, index: operand.index };
}

interface FlagComparison {
  readonly flag: string;
  readonly operator: string;
  readonly value: number;
}

/** A comparison of one flag with an immediate, with the flag always on the left. */
function comparisonOf(condition: Condition): FlagComparison | null {
  if (condition.kind !== "comparison") return null;
  const left = flagOperand(condition.left);
  const right = flagOperand(condition.right);
  if (left !== null && condition.right.kind === "immediate") {
    return {
      flag: `${left.name}[${left.index}]`,
      operator: canonicalOperator(condition.operator),
      value: condition.right.value,
    };
  }
  if (right !== null && condition.left.kind === "immediate") {
    return {
      flag: `${right.name}[${right.index}]`,
      operator: invertOperator(condition.operator),
      value: condition.left.value,
    };
  }
  return null;
}

function comparisonKey(comparison: FlagComparison): string {
  // `x != v` means exactly `not(x = v)`, so both spellings share one key.
  if (comparison.operator === "≠") return `not(${comparison.flag}＝${comparison.value})`;
  return `${comparison.flag}${comparison.operator}${comparison.value}`;
}

/** A canonical key: `flag[1]≠1` and `not(flag[1]＝1)` get the same key. */
function pathKey(path: PathCondition): string {
  switch (path.kind) {
    case "always":
      return "true";
    case "unknown":
      return `unknown:${path.reason}`;
    case "atom": {
      const comparison = comparisonOf(path.condition);
      return comparison === null
        ? `atom:${JSON.stringify(path.condition)}`
        : comparisonKey(comparison);
    }
    case "not":
      return `not(${pathKey(path.value)})`;
    case "all":
    case "any":
      return `${path.kind}(${path.values.map(pathKey).sort().join(",")})`;
  }
}

interface AtomInfo {
  readonly flag: string;
  readonly value: number;
  /** True for `flag != value` / `not(flag = value)`. */
  readonly negative: boolean;
}

function atomInfo(path: PathCondition): AtomInfo | null {
  if (path.kind === "atom") {
    const comparison = comparisonOf(path.condition);
    if (comparison === null) return null;
    if (comparison.operator === "＝") {
      return { flag: comparison.flag, value: comparison.value, negative: false };
    }
    if (comparison.operator === "≠") {
      return { flag: comparison.flag, value: comparison.value, negative: true };
    }
    return null;
  }
  if (path.kind !== "not" || path.value.kind !== "atom") return null;
  const comparison = comparisonOf(path.value.condition);
  if (comparison === null) return null;
  if (comparison.operator === "＝") {
    return { flag: comparison.flag, value: comparison.value, negative: true };
  }
  if (comparison.operator === "≠") {
    return { flag: comparison.flag, value: comparison.value, negative: false };
  }
  return null;
}

/** `left` logically implies `right` for two comparisons of the same flag. */
function implies(left: AtomInfo, right: AtomInfo): boolean {
  if (left.flag !== right.flag) return false;
  if (left.negative) return right.negative && left.value === right.value;
  if (right.negative) return left.value !== right.value;
  return left.value === right.value;
}

function dedupe(values: readonly PathCondition[]): PathCondition[] {
  const seen = new Set<string>();
  return values.filter((value) => {
    const key = pathKey(value);
    if (seen.has(key)) return false;
    seen.add(key);
    return true;
  });
}

/**
 * In an `all`, a term implied by another is redundant; in an `any`, a term that implies another
 * is redundant because the weaker one already covers it.
 */
function reduce(values: readonly PathCondition[], kind: "all" | "any"): PathCondition[] {
  const unique = dedupe(values);
  return unique.filter((value, index) => {
    const own = atomInfo(value);
    if (own === null) return true;
    return !unique.some((other, otherIndex) => {
      if (index === otherIndex) return false;
      const info = atomInfo(other);
      if (info === null) return false;
      return kind === "all" ? implies(info, own) : implies(own, info);
    });
  });
}

function simplifyAll(values: readonly PathCondition[]): PathCondition {
  const flat: PathCondition[] = [];
  for (const value of values) {
    const simplified = simplifyPath(value);
    if (simplified.kind === "always") continue;
    if (simplified.kind === "all") flat.push(...simplified.values);
    else flat.push(simplified);
  }
  const unique = reduce(flat, "all");
  if (unique.length === 0) return { kind: "always" };
  if (unique.length === 1) return unique[0] ?? { kind: "always" };
  return { kind: "all", values: unique };
}

function simplifyAny(values: readonly PathCondition[]): PathCondition {
  const flat: PathCondition[] = [];
  for (const value of values) {
    const simplified = simplifyPath(value);
    if (simplified.kind === "always") return { kind: "always" };
    if (simplified.kind === "any") flat.push(...simplified.values);
    else flat.push(simplified);
  }
  const unique = reduce(flat, "any");
  if (unique.length === 0) return { kind: "unknown", reason: "条件为空" };
  if (unique.length === 1) return unique[0] ?? { kind: "unknown", reason: "条件为空" };
  return { kind: "any", values: unique };
}

/** Flatten, drop repeated or implied terms and collapse one-element groups. */
export function simplifyPath(path: PathCondition): PathCondition {
  switch (path.kind) {
    case "always":
    case "unknown":
    case "atom":
      return path;
    case "not": {
      const value = simplifyPath(path.value);
      return value.kind === "not" ? value.value : { kind: "not", value };
    }
    case "all":
      return simplifyAll(path.values);
    case "any":
      return simplifyAny(path.values);
  }
}

function operandText(operand: ValueOperand): string {
  if (operand.kind === "immediate") return String(operand.value);
  if (operand.kind === "state") return `${operand.name}[${operand.index}]`;
  return operand.name;
}

function atomText(condition: Condition): string {
  if (condition.kind !== "comparison") return formatPath({ kind: "atom", condition });
  return `${operandText(condition.left)}${canonicalOperator(condition.operator)}${operandText(condition.right)}`;
}

/** Short Chinese text: no spaces around operators and only necessary parentheses per term. */
export function formatPathShort(path: PathCondition): string {
  switch (path.kind) {
    case "always":
      return "无条件";
    case "unknown":
      return `未知（${path.reason}）`;
    case "atom":
      return atomText(path.condition);
    case "not": {
      const inner = formatPathShort(path.value);
      return path.value.kind === "atom" ? `非${inner}` : `非（${inner}）`;
    }
    case "all":
    case "any": {
      const separator = path.kind === "all" ? " 且 " : " 或 ";
      return path.values
        .map((value) => {
          const text = formatPathShort(value);
          const needsParens = path.kind === "all" ? value.kind === "any" : value.kind === "all";
          return needsParens ? `（${text}）` : text;
        })
        .join(separator);
    }
  }
}
