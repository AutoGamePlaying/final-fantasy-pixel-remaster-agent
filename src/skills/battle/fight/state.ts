/**
 * Reading one battle turn and the predicates the loop branches on (task 14): the typed battle
 * menu, party wipes, both sides after the older-bridge sample fallback, the bag, and the
 * strategy snapshot built by task 07's battleSnapshot. The old loop narrowed raw replies and
 * translated status names itself; io and the rule engine now do both.
 * Corresponds to docs/migration-plan.md §3 and §6 M5.
 */

import type { GameIO } from "../../../io/index.ts";
import type { BattleMenu, BattleUnit, Sample } from "../../../io/index.ts";
import type { Json } from "../../../shared/index.ts";
import { menuContext, type MenuContext } from "../../menu/context.ts";
import type { BattleRecordEvent } from "../record/index.ts";
import {
  battleSnapshot,
  snapshotEvents,
  statuses,
  type BattleCatalog,
  type BattleSnapshot,
  type ElementKnowledge,
} from "../rules/index.ts";
import * as gambit from "../rules/index.ts";
import type { BattleRows, FightState } from "./types.ts";

// The bridge translates UnableFight to `战斗不能`; a bridge that sends the game's own Chinese
// words sends `无法战斗`. Either means the member cannot act.
export const DOWN_STATUS: readonly string[] = ["战斗不能", "无法战斗"];

/** The battle menu as the typed client reads it. */
export function readMenu(context: MenuContext): Promise<BattleMenu> {
  return context.client.battlemenu();
}

/**
 * The sample, or null when it cannot be read (a test fake without the op, or a transient
 * failure); then there is no countdown to flee and no job data. Cancellation still reaches the
 * tool boundary.
 */
export async function readSample(context: MenuContext): Promise<Sample | null> {
  try {
    return await context.client.sample();
  } catch (error) {
    if (isAbortError(error)) throw error;
    return null;
  }
}

export function isAbortError(error: unknown): boolean {
  return error instanceof Error && error.name === "AbortError";
}

/** True when the unit has no HP or the game's "cannot fight" state. */
export function fallen(unit: {
  readonly hp?: number | null;
  readonly status?: readonly string[];
}): boolean {
  const hp = unit.hp;
  if (typeof hp === "number" && hp <= 0) return true;
  return statuses(unit).some((status) => DOWN_STATUS.some((word) => status.includes(word)));
}

/** Nobody in the party can act: every member has no HP or the game's "cannot fight" state. */
export function partyWiped(
  players: readonly { readonly hp?: number | null; readonly status?: readonly string[] }[],
): boolean {
  return players.length > 0 && players.every(fallen);
}

/**
 * Both sides of a reading: a side falls back to sample.battle only when the menu could not
 * read it (null); [] is a real "no rows", the same rule battleSnapshot uses (task 38).
 */
export function battleRows(menu: BattleMenu, sample: Sample | null): BattleRows {
  const fallback = sample?.battle ?? null;
  return {
    players: menu.players ?? fallback?.players ?? [],
    enemies: menu.enemies ?? fallback?.enemies ?? [],
  };
}

/** The enemy names for a wipe report, once each. io has already stripped icon markers. */
export function enemyNames(enemies: readonly BattleUnit[]): string {
  return [
    ...new Set(enemies.map((enemy) => enemy.name?.trim() ?? "").filter((name) => name !== "")),
  ].join("、");
}

/** Someone's command list has the keys. */
export function ready(menu: BattleMenu): boolean {
  if ((menu.actor ?? "") === "" || menu.commands.length === 0) return false;
  if (menu.menuState !== "CommandSelecting") return false;
  const state = menu.target?.state;
  return state === null || state === undefined || state === "None";
}

export function targetOpen(menu: BattleMenu): boolean {
  const state = menu.target?.state;
  return state !== null && state !== undefined && state !== "None";
}

export function listOpen(menu: BattleMenu): boolean {
  const open = (state: string | null): boolean => state !== null && state !== "None";
  return open(menu.abilityState) || open(menu.itemState);
}

/**
 * The command list has the keys, with no magic/item list drawn over it. ready() alone was
 * true while an item list was open (the battle menu keeps CommandSelecting underneath), so a
 * failed item rule left the list open and the next keys passed the turn (task 41).
 */
export function commandReady(menu: BattleMenu): boolean {
  return ready(menu) && !listOpen(menu);
}

/** One battle reading as the strategy snapshot task 07 defines. */
export function snapshotOf(input: {
  readonly menu: BattleMenu;
  readonly sample: Sample | null;
  readonly actor: string;
  readonly turn: number;
  readonly seconds: number;
  readonly items: Readonly<Record<string, number>>;
  readonly events: readonly BattleRecordEvent[];
  readonly catalog?: BattleCatalog;
}): BattleSnapshot {
  return battleSnapshot({
    menu: input.menu,
    sample: input.sample,
    actor: input.actor,
    turn: input.turn,
    seconds: input.seconds,
    items: input.items,
    events: snapshotEvents(input.events),
    ...(input.catalog === undefined ? {} : { catalog: input.catalog }),
  });
}

/**
 * The legacy situation the record's condition text is filled from. The new executor reads the
 * pure snapshot; this object exists only so a converted old table records values, as before:
 * `ally.hp_pct(38) < 50`. Rows are plain JSON so gambit's old expression reader can use them.
 */
export function situationOfRows(
  rows: BattleRows,
  snapshot: BattleSnapshot,
  elements: ElementKnowledge | null,
): gambit.Situation {
  return new gambit.Situation(
    snapshot.actor ?? "",
    rows.players.map(jsonRow),
    rows.enemies.map(jsonRow),
    snapshot.turn ?? 1,
    snapshot.boss === true,
    { ...(snapshot.items ?? {}) },
    elements,
    snapshot.notEscape === true,
  );
}

function jsonRow(row: BattleUnit): Json {
  return {
    ...(row.name === null ? {} : { name: row.name }),
    ...(row.id === null ? {} : { id: row.id }),
    ...(row.book === null ? {} : { book: row.book }),
    hp: row.hp ?? 0,
    ...(row.maxHp === null ? {} : { maxHp: row.maxHp }),
    ...(row.mp === null ? {} : { mp: row.mp }),
    status: [...row.status],
    boss: row.boss,
  };
}

/** The initial cross-turn state of one battle. */
export function newFightState(bag: Readonly<Record<string, number>>, now: number): FightState {
  return {
    turns: [],
    learned: [],
    counts: new Map(),
    ordered: new Map(),
    bag: { ...bag },
    pending: [],
    idleSince: now,
    lastPlayers: [],
    lastEnemies: [],
  };
}

/** A convenience for callers that only have a GameIO, matching the menu skills' style. */
export function stateContext(io: GameIO): MenuContext {
  return menuContext(io);
}
