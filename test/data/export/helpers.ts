import { readFile } from "node:fs/promises";
import { join } from "node:path";
import { isRecord } from "../../../src/shared/index.ts";
import { parseMapCsv, type InlineScript, type MapResource } from "../../../src/data/index.ts";

export const FIXTURE_DEPS = join(import.meta.dirname, "..", "..", "fixtures", "data", "deps");
export const FIXTURE_FILES = join(FIXTURE_DEPS, "ff1", "export");

export async function fixtureJson(path: string): Promise<unknown> {
  return JSON.parse(await readFile(join(FIXTURE_FILES, path), "utf8")) as unknown;
}

export async function fixtureText(path: string): Promise<string> {
  return await readFile(join(FIXTURE_FILES, path), "utf8");
}

export async function fixtureMaps(): Promise<MapResource[]> {
  return parseMapCsv(await fixtureText("Data/Master/map.csv"));
}

export async function fixtureMap(name = "Map_70001"): Promise<MapResource> {
  const map = (await fixtureMaps()).find((entry) => entry.name === name);
  if (map === undefined) throw new Error(`自编 fixture 缺少地图 ${name}`);
  return map;
}

export async function fixturePackageScripts(path: string): Promise<InlineScript[]> {
  const value = await fixtureJson(path);
  if (!isRecord(value) || !Array.isArray(value.map)) return [];
  return value.map.flatMap((map) => {
    if (!isRecord(map) || !Array.isArray(map.script)) return [];
    return map.script.flatMap((entry) => {
      if (!isRecord(entry) || typeof entry.name !== "string" || typeof entry.inline !== "string") {
        return [];
      }
      return [
        {
          name: entry.name,
          value: JSON.parse(Buffer.from(entry.inline, "base64").toString("utf8")) as unknown,
        },
      ];
    });
  });
}

export function tileObject(
  name: string,
  cell: readonly [number, number],
  objectType: number,
  extra: Record<string, unknown> = {},
  entityId?: number,
): Record<string, unknown> {
  return {
    gid: 1,
    x: cell[0] * 16,
    y: (cell[1] + 1) * 16,
    width: 16,
    height: 16,
    name,
    properties: [
      { name: "object_type", value: objectType },
      ...Object.entries(extra).map(([name, value]) => ({ name, value })),
      ...(entityId === undefined ? [] : [{ name: "entity_id", value: entityId }]),
    ],
  };
}
