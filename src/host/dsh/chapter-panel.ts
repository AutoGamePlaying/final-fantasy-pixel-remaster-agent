/**
 * The chapter sidebar's host half (task 73 / docs/migration-plan.md §3). It combines the saved
 * plan, durable progress, the process-wide chapter runner and the structured run log into one
 * browser-ready view. Missing or damaged files become warnings; only an aborted request rejects.
 * The exact Fetch routes run behind dsh-client-connection's authenticated owner-peer boundary.
 */

import type { Context } from "@deepseek-ai/cordis";
import type { ConnectionFetchRoute } from "@deepseek-ai/dsh-client-connection";
import {
  buildChapterRunReport,
  chapterPlanPath,
  chapterProgressPath,
  ChapterPlanStore,
  compareProgressToPlan,
  formatChapterRunReport,
  readChapterProgress,
  readRunEvents,
  runFile,
  type ChapterPlan,
  type ChapterProgress,
  type ChapterRunReport,
  type ChapterStationStatus,
  type PlanStationAction,
  type StationTarget,
} from "../../runner/index.ts";
import { byKey, describeError, isRecord } from "../../shared/index.ts";
import {
  chapterRunnerFor,
  type ChapterRunner,
  type ChapterResumeResult,
} from "./chapter-runner.ts";
import type { Config, ExecuteMode } from "./config.ts";
import type { ChapterOwner } from "./gate.ts";
import { executeLabel } from "./planning.ts";

export const CHAPTER_ROUTE = "/api/ffpr/chapter";
export const CHAPTER_RESUME_ROUTE = "/api/ffpr/chapter/resume";
export const CHAPTER_ABANDON_ROUTE = "/api/ffpr/chapter/abandon";

const ACTION_LABELS: Readonly<Record<PlanStationAction, string>> = {
  story: "剧情",
  open: "开宝箱",
  move: "移动",
  grind: "刷怪",
  heal: "回复",
  save: "存档",
  talk: "对话",
  buy: "买东西",
  choose: "选项",
  boss: "首领",
};

const STATION_LABELS: Readonly<Record<ChapterStationStatus, string>> = {
  pending: "待做",
  current: "进行中",
  done: "完成",
  failed: "失败",
  skipped: "跳过",
};

export interface ChapterStationView {
  readonly number: number;
  readonly action: string;
  readonly target: string;
  readonly why: string;
  readonly status: ChapterStationStatus;
  readonly statusText: string;
  readonly note: string;
  readonly evidence: readonly string[];
}

export interface ChapterSegmentView {
  readonly number: number;
  readonly section: string;
  readonly goal: string;
  readonly statusText: string;
  readonly current: boolean;
  readonly stations: readonly ChapterStationView[];
}

export interface ChapterView {
  readonly heading: string;
  readonly goalText: string;
  readonly statusText: string;
  readonly timeText: string;
  readonly segments: readonly ChapterSegmentView[];
}

export interface ChapterActionsView {
  readonly resumeLabel: "接着跑";
  readonly abandonLabel: "交回 AI 重新规划";
  readonly resumeConfirm: string;
  readonly abandonConfirm: string;
}

export interface ChapterRunSummaryView {
  readonly heading: "最近运行日志";
  readonly lines: readonly string[];
}

export interface ChapterPanelView {
  readonly title: "章计划";
  readonly game: string;
  readonly execute: ExecuteMode;
  readonly executeText: string;
  readonly owner: ChapterOwner | null;
  readonly statusText: string;
  readonly message: string | null;
  readonly chapter: ChapterView | null;
  readonly blockedReason: string | null;
  readonly actions: ChapterActionsView | null;
  readonly recentRun: ChapterRunSummaryView | null;
  readonly warnings: readonly string[];
}

export interface ChapterPanelOptions {
  readonly execute: ExecuteMode;
  readonly env?: NodeJS.ProcessEnv;
  readonly planPath?: string;
  readonly progressPath?: string;
  readonly logPath?: string;
  readonly runner?: ChapterRunner;
}

interface PanelData {
  readonly plan: ChapterPlan | null;
  readonly progress: ChapterProgress | null;
  readonly usableProgress: ChapterProgress | null;
  readonly owner: ChapterOwner | null;
  readonly report: ChapterRunReport | null;
  readonly warnings: readonly string[];
}

function namedTarget(target: StationTarget, fallback: string): string {
  return target.name === undefined || target.name.trim() === ""
    ? fallback
    : `${target.name}（${fallback}）`;
}

function targetText(target: StationTarget): string {
  switch (target.kind) {
    case "map":
      return namedTarget(target, `地图 ${target.mapId}`);
    case "event":
      return namedTarget(target, `事件 ${target.mapId}:${target.file}#${target.entityId}`);
    case "npc":
      return namedTarget(target, `NPC ${target.mapId}:${target.file}#${target.entityId}`);
    case "chest":
      return namedTarget(target, `宝箱 ${target.mapId}:${target.flagId}`);
    case "hiddenItem":
      return namedTarget(
        target,
        `隐藏道具 ${target.mapId}:${target.flagId ?? target.cell?.join(",") ?? "未知位置"}`,
      );
    case "shop":
      return namedTarget(target, `商店 ${target.shopId}`);
    case "boss":
      return namedTarget(target, `首领 ${target.groupId}`);
    case "exit":
      return namedTarget(target, `出口 ${target.mapId}:${target.cell.join(",")}`);
    case "savePoint":
      return namedTarget(target, `存档点 ${target.mapId}:${target.cell.join(",")}`);
    case "restorePoint":
      return namedTarget(target, `回复点 ${target.mapId}:${target.cell.join(",")}`);
  }
}

function progressStatusText(progress: ChapterProgress): string {
  if (progress.status === "running") return "执行中";
  if (progress.status === "done") return "完成";
  if (progress.status === "blocked") return "阻塞，等待修复";
  if (progress.status === "aborted") return "已中止";
  return "异常停止";
}

function panelStatus(
  plan: ChapterPlan | null,
  progress: ChapterProgress | null,
  owner: ChapterOwner | null,
): string {
  if (owner?.phase === "waiting") return "等待执行";
  if (owner?.phase === "running") return "执行中";
  if (owner?.phase === "blocked") return "阻塞，等待修复";
  if (progress !== null) return progressStatusText(progress);
  return plan === null ? "还没有章计划" : "计划已保存，尚未执行";
}

function blockedReason(
  progress: ChapterProgress | null,
  owner: ChapterOwner | null,
): string | null {
  if (progress?.status === "blocked") {
    return progress.blockedText ?? progress.previousException?.detail ?? "执行器停下来等修复";
  }
  if (owner?.phase === "blocked") return "执行器停下来等修复";
  return null;
}

function actionViews(chapter: number): ChapterActionsView {
  return {
    resumeLabel: "接着跑",
    abandonLabel: "交回 AI 重新规划",
    resumeConfirm: `确定从已保存的进度接着跑第 ${chapter} 章吗？`,
    abandonConfirm: `确定结束第 ${chapter} 章的自动执行，并交回 AI 重新规划吗？`,
  };
}

function segmentStatus(
  progress: ChapterProgress | null,
  segmentIndex: number,
  stations: readonly ChapterStationView[],
): string {
  if (stations.some((station) => station.status === "failed")) return "失败";
  if (stations.some((station) => station.status === "current")) return "进行中";
  if (
    stations.length > 0 &&
    stations.every((station) => station.status === "done" || station.status === "skipped")
  ) {
    return stations.some((station) => station.status === "skipped") ? "完成（有跳过）" : "完成";
  }
  if (progress?.status === "blocked" && progress.segment === segmentIndex) return "阻塞";
  if (progress !== null && segmentIndex < progress.segment) return "完成";
  return progress === null ? "未开始" : "待做";
}

function evidenceMap(report: ChapterRunReport | null): ReadonlyMap<string, readonly string[]> {
  const result = new Map<string, readonly string[]>();
  for (const segment of report?.segments ?? []) {
    for (const station of segment.stations) {
      result.set(`${station.segment}:${station.station}`, station.evidence);
    }
  }
  return result;
}

function chapterView(plan: ChapterPlan, data: PanelData): ChapterView {
  const progress = data.usableProgress;
  const evidence = evidenceMap(data.report);
  return {
    heading: `第 ${plan.chapter} 章`,
    goalText: `目标：${plan.goal}`,
    statusText: panelStatus(plan, progress, data.owner),
    timeText:
      progress === null ? "尚未开始" : `开始 ${progress.startedAt} · 更新 ${progress.updatedAt}`,
    segments: plan.segments.map((segment, segmentIndex) => {
      const oldSegment = progress?.segments[segmentIndex];
      const stations = segment.stations.map((station, stationIndex) => {
        const old = oldSegment?.stations[stationIndex];
        const status = old?.status ?? "pending";
        return {
          number: stationIndex + 1,
          action: ACTION_LABELS[station.do],
          target: targetText(station.target),
          why: station.why ?? "",
          status,
          statusText: STATION_LABELS[status],
          note: old?.note ?? "",
          evidence: evidence.get(`${segmentIndex}:${stationIndex}`) ?? [],
        };
      });
      return {
        number: segmentIndex + 1,
        section: segment.section,
        goal: segment.goal,
        statusText: segmentStatus(progress, segmentIndex, stations),
        current:
          (progress?.segment === segmentIndex &&
            (progress.status === "running" || progress.status === "blocked")) ||
          (data.owner?.chapter === plan.chapter &&
            data.owner.phase !== "waiting" &&
            progress === null &&
            segmentIndex === 0),
        stations,
      };
    }),
  };
}

async function readPanelData(
  game: string,
  options: ChapterPanelOptions,
  signal: AbortSignal,
): Promise<PanelData> {
  const env = options.env ?? process.env;
  const planPath = options.planPath ?? chapterPlanPath(game, env);
  const progressPath = options.progressPath ?? chapterProgressPath(game, env);
  const logPath = options.logPath ?? runFile(game, env);
  const warnings: string[] = [];
  let plan: ChapterPlan | null = null;
  let progress: ChapterProgress | null = null;
  try {
    const store = await ChapterPlanStore.load(game, planPath, signal);
    plan = store.current;
    warnings.push(...store.problems);
  } catch (error) {
    signal.throwIfAborted();
    warnings.push(`读章计划失败：${describeError(error)}`);
  }
  try {
    progress = await readChapterProgress(game, progressPath, signal);
  } catch (error) {
    signal.throwIfAborted();
    warnings.push(`读章进度失败：${describeError(error)}`);
  }
  const comparison =
    plan === null || progress === null ? null : compareProgressToPlan(progress, plan);
  if (comparison !== null && !comparison.ok) {
    warnings.push(`章进度不是当前计划的：${comparison.problems.join("；")}`);
  }
  const usableProgress = comparison?.ok === false ? null : progress;
  const owner = (options.runner ?? chapterRunnerFor(game))?.state() ?? null;
  let report: ChapterRunReport | null = null;
  try {
    const events = await readRunEvents(logPath);
    const chapter = plan?.chapter ?? progress?.chapter ?? null;
    const chapterEvents = events.filter((event) => chapter === null || event.chapter === chapter);
    const latest = chapterEvents[chapterEvents.length - 1];
    if (latest !== undefined) {
      report = buildChapterRunReport({
        game,
        run: latest.run,
        events: chapterEvents.filter((event) => event.run === latest.run),
        plan,
        progress: usableProgress,
        chapter,
        chapterEvents,
      });
      warnings.push(...report.warnings.map((warning) => `最近运行日志：${warning}`));
    }
  } catch (error) {
    signal.throwIfAborted();
    warnings.push(`读运行日志失败：${describeError(error)}`);
  }
  return { plan, progress: usableProgress, usableProgress, owner, report, warnings };
}

/** Read one game's complete sidebar view without turning local file failures into HTTP errors. */
export async function readChapterPanel(
  game: string,
  options: ChapterPanelOptions,
  signal: AbortSignal,
): Promise<ChapterPanelView> {
  const data = await readPanelData(game, options, signal);
  const reason = blockedReason(data.usableProgress, data.owner);
  const chapter = data.plan?.chapter ?? data.usableProgress?.chapter ?? 0;
  return {
    title: "章计划",
    game,
    execute: options.execute,
    executeText: executeLabel(options.execute),
    owner: data.owner,
    statusText: panelStatus(data.plan, data.usableProgress, data.owner),
    message: data.plan === null ? "还没有可显示的章计划" : null,
    chapter: data.plan === null ? null : chapterView(data.plan, data),
    blockedReason: reason,
    actions: reason === null ? null : actionViews(chapter),
    recentRun:
      data.report === null
        ? null
        : {
            heading: "最近运行日志",
            lines: formatChapterRunReport(data.report).split("\n").slice(0, 2),
          },
    warnings: data.warnings,
  };
}

function json(body: unknown): Response {
  return new Response(JSON.stringify(body), {
    status: 200,
    headers: { "Content-Type": "application/json; charset=utf-8", "Cache-Control": "no-store" },
  });
}

function requestedGame(request: Request, body?: unknown): string {
  const fromQuery = new URL(request.url).searchParams.get("game");
  if (fromQuery !== null && fromQuery.trim() !== "") return byKey(fromQuery).key;
  if (isRecord(body) && typeof body.game === "string" && body.game.trim() !== "") {
    return byKey(body.game).key;
  }
  return "ff5";
}

/** GET /api/ffpr/chapter?game=ffN, authenticated by the shared dsh browser cookie. */
export function chapterRoute(options: ChapterPanelOptions): ConnectionFetchRoute {
  return {
    path: CHAPTER_ROUTE,
    methods: ["GET"],
    requestBody: "buffered",
    fetch: async (request) => {
      const at = new Date().toISOString();
      try {
        const game = requestedGame(request);
        return json({ ok: true, at, view: await readChapterPanel(game, options, request.signal) });
      } catch (error) {
        request.signal.throwIfAborted();
        return json({ ok: false, at, error: `读章面板失败：${describeError(error)}` });
      }
    },
  };
}

export interface ChapterActionRouteOptions {
  readonly runnerFor?: (game: string) => ChapterRunner | undefined;
}

async function chapterAction(
  request: Request,
  action: "resume" | "abandon",
  options: ChapterActionRouteOptions,
): Promise<Response> {
  const at = new Date().toISOString();
  let body: unknown;
  try {
    body = await request.json();
  } catch (error) {
    request.signal.throwIfAborted();
    return json({ ok: false, at, error: `请求体不是 JSON：${describeError(error)}` });
  }
  try {
    const game = requestedGame(request, body);
    const runner = (options.runnerFor ?? chapterRunnerFor)(game);
    if (runner === undefined) {
      return json({ ok: false, at, error: `${game.toUpperCase()} 没有已加载的章执行器` });
    }
    const result: ChapterResumeResult | string =
      action === "resume"
        ? await runner.resume(request.signal)
        : await runner.abandon(request.signal);
    return json({
      ok: true,
      at,
      action,
      game,
      text: typeof result === "string" ? result : result.text,
    });
  } catch (error) {
    request.signal.throwIfAborted();
    const label = action === "resume" ? "续跑" : "放弃";
    return json({ ok: false, at, error: `章${label}失败：${describeError(error)}` });
  }
}

export function chapterResumeRoute(options: ChapterActionRouteOptions = {}): ConnectionFetchRoute {
  return {
    path: CHAPTER_RESUME_ROUTE,
    methods: ["POST"],
    requestBody: "buffered",
    fetch: async (request) => await chapterAction(request, "resume", options),
  };
}

export function chapterAbandonRoute(options: ChapterActionRouteOptions = {}): ConnectionFetchRoute {
  return {
    path: CHAPTER_ABANDON_ROUTE,
    methods: ["POST"],
    requestBody: "buffered",
    fetch: async (request) => await chapterAction(request, "abandon", options),
  };
}

/** Mount the three exact routes only when the deployment provides the web connection service. */
export function installChapterPanel(ctx: Context, config: Config): void {
  ctx.inject(["connection"], (connectionCtx) => {
    const panelOptions = { execute: config.execute };
    connectionCtx.effect(() => connectionCtx.connection.fetch.register(chapterRoute(panelOptions)));
    connectionCtx.effect(() => connectionCtx.connection.fetch.register(chapterResumeRoute()));
    connectionCtx.effect(() => connectionCtx.connection.fetch.register(chapterAbandonRoute()));
  });
}
