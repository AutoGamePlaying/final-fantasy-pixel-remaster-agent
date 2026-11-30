/**
 * Free-form virtual-pad presses for menu screens no other skill understands. Story paging,
 * FieldHelp and naming live in skills/story; this module contains no second story loop.
 * Corresponds to docs/migration-plan.md §6 M5.
 */

import type { GameIO } from "../../io/index.ts";
import { menuContext, press } from "./context.ts";

/** Keys `press` accepts: the gamepad's buttons as bridge 0.10.0 names them. */
export const PRESS_KEYS: readonly string[] = [
  "Enter",
  "Backspace",
  "Up",
  "Down",
  "Left",
  "Right",
  "Tab",
  "PadStart",
  "PadWest",
];

/** The `press` argument: 1–6 keys, all from PRESS_KEYS. */
export function pressKeys(value: unknown): string[] {
  const raw = Array.isArray(value) ? value : [];
  const keys = raw.map((key) => (typeof key === "string" ? key : ""));
  if (keys.length === 0) throw new Error("press 至少要 1 个按键");
  if (keys.length > 6) throw new Error(`press 一次最多按 6 个键,这次给了 ${keys.length} 个`);
  const invalid = keys.filter((key) => !PRESS_KEYS.includes(key));
  if (invalid.length > 0) {
    throw new Error(
      `press 不接受这些键:${invalid.map((key) => key || "?").join("、")};` +
        `可选:${PRESS_KEYS.join("、")}`,
    );
  }
  return keys;
}

/** Press the keys through the game's virtual pad and give the screen a moment to change. */
export async function pressOnScreen(io: GameIO, keys: readonly string[]): Promise<void> {
  const context = menuContext(io);
  await press(context, [...keys], { gap: 250, via: "game" });
  await context.io.sleep(500);
}
