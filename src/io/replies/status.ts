/**
 * `send("status")`: whether the game window can receive keys. The bridge's virtual gamepad
 * needs no foreground window, so `gameButtons:true` means "ready" even when `focused` is false
 * (10-27: the game host stays usable while the game plays).
 */

import { booleanOrFalse, directReply, errorOf, okOf, stringOrNull } from "./common.ts";

export interface GameStatus {
  readonly ok: boolean;
  /** The game's window is in front and is the Unity window. */
  readonly focused: boolean;
  /** The lock screen (LockApp/LogonUI) is in front; never press keys then. */
  readonly locked: boolean;
  /** The foreground window's name, for a readable failure message. */
  readonly foreground: string | null;
  /** True when keys go through the in-game virtual gamepad, which needs no focus. */
  readonly gameButtons: boolean;
  readonly error: string | null;
}

export function parseStatus(reply: unknown): GameStatus {
  const body = directReply(reply, "查按键状态");
  return {
    ok: okOf(body, "查按键状态"),
    focused: booleanOrFalse(body.focused, "focused", "查按键状态"),
    locked: booleanOrFalse(body.locked, "locked", "查按键状态"),
    foreground: stringOrNull(body.foreground, "foreground", "查按键状态"),
    gameButtons: booleanOrFalse(body.gameButtons, "gameButtons", "查按键状态"),
    error: errorOf(body, "查按键状态"),
  };
}
