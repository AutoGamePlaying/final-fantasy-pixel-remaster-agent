/**
 * Load one title's complete offline export and bridge tables for docs/migration-plan.md §3 M2c.
 * Missing or malformed input is an error, never a partially empty repository. Successful loads
 * and concurrent in-flight loads are cached by game for the lifetime of this process.
 */

import { readdir, readFile } from "node:fs/promises";
import { join, resolve } from "node:path";
import {
  describeError,
  gameFilesDir,
  isMissingFile,
  isRecord,
  knowledgeDir,
  list,
  num,
  text,
} from "../../shared/index.ts";
import {
  EMPTY_CHARACTER_EXPORT,
  emptyWorldEncounters,
  mergePartyRewards,
  parseCharacterExport,
  parseGameItems,
  parseGameMapFile,
  parseMonsterParties,
  parseMonsterRewards,
  parseWorldEncounters,
  verifyGameExport,
} from "../export/index.ts";
import type { GameMapFile, MonsterReward, WorldEncounters } from "../export/types.ts";
import { loadNpcDoorOpenersForMaps } from "../script/npc-doors.ts";
import { buildIndexes } from "./indexes.ts";
import {
  parseStaticEncounters,
  parseStaticItems,
  parseStaticMagic,
  parseStaticMaps,
  parseStaticMonsters,
  parseStaticShops,
  parseStaticTreasures,
  type StaticTable,
  type StaticTables,
} from "./static.ts";
import type { GameData, GameDataSummary } from "./types.ts";

export interface LoadGameDataOptions {
  readonly env?: NodeJS.ProcessEnv;
  readonly signal?: AbortSignal;
}

type SourceKind = "export" | "static";

async function readJson(
  path: string,
  game: string,
  source: SourceKind,
  signal: AbortSignal | undefined,
): Promise<unknown> {
  let body: string;
  try {
    body = await readFile(path, { encoding: "utf8", signal });
  } catch (error) {
    signal?.throwIfAborted();
    if (isMissingFile(error)) {
      const remedy =
        source === "export"
          ? "没有导出，先跑 export-game-files"
          : "没有桥插件静态表，先用 export 查询生成 static 表";
      throw new Error(`${game} 缺少游戏数据 ${path}；${remedy}。`, {
        cause: error,
      });
    }
    throw new Error(`读不了 ${game} 的游戏数据 ${path}：${describeError(error)}`, {
      cause: error,
    });
  }
  try {
    return JSON.parse(body) as unknown;
  } catch (error) {
    throw new Error(`读不懂 ${game} 的游戏数据 ${path}：${describeError(error)}`, {
      cause: error,
    });
  }
}

async function readOptionalJson(
  path: string,
  game: string,
  signal: AbortSignal | undefined,
): Promise<unknown> {
  try {
    return await readJson(path, game, "export", signal);
  } catch (error) {
    if (
      isMissingFile(error) ||
      (error instanceof Error && isRecord(error.cause) && error.cause.code === "ENOENT")
    ) {
      return null;
    }
    throw error;
  }
}

function summaryOf(value: unknown, game: string, path: string): GameDataSummary {
  if (!isRecord(value) || text(value.game) !== game || num(value.maps) === undefined) {
    throw new Error(`${game} 的导出摘要 ${path} 缺少正确的 game 或 maps。`);
  }
  return { game, maps: num(value.maps) ?? 0 };
}

async function readExportedMaps(
  filesDir: string,
  game: string,
  signal: AbortSignal | undefined,
): Promise<readonly GameMapFile[]> {
  const mapsDir = join(filesDir, "maps");
  let names: string[];
  try {
    names = await readdir(mapsDir);
  } catch (error) {
    signal?.throwIfAborted();
    if (isMissingFile(error)) {
      throw new Error(`${game} 没有地图导出 ${mapsDir}；没有导出，先跑 export-game-files。`, {
        cause: error,
      });
    }
    throw new Error(`读不了 ${game} 的地图导出目录 ${mapsDir}：${describeError(error)}`, {
      cause: error,
    });
  }
  const files = names
    .filter((name) => name.endsWith(".json"))
    .sort((left, right) => left.localeCompare(right, undefined, { numeric: true }));
  if (files.length === 0) {
    throw new Error(`${game} 的地图导出目录 ${mapsDir} 没有 JSON 文件；先跑 export-game-files。`);
  }
  return await Promise.all(
    files.map(async (name) => {
      const path = join(mapsDir, name);
      const value = await readJson(path, game, "export", signal);
      const map = parseGameMapFile(value);
      if (map === null) throw new Error(`${game} 的地图导出 ${path} 不是有效的地图对象。`);
      return map;
    }),
  );
}

async function readExport(
  home: string,
  game: string,
  signal: AbortSignal | undefined,
): Promise<{
  readonly maps: readonly GameMapFile[];
  readonly items: ReturnType<typeof parseGameItems>;
  readonly characters: ReturnType<typeof parseCharacterExport>;
  readonly summary: GameDataSummary;
  readonly worldEncounters: WorldEncounters;
}> {
  const filesDir = join(home, "files");
  const summaryPath = join(filesDir, "summary.json");
  const itemsPath = join(filesDir, "items.json");
  const [summaryValue, itemsValue, charactersValue, maps, worldValue] = await Promise.all([
    readJson(summaryPath, game, "export", signal),
    readJson(itemsPath, game, "export", signal),
    readOptionalJson(join(filesDir, "characters.json"), game, signal),
    readExportedMaps(filesDir, game, signal),
    readOptionalJson(join(filesDir, "world-encounters.json"), game, signal),
  ]);
  const summary = summaryOf(summaryValue, game, summaryPath);
  if (summary.maps !== maps.length) {
    throw new Error(
      `${game} 的导出摘要有 ${summary.maps} 张地图，实际读到 ${maps.length} 张；请重新跑 export-game-files。`,
    );
  }
  if (!isRecord(itemsValue)) {
    throw new Error(`${game} 的道具导出 ${itemsPath} 不是以 id 为键的 JSON 对象。`);
  }
  let worldEncounters: WorldEncounters;
  try {
    worldEncounters =
      worldValue === null ? emptyWorldEncounters() : parseWorldEncounters(worldValue, game);
  } catch (error) {
    throw new Error(
      `${game} 的世界地图遇敌导出 world-encounters.json 读不懂：${
        error instanceof Error ? error.message : String(error)
      }`,
      { cause: error },
    );
  }
  return {
    maps,
    items: parseGameItems(itemsValue),
    characters:
      charactersValue === null ? EMPTY_CHARACTER_EXPORT : parseCharacterExport(charactersValue),
    summary,
    worldEncounters,
  };
}

async function readStaticRows(
  staticDir: string,
  game: string,
  table: StaticTable,
  signal: AbortSignal | undefined,
): Promise<readonly unknown[]> {
  const path = join(staticDir, `${table}.json`);
  const value = await readJson(path, game, "static", signal);
  if (!isRecord(value) || !Array.isArray(value.rows)) {
    throw new Error(`${game} 的静态表 ${path} 不是带 rows 数组的 JSON 对象。`);
  }
  if (text(value.table) !== table) {
    throw new Error(`${game} 的静态表 ${path} 的 table 字段不是 ${table}。`);
  }
  const fileGame = text(value.game);
  if (fileGame !== undefined && fileGame !== game) {
    throw new Error(`${game} 的静态表 ${path} 实际属于 ${fileGame}。`);
  }
  return list(value.rows);
}

async function readStatic(
  home: string,
  game: string,
  signal: AbortSignal | undefined,
): Promise<StaticTables> {
  const staticDir = join(home, "static");
  const [encounters, items, magic, maps, monsters, shops, treasures] = await Promise.all([
    readStaticRows(staticDir, game, "encounters", signal),
    readStaticRows(staticDir, game, "items", signal),
    readStaticRows(staticDir, game, "magic", signal),
    readStaticRows(staticDir, game, "maps", signal),
    readStaticRows(staticDir, game, "monsters", signal),
    readStaticRows(staticDir, game, "shops", signal),
    readStaticRows(staticDir, game, "treasures", signal),
  ] as const);
  return {
    encounters: parseStaticEncounters(encounters),
    items: parseStaticItems(items),
    magic: parseStaticMagic(magic),
    maps: parseStaticMaps(maps),
    monsters: parseStaticMonsters(monsters),
    shops: parseStaticShops(shops),
    treasures: parseStaticTreasures(treasures),
  };
}

async function readOptionalText(
  path: string,
  label: string,
  signal: AbortSignal | undefined,
): Promise<string | null> {
  try {
    return await readFile(path, { encoding: "utf8", signal });
  } catch (error) {
    signal?.throwIfAborted();
    if (isMissingFile(error)) return null;
    throw new Error(`读不了${label} ${path}：${describeError(error)}`, { cause: error });
  }
}

interface MonsterTables {
  readonly rewards: ReadonlyMap<number, MonsterReward>;
  /** Party id → monster ids; empty when monster_party.csv is absent. */
  readonly parties: ReadonlyMap<number, readonly number[]>;
}

/**
 * `Data/Master/monster.csv` supplies exp/gil/ABP; `monster_party.csv`'s `get_ap` fills ABP
 * when the monster row has none (one battle with a party grants it) and its monster columns
 * supply script-only encounter groups. A missing monster.csv is an error, never an empty table.
 */
async function readMonsterTables(
  game: string,
  env: NodeJS.ProcessEnv | undefined,
  signal: AbortSignal | undefined,
): Promise<MonsterTables> {
  const { directory } = await verifyGameExport(game, { env, signal });
  const master = join(directory, "Data", "Master");
  const path = join(master, "monster.csv");
  let body: string;
  try {
    body = await readFile(path, { encoding: "utf8", signal });
  } catch (error) {
    signal?.throwIfAborted();
    if (isMissingFile(error)) {
      throw new Error(
        `${game} 缺少怪物奖励表 ${path}；请用导出工具 ffpr-export build-db --keep-json 重新导出，或检查 FFPR_GAME_EXPORT。`,
        { cause: error },
      );
    }
    throw new Error(`读不了 ${game} 的怪物奖励表 ${path}：${describeError(error)}`, {
      cause: error,
    });
  }
  const rewards = new Map(parseMonsterRewards(body));
  const partiesText = await readOptionalText(
    join(master, "monster_party.csv"),
    `${game} 的怪物编组表`,
    signal,
  );
  if (partiesText === null) return { rewards, parties: new Map() };
  const parties = parseMonsterParties(partiesText);
  return {
    rewards: mergePartyRewards(rewards, parties),
    parties: new Map(parties.map((party) => [party.id, party.monsterIds])),
  };
}

async function loadUncached(
  game: string,
  env: NodeJS.ProcessEnv | undefined,
  signal: AbortSignal | undefined,
): Promise<GameData> {
  const home = knowledgeDir(game, env);
  // Read the export first: a missing export is the most common setup error and its message must
  // not lose a race with a missing static table.
  const exported = await readExport(home, game, signal);
  const staticTables = await readStatic(home, game, signal);
  const [monsterTables, npcDoorOpeners] = await Promise.all([
    readMonsterTables(game, env, signal),
    verifyGameExport(game, { env, signal }).then(({ directory }) =>
      loadNpcDoorOpenersForMaps(exported.maps, directory, signal),
    ),
  ]);
  return buildIndexes(
    game,
    exported,
    staticTables,
    monsterTables.rewards,
    monsterTables.parties,
    exported.worldEncounters,
    npcDoorOpeners,
  );
}

const GAME_DATA_CACHE = new Map<string, Promise<GameData>>();

export async function loadGameData(
  game: string,
  options: LoadGameDataOptions = {},
): Promise<GameData> {
  options.signal?.throwIfAborted();
  const cacheKey = `${game}\0${resolve(knowledgeDir(game, options.env))}\0${resolve(gameFilesDir(game, options.env))}`;
  const cached = GAME_DATA_CACHE.get(cacheKey);
  if (cached !== undefined) return await cached;
  const loading = loadUncached(game, options.env, options.signal);
  GAME_DATA_CACHE.set(cacheKey, loading);
  try {
    return await loading;
  } catch (error) {
    if (GAME_DATA_CACHE.get(cacheKey) === loading) GAME_DATA_CACHE.delete(cacheKey);
    throw error;
  }
}
