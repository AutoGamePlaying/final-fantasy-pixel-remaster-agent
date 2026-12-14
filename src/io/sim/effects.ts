/**
 * Story-effect executor of the offline fake game (docs/migration-plan.md §2 principles 1–2,
 * §6 M4, §9 first two risks). It replays the effects that data/script extracted from the real
 * game scripts, in script order, on the single mutable game state. Effects that the fake game
 * cannot replay throw a Chinese "假游戏不支持效果 X（脚本 Y 第 Z 条）" error instead of being
 * skipped, so a chapter run stops exactly where the offline copy would misrepresent the game.
 *
 * Choices stop the replay at the `choice` scene; the caller resumes at `nextIndex` with the
 * selected `MessageSelection` value. Battles stop at the `battle` scene and report the group,
 * boss bit and continuation script; the battle module wins first and then replays the
 * `afterBattle` effects through events.ts.
 */

import {
  flagKey,
  formatPath,
  mapLayerAt,
  pointById,
  worldPoint,
  type EventEffect,
  type FlagState,
  type PathCondition,
  type ScriptEffect,
  type Truth,
  type ValueOperand,
} from "../../data/index.ts";
import type { GameRepository } from "./repository.ts";
import type { PuppetRuntime } from "./puppets.ts";
import type { GameState } from "./state.ts";
import type { Facing, PartyMemberState, VehicleKind } from "./types.ts";

/** Variable bits with missing entries treated as 0, the same convention as flags. */
export type VariableState = Readonly<Record<string, number>>;

/** Visible event layers are not part of GameState; a caller keeps one recorder for the run. */
export class EventLayers {
  private readonly layers = new Map<string, boolean>();

  show(name: string): void {
    this.layers.set(name, true);
  }

  hide(name: string): void {
    this.layers.set(name, false);
  }

  isVisible(name: string): boolean {
    return this.layers.get(name) ?? false;
  }

  visible(): readonly string[] {
    return [...this.layers.entries()]
      .filter(([, visible]) => visible)
      .map(([name]) => name)
      .sort();
  }
}

export interface ApplyEventEffectsOptions {
  readonly repository: GameRepository;
  /** The selected MessageSelection number (or ordered answers for multiple Selects); 0-based. */
  readonly selection?: number | readonly number[];
  /** Effect list index to start from; pass the previous result's `nextIndex` after a choice. */
  readonly startIndex?: number;
  /** Shared recorder so layer changes survive between events; a fresh one is used if omitted. */
  readonly layers?: EventLayers;
  /** The event object being replayed; needed when a script changes its own trigger script. */
  readonly eventId?: string;
  /** Shared puppet state; story passes one for the whole run. */
  readonly puppets?: PuppetRuntime;
  readonly signal?: AbortSignal;
  /** Player facing, used by the script's `BranchByPlayerDirection` effects. */
  readonly facing?: Facing;
  /** Shared deterministic source for SetRandomValue; bounds are inclusive. */
  readonly randomInt?: (minimum: number, maximum: number) => number;
  /** Open the current clerk's shop and pause the script until the player leaves it. */
  readonly openShop?: () => void;
}

export interface PendingChoice {
  readonly mode: number;
  readonly defaultChoice: number;
}

export interface PendingBattle {
  readonly groupId: number;
  readonly boss: boolean;
  readonly continuation: string | null;
}

export type EventScriptStatus = "done" | "dialog" | "choice" | "battle" | "name" | "shop";

export interface ApplyEventEffectsResult {
  readonly status: EventScriptStatus;
  readonly nextIndex: number;
  readonly choice: PendingChoice | null;
  readonly battle: PendingBattle | null;
  readonly name: string | null;
  readonly mapChanged: boolean;
  readonly visibleLayers: readonly string[];
}

/** The current flag table with missing bits treated as 0, which is what the game starts from. */
export function flagStateOf(state: GameState): FlagState {
  const flags: Record<string, number> = {};
  for (const entry of state.snapshot().flags) {
    flags[flagKey(entry.kind, entry.index)] = entry.value;
  }
  return flags;
}

export function variableStateOf(state: GameState): VariableState {
  const variables: Record<string, number> = {};
  for (const entry of state.snapshot().variables) {
    variables[flagKey(entry.kind, entry.index)] = entry.value;
  }
  return variables;
}

/**
 * Evaluate a script path with game semantics: an absent flag is 0, MessageSelection is the
 * chosen number, and BranchByLeader compares the first party member's character id. Entity
 * activity and variables stay unknown when the caller has no data for them; callers must stop
 * rather than guess.
 */
const DIRECTION_SLOT: Readonly<Record<Facing, number>> = {
  Up: 0,
  Right: 1,
  Down: 2,
  Left: 3,
};

export function evaluateEventPath(
  path: PathCondition,
  flags: FlagState,
  selection?: number | readonly number[],
  variables: VariableState = {},
  facing?: Facing | null,
  leader?: number | null,
): Truth {
  switch (path.kind) {
    case "always":
      return "true";
    case "unknown":
      return "unknown";
    case "not":
      return invert(evaluateEventPath(path.value, flags, selection, variables, facing, leader));
    case "all":
      return evaluateAll(path.values, flags, selection, variables, facing, leader);
    case "any":
      return evaluateAny(path.values, flags, selection, variables, facing, leader);
    case "atom":
      return evaluateCondition(path.condition, flags, selection, variables, facing, leader);
  }
}

/**
 * A script replayed one instruction at a time. The object keeps the effect list, the next
 * instruction index, the flag/variable snapshot the paths were entered with, and the current
 * choice selection; `run`/`resume` return when the script needs the player (dialog page,
 * choice, battle or naming box) and continue from the stored index afterwards. The flattened
 * graph already places a battle continuation right after its Encount instruction, so resuming
 * at `nextIndex` runs the continuation and then the rest of the original script.
 */
export class EventScriptExecution {
  private readonly state: GameState;
  private readonly effects: readonly EventEffect[];
  private readonly options: ApplyEventEffectsOptions;
  private readonly layers: EventLayers;
  private readonly flags: Record<string, number>;
  private readonly variables: Record<string, number>;
  private readonly facing: Facing | undefined;
  private readonly leader: number | null;
  private index: number;
  /** Answers recorded in Select order; slot 0 is the first Select, slot 1 the second, etc. */
  private readonly selections: number[];
  private mapChanged = false;
  private pause: ApplyEventEffectsResult | null = null;
  private finished = false;

  constructor(
    state: GameState,
    effects: readonly EventEffect[],
    options: ApplyEventEffectsOptions,
  ) {
    options.signal?.throwIfAborted();
    this.state = state;
    this.effects = effects;
    this.options = options;
    this.layers = options.layers ?? new EventLayers();
    // Paths describe how the script was entered, so they use the flags from before this replay.
    // A script that sets a flag itself must still run its later instructions, as the real script
    // does; the next findTriggeredEvents call sees the new flag.
    this.flags = { ...flagStateOf(state) };
    this.variables = { ...variableStateOf(state) };
    this.facing = options.facing;
    // Entity -1001 is the leader; the party table is already in slot order, so slot 0 is the
    // character the script's BranchByLeader compares (FF5 uses character ids, not party names).
    this.leader = state.snapshot().party[0]?.characterId ?? null;
    this.selections =
      options.selection === undefined
        ? []
        : typeof options.selection === "number"
          ? [options.selection]
          : [...options.selection];
    const start = options.startIndex ?? 0;
    if (!Number.isInteger(start) || start < 0 || start > effects.length) {
      throw new Error(`假游戏的效果起始下标不对：${String(start)}`);
    }
    this.index = start;
  }

  /** The instruction index that a resumed run starts from. */
  get nextIndex(): number {
    return this.index;
  }

  /** The scene that stopped the last run, or null when it reached the end. */
  get paused(): ApplyEventEffectsResult | null {
    return this.pause;
  }

  run(): ApplyEventEffectsResult {
    return this.advance();
  }

  /** Continue after dialog/choice/battle/name; `selection` is only valid after a choice. */
  resume(selection?: number): ApplyEventEffectsResult {
    if (this.finished) throw new Error("假游戏的这段事件脚本已经结束，不能再接着执行");
    if (selection !== undefined) {
      if (this.pause?.status !== "choice") {
        throw new Error(`假游戏只在选项处接受选择，当前停在 ${this.pause?.status ?? "done"}`);
      }
      const mode = this.pause.choice?.mode ?? 0;
      if (!Number.isInteger(selection) || selection < 0 || selection >= mode) {
        throw new Error(`假游戏的选项 ${String(selection)} 不在 0..${mode - 1} 内`);
      }
      this.selections.push(selection);
    }
    return this.advance();
  }

  private advance(): ApplyEventEffectsResult {
    this.pause = null;
    this.finished = false;
    while (this.index < this.effects.length) {
      this.options.signal?.throwIfAborted();
      const entry = this.effects[this.index];
      if (entry === undefined) {
        this.index += 1;
        continue;
      }
      const reachable = evaluateEventPath(
        entry.path,
        this.flags,
        this.selections,
        this.variables,
        this.facing,
        this.leader,
      );
      if (reachable === "false") {
        this.index += 1;
        continue;
      }
      if (reachable === "unknown") {
        this.clearWaitScene();
        unsupported(entry, `条件 ${formatPath(entry.path)}`);
      }
      let outcome: EffectOutcome;
      try {
        outcome = applyEffect(
          this.state,
          entry.effect,
          { ...this.options, selection: this.selections },
          this.layers,
        );
      } catch (error) {
        this.clearWaitScene();
        if (error instanceof UnsupportedEffect) unsupported(entry, error.detail);
        throw error;
      }
      this.index += 1;
      switch (outcome.kind) {
        case "choice":
          this.state.setScene("choice");
          return this.stopAt("choice", outcome.choice, null, null);
        case "battle":
          this.state.setScene("battle");
          return this.stopAt("battle", null, outcome.battle, null);
        case "name-input":
          this.state.setNameInput(outcome.name);
          return this.stopAt("name", null, null, outcome.name);
        case "shop":
          return this.stopAt("shop", null, null, null);
        case "message":
          // A dialog page is a pause like a choice: the player pages it with `story`/Enter and
          // the next instruction then runs from the stored index.
          this.state.openDialog(outcome.key);
          this.state.setScene("dialog");
          return this.stopAt("dialog", null, null, null);
        case "map-changed":
          this.mapChanged = true;
          break;
        case "done":
          break;
      }
    }
    this.finished = true;
    if (!this.state.hasDialog()) this.state.setScene("free");
    return this.result("done", null, null, null);
  }

  private stopAt(
    status: Exclude<EventScriptStatus, "done">,
    choice: PendingChoice | null,
    battle: PendingBattle | null,
    name: string | null,
  ): ApplyEventEffectsResult {
    this.pause = this.result(status, choice, battle, name);
    return this.pause;
  }

  private result(
    status: EventScriptStatus,
    choice: PendingChoice | null,
    battle: PendingBattle | null,
    name: string | null,
  ): ApplyEventEffectsResult {
    return result(status, this.index, choice, battle, name, this.mapChanged, this.layers);
  }

  /** An instruction the fake game cannot replay must not leave the player stuck in a scene. */
  private clearWaitScene(): void {
    if (this.state.snapshot().scene !== "dialog") this.state.setScene("free");
  }
}

/** Run a whole effect list once; stops at the first dialog page or interactive scene. */
export function applyEventEffects(
  state: GameState,
  effects: readonly EventEffect[],
  options: ApplyEventEffectsOptions,
): ApplyEventEffectsResult {
  return new EventScriptExecution(state, effects, options).run();
}

type EffectOutcome =
  | { readonly kind: "done" }
  | { readonly kind: "map-changed" }
  | { readonly kind: "choice"; readonly choice: PendingChoice }
  | { readonly kind: "battle"; readonly battle: PendingBattle }
  | { readonly kind: "name-input"; readonly name: string }
  | { readonly kind: "shop" }
  | { readonly kind: "message"; readonly key: string };

function applyEffect(
  state: GameState,
  effect: ScriptEffect,
  options: ApplyEventEffectsOptions,
  layers: EventLayers,
): EffectOutcome {
  switch (effect.kind) {
    case "flag-write":
      writeFlag(state, effect);
      return { kind: "done" };
    case "map-change":
      changeMap(state, options, effect);
      return { kind: "map-changed" };
    case "item":
      changeItem(state, effect);
      return { kind: "done" };
    case "entity":
      changeEntity(effect, layers, options.puppets);
      return { kind: "done" };
    case "choice":
      return choose(effect);
    case "battle":
      if (effect.group === undefined) {
        return unsupportedEffect("战斗缺少怪物组号");
      }
      return {
        kind: "battle",
        battle: {
          groupId: effect.group,
          boss: effect.boss,
          continuation: effect.continuation ?? null,
        },
      };
    case "sys-call":
      return applySysCall(state, effect, options);
    case "variable-write":
      writeVariable(state, effect, options);
      return { kind: "done" };
    case "timer":
      applyTimer(state, effect);
      return { kind: "done" };
    case "script-change":
      changeScript(state, effect, options);
      return { kind: "done" };
    case "state-change":
      applyStateChange(state, effect, options);
      return { kind: "done" };
    case "message":
      // The fake game does not need the real text: one page per Msg/MsgFunfare keeps the
      // dialog open and makes a talk station's "dialog appeared" evidence real. The executor
      // pauses after opening the page and continues at the next instruction when it is paged.
      return { kind: "message", key: effect.key };
    case "unknown":
      return unsupportedEffect(`未知指令 ${effect.mnemonic}`);
  }
}

function writeFlag(state: GameState, effect: Extract<ScriptEffect, { kind: "flag-write" }>): void {
  const operand = effect.flag;
  if (operand.kind !== "state" || operand.stateKind !== "flag") {
    unsupportedEffect(`写非旗标值 ${describeOperand(operand)}`);
  }
  state.setFlag(operand.name, operand.index, effect.value ? 1 : 0);
}

function changeMap(
  state: GameState,
  options: ApplyEventEffectsOptions,
  effect: Extract<ScriptEffect, { kind: "map-change" }>,
): void {
  const snapshot = state.snapshot();
  if (effect.mapId === undefined) {
    unsupportedEffect("换图缺少目标地图号");
  }
  const mapId = effect.mapId;
  const map = options.repository.map(mapId);
  if (map === null) {
    throw new Error(`假游戏换图失败：地图 ${mapId} 没有数据`);
  }
  if (effect.arrivalPoint === undefined) {
    throw new Error(`假游戏换图失败：落点未知（地图 ${mapId} 到达点未给出）`);
  }
  const landing = scriptLanding(options.repository, map, effect.arrivalPoint);
  if (landing === null) {
    throw new Error(`假游戏换图失败：落点未知（地图 ${mapId} 到达点 ${effect.arrivalPoint}）`);
  }
  state.changeMap(mapId, landing.cell, landing.layer);
  if (snapshot.vehicle?.riding === true) {
    const landVehicle =
      snapshot.vehicle.kind === "chocobo" || snapshot.vehicle.kind === "blackChocobo";
    if (!landVehicle || map.world !== undefined) {
      state.setVehicle({
        ...snapshot.vehicle,
        mapId,
        cell: landing.cell,
      });
    }
  }
}

function scriptLanding(
  repository: GameRepository,
  map: NonNullable<ReturnType<GameRepository["map"]>>,
  arrivalPoint: number,
): {
  readonly cell: readonly [number, number];
  readonly layer: number | null;
} | null {
  if (map.world !== undefined) {
    const cell = worldPoint(map.world, arrivalPoint);
    if (cell === null) return null;
    return { cell, layer: mapLayerAt(map, cell) };
  }
  const point = pointById(repository.gameData(), map.id, arrivalPoint);
  if (point.value === undefined) return null;
  return {
    cell: point.value.cell,
    layer: point.value.layer ?? mapLayerAt(map, point.value.cell),
  };
}

function changeItem(state: GameState, effect: Extract<ScriptEffect, { kind: "item" }>): void {
  if (effect.itemId === undefined) {
    unsupportedEffect(`道具效果缺少道具 id（${effect.operation}）`);
  }
  const count = effect.quantity ?? 1;
  if (count <= 0) {
    unsupportedEffect(`道具数量不是正整数（${count}）`);
  }
  switch (effect.operation) {
    case "get":
    case "treasure":
      state.addItem(effect.itemId, count);
      return;
    case "remove":
    case "use":
      // Script UseItem consumes the specified story/key item; field-menu healing is separate.
      state.removeItem(effect.itemId, count);
      return;
  }
}

function changeEntity(
  effect: Extract<ScriptEffect, { kind: "entity" }>,
  layers: EventLayers,
  puppets: PuppetRuntime | undefined,
): void {
  if (effect.target.kind === "unknown") {
    unsupportedEffect(`显示/隐藏未知实体（${effect.target.reason}）`);
  }
  if (effect.target.kind === "player") {
    // HidePlayer/ShowPlayer split the party into the -1..-5 actors or put it back on the
    // leader. The puppet runtime owns that state; it is not only cosmetic (sc_e_0187_2 etc.).
    puppets?.setPlayerVisible(effect.operation === "show");
    return;
  }
  if (effect.target.kind !== "layer") {
    // Puppet and mob visibility is cosmetic; no game rule depends on it here.
    return;
  }
  if (effect.operation === "hide") {
    layers.hide(effect.target.name);
    return;
  }
  if (effect.operation === "activate-layer" || effect.operation === "show") {
    layers.show(effect.target.name);
    return;
  }
  unsupportedEffect(`实体操作 ${effect.operation}`);
}

function choose(effect: Extract<ScriptEffect, { kind: "choice" }>): EffectOutcome {
  // Select(0) is the engine's ordinary yes/no prompt, using MSG_SYSTEM_099/100. Other positive
  // modes set the number of choices; the following Branch reads MessageSelection as usual.
  // 12-15 (task 110): every Select pauses for its own answer rather than reusing an earlier
  // selection from this execution, so multi-question scripts (sc_e_0210 etc.) stop at each one.
  const mode = effect.mode === undefined || effect.mode === 0 ? 2 : effect.mode;
  if (!Number.isInteger(mode) || mode <= 0) {
    unsupportedEffect(`选项数量不对（${String(mode)}）`);
  }
  return { kind: "choice", choice: { mode, defaultChoice: effect.defaultChoice ?? 0 } };
}

function applyStateChange(
  state: GameState,
  effect: Extract<ScriptEffect, { kind: "state-change" }>,
  options: ApplyEventEffectsOptions,
): void {
  switch (effect.operation) {
    case "AutoSave":
      // The real game writes an autosave file; no game state changes, and the fake game never
      // writes save files.
      return;
    case "ChangeGpsData":
      // 11-23: GPS/area display refresh after a cutscene map change (sc_e_0480_2). It does not
      // move the party or change flags/items; the fake game has no GPS display to update.
      state.note("ChangeGpsData 只刷新 GPS/区域显示，假游戏没有对应状态");
      return;
    case "ChangeMapRenderArea":
      // Render-texture scale/area only; it does not alter collision, position or story flags.
      state.note("ChangeMapRenderArea 只改变地图渲染区域，假游戏没有对应状态");
      return;
    case "AddAirShipRotateChangeTask":
    case "StartAirShipAutoManipulate":
    case "AddAirShipMoveTask":
      // These build and start a cutscene's visual flight tasks. Their real-valued distances and
      // angles are not world-grid moves; scripted vehicle availability is handled separately.
      state.note(`${effect.operation} 只控制剧情中的飞空艇演出`);
      return;
    case "SwitchVehicleActive":
      // 11-23: the instruction switches the vehicle object of the running cutscene, not the
      // party's owned vehicles. Walse King's inline world-map script sc_e_0038_2 uses it around
      // AddAirShip* tasks to show the airship; applying it to the one owned drake disabled the
      // drake and made every post-event route to Walse Tower fail.
      state.note("SwitchVehicleActive 只切换剧情里的交通工具显示，不改队伍拥有的交通工具");
      return;
    case "RemoveTelepoCache":
      // Teleport-point cache used by the map screen; no party/flag/item state (world-edge
      // scripts clear it after leaving a town).
      state.note("RemoveTelepoCache 只清传送点缓存，假游戏没有对应状态");
      return;
    case "LoseVehicle": {
      // 11-24 live map 189: LoseVehicle disables the owned vehicle off-map. Boko keeps its last
      // world-map cell; the visible waiting bird is a separate NPC moved by the puppet script.
      const vehicle = state.snapshot().vehicle;
      if (vehicle !== null) {
        state.setVehicle({ ...vehicle, mapId: -1, riding: false, enabled: false });
      }
      return;
    }
    case "SetVehicle":
      setVehicle(state, effect, options);
      return;
    case "OnTheVehicle":
      if (state.snapshot().vehicle === null) {
        unsupportedEffect("OnTheVehicle 时没有交通工具");
      }
      state.setRiding(true);
      return;
    case "RemoveGil":
      removeGil(state, effect);
      return;
    case "SetGilTag":
      // The tag only labels the amount the following message shows; RemoveGil moves the money.
      return;
    case "RecoveryHP":
      for (const member of state.snapshot().party) {
        state.updatePartyMember(member.name, { hp: member.maxHp });
      }
      return;
    case "RecoveryMP":
      for (const member of state.snapshot().party) {
        state.updatePartyMember(member.name, { mp: member.maxMp });
      }
      return;
    case "AddCondition":
    case "RemoveCondition":
      changeCondition(state, effect, options);
      return;
    case "ChangePartySlot":
    case "OrganizePartySlot":
      return unsupportedEffect(`${effect.operation} 的队伍槽位含义未确认`);
    case "SetPuppet":
      applyPuppetBind(effect, options);
      return;
    case "ExecPuppet":
      applyPuppetExec(effect, options);
      return;
    case "FinishPuppet":
      requirePuppets(options).finish();
      return;
    case "SetEventSkipMode":
      return unsupportedEffect("SetEventSkipMode 的事件跳过模式没有可回放的状态");
    default:
      return unsupportedEffect(`状态变更 state-change.${effect.operation}`);
  }
}

function applyPuppetBind(
  effect: Extract<ScriptEffect, { kind: "state-change" }>,
  options: ApplyEventEffectsOptions,
): void {
  const puppet = effect.puppet;
  if (puppet?.kind !== "bind") {
    unsupportedEffect("SetPuppet 缺少结构化的木偶绑定");
  }
  requirePuppets(options).bind(puppet.slot, puppet.entity, puppet.program);
}

function applyPuppetExec(
  effect: Extract<ScriptEffect, { kind: "state-change" }>,
  options: ApplyEventEffectsOptions,
): void {
  const puppet = effect.puppet;
  if (puppet?.kind !== "exec") {
    unsupportedEffect("ExecPuppet 缺少结构化的木偶执行参数");
  }
  requirePuppets(options).execute();
}

function requirePuppets(options: ApplyEventEffectsOptions): PuppetRuntime {
  if (options.puppets === undefined) {
    unsupportedEffect("木偶效果没有运行器（缺少 PuppetRuntime）");
  }
  return options.puppets;
}

function setVehicle(
  state: GameState,
  effect: Extract<ScriptEffect, { kind: "state-change" }>,
  options: ApplyEventEffectsOptions,
): void {
  const [transportationId, mapId, x, y] = effect.operands.iValues;
  if (transportationId === undefined || mapId === undefined || x === undefined || y === undefined) {
    unsupportedEffect("SetVehicle 缺少交通工具、地图或格子");
  }
  const kind = options.repository.vehicleKind(transportationId);
  if (kind === null) {
    unsupportedEffect(`SetVehicle 的交通工具 ${transportationId} 类型未知`);
  }
  if (options.repository.map(mapId) === null) {
    throw new Error(`假游戏 SetVehicle 失败：地图 ${mapId} 没有数据`);
  }
  state.setVehicle({
    kind,
    mapId,
    cell: [x, y],
    riding: false,
    enabled: true,
    transportationId,
  });
}

function removeGil(
  state: GameState,
  effect: Extract<ScriptEffect, { kind: "state-change" }>,
): void {
  const amount = effect.operands.iValues[0];
  if (amount === undefined || !Number.isInteger(amount) || amount < 0) {
    unsupportedEffect(`RemoveGil 的金额不对（${String(amount)}）`);
  }
  const money = state.snapshot().money;
  state.removeMoney(Math.min(amount, money));
}

/**
 * AddCondition/RemoveCondition carry a condition name plus an optional character name, or a
 * numeric condition id plus the target party index. condition.csv names the id through the
 * system message table; an id without a name stays `状态<id>` and is noted in the debug log.
 * RemoveCondition with id 0 clears every status, which is what the field recovery scripts use.
 */
function changeCondition(
  state: GameState,
  effect: Extract<ScriptEffect, { kind: "state-change" }>,
  options: ApplyEventEffectsOptions,
): void {
  const strings = effect.operands.sValues.filter((value) => value !== "");
  if (strings.length > 0) {
    changeNamedCondition(state, effect, strings);
    return;
  }
  const id = effect.operands.iValues[0];
  if (id === undefined || !Number.isInteger(id) || id < 0) {
    unsupportedEffect(`${effect.operation} 缺少状态编号`);
  }
  if (effect.operation === "RemoveCondition" && id === 0) {
    for (const member of state.snapshot().party) {
      state.updatePartyMember(member.name, { statuses: [] });
    }
    return;
  }
  const condition = options.repository.conditionName(id) ?? numericCondition(state, id);
  const targets = numericConditionTargets(state, effect.operands.iValues[1]);
  for (const member of targets) {
    const statuses =
      effect.operation === "AddCondition"
        ? member.statuses.includes(condition)
          ? member.statuses
          : [...member.statuses, condition]
        : member.statuses.filter((status) => status !== condition);
    state.updatePartyMember(member.name, { statuses });
  }
}

function changeNamedCondition(
  state: GameState,
  effect: Extract<ScriptEffect, { kind: "state-change" }>,
  strings: readonly string[],
): void {
  const condition = strings[strings.length - 1];
  if (condition === undefined) unsupportedEffect(`${effect.operation} 缺少状态名`);
  const character = strings.length >= 2 ? strings[0] : undefined;
  const targets = state
    .snapshot()
    .party.filter((member) => character === undefined || member.name === character);
  if (targets.length === 0) {
    unsupportedEffect(`${effect.operation} 找不到角色「${character ?? ""}」`);
  }
  for (const member of targets) {
    const statuses =
      effect.operation === "AddCondition"
        ? member.statuses.includes(condition)
          ? member.statuses
          : [...member.statuses, condition]
        : member.statuses.filter((status) => status !== condition);
    state.updatePartyMember(member.name, { statuses });
  }
}

/** Numeric conditions target one party slot; an omitted slot means the whole party. */
function numericConditionTargets(
  state: GameState,
  slot: number | undefined,
): readonly PartyMemberState[] {
  const party = state.snapshot().party;
  if (slot === undefined) return party;
  if (!Number.isInteger(slot) || slot < 0 || slot >= party.length) {
    unsupportedEffect(`状态目标队员 ${slot} 不在队伍里`);
  }
  const member = party[slot];
  return member === undefined ? [] : [member];
}

function numericCondition(state: GameState, id: number): string {
  const name = `状态${id}`;
  state.note(`假游戏的状态名表里没有编号 ${id}，按「${name}」记录`);
  return name;
}

const VEHICLE_NAMES: Readonly<Record<string, VehicleKind>> = {
  チョコボ: "chocobo",
  黒チョコボ: "blackChocobo",
  船: "ship",
  飛竜: "drake",
  飛空艇: "airship",
  潜水艇: "submarine",
};

function applySysCall(
  state: GameState,
  effect: Extract<ScriptEffect, { kind: "sys-call" }>,
  options: ApplyEventEffectsOptions,
): EffectOutcome {
  const meaning = effect.meaning;
  switch (meaning.kind) {
    case "party": {
      const character = options.repository.characterNamed(meaning.character);
      const present = state.snapshot().party.some((member) => member.characterId === character.id);
      if (meaning.operation === "join") {
        // 11-23: External.Corps.AddMemberToCorps checks CheckHaveCharacter first. Joining a
        // character who is already present is a no-op, not an exception that aborts the script.
        if (!present) state.addPartyMember(options.repository.initialPartyMember(character.id));
      } else if (present) {
        // 11-23: RemoveMemberFromCorps finds the member before removing; a script that removes
        // someone already outside the party (Tycoon's sleep branch 2/5) is a no-op, not a
        // failure that aborts the branch.
        state.removePartyMember(character.id);
      }
      return { kind: "done" };
    }
    case "vehicle":
      changeVehicle(state, meaning.operation, meaning.vehicle);
      return { kind: "done" };
    case "battle-result":
    case "presentation":
      // Battle is always won by the fake game; presentation calls only change sound/pictures.
      return { kind: "done" };
    case "bestiary": {
      const bookId = Number(meaning.entry);
      if (Number.isInteger(bookId) && bookId > 0) {
        state.registerBestiary(bookId);
        return { kind: "done" };
      }
      return unsupportedEffect(`图鉴条目不是编号（${meaning.entry}）`);
    }
    case "unknown":
      return unsupportedEffect(`SysCall（${meaning.reason}）`);
    case "job-unlock":
      state.unlockJob(meaning.job);
      return { kind: "done" };
    case "name-input":
      // The real game opens an editable name box and waits for the player. Story skills keep
      // the default text and press TextEnter + Enter; the fake game pauses here and resumes
      // the remaining effects only after that confirmation.
      return { kind: "name-input", name: meaning.character };
    case "tutorial":
      // Tutorial boxes teach controls but do not change party, inventory, position or flags.
      state.note(`教程「${meaning.topic}」不改写假游戏状态`);
      return { kind: "done" };
    case "shop":
      if (options.openShop === undefined) {
        return unsupportedEffect(`系统调用 ${effect.name} 找不到店员商店`);
      }
      options.openShop();
      return { kind: "shop" };
    case "leader-change":
    case "party-save":
    case "party-restore":
      return unsupportedEffect(`系统调用 ${effect.name}`);
  }
}

function writeVariable(
  state: GameState,
  effect: Extract<ScriptEffect, { kind: "variable-write" }>,
  options: ApplyEventEffectsOptions,
): void {
  const target = effect.variable;
  if (target.kind !== "state" || target.stateKind !== "variable") {
    unsupportedEffect(`写非变量值 ${describeOperand(target)}`);
  }
  if (effect.randomRange !== undefined) {
    const { minimum, maximum } = effect.randomRange;
    if (!Number.isInteger(minimum) || !Number.isInteger(maximum) || maximum < minimum) {
      unsupportedEffect(`随机数范围不对（${minimum}..${maximum}）`);
    }
    const value = options.randomInt?.(minimum, maximum) ?? minimum;
    if (!Number.isInteger(value) || value < minimum || value > maximum) {
      throw new Error(`假游戏的随机数 ${value} 不在 ${minimum}..${maximum} 内`);
    }
    state.setVariable(target.name, target.index, value);
    return;
  }
  const right = variableOperandValue(effect.value, state, options.selection);
  if (right === null) {
    unsupportedEffect(`变量右操作数 ${describeOperand(effect.value)} 读不到`);
  }
  const current = state.variableValue(target.name, target.index) ?? 0;
  const operator = effect.operator;
  let value: number;
  if (operator === "←" || operator === "=") value = right;
  else if (operator === "+" || operator === "＋") value = current + right;
  else if (operator === "-" || operator === "－") value = current - right;
  else if (operator === "*" || operator === "×") value = current * right;
  else if (operator === "/" || operator === "÷") {
    if (right === 0) unsupportedEffect("变量除法除以 0");
    value = Math.trunc(current / right);
  } else {
    unsupportedEffect(`变量运算 ${operator}`);
  }
  state.setVariable(target.name, target.index, value);
}

function variableOperandValue(
  operand: ValueOperand,
  state: GameState,
  selection: number | readonly number[] | undefined,
): number | null {
  if (operand.kind === "immediate") return operand.value;
  if (operand.kind !== "state") return null;
  if (operand.stateKind === "variable") {
    return state.variableValue(operand.name, operand.index) ?? 0;
  }
  if (operand.stateKind === "flag") return state.flagValue(operand.name, operand.index) ?? 0;
  if (operand.stateKind === "selection") return selectionAt(selection, operand.index);
  return null;
}

function applyTimer(state: GameState, effect: Extract<ScriptEffect, { kind: "timer" }>): void {
  if (effect.operation === "finish") {
    state.finishTimer(effect.script);
    return;
  }
  if (effect.operation === "reset") {
    state.resetTimer(effect.script);
    return;
  }
  if (effect.script === undefined || effect.script === "") {
    unsupportedEffect("开始计时器但没有脚本名");
  }
  const seconds = effect.seconds ?? 0;
  if (!Number.isFinite(seconds) || seconds < 0) {
    unsupportedEffect(`计时器秒数不对（${String(seconds)}）`);
  }
  state.startTimer(effect.script, Math.round(seconds * 1000), (effect.repeating ?? 0) !== 0);
}

function changeScript(
  state: GameState,
  effect: Extract<ScriptEffect, { kind: "script-change" }>,
  options: ApplyEventEffectsOptions,
): void {
  if (effect.script === undefined || effect.script === "") {
    unsupportedEffect("换脚本但没有目标脚本名");
  }
  if (!effect.onTrigger) {
    // The flag graph already inlined the effects of a ChangeScript target into this event.
    return;
  }
  if (options.eventId === undefined) {
    unsupportedEffect(`ChangeScriptAtOnTrigger ${effect.script} 不知道改的是哪个事件对象`);
  }
  state.setScriptOverride(options.eventId, effect.script);
}

function changeVehicle(
  state: GameState,
  operation: "mount" | "dismount",
  vehicle: string | undefined,
): void {
  if (operation === "dismount") {
    if (state.snapshot().vehicle === null) {
      throw new Error("假游戏不能在没骑交通工具时下车");
    }
    state.setRiding(false);
    return;
  }
  const kind = vehicle === undefined ? undefined : VEHICLE_NAMES[vehicle];
  if (kind === undefined) {
    unsupportedEffect(`上下未知交通工具「${vehicle ?? ""}」`);
  }
  const snapshot = state.snapshot();
  const current = snapshot.vehicle?.kind === kind ? snapshot.vehicle : null;
  state.setVehicle({
    kind,
    mapId: snapshot.position.mapId,
    cell: snapshot.position.cell,
    riding: true,
    enabled: true,
    transportationId: current?.transportationId ?? null,
  });
}

function result(
  status: ApplyEventEffectsResult["status"],
  nextIndex: number,
  choice: PendingChoice | null,
  battle: PendingBattle | null,
  name: string | null,
  mapChanged: boolean,
  layers: EventLayers,
): ApplyEventEffectsResult {
  return {
    status,
    nextIndex,
    choice,
    battle,
    name,
    mapChanged,
    visibleLayers: layers.visible(),
  };
}

function evaluateCondition(
  condition: Extract<PathCondition, { kind: "atom" }>["condition"],
  flags: FlagState,
  selection: number | readonly number[] | undefined,
  variables: VariableState,
  facing?: Facing | null,
  leader?: number | null,
): Truth {
  if (condition.kind === "player-direction") {
    if (facing === undefined || facing === null) return "unknown";
    return truth(DIRECTION_SLOT[facing] === condition.targetSlot);
  }
  if (condition.kind === "leader") {
    if (leader === undefined || leader === null) return "unknown";
    return truth(leader === condition.leaderId);
  }
  if (condition.kind !== "comparison") return "unknown";
  const left = operandValue(condition.left, flags, selection, variables);
  const right = operandValue(condition.right, flags, selection, variables);
  if (left === null || right === null) return "unknown";
  switch (condition.operator) {
    case "＝":
    case "=":
      return truth(left === right);
    case "≠":
    case "!=":
      return truth(left !== right);
    case "＜":
    case "<":
      return truth(left < right);
    case "＞":
    case ">":
      return truth(left > right);
    case "≤":
    case "<=":
      return truth(left <= right);
    case "≥":
    case ">=":
      return truth(left >= right);
    default:
      return "unknown";
  }
}

function operandValue(
  operand: ValueOperand,
  flags: FlagState,
  selection: number | readonly number[] | undefined,
  variables: VariableState,
): number | null {
  if (operand.kind === "immediate") return operand.value;
  if (operand.kind !== "state") return null;
  if (operand.stateKind === "flag") return flags[flagKey(operand.name, operand.index)] ?? 0;
  if (operand.stateKind === "variable") {
    return variables[flagKey(operand.name, operand.index)] ?? 0;
  }
  if (operand.stateKind === "selection") return selectionAt(selection, operand.index);
  return null;
}

function selectionAt(
  selection: number | readonly number[] | undefined,
  index: number,
): number | null {
  if (selection === undefined) return null;
  if (typeof selection === "number") return index === 0 ? selection : null;
  return selection[index] ?? null;
}

function evaluateAll(
  values: readonly PathCondition[],
  flags: FlagState,
  selection: number | readonly number[] | undefined,
  variables: VariableState,
  facing?: Facing | null,
  leader?: number | null,
): Truth {
  let unknown = false;
  for (const value of values) {
    const current = evaluateEventPath(value, flags, selection, variables, facing, leader);
    if (current === "false") return "false";
    if (current === "unknown") unknown = true;
  }
  return unknown ? "unknown" : "true";
}

function evaluateAny(
  values: readonly PathCondition[],
  flags: FlagState,
  selection: number | readonly number[] | undefined,
  variables: VariableState,
  facing?: Facing | null,
  leader?: number | null,
): Truth {
  let unknown = false;
  for (const value of values) {
    const current = evaluateEventPath(value, flags, selection, variables, facing, leader);
    if (current === "true") return "true";
    if (current === "unknown") unknown = true;
  }
  return unknown ? "unknown" : "false";
}

function invert(value: Truth): Truth {
  return value === "true" ? "false" : value === "false" ? "true" : "unknown";
}

function truth(value: boolean): Truth {
  return value ? "true" : "false";
}

function describeOperand(operand: ValueOperand): string {
  if (operand.kind === "immediate") return String(operand.value);
  if (operand.kind === "state") return `${operand.name}[${operand.index}]`;
  return operand.name;
}

class UnsupportedEffect extends Error {
  readonly detail: string;

  constructor(detail: string) {
    super(detail);
    this.detail = detail;
  }
}

function unsupported(entry: EventEffect, detail: string): never {
  throw new Error(
    `假游戏不支持效果 ${detail}（脚本 ${entry.scriptName} 第 ${entry.instructionIndex} 条）`,
  );
}

function unsupportedEffect(detail: string): never {
  throw new UnsupportedEffect(detail);
}
