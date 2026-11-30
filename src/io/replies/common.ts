/**
 * Shared narrowing for the bridge replies in this directory. The bridge is external data, so
 * every member is first `unknown`: a field whose absence is meaningless becomes null or an empty
 * array, while a field of the wrong type throws a Chinese error that names the call and the
 * field. `listOrEmpty` is only for fields where missing, null and [] really mean the same thing;
 * a field where "not sent / unreadable" differs from "read and empty" uses `listOrNull` or an
 * explicit `undefined/null -> null` check. Names leave this layer with their <IC_...> icon
 * markers stripped, so callers can compare game words directly (11-10: a rule said `白魔法:治疗`
 * while the reply said `<IC_WMGC>治疗`).
 * Corresponds to docs/migration-plan.md §3 (L2) and §4.
 */

import { cleanName } from "../../shared/index.ts";

export type Cell = readonly [number, number];

export function isReply(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

/**
 * The member of a `{ok, ...}` reply. A bridge error (`ok:false`) is thrown because the call
 * did not happen; a missing member is left undefined so the caller can default it.
 */
export function replyMember(reply: unknown, member: string, action: string): unknown {
  if (!isReply(reply)) throw new Error(`${action}失败:桥插件的回复不是对象`);
  if (reply.ok === false) {
    throw new Error(`${action}失败:${errorText(reply.error)}`);
  }
  return reply[member];
}

/** A direct command reply (walkpath, keys, story ...), which has no nested member. */
export function directReply(reply: unknown, action: string): Record<string, unknown> {
  if (!isReply(reply)) throw new Error(`${action}失败:桥插件的回复不是对象`);
  return reply;
}

/** `ok` on a direct reply: absent means failure; a non-boolean is a malformed reply. */
export function okOf(reply: Record<string, unknown>, action: string): boolean {
  if (reply.ok === undefined || reply.ok === null) return false;
  if (typeof reply.ok !== "boolean") throw new Error(`${action}失败:ok 不是布尔值`);
  return reply.ok;
}

export function errorOf(reply: Record<string, unknown>, action: string): string | null {
  return stringOrNull(reply.error, "error", action);
}

function errorText(value: unknown): string {
  return typeof value === "string" && value !== "" ? value : "桥插件没有说明原因";
}

/** A nested object; missing is null, a wrong type throws. */
export function recordOrNull(
  value: unknown,
  path: string,
  action: string,
): Record<string, unknown> | null {
  if (value === undefined || value === null) return null;
  if (!isReply(value)) throw new Error(`${action}失败:${path} 不是对象`);
  return value;
}

export function numberOrNull(value: unknown, path: string, action: string): number | null {
  if (value === undefined || value === null) return null;
  if (typeof value !== "number" || !Number.isFinite(value)) {
    throw new Error(`${action}失败:${path} 不是数字`);
  }
  return value;
}

export function stringOrNull(value: unknown, path: string, action: string): string | null {
  if (value === undefined || value === null) return null;
  if (typeof value !== "string") throw new Error(`${action}失败:${path} 不是字符串`);
  return value;
}

/** A display name: icon tags removed and spaces trimmed; missing stays null. */
export function nameOrNull(value: unknown, path: string, action: string): string | null {
  const text = stringOrNull(value, path, action);
  return text === null ? null : cleanName(text);
}

/** Missing reads as false, like the old `value === true`; any other type is an error. */
export function booleanOrFalse(value: unknown, path: string, action: string): boolean {
  if (value === undefined || value === null) return false;
  if (typeof value !== "boolean") throw new Error(`${action}失败:${path} 不是布尔值`);
  return value;
}

export function booleanOrNull(value: unknown, path: string, action: string): boolean | null {
  if (value === undefined || value === null) return null;
  if (typeof value !== "boolean") throw new Error(`${action}失败:${path} 不是布尔值`);
  return value;
}

export function cellOrNull(value: unknown, path: string, action: string): Cell | null {
  if (value === undefined || value === null) return null;
  return cellOf(value, path, action);
}

export function cellOf(value: unknown, path: string, action: string): Cell {
  if (
    !Array.isArray(value) ||
    value.length < 2 ||
    typeof value[0] !== "number" ||
    !Number.isFinite(value[0]) ||
    typeof value[1] !== "number" ||
    !Number.isFinite(value[1])
  ) {
    throw new Error(`${action}失败:${path} 不是 [x, y]`);
  }
  return [value[0], value[1]];
}

/** A list; missing is empty, a wrong type throws. Elements are checked by the caller. */
export function listOrEmpty(value: unknown, path: string, action: string): unknown[] {
  if (value === undefined || value === null) return [];
  if (!Array.isArray(value)) throw new Error(`${action}失败:${path} 不是数组`);
  return value;
}

/** A list where "not sent / unreadable" is meaningful: missing and null stay null. */
export function listOrNull(value: unknown, path: string, action: string): unknown[] | null {
  if (value === undefined || value === null) return null;
  if (!Array.isArray(value)) throw new Error(`${action}失败:${path} 不是数组`);
  const list: unknown[] = value;
  return list;
}

/** Numbers that the bridge may report as null (e.g. a missing spell slot id). */
export function nullableNumbersOrEmpty(
  value: unknown,
  path: string,
  action: string,
): (number | null)[] {
  return listOrEmpty(value, path, action).map((item, index) =>
    numberOrNull(item, `${path}[${index}]`, action),
  );
}

export function stringsOrEmpty(value: unknown, path: string, action: string): string[] {
  return listOrEmpty(value, path, action).map((item, index) => {
    if (typeof item !== "string") throw new Error(`${action}失败:${path}[${index}] 不是字符串`);
    return item;
  });
}

/** Display names in draw order, each with its icon tags removed. */
export function namesOrEmpty(value: unknown, path: string, action: string): string[] {
  return stringsOrEmpty(value, path, action).map(cleanName);
}
