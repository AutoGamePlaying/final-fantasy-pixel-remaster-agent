import assert from "node:assert/strict";
import { mkdir, mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { after, test } from "node:test";
import {
  chapterEndStatePath,
  latestChapterEndNumber,
  loadPreflightStart,
  preflightRunFile,
  SimChapterPreflight,
} from "../../src/host/preflight.ts";
import {
  readRunEvents,
  runFile,
  type ChapterPlan,
  type EventReference,
} from "../../src/runner/index.ts";
import { data, FIXTURE_DEPS as GATE_DEPS, graph } from "../planner/gate/helpers.ts";

const temp = await mkdtemp(join(tmpdir(), "ffpr-preflight-"));
after(async () => {
  await rm(temp, { recursive: true, force: true });
});
await mkdir(join(temp, "sim"), { recursive: true });
await writeFile(
  join(temp, "sim", "ff5-start.json"),
  await readFile(join(GATE_DEPS, "sim", "ff5-start.json"), "utf8"),
);
const env: NodeJS.ProcessEnv = { FFPR_DEPS: temp };

function event(entityId: number): EventReference {
  return { kind: "event", mapId: 501, file: "ev_gate.json", entityId };
}

function plan(stationEntityId: number): ChapterPlan {
  return {
    version: 2,
    chapter: 1,
    goal: "预跑测试章",
    endEvent: event(15),
    segments: [
      {
        version: 2,
        index: 0,
        section: "预跑",
        goal: "走到预跑剧情",
        prep: { jobs: [], equip: "optimize", buy: [], rows: [] },
        stations: [{ index: 0, target: event(stationEntityId), do: "story" }],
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

void test("完整计划在假游戏里跑完，章目标核对通过并保存终局状态", async () => {
  const preflight = new SimChapterPreflight({ game: "ff5", data, graph, env });
  const start = await loadPreflightStart({ game: "ff5", chapter: 1, data, env });
  assert.equal(start.kind, "new-game");
  const result = await preflight.run({ plan: plan(15), start, timeoutMs: 30_000 });
  assert.equal(result.ok, true, result.problems.join("\n"));
  assert.equal(result.goal.status, "met", result.goal.detail);
  assert.deepEqual(result.problems, []);
  assert.equal(result.stations.length, 1);
  assert.equal(result.stations[0]?.result, "done");

  const snapshot = await loadPreflightStart({ game: "ff5", chapter: 2, data, env });
  assert.equal(snapshot.kind, "snapshot");
  assert.match(snapshot.label, /第 1 章/u);
  assert.equal(chapterEndStatePath("ff5", 1, env).startsWith(temp), true);
  assert.equal(await latestChapterEndNumber("ff5", env), 1);
  assert.ok((await readRunEvents(preflightRunFile("ff5", env))).length > 0);
  assert.deepEqual(await readRunEvents(runFile("ff5", env)), []);
});

void test("漏了必经剧情站时预跑退回，问题里带站号和原因", async () => {
  const preflight = new SimChapterPreflight({ game: "ff5", data, graph, env });
  const start = await loadPreflightStart({ game: "ff5", chapter: 1, data, env });
  const result = await preflight.run({ plan: plan(2), start, timeoutMs: 30_000 });
  assert.equal(result.ok, false);
  const stationProblem = result.problems.find((problem) => problem.includes("第 1 段第 1 站"));
  assert.ok(stationProblem, result.problems.join("\n"));
  assert.match(stationProblem, /剧情接|事件/u);
  assert.ok(stationProblem.length > "第 1 段第 1 站".length);
  assert.equal(result.goal.status, "unmet", result.goal.detail);
  assert.match(result.goal.detail, /未置位/u);
  assert.doesNotMatch(result.goal.detail, /没有返回|读不出/u);
});

void test("没有上一章快照时照实报缺状态，不拿新游戏凑", async () => {
  const fresh = await mkdtemp(join(tmpdir(), "ffpr-preflight-missing-"));
  try {
    const missingEnv: NodeJS.ProcessEnv = { FFPR_DEPS: fresh };
    await assert.rejects(
      loadPreflightStart({ game: "ff5", chapter: 2, data, env: missingEnv }),
      /缺上一章（第 1 章）的假游戏状态，无法预跑/u,
    );
  } finally {
    await rm(fresh, { recursive: true, force: true });
  }
});
