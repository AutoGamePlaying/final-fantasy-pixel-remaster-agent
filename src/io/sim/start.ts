/**
 * New-game state for the offline fake game (docs/migration-plan.md §2 principle 1, §4 and §6 M4).
 * Values the public data API can answer are derived from data: world arrival points, map/area
 * existence, character growth and item ids. Values the exports do not expose (initialize_data.csv
 * and the opening script chain) live in the uncommitted `<deps>/sim/<game>-start.json`, with one
 * source note per block. Party rows carry character ids so later battles can use the export. A
 * missing file is a Chinese
 * error that says which file and how to provide it.
 */

import { readFile } from "node:fs/promises";
import { join } from "node:path";
import {
  FACINGS,
  VEHICLE_KINDS,
  type CellTuple,
  type ChestFlag,
  type Facing,
  type FlagEntry,
  type ItemStack,
  type PartyMemberState,
  type VehicleState,
} from "./types.ts";
import { GameState } from "./state.ts";
import { GameRepository, type WorldPointQuery } from "./repository.ts";
import {
  describeError,
  depsDir,
  isMissingFile,
  isRecord,
  list,
  num,
  text,
} from "../../shared/index.ts";
import { loadGameData, mapLayerAt, type GameData } from "../../data/index.ts";

export interface LoadStartStateOptions {
  readonly data?: GameData;
  readonly env?: NodeJS.ProcessEnv;
  readonly signal?: AbortSignal;
}

interface ParsedPosition {
  readonly mapId: number;
  readonly arrivalPoint: number | undefined;
  readonly cell: CellTuple | undefined;
  readonly layer: number | null | undefined;
  readonly facing: Facing;
}

interface ParsedStart {
  readonly position: ParsedPosition;
  readonly vehicle: VehicleState | null;
  readonly party: readonly PartyMemberState[];
  readonly items: readonly ItemStack[];
  readonly money: number;
  readonly openedChests: readonly ChestFlag[];
  readonly bestiary: readonly number[];
  readonly flags: readonly FlagEntry[];
  readonly triggeredEvents: readonly string[];
  readonly clockMs: number;
}

export function startFilePath(game: string, env: NodeJS.ProcessEnv = process.env): string {
  return join(depsDir(env), "sim", `${game}-start.json`);
}

export async function loadStartState(
  game: string,
  options: LoadStartStateOptions = {},
): Promise<GameState> {
  const path = startFilePath(game, options.env);
  const raw = await readStartJson(path, options.signal);
  const parsed = parseStartFile(raw, game, path);
  const data =
    options.data ?? (await loadGameData(game, { env: options.env, signal: options.signal }));
  if (data.game !== game) {
    throw new Error(`要装载 ${game} 的开局状态，实际数据属于 ${data.game}`);
  }
  const repository = new GameRepository(data, options.env);
  const position = resolvePosition(parsed.position, repository);
  const vehicle = resolveVehicle(parsed.vehicle, repository);
  for (const item of parsed.items) {
    if (!data.items.some((row) => row.id === item.itemId)) {
      throw new Error(`${path} 的背包里有不存在的道具 ${item.itemId}`);
    }
  }
  return new GameState({
    position,
    scene: "free",
    vehicle,
    party: parsed.party,
    items: parsed.items,
    money: parsed.money,
    openedChests: parsed.openedChests,
    bestiary: parsed.bestiary,
    flags: parsed.flags,
    triggeredEvents: parsed.triggeredEvents,
    clockMs: parsed.clockMs,
  });
}

async function readStartJson(path: string, signal: AbortSignal | undefined): Promise<unknown> {
  let body: string;
  try {
    body = await readFile(path, { encoding: "utf8", signal });
  } catch (error) {
    signal?.throwIfAborted();
    if (isMissingFile(error)) {
      throw new Error(
        `找不到开局状态文件 ${path}；先新开一局游戏，把起点、队伍初值和来源写进这个文件。`,
        { cause: error },
      );
    }
    throw new Error(`读不了开局状态文件 ${path}：${describeError(error)}`, {
      cause: error,
    });
  }
  try {
    return JSON.parse(body) as unknown;
  } catch (error) {
    throw new Error(`读不懂开局状态文件 ${path} 的 JSON：${describeError(error)}`, {
      cause: error,
    });
  }
}

function parseStartFile(value: unknown, game: string, path: string): ParsedStart {
  const root = asRecord(value, `${path} 的顶层`);
  if (text(root.game) !== game) {
    throw new Error(`${path} 的 game 不是 ${game}，而是 ${text(root.game) ?? "（空）"}`);
  }
  const sources = asRecord(root.sources, `${path} 的 sources`);
  const positionBody = asRecord(root.position, `${path} 的 position`);
  const position: ParsedPosition = {
    mapId: integerField(positionBody, "mapId", `${path} 的 position`),
    arrivalPoint: optionalIntegerField(positionBody, "arrivalPoint", `${path} 的 position`),
    cell: optionalCellField(positionBody, "cell", `${path} 的 position`),
    layer: optionalLayerField(positionBody, "layer", `${path} 的 position`),
    facing: parseFacing(positionBody.facing, `${path} 的 position.facing`),
  };
  if (position.arrivalPoint === undefined && position.cell === undefined) {
    throw new Error(`${path} 的 position 需要 arrivalPoint 或 cell 至少一个`);
  }
  requireSource(sources, "position", path);
  const vehicle = root.vehicle === undefined ? null : parseVehicle(root.vehicle, path);
  if (vehicle !== null) requireSource(sources, "vehicle", path);
  const party = parseParty(root.party, path);
  requireSource(sources, "party", path);
  const items = parseItems(root.inventory, path);
  requireSource(sources, "inventory", path);
  const money = optionalInteger(root.gil ?? root.money, `${path} 的 gil`, 0);
  if (money < 0) throw new Error(`${path} 的 gil 不能为负数`);
  requireSource(sources, "gil", path);
  const flags = parseFlags(root.flags, path);
  requireSource(sources, "flags", path);
  const openedChests = parseChests(root.openedChests, path);
  if (root.openedChests !== undefined) requireSource(sources, "openedChests", path);
  const bestiary = parseNumbers(root.bestiary, `${path} 的 bestiary`);
  if (root.bestiary !== undefined) requireSource(sources, "bestiary", path);
  const triggeredEvents = parseStrings(root.triggeredEvents, `${path} 的 triggeredEvents`);
  if (root.triggeredEvents !== undefined) requireSource(sources, "triggeredEvents", path);
  const clockMs = optionalInteger(root.clockMs, `${path} 的 clockMs`, 0);
  if (clockMs < 0) throw new Error(`${path} 的 clockMs 不能为负数`);
  if (root.clockMs !== undefined) requireSource(sources, "clockMs", path);
  return {
    position,
    vehicle,
    party,
    items,
    money,
    openedChests,
    bestiary,
    flags,
    triggeredEvents,
    clockMs,
  };
}

function parseVehicle(value: unknown, path: string): VehicleState {
  const body = asRecord(value, `${path} 的 vehicle`);
  const kindText = text(body.kind);
  const kind = VEHICLE_KINDS.find((candidate) => candidate === kindText);
  if (kind === undefined) {
    throw new Error(`${path} 的 vehicle.kind 不是已知交通工具：${kindText ?? "（空）"}`);
  }
  return {
    kind,
    mapId: integerField(body, "mapId", `${path} 的 vehicle`),
    cell: cellField(body, "cell", `${path} 的 vehicle`),
    riding: booleanField(body, "riding", `${path} 的 vehicle`),
  };
}

function parseParty(value: unknown, path: string): PartyMemberState[] {
  const rows = list(value);
  if (rows.length === 0) throw new Error(`${path} 的 party 不能为空`);
  return rows.map((row, index) => {
    const body = asRecord(row, `${path} 的 party[${index}]`);
    const characterId = optionalIntegerField(body, "characterId", `${path} 的 party[${index}]`);
    const jobId = optionalIntegerField(body, "jobId", `${path} 的 party[${index}]`);
    const member: PartyMemberState = {
      ...(characterId === undefined ? {} : { characterId }),
      name: nonEmptyText(body.name, `${path} 的 party[${index}].name`),
      ...(jobId === undefined ? {} : { jobId }),
      job: nonEmptyText(body.job, `${path} 的 party[${index}].job`),
      level: integerField(body, "level", `${path} 的 party[${index}]`),
      hp: integerField(body, "hp", `${path} 的 party[${index}]`),
      maxHp: integerField(body, "maxHp", `${path} 的 party[${index}]`),
      mp: integerField(body, "mp", `${path} 的 party[${index}]`),
      maxMp: integerField(body, "maxMp", `${path} 的 party[${index}]`),
      statuses: parseStrings(body.statuses, `${path} 的 party[${index}].statuses`),
      skills: parseStrings(body.skills, `${path} 的 party[${index}].skills`),
      experience: optionalInteger(body.experience, `${path} 的 party[${index}].experience`, 0),
    };
    return member;
  });
}

function parseItems(value: unknown, path: string): ItemStack[] {
  return list(value).map((row, index) => {
    const body = asRecord(row, `${path} 的 inventory[${index}]`);
    const stack: ItemStack = {
      itemId: integerField(body, "itemId", `${path} 的 inventory[${index}]`),
      count: integerField(body, "count", `${path} 的 inventory[${index}]`),
    };
    if (stack.count <= 0) throw new Error(`${path} 的 inventory[${index}].count 必须大于 0`);
    return stack;
  });
}

function parseFlags(value: unknown, path: string): FlagEntry[] {
  return list(value).map((row, index) => {
    const body = asRecord(row, `${path} 的 flags[${index}]`);
    return {
      kind: nonEmptyText(body.kind, `${path} 的 flags[${index}].kind`),
      index: integerField(body, "index", `${path} 的 flags[${index}]`),
      value: integerField(body, "value", `${path} 的 flags[${index}]`),
    };
  });
}

function parseChests(value: unknown, path: string): ChestFlag[] {
  return list(value).map((row, index) => {
    const body = asRecord(row, `${path} 的 openedChests[${index}]`);
    return {
      mapId: integerField(body, "mapId", `${path} 的 openedChests[${index}]`),
      flagId: integerField(body, "flagId", `${path} 的 openedChests[${index}]`),
    };
  });
}

function parseNumbers(value: unknown, path: string): number[] {
  if (value === undefined) return [];
  return list(value).map((item, index) => {
    const number = num(item);
    if (number === undefined || !Number.isInteger(number)) {
      throw new Error(`${path}[${index}] 不是整数`);
    }
    return number;
  });
}

function parseStrings(value: unknown, path: string): string[] {
  if (value === undefined) return [];
  return list(value).map((item, index) => {
    if (typeof item !== "string") throw new Error(`${path}[${index}] 不是字符串`);
    return item;
  });
}

function resolvePosition(
  position: ParsedPosition,
  repository: GameRepository,
): {
  readonly mapId: number;
  readonly cell: CellTuple;
  readonly layer: number | null;
  readonly facing: Facing;
} {
  const map = repository.map(position.mapId);
  if (map === null) throw new Error(`开局位置的地图 ${position.mapId} 不在游戏数据里`);
  let cell = position.cell;
  if (position.arrivalPoint !== undefined) {
    const point: WorldPointQuery = repository.worldPoint(position.mapId, position.arrivalPoint);
    if (point.cell === null) throw new Error(`开局到达点解析失败：${point.reason ?? "没有落点"}`);
    if (cell !== undefined && !sameCell(cell, point.cell)) {
      throw new Error(
        `开局位置同时写了 cell (${cell[0]},${cell[1]}) 和到达点 ` +
          `${position.arrivalPoint}（落点 (${point.cell[0]},${point.cell[1]})），两者不一致`,
      );
    }
    cell = point.cell;
  }
  if (cell === undefined) throw new Error(`开局位置的地图 ${position.mapId} 没有格子`);
  let layer = position.layer;
  if (layer === undefined) layer = map.world !== undefined ? 0 : mapLayerAt(map, cell);
  if (layer === null && map.collision.length > 0) {
    throw new Error(`开局位置 (${cell[0]},${cell[1]}) 在带碰撞的地图 ${position.mapId} 上没有层`);
  }
  return { mapId: position.mapId, cell, layer, facing: position.facing };
}

function resolveVehicle(
  vehicle: VehicleState | null,
  repository: GameRepository,
): VehicleState | null {
  if (vehicle === null) return null;
  if (repository.map(vehicle.mapId) === null) {
    throw new Error(`开局交通工具的地图 ${vehicle.mapId} 不在游戏数据里`);
  }
  return vehicle;
}

function requireSource(sources: Record<string, unknown>, key: string, path: string): void {
  const value = sources[key];
  if (typeof value !== "string" || value.trim() === "") {
    throw new Error(`${path} 的 sources.${key} 必须写明这个值的来源`);
  }
}

function sameCell(left: CellTuple, right: CellTuple): boolean {
  return left[0] === right[0] && left[1] === right[1];
}

function asRecord(value: unknown, label: string): Record<string, unknown> {
  if (!isRecord(value)) throw new Error(`${label} 不是对象`);
  return value;
}

function integerField(body: Record<string, unknown>, key: string, path: string): number {
  const value = num(body[key]);
  if (value === undefined || !Number.isInteger(value)) {
    throw new Error(`${path}.${key} 不是整数`);
  }
  return value;
}

function optionalIntegerField(
  body: Record<string, unknown>,
  key: string,
  path: string,
): number | undefined {
  if (body[key] === undefined) return undefined;
  return integerField(body, key, path);
}

function optionalInteger(value: unknown, path: string, fallback: number): number {
  if (value === undefined) return fallback;
  const number = num(value);
  if (number === undefined || !Number.isInteger(number)) throw new Error(`${path} 不是整数`);
  return number;
}

function optionalCellField(
  body: Record<string, unknown>,
  key: string,
  path: string,
): CellTuple | undefined {
  if (body[key] === undefined) return undefined;
  return cellField(body, key, path);
}

function cellField(body: Record<string, unknown>, key: string, path: string): CellTuple {
  const value = body[key];
  if (
    !Array.isArray(value) ||
    value.length < 2 ||
    typeof value[0] !== "number" ||
    typeof value[1] !== "number" ||
    !Number.isInteger(value[0]) ||
    !Number.isInteger(value[1])
  ) {
    throw new Error(`${path}.${key} 不是 [x, y] 整数格`);
  }
  return [value[0], value[1]];
}

function optionalLayerField(
  body: Record<string, unknown>,
  key: string,
  path: string,
): number | null | undefined {
  if (body[key] === undefined) return undefined;
  if (body[key] === null) return null;
  const value = num(body[key]);
  if (value === undefined || !Number.isInteger(value) || value < 0) {
    throw new Error(`${path}.${key} 不是非负整数或 null`);
  }
  return value;
}

function booleanField(body: Record<string, unknown>, key: string, path: string): boolean {
  const value = body[key];
  if (typeof value !== "boolean") throw new Error(`${path}.${key} 不是布尔值`);
  return value;
}

function nonEmptyText(value: unknown, path: string): string {
  const result = text(value);
  if (result === undefined || result.trim() === "") throw new Error(`${path} 不是非空字符串`);
  return result;
}

function parseFacing(value: unknown, path: string): Facing {
  const result = text(value);
  const facing = FACINGS.find((candidate) => candidate === result);
  if (facing === undefined) throw new Error(`${path} 不是 Up/Right/Down/Left`);
  return facing;
}
