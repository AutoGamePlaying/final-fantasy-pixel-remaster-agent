/**
 * The planning half of the dsh plugin (M8): it turns the planner's offline loaders into the four
 * model-facing tools and keeps the one durable handoff state. The model reads a chapter's fact
 * sheet and guide cache, writes one ChapterPlan, and submits it; `runner/plan` validates the
 * shape first and `planner/gate` checks the references, reachability and story flags against
 * game data. A rejected plan is not saved. A passed plan is saved atomically; `execute=sim|live`
 * then becomes "等待执行" and task 70's background executor is the only thing that may start it,
 * through the `ChapterHandoff` seam at the bottom of this file. With `execute=none` no executor
 * starts: the plan stays saved and the next chapter can be planned offline.
 *
 * Offline progress comes from the runner's progress file and the pre-run's chapter end snapshots,
 * never from the game host (task 72).
 *
 * 11-11: the AI plans once and then leaves; execution never calls a model. The old step-by-step
 * game tools are not migrated (docs/migration-plan.md §5).
 */

import type { Agent } from "@deepseek-ai/dsh-agent";
import {
  flagKey,
  loadFlagGraph,
  loadGameData,
  type FlagState,
  type GameData,
} from "../../data/index.ts";
import {
  chapterByNumber,
  chapterFactsText,
  checkPlanAgainstData,
  currentChapter,
  DEFAULT_PREFLIGHT_TIMEOUT_MS,
  formatGateProblem,
  loadChapterFacts,
  loadGuide,
  type ChapterFacts,
  type GateProblem,
  type PreflightFactory,
  type PreflightResult,
} from "../../planner/index.ts";
import {
  ChapterPlanStore,
  chapterPlanPath,
  chapterProgressPath,
  isChapterPlan,
  readChapterPlan,
  readChapterProgress,
  validateChapterPlan,
  type ChapterPlan,
  type ChapterProgress,
} from "../../runner/index.ts";
import { describeError } from "../../shared/index.ts";
import { latestChapterEndNumber, loadPreflightStart } from "../preflight.ts";
import { chapterBusyText, ChapterGate, ownerOf, type ChapterOwner } from "./gate.ts";
import type { ExecuteMode } from "./config.ts";

const STORY_FLAG = "ScenarioFlag1";

/** The AI-facing name of each execution mode; the text always says which one is active. */
export function executeLabel(execute: ExecuteMode): string {
  if (execute === "none") return "execute=none，只保存不执行";
  if (execute === "sim") return "execute=sim，假游戏";
  return "execute=live，真机";
}

/** Task 70's seam: the only way a passed submission may start the background executor. */
export interface ChapterHandoff {
  /**
   * Start (or queue) the chapter run in the background. It must not call the model. The agent
   * is the session that submitted the plan, used only to disarm its goal round driver.
   */
  start(
    plan: ChapterPlan,
    options?: { readonly agent?: Agent; readonly signal?: AbortSignal },
  ): Promise<void>;
}

export interface PlanningServiceOptions {
  readonly game: string;
  readonly gate: ChapterGate;
  /** Task 72's switch; defaults to `none`, which never starts an executor. */
  readonly execute?: ExecuteMode;
  readonly env?: NodeJS.ProcessEnv;
  /** Test seam; production uses runner/plan's `chapter-plan-<game>.json`. */
  readonly planPath?: string;
  /** Test seam; production uses runner/plan's `chapter-progress-<game>.json`. */
  readonly progressPath?: string;
  readonly factsLimit?: number;
  readonly guideLimit?: number;
  /** Task 70's background executor; without it a passed plan stays "等待执行". */
  readonly handoff?: ChapterHandoff;
  /**
   * Fake-game pre-run assembled by host: chapter 1 starts from the new-game file, later
   * chapters from the previous chapter's saved end state. Without it a submission is refused,
   * never silently saved after only the static gate.
   */
  readonly preflight?: PreflightFactory;
  /** Wall-clock cap for the whole pre-run; defaults to `DEFAULT_PREFLIGHT_TIMEOUT_MS`. */
  readonly preflightTimeoutMs?: number;
  /** Warnings that must not end a turn, for example a corrupt progress file at pre-step. */
  readonly warn?: (message: string) => void;
}

export interface SubmitOutcome {
  readonly text: string;
  readonly accepted: boolean;
  readonly problems?: readonly string[];
}

/**
 * The chapter's approximate starting flags. The fact sheet's story window starts at the first
 * flag written in this chapter, so every earlier ScenarioFlag1 is taken as set. This is exact for
 * a linear fresh-game run and deliberately conservative for a branch whose value was not 1; the
 * gate defaults every missing flag to 0 and reports what it cannot confirm. A real flag snapshot
 * can replace this when the runner persists one.
 */
export function chapterStartFlags(facts: ChapterFacts): Readonly<FlagState> {
  if (facts.flagRange === null) return {};
  const flags: Record<string, number> = {};
  for (let index = 1; index < facts.flagRange.start; index += 1) {
    flags[flagKey(STORY_FLAG, index)] = 1;
  }
  return flags;
}

function errorText(error: unknown): string {
  return error instanceof Error ? error.message || error.name : String(error);
}

function problemLines(problems: readonly GateProblem[]): string {
  return problems.map((problem) => `- ${formatGateProblem(problem)}`).join("\n");
}

function warningSection(lines: readonly string[]): string {
  if (lines.length === 0) return "";
  return `\n提醒（不影响提交）：\n${lines.map((line) => `- ${line}`).join("\n")}`;
}

function truncate(text: string, limit: number): string {
  const characters = Array.from(text);
  if (characters.length <= limit) return text;
  const suffix = "\n…(太长，后面省略)";
  const tail = Array.from(suffix);
  if (limit <= tail.length) return tail.slice(0, limit).join("");
  return characters.slice(0, limit - tail.length).join("") + suffix;
}

interface StationCounts {
  readonly total: number;
  readonly done: number;
  readonly skipped: number;
  readonly failed: number;
  readonly current: number | null;
}

function stationCounts(progress: ChapterProgress): StationCounts {
  let total = 0;
  let done = 0;
  let skipped = 0;
  let failed = 0;
  let current: number | null = null;
  for (const segment of progress.segments) {
    for (const station of segment.stations) {
      total += 1;
      if (station.status === "done") done += 1;
      else if (station.status === "skipped") skipped += 1;
      else if (station.status === "failed") failed += 1;
      else if (station.status === "current") current = station.index;
    }
  }
  return { total, done, skipped, failed, current };
}

function planStationCount(plan: ChapterPlan): number {
  return plan.segments.reduce((sum, segment) => sum + segment.stations.length, 0);
}

function doneLine(progress: ChapterProgress): string {
  const counts = stationCounts(progress);
  const skipped = counts.skipped === 0 ? "" : `，跳过 ${counts.skipped} 站`;
  return `${counts.done}/${counts.total} 站完成${skipped}`;
}

function statusText(
  plan: ChapterPlan | null,
  progress: ChapterProgress | null,
  planProblem: string | null,
  progressProblem: string | null,
  execute: ExecuteMode,
): string {
  const problems = [
    ...(planProblem === null ? [] : [`读章计划失败：${planProblem}`]),
    ...(progressProblem === null ? [] : [`读章进度失败：${progressProblem}`]),
  ];
  const suffix = problems.length === 0 ? "" : `\n${problems.join("\n")}`;
  const mode = executeLabel(execute);
  if (progress !== null) {
    const counts = stationCounts(progress);
    const chapter = progress.chapter;
    if (progress.status === "running") {
      const totalSegments =
        plan !== null && plan.chapter === chapter ? plan.segments.length : progress.segments.length;
      const ongoing = counts.current === null ? "" : `，正在第 ${counts.current + 1} 站`;
      return (
        `第 ${chapter} 章：执行中（${mode}）。第 ${progress.segment + 1}/${totalSegments} 段，` +
        `${doneLine(progress)}${ongoing}。${suffix}`
      );
    }
    if (progress.status === "blocked") {
      const reason =
        progress.blockedText ?? progress.previousException?.detail ?? "执行器停下来等修复";
      return `第 ${chapter} 章：阻塞（${mode}）。${reason}（${doneLine(progress)}）。${suffix}`;
    }
    if (progress.status === "done") {
      return `第 ${chapter} 章：完成（${mode}）。${doneLine(progress)}。${suffix}`;
    }
    if (progress.status === "aborted") {
      const reason = progress.blockedText ?? "执行被主动中止";
      return `第 ${chapter} 章：已中止（${mode}）。${reason}（${doneLine(progress)}）。${suffix}`;
    }
    const reason = progress.blockedText ?? progress.previousException?.detail ?? "执行器异常停止";
    return `第 ${chapter} 章：异常停止（${mode}）。${reason}（${doneLine(progress)}）。${suffix}`;
  }
  if (plan !== null) {
    if (execute === "none") {
      return (
        `第 ${plan.chapter} 章：计划已通过，未执行（execute=none）。计划已保存（` +
        `${plan.segments.length} 段、${planStationCount(plan)} 站）；没有执行器会接手，` +
        `可以继续规划下一章。${suffix}`
      );
    }
    return (
      `第 ${plan.chapter} 章：等待执行（${mode}）。计划已提交（${plan.segments.length} 段、` +
      `${planStationCount(plan)} 站），执行器还没开始；这期间不要改计划。${suffix}`
    );
  }
  return `还没有提交任何章计划。先用 read_chapter_facts 取当前章的事实单。${suffix}`;
}

/**
 * The chapter to plan now from offline facts only. A finished progress record or a saved end
 * snapshot both mean that chapter is behind us, so the next one starts after whichever is
 * further along. `null` means chapter 23 is done or the recorded number is outside the table.
 */
export function nextChapterNumber(
  progress: ChapterProgress | null,
  endChapter: number | null,
): number | null {
  const fromProgress = currentChapter(progress)?.chapter ?? null;
  const fromSnapshot = endChapter === null ? null : endChapter + 1;
  const next = Math.max(fromProgress ?? 0, fromSnapshot ?? 0);
  return chapterByNumber(next)?.chapter ?? null;
}

export class PlanningService {
  readonly game: string;
  readonly execute: ExecuteMode;
  private readonly gate: ChapterGate;
  private readonly env: NodeJS.ProcessEnv;
  private readonly planPath: string;
  private readonly progressPath: string;
  private readonly factsLimit: number;
  private readonly guideLimit: number;
  private readonly handoff: ChapterHandoff | undefined;
  private readonly preflight: PreflightFactory | undefined;
  private readonly preflightTimeoutMs: number;
  private readonly warn: ((message: string) => void) | undefined;

  constructor(options: PlanningServiceOptions) {
    const env = options.env ?? process.env;
    this.game = options.game;
    this.execute = options.execute ?? "none";
    this.gate = options.gate;
    this.env = env;
    this.planPath = options.planPath ?? chapterPlanPath(options.game, env);
    this.progressPath = options.progressPath ?? chapterProgressPath(options.game, env);
    this.factsLimit = options.factsLimit ?? 32_000;
    this.guideLimit = options.guideLimit ?? 20_000;
    this.handoff = options.handoff;
    this.preflight = options.preflight;
    this.preflightTimeoutMs = options.preflightTimeoutMs ?? DEFAULT_PREFLIGHT_TIMEOUT_MS;
    this.warn = options.warn;
  }

  owner(): ChapterOwner | null {
    return this.gate.current();
  }

  /**
   * The chapter to plan now, or null after chapter 23 is done. Both the progress file and the
   * pre-run's end snapshots are local files, so this works with no game host connected.
   */
  async currentChapterNumber(signal?: AbortSignal): Promise<number | null> {
    const [progress, endChapter] = await Promise.all([
      readChapterProgress(this.game, this.progressPath, signal),
      latestChapterEndNumber(this.game, this.env, signal),
    ]);
    return nextChapterNumber(progress, endChapter);
  }

  /** `read_chapter_facts`: the current chapter's sheet, or a requested one. */
  async facts(chapter: number | undefined, signal?: AbortSignal): Promise<string> {
    const target = chapter ?? (await this.currentChapterNumber(signal));
    if (target === null) return "第 23 章已经完成，没有下一章可规划。";
    const facts = await loadChapterFacts({
      game: this.game,
      chapter: target,
      env: this.env,
      signal,
    });
    return chapterFactsText(facts, this.factsLimit);
  }

  /** `read_guide`: one section of the cached walkthrough, by zero-based index or title. */
  async guide(section: string | number, signal?: AbortSignal): Promise<string> {
    const loaded = await loadGuide(this.game, { env: this.env, signal });
    const guide = loaded.guide;
    if (guide === null) return loaded.message;
    if (typeof section === "number") {
      if (!Number.isInteger(section) || section < 0 || section >= guide.walkthrough.length) {
        return (
          `攻略里没有第 ${String(section)} 节；缓存里共 ${guide.walkthrough.length} 节，` +
          "序章是 0，正文从 1 开始。"
        );
      }
      const entry = guide.walkthrough[section];
      if (entry === undefined) return `攻略里没有第 ${section} 节。`;
      return truncate(`【${entry.title}】\n${entry.text}`, this.guideLimit);
    }
    const wanted = section.trim();
    if (wanted === "") return "read_guide 要写小节标题或它在攻略里的节号（序章是 0）。";
    const exact = guide.walkthrough.find(
      (entry) => entry.title.toLowerCase() === wanted.toLowerCase(),
    );
    const entry = exact ?? guide.sectionsFor(wanted)[0];
    if (entry === undefined) {
      return `攻略缓存里没有「${wanted}」这一节；先用 read_chapter_facts 看本章的节名。`;
    }
    return truncate(`【${entry.title}】\n${entry.text}`, this.guideLimit);
  }

  /** `submit_chapter_plan`: structural check, data gate, fake-game pre-run, save, handoff. */
  async submit(value: unknown, signal?: AbortSignal, agent?: Agent): Promise<SubmitOutcome> {
    const owner = this.gate.current();
    if (owner !== null) return { text: chapterBusyText(owner), accepted: false };

    const validation = validateChapterPlan(value);
    if (!validation.ok) {
      const problems = validation.problems.map((problem) => `- ${problem}`).join("\n");
      return {
        text: `章计划没有通过结构校验，请改好再交：\n${problems}`,
        accepted: false,
        problems: validation.problems,
      };
    }
    if (!isChapterPlan(value)) {
      return { text: "章计划没有通过结构校验，请改好再交。", accepted: false };
    }
    const plan = value;

    let data: GameData;
    let facts: ChapterFacts;
    let graph: Awaited<ReturnType<typeof loadFlagGraph>>;
    try {
      [data, facts, graph] = await Promise.all([
        loadGameData(this.game, { env: this.env, signal }),
        loadChapterFacts({
          game: this.game,
          chapter: plan.chapter,
          env: this.env,
          signal,
        }),
        loadFlagGraph(this.game, this.env),
      ]);
    } catch (error) {
      return {
        text: `取游戏数据做关口失败，计划没有保存：${errorText(error)}`,
        accepted: false,
      };
    }
    signal?.throwIfAborted();

    const result = checkPlanAgainstData(plan, data, {
      flagGraph: graph,
      initialFlags: chapterStartFlags(facts),
    });
    const blocking = result.problems.filter((problem) => problem.severity === "退回");
    const staticWarnings = result.problems
      .filter((problem) => problem.severity === "警告")
      .map(formatGateProblem);
    if (!result.ok) {
      return {
        text:
          `章计划被退回，按下面的问题改好再交：\n${problemLines(blocking)}` +
          warningSection(staticWarnings),
        accepted: false,
        problems: blocking.map((problem) => formatGateProblem(problem)),
      };
    }

    const factory = this.preflight;
    if (factory === undefined) {
      return {
        text: "没有配置假游戏预跑，计划没有保存。",
        accepted: false,
      };
    }
    let preflight: PreflightResult;
    try {
      const start = await loadPreflightStart({
        game: this.game,
        chapter: plan.chapter,
        data,
        env: this.env,
        ...(signal === undefined ? {} : { signal }),
      });
      preflight = await factory({ data, graph }).run(
        { plan, start, timeoutMs: this.preflightTimeoutMs },
        signal,
      );
    } catch (error) {
      signal?.throwIfAborted();
      return {
        text: `章计划没有通过假游戏预跑，计划没有保存：${errorText(error)}`,
        accepted: false,
      };
    }
    const warningText = warningSection([...staticWarnings, ...preflight.warnings]);
    if (!preflight.ok) {
      const lines = preflight.problems.map((problem) => `- ${problem}`).join("\n");
      return {
        text: `章计划被退回：假游戏预跑没通过，按下面的问题改好再交：\n${lines}` + warningText,
        accepted: false,
        problems: [...preflight.problems],
      };
    }

    try {
      const store = await ChapterPlanStore.load(this.game, this.planPath, signal);
      await store.save(plan, signal);
    } catch (error) {
      return {
        text: `章计划通过了检查，但保存失败：${errorText(error)}`,
        accepted: false,
      };
    }
    if (this.execute === "none") {
      this.gate.clear();
      return {
        text:
          `第 ${plan.chapter} 章计划已通过并保存：未执行（${executeLabel(this.execute)}）。` +
          "没有执行器会接手；可以接着读下一章的事实单，继续规划。" +
          warningText,
        accepted: true,
      };
    }
    this.gate.submitted(plan);

    let handoffNote = "";
    if (this.handoff !== undefined) {
      try {
        // The run owns its own AbortSignal: this tool's signal is cancelled as soon as the
        // result returns, which would abort the background chapter immediately.
        await this.handoff.start(plan, {
          ...(agent === undefined ? {} : { agent }),
          ...(signal === undefined ? {} : { signal }),
        });
      } catch (error) {
        handoffNote = `\n计划已经保存，但启动执行器失败：${errorText(error)}；章状态保持等待执行。`;
      }
    }
    return {
      text:
        `已提交，执行器将接手第 ${plan.chapter} 章（${executeLabel(this.execute)}）。` +
        "这一轮到此结束，不要再调用任何工具；执行期间只有 chapter_status 可用。" +
        `${handoffNote}${warningText}`,
      accepted: true,
    };
  }

  /** `chapter_status`: the Chinese phase summary, and the refresh point for the guard. */
  async status(signal?: AbortSignal): Promise<string> {
    let plan: ChapterPlan | null = null;
    let progress: ChapterProgress | null = null;
    let planProblem: string | null = null;
    let progressProblem: string | null = null;
    try {
      plan = await readChapterPlan(this.game, this.planPath, signal);
    } catch (error) {
      planProblem = errorText(error);
    }
    try {
      progress = await readChapterProgress(this.game, this.progressPath, signal);
    } catch (error) {
      progressProblem = errorText(error);
    }
    if (planProblem === null && progressProblem === null) this.adopt(plan, progress);
    return statusText(plan, progress, planProblem, progressProblem, this.execute);
  }

  /**
   * Adopt the durable owner, except that `execute=none` has no executor to wait for: a saved
   * plan alone must not keep the model out of the next chapter. A real running/blocked progress
   * record still owns its chapter.
   */
  private adopt(plan: ChapterPlan | null, progress: ChapterProgress | null): void {
    const owner = ownerOf(plan, progress);
    if (this.execute === "none" && owner?.phase === "waiting") {
      this.gate.clear();
      return;
    }
    this.gate.adopt(plan, progress);
  }

  /**
   * Adopt the durable owner at the first step of a turn. A corrupt file is logged instead of
   * ending the turn: the previous in-memory owner stays, which is the safe direction (the model
   * is kept out rather than accidentally let in).
   */
  async refreshOwner(signal?: AbortSignal): Promise<void> {
    try {
      const [plan, progress] = await Promise.all([
        readChapterPlan(this.game, this.planPath, signal),
        readChapterProgress(this.game, this.progressPath, signal),
      ]);
      this.adopt(plan, progress);
    } catch (error) {
      signal?.throwIfAborted();
      this.warn?.(`读章状态失败，沿用上一轮的所有权：${describeError(error)}`);
    }
  }
}
