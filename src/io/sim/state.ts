/**
 * The single mutable game state of the offline fake game (docs/migration-plan.md §2 principle 1,
 * §6 M4). Every operation only changes stored state; walking rules, story conditions and battle
 * outcomes belong to later tasks. `snapshot()` returns a deep, frozen copy so tests and logs can
 * keep a value that later mutations cannot change.
 */

import { characterLevelAt, characterLevelForExperience, type GameData } from "../../data/index.ts";
import { EQUIPMENT_SLOTS, type EquipmentSlot } from "./types.ts";
import type {
  CellTuple,
  ChestFlag,
  EntityRuntimeState,
  FlagEntry,
  Facing,
  GameScene,
  GameStateInit,
  GameStateSnapshot,
  ItemStack,
  PartyMemberState,
  PositionState,
  ScriptOverride,
  SavedGame,
  SavedStateSnapshot,
  SimDialog,
  TimerEntry,
  VariableEntry,
  VehicleState,
} from "./types.ts";

function cloneCell(cell: CellTuple): CellTuple {
  return [cell[0], cell[1]];
}

function cloneMember(member: PartyMemberState): PartyMemberState {
  return {
    ...(member.characterId === undefined ? {} : { characterId: member.characterId }),
    name: member.name,
    ...(member.jobId === undefined ? {} : { jobId: member.jobId }),
    job: member.job,
    level: member.level,
    hp: member.hp,
    maxHp: member.maxHp,
    mp: member.mp,
    maxMp: member.maxMp,
    statuses: [...member.statuses],
    skills: [...member.skills],
    equipment: (member.equipment ?? []).map((item) => ({ ...item })),
    experience: member.experience ?? 0,
    ...(member.stats === undefined ? {} : { stats: { ...member.stats } }),
  };
}

function cloneVehicle(vehicle: VehicleState | null): VehicleState | null {
  if (vehicle === null) return null;
  return {
    kind: vehicle.kind,
    mapId: vehicle.mapId,
    cell: cloneCell(vehicle.cell),
    riding: vehicle.riding,
    ...(vehicle.enabled === undefined ? {} : { enabled: vehicle.enabled }),
    ...(vehicle.transportationId === undefined
      ? {}
      : { transportationId: vehicle.transportationId }),
  };
}

function requireInteger(value: number, label: string): number {
  if (!Number.isInteger(value)) throw new Error(`${label} 必须是整数，实际是 ${String(value)}`);
  return value;
}

function requirePositive(value: number, label: string): number {
  requireInteger(value, label);
  if (value <= 0) throw new Error(`${label} 必须大于 0，实际是 ${value}`);
  return value;
}

function requireNonNegative(value: number, label: string): number {
  requireInteger(value, label);
  if (value < 0) throw new Error(`${label} 不能为负数，实际是 ${value}`);
  return value;
}

function chestKey(mapId: number, flagId: number): string {
  return `${mapId}:${flagId}`;
}

function cloneTimer(timer: TimerEntry): TimerEntry {
  return {
    script: timer.script,
    milliseconds: timer.milliseconds,
    remainingMs: timer.remainingMs,
    repeating: timer.repeating,
  };
}

function cloneEntity(entity: EntityRuntimeState): EntityRuntimeState {
  return { ...entity, cell: cloneCell(entity.cell) };
}

function entityKey(mapId: number, entityId: number): string {
  return `${mapId}:${entityId}`;
}

function freezeDeep<T>(value: T): T {
  if (typeof value !== "object" || value === null) return value;
  for (const item of Object.values(value)) freezeDeep(item);
  return Object.freeze(value);
}

export class GameState {
  private position: PositionState;
  private scene: GameScene;
  private vehicle: VehicleState | null;
  private party: PartyMemberState[];
  private readonly items: Map<number, number>;
  private money: number;
  private readonly openedChests: Set<string>;
  private readonly bestiary: Set<number>;
  private readonly flags: Map<string, Map<number, number>>;
  private readonly triggeredEvents: Set<string>;
  private readonly variables: Map<string, VariableEntry>;
  private readonly unlockedJobs: Set<string>;
  private readonly timers: Map<string, TimerEntry>;
  private readonly scriptOverrides: Map<string, string>;
  private readonly entities: Map<string, EntityRuntimeState>;
  private readonly debugNotes: Set<string>;
  private nameInputText: string | null;
  private dialog: SimDialog | null;
  private clockMs: number;
  private saves: number;
  private savedGame: SavedGame | null;

  constructor(init: GameStateInit) {
    this.position = {
      mapId: requireInteger(init.position.mapId, "初始位置的地图号"),
      cell: cloneCell(init.position.cell),
      layer:
        init.position.layer === null
          ? null
          : requireNonNegative(init.position.layer, "初始位置的层"),
      facing: init.position.facing,
    };
    this.scene = init.scene ?? "free";
    this.vehicle = cloneVehicle(init.vehicle ?? null);
    this.party = (init.party ?? []).map(cloneMember);
    this.items = new Map();
    for (const item of init.items ?? []) this.addItem(item.itemId, item.count);
    this.money = requireNonNegative(init.money ?? 0, "初始金钱");
    this.openedChests = new Set();
    for (const chest of init.openedChests ?? []) {
      this.openedChests.add(
        chestKey(
          requireInteger(chest.mapId, "宝箱旗标的地图号"),
          requireInteger(chest.flagId, "宝箱旗标号"),
        ),
      );
    }
    this.bestiary = new Set(
      (init.bestiary ?? []).map((bookId) => requireInteger(bookId, "图鉴号")),
    );
    this.flags = new Map();
    for (const flag of init.flags ?? []) this.setFlag(flag.kind, flag.index, flag.value);
    this.triggeredEvents = new Set(init.triggeredEvents ?? []);
    this.variables = new Map();
    for (const entry of init.variables ?? [])
      this.setVariable(entry.kind, entry.index, entry.value);
    this.unlockedJobs = new Set(init.unlockedJobs ?? []);
    this.timers = new Map();
    for (const timer of init.timers ?? []) this.timers.set(timer.script, cloneTimer(timer));
    this.scriptOverrides = new Map(
      (init.scriptOverrides ?? []).map((override) => [override.eventId, override.script]),
    );
    this.entities = new Map(
      (init.entities ?? []).map((entity) => [
        entityKey(entity.mapId, entity.entityId),
        cloneEntity(entity),
      ]),
    );
    this.debugNotes = new Set(init.debug ?? []);
    this.nameInputText = null;
    this.dialog = null;
    this.clockMs = requireNonNegative(init.clockMs ?? 0, "初始假时钟");
    this.saves = 0;
    this.savedGame = null;
  }

  /** Move on the current map; a jump may also land on another floor of the same map. */
  moveTo(cell: CellTuple, layer: number | null = this.position.layer): void {
    this.position = {
      ...this.position,
      cell: cloneCell(cell),
      layer: layer === null ? null : requireNonNegative(layer, "移动到的层"),
    };
  }

  changeMap(mapId: number, cell: CellTuple, layer: number | null): void {
    this.position = {
      mapId: requireInteger(mapId, "换图的地图号"),
      cell: cloneCell(cell),
      layer: layer === null ? null : requireNonNegative(layer, "换图的层"),
      facing: this.position.facing,
    };
  }

  setFacing(facing: Facing): void {
    this.position = { ...this.position, facing };
  }

  setScene(scene: GameScene): void {
    this.scene = scene;
    if (scene !== "nameInput") this.nameInputText = null;
  }

  /** Open the naming box with the script's default text; `setScene("nameInput")` alone has none. */
  setNameInput(text: string): void {
    if (text.trim() === "") throw new Error("命名框的默认文字不能为空");
    this.nameInputText = text;
    this.scene = "nameInput";
  }

  /** Accumulate one script message page; the box stays open until `story` pages it. */
  openDialog(line: string): void {
    const current = this.dialog;
    this.dialog = {
      open: true,
      playing: false,
      speaker: null,
      lines: [...(current?.lines ?? []), line],
    };
    this.scene = "dialog";
  }

  closeDialogPage(): void {
    const current = this.dialog;
    if (current === null) return;
    const lines = current.lines.slice(1);
    if (lines.length === 0) {
      this.dialog = null;
      this.scene = "free";
    } else {
      this.dialog = { ...current, lines };
    }
  }

  hasDialog(): boolean {
    return this.dialog !== null;
  }

  setVehicle(vehicle: VehicleState | null): void {
    this.vehicle = cloneVehicle(vehicle);
  }

  setRiding(riding: boolean): void {
    if (this.vehicle === null) throw new Error("没有交通工具可骑乘，先 setVehicle");
    this.vehicle = { ...this.vehicle, riding };
  }

  addPartyMember(member: PartyMemberState): void {
    if (
      this.party.some((current) =>
        member.characterId === undefined
          ? current.name === member.name
          : current.characterId === member.characterId,
      )
    ) {
      throw new Error(`队伍里已经有「${member.name}」，不能重复加入`);
    }
    this.party.push(cloneMember(member));
  }

  removePartyMember(reference: number | string): void {
    const index = this.partyMemberIndex(reference);
    if (index < 0) throw new Error(`队伍里没有「${reference}」，不能移除`);
    this.party.splice(index, 1);
  }

  updatePartyMember(
    reference: number | string,
    patch: Partial<Omit<PartyMemberState, "name" | "characterId">>,
  ): void {
    const index = this.partyMemberIndex(reference);
    const current = this.party[index];
    if (current === undefined) throw new Error(`队伍里没有「${reference}」，不能修改`);
    this.party[index] = {
      ...(current.characterId === undefined ? {} : { characterId: current.characterId }),
      name: current.name,
      jobId: patch.jobId ?? current.jobId,
      job: patch.job ?? current.job,
      level: patch.level ?? current.level,
      hp: patch.hp ?? current.hp,
      maxHp: patch.maxHp ?? current.maxHp,
      mp: patch.mp ?? current.mp,
      maxMp: patch.maxMp ?? current.maxMp,
      statuses: patch.statuses === undefined ? current.statuses : [...patch.statuses],
      skills: patch.skills === undefined ? current.skills : [...patch.skills],
      equipment:
        patch.equipment === undefined
          ? current.equipment
          : patch.equipment.map((item) => ({ ...item })),
      experience: patch.experience ?? current.experience ?? 0,
      stats: patch.stats === undefined ? current.stats : { ...patch.stats },
    };
  }

  private partyMemberIndex(reference: number | string): number {
    return this.party.findIndex((member) =>
      typeof reference === "number" ? member.characterId === reference : member.name === reference,
    );
  }

  /**
   * FF5 BattleResultProvider.Genelate distributes floor(total / living count) to living members;
   * dead members receive none. Level-up changes maxima and natural stats but does not heal current
   * HP/MP (StatusUpProvider.Execution and GrowthCurveUtility.SetDefaultParameterByInsertType3).
   */
  addExperience(amount: number, data: GameData): void {
    requireNonNegative(amount, "经验值");
    if (amount === 0) return;
    const living = this.party.filter((member) => member.hp > 0).length;
    if (living === 0) throw new Error("假游戏不能在全员倒下时分配战斗经验");
    const share = Math.floor(amount / living);
    if (share === 0) return;
    this.party = this.party.map((member) => {
      if (member.hp <= 0) return member;
      if (member.characterId === undefined) {
        throw new Error(`队员「${member.name}」缺少 characterId，不能按游戏数据升级`);
      }
      const experience = (member.experience ?? 0) + share;
      const level = characterLevelForExperience(data, member.characterId, experience);
      if (level.value === undefined) {
        throw new Error(`假游戏升级失败：${level.reason ?? "经验表没有等级"}`);
      }
      const grown = characterLevelAt(data, member.characterId, level.value);
      if (grown.value === undefined) {
        throw new Error(`假游戏升级失败：${grown.reason ?? "成长表没有该等级"}`);
      }
      return {
        ...member,
        level: level.value,
        experience,
        hp: Math.min(member.hp, grown.value.maxHp),
        maxHp: grown.value.maxHp,
        mp: Math.min(member.mp, grown.value.maxMp),
        maxMp: grown.value.maxMp,
        stats: grown.value.stats,
      };
    });
  }

  addItem(itemId: number, count = 1): void {
    requireInteger(itemId, "道具 id");
    requirePositive(count, "道具数量");
    this.items.set(itemId, (this.items.get(itemId) ?? 0) + count);
  }

  removeItem(itemId: number, count = 1): void {
    requireInteger(itemId, "道具 id");
    requirePositive(count, "道具数量");
    const held = this.items.get(itemId) ?? 0;
    if (count > held) throw new Error(`道具 ${itemId} 只有 ${held} 个，不能减 ${count} 个`);
    const left = held - count;
    if (left === 0) this.items.delete(itemId);
    else this.items.set(itemId, left);
  }

  equipItem(memberName: string, slot: EquipmentSlot, itemId: number | null): void {
    if (!EQUIPMENT_SLOTS.includes(slot)) throw new Error(`未知装备部位 ${slot}`);
    if (itemId !== null) requirePositive(itemId, "装备道具 id");
    const member = this.party.find((current) => current.name === memberName);
    if (member === undefined) throw new Error(`队伍里没有「${memberName}」，不能换装`);
    const equipment = (member.equipment ?? []).map((item) => ({ ...item }));
    const index = equipment.findIndex((item) => item.slot === slot);
    const previous = equipment[index]?.itemId ?? null;
    if (previous === itemId) return;
    if (itemId !== null) this.removeItem(itemId);
    if (previous !== null) this.addItem(previous);
    if (index >= 0) equipment.splice(index, 1);
    if (itemId !== null) equipment.push({ slot, itemId });
    this.updatePartyMember(memberName, { equipment });
  }

  recordSave(slot: number): void {
    if (slot !== 20) throw new Error(`假游戏只能写 20 号位，拒绝写 ${slot} 号位`);
    this.saves += 1;
    this.savedGame = { slot: 20, state: this.snapshotBody() };
  }

  addMoney(amount: number): void {
    requireNonNegative(amount, "加钱的金额");
    this.money += amount;
  }

  removeMoney(amount: number): void {
    requireNonNegative(amount, "减钱的金额");
    if (amount > this.money) throw new Error(`只有 ${this.money} 金币，不能减 ${amount} 金币`);
    this.money -= amount;
  }

  /** Returns true only for the first opening; a repeated call adds nothing. */
  openChest(mapId: number, flagId: number, reward?: ItemStack): boolean {
    requireInteger(mapId, "宝箱旗标的地图号");
    requireInteger(flagId, "宝箱旗标号");
    const key = chestKey(mapId, flagId);
    if (this.openedChests.has(key)) return false;
    if (reward !== undefined) this.addItem(reward.itemId, reward.count);
    this.openedChests.add(key);
    return true;
  }

  isChestOpen(mapId: number, flagId: number): boolean {
    return this.openedChests.has(chestKey(mapId, flagId));
  }

  setFlag(kind: string, index: number, value: number): void {
    requireInteger(index, "旗标位号");
    requireInteger(value, "旗标值");
    const table = this.flags.get(kind) ?? new Map<number, number>();
    table.set(index, value);
    this.flags.set(kind, table);
  }

  clearFlag(kind: string, index: number): void {
    requireInteger(index, "旗标位号");
    const table = this.flags.get(kind);
    if (table === undefined) return;
    table.delete(index);
    if (table.size === 0) this.flags.delete(kind);
  }

  flagValue(kind: string, index: number): number | undefined {
    return this.flags.get(kind)?.get(index);
  }

  /** Returns true only the first time this one-off event is recorded. */
  triggerEvent(eventKey: string): boolean {
    if (this.triggeredEvents.has(eventKey)) return false;
    this.triggeredEvents.add(eventKey);
    return true;
  }

  registerBestiary(bookId: number): boolean {
    requireInteger(bookId, "图鉴号");
    if (this.bestiary.has(bookId)) return false;
    this.bestiary.add(bookId);
    return true;
  }

  setVariable(kind: string, index: number, value: number): void {
    requireInteger(index, "变量位号");
    requireInteger(value, "变量值");
    this.variables.set(`${kind}:${index}`, { kind, index, value });
  }

  clearVariable(kind: string, index: number): void {
    requireInteger(index, "变量位号");
    this.variables.delete(`${kind}:${index}`);
  }

  variableValue(kind: string, index: number): number | undefined {
    return this.variables.get(`${kind}:${index}`)?.value;
  }

  unlockJob(job: string): boolean {
    if (job === "") throw new Error("假游戏不能开放空名字的职业");
    if (this.unlockedJobs.has(job)) return false;
    this.unlockedJobs.add(job);
    return true;
  }

  startTimer(script: string, milliseconds: number, repeating: boolean): void {
    if (script === "") throw new Error("假游戏的计时器缺少脚本名");
    requireNonNegative(milliseconds, "计时器毫秒数");
    this.timers.set(script, {
      script,
      milliseconds,
      remainingMs: milliseconds,
      repeating,
    });
  }

  finishTimer(script: string | undefined): void {
    if (script === undefined) {
      this.timers.clear();
      return;
    }
    this.timers.delete(script);
  }

  resetTimer(script: string | undefined): void {
    for (const [key, timer] of this.timers) {
      if (script !== undefined && key !== script) continue;
      this.timers.set(key, { ...timer, remainingMs: timer.milliseconds });
    }
  }

  setScriptOverride(eventId: string, script: string): void {
    if (eventId === "") throw new Error("假游戏的换脚本缺少事件对象 id");
    if (script === "") throw new Error("假游戏的换脚本目标为空");
    this.scriptOverrides.set(eventId, script);
  }

  scriptOverride(eventId: string): string | undefined {
    return this.scriptOverrides.get(eventId);
  }

  setEntityPosition(mapId: number, entityId: number, cell: CellTuple): void {
    const key = entityKey(mapId, entityId);
    const current = this.entities.get(key);
    this.entities.set(key, {
      mapId,
      entityId,
      cell: cloneCell(cell),
      active: current?.active ?? true,
    });
  }

  setEntityActive(mapId: number, entityId: number, active: boolean): void {
    const key = entityKey(mapId, entityId);
    const current = this.entities.get(key);
    if (current === undefined) throw new Error(`实体 ${mapId}:${entityId} 还没有位置，不能改显隐`);
    this.entities.set(key, { ...current, active });
  }

  entityState(mapId: number, entityId: number): EntityRuntimeState | null {
    const entity = this.entities.get(entityKey(mapId, entityId));
    return entity === undefined ? null : cloneEntity(entity);
  }

  note(message: string): void {
    if (message !== "") this.debugNotes.add(message);
  }

  /** Advance the fake clock; returns the scripts of timers that expired during this step. */
  advanceClock(milliseconds: number): readonly string[] {
    requireNonNegative(milliseconds, "假时钟增量");
    this.clockMs += milliseconds;
    return this.expireTimers(milliseconds);
  }

  private expireTimers(milliseconds: number): string[] {
    const expired: string[] = [];
    for (const [script, timer] of this.timers) {
      const remaining = timer.remainingMs - milliseconds;
      if (remaining > 0) {
        this.timers.set(script, { ...timer, remainingMs: remaining });
        continue;
      }
      if (timer.repeating) {
        this.timers.set(script, { ...timer, remainingMs: timer.milliseconds });
      } else {
        this.timers.delete(script);
      }
      expired.push(script);
    }
    return expired;
  }

  snapshot(): GameStateSnapshot {
    const snapshot: GameStateSnapshot = {
      ...this.snapshotBody(),
      saves: this.saves,
      savedGame:
        this.savedGame === null
          ? null
          : { slot: this.savedGame.slot, state: freezeDeep(this.savedGame.state) },
    };
    return freezeDeep(snapshot);
  }

  private snapshotBody(): SavedStateSnapshot {
    const items: ItemStack[] = [...this.items.entries()]
      .map(([itemId, count]) => ({ itemId, count }))
      .sort((left, right) => left.itemId - right.itemId);
    const openedChests: ChestFlag[] = [...this.openedChests].map((key) => {
      const [mapId, flagId] = key.split(":");
      return { mapId: Number(mapId), flagId: Number(flagId) };
    });
    openedChests.sort((left, right) => left.mapId - right.mapId || left.flagId - right.flagId);
    const flags: FlagEntry[] = [...this.flags.entries()]
      .flatMap(([kind, table]) =>
        [...table.entries()].map(([index, value]) => ({ kind, index, value })),
      )
      .sort((left, right) => left.kind.localeCompare(right.kind) || left.index - right.index);
    const variables: VariableEntry[] = [...this.variables.values()]
      .map((entry) => ({ ...entry }))
      .sort((left, right) => left.kind.localeCompare(right.kind) || left.index - right.index);
    const timers: TimerEntry[] = [...this.timers.values()]
      .map(cloneTimer)
      .sort((left, right) => left.script.localeCompare(right.script));
    const scriptOverrides: ScriptOverride[] = [...this.scriptOverrides.entries()]
      .map(([eventId, script]) => ({ eventId, script }))
      .sort((left, right) => left.eventId.localeCompare(right.eventId));
    const entities = [...this.entities.values()]
      .map(cloneEntity)
      .sort((left, right) => left.mapId - right.mapId || left.entityId - right.entityId);
    const snapshot: SavedStateSnapshot = {
      position: {
        mapId: this.position.mapId,
        cell: cloneCell(this.position.cell),
        layer: this.position.layer,
        facing: this.position.facing,
      },
      scene: this.scene,
      dialog: this.dialog === null ? null : { ...this.dialog, lines: [...this.dialog.lines] },
      vehicle: cloneVehicle(this.vehicle),
      party: this.party.map(cloneMember),
      items,
      money: this.money,
      openedChests,
      bestiary: [...this.bestiary].sort((left, right) => left - right),
      flags,
      triggeredEvents: [...this.triggeredEvents].sort(),
      variables,
      unlockedJobs: [...this.unlockedJobs].sort(),
      timers,
      scriptOverrides,
      entities,
      nameInput: this.nameInputText,
      debug: [...this.debugNotes].sort(),
      clockMs: this.clockMs,
    };
    return freezeDeep(snapshot);
  }
}
