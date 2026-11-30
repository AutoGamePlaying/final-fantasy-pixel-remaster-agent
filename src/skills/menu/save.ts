/**
 * Saving from the field menu, checked against the save list the bridge reads. Hard rule: this
 * project writes slot 20 only. The highlighted slot is read before the confirming Enter; if it
 * is not 20, nothing is confirmed and a Chinese error is thrown. The countdown guard is kept
 * from 11-10's Karnak escape (18/19 seconds left, each save froze half a minute into slot 20).
 *
 * Corresponds to docs/migration-plan.md §6 M5; migrated from the old repository's skills/save.ts.
 * The countdown and game-over fields now come from the typed `sample` reply, not route/tool.ts.
 */

import type { GameIO, SaveUi } from "../../io/index.ts";
import { menuContext, press, type MenuContext } from "./context.ts";
import { show } from "./format.ts";
import { leaveMenu, waitMenu } from "./menu.ts";
import { steer } from "./cursor.ts";
import { highlightedSlot, SAVE_SLOT } from "./slots.ts";

/** Under a running countdown this close to zero, saving would trap that time in slot 20. */
export const DEFAULT_SAVE_TIMER_MIN_SECONDS = 300;

/** Poll the save list until `ok(ui)` holds or the time is up; returns the last read. */
export async function saveUi(
  context: MenuContext,
  ok: (ui: SaveUi) => boolean = (value) => value.open,
  timeout = 3,
): Promise<SaveUi> {
  const deadline = context.io.now() + timeout * 1000;
  for (;;) {
    const ui = await context.client.saveui();
    if (ok(ui) || context.io.now() > deadline) return ui;
    await context.io.sleep(150);
  }
}

/**
 * Move the list cursor onto `slot` by display position. The old save helper sends the whole
 * run in one key command and then reads the list, which is enough because the slot is checked
 * again immediately before the confirming Enter.
 */
export async function moveToSlot(
  context: MenuContext,
  ui: SaveUi,
  slot: number,
): Promise<SaveUi | null> {
  const slots = ui.slots;
  if (!slots.includes(slot)) return null;
  let current = ui;
  for (let i = 0; i < slots.length + 2; i++) {
    if (highlightedSlot(current) === slot) return current;
    const target = slots.indexOf(slot);
    const at = current.cursor ?? 0;
    const key = target > at ? "Down" : "Up";
    await press(context, [`${key}*${Math.abs(target - at)}`], { gap: 150 });
    current = await context.client.saveui();
  }
  return highlightedSlot(current) === slot ? current : null;
}

/**
 * Save to slot 20 from the main menu, checking every step through the typed client: the Save
 * command and whether it is enabled, the highlighted slot id before confirming, and the save
 * counter afterwards. Waits for each screen to open: on the LAN link the readings come faster
 * than the menus open (10-20: a world-map save read as greyed).
 */
export async function saveGame(
  io: GameIO,
  timerMinSeconds = DEFAULT_SAVE_TIMER_MIN_SECONDS,
): Promise<string> {
  const context = menuContext(io);
  const before = await context.client.pos();
  if (before.state !== "Player") {
    throw new Error(`现在不能打开菜单(状态 ${show(before.state)})`);
  }
  const sample = await context.client.sample();
  if (sample.gameover?.open === true) {
    throw new Error("游戏结束弹窗开着，不能存档");
  }
  // 11-10: a save with a minute left is a dead end because the countdown is frozen into the
  // save. An older bridge has no timer field at all, so this guard does nothing there.
  const timer = sample.timer;
  if (timer?.active === true && timer.seconds !== null && timer.seconds < timerMinSeconds) {
    const left = Math.max(0, Math.floor(timer.seconds));
    throw new Error(
      `倒计时只剩 ${left} 秒，存档会把这段时间固定在 ${SAVE_SLOT} 号位;` +
        `剩不到 ${timerMinSeconds} 秒不存`,
    );
  }
  try {
    return await saveFromMenu(context, before.saves ?? 0);
  } finally {
    await leaveMenu(io);
  }
}

async function saveFromMenu(context: MenuContext, saves: number): Promise<string> {
  await press(context, ["Tab"], { gap: 100 });
  const menu = await waitMenu(context, (value) => value.open && value.commands.length > 0);
  const commands = menu.commands;
  const ids = commands.map((command) => command.id ?? "");
  const saveCommand = ids.indexOf("Save");
  if (saveCommand < 0) throw new Error(`菜单没有打开:${show(menu)}`);
  if (commands[saveCommand]?.enabled === false) {
    throw new Error("这里不能存档(「保存」是灰的),要到世界地图或存档点");
  }

  const readCursor = async (): Promise<number | null> => (await context.client.menu()).cursor;
  if (
    !(await steer(
      readCursor,
      async (key) => {
        await press(context, [key], { gap: 110 });
      },
      saveCommand,
    ))
  ) {
    throw new Error("光标没能移到「保存」");
  }
  await press(context, ["Enter"], { gap: 100 });
  const opened = await saveUi(context, (value) => value.open && value.slots.length > 0);
  if (!opened.open) throw new Error("存档列表没有打开");
  if ((await moveToSlot(context, opened, SAVE_SLOT)) === null) {
    throw new Error(`光标没能移到存档位 ${SAVE_SLOT}`);
  }

  // Hard rule: read the highlighted slot again immediately before the confirming Enter. A
  // confirmation popup follows this Enter, so this is the last readable position.
  const checked = await context.client.saveui();
  const highlighted = highlightedSlot(checked);
  if (!checked.open || highlighted !== SAVE_SLOT || (checked.current ?? SAVE_SLOT) !== SAVE_SLOT) {
    throw new Error(`存档前光标不在 ${SAVE_SLOT} 号位(读到 ${show(highlighted)}),没有按确认`);
  }
  await press(context, ["Enter"], { gap: 100 });

  // An occupied slot asks "overwrite?" with the cursor on No; an empty one saves at once.
  for (const confirm of [[], ["Left", "Enter"]]) {
    if (confirm.length > 0) {
      const still = await context.client.saveui();
      if (still.open && highlightedSlot(still) !== SAVE_SLOT) {
        throw new Error(
          `覆盖确认前光标不在 ${SAVE_SLOT} 号位(读到 ${show(highlightedSlot(still))}),没有按确认`,
        );
      }
      await press(context, confirm, { gap: 300 });
    }
    const deadline = context.io.now() + 2000;
    while (context.io.now() < deadline) {
      const after = await context.client.pos();
      if ((after.saves ?? 0) > saves) {
        await press(context, ["Enter"], { gap: 300 }); // the "saved" message
        return `已存到 ${SAVE_SLOT} 号位(第 ${show(after.saves)} 次存档)`;
      }
      await context.io.sleep(200);
    }
  }
  throw new Error("存档计数没有增加,可能没存上");
}
