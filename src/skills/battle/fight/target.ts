/**
 * Target selection and elemental cast tracking for one battle turn (task 14). A rule names an
 * enemy or an ally; the target cursor is moved with the menu primitive (`steer`, which reads
 * the cursor after every key instead of sending a blind run). Casts are remembered so the next
 * menu reading can tell an absorb (HP rose) from a normal hit.
 * Corresponds to docs/migration-plan.md §3 and §6 M5; migrated from the old repository's
 * engine/skills/battle.ts (target and element parts).
 */

import type { BattleMenu, BattleUnit } from "../../../io/index.ts";
import type { ElementLearner } from "../record/index.ts";
import {
  elementOf,
  type Action,
  type BattleSnapshot,
  type Element,
  type ElementKnowledge,
  type EnemyResistances,
} from "../rules/index.ts";
import * as gambit from "../rules/index.ts";
import type { MenuContext } from "../../menu/context.ts";
import { steer } from "../../menu/cursor.ts";
import { pressKey, waitFor } from "./poll.ts";
import { readMenu, targetOpen } from "./state.ts";
import type { ElementalCast } from "./types.ts";

/** The living rows of one side. */
export function aliveEnemyRows<T extends { readonly hp: number | null }>(rows: readonly T[]): T[] {
  return rows.filter((row) => (row.hp ?? 0) > 0);
}

/** What the rules know about the chosen living enemy; the default cursor is the first one. */
export function resistanceOf(
  elements: ElementKnowledge | null,
  enemies: readonly BattleUnit[],
  enemy: number | null,
): EnemyResistances | null {
  if (elements === null) return null;
  const living = aliveEnemyRows(enemies);
  const target = enemy === null ? living[0] : living[enemy];
  return target === undefined ? null : elements.lookup(target);
}

/**
 * The enemies a just-opened target cursor is on, with the slot each occupies. The cursor counts
 * living enemies only; the bridge keeps dead ones in place, so `slot` is the index in the whole
 * list and follows this one enemy even when others die before it.
 */
export function castsFrom(
  menu: BattleMenu,
  enemies: readonly BattleUnit[],
  spell: string,
): ElementalCast[] {
  const element: Element | null = elementOf(spell);
  if (element === null) return [];
  const state = menu.target?.state;
  if (state !== "Enemys" && state !== "EnemyAll") return [];
  // Only an unreadable menu side falls back to the rows already selected for this turn.
  const all = menu.enemies ?? enemies;
  const alive = aliveEnemyRows(all);
  const aimed =
    state === "EnemyAll" ? alive.map((_enemy, index) => index) : [menu.target?.cursor ?? 0];
  const out: ElementalCast[] = [];
  for (const index of aimed) {
    const enemy = alive[index];
    if (enemy === undefined) continue;
    out.push({
      element,
      name: enemy.name?.trim() ?? "",
      book: enemy.book,
      slot: all.indexOf(enemy),
      beforeHp: enemy.hp ?? 0,
    });
  }
  return out;
}

/** Compare remembered casts with this menu: an enemy whose HP rose absorbed that element. */
export async function checkCasts(
  pending: readonly ElementalCast[],
  menu: BattleMenu,
  elements: ElementLearner,
  learned: string[],
): Promise<void> {
  const enemies = menu.enemies ?? [];
  for (const cast of pending) {
    const target = castTarget(enemies, cast);
    if (target === undefined) continue;
    const after = target.hp ?? 0;
    if (after <= cast.beforeHp) continue;
    // A rise against what the guide says (weak to it) is a mix-up, not an absorb.
    if (elements.lookup(target)?.weak.includes(cast.element) === true) continue;
    const note = await elements.learnAbsorb(target, cast.element);
    if (note !== null) learned.push(note);
  }
}

/**
 * The enemy the cast hit, if it is still there: the same slot holding the same monster. No
 * fallback to another of its kind (10-27: a Motor Trap died to Thunder, the next Motor Trap
 * with full HP was taken for it, and "陷阱机器人 吸收雷" was learned; the guide says weak).
 */
function castTarget(enemies: readonly BattleUnit[], cast: ElementalCast): BattleUnit | undefined {
  const bySlot = enemies[cast.slot];
  const alive = bySlot !== undefined && (bySlot.hp ?? 0) > 0;
  return alive && sameEnemy(bySlot, cast) ? bySlot : undefined;
}

function sameEnemy(enemy: BattleUnit, cast: ElementalCast): boolean {
  const book = enemy.book;
  if (cast.book !== null && book !== null) return book === cast.book;
  return (enemy.name?.trim() ?? "") === cast.name;
}

/** Drop what the target absorbs or is immune to, and put its elemental weaknesses first. */
export function preferWeak(names: readonly string[], target: EnemyResistances | null): string[] {
  if (target === null) return [...names];
  const usable = names.filter((name) => {
    const element = elementOf(name);
    if (element === null) return true;
    return !target.absorb.includes(element) && !target.immune.includes(element);
  });
  const weak = usable.filter((name) => {
    const element = elementOf(name);
    return element !== null && target.weak.includes(element);
  });
  return [...weak, ...usable.filter((name) => !weak.includes(name))];
}

/**
 * Put the target cursor on the ally the rule names. Enemies keep the game's default target.
 */
export async function aim(
  context: MenuContext,
  action: Action,
  snapshot: BattleSnapshot,
): Promise<boolean> {
  if (action.enemy !== null) {
    const menu = await waitFor(context, targetOpen, 1.0);
    const state = menu.target?.state;
    if (state === "EnemyAll") return true;
    if (state !== "Enemys") return false;
    return await steer(
      async () => {
        const reading = await readMenu(context);
        return reading.target?.cursor ?? null;
      },
      async (key) => {
        await pressKey(context, key, 120);
      },
      action.enemy,
    );
  }
  if (action.target === gambit.ENEMY || action.whom === null) return true;
  const stateOf = (menu: BattleMenu): string | null => menu.target?.state ?? null;
  let menu = await waitFor(
    context,
    (reading) => {
      const state = stateOf(reading);
      return state !== null && state !== "None";
    },
    1.0,
  );
  let state = stateOf(menu);
  if (state === null || state === "None") return false;
  for (const side of ["Right", "Left"]) {
    // from the enemies over to the party
    state = stateOf(menu);
    if (state !== "Enemys" && state !== "EnemyAll") break;
    await pressKey(context, side, 120);
    menu = await readMenu(context);
  }
  const row = snapshot.allies.findIndex((player) => player.name === action.whom);
  if (row < 0) return false;
  return await steer(
    async () => {
      const reading = await readMenu(context);
      return reading.target?.cursor ?? null;
    },
    async (key) => {
      await pressKey(context, key, 120);
    },
    row,
  );
}
