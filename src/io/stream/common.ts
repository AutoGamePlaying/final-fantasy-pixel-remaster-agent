/**
 * Shared narrowing for the bridge's pushed stream records (bridge/README.md `记录格式` and
 * the push sections; sources `Outbox.cs`, `Hooks.cs`, `GameState*.cs`, `Walker.cs`). Every
 * record is external data: a missing field becomes null or empty, while a field of the wrong
 * type throws a Chinese error naming the event and the field. The stream records share the
 * `seq` / `t` / `frame` / `type` header with the probe file.
 * Corresponds to docs/migration-plan.md §3 (L2) and §4.
 */

import {
  cellOf,
  isReply,
  listOrEmpty,
  numberOrNull,
  stringOrNull,
  type Cell,
} from "../replies/common.ts";

/** The fields every pushed record carries. `seq` is the stream's own counter. */
export interface StreamHeader {
  readonly seq: number | null;
  /** UTC time as the bridge wrote it; null when the record has none. */
  readonly t: string | null;
  readonly frame: number | null;
  /** The bridge's own failure text for this record, if filling it threw. */
  readonly error: string | null;
}

/** One pushed event: the bridge's JSON object, still unknown until each member is narrowed. */
export function eventOf(value: unknown, action: string): Record<string, unknown> {
  if (!isReply(value)) throw new Error(`${action}失败:推流事件不是对象`);
  return value;
}

/** Narrow the common header; a missing member is null. */
export function headerOf(body: Record<string, unknown>, action: string): StreamHeader {
  return {
    seq: numberOrNull(body.seq, "seq", action),
    t: stringOrNull(body.t, "t", action),
    frame: numberOrNull(body.frame, "frame", action),
    error: stringOrNull(body.error, "error", action),
  };
}

/** A walk path / list of cells in draw order; missing is empty, a wrong element throws. */
export function cellsOrEmpty(value: unknown, path: string, action: string): Cell[] {
  return listOrEmpty(value, path, action).map((item, index) =>
    cellOf(item, `${path}[${index}]`, action),
  );
}

/** A nullable cell list: null when the bridge did not send it. */
export function cellsOrNull(value: unknown, path: string, action: string): Cell[] | null {
  if (value === undefined || value === null) return null;
  return cellsOrEmpty(value, path, action);
}
