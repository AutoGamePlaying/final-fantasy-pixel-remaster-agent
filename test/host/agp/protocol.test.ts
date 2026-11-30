import assert from "node:assert/strict";
import { PassThrough } from "node:stream";
import test from "node:test";
import {
  AGP_METHODS,
  AgpRpcError,
  JSONRPC_ERROR_CODES,
  serveAgpStdio,
  type AgpProtocolHandler,
  type JsonRpcErrorResponse,
  type JsonRpcResponse,
  type JsonRpcSuccessResponse,
} from "../../../src/host/agp/index.ts";

function fakeHandler(overrides: Partial<AgpProtocolHandler> = {}): AgpProtocolHandler {
  return {
    initialize: () =>
      Promise.resolve({
        info: {
          game_id: "ff5",
          module_version: "0.0.0",
          toolset_version: "ffpr-planning-1",
        },
      }),
    listTools: () =>
      Promise.resolve({
        tools: [
          {
            name: "chapter_status",
            description: "查看章进度",
            parameters: { type: "object" },
            category: "status",
            side_effects: false,
            timeout_ms: 120_000,
          },
        ],
      }),
    callTool: (params) =>
      Promise.resolve({
        output: {
          content: [{ type: "text", text: `已调用 ${params.name}:${JSON.stringify(params.args)}` }],
          is_error: false,
        },
      }),
    listResources: () => Promise.resolve({ resources: [] }),
    readResource: (params) =>
      Promise.reject(
        new AgpRpcError(JSONRPC_ERROR_CODES.invalidParams, `没有这个资源：${params.uri}`),
      ),
    startSession: () => Promise.resolve({}),
    endSession: () => Promise.resolve({}),
    ...overrides,
  };
}

async function runMemorySession(
  rawLines: readonly string[],
  handler: AgpProtocolHandler = fakeHandler(),
): Promise<JsonRpcResponse[]> {
  const input = new PassThrough();
  const output = new PassThrough();
  const collected: Buffer[] = [];
  output.on("data", (chunk: Buffer) => {
    collected.push(chunk);
  });

  const serving = serveAgpStdio(input, output, handler);
  for (const line of rawLines) {
    input.write(`${line}\n`);
  }
  input.end();
  await serving;

  const text = Buffer.concat(collected).toString("utf8");
  const lines = text.split("\n").filter((line) => line !== "");
  return lines.map((line) => JSON.parse(line) as JsonRpcResponse);
}

function initLine(id = 1): string {
  return JSON.stringify({
    jsonrpc: "2.0",
    id,
    method: AGP_METHODS.initialize,
    params: {
      protocol_version: "1.0",
      client_name: "agp-test",
      client_version: "0.1.0",
    },
  });
}

function assertSuccess(response: JsonRpcResponse | undefined): JsonRpcSuccessResponse {
  assert.ok(response !== undefined);
  assert.equal(response.jsonrpc, "2.0");
  assert.ok("result" in response, `期望成功响应，实际收到：${JSON.stringify(response)}`);
  assert.equal("error" in response, false);
  return response;
}

function assertFailure(response: JsonRpcResponse | undefined): JsonRpcErrorResponse {
  assert.ok(response !== undefined);
  assert.equal(response.jsonrpc, "2.0");
  assert.ok("error" in response, `期望错误响应，实际收到：${JSON.stringify(response)}`);
  assert.equal("result" in response, false);
  return response;
}

void test("内存流正常往返完整生命周期消息", async () => {
  const responses = await runMemorySession([
    initLine(1),
    JSON.stringify({ jsonrpc: "2.0", id: 2, method: AGP_METHODS.toolsList, params: {} }),
    JSON.stringify({
      jsonrpc: "2.0",
      id: 3,
      method: AGP_METHODS.sessionStart,
      params: { session: { run_id: "01935d00-0000-7000-8000-000000000001", start_save: null } },
    }),
    JSON.stringify({
      jsonrpc: "2.0",
      id: 4,
      method: AGP_METHODS.toolsCall,
      params: {
        name: "chapter_status",
        args: { note: "第1章" },
        run_id: "01935d00-0000-7000-8000-000000000001",
      },
    }),
    JSON.stringify({ jsonrpc: "2.0", id: 5, method: AGP_METHODS.resourcesList, params: {} }),
    JSON.stringify({ jsonrpc: "2.0", id: 6, method: AGP_METHODS.sessionEnd, params: {} }),
  ]);

  assert.equal(responses.length, 6);
  assert.deepEqual(assertSuccess(responses[0]).result, {
    info: {
      game_id: "ff5",
      module_version: "0.0.0",
      toolset_version: "ffpr-planning-1",
    },
  });
  assert.equal((assertSuccess(responses[1]).result as { tools: unknown[] }).tools.length, 1);
  assert.deepEqual(assertSuccess(responses[2]).result, {});
  assert.deepEqual(assertSuccess(responses[3]).result, {
    output: {
      content: [{ type: "text", text: '已调用 chapter_status:{"note":"第1章"}' }],
      is_error: false,
    },
  });
  assert.deepEqual(assertSuccess(responses[4]).result, { resources: [] });
  assert.deepEqual(assertSuccess(responses[5]).result, {});
});

void test("坏 JSON 返回 -32700 且不影响后续合法请求", async () => {
  const responses = await runMemorySession(["{not-valid-json", initLine(10)]);
  assert.equal(responses.length, 2);

  const bad = assertFailure(responses[0]);
  assert.equal(bad.id, null);
  assert.equal(bad.error.code, JSONRPC_ERROR_CODES.parseError);
  assert.match(bad.error.message, /解析失败/u);

  const ok = assertSuccess(responses[1]);
  assert.equal(ok.id, 10);
});

void test("未知方法返回 -32601，坏请求返回 -32600，坏参数返回 -32602，内部异常返回 -32603", async () => {
  const handler = fakeHandler({
    listResources: () => Promise.reject(new Error("模拟内部故障")),
  });
  const responses = await runMemorySession(
    [
      initLine(1),
      JSON.stringify({ jsonrpc: "2.0", id: 2, method: "unknown/method", params: {} }),
      JSON.stringify({ jsonrpc: "1.0", id: 3, method: AGP_METHODS.toolsList, params: {} }),
      JSON.stringify({ jsonrpc: "2.0", id: 4, method: AGP_METHODS.toolsCall, params: {} }),
      JSON.stringify({ jsonrpc: "2.0", id: 5, method: AGP_METHODS.resourcesList, params: {} }),
      initLine(6),
    ],
    handler,
  );

  const unknownMethod = assertFailure(responses[1]);
  assert.equal(unknownMethod.id, 2);
  assert.equal(unknownMethod.error.code, JSONRPC_ERROR_CODES.methodNotFound);
  assert.match(unknownMethod.error.message, /未知方法/u);

  const badVersion = assertFailure(responses[2]);
  assert.equal(badVersion.id, 3);
  assert.equal(badVersion.error.code, JSONRPC_ERROR_CODES.invalidRequest);

  const badParams = assertFailure(responses[3]);
  assert.equal(badParams.id, 4);
  assert.equal(badParams.error.code, JSONRPC_ERROR_CODES.invalidParams);

  const internal = assertFailure(responses[4]);
  assert.equal(internal.id, 5);
  assert.equal(internal.error.code, JSONRPC_ERROR_CODES.internalError);
  assert.match(internal.error.message, /模拟内部故障/u);

  const duplicateInit = assertFailure(responses[5]);
  assert.equal(duplicateInit.id, 6);
  assert.equal(duplicateInit.error.code, JSONRPC_ERROR_CODES.invalidRequest);
  assert.match(duplicateInit.error.message, /已经初始化/u);
});

void test("未初始化就调用其他方法会被拒绝并返回中文错误", async () => {
  const responses = await runMemorySession([
    JSON.stringify({ jsonrpc: "2.0", id: 1, method: AGP_METHODS.toolsList, params: {} }),
    JSON.stringify({
      jsonrpc: "2.0",
      id: 2,
      method: AGP_METHODS.toolsCall,
      params: { name: "chapter_status", args: {}, run_id: "run-1" },
    }),
    initLine(3),
    JSON.stringify({ jsonrpc: "2.0", id: 4, method: AGP_METHODS.toolsList, params: {} }),
  ]);

  assert.equal(responses.length, 4);
  for (const [index, expectedId] of [
    [0, 1],
    [1, 2],
  ] as const) {
    const rejected = assertFailure(responses[index]);
    assert.equal(rejected.id, expectedId);
    assert.equal(rejected.error.code, JSONRPC_ERROR_CODES.invalidRequest);
    assert.match(rejected.error.message, /尚未初始化.*initialize/u);
  }
  assert.equal(assertSuccess(responses[2]).id, 3);
  assert.equal(assertSuccess(responses[3]).id, 4);
});

void test("多个请求的 id 原样带回，并支持跨字节块拆分的 UTF-8 中文消息", async () => {
  const input = new PassThrough();
  const output = new PassThrough();
  const collected: Buffer[] = [];
  output.on("data", (chunk: Buffer) => {
    collected.push(chunk);
  });

  const serving = serveAgpStdio(input, output, fakeHandler());
  const payload = [
    initLine(7),
    JSON.stringify({
      jsonrpc: "2.0",
      id: 42,
      method: AGP_METHODS.toolsCall,
      params: { name: "chapter_status", args: { text: "风之神殿水晶碎片" }, run_id: "run-42" },
    }),
    JSON.stringify({ jsonrpc: "2.0", id: 9001, method: AGP_METHODS.resourcesList, params: {} }),
  ].join("\n");

  const bytes = Buffer.from(`${payload}\n`, "utf8");
  for (let offset = 0; offset < bytes.length; offset += 5) {
    input.write(bytes.subarray(offset, offset + 5));
  }
  input.end();
  await serving;

  const responses = Buffer.concat(collected)
    .toString("utf8")
    .trim()
    .split("\n")
    .map((line) => JSON.parse(line) as JsonRpcResponse);

  assert.deepEqual(
    responses.map((response) => response.id),
    [7, 42, 9001],
  );
  const callResult = assertSuccess(responses[1]).result as {
    output: { content: { type: string; text: string }[] };
  };
  assert.match(callResult.output.content[0]?.text ?? "", /风之神殿水晶碎片/u);
});

void test("session/end 既支持返回带 report 的结果，也兼容旧空对象 {}", async () => {
  const report = {
    goal_met: true,
    summary: "第 1 章计划已通过并保存（提交 3 次，退回 2 次）",
    metrics: { submissions: 3, rejections: 2, accepted: 1, accepted_chapter: 1 },
  };
  const withReport = await runMemorySession(
    [
      initLine(1),
      JSON.stringify({ jsonrpc: "2.0", id: 2, method: AGP_METHODS.sessionEnd, params: {} }),
    ],
    fakeHandler({ endSession: () => Promise.resolve({ report }) }),
  );
  const success = assertSuccess(withReport[1]);
  assert.equal(typeof success.result, "object");
  assert.ok(success.result !== null && !Array.isArray(success.result));
  assert.deepEqual(success.result, { report });

  const withoutReport = await runMemorySession([
    initLine(1),
    JSON.stringify({ jsonrpc: "2.0", id: 2, method: AGP_METHODS.sessionEnd, params: {} }),
  ]);
  assert.deepEqual(assertSuccess(withoutReport[1]).result, {});
});
