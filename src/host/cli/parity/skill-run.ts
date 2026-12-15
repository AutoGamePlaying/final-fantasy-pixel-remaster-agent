/**
 * Parity dump for the `skill-run` layer (`docs/rust-plan.md` §3, R3): open one fake game,
 * execute a fixed list of skill calls from a scenario file in order on the same game state, and
 * output every skill result (or its Chinese error message) together with every `GameIO` call it
 * made and the final fake-game state snapshot.
 *
 * Scenario file format (`.deps/parity/skills/<name>.json`, local only):
 * {
 *   "game": "ff5",                 // optional, default ff5
 *   "start": "new",                // optional: "new" (uses <deps>/sim/<game>-start.json) or a
 *                                  // chapter-end snapshot path; "run/..." is relative to <deps>,
 *                                  // "../ffpr-live-ch1tail/..." is relative to the repo root
 *   "mapId": 189, "cell": [12, 8], // optional teleport (both or neither)
 *   "sim": {                       // optional fake-game parameters
 *     "millisecondsPerCell": 20,
 *     "encounters": 8,             // omitted/null = map bands, 0 disables random battles
 *     "seed": 1,
 *     "flagGraph": true
 *   },
 *   "calls": [
 *     { "skill": "readPosition", "args": {} },
 *     { "skill": "navigate", "args": { "goal": [10, 5] } }
 *   ]
 * }
 *
 * `args` holds JSON arguments; fields that need `GameData`, a flag graph, script edges, or a
 * `MoveSession` are injected by this layer (`options.data`, `options.graph`, `data`, ...).
 * Supported skills are listed in `SUPPORTED_SKILLS` (the executor-facing exports of
 * `src/skills/index.ts`). `navigate` also takes a host-seam flag `leaveBattleOpen: true`: it
 * installs a battle hook that reports failure without playing the battle, leaving the battle on
 * screen for a following `regular` or `fight` call (used to set up those scenarios).
 * The output is canonical parity JSON: `{ steps: [{ step, skill, result|error, calls }], state }`
 * with zero-based step indexes. Calls are recorded in completion order; a failing send/query
 * records its Chinese error text and is rethrown to the skill.
 */

import { readFile } from "node:fs/promises";
import { isAbsolute, resolve } from "node:path";
import type { FlagGraph, GameData, ScriptMapEdge } from "../../../data/index.ts";
import { loadFlagGraph, loadGameData, scriptMapEdges } from "../../../data/index.ts";
import type { Fields, GameIO, Reply } from "../../../io/index.ts";
import { GameState, type GameStateInit, type GameStateSnapshot } from "../../../io/sim/index.ts";
import type {
  AdvanceStoryOptions,
  BattleHooks,
  GrindOptions,
  GrindTarget,
  HealPartyOptions,
  InnPoint,
  InnTarget,
  InteractionKind,
  InteractionTarget,
  NavigateOptions,
  ReadPositionOptions,
  RecoveryPointTarget,
  RestAtOptions,
  RestTarget,
  SleepAtInnOptions,
  TravelOptions,
  UsePointOptions,
} from "../../../skills/index.ts";
import {
  advanceStory,
  buy,
  changeJob,
  chooseOption,
  createMoveSession,
  detourToCell,
  ensureEntryTransport,
  fight,
  grind,
  healParty,
  interactAt,
  leaveMenu,
  navigate,
  optimizeEquipment,
  readPosition,
  readScene,
  regular,
  restAt,
  saveGame,
  sleepAtInn,
  travelToCell,
  travelToMap,
  usePoint,
  walkToTerrain,
} from "../../../skills/index.ts";
import { depsDir, describeError, isMissingFile, isRecord, REPO } from "../../../shared/index.ts";
import { openSimGame } from "../../sim-io.ts";
import { canonicalJson } from "./canonical.ts";

export const SUPPORTED_SKILLS = [
  "navigate",
  "travelToMap",
  "travelToCell",
  "detourToCell",
  "walkToTerrain",
  "ensureEntryTransport",
  "readPosition",
  "interactAt",
  "advanceStory",
  "chooseOption",
  "readScene",
  "regular",
  "fight",
  "healParty",
  "sleepAtInn",
  "usePoint",
  "restAt",
  "buy",
  "changeJob",
  "optimizeEquipment",
  "leaveMenu",
  "saveGame",
  "grind",
] as const;

export type SupportedSkill = (typeof SUPPORTED_SKILLS)[number];

export interface SkillScenarioCall {
  readonly skill: SupportedSkill;
  readonly args: Record<string, unknown>;
}

export interface SkillScenario {
  readonly game: string;
  readonly start: string;
  readonly mapId?: number;
  readonly cell?: readonly [number, number];
  readonly sim: {
    readonly millisecondsPerCell: number;
    readonly encounters?: number | null;
    readonly seed: number;
    readonly flagGraph: boolean;
  };
  readonly calls: readonly SkillScenarioCall[];
}

export interface SkillRunStep {
  readonly step: number;
  readonly skill: SupportedSkill;
  readonly result?: unknown;
  readonly error?: string;
  readonly calls: readonly Record<string, unknown>[];
}

export interface SkillRunOutput {
  readonly steps: readonly SkillRunStep[];
  readonly state: GameStateSnapshot;
}

function requireRecord(value: unknown, label: string): Record<string, unknown> {
  if (!isRecord(value)) throw new Error(`${label} 要是 JSON 对象`);
  return value;
}

function optionalRecord(value: unknown, label: string): Record<string, unknown> {
  return value === undefined ? {} : requireRecord(value, label);
}

function optionalString(value: unknown, label: string): string | undefined {
  if (value === undefined) return undefined;
  if (typeof value !== "string") throw new Error(`${label} 要是字符串`);
  return value;
}

function requireString(value: unknown, label: string): string {
  if (typeof value !== "string") throw new Error(`${label} 要是字符串`);
  return value;
}

function optionalNumber(value: unknown, label: string): number | undefined {
  if (value === undefined) return undefined;
  if (typeof value !== "number" || !Number.isFinite(value)) {
    throw new Error(`${label} 要是有限数值`);
  }
  return value;
}

function optionalInteger(value: unknown, label: string): number | undefined {
  const number = optionalNumber(value, label);
  if (number !== undefined && !Number.isInteger(number)) {
    throw new Error(`${label} 要是整数`);
  }
  return number;
}

function requireInteger(value: unknown, label: string): number {
  const number = optionalInteger(value, label);
  if (number === undefined) throw new Error(`${label} 不能为空`);
  return number;
}

function optionalBoolean(value: unknown, label: string): boolean | undefined {
  if (value === undefined) return undefined;
  if (typeof value !== "boolean") throw new Error(`${label} 要是 true 或 false`);
  return value;
}

function requireCell(value: unknown, label: string): [number, number] {
  if (!Array.isArray(value) || value.length !== 2) {
    throw new Error(`${label} 要是 [x, y] 两个整数`);
  }
  const x = requireInteger(value[0], `${label}[0]`);
  const y = requireInteger(value[1], `${label}[1]`);
  return [x, y];
}

function optionalCell(value: unknown, label: string): [number, number] | undefined {
  return value === undefined ? undefined : requireCell(value, label);
}

function optionalStringOrNumber(value: unknown, label: string): number | string | undefined {
  if (value === undefined) return undefined;
  if (typeof value === "number") {
    if (!Number.isFinite(value)) throw new Error(`${label} 要是有限数值或字符串`);
    return value;
  }
  if (typeof value === "string") return value;
  throw new Error(`${label} 要是数值或字符串`);
}

function mergeOptions<T>(value: unknown, label: string, base: T): T {
  return { ...base, ...optionalRecord(value, label) };
}

function isSupportedSkill(value: string): value is SupportedSkill {
  return (SUPPORTED_SKILLS as readonly string[]).includes(value);
}

function parseSimOptions(value: unknown): SkillScenario["sim"] {
  const body = optionalRecord(value, "场景的 sim");
  const millisecondsPerCell = optionalNumber(
    body.millisecondsPerCell,
    "场景的 sim.millisecondsPerCell",
  );
  if (millisecondsPerCell !== undefined && millisecondsPerCell < 0) {
    throw new Error("场景的 sim.millisecondsPerCell 不能为负数");
  }
  const encounters =
    body.encounters === null ? null : optionalInteger(body.encounters, "场景的 sim.encounters");
  if (typeof encounters === "number" && encounters < 0) {
    throw new Error("场景的 sim.encounters 不能为负数");
  }
  const seed = optionalInteger(body.seed, "场景的 sim.seed");
  const flagGraph = optionalBoolean(body.flagGraph, "场景的 sim.flagGraph");
  return {
    millisecondsPerCell: millisecondsPerCell ?? 20,
    ...(encounters === undefined ? {} : { encounters }),
    seed: seed ?? 1,
    flagGraph: flagGraph ?? true,
  };
}

export function parseSkillScenario(value: unknown, path = "场景"): SkillScenario {
  const root = requireRecord(value, `${path} 的顶层`);
  const game = optionalString(root.game, `${path} 的 game`) ?? "ff5";
  if (game === "") throw new Error(`${path} 的 game 不能为空`);
  const start = optionalString(root.start, `${path} 的 start`) ?? "new";
  if (start === "") throw new Error(`${path} 的 start 不能为空`);
  const mapId = optionalInteger(root.mapId, `${path} 的 mapId`);
  const cell = optionalCell(root.cell, `${path} 的 cell`);
  if ((mapId === undefined) !== (cell === undefined)) {
    throw new Error(`${path} 的 mapId 和 cell 要一起写`);
  }
  if (!Array.isArray(root.calls)) throw new Error(`${path} 的 calls 要是数组`);
  const calls = root.calls.map((entry, index) => {
    const body = requireRecord(entry, `${path} 的 calls[${index}]`);
    const skill = requireString(body.skill, `${path} 的 calls[${index}].skill`);
    if (!isSupportedSkill(skill)) {
      throw new Error(
        `${path} 的 calls[${index}] 技能「${skill}」不在 skill-run 支持范围：${SUPPORTED_SKILLS.join("、")}`,
      );
    }
    return {
      skill,
      args: optionalRecord(body.args, `${path} 的 calls[${index}].args`),
    };
  });
  return {
    game,
    start,
    ...(mapId === undefined || cell === undefined ? {} : { mapId, cell }),
    sim: parseSimOptions(root.sim),
    calls,
  };
}

async function readScenarioFile(path: string): Promise<SkillScenario> {
  let body: string;
  try {
    body = await readFile(path, "utf8");
  } catch (error) {
    throw new Error(`读不了技能场景 ${path}：${describeError(error)}`, { cause: error });
  }
  let parsed: unknown;
  try {
    parsed = JSON.parse(body) as unknown;
  } catch (error) {
    throw new Error(`读不懂技能场景 ${path} 的 JSON：${describeError(error)}`, { cause: error });
  }
  return parseSkillScenario(parsed, path);
}

async function loadRuntime(
  game: string,
  wantGraph: boolean,
  env: NodeJS.ProcessEnv,
): Promise<{ readonly data: GameData; readonly graph: FlagGraph | null }> {
  const data = await loadGameData(game, { env });
  if (!wantGraph) return { data, graph: null };
  try {
    return { data, graph: await loadFlagGraph(game, env) };
  } catch (error) {
    if (isMissingFile(error)) return { data, graph: null };
    throw error;
  }
}

async function loadSnapshotState(path: string, game: string): Promise<GameState> {
  let body: string;
  try {
    body = await readFile(path, "utf8");
  } catch (error) {
    if (isMissingFile(error)) {
      throw new Error(`找不到技能场景的起始终局快照 ${path}`, { cause: error });
    }
    throw new Error(`读不了技能场景的起始终局快照 ${path}：${describeError(error)}`, {
      cause: error,
    });
  }
  let parsed: unknown;
  try {
    parsed = JSON.parse(body) as unknown;
  } catch (error) {
    throw new Error(`读不懂终局快照 ${path} 的 JSON：${describeError(error)}`, { cause: error });
  }
  if (!isRecord(parsed)) throw new Error(`终局快照 ${path} 不是 JSON 对象`);
  if (parsed.version !== 1) throw new Error(`终局快照 ${path} 的 version 不是 1`);
  if (parsed.game !== game) {
    throw new Error(`终局快照 ${path} 属于 ${String(parsed.game)}，不是 ${game}`);
  }
  const state = parsed.state;
  if (!isRecord(state)) throw new Error(`终局快照 ${path} 没有 state 对象`);
  if (!isRecord(state.position)) throw new Error(`终局快照 ${path} 没有 position`);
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
    const entry = state[key];
    if (entry !== undefined && !Array.isArray(entry)) {
      throw new Error(`终局快照 ${path} 的 state.${key} 不是数组`);
    }
  }
  try {
    return new GameState(state as unknown as GameStateInit);
  } catch (error) {
    throw new Error(`终局快照 ${path} 用不了：${describeError(error)}`, { cause: error });
  }
}

function cloneValue<T>(value: T): T {
  return structuredClone(value);
}

function recordingIO(io: GameIO, calls: Record<string, unknown>[]): GameIO {
  return {
    send: async (op: string, fields: Fields = {}, waitMs?: number): Promise<Reply> => {
      const entry: Record<string, unknown> = {
        kind: "send",
        op,
        fields: cloneValue(fields),
        ...(waitMs === undefined ? {} : { waitMs }),
      };
      try {
        const reply = await io.send(op, fields, waitMs);
        calls.push({ ...entry, reply: cloneValue(reply) });
        return reply;
      } catch (error) {
        calls.push({ ...entry, error: describeError(error) });
        throw error;
      }
    },
    query: async (query: string, fields?: Fields): Promise<Reply> => {
      const entry: Record<string, unknown> = {
        kind: "query",
        query,
        ...(fields === undefined ? {} : { fields: cloneValue(fields) }),
      };
      try {
        const reply = fields === undefined ? await io.query(query) : await io.query(query, fields);
        calls.push({ ...entry, reply: cloneValue(reply) });
        return reply;
      } catch (error) {
        calls.push({ ...entry, error: describeError(error) });
        throw error;
      }
    },
    runPs: async (script: string): Promise<string> => {
      try {
        const output = await io.runPs(script);
        calls.push({ kind: "runPs", script, reply: output });
        return output;
      } catch (error) {
        calls.push({ kind: "runPs", script, error: describeError(error) });
        throw error;
      }
    },
    sleep: async (ms: number): Promise<void> => {
      calls.push({ kind: "sleep", ms });
      await io.sleep(ms);
    },
    now: () => io.now(),
  };
}

const INTERACTION_KINDS: readonly InteractionKind[] = [
  "chest",
  "hiddenItem",
  "npc",
  "event",
  "mechanism",
  "restorePoint",
  "savePoint",
  "shop",
  "trigger",
];

function parseInteractionTarget(value: unknown, label: string): InteractionTarget {
  const body = requireRecord(value, label);
  const kind = requireString(body.kind, `${label}.kind`);
  if (!(INTERACTION_KINDS as readonly string[]).includes(kind)) {
    throw new Error(`${label}.kind「${kind}」不是已知交互对象类型`);
  }
  const mapId = requireInteger(body.mapId, `${label}.mapId`);
  const cell = requireCell(body.cell, `${label}.cell`);
  const entityId =
    body.entityId === null ? null : optionalInteger(body.entityId, `${label}.entityId`);
  const flagId = body.flagId === null ? null : optionalInteger(body.flagId, `${label}.flagId`);
  const name = body.name === null ? null : optionalString(body.name, `${label}.name`);
  const content = body.content === null ? null : optionalString(body.content, `${label}.content`);
  const direction =
    body.acceptActionDirection === null
      ? null
      : optionalInteger(body.acceptActionDirection, `${label}.acceptActionDirection`);
  return {
    kind: kind as InteractionKind,
    mapId,
    cell,
    ...(entityId === undefined ? {} : { entityId }),
    ...(flagId === undefined ? {} : { flagId }),
    ...(name === undefined ? {} : { name }),
    ...(content === undefined ? {} : { content }),
    ...(direction === undefined ? {} : { acceptActionDirection: direction }),
  };
}

function parseInnTarget(value: unknown, label: string): InnTarget {
  const body = requireRecord(value, label);
  const mapId = requireInteger(body.mapId, `${label}.mapId`);
  const cell = requireCell(body.cell, `${label}.cell`);
  const entityId =
    body.entityId === null ? null : optionalInteger(body.entityId, `${label}.entityId`);
  const name = body.name === null ? null : optionalString(body.name, `${label}.name`);
  const choice = optionalStringOrNumber(body.choice, `${label}.choice`);
  return {
    mapId,
    cell,
    ...(entityId === undefined ? {} : { entityId }),
    ...(name === undefined ? {} : { name }),
    ...(choice === undefined ? {} : { choice }),
  };
}

function parsePointTarget(value: unknown, label: string): RecoveryPointTarget {
  const body = requireRecord(value, label);
  const kind = requireString(body.kind, `${label}.kind`);
  if (kind !== "save" && kind !== "restore") {
    throw new Error(`${label}.kind 要是 save 或 restore`);
  }
  if (kind === "save") {
    const mapId = requireInteger(body.mapId, `${label}.mapId`);
    const cell = requireCell(body.cell, `${label}.cell`);
    const name = body.name === null ? null : optionalString(body.name, `${label}.name`);
    return { kind, mapId, cell, ...(name === undefined ? {} : { name }) };
  }
  const mapId = requireInteger(body.mapId, `${label}.mapId`);
  const cell = requireCell(body.cell, `${label}.cell`);
  const entityId =
    body.entityId === null ? null : optionalInteger(body.entityId, `${label}.entityId`);
  const name = body.name === null ? null : optionalString(body.name, `${label}.name`);
  const choice = optionalStringOrNumber(body.choice, `${label}.choice`);
  return {
    kind,
    mapId,
    cell,
    ...(entityId === undefined ? {} : { entityId }),
    ...(name === undefined ? {} : { name }),
    ...(choice === undefined ? {} : { choice }),
  };
}

function parseRestTarget(value: unknown, label: string): RestTarget {
  const body = requireRecord(value, label);
  const kind = requireString(body.kind, `${label}.kind`);
  if (kind === "inn") {
    return { kind: "inn", ...parseInnTarget(body, label) };
  }
  if (kind === "save" || kind === "restore") return parsePointTarget(body, label);
  throw new Error(`${label}.kind 要是 inn、save 或 restore`);
}

function parseGrindTargets(value: unknown, label: string): GrindTarget[] {
  if (!Array.isArray(value)) throw new Error(`${label} 要是数组`);
  return value.map((entry, index) => {
    const body = requireRecord(entry, `${label}[${index}]`);
    const kind = requireString(body.kind, `${label}[${index}].kind`);
    switch (kind) {
      case "battles": {
        const count = requireInteger(body.count, `${label}[${index}].count`);
        return { kind, count };
      }
      case "level": {
        const level = requireInteger(body.level, `${label}[${index}].level`);
        return { kind, level };
      }
      case "gil": {
        const amount = requireInteger(body.amount, `${label}[${index}].amount`);
        return { kind, amount };
      }
      case "bestiary": {
        if (!Array.isArray(body.monsterIds)) {
          throw new Error(`${label}[${index}].monsterIds 要是整数数组`);
        }
        return {
          kind,
          monsterIds: body.monsterIds.map((item, at) =>
            requireInteger(item, `${label}[${index}].monsterIds[${at}]`),
          ),
        };
      }
      case "blueMagic": {
        if (!Array.isArray(body.magicIds)) {
          throw new Error(`${label}[${index}].magicIds 要是整数数组`);
        }
        return {
          kind,
          magicIds: body.magicIds.map((item, at) =>
            requireInteger(item, `${label}[${index}].magicIds[${at}]`),
          ),
        };
      }
      default:
        throw new Error(`${label}[${index}].kind「${kind}」不是已知刷级目标`);
    }
  });
}

function parseGrindOptions(value: unknown, label: string): GrindOptions {
  const body = requireRecord(value, label);
  const mapId = requireInteger(body.mapId, `${label}.mapId`);
  const areaId = body.areaId === null ? null : optionalInteger(body.areaId, `${label}.areaId`);
  const maxMinutes = optionalNumber(body.maxMinutes, `${label}.maxMinutes`);
  const maxBattles = optionalInteger(body.maxBattles, `${label}.maxBattles`);
  const maxNoProgressBattles = optionalInteger(
    body.maxNoProgressBattles,
    `${label}.maxNoProgressBattles`,
  );
  const maxBlockedSteps = optionalInteger(body.maxBlockedSteps, `${label}.maxBlockedSteps`);
  const restHpPercent = optionalNumber(body.restHpPercent, `${label}.restHpPercent`);
  const restMpPercent = optionalNumber(body.restMpPercent, `${label}.restMpPercent`);
  const bestiaryDeferBattles = optionalInteger(
    body.bestiaryDeferBattles,
    `${label}.bestiaryDeferBattles`,
  );
  const bestiaryMissableMinutes = optionalNumber(
    body.bestiaryMissableMinutes,
    `${label}.bestiaryMissableMinutes`,
  );
  let inn: InnPoint | null | undefined;
  if (body.inn === null) inn = null;
  else if (body.inn !== undefined) inn = parseRestTarget(body.inn, `${label}.inn`) as InnPoint;
  let missableMonsterIds: number[] | undefined;
  if (body.missableMonsterIds !== undefined) {
    if (!Array.isArray(body.missableMonsterIds)) {
      throw new Error(`${label}.missableMonsterIds 要是整数数组`);
    }
    missableMonsterIds = body.missableMonsterIds.map((item, at) =>
      requireInteger(item, `${label}.missableMonsterIds[${at}]`),
    );
  }
  return {
    mapId,
    ...(areaId === undefined ? {} : { areaId }),
    targets: parseGrindTargets(body.targets, `${label}.targets`),
    ...(maxMinutes === undefined ? {} : { maxMinutes }),
    ...(maxBattles === undefined ? {} : { maxBattles }),
    ...(maxNoProgressBattles === undefined ? {} : { maxNoProgressBattles }),
    ...(maxBlockedSteps === undefined ? {} : { maxBlockedSteps }),
    ...(restHpPercent === undefined ? {} : { restHpPercent }),
    ...(restMpPercent === undefined ? {} : { restMpPercent }),
    ...(inn === undefined ? {} : { inn }),
    ...(bestiaryDeferBattles === undefined ? {} : { bestiaryDeferBattles }),
    ...(bestiaryMissableMinutes === undefined ? {} : { bestiaryMissableMinutes }),
    ...(missableMonsterIds === undefined ? {} : { missableMonsterIds }),
  };
}

interface SkillContext {
  readonly io: GameIO;
  readonly data: GameData;
  readonly graph: FlagGraph | null;
  readonly scriptEdges: readonly ScriptMapEdge[];
  readonly game: string;
}

function travelOptions(value: unknown, label: string, context: SkillContext): TravelOptions {
  return mergeOptions(value, label, {
    data: context.data,
    scriptEdges: context.scriptEdges,
  });
}

async function invokeSkill(
  skill: SupportedSkill,
  args: Record<string, unknown>,
  context: SkillContext,
): Promise<unknown> {
  const { io, data, graph } = context;
  switch (skill) {
    case "navigate": {
      const goal = requireCell(args.goal, "navigate.args.goal");
      const leaveBattleOpen = optionalBoolean(
        args.leaveBattleOpen,
        "navigate.args.leaveBattleOpen",
      );
      const base: NavigateOptions = {
        data,
        ...(leaveBattleOpen === true
          ? {
              fight: () =>
                Promise.resolve({ ok: false, detail: "场景把战斗留在画面上,交给下一步" }),
            }
          : {}),
      };
      const options = mergeOptions(args.options, "navigate.args.options", base);
      return await navigate(io, goal, options);
    }
    case "travelToMap": {
      const mapId = requireInteger(args.mapId, "travelToMap.args.mapId");
      const options = travelOptions(args.options, "travelToMap.args.options", context);
      return await travelToMap(io, mapId, options);
    }
    case "travelToCell": {
      const goal = requireCell(args.goal, "travelToCell.args.goal");
      const options = travelOptions(args.options, "travelToCell.args.options", context);
      return await travelToCell(io, goal, options);
    }
    case "detourToCell": {
      const goal = requireCell(args.goal, "detourToCell.args.goal");
      const options = travelOptions(args.options, "detourToCell.args.options", context);
      return await detourToCell(io, goal, options);
    }
    case "walkToTerrain": {
      const goal = requireCell(args.goal, "walkToTerrain.args.goal");
      const options = travelOptions(args.options, "walkToTerrain.args.options", context);
      return await walkToTerrain(io, goal, options, createMoveSession(), () => undefined);
    }
    case "ensureEntryTransport": {
      const mapId = requireInteger(args.mapId, "ensureEntryTransport.args.mapId");
      const cell = requireCell(args.cell, "ensureEntryTransport.args.cell");
      const options = travelOptions(args.options, "ensureEntryTransport.args.options", context);
      return await ensureEntryTransport(
        io,
        options,
        createMoveSession(),
        () => undefined,
        mapId,
        cell,
      );
    }
    case "readPosition":
      return await readPosition(
        io,
        mergeOptions<ReadPositionOptions>(args, "readPosition.args", {}),
      );
    case "interactAt": {
      const target = parseInteractionTarget(args.target, "interactAt.args.target");
      const base: Parameters<typeof interactAt>[2] = { data };
      const options = mergeOptions(args.options, "interactAt.args.options", base);
      return await interactAt(io, target, options);
    }
    case "advanceStory":
      return await advanceStory(
        io,
        mergeOptions<AdvanceStoryOptions>(args, "advanceStory.args", {}),
      );
    case "chooseOption": {
      const option = optionalStringOrNumber(args.option, "chooseOption.args.option");
      if (option === undefined) throw new Error("chooseOption.args.option 不能为空");
      return await chooseOption(io, option);
    }
    case "readScene":
      return await readScene(io);
    case "regular": {
      const flee = optionalBoolean(args.flee, "regular.args.flee");
      const slot = optionalInteger(args.slot, "regular.args.slot");
      const hooks: BattleHooks = {};
      return await regular(
        io,
        hooks,
        () => undefined,
        slot ?? 20,
        flee === undefined ? {} : { flee },
      );
    }
    case "fight": {
      const plan = args.plan === undefined ? {} : args.plan;
      const timeout = optionalNumber(args.timeout, "fight.args.timeout") ?? 300;
      return await fight(io, plan, timeout, () => undefined, null, {});
    }
    case "healParty":
      return await healParty(io, mergeOptions<HealPartyOptions>(args, "healParty.args", {}));
    case "sleepAtInn": {
      const target = parseInnTarget(args.target, "sleepAtInn.args.target");
      const base: SleepAtInnOptions = { data };
      const options = mergeOptions(args.options, "sleepAtInn.args.options", base);
      return await sleepAtInn(io, target, options);
    }
    case "usePoint": {
      const target = parsePointTarget(args.target, "usePoint.args.target");
      const base: UsePointOptions = { data, graph };
      const options = mergeOptions(args.options, "usePoint.args.options", base);
      return await usePoint(io, target, options);
    }
    case "restAt": {
      const target = parseRestTarget(args.target, "restAt.args.target");
      const base: RestAtOptions = { data, graph };
      const options = mergeOptions(args.options, "restAt.args.options", base);
      return await restAt(io, target, options);
    }
    case "buy": {
      const product = requireString(args.product, "buy.args.product");
      const count = optionalInteger(args.count, "buy.args.count") ?? 1;
      return await buy(io, product, count);
    }
    case "changeJob": {
      const member = requireString(args.member, "changeJob.args.member");
      const job = requireString(args.job, "changeJob.args.job");
      return await changeJob(io, member, job);
    }
    case "optimizeEquipment":
      return await optimizeEquipment(io);
    case "leaveMenu":
      return await leaveMenu(io);
    case "saveGame": {
      const timerMinSeconds = optionalNumber(args.timerMinSeconds, "saveGame.args.timerMinSeconds");
      return timerMinSeconds === undefined
        ? await saveGame(io)
        : await saveGame(io, timerMinSeconds);
    }
    case "grind": {
      const options = parseGrindOptions(args.options, "grind.args.options");
      return await grind(io, options, { data });
    }
  }
}

/** Resolve a scenario `start` path: explicit `../...` is relative to the repo root, else <deps>. */
function resolveStartPath(start: string, env: NodeJS.ProcessEnv): string {
  if (isAbsolute(start)) return start;
  if (start.startsWith("../")) return resolve(REPO, start);
  return resolve(depsDir(env), start);
}

export async function runSkillScenario(
  scenarioFile: string,
  env: NodeJS.ProcessEnv = process.env,
): Promise<SkillRunOutput> {
  const scenario = await readScenarioFile(scenarioFile);
  const { data, graph } = await loadRuntime(scenario.game, scenario.sim.flagGraph, env);
  const scriptEdges = graph === null ? [] : scriptMapEdges(graph, data.maps).edges;
  const startState =
    scenario.start === "new"
      ? undefined
      : await loadSnapshotState(resolveStartPath(scenario.start, env), scenario.game);
  const opened = await openSimGame({
    game: scenario.game,
    data,
    graph,
    ...(startState === undefined ? {} : { state: startState }),
    ...(scenario.mapId === undefined || scenario.cell === undefined
      ? {}
      : { start: { mapId: scenario.mapId, cell: scenario.cell } }),
    millisecondsPerCell: scenario.sim.millisecondsPerCell,
    seed: scenario.sim.seed,
    ...(scenario.sim.encounters === undefined ? {} : { encounters: scenario.sim.encounters }),
    env,
  });
  const context: SkillContext = {
    io: opened.io,
    data,
    graph,
    scriptEdges,
    game: scenario.game,
  };
  const steps: SkillRunStep[] = [];
  for (const [index, call] of scenario.calls.entries()) {
    const calls: Record<string, unknown>[] = [];
    const io = recordingIO(opened.io, calls);
    try {
      const result = await invokeSkill(call.skill, call.args, { ...context, io });
      steps.push({
        step: index,
        skill: call.skill,
        result: result === undefined ? null : cloneValue(result),
        calls,
      });
    } catch (error) {
      steps.push({
        step: index,
        skill: call.skill,
        error: describeError(error),
        calls,
      });
    }
  }
  return { steps, state: opened.state.snapshot() };
}

/** Dump one skill scenario result in canonical parity JSON. */
export async function dumpParitySkillRun(
  scenarioFile: string,
  env: NodeJS.ProcessEnv = process.env,
): Promise<string> {
  return canonicalJson(await runSkillScenario(scenarioFile, env));
}
