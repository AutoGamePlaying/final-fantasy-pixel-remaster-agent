/**
 * Atomic chapter-plan, draft and progress storage below shared/paths.ts `runDir()`, one file per
 * game. Missing files are empty stores; malformed JSON raises a Chinese error. A bad history or
 * draft segment is skipped and recorded so it cannot destroy the usable current plan or siblings.
 * Corresponds to docs/migration-plan.md §4 chapter plan and M6/M7.
 */

import { randomUUID } from "node:crypto";
import { mkdir, readFile, rename, unlink, writeFile } from "node:fs/promises";
import { dirname, join } from "node:path";
import { describeError, isMissingFile, isRecord, runDir } from "../../shared/index.ts";
import type {
  ChapterFallback,
  ChapterGrowthTarget,
  ChapterPlan,
  ChapterProgress,
  ChapterSkipped,
  EventReference,
  SegmentPlan,
} from "./types.ts";
import { isChapterPlan, isSegmentPlan, isStationTarget, validateChapterPlan } from "./validate.ts";

export const CHAPTER_PLAN_HISTORY_LIMIT = 5;

export function chapterPlanPath(game: string, env: NodeJS.ProcessEnv = process.env): string {
  return join(runDir(env), `chapter-plan-${game}.json`);
}

export function chapterDraftPath(game: string, env: NodeJS.ProcessEnv = process.env): string {
  return join(runDir(env), `chapter-draft-${game}.json`);
}

export function chapterProgressPath(game: string, env: NodeJS.ProcessEnv = process.env): string {
  return join(runDir(env), `chapter-progress-${game}.json`);
}

async function readJson(path: string, label: string, signal?: AbortSignal): Promise<unknown> {
  let body: string;
  try {
    body = await readFile(path, { encoding: "utf8", signal });
  } catch (error) {
    if (isMissingFile(error)) return null;
    signal?.throwIfAborted();
    throw new Error(`读不了${label} ${path}:${describeError(error)}`, { cause: error });
  }
  try {
    return JSON.parse(body) as unknown;
  } catch (error) {
    throw new Error(`读不懂${label} ${path}:${describeError(error)}`, { cause: error });
  }
}

async function removeTemporaryFile(path: string): Promise<Error | null> {
  try {
    await unlink(path);
    return null;
  } catch (error) {
    if (isMissingFile(error)) return null;
    return error instanceof Error ? error : new Error(String(error));
  }
}

/** A crash can leave a partial temporary file, but rename only exposes a complete JSON value. */
async function writeJsonAtomic(
  path: string,
  value: unknown,
  label: string,
  signal?: AbortSignal,
): Promise<void> {
  const temporary = `${path}.${process.pid}.${randomUUID()}.tmp`;
  try {
    await mkdir(dirname(path), { recursive: true });
    await writeFile(temporary, `${JSON.stringify(value, null, 2)}\n`, { encoding: "utf8", signal });
    await rename(temporary, path);
  } catch (error) {
    const cleanup = await removeTemporaryFile(temporary);
    const suffix = cleanup === null ? "" : `;临时文件也没删掉:${cleanup.message}`;
    throw new Error(`写不了${label} ${path}:${describeError(error)}${suffix}`, { cause: error });
  }
}

interface ChapterPlanFile {
  readonly game: string;
  readonly current: ChapterPlan | null;
  readonly history: Readonly<Record<string, readonly ChapterPlan[]>>;
}

function readHistory(value: unknown, problems: string[]): Map<number, readonly ChapterPlan[]> {
  const versions = new Map<number, readonly ChapterPlan[]>();
  if (value === undefined) return versions;
  if (!isRecord(value)) {
    problems.push("章计划文件的 history 不是对象,已忽略");
    return versions;
  }
  for (const [chapterText, raw] of Object.entries(value)) {
    const chapter = Number(chapterText);
    if (!Number.isInteger(chapter) || chapter <= 0 || !Array.isArray(raw)) {
      problems.push(`章计划文件的章号「${chapterText}」或历史数组不对,已忽略`);
      continue;
    }
    const plans = raw.flatMap((entry, index) => {
      if (isChapterPlan(entry) && entry.chapter === chapter) return [entry];
      problems.push(`第 ${chapter} 章第 ${index + 1} 版计划格式不对,已跳过`);
      return [];
    });
    versions.set(chapter, plans.slice(-CHAPTER_PLAN_HISTORY_LIMIT));
  }
  return versions;
}

export class ChapterPlanStore {
  readonly game: string;
  readonly path: string;
  readonly problems: string[] = [];
  current: ChapterPlan | null = null;
  private readonly versions = new Map<number, readonly ChapterPlan[]>();

  private constructor(game: string, path: string) {
    this.game = game;
    this.path = path;
  }

  static async load(
    game: string,
    path = chapterPlanPath(game),
    signal?: AbortSignal,
  ): Promise<ChapterPlanStore> {
    const store = new ChapterPlanStore(game, path);
    const parsed = await readJson(path, "章计划", signal);
    if (parsed === null) return store;
    if (!isRecord(parsed)) throw new Error(`章计划 ${path} 不是 JSON 对象`);
    if (parsed.game !== game) throw new Error(`章计划 ${path} 的 game 不是 ${game}`);
    if (parsed.current !== undefined && parsed.current !== null) {
      if (isChapterPlan(parsed.current)) store.current = parsed.current;
      else store.problems.push("章计划文件的 current 格式不对,已忽略");
    }
    for (const [chapter, plans] of readHistory(parsed.history, store.problems)) {
      store.versions.set(chapter, plans);
    }
    return store;
  }

  historyFor(chapter: number): readonly ChapterPlan[] {
    return [...(this.versions.get(chapter) ?? [])];
  }

  async save(plan: ChapterPlan, signal?: AbortSignal): Promise<void> {
    const validation = validateChapterPlan(plan);
    if (!validation.ok) throw new Error(`章计划没通过结构校验:${validation.problems.join(";")}`);
    const versions = this.versions.get(plan.chapter) ?? [];
    const nextVersions = new Map(this.versions);
    nextVersions.set(plan.chapter, [...versions, plan].slice(-CHAPTER_PLAN_HISTORY_LIMIT));
    const file: ChapterPlanFile = {
      game: this.game,
      current: plan,
      history: Object.fromEntries(nextVersions),
    };
    await writeJsonAtomic(this.path, file, "章计划", signal);
    this.current = plan;
    this.versions.clear();
    for (const [chapter, plans] of nextVersions) this.versions.set(chapter, plans);
  }
}

export async function readChapterPlan(
  game: string,
  path = chapterPlanPath(game),
  signal?: AbortSignal,
): Promise<ChapterPlan | null> {
  const store = await ChapterPlanStore.load(game, path, signal);
  return store.current;
}

export interface ChapterDraftMeta {
  readonly chapter: number;
  readonly goal: string;
  readonly endEvent: EventReference;
  readonly growth: readonly ChapterGrowthTarget[];
  readonly fallback: ChapterFallback;
  readonly skipped?: readonly ChapterSkipped[];
  readonly notes?: string;
}

export interface ChapterDraftAssembly {
  readonly plan: ChapterPlan | null;
  readonly problems: readonly string[];
}

interface ChapterDraftFile {
  readonly version: 2;
  readonly game: string;
  readonly chapter: number | null;
  readonly goal: string | null;
  readonly endEvent: EventReference | null;
  readonly growth: readonly ChapterGrowthTarget[];
  readonly fallback: ChapterFallback | null;
  readonly skipped: readonly ChapterSkipped[];
  readonly notes?: string;
  readonly segments: Readonly<Record<string, SegmentPlan>>;
}

export class ChapterDraftStore {
  readonly game: string;
  readonly path: string;
  readonly problems: string[] = [];
  chapter: number | null = null;
  goal: string | null = null;
  endEvent: EventReference | null = null;
  growth: readonly ChapterGrowthTarget[] = [];
  fallback: ChapterFallback | null = null;
  skipped: readonly ChapterSkipped[] = [];
  notes: string | undefined;
  private readonly segments = new Map<number, SegmentPlan>();

  private constructor(game: string, path: string) {
    this.game = game;
    this.path = path;
  }

  static async load(
    game: string,
    path = chapterDraftPath(game),
    signal?: AbortSignal,
  ): Promise<ChapterDraftStore> {
    const store = new ChapterDraftStore(game, path);
    const parsed = await readJson(path, "章草稿", signal);
    if (parsed === null) return store;
    if (!isRecord(parsed)) throw new Error(`章草稿 ${path} 不是 JSON 对象`);
    if (parsed.version !== 2) throw new Error(`章草稿 ${path} 的 version 要是 2`);
    if (parsed.game !== game) throw new Error(`章草稿 ${path} 的 game 不是 ${game}`);
    store.readMeta(parsed);
    store.readSegments(parsed.segments);
    return store;
  }

  private readMeta(parsed: Readonly<Record<string, unknown>>): void {
    if (parsed.chapter !== null) {
      if (!Number.isInteger(parsed.chapter) || (parsed.chapter as number) <= 0) {
        throw new Error(`章草稿 ${this.path} 的 chapter 要是正整数或 null`);
      }
      this.chapter = parsed.chapter as number;
    }
    if (parsed.goal !== null) {
      if (typeof parsed.goal !== "string") throw new Error(`章草稿 ${this.path} 的 goal 不对`);
      this.goal = parsed.goal;
    }
    if (parsed.endEvent !== undefined && parsed.endEvent !== null) {
      if (!isStationTarget(parsed.endEvent) || parsed.endEvent.kind !== "event") {
        throw new Error(`章草稿 ${this.path} 的 endEvent 不是事件引用`);
      }
      this.endEvent = parsed.endEvent;
    }
    if (!Array.isArray(parsed.growth)) throw new Error(`章草稿 ${this.path} 的 growth 不是数组`);
    this.growth = parsed.growth as readonly ChapterGrowthTarget[];
    if (parsed.fallback !== null) {
      if (!isRecord(parsed.fallback)) throw new Error(`章草稿 ${this.path} 的 fallback 不对`);
      this.fallback = parsed.fallback as unknown as ChapterFallback;
    }
    if (!Array.isArray(parsed.skipped)) throw new Error(`章草稿 ${this.path} 的 skipped 不是数组`);
    this.skipped = parsed.skipped as readonly ChapterSkipped[];
    if (parsed.notes !== undefined) {
      if (typeof parsed.notes !== "string") throw new Error(`章草稿 ${this.path} 的 notes 不对`);
      this.notes = parsed.notes;
    }
  }

  private readSegments(value: unknown): void {
    if (!isRecord(value)) throw new Error(`章草稿 ${this.path} 的 segments 不是对象`);
    for (const [key, raw] of Object.entries(value)) {
      const index = Number(key);
      if (!/^(?:0|[1-9]\d*)$/u.test(key) || !Number.isSafeInteger(index)) {
        this.problems.push(`章草稿的段下标「${key}」不是 0 以上的整数,已跳过`);
        continue;
      }
      if (!isSegmentPlan(raw) || raw.index !== index) {
        this.problems.push(`章草稿第 ${index + 1} 段格式不对,已跳过`);
        continue;
      }
      this.segments.set(index, raw);
    }
  }

  segmentEntries(): readonly { readonly index: number; readonly plan: SegmentPlan }[] {
    return [...this.segments.entries()]
      .sort(([left], [right]) => left - right)
      .map(([index, plan]) => ({ index, plan }));
  }

  segmentAt(index: number): SegmentPlan | undefined {
    return this.segments.get(index);
  }

  async setSegment(index: number, plan: SegmentPlan, signal?: AbortSignal): Promise<void> {
    if (!Number.isInteger(index) || index < 0 || plan.index !== index || !isSegmentPlan(plan)) {
      throw new Error(`第 ${index + 1} 段草稿格式不对或段下标不连续`);
    }
    const next = new Map(this.segments);
    next.set(index, plan);
    await this.write(next, signal);
    this.segments.clear();
    for (const [segmentIndex, segment] of next) this.segments.set(segmentIndex, segment);
  }

  async setMeta(meta: ChapterDraftMeta, signal?: AbortSignal): Promise<void> {
    const file = this.file(this.segments, {
      chapter: meta.chapter,
      goal: meta.goal,
      endEvent: meta.endEvent,
      growth: meta.growth,
      fallback: meta.fallback,
      skipped: meta.skipped ?? [],
      notes: meta.notes ?? null,
    });
    await writeJsonAtomic(this.path, file, "章草稿", signal);
    this.chapter = meta.chapter;
    this.goal = meta.goal;
    this.endEvent = meta.endEvent;
    this.growth = meta.growth;
    this.fallback = meta.fallback;
    this.skipped = meta.skipped ?? [];
    this.notes = meta.notes;
  }

  async clear(signal?: AbortSignal): Promise<void> {
    await writeJsonAtomic(
      this.path,
      this.file(new Map(), {
        chapter: null,
        goal: null,
        endEvent: null,
        growth: [],
        fallback: null,
        skipped: [],
        notes: null,
      }),
      "章草稿",
      signal,
    );
    this.chapter = null;
    this.goal = null;
    this.endEvent = null;
    this.growth = [];
    this.fallback = null;
    this.skipped = [];
    this.notes = undefined;
    this.segments.clear();
  }

  toPlan(): ChapterDraftAssembly {
    const problems: string[] = [];
    if (this.chapter === null) problems.push("草稿还没有写 chapter");
    if (this.goal === null || this.goal.trim() === "") problems.push("草稿还没有写 goal");
    if (this.endEvent === null) problems.push("草稿还没有写 endEvent");
    if (this.fallback === null) problems.push("草稿还没有写 fallback");
    const entries = this.segmentEntries();
    if (entries.length === 0) problems.push("草稿里还没有任何段");
    for (const [position, entry] of entries.entries()) {
      if (entry.index !== position) problems.push(`草稿缺少第 ${position + 1} 段,段下标要连续`);
    }
    if (
      problems.length > 0 ||
      this.chapter === null ||
      this.goal === null ||
      this.endEvent === null ||
      this.fallback === null
    ) {
      return { plan: null, problems };
    }
    const candidate = {
      version: 2,
      chapter: this.chapter,
      goal: this.goal,
      endEvent: this.endEvent,
      segments: entries.map((entry) => entry.plan),
      growth: this.growth,
      fallback: this.fallback,
      ...(this.skipped.length === 0 ? {} : { skipped: this.skipped }),
      ...(this.notes === undefined ? {} : { notes: this.notes }),
    };
    const validation = validateChapterPlan(candidate);
    return validation.ok && isChapterPlan(candidate)
      ? { plan: candidate, problems: [] }
      : { plan: null, problems: validation.problems };
  }

  private file(
    segments: ReadonlyMap<number, SegmentPlan>,
    meta: {
      readonly chapter?: number | null;
      readonly goal?: string | null;
      readonly endEvent?: EventReference | null;
      readonly growth?: readonly ChapterGrowthTarget[];
      readonly fallback?: ChapterFallback | null;
      readonly skipped?: readonly ChapterSkipped[];
      readonly notes?: string | null;
    } = {},
  ): ChapterDraftFile {
    const entries = [...segments.entries()].sort(([left], [right]) => left - right);
    const notes = meta.notes === undefined ? this.notes : meta.notes;
    return {
      version: 2,
      game: this.game,
      chapter: meta.chapter === undefined ? this.chapter : meta.chapter,
      goal: meta.goal === undefined ? this.goal : meta.goal,
      endEvent: meta.endEvent === undefined ? this.endEvent : meta.endEvent,
      growth: meta.growth ?? this.growth,
      fallback: meta.fallback === undefined ? this.fallback : meta.fallback,
      skipped: meta.skipped ?? this.skipped,
      ...(notes === null || notes === undefined ? {} : { notes }),
      segments: Object.fromEntries(entries.map(([index, plan]) => [String(index), plan])),
    };
  }

  private async write(
    segments: ReadonlyMap<number, SegmentPlan>,
    signal?: AbortSignal,
  ): Promise<void> {
    await writeJsonAtomic(this.path, this.file(segments), "章草稿", signal);
  }
}

const PROGRESS_STATUSES: ReadonlySet<string> = new Set([
  "running",
  "done",
  "exception",
  "blocked",
  "aborted",
]);
const STATION_STATUSES: ReadonlySet<string> = new Set([
  "pending",
  "current",
  "done",
  "failed",
  "skipped",
]);
const EXCEPTION_KINDS: ReadonlySet<string> = new Set([
  "unreachable",
  "boss-lost",
  "gameover",
  "story-choice",
  "stuck",
  "turn-back",
  "invalid",
  "other",
]);
const PROGRESS_ACTIONS: ReadonlySet<string> = new Set([
  "story",
  "open",
  "move",
  "grind",
  "heal",
  "save",
  "talk",
  "buy",
  "choose",
  "boss",
]);

function isProgress(value: unknown): value is ChapterProgress {
  if (!isRecord(value)) return false;
  if (
    typeof value.game !== "string" ||
    !Number.isInteger(value.chapter) ||
    (value.chapter as number) <= 0 ||
    typeof value.goal !== "string" ||
    !Number.isInteger(value.revision) ||
    (value.revision as number) <= 0 ||
    typeof value.startedAt !== "string" ||
    typeof value.updatedAt !== "string" ||
    (value.finishedAt !== null && typeof value.finishedAt !== "string") ||
    typeof value.status !== "string" ||
    !PROGRESS_STATUSES.has(value.status) ||
    !Number.isInteger(value.segment) ||
    (value.segment as number) < 0 ||
    !Array.isArray(value.segments) ||
    !Array.isArray(value.fallbacks) ||
    value.fallbacks.some((entry) => typeof entry !== "string") ||
    (value.blockedText !== undefined && typeof value.blockedText !== "string")
  ) {
    return false;
  }
  if (
    value.previousException !== null &&
    (!isRecord(value.previousException) ||
      typeof value.previousException.kind !== "string" ||
      !EXCEPTION_KINDS.has(value.previousException.kind) ||
      typeof value.previousException.detail !== "string")
  ) {
    return false;
  }
  return value.segments.every(
    (segment) =>
      isRecord(segment) &&
      typeof segment.section === "string" &&
      Array.isArray(segment.stations) &&
      segment.stations.every(
        (station, index) =>
          isRecord(station) &&
          station.index === index &&
          isStationTarget(station.target) &&
          typeof station.do === "string" &&
          PROGRESS_ACTIONS.has(station.do) &&
          typeof station.status === "string" &&
          STATION_STATUSES.has(station.status) &&
          typeof station.note === "string",
      ),
  );
}

export async function readChapterProgress(
  game: string,
  path = chapterProgressPath(game),
  signal?: AbortSignal,
): Promise<ChapterProgress | null> {
  const parsed = await readJson(path, "章进度", signal);
  if (parsed === null) return null;
  if (!isProgress(parsed) || parsed.game !== game) {
    throw new Error(`章进度 ${path} 的字段、站点或 game 格式不对`);
  }
  return parsed;
}

/** Progress is written after every station; atomic replacement keeps restart recovery readable. */
export async function writeChapterProgress(
  game: string,
  progress: ChapterProgress,
  path = chapterProgressPath(game),
  signal?: AbortSignal,
): Promise<void> {
  if (!isProgress(progress) || progress.game !== game) {
    throw new Error(`章进度的字段、站点或 game 格式不对,不能写入 ${path}`);
  }
  await writeJsonAtomic(path, progress, "章进度", signal);
}
