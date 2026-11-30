import type { Strategy } from "../../../src/skills/index.ts";
import type {
  ChapterFallback,
  ChapterGrowthTarget,
  ChapterPlan,
  PlanBoss,
  PlanStation,
  PlanStationAction,
  SegmentPlan,
  StationTarget,
} from "../../../src/runner/plan/index.ts";

export const BOSS: StationTarget = { kind: "boss", groupId: 900 };
export const CHEST: StationTarget = { kind: "chest", mapId: 10, flagId: 11 };
export const RESTORE: StationTarget = {
  kind: "restorePoint",
  mapId: 10,
  cell: [3, 3],
};
export const SAVE: StationTarget = {
  kind: "savePoint",
  mapId: 10,
  cell: [1, 3],
};
export const ROAD: StationTarget = { kind: "map", mapId: 12 };

export const BOSS_TABLE: Strategy = {
  version: 2,
  roles: {},
  reactions: [],
  phases: [],
  rules: [],
};

export function prep(): SegmentPlan["prep"] {
  return { jobs: [], equip: "keep", buy: [], rows: [] };
}

export function station(
  index: number,
  action: PlanStationAction,
  target: StationTarget,
  extra: Omit<PlanStation, "index" | "do" | "target"> = {},
): PlanStation {
  return { index, do: action, target, ...extra };
}

export function boss(value: StationTarget = BOSS): PlanBoss {
  return {
    target: {
      kind: "boss",
      groupId: value.kind === "boss" ? value.groupId : 900,
    },
    healFirst: false,
    saveFirst: null,
    tables: [BOSS_TABLE],
  };
}

export function segment(
  index: number,
  section: string,
  stations: readonly PlanStation[],
  extra: Partial<SegmentPlan> = {},
): SegmentPlan {
  return {
    version: 2,
    index,
    section,
    goal: `跑完${section}`,
    prep: prep(),
    stations,
    battle: [],
    bosses: [boss()],
    turnBack: [],
    ...extra,
  };
}

export function fallback(extra: Partial<ChapterFallback> = {}): ChapterFallback {
  return {
    retries: 1,
    bossLost: { levels: 1, where: { kind: "map", mapId: 12 }, tries: 1 },
    skipOptional: true,
    healBelowPct: 30,
    ...extra,
  };
}

export function growth(extra: Partial<ChapterGrowthTarget> = {}): ChapterGrowthTarget {
  return {
    before: 0,
    level: 2,
    where: { kind: "map", mapId: 12 },
    why: "测试成长",
    maxMinutes: 5,
    ...extra,
  };
}

export function chapter(
  segments: readonly SegmentPlan[],
  extra: Partial<ChapterPlan> = {},
): ChapterPlan {
  return {
    version: 2,
    chapter: 1,
    goal: "在假游戏里跑完测试章",
    endEvent: { kind: "event", mapId: 10, file: "ev_boss.json", entityId: 6 },
    segments,
    growth: [],
    fallback: fallback(),
    ...extra,
  };
}

/** Two segments: chest/boss/restore, then optional save + road. */
export function chapterOne(extra: Partial<ChapterPlan> = {}): ChapterPlan {
  return chapter(
    [
      segment(0, "营地", [
        station(0, "open", CHEST),
        station(1, "boss", BOSS),
        station(2, "heal", RESTORE),
      ]),
      segment(1, "上路", [station(0, "save", SAVE, { optional: true }), station(1, "move", ROAD)]),
    ],
    extra,
  );
}
