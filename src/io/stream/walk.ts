/**
 * `walk.start` / `walk.progress` / `walk.end`: the bridge's own walkpath progress (Walker.cs
 * `Announce`, `EmitProgress`, `Finish`; bridge/README.md `walk.* 推送`). `walkSeq` is the
 * walkpath's number, while the header's `seq` is the stream's own counter.
 */

import {
  cellOrNull,
  numberOrNull,
  recordOrNull,
  stringOrNull,
  type Cell,
} from "../replies/common.ts";
import { cellsOrEmpty, eventOf, headerOf, type StreamHeader } from "./common.ts";

/** The straight segment a walk is in; `n` counts from 1. */
export interface WalkSegment {
  readonly n: number | null;
  readonly of: number | null;
}

export interface WalkStartEvent extends StreamHeader {
  readonly type: "walk.start";
  /** The walkpath's number since the bridge started. */
  readonly walkSeq: number | null;
  readonly map: number | null;
  /** The whole route handed to `walkpath`, in cell order. */
  readonly path: Cell[];
  /** Display-only goal cell; null when the command had none. */
  readonly goal: Cell | null;
  /** Display-only label; null when the command had none. */
  readonly label: string | null;
}

export interface WalkProgressEvent extends StreamHeader {
  readonly type: "walk.progress";
  readonly walkSeq: number | null;
  /** Current index into the path. */
  readonly index: number | null;
  readonly steps: number | null;
  readonly cell: Cell | null;
  /** Current segment; null when the path has no usable segment. */
  readonly segment: WalkSegment | null;
}

export interface WalkEndEvent extends StreamHeader {
  readonly type: "walk.end";
  readonly walkSeq: number | null;
  /** `arrived`, `battle`, `dialog`, `blocked`, `timeout` ... (Walker.cs). */
  readonly reason: string | null;
  readonly index: number | null;
  readonly steps: number | null;
  readonly cell: Cell | null;
}

const START = "解析 walk.start 事件";
const PROGRESS = "解析 walk.progress 事件";
const END = "解析 walk.end 事件";

export function parseWalkStartEvent(value: unknown): WalkStartEvent {
  const body = eventOf(value, START);
  return {
    ...headerOf(body, START),
    type: "walk.start",
    walkSeq: numberOrNull(body.walkSeq, "walk.start.walkSeq", START),
    map: numberOrNull(body.map, "walk.start.map", START),
    path: cellsOrEmpty(body.path, "walk.start.path", START),
    goal: cellOrNull(body.goal, "walk.start.goal", START),
    label: stringOrNull(body.label, "walk.start.label", START),
  };
}

export function parseWalkProgressEvent(value: unknown): WalkProgressEvent {
  const body = eventOf(value, PROGRESS);
  return {
    ...headerOf(body, PROGRESS),
    type: "walk.progress",
    walkSeq: numberOrNull(body.walkSeq, "walk.progress.walkSeq", PROGRESS),
    index: numberOrNull(body.index, "walk.progress.index", PROGRESS),
    steps: numberOrNull(body.steps, "walk.progress.steps", PROGRESS),
    cell: cellOrNull(body.cell, "walk.progress.cell", PROGRESS),
    segment: segmentOrNull(body.segment, "walk.progress.segment", PROGRESS),
  };
}

export function parseWalkEndEvent(value: unknown): WalkEndEvent {
  const body = eventOf(value, END);
  return {
    ...headerOf(body, END),
    type: "walk.end",
    walkSeq: numberOrNull(body.walkSeq, "walk.end.walkSeq", END),
    reason: stringOrNull(body.reason, "walk.end.reason", END),
    index: numberOrNull(body.index, "walk.end.index", END),
    steps: numberOrNull(body.steps, "walk.end.steps", END),
    cell: cellOrNull(body.cell, "walk.end.cell", END),
  };
}

function segmentOrNull(value: unknown, path: string, action: string): WalkSegment | null {
  const body = recordOrNull(value, path, action);
  if (body === null) return null;
  return {
    n: numberOrNull(body.n, `${path}.n`, action),
    of: numberOrNull(body.of, `${path}.of`, action),
  };
}
