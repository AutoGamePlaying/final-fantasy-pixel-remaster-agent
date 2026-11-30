/**
 * A scripted field menu and party for the recovery tests. It implements GameIO, so `healParty`
 * drives the real menu primitives (`useItem`, `cast`) against the same reply shapes the bridge
 * sends: command → item/magic list → target. Items and spells have explicit effects, which
 * lets a test separate "used but nothing changed" (evidence insufficient) from "no item held".
 */

import type { Fields, Reply } from "../../../../src/io/types.ts";
import { expandKeys, FakeMenuIO } from "../menu/fake-menu-io.ts";
import { moveGridCursor } from "../menu/fake-item-menu.ts";

export interface FakeRecoveryAbility {
  readonly name: string;
  readonly mp: number;
}

export type FakeRecoveryEffect =
  | { readonly kind: "heal"; readonly amount: number }
  | { readonly kind: "revive"; readonly amount: number }
  | { readonly kind: "cure"; readonly ailment: string }
  | { readonly kind: "ether"; readonly amount: number }
  | { readonly kind: "elixir" }
  | { readonly kind: "tent" }
  | { readonly kind: "none" };

export interface FakeRecoveryItem {
  readonly name: string;
  count: number;
  readonly effect: FakeRecoveryEffect;
  readonly targetMode?: "Single" | "All";
  /** Count decreases and the menu reports success, but no effect is applied. */
  readonly silent?: boolean;
}

export interface FakeRecoveryMember {
  readonly name: string;
  hp: number;
  readonly maxHp: number;
  mp?: number;
  readonly maxMp?: number;
  readonly jobName?: string;
  status?: string[];
  readonly abilities?: readonly FakeRecoveryAbility[] | null;
}

export interface FakeRecoveryOptions {
  readonly members: readonly FakeRecoveryMember[];
  readonly items: readonly FakeRecoveryItem[];
  /** The sample throws, as an unreadable party does. */
  readonly unreadableParty?: boolean;
  /** The items query throws, as an unreadable bag does. */
  readonly unreadableBag?: boolean;
  /** Spells whose MP is spent but whose effect is not applied. */
  readonly silentSpells?: readonly string[];
}

type Stage =
  | "closed"
  | "top"
  | "command"
  | "itemList"
  | "itemTarget"
  | "itemDone"
  | "magicTypes"
  | "magicList"
  | "magicTarget"
  | "magicDone";

export class FakeRecoveryWorld extends FakeMenuIO {
  readonly members: FakeRecoveryMember[];
  readonly items: FakeRecoveryItem[];
  readonly unreadableParty: boolean;
  readonly unreadableBag: boolean;
  readonly silentSpells: ReadonlySet<string>;

  stage: Stage = "closed";
  topCursor = 0;
  commandCursor = 0;
  itemCursor = 0;
  targetCursor = 0;
  magicCommandCursor = 0;
  abilityCursor = 0;

  constructor(options: FakeRecoveryOptions) {
    super();
    this.members = options.members.map((member) => ({
      ...member,
      status: [...(member.status ?? [])],
      abilities:
        member.abilities === null
          ? null
          : (member.abilities ?? []).map((ability) => ({ ...ability })),
    }));
    this.items = options.items.map((item) => ({ ...item }));
    this.unreadableParty = options.unreadableParty === true;
    this.unreadableBag = options.unreadableBag === true;
    this.silentSpells = new Set(options.silentSpells ?? []);
  }

  protected answerSend(op: string, fields: Fields): Reply {
    if (op === "leave") {
      this.stage = "closed";
      return { ok: true, presses: 1, pos: { state: "Player" } };
    }
    if (op === "wait") return { ok: true };
    if (op === "pos") {
      return { pos: { state: this.stage === "closed" ? "Player" : "Menu" } };
    }
    if (op === "keys") {
      for (const key of expandKeys(fields)) this.step(key);
      return { ok: true };
    }
    throw new Error(`假回复菜单没有 op「${op}」`);
  }

  protected answerQuery(q: string): Reply {
    if (q === "sample") {
      if (this.unreadableParty) throw new Error("测试:读不到队伍");
      return {
        sample: { party: this.members.map((member) => this.partyRow(member)) },
      };
    }
    if (q === "items") {
      if (this.unreadableBag) throw new Error("测试:读不到背包");
      return {
        items: {
          normal: this.items.map((item) => ({
            name: `<IC_ITEM>${item.name}`,
            count: item.count,
          })),
          important: [],
        },
      };
    }
    if (q === "menu") return { menu: this.menu() };
    if (q === "textinput") return { textinput: { open: false, fields: [] } };
    throw new Error(`假回复菜单没有 query「${q}」`);
  }

  private partyRow(member: FakeRecoveryMember): Reply {
    return {
      name: member.name,
      jobName: member.jobName,
      hp: member.hp,
      maxHp: member.maxHp,
      mp: member.mp ?? 0,
      maxMp: member.maxMp ?? 0,
      status: member.status ?? [],
      abilities:
        member.abilities === null || member.abilities === undefined
          ? member.abilities
          : member.abilities.map((ability) => ({
              name: ability.name,
              mp: ability.mp,
            })),
    };
  }

  private step(key: string): void {
    if (key === "Tab") {
      this.stage = "top";
      return;
    }
    if (key === "Backspace") {
      this.stage = this.back();
      return;
    }
    switch (this.stage) {
      case "top":
        this.stepTop(key);
        return;
      case "command":
        this.stepCommand(key);
        return;
      case "itemList":
        this.stepItemList(key);
        return;
      case "itemTarget":
        this.stepItemTarget(key);
        return;
      case "magicTypes":
        this.stepMagicTypes(key);
        return;
      case "magicList":
        this.stepMagicList(key);
        return;
      case "magicTarget":
        this.stepMagicTarget(key);
        return;
      default:
        return;
    }
  }

  private back(): Stage {
    switch (this.stage) {
      case "command":
        return "top";
      case "itemList":
        return "command";
      case "itemTarget":
      case "itemDone":
        return "itemList";
      case "magicTypes":
        return "top";
      case "magicList":
        return "magicTypes";
      case "magicTarget":
      case "magicDone":
        return "magicList";
      default:
        return "closed";
    }
  }

  private stepTop(key: string): void {
    if (key === "Down") this.topCursor = Math.min(1, this.topCursor + 1);
    if (key === "Up") this.topCursor = Math.max(0, this.topCursor - 1);
    if (key !== "Enter") return;
    if (this.topCursor === 0) this.stage = "magicTypes";
    if (this.topCursor === 1) {
      this.commandCursor = 0;
      this.stage = "command";
    }
  }

  private stepCommand(key: string): void {
    if (key === "Down") this.commandCursor = Math.min(2, this.commandCursor + 1);
    if (key === "Up") this.commandCursor = Math.max(0, this.commandCursor - 1);
    if (key === "Enter" && this.commandCursor === 0) this.stage = "itemList";
  }

  private stepItemList(key: string): void {
    this.itemCursor = moveGridCursor(this.itemCursor, key, this.items.length, 2);
    if (key === "Enter") {
      this.targetCursor = 0;
      this.stage = "itemTarget";
    }
  }

  private stepItemTarget(key: string): void {
    if (key === "Down") {
      this.targetCursor = Math.min(this.members.length - 1, this.targetCursor + 1);
    }
    if (key === "Up") this.targetCursor = Math.max(0, this.targetCursor - 1);
    if (key === "Enter") {
      this.consumeItem();
      this.stage = "itemDone";
    }
  }

  private stepMagicTypes(key: string): void {
    if (key === "Down") this.magicCommandCursor = Math.min(1, this.magicCommandCursor + 1);
    if (key === "Up") this.magicCommandCursor = Math.max(0, this.magicCommandCursor - 1);
    if (key === "Enter") {
      this.abilityCursor = 0;
      this.stage = "magicList";
    }
  }

  private stepMagicList(key: string): void {
    const count = this.casterAbilities().length;
    if (count === 0) return;
    if (key === "Down") this.abilityCursor = Math.min(count - 1, this.abilityCursor + 2);
    if (key === "Up") this.abilityCursor = Math.max(0, this.abilityCursor - 2);
    if (key === "Right") this.abilityCursor = Math.min(count - 1, this.abilityCursor + 1);
    if (key === "Left") this.abilityCursor = Math.max(0, this.abilityCursor - 1);
    if (key === "Enter") {
      this.targetCursor = 0;
      this.stage = "magicTarget";
    }
  }

  private stepMagicTarget(key: string): void {
    if (key === "Down") {
      this.targetCursor = Math.min(this.members.length - 1, this.targetCursor + 1);
    }
    if (key === "Up") this.targetCursor = Math.max(0, this.targetCursor - 1);
    if (key === "Enter") {
      this.consumeSpell();
      this.stage = "magicDone";
    }
  }

  private consumeItem(): void {
    const item = this.items[this.itemCursor];
    if (item === undefined || item.count <= 0) return;
    item.count -= 1;
    if (item.silent === true) return;
    const targets =
      (item.targetMode ?? "Single") === "All"
        ? this.members
        : this.members.filter((_, index) => index === this.targetCursor);
    for (const member of targets) this.applyItemEffect(member, item.effect);
  }

  private applyItemEffect(member: FakeRecoveryMember, effect: FakeRecoveryEffect): void {
    switch (effect.kind) {
      case "heal":
        member.hp = Math.min(member.maxHp, member.hp + effect.amount);
        return;
      case "revive":
        if (member.hp <= 0) member.hp = Math.min(member.maxHp, effect.amount);
        return;
      case "cure":
        member.status = (member.status ?? []).filter((status) => !status.includes(effect.ailment));
        return;
      case "ether":
        member.mp = Math.min(member.maxMp ?? 0, (member.mp ?? 0) + effect.amount);
        return;
      case "elixir":
      case "tent":
        member.hp = member.maxHp;
        member.mp = member.maxMp ?? member.mp ?? 0;
        return;
      case "none":
        return;
    }
  }

  private consumeSpell(): void {
    const caster = this.caster();
    if (caster === undefined) return;
    const ability = this.casterAbilities()[this.abilityCursor];
    if (ability === undefined) return;
    caster.mp = Math.max(0, (caster.mp ?? 0) - ability.mp);
    if (this.silentSpells.has(ability.name)) return;
    const target = this.members[this.targetCursor];
    if (target === undefined) return;
    if (ability.name === "复活") {
      if (target.hp <= 0) {
        target.hp = Math.min(target.maxHp, Math.max(1, Math.floor(target.maxHp * 0.3)));
      }
      return;
    }
    if (ability.name === "解毒") {
      target.status = (target.status ?? []).filter((status) => !status.includes("毒"));
      return;
    }
    if (ability.name === "治疗" || ability.name === "救疗" || ability.name === "回复") {
      const amount = ability.name === "救疗" ? 60 : ability.name === "回复" ? 40 : 30;
      target.hp = Math.min(target.maxHp, target.hp + amount);
    }
  }

  private caster(): FakeRecoveryMember | undefined {
    return this.members.find((member) => this.abilitiesOf(member).length > 0);
  }

  private casterAbilities(): readonly FakeRecoveryAbility[] {
    const caster = this.caster();
    return caster === undefined ? [] : this.abilitiesOf(caster);
  }

  private abilitiesOf(member: FakeRecoveryMember): readonly FakeRecoveryAbility[] {
    return member.abilities ?? [];
  }

  private magicCharacter(): string {
    return this.caster()?.name ?? "";
  }

  private itemRows(): Reply[] {
    return this.items.map((item) => ({
      name: `<IC_ITEM>${item.name}`,
      count: item.count,
    }));
  }

  private selectedItem(): string {
    return this.items[this.itemCursor]?.name ?? "";
  }

  private targetRows(): Reply[] {
    return this.members.map((member) => ({
      name: member.name,
      hp: member.hp,
      maxHp: member.maxHp,
      mp: member.mp ?? 0,
    }));
  }

  private menu(): Reply {
    const commands = [
      { id: "Magic", name: "魔法" },
      { id: "Item", name: "道具" },
    ];
    if (this.stage === "closed") return { open: false };
    const base = {
      open: true,
      commands,
      cursor: this.topCursor,
      partyCursor: 0,
    };
    if (this.stage === "top") return { ...base, state: "Command" };
    if (this.stage === "command") {
      return {
        ...base,
        state: "Command",
        item: {
          state: "CommandSelect",
          commandCursor: this.commandCursor,
          rows: [],
        },
      };
    }
    if (this.stage === "itemList") {
      return {
        ...base,
        state: "Item",
        item: {
          state: "UseSelect",
          commandCursor: this.commandCursor,
          rows: this.itemRows(),
          listCursor: this.itemCursor,
          selected: this.selectedItem(),
        },
      };
    }
    if (this.stage === "itemTarget" || this.stage === "itemDone") {
      const item = this.items[this.itemCursor];
      return {
        ...base,
        state: "Item",
        item: {
          state: "TargetSelect",
          commandCursor: this.commandCursor,
          rows: this.itemRows(),
          listCursor: this.itemCursor,
          selected: this.selectedItem(),
          targets: this.targetRows(),
          targetCursor: this.targetCursor,
          targetMode: item?.targetMode ?? "Single",
        },
      };
    }
    const abilities = this.casterAbilities();
    const magic = {
      character: this.magicCharacter(),
      commands: [{ name: "测试白魔法", enabled: true }],
      commandCursor: this.magicCommandCursor,
    };
    if (this.stage === "magicTypes") {
      return { ...base, state: "Magic", magic };
    }
    return {
      ...base,
      state: "Magic",
      magic: {
        ...magic,
        state: "MagicList",
        abilities: abilities.map((ability, index) => ({
          name: `<IC_WM>${ability.name}`,
          id: 100 + index,
          mp: ability.mp,
          usable: true,
        })),
        contentIds: abilities.map((_, index) => 100 + index),
        abilityCursor: this.abilityCursor,
        ...(this.stage === "magicTarget" || this.stage === "magicDone"
          ? {
              targets: this.targetRows(),
              targetCursor: this.targetCursor,
              targetMode: "Single",
            }
          : {}),
      },
    };
  }
}
