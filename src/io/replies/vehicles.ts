/**
 * `query("vehicles")`: where every owned vehicle is parked (bridge 0.14.9, FF5 only). The cell
 * is `SaveTransportationData.position` in cell coordinates; `typeName` is the game's
 * `MapConstants.TransportationType` name (Ship, YellowChocobo ...), which the old code maps to
 * a world-map terrain mode. A field the bridge could not read is null.
 */

import {
  booleanOrFalse,
  booleanOrNull,
  cellOrNull,
  listOrEmpty,
  nameOrNull,
  numberOrNull,
  recordOrNull,
  replyMember,
  type Cell,
} from "./common.ts";

export interface Vehicle {
  /** Vehicle id in the owned list. */
  readonly id: number | null;
  /** `Transportation.TypeId` from the master. */
  readonly type: number | null;
  /** `MapConstants.TransportationType` name, e.g. Ship / YellowChocobo; null when unknown. */
  readonly typeName: string | null;
  /** Map the vehicle is parked on. */
  readonly map: number | null;
  /** Cell (x right, y down) the vehicle is parked at. */
  readonly cell: Cell | null;
  /** Layer from the saved position z. */
  readonly layer: number | null;
  /** Saved facing value (`SaveEntityData.direction`). */
  readonly direction: number | null;
  /**
   * `SaveEntityData.enable`: the vehicle is usable in this save. 11-12 live: before the first
   * save this stays false even though the ship is parked next to Tule; a vehicle whose `map`
   * matches the current world map still counts as usable.
   */
  readonly enabled: boolean | null;
  /** True for the vehicle the party is riding now. */
  readonly riding: boolean | null;
}

export interface Vehicles {
  /** False at the title screen or while a save is loading; list is then empty. */
  readonly ready: boolean;
  readonly list: Vehicle[];
}

export function parseVehicles(reply: unknown): Vehicles {
  const body = recordOrNull(replyMember(reply, "vehicles", "查交通工具"), "vehicles", "查交通工具");
  if (body === null) return { ready: false, list: [] };
  return {
    ready: booleanOrFalse(body.ready, "vehicles.ready", "查交通工具"),
    list: listOrEmpty(body.list, "vehicles.list", "查交通工具").map((item, index) =>
      parseVehicle(item, `vehicles.list[${index}]`),
    ),
  };
}

function parseVehicle(value: unknown, path: string): Vehicle {
  const body = recordOrNull(value, path, "查交通工具");
  if (body === null) throw new Error(`查交通工具失败:${path} 不是对象`);
  return {
    id: numberOrNull(body.id, `${path}.id`, "查交通工具"),
    type: numberOrNull(body.type, `${path}.type`, "查交通工具"),
    typeName: nameOrNull(body.typeName, `${path}.typeName`, "查交通工具"),
    map: numberOrNull(body.map, `${path}.map`, "查交通工具"),
    cell: cellOrNull(body.cell, `${path}.cell`, "查交通工具"),
    layer: numberOrNull(body.layer, `${path}.layer`, "查交通工具"),
    direction: numberOrNull(body.direction, `${path}.direction`, "查交通工具"),
    enabled: booleanOrNull(body.enabled, `${path}.enabled`, "查交通工具"),
    riding: booleanOrNull(body.riding, `${path}.riding`, "查交通工具"),
  };
}
