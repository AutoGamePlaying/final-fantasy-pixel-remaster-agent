/**
 * Offline command line for docs/migration-plan.md §6 M2a:
 * node src/host/cli/export-game-files.ts <ffN> [--out <directory>]
 * It reads ffpr-export's raw game directory (verified via manifest.json) and writes
 * knowledge/<game>/files by default.
 * 11-23: .deps/knowledge is now this repository's own directory, but several game directories are
 * still symlinks into the old checkout. Resolve the target and its parent before writing anything,
 * then build a sibling staging directory and rename it into place, so a failed export never writes
 * through a symlink and never leaves half an export behind.
 */

import { randomUUID } from "node:crypto";
import {
  lstat,
  mkdir,
  mkdtemp,
  readFile,
  readdir,
  readlink,
  rename,
  rm,
  writeFile,
} from "node:fs/promises";
import { basename, dirname, join, parse, resolve, sep } from "node:path";
import {
  applyItemEffects,
  buildCharacterExport,
  buildExportSummary,
  buildItemEffects,
  buildItems,
  buildWorldEncounterExport,
  EMPTY_CHARACTER_EXPORT,
  formatExportSummary,
  gameMapFileFromParsed,
  isWorldMapResource,
  mapTitleNames,
  parseAbilityMasterCsv,
  parseAttributeLayer,
  parseConditionCsv,
  parseConditionGroupCsv,
  parseContentCsv,
  parseEncounterAreas,
  parseEncounterGrid,
  parseEntityEvents,
  parseFunctionCsv,
  parseFunctionGroupCsv,
  parseItemMasterCsv,
  parseMapCsv,
  parseMessageTable,
  parseMonsterParties,
  parseMonsterPartySlots,
  parseMonsterSets,
  parseNonEncountAreas,
  parsePackageEntityLayers,
  parseScriptNames,
  parseSubmap,
  parseTransportationGroups,
  parseTransportationModes,
  parseTreasureBoxCsv,
  verifyGameExport,
  type ItemMasterTables,
  type MapFileSet,
  type MapResource,
  type MessageTables,
  type ParsedMap,
  type NamedJsonFile,
  type TransportKind,
  type VerifiedGameExport,
  type WorldEncounterGridResource,
  type WorldEncounterSourceMap,
} from "../../data/index.ts";
import {
  byKey,
  depsDir,
  describeError,
  isMissingFile,
  isRecord,
  knowledgeDir,
  text,
} from "../../shared/index.ts";

interface Arguments {
  readonly game: string;
  readonly output: string | undefined;
}

export function parseExportArguments(argv: readonly string[]): Arguments {
  const game = argv[0];
  if (game === undefined || game.startsWith("--")) {
    throw new Error("用法：node src/host/cli/export-game-files.ts <ffN> [--out <目录>]");
  }
  let output: string | undefined;
  for (let index = 1; index < argv.length; index += 1) {
    if (argv[index] !== "--out") throw new Error(`不认识的参数 ${argv[index] ?? ""}`);
    output = argv[index + 1];
    if (output === undefined || output.startsWith("--"))
      throw new Error("--out 必须跟一个输出目录");
    index += 1;
  }
  byKey(game);
  return { game: game.toLowerCase(), output };
}

function isInside(parent: string, child: string): boolean {
  if (child === parent) return true;
  return child.startsWith(parent.endsWith(sep) ? parent : `${parent}${sep}`);
}

/**
 * Resolve every existing component through symlinks, stopping at the nearest missing one and
 * appending the rest lexically. Following a dangling symlink still yields its outside target, so a
 * broken link into the old checkout is rejected instead of being replaced by a fresh directory.
 */
async function resolveRealPath(path: string, depth = 0): Promise<string> {
  if (depth > 40) throw new Error(`导出目录经过太多层软链接：${path}`);
  const absolute = resolve(path);
  const root = parse(absolute).root;
  const segments = absolute
    .slice(root.length)
    .split(sep)
    .filter((segment) => segment !== "");
  let current = root;
  for (let index = 0; index < segments.length; index += 1) {
    const segment = segments[index];
    if (segment === undefined) continue;
    const candidate = join(current, segment);
    let entry;
    try {
      entry = await lstat(candidate);
    } catch (error) {
      if (isMissingFile(error)) return join(candidate, ...segments.slice(index + 1));
      throw new Error(`解析不了导出目录的真实路径 ${candidate}:${describeError(error)}`, {
        cause: error,
      });
    }
    if (entry.isSymbolicLink()) {
      let link: string;
      try {
        link = await readlink(candidate);
      } catch (error) {
        throw new Error(`读不了软链接 ${candidate}:${describeError(error)}`, { cause: error });
      }
      return await resolveRealPath(
        join(resolve(dirname(candidate), link), ...segments.slice(index + 1)),
        depth + 1,
      );
    }
    current = candidate;
  }
  return current;
}

/** Only knowledge/<game>/files may be written below .deps/knowledge; anything else stays out. */
async function assertSafeOutput(
  game: string,
  output: string | undefined,
  env: NodeJS.ProcessEnv,
): Promise<string> {
  const target = resolve(output ?? join(knowledgeDir(game, env), "files"));
  const required = resolve(knowledgeDir(game, env), "files");
  const realDeps = await resolveRealPath(depsDir(env));
  const realTarget = await resolveRealPath(target);
  const realParent = await resolveRealPath(dirname(target));
  if (!isInside(realDeps, realTarget)) {
    throw new Error(`导出目录经软链接指向了本仓库之外：${target} -> ${realTarget}`);
  }
  if (!isInside(realDeps, realParent)) {
    throw new Error(
      `导出目录的上级目录经软链接指向了本仓库之外：${dirname(target)} -> ${realParent}`,
    );
  }
  const realKnowledge = await resolveRealPath(join(depsDir(env), "knowledge"));
  const realRequired = await resolveRealPath(required);
  if (isInside(realKnowledge, realTarget) && realTarget !== realRequired) {
    throw new Error(`knowledge 下只允许导出到 ${required}，不能写 ${target}`);
  }
  return target;
}

async function createStagingDirectory(target: string): Promise<string> {
  const parent = dirname(target);
  try {
    await mkdir(parent, { recursive: true });
    return await mkdtemp(join(parent, `.${basename(target)}.tmp-`));
  } catch (error) {
    throw new Error(`建不了导出临时目录 ${parent}:${describeError(error)}`, { cause: error });
  }
}

/** Swap the finished staging directory in, restoring the old export if the rename fails. */
async function replaceDirectory(staged: string, target: string): Promise<void> {
  const parent = dirname(target);
  const backup = join(parent, `.${basename(target)}.old-${randomUUID()}`);
  let hadOld = false;
  try {
    await rename(target, backup);
    hadOld = true;
  } catch (error) {
    if (!isMissingFile(error)) {
      throw new Error(`移走旧导出 ${target} 失败：${describeError(error)}`, { cause: error });
    }
  }
  try {
    await rename(staged, target);
  } catch (error) {
    if (hadOld) {
      try {
        await rename(backup, target);
      } catch (restoreError) {
        throw new Error(
          `替换导出目录 ${target} 失败：${describeError(error)}；旧导出留在 ${backup}，恢复也失败：${describeError(restoreError)}`,
          { cause: restoreError },
        );
      }
    }
    throw new Error(`替换导出目录 ${target} 失败：${describeError(error)}`, { cause: error });
  }
  if (hadOld) {
    try {
      await rm(backup, { recursive: true, force: true });
    } catch (error) {
      throw new Error(`导出已写入，但删不掉旧导出备份 ${backup}:${describeError(error)}`, {
        cause: error,
      });
    }
  }
}

async function readOptionalText(path: string): Promise<string | null> {
  try {
    return await readFile(path, "utf8");
  } catch (error) {
    if (isMissingFile(error)) return null;
    throw new Error(`读不了游戏文本 ${path}:${describeError(error)}`, { cause: error });
  }
}

async function readJson(path: string): Promise<unknown> {
  try {
    return JSON.parse(await readFile(path, "utf8")) as unknown;
  } catch (error) {
    throw new Error(`读不懂游戏 JSON ${path}:${describeError(error)}`, { cause: error });
  }
}

async function readOptionalJson(path: string): Promise<unknown> {
  try {
    return await readJson(path);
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

async function readNamedJsonFiles(directory: string, pattern: RegExp): Promise<NamedJsonFile[]> {
  let names: string[];
  try {
    names = await readdir(directory);
  } catch (error) {
    if (isMissingFile(error)) return [];
    throw new Error(`读不了地图目录 ${directory}:${describeError(error)}`, { cause: error });
  }
  const files: NamedJsonFile[] = [];
  for (const name of names.filter((item) => pattern.test(item)).sort()) {
    const value = await readOptionalJson(join(directory, name));
    if (value !== null) files.push({ file: name, value });
  }
  return files;
}

async function readPackageEntities(directory: string, mapName: string) {
  const value = await readOptionalJson(join(directory, "package.json"));
  return parsePackageEntityLayers(value, mapName);
}

/** World packages carry inline base64 scripts rather than separate sc_*.json files. */
async function readPackageScripts(directory: string) {
  const value = await readOptionalJson(join(directory, "package.json"));
  if (!isRecord(value) || !Array.isArray(value.map)) return [];
  const scripts: { name: string; value: unknown }[] = [];
  for (const map of value.map) {
    if (!isRecord(map) || !Array.isArray(map.script)) continue;
    for (const entry of map.script) {
      if (!isRecord(entry)) continue;
      const name = typeof entry.name === "string" ? entry.name : "";
      const inline = typeof entry.inline === "string" ? entry.inline : "";
      if (name === "" || inline === "") continue;
      try {
        scripts.push({
          name,
          value: JSON.parse(Buffer.from(inline, "base64").toString("utf8")) as unknown,
        });
      } catch {
        // One unreadable inline script must not drop the whole map export.
      }
    }
  }
  return scripts;
}

async function parseMap(
  filesRoot: string,
  map: MapResource,
  treasureTypes: ReadonlyMap<number, number>,
  transportationGroups: ReadonlyMap<number, ReadonlySet<number>>,
  transportationKinds: ReadonlyMap<number, TransportKind>,
  worldIds: ReadonlySet<number>,
  scriptNames: ReadonlyMap<number, string>,
  monsterParties: ReadonlyMap<number, readonly number[]>,
): Promise<ParsedMap | null> {
  const directory = join(filesRoot, "Res", "Map", map.packageName, map.name);
  const packageDirectory = join(filesRoot, "Res", "Map", map.packageName);
  const entityText = await readOptionalText(join(directory, "entity_default.json"));
  if (entityText === null) return null;
  let entity: unknown;
  try {
    entity = JSON.parse(entityText) as unknown;
  } catch (error) {
    throw new Error(`读不懂地图实体 ${directory}:${describeError(error)}`, { cause: error });
  }
  const scripts = await readNamedJsonFiles(directory, /^sc_.+\.json$/u);
  const toWorld = scripts.filter((script) => script.file.endsWith("_to_world.json"));
  const worldScripts = toWorld.length > 0 ? toWorld : scripts;
  const inlineEvents = await readPackageEntities(packageDirectory, map.name);
  const packageScripts =
    inlineEvents.length > 0 || isWorldMapResource(map) || parseEntityEvents(entity).length > 0
      ? await readPackageScripts(packageDirectory)
      : undefined;
  const files: MapFileSet = {
    map,
    entity,
    treasureTypes,
    collision: await readOptionalJson(join(directory, "collision.json")),
    damage: await readOptionalJson(join(directory, "damage.json")),
    hiddenPassage: await readOptionalJson(join(directory, "hidden_passage.json")),
    events: await readNamedJsonFiles(directory, /^ev_e_.+\.json$/u),
    inlineEvents,
    attribute: isWorldMapResource(map)
      ? await readOptionalJson(join(directory, "attribute.json"))
      : undefined,
    scripts: worldScripts,
    jumpScripts: scripts,
    scriptNames,
    monsterParties,
    ...(packageScripts === undefined ? {} : { packageScripts }),
    transportationGroups,
    transportationKinds,
    worldIds,
  };
  return parseSubmap(files);
}

async function scanSubmaps(filesRoot: string, resources: readonly MapResource[]) {
  const known = new Set(resources.map((map) => map.name));
  const root = join(filesRoot, "Res", "Map");
  let packages: string[];
  try {
    packages = (await readdir(root, { withFileTypes: true }))
      .filter((entry) => entry.isDirectory())
      .map((entry) => entry.name)
      .sort();
  } catch (error) {
    if (isMissingFile(error)) return { count: 0, unmapped: [] };
    throw new Error(`读不了地图包目录 ${root}:${describeError(error)}`, { cause: error });
  }
  let count = 0;
  const unmapped: string[] = [];
  for (const packageName of packages) {
    const directory = join(root, packageName);
    let entries;
    try {
      entries = await readdir(directory, { withFileTypes: true });
    } catch (error) {
      if (isMissingFile(error)) continue;
      throw error;
    }
    for (const entry of entries) {
      if (!entry.isDirectory()) continue;
      const entity = await readOptionalText(join(directory, entry.name, "entity_default.json"));
      if (entity === null) continue;
      count += 1;
      if (!known.has(entry.name)) unmapped.push(entry.name);
    }
  }
  return { count, unmapped };
}

async function readEncountGrid(
  filesRoot: string,
  resource: MapResource,
  gridId: number,
): Promise<WorldEncounterGridResource | null> {
  const packageDirectory = join(filesRoot, "Res", "Map", resource.packageName);
  const packageValue = await readOptionalJson(join(packageDirectory, "package.json"));
  if (!isRecord(packageValue) || !Array.isArray(packageValue.map)) return null;
  const entries = packageValue.map as readonly unknown[];
  const entry = entries.find((item) => isRecord(item) && text(item.name) === resource.name);
  const reference = isRecord(entry) ? text(entry.encount) : undefined;
  if (reference === undefined) return null;
  const value = await readOptionalJson(join(packageDirectory, `${reference}.json`));
  return parseEncounterGrid(value, gridId);
}

/**
 * Read every map that uses an encounter grid. The grid number table may only be on one of the
 * variants (Map_10010), while an alternate map (Map_10030) still shares the same grid id, so
 * grids are collected first and every map then contributes its own foot attribute layer.
 */
async function readWorldEncounters(
  game: string,
  filesRoot: string,
  resources: readonly MapResource[],
  areas: ReturnType<typeof parseEncounterAreas>,
  monsterSets: ReturnType<typeof parseMonsterSets>,
  monsterParties: ReturnType<typeof parseMonsterParties>,
) {
  const withGrid = resources.filter(
    (resource) => resource.encountAreaGridId !== null && resource.encountAreaGridId > 0,
  );
  const grids = new Map<number, WorldEncounterGridResource>();
  for (const resource of withGrid) {
    const gridId = resource.encountAreaGridId;
    if (gridId === null || grids.has(gridId)) continue;
    const grid = await readEncountGrid(filesRoot, resource, gridId);
    if (grid !== null) grids.set(gridId, grid);
  }
  const maps: WorldEncounterSourceMap[] = [];
  for (const resource of withGrid) {
    const gridId = resource.encountAreaGridId;
    if (gridId === null) continue;
    const grid = grids.get(gridId);
    if (grid === undefined) continue;
    const directory = join(filesRoot, "Res", "Map", resource.packageName, resource.name);
    const attribute = parseAttributeLayer(
      await readOptionalJson(join(directory, "attribute.json")),
    );
    if (attribute === null) continue;
    if (attribute.width !== grid.width || attribute.height !== grid.height) continue;
    maps.push({
      mapId: resource.id,
      gridId,
      width: attribute.width,
      height: attribute.height,
      values: attribute.values,
      nonEncountAreas: parseNonEncountAreas(
        await readOptionalJson(join(directory, "entity_default.json")),
      ),
    });
  }
  return buildWorldEncounterExport({
    game,
    grids: [...grids.values()],
    maps,
    areas,
    monsterSets,
    monsterParties,
  });
}

async function writeJson(path: string, value: unknown): Promise<void> {
  await writeFile(path, `${JSON.stringify(value, null, 2)}\n`, "utf8");
}

function formatExportSource(source: VerifiedGameExport): string {
  const build = source.steamBuildId ?? "未知";
  const version = source.toolVersion ?? "未知";
  return `来源：${source.directory}（Steam 构建号 ${build}，${source.tool} ${version}）`;
}

async function writeExport(game: string, filesRoot: string, output: string): Promise<string[]> {
  byKey(game);
  const master = (name: string) => join(filesRoot, "Data", "Master", name);
  const resources = parseMapCsv(await readRequiredText(master("map.csv")));
  const contents = parseContentCsv(await readRequiredText(master("content.csv")));
  const treasureTypes = parseTreasureBoxCsv(await readRequiredText(master("treasure_box.csv")));
  const transportationGroups = parseTransportationGroups(
    await readRequiredText(master("transportation_group.csv")),
  );
  const transportationKinds = parseTransportationModes(
    await readRequiredText(master("transportation.csv")),
  );
  const scriptNames = parseScriptNames((await readOptionalText(master("script.csv"))) ?? "");
  const partyText = (await readOptionalText(master("monster_party.csv"))) ?? "";
  const partyResources = parseMonsterParties(partyText);
  const partySlots = parseMonsterPartySlots(partyText);
  const encounterAreas = parseEncounterAreas(
    (await readOptionalText(master("encount_area.csv"))) ?? "",
  );
  const monsterSets = parseMonsterSets((await readOptionalText(master("monster_set.csv"))) ?? "");
  const monsterParties = new Map(
    partyResources.map((party) => [party.id, party.monsterIds] as const),
  );
  const worldIds = new Set(resources.filter(isWorldMapResource).map((resource) => resource.id));
  const messageTable = async (language: string): Promise<Map<string, string>> => {
    const body = await readOptionalText(
      join(filesRoot, "Data", "Message", `system_${language}.txt`),
    );
    return body === null ? new Map() : parseMessageTable(body);
  };
  const messages: MessageTables = {
    ja: await messageTable("ja"),
    en: await messageTable("en"),
    zhc: await messageTable("zhc"),
  };
  const itemMasterTables: ItemMasterTables = {
    items: parseItemMasterCsv((await readOptionalText(master("item.csv"))) ?? ""),
    abilities: parseAbilityMasterCsv((await readOptionalText(master("ability.csv"))) ?? ""),
    functionGroups: parseFunctionGroupCsv(
      (await readOptionalText(master("function_group.csv"))) ?? "",
    ),
    functions: parseFunctionCsv((await readOptionalText(master("function.csv"))) ?? ""),
    conditions: parseConditionCsv((await readOptionalText(master("condition.csv"))) ?? ""),
    conditionGroups: parseConditionGroupCsv(
      (await readOptionalText(master("condition_group.csv"))) ?? "",
    ),
  };
  const items = applyItemEffects(
    buildItems(contents, messages),
    buildItemEffects(contents, messages, itemMasterTables),
  );
  const characterStatus = (await readOptionalText(master("character_status.csv"))) ?? "";
  const characters =
    characterStatus === ""
      ? EMPTY_CHARACTER_EXPORT
      : buildCharacterExport(
          characterStatus,
          (await readOptionalText(master("character_default_name.csv"))) ?? "",
          await readRequiredText(master("job.csv")),
          await readRequiredText(master("intermediate_growth_curve.csv")),
          await readRequiredText(master("growth_curve.csv")),
          await readRequiredText(master("exp_table.csv")),
          messages,
        );
  const disk = await scanSubmaps(filesRoot, resources);
  const maps: ParsedMap[] = [];
  const mapOutput = join(output, "maps");
  await mkdir(mapOutput, { recursive: true });
  for (const resource of resources) {
    const parsed = await parseMap(
      filesRoot,
      resource,
      treasureTypes,
      transportationGroups,
      transportationKinds,
      worldIds,
      scriptNames,
      monsterParties,
    );
    if (parsed === null) continue;
    maps.push(parsed);
    await writeJson(
      join(mapOutput, `${parsed.map.id}.json`),
      gameMapFileFromParsed(parsed, mapTitleNames(parsed.map, messages)),
    );
  }
  const worldEncounters = await readWorldEncounters(
    game,
    filesRoot,
    resources,
    encounterAreas,
    monsterSets,
    partySlots,
  );
  if (worldEncounters.maps.length > 0) {
    await writeJson(join(output, "world-encounters.json"), worldEncounters);
  }
  const summary = buildExportSummary(game, maps, resources.length, disk, items);
  await writeJson(
    join(output, "items.json"),
    Object.fromEntries(items.map((item) => [String(item.id), item])),
  );
  await writeJson(join(output, "characters.json"), characters);
  await writeJson(join(output, "summary.json"), summary);
  return formatExportSummary(summary);
}

export async function exportGameFiles(
  game: string,
  output: string | undefined,
  env: NodeJS.ProcessEnv = process.env,
): Promise<void> {
  byKey(game);
  const target = await assertSafeOutput(game, output, env);
  const source = await verifyGameExport(game, { env });
  console.log(formatExportSource(source));
  const staged = await createStagingDirectory(target);
  let lines: string[];
  try {
    lines = await writeExport(game, source.directory, staged);
    await replaceDirectory(staged, target);
  } catch (error) {
    try {
      await rm(staged, { recursive: true, force: true });
    } catch (cleanupError) {
      throw new Error(
        `导出失败：${describeError(error)}；临时目录 ${staged} 也删不掉：${describeError(cleanupError)}`,
        { cause: cleanupError },
      );
    }
    throw error;
  }
  for (const line of lines) console.log(line);
}

async function readRequiredText(path: string): Promise<string> {
  try {
    return await readFile(path, "utf8");
  } catch (error) {
    throw new Error(`读不了必需的主数据表 ${path}:${describeError(error)}`, { cause: error });
  }
}

async function main(): Promise<void> {
  const args = parseExportArguments(process.argv.slice(2));
  await exportGameFiles(args.game, args.output, process.env);
}

await main().catch((error: unknown) => {
  console.error(describeError(error));
  process.exitCode = 1;
});
