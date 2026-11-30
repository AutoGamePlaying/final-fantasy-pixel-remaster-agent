/**
 * The bridge's `sample.field.moveState` names. FF5's real enum is
 * `FieldPlayerConstants.MoveState` (Walk, Dush, AirShip, Ship, LowFlying, Chocobo, Gimmick,
 * Unique); older fake-game names such as YellowChocobo or Drake never appear on the bridge.
 * This is the only moveState <-> travel-mode mapping in the repository.
 */

import type { WorldMode } from "../export/types.ts";

export type MoveStateName =
  "Walk" | "Dush" | "AirShip" | "Ship" | "LowFlying" | "Chocobo" | "Gimmick" | "Unique";

export const MOVE_STATE_NAMES: readonly MoveStateName[] = [
  "Walk",
  "Dush",
  "AirShip",
  "Ship",
  "LowFlying",
  "Chocobo",
  "Gimmick",
  "Unique",
];

/** Dush is a dash on foot; Gimmick/Unique are scripted states, not a world ride. */
export function worldModeOfMoveState(state: string): WorldMode | null {
  switch (state) {
    case "Walk":
    case "Dush":
      return "walk";
    case "AirShip":
      return "airship";
    case "Ship":
      return "ship";
    case "LowFlying":
      return "drake";
    case "Chocobo":
      return "chocobo";
    case "Gimmick":
    case "Unique":
      return null;
    default:
      return null;
  }
}

/**
 * The real bridge name for a world mode. The enum has no black-chocobo or submarine state;
 * those are reported as an error instead of inventing a name.
 */
export function moveStateOfWorldMode(mode: WorldMode): MoveStateName {
  switch (mode) {
    case "walk":
      return "Walk";
    case "ship":
      return "Ship";
    case "chocobo":
      return "Chocobo";
    case "drake":
      return "LowFlying";
    case "airship":
      return "AirShip";
    case "blackChocobo":
    case "submarine":
      throw new Error(`真机 MoveState 枚举没有 ${mode} 对应的状态；不能用假名字冒充桥插件回复`);
  }
}
