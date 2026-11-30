/**
 * `send("route")`: the game's own route search to a cell. The bridge tries several entry
 * points and reports which one produced the path in `tries.used`; old code trusts only a
 * `theirs` result because the fallback `simple` search walks through walls (10-27).
 */

import {
  cellOf,
  cellOrNull,
  listOrEmpty,
  recordOrNull,
  replyMember,
  stringOrNull,
  type Cell,
} from "./common.ts";

export interface RouteTries {
  /** The search that produced `cells` (`theirs`, `simple`, ...); null when none did. */
  readonly used: string | null;
}

export interface RouteResult {
  /** The player cell the search started from. */
  readonly from: Cell | null;
  /**
   * The game's route points as returned (x/y in its own local units, often 16 px per cell),
   * not map cells; empty when the search found nothing. Old code converted them from `from`
   * and the first point's offset.
   */
  readonly cells: Cell[];
  /**
   * Which search produced the route; `used` is the field the old code checks. 10-27 map 261:
   * `theirs` found nothing and `used` was `simple`, a straight line through walls; only a
   * `theirs` result is trusted.
   */
  readonly tries: RouteTries;
}

export function parseRoute(reply: unknown): RouteResult {
  const body = recordOrNull(replyMember(reply, "route", "查路线"), "route", "查路线");
  if (body === null) return { from: null, cells: [], tries: { used: null } };
  const tries = recordOrNull(body.tries, "route.tries", "查路线");
  return {
    from: cellOrNull(body.from, "route.from", "查路线"),
    cells: listOrEmpty(body.cells, "route.cells", "查路线").map((item, index) => {
      if (item === undefined || item === null) {
        throw new Error(`查路线失败:route.cells[${index}] 不是 [x, y]`);
      }
      return cellOf(item, `route.cells[${index}]`, "查路线");
    }),
    tries: { used: tries === null ? null : stringOrNull(tries.used, "route.tries.used", "查路线") },
  };
}
