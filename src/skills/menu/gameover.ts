/**
 * The game-over prompts FF5 opens after a wipe or the escape countdown running out. The
 * user's 11-10 rule: never load the automatic save; go back to the title and load slot 20.
 * Every key is checked against the typed reading first (prompt + cursor, then the title's
 * commands, then the save list's highlighted slot), so a wrong cursor stops the flow instead of
 * pressing blindly. An older bridge without the `gameover` field does nothing at all.
 *
 * The title menu is read through the io layer's typed `client.title()` reply (the bridge's
 * `title` query), so every command and cursor reading is checked before the next key.
 *
 * Corresponds to docs/migration-plan.md §6 M5; migrated from the old repository's
 * skills/gameover.ts.
 */

import type { GameIO, Gameover, Title } from "../../io/index.ts";
import { menuContext, press, type MenuContext } from "./context.ts";
import { show } from "./format.ts";
import { SAVE_SLOT } from "./slots.ts";
import { saveUi } from "./save.ts";
import { moveToSlot } from "./save.ts";
import { highlightedSlot } from "./slots.ts";

const STORY_TIMEOUT_MS = 120_000;
const KEY_GAP_MS = 250;

/** Read `sample.gameover`; null on an older bridge (no field) or a failed read. */
export async function readGameover(io: GameIO): Promise<Gameover | null> {
  const context = menuContext(io);
  return (await context.client.sample()).gameover;
}

/** The line a failure reports: what the popup actually says now. */
function describe(state: Gameover | null): string {
  if (state === null) return "读不到 gameover";
  if (!state.open) return "弹窗已经关了";
  const prompt =
    state.prompt === "continue"
      ? "要从最新的保存数据开始吗"
      : state.prompt === "to-title"
        ? "返回标题画面"
        : state.state === null
          ? "prompt 读不到"
          : `这个弹窗类型还没核对(${state.state})`;
  return `${prompt}，光标 ${state.cursor === null ? "读不到" : String(state.cursor)}`;
}

async function pressGame(context: MenuContext, keys: readonly string[], gap = KEY_GAP_MS) {
  await press(context, [...keys], { gap, via: "game" });
}

/**
 * Move the game-over cursor to `target`, reading the popup before every key and after it. A
 * changed prompt or a cursor that does not land where asked is a stop, never a blind Enter.
 */
async function moveCursor(
  context: MenuContext,
  before: Gameover,
  target: number,
): Promise<Gameover> {
  let state = before;
  for (let tries = 0; tries < 6; tries++) {
    if (state.cursor === target) return state;
    if (state.cursor === null) throw new Error(`读不到光标:${describe(state)};没有按键`);
    // 11-10 real device: the two popups lay `是`/`否` (Yes/No) side by side; Right 0→1, Left 1→0.
    const key = target > state.cursor ? "Right" : "Left";
    await pressGame(context, [key]);
    await context.io.sleep(300);
    const after = (await context.client.sample()).gameover;
    if (after?.open !== true) throw new Error(`按键后弹窗变了:${describe(after)}`);
    if (after.prompt !== state.prompt) {
      throw new Error(`按键后换成了另一个框:${describe(after)}`);
    }
    state = after;
  }
  throw new Error(`光标没能到第 ${target} 项:${describe(state)}`);
}

/** After a confirmed popup, wait until that same prompt is gone instead of pressing again. */
async function waitAfterConfirm(
  context: MenuContext,
  before: "continue" | "to-title",
): Promise<Gameover> {
  const deadline = context.io.now() + 5_000;
  for (;;) {
    const next = (await context.client.sample()).gameover;
    if (next === null) throw new Error("读不到 gameover");
    if (!next.open || next.prompt !== before) return next;
    if (context.io.now() >= deadline) {
      throw new Error(`按键后还是同一个框:${describe(next)}`);
    }
    await context.io.sleep(300);
  }
}

/** Wait for the title menu, pressing Enter only while both title and game-over are closed. */
async function waitTitle(context: MenuContext, deadline: number): Promise<Title> {
  for (;;) {
    const gameover = (await context.client.sample()).gameover;
    if (gameover === null) throw new Error("读不到 gameover，不按任何键");
    if (gameover.open) throw new Error(`标题前又出现了弹窗:${describe(gameover)}`);
    const title = await context.client.title();
    if (title.open) return title;
    if (context.io.now() >= deadline) throw new Error("等不到标题画面");
    await pressGame(context, ["Enter"], 500);
    await context.io.sleep(1_000);
  }
}

/** Move the title cursor onto LoadGame, checking every command list and cursor reading. */
async function moveToLoadGame(context: MenuContext, title: Title): Promise<Title> {
  const targetOf = (current: Title): number =>
    current.commands.findIndex((command) => {
      const id = (command.id ?? "").toLowerCase();
      const name = command.name ?? "";
      return id === "loadgame" || name.includes("读取") || name.toLowerCase().includes("load");
    });
  const signature = (current: Title): string =>
    current.commands.map((command) => `${command.id ?? ""}:${command.name ?? ""}`).join("|");
  const target = targetOf(title);
  if (target < 0) throw new Error(`标题里没有 LoadGame:${show(title.commands)}`);
  const command = title.commands[target];
  if (command?.defaultColor === false) throw new Error("标题的 LoadGame 是灰的，不能读档");
  const wanted = signature(title);
  let state = title;
  for (let tries = 0; tries < 12; tries++) {
    const cursor = state.cursor;
    if (cursor === target) return state;
    if (cursor === null) throw new Error(`读不到标题光标:${show(state)}`);
    const key = target > cursor ? "Down" : "Up";
    await pressGame(context, [key]);
    await context.io.sleep(250);
    const after = await context.client.title();
    if (!after.open) throw new Error(`按键后标题关了:${show(after)}`);
    if (signature(after) !== wanted) throw new Error(`标题的命令变了:${show(after.commands)}`);
    state = after;
    if (state.cursor === target) return state;
  }
  throw new Error(`光标没能移到 LoadGame:${show(state)}`);
}

/**
 * The whole recovery: continue popup → `否` (No), return-to-title popup → `是` (Yes), title →
 * LoadGame, save list → slot 20, confirm `是` (Yes), wait for Player. Returns null when there is
 * nothing to do (not open, or an older bridge with no `gameover` field).
 */
export async function recoverFromGameover(io: GameIO, slot = SAVE_SLOT): Promise<string | null> {
  if (slot !== SAVE_SLOT) {
    throw new Error(`只允许读取 ${SAVE_SLOT} 号位,收到的是 ${show(slot)};没有按键`);
  }
  const context = menuContext(io);
  let state = await readGameover(io);
  if (state === null) return null;
  if (!state.open) return null;

  for (let guard = 0; guard < 4; guard++) {
    const prompt = state.prompt;
    if (prompt === "continue") {
      await moveCursor(context, state, 1);
      await pressGame(context, ["Enter"]);
    } else if (prompt === "to-title") {
      await moveCursor(context, state, 0);
      await pressGame(context, ["Enter"]);
    } else if (state.state !== null) {
      // C# recognizes the state but not which question this popup asks (CommandSelect has never
      // been seen on hardware). Guessing `是` (Yes) could load the autosave, so stop and say the type.
      throw new Error(`游戏结束处理停下:这个弹窗类型还没核对(${state.state});没有按键`);
    } else {
      throw new Error(`游戏结束处理停下:${describe(state)};没有按键`);
    }
    const confirmed = await waitAfterConfirm(context, prompt);
    if (!confirmed.open) break;
    state = confirmed;
    if (guard === 3) throw new Error(`游戏结束处理停下:弹窗还在:${describe(state)}`);
  }

  const deadline = context.io.now() + STORY_TIMEOUT_MS;
  const titled = await waitTitle(context, deadline);
  await moveToLoadGame(context, titled);
  await pressGame(context, ["Enter"]);

  const opened = await saveUi(
    context,
    (candidate) => candidate.open && candidate.slots.length > 0,
    10,
  );
  if (!opened.open) throw new Error("游戏结束处理停下:读档列表没有打开");
  if (!opened.slots.includes(slot)) {
    throw new Error(`游戏结束处理停下:读档列表里没有 ${slot} 号位(${opened.slots.join("、")})`);
  }
  if ((await moveToSlot(context, opened, slot)) === null) {
    throw new Error(`游戏结束处理停下:光标没能移到 ${slot} 号位`);
  }
  const checked = await context.client.saveui();
  if (!checked.open || highlightedSlot(checked) !== slot) {
    throw new Error(`游戏结束处理停下:光标不在 ${slot} 号位(${show(highlightedSlot(checked))})`);
  }
  await pressGame(context, ["Enter"]);
  await context.io.sleep(500);
  // The "load this data?" prompt starts on No; Left then Enter is the reference flow.
  await pressGame(context, ["Left"]);
  await context.io.sleep(300);
  await pressGame(context, ["Enter"], 600);

  const loadingDeadline = context.io.now() + STORY_TIMEOUT_MS;
  let last = "读不到位置";
  while (context.io.now() < loadingDeadline) {
    try {
      const pos = await context.client.pos();
      last = `状态 ${pos.state ?? "读不到"}`;
      if (pos.state === "Player") {
        const where = pos.cell === null ? "未知格子" : `(${pos.cell[0]},${pos.cell[1]})`;
        return (
          `游戏结束了(倒计时到点/全灭),已回标题读 ${slot} 号位第 ${pos.saves ?? "?"} 次存档，` +
          `现在在地图 ${pos.map ?? "?"} ${where}`
        );
      }
    } catch (error) {
      if (!(error instanceof Error)) throw error;
      last = error.message;
    }
    await context.io.sleep(500);
  }
  throw new Error(`游戏结束处理停下:读档后没有回到地图(${last})`);
}
