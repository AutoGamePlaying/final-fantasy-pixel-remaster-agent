/**
 * Changing one member's job from the field menu: Job → member → the job's grid cell → `是` (Yes).
 * A job change takes off every piece of equipment, so the strongest equipment is put back on
 * afterwards. Leaves the menu whatever happened.
 *
 * Corresponds to docs/migration-plan.md §6 M5; migrated from the old repository's
 * skills/menu.ts (changeJob).
 */

import type { GameIO, JobCell, JobWindow } from "../../io/index.ts";
import { menuContext, press } from "./context.ts";
import { pick, steer } from "./cursor.ts";
import { optimizeEquipment } from "./equipment.ts";
import { show } from "./format.ts";
import { leaveMenu, partyState, waitMenu } from "./menu.ts";

/** The game writes `青魔法师` (Blue Mage) while plans/guides may write `青魔导士`. */
function jobAlias(name: string): string {
  return name.replace(/魔导士|魔道士|魔导师/gu, "魔法师");
}

export async function changeJob(io: GameIO, member: string, job: string): Promise<string> {
  const context = menuContext(io);
  const pos = await context.client.pos();
  if (pos.state !== "Player") throw new Error(`现在不能打开菜单(状态 ${show(pos.state)})`);
  const party = await partyState(context);
  const names = party.map((entry) => entry.name ?? "");
  const who = pick(names, member);
  if (who === null) {
    throw new Error(`队伍里没有「${member}」,有:${names.filter(Boolean).join("、")}`);
  }
  const person = party[who];
  if (person === undefined) throw new Error(`读不到第 ${who} 名队员`);
  const name = show(person.name);
  const current = person.jobName;
  if (current === job) throw new Error(`${name} 已经是「${job}」了`);
  let changed: string;
  try {
    changed = await changeJobFromMenu(context, who, name, job);
  } finally {
    await leaveMenu(io);
  }
  try {
    await optimizeEquipment(io);
  } catch (error) {
    const reason = error instanceof Error ? error.message : show(error);
    return `${name} 换成了${changed},但重新装备最强失败:${reason}`;
  }
  return `${name} 换成了${changed},已重新装备最强`;
}

async function changeJobFromMenu(
  context: ReturnType<typeof menuContext>,
  who: number,
  name: string,
  job: string,
): Promise<string> {
  const pressKey = async (key: string): Promise<void> => {
    await press(context, [key], { gap: 120 });
  };
  const readCursor = (path: "cursor" | "partyCursor") => async (): Promise<number | null> =>
    (await context.client.menu())[path];

  await press(context, ["Tab"], { gap: 100 });
  let menu = await waitMenu(context, (value) => value.open && value.commands.length > 0);
  const ids = menu.commands.map((command) => command.id ?? "");
  const jobCommand = ids.indexOf("Job");
  if (jobCommand < 0) throw new Error(`菜单没有打开或没有「职业」:${show(menu)}`);
  if (!(await steer(readCursor("cursor"), pressKey, jobCommand))) {
    throw new Error("光标没能移到「职业」");
  }
  await pressKey("Enter");
  // The game may ask whose job first, or open the window for the member already chosen.
  menu = await waitMenu(context, (value) => value.job !== null || value.state === "Job");
  if (menu.job === null) {
    if (!(await steer(readCursor("partyCursor"), pressKey, who))) {
      throw new Error(`没能选中 ${name}:${show(menu)}`);
    }
    await pressKey("Enter");
  }
  // The cells are filled after the window appears; wait for names before picking one.
  menu = await waitMenu(context, (value) => (value.job?.jobs.length ?? 0) > 0);
  const window = menu.job;
  if (window === null) throw new Error(`职业窗口没有打开:${show(menu)}`);
  const opened = window.character;
  if (opened !== null && opened !== name) {
    throw new Error(`打开的是 ${opened} 的职业窗口`);
  }

  const cells = window.jobs;
  const jobNames = cells.map((cell) => cell.name ?? "");
  const found =
    pick(jobNames, job) ??
    pick(
      jobNames.map((value) => jobAlias(value)),
      jobAlias(job),
    );
  if (found === null) {
    throw new Error(`没有「${job}」这个职业,有:${jobNames.filter(Boolean).join("、")}`);
  }
  const cell = cells[found];
  if (cell === undefined) throw new Error(`读不到「${job}」这一格`);
  const target = show(cell.name);
  if (!cell.enabled) throw new Error(`${target} 还没解锁`);
  if (!(await moveJobGrid(context, window, cell, pressKey))) {
    throw new Error(`光标没能移到「${target}」`);
  }
  await pressKey("Enter");
  menu = await waitMenu(context, (value) => value.job?.popup?.open === true);
  const confirmedWindow = menu.job;
  if (confirmedWindow === null) throw new Error(`没有出现确认弹窗:${show(menu)}`);
  const popup = confirmedWindow.popup;
  if (popup?.open !== true) throw new Error(`没有出现确认弹窗:${show(confirmedWindow)}`);

  // `是` (Yes) is the first command; match by text in case the order changes.
  const commands = popup.commands;
  const yes = pick(
    commands.map((command) => command.name ?? ""),
    "是",
  );
  if (
    !(await steer(
      async () => (await context.client.menu()).job?.popup?.cursor ?? null,
      pressKey,
      yes ?? 0,
    ))
  ) {
    throw new Error("弹窗光标没能移到「是」");
  }
  await pressKey("Enter");
  // The changing animation runs for a moment; the sample is what the menu reads afterwards.
  const deadline = context.io.now() + 3000;
  for (;;) {
    const after = await partyState(context);
    const person = after[who];
    const now = person?.jobName ?? null;
    const wantedId = cell.id;
    const nowId = person?.job ?? null;
    // The id is the sure check; names are a fallback for an older bridge.
    const changed = wantedId !== null && nowId !== null ? nowId === wantedId : now === target;
    if (changed) return target;
    if (context.io.now() > deadline) {
      throw new Error(`确认后职业没有变成「${target}」(现在是 ${show(now)})`);
    }
    await context.io.sleep(200);
  }
}

/** Walk the job grid row by row, then column by column, until the cursor is on `cell`. */
async function moveJobGrid(
  context: ReturnType<typeof menuContext>,
  window: JobWindow,
  cell: JobCell,
  pressKey: (key: string) => Promise<void>,
): Promise<boolean> {
  const start = window.gridCursor;
  let row = start.row;
  let col = start.col;
  const goalRow = cell.row;
  const goalCol = cell.col;
  if (row === null || col === null || goalRow === null || goalCol === null) return false;
  for (let i = 0; i < 60; i++) {
    if (row === goalRow && col === goalCol) return true;
    const key = row < goalRow ? "Down" : row > goalRow ? "Up" : col < goalCol ? "Right" : "Left";
    await pressKey(key);
    const next = (await readJobWindow(context)).gridCursor;
    row = next.row;
    col = next.col;
    if (row === null || col === null) return false;
  }
  return false;
}

async function readJobWindow(context: ReturnType<typeof menuContext>): Promise<JobWindow> {
  const job = (await context.client.menu()).job;
  if (job === null) throw new Error("职业窗口没有打开");
  return job;
}
