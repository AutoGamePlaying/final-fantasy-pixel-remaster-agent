/**
 * `send("story")`: page the dialog at reading speed until the game needs a decision. The pilot
 * agent (machine/pilot-agent.ps1 `Invoke-Story`) stops on a choice, a battle, a shop/menu, a
 * naming box or when the player is free again; it never answers a choice. `pages` counts the
 * Enter presses it made.
 */

import {
  cellOrNull,
  directReply,
  errorOf,
  numberOrNull,
  okOf,
  stringOrNull,
  stringsOrEmpty,
  type Cell,
} from "./common.ts";

export interface StoryResult {
  readonly ok: boolean;
  /** Failure text when `ok` is false (e.g. timeout); null otherwise. */
  readonly error: string | null;
  /** Why paging stopped: choice, battle, free, textinput, state:<MainState> ...; null on failure. */
  readonly stop: string | null;
  /** Choice kind (`select` / `multiple`) when it stopped on a choice. */
  readonly kind: string | null;
  /** Choice labels when it stopped on a choice. */
  readonly options: string[];
  /** Dialog pages advanced in this call. */
  readonly pages: number;
  /** Map and cell when it stopped on the free field; null otherwise. */
  readonly map: number | null;
  readonly cell: Cell | null;
}

export function parseStory(reply: unknown): StoryResult {
  const body = directReply(reply, "翻剧情");
  return {
    ok: okOf(body, "翻剧情"),
    error: errorOf(body, "翻剧情"),
    stop: stringOrNull(body.stop, "stop", "翻剧情"),
    kind: stringOrNull(body.kind, "kind", "翻剧情"),
    options: stringsOrEmpty(body.options, "options", "翻剧情"),
    pages: numberOrNull(body.pages, "pages", "翻剧情") ?? 0,
    map: numberOrNull(body.map, "map", "翻剧情"),
    cell: cellOrNull(body.cell, "cell", "翻剧情"),
  };
}
