/**
 * One grind snapshot and the stop/budget arithmetic (docs/game-split.md §3.3 `readSnapshot`,
 * `needsRest`, `stopReason`, `finish`, §4 `skills/grind/state` and §5 task I). A failed party or
 * position read is `unknown`, not a full party; the loop must not keep walking on it.
 */

import {
  createGameClient,
  type GameIO,
  type PartyMember,
  type Position,
  type Sample,
} from "../../io/index.ts";

export interface GrindMember {
  readonly name: string;
  readonly level: number | null;
  readonly hp: number | null;
  readonly maxHp: number | null;
  readonly mp: number | null;
  readonly maxMp: number | null;
  readonly statuses: readonly string[];
}

export interface GrindSnapshot {
  readonly mapId: number;
  readonly cell: readonly [number, number];
  readonly gil: number | null;
  readonly members: readonly GrindMember[];
  readonly minLevel: number | null;
  readonly minHpPercent: number;
  readonly minMpPercent: number;
  readonly fallen: number;
}

export type SnapshotStage = "position" | "party";

export type SnapshotRead =
  | { readonly kind: "ok"; readonly snapshot: GrindSnapshot }
  | {
      readonly kind: "unknown";
      readonly stage: SnapshotStage;
      readonly detail: string;
    };

function percent(value: number | null, max: number | null): number | null {
  if (value === null || max === null || max <= 0) return null;
  return (100 * value) / max;
}

function memberOf(member: PartyMember): GrindMember {
  return {
    name: member.name ?? "?",
    level: member.lv,
    hp: member.hp,
    maxHp: member.maxHp,
    mp: member.mp,
    maxMp: member.maxMp,
    statuses: [...member.status],
  };
}

/** Read the party, money and position in one pass; each failed stage is a separate `unknown`. */
export async function readSnapshot(io: GameIO): Promise<SnapshotRead> {
  const client = createGameClient(io);
  let position: Position;
  try {
    position = await client.pos();
  } catch (error) {
    return {
      kind: "unknown",
      stage: "position",
      detail: `读位置失败:${error instanceof Error ? error.message : String(error)}`,
    };
  }
  if (position.map === null || position.cell === null) {
    return {
      kind: "unknown",
      stage: "position",
      detail: "位置回复里没有地图号或格子,不能确定还在刷怪区域",
    };
  }
  let sample: Sample;
  try {
    sample = await client.sample();
  } catch (error) {
    return {
      kind: "unknown",
      stage: "party",
      detail: `读队伍失败:${error instanceof Error ? error.message : String(error)}`,
    };
  }
  const members = sample.party.map(memberOf);
  if (members.length === 0) {
    return {
      kind: "unknown",
      stage: "party",
      detail: "队伍回复是空的,不能判断血量和等级",
    };
  }
  const levels = members
    .map((member) => member.level)
    .filter((level): level is number => level !== null);
  const hp = members
    .map((member) => percent(member.hp, member.maxHp))
    .filter((value): value is number => value !== null);
  const mp = members
    .map((member) => percent(member.mp, member.maxMp))
    .filter((value): value is number => value !== null);
  return {
    kind: "ok",
    snapshot: {
      mapId: position.map,
      cell: [position.cell[0], position.cell[1]],
      gil: sample.user?.gil ?? null,
      members,
      minLevel: levels.length === 0 ? null : Math.min(...levels),
      minHpPercent: hp.length === 0 ? 100 : Math.min(...hp),
      minMpPercent: mp.length === 0 ? 100 : Math.min(...mp),
      fallen: members.filter((member) => (member.hp ?? 0) <= 0).length,
    },
  };
}

/** The old grind's rest line: below either threshold, the party leaves to recover. */
export function needsRest(
  snapshot: GrindSnapshot,
  restHpPercent: number,
  restMpPercent: number,
): boolean {
  return (
    snapshot.fallen > 0 ||
    snapshot.minHpPercent < restHpPercent ||
    snapshot.minMpPercent < restMpPercent
  );
}

/** A short Chinese summary for the report; control flow does not parse it. */
export function snapshotText(snapshot: GrindSnapshot): string {
  const level = snapshot.minLevel === null ? "等级读不到" : `全队最低等级 ${snapshot.minLevel}`;
  const gold = snapshot.gil === null ? "钱读不到" : `钱 ${snapshot.gil}`;
  return `${gold},${level},HP ${snapshot.minHpPercent.toFixed(0)}%,MP ${snapshot.minMpPercent.toFixed(0)}%`;
}
