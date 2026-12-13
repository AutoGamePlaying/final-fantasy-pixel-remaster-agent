/**
 * Script discovery for one title: disk sc_*.json files plus base64 map[].script[].inline entries.
 * Results retain duplicate names and source locations; no game data is written (migration plan §6 M2b).
 */

import { readdir, readFile } from "node:fs/promises";
import { basename, join, relative, sep } from "node:path";
import { isRecord } from "../../shared/index.ts";
import { verifyGameExport } from "../export/index.ts";

export interface ScriptFile {
  readonly name: string;
  /** File basename and JSON `Name` may differ; both resolve to the same script. */
  readonly aliases: readonly string[];
  readonly source: "disk" | "inline";
  readonly location: string;
  readonly value: unknown;
}

export interface ScriptFileIndex {
  readonly files: readonly ScriptFile[];
  /** Keys are lower-case names; every same-named source is retained. */
  readonly byName: ReadonlyMap<string, readonly ScriptFile[]>;
}

export async function loadScripts(
  game: string,
  env: NodeJS.ProcessEnv = process.env,
): Promise<ScriptFileIndex> {
  const { directory } = await verifyGameExport(game, { env });
  return loadScriptsFromRoot(directory);
}

export async function loadScriptsFromRoot(filesRoot: string): Promise<ScriptFileIndex> {
  const mapRoot = join(filesRoot, "Res", "Map");
  const paths = await collectJsonFiles(mapRoot, mapRoot);
  const files: ScriptFile[] = [];
  for (const path of paths) {
    if (basename(path).startsWith("sc_")) {
      const location = portablePath(relative(filesRoot, path));
      const name = basename(path, ".json");
      files.push({
        name,
        aliases: [name],
        source: "disk",
        location,
        value: await readJson(path, `磁盘脚本 ${location}`),
      });
    } else if (
      basename(path) === "package.json" &&
      relative(mapRoot, path).split(sep).length === 2
    ) {
      files.push(...(await readPackageScripts(path, filesRoot)));
    }
  }
  const named = files.map((file) => {
    const name = scriptName(file.value, file.name);
    const aliases = [...new Set([...file.aliases, name])];
    return name === file.name && aliases.length === file.aliases.length
      ? file
      : { ...file, name, aliases };
  });
  const ordered = named.sort((left, right) => left.location.localeCompare(right.location));
  const byName = new Map<string, ScriptFile[]>();
  for (const file of ordered) {
    for (const alias of file.aliases) {
      const key = alias.toLowerCase();
      const group = byName.get(key) ?? [];
      if (!group.some((candidate) => candidate.location === file.location)) group.push(file);
      byName.set(key, group);
    }
  }
  return { files: ordered, byName };
}

async function collectJsonFiles(root: string, directory: string): Promise<string[]> {
  let entries;
  try {
    entries = await readdir(directory, { withFileTypes: true });
  } catch (error) {
    throw new Error(`读取脚本目录 ${directory} 失败：${errorMessage(error)}`, { cause: error });
  }
  const nested = await Promise.all(
    entries.map(async (entry): Promise<string[]> => {
      const path = join(directory, entry.name);
      if (entry.isDirectory()) return collectJsonFiles(root, path);
      return entry.isFile() && entry.name.endsWith(".json") ? [path] : [];
    }),
  );
  return nested.flat().sort();
}

async function readPackageScripts(path: string, filesRoot: string): Promise<ScriptFile[]> {
  const location = portablePath(relative(filesRoot, path));
  const value = await readJson(path, `地图包 ${location}`);
  if (!isRecord(value)) throw new Error(`地图包 ${location} 格式错误：顶层必须是对象`);
  if (value.map !== undefined && !Array.isArray(value.map)) {
    throw new Error(`地图包 ${location} 格式错误：map 必须是数组`);
  }
  const files: ScriptFile[] = [];
  for (const [mapIndex, mapEntry] of (value.map ?? []).entries()) {
    if (!isRecord(mapEntry) || (mapEntry.script !== undefined && !Array.isArray(mapEntry.script))) {
      throw new Error(`地图包 ${location} 的 map[${mapIndex}] 格式错误`);
    }
    const mapName = typeof mapEntry.name === "string" ? mapEntry.name : `map[${mapIndex}]`;
    for (const [scriptIndex, script] of (mapEntry.script ?? []).entries()) {
      if (!isRecord(script)) {
        throw new Error(`地图包 ${location} 的 ${mapName}.script[${scriptIndex}] 必须是对象`);
      }
      if (script.inline === undefined || script.inline === null || script.inline === "") continue;
      if (typeof script.inline !== "string") {
        throw new Error(
          `地图包 ${location} 的 ${mapName}.script[${scriptIndex}].inline 必须是字符串`,
        );
      }
      const name =
        typeof script.name === "string" && script.name !== ""
          ? script.name
          : `inline_${mapIndex}_${scriptIndex}`;
      const scriptLocation = `${location}:${mapName}:${name}`;
      files.push({
        name,
        aliases: [name],
        source: "inline",
        location: scriptLocation,
        value: parseJson(decodeBase64(script.inline, scriptLocation), `内嵌脚本 ${scriptLocation}`),
      });
    }
  }
  return files;
}

function decodeBase64(value: string, location: string): string {
  const compact = value.replace(/\s/g, "");
  if (
    compact.length % 4 !== 0 ||
    !/^(?:[A-Za-z0-9+/]{4})*(?:[A-Za-z0-9+/]{2}==|[A-Za-z0-9+/]{3}=)?$/.test(compact)
  ) {
    throw new Error(`内嵌脚本 ${location} 的 inline 不是有效 base64`);
  }
  return Buffer.from(compact, "base64").toString("utf8");
}

async function readJson(path: string, context: string): Promise<unknown> {
  let source: string;
  try {
    source = await readFile(path, "utf8");
  } catch (error) {
    throw new Error(`读取${context}失败：${errorMessage(error)}`, { cause: error });
  }
  return parseJson(source, context);
}

function parseJson(source: string, context: string): unknown {
  try {
    return JSON.parse(source) as unknown;
  } catch (error) {
    throw new Error(`解析${context}的 JSON 失败：${errorMessage(error)}`, { cause: error });
  }
}

function scriptName(value: unknown, fallback: string): string {
  if (isRecord(value) && typeof value.Name === "string" && value.Name !== "") return value.Name;
  return fallback;
}

function portablePath(path: string): string {
  return path.split(sep).join("/");
}

function errorMessage(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}
