/**
 * Buying and selling in an open shop, checked against the shop the typed client reads.
 *
 * The known unsolved problem is kept as it was: selling has never succeeded on the real
 * machine. The sell list is inferred to be the same two-column grid as the field item list, so
 * `findRow` uses `steerGridList` once the item is on screen, but this was never confirmed on
 * hardware; do not treat a passing fake as proof.
 *
 * Corresponds to docs/migration-plan.md §6 M5; migrated from the old repository's skills/shop.ts.
 */

import type { GameIO, Shop, ShopPartyRow, ShopRow } from "../../io/index.ts";
import { menuContext, press, type MenuContext } from "./context.ts";
import { moveCursor, pick } from "./cursor.ts";
import { show } from "./format.ts";
import { steerGridList, type GridListState } from "./menu.ts";

/** Product types worn by someone. */
export const GEAR: ReadonlySet<string> = new Set(["Weapon", "Armor"]);

export async function shopState(context: MenuContext): Promise<Shop> {
  return await context.client.shop();
}

/** The members' marks for the highlighted product, once the shop has drawn them. */
export async function waitParty(context: MenuContext, seconds = 1): Promise<ShopPartyRow[] | null> {
  const deadline = context.io.now() + seconds * 1000;
  let rows: ShopPartyRow[] | null = null;
  while (context.io.now() < deadline) {
    rows = (await shopState(context)).party;
    if (rows.length > 0) return rows;
    await context.io.sleep(150);
  }
  return rows;
}

/** Format who-can-equip summary (e.g. `角色甲 更强、角色乙 已经装着、角色丙 不能装备`) from shop marks. */
export function whoCan(rows: readonly ShopPartyRow[]): string {
  const mark = (row: ShopPartyRow): string => {
    if (!row.canEquip) return "不能装备";
    if (row.equipped) return "已经装着";
    if (row.up) return "更强";
    return row.down ? "更弱" : "差不多";
  };
  return rows.map((row) => `${row.name ?? ""} ${mark(row)}`).join("、");
}

/**
 * Every weapon and piece of armour in the open shop, with who can wear it and who would be
 * stronger, read off the shop as each one is highlighted.
 */
export async function gearReport(io: GameIO): Promise<string> {
  const context = menuContext(io);
  let shop = await shopState(context);
  if (!shop.open) throw new Error("商店没有打开:先和店员说话");
  const opened = await openProducts(context, shop);
  if (opened === null) throw new Error("没能打开购买列表");
  shop = opened;
  const lines: string[] = [];
  let at = shop.listCursor ?? 0;
  const products = shop.products;
  for (let i = 0; i < products.length; i++) {
    const product = products[i];
    if (product === undefined || product.type === null || !GEAR.has(product.type)) continue;
    await moveCursor(context, at, i);
    at = i;
    const rows = await waitParty(context);
    if (rows === null || rows.length === 0) throw new Error("桥插件读不到谁能装备");
    lines.push(`${product.name ?? ""} ${show(product.buy)} 金币:${whoCan(rows)}`);
  }
  return lines.join("\n") || "这家店没有武器和防具";
}

export async function gil(context: MenuContext): Promise<number | null> {
  return (await context.client.sample()).user?.gil ?? null;
}

/**
 * In an open shop: Buy → the product (by name) → quantity → confirm. Every step is checked
 * against the shop state, and the result against the gil.
 */
export async function buy(io: GameIO, product: string, count = 1): Promise<string> {
  const context = menuContext(io);
  let shop = await shopState(context);
  if (!shop.open) throw new Error("商店没有打开:先和店员说话");
  const products = shop.products;
  const names = products.map((entry) => entry.name ?? "");
  const index = pick(names, product);
  if (index === null) {
    throw new Error(`这家店没有「${product}」,有:${names.filter(Boolean).join("、")}`);
  }
  const first = products[index];
  const gear = first?.type != null && GEAR.has(first.type);
  const opened = await openProducts(context, shop);
  if (opened === null) throw new Error("没能打开购买列表");
  shop = opened;
  await moveCursor(context, shop.listCursor ?? 0, index);
  let note = "";
  if (gear) {
    // Weapons and armour: as many as members who can wear it and would be stronger
    // (10-21: four of each bought, some for nobody).
    const rows = await waitParty(context);
    if (rows !== null && rows.length > 0) {
      const useful = rows.filter((row) => row.canEquip && row.up).map((row) => row.name ?? "");
      if (useful.length === 0) {
        throw new Error(`不买「${show(names[index])}」:${whoCan(rows)},没有人用得上`);
      }
      if (count > useful.length) {
        note = `(只买 ${useful.length} 件:用得上的只有 ${useful.join("、")})`;
        count = useful.length;
      }
    }
  }
  const picked = products[index];
  const price = (picked?.buy ?? 0) * count;
  const before = await gil(context);
  if (before !== null && price > before) {
    throw new Error(`钱不够:${product}×${count} 要 ${price},只有 ${before}`);
  }
  await press(context, ["Enter"], { gap: 300 });
  const afterEnter = await shopState(context);
  let trade = afterEnter.trade;
  if (trade === null && afterEnter.state === "SelectProduct") {
    // Nothing opened: a spell the party has already learned (or one it cannot afford)
    // takes no quantity (10-20: three spells bought again and again, reported as maybe
    // not bought).
    throw new Error(`买不了「${show(names[index])}」:魔法已经学会了(魔法只能买一次),或者钱不够`);
  }
  for (let i = 0; i < 20; i++) {
    const now = trade?.count ?? null;
    if (now === null || now === count) break;
    await press(context, [now < count ? "Right" : "Left"], { gap: 120 });
    trade = (await shopState(context)).trade;
  }
  await press(context, ["Enter"], { gap: 500 });
  // A confirmation or "thank you" line may follow; one more Enter clears it.
  let after = await gil(context);
  if (after !== null && before !== null && after === before) {
    await press(context, ["Enter"], { gap: 500 });
    after = await gil(context);
  }
  // The shop goes back to its list by itself: stay there, ready for the next purchase.
  if (after !== null && before !== null && after < before) {
    return `买了「${show(names[index])}」×${count},花了 ${before - after},剩 ${after}${note}`;
  }
  throw new Error(`金钱没有变化(${show(before)}),可能没买成`);
}

/**
 * Get the keys onto the product list; returns the shop then, null if that fails.
 *
 * The list is on screen (with a cursor) while the command menu has the keys too, so the
 * shop's state decides. Older bridges have only the list cursor to go by.
 */
export async function openProducts(context: MenuContext, shop: Shop): Promise<Shop | null> {
  let current = shop;
  if (current.state === null) {
    if (current.listCursor === null) {
      await enterBuy(context, current);
      current = await shopState(context);
    }
    return current.listCursor !== null ? current : null;
  }
  for (let i = 0; i < 4; i++) {
    const state = current.state;
    if (state === "SelectProduct" && current.listCursor !== null) return current;
    if (state === "SelectCommand") await enterBuy(context, current);
    else await press(context, ["Backspace"], { gap: 300 });
    current = await shopState(context);
  }
  return null;
}

async function enterBuy(context: MenuContext, shop: Shop): Promise<void> {
  const commands = shop.commands;
  const buyCommand = commands.indexOf("Buy");
  if (buyCommand >= 0) {
    await moveCursor(context, shop.commandCursor ?? 0, buyCommand);
    await press(context, ["Enter"], { gap: 300 });
  }
}

/**
 * Back out of a list, quantity window or confirmation until the command menu has the keys.
 */
export async function toCommandMenu(context: MenuContext, shop: Shop): Promise<Shop | null> {
  let current = shop;
  for (let i = 0; i < 4; i++) {
    if (current.state === "SelectCommand") return current;
    await press(context, ["Backspace"], { gap: 300 });
    current = await shopState(context);
  }
  return null;
}

/**
 * In an open shop with a Sell command: Sell → the bag's item (by name, scrolling the list as
 * drawn) → quantity → confirm; checked against the gil. For gear nobody wears any more (10-21:
 * surplus helmets and armour bought four at a time).
 */
export async function sell(io: GameIO, item: string, count = 1): Promise<string> {
  const context = menuContext(io);
  let shop = await shopState(context);
  if (!shop.open) throw new Error("商店没有打开:先和店员说话");
  shop = (await toCommandMenu(context, shop)) ?? emptyShop();
  const commands = shop.commands;
  const sellCommand = commands.indexOf("Sell");
  if (sellCommand < 0) {
    throw new Error("这家店不收东西(没有「卖出」;魔法店只卖不收)");
  }
  await moveCursor(context, shop.commandCursor ?? 0, sellCommand);
  await press(context, ["Enter"], { gap: 300 });
  shop = await waitSellList(context);
  if (shop.state !== "SelectSellItem" || shop.rows === null) {
    throw new Error("卖出列表还没画出来(等了一秒还是读不到 rows)");
  }
  const row = await findRow(context, item);
  if (row === null) {
    const held = ((await shopState(context)).rows ?? [])
      .map((entry) => entry.name ?? "")
      .join("、");
    await toCommandMenu(context, await shopState(context));
    throw new Error(`背包里没有「${item}」可卖;卖出列表开头是:${held}`);
  }
  if (!row.canSelect) {
    await toCommandMenu(context, await shopState(context));
    throw new Error(`「${row.name ?? ""}」不能卖`);
  }
  const before = await gil(context);
  await press(context, ["Enter"], { gap: 300 });
  let trade = (await shopState(context)).trade;
  const most = trade?.max ?? null;
  count = most !== null ? Math.min(count, most) : count;
  for (let i = 0; i < 60; i++) {
    const now = trade?.count ?? null;
    if (now === null || now === count) break;
    await press(context, [now < count ? "Right" : "Left"], { gap: 110 });
    trade = (await shopState(context)).trade;
  }
  await press(context, ["Enter"], { gap: 500 });
  let after = await gil(context);
  if (after !== null && before !== null && after === before) {
    await press(context, ["Enter"], { gap: 500 }); // a "sell this?" confirmation
    after = await gil(context);
  }
  await toCommandMenu(context, await shopState(context));
  const name = row.name ?? "";
  if (after !== null && before !== null && after > before) {
    return `卖了「${name}」×${count},得到 ${after - before},现在 ${after}`;
  }
  throw new Error(`金钱没有变化(${show(before)}),可能没卖成`);
}

/**
 * Wait for the sell list to be drawn. `rows` is null while the list is not up yet (and when the
 * read fails); only after a second does the caller treat it as a real failure (task 38).
 */
async function waitSellList(context: MenuContext, seconds = 1): Promise<Shop> {
  const deadline = context.io.now() + seconds * 1000;
  for (;;) {
    const shop = await shopState(context);
    if (shop.state === "SelectSellItem" && shop.rows !== null) return shop;
    if (context.io.now() >= deadline) return shop;
    await context.io.sleep(150);
  }
}

function emptyShop(): Shop {
  return {
    open: false,
    state: null,
    commands: [],
    commandCursor: null,
    products: [],
    listCursor: null,
    party: [],
    rows: null,
    cursor: null,
    trade: null,
  };
}

interface SellListState extends GridListState {
  readonly rows: ShopRow[];
}

/** The sell list as the shop exposes it: focus first, then the translated cursor. */
async function sellListState(context: MenuContext): Promise<SellListState> {
  const shop = await shopState(context);
  const rows = shop.rows ?? [];
  const names = rows.map((row) => row.name ?? "");
  const focus = rows.findIndex((row) => row.focus);
  const cursor = shop.cursor;
  const absolute = shop.listCursor;
  const index =
    focus >= 0
      ? focus
      : (cursor ?? (absolute !== null && absolute < names.length ? absolute : null));
  return {
    rows,
    names,
    selected: index === null ? "" : (names[index] ?? ""),
    selectedIndex: index,
    listCursor: absolute ?? cursor,
  };
}

function sameNames(after: readonly string[], before: readonly string[]): boolean {
  return after.length === before.length && after.every((name, index) => name === before[index]);
}

/**
 * Move the sell list's cursor onto `item`, scrolling down then up through the list as drawn;
 * the row, or null when the list does not have it.
 *
 * 11-10 (inferred, not yet checked on the real machine): the sell list is the same two-column
 * grid as the field item list, so once the item is on screen this uses steerGridList instead of
 * walking Down/Up one row at a time. This still has never
 * succeeded on hardware; confirm the grid before trusting it.
 */
export async function findRow(
  context: MenuContext,
  item: string,
  tries = 120,
): Promise<ShopRow | null> {
  let seenBottom = false;
  for (let i = 0; i < tries; i++) {
    const before = await sellListState(context);
    const target = pick(before.names, item);
    if (target !== null) {
      if (before.selectedIndex === target) return before.rows[target] ?? null;
      const pressKey = async (key: string): Promise<void> => {
        await press(context, [key], { gap: 110 });
      };
      const steered = await steerGridList(
        async () => await sellListState(context),
        target,
        before.names[target] ?? item,
        pressKey,
        Math.max(1, tries - i),
        before,
      );
      if (!steered.ok) return null;
      const at = steered.state.selectedIndex ?? target;
      return steered.state.rows[at] ?? null;
    }
    const key = seenBottom ? "Up" : "Down";
    await press(context, [key], { gap: 110 });
    const after = await sellListState(context);
    const same =
      after.selectedIndex === before.selectedIndex && sameNames(after.names, before.names);
    if (same) {
      // the cursor did not move: the end of the list
      if (seenBottom || key === "Up") return null;
      seenBottom = true;
    }
  }
  return null;
}
