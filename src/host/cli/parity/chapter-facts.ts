/**
 * Parity dump for the `chapter-facts` layer (`docs/rust-plan.md` §3, R4): the structured result
 * of `loadChapterFacts` (built by `buildChapterFacts`) plus the exact model-facing text from
 * `chapterFactsText`. Reads game data, guide cache, aliases, flag graph, profile and message
 * tables through the same `read_chapter_facts` path as `host/agp/module.ts` and
 * `host/dsh/planning.ts`.
 */

import { chapterFactsText, loadChapterFacts, type ChapterFacts } from "../../../planner/index.ts";

export interface ChapterFactsLayer {
  readonly facts: ChapterFacts;
  readonly text: string;
}

export async function loadChapterFactsLayer(
  game: string,
  chapter: number,
  env: NodeJS.ProcessEnv = process.env,
  signal?: AbortSignal,
): Promise<ChapterFactsLayer> {
  if (!Number.isInteger(chapter) || chapter <= 0) {
    throw new Error(`章号要是正整数，收到「${String(chapter)}」`);
  }
  const facts = await loadChapterFacts({
    game,
    chapter,
    env,
    ...(signal === undefined ? {} : { signal }),
  });
  return { facts, text: chapterFactsText(facts) };
}
