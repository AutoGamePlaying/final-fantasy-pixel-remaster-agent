import assert from "node:assert/strict";
import { join } from "node:path";
import test from "node:test";
import {
  dumpParityChapterFacts,
  parseParityDumpArguments,
} from "../../../src/host/cli/parity-dump.ts";

const FIXTURE_DEPS = join(import.meta.dirname, "..", "..", "fixtures", "planner", "gate", "deps");
const env: NodeJS.ProcessEnv = {
  ...process.env,
  FFPR_DEPS: FIXTURE_DEPS,
  FFPR_GAME_EXPORT: FIXTURE_DEPS,
};

void test("chapter-facts 对拍层从 fixture 读事实单，输出结构化结果和原文且两次一致", async () => {
  assert.deepEqual(parseParityDumpArguments(["chapter-facts", "FF5", "1"]), {
    layer: "chapter-facts",
    game: "ff5",
    chapter: 1,
    help: false,
  });
  assert.throws(() => parseParityDumpArguments(["chapter-facts", "ff5", "0"]), /正整数/u);

  const first = await dumpParityChapterFacts("ff5", 1, env);
  const second = await dumpParityChapterFacts("ff5", 1, env);
  assert.equal(first, second);
  const parsed = JSON.parse(first) as {
    facts: {
      game: string;
      chapter: number;
      guideAvailable: boolean;
      notes: string[];
      maps: unknown[];
    };
    text: string;
  };
  assert.equal(parsed.facts.game, "ff5");
  assert.equal(parsed.facts.chapter, 1);
  assert.equal(parsed.facts.guideAvailable, false);
  assert.equal(parsed.facts.maps.length, 0);
  assert.ok(parsed.facts.notes.some((note) => note.includes("攻略缓存缺失")));
  assert.match(parsed.text, /第 1 章事实单/u);
  assert.match(parsed.text, /数据：地图 0 张/u);
});
