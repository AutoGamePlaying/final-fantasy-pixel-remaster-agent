/**
 * A self-made GameIO for the travel tests that exercise `skills/interact.interactAt`. It reuses
 * the interaction fixture and adds the travel-side vehicle query; the script answers Enter with
 * either a two-page dialog followed by a map change or an open choice, never answering it.
 */

import type { Cell, Fields, GameIO, Reply } from "../../../../src/io/index.ts";
import { FakeInteractIO } from "../interact/fake-interact-io.ts";

export interface InteractScript {
  readonly toMap: number;
  readonly toCell: Cell;
  /** Dialog pages shown after the confirm, then the script changes the map. */
  readonly pages?: readonly string[];
  /** A choice opened by the confirm; travel must stop and hand it back, not answer it. */
  readonly choice?: {
    readonly question: string;
    readonly options: readonly string[];
  };
}

export interface InteractWorld {
  readonly io: GameIO;
  readonly base: FakeInteractIO;
}

/** A one-object world: `from` is the party's start and the script starts on confirm. */
export function interactWorld(fromMap: number, from: Cell, script: InteractScript): InteractWorld {
  const base = new FakeInteractIO();
  base.mapId = fromMap;
  base.cell = [...from];
  let page = 0;

  base.onKeys = (keys) => {
    if (!keys.includes("Enter")) return;
    if (script.choice !== undefined) {
      base.state = "Event";
      base.choiceOpen = true;
      base.choiceKind = "select";
      base.choiceOptions = [...script.choice.options];
      base.dialog = true;
      base.dialogLines = [script.choice.question];
      return;
    }
    if (script.pages === undefined || script.pages.length === 0) return;
    page = 0;
    base.state = "Message";
    base.dialog = true;
    base.dialogLines = [script.pages[0] ?? ""];
  };

  const storyStep = (): Reply => {
    if (!base.dialog) return { ok: true, pages: 0, stop: "free" };
    base.storyPages += 1;
    if (script.pages !== undefined && page + 1 < script.pages.length) {
      page += 1;
      base.dialogLines = [script.pages[page] ?? ""];
      return { ok: true, pages: 1, stop: "free" };
    }
    // The last page ends the dialog and the script's ChangeMap lands on the target.
    base.dialog = false;
    base.state = "Player";
    base.dialogLines = [];
    base.mapId = script.toMap;
    base.cell = [...script.toCell];
    return { ok: true, pages: 1, stop: "free" };
  };

  const io: GameIO = {
    send: (op: string, fields: Fields = {}) =>
      op === "story" ? Promise.resolve(storyStep()) : base.send(op, fields),
    query: (query: string, fields: Fields = {}) =>
      query === "vehicles"
        ? Promise.resolve({ ok: true, vehicles: { ready: true, list: [] } })
        : base.query(query, fields),
    runPs: () => base.runPs(),
    sleep: (ms: number) => base.sleep(ms),
    now: () => base.now(),
  };
  return { io, base };
}
