/**
 * The bag, as the battle loop reads it (task 14): held items by display name, and the count the
 * rules see after subtracting what was already ordered this battle. io has already stripped
 * the icon tags, so names compare directly with the plan's item names.
 * Corresponds to docs/migration-plan.md §3 and §6 M5; migrated from the old repository's
 * engine/skills/battle.ts (heldItems).
 */

import type { GameIO } from "../../../io/index.ts";
import { menuContext, type MenuContext } from "../../menu/context.ts";

/** The bag by display name. */
export async function heldItems(io: GameIO): Promise<Record<string, number>> {
  return await heldItemsWith(menuContext(io));
}

/** The same read with an already built client (the fight loop reads it every turn). */
export async function heldItemsWith(context: MenuContext): Promise<Record<string, number>> {
  const held: Record<string, number> = {};
  for (const item of (await context.client.items()).normal) {
    const name = item.name?.trim() ?? "";
    if (name === "") continue;
    held[name] = item.count ?? 0;
  }
  return held;
}

/**
 * What the rules read: the bag less what was already ordered this battle, whichever is fewer.
 * `bag` is the bag as it began and `ordered` what was ordered since (10-20: three potions went
 * where one was meant).
 */
export function itemsForRules(
  current: Readonly<Record<string, number>>,
  bag: Readonly<Record<string, number>>,
  ordered: Readonly<Record<string, number>>,
): Record<string, number> {
  if (Object.keys(bag).length === 0 || Object.keys(ordered).length === 0) return { ...current };
  const reduced: Record<string, number> = {};
  for (const [name, count] of Object.entries(current)) {
    const remaining = Math.max(0, Math.min(count, (bag[name] ?? count) - (ordered[name] ?? 0)));
    reduced[name] = remaining;
  }
  return reduced;
}
