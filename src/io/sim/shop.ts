/**
 * Offline shop screen (docs/migration-plan.md §2 principle 1 and §4). Reply fields and cursor
 * states follow bridge/src/GameState.Menus.cs: command and product lists stay visible together,
 * `state` says which one owns the keys, and the quantity window reports count/max/total price.
 * Ordinary items, weapons and armour are bought into the one GameState bag. Selling deliberately
 * reports that it is unimplemented because the real-machine sell flow was never confirmed.
 */

import {
  itemById,
  shopById,
  type GameItemDetails,
  type ShopDetails,
  type ShopProductRow,
} from "../../data/index.ts";
import type { Reply } from "../types.ts";
import type { GameRepository } from "./repository.ts";
import type { GameState } from "./state.ts";
import type { PartyMemberState } from "./types.ts";

const MAX_STACK = 99;
const CONFIRM_KEYS = new Set(["Enter", "TextEnter"]);
const CANCEL_KEYS = new Set(["Backspace", "Escape", "Cancel"]);
const DIRECTION_KEYS = new Set(["Up", "Down", "Left", "Right"]);

type ShopStage = "closed" | "command" | "products" | "quantity";
type ProductType = "Item" | "Weapon" | "Armor" | "Magic" | "Ability";

interface Product {
  readonly item: GameItemDetails;
  readonly name: string;
  readonly price: number;
  readonly type: ProductType;
}

export class SimShop {
  private readonly state: GameState;
  private readonly repository: GameRepository;
  private readonly onClose: () => void;
  private stage: ShopStage = "closed";
  private shop: ShopDetails | null = null;
  private products: Product[] = [];
  private commandCursor = 0;
  private listCursor = 0;
  private count = 1;

  constructor(state: GameState, repository: GameRepository, onClose: () => void) {
    this.state = state;
    this.repository = repository;
    this.onClose = onClose;
  }

  open(shopId: number): void {
    const found = shopById(this.repository.gameData(), shopId);
    if (found.value === undefined) {
      throw new Error(`假游戏打不开商店：${found.reason ?? `商店 ${shopId} 没有数据`}`);
    }
    this.shop = found.value;
    this.products = found.value.products.map((row) => this.product(row));
    this.stage = "command";
    this.commandCursor = 0;
    this.listCursor = 0;
    this.count = 1;
    this.state.setScene("shop");
  }

  keysReply(keys: readonly string[]): Reply | null {
    if (this.stage === "closed") return null;
    for (const key of expandKeys(keys)) this.key(key);
    return { ok: true, sent: keys.length, via: "game", error: null };
  }

  leaveReply(): Reply | null {
    if (this.stage === "closed") return null;
    this.close();
    return { ok: true, presses: 1, error: null };
  }

  reply(): Reply {
    if (this.stage === "closed" || this.shop === null) return closedShop();
    const product = this.products[this.listCursor];
    return {
      ok: true,
      shop: {
        open: true,
        state:
          this.stage === "command"
            ? "SelectCommand"
            : this.stage === "products"
              ? "SelectProduct"
              : "SelectCount",
        commands: this.commands(),
        commandCursor: this.stage === "command" ? this.commandCursor : null,
        products: this.products.map((entry) => ({
          name: entry.name,
          id: entry.item.id,
          buy: entry.price,
          type: entry.type,
        })),
        listCursor: this.listCursor,
        party: product === undefined ? [] : this.partyRows(product),
        rows: this.products.map((entry, index) => ({
          name: entry.name,
          price: String(entry.price),
          have: String(this.held(entry.item.id)),
          canSelect: this.maximum(entry) > 0,
          focus: index === this.listCursor,
        })),
        cursor: this.listCursor,
        trade:
          this.stage === "quantity" && product !== undefined
            ? {
                count: this.count,
                max: this.maximum(product),
                price: product.price * this.count,
              }
            : null,
      },
    };
  }

  private product(row: ShopProductRow): Product {
    if (row.itemId === null || row.price === null || row.price < 0) {
      throw new Error(`假游戏商店 ${this.shop?.shopId ?? "?"} 有缺少道具号或价格的商品`);
    }
    const found = itemById(this.repository.gameData(), row.itemId);
    if (found.value === undefined) {
      throw new Error(`假游戏商店商品读不到：${found.reason ?? `道具 ${row.itemId}`}`);
    }
    const item = found.value;
    const type = productType(item);
    if (type === null) throw new Error(`假游戏商店不能出售非商品道具 ${item.id}`);
    return {
      item,
      name: row.name ?? item.names.zhc ?? item.names.en ?? item.names.ja ?? `道具 ${item.id}`,
      price: row.price,
      type,
    };
  }

  private commands(): string[] {
    const kind = this.shop?.kind ?? "";
    return kind.includes("Magic") ? ["Buy", "Back"] : ["Buy", "Sell", "Equipment", "Back"];
  }

  private key(key: string): void {
    if (CANCEL_KEYS.has(key)) {
      this.back();
      return;
    }
    if (DIRECTION_KEYS.has(key)) {
      this.direction(key);
      return;
    }
    if (CONFIRM_KEYS.has(key)) {
      this.confirm();
      return;
    }
    throw new Error(`假游戏商店还不支持按键 ${key}`);
  }

  private direction(key: string): void {
    const delta = key === "Down" || key === "Right" ? 1 : -1;
    switch (this.stage) {
      case "command":
        this.commandCursor = moveCursor(this.commandCursor, delta, this.commands().length);
        return;
      case "products":
        this.listCursor = moveCursor(this.listCursor, delta, this.products.length);
        return;
      case "quantity": {
        const product = this.products[this.listCursor];
        if (product === undefined || (key !== "Left" && key !== "Right")) return;
        this.count = moveCursor(this.count, delta, this.maximum(product) + 1);
        this.count = Math.max(1, this.count);
        return;
      }
      case "closed":
        return;
    }
  }

  private confirm(): void {
    switch (this.stage) {
      case "command":
        this.confirmCommand();
        return;
      case "products": {
        const product = this.products[this.listCursor];
        if (product === undefined || this.maximum(product) === 0) return;
        this.count = 1;
        this.stage = "quantity";
        return;
      }
      case "quantity":
        this.buy();
        return;
      case "closed":
        return;
    }
  }

  private confirmCommand(): void {
    const command = this.commands()[this.commandCursor];
    switch (command) {
      case "Buy":
        this.stage = "products";
        return;
      case "Sell":
        throw new Error("假游戏还没实现卖");
      case "Equipment":
        throw new Error("假游戏还没实现商店里的「Equipment」");
      case "Back":
        this.close();
        return;
      default:
        throw new Error("假游戏商店命令光标越界");
    }
  }

  private buy(): void {
    const product = this.products[this.listCursor];
    if (product === undefined) return;
    const maximum = this.maximum(product);
    if (maximum === 0) {
      this.stage = "products";
      return;
    }
    const count = Math.min(this.count, maximum);
    this.state.removeMoney(product.price * count);
    this.state.addItem(product.item.id, count);
    this.count = 1;
    this.stage = "products";
  }

  private back(): void {
    switch (this.stage) {
      case "command":
        this.close();
        return;
      case "products":
        this.stage = "command";
        return;
      case "quantity":
        this.stage = "products";
        return;
      case "closed":
        return;
    }
  }

  private close(): void {
    if (this.stage === "closed") return;
    this.stage = "closed";
    this.shop = null;
    this.products = [];
    if (this.state.snapshot().scene === "shop") this.state.setScene("free");
    this.onClose();
  }

  private maximum(product: Product): number {
    if (product.type === "Magic" || product.type === "Ability") return 0;
    const capacity = Math.max(0, MAX_STACK - this.held(product.item.id));
    const affordable =
      product.price === 0 ? capacity : Math.floor(this.state.snapshot().money / product.price);
    return Math.min(capacity, affordable);
  }

  private held(itemId: number): number {
    return this.state.snapshot().items.find((stack) => stack.itemId === itemId)?.count ?? 0;
  }

  private partyRows(product: Product): Record<string, unknown>[] {
    if (product.type !== "Weapon" && product.type !== "Armor") return [];
    const definition = this.repository.equipmentDefinition(product.item.id);
    return this.state.snapshot().party.map((member) => {
      const canEquip = this.repository.canEquip(member, definition);
      const equipped = isEquipped(member, product.item.id);
      const currentPower = equippedPower(this.repository, member, definition.slots);
      return {
        name: member.name,
        canEquip,
        up: canEquip && !equipped && definition.power > currentPower,
        down: canEquip && !equipped && definition.power < currentPower,
        equipped,
      };
    });
  }
}

function productType(item: GameItemDetails): ProductType | null {
  switch (item.kind) {
    case "item":
      return "Item";
    case "weapon":
      return "Weapon";
    case "armor":
      return "Armor";
    case "magic":
      return "Magic";
    case "command":
      return "Ability";
    case "gil":
    case "other":
      return null;
  }
}

function isEquipped(member: PartyMemberState, itemId: number): boolean {
  return member.equipment?.some((item) => item.itemId === itemId) === true;
}

function equippedPower(
  repository: GameRepository,
  member: PartyMemberState,
  slots: readonly string[],
): number {
  let power = 0;
  for (const equipped of member.equipment ?? []) {
    if (!slots.includes(equipped.slot)) continue;
    power = Math.max(power, repository.equipmentDefinition(equipped.itemId).power);
  }
  return power;
}

function expandKeys(keys: readonly string[]): string[] {
  const expanded: string[] = [];
  for (const spec of keys) {
    const match = /^([^:*]+)(?::\d+)?(?:\*(\d+))?$/.exec(spec);
    if (match === null) throw new Error(`假游戏商店读不懂按键 ${spec}`);
    const count = match[2] === undefined ? 1 : Number(match[2]);
    if (!Number.isInteger(count) || count < 1) throw new Error(`假游戏商店按键次数不对：${spec}`);
    for (let index = 0; index < count; index += 1) expanded.push(match[1] ?? spec);
  }
  return expanded;
}

function moveCursor(current: number, delta: number, length: number): number {
  if (length <= 0) return current;
  return Math.max(0, Math.min(length - 1, current + delta));
}

function closedShop(): Reply {
  return {
    ok: true,
    shop: {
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
    },
  };
}
