import assert from "node:assert/strict";
import { cp, mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { after, test } from "node:test";
import type { Agent } from "@deepseek-ai/dsh-agent";
import type { GoalView } from "@deepseek-ai/dsh-goal/types";
import { openSimGame, type OpenSimGame } from "../../../src/host/sim-io.ts";
import { loadPreflightStart, preflightRunFile } from "../../../src/host/preflight.ts";
import { ChapterGate } from "../../../src/host/dsh/gate.ts";
import {
  createChapterRunner,
  type ChapterRunner,
  type ChapterRuntime,
  type ChapterRuntimeFactory,
  type GoalServiceLike,
} from "../../../src/host/dsh/chapter-runner.ts";
import type { ExecuteMode } from "../../../src/host/dsh/config.ts";
import { PlanningService } from "../../../src/host/dsh/planning.ts";
import type { ChapterPreflight, PreflightResult } from "../../../src/planner/index.ts";
import {
  ChapterPlanStore,
  readChapterProgress,
  readRunEvents,
  runFile,
  type ChapterPlan,
  type EventReference,
} from "../../../src/runner/index.ts";
import { data, FIXTURE_DEPS as GATE_DEPS, graph } from "../../planner/gate/helpers.ts";

const temp = await mkdtemp(join(tmpdir(), "ffpr-dsh-runner-"));
await cp(GATE_DEPS, temp, { recursive: true });
await rm(join(temp, "run"), { recursive: true, force: true });
const env: NodeJS.ProcessEnv = { FFPR_DEPS: temp, FFPR_GAME_EXPORT: temp };
after(async () => {
  await rm(temp, { recursive: true, force: true });
});

function event(entityId: number): EventReference {
  return { kind: "event", mapId: 501, file: "ev_gate.json", entityId };
}

function makePlan(entityIds: readonly number[], endEntityId = 15): ChapterPlan {
  return {
    version: 2,
    chapter: 1,
    goal: "执行器测试章",
    endEvent: event(endEntityId),
    segments: [
      {
        version: 2,
        index: 0,
        section: "执行器测试",
        goal: "按顺序跑完剧情站",
        prep: { jobs: [], equip: "optimize", buy: [], rows: [] },
        stations: entityIds.map((entityId, index) => ({
          index,
          target: event(entityId),
          do: "story",
        })),
        battle: [],
        bosses: [],
        turnBack: [],
      },
    ],
    growth: [],
    fallback: {
      retries: 0,
      bossLost: { levels: 1, where: null, tries: 1 },
      skipOptional: true,
      healBelowPct: 30,
    },
  };
}

async function openFakeGame(): Promise<OpenSimGame> {
  // Deterministic: the invented party has no characterId, so a random battle cannot level up.
  return await openSimGame({ game: "ff5", data, graph, env, encounters: 0 });
}

function simRuntime(opened: OpenSimGame): () => Promise<ChapterRuntime> {
  return () =>
    Promise.resolve({
      io: opened.io,
      data,
      graph,
    });
}

async function savePlan(name: string, plan: ChapterPlan): Promise<void> {
  const store = await ChapterPlanStore.load("ff5", join(temp, `${name}-plan.json`));
  await store.save(plan);
}

function runnerFor(
  name: string,
  gate: ChapterGate,
  runtime: ChapterRuntimeFactory,
  warn: string[] = [],
  execute: ExecuteMode = "sim",
): ChapterRunner {
  return createChapterRunner({
    game: "ff5",
    gate,
    execute,
    env,
    planPath: join(temp, `${name}-plan.json`),
    progressPath: join(temp, `${name}-progress.json`),
    runtime,
    warn: (message) => warn.push(message),
  });
}

function passedPreflight(): ChapterPreflight {
  const result: PreflightResult = {
    ok: true,
    stations: [],
    goal: { status: "met", detail: "测试章目标已核对" },
    problems: [],
    warnings: [],
    timeout: false,
    durationMs: 0,
  };
  return { run: () => Promise.resolve(result) };
}

function planningFor(
  gate: ChapterGate,
  handoff: { start: (...args: never[]) => Promise<void> } | undefined,
  name: string,
): PlanningService {
  return new PlanningService({
    game: "ff5",
    gate,
    execute: "sim",
    env,
    planPath: join(temp, `${name}-plan.json`),
    progressPath: join(temp, `${name}-progress.json`),
    preflight: () => passedPreflight(),
    ...(handoff === undefined ? {} : { handoff }),
  });
}

interface FakeAgent {
  readonly agent: Agent;
  readonly followups: string[];
}

function fakeAgent(): FakeAgent {
  const followups: string[] = [];
  const agent = {
    id: "test-agent",
    options: { provider: "deepseek", model: "deepseek-flash" },
    followup: (message: { readonly content: readonly { readonly type: string }[] }) => {
      const text = message.content.find((block) => block.type === "text");
      followups.push(text === undefined ? "" : JSON.stringify(text));
    },
  } as unknown as Agent;
  return { agent, followups };
}

function goalView(): GoalView {
  return {
    id: "goal-1" as GoalView["id"],
    revision: 3,
    objective: "跑完第 1 章",
    phase: "active",
    maxGoalRounds: 10,
    roundsStarted: 1,
    createdAt: 0,
    updatedAt: 0,
    activation: "armed",
  };
}

interface RecordingGoals extends GoalServiceLike {
  readonly disarmed: Agent[];
  readonly resumed: Agent[];
}

function recordingGoals(): RecordingGoals {
  const view = goalView();
  const disarmed: Agent[] = [];
  const resumed: Agent[] = [];
  return {
    disarmed,
    resumed,
    get: () => view,
    disarm: (agent) => {
      disarmed.push(agent);
      return { ...view, activation: "disarmed" };
    },
    resume: (agent) => {
      resumed.push(agent);
      return view;
    },
  };
}

void test("提交通过后自动开跑，跑完进度是完成，目标续轮被停又恢复", async () => {
  const opened = await openFakeGame();
  const gate = new ChapterGate();
  const goals = recordingGoals();
  const withGoals = createChapterRunner({
    game: "ff5",
    gate,
    execute: "sim",
    env,
    planPath: join(temp, "done-plan.json"),
    progressPath: join(temp, "done-progress.json"),
    runtime: simRuntime(opened),
    goals: () => goals,
  });
  const fake = fakeAgent();
  const planning = planningFor(gate, withGoals, "done");

  const outcome = await planning.submit(makePlan([15]), undefined, fake.agent);
  assert.equal(outcome.accepted, true, outcome.text);
  await withGoals.wait();

  const progress = await readChapterProgress("ff5", join(temp, "done-progress.json"));
  assert.ok(progress);
  assert.equal(progress.status, "done");
  assert.equal(gate.current(), null);
  assert.equal(withGoals.runningChapter(), null);
  assert.equal(goals.disarmed.length, 1);
  assert.equal(goals.resumed.length, 1);
  assert.equal(fake.followups.length, 1);
  assert.match(fake.followups[0] ?? "", /请规划第 2 章/u);
});

void test("中途阻塞后 resume 从进度文件接着同一份计划跑完", async () => {
  const opened = await openFakeGame();
  const gate = new ChapterGate();
  const base = opened.io;
  // A transient "entities" read failure at station 2 after the first story flag is set. This is
  // the fake-game version of the live read failures that leave a chapter waiting for repair.
  let failedOnce = false;
  const flaky = (): Promise<ChapterRuntime> =>
    Promise.resolve({
      io: {
        ...base,
        send: async (op, fields, waitMs) => {
          // Station 1 sets the story flag; the next key press belongs to station 2 and fails
          // once, leaving the chapter waiting for repair.
          if (!failedOnce && op === "keys" && opened.state.snapshot().flags.length > 0) {
            failedOnce = true;
            throw new Error("模拟按键暂时失败");
          }
          return await base.send(op, fields, waitMs);
        },
      },
      data,
      graph,
    });
  const runner = runnerFor("resume", gate, flaky);
  const plan = makePlan([15, 1]);
  await savePlan("resume", plan);

  await runner.start(plan, { agent: fakeAgent().agent });
  await runner.wait();
  const blocked = await readChapterProgress("ff5", join(temp, "resume-progress.json"));
  assert.ok(blocked);
  assert.equal(blocked.status, "blocked");
  assert.deepEqual(gate.current(), { chapter: 1, phase: "blocked" });
  assert.equal(blocked.segments[0]?.stations[1]?.status, "failed");

  const resumed = await runner.resume(new AbortController().signal);
  assert.equal(resumed.chapter, 1);
  await runner.wait();

  const done = await readChapterProgress("ff5", join(temp, "resume-progress.json"));
  assert.ok(done);
  assert.equal(done.status, "done", done.blockedText);
  assert.equal(done.segments[0]?.stations[1]?.status, "done");
  assert.equal(gate.current(), null);
});

void test("abandon 把章标成已中止并交回规划权，AI 可以重新提交", async () => {
  const opened = await openFakeGame();
  const gate = new ChapterGate();
  const runner = runnerFor("abandon", gate, simRuntime(opened));
  const plan = makePlan([2]);
  await savePlan("abandon", plan);
  await runner.start(plan);
  await runner.wait();
  assert.deepEqual(gate.current(), { chapter: 1, phase: "blocked" });

  const text = await runner.abandon(new AbortController().signal);
  assert.match(text, /可以重新提交/u);
  const progress = await readChapterProgress("ff5", join(temp, "abandon-progress.json"));
  assert.ok(progress);
  assert.equal(progress.status, "aborted");
  assert.equal(gate.current(), null);

  const planning = planningFor(gate, undefined, "abandon");
  const outcome = await planning.submit(makePlan([15]));
  assert.equal(outcome.accepted, true, outcome.text);
  assert.deepEqual(gate.current(), { chapter: 1, phase: "waiting" });
});

void test("卸载时中止后台执行并等它收尾，不留僵尸 Promise", async () => {
  const opened = await openFakeGame();
  const gate = new ChapterGate();
  let started = (): void => undefined;
  const began = new Promise<void>((resolve) => {
    started = resolve;
  });
  const runner = runnerFor("dispose", gate, async ({ signal }) => {
    started();
    await new Promise<never>((_resolve, reject) => {
      signal.addEventListener(
        "abort",
        () => {
          reject(new Error("回调收到中止"));
        },
        { once: true },
      );
    });
    return await Promise.resolve({ io: opened.io, data, graph });
  });
  await runner.start(makePlan([15]));
  await began;
  await assert.rejects(runner.start(makePlan([15])), /同一游戏同时只跑一章/u);
  assert.equal(runner.runningChapter(), 1);

  await runner.dispose();
  assert.equal(runner.state(), null);
  assert.equal(runner.runningChapter(), null);
  await runner.wait();
  const progress = await readChapterProgress("ff5", join(temp, "dispose-progress.json"));
  assert.ok(progress);
  assert.equal(progress.status, "aborted");
  await assert.rejects(runner.start(makePlan([15])), /已经卸载/u);
});

void test("阻塞时状态是等修复，不会被当成完成放行", async () => {
  const opened = await openFakeGame();
  const gate = new ChapterGate();
  const runner = runnerFor("blocked", gate, simRuntime(opened), []);
  await savePlan("blocked", makePlan([2]));
  await runner.start(makePlan([2]));
  await runner.wait();
  assert.deepEqual(runner.state(), { chapter: 1, phase: "blocked" });
  const progress = await readChapterProgress("ff5", join(temp, "blocked-progress.json"));
  assert.ok(progress);
  assert.equal(progress.status, "blocked");
  assert.match(progress.blockedText ?? "", /剧情接|事件/u);
});

async function depsCopy(): Promise<NodeJS.ProcessEnv> {
  const root = await mkdtemp(join(temp, "deps-"));
  await cp(GATE_DEPS, root, { recursive: true });
  await rm(join(root, "run"), { recursive: true, force: true });
  return { FFPR_DEPS: root, FFPR_GAME_EXPORT: root };
}

function unusedAssembly(counter: { sim: number; live: number }): {
  sim: ChapterRuntimeFactory;
  live: ChapterRuntimeFactory;
} {
  const fail = (mode: "sim" | "live"): Promise<ChapterRuntime> => {
    counter[mode] += 1;
    return Promise.reject(new Error(`execute 不该组装 ${mode} IO`));
  };
  return {
    sim: () => fail("sim"),
    live: () => fail("live"),
  };
}

void test("execute=none 时 start 直接拒绝，不组装任何 IO", async () => {
  const counter = { sim: 0, live: 0 };
  const runner = createChapterRunner({
    game: "ff5",
    gate: new ChapterGate(),
    execute: "none",
    env,
    planPath: join(temp, "none-plan.json"),
    progressPath: join(temp, "none-progress.json"),
    assembly: unusedAssembly(counter),
  });
  await assert.rejects(runner.start(makePlan([15])), /execute=none/u);
  assert.deepEqual(counter, { sim: 0, live: 0 });
  assert.equal(await readChapterProgress("ff5", join(temp, "none-progress.json")), null);
});

void test("execute=sim 用假游戏跑完并写出终局快照，下一章预跑能读到", async () => {
  const simEnv = await depsCopy();
  const runner = createChapterRunner({
    game: "ff5",
    gate: new ChapterGate(),
    execute: "sim",
    env: simEnv,
    planPath: join(temp, "sim-plan.json"),
    progressPath: join(temp, "sim-progress.json"),
  });
  await runner.start(makePlan([15]));
  await runner.wait();

  const progress = await readChapterProgress("ff5", join(temp, "sim-progress.json"));
  assert.ok(progress);
  assert.equal(progress.status, "done", progress.blockedText);
  const next = await loadPreflightStart({ game: "ff5", chapter: 2, data, env: simEnv });
  assert.equal(next.kind, "snapshot");
  assert.match(next.label, /第 1 章预跑的终局状态/u);
  assert.ok((await readRunEvents(preflightRunFile("ff5", simEnv))).length > 0);
  assert.deepEqual(await readRunEvents(runFile("ff5", simEnv)), []);
});

void test("execute=live 才选真机组装，execute=sim 不碰真机组装", async () => {
  const counter = { sim: 0, live: 0 };
  const opened = await openFakeGame();
  const runner = createChapterRunner({
    game: "ff5",
    gate: new ChapterGate(),
    execute: "live",
    env,
    planPath: join(temp, "live-plan.json"),
    progressPath: join(temp, "live-progress.json"),
    assembly: {
      ...unusedAssembly(counter),
      live: () => {
        counter.live += 1;
        return Promise.resolve({ io: opened.io, data, graph });
      },
    },
  });
  await runner.start(makePlan([15]));
  await runner.wait();
  assert.equal(counter.live, 1);
  assert.equal(counter.sim, 0);
  const progress = await readChapterProgress("ff5", join(temp, "live-progress.json"));
  assert.ok(progress);
  assert.equal(progress.status, "done", progress.blockedText);
});
