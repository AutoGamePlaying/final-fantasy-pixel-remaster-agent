import { mkdtemp } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import type { ChapterPlan, ChapterProgress } from "../../../src/runner/plan/index.ts";
import type { RunEvent, RunEventInput, RunLogSink } from "../../../src/runner/log.ts";
import { readChapterProgress } from "../../../src/runner/plan/index.ts";
import {
  createRunnerContext,
  executeChapter,
  type ChapterOptions,
  type ChapterRunResult,
  type RunnerContext,
} from "../../../src/runner/index.ts";
import type { GameIO } from "../../../src/io/index.ts";
import type { GameData } from "../../../src/data/index.ts";
import type { MutableGraph } from "./fake-game.ts";

let sequence = 0;

/** In-memory run log with a fixed run id, enough for `buildChapterRunReport`. */
export class TestLog implements RunLogSink {
  readonly run = "test-run";
  readonly events: RunEvent[] = [];
  private readonly started = Date.parse("2026-01-01T00:00:00Z");
  failAt: {
    readonly type: RunEventInput["type"];
    readonly segment: number;
    readonly station: number;
  } | null = null;

  record(input: RunEventInput): void {
    if (
      this.failAt !== null &&
      input.type === this.failAt.type &&
      input.segment === this.failAt.segment &&
      input.station === this.failAt.station
    ) {
      this.failAt = null;
      const error = new Error("测试故意让执行器在这里崩溃");
      error.name = "AbortError";
      throw error;
    }
    const { type, chapter, segment, section, station, ...payload } = input;
    this.events.push({
      at: new Date(this.started + sequence * 1000).toISOString(),
      run: this.run,
      chapter: chapter ?? null,
      segment: segment ?? null,
      section: section ?? null,
      station: station ?? null,
      type,
      ...payload,
    });
    sequence += 1;
  }

  byType(type: RunEventInput["type"]): RunEvent[] {
    return this.events.filter((event) => event.type === type);
  }
}

export interface ChapterHarness {
  readonly log: TestLog;
  readonly progressPath: string;
  readonly io: GameIO;
  readonly data: GameData;
  readonly graph: MutableGraph;
  run(
    plan: ChapterPlan,
    progress: ChapterProgress | null,
    options?: Partial<ChapterOptions>,
  ): Promise<ChapterRunResult>;
}

export async function harness(
  io: GameIO,
  data: GameData,
  graph: MutableGraph,
): Promise<ChapterHarness> {
  const dir = await mkdtemp(join(tmpdir(), "ffpr-chapter-"));
  const progressPath = join(dir, "chapter-progress.json");
  const log = new TestLog();
  const context: RunnerContext = createRunnerContext({
    io,
    data,
    log,
    chapter: 1,
    graph,
  });
  return {
    log,
    progressPath,
    io,
    data,
    graph,
    async run(plan, progress, options = {}) {
      return await executeChapter(context, plan, progress, {
        progressPath,
        now: () => new Date("2026-01-01T00:00:00Z"),
        ...options,
      });
    },
  };
}

export async function readProgress(game: string, path: string): Promise<ChapterProgress | null> {
  return await readChapterProgress(game, path);
}

export function stationStatus(progress: ChapterProgress, segment: number, station: number): string {
  return progress.segments[segment]?.stations[station]?.status ?? "missing";
}
