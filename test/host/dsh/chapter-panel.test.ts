import assert from "node:assert/strict";
import { mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { after, test } from "node:test";
import {
  CHAPTER_ABANDON_ROUTE,
  CHAPTER_RESUME_ROUTE,
  CHAPTER_ROUTE,
  chapterAbandonRoute,
  chapterResumeRoute,
  chapterRoute,
  readChapterPanel,
  type ChapterPanelView,
} from "../../../src/host/dsh/chapter-panel.ts";
import { preflightRunFile } from "../../../src/host/preflight.ts";
import type { ChapterRunner } from "../../../src/host/dsh/chapter-runner.ts";
import type { ChapterOwner } from "../../../src/host/dsh/gate.ts";
import {
  ChapterPlanStore,
  chapterPlanPath,
  newChapterProgress,
  runFile,
  saveChapterProgress,
  type ChapterPlan,
  type ChapterProgress,
} from "../../../src/runner/index.ts";
import { isRecord } from "../../../src/shared/index.ts";

const temp = await mkdtemp(join(tmpdir(), "ffpr-chapter-panel-"));
after(async () => {
  await rm(temp, { recursive: true, force: true });
});

function makePlan(): ChapterPlan {
  return {
    version: 2,
    chapter: 1,
    goal: "到达测试终点",
    endEvent: { kind: "event", mapId: 10, file: "story.json", entityId: 2 },
    segments: [
      {
        version: 2,
        index: 0,
        section: "出发",
        goal: "读完两段测试剧情",
        prep: { jobs: [], equip: "keep", buy: [], rows: [] },
        stations: [
          {
            index: 0,
            target: {
              kind: "event",
              mapId: 10,
              file: "story.json",
              entityId: 1,
              name: "第一站",
            },
            do: "story",
            why: "推进剧情",
          },
          {
            index: 1,
            target: { kind: "event", mapId: 10, file: "story.json", entityId: 2 },
            do: "story",
          },
        ],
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

function makeProgress(plan: ChapterPlan): ChapterProgress {
  const initial = newChapterProgress(plan, { game: "ff5", now: "2026-11-23T00:00:00.000Z" });
  const segment = initial.segments[0];
  if (segment === undefined) throw new Error("测试进度没有段");
  return {
    ...initial,
    status: "running",
    segments: [
      {
        ...segment,
        stations: segment.stations.map((station, index) => ({
          ...station,
          status: index === 0 ? ("done" as const) : ("current" as const),
          note: index === 0 ? "剧情旗标已写入" : "",
        })),
      },
    ],
  };
}

function fakeRunner(owner: ChapterOwner | null, calls: string[] = []): ChapterRunner {
  return {
    game: "ff5",
    start: () => Promise.resolve(),
    resume: () => {
      calls.push("resume");
      return Promise.resolve({ chapter: 1, text: "已开始续跑第 1 章" });
    },
    abandon: () => {
      calls.push("abandon");
      return Promise.resolve("已交回 AI 重新规划");
    },
    state: () => owner,
    runningChapter: () => (owner?.phase === "running" ? owner.chapter : null),
    disarmGoal: () => undefined,
    abortAgent: () => undefined,
    wait: () => Promise.resolve(),
    dispose: () => Promise.resolve(),
  };
}

async function saveFiles(
  name: string,
  progress: ChapterProgress | null,
): Promise<{ readonly plan: string; readonly progress: string; readonly log: string }> {
  const files = {
    plan: join(temp, `${name}-plan.json`),
    progress: join(temp, `${name}-progress.json`),
    log: join(temp, `${name}-run.jsonl`),
  };
  const plan = makePlan();
  const store = await ChapterPlanStore.load("ff5", files.plan);
  await store.save(plan);
  if (progress !== null) await saveChapterProgress("ff5", progress, files.progress);
  return files;
}

async function readView(
  files: { readonly plan: string; readonly progress: string; readonly log: string },
  runner: ChapterRunner,
): Promise<ChapterPanelView> {
  const route = chapterRoute({
    execute: "sim",
    planPath: files.plan,
    progressPath: files.progress,
    logPath: files.log,
    runner,
  });
  const response = await route.fetch(new Request(`http://localhost${CHAPTER_ROUTE}?game=ff5`));
  assert.equal(response.status, 200);
  const body: unknown = await response.json();
  assert.ok(isRecord(body));
  assert.equal(body.ok, true);
  assert.ok(isRecord(body.view));
  return body.view as unknown as ChapterPanelView;
}

void test("章路由返回计划、每站进度证据和最近运行汇总", async () => {
  const files = await saveFiles("normal", makeProgress(makePlan()));
  const events = [
    {
      at: "2026-11-23T00:00:00.000Z",
      run: "run-normal",
      type: "run.start",
      chapter: 1,
      segment: null,
      section: null,
      station: null,
      note: "到达测试终点",
    },
    {
      at: "2026-11-23T00:01:00.000Z",
      run: "run-normal",
      type: "station.end",
      chapter: 1,
      segment: 0,
      section: "出发",
      station: 0,
      result: "done",
      evidence: ["ScenarioFlag1.101=1"],
      note: "剧情旗标已写入",
    },
  ];
  await writeFile(files.log, `${events.map((event) => JSON.stringify(event)).join("\n")}\n`);
  const view = await readView(files, fakeRunner({ chapter: 1, phase: "running" }));

  assert.equal(view.execute, "sim");
  assert.equal(view.statusText, "执行中");
  const chapter = view.chapter;
  const segment = chapter?.segments[0];
  const first = segment?.stations[0];
  const second = segment?.stations[1];
  const recentRun = view.recentRun;
  assert.equal(chapter?.heading, "第 1 章");
  assert.equal(first?.statusText, "完成");
  assert.deepEqual(first.evidence, ["ScenarioFlag1.101=1"]);
  assert.equal(second?.statusText, "进行中");
  assert.match(recentRun?.lines[0] ?? "", /run-normal/u);
  assert.deepEqual(view.warnings, []);
});

void test("最近运行只读真实日志，不读预跑日志", async () => {
  const deps = await mkdtemp(join(temp, "deps-"));
  const env = { FFPR_DEPS: deps };
  const store = await ChapterPlanStore.load("ff5", chapterPlanPath("ff5", env));
  await store.save(makePlan());
  const line = (run: string): string =>
    `${JSON.stringify({
      at: "2026-11-23T00:00:00.000Z",
      run,
      type: "run.start",
      chapter: 1,
      segment: null,
      section: null,
      station: null,
      note: "到达测试终点",
    })}\n`;
  await writeFile(preflightRunFile("ff5", env), line("run-preflight"));
  const options = { execute: "sim" as const, env, runner: fakeRunner(null) };
  const signal = new AbortController().signal;

  const preflightOnly = await readChapterPanel("ff5", options, signal);
  assert.equal(preflightOnly.recentRun, null);
  await writeFile(runFile("ff5", env), line("run-real"));
  const withRealRun = await readChapterPanel("ff5", options, signal);
  assert.match(withRealRun.recentRun?.lines[0] ?? "", /run-real/u);
  assert.doesNotMatch(withRealRun.recentRun?.lines.join("\n") ?? "", /run-preflight/u);
});

void test("阻塞路由给出原因和接着跑、交回 AI 两种操作", async () => {
  const blocked: ChapterProgress = {
    ...makeProgress(makePlan()),
    status: "blocked",
    blockedText: "测试出口被挡住",
  };
  const files = await saveFiles("blocked", blocked);
  const view = await readView(files, fakeRunner({ chapter: 1, phase: "blocked" }));

  assert.equal(view.statusText, "阻塞，等待修复");
  assert.equal(view.blockedReason, "测试出口被挡住");
  const actions = view.actions;
  assert.equal(actions?.resumeLabel, "接着跑");
  assert.equal(actions.abandonLabel, "交回 AI 重新规划");
  assert.match(actions.abandonConfirm, /确定结束第 1 章/u);
});

void test("进度文件损坏时路由仍返回计划和中文错误", async () => {
  const files = await saveFiles("damaged", null);
  await writeFile(files.progress, "{broken\n");
  const view = await readView(files, fakeRunner(null));

  const station = view.chapter?.segments[0]?.stations[0];
  assert.equal(view.chapter?.goalText, "目标：到达测试终点");
  assert.equal(station?.statusText, "待做");
  assert.ok(view.warnings.some((warning) => warning.includes("读章进度失败")));
  assert.ok(view.warnings.some((warning) => warning.includes("读不懂章进度")));
});

void test("续跑和放弃路由分别调用运行器的 resume 和 abandon", async () => {
  const calls: string[] = [];
  const runner = fakeRunner({ chapter: 1, phase: "blocked" }, calls);
  const resume = chapterResumeRoute({ runnerFor: () => runner });
  const abandon = chapterAbandonRoute({ runnerFor: () => runner });
  assert.equal(resume.path, CHAPTER_RESUME_ROUTE);
  assert.equal(abandon.path, CHAPTER_ABANDON_ROUTE);

  for (const route of [resume, abandon]) {
    const response = await route.fetch(
      new Request(`http://localhost${route.path}`, {
        method: "POST",
        headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ game: "ff5" }),
      }),
    );
    const body: unknown = await response.json();
    assert.ok(isRecord(body));
    assert.equal(body.ok, true);
  }
  assert.deepEqual(calls, ["resume", "abandon"]);
});
