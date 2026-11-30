/**
 * `send("pos")`: the map, main state and player cell used by every walk and station
 * (bridge/README.md `查询通道` pos). The pilot agent's own pos is the same shape.
 */

import {
  booleanOrFalse,
  cellOrNull,
  nameOrNull,
  numberOrNull,
  recordOrNull,
  replyMember,
  stringOrNull,
  type Cell,
} from "./common.ts";
import { parseTimer, type GameTimer } from "./timer.ts";

export interface Position {
  /** Current map id (`UserDataManager.CurrentMapId`); null outside a map. */
  readonly map: number | null;
  /** The game's GpsAreaId; treasure and bestiary rows use it, 0 on the world map. */
  readonly area: number | null;
  /** 0 on the world map, 1 elsewhere (`CurrentAreaType`). */
  readonly areaType: number | null;
  /** The area's display text, as the game writes it. */
  readonly areaText: string | null;
  /** Main-game state: Player, Event, Battle, Menu, ChangeMap ...; null outside the main game. */
  readonly state: string | null;
  /** Cell (x grows right, y grows down); null while no map/player is readable. */
  readonly cell: Cell | null;
  /** Facing as Up / Down / Left / Right; null when the direction reads as zero. */
  readonly dir: string | null;
  /** True while the player is between cells. */
  readonly moving: boolean;
  /** True while a message/dialog window is open. */
  readonly dialog: boolean;
  /** True inside a battle (`BattlePlugManager.isBattle`). */
  readonly battle: boolean;
  /** `SaveCompleteCount`: how many times this save has been written. */
  readonly saves: number | null;
  /** FF5 countdown; null on older bridges. */
  readonly timer: GameTimer | null;
}

export function parsePos(reply: unknown): Position {
  const body = recordOrNull(replyMember(reply, "pos", "查位置"), "pos", "查位置");
  return parsePositionBody(body, "pos");
}

/** The same narrowing for a nested `walkpath`/`walk` result, whose `pos` has no envelope. */
export function parsePositionBody(body: Record<string, unknown> | null, path: string): Position {
  if (body === null) {
    return {
      map: null,
      area: null,
      areaType: null,
      areaText: null,
      state: null,
      cell: null,
      dir: null,
      moving: false,
      dialog: false,
      battle: false,
      saves: null,
      timer: null,
    };
  }
  return {
    map: numberOrNull(body.map, `${path}.map`, "查位置"),
    area: numberOrNull(body.area, `${path}.area`, "查位置"),
    areaType: numberOrNull(body.areaType, `${path}.areaType`, "查位置"),
    areaText: nameOrNull(body.areaText, `${path}.areaText`, "查位置"),
    state: stringOrNull(body.state, `${path}.state`, "查位置"),
    cell: cellOrNull(body.cell, `${path}.cell`, "查位置"),
    dir: stringOrNull(body.dir, `${path}.dir`, "查位置"),
    moving: booleanOrFalse(body.moving, `${path}.moving`, "查位置"),
    dialog: booleanOrFalse(body.dialog, `${path}.dialog`, "查位置"),
    battle: booleanOrFalse(body.battle, `${path}.battle`, "查位置"),
    saves: numberOrNull(body.saves, `${path}.saves`, "查位置"),
    timer: parseTimer(body.timer, `${path}.timer`, "查位置"),
  };
}
