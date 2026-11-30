/**
 * `send("collision")`: the loaded map's collision grid, one string per row per layer
 * (bridge/README.md `查询通道` collision). The bridge keeps the Tiled values (0 open, 1
 * blocked, stairs 3/5, ...), which the old route code reads instead of folding them to 0/1.
 */

import {
  cellOrNull,
  listOrEmpty,
  nameOrNull,
  numberOrNull,
  recordOrNull,
  replyMember,
  stringsOrEmpty,
  type Cell,
} from "./common.ts";

export interface CollisionLayer {
  /** Layer name from the Tiled data (Ground, Upper, ...); null when it is missing. */
  readonly name: string | null;
  /**
   * One character per cell, one string per row; values are the Tiled collision codes
   * (0 open, 1 wall, stairs 3/5 ...). 10-20: folding 3/5 to 1 made the Ship Graveyard's
   * stairs read as walls, so the raw code is kept.
   */
  readonly rows: string[];
}

export interface Collision {
  /** The collision group's name; null when the map has no collision data. */
  readonly name: string | null;
  /** The layer the game's route searcher puts the player on; null when unreadable. */
  readonly searchLayer: number | null;
  /** The player cell at read time; null when it is not readable. */
  readonly playerCell: Cell | null;
  readonly layers: CollisionLayer[];
}

export function parseCollision(reply: unknown): Collision {
  const body = recordOrNull(replyMember(reply, "collision", "查碰撞"), "collision", "查碰撞");
  if (body === null) return { name: null, searchLayer: null, playerCell: null, layers: [] };
  return {
    name: nameOrNull(body.name, "collision.name", "查碰撞"),
    searchLayer: numberOrNull(body.searchLayer, "collision.searchLayer", "查碰撞"),
    playerCell: cellOrNull(body.playerCell, "collision.playerCell", "查碰撞"),
    layers: recordsOfLayers(body.layers),
  };
}

function recordsOfLayers(value: unknown): CollisionLayer[] {
  return listOrEmpty(value, "collision.layers", "查碰撞").map((item, index) => {
    const layer = recordOrNull(item, `collision.layers[${index}]`, "查碰撞");
    if (layer === null) throw new Error(`查碰撞失败:collision.layers[${index}] 不是对象`);
    return {
      name: nameOrNull(layer.name, `collision.layers[${index}].name`, "查碰撞"),
      rows: stringsOrEmpty(layer.rows, `collision.layers[${index}].rows`, "查碰撞"),
    };
  });
}
