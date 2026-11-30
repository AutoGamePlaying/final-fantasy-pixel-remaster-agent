/** Monster parties, encounter areas and battle rewards from extracted CSV files (M2a). */

import { csvInteger, noneAsNull, parseCsvTable, type CsvRow } from "./csv.ts";
import type {
  EncounterAreaFootResource,
  EncounterAreaGridResource,
  EncounterAreaResource,
  MonsterPartyResource,
  MonsterResource,
  MonsterReward,
  MonsterSetResource,
  MonsterSetSlot,
} from "./types.ts";

export function parseMonsterSets(csvText: string): MonsterSetResource[] {
  return parseCsvTable(csvText).flatMap((row) => {
    const id = csvInteger(row.id);
    if (id === null || id <= 0) return [];
    const slots: MonsterSetSlot[] = [];
    for (let index = 1; index <= 16; index += 1) {
      const partyId = csvInteger(row[`monster_set${index}`]);
      if (partyId === null || partyId <= 0) continue;
      slots.push({ partyId, rate: csvInteger(row[`monster_set${index}_rate`]) });
    }
    return [{ id, slots }];
  });
}

/** A party's monster list keeps first occurrence order and removes duplicates. */
export function parseMonsterParties(csvText: string): MonsterPartyResource[] {
  return parseCsvTable(csvText).flatMap((row) => {
    const id = csvInteger(row.id);
    if (id === null || id <= 0) return [];
    const monsterIds: number[] = [];
    for (let index = 1; index <= 9; index += 1) {
      const monsterId = csvInteger(row[`monster${index}`]);
      if (monsterId !== null && monsterId > 0 && !monsterIds.includes(monsterId)) {
        monsterIds.push(monsterId);
      }
    }
    return [{ id, monsterIds, getAp: csvInteger(row.get_ap) }];
  });
}

/**
 * Slot order with duplicates kept. `parseMonsterParties` de-duplicates for a party-id lookup, but
 * a battle formation must keep repeated monsters (three goblins are three slots, not one).
 */
export function parseMonsterPartySlots(csvText: string): MonsterPartyResource[] {
  return parseCsvTable(csvText).flatMap((row) => {
    const id = csvInteger(row.id);
    if (id === null || id <= 0) return [];
    const monsterIds: number[] = [];
    for (let index = 1; index <= 9; index += 1) {
      const monsterId = csvInteger(row[`monster${index}`]);
      if (monsterId !== null && monsterId > 0) monsterIds.push(monsterId);
    }
    return [{ id, monsterIds, getAp: csvInteger(row.get_ap) }];
  });
}

export function parseMonsterResources(csvText: string): MonsterResource[] {
  return parseCsvTable(csvText).flatMap((row) => {
    const id = csvInteger(row.id);
    if (id === null || id <= 0) return [];
    return [
      {
        id,
        nameKey: noneAsNull(row.mes_id_name),
        boss: (row.boss ?? "").trim() === "1",
      },
    ];
  });
}

const REWARD_COLUMNS: Readonly<Record<keyof MonsterReward, readonly string[]>> = {
  exp: ["exp", "experience", "exp_value", "experience_value", "exp_gained", "exp_gain"],
  gil: ["gil", "gill", "gold", "gil_gained", "gill_gained", "gil_gain", "gold_gain"],
  abp: ["abp", "ability_point", "ability_points", "job_exp", "job_experience", "abp_gain"],
};

const REWARD_PATTERNS: Readonly<Record<keyof MonsterReward, RegExp>> = {
  exp: /exp|経験/iu,
  gil: /gil|gold|ギル/iu,
  abp: /abp|ability.?point|job.?exp|アビリティ/iu,
};

function rewardValue(row: CsvRow, names: readonly string[], pattern: RegExp): number | null {
  for (const [column, value] of Object.entries(row)) {
    const key = column
      .trim()
      .toLowerCase()
      .replace(/[\s-]+/gu, "_");
    if (!names.includes(key) && !pattern.test(key)) continue;
    const parsed = csvInteger(value);
    if (parsed !== null) return parsed;
  }
  return null;
}

/** Unknown reward columns stay null instead of borrowing a value from another column. */
export function parseMonsterRewards(csvText: string): Map<number, MonsterReward> {
  const rewards = new Map<number, MonsterReward>();
  for (const row of parseCsvTable(csvText)) {
    const id = csvInteger(row.id);
    if (id === null || id <= 0) continue;
    rewards.set(id, {
      exp: rewardValue(row, REWARD_COLUMNS.exp, REWARD_PATTERNS.exp),
      gil: rewardValue(row, REWARD_COLUMNS.gil, REWARD_PATTERNS.gil),
      abp: rewardValue(row, REWARD_COLUMNS.abp, REWARD_PATTERNS.abp),
    });
  }
  return rewards;
}

/** ABP belongs to a party, not a monster; use the most common value, then the smallest. */
export function mergePartyRewards(
  rewards: ReadonlyMap<number, MonsterReward>,
  parties: readonly MonsterPartyResource[],
): Map<number, MonsterReward> {
  const counts = new Map<number, Map<number, number>>();
  for (const party of parties) {
    if (party.getAp === null) continue;
    for (const monsterId of party.monsterIds) {
      const values = counts.get(monsterId) ?? new Map<number, number>();
      values.set(party.getAp, (values.get(party.getAp) ?? 0) + 1);
      counts.set(monsterId, values);
    }
  }
  const merged = new Map(rewards);
  for (const [monsterId, values] of counts) {
    const best = [...values.entries()].sort(
      ([leftAp, leftCount], [rightAp, rightCount]) => rightCount - leftCount || leftAp - rightAp,
    )[0];
    if (best === undefined) continue;
    const reward = merged.get(monsterId) ?? { exp: null, gil: null, abp: null };
    merged.set(monsterId, { ...reward, abp: best[0] });
  }
  return merged;
}

export function parseEncounterAreas(csvText: string): EncounterAreaResource[] {
  return parseCsvTable(csvText).flatMap((row) => {
    const id = csvInteger(row.id);
    const gridNumber = csvInteger(row.encount_area_grid_number);
    if (id === null || id <= 0 || gridNumber === null) return [];
    const feet: EncounterAreaFootResource[] = [];
    for (let index = 1; index <= 32; index += 1) {
      const setId = csvInteger(row[`foot${String(index).padStart(2, "0")}_monster_set`]);
      // The column index is the foot/terrain attribute id. Never turn the 32 columns into
      // 32 equal-weight chances: most columns are zero and some terrains share a set.
      feet.push({ foot: index, monsterSetId: setId === null || setId < 0 ? 0 : setId });
    }
    return [{ id, gridNumber, feet }];
  });
}

export function parseEncounterAreaGrids(csvText: string): EncounterAreaGridResource[] {
  return parseCsvTable(csvText).flatMap((row) => {
    const id = csvInteger(row.id);
    const baseNumber = csvInteger(row.base_number);
    if (id === null || id <= 0 || baseNumber === null) return [];
    return [
      {
        id,
        width: csvInteger(row.grid_width) ?? 0,
        height: csvInteger(row.grid_height) ?? 0,
        baseNumber,
        xStartPoint: csvInteger(row.x_start_point) ?? 0,
        yStartPoint: csvInteger(row.y_start_point) ?? 0,
      },
    ];
  });
}
