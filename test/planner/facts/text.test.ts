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

void test("同轮多问题选项事件文本说明只会问其中一个", () => {
  const exclusiveFacts = {
    ...facts,
    choices: [
      {
        reference: { kind: "npc" as const, mapId: 10, file: "entity_default.json", entityId: 9 },
        mapId: 10,
        scriptName: "sc_npc_0009",
        eventName: "测试向导",
        trigger: "confirm" as const,
        questions: [
          {
            round: 0,
            questionKey: "Q1",
            question: "要去新手馆吗？",
            optionCount: 2,
            options: ["是", "否"],
          },
          {
            round: 0,
            questionKey: "Q2",
            question: "已经很熟练了吗？",
            optionCount: 2,
            options: ["是", "否"],
          },
        ],
      },
    ],
  };
  const text = chapterFactsText(exclusiveFacts);
  assert.match(text, /共 2 个问题，按剧情进度只会问其中一个（写一个 choose 站）/u);
  assert.match(text, / {2}- 要去新手馆吗？；选项：0「是」、1「否」/u);
  assert.match(text, / {2}- 已经很熟练了吗？；选项：0「是」、1「否」/u);
  assert.doesNotMatch(text, /最多连问/u);
});

void test("连问选项事件文本标出最多连问和第几问，同轮多问标按条件其一", () => {
  const sequentialFacts = {
    ...facts,
    choices: [
      {
        reference: { kind: "event" as const, mapId: 10, file: "entity_default.json", entityId: 9 },
        mapId: 10,
        scriptName: "sc_e_0009",
        eventName: "测试出口",
        trigger: "step" as const,
        questions: [
          {
            round: 0,
            questionKey: "Q1",
            question: "要离开吗？",
            optionCount: 2,
            options: ["是", "否"],
          },
          {
            round: 1,
            questionKey: "Q2",
            question: "要看说明吗？",
            optionCount: 2,
            options: ["是", "否"],
          },
        ],
      },
      {
        reference: { kind: "event" as const, mapId: 10, file: "entity_default.json", entityId: 10 },
        mapId: 10,
        scriptName: "sc_e_0010",
        eventName: "测试混合连问",
        trigger: "confirm" as const,
        questions: [
          {
            round: 0,
            questionKey: "M1A",
            question: "第 1 轮条件 A？",
            optionCount: 2,
            options: ["是", "否"],
          },
          {
            round: 0,
            questionKey: "M1B",
            question: "第 1 轮条件 B？",
            optionCount: 2,
            options: ["是", "否"],
          },
          {
            round: 1,
            questionKey: "M2",
            question: "第 2 轮追问？",
            optionCount: 2,
            options: ["是", "否"],
          },
        ],
      },
    ],
  };
  const text = chapterFactsText(sequentialFacts);
  assert.match(
    text,
    /测试出口；触发：踩上；最多连问 2 个问题：后一问在答完前一问后、条件满足时才出现；每个出现的问题一个 choose 站，同一事件按顺序连着写/u,
  );
  assert.match(text, / {2}- 第 1 问：要离开吗？；选项：0「是」、1「否」/u);
  assert.match(text, / {2}- 第 2 问：要看说明吗？；选项：0「是」、1「否」/u);
  assert.match(text, / {2}- 第 1 问（按条件其一）：第 1 轮条件 A？；选项：0「是」、1「否」/u);
  assert.match(text, / {2}- 第 1 问（按条件其一）：第 1 轮条件 B？；选项：0「是」、1「否」/u);
  assert.match(text, / {2}- 第 2 问：第 2 轮追问？；选项：0「是」、1「否」/u);
});
