import assert from "node:assert/strict";
import test from "node:test";
import type { Fields, Reply } from "../../../src/io/types.ts";
import { readGameover, recoverFromGameover } from "../../../src/skills/menu/gameover.ts";
import { FakeMenuIO } from "../../fixtures/skills/menu/fake-menu-io.ts";

type Stage = "continue" | "to-title" | "title" | "saveui" | "confirm" | "loading" | "loaded";

const SLOTS = [1, 2, 20];

class FakeGameoverWorld extends FakeMenuIO {
  stage: Stage = "continue";
  gameoverCursor: number | null = 0;
  titleCursor = 0;
  saveCursor = 0;
  /** Let Right/Left move the continue cursor; false models a wrong reading. */
  cursorMoves = true;
  oldBridge = false;
  titleAlwaysClosed = false;
  commandSelect = false;
  private loadedAt = 0;

  protected answerSend(op: string, fields: Fields): Reply {
    if (op === "pos") {
      if (this.stage === "loading" && this.now() >= this.loadedAt + 500) this.stage = "loaded";
      return this.stage === "loaded"
        ? { pos: { state: "Player", map: 30, cell: [4, 5], saves: 7 } }
        : { pos: { state: "Event", map: 71, cell: [1, 1], saves: 6 } };
    }
    if (op === "keys") {
      const keys = Array.isArray(fields.keys) ? fields.keys : [];
      for (const raw of keys) {
        if (typeof raw !== "string") continue;
        const [key = "", count] = raw.split("*");
        for (let i = 0; i < (count === undefined ? 1 : Number(count)); i++) this.press(key);
      }
      return { ok: true };
    }
    throw new Error(`假游戏结束世界没有 op「${op}」`);
  }

  protected answerQuery(q: string): Reply {
    if (q === "sample") {
      return {
        sample: {
          gameover: this.oldBridge
            ? undefined
            : this.commandSelect
              ? {
                  open: true,
                  prompt: null,
                  state: "CommandSelect",
                  cursor: 0,
                  autosave: null,
                }
              : this.stage === "continue"
                ? {
                    open: true,
                    prompt: "continue",
                    state: "SaveLoadPopup",
                    cursor: this.gameoverCursor,
                    autosave: { map: "测试城", label: "自动保存", time: "00:10" },
                  }
                : this.stage === "to-title"
                  ? {
                      open: true,
                      prompt: "to-title",
                      state: "BackTitlePopup",
                      cursor: this.gameoverCursor,
                      autosave: null,
                    }
                  : { open: false, prompt: null, state: null, cursor: null, autosave: null },
        },
      };
    }
    if (q === "title") {
      const open = !this.titleAlwaysClosed && (this.stage === "title" || this.stage === "saveui");
      return {
        title: {
          open,
          cursor: open ? this.titleCursor : null,
          commands: open
            ? [
                { id: "NewGame", name: "新游戏", defaultColor: true },
                { id: "LoadGame", name: "读取", defaultColor: true },
              ]
            : [],
        },
      };
    }
    if (q === "saveui") {
      const open = this.stage === "saveui" || this.stage === "confirm";
      return {
        saveui: {
          open,
          cursor: open ? this.saveCursor : null,
          current: open ? (SLOTS[this.saveCursor] ?? null) : null,
          slots: open ? SLOTS : [],
        },
      };
    }
    throw new Error(`假游戏结束世界没有 query「${q}」`);
  }

  private press(key: string): void {
    if (this.stage === "continue") {
      // 11-10 real device: `是`/`否` (Yes/No) sit side by side, so Right/Left move the cursor.
      if (key === "Right" && this.cursorMoves) this.gameoverCursor = 1;
      else if (key === "Left" && this.cursorMoves) this.gameoverCursor = 0;
      else if (key === "Enter") {
        this.stage = "to-title";
        this.gameoverCursor = 1;
      }
      return;
    }
    if (this.stage === "to-title") {
      if (key === "Left") this.gameoverCursor = 0;
      else if (key === "Right") this.gameoverCursor = 1;
      else if (key === "Enter") {
        this.stage = "title";
        this.titleCursor = 0;
      }
      return;
    }
    if (this.stage === "title") {
      if (key === "Down") this.titleCursor = Math.min(1, this.titleCursor + 1);
      else if (key === "Up") this.titleCursor = Math.max(0, this.titleCursor - 1);
      else if (key === "Enter" && this.titleCursor === 1) {
        this.stage = "saveui";
        this.saveCursor = 0;
      }
      return;
    }
    if (this.stage === "saveui") {
      if (key === "Down") this.saveCursor = Math.min(SLOTS.length - 1, this.saveCursor + 1);
      else if (key === "Up") this.saveCursor = Math.max(0, this.saveCursor - 1);
      else if (key === "Enter" && SLOTS[this.saveCursor] === 20) this.stage = "confirm";
      return;
    }
    if (this.stage === "confirm" && key === "Enter") {
      this.stage = "loading";
      this.loadedAt = this.now();
    }
  }
}

void test("the game-over flow picks 否, then 是, then LoadGame and slot 20", async () => {
  const world = new FakeGameoverWorld();
  assert.equal(
    await recoverFromGameover(world, 20),
    "游戏结束了(倒计时到点/全灭),已回标题读 20 号位第 7 次存档，现在在地图 30 (4,5)",
  );
  assert.equal(world.stage, "loaded");
  assert.deepEqual(world.keys(), [
    ["Right"],
    ["Enter"],
    ["Left"],
    ["Enter"],
    ["Down"],
    ["Enter"],
    ["Down*2"],
    ["Enter"],
    ["Left"],
    ["Enter"],
  ]);
});

void test("a wrong cursor reading stops before any Enter", async () => {
  const world = new FakeGameoverWorld();
  world.cursorMoves = false;
  await assert.rejects(recoverFromGameover(world, 20), /光标没能到第 1 项/);
  assert.deepEqual(world.keys(), [
    ["Right"],
    ["Right"],
    ["Right"],
    ["Right"],
    ["Right"],
    ["Right"],
  ]);
  assert.equal(world.stage, "continue");
});

void test("a null cursor stops without pressing anything", async () => {
  const world = new FakeGameoverWorld();
  world.gameoverCursor = null;
  await assert.rejects(recoverFromGameover(world, 20), /读不到光标/);
  assert.deepEqual(world.keys(), []);
});

void test("an old bridge without a gameover field does nothing", async () => {
  const world = new FakeGameoverWorld();
  world.oldBridge = true;
  assert.equal(await readGameover(world), null);
  assert.equal(await recoverFromGameover(world, 20), null);
  assert.deepEqual(world.keys(), []);
});

void test("recoverFromGameover refuses a slot other than 20 before any key", async () => {
  const world = new FakeGameoverWorld();
  await assert.rejects(recoverFromGameover(world, 19), /只允许读取 20 号位/);
  assert.deepEqual(world.keys(), []);
});

void test("recoverFromGameover stops when the title never opens", async () => {
  const world = new FakeGameoverWorld();
  world.titleAlwaysClosed = true;
  await assert.rejects(recoverFromGameover(world, 20), /等不到标题画面/);
  assert.equal(world.stage, "title");
});

void test("an unrecognized popup state stops without pressing a key", async () => {
  const world = new FakeGameoverWorld();
  world.commandSelect = true;
  await assert.rejects(recoverFromGameover(world, 20), /弹窗类型还没核对\(CommandSelect\)/);
  assert.deepEqual(world.keys(), []);
});
