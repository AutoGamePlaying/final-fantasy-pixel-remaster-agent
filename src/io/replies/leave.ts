/**
 * `send("leave")`: the pilot agent's composite "back out of shops and menus" op
 * (machine/pilot-agent.ps1 `Invoke-Leave`). It presses Backspace up to 8 times, waits 450 ms
 * after each press, stops when the player can move again, and stops on the game window's
 * button blocker. The reply carries how many returns it pressed and the last position, so a
 * failure can say what screen it stopped on.
 */

import { directReply, errorOf, numberOrNull, okOf, recordOrNull } from "./common.ts";
import { parsePositionBody, type Position } from "./pos.ts";

export interface LeaveResult {
  readonly ok: boolean;
  /** Backspace presses made before the player was free; null when the reply omits it. */
  readonly presses: number | null;
  /** The position after leaving (or where the blocker stopped it); null when omitted. */
  readonly pos: Position | null;
  readonly error: string | null;
}

const ACTION = "退出菜单";

export function parseLeave(reply: unknown): LeaveResult {
  const body = directReply(reply, ACTION);
  const pos = recordOrNull(body.pos, "leave.pos", ACTION);
  return {
    ok: okOf(body, ACTION),
    presses: numberOrNull(body.presses, "leave.presses", ACTION),
    pos: pos === null ? null : parsePositionBody(pos, "leave.pos"),
    error: errorOf(body, ACTION),
  };
}
