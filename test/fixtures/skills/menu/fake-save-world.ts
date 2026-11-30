/**
 * A scripted save/load world for the menu skills: the field menu, the save list, the overwrite
 * and load confirmations, the title screen's Enter-to-open-list loop and the loading wait. It
 * implements GameIO, so tests exercise the typed client and the real key flow.
 *
 * The display order is the bridge's `[21, 22, 1..20]`; `slots` can be overridden to model a
 * list that stops early (10-29: a list that stops at 19 must not confirm on slot 20).
 */

import type { Fields, Reply } from "../../../../src/io/types.ts";
import { expandKeys, FakeMenuIO } from "./fake-menu-io.ts";

const DEFAULT_COMMANDS = [
  "Item",
  "Magic",
  "Equipment",
  "Job",
  "Ability",
  "Status",
  "Sort",
  "Config",
  "Interruption",
  "Save",
  "Load",
];

const FULL_SLOTS = [21, 22, ...Array.from({ length: 20 }, (_, index) => index + 1)];

type Stage = "field" | "menu" | "list" | "confirm" | "saved" | "title" | "loading" | "loaded";

export interface FakeSaveWorldOptions {
  readonly mode?: "save" | "load";
  readonly slots?: readonly number[];
  readonly commands?: readonly string[];
  readonly menuCursor?: number | null;
  /** False keeps the menu cursor where it is, to test a stuck reading. */
  readonly menuMoves?: boolean;
  /** Start on the title screen; this many Enter presses open the load list. */
  readonly titlePresses?: number;
  /** Slot 20 is already written, so saving asks the overwrite question (cursor on No). */
  readonly occupied?: boolean;
  readonly timer?: { readonly active: boolean; readonly seconds: number | null };
  readonly saves?: number;
}

export class FakeSaveWorld extends FakeMenuIO {
  readonly mode: "save" | "load";
  readonly slots: number[];
  readonly commands: readonly string[];
  readonly titlePresses: number;
  readonly occupied: boolean;
  readonly timer: { readonly active: boolean; readonly seconds: number | null } | undefined;
  readonly menuMoves: boolean;
  stage: Stage;
  menuCursor: number | null;
  listCursor = 0;
  confirmYes = false;
  saves: number;
  titleEnters = 0;
  private loadedAt = 0;

  constructor(options: FakeSaveWorldOptions = {}) {
    super();
    this.mode = options.mode ?? (options.titlePresses === undefined ? "save" : "load");
    this.slots = [...(options.slots ?? FULL_SLOTS)];
    this.commands = [...(options.commands ?? DEFAULT_COMMANDS)];
    this.menuCursor = options.menuCursor === undefined ? 0 : options.menuCursor;
    this.menuMoves = options.menuMoves !== false;
    this.titlePresses = options.titlePresses ?? 0;
    this.occupied = options.occupied === true;
    this.timer = options.timer;
    this.saves = options.saves ?? 0;
    this.stage = this.titlePresses > 0 ? "title" : "field";
  }

  protected answerSend(op: string, fields: Fields): Reply {
    if (op === "leave") {
      this.stage = "field";
      return { ok: true, presses: 1, pos: { state: "Player" } };
    }
    if (op === "pos") {
      if (this.stage === "loading" && this.now() >= this.loadedAt + 500) this.stage = "loaded";
      return {
        pos: {
          state:
            this.stage === "field" || this.stage === "saved" || this.stage === "loaded"
              ? "Player"
              : this.stage === "title"
                ? "Event"
                : "Menu",
          map: this.stage === "loaded" ? 30 : 1,
          cell: this.stage === "loaded" ? [12, 8] : [0, 0],
          saves: this.saves,
        },
      };
    }
    if (op === "keys") {
      for (const key of expandKeys(fields)) this.step(key);
      return { ok: true };
    }
    throw new Error(`假存档世界没有 op「${op}」`);
  }

  protected answerQuery(q: string): Reply {
    if (q === "menu") {
      return {
        menu:
          this.stage === "menu"
            ? {
                open: true,
                commands: this.commandIds(),
                cursor: this.menuCursor,
              }
            : { open: false },
      };
    }
    if (q === "saveui") {
      const open = this.stage === "list" || this.stage === "confirm";
      return {
        saveui: {
          open,
          cursor: open ? this.listCursor : null,
          current: open ? (this.slots[this.listCursor] ?? null) : null,
          slots: open ? this.slots : [],
        },
      };
    }
    if (q === "sample") {
      return {
        sample: {
          user: { gil: 5000 },
          ...(this.timer === undefined ? {} : { timer: this.timer }),
        },
      };
    }
    if (q === "textinput") return { textinput: { open: false, fields: [] } };
    throw new Error(`假存档世界没有 query「${q}」`);
  }

  private commandIds(): Reply[] {
    return this.commands.map((id) => ({
      id,
      enabled: id === "Save" ? true : id === "Load" ? true : undefined,
    }));
  }

  private step(key: string): void {
    if (this.stage === "title") {
      if (key !== "Enter") return;
      this.titleEnters += 1;
      if (this.titleEnters >= this.titlePresses) {
        this.stage = "list";
        this.listCursor = 0;
      }
      return;
    }
    if (this.stage === "field") {
      if (key === "Tab") {
        this.stage = "menu";
        if (this.menuCursor !== null) this.menuCursor = 0;
      }
      return;
    }
    if (this.stage === "menu") {
      if (!this.menuMoves) return;
      if (key === "Down") {
        this.menuCursor = Math.min(this.commands.length - 1, (this.menuCursor ?? 0) + 1);
      } else if (key === "Up") {
        this.menuCursor = Math.max(0, (this.menuCursor ?? 0) - 1);
      } else if (key === "Enter") {
        const command = this.commands[this.menuCursor ?? 0];
        if (command === "Save" && this.mode === "save") {
          this.stage = "list";
          this.listCursor = 0;
        } else if (command === "Load" && this.mode === "load") {
          this.stage = "list";
          this.listCursor = 0;
        }
      }
      return;
    }
    if (this.stage === "saved") {
      if (key === "Enter") this.stage = "field";
      return;
    }
    if (this.stage === "list" || this.stage === "confirm") {
      if (key === "Down") {
        this.listCursor = Math.min(this.slots.length - 1, this.listCursor + 1);
      } else if (key === "Up") {
        this.listCursor = Math.max(0, this.listCursor - 1);
      } else if (key === "Left" && this.stage === "confirm") {
        this.confirmYes = true;
      } else if (key === "Enter") {
        this.enterList();
      }
    }
  }

  private enterList(): void {
    const slot = this.slots[this.listCursor];
    if (slot !== 20) return;
    if (this.stage === "list") {
      if (this.mode === "load" || this.occupied) {
        this.stage = "confirm";
        this.confirmYes = false;
      } else {
        this.saves += 1;
        this.stage = "saved";
      }
      return;
    }
    if (!this.confirmYes) return;
    if (this.mode === "save") {
      this.saves += 1;
      this.stage = "saved";
    } else {
      this.stage = "loading";
      this.loadedAt = this.now();
    }
  }
}
