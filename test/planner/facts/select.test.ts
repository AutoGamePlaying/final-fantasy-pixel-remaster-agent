import assert from "node:assert/strict";
import test from "node:test";
import { join } from "node:path";
import { Guide } from "../../../src/planner/guide/kb.ts";
import { chapterFlagRange, selectChapterMaps } from "../../../src/planner/facts/select.ts";
import {
  syntheticAliases,
  syntheticData,
  syntheticGuide,
  syntheticNodes,
} from "../../fixtures/planner/facts/synthetic.ts";

void test("旗标图定故事段，攻略地名补进同区域有内容的地图", () => {
  const selection = selectChapterMaps({
    data: syntheticData,
    guide: syntheticGuide,
    aliases: syntheticAliases,
    nodes: syntheticNodes,
    chapter: 1,
  });
  assert.deepEqual(selection.flagRange, { start: 1, endExclusive: 20 });
  // The empty room 12 has nothing to do; 15 belongs to the next chapter's flag 20.
  assert.deepEqual(selection.mapIds, [1, 10, 11, 13, 14]);
  assert.deepEqual(selection.seedAreaIds, [2, 3, 4]);
  assert.equal(selection.notes.length, 0);
});

void test("攻略缺失但有调用方旗标范围时仍列出故事地图", () => {
  const selection = selectChapterMaps({
    data: syntheticData,
    guide: null,
    aliases: {},
    nodes: syntheticNodes,
    chapter: 1,
    flagRange: { start: 1, endExclusive: 20 },
  });
  assert.deepEqual(selection.mapIds, [1, 13, 14]);
  assert.ok(selection.notes.some((note) => note.includes("攻略")));
});

void test("后续章列入上一章收尾旗标所在的章首地图", () => {
  const selection = selectChapterMaps({
    data: syntheticData,
    guide: null,
    aliases: {},
    nodes: syntheticNodes,
    chapter: 2,
    flagRange: { start: 13, endExclusive: 20 },
  });
  assert.deepEqual(selection.mapIds, [1, 14]);
});

void test("自编攻略缓存经 Guide.load 解析后能和游戏数据的地图区域对上", async () => {
  const path = join(
    import.meta.dirname,
    "..",
    "..",
    "fixtures",
    "planner",
    "facts",
    "guide",
    "guide.json",
  );
  const guide = await Guide.load(path, undefined, (title) => syntheticAliases[title] ?? []);
  assert.ok(guide);
  const selection = selectChapterMaps({
    data: syntheticData,
    guide,
    aliases: syntheticAliases,
    nodes: syntheticNodes,
    chapter: 1,
  });
  assert.deepEqual(selection.flagRange, { start: 1, endExclusive: 20 });
  assert.deepEqual(selection.mapIds, [1, 10, 11, 13, 14]);
});

void test("第 1 章的旗标范围由首尾节的旗标推出", () => {
  assert.deepEqual(
    chapterFlagRange(1, syntheticData, syntheticGuide, syntheticAliases, syntheticNodes),
    {
      start: 1,
      endExclusive: 20,
    },
  );
});
