/**
 * Choosing one character's action in battle and pressing it in (task 14; control plan §4.6).
 * The first strategy step that holds and can be done is done; a step that cannot be done (no
 * such command, spell not learned, MP short, item missing) is backed out of and the next one
 * tried. The old loop's target and command traps are kept: `防御` (Defend) and `换列` (Row) hide
 * behind Right and Left, a list must actually open, and Enter is never pressed on the command list
 * itself.
 * Corresponds to docs/migration-plan.md §3 and §6 M5; migrated from the old repository's
 * engine/skills/battle.ts.
 */

import type { GameIO } from "../../../io/index.ts";
import type { BattleMenu } from "../../../io/index.ts";
import { isRecord, pyRound } from "../../../shared/index.ts";
import type { MenuContext } from "../../menu/context.ts";
import { menuContext } from "../../menu/context.ts";
import { moveCursor, pick, steer } from "../../menu/cursor.ts";
import { show } from "../../menu/format.ts";
import type { BattleSkipped } from "../record/index.ts";
import {
  abilityCandidates,
  BEST,
  cureAilmentOf,
  defaultCatalog,
  elementOf,
  enemyIndex,
  explain,
  fallbackSteps,
  FALLEN,
  normalize,
  SELF,
  strategyFor,
  StrategyError as StrategyFailure,
  StrategyRuntime,
  type Action,
  type BattleSnapshot,
  type EnemyResistances,
  type Strategy,
  type StrategyChoice,
  type StrategyStep,
} from "../rules/index.ts";
import * as gambit from "../rules/index.ts";
import { FLEE_CLOSE_MENU, FLEE_TIMEOUT_MS, fleeWith } from "./flee.ts";
import { backToCommands, pressKey, pressUntil, waitFor } from "./poll.ts";
import { aliveEnemyRows, aim, castsFrom, preferWeak, resistanceOf } from "./target.ts";
import { commandReady, listOpen, readMenu, situationOfRows, targetOpen } from "./state.ts";
import type { ActContext, ActDecision, ElementalCast } from "./types.ts";

export const HIDDEN: ReadonlyMap<string, readonly [string, string]> = new Map([
  ["防御", ["Right", "Defence"]],
  ["换列", ["Left", "Change"]],
]);
export const UNDO: ReadonlyMap<string, string> = new Map([
  ["Right", "Left"],
  ["Left", "Right"],
]);

/** This rule cannot be done now (the reason is the message); try the next one. */
export class CannotDo extends Error {
  constructor(message: string) {
    super(message);
    this.name = "CannotDo";
  }
}

/** One elemental spell about to land on an enemy, remembered until the next menu reading. */
export type CastListener = (casts: readonly ElementalCast[]) => void;

/**
 * Do the first rule that can be done; returns what was done, with why earlier rules were
 * passed over. A 2.0 strategy and the old per-actor rule list both go through the same
 * executor (task 41); the old list is converted with fromLegacy.
 */
export async function act(
  io: GameIO,
  menu: BattleMenu,
  table: unknown,
  context: ActContext,
  onCast: CastListener = () => undefined,
  onAction: (action: Action) => void = () => undefined,
  onDecision: (decision: ActDecision) => void = () => undefined,
): Promise<string> {
  const menuContextForAct = menuContext(io);
  const runtime = context.runtime ?? new StrategyRuntime();
  const character = context.snapshot.actor ?? "";
  let read: Strategy | string[];
  try {
    read = Array.isArray(table)
      ? strategyFor({ [character]: table }, character)
      : strategyFor(table, character);
  } catch (error) {
    // Task 53: a table that cannot even be read must not break the battle.
    if (!(error instanceof StrategyFailure)) throw error;
    read = [error.message];
  }
  if (Array.isArray(read)) runtime.noteTableProblem(read);
  const strategy = Array.isArray(read) ? EMPTY_STRATEGY : read;
  const snapshot = context.snapshot;
  const situation = situationOfRows(context.rows, snapshot, context.elements ?? null);
  runtime.observe(snapshot, io.now());
  let choice: StrategyChoice;
  try {
    choice = runtime.choices(strategy, snapshot, context.instinct);
  } catch (error) {
    // Task 53: never let a broken expression escape the executor; fall back to an attack.
    if (!(error instanceof StrategyFailure)) throw error;
    runtime.noteProblem("策略执行", error.message);
    choice = {
      steps: fallbackSteps(strategy, snapshot, context.instinct),
      skipped: [],
    };
  }
  const { steps, skipped } = choice;
  const passed: string[] = [];
  const legacy = legacyRules(table, character);
  const tried: BattleSkipped[] = skipped.map((skip) => ({
    rule: skip.rule,
    condition: skip.text,
    why: skip.why,
    basis: skip.basis,
    text: skip.text,
  }));
  let reading = menu;
  for (const step of steps) {
    if (reading.actor !== character) {
      // Never press on: these would be someone else's commands (10-20).
      return "回合已经轮到别人" + note(passed);
    }
    if (step.action.command === "逃跑") {
      const escaped = await fleeWith(menuContextForAct, FLEE_TIMEOUT_MS, {
        closeMenu: FLEE_CLOSE_MENU,
      });
      if (escaped.fled) {
        runtime.done(step, snapshot, io.now());
        const action: Action = {
          command: "逃跑",
          ability: "",
          target: SELF,
          whom: null,
          enemy: null,
          rule: step.ruleIndex,
        };
        onAction(action);
        onDecision({
          action,
          condition: conditionFor(step, legacy, situation),
          basis: step.basis,
          text: step.text,
          skipped: [...tried],
          done: true,
          fled: true,
          fledSeconds: escaped.seconds,
        });
        return `逃跑成功(用了 ${secondsText(escaped.seconds)} 秒)` + note(passed);
      }
      const why = `逃跑失败:${escaped.reason}`;
      passed.push(why);
      if (step.ruleIndex > 0) {
        tried.push({
          rule: step.ruleIndex,
          condition: conditionFor(step, legacy, situation) || step.text,
          why,
          basis: step.basis,
          text: step.text,
        });
      }
      await backToCommands(menuContextForAct);
      continue;
    }
    if (step.effect === "revive" && !(step.target?.kind === "unit" && step.target.unit.hp <= 0)) {
      tried.push({
        rule: step.ruleIndex,
        condition: step.text,
        why: "没有倒下的人",
        basis: step.basis,
        text: step.text,
      });
      continue;
    }
    const action = stepAction(step, snapshot);
    try {
      const done = await attempt(menuContextForAct, reading, action, context, onCast);
      runtime.done(step, snapshot, io.now());
      onAction(action);
      onDecision({
        action,
        condition: conditionFor(step, legacy, situation),
        basis: step.basis,
        text: step.text,
        skipped: [...tried],
        done: true,
      });
      const suffix = step.ruleIndex > 0 && step.source !== "fallback" ? "" : "(兜底)";
      return done + suffix + note(passed);
    } catch (error) {
      if (!(error instanceof CannotDo)) throw error;
      const label = `${step.action.command}:${step.action.ability}`.replace(/:$/u, "");
      const why = missingItemWhy(step, error.message) ?? `${label} ${error.message}`;
      passed.push(why);
      if (step.ruleIndex > 0) {
        tried.push({
          rule: step.ruleIndex,
          condition:
            conditionFor(step, legacy, situation) === ""
              ? step.text
              : conditionFor(step, legacy, situation),
          why,
          basis: step.basis,
          text: step.text,
        });
      }
      runtime.noteSkip(step, error.message, snapshot);
      await backToCommands(menuContextForAct);
    }
    reading = await waitFor(menuContextForAct, commandReady);
  }
  onDecision({
    action: {
      command: "攻击",
      ability: "",
      target: gambit.ENEMY,
      whom: null,
      enemy: null,
      rule: 0,
    },
    condition: "",
    basis: "兜底",
    text: "兜底:攻击",
    skipped: [...tried],
    done: false,
  });
  return "什么也没做成" + note(passed);
}

/** A table that cannot be read still gets the fallback; nobody loses a turn to the parser. */
const EMPTY_STRATEGY: Strategy = {
  version: 2,
  roles: {},
  reactions: [],
  phases: [],
  rules: [],
};

/** The old per-actor rule list behind a table, for the record's value-filled condition. */
function legacyRules(table: unknown, actor: string): readonly Record<string, unknown>[] | null {
  if (Array.isArray(table)) return table.filter(isRecord);
  if (!isRecord(table) || table.version === 2) return null;
  return (normalize(table)[actor] ?? []).filter(isRecord);
}

/** A legacy rule's condition with this turn's values, as the record always showed it. */
function conditionFor(
  step: StrategyStep,
  legacy: readonly Record<string, unknown>[] | null,
  situation: gambit.Situation,
): string {
  if (legacy !== null && step.ruleIndex > 0) {
    const rule = legacy[step.ruleIndex - 1];
    const condition = isRecord(rule) ? rule.if : undefined;
    if (typeof condition === "string" && condition.trim() !== "") {
      try {
        return explain(condition, situation);
      } catch {
        return step.condition;
      }
    }
  }
  return step.condition;
}

/** The old action shape attempt() presses keys for, from a 2.0 step. */
function stepAction(step: StrategyStep, snapshot: BattleSnapshot): Action {
  const command = step.action.command;
  const catalog = snapshot.catalog ?? defaultCatalog();
  const itemId =
    isRecord(step.rule) && typeof step.rule.itemId === "number" ? step.rule.itemId : undefined;
  const magicId =
    isRecord(step.rule) && typeof step.rule.magicId === "number" ? step.rule.magicId : undefined;
  let ability = step.action.ability;
  if (itemId !== undefined) {
    const held = Object.keys(snapshot.items ?? {}).find(
      (name) => catalog.itemByName(name)?.id === itemId,
    );
    if (held !== undefined) ability = held;
  }
  if (magicId !== undefined) {
    const spell = catalog.magic(magicId);
    if (spell !== null) ability = spell.names.zhc ?? spell.names.en ?? spell.names.ja ?? ability;
  }
  let target = gambit.ENEMY;
  let whom: string | null = null;
  let enemy: number | null = null;
  if (step.target?.kind === "unit") {
    if (step.target.side === "ally") {
      target = SELF;
      whom = step.target.unit.name;
    } else {
      enemy = enemyIndex(snapshot, step.target.unit);
    }
  } else if (step.target?.kind === "all" && step.target.side === "enemy") {
    target = gambit.ENEMY;
  }
  if (step.effect === "revive") {
    target = FALLEN;
    if (whom === null && step.target?.kind === "unit" && step.target.side === "ally") {
      whom = step.target.unit.name;
    }
  } else if (step.effect === "cure") {
    target = gambit.AILING;
  } else if (step.effect === "heal") {
    target = gambit.WEAKEST;
  }
  return {
    command,
    ability,
    target,
    whom,
    enemy,
    rule: step.ruleIndex,
    ...(itemId === undefined ? {} : { itemId }),
    ...(magicId === undefined ? {} : { magicId }),
  };
}

/** Format `想用「眼药」治黑暗,包里没有` for an out-of-stock item; null for other failures. */
function missingItemWhy(step: StrategyStep, message: string): string | null {
  if (step.action.command !== "道具" || !message.startsWith("没有")) return null;
  const ability = step.action.ability;
  const ailment = step.effect === "cure" ? (cureAilmentOf(ability) ?? "") : "";
  return ailment === "" ? `想用「${ability}」,包里没有` : `想用「${ability}」治${ailment},包里没有`;
}

function note(passed: readonly string[]): string {
  return passed.length > 0 ? `(跳过:${passed.join(";")})` : "";
}

function secondsText(seconds: number): string {
  return String(pyRound(seconds, 1));
}

/**
 * Choose the command, the ability and the target; raises CannotDo when this action cannot
 * be done now (the caller then backs out to the command list).
 */
async function attempt(
  context: MenuContext,
  initial: BattleMenu,
  action: Action,
  actContext: ActContext,
  onCast: CastListener = () => undefined,
): Promise<string> {
  const snapshot = actContext.snapshot;
  let menu = initial;
  let names = menu.commands.map((command) => command.name ?? "");
  let index = pick(names, action.command);
  const hidden = HIDDEN.get(action.command);
  if (index === null && hidden !== undefined) {
    // Defend and row change sit behind Right / Left on the command list (10-20). With
    // several characters waiting the same key may move to another one instead (Galuf,
    // 10-20), so press once, and undo it when the command set did not change.
    const [key, state] = hidden;
    await pressKey(context, key, 120);
    menu = await waitFor(context, (reading) => reading.commandState === state, 0.8);
    if (menu.commandState !== state) {
      const undo = UNDO.get(key);
      if (undo !== undefined) await pressKey(context, undo, 120);
      await waitFor(context, commandReady, 0.8);
      throw new CannotDo(`按 ${key} 没有切出「${action.command}」`);
    }
    names = menu.commands.map((command) => command.name ?? "");
    index = pick(names, action.command);
  }
  if (index === null) {
    throw new CannotDo(`没有这个指令(有:${names.filter(Boolean).join("、")})`);
  }
  if (menu.commands[index]?.enabled === false) {
    throw new CannotDo("现在不能用");
  }
  await moveCursor(context, menu.cursor ?? 0, index);
  // A command opens a magic list or a target cursor (Defend does neither and ends the turn).
  // 10-20/task 41: `!ready` during the menu's transition used to end this wait early, so the
  // Enter that should have opened the item list was never pressed and the turn was lost.
  // A command that opens a list must see the list, not merely a menu that is not ready yet.
  const wantsList = action.command === "道具" || action.ability !== "";
  await pressUntil(
    context,
    "Enter",
    wantsList
      ? (reading) => listOpen(reading) || targetOpen(reading)
      : (reading) => listOpen(reading) || targetOpen(reading) || !commandReady(reading),
    wantsList ? 1 : 3,
  );
  let used = names[index] ?? action.command;
  let castSpell = "";
  const target: EnemyResistances | null = resistanceOf(
    actContext.elements ?? null,
    actContext.rows.enemies,
    action.enemy,
  );
  if (action.ability !== "" && action.command === "道具") {
    used = `${used}:${await chooseItem(context, action.ability)}`;
  } else if (action.ability !== "") {
    castSpell = await chooseAbility(
      context,
      action.ability,
      actorMp(snapshot),
      target,
      action.command,
      action.magicId,
    );
    used = `${used}:${castSpell}`;
  }
  // With the target cursor open the game has picked the enemy the spell will hit; remember
  // its HP so the next menu reading can tell an absorb (HP rose) from a normal hit.
  const aimed = await aim(context, action, snapshot);
  // A revive aimed at the wrong party member is worse than not acting at all (task 41).
  if (!aimed) throw new CannotDo(`没对准${action.whom ?? ""}`);
  const casts =
    castSpell !== "" ? castsFrom(await readMenu(context), actContext.rows.enemies, castSpell) : [];
  // `防御` (Defend) and `换列` (Row) have no target cursor and already ended the turn; pressing Enter
  // here would choose the next actor's highlighted command (10-20's class of bug, task 34's tests).
  if (hidden === undefined) await pressUntil(context, "Enter", (reading) => !targetOpen(reading));
  if (casts.length > 0) onCast(casts);
  const enemyName =
    action.enemy === null
      ? ""
      : (aliveEnemyRows(actContext.rows.enemies)[action.enemy]?.name?.trim() ?? "");
  return (
    used +
    (action.whom !== null && action.whom !== ""
      ? `→${action.whom}`
      : enemyName !== ""
        ? `→${enemyName}`
        : "")
  );
}

function actorMp(snapshot: BattleSnapshot): number | undefined {
  const actor = snapshot.actor ?? "";
  return snapshot.allies.find((unit) => unit.name === actor)?.mp;
}

/**
 * Highlight `wanted` in the open magic list and press Enter; returns its name. The list is
 * a grid of every slot of the magic type, three to a row, unlearned ones blank (10-20);
 * `abilities` holds the slots in order and `abilityCursor` indexes them. The learned ones,
 * with their names, are `shown`.
 */
export async function chooseAbility(
  context: MenuContext,
  wanted: string,
  mp: number | undefined,
  target: EnemyResistances | null = null,
  command = "",
  magicId?: number,
): Promise<string> {
  const menu = await waitFor(context, (reading) => listOpen(reading), 1.5);
  if (!listOpen(menu)) {
    throw new CannotDo("魔法列表没有打开");
  }
  // A blank slot keeps the text it last drew (Lenna's list read `冰结` (Blizzard), 10-20): only
  // names whose spell is one of this list's slots count.
  const slots = menu.abilities.map((ability) => ability.id);
  const shown = menu.shown.filter((entry) => slots.includes(entry.id));
  const names = shown.map((entry) => entry.name?.trim() ?? "");
  // `治疗+` / `最强` (gambit.abilityCandidates): the best one known and affordable. With a target,
  // elements it absorbs or is immune to are gone and its weaknesses come first.
  // Task 104: on the summon command the opened list is itself the summon list, so `最强` takes
  // its top entry (the game lists spells weakest first) whatever the Chinese names are.
  const byId = magicId === undefined ? null : (shown.find((entry) => entry.id === magicId) ?? null);
  const bestSummon = command === "召唤" && wanted === BEST;
  const allKnown =
    byId !== null
      ? [byId.name?.trim() ?? wanted]
      : bestSummon
        ? [...new Set(names)].reverse()
        : abilityCandidates(wanted, null, command).filter((candidate) => names.includes(candidate));
  const known =
    byId !== null
      ? [byId.name?.trim() ?? wanted]
      : bestSummon
        ? preferWeak([...new Set(names)].reverse(), target)
        : abilityCandidates(wanted, target, command).filter((candidate) =>
            names.includes(candidate),
          );
  if (known.length === 0) {
    if (allKnown.length > 0 && target !== null) {
      throw new CannotDo(`目标${resistReason(allKnown, target)},不放这个属性`);
    }
    throw new CannotDo(`没学会(会的:${names.join("、") || "无"})`);
  }
  const affordable = known.filter((candidate) => {
    if (mp === undefined) return true;
    const cost = shown[names.indexOf(candidate)]?.mp ?? 0;
    return cost <= mp;
  });
  if (affordable.length === 0) {
    const need = shown[names.indexOf(known[known.length - 1] ?? wanted)]?.mp;
    throw new CannotDo(`MP 不够(${show(need)} > ${show(mp)})`);
  }
  const k = names.indexOf(affordable[0] ?? wanted);
  const entry = shown[k];
  if (
    entry === undefined ||
    !(await steer(
      async () => (await readMenu(context)).abilityCursor,
      async (key) => {
        await pressKey(context, key, 120);
      },
      slots.indexOf(entry.id),
    ))
  ) {
    throw new CannotDo("光标移不过去");
  }
  await pressUntil(context, "Enter", targetOpen);
  return names[k] ?? wanted;
}

/** Why the known spells were all refused, e.g. `吸收冰、无效火`. */
function resistReason(candidates: readonly string[], target: EnemyResistances): string {
  const absorbed = new Set<string>();
  const immune = new Set<string>();
  for (const spell of candidates) {
    const element = elementOf(spell);
    if (element === null) continue;
    if (target.absorb.includes(element)) absorbed.add(element);
    if (target.immune.includes(element)) immune.add(element);
  }
  const parts: string[] = [];
  if (absorbed.size > 0) parts.push(`吸收${[...absorbed].join("、")}`);
  if (immune.size > 0) parts.push(`无效${[...immune].join("、")}`);
  return parts.length > 0 ? parts.join("、") : "不吃这些属性";
}

/**
 * Highlight `wanted` in the open item list (what is held, in list order, and the cursor) and
 * press Enter; returns its name.
 */
export async function chooseItem(context: MenuContext, wanted: string): Promise<string> {
  let menu = await waitFor(
    context,
    (reading) => reading.itemState === "UseSelect" && reading.items.length > 0,
    0.9,
  );
  if (menu.itemState !== "UseSelect" || menu.items.length === 0) {
    // The Enter that should have opened the list may have landed in its inputWait. Retry once,
    // and only from the command list: pressing Enter on a stray window chooses things.
    if (commandReady(await readMenu(context))) {
      await pressUntil(context, "Enter", (reading) => listOpen(reading) || targetOpen(reading), 1);
      menu = await waitFor(
        context,
        (reading) => reading.itemState === "UseSelect" && reading.items.length > 0,
        0.9,
      );
    }
  }
  if (menu.itemState !== "UseSelect" || menu.items.length === 0) {
    throw new CannotDo("道具列表没有打开");
  }
  const items = menu.items;
  const names = items.map((item) => item.name?.trim() ?? "");
  const k = pick(names, wanted);
  if (k === null || (items[k]?.count ?? 0) <= 0) {
    throw new CannotDo(`没有「${wanted}」`);
  }
  if (
    !(await steer(
      async () => (await readMenu(context)).itemCursor,
      async (key) => {
        await pressKey(context, key, 120);
      },
      k,
    ))
  ) {
    throw new CannotDo("光标移不过去");
  }
  await pressUntil(context, "Enter", targetOpen);
  return names[k] ?? wanted;
}
