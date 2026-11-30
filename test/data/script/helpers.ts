import { readFile } from "node:fs/promises";
import { join } from "node:path";
import { parseGameMapFile, type GameMapFile } from "../../../src/data/export/index.ts";
import {
  loadScriptsFromRoot,
  parseScript,
  type Script,
  type ScriptFileIndex,
} from "../../../src/data/script/index.ts";

export const FIXTURES = join(import.meta.dirname, "../../fixtures/data/script");

export async function fixtureJson(name: string): Promise<unknown> {
  return JSON.parse(await readFile(join(FIXTURES, `${name}.json`), "utf8")) as unknown;
}

export async function fixtureScript(name: string): Promise<Script> {
  return parseScript(await fixtureJson(name));
}

export async function bindingScripts(): Promise<ScriptFileIndex> {
  return loadScriptsFromRoot(join(FIXTURES, "binding-files"));
}

export async function bindingMaps(): Promise<readonly GameMapFile[]> {
  const value = await fixtureJson("binding-maps");
  if (!Array.isArray(value)) throw new Error("binding-maps.json 必须是数组");
  return value.map((entry, index) => {
    const map = parseGameMapFile(entry);
    if (map === null) throw new Error(`binding-maps.json 第 ${index} 项不是有效地图`);
    return map;
  });
}

export const BINDING_SCRIPT_NAMES: ReadonlyMap<number, string> = new Map([
  [1, "sc_e_first"],
  [2, "sc_e_second"],
  [3, "sc_e_battle"],
  [4, "sc_e_change"],
  [5, "sc_e_dup"],
  [6, "sc_e_layer"],
]);
