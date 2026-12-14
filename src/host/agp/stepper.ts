/**
 * Station-by-station chapter executor backing the AGP `run_chapter_step` tool (task 105,
 * agp task 48 contract).
 *
 * A single background `executeChapter` call runs per session and pauses at `beforeStation`
 * before each station. Each `run_chapter_step` call releases one station, waits until either
 * the executor parks before the next station or the chapter settles (`done`, `blocked`, or
 * `failed`), and returns an AGP tool output carrying both a structured `json` block and a
 * human-readable Chinese `text` summary. Only genuine unexpected exceptions set `is_error: true`;
 * chapter blocks return `is_error: false` with `state: "blocked"`.
 */

import {
  chapterProgressPath,
  readChapterProgress,
  type ChapterPlan,
  type ChapterProgress,
  type ChapterRunResult,
  type PlanStation,
  type ResumePosition,
  type RunEventInput,
  type StationTarget,
} from "../../runner/index.ts";
import { describeError } from "../../shared/index.ts";
import {
  loadCurrentChapterPlan,
  resumableProgressForPlan,
  runChapterExecution,
  type ActiveExecuteMode,
  type ChapterRuntimeAssembly,
  type ChapterRuntimeFactory,
} from "../chapter-exec.ts";
import type { ToolDescriptor, ToolsCallResult } from "./protocol.ts";

export const RUN_CHAPTER_STEP_TOOL_NAME = "run_chapter_step";

/** 45 minutes: grinding stations can take a long time in live mode. */
export const RUN_CHAPTER_STEP_TIMEOUT_MS = 2_700_000;

export const RUN_CHAPTER_STEP_DESCRIPTOR: ToolDescriptor = {
  name: RUN_CHAPTER_STEP_TOOL_NAME,
  description: "执行当前已通过章计划的下一站（由 AGP 执行阶段反复调用，不开放给模型）。",
  parameters: {
    type: "object",
    properties: {},
    additionalProperties: false,
  },
  category: "action",
  side_effects: true,
  timeout_ms: RUN_CHAPTER_STEP_TIMEOUT_MS,
};

export type ChapterStepState = "running" | "done" | "blocked" | "failed";

export interface ChapterStepValue {
  readonly state: ChapterStepState;
  readonly summary: string;
  readonly chapter: number | null;
  readonly segment: number | null;
  readonly station: number | null;
  readonly status: string;
  readonly note: string;
  readonly reason?: string;
  readonly do?: string;
  readonly to?: string;
  readonly stations_done?: number;
  readonly stations_total?: number;
}

export interface ExecutionSessionSummary {
  readonly done: boolean;
  readonly blocked: boolean;
  readonly summary: string;
  readonly stationsDone: number;
  readonly stationsTotal: number;
  readonly segmentsDone: number;
}

export interface ChapterStepperOptions {
  readonly game: string;
  readonly execute: ActiveExecuteMode;
  readonly env?: NodeJS.ProcessEnv;
  readonly planPath?: string;
  readonly progressPath?: string;
  /** Test seam: one factory replacing both sim and live assemblies. */
  readonly runtime?: ChapterRuntimeFactory;
  /** Test seam: replace mode-specific assemblies without touching real machines. */
  readonly assembly?: ChapterRuntimeAssembly;
  /** Resume at this zero-based station even when progress says done (like `--from`). */
  readonly from?: ResumePosition;
  readonly now?: () => Date;
  readonly warn?: (message: string) => void;
}

interface GatePosition {
  readonly segment: number;
  readonly station: number;
}

interface ParkedGate {
  readonly at: GatePosition;
  readonly release: () => void;
}

interface ObservedStation {
  readonly segment: number;
  readonly station: number;
  readonly do: string | undefined;
  readonly to: string | undefined;
  readonly status: string;
  readonly note: string;
}

interface ProgressMetrics {
  readonly stationsDone: number;
  readonly stationsTotal: number;
  readonly segmentsDone: number;
}

const ACTION_LABELS: Readonly<Record<string, string>> = {
  story: "剧情",
  open: "开箱",
  move: "移动",
  grind: "练级",
  heal: "回复",
  save: "存档",
  talk: "对话",
  buy: "购买",
  choose: "选项",
  boss: "首领",
};

const STATUS_LABELS: Readonly<Record<string, string>> = {
  done: "完成",
  skipped: "跳过",
  failed: "失败",
  blocked: "阻塞",
};

function abortError(message: string): Error {
  const error = new Error(message);
  error.name = "AbortError";
  return error;
}

function targetSummary(target: StationTarget): string {
  if (target.name !== undefined && target.name.trim() !== "") return target.name.trim();
  switch (target.kind) {
    case "map":
      return `地图 ${target.mapId}`;
    case "event":
      return `事件 ${target.mapId}:${target.entityId}`;
    case "npc":
      return `NPC ${target.mapId}:${target.entityId}`;
    case "chest":
      return `宝箱 ${target.mapId}:${target.flagId}`;
    case "hiddenItem":
      return `隐藏道具 ${target.mapId}`;
    case "shop":
      return `商店 ${target.shopId}`;
    case "boss":
      return `首领 ${target.groupId}`;
    case "exit":
      return `出口 ${target.mapId}`;
    case "savePoint":
      return `存档点 ${target.mapId}`;
    case "restorePoint":
      return `回复点 ${target.mapId}`;
  }
}

function planStationAt(
  plan: ChapterPlan | null,
  segment: number | null,
  station: number | null,
): PlanStation | undefined {
  if (plan === null || segment === null || station === null) return undefined;
  return plan.segments[segment]?.stations[station];
}

function stationDescriptor(
  plan: ChapterPlan | null,
  segment: number,
  station: number,
  fallbackDo?: string,
  fallbackTo?: string,
): { readonly prefix: string; readonly do?: string; readonly to?: string } {
  const planned = planStationAt(plan, segment, station);
  const action = planned?.do ?? fallbackDo;
  const actionLabel = action === undefined ? "" : (ACTION_LABELS[action] ?? action);
  const targetLabel = planned === undefined ? (fallbackTo ?? "") : targetSummary(planned.target);
  const parts = [`第 ${segment + 1} 段第 ${station + 1} 站`];
  if (actionLabel !== "") parts.push(actionLabel);
  if (targetLabel !== "") parts.push(targetLabel);
  return {
    prefix: parts.join(" "),
    ...(action === undefined ? {} : { do: action }),
    ...(targetLabel === "" ? {} : { to: targetLabel }),
  };
}

function planStationTotal(plan: ChapterPlan | null): number {
  if (plan === null) return 0;
  return plan.segments.reduce((sum, segment) => sum + segment.stations.length, 0);
}

function metricsOfProgress(
  progress: ChapterProgress | null,
  plan: ChapterPlan | null,
): ProgressMetrics {
  if (progress === null) {
    return { stationsDone: 0, stationsTotal: planStationTotal(plan), segmentsDone: 0 };
  }
  let stationsDone = 0;
  let stationsTotal = 0;
  let segmentsDone = 0;
  for (const segment of progress.segments) {
    let segmentFinished = segment.stations.length > 0;
    for (const station of segment.stations) {
      stationsTotal += 1;
      if (station.status === "done") {
        stationsDone += 1;
      } else if (station.status !== "skipped") {
        segmentFinished = false;
      }
    }
    if (segmentFinished) segmentsDone += 1;
  }
  return { stationsDone, stationsTotal, segmentsDone };
}

function stepResult(value: ChapterStepValue): ToolsCallResult {
  return {
    output: {
      content: [
        { type: "json", value },
        { type: "text", text: value.summary },
      ],
      is_error: value.state === "failed",
    },
  };
}

function noPlanValue(): ChapterStepValue {
  const reason = "没有通过检查的计划";
  return {
    state: "blocked",
    summary: reason,
    chapter: null,
    segment: null,
    station: null,
    status: "blocked",
    note: reason,
    reason,
  };
}

export class ChapterStepper {
  private readonly game: string;
  private readonly execute: ActiveExecuteMode;
  private readonly env: NodeJS.ProcessEnv;
  private readonly planPath: string | undefined;
  private readonly progressPath: string;
  private readonly runtime: ChapterRuntimeFactory | undefined;
  private readonly assembly: ChapterRuntimeAssembly | undefined;
  private readonly from: ResumePosition | undefined;
  private readonly now: () => Date;
  private readonly warn: ((message: string) => void) | undefined;

  private invoked = false;
  private started = false;
  private stopping = false;
  private stepInFlight = false;
  private initialReleasePending = false;
  private plan: ChapterPlan | null = null;
  private latestProgress: ChapterProgress | null = null;
  private terminal: ChapterStepValue | null = null;
  private sessionAbort: AbortController | null = null;
  private bgPromise: Promise<void> | null = null;
  private parkedGate: ParkedGate | null = null;
  private stepWaiter: (() => void) | null = null;
  private currentAt: GatePosition | null = null;
  private lastObserved: ObservedStation | null = null;
  private readonly doneKeys = new Set<string>();

  constructor(options: ChapterStepperOptions) {
    this.game = options.game;
    this.execute = options.execute;
    this.env = options.env ?? process.env;
    this.planPath = options.planPath;
    this.progressPath = options.progressPath ?? chapterProgressPath(options.game, this.env);
    this.runtime = options.runtime;
    this.assembly = options.assembly;
    this.from = options.from;
    this.now = options.now ?? (() => new Date());
    this.warn = options.warn;
  }

  wasInvoked(): boolean {
    return this.invoked;
  }

  async step(callSignal?: AbortSignal): Promise<ToolsCallResult> {
    callSignal?.throwIfAborted();
    this.invoked = true;
    if (this.terminal !== null) return stepResult(this.terminal);
    if (this.stepInFlight) {
      return stepResult(this.failValue("上一步执行尚未结束，不能并发调用 run_chapter_step"));
    }

    this.stepInFlight = true;
    try {
      if (!this.started) {
        return await this.startAndRunFirstStep(callSignal);
      }
      return await this.releaseAndWaitStep(callSignal);
    } finally {
      this.stepInFlight = false;
    }
  }

  async stop(): Promise<void> {
    this.stopping = true;
    this.sessionAbort?.abort(abortError("会话结束，中止章执行"));
    const pending = this.bgPromise;
    if (pending !== null) {
      await pending;
    }
  }

  sessionSummary(): ExecutionSessionSummary {
    const metrics = metricsOfProgress(this.latestProgress, this.plan);
    const chapter = this.plan?.chapter ?? this.latestProgress?.chapter ?? null;
    if (this.terminal?.state === "done") {
      const summary =
        chapter === null
          ? `章执行完成（${metrics.stationsDone}/${metrics.stationsTotal} 站，${metrics.segmentsDone} 段）`
          : `第 ${chapter} 章执行完成（${metrics.stationsDone}/${metrics.stationsTotal} 站，${metrics.segmentsDone} 段）`;
      return {
        done: true,
        blocked: false,
        summary,
        ...metrics,
      };
    }
    if (this.terminal?.state === "blocked") {
      return {
        done: false,
        blocked: true,
        summary: this.terminal.summary,
        ...metrics,
      };
    }
    if (this.terminal?.state === "failed") {
      return {
        done: false,
        blocked: false,
        summary: this.terminal.summary,
        ...metrics,
      };
    }
    const summary =
      chapter === null
        ? "章执行已中止"
        : `第 ${chapter} 章执行已中止（已完成 ${metrics.stationsDone}/${metrics.stationsTotal} 站）`;
    return {
      done: false,
      blocked: false,
      summary,
      ...metrics,
    };
  }

  private async startAndRunFirstStep(callSignal?: AbortSignal): Promise<ToolsCallResult> {
    let plan: ChapterPlan | null;
    let rawProgress: ChapterProgress | null;
    try {
      plan = await loadCurrentChapterPlan(this.game, {
        env: this.env,
        ...(this.planPath === undefined ? {} : { planPath: this.planPath }),
        ...(callSignal === undefined ? {} : { signal: callSignal }),
      });
      if (plan === null) {
        this.terminal = noPlanValue();
        return stepResult(this.terminal);
      }
      rawProgress = await readChapterProgress(this.game, this.progressPath, callSignal);
    } catch (error) {
      callSignal?.throwIfAborted();
      this.terminal = this.failValue(describeError(error));
      return stepResult(this.terminal);
    }

    this.plan = plan;
    const resumable = resumableProgressForPlan(plan, rawProgress);
    this.latestProgress = resumable;
    this.seedDoneKeys(resumable);

    if (resumable !== null && resumable.status === "done" && this.from === undefined) {
      const metrics = metricsOfProgress(resumable, plan);
      const summary = `第 ${plan.chapter} 章已完成（${metrics.stationsDone}/${metrics.stationsTotal} 站）`;
      this.terminal = {
        state: "done",
        summary,
        chapter: plan.chapter,
        segment: Math.max(0, plan.segments.length - 1),
        station: null,
        status: "done",
        note: summary,
        stations_done: metrics.stationsDone,
        stations_total: metrics.stationsTotal,
      };
      return stepResult(this.terminal);
    }

    this.started = true;
    this.initialReleasePending = true;
    const controller = new AbortController();
    this.sessionAbort = controller;

    const waited = this.createStepWaitPromise(callSignal);
    this.bgPromise = this.runBackground(plan, resumable, controller.signal);
    await waited;
    return this.currentStepResult();
  }

  private async releaseAndWaitStep(callSignal?: AbortSignal): Promise<ToolsCallResult> {
    if (this.terminal !== null) return stepResult(this.terminal);
    if (this.parkedGate === null) {
      if (this.bgPromise !== null) await this.bgPromise;
      return this.currentStepResult();
    }
    const waited = this.createStepWaitPromise(callSignal);
    const gate = this.parkedGate;
    this.parkedGate = null;
    gate.release();
    await waited;
    return this.currentStepResult();
  }

  private createStepWaitPromise(callSignal?: AbortSignal): Promise<void> {
    return new Promise<void>((resolve, reject) => {
      let settled = false;
      const finish = (): void => {
        if (settled) return;
        settled = true;
        callSignal?.removeEventListener("abort", onCallAbort);
        if (this.stepWaiter === finish) this.stepWaiter = null;
        resolve();
      };
      const onCallAbort = (): void => {
        if (settled) return;
        settled = true;
        if (this.stepWaiter === finish) this.stepWaiter = null;
        this.stopping = true;
        this.sessionAbort?.abort(callSignal?.reason ?? abortError("工具调用已取消"));
        reject(
          callSignal?.reason instanceof Error ? callSignal.reason : abortError("工具调用已取消"),
        );
      };
      if (callSignal?.aborted === true) {
        onCallAbort();
        return;
      }
      this.stepWaiter = finish;
      callSignal?.addEventListener("abort", onCallAbort, { once: true });
    });
  }

  private notifyStepDone(): void {
    const waiter = this.stepWaiter;
    this.stepWaiter = null;
    waiter?.();
  }

  private seedDoneKeys(progress: ChapterProgress | null): void {
    this.doneKeys.clear();
    if (progress === null) return;
    for (let segment = 0; segment < progress.segments.length; segment += 1) {
      const row = progress.segments[segment];
      if (row === undefined) continue;
      for (const station of row.stations) {
        if (station.status === "done") {
          this.doneKeys.add(`${segment}:${station.index}`);
        }
      }
    }
  }

  private observeEvent(event: RunEventInput): void {
    if (typeof event.segment !== "number" || typeof event.station !== "number") return;
    if (event.type === "station.end") {
      const status = event.status ?? event.result ?? "done";
      if (status === "done") {
        this.doneKeys.add(`${event.segment}:${event.station}`);
      }
      this.lastObserved = {
        segment: event.segment,
        station: event.station,
        do: event.do,
        to: event.to,
        status,
        note: event.note ?? event.reason ?? "",
      };
      return;
    }
    if (event.type === "fallback" && event.kind === "skip") {
      this.lastObserved = {
        segment: event.segment,
        station: event.station,
        do: this.lastObserved?.do ?? event.do,
        to: this.lastObserved?.to ?? event.to,
        status: "skipped",
        note: event.note ?? event.reason ?? this.lastObserved?.note ?? "可选站已跳过",
      };
    }
  }

  private async runBackground(
    plan: ChapterPlan,
    progress: ChapterProgress | null,
    signal: AbortSignal,
  ): Promise<void> {
    const beforeStation = (
      at: { readonly segment: number; readonly station: number },
      gateSignal?: AbortSignal,
    ): Promise<void> => {
      if (gateSignal?.aborted === true) {
        return Promise.reject(abortError("会话已中止"));
      }
      if (this.initialReleasePending) {
        this.initialReleasePending = false;
        this.currentAt = { segment: at.segment, station: at.station };
        this.lastObserved = null;
        return Promise.resolve();
      }
      return new Promise<void>((resolve, reject) => {
        let settled = false;
        const onAbort = (): void => {
          if (settled) return;
          settled = true;
          if (this.parkedGate?.release === release) this.parkedGate = null;
          reject(abortError("会话已中止"));
        };
        const release = (): void => {
          if (settled) return;
          settled = true;
          gateSignal?.removeEventListener("abort", onAbort);
          if (this.parkedGate?.release === release) this.parkedGate = null;
          this.currentAt = { segment: at.segment, station: at.station };
          this.lastObserved = null;
          resolve();
        };
        gateSignal?.addEventListener("abort", onAbort, { once: true });
        this.parkedGate = { at: { segment: at.segment, station: at.station }, release };
        this.notifyStepDone();
      });
    };

    try {
      const result = await runChapterExecution({
        game: this.game,
        execute: this.execute,
        plan,
        progress,
        signal,
        env: this.env,
        progressPath: this.progressPath,
        ...(this.runtime === undefined ? {} : { runtime: this.runtime }),
        ...(this.assembly === undefined ? {} : { assembly: this.assembly }),
        ...(this.from === undefined ? {} : { from: this.from }),
        beforeStation,
        onEvent: (event) => {
          this.observeEvent(event);
        },
        now: this.now,
        ...(this.warn === undefined ? {} : { warn: this.warn }),
      });
      this.latestProgress = result.progress;
      this.seedDoneKeys(result.progress);
      this.finalizeResult(plan, result);
    } catch (error) {
      if (!this.stopping) {
        this.terminal = this.failValue(describeError(error));
      }
    } finally {
      this.parkedGate = null;
      this.notifyStepDone();
    }
  }

  private finalizeResult(plan: ChapterPlan, result: ChapterRunResult): void {
    const metrics = metricsOfProgress(result.progress, plan);
    if (result.status === "done") {
      const observed = this.lastObserved;
      if (observed !== null) {
        const info = stationDescriptor(
          plan,
          observed.segment,
          observed.station,
          observed.do,
          observed.to,
        );
        const statusLabel = STATUS_LABELS[observed.status] ?? observed.status;
        this.terminal = {
          state: "done",
          summary: `${info.prefix}：${statusLabel}（第 ${plan.chapter} 章已完成）`,
          chapter: plan.chapter,
          segment: observed.segment,
          station: observed.station,
          status: observed.status,
          note: result.detail,
          ...(info.do === undefined ? {} : { do: info.do }),
          ...(info.to === undefined ? {} : { to: info.to }),
          stations_done: metrics.stationsDone,
          stations_total: metrics.stationsTotal,
        };
        return;
      }
      this.terminal = {
        state: "done",
        summary: `第 ${plan.chapter} 章已完成（${metrics.stationsDone}/${metrics.stationsTotal} 站）`,
        chapter: plan.chapter,
        segment: Math.max(0, plan.segments.length - 1),
        station: null,
        status: "done",
        note: result.detail,
        stations_done: metrics.stationsDone,
        stations_total: metrics.stationsTotal,
      };
      return;
    }

    if (result.status === "blocked") {
      const segment = result.blocked?.segment ?? this.lastObserved?.segment ?? null;
      const station = result.blocked?.station ?? this.lastObserved?.station ?? null;
      const reason = result.blocked?.reason ?? result.detail;
      if (segment !== null && station !== null) {
        const info = stationDescriptor(
          plan,
          segment,
          station,
          this.lastObserved?.do,
          this.lastObserved?.to,
        );
        this.terminal = {
          state: "blocked",
          summary: `${info.prefix}：阻塞（${reason}）`,
          chapter: plan.chapter,
          segment,
          station,
          status: "blocked",
          note: result.detail,
          reason,
          ...(info.do === undefined ? {} : { do: info.do }),
          ...(info.to === undefined ? {} : { to: info.to }),
          stations_done: metrics.stationsDone,
          stations_total: metrics.stationsTotal,
        };
        return;
      }
      this.terminal = {
        state: "blocked",
        summary: `第 ${plan.chapter} 章：阻塞（${reason}）`,
        chapter: plan.chapter,
        segment,
        station,
        status: "blocked",
        note: result.detail,
        reason,
        stations_done: metrics.stationsDone,
        stations_total: metrics.stationsTotal,
      };
      return;
    }

    // `aborted`: expected when `stop()` tore down a paused session; unexpected otherwise.
    if (!this.stopping) {
      this.terminal = this.failValue(result.detail);
    }
  }

  private currentStepResult(): ToolsCallResult {
    if (this.terminal !== null) return stepResult(this.terminal);
    const plan = this.plan;
    const observed = this.lastObserved;
    const segment = observed?.segment ?? this.currentAt?.segment ?? null;
    const station = observed?.station ?? this.currentAt?.station ?? null;
    const status = observed?.status ?? "done";
    const note = observed?.note ?? "";
    const statusLabel = STATUS_LABELS[status] ?? status;
    const stationsTotal = planStationTotal(plan);
    const stationsDone = this.doneKeys.size;

    if (segment !== null && station !== null) {
      const info = stationDescriptor(plan, segment, station, observed?.do, observed?.to);
      return stepResult({
        state: "running",
        summary: `${info.prefix}：${statusLabel}`,
        chapter: plan?.chapter ?? null,
        segment,
        station,
        status,
        note,
        ...(info.do === undefined ? {} : { do: info.do }),
        ...(info.to === undefined ? {} : { to: info.to }),
        stations_done: stationsDone,
        stations_total: stationsTotal,
      });
    }

    return stepResult({
      state: "running",
      summary: plan === null ? "章执行进行中" : `第 ${plan.chapter} 章执行进行中`,
      chapter: plan?.chapter ?? null,
      segment,
      station,
      status,
      note,
      stations_done: stationsDone,
      stations_total: stationsTotal,
    });
  }

  private failValue(reason: string): ChapterStepValue {
    return {
      state: "failed",
      summary: `章执行出错：${reason}`,
      chapter: this.plan?.chapter ?? null,
      segment: this.currentAt?.segment ?? null,
      station: this.currentAt?.station ?? null,
      status: "failed",
      note: reason,
      reason,
    };
  }
}
