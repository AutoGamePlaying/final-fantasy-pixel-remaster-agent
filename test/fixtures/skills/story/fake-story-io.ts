/** A self-contained scripted story screen. All text and ids are invented test data. */

import type { Fields, GameIO, Reply } from "../../../../src/io/types.ts";

export class FakeStoryIO implements GameIO {
  state: string | null = "Player";
  map: number | null = 3;
  sceneName: string | null = "Field";
  cell: [number, number] = [2, 4];
  dialogOpen = false;
  dialogPlaying = false;
  dialogCloses = true;
  speaker: string | null = null;
  lines: string[] = [];
  choiceOpen = false;
  choiceKind: "select" | "multiple" = "select";
  options: string[] = [];
  labels: string[] = [];
  cursor: number | null = 0;
  choiceCloses = true;
  battleActive = false;
  boss = false;
  enemies: { name: string; boss?: boolean }[] = [];
  gameoverOpen = false;
  textOpen = false;
  textName: string | null = "InputField";
  textText: string | null = "";
  unsupportedTextInput = false;
  fieldHelpCloses = true;
  storyError: string | null = null;
  storyActions: (() => void)[] = [];
  readonly calls: { op: string; fields: Fields }[] = [];
  private clock = 0;

  send(op: string, fields: Fields = {}): Promise<Reply> {
    this.calls.push({ op, fields });
    try {
      if (op === "pos") {
        return Promise.resolve({
          pos: { state: this.state, map: this.map, cell: this.cell, battle: this.battleActive },
        });
      }
      if (op === "keys") {
        for (const key of this.keyList(fields)) this.press(key);
        return Promise.resolve({ ok: true });
      }
      if (op === "story") return Promise.resolve(this.story(fields));
      throw new Error(`假剧情没有 op「${op}」`);
    } catch (error) {
      return Promise.reject(error instanceof Error ? error : new Error(String(error)));
    }
  }

  query(query: string): Promise<Reply> {
    this.calls.push({ op: `query:${query}`, fields: {} });
    try {
      if (query === "sample") return Promise.resolve({ sample: this.sample() });
      if (query === "textinput") {
        if (this.unsupportedTextInput) throw new Error("unknown_op:textinput");
        return Promise.resolve({
          textinput: {
            open: this.textOpen,
            fields: [{ name: this.textName, text: this.textText, focused: this.textOpen }],
          },
        });
      }
      throw new Error(`假剧情没有 query「${query}」`);
    } catch (error) {
      return Promise.reject(error instanceof Error ? error : new Error(String(error)));
    }
  }

  runPs(): Promise<string> {
    return Promise.reject(new Error("离线不可用"));
  }

  sleep(ms: number): Promise<void> {
    this.clock += ms;
    return Promise.resolve();
  }

  now(): number {
    return this.clock;
  }

  keys(): string[][] {
    return this.calls.filter((call) => call.op === "keys").map((call) => this.keyList(call.fields));
  }

  storyCalls(): number {
    return this.calls.filter((call) => call.op === "story").length;
  }

  private keyList(fields: Fields): string[] {
    return Array.isArray(fields.keys)
      ? fields.keys.filter((key): key is string => typeof key === "string")
      : [];
  }

  private press(key: string): void {
    if (key === "PadStart" && this.state === "FieldHelp" && this.fieldHelpCloses) {
      this.state = "Player";
    }
    if (key === "TextEnter" && this.textOpen) this.textOpen = false;
    if (key === "Enter" && !this.textOpen && this.state === "Event" && this.textText !== null) {
      this.state = "Player";
    }
    if (this.choiceOpen && key === "Down" && this.cursor !== null) {
      this.cursor = Math.min(Math.max(0, this.options.length - 1), this.cursor + 1);
    }
    if (this.choiceOpen && key === "Up" && this.cursor !== null) {
      this.cursor = Math.max(0, this.cursor - 1);
    }
    if (this.choiceOpen && key === "Enter" && this.choiceCloses) {
      this.choiceOpen = false;
      this.dialogOpen = false;
      this.state = "Player";
    }
  }

  private story(fields: Fields): Reply {
    const timeout = typeof fields.timeout === "number" ? fields.timeout : 5_000;
    this.clock += timeout;
    if (this.storyError !== null) return { ok: false, error: this.storyError, pages: 0 };
    let pages = 0;
    if (this.dialogOpen) {
      pages = 1;
      const action = this.storyActions.shift();
      if (action !== undefined) action();
      else if (this.dialogCloses) {
        this.dialogOpen = false;
        this.state = "Player";
      }
    } else {
      const action = this.storyActions.shift();
      if (action !== undefined) action();
    }
    if (this.choiceOpen) {
      return { ok: true, stop: "choice", kind: this.choiceKind, options: this.options, pages };
    }
    if (this.battleActive) return { ok: true, stop: "battle", pages };
    if (this.state === "Player" && !this.dialogOpen) {
      return { ok: true, stop: "free", pages, map: this.map, cell: this.cell };
    }
    if (this.state === "Shop" || this.state === "Menu" || this.state === "ChangeName") {
      return { ok: true, stop: `state:${this.state}`, pages };
    }
    if (this.textOpen) return { ok: true, stop: "textinput", pages };
    return { ok: false, error: "timeout", pages };
  }

  private sample(): Reply {
    const choice = {
      open: this.choiceOpen,
      options: this.options,
      labels: this.labels,
      cursor: this.cursor,
    };
    return {
      scene: { name: this.sceneName, state: this.state },
      user: { mapId: this.map },
      field: { cell: this.cell },
      dialog: {
        open: this.dialogOpen,
        playing: this.dialogPlaying,
        speaker: this.speaker,
        lines: this.lines,
      },
      choice: {
        select: this.choiceKind === "select" ? choice : null,
        multiple: this.choiceKind === "multiple" ? choice : null,
      },
      battle: {
        active: this.battleActive,
        boss: this.boss,
        notEscape: this.boss,
        enemies: this.enemies,
      },
      gameover: {
        open: this.gameoverOpen,
        prompt: this.gameoverOpen ? "continue" : null,
        cursor: this.gameoverOpen ? 0 : null,
      },
    };
  }
}
