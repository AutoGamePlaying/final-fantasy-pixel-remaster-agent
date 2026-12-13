/**
 * Offline loader for the event flag graph. Maps come from the public `data/query` export so this
 * module never re-reads `files/maps`; script.csv and the unpacked script files stay script data.
 */

import { readFile } from "node:fs/promises";
import { join } from "node:path";
import { parseScriptNames, verifyGameExport } from "../export/index.ts";
import { loadGameData } from "../query/index.ts";
import { loadScripts } from "./files.ts";
import { buildFlagGraph, type FlagGraph } from "./graph.ts";
import { scriptMapEdges, type ScriptMapEdges } from "./map-edges.ts";
import { loadNpcDoorOpenersForMaps, type NpcDoorOpener } from "./npc-doors.ts";

export async function loadFlagGraph(
  game: string,
  env: NodeJS.ProcessEnv = process.env,
): Promise<FlagGraph> {
  const { directory } = await verifyGameExport(game, { env });
  const scriptCsvPath = join(directory, "Data", "Master", "script.csv");
  const [data, scriptNames, scripts] = await Promise.all([
    loadGameData(game, { env }),
    readScriptNames(scriptCsvPath),
    loadScripts(game, env),
  ]);
  return buildFlagGraph(data.maps, scripts, scriptNames);
}

/** Flag graph plus exported maps, resolved into script-driven ChangeMap edges. */
export async function loadScriptMapEdges(
  game: string,
  env: NodeJS.ProcessEnv = process.env,
): Promise<ScriptMapEdges> {
  const [graph, data] = await Promise.all([loadFlagGraph(game, env), loadGameData(game, { env })]);
  return scriptMapEdges(graph, data.maps);
}

/** Load NPC-scripted door openers for one title without modifying exported knowledge files. */
export async function loadNpcDoorOpeners(
  game: string,
  env: NodeJS.ProcessEnv = process.env,
  signal?: AbortSignal,
): Promise<readonly NpcDoorOpener[]> {
  const options = { env, ...(signal === undefined ? {} : { signal }) };
  const [data, { directory }] = await Promise.all([
    loadGameData(game, options),
    verifyGameExport(game, options),
  ]);
  return await loadNpcDoorOpenersForMaps(data.maps, directory, signal);
}

async function readScriptNames(path: string): Promise<ReadonlyMap<number, string>> {
  let csv: string;
  try {
    csv = await readFile(path, "utf8");
  } catch (error) {
    throw new Error(`读取脚本主数据 ${path} 失败：${messageOf(error)}`, { cause: error });
  }
  return parseScriptNames(csv);
}

function messageOf(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}
