import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { readdir, readFile } from "node:fs/promises";
import { join } from "node:path";
import { after } from "node:test";
import { loadFlagGraph, loadGameData } from "../../../src/data/index.ts";
import type {
  ChapterFallback,
  ChapterGrowthTarget,
  ChapterPlan,
  ChapterSkipped,
  PlanPurchase,
  PlanStation,
  PlanStationAction,
  SegmentPlan,
  StationTarget,
} from "../../../src/runner/index.ts";
import {
  checkPlanAgainstData,
  type GateOptions,
  type GateResult,
} from "../../../src/planner/gate/index.ts";

export const FIXTURE_DEPS = join(
  import.meta.dirname,
  "..",
  "..",
  "fixtures",
  "planner",
  "gate",
  "deps",
);

async function loadFixtureData() {
  const previousDeps = process.env.FFPR_DEPS;
  const previousExport = process.env.FFPR_GAME_EXPORT;
  process.env.FFPR_DEPS = FIXTURE_DEPS;
  process.env.FFPR_GAME_EXPORT = FIXTURE_DEPS;
  try {
    return {
      data: await loadGameData("ff5"),
      graph: await loadFlagGraph("ff5", {
        FFPR_DEPS: FIXTURE_DEPS,
        FFPR_GAME_EXPORT: FIXTURE_DEPS,
      }),
    };
  } finally {
    if (previousDeps === undefined) delete process.env.FFPR_DEPS;
    else process.env.FFPR_DEPS = previousDeps;
    if (previousExport === undefined) delete process.env.FFPR_GAME_EXPORT;
    else process.env.FFPR_GAME_EXPORT = previousExport;
  }
}

export const { data, graph } = await loadFixtureData();

async function fixtureSnapshot(directory: string, prefix = ""): Promise<Record<string, string>> {
  const entries = await readdir(join(directory, prefix), { withFileTypes: true });
  const snapshot: Record<string, string> = {};
  for (const entry of entries.sort((left, right) => left.name.localeCompare(right.name))) {
    const relative = join(prefix, entry.name);
    if (entry.isDirectory()) {
      Object.assign(snapshot, await fixtureSnapshot(directory, relative));
    } else if (entry.isFile()) {
      snapshot[relative] = createHash("sha256")
        .update(await readFile(join(directory, relative)))
        .digest("hex");
    }
  }
  return snapshot;
}

const fixtureBefore = await fixtureSnapshot(FIXTURE_DEPS);
after(async () => {
  assert.deepEqual(
    await fixtureSnapshot(FIXTURE_DEPS),
    fixtureBefore,
    "测试不得修改 planner/gate fixture 目录",
  );
});

export interface StationInput {
  readonly target: StationTarget;
  readonly do: PlanStationAction;
  readonly why?: string;
  readonly choose?: number | string;
  readonly items?: readonly PlanPurchase[];
  readonly until?: PlanStation["until"];
  readonly optional?: boolean;
}

export interface PlanInput {
  readonly stations?: readonly StationInput[];
  readonly segment?: Partial<Omit<SegmentPlan, "version" | "index" | "stations">>;
  readonly growth?: readonly ChapterGrowthTarget[];
  readonly fallback?: ChapterFallback;
  readonly skipped?: readonly ChapterSkipped[];
}

export const DEFAULT_FALLBACK: ChapterFallback = {
  retries: 1,
  bossLost: { levels: 1, where: null, tries: 1 },
  skipOptional: true,
  healBelowPct: 30,
};

export function makePlan(input: PlanInput = {}): ChapterPlan {
  const stations: PlanStation[] = (input.stations ?? []).map((station, index) => ({
    index,
    target: station.target,
    do: station.do,
    ...(station.why === undefined ? {} : { why: station.why }),
    ...(station.choose === undefined ? {} : { choose: station.choose }),
    ...(station.items === undefined ? {} : { items: station.items }),
    ...(station.until === undefined ? {} : { until: station.until }),
    ...(station.optional === undefined ? {} : { optional: station.optional }),
  }));
  return {
    version: 2,
    chapter: 1,
    goal: "测试章",
    endEvent: { kind: "event", mapId: 501, file: "ev_gate.json", entityId: 2 },
    segments: [
      {
        version: 2,
        index: 0,
        section: "Gate",
        goal: "测试段",
        prep: { jobs: [], equip: "optimize", buy: [], rows: [] },
        stations,
        battle: [],
        bosses: [],
        turnBack: [],
        ...input.segment,
      },
    ],
    growth: input.growth ?? [],
    fallback: input.fallback ?? DEFAULT_FALLBACK,
    ...(input.skipped === undefined ? {} : { skipped: input.skipped }),
  };
}

export function check(plan: ChapterPlan, options: GateOptions = { flagGraph: graph }): GateResult {
  return checkPlanAgainstData(plan, data, options);
}

export function severityProblems(result: GateResult, severity: "退回" | "警告") {
  return result.problems.filter((problem) => problem.severity === severity);
}

export function reasons(result: GateResult): string {
  return result.problems.map((problem) => `${problem.severity}:${problem.reason}`).join("\n");
}
