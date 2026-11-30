import assert from "node:assert/strict";
import test from "node:test";
import { buildChapterFacts } from "../../../src/planner/facts/build.ts";
import { chapterFactsText } from "../../../src/planner/facts/text.ts";
import {
  syntheticAliases,
  syntheticData,
  syntheticGuide,
  syntheticMessages,
  syntheticNodes,
  syntheticRange,
} from "../../fixtures/planner/facts/synthetic.ts";

const facts = buildChapterFacts({
  game: "ff5",
  range: syntheticRange,
  data: syntheticData,
  guide: syntheticGuide,
  aliases: syntheticAliases,
  nodes: syntheticNodes,
  messages: syntheticMessages,
  openedTreasureFlags: new Set([1]),
});

void test("文本开头说明用引用键，不写格子或名字", () => {
  const text = chapterFactsText(facts);
  assert.match(text, /计划里用下面的引用键/u);
  assert.match(text, /不要自己写格子或名字/u);
  assert.match(text, /"kind":"chest","mapId":10,"flagId":1/u);
  assert.match(text, /"kind":"boss","groupId":900/u);
  assert.match(text, /首领前存档点引用：\{"kind":"savePoint","mapId":13,"cell":\[4,4\]\}/u);
  assert.match(text, /店员引用 \{"kind":"npc","mapId":11/u);
  assert.match(text, /本章收尾事件候选/u);
  assert.match(
    text,
    /选项事件 \{"kind":"event","mapId":10,"file":"entity_default.json","entityId":9\}/u,
  );
  assert.match(text, /触发：踩上；问题：要离开测试镇吗？/u);
  assert.match(
    text,
    /endEvent \{"kind":"event","mapId":14,"file":"ev_e_0003.json","entityId":3\}/u,
  );
  assert.match(text, /前置：/u);
  assert.match(text, /触发：未知/u);
  assert.match(text, /世界地图遇敌区 990（代表格 0,0）/u);
});

void test("文本超过上限时按码点截断并留下省略说明", () => {
  const text = chapterFactsText(facts, 160);
  assert.ok(Array.from(text).length <= 160);
  assert.match(text, /事实单太长/u);
  assert.ok(!text.includes("### 说明"), "tail must be cut");
});
