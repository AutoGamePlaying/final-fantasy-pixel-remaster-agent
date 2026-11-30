/**
 * `query("treasureflags")`: every master TreasureBox flag at once (bridge 0.14.8). `flags` is
 * keyed by the game's flag id as a decimal string; a flag whose read threw is null. At the
 * title screen or while loading a save the reply is `{ready:false}` instead.
 */

import { booleanOrFalse, numberOrNull, recordOrNull, replyMember } from "./common.ts";

export interface TreasureFlags {
  /**
   * True when the bridge sent the flag table. The 0.14.11 success reply omits `ready` and only
   * carries `flags`; `{ready:false}` has no table. 11-24 live: treating a missing `ready` as
   * false made every successful read look not-ready.
   */
  readonly ready: boolean;
  /** Flag id → opened (true/false) or null when the game threw reading that flag. */
  readonly flags: ReadonlyMap<number, boolean | null>;
  /** Number of distinct flags the bridge reported. */
  readonly total: number;
}

export function parseTreasureFlags(reply: unknown): TreasureFlags {
  const body = recordOrNull(
    replyMember(reply, "treasureflags", "查宝箱旗标"),
    "treasureflags",
    "查宝箱旗标",
  );
  if (body === null) return { ready: false, flags: new Map(), total: 0 };
  const raw = recordOrNull(body.flags, "treasureflags.flags", "查宝箱旗标");
  // 11-24 live: C# writes `{flags,total}` on success and `{ready:false}` when not ready.
  const ready =
    body.ready === undefined || body.ready === null
      ? raw !== null
      : booleanOrFalse(body.ready, "treasureflags.ready", "查宝箱旗标");
  const flags = new Map<number, boolean | null>();
  if (raw !== null) {
    for (const [key, item] of Object.entries(raw)) {
      const id = Number.parseInt(key, 10);
      if (!Number.isInteger(id) || id < 0) continue;
      if (item !== true && item !== false && item !== null) {
        throw new Error(`查宝箱旗标失败:treasureflags.flags[${key}] 不是布尔值或 null`);
      }
      flags.set(id, item);
    }
  }
  return {
    ready,
    flags,
    total: numberOrNull(body.total, "treasureflags.total", "查宝箱旗标") ?? flags.size,
  };
}
