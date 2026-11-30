/**
 * FFPR game-module implementation for AGP (`../agp/docs/game-protocol.md`, task 95).
 *
 * Exposes the exact same four planning tools, descriptions, JSON Schemas, timeouts, chapter
 * ownership guard, static data gate, and fake-game pre-run as the dsh plugin (`src/host/dsh/`),
 * over AGP's JSON-RPC surface. Execution under AGP is deferred to a separate task, so only
 * `execute: "none"` (validate, pre-run, and save the plan offline) is accepted here.
 */

import { readFile } from "node:fs/promises";
import { join } from "node:path";
import { byKey, describeError, isRecord, REPO } from "../../shared/index.ts";
import { ChapterGate, checkChapterToolGuard, type ChapterOwner } from "../dsh/gate.ts";
import { PlanningService, type SubmitOutcome } from "../dsh/planning.ts";
import {
  DEFAULT_SUBMIT_TIMEOUT_MS,
  DEFAULT_TOOL_TIMEOUT_MS,
  planningToolSpecs,
  type PlanningToolName,
  type PlanningToolService,
  type PlanningToolSpec,
} from "../dsh/tools.ts";
import { SimChapterPreflight } from "../preflight.ts";
import {
  AGP_PROTOCOL_VERSION,
  AgpRpcError,
  JSONRPC_ERROR_CODES,
  type AgpProtocolHandler,
  type EmptyResult,
  type InitializeParams,
  type InitializeResult,
  type ResourcesListResult,
  type ResourcesReadParams,
  type ResourcesReadResult,
  type SessionEndResult,
  type SessionReport,
  type SessionStartParams,
  type ToolCategory,
  type ToolDescriptor,
  type ToolsCallParams,
  type ToolsCallResult,
  type ToolsListResult,
} from "./protocol.ts";

/**
 * Stable version of the planning tool surface exposed to AGP.
 * IMPORTANT: Whenever any tool name, Chinese description, or parameter JSON Schema changes,
 * increment this version string so AGP competition records distinguish the toolsets.
 */
export const TOOLSET_VERSION = "ffpr-planning-1";

export interface PlanningModuleService extends PlanningToolService {
  owner(): ChapterOwner | null;
  refreshOwner?(signal?: AbortSignal): Promise<void>;
}

export interface AgpModuleOptions {
  readonly game: string;
  /** Execution switch; only `"none"` is supported here (`"sim"` and `"live"` throw on startup). */
  readonly execute?: string;
  readonly env?: NodeJS.ProcessEnv;
  readonly moduleVersion?: string;
  readonly toolTimeoutMs?: number;
  readonly submitTimeoutMs?: number;
  readonly preflightTimeoutMs?: number;
  /** Test seam: override the underlying `PlanningService`. */
  readonly service?: PlanningModuleService;
  /** Test seam: share a `ChapterGate` with the default `PlanningService`. */
  readonly gate?: ChapterGate;
  /** Diagnostic sink (written to stderr in the CLI; never receives protocol payloads). */
  readonly log?: (message: string) => void;
}

interface ToolCategoryMeta {
  readonly category: ToolCategory;
  readonly sideEffects: boolean;
}

function categoryMeta(name: PlanningToolName): ToolCategoryMeta {
  switch (name) {
    case "read_chapter_facts":
    case "read_guide":
      return { category: "data", sideEffects: false };
    case "submit_chapter_plan":
      return { category: "plan", sideEffects: true };
    case "chapter_status":
      return { category: "status", sideEffects: false };
  }
}

function toolErrorText(error: unknown): string {
  return error instanceof Error ? error.message || error.name : String(error);
}

/** Validate the execution switch: AGP planning modules only save accepted plans (`none`). */
export function assertAgpExecuteMode(execute: string | undefined): "none" {
  if (execute === undefined || execute === "none") return "none";
  if (execute === "sim" || execute === "live") {
    throw new Error(
      `AGP 模块只支持 execute=none（只保存计划，不起执行器），收到「${execute}」；AGP 下的章执行另有任务。`,
    );
  }
  throw new Error(`不认识的 execute 模式「${execute}」，AGP 模块只支持 none。`);
}

let cachedPackageVersion: Promise<string> | undefined;

async function readPackageVersion(signal?: AbortSignal): Promise<string> {
  const raw = await readFile(join(REPO, "package.json"), { encoding: "utf8", signal });
  let parsed: unknown;
  try {
    parsed = JSON.parse(raw) as unknown;
  } catch (error) {
    throw new Error(`解析 package.json 失败：${describeError(error)}`, { cause: error });
  }
  if (!isRecord(parsed) || typeof parsed.version !== "string" || parsed.version.trim() === "") {
    throw new Error("package.json 缺少有效的 version 字段");
  }
  return parsed.version;
}

function loadPackageVersion(signal?: AbortSignal): Promise<string> {
  if (signal !== undefined) return readPackageVersion(signal);
  cachedPackageVersion ??= readPackageVersion();
  return cachedPackageVersion;
}

function createDefaultService(game: string, options: AgpModuleOptions): PlanningService {
  const gate = options.gate ?? new ChapterGate();
  return new PlanningService({
    game,
    gate,
    execute: "none",
    ...(options.env === undefined ? {} : { env: options.env }),
    preflight: ({ data, graph }) =>
      new SimChapterPreflight({
        game,
        data,
        graph,
        ...(options.env === undefined ? {} : { env: options.env }),
      }),
    ...(options.preflightTimeoutMs === undefined
      ? {}
      : { preflightTimeoutMs: options.preflightTimeoutMs }),
    ...(options.log === undefined ? {} : { warn: options.log }),
  });
}

const ACCEPTED_CHAPTER_PATTERN = /^第\s*(\d+)\s*章/u;

interface SubmitAttempt {
  outcome?: SubmitOutcome;
  chapter: number | null;
}

interface SessionSubmissionStats {
  submissions: number;
  rejections: number;
  accepted: number;
  acceptedChapter: number | null;
  acceptedChapters: number[];
}

function emptySessionStats(): SessionSubmissionStats {
  return {
    submissions: 0,
    rejections: 0,
    accepted: 0,
    acceptedChapter: null,
    acceptedChapters: [],
  };
}

function extractChapterNumber(plan: unknown, outcomeText: string): number | null {
  if (isRecord(plan)) {
    const chapter = plan.chapter;
    if (typeof chapter === "number" && Number.isInteger(chapter) && chapter > 0) {
      return chapter;
    }
  }
  const match = ACCEPTED_CHAPTER_PATTERN.exec(outcomeText);
  if (match?.[1] !== undefined) {
    const parsed = Number.parseInt(match[1], 10);
    if (Number.isSafeInteger(parsed) && parsed > 0) return parsed;
  }
  return null;
}

function formatSessionSummary(stats: SessionSubmissionStats): string {
  if (stats.submissions === 0) {
    return "本会话未提交章计划";
  }
  if (stats.accepted === 0) {
    return `章计划未通过（提交 ${stats.submissions} 次，退回 ${stats.rejections} 次）`;
  }
  if (stats.accepted === 1) {
    const prefix = stats.acceptedChapter === null ? "章计划" : `第 ${stats.acceptedChapter} 章计划`;
    return `${prefix}已通过并保存（提交 ${stats.submissions} 次，退回 ${stats.rejections} 次）`;
  }
  const uniqueChapters = [...new Set(stats.acceptedChapters)];
  const prefix = uniqueChapters.length === 0 ? "章计划" : `第 ${uniqueChapters.join("、")} 章计划`;
  return (
    `${prefix}已通过并保存（提交 ${stats.submissions} 次，` +
    `通过 ${stats.accepted} 次，退回 ${stats.rejections} 次）`
  );
}

function buildSessionReport(stats: SessionSubmissionStats): SessionReport {
  const goalMet = stats.submissions === 0 ? null : stats.accepted > 0;
  const metrics: Record<string, number> = {
    submissions: stats.submissions,
    rejections: stats.rejections,
    accepted: stats.accepted,
    ...(stats.accepted > 0 && stats.acceptedChapter !== null
      ? { accepted_chapter: stats.acceptedChapter }
      : {}),
  };
  return {
    goal_met: goalMet,
    summary: formatSessionSummary(stats),
    metrics,
  };
}

/**
 * Wrap the underlying planning service so `submit_chapter_plan` outcomes are recorded per call
 * through `planningToolSpecs`'s session parameter without altering dsh tool specs.
 */
function trackSubmissions(service: PlanningModuleService): PlanningToolService<SubmitAttempt> {
  return {
    facts: (chapter, signal) => service.facts(chapter, signal),
    guide: (section, signal) => service.guide(section, signal),
    submit: async (value, signal, attempt) => {
      const outcome = await service.submit(value, signal);
      if (attempt !== undefined) {
        attempt.outcome = outcome;
        attempt.chapter = extractChapterNumber(value, outcome.text);
      }
      return outcome;
    },
    status: (signal) => service.status(signal),
  };
}

export class AgpGameModule implements AgpProtocolHandler {
  readonly game: string;
  private readonly service: PlanningModuleService;
  private readonly specs: readonly PlanningToolSpec<SubmitAttempt>[];
  private readonly specByName: ReadonlyMap<string, PlanningToolSpec<SubmitAttempt>>;
  private readonly moduleVersion: string | undefined;
  private readonly log: ((message: string) => void) | undefined;
  private activeRunId: string | null = null;
  private sessionStats: SessionSubmissionStats = emptySessionStats();

  constructor(options: AgpModuleOptions) {
    const normalized = byKey(options.game).key;
    const execute = assertAgpExecuteMode(options.execute);
    const service = options.service ?? createDefaultService(normalized, options);
    const specs = planningToolSpecs<SubmitAttempt>(trackSubmissions(service), {
      toolTimeoutMs: options.toolTimeoutMs ?? DEFAULT_TOOL_TIMEOUT_MS,
      submitTimeoutMs: options.submitTimeoutMs ?? DEFAULT_SUBMIT_TIMEOUT_MS,
      execute,
    });
    this.game = normalized;
    this.service = service;
    this.specs = specs;
    this.specByName = new Map(specs.map((spec) => [spec.name, spec]));
    this.moduleVersion = options.moduleVersion;
    this.log = options.log;
  }

  currentRunId(): string | null {
    return this.activeRunId;
  }

  private recordSubmission(accepted: boolean, chapter: number | null): void {
    this.sessionStats.submissions += 1;
    if (accepted) {
      this.sessionStats.accepted += 1;
      if (chapter !== null) {
        this.sessionStats.acceptedChapter = chapter;
        this.sessionStats.acceptedChapters.push(chapter);
      }
    } else {
      this.sessionStats.rejections += 1;
    }
  }

  async initialize(params: InitializeParams, signal?: AbortSignal): Promise<InitializeResult> {
    if (params.protocol_version !== AGP_PROTOCOL_VERSION) {
      throw new AgpRpcError(
        JSONRPC_ERROR_CODES.invalidParams,
        `不支持的协议版本「${params.protocol_version}」，当前仅支持 ${AGP_PROTOCOL_VERSION}`,
      );
    }
    await this.service.refreshOwner?.(signal);
    const version = this.moduleVersion ?? (await loadPackageVersion(signal));
    return {
      info: {
        game_id: this.game,
        module_version: version,
        toolset_version: TOOLSET_VERSION,
      },
    };
  }

  listTools(): Promise<ToolsListResult> {
    const tools: ToolDescriptor[] = this.specs.map((spec) => {
      const meta = categoryMeta(spec.name);
      return {
        name: spec.name,
        description: spec.description,
        parameters: spec.parameters,
        category: meta.category,
        side_effects: meta.sideEffects,
        timeout_ms: spec.timeoutMs,
      };
    });
    return Promise.resolve({ tools });
  }

  async callTool(params: ToolsCallParams, signal?: AbortSignal): Promise<ToolsCallResult> {
    const spec = this.specByName.get(params.name);
    if (spec === undefined) {
      throw new AgpRpcError(JSONRPC_ERROR_CODES.invalidParams, `未知工具：${params.name}`);
    }
    const isSubmit = spec.name === "submit_chapter_plan";
    const refused = checkChapterToolGuard(spec.name, this.service.owner());
    if (refused !== undefined) {
      if (isSubmit) this.recordSubmission(false, null);
      return {
        output: {
          content: [{ type: "text", text: refused }],
          is_error: true,
        },
      };
    }
    const callSignal = signal ?? new AbortController().signal;
    const attempt: SubmitAttempt | undefined = isSubmit ? { chapter: null } : undefined;
    try {
      const text = await spec.execute(params.args, callSignal, attempt);
      if (attempt !== undefined) {
        this.recordSubmission(attempt.outcome?.accepted === true, attempt.chapter);
      }
      return {
        output: {
          content: [{ type: "text", text }],
          is_error: false,
        },
      };
    } catch (error) {
      signal?.throwIfAborted();
      if (isSubmit) this.recordSubmission(false, null);
      return {
        output: {
          content: [{ type: "text", text: `工具出错：${toolErrorText(error)}` }],
          is_error: true,
        },
      };
    }
  }

  listResources(): Promise<ResourcesListResult> {
    return Promise.resolve({ resources: [] });
  }

  readResource(params: ResourcesReadParams): Promise<ResourcesReadResult> {
    return Promise.reject(
      new AgpRpcError(JSONRPC_ERROR_CODES.invalidParams, `没有这个资源：${params.uri}`),
    );
  }

  async startSession(params: SessionStartParams, signal?: AbortSignal): Promise<EmptyResult> {
    this.activeRunId = params.session.run_id;
    this.sessionStats = emptySessionStats();
    await this.service.refreshOwner?.(signal);
    const saveNote =
      params.session.start_save === null ? "" : ` start_save=${params.session.start_save}`;
    this.log?.(`会话开始：game=${this.game} run_id=${params.session.run_id}${saveNote}`);
    return {};
  }

  endSession(): Promise<SessionEndResult> {
    const report = buildSessionReport(this.sessionStats);
    if (this.activeRunId !== null) {
      this.log?.(
        `会话结束：game=${this.game} run_id=${this.activeRunId} goal_met=${String(report.goal_met)}`,
      );
      this.activeRunId = null;
    }
    return Promise.resolve({ report });
  }
}

export function createAgpGameModule(options: AgpModuleOptions): AgpGameModule {
  return new AgpGameModule(options);
}
