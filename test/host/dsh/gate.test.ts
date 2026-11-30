import assert from "node:assert/strict";
import test from "node:test";
import { chapterBusyText, ChapterGate, ownerOf } from "../../../src/host/dsh/gate.ts";
import type { ChapterPlan, ChapterProgress } from "../../../src/runner/index.ts";

function plan(chapter: number): ChapterPlan {
  return {
    version: 2,
    chapter,
    goal: `第 ${chapter} 章`,
    segments: [
      {
        version: 2,
        index: 0,
        section: "测试",
        goal: "测试",
        prep: { jobs: [], equip: "optimize", buy: [], rows: [] },
        stations: [{ index: 0, target: { kind: "map", mapId: 501 }, do: "move" }],
        battle: [],
        bosses: [],
        turnBack: [],
      },
    ],
    growth: [],
    fallback: {
      retries: 0,
      bossLost: { levels: 1, where: null, tries: 0 },
      skipOptional: true,
      healBelowPct: 30,
    },
  };
}

function progress(chapter: number, status: ChapterProgress["status"]): ChapterProgress {
  return {
    game: "ff5",
    chapter,
    goal: "测试",
    revision: 1,
    startedAt: "2026-11-23T00:00:00.000Z",
    updatedAt: "2026-11-23T00:00:00.000Z",
    finishedAt: status === "done" ? "2026-11-23T00:01:00.000Z" : null,
    status,
    segment: 0,
    segments: [
      {
        section: "测试",
        stations: [
          {
            index: 0,
            target: { kind: "map", mapId: 501 },
            do: "move",
            status: "pending",
            note: "",
          },
        ],
      },
    ],
    fallbacks: [],
    previousException: null,
  };
}

void test("没有计划和进度时没有所有者", () => {
  assert.equal(ownerOf(null, null), null);
});

void test("已提交但没有进度时是等待执行", () => {
  assert.deepEqual(ownerOf(plan(1), null), { chapter: 1, phase: "waiting" });
  assert.deepEqual(ownerOf(plan(2), progress(1, "done")), { chapter: 2, phase: "waiting" });
});

void test("执行中和阻塞按进度章号接管", () => {
  assert.deepEqual(ownerOf(plan(1), progress(1, "running")), { chapter: 1, phase: "running" });
  assert.deepEqual(ownerOf(null, progress(3, "blocked")), { chapter: 3, phase: "blocked" });
});

void test("完成、异常和中止都把规划权交回模型", () => {
  assert.equal(ownerOf(plan(1), progress(1, "done")), null);
  assert.equal(ownerOf(plan(1), progress(1, "exception")), null);
  assert.equal(ownerOf(plan(1), progress(1, "aborted")), null);
});

void test("等待、执行中、阻塞各有中文说明，并叫模型结束这一轮", () => {
  for (const phase of ["waiting", "running", "blocked"] as const) {
    const text = chapterBusyText({ chapter: 2, phase });
    assert.match(text, /第 2 章/u);
    assert.match(text, /这一轮到此结束/u);
  }
});

void test("ChapterGate 保存提交后的等待状态，并可清空", () => {
  const gate = new ChapterGate();
  assert.equal(gate.current(), null);
  gate.submitted(plan(1));
  assert.deepEqual(gate.current(), { chapter: 1, phase: "waiting" });
  gate.clear();
  assert.equal(gate.current(), null);
});

void test("执行器已启动但进度还没落盘时保持执行中，不被读文件降级成等待", () => {
  const gate = new ChapterGate();
  gate.executing(1);
  assert.deepEqual(gate.adopt(plan(1), null), { chapter: 1, phase: "running" });
  assert.deepEqual(gate.current(), { chapter: 1, phase: "running" });
  gate.adopt(plan(1), progress(1, "done"));
  assert.equal(gate.current(), null);
});
