/**
 * `最强装备` (Optimize) for every member: field menu → Equipment → member → Strongest. What changed is
 * read from the equipment slots before and after, because a job change takes every piece off
 * and the old flow puts the strongest equipment back on afterwards.
 *
 * Corresponds to docs/migration-plan.md §6 M5; migrated from the old repository's
 * skills/menu.ts (optimizeEquipment).
 */

import type { GameIO } from "../../io/index.ts";
import { menuContext, press } from "./context.ts";
import { show } from "./format.ts";
import { leaveMenu, partyState, waitMenu } from "./menu.ts";
import { steer } from "./cursor.ts";

/** The equipment command id for `最强装备` (Optimize). */
export const STRONGEST = 1;

export async function optimizeEquipment(io: GameIO): Promise<string> {
  const context = menuContext(io);
  const pos = await context.client.pos();
  if (pos.state !== "Player") throw new Error(`现在不能打开菜单(状态 ${show(pos.state)})`);
  try {
    return await optimizeFromMenu(io);
  } finally {
    await leaveMenu(io);
  }
}

async function optimizeFromMenu(io: GameIO): Promise<string> {
  const context = menuContext(io);
  const pressKey = async (key: string): Promise<void> => {
    await press(context, [key], { gap: 120 });
  };
  const equipment = async () => (await context.client.menu()).equipment;
  const readCursor = (path: "cursor" | "partyCursor") => async (): Promise<number | null> =>
    (await context.client.menu())[path];

  const party = await partyState(context);
  await press(context, ["Tab"], { gap: 100 });
  const menu = await waitMenu(context, (value) => value.open && value.commands.length > 0);
  const ids = menu.commands.map((command) => command.id ?? "");
  const equipmentCommand = ids.indexOf("Equipment");
  if (equipmentCommand < 0) throw new Error(`菜单没有打开或没有「装备」:${show(menu)}`);
  if (!(await steer(readCursor("cursor"), pressKey, equipmentCommand))) {
    throw new Error("光标没能移到「装备」");
  }
  await pressKey("Enter");
  await waitMenu(context, (value) => value.state === "Equipment" || value.equipment !== null);
  const changes: string[] = [];
  for (let i = 0; i < party.length; i++) {
    const member = party[i];
    if (member === undefined) throw new Error(`读不到第 ${i} 名队员`);
    if (!(await steer(readCursor("partyCursor"), pressKey, i))) {
      throw new Error(`没能选中 ${show(member.name)}`);
    }
    await pressKey("Enter");
    const opened = await waitMenu(context, (value) => value.equipment?.state === "Command");
    const before = (opened.equipment?.slots ?? []).map((slot) => slot.item);
    if (
      !(await steer(async () => (await equipment())?.commandCursor ?? null, pressKey, STRONGEST))
    ) {
      throw new Error(`${show(member.name)}:光标没能移到「最强装备」`);
    }
    await pressKey("Enter");
    await context.io.sleep(600);
    const after = ((await equipment())?.slots ?? []).map((slot) => slot.item);
    const changed: string[] = [];
    for (let k = 0; k < Math.min(before.length, after.length); k++) {
      const a = before[k];
      const b = after[k];
      if (a !== b) changed.push(`${a ?? "空"}→${b ?? "空"}`);
    }
    changes.push(`${show(member.name)}:${changed.length > 0 ? changed.join("、") : "没有更好的"}`);
    await pressKey("Backspace"); // back to choosing a member
    await waitMenu(context, (value) => value.equipment?.state !== "Command");
  }
  return `最强装备:${changes.join(";")}`;
}
