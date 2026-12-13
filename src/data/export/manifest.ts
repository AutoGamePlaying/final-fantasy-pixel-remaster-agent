/**
 * Verification of the ffpr-export raw game directory before reading any game file
 * (docs/migration-plan.md §3 L1 data layer). Reads `<gameFilesDir>/manifest.json`, narrows from
 * `unknown`, and caches successful verifications once per game and resolved export directory in
 * the current process.
 */

import { readFile, stat } from "node:fs/promises";
import { join, resolve } from "node:path";
import { describeError, gameFilesDir, isMissingFile, isRecord, text } from "../../shared/index.ts";

const EXPECTED_TOOL = "ffpr-export";
const EXPECTED_COMMAND = "export";
const EXPECTED_STATUS = "completed";
const REMEDY =
  "请用导出工具 ffpr-export build-db --keep-json 生成导出，或设置环境变量 FFPR_GAME_EXPORT 指向已有的导出根目录。";

export interface VerifiedGameExport {
  readonly game: string;
  readonly directory: string;
  readonly manifestPath: string;
  readonly tool: string;
  readonly toolVersion: string | null;
  readonly command: string;
  readonly status: string;
  readonly steamBuildId: string | null;
}

export interface VerifyGameExportOptions {
  readonly env?: NodeJS.ProcessEnv;
  readonly signal?: AbortSignal;
}

function nonEmptyText(value: unknown): string | null {
  const stringValue = text(value)?.trim();
  return stringValue !== undefined && stringValue !== "" ? stringValue : null;
}

function formatActual(value: unknown): string {
  if (value === undefined) return "缺失";
  return JSON.stringify(value);
}

function invalidManifest(game: string, directory: string, detail: string): never {
  throw new Error(
    `${game} 的游戏导出清单核对未通过（期望目录 ${directory}）：${detail}。${REMEDY}`,
  );
}

/** Narrow and validate a parsed `manifest.json` value against the requested title. */
export function parseGameExportManifest(
  value: unknown,
  game: string,
  directory: string,
): VerifiedGameExport {
  if (!isRecord(value)) {
    invalidManifest(game, directory, "manifest.json 顶层必须是 JSON 对象");
  }
  const tool = text(value.tool);
  if (tool !== EXPECTED_TOOL) {
    invalidManifest(
      game,
      directory,
      `manifest.json 的 tool 应为 "${EXPECTED_TOOL}"，实际为 ${formatActual(value.tool)}`,
    );
  }
  const command = text(value.command);
  if (command !== EXPECTED_COMMAND) {
    invalidManifest(
      game,
      directory,
      `manifest.json 的 command 应为 "${EXPECTED_COMMAND}"，实际为 ${formatActual(value.command)}`,
    );
  }
  const status = text(value.status);
  if (status !== EXPECTED_STATUS) {
    invalidManifest(
      game,
      directory,
      `manifest.json 的 status 应为 "${EXPECTED_STATUS}"，实际为 ${formatActual(value.status)}`,
    );
  }
  if (!isRecord(value.game)) {
    invalidManifest(
      game,
      directory,
      `manifest.json 的 game 应为对象，实际为 ${formatActual(value.game)}`,
    );
  }
  const gameId = text(value.game.id);
  if (gameId !== game) {
    invalidManifest(
      game,
      directory,
      `manifest.json 的 game.id 应为 "${game}"，实际为 ${formatActual(value.game.id)}`,
    );
  }
  if (!Array.isArray(value.failures)) {
    invalidManifest(
      game,
      directory,
      `manifest.json 的 failures 应为空数组，实际为 ${formatActual(value.failures)}`,
    );
  }
  if (value.failures.length > 0) {
    invalidManifest(
      game,
      directory,
      `manifest.json 的 failures 非空（共 ${value.failures.length} 项失败）`,
    );
  }
  return {
    game,
    directory,
    manifestPath: join(directory, "manifest.json"),
    tool,
    toolVersion: nonEmptyText(value.toolVersion),
    command,
    status,
    steamBuildId: nonEmptyText(value.steamBuildId),
  };
}

async function verifyUncached(
  game: string,
  directory: string,
  signal: AbortSignal | undefined,
): Promise<VerifiedGameExport> {
  signal?.throwIfAborted();
  let dirInfo;
  try {
    dirInfo = await stat(directory);
  } catch (error) {
    signal?.throwIfAborted();
    if (isMissingFile(error)) {
      throw new Error(`${game} 的游戏原始文件导出目录不存在：${directory}。${REMEDY}`, {
        cause: error,
      });
    }
    throw new Error(
      `读不了 ${game} 的游戏原始文件导出目录 ${directory}：${describeError(error)}。${REMEDY}`,
      { cause: error },
    );
  }
  if (!dirInfo.isDirectory()) {
    throw new Error(`${game} 的游戏原始文件导出路径不是目录：${directory}。${REMEDY}`);
  }
  const manifestPath = join(directory, "manifest.json");
  let body: string;
  try {
    body = await readFile(manifestPath, {
      encoding: "utf8",
      ...(signal === undefined ? {} : { signal }),
    });
  } catch (error) {
    signal?.throwIfAborted();
    if (isMissingFile(error)) {
      throw new Error(
        `${game} 的游戏原始文件导出目录 ${directory} 缺少 manifest.json（期望 ${manifestPath}）。${REMEDY}`,
        { cause: error },
      );
    }
    throw new Error(
      `读不了 ${game} 的导出清单 ${manifestPath}（期望目录 ${directory}）：${describeError(error)}。${REMEDY}`,
      { cause: error },
    );
  }
  let parsed: unknown;
  try {
    parsed = JSON.parse(body) as unknown;
  } catch (error) {
    throw new Error(
      `解析不了 ${game} 的导出清单 ${manifestPath}（期望目录 ${directory}）：${describeError(error)}。${REMEDY}`,
      { cause: error },
    );
  }
  return parseGameExportManifest(parsed, game, directory);
}

const VERIFIED_EXPORTS = new Map<string, Promise<VerifiedGameExport>>();

/**
 * Verify `<gameFilesDir>/manifest.json` once per process for a title and return the verified
 * export metadata. Failed checks are never cached.
 */
export async function verifyGameExport(
  game: string,
  options: VerifyGameExportOptions = {},
): Promise<VerifiedGameExport> {
  options.signal?.throwIfAborted();
  const directory = gameFilesDir(game, options.env);
  const cacheKey = `${game}\0${resolve(directory)}`;
  const cached = VERIFIED_EXPORTS.get(cacheKey);
  if (cached !== undefined) {
    const verified = await cached;
    options.signal?.throwIfAborted();
    return verified;
  }
  const verifying = verifyUncached(game, directory, options.signal);
  VERIFIED_EXPORTS.set(cacheKey, verifying);
  try {
    return await verifying;
  } catch (error) {
    if (VERIFIED_EXPORTS.get(cacheKey) === verifying) VERIFIED_EXPORTS.delete(cacheKey);
    throw error;
  }
}

/** Check whether a title has a verified ffpr-export directory without throwing. */
export async function hasVerifiedGameExport(
  game: string,
  options: VerifyGameExportOptions = {},
): Promise<boolean> {
  try {
    await verifyGameExport(game, options);
    return true;
  } catch {
    return false;
  }
}
