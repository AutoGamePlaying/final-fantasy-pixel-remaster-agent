import assert from "node:assert/strict";
import test from "node:test";
import type { Fields, Reply } from "../../../src/io/types.ts";
import { buy, findRow, gearReport, sell, whoCan } from "../../../src/skills/menu/shop.ts";
import { menuContext } from "../../../src/skills/menu/context.ts";
import { expandKeys, FakeMenuIO } from "../../fixtures/skills/menu/fake-menu-io.ts";
import {
  FakeSellMenu,
  type FakeSellMenuOptions,
} from "../../fixtures/skills/menu/fake-sell-menu.ts";

void test("who can wear it, from the shop's marks", () => {
  const rows = [
    { name: "角色甲", canEquip: true, up: true, down: false, equipped: false },
    { name: "角色乙", canEquip: true, up: false, down: false, equipped: true },
    { name: "角色丙", canEquip: false, up: false, down: false, equipped: false },
    { name: "角色丁", canEquip: true, up: false, down: true, equipped: false },
    { name: "角色戊", canEquip: true, up: false, down: false, equipped: false },
  ];
  assert.equal(
    whoCan(rows),
    "角色甲 更强、角色乙 已经装着、角色丙 不能装备、角色丁 更弱、角色戊 差不多",
  );
});

void test("sell reaches a right-column item on the two-column sell grid", async () => {
  const world = new FakeSellMenu({
    items: [
      { name: "测试回复药", count: 2, price: 10 },
      { name: "测试斗篷", count: 1, price: 100 },
      { name: "测试皮帽", count: 1, price: 50 },
      { name: "测试铠甲", count: 1, price: 400 },
    ],
    gil: 1000,
  });
  assert.equal(await sell(world, "测试铠甲", 1), "卖了「测试铠甲」×1,得到 400,现在 1400");
  assert.equal(world.items[3]?.count, 0);
  assert.deepEqual(world.keys(), [
    ["Down*1"],
    ["Enter"],
    ["Down"],
    ["Right"],
    ["Enter"],
    ["Enter"],
  ]);
});

class FakeBuyShop extends FakeMenuIO {
  readonly products = [{ name: "<IC_HEAD>测试头盔", buy: 350, type: "Armor" }];
  readonly party = [
    { name: "角色甲", canEquip: true, up: true, down: false, equipped: false },
    { name: "角色乙", canEquip: true, up: false, down: false, equipped: true },
    { name: "角色丙", canEquip: false, up: false, down: false, equipped: false },
    { name: "角色丁", canEquip: true, up: true, down: false, equipped: false },
  ];
  gil = 5000;
  stage: "command" | "product" | "trade" = "command";
  commandCursor = 0;
  tradeCount = 1;

  protected answerSend(op: string, fields: Fields): Reply {
    if (op === "pos") return { pos: { state: "Player" } };
    if (op === "keys") {
      const keys = Array.isArray(fields.keys) ? fields.keys : [];
      for (const key of keys) {
        if (typeof key === "string") this.step(key);
      }
      return { ok: true };
    }
    throw new Error(`假商店没有 op「${op}」`);
  }

  protected answerQuery(q: string): Reply {
    if (q === "shop") return { shop: this.shop() };
    if (q === "sample") return { sample: { user: { gil: this.gil } } };
    throw new Error(`假商店没有 query「${q}」`);
  }

  private step(key: string): void {
    if (key === "Backspace") {
      this.stage = "command";
      return;
    }
    if (this.stage === "command") {
      if (key === "Down") this.commandCursor = Math.min(1, this.commandCursor + 1);
      if (key === "Up") this.commandCursor = Math.max(0, this.commandCursor - 1);
      if (key === "Enter" && this.commandCursor === 0) this.stage = "product";
    } else if (this.stage === "product") {
      if (key === "Enter") {
        this.tradeCount = 1;
        this.stage = "trade";
      }
    } else {
      if (key === "Right") this.tradeCount = Math.min(4, this.tradeCount + 1);
      if (key === "Left") this.tradeCount = Math.max(1, this.tradeCount - 1);
      if (key === "Enter") {
        this.gil -= this.tradeCount * 350;
        this.stage = "product";
      }
    }
  }

  private shop(): Reply {
    return {
      open: true,
      state: this.stage === "command" ? "SelectCommand" : "SelectProduct",
      commands: ["Buy", "Sell"],
      commandCursor: this.commandCursor,
      products: this.products,
      party: this.party,
      rows: this.stage === "command" ? null : [],
      cursor: null,
      listCursor: this.stage === "command" ? null : 0,
      trade: this.stage === "trade" ? { count: this.tradeCount, max: 4, price: 350 } : null,
    };
  }
}

void test("buy only takes as many pieces as members it helps", async () => {
  const world = new FakeBuyShop();
  assert.equal(
    await buy(world, "测试头盔", 4),
    "买了「测试头盔」×2,花了 700,剩 4300(只买 2 件:用得上的只有 角色甲、角色丁)",
  );
  assert.equal(world.gil, 4300);
});

void test("buy refuses gear nobody can use", async () => {
  const world = new FakeBuyShop();
  const first = world.party[0];
  const fourth = world.party[3];
  if (first !== undefined) first.up = false;
  if (fourth !== undefined) fourth.up = false;
  await assert.rejects(buy(world, "测试头盔", 4), /没有人用得上/);
  assert.equal(world.gil, 5000);
});

void test("buy refuses when the money is short", async () => {
  const world = new FakeBuyShop();
  world.gil = 100;
  await assert.rejects(buy(world, "测试头盔", 1), /钱不够/);
});

void test("gearReport lists every weapon and armour with the shop's marks", async () => {
  const world = new FakeBuyShop();
  assert.equal(
    await gearReport(world),
    "测试头盔 350 金币:角色甲 更强、角色乙 已经装着、角色丙 不能装备、角色丁 更强",
  );
});

void test("sell says a shop without a Sell command does not buy", async () => {
  class NoSell extends FakeBuyShop {
    protected override answerQuery(q: string): Reply {
      if (q !== "shop") return super.answerQuery(q);
      return {
        shop: {
          open: true,
          state: "SelectCommand",
          commands: ["Buy"],
          commandCursor: 0,
          products: this.products,
        },
      };
    }
  }
  const world = new NoSell();
  await assert.rejects(sell(world, "测试铠甲", 1), /没有「卖出」/);
});

/** A four-row scrolling window over eight items, for the sell-list search path. */
class FakeScrollShop extends FakeMenuIO {
  readonly names = [
    "测试短剑",
    "测试长剑",
    "测试盾",
    "测试斗篷",
    "测试皮帽",
    "测试头盔",
    "测试铠甲",
    "测试戒指",
  ];
  cursorAt = 0;
  windowStart = 0;

  protected answerSend(op: string, fields: Fields): Reply {
    if (op === "keys") {
      for (const key of expandKeys(fields)) this.press(key);
      return { ok: true };
    }
    throw new Error(`滚动假商店没有 op「${op}」`);
  }

  protected answerQuery(q: string): Reply {
    if (q !== "shop") throw new Error(`滚动假商店没有 query「${q}」`);
    const rows = this.visible().map((name, index) => ({
      name: `<IC_ITEM>${name}`,
      canSelect: true,
      focus: this.windowStart + index === this.cursorAt,
    }));
    return {
      shop: {
        open: true,
        state: "SelectSellItem",
        rows,
        cursor: this.cursorAt - this.windowStart,
        listCursor: this.cursorAt,
      },
    };
  }

  private visible(): string[] {
    return this.names.slice(this.windowStart, this.windowStart + 4);
  }

  press(key: string): void {
    if (key === "Down") this.cursorAt = Math.min(this.names.length - 1, this.cursorAt + 1);
    if (key === "Up") this.cursorAt = Math.max(0, this.cursorAt - 1);
    if (this.cursorAt < this.windowStart) this.windowStart = this.cursorAt;
    if (this.cursorAt >= this.windowStart + 4) this.windowStart = this.cursorAt - 3;
  }
}

void test("findRow scrolls the drawn sell list to a late item", async () => {
  const world = new FakeScrollShop();
  const row = await findRow(menuContext(world), "测试铠甲", 40);
  assert.equal(row?.name, "测试铠甲");
});

void test("findRow returns null when the bag has no such item", async () => {
  const world = new FakeScrollShop();
  assert.equal(await findRow(menuContext(world), "没有的东西", 80), null);
});

/** A sell list that reports `rows:null` for the first frames after Sell is pressed. */
class SlowSellMenu extends FakeSellMenu {
  private nullFrames: number;

  constructor(options: FakeSellMenuOptions, nullFrames: number) {
    super(options);
    this.nullFrames = nullFrames;
  }

  protected override answerQuery(q: string): Reply {
    const reply = super.answerQuery(q);
    if (q !== "shop" || this.stage !== "list" || this.nullFrames <= 0) return reply;
    this.nullFrames -= 1;
    const shop = (reply as { shop: Record<string, unknown> }).shop;
    return { shop: { ...shop, rows: null, cursor: null, listCursor: null } };
  }
}

void test("sell waits for the drawn rows instead of calling an old bridge", async () => {
  const world = new SlowSellMenu(
    { items: [{ name: "测试铠甲", count: 1, price: 400 }], gil: 1000 },
    1,
  );
  assert.equal(await sell(world, "测试铠甲", 1), "卖了「测试铠甲」×1,得到 400,现在 1400");
  assert.equal(world.items[0]?.count, 0);
});

void test("sell reports a list that never gets rows, without guessing a version", async () => {
  const world = new SlowSellMenu(
    { items: [{ name: "测试铠甲", count: 1, price: 400 }], gil: 1000 },
    999,
  );
  await assert.rejects(sell(world, "测试铠甲", 1), (error: unknown) => {
    if (!(error instanceof Error)) return false;
    return error.message.includes("卖出列表还没画出来") && !error.message.includes("0.7.3");
  });
});
