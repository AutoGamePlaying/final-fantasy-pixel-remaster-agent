/**
 * `query("saveui")`: the save/load slot list (bridge/README.md `查询通道` saveui). The game's
 * display order starts with the two autosave slots `[21, 22]` and then `[1..20]`; `slots` keeps
 * that order and `cursor` indexes it, while `current` is the highlighted slot id itself.
 */

import {
  booleanOrFalse,
  nullableNumbersOrEmpty,
  numberOrNull,
  recordOrNull,
  replyMember,
} from "./common.ts";

export interface SaveUi {
  readonly open: boolean;
  /** The slot id the game says is current; null when unreadable. */
  readonly current: number | null;
  /** Cursor index into `slots` (display order); null when the list is not open. */
  readonly cursor: number | null;
  /**
   * Slot ids in display order: `[21, 22, 1..20]`. 11-10: after loading from the title screen
   * the field save list is another instance; a cached title list read `open:false` while the
   * save screen was up, so this reply is re-read from the list actually showing.
   */
  readonly slots: number[];
}

export function parseSaveUi(reply: unknown): SaveUi {
  const source = recordOrNull(replyMember(reply, "saveui", "查存档列表"), "saveui", "查存档列表");
  if (source === null) return { open: false, current: null, cursor: null, slots: [] };
  return {
    open: booleanOrFalse(source.open, "saveui.open", "查存档列表"),
    current: numberOrNull(source.current, "saveui.current", "查存档列表"),
    cursor: numberOrNull(source.cursor, "saveui.cursor", "查存档列表"),
    // 0.14.9 can write null for a slot row the game cannot identify; that row is skipped.
    slots: nullableNumbersOrEmpty(source.slots, "saveui.slots", "查存档列表").filter(
      (id): id is number => id !== null,
    ),
  };
}
