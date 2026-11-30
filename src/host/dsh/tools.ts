/**
 * The four model-facing tools of the planning-only plugin (M8). Their results are Chinese and
 * every long read forwards the tool's AbortSignal. There are deliberately no game-action tools:
 * the old `go`/`walk_to`/`route` family is not migrated (docs/migration-plan.md §5), and after a
 * passed submission the guard in gate.ts leaves only `chapter_status` callable.
 */

import type { Agent } from "@deepseek-ai/dsh-agent";
import type { ToolDefinition } from "@deepseek-ai/dsh-tools";
import { clarifyPreflightText } from "../../planner/index.ts";
import { CHAPTER_PLAN_STRUCTURE_GUIDE } from "../../runner/index.ts";
import { isRecord } from "../../shared/index.ts";
import type { SubmitOutcome } from "./planning.ts";
import type { ExecuteMode } from "./config.ts";

export type PlanningToolName =
  "read_chapter_facts" | "read_guide" | "submit_chapter_plan" | "chapter_status";

/** Default cooperative timeout for read_chapter_facts, read_guide and chapter_status. */
export const DEFAULT_TOOL_TIMEOUT_MS = 120_000;
/** Default cooperative timeout for submit_chapter_plan (gate + fake-game pre-run + save). */
export const DEFAULT_SUBMIT_TIMEOUT_MS = 300_000;

/** The complete tool set; the guard and the inherited-tool restriction use the same names. */
export const PLANNING_TOOL_NAMES: readonly string[] = [
  "read_chapter_facts",
  "read_guide",
  "submit_chapter_plan",
  "chapter_status",
];

export interface PlanningToolLimits {
  readonly toolTimeoutMs: number;
  readonly submitTimeoutMs: number;
  /** Task 72's switch; tool descriptions must say what happens after a pass. */
  readonly execute: ExecuteMode;
}

/**
 * Minimal planning backend consumed by the transport-agnostic tool specs. `PlanningService`
 * implements it in production; unit tests may supply a lightweight fake.
 */
export interface PlanningToolService<TSession = never> {
  facts(chapter: number | undefined, signal?: AbortSignal): Promise<string>;
  guide(section: string | number, signal?: AbortSignal): Promise<string>;
  submit(value: unknown, signal?: AbortSignal, session?: TSession): Promise<SubmitOutcome>;
  status(signal?: AbortSignal): Promise<string>;
}

/**
 * Transport-agnostic specification of one model-facing planning tool: name, Chinese description,
 * JSON Schema parameters, timeout, and async execution function. Both dsh's `ToolDefinition` and
 * AGP's `ToolDescriptor` + `tools/call` derive from this single definition.
 */
export interface PlanningToolSpec<TSession = never> {
  readonly name: PlanningToolName;
  readonly description: string;
  readonly parameters: Record<string, unknown>;
  readonly timeoutMs: number;
  execute(args: unknown, signal: AbortSignal, session?: TSession): Promise<string>;
}

/** The submit description follows the switch and always embeds the current structural contract. */
function submitDescription(execute: ExecuteMode): string {
  const behavior =
    execute === "none"
      ? "通过就原子保存为本章计划，不执行（execute=none），可以接着规划下一章。"
      : `通过就原子保存为本章计划，章状态变成等待执行，执行器在后台用${execute === "sim" ? "假游戏" : "真机"}跑整章。`;
  return (
    "交一整章的计划。先按 runner/plan 做结构校验，再用游戏数据做关口（引用、可达、旗标、" +
    "首领、商店和选项），最后在假游戏里预跑整章并核对章目标；有退回就列出问题和站号，" +
    `不保存；${behavior}\n\n${CHAPTER_PLAN_STRUCTURE_GUIDE}`
  );
}

function statusDescription(execute: ExecuteMode): string {
  if (execute === "none") {
    return (
      "看当前章计划是否已通过、是否执行。execute=none 只保存计划，没有后台执行器，也不会" +
      "连游戏主机。"
    );
  }
  return (
    "看当前章进度：等待执行、执行中、阻塞、完成或异常停止，附已完成站数。执行期间只有这个" +
    "工具能用。"
  );
}

function errorText(error: unknown): string {
  return error instanceof Error ? error.message || error.name : String(error);
}

function dshTool(spec: PlanningToolSpec<Agent>): ToolDefinition {
  return {
    name: spec.name,
    description: spec.description,
    parameters: spec.parameters,
    timeoutMs: spec.timeoutMs,
    output: {
      schema: { type: "string" },
      render: (_args, value) => [
        { type: "text", text: typeof value === "string" ? value : JSON.stringify(value) },
      ],
    },
    async execute(args, exec) {
      try {
        return await spec.execute(args, exec.signal, exec.agent);
      } catch (error) {
        exec.signal.throwIfAborted();
        return `工具出错：${errorText(error)}`;
      }
    },
  };
}

function chapterArgument(args: unknown): number | undefined | string {
  if (!isRecord(args) || args.chapter === undefined) return undefined;
  const chapter = args.chapter;
  if (typeof chapter !== "number" || !Number.isInteger(chapter) || chapter <= 0) {
    return "chapter 要写正整数，或者省略表示当前章。";
  }
  return chapter;
}

type SectionArgument =
  | { readonly ok: true; readonly section: string | number }
  | { readonly ok: false; readonly error: string };

function sectionArgument(args: unknown): SectionArgument {
  if (!isRecord(args)) return { ok: false, error: "read_guide 的参数要是对象。" };
  const section = args.section;
  if (typeof section === "number") {
    if (!Number.isInteger(section) || section < 0) {
      return { ok: false, error: "section 写节号时要是 0 以上的整数（序章是 0）。" };
    }
    return { ok: true, section };
  }
  if (typeof section === "string" && section.trim() !== "") {
    return { ok: true, section: section.trim() };
  }
  return { ok: false, error: "read_guide 要写 section：小节标题，或攻略里的节号（序章是 0）。" };
}

/**
 * Build the transport-agnostic planning tool specifications shared by the dsh plugin and the AGP
 * external game module. Thrown errors propagate from `execute` so each host can render its own
 * error envelope.
 */
export function planningToolSpecs<TSession = never>(
  service: PlanningToolService<TSession>,
  limits: PlanningToolLimits,
): readonly PlanningToolSpec<TSession>[] {
  return [
    {
      name: "read_chapter_facts",
      description:
        "取当前章（或指定章）的事实单：剧情事件、首领、怪物、地图、宝箱、隐藏道具、商店、" +
        "存档点和回复点，每条都带计划能直接抄的引用键。写计划前先读它。",
      parameters: {
        type: "object",
        properties: {
          chapter: { type: "integer", description: "第几章（1–23）；省略就取当前章。" },
        },
        additionalProperties: false,
      },
      timeoutMs: limits.toolTimeoutMs,
      async execute(args, signal) {
        const chapter = chapterArgument(args);
        if (typeof chapter === "string") return chapter;
        return await service.facts(chapter, signal);
      },
    },
    {
      name: "read_guide",
      description:
        "读攻略缓存里某一节的原文。section 写节号（序章是 0，正文从 1 开始）或小节标题。",
      parameters: {
        type: "object",
        properties: {
          section: {
            oneOf: [
              { type: "string", description: "小节标题，例如指南里的地名。" },
              { type: "integer", description: "攻略节号，序章是 0。" },
            ],
            description: "攻略小节标题或节号。",
          },
        },
        required: ["section"],
        additionalProperties: false,
      },
      timeoutMs: limits.toolTimeoutMs,
      async execute(args, signal) {
        const parsed = sectionArgument(args);
        if (!parsed.ok) return parsed.error;
        return await service.guide(parsed.section, signal);
      },
    },
    {
      name: "submit_chapter_plan",
      description: submitDescription(limits.execute),
      parameters: {
        type: "object",
        properties: {
          plan: {
            type: "object",
            description: "完整的 ChapterPlan v2 JSON 对象（version、chapter、goal、segments 等）。",
          },
        },
        required: ["plan"],
        additionalProperties: false,
      },
      timeoutMs: limits.submitTimeoutMs,
      async execute(args, signal, session) {
        if (!isRecord(args) || !isRecord(args.plan)) {
          return "submit_chapter_plan 要写 plan：完整的 ChapterPlan v2 对象。";
        }
        const outcome = await service.submit(args.plan, signal, session);
        return outcome.text.startsWith("章计划被退回：假游戏预跑没通过")
          ? clarifyPreflightText(outcome.text)
          : outcome.text;
      },
    },
    {
      name: "chapter_status",
      description: statusDescription(limits.execute),
      parameters: { type: "object", properties: {}, additionalProperties: false },
      timeoutMs: limits.toolTimeoutMs,
      async execute(_args, signal) {
        return await service.status(signal);
      },
    },
  ];
}

/** Build the dsh tool definitions; `service` carries the game and the durable gate state. */
export function planningTools(
  service: PlanningToolService<Agent>,
  limits: PlanningToolLimits,
): readonly ToolDefinition[] {
  return planningToolSpecs<Agent>(service, limits).map(dshTool);
}
