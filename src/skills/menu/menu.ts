/**
 * The field menu: reading it, using an item, casting a spell from it, and leaving it.
 *
 * The bridge replies are read through `createGameClient` only (docs/migration-plan.md §3,
 * task M5). The two cursor traps from the old code are kept: the field item list is a
 * two-column grid, so Down/Up move two entries and Right/Left move one cell; the magic list
 * is a grid of every slot of the magic type, so the cursor goal is the slot holding the spell,
 * not the learned-ability index.
 */

import type { ItemWindow, ItemWindowRow, Menu, PartyMember } from "../../io/index.ts";
import type { GameIO } from "../../io/index.ts";
import { statuses } from "../battle/rules/index.ts";
import type { MenuContext } from "./context.ts";
import { menuContext, press } from "./context.ts";
import { pick, steer } from "./cursor.ts";
import { keyRuns, show } from "./format.ts";

export const DEFAULT_ITEM_GAP_MS = 120;

/** Poll the field menu until `ok(menu)` holds or the time is up; returns the last read. */
export async function waitMenu(
  context: MenuContext,
  ok: (menu: Menu) => boolean,
  timeout = 3,
): Promise<Menu> {
  const deadline = context.io.now() + timeout * 1000;
  for (;;) {
    const menu = await context.client.menu();
    if (ok(menu) || context.io.now() > deadline) return menu;
    await context.io.sleep(200);
  }
}

export async function partyState(context: MenuContext): Promise<PartyMember[]> {
  return (await context.client.sample()).party;
}

/**
 * Leave the field menu through the pilot agent's composite `leave` op (Invoke-Leave): up to
 * eight Backspace presses, 450 ms apart, stopping on the button blocker. The report keeps the
 * old wording (how many returns were pressed, and the last state on failure).
 */
export async function leaveMenu(io: GameIO): Promise<string> {
  const context = menuContext(io);
  const result = await context.client.leave();
  if (result.ok) return `已回到地图(按了 ${show(result.presses)} 次返回)`;
  return `没能退出:${show(result.error)}(状态 ${show(result.pos?.state)})`;
}

/** The cursor and names any grid list exposes, whichever window the bridge reads. */
export interface GridListState {
  readonly names: readonly string[];
  readonly selected: string;
  readonly selectedIndex: number | null;
  readonly listCursor: number | null;
}

interface ItemListState extends GridListState {
  readonly rows: ItemWindowRow[];
}

/**
 * The item window's list as the bridge reads it. `rows` is the whole list and `listCursor` is
 * the item's index in it (11-10: the field list is a two-column grid, and Down/Up move two
 * entries at a time). `selected` names the highlighted item and is the reliable position.
 */
async function itemListState(context: MenuContext): Promise<ItemListState> {
  const item = (await context.client.menu()).item;
  if (item === null) throw new Error("道具窗口没有打开");
  return itemListFromWindow(item);
}

function itemListFromWindow(item: ItemWindow): ItemListState {
  const names = item.rows.map((row) => row.name ?? "");
  const selected = item.selected ?? "";
  return {
    rows: item.rows,
    names,
    selected,
    selectedIndex: selected === "" ? null : pick(names, selected),
    listCursor: item.listCursor,
  };
}

/**
 * Move a menu list's cursor onto `targetIndex`. 11-10: the field item list is a two-column
 * grid, so Down/Up jump two rows (wrapping at the bottom) and Right/Left move one cell;
 * pressing Down only reached the left column and the right column was never reached (the eye
 * drops failure after battle). Read the position again after every key and pick the next key
 * from the new difference, so a wrap cannot leave the loop pressing in the old direction.
 *
 * The column count is inferred from the first Down/Up (default 2), for lists that lay out
 * differently. Stuck when both `selected` and `listCursor` stay put three reads in a row.
 */
export async function steerGridList<S extends GridListState>(
  read: () => Promise<S>,
  targetIndex: number,
  targetName: string,
  pressKey: (key: string) => Promise<void>,
  tries = 120,
  initial?: S,
): Promise<{ ok: boolean; state: S }> {
  let state = initial ?? (await read());
  let columns = 2;
  let stuck = 0;
  for (let i = 0; i < tries; i++) {
    const at = state.selectedIndex ?? state.listCursor;
    if ((targetName !== "" && state.selected === targetName) || at === targetIndex) {
      return { ok: true, state };
    }
    if (at === null) return { ok: false, state };
    const difference = targetIndex - at;
    const vertical = Math.abs(difference) >= columns;
    const key = vertical ? (difference > 0 ? "Down" : "Up") : difference > 0 ? "Right" : "Left";
    await pressKey(key);
    const after = await read();
    const position = after.selectedIndex ?? after.listCursor;
    if (vertical) {
      // A wrap (bottom to top) has the wrong sign for the key and is not a column count.
      const step = position === null ? null : key === "Down" ? position - at : at - position;
      if (step !== null && step > 0 && step < state.names.length) columns = step;
    }
    if ((targetName !== "" && after.selected === targetName) || position === targetIndex) {
      return { ok: true, state: after };
    }
    stuck =
      after.selected === state.selected && after.listCursor === state.listCursor ? stuck + 1 : 0;
    if (stuck >= 3) return { ok: false, state: after };
    state = after;
  }
  return { ok: false, state };
}

async function steerItemList(
  context: MenuContext,
  target: number,
  targetName: string,
  pressKey: (key: string) => Promise<void>,
  tries = 120,
): Promise<{ ok: boolean; state: ItemListState }> {
  return await steerGridList(
    async () => await itemListState(context),
    target,
    targetName,
    pressKey,
    tries,
  );
}

/**
 * Write the failed item-cursor read to the activity log. The io layer's item rows have no
 * focus column, so the report says so instead of guessing; `selected` and the rows around it
 * still show where the game's cursor actually was.
 */
function reportItemFailure(
  report: ((message: string) => void) | undefined,
  target: string,
  targetIndex: number,
  state: ItemListState,
  pressed: readonly string[],
): void {
  const selectedAt = state.selectedIndex;
  report?.(
    `use_item 定位失败:目标「${target}」第 ${targetIndex} 行;` +
      `选中「${state.selected || "读不到"}」${selectedAt === null ? "" : `第 ${selectedAt} 行`};` +
      `listCursor=${state.listCursor ?? "读不到"};focus=无;键=${keyRuns(pressed)}`,
  );
  const parts = state.rows.map((row, index) => {
    return `${index}:${row.name || "?"}×${row.count ?? "?"}`;
  });
  let chunk = "";
  let number = 0;
  for (const part of parts) {
    if (chunk !== "" && `${chunk},${part}`.length > 140) {
      number += 1;
      report?.(`道具行 ${number}:${chunk}`);
      chunk = part;
    } else {
      chunk = chunk === "" ? part : `${chunk},${part}`;
    }
  }
  if (chunk !== "") {
    number += 1;
    report?.(`道具行 ${number}:${chunk}`);
  }
}

/** How many of an item the bag holds, and what it does hold (names already without tags). */
async function bagCount(context: MenuContext, item: string): Promise<[number, string[]]> {
  const rows = (await context.client.items()).normal;
  const names = rows.map((row) => row.name ?? "");
  const at = pick(names, item);
  return [at === null ? 0 : (rows[at]?.count ?? 0), names];
}

function memberNames(party: readonly PartyMember[]): string[] {
  return party.map((member) => member.name ?? "");
}

/**
 * Use an item from the field menu on a party member: Item → Use → the list holding it → target.
 * Each step is checked against the item window the bridge reads, and the result against the
 * bag, HP and statuses. Leaves the menu afterwards, whatever happened.
 */
export async function useItem(
  io: GameIO,
  item: string,
  target: string,
  report?: (message: string) => void,
): Promise<string> {
  const context = menuContext(io);
  const pos = await context.client.pos();
  if (pos.state !== "Player") throw new Error(`现在不能打开菜单(状态 ${show(pos.state)})`);
  const party = await partyState(context);
  const names = memberNames(party);
  const whom = pick(names, target);
  if (whom === null) {
    throw new Error(`队伍里没有「${target}」,有:${names.filter(Boolean).join("、")}`);
  }
  const [beforeCount, held] = await bagCount(context, item);
  if (beforeCount <= 0) {
    throw new Error(`包里没有「${item}」,有:${held.filter(Boolean).join("、") || "(空)"}`);
  }
  try {
    return await useFromMenu(context, party, whom, item, beforeCount, report);
  } finally {
    await leaveMenu(io);
  }
}

async function useFromMenu(
  context: MenuContext,
  party: readonly PartyMember[],
  whom: number,
  item: string,
  beforeCount: number,
  report?: (message: string) => void,
): Promise<string> {
  const pressed: string[] = [];
  const pressKey = async (key: string, gap = DEFAULT_ITEM_GAP_MS): Promise<void> => {
    pressed.push(key);
    await press(context, [key], { gap });
  };
  const patient = party[whom];
  if (patient === undefined) throw new Error(`读不到第 ${whom} 名队员`);
  const name = show(patient.name);
  const beforeStatuses = statuses(patient);
  const beforeHp = patient.hp ?? 0;

  await pressKey("Tab", 100);
  let menu = await waitMenu(context, (value) => value.open && value.commands.length > 0);
  const ids = menu.commands.map((command) => command.id ?? "");
  const itemCommand = ids.indexOf("Item");
  if (itemCommand < 0) throw new Error(`菜单没有打开或没有「道具」:${show(menu)}`);
  if (!(await steer(menuCursor(context), pressKey, itemCommand))) {
    throw new Error("光标没能移到「道具」");
  }
  await pressKey("Enter");
  menu = await waitMenu(context, (value) => value.item !== null || value.state === "Item");
  let window = menu.item;
  if (window === null) throw new Error(`道具窗口没有打开:${show(menu)}`);
  if (window.state === "CommandSelect") {
    // `使用` (Use) / `整理` (Sort) / `贵重物品` (Key Items): Use is the first command.
    if (!(await steer(commandCursor(context), pressKey, 0))) {
      throw new Error("光标没能移到「使用」");
    }
    await pressKey("Enter");
    menu = await waitMenu(
      context,
      (value) =>
        value.item !== null && value.item.state === "UseSelect" && value.item.rows.length > 0,
    );
    window = menu.item;
    if (window === null) throw new Error(`道具列表没有打开:${show(menu)}`);
  }
  const rows = window.rows;
  if (window.state !== "UseSelect" || rows.length === 0) {
    throw new Error(`道具列表没有打开:${show(window)}`);
  }
  const itemNames = rows.map((row) => row.name ?? "");
  const found = pick(itemNames, item);
  if (found === null || (rows[found]?.count ?? 0) <= 0) {
    throw new Error(`包里没有「${item}」,有:${itemNames.filter(Boolean).join("、")}`);
  }
  const steered = await steerItemList(context, found, itemNames[found] ?? item, pressKey);
  if (!steered.ok) {
    reportItemFailure(report, itemNames[found] ?? item, found, steered.state, pressed);
    throw new Error(`光标没能移到「${show(itemNames[found])}」`);
  }
  await pressKey("Enter");
  menu = await waitMenu(context, (value) => (value.item?.targets.length ?? 0) > 0);
  const use = menu.item;
  if (use === null) throw new Error(`没有出现选择对象:${show(menu)}`);
  const targets = use.targets;
  if (targets.length === 0) throw new Error(`没有出现选择对象:${show(use)}`);
  if (use.targetMode !== "All") {
    const row = pick(
      targets.map((entry) => entry.name ?? ""),
      name,
    );
    if (row === null) {
      const can = targets
        .map((entry) => entry.name ?? "")
        .filter(Boolean)
        .join("、");
      throw new Error(`「${item}」不能对 ${name} 用(能选:${can})`);
    }
    if (!(await steer(targetCursor(context), pressKey, row))) {
      throw new Error(`没能选中 ${name}`);
    }
  }
  await pressKey("Enter");
  await context.io.sleep(1500); // the effect animation
  const afterParty = await partyState(context);
  const after = afterParty[whom];
  if (after === undefined) throw new Error(`用了「${item}」后读不到 ${name}`);
  const afterStatuses = statuses(after);
  const cured = beforeStatuses.filter(
    (status) => !afterStatuses.some((left) => left.includes(status) || status.includes(left)),
  );
  const afterHp = after.hp ?? beforeHp;
  const [afterCount] = await bagCount(context, item);
  const used = itemNames[found] ?? item;
  if (cured.length > 0) return `给 ${name} 用了「${used}」:${cured.join("、")} 治好了`;
  if (afterHp > beforeHp) return `给 ${name} 用了「${used}」:HP ${beforeHp}→${afterHp}`;
  if (afterCount < beforeCount) return `给 ${name} 用了「${used}」`;
  throw new Error(`「${used}」的数量没有减少(${beforeCount}),可能没用出去`);
}

function menuCursor(context: MenuContext): () => Promise<number | null> {
  return async () => (await context.client.menu()).cursor;
}

function commandCursor(context: MenuContext): () => Promise<number | null> {
  return async () => (await context.client.menu()).item?.commandCursor ?? null;
}

function targetCursor(context: MenuContext): () => Promise<number | null> {
  return async () => (await context.client.menu()).item?.targetCursor ?? null;
}

function magicCommandCursor(context: MenuContext): () => Promise<number | null> {
  return async () => (await context.client.menu()).magic?.commandCursor ?? null;
}

function magicAbilityCursor(context: MenuContext): () => Promise<number | null> {
  return async () => (await context.client.menu()).magic?.abilityCursor ?? null;
}

function magicTargetCursor(context: MenuContext): () => Promise<number | null> {
  return async () => (await context.client.menu()).magic?.targetCursor ?? null;
}

/**
 * Cast a spell from the field menu: Magic → caster → the list holding `spell` → target
 * (the caster when not given). Each step is checked against the menu the bridge reads, and the
 * result against HP and MP. Leaves the menu afterwards, whatever happened.
 */
export async function cast(
  io: GameIO,
  caster: string,
  spell: string,
  target?: string | null,
): Promise<string> {
  const context = menuContext(io);
  const pos = await context.client.pos();
  if (pos.state !== "Player") throw new Error(`现在不能打开菜单(状态 ${show(pos.state)})`);
  const party = await partyState(context);
  const names = memberNames(party);
  const who = pick(names, caster);
  if (who === null) {
    throw new Error(`队伍里没有「${caster}」,有:${names.filter(Boolean).join("、")}`);
  }
  const whom = pick(names, target ?? caster);
  if (whom === null) throw new Error(`队伍里没有「${show(target)}」`);
  try {
    return await castFromMenu(context, party, who, whom, spell);
  } finally {
    await leaveMenu(io);
  }
}

async function castFromMenu(
  context: MenuContext,
  party: readonly PartyMember[],
  who: number,
  whom: number,
  spell: string,
): Promise<string> {
  const pressKey = async (key: string): Promise<void> => {
    await press(context, [key], { gap: 120 });
  };
  const caster = party[who];
  const patient = party[whom];
  if (caster === undefined || patient === undefined) throw new Error("读不到施法者或对象");
  await press(context, ["Tab"], { gap: 100 });
  let menu = await waitMenu(context, (value) => value.open && value.commands.length > 0);
  const ids = menu.commands.map((command) => command.id ?? "");
  const magicCommand = ids.indexOf("Magic");
  if (magicCommand < 0) throw new Error(`菜单没有打开或没有「魔法」:${show(menu)}`);
  if (!(await steer(menuCursor(context), pressKey, magicCommand))) {
    throw new Error("光标没能移到「魔法」");
  }
  await pressKey("Enter");
  // partyCursor is there on the top menu too; the state tells the party list has opened.
  menu = await waitMenu(context, (value) => value.magic !== null || value.state === "Magic");
  if (menu.magic === null) {
    // The game first asks whose magic.
    if (!(await steer(partyCursor(context), pressKey, who))) {
      throw new Error(`没能选中 ${show(caster.name)}:${show(menu)}`);
    }
    await pressKey("Enter");
    menu = await waitMenu(context, (value) => value.magic !== null);
  }
  const magic = menu.magic;
  if (magic === null) throw new Error(`魔法窗口没有打开:${show(menu)}`);
  if (magic.character !== null && magic.character !== caster.name) {
    throw new Error(`打开的是 ${show(magic.character)} 的魔法`);
  }

  const inList = (value: Menu): boolean => value.magic?.state === "MagicList";

  // Try each magic command (White, Black, ...) until a list holds the spell.
  let found: number | null = null;
  const seen: string[] = [];
  const commands = magic.commands;
  if (!commands.some((command) => command.enabled)) {
    // Spells are bought in magic shops; a new party knows none.
    throw new Error(`${show(caster.name)} 还没有学会任何魔法(魔法要在魔法店买)`);
  }
  for (let i = 0; i < commands.length; i++) {
    const command = commands[i];
    if (!inList(menu)) {
      if (command?.enabled === false) continue;
      if (!(await steer(magicCommandCursor(context), pressKey, i))) continue;
      await pressKey("Enter");
      menu = await waitMenu(context, inList);
    }
    const entries = magicAbilities(menu);
    const names = entries.map((entry) => entry.name ?? "");
    seen.push(...names.filter((name) => name !== ""));
    found = pick(names, spell);
    if (found !== null) break;
    if (inList(menu)) {
      await pressKey("Backspace");
      menu = await waitMenu(context, (value) => !inList(value));
    }
  }
  if (found === null) {
    const known = seen.join("、") || "(一个也没读到)";
    throw new Error(`${show(caster.name)} 的魔法里没有「${spell}」,有:${known}`);
  }
  const entries = magicAbilities(menu);
  const entry = entries[found];
  if (entry === undefined) throw new Error(`读不到「${spell}」这一项`);
  const spellName = entry.name ?? show(entry.name);
  const cost = entry.mp;
  const casterMp = caster.mp;
  if (entry.usable === false) {
    // 11-09: at MP 0 the menu greys out a field spell too. `usable: false` only says "grey";
    // the old code guessed "battle only" and the model thought it could not heal on the map.
    if (cost !== null && casterMp !== null && casterMp < cost) {
      throw new Error(`${show(caster.name)} MP ${casterMp},不够放「${spellName}」(要 ${cost})`);
    }
    throw new Error(`菜单里「${spellName}」是灰的,原因读不到(可能是 MP 不够或这里不能用)`);
  }
  if (cost !== null && casterMp !== null && casterMp < cost) {
    throw new Error(`${show(caster.name)} MP ${casterMp},不够放「${spellName}」(要 ${cost})`);
  }
  // The list is a grid of every slot of the magic type, three a row, unlearned ones blank,
  // and the cursor moves over all of them; `abilities` holds the learned ones only (10-20:
  // `解毒` (Poisona) is at 2, behind an unlearned `侦测` (Libra)). contentIds gives each slot's
  // spell, so the cursor's goal is the slot of this spell. abilityIndex does not follow the cursor.
  const slots = magicSlots(menu);
  const goal =
    entry.id !== null && slots.length > 0 && slots.includes(entry.id)
      ? slots.indexOf(entry.id)
      : found;
  if (!(await steer(magicAbilityCursor(context), pressKey, goal))) {
    throw new Error(`光标没能移到「${spellName}」`);
  }
  await pressKey("Enter");
  menu = await waitMenu(context, (value) => (value.magic?.targets.length ?? 0) > 0);
  const targeted = menu.magic;
  if (targeted === null) throw new Error(`没有出现选择对象:${show(menu.magic)}`);
  const targets = targeted.targets;
  if (targets.length === 0) throw new Error(`没有出现选择对象:${show(targeted)}`);
  if (targeted.targetMode !== "All") {
    const row = pick(
      targets.map((entry) => entry.name ?? ""),
      patient.name ?? "",
    );
    if (row === null || !(await steer(magicTargetCursor(context), pressKey, row))) {
      throw new Error(`没能选中 ${show(patient.name)}`);
    }
  }
  await pressKey("Enter");
  await context.io.sleep(1500); // the effect animation
  const after = await partyState(context);
  const afterPatient = after[whom];
  const afterCaster = after[who];
  if (afterPatient === undefined || afterCaster === undefined) {
    throw new Error(`用了「${spellName}」后读不到队伍`);
  }
  const hp = `${show(patient.hp)}→${show(afterPatient.hp)}`;
  if (afterCaster.mp !== null && caster.mp !== null && afterCaster.mp < caster.mp) {
    return (
      `${show(caster.name)} 用了「${spellName}」:` +
      `${show(patient.name)} HP ${hp},MP ${show(caster.mp)}→${show(afterCaster.mp)}`
    );
  }
  throw new Error(`MP 没有减少(${show(caster.mp)}),可能没用出去`);
}

function partyCursor(context: MenuContext): () => Promise<number | null> {
  return async () => (await context.client.menu()).partyCursor;
}

function magicAbilities(menu: Menu): NonNullable<Menu["magic"]>["abilities"] {
  return menu.magic?.abilities ?? [];
}

function magicSlots(menu: Menu): (number | null)[] {
  return menu.magic?.contentIds ?? [];
}
