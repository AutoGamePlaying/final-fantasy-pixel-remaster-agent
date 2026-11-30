/**
 * The one save slot this project owns and the display-order mapping the save list needs.
 * 10-29: FF5 also writes slot 20, like the five games restarted for the new engine; a list
 * that stops at 19 must never confirm on the wrong slot.
 *
 * The game's display order starts with the two autosave slots `[21, 22]` and then `[1..20]`;
 * `saveui.slots` keeps that order and `cursor` indexes it, while `current` is the highlighted
 * slot id itself.
 */

import type { SaveUi } from "../../io/index.ts";

/** The only slot this project writes; reading any other would touch the user's saves. */
export const SAVE_SLOT = 20;

export function highlightedSlot(ui: SaveUi): number | null {
  const { slots, cursor } = ui;
  if (cursor !== null && cursor >= 0 && cursor < slots.length) {
    return slots[cursor] ?? null;
  }
  return ui.current;
}
