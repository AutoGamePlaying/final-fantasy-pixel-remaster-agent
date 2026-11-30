/**
 * The live battle session and the per-game battle log: one JSON line per battle under
 * runDir(), the record in progress, the last 30 records, and the views the sidebar and summary
 * report read. Turns come from typed battle-menu replies and events from the io stream; nothing
 * here queries a bridge. Corresponds to docs/migration-plan.md §6 M5; migrated from
 * engine/battle-record.ts.
 */

import { appendFile, mkdir, readFile } from "node:fs/promises";
import { dirname } from "node:path";
import { describeError, isMissingFile, isRecord, pyRound } from "../../../shared/index.ts";
import { parseStreamEvent } from "../../../io/index.ts";
import { liveView, recordView, summaryView } from "./views.ts";
import { parseBattleEvent } from "./events.ts";
import { summarize } from "./summary.ts";
import { changesFor } from "./units.ts";
import {
  RESULT_TEXT,
  type BattleRecordEvent,
  type BattleGap,
  type BattleLiveView,
  type BattleRecord,
  type BattleRecordView,
  type BattleResult,
  type BattleRewrite,
  type BattleStart,
  type BattleSummaryView,
  type BattleTurnInput,
  type BattleTurnRecord,
  type BattleUnit,
} from "./types.ts";

/** One battle in progress: mutable, kept by the log and shown by the sidebar. */
export class BattleSession {
  readonly id: number;
  readonly startedMs: number;
  private readonly log: BattleLog;
  private readonly game: string;
  private readonly startedAt: string;
  private readonly mapId: number | null;
  private readonly mapName: string;
  private readonly kind: "regular" | "boss";
  private readonly table: BattleStart["table"];
  private readonly enemiesAtStart: readonly BattleUnit[];
  private party: BattleUnit[];
  private enemies: BattleUnit[];
  private readonly turns: BattleTurnRecord[] = [];
  private readonly events: BattleRecordEvent[] = [];
  private gapNotes: readonly BattleGap[] = [];
  private rewrites: readonly BattleRewrite[] = [];
  private finished: BattleRecord | null = null;

  constructor(log: BattleLog, id: number, game: string, start: BattleStart) {
    this.log = log;
    this.id = id;
    this.game = game;
    this.startedMs = start.startedMs ?? Date.now();
    this.startedAt = start.startedAt ?? new Date().toISOString();
    this.mapId = start.mapId;
    this.mapName = start.mapName;
    this.kind = start.boss ? "boss" : "regular";
    this.table = start.table;
    this.party = [...start.party];
    this.enemies = [...start.enemies];
    this.enemiesAtStart = [...start.enemies];
  }

  /** Add one completed turn; `nowMs` is the pilot clock so tests can fake time. */
  turn(input: BattleTurnInput, nowMs: number): void {
    const changes = [
      ...changesFor("party", input.beforePlayers, input.afterPlayers),
      ...changesFor("enemy", input.beforeEnemies, input.afterEnemies),
    ];
    this.turns.push({
      at: Math.max(0, pyRound((nowMs - this.startedMs) / 1000, 1)),
      actor: input.actor,
      rule: input.rule,
      condition: input.condition,
      ...(input.basis === undefined ? {} : { basis: input.basis }),
      ...(input.text === undefined ? {} : { text: input.text }),
      action: input.command + (input.ability !== "" ? `:${input.ability}` : ""),
      target: input.targetName,
      item: input.item,
      done: input.done,
      skipped: [...input.skipped],
      changes,
    });
    if (input.afterPlayers.length > 0) this.party = [...input.afterPlayers];
    if (input.afterEnemies.length > 0) this.enemies = [...input.afterEnemies];
  }

  /** Write the record once and keep it in the recent list; repeated calls return the same one. */
  async finish(
    nowMs: number,
    result: BattleResult,
    detail: string,
    rewrites: readonly BattleRewrite[] = [],
  ): Promise<BattleRecord> {
    if (this.finished !== null) return this.finished;
    this.rewrites = [...rewrites];
    const record: BattleRecord = {
      id: this.id,
      game: this.game,
      startedAt: this.startedAt,
      endedAt: new Date().toISOString(),
      mapId: this.mapId,
      mapName: this.mapName,
      kind: this.kind,
      enemies: this.enemiesAtStart,
      table: this.table,
      rewrites: this.rewrites,
      result,
      detail,
      seconds: Math.max(0, pyRound((nowMs - this.startedMs) / 1000, 0)),
      turns: [...this.turns],
      summary: {
        ...summarize(this.turns),
        ...(this.gapNotes.length > 0 ? { gaps: this.gapNotes } : {}),
      },
      events: [...this.events],
    };
    this.finished = record;
    await this.log.complete(this, record);
    return record;
  }

  view(): BattleLiveView {
    return liveView({
      id: this.id,
      kind: this.kind,
      mapId: this.mapId,
      mapName: this.mapName,
      enemies: this.enemies,
      party: this.party,
      turns: this.turns,
      events: this.events,
    });
  }

  /** The pushes so far, oldest first, for the strategy snapshot (task 41). */
  recentEvents(): readonly BattleRecordEvent[] {
    return [...this.events];
  }

  /** Remember the gaps the executor found; the record's summary carries them. */
  noteGaps(gaps: readonly BattleGap[]): void {
    this.gapNotes = [...gaps];
  }

  /** The gaps found so far, for the boss rewrite's fact sheet. */
  gaps(): readonly BattleGap[] {
    return this.gapNotes;
  }

  /**
   * Fold one io layer stream event into this battle; only `battle.act` / `battle.hit` are kept,
   * every other type is ignored.
   */
  addEvent(value: unknown, nowMs = Date.now()): BattleRecordEvent | null {
    const event = parseStreamEvent(value);
    if (event.type !== "battle.act" && event.type !== "battle.hit") return null;
    const parsed = parseBattleEvent(
      event,
      Math.max(0, pyRound((nowMs - this.startedMs) / 1000, 1)),
    );
    if (parsed === null) return null;
    this.events.push(parsed);
    return parsed;
  }
}

/** The battle log of one game: the record in progress, the last 30, and the file they append to. */
export class BattleLog {
  readonly game: string;
  readonly path: string | undefined;
  private nextId = 1;
  private session: BattleSession | null = null;
  private readonly records: BattleRecord[] = [];

  private constructor(game: string, path: string | undefined) {
    this.game = game;
    this.path = path;
  }

  /** Read the existing file, if any, so ids keep counting and recent battles survive a restart. */
  static async load(
    game: string,
    path: string | undefined,
    signal?: AbortSignal,
  ): Promise<BattleLog> {
    const log = new BattleLog(game, path);
    for (const record of await log.read(signal)) log.records.push(record);
    log.records.splice(0, Math.max(0, log.records.length - 30));
    log.nextId = log.records.reduce((max, record) => Math.max(max, record.id), 0) + 1;
    return log;
  }

  start(start: BattleStart): BattleSession {
    const session = new BattleSession(this, this.nextId, this.game, start);
    this.nextId += 1;
    this.session = session;
    return session;
  }

  currentView(): BattleLiveView | null {
    return this.session?.view() ?? null;
  }

  /** Fold one bridge push into the battle in progress; no current battle means no-op. */
  noteEvent(value: unknown, nowMs = Date.now()): BattleRecordEvent | null {
    return this.session?.addEvent(value, nowMs) ?? null;
  }

  /** The newest records, oldest first; the panel uses them for per-rule hit counts. */
  recentRecords(): readonly BattleRecord[] {
    return this.records;
  }

  /** Every record on disk, for the save-local bestiary's backfill; memory-only in tests. */
  async allRecords(signal?: AbortSignal): Promise<readonly BattleRecord[]> {
    if (this.path === undefined) return this.records;
    return await this.read(signal);
  }

  recentViews(): BattleSummaryView[] {
    return [...this.records].reverse().map(summaryView);
  }

  async recordView(id: number): Promise<BattleRecordView | null> {
    const inMemory = this.records.find((record) => record.id === id);
    const record = inMemory ?? (await this.read()).find((item) => item.id === id);
    return record === undefined ? null : recordView(record);
  }

  /** Called by a session once; appends one JSON line and keeps the last 30 in memory. */
  async complete(session: BattleSession, record: BattleRecord): Promise<void> {
    this.records.push(record);
    this.records.splice(0, Math.max(0, this.records.length - 30));
    if (this.session === session) this.session = null;
    if (this.path === undefined) return;
    await mkdir(dirname(this.path), { recursive: true });
    try {
      await appendFile(this.path, JSON.stringify(record) + "\n", "utf8");
    } catch (error) {
      throw new Error(`写不了战斗记录 ${this.path}:${describeError(error)}`, {
        cause: error,
      });
    }
  }

  private async read(signal?: AbortSignal): Promise<BattleRecord[]> {
    if (this.path === undefined) return [];
    let body: string;
    try {
      body = await readFile(this.path, { encoding: "utf8", signal });
    } catch (error) {
      if (isMissingFile(error)) return [];
      signal?.throwIfAborted();
      throw new Error(`读不了战斗记录 ${this.path}:${describeError(error)}`, {
        cause: error,
      });
    }
    const out: BattleRecord[] = [];
    for (const line of body.split("\n")) {
      if (line.trim() === "") continue;
      let parsed: unknown;
      try {
        parsed = JSON.parse(line);
      } catch {
        // A crash can leave the last line half written; the rest of the file is still usable.
        continue;
      }
      if (!isBattleRecord(parsed)) continue;
      out.push(parsed);
    }
    return out;
  }
}

function isBattleRecord(value: unknown): value is BattleRecord {
  return (
    isRecord(value) &&
    typeof value.id === "number" &&
    typeof value.startedAt === "string" &&
    typeof value.endedAt === "string" &&
    typeof value.seconds === "number" &&
    typeof value.result === "string" &&
    value.result in RESULT_TEXT &&
    Array.isArray(value.enemies) &&
    Array.isArray(value.turns) &&
    isRecord(value.summary) &&
    isRecord(value.table)
  );
}
