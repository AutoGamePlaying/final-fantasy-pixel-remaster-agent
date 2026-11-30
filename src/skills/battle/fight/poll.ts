/**
 * Polling and key helpers shared by the battle loop, act and flee (task 14): read the battle
 * menu until a window has the keys, press a key until a reading shows its effect, cancel back
 * to the command list, and wait for the turn to pass. The old functions narrowed replies and
 * read raw fields; these use the typed client only.
 * Corresponds to docs/migration-plan.md §3 and §6 M5.
 */

import type { BattleMenu } from "../../../io/index.ts";
import type { MenuContext } from "../../menu/context.ts";
import { commandReady, listOpen, readMenu, targetOpen } from "./state.ts";

/** Press one key through the bridge; callers that need the reply use the client directly. */
export async function pressKey(context: MenuContext, key: string, gap = 120): Promise<void> {
  await context.client.keys([key], { gap });
}

/** Poll the battle menu until `test` holds; returns the last reading either way. */
export async function waitFor(
  context: MenuContext,
  test: (menu: BattleMenu) => boolean,
  seconds = 1.5,
): Promise<BattleMenu> {
  const end = context.io.now() + seconds * 1000;
  let menu = await readMenu(context);
  while (!test(menu) && context.io.now() < end) {
    await context.io.sleep(80);
    menu = await readMenu(context);
  }
  return menu;
}

/**
 * Press `key` until the reading shows `done`: a window that just opened ignores keys for
 * a moment (its inputWait), so a press can be lost (10-20, the target confirm).
 */
export async function pressUntil(
  context: MenuContext,
  key: string,
  done: (menu: BattleMenu) => boolean,
  tries = 3,
): Promise<BattleMenu> {
  let menu: BattleMenu = await readMenu(context);
  // A killing blow can end the fight before the next command needs a key. Every later Enter
  // would land on the field; the fake game toggled a parked chocobo with it (11-23, 577).
  if (!menu.battle) return menu;
  for (let i = 0; i < tries; i++) {
    await context.client.keys([key], { gap: 100 });
    menu = await waitFor(context, done, 0.7);
    if (!menu.battle) break;
    if (done(menu)) break;
  }
  return menu;
}

/**
 * Cancel out of a magic list or target cursor until the command list has the keys. Only while
 * one is open: on the command list itself the cancel key passes the turn to the next character
 * (10-20).
 */
export async function backToCommands(context: MenuContext): Promise<void> {
  for (let i = 0; i < 4; i++) {
    const menu = await waitFor(
      context,
      (reading) => commandReady(reading) || listOpen(reading) || targetOpen(reading),
      1.0,
    );
    if (commandReady(menu)) return;
    if (!(listOpen(menu) || targetOpen(menu))) return;
    await context.client.keys(["Backspace"], { gap: 150 });
  }
}

/** Wait until this actor's command is in, so the next reading is someone else's turn. */
export async function turnOver(context: MenuContext, actor: string): Promise<void> {
  await waitFor(context, (menu) => !commandReady(menu) || menu.actor !== actor, 3.0);
}
