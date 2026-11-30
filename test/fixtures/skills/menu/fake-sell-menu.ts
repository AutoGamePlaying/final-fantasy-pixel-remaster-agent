/**
 * A scripted shop sell list shaped like the bridge's shop reply: Sell command → the bag's item
 * grid → quantity. It implements GameIO and reuses the 11-10 item-grid movement, because the
 * sell list is inferred to be the same two-column grid. That inference has never been confirmed
 * on hardware (the old code's known unsolved problem), so this fake is not evidence either.
 */

import type { Fields, Reply } from "../../../../src/io/types.ts";
import { expandKeys, FakeMenuIO } from "./fake-menu-io.ts";
import { moveGridCursor } from "./fake-item-menu.ts";

export interface FakeSellItem {
  readonly name: string;
  count: number;
  readonly price: number;
}

export interface FakeSellMenuOptions {
  readonly items: readonly FakeSellItem[];
  readonly gil?: number;
  readonly columns?: number;
}

type Stage = "command" | "list" | "trade";

export class FakeSellMenu extends FakeMenuIO {
  readonly items: FakeSellItem[];
  readonly columns: number;
  gil: number;
  stage: Stage = "command";
  commandCursor = 0;
  listCursor = 0;
  tradeCount = 1;

  constructor(options: FakeSellMenuOptions) {
    super();
    this.items = options.items.map((item) => ({ ...item }));
    this.columns = options.columns ?? 2;
    this.gil = options.gil ?? 1000;
  }

  protected answerSend(op: string, fields: Fields): Reply {
    if (op === "pos") return { pos: { state: "Player" } };
    if (op === "keys") {
      for (const key of expandKeys(fields)) this.step(key);
      return { ok: true };
    }
    throw new Error(`假卖出菜单没有 op「${op}」`);
  }

  protected answerQuery(q: string): Reply {
    if (q === "shop") return { shop: this.shop() };
    if (q === "sample") return { sample: { user: { gil: this.gil } } };
    throw new Error(`假卖出菜单没有 query「${q}」`);
  }

  private step(key: string): void {
    if (key === "Backspace") {
      this.stage = "command";
      return;
    }
    if (this.stage === "command") {
      if (key === "Down") this.commandCursor = Math.min(1, this.commandCursor + 1);
      if (key === "Up") this.commandCursor = Math.max(0, this.commandCursor - 1);
      if (key === "Enter" && this.commandCursor === 1) this.stage = "list";
    } else if (this.stage === "list") {
      this.listCursor = moveGridCursor(this.listCursor, key, this.items.length, this.columns);
      if (key === "Enter") {
        this.tradeCount = 1;
        this.stage = "trade";
      }
    } else {
      const item = this.items[this.listCursor];
      const most = item?.count ?? 1;
      if (key === "Right") this.tradeCount = Math.min(most, this.tradeCount + 1);
      if (key === "Left") this.tradeCount = Math.max(1, this.tradeCount - 1);
      if (key === "Enter" && item !== undefined) {
        const sold = Math.min(this.tradeCount, item.count);
        item.count -= sold;
        this.gil += sold * item.price;
        this.stage = "command";
      }
    }
  }

  private shop(): Reply {
    const rows = this.stage === "command" ? null : this.rows();
    return {
      open: true,
      state: this.stage === "command" ? "SelectCommand" : "SelectSellItem",
      commands: ["Buy", "Sell"],
      commandCursor: this.commandCursor,
      rows,
      cursor: rows === null ? null : this.listCursor,
      listCursor: rows === null ? null : this.listCursor,
      trade:
        this.stage === "trade"
          ? {
              count: this.tradeCount,
              max: this.items[this.listCursor]?.count ?? 1,
              price: this.items[this.listCursor]?.price ?? 0,
            }
          : null,
    };
  }

  private rows(): Reply[] {
    return this.items.map((item, index) => ({
      name: `<IC_ITEM>${item.name}`,
      price: `${item.price}`,
      have: `${item.count}`,
      canSelect: item.count > 0,
      focus: index === this.listCursor,
    }));
  }
}
