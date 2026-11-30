/**
 * The FF5 on-screen countdown carried by `pos` and `sample` (bridge 0.14.3). An older bridge
 * has no such object, so null means "watch nothing" rather than "no countdown".
 */

import { booleanOrFalse, booleanOrNull, numberOrNull, recordOrNull } from "./common.ts";

export interface GameTimer {
  /** True while the game draws the countdown (`GrobalTimer.IsDisplayUI` and not finished). */
  readonly active: boolean;
  /** Seconds left, two decimals and never negative; null while no countdown is shown. */
  readonly seconds: number | null;
  /** True while the game's timer is paused (some menus); null while no countdown is shown. */
  readonly paused: boolean | null;
}

export function parseTimer(value: unknown, path: string, action: string): GameTimer | null {
  const body = recordOrNull(value, path, action);
  if (body === null) return null;
  const seconds = numberOrNull(body.seconds, `${path}.seconds`, action);
  return {
    active: booleanOrFalse(body.active, `${path}.active`, action),
    seconds: seconds === null || seconds < 0 ? null : seconds,
    paused: booleanOrNull(body.paused, `${path}.paused`, action),
  };
}
