/**
 * Field pushes: `map.change` (Requests.cs `MapWatch`) and `pos.change` (Requests.cs
 * `PosWatch`). `pos.change` is the `pos` query's bare body plus the stream header, so the reply
 * parser is reused; the bridge only pushes it when the record actually changed.
 */

import { cellOrNull, numberOrNull, stringOrNull, type Cell } from "../replies/common.ts";
import { parsePositionBody, type Position } from "../replies/pos.ts";
import { eventOf, headerOf, type StreamHeader } from "./common.ts";

export interface MapChangeEvent extends StreamHeader {
  readonly type: "map.change";
  /** The map left, null on the first map read after startup. */
  readonly from: number | null;
  /** The cell the player left from; null when the bridge had no cell yet. */
  readonly fromCell: Cell | null;
  readonly to: number | null;
  readonly toCell: Cell | null;
  readonly state: string | null;
}

export interface PositionChangeEvent extends StreamHeader, Position {
  readonly type: "pos.change";
}

const MAP = "解析 map.change 事件";
const POS = "解析 pos.change 事件";

export function parseMapChangeEvent(value: unknown): MapChangeEvent {
  const body = eventOf(value, MAP);
  return {
    ...headerOf(body, MAP),
    type: "map.change",
    from: numberOrNull(body.from, "map.change.from", MAP),
    fromCell: cellOrNull(body.fromCell, "map.change.fromCell", MAP),
    to: numberOrNull(body.to, "map.change.to", MAP),
    toCell: cellOrNull(body.toCell, "map.change.toCell", MAP),
    state: stringOrNull(body.state, "map.change.state", MAP),
  };
}

export function parsePositionChangeEvent(value: unknown): PositionChangeEvent {
  const body = eventOf(value, POS);
  return {
    ...headerOf(body, POS),
    ...parsePositionBody(body, "pos.change"),
    type: "pos.change",
  };
}
