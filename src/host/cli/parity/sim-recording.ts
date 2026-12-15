/**
 * Shared `GameIO` recording format for the fake-game parity layer (`docs/rust-plan.md` §3).
 * Calls and replies contain plain JSON only. Paths in the opening are relative to `FFPR_DEPS`, so
 * a recording can be replayed by either implementation without embedding a machine-specific path.
 */

import { readFile } from "node:fs/promises";
import { isAbsolute, relative, resolve } from "node:path";
import type { Fields, GameIO, Reply } from "../../../io/index.ts";
import { GameState, type GameStateInit } from "../../../io/sim/index.ts";
import { describeError, isRecord } from "../../../shared/index.ts";

export const SIM_RECORDING_VERSION = 1;
export const DEFAULT_SIM_MILLISECONDS_PER_CELL = 20;
export const DEFAULT_SIM_SEED = 1;

export interface SimRecordingStart {
  readonly kind: "new-game" | "snapshot";
  readonly path: string;
}

export interface SimRecordingOpening {
  readonly game: string;
  readonly start: SimRecordingStart;
  readonly millisecondsPerCell: number;
  readonly encounters: number | null;
  readonly seed: number;
  readonly withFlagGraph: boolean;
}

export interface SimSendCall {
  readonly method: "send";
  readonly op: string;
  readonly fields?: Fields;
  readonly waitMs?: number;
}

export interface SimQueryCall {
  readonly method: "query";
  readonly query: string;
  readonly fields?: Fields;
}

export interface SimSleepCall {
  readonly method: "sleep";
  readonly ms: number;
}

export interface SimNowCall {
  readonly method: "now";
}

export type SimCall = SimSendCall | SimQueryCall | SimSleepCall | SimNowCall;
export type SimReplayCall = Exclude<SimCall, SimNowCall>;
export type SimReply = Reply | number | null;

export interface SimRecordedCall {
  readonly call: SimCall;
  readonly reply: SimReply;
}

export interface SimRecording {
  readonly version: typeof SIM_RECORDING_VERSION;
  readonly opening: SimRecordingOpening;
  readonly calls: readonly SimRecordedCall[];
}

export interface SimReplayStep {
  readonly step: number;
  readonly call: SimReplayCall;
  readonly reply: Reply | null;
}

export interface RecordingGameIO {
  readonly io: GameIO;
  readonly calls: SimRecordedCall[];
}

function cloneFields(fields: Fields): Fields {
  return structuredClone(fields);
}

/** Wrap one `GameIO`; failed operations throw as usual and are not appended as successful calls. */
export function recordGameIO(gameIO: GameIO): RecordingGameIO {
  const calls: SimRecordedCall[] = [];
  return {
    calls,
    io: {
      send: async (op, fields, waitMs) => {
        const call: SimSendCall = {
          method: "send",
          op,
          ...(fields === undefined ? {} : { fields: cloneFields(fields) }),
          ...(waitMs === undefined ? {} : { waitMs }),
        };
        const reply = await gameIO.send(op, fields, waitMs);
        calls.push({ call, reply: structuredClone(reply) });
        return reply;
      },
      query: async (query, fields) => {
        const call: SimQueryCall = {
          method: "query",
          query,
          ...(fields === undefined ? {} : { fields: cloneFields(fields) }),
        };
        const reply = await gameIO.query(query, fields);
        calls.push({ call, reply: structuredClone(reply) });
        return reply;
      },
      runPs: async (script) => await gameIO.runPs(script),
      sleep: async (ms) => {
        await gameIO.sleep(ms);
        calls.push({ call: { method: "sleep", ms }, reply: null });
      },
      now: () => {
        const reply = gameIO.now();
        calls.push({ call: { method: "now" }, reply });
        return reply;
      },
    },
  };
}

function requireString(value: unknown, label: string): string {
  if (typeof value !== "string" || value === "") throw new Error(`${label} 不是非空字符串`);
  return value;
}

function requireNumber(value: unknown, label: string): number {
  if (typeof value !== "number" || !Number.isFinite(value)) {
    throw new Error(`${label} 不是有限数值`);
  }
  return value;
}

function requireInteger(value: unknown, label: string): number {
  const parsed = requireNumber(value, label);
  if (!Number.isInteger(parsed)) throw new Error(`${label} 不是整数`);
  return parsed;
}

function requireReply(value: unknown, label: string): Reply {
  if (!isRecord(value)) throw new Error(`${label} 不是回复对象`);
  return value;
}

function parseStart(value: unknown): SimRecordingStart {
  if (!isRecord(value)) throw new Error("录像的 opening.start 不是对象");
  if (value.kind !== "new-game" && value.kind !== "snapshot") {
    throw new Error("录像的 opening.start.kind 不是 new-game 或 snapshot");
  }
  const path = requireString(value.path, "录像的 opening.start.path");
  if (isAbsolute(path)) throw new Error("录像的起点路径必须相对 .deps");
  return { kind: value.kind, path };
}

function parseOpening(value: unknown): SimRecordingOpening {
  if (!isRecord(value)) throw new Error("录像的 opening 不是对象");
  const millisecondsPerCell = requireNumber(
    value.millisecondsPerCell,
    "录像的 opening.millisecondsPerCell",
  );
  if (millisecondsPerCell <= 0) throw new Error("录像的每格毫秒数必须大于 0");
  const encounters =
    value.encounters === null
      ? null
      : requireInteger(value.encounters, "录像的 opening.encounters");
  if (encounters !== null && encounters < 0) throw new Error("录像的遇敌步数不能为负数");
  return {
    game: requireString(value.game, "录像的 opening.game"),
    start: parseStart(value.start),
    millisecondsPerCell,
    encounters,
    seed: requireInteger(value.seed, "录像的 opening.seed"),
    withFlagGraph:
      typeof value.withFlagGraph === "boolean"
        ? value.withFlagGraph
        : (() => {
            throw new Error("录像的 opening.withFlagGraph 不是布尔值");
          })(),
  };
}

function optionalFields(value: Record<string, unknown>, label: string): Fields | undefined {
  if (value.fields === undefined) return undefined;
  return requireReply(value.fields, `${label}.fields`);
}

function parseCall(value: unknown, index: number): SimRecordedCall {
  if (!isRecord(value) || !isRecord(value.call)) {
    throw new Error(`录像第 ${index + 1} 步不是 call/reply 对象`);
  }
  const call = value.call;
  const label = `录像第 ${index + 1} 步`;
  switch (call.method) {
    case "send": {
      const fields = optionalFields(call, label);
      const waitMs =
        call.waitMs === undefined ? undefined : requireNumber(call.waitMs, `${label}.waitMs`);
      return {
        call: {
          method: "send",
          op: requireString(call.op, `${label}.op`),
          ...(fields === undefined ? {} : { fields }),
          ...(waitMs === undefined ? {} : { waitMs }),
        },
        reply: requireReply(value.reply, `${label}.reply`),
      };
    }
    case "query": {
      const fields = optionalFields(call, label);
      return {
        call: {
          method: "query",
          query: requireString(call.query, `${label}.query`),
          ...(fields === undefined ? {} : { fields }),
        },
        reply: requireReply(value.reply, `${label}.reply`),
      };
    }
    case "sleep":
      if (value.reply !== null) throw new Error(`${label}.reply 不是 null`);
      return {
        call: { method: "sleep", ms: requireNumber(call.ms, `${label}.ms`) },
        reply: null,
      };
    case "now":
      return {
        call: { method: "now" },
        reply: requireNumber(value.reply, `${label}.reply`),
      };
    default:
      throw new Error(`${label} 的 method 不是 send/query/sleep/now`);
  }
}

export function parseSimRecording(value: unknown): SimRecording {
  if (!isRecord(value)) throw new Error("假游戏录像不是 JSON 对象");
  if (value.version !== SIM_RECORDING_VERSION) {
    throw new Error(`假游戏录像的 version 不是 ${SIM_RECORDING_VERSION}`);
  }
  if (!Array.isArray(value.calls)) throw new Error("假游戏录像的 calls 不是数组");
  return {
    version: SIM_RECORDING_VERSION,
    opening: parseOpening(value.opening),
    calls: value.calls.map(parseCall),
  };
}

export async function readSimRecording(path: string, signal?: AbortSignal): Promise<SimRecording> {
  let parsed: unknown;
  try {
    const body = await readFile(path, { encoding: "utf8", signal });
    parsed = JSON.parse(body) as unknown;
  } catch (error) {
    throw new Error(`读不了假游戏录像 ${path}：${describeError(error)}`, { cause: error });
  }
  try {
    return parseSimRecording(parsed);
  } catch (error) {
    throw new Error(`假游戏录像 ${path} 格式不对：${describeError(error)}`, { cause: error });
  }
}

export function pathRelativeToDeps(path: string, deps: string): string {
  const result = relative(resolve(deps), resolve(path));
  if (result === "" || isAbsolute(result) || result === ".." || result.startsWith("../")) {
    throw new Error(`路径 ${path} 不在 .deps 里面，不能写进假游戏录像`);
  }
  return result;
}

export interface LoadedChapterSnapshot {
  readonly state: GameState;
  readonly chapter: number;
}

/** Load the same chapter-end file shape as `host/preflight.ts`, but from an explicit path. */
export async function loadChapterSnapshot(
  path: string,
  game: string,
  signal?: AbortSignal,
): Promise<LoadedChapterSnapshot> {
  let value: unknown;
  try {
    const body = await readFile(path, { encoding: "utf8", signal });
    value = JSON.parse(body) as unknown;
  } catch (error) {
    throw new Error(`读不了章节终局快照 ${path}：${describeError(error)}`, { cause: error });
  }
  if (!isRecord(value) || value.version !== 1 || value.game !== game) {
    throw new Error(`章节终局快照 ${path} 的版本或作品不对`);
  }
  const chapter = requireInteger(value.chapter, `章节终局快照 ${path} 的 chapter`);
  if (chapter <= 0 || !isRecord(value.state) || !isRecord(value.state.position)) {
    throw new Error(`章节终局快照 ${path} 的章号或 state 不对`);
  }
  try {
    return { state: new GameState(value.state as unknown as GameStateInit), chapter };
  } catch (error) {
    throw new Error(`章节终局快照 ${path} 用不了：${describeError(error)}`, { cause: error });
  }
}
