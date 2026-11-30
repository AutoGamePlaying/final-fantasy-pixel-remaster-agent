/**
 * `send("cells")`: a square window of terrain attributes around the player or around an
 * explicit `at` cell (bridge 0.14.0). `attr` is row-major, one number per cell; the bridge
 * sends null for a cell it could not read. Coordinates are x right, y down.
 */

import {
  cellOrNull,
  listOrEmpty,
  numberOrNull,
  recordOrNull,
  replyMember,
  type Cell,
} from "./common.ts";

export interface Cells {
  /** The player's cell at read time; stays the player even when `at` moved the window. */
  readonly center: Cell | null;
  /** The requested window centre, or the player cell when `at` was absent. */
  readonly at: Cell | null;
  /** Top-left cell of the window. */
  readonly origin: Cell | null;
  /** Row-major terrain codes; null marks a cell the game could not read. */
  readonly attr: (number | null)[][];
}

export function parseCells(reply: unknown): Cells {
  const body = recordOrNull(replyMember(reply, "cells", "查地形"), "cells", "查地形");
  if (body === null) return { center: null, at: null, origin: null, attr: [] };
  return {
    center: cellOrNull(body.center, "cells.center", "查地形"),
    at: cellOrNull(body.at, "cells.at", "查地形"),
    origin: cellOrNull(body.origin, "cells.origin", "查地形"),
    attr: listOrEmpty(body.attr, "cells.attr", "查地形").map((row, y) =>
      listOrEmpty(row, `cells.attr[${y}]`, "查地形").map((item, x) =>
        numberOrNull(item, `cells.attr[${y}][${x}]`, "查地形"),
      ),
    ),
  };
}
