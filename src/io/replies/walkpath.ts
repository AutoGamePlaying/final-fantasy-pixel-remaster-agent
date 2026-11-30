/**
 * The result of `walkpath` and the older `walk` / `wait` ops. `walkpath` walks a whole cell
 * route in the bridge (0.14.0); `walk` and `wait` are the pilot agent's closed-loop fallbacks
 * and share `ok`/`error`/`pos`. The reason words are the bridge's own (`arrived`, `battle`,
 * `dialog`, `state:<MainState>`, `map_changed`, `blocked`, `off_path`, `timeout`, `stopped`,
 * `closed`, `no_player`, `bad_path`).
 */

import {
  cellOrNull,
  directReply,
  errorOf,
  numberOrNull,
  okOf,
  recordOrNull,
  stringOrNull,
  type Cell,
} from "./common.ts";
import { parsePositionBody, type Position } from "./pos.ts";

export interface WalkResult {
  /** True only when the party reached the last cell of the route. */
  readonly ok: boolean;
  /** Bridge or agent error text; null on success. */
  readonly error: string | null;
  /** Why the walk stopped; null for the older `walk`/`wait` replies. */
  readonly reason: string | null;
  /** Index in `path` of the cell the party stands on/last reached; -1 when off the path. */
  readonly index: number | null;
  /** Cells walked in this command. */
  readonly steps: number | null;
  /** The cell the walk could not enter; only set for `blocked`. */
  readonly next: Cell | null;
  /** Position when the walk stopped; null when the game thread could not read it. */
  readonly pos: Position | null;
}

export function parseWalkResult(reply: unknown): WalkResult {
  const body = directReply(reply, "走路");
  const pos = recordOrNull(body.pos, "pos", "走路");
  return {
    ok: okOf(body, "走路"),
    error: errorOf(body, "走路"),
    reason: stringOrNull(body.reason, "reason", "走路"),
    index: numberOrNull(body.index, "index", "走路"),
    steps: numberOrNull(body.steps, "steps", "走路"),
    next: cellOrNull(body.next, "next", "走路"),
    pos: pos === null ? null : parsePositionBody(pos, "pos"),
  };
}
