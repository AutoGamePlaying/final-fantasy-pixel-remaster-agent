import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { join } from "node:path";
import { PassThrough } from "node:stream";
import test from "node:test";
import {
  AGP_METHODS,
  AgpRpcError,
  createAgpGameModule,
  JSONRPC_ERROR_CODES,
  serveAgpStdio,
  TOOLSET_VERSION,
  type JsonRpcResponse,
  type PlanningModuleService,
  type SessionEndResult,
} from "../../../src/host/agp/index.ts";
import { parseAgpCliArguments } from "../../../src/host/cli/agp-module.ts";
import { Config } from "../../../src/host/dsh/config.ts";
import { chapterBusyText, type ChapterOwner } from "../../../src/host/dsh/gate.ts";
import type { SubmitOutcome } from "../../../src/host/dsh/planning.ts";
import { planningTools } from "../../../src/host/dsh/tools.ts";
import { REPO } from "../../../src/shared/index.ts";

interface FakeServiceState {
  owner: ChapterOwner | null;
  refreshCalls: number;
  factsCalls: (number | undefined)[];
  guideCalls: (string | number)[];
  submitCalls: unknown[];
  statusCalls: number;
  factsImpl: (chapter: number | undefined) => Promise<string>;
  guideImpl: (section: string | number) => Promise<string>;
  submitImpl: (value: unknown) => Promise<SubmitOutcome>;
  statusImpl: () => Promise<string>;
}

function createFakeService(overrides: Partial<FakeServiceState> = {}): {
  readonly state: FakeServiceState;
  readonly service: PlanningModuleService;
} {
  const state: FakeServiceState = {
    owner: null,
    refreshCalls: 0,
    factsCalls: [],
    guideCalls: [],
    submitCalls: [],
    statusCalls: 0,
    factsImpl: (chapter) => Promise.resolve(`第 ${chapter ?? 1} 章事实单文本`),
    guideImpl: (section) => Promise.resolve(`攻略小节：${String(section)}`),
    submitImpl: () =>
      Promise.resolve({
        accepted: true,
        text: "第 1 章计划已通过并保存：未执行（execute=none，只保存不执行）。",
      }),
    statusImpl: () => Promise.resolve("第 1 章：计划已通过，未执行（execute=none）。"),
    ...overrides,
  };
  const service: PlanningModuleService = {
    owner: () => state.owner,
    refreshOwner: () => {
      state.refreshCalls += 1;
      return Promise.resolve();
    },
    facts: (chapter) => {
      state.factsCalls.push(chapter);
      return state.factsImpl(chapter);
    },
    guide: (section) => {
      state.guideCalls.push(section);
      return state.guideImpl(section);
    },
    submit: (value) => {
      state.submitCalls.push(value);
      return state.submitImpl(value);
    },
    status: () => {
      state.statusCalls += 1;
      return state.statusImpl();
    },
  };
  return { state, service };
}

void test("initialize 返回作品名、package.json 版本号与 ffpr-planning-1 工具集版本", async () => {
  const pkg = JSON.parse(await readFile(join(REPO, "package.json"), "utf8")) as { version: string };
  const { state, service } = createFakeService();
  const gameModule = createAgpGameModule({ game: "FF5", service });
  const result = await gameModule.initialize({
    protocol_version: "1.0",
    client_name: "agp",
    client_version: "0.1.0",
  });

  assert.deepEqual(result.info, {
    game_id: "ff5",
    module_version: pkg.version,
    toolset_version: TOOLSET_VERSION,
  });
  assert.equal(result.info.toolset_version, "ffpr-planning-1");
  assert.equal(state.refreshCalls, 1);
});

void test("执行开关接受 none、sim、live，不认识的模式启动即报错", () => {
  const { service } = createFakeService();
  for (const mode of ["none", "sim", "live"] as const) {
    const gameModule = createAgpGameModule({ game: "ff5", execute: mode, service });
    assert.equal(gameModule.execute, mode);
    assert.deepEqual(parseAgpCliArguments(["FF5", "--execute", mode]), {
      game: "ff5",
      execute: mode,
      deps: null,
      from: null,
      help: false,
    });
    assert.deepEqual(parseAgpCliArguments(["FF5", `--execute=${mode}`]), {
      game: "ff5",
      execute: mode,
      deps: null,
      from: null,
      help: false,
    });
  }
  assert.throws(
    () => createAgpGameModule({ game: "ff5", execute: "auto", service }),
    /不认识的 execute 模式.*none、sim、live/u,
  );
  assert.throws(
    () => parseAgpCliArguments(["ff5", "--execute", "auto"]),
    /不认识的 execute 模式.*none、sim、live/u,
  );
});

void test("--from 段:站 解析成从 0 开始的续跑位置，只用于执行", () => {
  assert.deepEqual(parseAgpCliArguments(["ff5", "--execute", "live", "--from", "10:9"]).from, {
    segment: 9,
    station: 8,
  });
  assert.throws(() => parseAgpCliArguments(["ff5", "--from", "10:9"]), /--from 只用于执行/u);
  assert.throws(
    () => parseAgpCliArguments(["ff5", "--execute", "sim", "--from", "0:1"]),
    /从 1 开始/u,
  );
});

void test("tools/list 的 4 个工具在名称、说明、参数和超时上与 dsh 插件逐字一致", async () => {
  const { service } = createFakeService();
  const dshConfig = Config({ game: "ff5", execute: "none" });
  const dshDefinitions = planningTools(service, {
    toolTimeoutMs: dshConfig.toolTimeoutMs,
    submitTimeoutMs: dshConfig.submitTimeoutMs,
    execute: dshConfig.execute,
  });

  const gameModule = createAgpGameModule({ game: "ff5", service });
  const { tools } = await gameModule.listTools();

  assert.equal(tools.length, 4);
  assert.equal(dshDefinitions.length, 4);
  assert.deepEqual(
    tools.map((tool) => ({
      name: tool.name,
      category: tool.category,
      side_effects: tool.side_effects,
      timeout_ms: tool.timeout_ms,
    })),
    [
      { name: "read_chapter_facts", category: "data", side_effects: false, timeout_ms: 120_000 },
      { name: "read_guide", category: "data", side_effects: false, timeout_ms: 120_000 },
      { name: "submit_chapter_plan", category: "plan", side_effects: true, timeout_ms: 300_000 },
      { name: "chapter_status", category: "status", side_effects: false, timeout_ms: 120_000 },
    ],
  );

  for (let index = 0; index < tools.length; index += 1) {
    const agpTool = tools[index];
    const dshTool = dshDefinitions[index];
    assert.ok(agpTool !== undefined && dshTool !== undefined);
    assert.equal(agpTool.name, dshTool.name);
    assert.equal(agpTool.description, dshTool.description);
    assert.deepEqual(agpTool.parameters, dshTool.parameters);
    assert.equal(agpTool.timeout_ms, dshTool.timeoutMs);
  }
});

void test("tools/call 正确映射 4 个工具参数，关口退回返回 is_error=false 并保留退回说明", async () => {
  const { state, service } = createFakeService();
  const gameModule = createAgpGameModule({ game: "ff5", service });
  const runId = "01935d00-0000-7000-8000-000000000010";

  const factsDefault = await gameModule.callTool({
    name: "read_chapter_facts",
    args: {},
    run_id: runId,
  });
  assert.equal(factsDefault.output.is_error, false);
  assert.deepEqual(factsDefault.output.content, [{ type: "text", text: "第 1 章事实单文本" }]);

  const factsCh2 = await gameModule.callTool({
    name: "read_chapter_facts",
    args: { chapter: 2 },
    run_id: runId,
  });
  assert.equal(factsCh2.output.is_error, false);
  assert.deepEqual(factsCh2.output.content, [{ type: "text", text: "第 2 章事实单文本" }]);
  assert.deepEqual(state.factsCalls, [undefined, 2]);

  const guideZero = await gameModule.callTool({
    name: "read_guide",
    args: { section: 0 },
    run_id: runId,
  });
  const guideThree = await gameModule.callTool({
    name: "read_guide",
    args: { section: 3 },
    run_id: runId,
  });
  assert.equal(guideZero.output.is_error, false);
  assert.equal(guideThree.output.is_error, false);
  assert.deepEqual(state.guideCalls, [0, 3]);

  const planPayload = { version: 2, chapter: 1, goal: "测试目标" };
  const accepted = await gameModule.callTool({
    name: "submit_chapter_plan",
    args: { plan: planPayload },
    run_id: runId,
  });
  assert.equal(accepted.output.is_error, false);
  assert.deepEqual(state.submitCalls, [planPayload]);

  const rejectedReason = "章计划被退回，按下面的问题改好再交：\n- 第 1 段第 1 站引用不存在";
  state.submitImpl = () => Promise.resolve({ accepted: false, text: rejectedReason });
  const rejected = await gameModule.callTool({
    name: "submit_chapter_plan",
    args: { plan: planPayload },
    run_id: runId,
  });
  assert.equal(rejected.output.is_error, false);
  assert.deepEqual(rejected.output.content, [{ type: "text", text: rejectedReason }]);

  const statusResult = await gameModule.callTool({
    name: "chapter_status",
    args: {},
    run_id: runId,
  });
  assert.equal(statusResult.output.is_error, false);
  assert.equal(state.statusCalls, 1);
});

void test("tools/call 在工具抛错时返回 is_error=true 和中文错误，未知工具名返回 -32602", async () => {
  const { service } = createFakeService({
    factsImpl: () => Promise.reject(new Error("缺少导出文件 summary.json")),
  });
  const gameModule = createAgpGameModule({ game: "ff5", service });

  const failed = await gameModule.callTool({
    name: "read_chapter_facts",
    args: { chapter: 1 },
    run_id: "run-err",
  });
  assert.equal(failed.output.is_error, true);
  assert.deepEqual(failed.output.content, [
    { type: "text", text: "工具出错：缺少导出文件 summary.json" },
  ]);

  await assert.rejects(
    () => gameModule.callTool({ name: "go", args: {}, run_id: "run-err" }),
    (error: unknown) =>
      error instanceof AgpRpcError &&
      error.code === JSONRPC_ERROR_CODES.invalidParams &&
      error.message.includes("未知工具"),
  );
});

void test("守卫与 dsh 插件一致：章被接管时拒绝除 chapter_status 外的工具并返回原句中文", async () => {
  const { state, service } = createFakeService();
  const gameModule = createAgpGameModule({ game: "ff5", service });

  for (const phase of ["waiting", "running", "blocked"] as const) {
    const owner: ChapterOwner = { chapter: 2, phase };
    state.owner = owner;
    const expectedText = chapterBusyText(owner);

    for (const toolName of ["read_chapter_facts", "read_guide", "submit_chapter_plan"] as const) {
      const refused = await gameModule.callTool({
        name: toolName,
        args: { section: 1, plan: {} },
        run_id: "run-guard",
      });
      assert.equal(refused.output.is_error, true);
      assert.deepEqual(refused.output.content, [{ type: "text", text: expectedText }]);
    }

    const statusAllowed = await gameModule.callTool({
      name: "chapter_status",
      args: {},
      run_id: "run-guard",
    });
    assert.equal(statusAllowed.output.is_error, false);
  }

  assert.deepEqual(state.factsCalls, []);
  assert.deepEqual(state.guideCalls, []);
  assert.deepEqual(state.submitCalls, []);
  assert.equal(state.statusCalls, 3);
});

void test("resources/list 返回空数组，resources/read 报没有这个资源，session 记录诊断", async () => {
  const logs: string[] = [];
  const { service } = createFakeService();
  const gameModule = createAgpGameModule({
    game: "ff5",
    service,
    log: (message) => {
      logs.push(message);
    },
  });

  assert.deepEqual(await gameModule.listResources(), { resources: [] });
  await assert.rejects(
    () => gameModule.readResource({ uri: "ffpr://guide/1", range: { offset: 0, length: 64 } }),
    (error: unknown) =>
      error instanceof AgpRpcError &&
      error.code === JSONRPC_ERROR_CODES.invalidParams &&
      error.message.includes("没有这个资源"),
  );

  const runId = "01935d00-0000-7000-8000-000000000099";
  await gameModule.startSession({ session: { run_id: runId, start_save: null } });
  assert.equal(gameModule.currentRunId(), runId);
  assert.ok(logs.some((line) => line.includes(runId)));

  await gameModule.endSession();
  assert.equal(gameModule.currentRunId(), null);
});

void test("session/end 在未提交、退回、退回后通过三种情况下返回正确的目标报告", async () => {
  const { state, service } = createFakeService();
  const gameModule = createAgpGameModule({ game: "ff5", service });
  const planCh1 = { version: 2, chapter: 1, goal: "风之神殿" };

  // 1) No submit_chapter_plan calls in the session.
  await gameModule.startSession({
    session: { run_id: "01935d00-0000-7000-8000-000000000101", start_save: null },
  });
  await gameModule.callTool({
    name: "read_chapter_facts",
    args: { chapter: 1 },
    run_id: "01935d00-0000-7000-8000-000000000101",
  });
  const noSubmit = await gameModule.endSession();
  assert.deepEqual(noSubmit, {
    report: {
      goal_met: null,
      summary: "本会话未提交章计划",
      metrics: { submissions: 0, rejections: 0, accepted: 0 },
    },
  });

  // 2) Submissions made, all rejected (gate rejection + invalid args).
  state.submitImpl = () => Promise.resolve({ accepted: false, text: "章计划被退回：引用不存在" });
  await gameModule.startSession({
    session: { run_id: "01935d00-0000-7000-8000-000000000102", start_save: null },
  });
  await gameModule.callTool({
    name: "submit_chapter_plan",
    args: { plan: planCh1 },
    run_id: "01935d00-0000-7000-8000-000000000102",
  });
  await gameModule.callTool({
    name: "submit_chapter_plan",
    args: {},
    run_id: "01935d00-0000-7000-8000-000000000102",
  });
  const allRejected = await gameModule.endSession();
  assert.deepEqual(allRejected, {
    report: {
      goal_met: false,
      summary: "章计划未通过（提交 2 次，退回 2 次）",
      metrics: { submissions: 2, rejections: 2, accepted: 0 },
    },
  });

  // 3) Rejected twice then accepted on the third attempt.
  let callIndex = 0;
  state.submitImpl = () => {
    callIndex += 1;
    if (callIndex <= 2) {
      return Promise.resolve({ accepted: false, text: `第 ${callIndex} 次被退回` });
    }
    return Promise.resolve({
      accepted: true,
      text: "第 1 章计划已通过并保存：未执行（execute=none，只保存不执行）。",
    });
  };
  await gameModule.startSession({
    session: { run_id: "01935d00-0000-7000-8000-000000000103", start_save: null },
  });
  for (let index = 0; index < 3; index += 1) {
    await gameModule.callTool({
      name: "submit_chapter_plan",
      args: { plan: planCh1 },
      run_id: "01935d00-0000-7000-8000-000000000103",
    });
  }
  const passed = await gameModule.endSession();
  assert.deepEqual(passed, {
    report: {
      goal_met: true,
      summary: "第 1 章计划已通过并保存（提交 3 次，退回 2 次）",
      metrics: { submissions: 3, rejections: 2, accepted: 1, accepted_chapter: 1 },
    },
  });
});

void test("第二次 session/start 会清零上一会话的提交计数与通过章号", async () => {
  const { state, service } = createFakeService();
  const gameModule = createAgpGameModule({ game: "ff5", service });

  await gameModule.startSession({
    session: { run_id: "01935d00-0000-7000-8000-000000000201", start_save: null },
  });
  await gameModule.callTool({
    name: "submit_chapter_plan",
    args: { plan: { version: 2, chapter: 2, goal: "托纳运河" } },
    run_id: "01935d00-0000-7000-8000-000000000201",
  });
  const first = await gameModule.endSession();
  assert.ok(first.report !== undefined);
  assert.equal(first.report.goal_met, true);
  assert.equal(first.report.metrics.accepted_chapter, 2);

  // Starting a new session resets counts even before any submission.
  await gameModule.startSession({
    session: { run_id: "01935d00-0000-7000-8000-000000000202", start_save: null },
  });
  const second = await gameModule.endSession();
  assert.deepEqual(second, {
    report: {
      goal_met: null,
      summary: "本会话未提交章计划",
      metrics: { submissions: 0, rejections: 0, accepted: 0 },
    },
  });
  assert.equal("accepted_chapter" in second.report.metrics, false);

  // Re-starting mid-session without calling endSession first also clears prior stats.
  state.submitImpl = () => Promise.resolve({ accepted: false, text: "退回" });
  await gameModule.startSession({
    session: { run_id: "01935d00-0000-7000-8000-000000000203", start_save: null },
  });
  await gameModule.callTool({
    name: "submit_chapter_plan",
    args: { plan: { version: 2, chapter: 3, goal: "沉船" } },
    run_id: "01935d00-0000-7000-8000-000000000203",
  });
  await gameModule.startSession({
    session: { run_id: "01935d00-0000-7000-8000-000000000204", start_save: null },
  });
  const afterRestart = await gameModule.endSession();
  assert.deepEqual(afterRestart, {
    report: {
      goal_met: null,
      summary: "本会话未提交章计划",
      metrics: { submissions: 0, rejections: 0, accepted: 0 },
    },
  });
});

void test("stdio 往返时 session/end 返回合法 JSON 对象，旧客户端忽略 report 不出错", async () => {
  const { service } = createFakeService();
  const gameModule = createAgpGameModule({ game: "ff5", service });
  const input = new PassThrough();
  const output = new PassThrough();
  const chunks: Buffer[] = [];
  output.on("data", (chunk: Buffer) => {
    chunks.push(chunk);
  });

  const runId = "01935d00-0000-7000-8000-000000000301";
  const serving = serveAgpStdio(input, output, gameModule);
  const requests = [
    {
      jsonrpc: "2.0",
      id: 1,
      method: AGP_METHODS.initialize,
      params: { protocol_version: "1.0", client_name: "agp-old", client_version: "0.1.0" },
    },
    {
      jsonrpc: "2.0",
      id: 2,
      method: AGP_METHODS.sessionStart,
      params: { session: { run_id: runId, start_save: null } },
    },
    {
      jsonrpc: "2.0",
      id: 3,
      method: AGP_METHODS.toolsCall,
      params: {
        name: "submit_chapter_plan",
        args: { plan: { version: 2, chapter: 1, goal: "风之神殿" } },
        run_id: runId,
      },
    },
    { jsonrpc: "2.0", id: 4, method: AGP_METHODS.sessionEnd, params: {} },
  ];
  for (const request of requests) {
    input.write(`${JSON.stringify(request)}\n`);
  }
  input.end();
  await serving;

  const lines = Buffer.concat(chunks)
    .toString("utf8")
    .split("\n")
    .filter((line) => line !== "");
  assert.equal(lines.length, 4);

  const rawEndLine = lines[3];
  assert.ok(rawEndLine !== undefined);
  // Old client only validates JSON-RPC 2.0 success envelope with an object result and ignores unknown fields.
  const endResponse = JSON.parse(rawEndLine) as JsonRpcResponse;
  assert.equal(endResponse.jsonrpc, "2.0");
  assert.equal(endResponse.id, 4);
  assert.ok("result" in endResponse);
  assert.equal(typeof endResponse.result, "object");
  assert.ok(endResponse.result !== null && !Array.isArray(endResponse.result));

  const endResult = endResponse.result as SessionEndResult;
  assert.deepEqual(endResult, {
    report: {
      goal_met: true,
      summary: "第 1 章计划已通过并保存（提交 1 次，退回 0 次）",
      metrics: { submissions: 1, rejections: 0, accepted: 1, accepted_chapter: 1 },
    },
  });
});
