/**
 * Shared helpers for the R4 executor/planner parity layers (`docs/rust-plan.md` §3, task 145):
 * read a chapter plan file, isolate run-directory writes in a temporary deps tree, and provide
 * a fixed clock so progress timestamps in parity output are stable across runs.
 */

import type { Dirent } from "node:fs";
import { mkdir, mkdtemp, readdir, readFile, rm, symlink } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join, resolve } from "node:path";
import { isChapterPlan, validateChapterPlan, type ChapterPlan } from "../../../runner/index.ts";
import { depsDir, describeError, isMissingFile, isRecord } from "../../../shared/index.ts";

/** Fixed timestamp injected by parity runs; keep in sync with the Rust parity layer. */
export const PARITY_FIXED_NOW_ISO = "2000-01-01T00:00:00.000Z";

export function parityFixedNow(): Date {
  return new Date(PARITY_FIXED_NOW_ISO);
}

export async function readParityPlanValue(path: string): Promise<unknown> {
  let body: string;
  try {
    body = await readFile(path, "utf8");
  } catch (error) {
    throw new Error(`读不了章计划 ${path}：${describeError(error)}`, { cause: error });
  }
  try {
    return JSON.parse(body) as unknown;
  } catch (error) {
    throw new Error(`读不懂章计划 ${path}：${describeError(error)}`, { cause: error });
  }
}

export async function readParityChapterPlan(path: string): Promise<ChapterPlan> {
  const value = await readParityPlanValue(path);
  if (isChapterPlan(value)) return value;
  if (!isRecord(value)) throw new Error(`章计划 ${path} 不是 v2 章计划：章计划要是 JSON 对象`);
  const validation = validateChapterPlan(value);
  throw new Error(
    `章计划 ${path} 不是 v2 章计划：${validation.problems.slice(0, 5).join("；") || "字段不对"}`,
  );
}

export interface IsolatedDeps {
  /** Environment whose FFPR_DEPS points at a fresh directory with an empty run/ directory. */
  readonly env: NodeJS.ProcessEnv;
  /** Temporary root; other parity files (for example a plan store) may be placed here. */
  readonly rootDir: string;
  readonly cleanup: () => Promise<void>;
}

async function listDirectory(path: string): Promise<readonly Dirent[]> {
  try {
    return await readdir(path, { withFileTypes: true });
  } catch (error) {
    if (isMissingFile(error)) return [];
    throw new Error(`列不出目录 ${path}：${describeError(error)}`, { cause: error });
  }
}

/**
 * Copy the shape of `<deps>` into a temporary directory, symlinking every entry except `run/`.
 * Previous chapter end snapshots (`run/chapter-<n>-end-<game>.json`) are symlinked read-only so
 * later chapters can start from them; progress, logs and the current end snapshot go to the
 * temporary run directory and never touch the caller's `.deps/`.
 */
export async function isolateRunDir(env: NodeJS.ProcessEnv): Promise<IsolatedDeps> {
  const source = resolve(depsDir(env));
  const rootDir = await mkdtemp(join(tmpdir(), "ffpr-parity-"));
  try {
    for (const entry of await listDirectory(source)) {
      if (entry.name === "run") continue;
      await symlink(join(source, entry.name), join(rootDir, entry.name));
    }
    const runDirectory = join(rootDir, "run");
    await mkdir(runDirectory, { recursive: true });
    const sourceRun = join(source, "run");
    for (const entry of await listDirectory(sourceRun)) {
      if (!/^chapter-\d+-end-.*\.json$/u.test(entry.name)) continue;
      await symlink(join(sourceRun, entry.name), join(runDirectory, entry.name));
    }
    return {
      env: { ...env, FFPR_DEPS: rootDir },
      rootDir,
      cleanup: async () => {
        await rm(rootDir, { recursive: true, force: true });
      },
    };
  } catch (error) {
    await rm(rootDir, { recursive: true, force: true });
    throw new Error(`隔离对拍运行目录失败：${describeError(error)}`, { cause: error });
  }
}
