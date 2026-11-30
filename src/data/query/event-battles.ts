/**
 * Scripted battles (docs/migration-plan.md §2 principle 2). `Encount` and `EncountBoss` effects
 * name a `monster_party.csv` party that may never appear in the terrain encounter table: FF5
 * groups 441/442/443 (Karlabos, Siren, Magissa) exist only in event scripts. The flag graph has
 * already followed ChangeMap/ChangeScript/battle continuations, so every node here is a real
 * map object the player can reach.
 */

import type { FlagGraph } from "../script/index.ts";

export interface EventBattleGroup {
  readonly groupId: number;
  /** True when at least one occurrence is `EncountBoss`; a story `Encount` stays false. */
  readonly boss: boolean;
  readonly mapId: number;
  readonly eventId: string;
  readonly objectName: string;
  readonly scriptName: string;
}

/** One row per event object and group, even when several branches reach the same battle. */
export function eventBattleGroups(graph: FlagGraph): readonly EventBattleGroup[] {
  const found = new Map<string, EventBattleGroup>();
  for (const node of graph.nodes) {
    for (const entry of node.effects) {
      const effect = entry.effect;
      if (effect.kind !== "battle" || effect.group === undefined) continue;
      const key = `${node.id}|${effect.group}`;
      const previous = found.get(key);
      found.set(key, {
        groupId: effect.group,
        boss: (previous?.boss ?? false) || effect.boss,
        mapId: node.mapId,
        eventId: node.id,
        objectName: node.objectName,
        scriptName: node.scriptName,
      });
    }
  }
  return [...found.values()].sort(
    (left, right) => left.groupId - right.groupId || left.mapId - right.mapId,
  );
}
