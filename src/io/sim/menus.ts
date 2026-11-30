/**
 * Field menus of the offline fake game (docs/migration-plan.md §2 principle 1, §4 and §6 M4).
 * The command, equipment, item, magic and save-list replies follow GameState.Menus.cs. The main
 * commands are the real game's full list (11-10 real-machine ids), including ones this fake does
 * not drive yet: selecting those reports `假游戏还没实现「X」` instead of hiding them. Saving is
 * available only on a world map or a save point, and the fake game may write slot 20 only.
 * Items restore HP/MP from the item data and spend one; magic spends MP and heals. An absent
 * rule is an error, never a guessed result. The job window remains unsupported; shops live in
 * shop.ts. A script-opened naming box exposes its default text so the story skill can confirm it.
 */

import { itemById, type GameItemDetails } from "../../data/index.ts";
import type { Reply } from "../types.ts";
import type { GameRepository } from "./repository.ts";
import type { GameState } from "./state.ts";
import {
  EQUIPMENT_SLOTS,
  type EquipmentSlot,
  type GameStateSnapshot,
  type PartyMemberState,
} from "./types.ts";

const SAVE_SLOTS = [21, 22, ...Array.from({ length: 20 }, (_, index) => index + 1)];
const SAVE_SLOT = 20;
const CONFIRM_KEYS = new Set(["Enter", "TextEnter"]);
const CANCEL_KEYS = new Set(["Backspace", "Escape", "Cancel"]);
const OPEN_KEYS = new Set(["Tab", "PadStart", "PadWest"]);
const DIRECTION_KEYS = new Set(["Up", "Down", "Left", "Right"]);

/** 11-10 real field-menu ids and names, in the order the game draws them. */
const COMMANDS = [
  ["Item", "道具"],
  ["Magic", "魔法"],
  ["Equipment", "装备"],
  ["Job", "职业"],
  ["Ability", "能力"],
  ["Status", "状态"],
  ["Sort", "队形"],
  ["Config", "设定"],
  ["Interruption", "中断"],
  ["Save", "保存"],
  ["Load", "读取"],
] as const;

/** The magic window's command rows: the game's ability groups, in menu order. */
const MAGIC_COMMANDS = [
  ["White", "白魔法"],
  ["Black", "黑魔法"],
  ["TimeMagic", "时空魔法"],
  ["Summon", "召唤"],
  ["BlueMagic", "青魔法"],
] as const;

/** The item command window's three rows (`使用` Use / `整理` Sort / `贵重物品` Key Items). */
const ITEM_COMMANDS = ["使用", "整理", "贵重物品"] as const;

/** The item list is a two-column grid, so Down/Up move two entries. */
const ITEM_COLUMNS = 2;

/** Task 91 uses this yield to compare a healing spell with an item; the fake game needs a
 * deterministic amount and the magic table carries only the MP cost. */
const HEAL_PER_MP = 12;

/** The bridge sends condition ids in English; the party status list uses the game's words. */
const STATUS_NAMES: Readonly<Record<string, string>> = {
  Poison: "毒",
  Silence: "沉默",
  Sleep: "睡眠",
  Paralysis: "麻痹",
  Blind: "黑暗",
  Mineralization: "石化",
  SlowlyMineralization: "渐渐石化",
  Confusion: "混乱",
  Slow: "减速",
  Stop: "停止",
  Zombie: "僵尸",
  Frog: "青蛙",
  Child: "迷你",
  Pig: "猪",
  Aging: "老化",
  Bersak: "狂暴",
  Curse: "诅咒",
  UnableFight: "战斗不能",
  Dying: "濒死",
};

type MenuStage =
  | "closed"
  | "top"
  | "equipmentParty"
  | "equipmentCommand"
  | "equipmentSlots"
  | "equipmentCandidates"
  | "itemCommand"
  | "itemList"
  | "itemTarget"
  | "magicParty"
  | "magicCommand"
  | "magicList"
  | "magicTarget"
  | "saveList"
  | "saveConfirm";

interface Candidate {
  readonly itemId: number;
  readonly name: string;
  readonly count: number;
}

interface ItemRow {
  readonly itemId: number;
  readonly name: string;
  readonly count: number;
}

interface SpellRow {
  readonly id: number | null;
  readonly name: string;
  readonly mp: number | null;
  readonly cures: readonly string[];
}

export class SimMenus {
  private readonly state: GameState;
  private readonly repository: GameRepository;
  private stage: MenuStage = "closed";
  private mainCursor = 0;
  private partyCursor = 0;
  private commandCursor = 0;
  private slotCursor = 0;
  private candidateCursor = 0;
  private saveCursor = 0;
  private confirmYes = false;
  private itemCommandCursor = 0;
  private itemCursor = 0;
  private itemTargetCursor = 0;
  private magicCommandCursor = 0;
  private magicAbilityCursor = 0;
  private magicTargetCursor = 0;

  constructor(state: GameState, repository: GameRepository) {
    this.state = state;
    this.repository = repository;
  }

  keysReply(keys: readonly string[]): Reply | null {
    const expanded = expandKeys(keys);
    if (this.stage === "closed") {
      if (!expanded.some((key) => OPEN_KEYS.has(key))) return null;
      for (const key of expanded) this.key(key);
      return { ok: true, sent: keys.length, via: "game", error: null };
    }
    for (const key of expanded) this.key(key);
    return { ok: true, sent: keys.length, via: "game", error: null };
  }

  menuReply(): Reply {
    if (this.stage === "closed") return closedMenu();
    const menu: Record<string, unknown> = {
      open: true,
      state: this.menuState(),
      commands: COMMANDS.map(([id, name]) => ({
        id,
        name,
        enabled: this.commandEnabled(id),
      })),
      cursor: this.mainCursor,
      partyCursor: this.isEquipment() || this.isMagic() ? this.partyCursor : null,
      item: this.itemWindow(),
      magic: this.magicWindow(),
      equipment: this.isEquipment() ? this.equipmentWindow() : null,
      job: null,
    };
    return { ok: true, menu };
  }

  saveUiReply(): Reply {
    const open = this.stage === "saveList" || this.stage === "saveConfirm";
    return {
      ok: true,
      saveui: {
        open,
        current: open ? (SAVE_SLOTS[this.saveCursor] ?? null) : null,
        cursor: open ? this.saveCursor : null,
        slots: open ? [...SAVE_SLOTS] : [],
      },
    };
  }

  leaveReply(): Reply | null {
    if (this.stage === "closed") return null;
    this.close();
    return { ok: true, presses: 1, error: null };
  }

  private key(key: string): void {
    if (OPEN_KEYS.has(key)) {
      if (this.stage === "closed" && this.state.snapshot().scene === "free") {
        this.stage = "top";
        this.mainCursor = 0;
        this.state.setScene("menu");
      } else if (this.stage !== "closed") {
        this.close();
      }
      return;
    }
    if (this.stage === "closed") return;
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
    throw new Error(`假游戏菜单还不支持按键 ${key}`);
  }

  private direction(key: string): void {
    const delta = key === "Down" || key === "Right" ? 1 : key === "Up" || key === "Left" ? -1 : 0;
    switch (this.stage) {
      case "top":
        this.mainCursor = moveCursor(this.mainCursor, delta, COMMANDS.length);
        return;
      case "equipmentParty":
      case "magicParty":
        this.partyCursor = moveCursor(this.partyCursor, delta, this.state.snapshot().party.length);
        return;
      case "equipmentCommand":
        this.commandCursor = moveCursor(this.commandCursor, delta, 3);
        return;
      case "equipmentSlots":
        this.slotCursor = moveCursor(this.slotCursor, delta, EQUIPMENT_SLOTS.length);
        return;
      case "equipmentCandidates":
        this.candidateCursor = moveCursor(this.candidateCursor, delta, this.candidates().length);
        return;
      case "itemCommand":
        this.itemCommandCursor = moveCursor(this.itemCommandCursor, delta, ITEM_COMMANDS.length);
        return;
      case "itemList":
        this.moveItemCursor(key);
        return;
      case "itemTarget":
        this.itemTargetCursor = moveCursor(
          this.itemTargetCursor,
          delta,
          this.state.snapshot().party.length,
        );
        return;
      case "magicCommand":
        this.magicCommandCursor = moveCursor(this.magicCommandCursor, delta, MAGIC_COMMANDS.length);
        return;
      case "magicList":
        this.magicAbilityCursor = moveCursor(
          this.magicAbilityCursor,
          delta,
          this.magicAbilities(this.requirePartyMember()).length,
        );
        return;
      case "magicTarget":
        this.magicTargetCursor = moveCursor(
          this.magicTargetCursor,
          delta,
          this.state.snapshot().party.length,
        );
        return;
      case "saveList":
        this.saveCursor = moveCursor(this.saveCursor, delta, SAVE_SLOTS.length);
        return;
      case "saveConfirm":
        if (key === "Left" || key === "Right") this.confirmYes = key === "Left";
        return;
      case "closed":
        return;
    }
  }

  private moveItemCursor(key: string): void {
    const length = this.itemRows().length;
    const delta =
      key === "Down" ? ITEM_COLUMNS : key === "Up" ? -ITEM_COLUMNS : key === "Right" ? 1 : -1;
    this.itemCursor = moveCursor(this.itemCursor, delta, length);
  }

  private confirm(): void {
    switch (this.stage) {
      case "top":
        this.confirmTop();
        return;
      case "equipmentParty":
        this.requirePartyMember();
        this.commandCursor = 0;
        this.stage = "equipmentCommand";
        return;
      case "equipmentCommand":
        this.confirmEquipmentCommand();
        return;
      case "equipmentSlots":
        this.candidateCursor = 0;
        this.stage = "equipmentCandidates";
        return;
      case "equipmentCandidates": {
        const candidate = this.candidates()[this.candidateCursor];
        if (candidate === undefined) return;
        this.state.equipItem(this.requirePartyMember().name, this.currentSlot(), candidate.itemId);
        this.stage = "equipmentSlots";
        return;
      }
      case "itemCommand":
        this.confirmItemCommand();
        return;
      case "itemList":
        this.itemTargetCursor = 0;
        this.stage = "itemTarget";
        return;
      case "itemTarget":
        this.useItemOnTarget();
        return;
      case "magicParty":
        this.requirePartyMember();
        this.magicCommandCursor = 0;
        this.stage = "magicCommand";
        return;
      case "magicCommand":
        if (
          this.magicCommands(this.requirePartyMember())[this.magicCommandCursor]?.enabled !== true
        )
          return;
        this.magicAbilityCursor = 0;
        this.stage = "magicList";
        return;
      case "magicList":
        this.magicTargetCursor = 0;
        this.stage = "magicTarget";
        return;
      case "magicTarget":
        this.castOnTarget();
        return;
      case "saveList":
        this.confirmSaveSlot();
        return;
      case "saveConfirm":
        if (this.confirmYes) this.writeSave();
        else this.stage = "saveList";
        return;
      case "closed":
        return;
    }
  }

  private commandEnabled(id: (typeof COMMANDS)[number][0]): boolean {
    const snapshot = this.state.snapshot();
    switch (id) {
      case "Job":
        return snapshot.unlockedJobs.length > 0;
      case "Ability":
        return snapshot.party.some((member) => member.skills.length > 0);
      case "Save":
        return this.canSave();
      case "Load":
        return true;
      default:
        return true;
    }
  }

  private confirmTop(): void {
    const command = COMMANDS[this.mainCursor];
    if (command === undefined) throw new Error("假游戏主菜单光标越界");
    const [id, name] = command;
    switch (id) {
      case "Item":
        this.itemCommandCursor = 0;
        this.stage = "itemCommand";
        return;
      case "Magic":
        this.partyCursor = 0;
        this.stage = "magicParty";
        return;
      case "Equipment":
        this.partyCursor = 0;
        this.stage = "equipmentParty";
        return;
      case "Save":
        if (!this.canSave()) return;
        this.saveCursor = 0;
        this.stage = "saveList";
        return;
      default:
        throw new Error(`假游戏还没实现「${name}」`);
    }
  }

  private confirmItemCommand(): void {
    const command = ITEM_COMMANDS[this.itemCommandCursor];
    if (command === "使用") {
      this.itemCursor = 0;
      this.stage = "itemList";
      return;
    }
    throw new Error(`假游戏还没实现「${command ?? "道具命令"}」`);
  }

  private confirmEquipmentCommand(): void {
    const member = this.requirePartyMember();
    if (this.commandCursor === 0) {
      this.slotCursor = 0;
      this.stage = "equipmentSlots";
      return;
    }
    if (this.commandCursor === 1) {
      this.strongest(member.name);
      return;
    }
    if (this.commandCursor === 2) {
      for (const item of member.equipment ?? []) this.state.equipItem(member.name, item.slot, null);
    }
  }

  private confirmSaveSlot(): void {
    const slot = SAVE_SLOTS[this.saveCursor];
    if (slot !== SAVE_SLOT) {
      throw new Error(`假游戏只能写 20 号位，光标在 ${String(slot)} 号位，拒绝确认`);
    }
    if (this.state.snapshot().savedGame !== null) {
      this.confirmYes = false;
      this.stage = "saveConfirm";
      return;
    }
    this.writeSave();
  }

  private writeSave(): void {
    if (SAVE_SLOTS[this.saveCursor] !== SAVE_SLOT) {
      throw new Error("假游戏存档前光标不在 20 号位，拒绝写入");
    }
    this.close();
    this.state.recordSave(SAVE_SLOT);
  }

  private back(): void {
    switch (this.stage) {
      case "top":
      case "closed":
        this.close();
        return;
      case "equipmentParty":
      case "saveList":
      case "itemCommand":
      case "magicParty":
        this.stage = "top";
        return;
      case "equipmentCommand":
        this.stage = "equipmentParty";
        return;
      case "equipmentSlots":
        this.stage = "equipmentCommand";
        return;
      case "equipmentCandidates":
        this.stage = "equipmentSlots";
        return;
      case "itemList":
        this.stage = "itemCommand";
        return;
      case "itemTarget":
        this.stage = "itemList";
        return;
      case "magicCommand":
        this.stage = "magicParty";
        return;
      case "magicList":
        this.stage = "magicCommand";
        return;
      case "magicTarget":
        this.stage = "magicList";
        return;
      case "saveConfirm":
        this.stage = "saveList";
        return;
    }
  }

  private close(): void {
    this.stage = "closed";
    if (this.state.snapshot().scene === "menu") this.state.setScene("free");
  }

  private canSave(): boolean {
    const snapshot = this.state.snapshot();
    const map = this.repository.map(snapshot.position.mapId);
    if (map === null) throw new Error(`假游戏找不到地图 ${snapshot.position.mapId}，不能判断存档`);
    if (map.saveAvailable === true || map.world !== undefined) return true;
    if (this.repository.objectsOn(map.id, snapshot.position.cell).savePoints.length > 0)
      return true;
    if (map.saveAvailable === null) {
      throw new Error(`地图 ${map.id} 的 saveAvailable 未知，不能判断是否可以存档`);
    }
    return false;
  }

  private itemRows(): ItemRow[] {
    const out: ItemRow[] = [];
    const data = this.repository.gameData();
    for (const stack of this.state.snapshot().items) {
      const item = itemById(data, stack.itemId).value;
      if (item === undefined) throw new Error(`假游戏找不到道具 ${stack.itemId}`);
      if (item.kind === "other" || item.kind === "gil") continue;
      out.push({ itemId: stack.itemId, name: itemName(item), count: stack.count });
    }
    return out;
  }

  private itemWindow(): Record<string, unknown> | null {
    if (!this.isItem()) return null;
    const rows = this.itemRows();
    const current = rows[this.itemCursor];
    const target = this.isItemTarget();
    return {
      state:
        this.stage === "itemCommand"
          ? "CommandSelect"
          : this.stage === "itemTarget"
            ? "TargetSelect"
            : "UseSelect",
      commandCursor: this.stage === "itemCommand" ? this.itemCommandCursor : 0,
      selected: this.stage === "itemCommand" ? null : (current?.name ?? null),
      rows:
        this.stage === "itemCommand"
          ? []
          : rows.map((row) => ({ name: row.name, count: row.count })),
      listCursor: this.stage === "itemCommand" ? null : this.itemCursor,
      targets: target ? this.targets() : [],
      targetCursor: target ? this.itemTargetCursor : null,
      targetMode: target ? "Single" : null,
    };
  }

  private magicWindow(): Record<string, unknown> | null {
    if (!this.isMagic() || this.stage === "magicParty") return null;
    const member = this.requirePartyMember();
    const abilities = this.isMagicList() ? this.magicAbilities(member) : [];
    const selected = abilities[this.magicAbilityCursor];
    return {
      state:
        this.stage === "magicCommand"
          ? "Command"
          : this.stage === "magicTarget"
            ? "UseTarget"
            : "MagicList",
      character: member.name,
      commands: this.magicCommands(member),
      commandCursor: this.magicCommandCursor,
      abilities: abilities.map((spell) => ({
        name: spell.name,
        id: spell.id,
        mp: spell.mp,
        usable: spell.mp === null || member.mp >= spell.mp,
      })),
      abilityIndex: this.isMagicList() ? this.magicAbilityCursor : null,
      abilityCursor: this.isMagicList() ? this.magicAbilityCursor : null,
      slotIds: this.isMagicList() ? abilities.map((spell) => spell.id) : [],
      contentIds: this.isMagicList() ? abilities.map((spell) => spell.id) : [],
      selectedId: this.isMagicList() ? (selected?.id ?? null) : null,
      targets: this.isMagicTarget() ? this.targets() : [],
      targetCursor: this.isMagicTarget() ? this.magicTargetCursor : null,
      targetMode: this.isMagicTarget() ? "Single" : null,
    };
  }

  private targets(): Record<string, unknown>[] {
    return this.state.snapshot().party.map((member) => ({
      name: member.name,
      hp: member.hp,
      maxHp: member.maxHp,
      mp: member.mp,
    }));
  }

  private magicCommands(member: PartyMemberState): { name: string; enabled: boolean }[] {
    return MAGIC_COMMANDS.map(([school, name]) => ({
      name,
      enabled: this.magicAbilities(member, school).length > 0,
    }));
  }

  private magicAbilities(member: PartyMemberState, school = this.currentMagicSchool()): SpellRow[] {
    const data = this.repository.gameData();
    const out: SpellRow[] = [];
    for (const skill of member.skills) {
      const row = data.magic.find((candidate) => candidate.name === skill);
      if (row === undefined || magicSchoolKey(row.school) !== school) continue;
      out.push({ id: row.id, name: row.name ?? skill, mp: row.mp, cures: row.cures });
    }
    return out;
  }

  private currentMagicSchool(): string {
    return MAGIC_COMMANDS[this.magicCommandCursor]?.[0] ?? "White";
  }

  private useItemOnTarget(): void {
    const row = this.itemRows()[this.itemCursor];
    if (row === undefined) return;
    const item = itemById(this.repository.gameData(), row.itemId).value;
    if (item === undefined) throw new Error(`假游戏找不到道具 ${row.itemId}`);
    const target = this.state.snapshot().party[this.itemTargetCursor];
    if (target === undefined)
      throw new Error(`假游戏道具菜单读不到第 ${this.itemTargetCursor} 名队员`);
    const name = itemName(item);
    if (isReviveItem(item, name)) {
      if (target.hp > 0) throw new Error(`「${name}」只能对倒下的人用`);
      const amount = reviveAmount(item, target.maxHp);
      this.state.updatePartyMember(target.name, {
        hp: Math.max(1, Math.min(target.maxHp, amount)),
      });
    } else {
      if (target.hp <= 0) throw new Error(`「${name}」不能对倒下的人用，要用不死鸟之尾`);
      const hp = restoreAmount(item, target.maxHp, target.hp, "hp");
      const mp = restoreAmount(item, target.maxMp, target.mp, "mp");
      if (item.restores?.fullHp === true || item.restores?.fullMp === true || hp > 0 || mp > 0) {
        this.state.updatePartyMember(target.name, {
          hp: Math.min(target.maxHp, target.hp + hp),
          mp: Math.min(target.maxMp, target.mp + mp),
        });
      } else if (item.cures.length > 0) {
        this.state.updatePartyMember(target.name, {
          statuses: target.statuses.filter(
            (status) => !item.cures.some((cure) => curesStatus(cure, status)),
          ),
        });
      } else {
        throw new Error(`假游戏的数据里没有「${name}」的效果，不能使用`);
      }
    }
    this.state.removeItem(row.itemId, 1);
    this.itemCursor = Math.min(this.itemCursor, Math.max(0, this.itemRows().length - 1));
    this.stage = "itemList";
  }

  private castOnTarget(): void {
    const caster = this.requirePartyMember();
    const spell = this.magicAbilities(caster)[this.magicAbilityCursor];
    if (spell === undefined) return;
    const target = this.state.snapshot().party[this.magicTargetCursor];
    if (target === undefined)
      throw new Error(`假游戏魔法菜单读不到第 ${this.magicTargetCursor} 名队员`);
    const cost = spell.mp ?? 0;
    if (caster.mp < cost) throw new Error(`假游戏：${caster.name} MP 不够放「${spell.name}」`);
    const revive = isReviveName(spell.name);
    if (revive && target.hp > 0) throw new Error(`「${spell.name}」只能对倒下的人用`);
    if (!revive && target.hp <= 0) throw new Error(`「${spell.name}」不能对倒下的人用`);
    if (cost > 0) this.state.updatePartyMember(caster.name, { mp: caster.mp - cost });
    if (revive) {
      this.state.updatePartyMember(target.name, {
        hp: Math.max(1, Math.min(target.maxHp, cost * HEAL_PER_MP)),
      });
    } else if (spell.cures.length > 0) {
      this.state.updatePartyMember(target.name, {
        statuses: target.statuses.filter(
          (status) => !spell.cures.some((cure) => curesStatus(cure, status)),
        ),
      });
    } else {
      this.state.updatePartyMember(target.name, {
        hp: Math.min(target.maxHp, target.hp + Math.max(1, cost * HEAL_PER_MP)),
      });
    }
    this.stage = "magicList";
  }

  private strongest(memberName: string): void {
    for (const slot of EQUIPMENT_SLOTS) {
      const member = this.requirePartyMember(memberName);
      const currentId = member.equipment?.find((item) => item.slot === slot)?.itemId ?? null;
      const current = currentId === null ? null : this.repository.equipmentDefinition(currentId);
      let best = current;
      let bestId = currentId;
      for (const candidate of this.candidates(member, slot)) {
        const definition = this.repository.equipmentDefinition(candidate.itemId);
        if (best !== null && definition.power <= best.power) continue;
        best = definition;
        bestId = candidate.itemId;
      }
      if (bestId !== currentId) this.state.equipItem(memberName, slot, bestId);
    }
  }

  private candidates(
    member: PartyMemberState = this.requirePartyMember(),
    slot: EquipmentSlot = this.currentSlot(),
  ): Candidate[] {
    const out: Candidate[] = [];
    for (const stack of this.state.snapshot().items) {
      const item = itemById(this.repository.gameData(), stack.itemId).value;
      if (item === undefined || (item.kind !== "weapon" && item.kind !== "armor")) continue;
      const definition = this.repository.equipmentDefinition(stack.itemId);
      if (!definition.slots.includes(slot)) continue;
      if (definition.kind === "weapon" && slot !== "Weapon") continue;
      if (!this.repository.canEquip(member, definition)) continue;
      out.push({ itemId: stack.itemId, name: definition.name, count: stack.count });
    }
    return out;
  }

  private equipmentWindow(): Record<string, unknown> {
    const member = this.requirePartyMember();
    const candidates = this.stage === "equipmentCandidates" ? this.candidates() : [];
    return {
      state:
        this.stage === "equipmentCommand"
          ? "Command"
          : this.stage === "equipmentSlots"
            ? "Slot"
            : this.stage === "equipmentCandidates"
              ? "Item"
              : "Select",
      commandCursor: this.stage === "equipmentCommand" ? this.commandCursor : null,
      slot: this.currentSlot(),
      slots: EQUIPMENT_SLOTS.map((slot) => ({
        slot,
        item: this.equippedName(member, slot),
        enabled: true,
      })),
      slotCursor:
        this.stage === "equipmentSlots" || this.stage === "equipmentCandidates"
          ? this.slotCursor
          : null,
      candidates: candidates.map((candidate) => ({
        name: candidate.name,
        count: candidate.count,
      })),
      candidateCursor: this.stage === "equipmentCandidates" ? this.candidateCursor : null,
    };
  }

  private equippedName(member: PartyMemberState, slot: EquipmentSlot): string | null {
    const itemId = member.equipment?.find((item) => item.slot === slot)?.itemId;
    if (itemId === undefined) return null;
    return this.repository.equipmentDefinition(itemId).name;
  }

  private requirePartyMember(name?: string): PartyMemberState {
    const party = this.state.snapshot().party;
    const member =
      name === undefined ? party[this.partyCursor] : party.find((row) => row.name === name);
    if (member === undefined)
      throw new Error(`假游戏装备菜单读不到队员 ${name ?? this.partyCursor}`);
    return member;
  }

  private currentSlot(): EquipmentSlot {
    return EQUIPMENT_SLOTS[this.slotCursor] ?? "Weapon";
  }

  private isEquipment(): boolean {
    return (
      this.stage === "equipmentParty" ||
      this.stage === "equipmentCommand" ||
      this.stage === "equipmentSlots" ||
      this.stage === "equipmentCandidates"
    );
  }

  private isItem(): boolean {
    return this.stage === "itemCommand" || this.stage === "itemList" || this.stage === "itemTarget";
  }

  private isItemTarget(): boolean {
    return this.stage === "itemTarget";
  }

  private isMagic(): boolean {
    return (
      this.stage === "magicParty" ||
      this.stage === "magicCommand" ||
      this.stage === "magicList" ||
      this.stage === "magicTarget"
    );
  }

  private isMagicList(): boolean {
    return this.stage === "magicList" || this.stage === "magicTarget";
  }

  private isMagicTarget(): boolean {
    return this.stage === "magicTarget";
  }

  private menuState(): string {
    if (this.isEquipment()) return "Equipment";
    if (this.isItem()) return "Item";
    if (this.isMagic()) return "Magic";
    if (this.stage === "saveList" || this.stage === "saveConfirm") return "Save";
    return "Main";
  }
}

function itemName(item: {
  names: { ja: string | null; en: string | null; zhc: string | null };
}): string {
  return item.names.zhc ?? item.names.en ?? item.names.ja ?? "未知道具";
}

function isReviveItem(
  item: { typeValue: number | null; revive?: GameItemDetails["revive"] },
  name: string,
): boolean {
  return item.revive != null || item.typeValue === 3 || isReviveName(name);
}

/** 0 means "no recovery of this kind"; full/percent values are resolved against the target. */
function restoreAmount(
  item: GameItemDetails,
  max: number,
  current: number,
  kind: "hp" | "mp",
): number {
  const restores = item.restores;
  if (restores === null) return 0;
  const full = kind === "hp" ? restores.fullHp : restores.fullMp;
  if (full === true) return Math.max(0, max - current);
  const fixed = kind === "hp" ? restores.hp : restores.mp;
  if (fixed !== undefined && fixed > 0) return fixed;
  const percent = kind === "hp" ? restores.hpPercent : restores.mpPercent;
  return percent === undefined ? 0 : Math.floor((max * percent) / 100);
}

function reviveAmount(item: GameItemDetails, maxHp: number): number {
  const revive = item.revive;
  if (revive === null || revive === undefined) return item.restores?.hp ?? 1;
  if (revive.fullHp === true) return maxHp;
  if (revive.hp !== undefined && revive.hp > 0) return revive.hp;
  if (revive.hpPercent !== undefined)
    return Math.max(1, Math.floor((maxHp * revive.hpPercent) / 100));
  return item.restores?.hp ?? 1;
}

function isReviveName(name: string): boolean {
  return /不死鸟|凤凰|phoenix|raise|arise|复活/iu.test(name);
}

function curesStatus(cure: string, status: string): boolean {
  const wanted = STATUS_NAMES[cure] ?? cure;
  return status === wanted || status.includes(wanted) || wanted.includes(status);
}

function magicSchoolKey(school: string | null): string | null {
  const text = (school ?? "").toLowerCase();
  if (text.includes("white") || text.includes("白")) return "White";
  if (text.includes("black") || text.includes("黑")) return "Black";
  if (text.includes("time") || text.includes("时")) return "TimeMagic";
  if (text.includes("summon") || text.includes("召唤")) return "Summon";
  if (text.includes("blue") || text.includes("青")) return "BlueMagic";
  return null;
}

function expandKeys(keys: readonly string[]): string[] {
  const expanded: string[] = [];
  for (const spec of keys) {
    const match = /^([^:*]+)(?::\d+)?(?:\*(\d+))?$/.exec(spec);
    if (match === null) throw new Error(`假游戏菜单读不懂按键 ${spec}`);
    const count = match[2] === undefined ? 1 : Number(match[2]);
    if (!Number.isInteger(count) || count < 1) throw new Error(`假游戏菜单按键次数不对：${spec}`);
    for (let index = 0; index < count; index += 1) expanded.push(match[1] ?? spec);
  }
  return expanded;
}

function moveCursor(current: number, delta: number, length: number): number {
  if (length <= 0) return current;
  return Math.max(0, Math.min(length - 1, current + delta));
}

function closedMenu(): Reply {
  return {
    ok: true,
    menu: {
      open: false,
      state: null,
      commands: [],
      cursor: null,
      partyCursor: null,
      item: null,
      magic: null,
      equipment: null,
      job: null,
    },
  };
}

export function textInputReply(snapshot: GameStateSnapshot): Reply {
  if (snapshot.scene !== "nameInput" || snapshot.nameInput === null) {
    return { ok: true, textinput: { open: false, fields: [] } };
  }
  return {
    ok: true,
    textinput: {
      open: true,
      fields: [{ name: snapshot.nameInput, text: snapshot.nameInput, focused: true }],
    },
  };
}
