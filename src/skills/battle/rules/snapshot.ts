/**
 * Building the strategy snapshot from io's typed replies (task 07): `battlemenu` supplies both
 * unit rows, `sample.battle` is the older-bridge fallback, and `sample.party` adds the current
 * job and learned spells. This is the only place that reads battle reply fields; expressions
 * and the executor see the pure snapshot. Corresponds to docs/migration-plan.md §3 and §6 M5.
 */

import type { BattleMenu, BattleUnit, PartyMember, Sample } from "../../../io/index.ts";
import type { BattleCatalog } from "./catalog.ts";
import type { BattleEvent, BattleSnapshot, SnapshotAbility, SnapshotUnit } from "./types.ts";

/** What one turn adds to the reply data: the actor, counters, held items and events. */
export interface BattleSnapshotInput {
  readonly menu: BattleMenu;
  readonly sample?: Sample | null;
  /** The ally whose command is being chosen; defaults to the menu's actor. */
  readonly actor?: string;
  /** How many times the actor has acted, from 1. */
  readonly turn?: number;
  /** Seconds since the battle started. */
  readonly seconds?: number;
  readonly items?: Readonly<Record<string, number>>;
  readonly events?: readonly BattleEvent[];
  /** Item and spell ids for rules that carry ids instead of localized names (task 66). */
  readonly catalog?: BattleCatalog;
}

/**
 * One battle reading. Each side falls back to sample.battle only when the menu could not read
 * that side (null); [] is a real "no rows". The boss and notEscape flags are the union of both
 * replies and unknown counts as "cannot leave" (task 38), so a rule never flees a fight the game
 * cannot confirm is fleeable.
 */
export function battleSnapshot(input: BattleSnapshotInput): BattleSnapshot {
  const { menu, sample } = input;
  const fallback = sample?.battle ?? null;
  const players = menu.players ?? fallback?.players ?? [];
  const enemies = menu.enemies ?? fallback?.enemies ?? [];
  const party = sample?.party ?? [];
  const allies = unitsOf(players).map((unit) => withParty(unit, party));
  const foes = unitsOf(enemies);
  const actor = input.actor ?? menu.actor ?? undefined;
  return {
    allies,
    enemies: foes,
    ...(input.items === undefined ? {} : { items: input.items }),
    ...(actor === undefined || actor === "" ? {} : { actor }),
    ...(input.turn === undefined ? {} : { turn: input.turn }),
    ...(input.seconds === undefined ? {} : { seconds: input.seconds }),
    boss: menu.boss === true || fallback?.boss === true || foes.some((unit) => unit.boss === true),
    // Unknown notEscape/boss must not read as "can flee": only an explicit false from the
    // current menu (and no true from either reply) allows it.
    notEscape: menu.notEscape !== false || fallback?.notEscape === true || menu.boss === null,
    timerActive: sample?.timer?.active === true,
    ...(input.events === undefined ? {} : { events: input.events }),
    ...(input.catalog === undefined ? {} : { catalog: input.catalog }),
  };
}

/** Battle-menu rows as snapshot units; a row the bridge could not name is left out. */
function unitsOf(rows: readonly BattleUnit[]): SnapshotUnit[] {
  const out: SnapshotUnit[] = [];
  for (const row of rows) {
    const name = row.name?.trim() ?? "";
    if (name === "") continue;
    out.push({
      name,
      ...(row.id === null ? {} : { id: row.id }),
      hp: row.hp ?? 0,
      ...(row.maxHp === null ? {} : { maxHp: row.maxHp }),
      ...(row.mp === null ? {} : { mp: row.mp }),
      status: [...row.status],
      boss: row.boss,
    });
  }
  return out;
}

/**
 * Add the sample party's current job and learned spells to an ally, matched by name. Abilities
 * are set only when the bridge read the list: null means it cannot say, and gambit.canHealMember
 * then refuses to guess a healing spell (task 38).
 */
function withParty(unit: SnapshotUnit, party: readonly PartyMember[]): SnapshotUnit {
  const row = party.find((member) => (member.name ?? "").trim() === unit.name);
  if (row === undefined) return unit;
  const jobName = row.jobName?.trim() ?? "";
  let abilities: SnapshotAbility[] | undefined;
  if (row.abilities !== null) {
    abilities = [];
    for (const ability of row.abilities) {
      const name = ability.name?.trim() ?? "";
      if (name === "") continue;
      abilities.push({
        name,
        ...(ability.mp === null ? {} : { mp: ability.mp }),
        ...(ability.type === null ? {} : { type: ability.type }),
      });
    }
  }
  return {
    ...unit,
    ...(jobName === "" ? {} : { jobName }),
    ...(abilities === undefined ? {} : { abilities }),
  };
}
