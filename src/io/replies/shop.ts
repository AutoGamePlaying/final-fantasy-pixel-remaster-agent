/**
 * `query("shop")`: the open shop's command menu, products, the drawn buy/sell rows and the
 * quantity window (bridge/README.md `查询通道` shop, 0.7.3/0.13.2). `state` says which window
 * has the keys; `listCursor` indexes the game's product list, while `cursor` is translated to
 * the filtered, drawn `rows` (the sell list has no focus cursor, so use `cursor` there).
 */

import {
  booleanOrFalse,
  booleanOrNull,
  listOrEmpty,
  nameOrNull,
  numberOrNull,
  recordOrNull,
  replyMember,
  stringOrNull,
  stringsOrEmpty,
} from "./common.ts";

export interface ShopProduct {
  readonly name: string | null;
  readonly id: number | null;
  /** Buy price in gil. */
  readonly buy: number | null;
  /** Content type: Item / Weapon / Armor / Magic / Ability ... */
  readonly type: string | null;
}

export interface ShopPartyRow {
  readonly name: string | null;
  /** False when nobody in the party can equip the highlighted product. */
  readonly canEquip: boolean;
  /** True when this member would be stronger with it. */
  readonly up: boolean;
  /** True when this member would be weaker with it. */
  readonly down: boolean;
  /** True when this member already has it equipped. */
  readonly equipped: boolean;
}

export interface ShopRow {
  readonly name: string | null;
  /** Price text as drawn; null when the row has no price. */
  readonly price: string | null;
  /** "How many held" text as drawn (sell list); null when not shown. */
  readonly have: string | null;
  /** False when the row cannot be picked. */
  readonly canSelect: boolean;
  /**
   * True on the row the focus cursor is drawn on. 0.13.2: the sell list's focus may be false
   * on every row, so `cursor` is the reliable position there.
   */
  readonly focus: boolean;
}

export interface ShopTrade {
  /** Quantity currently selected. */
  readonly count: number | null;
  /** Maximum the shop allows. */
  readonly max: number | null;
  /** Total price in gil. */
  readonly price: number | null;
}

export interface Shop {
  readonly open: boolean;
  /** Which step has the keys: SelectCommand, SelectProduct, SelectSellItem ...; null when unread. */
  readonly state: string | null;
  /** Command ids as text (Buy, Sell, Equipment, Back ...). */
  readonly commands: string[];
  readonly commandCursor: number | null;
  readonly products: ShopProduct[];
  /** Index into the game's product list; present even while the command menu has the keys. */
  readonly listCursor: number | null;
  /** Per-member equip marks for the highlighted product, once drawn. */
  readonly party: ShopPartyRow[];
  /**
   * The buy/sell list as drawn (filtered, in display order). Null means the list has not been
   * drawn or could not be read this frame; an empty array means it was read and has no rows.
   */
  readonly rows: ShopRow[] | null;
  /** Cursor index into `rows`; null when it matches no drawn row. */
  readonly cursor: number | null;
  readonly trade: ShopTrade | null;
}

export function parseShop(reply: unknown): Shop {
  const body = recordOrNull(replyMember(reply, "shop", "查商店"), "shop", "查商店");
  if (body === null) {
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
  const trade = recordOrNull(body.trade, "shop.trade", "查商店");
  return {
    open: booleanOrFalse(body.open, "shop.open", "查商店"),
    state: stringOrNull(body.state, "shop.state", "查商店"),
    commands: stringsOrEmpty(body.commands, "shop.commands", "查商店"),
    commandCursor: numberOrNull(body.commandCursor, "shop.commandCursor", "查商店"),
    products: listOrEmpty(body.products, "shop.products", "查商店").map((item, index) => {
      const row = recordOrNull(item, `shop.products[${index}]`, "查商店");
      if (row === null) throw new Error(`查商店失败:shop.products[${index}] 不是对象`);
      return {
        name: nameOrNull(row.name, `shop.products[${index}].name`, "查商店"),
        id: numberOrNull(row.id, `shop.products[${index}].id`, "查商店"),
        buy: numberOrNull(row.buy, `shop.products[${index}].buy`, "查商店"),
        type: stringOrNull(row.type, `shop.products[${index}].type`, "查商店"),
      };
    }),
    listCursor: numberOrNull(body.listCursor, "shop.listCursor", "查商店"),
    party: listOrEmpty(body.party, "shop.party", "查商店").map((item, index) => {
      const row = recordOrNull(item, `shop.party[${index}]`, "查商店");
      if (row === null) throw new Error(`查商店失败:shop.party[${index}] 不是对象`);
      return {
        name: nameOrNull(row.name, `shop.party[${index}].name`, "查商店"),
        canEquip: booleanOrFalse(row.canEquip, `shop.party[${index}].canEquip`, "查商店"),
        up: booleanOrFalse(row.up, `shop.party[${index}].up`, "查商店"),
        down: booleanOrFalse(row.down, `shop.party[${index}].down`, "查商店"),
        equipped: booleanOrFalse(row.equipped, `shop.party[${index}].equipped`, "查商店"),
      };
    }),
    rows:
      body.rows === undefined || body.rows === null
        ? null
        : listOrEmpty(body.rows, "shop.rows", "查商店").map((item, index) => {
            const row = recordOrNull(item, `shop.rows[${index}]`, "查商店");
            if (row === null) throw new Error(`查商店失败:shop.rows[${index}] 不是对象`);
            return {
              name: nameOrNull(row.name, `shop.rows[${index}].name`, "查商店"),
              price: stringOrNull(row.price, `shop.rows[${index}].price`, "查商店"),
              have: stringOrNull(row.have, `shop.rows[${index}].have`, "查商店"),
              canSelect:
                booleanOrNull(row.canSelect, `shop.rows[${index}].canSelect`, "查商店") !== false,
              focus: booleanOrFalse(row.focus, `shop.rows[${index}].focus`, "查商店"),
            };
          }),
    cursor: numberOrNull(body.cursor, "shop.cursor", "查商店"),
    trade:
      trade === null
        ? null
        : {
            count: numberOrNull(trade.count, "shop.trade.count", "查商店"),
            max: numberOrNull(trade.max, "shop.trade.max", "查商店"),
            price: numberOrNull(trade.price, "shop.trade.price", "查商店"),
          },
  };
}
