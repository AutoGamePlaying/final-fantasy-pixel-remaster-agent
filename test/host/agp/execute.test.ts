/**
 * In-process JSON-RPC tests for AGP `--execute none|sim|live` and the `run_chapter_step` tool
 * using `io/sim` and invented fixtures from `test/fixtures/planner/gate/deps`.
 */

import assert from "node:assert/strict";
import { cp, mkdtemp, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { after, test } from "node:test";
import {
  AGP_METHODS,
  createAgpDispatcher,
  createAgpGameModule,
  JSONRPC_ERROR_CODES,
  RUN_CHAPTER_STEP_TIMEOUT_MS,
  RUN_CHAPTER_STEP_TOOL_NAME,
  type AgpLineDispatcher,
  type ChapterStepValue,
  type JsonRpcResponse,
  type SessionEndResult,
  type ToolsCallResult,
  type ToolsListResult,
} from "../../../src/host/agp/index.ts";
import { loadPreflightStart, preflightRunFile } from "../../../src/host/preflight.ts";
import { openSimGame } from "../../../src/host/sim-io.ts";
import {
  chapterPlanPath,
  ChapterPlanStore,
  chapterProgressPath,
  readChapterProgress,
  readRunEvents,
  runFile,
  type ChapterPlan,
  type EventReference,
  type SegmentPlan,
} from "../../../src/runner/index.ts";
import { data, FIXTURE_DEPS, graph } from "../../planner/gate/helpers.ts";

const tempRoot = await mkdtemp(join(tmpdir(), "ffpr-agp-exec-"));
after(async () => {
  await rm(tempRoot, { recursive: true, force: true });
});

async function makeDepsEnv(): Promise<NodeJS.ProcessEnv> {
  const dir = await mkdtemp(join(tempRoot, "deps-"));
  await cp(FIXTURE_DEPS, dir, { recursive: true });
  await rm(join(dir, "run"), { recursive: true, force: true });
  return { FFPR_DEPS: dir, FFPR_GAME_EXPORT: dir };
}

function eventRef(entityId: number): EventReference {
  return { kind: "event", mapId: 501, file: "ev_gate.json", entityId };
}

function makeTwoSegmentPlan(): ChapterPlan {
  const seg0: SegmentPlan = {
    version: 2,
    index: 0,
    section: "收集宝箱",
    goal: "打开两个测试宝箱",
    prep: { jobs: [], equip: "optimize", buy: [], rows: [] },
    stations: [
      {
        index: 0,
        target: { kind: "chest", mapId: 501, flagId: 11, name: "药水宝箱" },
        do: "open",
      },
      {
        index: 1,
        target: { kind: "chest", mapId: 501, flagId: 16, name: "解毒宝箱" },
        do: "open",
      },
    ],
    battle: [],
    bosses: [],
    turnBack: [],
  };
  const seg1: SegmentPlan = {
    version: 2,
    index: 1,
    section: "收尾剧情",
    goal: "触发终局剧情",
    prep: { jobs: [], equip: "optimize", buy: [], rows: [] },
    stations: [
      {
        index: 0,
        target: { ...eventRef(15), name: "预跑剧情" },
        do: "story",
      },
    ],
    battle: [],
    bosses: [],
    turnBack: [],
  };
  return {
    version: 2,
    chapter: 1,
    goal: "AGP 分步执行测试章",
    endEvent: eventRef(15),
    segments: [seg0, seg1],
    growth: [],
    fallback: {
      retries: 0,
      bossLost: { levels: 1, where: null, tries: 1 },
      skipOptional: true,
      healBelowPct: 30,
    },
  };
}

function makeBlockedPlan(): ChapterPlan {
  return {
    version: 2,
    chapter: 1,
    goal: "会卡住的测试章",
    endEvent: eventRef(15),
    segments: [
      {
        version: 2,
        index: 0,
        section: "缺前置旗标",
        goal: "尝试直接触发缺少前提的剧情",
        prep: { jobs: [], equip: "optimize", buy: [], rows: [] },
        stations: [{ index: 0, target: eventRef(2), do: "story" }],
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

async function saveApprovedPlan(env: NodeJS.ProcessEnv, plan: ChapterPlan): Promise<void> {
  const store = await ChapterPlanStore.load("ff5", chapterPlanPath("ff5", env));
  await store.save(plan);
}

async function rpc(
  dispatch: AgpLineDispatcher,
  id: number,
  method: string,
  params: Record<string, unknown> = {},
): Promise<JsonRpcResponse> {
  return await dispatch(JSON.stringify({ jsonrpc: "2.0", id, method, params }));
}

function assertSuccess(response: JsonRpcResponse): unknown {
  assert.ok("result" in response, `期望成功回复，收到错误：${JSON.stringify(response)}`);
  return response.result;
}

function extractStepValue(result: ToolsCallResult): ChapterStepValue {
  const jsonBlock = result.output.content.find((block) => block.type === "json");
  assert.ok(jsonBlock !== undefined, "缺少 json 内容项");
  const textBlock = result.output.content.find((block) => block.type === "text");
  assert.ok(textBlock !== undefined, "缺少 text 内容项");
  const value = jsonBlock.value as ChapterStepValue;
  assert.equal(textBlock.text, value.summary);
  return value;
}

async function initDispatcher(dispatch: AgpLineDispatcher): Promise<void> {
  assertSuccess(
    await rpc(dispatch, 1, AGP_METHODS.initialize, {
      protocol_version: "1.0",
      client_name: "agp-test",
      client_version: "0.1.0",
    }),
  );
}

void test("--execute none 不暴露 run_chapter_step，--execute sim/live 暴露且符合约定", async () => {
  const env = await makeDepsEnv();

  const noneModule = createAgpGameModule({ game: "ff5", execute: "none", env });
  const noneDispatch = createAgpDispatcher(noneModule);
  await initDispatcher(noneDispatch);
  const noneList = assertSuccess(
    await rpc(noneDispatch, 2, AGP_METHODS.toolsList),
  ) as ToolsListResult;
  assert.equal(
    noneList.tools.some((tool) => tool.name === RUN_CHAPTER_STEP_TOOL_NAME),
    false,
  );
  const unknownCall = await rpc(noneDispatch, 3, AGP_METHODS.toolsCall, {
    name: RUN_CHAPTER_STEP_TOOL_NAME,
    args: {},
    run_id: "run-none",
  });
  assert.ok("error" in unknownCall);
  assert.equal(unknownCall.error.code, JSONRPC_ERROR_CODES.invalidParams);

  for (const mode of ["sim", "live"] as const) {
    const mod = createAgpGameModule({ game: "ff5", execute: mode, env });
    const dispatch = createAgpDispatcher(mod);
    await initDispatcher(dispatch);
    const listed = assertSuccess(await rpc(dispatch, 2, AGP_METHODS.toolsList)) as ToolsListResult;
    const stepTool = listed.tools.find((tool) => tool.name === RUN_CHAPTER_STEP_TOOL_NAME);
    assert.ok(stepTool !== undefined, `${mode} 模式缺少 run_chapter_step`);
    assert.equal(stepTool.category, "action");
    assert.equal(stepTool.side_effects, true);
    assert.equal(stepTool.timeout_ms, RUN_CHAPTER_STEP_TIMEOUT_MS);
    assert.deepEqual(stepTool.parameters, {
      type: "object",
      properties: {},
      additionalProperties: false,
    });

    const badArgs = await rpc(dispatch, 3, AGP_METHODS.toolsCall, {
      name: RUN_CHAPTER_STEP_TOOL_NAME,
      args: { extra: 1 },
      run_id: `run-${mode}`,
    });
    assert.ok("error" in badArgs);
    assert.equal(badArgs.error.code, JSONRPC_ERROR_CODES.invalidParams);
    await mod.dispose();
  }
});

void test("没有通过检查的计划时 run_chapter_step 返回 blocked，session/end 报告 blocked=1", async () => {
  const env = await makeDepsEnv();
  const mod = createAgpGameModule({ game: "ff5", execute: "sim", env });
  const dispatch = createAgpDispatcher(mod);
  await initDispatcher(dispatch);
  assertSuccess(
    await rpc(dispatch, 2, AGP_METHODS.sessionStart, {
      session: { run_id: "run-no-plan", start_save: null },
    }),
  );

  const call = assertSuccess(
    await rpc(dispatch, 3, AGP_METHODS.toolsCall, {
      name: RUN_CHAPTER_STEP_TOOL_NAME,
      args: {},
      run_id: "run-no-plan",
    }),
  ) as ToolsCallResult;
  assert.equal(call.output.is_error, false);
  const value = extractStepValue(call);
  assert.equal(value.state, "blocked");
  assert.equal(value.summary, "没有通过检查的计划");
  assert.equal(value.reason, "没有通过检查的计划");
  assert.equal(value.segment, null);
  assert.equal(value.station, null);

  const ended = assertSuccess(await rpc(dispatch, 4, AGP_METHODS.sessionEnd)) as SessionEndResult;
  assert.deepEqual(ended.report, {
    goal_met: false,
    summary: "没有通过检查的计划",
    metrics: {
      submissions: 0,
      rejections: 0,
      accepted: 0,
      stations_done: 0,
      stations_total: 0,
      segments_done: 0,
      blocked: 1,
    },
  });
  await mod.dispose();
});

void test("存好小计划后反复调用 run_chapter_step 逐站执行到 done，重复调用保持终态", async () => {
  const env = await makeDepsEnv();
  const plan = makeTwoSegmentPlan();
  await saveApprovedPlan(env, plan);

  const mod = createAgpGameModule({ game: "ff5", execute: "sim", env });
  const dispatch = createAgpDispatcher(mod);
  await initDispatcher(dispatch);
  assertSuccess(
    await rpc(dispatch, 2, AGP_METHODS.sessionStart, {
      session: { run_id: "run-full", start_save: null },
    }),
  );

  const step1 = assertSuccess(
    await rpc(dispatch, 3, AGP_METHODS.toolsCall, {
      name: RUN_CHAPTER_STEP_TOOL_NAME,
      args: {},
      run_id: "run-full",
    }),
  ) as ToolsCallResult;
  assert.equal(step1.output.is_error, false);
  const v1 = extractStepValue(step1);
  assert.equal(v1.state, "running");
  assert.equal(v1.segment, 0);
  assert.equal(v1.station, 0);
  assert.equal(v1.status, "done");
  assert.ok(v1.note.length > 0);

  const step2 = assertSuccess(
    await rpc(dispatch, 4, AGP_METHODS.toolsCall, {
      name: RUN_CHAPTER_STEP_TOOL_NAME,
      args: {},
      run_id: "run-full",
    }),
  ) as ToolsCallResult;
  assert.equal(step2.output.is_error, false);
  const v2 = extractStepValue(step2);
  assert.equal(v2.state, "running");
  assert.equal(v2.segment, 0);
  assert.equal(v2.station, 1);
  assert.equal(v2.status, "done");

  const step3 = assertSuccess(
    await rpc(dispatch, 5, AGP_METHODS.toolsCall, {
      name: RUN_CHAPTER_STEP_TOOL_NAME,
      args: {},
      run_id: "run-full",
    }),
  ) as ToolsCallResult;
  assert.equal(step3.output.is_error, false);
  const v3 = extractStepValue(step3);
  assert.equal(v3.state, "done");
  assert.equal(v3.segment, 1);
  assert.equal(v3.station, 0);
  assert.equal(v3.status, "done");
  assert.match(v3.summary, /已完成/u);

  // Calling again after completion returns the exact same terminal value.
  const repeat = assertSuccess(
    await rpc(dispatch, 6, AGP_METHODS.toolsCall, {
      name: RUN_CHAPTER_STEP_TOOL_NAME,
      args: {},
      run_id: "run-full",
    }),
  ) as ToolsCallResult;
  assert.equal(repeat.output.is_error, false);
  assert.deepEqual(extractStepValue(repeat), v3);

  const ended = assertSuccess(await rpc(dispatch, 7, AGP_METHODS.sessionEnd)) as SessionEndResult;
  assert.ok(ended.report !== undefined);
  assert.equal(ended.report.goal_met, true);
  assert.deepEqual(ended.report.metrics, {
    submissions: 0,
    rejections: 0,
    accepted: 0,
    stations_done: 3,
    stations_total: 3,
    segments_done: 2,
    blocked: 0,
  });

  // Sim mode writes preflight log (not live run log) and refreshes chapter end snapshot.
  assert.ok((await readRunEvents(preflightRunFile("ff5", env))).length > 0);
  assert.deepEqual(await readRunEvents(runFile("ff5", env)), []);
  const nextStart = await loadPreflightStart({ game: "ff5", chapter: 2, data, env });
  assert.equal(nextStart.kind, "snapshot");
  await mod.dispose();
});

void test("章已完成时 from 让执行从指定站重跑（真机重开读档后补完章尾）", async () => {
  const env = await makeDepsEnv();
  const plan = makeTwoSegmentPlan();
  await saveApprovedPlan(env, plan);

  const callStep = async (
    dispatch: ReturnType<typeof createAgpDispatcher>,
    id: number,
    runId: string,
  ): Promise<ReturnType<typeof extractStepValue>> =>
    extractStepValue(
      assertSuccess(
        await rpc(dispatch, id, AGP_METHODS.toolsCall, {
          name: RUN_CHAPTER_STEP_TOOL_NAME,
          args: {},
          run_id: runId,
        }),
      ) as ToolsCallResult,
    );

  // First run the whole chapter to done.
  const first = createAgpGameModule({ game: "ff5", execute: "sim", env });
  const firstDispatch = createAgpDispatcher(first);
  await initDispatcher(firstDispatch);
  assertSuccess(
    await rpc(firstDispatch, 2, AGP_METHODS.sessionStart, {
      session: { run_id: "run-first", start_save: null },
    }),
  );
  let value = await callStep(firstDispatch, 3, "run-first");
  for (let id = 4; value.state === "running" && id < 10; id += 1) {
    value = await callStep(firstDispatch, id, "run-first");
  }
  assert.equal(value.state, "done");
  await rpc(firstDispatch, 20, AGP_METHODS.sessionEnd);
  await first.dispose();

  // Without from, a finished chapter answers done at once.
  const plain = createAgpGameModule({ game: "ff5", execute: "sim", env });
  const plainDispatch = createAgpDispatcher(plain);
  await initDispatcher(plainDispatch);
  assertSuccess(
    await rpc(plainDispatch, 2, AGP_METHODS.sessionStart, {
      session: { run_id: "run-plain", start_save: null },
    }),
  );
  const finished = await callStep(plainDispatch, 3, "run-plain");
  assert.equal(finished.state, "done");
  assert.equal(finished.station, null);
  await rpc(plainDispatch, 4, AGP_METHODS.sessionEnd);
  await plain.dispose();

  // With from = segment 2 station 1 (0-based 1:0) the last station runs again.
  const again = createAgpGameModule({
    game: "ff5",
    execute: "sim",
    env,
    from: { segment: 1, station: 0 },
  });
  const againDispatch = createAgpDispatcher(again);
  await initDispatcher(againDispatch);
  assertSuccess(
    await rpc(againDispatch, 2, AGP_METHODS.sessionStart, {
      session: { run_id: "run-again", start_save: null },
    }),
  );
  const rerun = await callStep(againDispatch, 3, "run-again");
  assert.equal(rerun.state, "done");
  assert.equal(rerun.segment, 1);
  assert.equal(rerun.station, 0);
  assert.equal(rerun.status, "done");
  await rpc(againDispatch, 4, AGP_METHODS.sessionEnd);
  await again.dispose();
});

void test("中途 session/end 后，同实例新会话与新模块实例都从下一站续跑直到 done", async () => {
  const env = await makeDepsEnv();
  await saveApprovedPlan(env, makeTwoSegmentPlan());

  const mod1 = createAgpGameModule({ game: "ff5", execute: "sim", env });
  const dispatch1 = createAgpDispatcher(mod1);
  await initDispatcher(dispatch1);

  // Session 1: run only station (0, 0), then end session.
  assertSuccess(
    await rpc(dispatch1, 2, AGP_METHODS.sessionStart, {
      session: { run_id: "run-part-1", start_save: null },
    }),
  );
  const s1 = extractStepValue(
    assertSuccess(
      await rpc(dispatch1, 3, AGP_METHODS.toolsCall, {
        name: RUN_CHAPTER_STEP_TOOL_NAME,
        args: {},
        run_id: "run-part-1",
      }),
    ) as ToolsCallResult,
  );
  assert.equal(s1.state, "running");
  assert.equal(s1.segment, 0);
  assert.equal(s1.station, 0);

  const end1 = assertSuccess(await rpc(dispatch1, 4, AGP_METHODS.sessionEnd)) as SessionEndResult;
  assert.ok(end1.report !== undefined);
  assert.equal(end1.report.goal_met, false);
  assert.deepEqual(end1.report.metrics, {
    submissions: 0,
    rejections: 0,
    accepted: 0,
    stations_done: 1,
    stations_total: 3,
    segments_done: 0,
    blocked: 0,
  });

  const midProgress = await readChapterProgress("ff5", chapterProgressPath("ff5", env));
  assert.ok(midProgress);
  assert.equal(midProgress.status, "aborted");
  assert.equal(midProgress.segments[0]?.stations[0]?.status, "done");
  assert.equal(midProgress.segments[0].stations[1]?.status, "pending");
  assert.equal(midProgress.segments[1]?.stations[0]?.status, "pending");

  // Session 2 on the same module instance: resumes from (0, 1) and stops before segment 1.
  assertSuccess(
    await rpc(dispatch1, 5, AGP_METHODS.sessionStart, {
      session: { run_id: "run-part-2", start_save: null },
    }),
  );
  const s2 = extractStepValue(
    assertSuccess(
      await rpc(dispatch1, 6, AGP_METHODS.toolsCall, {
        name: RUN_CHAPTER_STEP_TOOL_NAME,
        args: {},
        run_id: "run-part-2",
      }),
    ) as ToolsCallResult,
  );
  assert.equal(s2.state, "running");
  assert.equal(s2.segment, 0);
  assert.equal(s2.station, 1);

  const end2 = assertSuccess(await rpc(dispatch1, 7, AGP_METHODS.sessionEnd)) as SessionEndResult;
  assert.ok(end2.report !== undefined);
  assert.equal(end2.report.goal_met, false);
  assert.equal(end2.report.metrics.stations_done, 2);
  assert.equal(end2.report.metrics.segments_done, 1);
  assert.equal(end2.report.metrics.blocked, 0);
  await mod1.dispose();

  // Session 3 on a brand new module instance: resumes from (1, 0) and finishes the chapter.
  const mod2 = createAgpGameModule({ game: "ff5", execute: "sim", env });
  const dispatch2 = createAgpDispatcher(mod2);
  await initDispatcher(dispatch2);
  assertSuccess(
    await rpc(dispatch2, 2, AGP_METHODS.sessionStart, {
      session: { run_id: "run-part-3", start_save: null },
    }),
  );
  const s3 = extractStepValue(
    assertSuccess(
      await rpc(dispatch2, 3, AGP_METHODS.toolsCall, {
        name: RUN_CHAPTER_STEP_TOOL_NAME,
        args: {},
        run_id: "run-part-3",
      }),
    ) as ToolsCallResult,
  );
  assert.equal(s3.state, "done");
  assert.equal(s3.segment, 1);
  assert.equal(s3.station, 0);

  const end3 = assertSuccess(await rpc(dispatch2, 4, AGP_METHODS.sessionEnd)) as SessionEndResult;
  assert.ok(end3.report !== undefined);
  assert.equal(end3.report.goal_met, true);
  assert.deepEqual(end3.report.metrics, {
    submissions: 0,
    rejections: 0,
    accepted: 0,
    stations_done: 3,
    stations_total: 3,
    segments_done: 2,
    blocked: 0,
  });
  await mod2.dispose();
});

void test("站卡住时返回 is_error=false 与 blocked 和原因，意外异常返回 is_error=true 与 failed", async () => {
  const env = await makeDepsEnv();
  await saveApprovedPlan(env, makeBlockedPlan());

  const mod = createAgpGameModule({ game: "ff5", execute: "sim", env });
  const dispatch = createAgpDispatcher(mod);
  await initDispatcher(dispatch);
  assertSuccess(
    await rpc(dispatch, 2, AGP_METHODS.sessionStart, {
      session: { run_id: "run-blocked", start_save: null },
    }),
  );

  const blockedCall = assertSuccess(
    await rpc(dispatch, 3, AGP_METHODS.toolsCall, {
      name: RUN_CHAPTER_STEP_TOOL_NAME,
      args: {},
      run_id: "run-blocked",
    }),
  ) as ToolsCallResult;
  assert.equal(blockedCall.output.is_error, false);
  const blockedValue = extractStepValue(blockedCall);
  assert.equal(blockedValue.state, "blocked");
  assert.equal(blockedValue.segment, 0);
  assert.equal(blockedValue.station, 0);
  assert.ok(typeof blockedValue.reason === "string" && blockedValue.reason.length > 0);
  assert.match(blockedValue.reason, /剧情接|事件/u);

  const endedBlocked = assertSuccess(
    await rpc(dispatch, 4, AGP_METHODS.sessionEnd),
  ) as SessionEndResult;
  assert.ok(endedBlocked.report !== undefined);
  assert.equal(endedBlocked.report.goal_met, false);
  assert.equal(endedBlocked.report.metrics.blocked, 1);

  // Second session on same process without calling run_chapter_step keeps planning-only report.
  assertSuccess(
    await rpc(dispatch, 5, AGP_METHODS.sessionStart, {
      session: { run_id: "run-no-exec", start_save: null },
    }),
  );
  const endedPlanningOnly = assertSuccess(
    await rpc(dispatch, 6, AGP_METHODS.sessionEnd),
  ) as SessionEndResult;
  assert.deepEqual(endedPlanningOnly.report, {
    goal_met: null,
    summary: "本会话未提交章计划",
    metrics: { submissions: 0, rejections: 0, accepted: 0 },
  });
  await mod.dispose();

  // Unexpected exception sets is_error=true and state="failed".
  const errMod = createAgpGameModule({
    game: "ff5",
    execute: "sim",
    env,
    runtime: () => Promise.reject(new Error("模拟装配崩溃")),
  });
  const errDispatch = createAgpDispatcher(errMod);
  await initDispatcher(errDispatch);
  assertSuccess(
    await rpc(errDispatch, 2, AGP_METHODS.sessionStart, {
      session: { run_id: "run-failed", start_save: null },
    }),
  );
  const failedCall = assertSuccess(
    await rpc(errDispatch, 3, AGP_METHODS.toolsCall, {
      name: RUN_CHAPTER_STEP_TOOL_NAME,
      args: {},
      run_id: "run-failed",
    }),
  ) as ToolsCallResult;
  assert.equal(failedCall.output.is_error, true);
  const failedValue = extractStepValue(failedCall);
  assert.equal(failedValue.state, "failed");
  assert.match(failedValue.reason ?? "", /模拟装配崩溃/u);
  const endedFailed = assertSuccess(
    await rpc(errDispatch, 4, AGP_METHODS.sessionEnd),
  ) as SessionEndResult;
  assert.ok(endedFailed.report !== undefined);
  assert.equal(endedFailed.report.goal_met, false);
  assert.equal(endedFailed.report.metrics.blocked, 0);
  await errMod.dispose();
});

void test("execute=live 选用 live 组装而不碰 sim 组装（不连真机）", async () => {
  const env = await makeDepsEnv();
  await saveApprovedPlan(env, makeTwoSegmentPlan());
  const counts = { sim: 0, live: 0 };
  const opened = await openSimGame({ game: "ff5", data, graph, env, encounters: 0 });

  const mod = createAgpGameModule({
    game: "ff5",
    execute: "live",
    env,
    assembly: {
      sim: () => {
        counts.sim += 1;
        return Promise.reject(new Error("live 模式不该调 sim 组装"));
      },
      live: () => {
        counts.live += 1;
        return Promise.resolve({ io: opened.io, data, graph });
      },
    },
  });
  const dispatch = createAgpDispatcher(mod);
  await initDispatcher(dispatch);
  assertSuccess(
    await rpc(dispatch, 2, AGP_METHODS.sessionStart, {
      session: { run_id: "run-live-seam", start_save: null },
    }),
  );

  let state = "running";
  let id = 3;
  while (state === "running") {
    const call = assertSuccess(
      await rpc(dispatch, id, AGP_METHODS.toolsCall, {
        name: RUN_CHAPTER_STEP_TOOL_NAME,
        args: {},
        run_id: "run-live-seam",
      }),
    ) as ToolsCallResult;
    id += 1;
    state = extractStepValue(call).state;
  }

  assert.equal(state, "done");
  assert.equal(counts.live, 1);
  assert.equal(counts.sim, 0);
  assert.ok((await readRunEvents(runFile("ff5", env))).length > 0);
  await mod.dispose();
});

void test("同一会话先提交计划再执行时，session/end 同时保留规划指标和执行指标", async () => {
  const env = await makeDepsEnv();
  const plan = makeTwoSegmentPlan();
  await saveApprovedPlan(env, plan);

  const mod = createAgpGameModule({
    game: "ff5",
    execute: "sim",
    env,
    service: {
      owner: () => null,
      facts: () => Promise.resolve("事实单"),
      guide: () => Promise.resolve("攻略"),
      submit: () =>
        Promise.resolve({
          accepted: true,
          text: "已提交，执行器将接手第 1 章（execute=sim，假游戏）。",
        }),
      status: () => Promise.resolve("等待执行"),
    },
  });
  const dispatch = createAgpDispatcher(mod);
  await initDispatcher(dispatch);
  assertSuccess(
    await rpc(dispatch, 2, AGP_METHODS.sessionStart, {
      session: { run_id: "run-plan-then-exec", start_save: null },
    }),
  );

  // Planning phase submits chapter 1 plan.
  const submit = assertSuccess(
    await rpc(dispatch, 3, AGP_METHODS.toolsCall, {
      name: "submit_chapter_plan",
      args: { plan },
      run_id: "run-plan-then-exec",
    }),
  ) as ToolsCallResult;
  assert.equal(submit.output.is_error, false);

  // Execution phase runs every station until done.
  let state = "running";
  let id = 4;
  while (state === "running") {
    const call = assertSuccess(
      await rpc(dispatch, id, AGP_METHODS.toolsCall, {
        name: RUN_CHAPTER_STEP_TOOL_NAME,
        args: {},
        run_id: "run-plan-then-exec",
      }),
    ) as ToolsCallResult;
    id += 1;
    state = extractStepValue(call).state;
  }
  assert.equal(state, "done");

  const ended = assertSuccess(await rpc(dispatch, id, AGP_METHODS.sessionEnd)) as SessionEndResult;
  assert.ok(ended.report !== undefined);
  assert.equal(ended.report.goal_met, true);
  assert.deepEqual(ended.report.metrics, {
    submissions: 1,
    rejections: 0,
    accepted: 1,
    accepted_chapter: 1,
    stations_done: 3,
    stations_total: 3,
    segments_done: 2,
    blocked: 0,
  });
  await mod.dispose();
});
