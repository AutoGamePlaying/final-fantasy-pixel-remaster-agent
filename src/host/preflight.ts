/**
 * Fake-game pre-run implementation for the submit gate (task 67, docs/migration-plan.md §2
 * principle 3 and §6 M7). `planner/gate` owns the contract; this host module composes the
 * executor with `io/sim`, builds the same report the command line prints, verifies the ending
 * event's flags with the executor's own `verifyChapterGoal`, and saves the passed chapter's end
 * state for the next chapter's pre-run.
 *
 * The snapshot is written when the pre-run passes, not only when an executor runs the chapter.
 * That is deliberate: `execute=none` still has to support planning chapters 1, 2 and 3 in a row,
 * so each accepted plan leaves the next chapter a start state. `execute=sim` overwrites the same
 * file with its own end state after the background run finishes.
 *
 * The pre-run never calls a model. Its progress lives in a temporary directory and its structured
 * log goes to `run/preflight-<game>.jsonl`, keeping fake-game events out of real-run reports,
 * resume and the sidebar. Only the end-state snapshot shares `<deps>/run/` with real runs.
 * The start state is explicit: chapter 1 loads the new-game file, later chapters must have the
 * previous chapter's snapshot. A missing snapshot is a Chinese failure, never a fresh game.
 */

import { randomUUID } from "node:crypto";
import type { Dirent } from "node:fs";
import { mkdir, mkdtemp, readdir, readFile, rename, rm, unlink, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import {
  npcDoorOpenersForMap,
  type FlagGraph,
  type GameData,
  type NpcDoorOpener,
} from "../data/index.ts";
import {
  GameState,
  loadStartState,
  type GameRepository,
  type GameStateInit,
} from "../io/sim/index.ts";
import {
  DEFAULT_PREFLIGHT_TIMEOUT_MS,
  type ChapterPreflight,
  type PreflightGoalResult,
  type PreflightRequest,
  type PreflightResult,
  type PreflightStart,
  type PreflightStationResult,
} from "../planner/index.ts";
import {
  buildChapterRunReport,
  createRunnerContext,
  executeChapter,
  readRunEvents,
  RunLogger,
  verifyChapterGoal,
  type ChapterPlan,
  type ChapterRunReport,
  type ChapterRunResult,
  type StationTarget,
} from "../runner/index.ts";
import { describeError, isMissingFile, isRecord, runDir } from "../shared/index.ts";
import { openSimGame } from "./sim-io.ts";

/** Fake-game events stay separate from the real `run-<game>.jsonl` consumed by reports. */
export function preflightRunFile(game: string, env: NodeJS.ProcessEnv): string {
  return join(runDir(env), `preflight-${game}.jsonl`);
}

/** `<deps>/run/chapter-<n>-end-<game>.json`; one passed pre-run per chapter. */
export function chapterEndStatePath(
  game: string,
  chapter: number,
  env: NodeJS.ProcessEnv = process.env,
): string {
  if (!Number.isInteger(chapter) || chapter <= 0) {
    throw new Error(`章节终局状态要按正整数章号保存，收到 ${String(chapter)}`);
  }
  return join(runDir(env), `chapter-${chapter}-end-${game}.json`);
}

/**
 * The highest chapter that has a saved end state, or null before the first passed pre-run.
 * Offline planning uses it together with the progress file to decide the next chapter without
 * touching the game host. A missing `<deps>/run/` is normal and means "no snapshot".
 */
export async function latestChapterEndNumber(
  game: string,
  env: NodeJS.ProcessEnv = process.env,
  signal?: AbortSignal,
): Promise<number | null> {
  const directory = runDir(env);
  let entries: Dirent[];
  try {
    entries = await readdir(directory, {
      withFileTypes: true,
      ...(signal === undefined ? {} : { signal }),
    });
  } catch (error) {
    signal?.throwIfAborted();
    if (isMissingFile(error)) return null;
    throw new Error(`列不出章终局状态目录 ${directory}：${describeError(error)}`, { cause: error });
  }
  const prefix = "chapter-";
  const suffix = `-end-${game}.json`;
  let latest: number | null = null;
  for (const entry of entries) {
    if (!entry.isFile() || !entry.name.startsWith(prefix) || !entry.name.endsWith(suffix)) {
      continue;
    }
    const digits = entry.name.slice(prefix.length, -suffix.length);
    if (!/^\d+$/u.test(digits)) continue;
    const chapter = Number(digits);
    if (chapter > 0 && (latest === null || chapter > latest)) latest = chapter;
  }
  return latest;
}

export interface LoadPreflightStartOptions {
  readonly game: string;
  readonly chapter: number;
  readonly data: GameData;
  readonly env?: NodeJS.ProcessEnv;
  readonly signal?: AbortSignal;
}

/**
 * Chapter 1 starts from the new-game file the command line uses. Later chapters require the
 * previous chapter's saved end state; there is deliberately no fallback to a new game, because
 * that would pre-run chapter N against world flags it can never have.
 */
export async function loadPreflightStart(
  options: LoadPreflightStartOptions,
): Promise<PreflightStart> {
  if (!Number.isInteger(options.chapter) || options.chapter <= 0) {
    throw new Error(`预跑要按正整数章号取起始状态，收到 ${String(options.chapter)}`);
  }
  if (options.chapter === 1) {
    try {
      const state = await loadStartState(options.game, {
        data: options.data,
        ...(options.env === undefined ? {} : { env: options.env }),
        ...(options.signal === undefined ? {} : { signal: options.signal }),
      });
      return { kind: "new-game", label: "第 1 章新游戏状态", state };
    } catch (error) {
      options.signal?.throwIfAborted();
      throw new Error(`缺第 1 章的新游戏假游戏状态，无法预跑：${describeError(error)}`, {
        cause: error,
      });
    }
  }
  const previous = options.chapter - 1;
  const path = chapterEndStatePath(options.game, previous, options.env);
  let body: string;
  try {
    body = await readFile(path, {
      encoding: "utf8",
      ...(options.signal === undefined ? {} : { signal: options.signal }),
    });
  } catch (error) {
    options.signal?.throwIfAborted();
    if (isMissingFile(error)) {
      throw new Error(
        `缺上一章（第 ${previous} 章）的假游戏状态，无法预跑：${path} 不存在。` +
          `先让第 ${previous} 章的预跑通过。`,
        { cause: error },
      );
    }
    throw new Error(`读不了上一章的假游戏状态 ${path}：${describeError(error)}`, {
      cause: error,
    });
  }
  let parsed: unknown;
  try {
    parsed = JSON.parse(body) as unknown;
  } catch (error) {
    throw new Error(`读不懂上一章的假游戏状态 ${path} 的 JSON：${describeError(error)}`, {
      cause: error,
    });
  }
  const state = parseChapterEndState(parsed, options.game, previous, path);
  return {
    kind: "snapshot",
    label: `第 ${previous} 章预跑的终局状态`,
    state,
  };
}

interface ChapterEndStateFile {
  readonly version: 1;
  readonly game: string;
  readonly chapter: number;
  readonly savedAt: string;
  readonly state: GameStateInit;
}

function parseChapterEndState(
  value: unknown,
  game: string,
  chapter: number,
  path: string,
): GameState {
  if (!isRecord(value)) throw new Error(`上一章的假游戏状态 ${path} 不是 JSON 对象`);
  if (value.version !== 1) throw new Error(`上一章的假游戏状态 ${path} 的 version 不是 1`);
  if (value.game !== game) {
    throw new Error(`上一章的假游戏状态 ${path} 属于 ${String(value.game)}，不是 ${game}`);
  }
  if (value.chapter !== chapter) {
    throw new Error(`上一章的假游戏状态 ${path} 是第 ${String(value.chapter)} 章，不是 ${chapter}`);
  }
  const body = value.state;
  if (!isRecord(body)) throw new Error(`上一章的假游戏状态 ${path} 没有 state 对象`);
  if (!isRecord(body.position)) throw new Error(`上一章的假游戏状态 ${path} 没有 position`);
  for (const key of [
    "party",
    "items",
    "openedChests",
    "bestiary",
    "flags",
    "triggeredEvents",
    "variables",
    "unlockedJobs",
    "timers",
    "scriptOverrides",
    "debug",
  ]) {
    const entry = body[key];
    if (entry !== undefined && !Array.isArray(entry)) {
      throw new Error(`上一章的假游戏状态 ${path} 的 state.${key} 不是数组`);
    }
  }
  try {
    return new GameState(body as unknown as GameStateInit);
  } catch (error) {
    throw new Error(`上一章的假游戏状态 ${path} 用不了：${describeError(error)}`, {
      cause: error,
    });
  }
}

export interface SaveChapterEndStateOptions {
  readonly game: string;
  readonly chapter: number;
  readonly state: GameState;
  readonly env?: NodeJS.ProcessEnv;
  readonly signal?: AbortSignal;
  readonly now?: () => Date;
}

/** Save only what the next pre-run needs; dialog/save-slot UI state is not part of a start. */
export async function saveChapterEndState(options: SaveChapterEndStateOptions): Promise<string> {
  const path = chapterEndStatePath(options.game, options.chapter, options.env);
  const snapshot = options.state.snapshot();
  const file: ChapterEndStateFile = {
    version: 1,
    game: options.game,
    chapter: options.chapter,
    savedAt: (options.now ?? (() => new Date()))().toISOString(),
    state: {
      position: snapshot.position,
      scene: snapshot.scene,
      vehicle: snapshot.vehicle,
      party: snapshot.party,
      items: snapshot.items,
      money: snapshot.money,
      openedChests: snapshot.openedChests,
      bestiary: snapshot.bestiary,
      flags: snapshot.flags,
      triggeredEvents: snapshot.triggeredEvents,
      variables: snapshot.variables,
      unlockedJobs: snapshot.unlockedJobs,
      timers: snapshot.timers,
      scriptOverrides: snapshot.scriptOverrides,
      debug: snapshot.debug,
      clockMs: snapshot.clockMs,
    },
  };
  const temporary = `${path}.${process.pid}.${randomUUID()}.tmp`;
  try {
    await mkdir(dirname(path), { recursive: true });
    await writeFile(temporary, `${JSON.stringify(file, null, 2)}\n`, {
      encoding: "utf8",
      ...(options.signal === undefined ? {} : { signal: options.signal }),
    });
    await rename(temporary, path);
    return path;
  } catch (error) {
    try {
      await unlink(temporary);
    } catch {
      // The temporary file may not exist; the original error is the actionable one.
    }
    throw new Error(`写不了章节终局状态 ${path}：${describeError(error)}`, { cause: error });
  }
}

export interface SimChapterPreflightOptions {
  readonly game: string;
  readonly data: GameData;
  readonly graph: FlagGraph | null;
  readonly env?: NodeJS.ProcessEnv;
  readonly now?: () => Date;
}

function timeoutOf(request: PreflightRequest): number {
  const value = request.timeoutMs;
  if (value === undefined) return DEFAULT_PREFLIGHT_TIMEOUT_MS;
  if (!Number.isFinite(value) || value <= 0) {
    throw new Error(`预跑时间上限要是正数，收到 ${String(value)}`);
  }
  return Math.max(1, Math.trunc(value));
}

const WALK_BLOCK_REASON = /走不过去|到不了|找不到.*路|无路|blocked|unreachable/iu;
const YES_NO_MESSAGE_KEYS = ["MSG_SYSTEM_099", "MSG_SYSTEM_100"] as const;

function targetMapId(target: StationTarget | undefined): number | null {
  if (target === undefined) return null;
  return "mapId" in target ? target.mapId : null;
}

function closedNpcDoorChoiceText(opener: NpcDoorOpener, repository: GameRepository): string | null {
  if (opener.choiceIndex === null || opener.choiceCount !== 2) return null;
  const key = YES_NO_MESSAGE_KEYS[opener.choiceIndex];
  return key === undefined ? null : repository.messageText(key);
}

function formatNpcDoorHintGroup(
  mapId: number,
  group: readonly NpcDoorOpener[],
  repository: GameRepository,
): string {
  const first = group[0];
  if (first === undefined) return "";
  const doors = group
    .map((entry) => `(${entry.door.cell[0]},${entry.door.cell[1]})「${entry.door.name}」`)
    .join("、");
  const npcRef = JSON.stringify({
    kind: "npc",
    mapId,
    file: first.npc.file,
    entityId: first.npc.entityId,
  });
  const npcAt = `(${first.npc.cell[0]},${first.npc.cell[1]})`;
  const label = closedNpcDoorChoiceText(first, repository);
  const how =
    first.choiceIndex === null
      ? `对话即可打开（do: "talk"）`
      : `对话，选第 ${first.choiceIndex + 1} 项${label === null ? "" : `「${label}」`}（do: "choose", choose: ${first.choiceIndex}）才打开`;
  return (
    `地图 ${mapId} 仍有未打开的门 ${doors}：` +
    `需先加站与 NPC ${npcRef}「${first.npc.name}」${npcAt} ${how}（脚本 ${first.scriptName}）`
  );
}

/**
 * When a station stops on a walk-block and the map still has an active NPC-scripted door, attach
 * the door and its data-derived NPC opener so the planner sees how to open it instead of only
 * "走不过去" (task 108).
 */
function closedNpcDoorHint(
  data: GameData,
  state: GameState,
  repository: GameRepository,
  plan: ChapterPlan,
  station: PreflightStationResult,
): string {
  if (station.result !== "failed" && station.result !== "blocked") return "";
  if (station.reason === null || !WALK_BLOCK_REASON.test(station.reason)) return "";
  const planned = plan.segments[station.segment]?.stations[station.station];
  const mapIds = new Set<number>();
  const plannedMap = targetMapId(planned?.target);
  if (plannedMap !== null) mapIds.add(plannedMap);
  mapIds.add(state.snapshot().position.mapId);

  const hints: string[] = [];
  for (const mapId of mapIds) {
    const active = npcDoorOpenersForMap(data, mapId).filter(
      (opener) => state.entityState(mapId, opener.door.entityId)?.active !== false,
    );
    if (active.length === 0) continue;
    const grouped = new Map<string, NpcDoorOpener[]>();
    for (const opener of active) {
      const key = `${opener.npc.entityId}:${opener.scriptId}:${opener.choiceIndex ?? "null"}`;
      const list = grouped.get(key) ?? [];
      list.push(opener);
      grouped.set(key, list);
    }
    for (const group of grouped.values()) {
      const text = formatNpcDoorHintGroup(mapId, group, repository);
      if (text !== "") hints.push(text);
    }
  }
  return hints.length === 0 ? "" : `；${hints.join("；")}`;
}

function stationLine(station: PreflightStationResult, hint = ""): string {
  const where = `第 ${station.segment + 1} 段第 ${station.station + 1} 站`;
  const name = station.target ?? station.action ?? "未知目标";
  const action = station.action === null ? "" : `${station.action} `;
  const result =
    station.result === "failed"
      ? "失败"
      : station.result === "skipped"
        ? "被跳过"
        : station.result === "blocked"
          ? "停在需要人处理的场面"
          : station.result === "current"
            ? "没跑完"
            : station.result === "pending"
              ? "没开始"
              : "完成";
  const reason = station.reason ?? "（运行报告没有记录原因）";
  return `${where}（${action}${name}）：${result}，${reason}${hint}`;
}

function fallbackLine(fallback: ChapterRunReport["fallbacks"]["items"][number]): string {
  const station = fallback.station === null ? "" : `第 ${fallback.station + 1} 站`;
  const where = fallback.segment === null ? "章级" : `第 ${fallback.segment + 1} 段${station}`;
  return `${where}用了兜底「${fallback.kind}」：${fallback.reason}`;
}

function stationResults(report: ChapterRunReport): PreflightStationResult[] {
  return report.segments.flatMap((segment) =>
    segment.stations.map((station) => ({
      segment: station.segment,
      station: station.station,
      section: station.section,
      action: station.do,
      target: station.to,
      result: station.result,
      reason: station.reason,
      ms: station.ms,
    })),
  );
}

function timeoutResult(
  durationMs: number,
  timeoutMs: number,
  stations: readonly PreflightStationResult[],
  warnings: readonly string[],
): PreflightResult {
  return {
    ok: false,
    stations,
    goal: { status: "unavailable", detail: "预跑超时，没核对章目标" },
    problems: [`整章预跑超时（上限 ${Math.round(timeoutMs / 1_000)} 秒）。`],
    warnings,
    timeout: true,
    durationMs,
  };
}

function errorResult(
  error: unknown,
  durationMs: number,
  warnings: readonly string[],
): PreflightResult {
  return {
    ok: false,
    stations: [],
    goal: { status: "unavailable", detail: "预跑出错，没核对章目标" },
    problems: [`假游戏预跑出错：${describeError(error)}`],
    warnings,
    timeout: false,
    durationMs,
  };
}

/**
 * The concrete pre-run. It reads only its injected game data and graph; the start state and
 * environment stay explicit, so two games or two chapter snapshots cannot mix.
 */
export class SimChapterPreflight implements ChapterPreflight {
  private readonly game: string;
  private readonly data: GameData;
  private readonly graph: FlagGraph | null;
  private readonly env: NodeJS.ProcessEnv;
  private readonly now: () => Date;

  constructor(options: SimChapterPreflightOptions) {
    this.game = options.game;
    this.data = options.data;
    this.graph = options.graph;
    this.env = options.env ?? process.env;
    this.now = options.now ?? (() => new Date());
  }

  async run(request: PreflightRequest, signal?: AbortSignal): Promise<PreflightResult> {
    const startedMs = Date.now();
    const timeoutMs = timeoutOf(request);
    if (!(request.start.state instanceof GameState)) {
      throw new Error(`预跑起始状态不是假游戏状态：${request.start.label}`);
    }
    const state = request.start.state;
    const warnings: string[] = [];
    const clock = { timedOut: false };
    const directory = await mkdtemp(join(tmpdir(), "ffpr-preflight-"));
    const timerController = new AbortController();
    const timer = setTimeout(() => {
      clock.timedOut = true;
      timerController.abort(new Error(`整章预跑超过 ${timeoutMs} 毫秒`));
    }, timeoutMs);
    const runSignal =
      signal === undefined
        ? timerController.signal
        : AbortSignal.any([signal, timerController.signal]);
    try {
      const opened = await openSimGame({
        game: this.game,
        data: this.data,
        graph: this.graph,
        state,
        signal: runSignal,
        env: this.env,
      });
      const logger = new RunLogger({
        game: this.game,
        chapter: request.plan.chapter,
        file: preflightRunFile(this.game, this.env),
        warn: (message) => {
          warnings.push(message);
        },
      });
      // 12-13 (task 108): the fake game keeps full `this.data` so NPC-scripted doors are closed
      // dynamic solids, while preflight strips `npcDoorOpeners` from the runner's view so task
      // 107's runtime auto-opener does not silently hide a missing NPC talk/choose station.
      const preflightRunnerData: GameData = { ...this.data, npcDoorOpeners: [] };
      const context = createRunnerContext({
        io: opened.io,
        data: preflightRunnerData,
        log: logger,
        policy: {
          retries: request.plan.fallback.retries,
          skipOptional: request.plan.fallback.skipOptional,
          retryDelayMs: 500,
          healBelowPct: request.plan.fallback.healBelowPct,
        },
        chapter: request.plan.chapter,
        graph: this.graph,
      });
      let run: ChapterRunResult;
      try {
        run = await executeChapter(context, request.plan, null, {
          signal: runSignal,
          progressPath: join(directory, "chapter-progress.json"),
        });
      } finally {
        clearTimeout(timer);
      }
      await logger.flush();
      if (signal?.aborted === true) signal.throwIfAborted();
      const events = (await readRunEvents(logger.file)).filter((event) => event.run === logger.run);
      const report = buildChapterRunReport({
        game: this.game,
        run: logger.run,
        events,
        plan: request.plan,
        progress: run.progress,
      });
      const stations = stationResults(report);
      if (clock.timedOut) {
        return timeoutResult(Date.now() - startedMs, timeoutMs, stations, [
          ...new Set([...warnings, ...report.warnings]),
        ]);
      }
      let goal: PreflightGoalResult;
      try {
        const checked = await verifyChapterGoal(context, request.plan);
        goal = { status: checked.status, detail: checked.detail };
      } catch (error) {
        goal = {
          status: "unavailable",
          detail: `核对章目标失败：${describeError(error)}`,
        };
      }
      const problems: string[] = [];
      for (const station of stations) {
        if (
          station.result === "failed" ||
          station.result === "skipped" ||
          station.result === "blocked" ||
          station.result === "current"
        ) {
          const hint = closedNpcDoorHint(
            this.data,
            state,
            opened.repository,
            request.plan,
            station,
          );
          problems.push(stationLine(station, hint));
        }
      }
      for (const fallback of report.fallbacks.items) problems.push(fallbackLine(fallback));
      // A failed structured-log write must not hide a fallback the in-memory tracker saw.
      if (report.fallbacks.total === 0) {
        for (const line of run.progress.fallbacks) problems.push(`章级用了兜底：${line}`);
      }
      if (goal.status !== "met") {
        problems.push(`章目标没有核对通过（${goal.status}）：${goal.detail}`);
      }
      if (problems.length === 0 && run.status !== "done") {
        problems.push(`整章预跑没跑完（${run.status}）：${run.detail}`);
      }
      let ok = problems.length === 0 && run.status === "done" && goal.status === "met";
      if (ok) {
        try {
          await saveChapterEndState({
            game: this.game,
            chapter: request.plan.chapter,
            state,
            env: this.env,
            signal,
            now: this.now,
          });
        } catch (error) {
          problems.push(`预跑通过，但保存终局状态失败：${describeError(error)}`);
          ok = false;
        }
      }
      return {
        ok,
        stations,
        goal,
        problems,
        warnings: [...new Set([...warnings, ...report.warnings])],
        timeout: false,
        durationMs: Date.now() - startedMs,
      };
    } catch (error) {
      if (signal?.aborted === true) throw error;
      if (clock.timedOut) {
        return timeoutResult(Date.now() - startedMs, timeoutMs, [], warnings);
      }
      return errorResult(error, Date.now() - startedMs, warnings);
    } finally {
      clearTimeout(timer);
      await rm(directory, { recursive: true, force: true });
    }
  }
}
