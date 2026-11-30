/**
 * Turning typed battle-menu rows into record units and diffing two readings of one side
 * (task 36). The io layer has already stripped icon markers and translated status names, so
 * this file only narrows nulls and compares rows; it never rewrites a display name.
 * Corresponds to docs/migration-plan.md §6 M5.
 */

import type { BattleUnit as BattleMenuUnit } from "../../../io/index.ts";
import { statuses } from "../rules/index.ts";
import type { BattleUnit, UnitChange } from "./types.ts";

/**
 * Battle-menu rows as record units; a row the bridge could not name is left out. `battleUnits`
 * takes io's typed rows, so callers never hand raw bridge JSON to the record.
 */
export function battleUnits(rows: readonly BattleMenuUnit[]): BattleUnit[] {
  const out: BattleUnit[] = [];
  for (const row of rows) {
    const unit = battleUnit(row);
    if (unit !== null) out.push(unit);
  }
  return out;
}

function battleUnit(row: BattleMenuUnit): BattleUnit | null {
  const name = row.name?.trim() ?? "";
  if (name === "") return null;
  const maxHp = row.maxHp ?? row.hp ?? 0;
  return {
    name,
    id: row.id,
    book: row.book,
    maxHp,
    hp: row.hp ?? 0,
    mp: row.mp,
    status: statuses(row),
    boss: row.boss,
  };
}

/** Field changes of one unit in one turn; a field is absent when it did not change. */
export function changesFor(
  side: "party" | "enemy",
  beforeRows: readonly BattleUnit[],
  afterRows: readonly BattleUnit[],
): UnitChange[] {
  const out: UnitChange[] = [];
  for (let index = 0; index < afterRows.length; index++) {
    const afterUnit = afterRows[index];
    if (afterUnit === undefined) continue;
    const beforeRow = beforeRows[index];
    let beforeUnit = beforeRow ?? null;
    if (beforeUnit === null || !sameUnit(beforeUnit, afterUnit)) {
      beforeUnit = beforeRows.find((unit) => sameUnit(unit, afterUnit)) ?? null;
    }
    if (beforeUnit === null) continue;
    const change: {
      side: "party" | "enemy";
      name: string;
      id: number | null;
      hp?: { from: number; to: number };
      mp?: { from: number; to: number };
      status?: { from: readonly string[]; to: readonly string[] };
    } = { side, name: afterUnit.name, id: afterUnit.id };
    let changed = false;
    if (beforeUnit.hp !== afterUnit.hp) {
      change.hp = { from: beforeUnit.hp, to: afterUnit.hp };
      changed = true;
    }
    if (beforeUnit.mp !== afterUnit.mp && beforeUnit.mp !== null && afterUnit.mp !== null) {
      change.mp = { from: beforeUnit.mp, to: afterUnit.mp };
      changed = true;
    }
    if (!sameStatus(beforeUnit.status, afterUnit.status)) {
      change.status = { from: beforeUnit.status, to: afterUnit.status };
      changed = true;
    }
    if (changed) out.push(change);
  }
  return out;
}

function sameUnit(a: BattleUnit, b: BattleUnit): boolean {
  if (a.id !== null && b.id !== null) return a.id === b.id;
  return a.name === b.name;
}

function sameStatus(a: readonly string[], b: readonly string[]): boolean {
  return a.length === b.length && a.every((status, index) => status === b[index]);
}
