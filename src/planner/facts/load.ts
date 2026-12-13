/**
 * Runtime loader for a chapter fact sheet: game data, the cached walkthrough, its local aliases,
 * the event flag graph and the title profile (missable bestiary and one-time chest places). All
 * reads are offline; the caller supplies any real-machine progress (opened treasure flags). A
 * missing walkthrough or profile is not an error, matching the rest of planner.
 */

import { readFile } from "node:fs/promises";
import { join } from "node:path";
import {
  loadFlagGraph,
  loadGameData,
  parseMessageTable,
  verifyGameExport,
} from "../../data/index.ts";
import { describeError, isMissingFile } from "../../shared/index.ts";
import { readProfile } from "../../skills/index.ts";
import { chapterByNumber } from "../chapters.ts";
import { loadGuide } from "../guide/index.ts";
import { readGuideAliases } from "../guide/kb.ts";
import { buildChapterFacts } from "./build.ts";
import type { ChapterFacts } from "./types.ts";

export interface LoadChapterFactsOptions {
  readonly game: string;
  readonly chapter: number;
  readonly env?: NodeJS.ProcessEnv;
  readonly signal?: AbortSignal;
  readonly openedTreasureFlags?: ReadonlySet<number>;
}

const FACT_MESSAGE_FILES = [
  "system_zhc.txt",
  "story_mes_zhc.txt",
  "system_ja.txt",
  "story_mes_ja.txt",
  "system_en.txt",
  "story_mes_en.txt",
] as const;

async function loadStoryMessages(
  game: string,
  env: NodeJS.ProcessEnv | undefined,
  signal: AbortSignal | undefined,
): Promise<ReadonlyMap<string, string>> {
  const { directory: exportDir } = await verifyGameExport(game, { env, signal });
  const messages = new Map<string, string>();
  const directory = join(exportDir, "Data", "Message");
  for (const file of FACT_MESSAGE_FILES) {
    let body: string;
    try {
      body = await readFile(join(directory, file), {
        encoding: "utf8",
        ...(signal === undefined ? {} : { signal }),
      });
    } catch (error) {
      signal?.throwIfAborted();
      if (isMissingFile(error)) continue;
      throw new Error(`读取消息表 ${file} 失败：${describeError(error)}`, { cause: error });
    }
    for (const [key, value] of parseMessageTable(body)) {
      if (!messages.has(key)) messages.set(key, value);
    }
  }
  return messages;
}

export async function loadChapterFacts(options: LoadChapterFactsOptions): Promise<ChapterFacts> {
  const range = chapterByNumber(options.chapter);
  if (range === null) throw new Error(`没有第 ${options.chapter} 章，只有 1–23 章`);
  options.signal?.throwIfAborted();
  const [data, loadedGuide, aliasResult, graph, profileRead, messages] = await Promise.all([
    loadGameData(options.game, { env: options.env, signal: options.signal }),
    loadGuide(options.game, { env: options.env, signal: options.signal }),
    readGuideAliases(options.game, options.env, options.signal),
    loadFlagGraph(options.game, options.env),
    readProfile(options.game, options.env, options.signal),
    loadStoryMessages(options.game, options.env, options.signal),
  ]);
  options.signal?.throwIfAborted();
  return buildChapterFacts({
    game: options.game,
    range,
    data,
    guide: loadedGuide.guide,
    aliases: aliasResult.aliases,
    nodes: graph.nodes,
    graph,
    messages,
    ...(profileRead.message === null ? { profile: profileRead.profile } : {}),
    profileMessage: profileRead.message,
    ...(options.openedTreasureFlags === undefined
      ? {}
      : { openedTreasureFlags: options.openedTreasureFlags }),
  });
}
