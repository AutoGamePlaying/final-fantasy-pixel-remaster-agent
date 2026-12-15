/**
 * Canonical JSON formatting shared by parity dump layers (`docs/rust-plan.md` §3). Pretty and
 * compact modes share key sorting, number formatting, Map/Set conversion, and `undefined`
 * handling; only indentation and separators differ.
 */

import { isRecord } from "../../../shared/index.ts";

export interface CanonicalJsonOptions {
  /** Single-line JSON without a trailing newline, used for path-condition ids. */
  readonly compact?: boolean;
}

/** Compare two strings by Unicode scalar value (code point) order, matching Rust `str::cmp`. */
export function compareUnicodeCodePoints(left: string, right: string): number {
  let leftIndex = 0;
  let rightIndex = 0;
  while (leftIndex < left.length && rightIndex < right.length) {
    const leftCode = left.codePointAt(leftIndex);
    const rightCode = right.codePointAt(rightIndex);
    if (leftCode === undefined || rightCode === undefined) break;
    if (leftCode !== rightCode) return leftCode < rightCode ? -1 : 1;
    leftIndex += leftCode > 0xffff ? 2 : 1;
    rightIndex += rightCode > 0xffff ? 2 : 1;
  }
  if (leftIndex < left.length) return 1;
  if (rightIndex < right.length) return -1;
  return 0;
}

function isJsonPropertyValue(value: unknown): boolean {
  return value !== undefined && typeof value !== "function" && typeof value !== "symbol";
}

function indent(depth: number): string {
  return "  ".repeat(depth);
}

type MapEntry = readonly [string, unknown];

type FormatFrame =
  | { readonly kind: "text"; readonly text: string }
  | { readonly kind: "value"; readonly value: unknown; readonly depth: number }
  | {
      readonly kind: "array";
      readonly items: readonly unknown[];
      readonly index: number;
      readonly depth: number;
    }
  | {
      readonly kind: "object";
      readonly entries: readonly MapEntry[];
      readonly index: number;
      readonly depth: number;
    };

export const OUTPUT_CHUNK_SIZE = 65536;

function sortedMapEntries(map: ReadonlyMap<unknown, unknown>): MapEntry[] {
  const byKey = new Map<string, unknown>();
  for (const [key, entryValue] of map) {
    if (isJsonPropertyValue(entryValue)) byKey.set(String(key), entryValue);
  }
  const entries = [...byKey.entries()];
  entries.sort(([leftKey], [rightKey]) => compareUnicodeCodePoints(leftKey, rightKey));
  return entries;
}

function sortedObjectEntries(record: Record<string, unknown>): MapEntry[] {
  const entries = Object.entries(record).filter(([, entryValue]) =>
    isJsonPropertyValue(entryValue),
  );
  entries.sort(([leftKey], [rightKey]) => compareUnicodeCodePoints(leftKey, rightKey));
  return entries;
}

/**
 * Iterative canonical JSON formatter producing bounded chunks so huge layer dumps do not need a
 * full normalized copy or one giant output string in memory.
 */
class CanonicalFormatter {
  private readonly stack: FormatFrame[];
  private readonly compact: boolean;
  private done = false;

  constructor(value: unknown, compact = false) {
    if (!isJsonPropertyValue(value)) {
      throw new Error("无法将非 JSON 值序列化为对拍 JSON");
    }
    this.stack = [{ kind: "value", value, depth: 0 }];
    this.compact = compact;
  }

  next(chunkLimit: number = OUTPUT_CHUNK_SIZE): string | null {
    if (this.done) return null;
    let output = "";
    while (output.length < chunkLimit) {
      const frame = this.stack.pop();
      if (frame === undefined) {
        this.done = true;
        break;
      }
      output += this.consume(frame);
    }
    return output === "" ? null : output;
  }

  private consume(frame: FormatFrame): string {
    switch (frame.kind) {
      case "text":
        return frame.text;
      case "value":
        return this.openValue(frame.value, frame.depth);
      case "array":
        return this.continueArray(frame);
      case "object":
        return this.continueObject(frame);
    }
  }

  private openValue(value: unknown, depth: number): string {
    if (value === null) return "null";
    if (typeof value === "boolean") return value ? "true" : "false";
    if (typeof value === "number") {
      if (!Number.isFinite(value)) {
        throw new Error(`无法将对拍 JSON 中的非有限数值序列化：${String(value)}`);
      }
      return JSON.stringify(value);
    }
    if (typeof value === "string") return JSON.stringify(value);
    if (typeof value === "bigint") {
      throw new Error("无法将 bigint 序列化为对拍 JSON");
    }
    if (value instanceof Map) {
      const entries = sortedMapEntries(value);
      if (entries.length === 0) return "{}";
      this.stack.push({ kind: "object", entries, index: 0, depth });
      return this.compact ? "{" : "{\n";
    }
    if (value instanceof Set) {
      const items = [...value];
      if (items.length === 0) return "[]";
      this.stack.push({ kind: "array", items, index: 0, depth });
      return this.compact ? "[" : "[\n";
    }
    if (Array.isArray(value)) {
      if (value.length === 0) return "[]";
      this.stack.push({ kind: "array", items: value, index: 0, depth });
      return this.compact ? "[" : "[\n";
    }
    if (isRecord(value)) {
      const entries = sortedObjectEntries(value);
      if (entries.length === 0) return "{}";
      this.stack.push({ kind: "object", entries, index: 0, depth });
      return this.compact ? "{" : "{\n";
    }
    return "null";
  }

  private continueArray(frame: Extract<FormatFrame, { kind: "array" }>): string {
    const { items, index, depth } = frame;
    const prefix = this.compact
      ? index > 0
        ? ","
        : ""
      : `${index > 0 ? ",\n" : ""}${indent(depth + 1)}`;
    const nextFrame: FormatFrame =
      index + 1 < items.length
        ? { kind: "array", items, index: index + 1, depth }
        : {
            kind: "text",
            text: this.compact ? "]" : `\n${indent(depth)}]`,
          };
    this.stack.push(nextFrame);
    const item = items[index];
    this.stack.push({
      kind: "value",
      value: isJsonPropertyValue(item) ? item : null,
      depth: depth + 1,
    });
    return prefix;
  }

  private continueObject(frame: Extract<FormatFrame, { kind: "object" }>): string {
    const { entries, index, depth } = frame;
    const entry = entries[index];
    if (entry === undefined) return "";
    const [key, value] = entry;
    const prefix = this.compact
      ? `${index > 0 ? "," : ""}${JSON.stringify(key)}:`
      : `${index > 0 ? ",\n" : ""}${indent(depth + 1)}${JSON.stringify(key)}: `;
    const nextFrame: FormatFrame =
      index + 1 < entries.length
        ? { kind: "object", entries, index: index + 1, depth }
        : {
            kind: "text",
            text: this.compact ? "}" : `\n${indent(depth)}}`,
          };
    this.stack.push(nextFrame);
    this.stack.push({ kind: "value", value, depth: depth + 1 });
    return prefix;
  }
}

/** Format a JSON-compatible value into canonical parity JSON. */
export function canonicalJson(value: unknown, options: CanonicalJsonOptions = {}): string {
  const compact = options.compact === true;
  const formatter = new CanonicalFormatter(value, compact);
  let output = "";
  for (;;) {
    const chunk = formatter.next();
    if (chunk === null) break;
    output += chunk;
  }
  return compact ? output : `${output}\n`;
}

export { CanonicalFormatter };
