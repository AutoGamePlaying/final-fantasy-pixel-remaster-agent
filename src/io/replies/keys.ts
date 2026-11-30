/**
 * Replies to `keys`, `hold` and `stop` (bridge/README.md `虚拟手柄`). `keys` returns `sent`
 * and `via`; `hold` and `stop` only confirm the action. A failed command still has `ok:false`
 * and a Chinese `error`, so callers must look at `ok` before trusting the action.
 */

import { directReply, errorOf, numberOrNull, okOf, stringOrNull } from "./common.ts";

export interface KeysReply {
  /** True when every key was pressed. */
  readonly ok: boolean;
  /** Number of key presses delivered; null for an older agent that omits it. */
  readonly sent: number | null;
  /** `game` for the virtual gamepad, `sendinput` for the real keyboard; null when omitted. */
  readonly via: string | null;
  /** Failure text; null on success. */
  readonly error: string | null;
}

export interface ActionResult {
  /** True when the hold/stop request was accepted. */
  readonly ok: boolean;
  readonly error: string | null;
}

export function parseKeys(reply: unknown): KeysReply {
  const body = directReply(reply, "按键");
  return {
    ok: okOf(body, "按键"),
    sent: numberOrNull(body.sent, "sent", "按键"),
    via: stringOrNull(body.via, "via", "按键"),
    error: errorOf(body, "按键"),
  };
}

export function parseActionResult(reply: unknown, action: string): ActionResult {
  const body = directReply(reply, action);
  return { ok: okOf(body, action), error: errorOf(body, action) };
}

export function parseHold(reply: unknown): ActionResult {
  return parseActionResult(reply, "按住按键");
}

export function parseStop(reply: unknown): ActionResult {
  return parseActionResult(reply, "停止按键");
}
