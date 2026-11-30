/**
 * The one read of "where are we and what is on screen" used by stations and segments
 * (docs/game-split.md §2.3 `planObservation`/`planScene`, §4 `runner/observe` and §5 task J).
 * It combines the typed scene with a stable position and the party's lowest HP percentage, so
 * callers do not read `pos`/`sample` in slightly different ways.
 */

import type { Cell } from "../../data/index.ts";
import type { GameIO } from "../../io/index.ts";
import { createGameClient } from "../../io/index.ts";
import { readPartyVitals, readPosition, readScene, type StoryScene } from "../../skills/index.ts";

export interface Observation {
  readonly scene: StoryScene;
  /** A positive map id; null at the title, loading or map 0. */
  readonly mapId: number | null;
  readonly cell: Cell | null;
  readonly facing: string | null;
  /** False when the position read failed; the scene is still available. */
  readonly positionKnown: boolean;
  readonly detail: string;
}

function sceneText(scene: StoryScene): string {
  const map = scene.map === null ? "地图读不到" : `地图 ${scene.map}`;
  return `${scene.kind} · ${map} · 状态 ${scene.state ?? "None"}`;
}

/** Read the scene and position once; a failed position read is reported, not hidden. */
export async function observe(io: GameIO): Promise<Observation> {
  const [scene, position] = await Promise.all([readScene(io), readPosition(io)]);
  if (position.kind === "unknown") {
    return {
      scene,
      mapId: scene.map,
      cell: position.position?.cell ?? null,
      facing: position.position?.dir ?? null,
      positionKnown: false,
      detail: `${sceneText(scene)};位置读不到:${position.reason.detail}`,
    };
  }
  return {
    scene,
    mapId: position.position.map ?? scene.map,
    cell: position.position.cell,
    facing: position.position.dir ?? null,
    positionKnown: true,
    detail: sceneText(scene),
  };
}

export interface PartyHealth {
  readonly lowestHpPercent: number | null;
  readonly members: readonly {
    readonly name: string;
    readonly hp: number | null;
    readonly maxHp: number | null;
  }[];
}

/** The lowest current HP percentage across the party; null when it cannot be read. */
export async function readPartyHealth(io: GameIO): Promise<PartyHealth | null> {
  try {
    const vitals = await readPartyVitals(io);
    const members = vitals.members.map((member) => ({
      name: member.name,
      hp: member.hp,
      maxHp: member.maxHp,
    }));
    let lowest: number | null = null;
    for (const member of members) {
      if (member.hp === null || member.maxHp === null || member.maxHp <= 0) continue;
      const percent = Math.floor((100 * member.hp) / member.maxHp);
      lowest = lowest === null ? percent : Math.min(lowest, percent);
    }
    return { lowestHpPercent: lowest, members };
  } catch {
    return null;
  }
}

export interface PartyLevel {
  /** Character id when the bridge sent one; otherwise the display name. */
  readonly key: string;
  readonly name: string;
  /** Confirmed level; null when that member's row could not be read. */
  readonly level: number | null;
}

/** Party levels for the run log. Null when the party itself could not be read. */
export async function readPartyLevels(io: GameIO): Promise<readonly PartyLevel[] | null> {
  try {
    const sample = await createGameClient(io).sample();
    return sample.party.map((member) => ({
      key: member.id === null ? `name:${member.name ?? "?"}` : `id:${member.id}`,
      name: member.name ?? "?",
      level: member.lv,
    }));
  } catch {
    return null;
  }
}
