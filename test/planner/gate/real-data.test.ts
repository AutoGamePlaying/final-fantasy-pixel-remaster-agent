import { access, readFile } from "node:fs/promises";
import { join } from "node:path";
import assert from "node:assert/strict";
import test from "node:test";
import { depsDir } from "../../../src/shared/index.ts";
import {
  hasVerifiedGameExport,
  loadFlagGraph,
  loadGameData,
  monsterById,
} from "../../../src/data/index.ts";
import { checkPlanAgainstData, type GateResult } from "../../../src/planner/gate/index.ts";
import type { ChapterPlan, PlanStation, StationTarget } from "../../../src/runner/index.ts";

const DEPS = depsDir();
const PLAN_ROOT = join(DEPS, "run", "plan-v2");

async function exists(path: string): Promise<boolean> {
  try {
    await access(path);
    return true;
  } catch {
    return false;
  }
}

const AVAILABLE =
  (await hasVerifiedGameExport("ff5")) &&
  (await exists(join(PLAN_ROOT, "chapter-1", "plan.json"))) &&
  (await exists(join(PLAN_ROOT, "chapter-2", "plan.json"))) &&
  (await exists(join(DEPS, "knowledge", "ff5", "files", "summary.json")));

const data = AVAILABLE ? await loadGameData("ff5") : null;
const graph = AVAILABLE ? await loadFlagGraph("ff5") : null;

function planWith(stations: readonly PlanStation[], chapter = 2): ChapterPlan {
  return {
    version: 2,
    chapter,
    goal: "真实数据核对",
    segments: [
      {
        version: 2,
        index: 0,
        section: "Gate",
        goal: "真实数据核对",
        prep: { jobs: [], equip: "optimize", buy: [], rows: [] },
        stations,
        battle: [],
        bosses: [],
        turnBack: [],
      },
    ],
    growth: [],
    fallback: {
      retries: 1,
      bossLost: { levels: 1, where: null, tries: 1 },
      skipOptional: true,
      healBelowPct: 30,
    },
  };
}

function bossStation(groupId: number): PlanStation {
  return { index: 0, target: { kind: "boss", groupId }, do: "boss" };
}

function eventStation(target: StationTarget): PlanStation {
  return { index: 0, target, do: "talk" };
}

function checkReal(plan: ChapterPlan): GateResult {
  assert.ok(data !== null && graph !== null, "真实数据没有加载");
  return checkPlanAgainstData(plan, data, { flagGraph: graph });
}

async function readRealPlan(chapter: number): Promise<ChapterPlan> {
  const parsed: unknown = JSON.parse(
    await readFile(join(PLAN_ROOT, `chapter-${chapter}`, "plan.json"), "utf8"),
  );
  const plan = parsed as ChapterPlan;
  assert.ok(data !== null);
  // These old on-disk conversion fixtures used monster ids; the v2 contract now uses book ids.
  return {
    ...plan,
    segments: plan.segments.map((segment) => ({
      ...segment,
      stations: segment.stations.map((station) => {
        if (station.until?.bestiary === undefined) return station;
        const bestiary = station.until.bestiary.map((monsterId) => {
          const monster = monsterById(data, monsterId).value;
          if (monster === undefined || monster.bookId === null) {
            throw new Error(`真实旧计划的怪物 ${monsterId} 没有图鉴号`);
          }
          return monster.bookId;
        });
        return { ...station, until: { ...station.until, bestiary } };
      }),
    })),
  };
}

function skipWithoutData(t: { skip: (reason?: string) => void }): boolean {
  if (AVAILABLE) return false;
  t.skip("没有通过核对的 FF5 游戏导出，或缺少 .deps 里的旧章计划 / 知识导出，跳过真实数据核对");
  return true;
}

void test("真实第 1 章转换计划通过数据关口", async (t) => {
  if (skipWithoutData(t)) return;
  const result = checkReal(await readRealPlan(1));
  assert.equal(result.ok, true, result.problems.map((problem) => problem.reason).join("\n"));
});

void test("真实第 2 章转换计划通过，实心塞壬首领从相邻格调查", async (t) => {
  if (skipWithoutData(t)) return;
  const result = checkReal(await readRealPlan(2));
  assert.equal(result.ok, true, result.problems.map((problem) => problem.reason).join("\n"));
  assert.ok(
    result.problems.every((problem) => !problem.reason.includes("sc_e_0030")),
    result.problems.map((problem) => problem.reason).join("\n"),
  );
});

void test("真实龙虾首领组从 EncountBoss 脚本解析，条件不足时退回而不是找不到组", (t) => {
  if (skipWithoutData(t)) return;
  const result = checkReal(planWith([bossStation(441)]));
  assert.equal(result.ok, false);
  assert.ok(
    result.problems.some(
      (problem) => problem.severity === "退回" && problem.reason.includes("sc_e_0026"),
    ),
    result.problems.map((problem) => problem.reason).join("\n"),
  );
  assert.ok(result.problems.every((problem) => !problem.reason.includes("没有找到遇敌组 441")));
});

void test("真实不存在的首领组给出候选战斗事件", (t) => {
  if (skipWithoutData(t)) return;
  const result = checkReal(planWith([bossStation(999)]));
  assert.equal(result.ok, false);
  const problem = result.problems.find((candidate) =>
    candidate.reason.includes("没有找到遇敌组 999"),
  );
  assert.ok(problem !== undefined);
  assert.ok(problem.candidates.some((candidate) => candidate.includes("(58,34)")));
});

void test("真实运河门事件能按对象引用解析", (t) => {
  if (skipWithoutData(t)) return;
  const door: StationTarget = {
    kind: "event",
    mapId: 210,
    file: "ev_e_0025.json",
    entityId: 4,
  };
  const result = checkReal(planWith([eventStation(door)]));
  assert.ok(
    result.problems.every((problem) => !problem.reason.includes("引用解析不了")),
    result.problems.map((problem) => problem.reason).join("\n"),
  );
});

void test("真实运河门和玛基莎写错对象键时退回并给出真正事件", (t) => {
  if (skipWithoutData(t)) return;
  for (const target of [
    {
      kind: "event" as const,
      mapId: 210,
      file: "ev_e_0025.json",
      entityId: 999,
      name: "トルナ運河の開錠_右扉",
    },
    {
      kind: "event" as const,
      mapId: 232,
      file: "ev_e_0033.json",
      entityId: 999,
      name: "sc_e_0033:マギサと戦闘",
    },
  ]) {
    const result = checkReal(planWith([eventStation(target)]));
    assert.equal(result.ok, false);
    const problem = result.problems.find((candidate) => candidate.reason.includes("引用解析不了"));
    assert.ok(problem !== undefined);
    assert.ok(
      problem.candidates.some(
        (candidate) => candidate.includes("(17,18)") || candidate.includes("(31,12)"),
      ),
      problem.candidates.join("\n"),
    );
  }
});
