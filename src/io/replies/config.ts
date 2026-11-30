/**
 * `query("config")`: the game's saved settings and the running battle's auto switch (bridge
 * 0.14.2). Indices are the raw values in `ConfigSaveData`; `battleMode` is the game's own
 * wait/active mapping. `battleAuto` is the current battle's switch, null outside battle;
 * `isKeepAutoBattle` only says whether to carry it across battles.
 */

import {
  booleanOrNull,
  nameOrNull,
  numberOrNull,
  recordOrNull,
  replyMember,
  stringOrNull,
} from "./common.ts";

export interface GameConfig {
  readonly isKeepAutoBattle: boolean | null;
  readonly battleModeIndex: number | null;
  /** `wait` / `active` from the game's own mapping; null when it cannot be mapped. */
  readonly battleMode: "wait" | "active" | null;
  readonly battleSpeedIndex: number | null;
  readonly battleMessageSpeedIndex: number | null;
  readonly messageSpeed: number | null;
  /** Raw `IsAutoDash` value (0/1 on FF5). */
  readonly isAutoDash: number | null;
  readonly reequipIndex: number | null;
  readonly isCursorMemory: boolean | null;
  /** Raw `BattleModeButton` enum value. */
  readonly battleModeButton: number | null;
  readonly battleModeButtonName: string | null;
  /** Current battle's auto switch; null outside battle. */
  readonly battleAuto: boolean | null;
}

export function parseConfig(reply: unknown): GameConfig | null {
  const body = recordOrNull(replyMember(reply, "config", "查设置"), "config", "查设置");
  if (body === null) return null;
  const mode = stringOrNull(body.battleMode, "config.battleMode", "查设置");
  return {
    isKeepAutoBattle: booleanOrNull(body.isKeepAutoBattle, "config.isKeepAutoBattle", "查设置"),
    battleModeIndex: numberOrNull(body.battleModeIndex, "config.battleModeIndex", "查设置"),
    battleMode: mode === "wait" || mode === "active" ? mode : null,
    battleSpeedIndex: numberOrNull(body.battleSpeedIndex, "config.battleSpeedIndex", "查设置"),
    battleMessageSpeedIndex: numberOrNull(
      body.battleMessageSpeedIndex,
      "config.battleMessageSpeedIndex",
      "查设置",
    ),
    messageSpeed: numberOrNull(body.messageSpeed, "config.messageSpeed", "查设置"),
    isAutoDash: numberOrNull(body.isAutoDash, "config.isAutoDash", "查设置"),
    reequipIndex: numberOrNull(body.reequipIndex, "config.reequipIndex", "查设置"),
    isCursorMemory: booleanOrNull(body.isCursorMemory, "config.isCursorMemory", "查设置"),
    battleModeButton: numberOrNull(body.battleModeButton, "config.battleModeButton", "查设置"),
    battleModeButtonName: nameOrNull(
      body.battleModeButtonName,
      "config.battleModeButtonName",
      "查设置",
    ),
    battleAuto: booleanOrNull(body.battleAuto, "config.battleAuto", "查设置"),
  };
}
