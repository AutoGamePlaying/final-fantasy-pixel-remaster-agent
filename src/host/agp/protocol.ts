/**
 * JSON-RPC 2.0 wire types, error codes, request validation, and newline-delimited stdio server
 * for AGP external game modules (`../agp/docs/game-protocol.md`, `docs/migration-plan.md` §3 L6).
 *
 * Each message is one UTF-8 JSON object terminated by `\n`. `initialize` must succeed before any
 * other method is called; uninitialized calls, malformed JSON, unknown methods, and invalid
 * parameters all return Chinese JSON-RPC error responses.
 */

import { StringDecoder } from "node:string_decoder";
import { describeError, isRecord } from "../../shared/index.ts";

export const JSONRPC_VERSION = "2.0";
export const AGP_PROTOCOL_VERSION = "1.0";

export const AGP_METHODS = {
  initialize: "initialize",
  toolsList: "tools/list",
  toolsCall: "tools/call",
  resourcesList: "resources/list",
  resourcesRead: "resources/read",
  sessionStart: "session/start",
  sessionEnd: "session/end",
} as const;

export type AgpMethod = (typeof AGP_METHODS)[keyof typeof AGP_METHODS];

export const JSONRPC_ERROR_CODES = {
  parseError: -32700,
  invalidRequest: -32600,
  methodNotFound: -32601,
  invalidParams: -32602,
  internalError: -32603,
} as const;

export type JsonRpcErrorCode = (typeof JSONRPC_ERROR_CODES)[keyof typeof JSONRPC_ERROR_CODES];

export interface ModuleInfo {
  readonly game_id: string;
  readonly module_version: string;
  readonly toolset_version: string;
}

export type ToolCategory = "data" | "plan" | "action" | "status" | "save";

export interface ToolDescriptor {
  readonly name: string;
  readonly description: string;
  readonly parameters: Record<string, unknown>;
  readonly category: ToolCategory;
  readonly side_effects: boolean;
  readonly timeout_ms: number | null;
}

export type Content =
  | { readonly type: "text"; readonly text: string }
  | { readonly type: "json"; readonly value: unknown };

export interface ResourceRange {
  readonly offset: number;
  readonly length: number;
}

export interface Continuation {
  readonly resource_uri: string | null;
  readonly range: ResourceRange;
}

export interface Truncation {
  readonly original_bytes: number;
  readonly returned_bytes: number;
  readonly continuation: Continuation;
}

export type SaveEvent =
  | {
      readonly type: "loaded";
      readonly save_id: string;
      readonly fingerprint: string;
      readonly game_time_ms: number | null;
    }
  | {
      readonly type: "written";
      readonly slot: string;
      readonly fingerprint: string;
      readonly game_time_ms: number | null;
    };

export interface ToolOutput {
  readonly content: readonly Content[];
  readonly is_error: boolean;
  readonly truncated?: Truncation;
  readonly save_events?: readonly SaveEvent[];
}

export interface ResourceDescriptor {
  readonly uri: string;
  readonly name: string;
  readonly description: string;
  readonly mime_type: string;
  readonly size_hint: number | null;
}

export interface ResourcePage {
  readonly uri: string;
  readonly content: Content;
  readonly offset: number;
  readonly next_offset: number | null;
  readonly total_size: number | null;
}

export interface SessionStart {
  readonly run_id: string;
  readonly start_save: string | null;
}

export interface InitializeParams {
  readonly protocol_version: string;
  readonly client_name: string;
  readonly client_version: string;
}

export interface InitializeResult {
  readonly info: ModuleInfo;
}

export interface ToolsListResult {
  readonly tools: readonly ToolDescriptor[];
}

export interface ToolsCallParams {
  readonly name: string;
  readonly args: unknown;
  readonly run_id: string;
}

export interface ToolsCallResult {
  readonly output: ToolOutput;
}

export interface ResourcesListResult {
  readonly resources: readonly ResourceDescriptor[];
}

export interface ResourcesReadParams {
  readonly uri: string;
  readonly range: ResourceRange;
}

export interface ResourcesReadResult {
  readonly page: ResourcePage;
}

export interface SessionStartParams {
  readonly session: SessionStart;
}

export interface SessionReport {
  readonly goal_met: boolean | null;
  readonly summary: string | null;
  readonly metrics: Readonly<Record<string, number>>;
}

export interface SessionEndResult {
  readonly report?: SessionReport;
}

export type EmptyResult = Record<string, never>;

export interface JsonRpcRequest {
  readonly jsonrpc: typeof JSONRPC_VERSION;
  readonly id: number;
  readonly method: string;
  readonly params: unknown;
}

export interface JsonRpcErrorObject {
  readonly code: number;
  readonly message: string;
  readonly data?: unknown;
}

export interface JsonRpcSuccessResponse {
  readonly jsonrpc: typeof JSONRPC_VERSION;
  readonly id: number;
  readonly result: unknown;
}

export interface JsonRpcErrorResponse {
  readonly jsonrpc: typeof JSONRPC_VERSION;
  readonly id: number | null;
  readonly error: JsonRpcErrorObject;
}

export type JsonRpcResponse = JsonRpcSuccessResponse | JsonRpcErrorResponse;

/** Protocol-level error carrying an explicit JSON-RPC error code and Chinese message. */
export class AgpRpcError extends Error {
  readonly code: JsonRpcErrorCode;
  readonly data: unknown;

  constructor(code: JsonRpcErrorCode, message: string, data?: unknown) {
    super(message);
    this.name = "AgpRpcError";
    this.code = code;
    this.data = data;
  }
}

export interface AgpProtocolHandler {
  initialize(params: InitializeParams, signal?: AbortSignal): Promise<InitializeResult>;
  listTools(signal?: AbortSignal): Promise<ToolsListResult>;
  callTool(params: ToolsCallParams, signal?: AbortSignal): Promise<ToolsCallResult>;
  listResources(signal?: AbortSignal): Promise<ResourcesListResult>;
  readResource(params: ResourcesReadParams, signal?: AbortSignal): Promise<ResourcesReadResult>;
  startSession(params: SessionStartParams, signal?: AbortSignal): Promise<EmptyResult>;
  endSession(signal?: AbortSignal): Promise<SessionEndResult>;
}

function errorResponse(
  id: number | null,
  code: JsonRpcErrorCode,
  message: string,
  data?: unknown,
): JsonRpcErrorResponse {
  return {
    jsonrpc: JSONRPC_VERSION,
    id,
    error: {
      code,
      message,
      ...(data === undefined ? {} : { data }),
    },
  };
}

function successResponse(id: number, result: unknown): JsonRpcSuccessResponse {
  return {
    jsonrpc: JSONRPC_VERSION,
    id,
    result,
  };
}

function isRequestId(value: unknown): value is number {
  return typeof value === "number" && Number.isSafeInteger(value) && value >= 0;
}

function requireObjectParams(params: unknown, method: string): Record<string, unknown> {
  if (params === undefined) return {};
  if (!isRecord(params)) {
    throw new AgpRpcError(JSONRPC_ERROR_CODES.invalidParams, `${method} 的参数 params 必须是对象`);
  }
  return params;
}

function requireNonEmptyString(
  record: Record<string, unknown>,
  field: string,
  method: string,
): string {
  const value = record[field];
  if (typeof value !== "string" || value.trim() === "") {
    throw new AgpRpcError(
      JSONRPC_ERROR_CODES.invalidParams,
      `${method} 缺少有效的字符串字段 ${field}`,
    );
  }
  return value;
}

function requireNonNegativeInteger(
  record: Record<string, unknown>,
  field: string,
  method: string,
): number {
  const value = record[field];
  if (typeof value !== "number" || !Number.isSafeInteger(value) || value < 0) {
    throw new AgpRpcError(
      JSONRPC_ERROR_CODES.invalidParams,
      `${method} 的字段 ${field} 必须是非负整数`,
    );
  }
  return value;
}

function parseInitializeParams(raw: unknown): InitializeParams {
  const params = requireObjectParams(raw, AGP_METHODS.initialize);
  return {
    protocol_version: requireNonEmptyString(params, "protocol_version", AGP_METHODS.initialize),
    client_name: requireNonEmptyString(params, "client_name", AGP_METHODS.initialize),
    client_version: requireNonEmptyString(params, "client_version", AGP_METHODS.initialize),
  };
}

function parseToolsCallParams(raw: unknown): ToolsCallParams {
  const params = requireObjectParams(raw, AGP_METHODS.toolsCall);
  const name = requireNonEmptyString(params, "name", AGP_METHODS.toolsCall);
  if (!("args" in params)) {
    throw new AgpRpcError(JSONRPC_ERROR_CODES.invalidParams, "tools/call 缺少字段 args");
  }
  const runId = requireNonEmptyString(params, "run_id", AGP_METHODS.toolsCall);
  return {
    name,
    args: params.args,
    run_id: runId,
  };
}

function parseResourcesReadParams(raw: unknown): ResourcesReadParams {
  const params = requireObjectParams(raw, AGP_METHODS.resourcesRead);
  const uri = requireNonEmptyString(params, "uri", AGP_METHODS.resourcesRead);
  if (!isRecord(params.range)) {
    throw new AgpRpcError(JSONRPC_ERROR_CODES.invalidParams, "resources/read 缺少对象字段 range");
  }
  return {
    uri,
    range: {
      offset: requireNonNegativeInteger(params.range, "offset", AGP_METHODS.resourcesRead),
      length: requireNonNegativeInteger(params.range, "length", AGP_METHODS.resourcesRead),
    },
  };
}

function parseSessionStartParams(raw: unknown): SessionStartParams {
  const params = requireObjectParams(raw, AGP_METHODS.sessionStart);
  if (!isRecord(params.session)) {
    throw new AgpRpcError(JSONRPC_ERROR_CODES.invalidParams, "session/start 缺少对象字段 session");
  }
  const runId = requireNonEmptyString(params.session, "run_id", AGP_METHODS.sessionStart);
  const startSave = params.session.start_save;
  if (startSave !== undefined && startSave !== null && typeof startSave !== "string") {
    throw new AgpRpcError(
      JSONRPC_ERROR_CODES.invalidParams,
      "session/start 的 session.start_save 必须是字符串或 null",
    );
  }
  return {
    session: {
      run_id: runId,
      start_save: startSave ?? null,
    },
  };
}

function parseEnvelope(line: string): JsonRpcRequest | JsonRpcErrorResponse {
  let parsed: unknown;
  try {
    parsed = JSON.parse(line) as unknown;
  } catch (error) {
    return errorResponse(
      null,
      JSONRPC_ERROR_CODES.parseError,
      `JSON 解析失败：${describeError(error)}`,
    );
  }
  if (!isRecord(parsed)) {
    return errorResponse(null, JSONRPC_ERROR_CODES.invalidRequest, "JSON-RPC 请求必须是对象");
  }
  const id = isRequestId(parsed.id) ? parsed.id : null;
  if (id === null) {
    return errorResponse(
      null,
      JSONRPC_ERROR_CODES.invalidRequest,
      "JSON-RPC 请求缺少有效的非负整数 id",
    );
  }
  if (parsed.jsonrpc !== JSONRPC_VERSION) {
    return errorResponse(
      id,
      JSONRPC_ERROR_CODES.invalidRequest,
      `jsonrpc 字段必须为 "${JSONRPC_VERSION}"`,
    );
  }
  if (typeof parsed.method !== "string" || parsed.method === "") {
    return errorResponse(id, JSONRPC_ERROR_CODES.invalidRequest, "JSON-RPC 请求缺少有效的方法名");
  }
  return {
    jsonrpc: JSONRPC_VERSION,
    id,
    method: parsed.method,
    params: parsed.params,
  };
}

export type AgpLineDispatcher = (line: string, signal?: AbortSignal) => Promise<JsonRpcResponse>;

/**
 * Create a stateful per-connection JSON-RPC dispatcher. Every method other than `initialize` is
 * rejected until `initialize` succeeds.
 */
export function createAgpDispatcher(handler: AgpProtocolHandler): AgpLineDispatcher {
  let initialized = false;

  return async (line, signal) => {
    const envelope = parseEnvelope(line);
    if ("error" in envelope) return envelope;

    if (!initialized && envelope.method !== AGP_METHODS.initialize) {
      return errorResponse(
        envelope.id,
        JSONRPC_ERROR_CODES.invalidRequest,
        "模块尚未初始化，请先调用 initialize",
      );
    }
    if (initialized && envelope.method === AGP_METHODS.initialize) {
      return errorResponse(
        envelope.id,
        JSONRPC_ERROR_CODES.invalidRequest,
        "模块已经初始化，不能重复调用 initialize",
      );
    }

    try {
      switch (envelope.method) {
        case AGP_METHODS.initialize: {
          const result = await handler.initialize(parseInitializeParams(envelope.params), signal);
          initialized = true;
          return successResponse(envelope.id, result);
        }
        case AGP_METHODS.toolsList: {
          requireObjectParams(envelope.params, AGP_METHODS.toolsList);
          return successResponse(envelope.id, await handler.listTools(signal));
        }
        case AGP_METHODS.toolsCall: {
          const params = parseToolsCallParams(envelope.params);
          return successResponse(envelope.id, await handler.callTool(params, signal));
        }
        case AGP_METHODS.resourcesList: {
          requireObjectParams(envelope.params, AGP_METHODS.resourcesList);
          return successResponse(envelope.id, await handler.listResources(signal));
        }
        case AGP_METHODS.resourcesRead: {
          const params = parseResourcesReadParams(envelope.params);
          return successResponse(envelope.id, await handler.readResource(params, signal));
        }
        case AGP_METHODS.sessionStart: {
          const params = parseSessionStartParams(envelope.params);
          return successResponse(envelope.id, await handler.startSession(params, signal));
        }
        case AGP_METHODS.sessionEnd: {
          requireObjectParams(envelope.params, AGP_METHODS.sessionEnd);
          return successResponse(envelope.id, await handler.endSession(signal));
        }
        default:
          return errorResponse(
            envelope.id,
            JSONRPC_ERROR_CODES.methodNotFound,
            `未知方法：${envelope.method}`,
          );
      }
    } catch (error) {
      signal?.throwIfAborted();
      if (error instanceof AgpRpcError) {
        return errorResponse(envelope.id, error.code, error.message, error.data);
      }
      return errorResponse(
        envelope.id,
        JSONRPC_ERROR_CODES.internalError,
        `内部错误：${describeError(error)}`,
      );
    }
  };
}

function writeResponseLine(
  output: NodeJS.WritableStream,
  response: JsonRpcResponse,
): Promise<void> {
  const payload = `${JSON.stringify(response)}\n`;
  return new Promise<void>((resolve, reject) => {
    output.write(payload, "utf8", (error) => {
      if (error) reject(error);
      else resolve();
    });
  });
}

function stripCarriageReturn(line: string): string {
  return line.endsWith("\r") ? line.slice(0, -1) : line;
}

/**
 * Serve newline-delimited JSON-RPC requests from `input` to `output` one at a time until `input`
 * reaches EOF. Multi-byte UTF-8 characters split across stream chunks are decoded losslessly via
 * `StringDecoder`.
 */
export async function serveAgpStdio(
  input: NodeJS.ReadableStream,
  output: NodeJS.WritableStream,
  handler: AgpProtocolHandler,
  signal?: AbortSignal,
): Promise<void> {
  const dispatch = createAgpDispatcher(handler);
  const decoder = new StringDecoder("utf8");
  let buffer = "";

  for await (const chunk of input) {
    signal?.throwIfAborted();
    buffer += typeof chunk === "string" ? chunk : decoder.write(Buffer.from(chunk));
    let newlineIndex = buffer.indexOf("\n");
    while (newlineIndex >= 0) {
      const line = stripCarriageReturn(buffer.slice(0, newlineIndex));
      buffer = buffer.slice(newlineIndex + 1);
      if (line.trim() !== "") {
        const response = await dispatch(line, signal);
        await writeResponseLine(output, response);
      }
      newlineIndex = buffer.indexOf("\n");
    }
  }

  buffer += decoder.end();
  const trailing = stripCarriageReturn(buffer);
  if (trailing.trim() !== "") {
    const response = await dispatch(trailing, signal);
    await writeResponseLine(output, response);
  }
}
