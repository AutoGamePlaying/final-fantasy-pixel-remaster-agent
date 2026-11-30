/**
 * Loading slot 20, either from the field menu or from the title screen. Hard rule: only slot
 * 20 is read; any other slot is refused before a key is pressed.
 *
 * 11-10 real-machine menu ids:
 *   ['Item','Magic','Equipment','Job','Ability','Status','Sort','Config','Interruption',
 *    'Save','Load']
 * and the load confirmation starts on `否` (No), so it takes Left then Enter. Every position that can
 * be read is checked through the typed client before the next key: the menu's commands/cursor,
 * the save list's slots/cursor, and the highlighted slot before confirming. If a reading does
 * not match, the function stops and reports what it saw; it never presses Enter on an unchecked
 * cursor. A half-opened menu is not closed with guessed keys ("stop, do not press blindly").
 *
 * Corresponds to docs/migration-plan.md §6 M5; migrated from the old repository's skills/load.ts
 * and save.ts (loadGame).
 */

import type { GameIO, SaveUi } from "../../io/index.ts";
import { menuContext, press, type MenuContext } from "./context.ts";
import { show } from "./format.ts";
import { waitMenu } from "./menu.ts";
import { moveToSlot, saveUi } from "./save.ts";
import { steer } from "./cursor.ts";
import { highlightedSlot, SAVE_SLOT } from "./slots.ts";

function cellText(cell: readonly [number, number] | null): string {
  return cell === null ? "?" : `(${cell[0]},${cell[1]})`;
}

async function readSaveUi(context: MenuContext): Promise<SaveUi | null> {
  const ui = await context.client.saveui();
  return ui.open ? ui : null;
}

/**
 * Move the load list's cursor one key at a time, reading the highlighted slot after each
 * press. The save helper sends `Down*19` in one command; loading checks before every key, and
 * a list cursor that does not match stops rather than confirming.
 */
async function steerSaveList(context: MenuContext, slot: number): Promise<SaveUi | null> {
  const first = await readSaveUi(context);
  if (first === null) return null;
  let ui = first;
  const slots = ui.slots;
  if (!slots.includes(slot)) return null;
  const target = slots.indexOf(slot);
  for (let tries = 0; tries < slots.length + 2; tries++) {
    if (highlightedSlot(ui) === slot) return ui;
    const at = ui.cursor;
    if (at === null || at < 0 || at >= slots.length) return null;
    const key = target > at ? "Down" : "Up";
    await press(context, [key], { gap: 110 });
    const next = await readSaveUi(context);
    if (next === null) return null;
    ui = next;
  }
  return highlightedSlot(ui) === slot ? ui : null;
}

/** Confirm an open list whose cursor is already checked onto `slot`, then wait for Player. */
async function confirmList(
  context: MenuContext,
  ui: SaveUi,
  slot: number,
  timeout: number,
): Promise<string> {
  const moved = await moveToSlot(context, ui, slot);
  if (moved === null) throw new Error(`光标没能落到 ${slot} 号位,没有按 Enter`);
  const beforeSlot = await readSaveUi(context);
  if (beforeSlot === null) throw new Error("读档列表没有打开,没有按 Enter");
  if (highlightedSlot(beforeSlot) !== slot) {
    throw new Error(
      `读档列表的光标读数不对(读到 ${show(highlightedSlot(beforeSlot))}),没有按 Enter`,
    );
  }
  await press(context, ["Enter"], { gap: 100 });
  await context.io.sleep(250);
  // The confirmation is a common popup with no bridge reader. 11-10's real machine starts it
  // on `否` (No), so Left then Enter is the known choice; the highlighted slot was checked just
  // before this Enter, and there is no readable confirmation state to check in between.
  await press(context, ["Left", "Enter"], { gap: 300 });

  const deadline = context.io.now() + timeout * 1000;
  for (;;) {
    const current = await context.client.pos();
    if (current.state === "Player") {
      const stillOpen = await readSaveUi(context);
      if (stillOpen === null) {
        const saves = current.saves;
        return (
          `已读取 ${slot} 号位` +
          (saves === null ? "" : `(第 ${show(saves)} 次存档)`) +
          `:地图 ${show(current.map)} ${cellText(current.cell)}`
        );
      }
    }
    if (context.io.now() > deadline) {
      throw new Error(`读档后没有回到可操作状态(状态 ${show(current.state)})`);
    }
    await context.io.sleep(200);
  }
}

/** Load slot 20 from the field main menu, checking the Load command and the slot cursor. */
export async function loadSlotFromMenu(
  io: GameIO,
  slot = SAVE_SLOT,
  timeout = 150,
): Promise<string> {
  if (slot !== SAVE_SLOT) {
    throw new Error(`只允许读取 ${SAVE_SLOT} 号位,收到的是 ${show(slot)};没有按键`);
  }
  const context = menuContext(io);
  const before = await context.client.pos();
  if (before.state !== "Player") {
    throw new Error(`现在不能打开菜单(状态 ${show(before.state)});没有按键`);
  }

  await press(context, ["Tab"], { gap: 100 });
  const menu = await waitMenu(context, (value) => value.open && value.commands.length > 0);
  if (!menu.open) throw new Error(`菜单没有打开:${show(menu)}`);
  const commands = menu.commands;
  const ids = commands.map((command) => command.id ?? "");
  const target = ids.indexOf("Load");
  if (target < 0) {
    throw new Error(
      `菜单里没有「读取」(Load);看到的是 ${ids.filter((id) => id !== "").join("、")}`,
    );
  }
  if (commands[target]?.enabled === false) {
    throw new Error("菜单里的「读取」是灰的,这里不能读档");
  }
  if (
    !(await steer(
      async () => (await context.client.menu()).cursor,
      async (key) => {
        await press(context, [key], { gap: 110 });
      },
      target,
    ))
  ) {
    throw new Error("光标没能移到「读取」,没有按 Enter");
  }
  const chosenMenu = await context.client.menu();
  if (!chosenMenu.open || chosenMenu.cursor !== target) {
    throw new Error(`光标读数不对(期望 ${target},读到 ${show(chosenMenu.cursor)}),没有按 Enter`);
  }

  await press(context, ["Enter"], { gap: 100 });
  const opened = await saveUi(context, (value) => value.open && value.slots.length > 0);
  if (!opened.open) throw new Error("读档列表没有打开");
  if (!opened.slots.includes(slot)) {
    throw new Error(`读档列表里没有 ${slot} 号位,有 ${opened.slots.join("、")}`);
  }
  const moved = await steerSaveList(context, slot);
  if (moved === null) throw new Error(`光标没能落到 ${slot} 号位,没有按 Enter`);
  return await confirmList(context, moved, slot, timeout);
}

/**
 * From the title screen: press Enter until the load list opens (the title menu starts on
 * Load Game when saves exist), highlight slot 20, confirm, and wait until the player moves.
 */
export async function loadGame(io: GameIO, slot = SAVE_SLOT, timeout = 150): Promise<string> {
  if (slot !== SAVE_SLOT) {
    throw new Error(`只允许读取 ${SAVE_SLOT} 号位,收到的是 ${show(slot)};没有按键`);
  }
  const context = menuContext(io);
  const deadline = context.io.now() + timeout * 1000;
  for (;;) {
    const candidate = await context.client.saveui();
    if (candidate.open) {
      if (!candidate.slots.includes(slot)) {
        throw new Error(`读档列表里没有 ${slot} 号位,有 ${candidate.slots.join("、")}`);
      }
      return await confirmList(context, candidate, slot, timeout);
    }
    if (context.io.now() > deadline) throw new Error("等不到读档列表");
    const pos = await context.client.pos();
    if (pos.state === "Player") throw new Error("等不到读档列表");
    await press(context, ["Enter"], { gap: 100 });
    await context.io.sleep(2000);
  }
}
