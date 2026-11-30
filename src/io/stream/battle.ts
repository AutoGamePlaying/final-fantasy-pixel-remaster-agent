/**
 * Battle pushes (GameState.BattleAct.cs, GameState.MonsterAi.cs, Hooks.cs): `battle.act` when
 * one action starts, one `battle.hit` per target after its effect is calculated, and `battle.ai`
 * when the game first loads a monster's AI script. Unit, command, ability and item names leave
 * this layer cleaned of icon markers so the battle record never has to clean them again.
 */

import {
  booleanOrFalse,
  booleanOrNull,
  listOrEmpty,
  nameOrNull,
  numberOrNull,
  recordOrNull,
  stringOrNull,
} from "../replies/common.ts";
import { eventOf, headerOf, type StreamHeader } from "./common.ts";

/** An enemy or party unit as the battle events show it. */
export interface BattleUnitRef {
  /** `enemy` or `player`. */
  readonly side: string | null;
  /** Display name, icon markers removed. */
  readonly name: string | null;
  /** Monster id for an enemy, character id for a player. */
  readonly id: number | null;
  /** Bestiary number; enemies only, null for players and old bridges. */
  readonly book: number | null;
  readonly hp: number | null;
  readonly maxHp: number | null;
}

export interface BattleCommandRef {
  readonly id: number | null;
  /** Command name, icon markers removed. */
  readonly name: string | null;
}

export interface BattleAbilityRef {
  readonly id: number | null;
  /** Ability name, icon markers removed; null when the text table has none. */
  readonly name: string | null;
  /** Raw text key when the name could not be resolved. */
  readonly nameKey: string | null;
}

export interface BattleItemRef {
  readonly id: number | null;
  /** Item name, icon markers removed. */
  readonly name: string | null;
}

export interface BattleConditionRef {
  /** Status name, icon markers removed. */
  readonly name: string | null;
  /** `add` or `remove`. */
  readonly change: string | null;
}

export interface BattleActEvent extends StreamHeader {
  readonly type: "battle.act";
  readonly actor: BattleUnitRef | null;
  readonly command: BattleCommandRef | null;
  /** Null when the action has no ability list (an item or a plain attack). */
  readonly abilities: BattleAbilityRef[] | null;
  readonly items: BattleItemRef[] | null;
  /** Intended targets; null when the action has none. */
  readonly targets: BattleUnitRef[] | null;
  /** `BattleActData.ActType` (`Normal`, `Interrupt`, `Event` ...). */
  readonly act: string | null;
  /** `BattleActData.UseType` (`Ability`, `Item`, `Non`). */
  readonly use: string | null;
  /** `BattleActData.TargetType`. */
  readonly targetType: string | null;
  /** Whether the game chose this action for the player; null on FF1-FF4. */
  readonly auto: boolean | null;
  /** Whether this action is a counter; null on FF1-FF4. */
  readonly counter: boolean | null;
  /** FF5 counter index; null on the other games. */
  readonly counterCount: number | null;
}

/** The short action summary repeated on every `battle.hit`. */
export interface BattleActBrief {
  readonly actor: BattleUnitRef | null;
  readonly command: BattleCommandRef | null;
  readonly abilities: BattleAbilityRef[] | null;
  /** Null on FF1-FF4. */
  readonly counter: boolean | null;
}

export interface BattleHitEvent extends StreamHeader {
  readonly type: "battle.hit";
  readonly act: BattleActBrief | null;
  readonly target: BattleUnitRef | null;
  /** Positive; damage or healing is told by `hit` / `heal`. */
  readonly value: number | null;
  /** `BattleActData` hit type (`Hit`, `Critical`, `Miss`, `Recovery` ...). */
  readonly hit: string | null;
  readonly hitCount: number | null;
  readonly miss: boolean;
  readonly heal: boolean;
  /** Statuses added or removed by this hit; empty when there are none. */
  readonly conditions: BattleConditionRef[];
}

export interface BattleAiEvent extends StreamHeader {
  readonly type: "battle.ai";
  /** Monster id; 0 or null when the bridge could not resolve it. */
  readonly monster: number | null;
  readonly scriptId: number | null;
  readonly scriptName: string | null;
  /** Script length in characters. */
  readonly length: number | null;
}

const ACT = "解析 battle.act 事件";
const HIT = "解析 battle.hit 事件";
const AI = "解析 battle.ai 事件";

export function parseBattleActEvent(value: unknown): BattleActEvent {
  const body = eventOf(value, ACT);
  return {
    ...headerOf(body, ACT),
    type: "battle.act",
    actor: unitOrNull(body.actor, "battle.act.actor", ACT),
    command: commandOrNull(body.command, "battle.act.command", ACT),
    abilities: abilitiesOrNull(body.abilities, "battle.act.abilities", ACT),
    items: itemsOrNull(body.items, "battle.act.items", ACT),
    targets: unitsOrNull(body.targets, "battle.act.targets", ACT),
    act: stringOrNull(body.act, "battle.act.act", ACT),
    use: stringOrNull(body.use, "battle.act.use", ACT),
    targetType: stringOrNull(body.targetType, "battle.act.targetType", ACT),
    auto: booleanOrNull(body.auto, "battle.act.auto", ACT),
    counter: booleanOrNull(body.counter, "battle.act.counter", ACT),
    counterCount: numberOrNull(body.counterCount, "battle.act.counterCount", ACT),
  };
}

export function parseBattleHitEvent(value: unknown): BattleHitEvent {
  const body = eventOf(value, HIT);
  return {
    ...headerOf(body, HIT),
    type: "battle.hit",
    act: actBriefOrNull(body.act, "battle.hit.act", HIT),
    target: unitOrNull(body.target, "battle.hit.target", HIT),
    value: numberOrNull(body.value, "battle.hit.value", HIT),
    hit: stringOrNull(body.hit, "battle.hit.hit", HIT),
    hitCount: numberOrNull(body.hitCount, "battle.hit.hitCount", HIT),
    miss: booleanOrFalse(body.miss, "battle.hit.miss", HIT),
    heal: booleanOrFalse(body.heal, "battle.hit.heal", HIT),
    conditions: conditionsOrEmpty(body.conditions, "battle.hit.conditions", HIT),
  };
}

export function parseBattleAiEvent(value: unknown): BattleAiEvent {
  const body = eventOf(value, AI);
  return {
    ...headerOf(body, AI),
    type: "battle.ai",
    monster: numberOrNull(body.monster, "battle.ai.monster", AI),
    scriptId: numberOrNull(body.scriptId, "battle.ai.scriptId", AI),
    scriptName: nameOrNull(body.scriptName, "battle.ai.scriptName", AI),
    length: numberOrNull(body.length, "battle.ai.length", AI),
  };
}

function unitOrNull(value: unknown, path: string, action: string): BattleUnitRef | null {
  const body = recordOrNull(value, path, action);
  if (body === null) return null;
  return {
    side: stringOrNull(body.side, `${path}.side`, action),
    name: nameOrNull(body.name, `${path}.name`, action),
    id: numberOrNull(body.id, `${path}.id`, action),
    book: numberOrNull(body.book, `${path}.book`, action),
    hp: numberOrNull(body.hp, `${path}.hp`, action),
    maxHp: numberOrNull(body.maxHp, `${path}.maxHp`, action),
  };
}

function unitsOrNull(value: unknown, path: string, action: string): BattleUnitRef[] | null {
  if (value === undefined || value === null) return null;
  return listOrEmpty(value, path, action).map((item, index) => {
    const unit = unitOrNull(item, `${path}[${index}]`, action);
    if (unit === null) throw new Error(`${action}失败:${path}[${index}] 不是对象`);
    return unit;
  });
}

function commandOrNull(value: unknown, path: string, action: string): BattleCommandRef | null {
  const body = recordOrNull(value, path, action);
  if (body === null) return null;
  return {
    id: numberOrNull(body.id, `${path}.id`, action),
    name: nameOrNull(body.name, `${path}.name`, action),
  };
}

function abilitiesOrNull(value: unknown, path: string, action: string): BattleAbilityRef[] | null {
  if (value === undefined || value === null) return null;
  return listOrEmpty(value, path, action).map((item, index) => {
    const body = recordOrNull(item, `${path}[${index}]`, action);
    if (body === null) throw new Error(`${action}失败:${path}[${index}] 不是对象`);
    return {
      id: numberOrNull(body.id, `${path}[${index}].id`, action),
      name: nameOrNull(body.name, `${path}[${index}].name`, action),
      nameKey: stringOrNull(body.nameKey, `${path}[${index}].nameKey`, action),
    };
  });
}

function itemsOrNull(value: unknown, path: string, action: string): BattleItemRef[] | null {
  if (value === undefined || value === null) return null;
  return listOrEmpty(value, path, action).map((item, index) => {
    const body = recordOrNull(item, `${path}[${index}]`, action);
    if (body === null) throw new Error(`${action}失败:${path}[${index}] 不是对象`);
    return {
      id: numberOrNull(body.id, `${path}[${index}].id`, action),
      name: nameOrNull(body.name, `${path}[${index}].name`, action),
    };
  });
}

function actBriefOrNull(value: unknown, path: string, action: string): BattleActBrief | null {
  const body = recordOrNull(value, path, action);
  if (body === null) return null;
  return {
    actor: unitOrNull(body.actor, `${path}.actor`, action),
    command: commandOrNull(body.command, `${path}.command`, action),
    abilities: abilitiesOrNull(body.abilities, `${path}.abilities`, action),
    counter: booleanOrNull(body.counter, `${path}.counter`, action),
  };
}

function conditionsOrEmpty(value: unknown, path: string, action: string): BattleConditionRef[] {
  return listOrEmpty(value, path, action).map((item, index) => {
    const body = recordOrNull(item, `${path}[${index}]`, action);
    if (body === null) throw new Error(`${action}失败:${path}[${index}] 不是对象`);
    return {
      name: nameOrNull(body.name, `${path}[${index}].name`, action),
      change: stringOrNull(body.change, `${path}[${index}].change`, action),
    };
  });
}
