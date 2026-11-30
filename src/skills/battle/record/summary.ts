/**
 * Fold a battle's turns into its summary and per-rule statistics (task 36, task 41). Pure
 * functions over finished records: the sidebar, the boss rewrite's fact sheet and the summary
 * report all read the same numbers. Corresponds to docs/migration-plan.md §6 M5.
 */

import type {
  BattleGap,
  BattleRecord,
  BattleRuleHit,
  BattleSummary,
  BattleTurnRecord,
  RuleStat,
} from "./types.ts";

export function summarize(turns: readonly BattleTurnRecord[]): BattleSummary {
  const counts = new Map<string, BattleRuleHit>();
  const items: Record<string, number> = {};
  let damageTaken = 0;
  let damageDealt = 0;
  for (const turn of turns) {
    const key = `${turn.actor}\u0000${turn.rule}`;
    const hit = counts.get(key);
    if (hit === undefined) counts.set(key, { actor: turn.actor, rule: turn.rule, count: 1 });
    else counts.set(key, { ...hit, count: hit.count + 1 });
    if (turn.item !== null && turn.item !== "") items[turn.item] = (items[turn.item] ?? 0) + 1;
    for (const change of turn.changes) {
      if (change.hp === undefined) continue;
      const delta = change.hp.from - change.hp.to;
      if (delta <= 0) continue;
      if (change.side === "party") damageTaken += delta;
      else damageDealt += delta;
    }
  }
  return {
    rules: [...counts.values()],
    items,
    damageTaken,
    damageDealt,
  };
}

export function ruleStats(
  records: readonly BattleRecord[],
  mapId: number,
  table: number,
): Map<string, RuleStat> {
  const counts = new Map<string, { hits: number; skips: Map<string, number> }>();
  const entry = (key: string): { hits: number; skips: Map<string, number> } => {
    const found = counts.get(key);
    if (found !== undefined) return found;
    const created = { hits: 0, skips: new Map<string, number>() };
    counts.set(key, created);
    return created;
  };
  for (const record of records) {
    if (record.table.kind !== "map") continue;
    if (record.table.mapId !== mapId || record.table.table !== table) continue;
    for (const turn of record.turns) {
      if (turn.rule > 0) entry(`${turn.actor}\u0000${turn.rule}`).hits += 1;
      for (const skip of turn.skipped) {
        const skips = entry(`${turn.actor}\u0000${skip.rule}`).skips;
        skips.set(skip.why, (skips.get(skip.why) ?? 0) + 1);
      }
    }
  }
  const out = new Map<string, RuleStat>();
  for (const [key, value] of counts) {
    out.set(key, {
      hits: value.hits,
      skips: [...value.skips].map(([why, count]) => ({ why, count })),
    });
  }
  return out;
}

/** Format `缺口:解毒药 0 个,规则 3 跳过了 2 次` for one battle's summary text. */
export function gapText(gaps: readonly BattleGap[]): string {
  return gaps
    .map((gap) => `缺口:${gap.item} ${gap.held} 个,${gap.basis} 跳过了 ${gap.skips} 次`)
    .join(";");
}
