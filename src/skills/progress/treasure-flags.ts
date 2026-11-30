/**
 * Task 135 (11-11): reading the bridge's whole-game treasure flag table. The old `entities`
 * read only covered the loaded map, so a client restart forgot that a town's chests were open
 * and kept planning the same section. Bridge 0.14.8 answers every master flag at once; an older
 * bridge answers "unknown op", which must fall back to the entity read silently, and the title
 * screen or a save load answers "not ready" instead of an error. Read through `createGameClient`
 * and the typed `TreasureFlags` reply (docs/migration-plan.md §3, §6 M5).
 */

import { createGameClient } from "../../io/index.ts";
import type { GameIO, TreasureFlags } from "../../io/index.ts";
import { describeError } from "../../shared/index.ts";

/** What one treasure-flag read means to the caller. */
export type TreasureFlagRead =
  | {
      readonly kind: "flags";
      /** Flag id → true/false; null means the game threw while reading that one flag. */
      readonly flags: ReadonlyMap<number, boolean | null>;
      readonly total: number;
    }
  /** The title screen or a save load: the master data or the party is not ready yet. */
  | { readonly kind: "not-ready" }
  /** A bridge older than 0.14.8: the caller keeps its entity-based fallback. */
  | { readonly kind: "unsupported" }
  | { readonly kind: "error"; readonly error: string };

/** What an old bridge calls an op it does not know (`未知的 op:treasureflags`). */
const UNKNOWN_OP = /未知的\s*op|unknown\s+op/iu;

/** Turn one typed reply into the caller's three-way choice; never throws. */
export function classifyTreasureFlags(read: TreasureFlags): TreasureFlagRead {
  if (!read.ready) return { kind: "not-ready" };
  return { kind: "flags", flags: read.flags, total: read.total };
}

/**
 * Read the flag table through the typed client. A broken reply or a bridge error is returned as
 * `error`, an older bridge's unknown op as `unsupported`, so this never throws at the caller.
 */
export async function readTreasureFlags(io: GameIO): Promise<TreasureFlagRead> {
  try {
    return classifyTreasureFlags(await createGameClient(io).treasureflags());
  } catch (error) {
    const message = describeError(error);
    return UNKNOWN_OP.test(message) ? { kind: "unsupported" } : { kind: "error", error: message };
  }
}
