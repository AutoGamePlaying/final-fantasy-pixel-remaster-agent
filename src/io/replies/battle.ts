/**
 * `send("battle")`: the pilot agent's routine-battle loop (machine/pilot-agent.ps1
 * `Invoke-Battle`). While the battle lasts it presses Enter every few hundred milliseconds —
 * "attack the first target" on a command menu, the next page on the result screens — and stops
 * as soon as the player is back on the map. The reply carries how many presses it made and how
 * long the battle took, so the caller never has to re-read the field to know it finished.
 */

import { directReply, errorOf, numberOrNull, okOf, recordOrNull } from "./common.ts";
import { parsePositionBody, type Position } from "./pos.ts";

export interface BattleResult {
  readonly ok: boolean;
  /** Enter presses made during the battle; null when the reply omits it. */
  readonly presses: number | null;
  /** Battle wall-clock seconds; null when the reply omits it. */
  readonly seconds: number | null;
  /** The position when the battle ended; null on an early failure. */
  readonly pos: Position | null;
  readonly error: string | null;
}

const ACTION = "打战斗";

export function parseBattle(reply: unknown): BattleResult {
  const body = directReply(reply, ACTION);
  const pos = recordOrNull(body.pos, "battle.pos", ACTION);
  return {
    ok: okOf(body, ACTION),
    presses: numberOrNull(body.presses, "battle.presses", ACTION),
    seconds: numberOrNull(body.seconds, "battle.seconds", ACTION),
    pos: pos === null ? null : parsePositionBody(pos, "battle.pos"),
    error: errorOf(body, ACTION),
  };
}
