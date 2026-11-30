/**
 * Running from a battle: hold L1+R1 until the battle scene is gone (task 14, 11-05). The
 * caller decides whether this encounter can be fled at all; a boss or a NotEscape formation
 * never reaches here from a rule table, because the executor skips its `逃跑` (Flee) rule.
 * Corresponds to docs/migration-plan.md §3 and §6 M5; migrated from the old repository's
 * engine/skills/battle.ts.
 */

import type { GameIO } from "../../../io/index.ts";
import { pyRound } from "../../../shared/index.ts";
import { menuContext, type MenuContext } from "../../menu/context.ts";
import { show } from "../../menu/format.ts";
import { backToCommands } from "./poll.ts";
import { listOpen, readMenu, targetOpen } from "./state.ts";
import type { FleeOptions, FleeResult } from "./types.ts";

/**
 * 11-05: FF5 escapes with L1+R1 held down for a moment. The bridge's `hold` keeps a virtual
 * gamepad button down for at most 5 s; renewing before that keeps both held. How long the game
 * needs, and whether an open command window swallows the keys, is not verified on the real
 * game yet (11-05 was already a game-over screen), so both are constants to tune there.
 */
export const FLEE_HOLD_MS = 2500;
export const FLEE_TIMEOUT_MS = 20_000;
export const FLEE_POLL_MS = 250;
/** Renew the hold this long before it lapses, so L1+R1 never let go (11-05 live: 8 s held). */
export const FLEE_RENEW_MARGIN_MS = 1000;
/**
 * Close an open magic/item list or target cursor before holding L1+R1. Never press cancel on
 * the command list itself: that passes the turn to the next character (10-20).
 */
export const FLEE_CLOSE_MENU = false;

function secondsText(seconds: number): string {
  return String(pyRound(seconds, 1));
}

/** Let go of both shoulders; the hold's own deadline would release them anyway. */
async function releaseFlee(context: MenuContext): Promise<void> {
  try {
    await context.client.stop();
  } catch (error) {
    // Cancellation belongs to dsh, not to a failed release: let the tool boundary see it.
    if (error instanceof Error && error.name === "AbortError") throw error;
    // A failed release is harmless: the bridge drops a held button when its ms runs out.
  }
}

/**
 * Hold L1+R1 until the battle scene is gone or `timeoutMs` runs out. Returns what happened;
 * the caller decides whether the encounter could be fled at all.
 */
export async function flee(
  io: GameIO,
  timeoutMs = FLEE_TIMEOUT_MS,
  options: FleeOptions = {},
): Promise<FleeResult> {
  return await fleeWith(menuContext(io), timeoutMs, options);
}

/** The same loop with an already built typed client (the battle loop reads the menu often). */
export async function fleeWith(
  context: MenuContext,
  timeoutMs = FLEE_TIMEOUT_MS,
  options: FleeOptions = {},
): Promise<FleeResult> {
  const started = context.io.now();
  const before = await readMenu(context);
  if (!before.battle) {
    return { fled: false, seconds: 0, reason: "战斗已经结束" };
  }
  if (options.closeMenu === true && (listOpen(before) || targetOpen(before))) {
    await backToCommands(context);
  }
  let reason = "";
  while (context.io.now() - started < timeoutMs) {
    const holdMs = Math.min(FLEE_HOLD_MS, timeoutMs - (context.io.now() - started));
    const left = await context.client.hold("PadL1", true, holdMs);
    const right = await context.client.hold("PadR1", true, holdMs);
    if (!left.ok || !right.ok) {
      reason = `按住 L1/R1 失败:${show(left.error ?? right.error)}`;
      break;
    }
    const renewAt = context.io.now() + Math.max(FLEE_POLL_MS, holdMs - FLEE_RENEW_MARGIN_MS);
    while (context.io.now() < renewAt && context.io.now() - started < timeoutMs) {
      await context.io.sleep(FLEE_POLL_MS);
      if (!(await readMenu(context)).battle) {
        const seconds = (context.io.now() - started) / 1000;
        await releaseFlee(context);
        return { fled: true, seconds, reason: "" };
      }
    }
  }
  const seconds = (context.io.now() - started) / 1000;
  await releaseFlee(context);
  return {
    fled: false,
    seconds,
    reason: reason === "" ? `按了 ${secondsText(seconds)} 秒还没逃掉` : reason,
  };
}
