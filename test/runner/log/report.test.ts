/**
 * Task 22: the chapter summary is built from a hand-written structured log against v2 plan
 * types, so counts, Chinese reasons and the §7 chapter metrics are checked without a bridge,
 * game or model.
 */

import assert from "node:assert/strict";
import { execFile } from "node:child_process";
import { mkdir, mkdtemp, rm, writeFile } from "node:fs/promises";
import { tmpdir } from "node:os";
import { join } from "node:path";
import test from "node:test";
import { promisify } from "node:util";
import {
  buildChapterRunReport,
  formatChapterRunReport,
  type ChapterPlan,
  type ChapterProgress,
  type RunEvent,
  type RunEventInput,
} from "../../../src/runner/index.ts";
import { REPO } from "../../../src/shared/index.ts";

const execFileAsync = promisify(execFile);

function planBase(): ChapterPlan {
  return {
    version: 2,
    chapter: 2,
    goal: "跑完第二章",
    endEvent: { kind: "event", mapId: 9001, file: "ev_test.json", entityId: 7 },
    segments: [
      {
        version: 2,
        index: 0,
        section: "第一节",
        goal: "第一节目标",
        prep: { jobs: [], equip: "keep", buy: [], rows: [] },
        stations: [
          {
            index: 0,
            target: { kind: "chest", mapId: 10, flagId: 12 },
            do: "open",
            why: "宝箱 帐篷",
          },
          { index: 1, target: { kind: "map", mapId: 10, name: "测试地图" }, do: "move" },
          {
            index: 2,
            target: { kind: "boss", groupId: 9, name: "风之水晶" },
            do: "boss",
          },
        ],
        battle: [],
        bosses: [],
        turnBack: [],
      },
      {
        version: 2,
        index: 1,
        section: "第二节",
        goal: "第二节目标",
        prep: { jobs: [], equip: "keep", buy: [], rows: [] },
        stations: [
          { index: 0, target: { kind: "hiddenItem", mapId: 11, flagId: 8 }, do: "open" },
          {
            index: 1,
            target: { kind: "savePoint", mapId: 11, cell: [4, 5] },
            do: "save",
          },
        ],
        battle: [],
        bosses: [],
        turnBack: [],
      },
    ],
    growth: [],
    fallback: {
      retries: 1,
      bossLost: { levels: 2, where: null, tries: 2 },
      skipOptional: true,
      healBelowPct: 30,
    },
  };
}

function planWithSkipped(): ChapterPlan {
  return {
    ...planBase(),
    skipped: [
      {
        kind: "chest",
        target: { kind: "chest", mapId: 12, flagId: 3 },
        why: "测试故意放弃宝箱",
      },
      {
        kind: "hidden",
        target: { kind: "hiddenItem", mapId: 12, flagId: 4 },
        why: "测试故意放弃隐藏道具",
      },
    ],
  };
}

function event(
  run: string,
  input: RunEventInput & { segment: number; station?: number },
): RunEvent {
  const { segment, station, ...rest } = input;
  return {
    at: "2026-11-12T10:00:00.000Z",
    run,
    chapter: 2,
    segment,
    section: segment === 0 ? "第一节" : "第二节",
    station: station ?? null,
    ...rest,
  };
}

function progressFor(plan: ChapterPlan): ChapterProgress {
  return {
    game: "ff5",
    chapter: plan.chapter,
    goal: plan.goal,
    revision: 1,
    startedAt: "2026-11-12T10:00:00.000Z",
    updatedAt: "2026-11-12T10:03:00.000Z",
    finishedAt: null,
    status: "exception",
    segment: 0,
    segments: plan.segments.map((segment, segmentIndex) => ({
      section: segment.section,
      stations: segment.stations.map((station, stationIndex) => {
        const done = segmentIndex === 0 && stationIndex < 2;
        return {
          index: stationIndex,
          target: station.target,
          do: station.do,
          status: done ? ("done" as const) : ("pending" as const),
          note: done ? (stationIndex === 0 ? "开了帐篷" : "走到了") : "",
        };
      }),
    })),
    fallbacks: [],
    previousException: null,
  };
}

function sampleEvents(): RunEvent[] {
  return [
    event("r1", { type: "run.start", segment: 0, note: "跑完第二章" }),
    event("r1", { type: "segment.start", segment: 0 }),
    event("r1", {
      type: "station.start",
      segment: 0,
      station: 0,
      do: "open",
      to: "10:2,2",
      attempt: 1,
    }),
    event("r1", {
      type: "station.end",
      segment: 0,
      station: 0,
      do: "open",
      to: "10:2,2",
      result: "done",
      note: "开了帐篷",
      evidence: ["对话/剧情"],
      ms: 1200,
      attempt: 1,
    }),
    event("r1", {
      type: "chest",
      segment: 0,
      station: 0,
      map: 10,
      cell: [2, 2],
      item: "帐篷",
      opened: true,
      result: "done",
    }),
    event("r1", {
      type: "station.start",
      segment: 0,
      station: 1,
      do: "move",
      to: "10:3,3",
      attempt: 1,
    }),
    event("r1", {
      type: "station.end",
      segment: 0,
      station: 1,
      do: "move",
      to: "10:3,3",
      result: "done",
      note: "走到了",
      ms: 900,
      attempt: 1,
    }),
    event("r1", {
      type: "battle",
      segment: 0,
      station: 2,
      kind: "boss",
      enemies: ["风之水晶"],
      won: true,
      ms: 5000,
    }),
    event("r1", { type: "level", segment: 0, member: "巴兹", fromLevel: 10, toLevel: 11 }),
    event("r1", {
      type: "heal",
      segment: 0,
      station: 1,
      beforeHp: 20,
      afterHp: 100,
      used: "恢复药",
    }),
    event("r1", { type: "segment.end", segment: 0, status: "done", ms: 8000 }),
    event("r1", { type: "segment.start", segment: 1 }),
    event("r1", { type: "resume", segment: 1, from: 0, skipped: [2], note: "续跑" }),
    event("r1", {
      type: "station.start",
      segment: 1,
      station: 0,
      do: "open",
      to: "11:4,4",
      attempt: 1,
    }),
    event("r1", {
      type: "station.end",
      segment: 1,
      station: 0,
      do: "open",
      to: "11:4,4",
      result: "skipped",
      note: "走不到 (4,4)",
      reason: "走不到 (4,4)",
      ms: 800,
      attempt: 1,
    }),
    event("r1", {
      type: "chest",
      segment: 1,
      station: 0,
      map: 11,
      cell: [4, 4],
      item: "眼药",
      opened: false,
      result: "skipped",
      reason: "走不到 (4,4)",
    }),
    event("r1", {
      type: "fallback",
      segment: 1,
      station: 0,
      kind: "skip",
      reason: "始终到不了，按兜底跳过:走不到 (4,4)",
    }),
    event("r1", {
      type: "station.start",
      segment: 1,
      station: 1,
      do: "move",
      to: "11:5,5",
      attempt: 1,
    }),
    event("r1", {
      type: "station.end",
      segment: 1,
      station: 1,
      do: "move",
      to: "11:5,5",
      result: "failed",
      note: "走不到地图 11",
      reason: "走不到地图 11",
      ms: 1500,
      attempt: 1,
    }),
    event("r1", {
      type: "fallback",
      segment: 1,
      station: 1,
      kind: "retry",
      reason: "换新路线重试 1/1",
    }),
    event("r1", {
      type: "blocked",
      segment: 1,
      station: 1,
      reason: "等待修复：第 2 节第 2 站：走不到地图 11",
    }),
    event("r1", {
      type: "run.end",
      segment: 1,
      station: 1,
      status: "exception",
      ms: 180_000,
      fallbacks: 2,
      modelCalls: 0,
      battles: 1,
      note: "走不到地图 11",
    }),
  ];
}

void test("a retried prefix keeps the first real evidence and time, and unstarted segments stay pending", () => {
  const plan = planBase();
  const events: RunEvent[] = [
    event("r1", { type: "run.start", segment: 0, note: "跑完第二章" }),
    event("r1", { type: "segment.start", segment: 0 }),
    event("r1", {
      type: "station.start",
      segment: 0,
      station: 0,
      do: "open",
      to: "10:2,2",
      attempt: 1,
    }),
    event("r1", {
      type: "station.end",
      segment: 0,
      station: 0,
      do: "open",
      to: "10:2,2",
      result: "done",
      evidence: ["宝箱打开了", "对话/剧情"],
      note: "第 1 站 完成:开了帐篷",
      ms: 1200,
      attempt: 1,
    }),
    event("r1", {
      type: "chest",
      segment: 0,
      station: 0,
      map: 10,
      cell: [2, 2],
      item: "帐篷",
      opened: true,
      result: "done",
    }),
    event("r1", {
      type: "station.start",
      segment: 0,
      station: 1,
      do: "move",
      to: "10:3,3",
      attempt: 1,
    }),
    event("r1", {
      type: "station.end",
      segment: 0,
      station: 1,
      do: "move",
      to: "10:3,3",
      result: "done",
      evidence: ["脚本移动", "开战"],
      note: "第 2 站 完成:剧情移动",
      ms: 53_269,
      attempt: 1,
    }),
    // The chapter's retry re-marks the finished prefix done before retrying station 3.
    event("r1", {
      type: "station.end",
      segment: 0,
      station: 0,
      do: "open",
      to: "10:2,2",
      result: "done",
      evidence: [],
      note: "重试前已完成，从这里接着走",
      ms: null,
      attempt: 0,
    }),
    event("r1", {
      type: "chest",
      segment: 0,
      station: 0,
      map: 10,
      cell: [2, 2],
      item: "帐篷",
      opened: true,
      result: "done",
      note: "重试前已完成，从这里接着走",
    }),
    event("r1", {
      type: "station.end",
      segment: 0,
      station: 1,
      do: "move",
      to: "10:3,3",
      result: "done",
      evidence: [],
      note: "重试前已完成，从这里接着走",
      ms: null,
      attempt: 0,
    }),
    event("r1", { type: "segment.end", segment: 0, status: "done", ms: 8000 }),
    event("r1", {
      type: "run.end",
      segment: 0,
      status: "done",
      ms: 180_000,
      modelCalls: 0,
    }),
  ];
  const report = buildChapterRunReport({
    game: "ff5",
    run: "r1",
    events,
    plan,
    progress: progressFor(plan),
  });
  const first = report.segments[0]?.stations[0];
  assert.ok(first !== undefined);
  assert.equal(first.result, "done");
  assert.deepEqual(first.evidence, ["宝箱打开了", "对话/剧情"]);
  assert.equal(first.ms, 1200);
  assert.match(first.note, /开了帐篷/u);
  assert.equal(first.attempts, 1);
  const second = report.segments[0]?.stations[1];
  assert.ok(second !== undefined);
  assert.deepEqual(second.evidence, ["脚本移动", "开战"]);
  assert.equal(second.ms, 53_269);
  assert.match(second.note, /剧情移动/u);
  const secondSegment = report.segments[1];
  assert.ok(secondSegment !== undefined);
  assert.equal(secondSegment.status, "pending");
  assert.ok(secondSegment.stations.every((station) => station.result === "pending"));
  assert.match(formatChapterRunReport(report), /段 2「第二节」pending/u);
});

void test("a station-error fallback reports the exception detail from the same log event", () => {
  const events = sampleEvents();
  events.push(
    event("r1", {
      type: "fallback",
      segment: 1,
      station: 1,
      kind: "retry",
      reason: "station-error",
      note: "假游戏不支持测试指令",
    }),
  );

  const report = buildChapterRunReport({
    game: "ff5",
    run: "r1",
    events,
    plan: planBase(),
    progress: null,
  });

  assert.equal(report.fallbacks.items.at(-1)?.reason, "假游戏不支持测试指令");
});

void test("the report counts stations, chests, fallbacks, battles, levels, heals and §7 metrics", () => {
  const report = buildChapterRunReport({
    game: "ff5",
    run: "r1",
    events: sampleEvents(),
    plan: planBase(),
    progress: null,
  });
  assert.equal(report.chapter, 2);
  assert.equal(report.status, "exception");
  assert.equal(report.minutes, 3);
  assert.equal(report.modelCalls, 0);
  assert.deepEqual(report.fallbacks.byKind, { skip: 1, retry: 1 });
  assert.equal(report.fallbacks.total, 2);
  assert.equal(report.chests.planned, 2);
  assert.equal(report.chests.opened, 1);
  assert.equal(report.chests.skipped, 1);
  assert.match(report.chests.skippedItems[0]?.reason ?? "", /走不到 \(4,4\)/u);
  assert.equal(report.battles.total, 1);
  assert.equal(report.battles.boss.won, 1);
  assert.equal(report.levels.length, 1);
  assert.equal(report.heals.length, 1);
  assert.match(report.blocked?.reason ?? "", /走不到地图 11/u);
  assert.equal(report.metrics.blocked, 1);
  assert.equal(report.metrics.repeatedBlocks, 0);
  assert.equal(report.metrics.modelCalls, 0);
  assert.equal(report.metrics.chestsOpened, 1);
  const failed = report.segments[1]?.stations[1];
  assert.ok(failed !== undefined);
  assert.equal(failed.result, "failed");
  assert.equal(failed.attempts, 1);
  assert.match(failed.reason ?? "", /走不到地图 11/u);
  const skipped = report.segments[1]?.stations[0];
  assert.ok(skipped !== undefined);
  assert.equal(skipped.result, "skipped");
  assert.match(skipped.reason ?? "", /走不到 \(4,4\)/u);
  const text = formatChapterRunReport(report);
  assert.match(text, /宝箱\/隐藏道具: 计划 2，开 1，跳过 1/u);
  assert.match(text, /兜底: 2 次 \(skip 1、retry 1\)/u);
  assert.match(text, /等待修复: 第 2 节第 2 站：走不到地图 11/u);
  assert.match(text, /升级: 1 次/u);
  assert.match(text, /回复: 1 次/u);
  assert.match(text, /指标: 阻塞 1 次（同因重复 0 次） · 模型调用 0 次 · 宝箱开 1 个/u);
});

void test("升级次数按队员等级的实际变化累加，而不是事件条数", () => {
  const report = buildChapterRunReport({
    game: "ff5",
    run: "r1",
    events: [
      event("r1", { type: "level", segment: 0, member: "巴兹", fromLevel: 10, toLevel: 11 }),
      event("r1", { type: "level", segment: 0, member: "巴兹", fromLevel: 11, toLevel: 13 }),
      event("r1", { type: "level", segment: 0, member: "蕾娜", fromLevel: 8, toLevel: 9 }),
    ],
    plan: null,
    progress: null,
  });

  assert.equal(report.levels.length, 2);
  assert.equal(report.levelsGained, 4);
  assert.match(formatChapterRunReport(report), /升级: 4 次 \(巴兹 10→13、蕾娜 8→9\)/u);
});

void test("chapter metrics count repeated blocks and chests across runs", () => {
  const runOne: RunEvent[] = [
    event("r1", { type: "run.start", segment: 0 }),
    event("r1", {
      type: "blocked",
      segment: 1,
      station: 1,
      reason: "等待修复：去船边没走到 (1, 2)：准备:巴兹 换职业:测试一",
    }),
    event("r1", {
      type: "blocked",
      segment: 0,
      station: 0,
      reason: "去船边没走到 (3, 4)；准备:巴兹 换职业:测试二",
    }),
    event("r1", {
      type: "chest",
      segment: 0,
      station: 0,
      map: 10,
      cell: [2, 2],
      item: "帐篷",
      opened: true,
    }),
    event("r1", { type: "run.end", segment: 1, status: "exception", modelCalls: 0 }),
  ];
  const runTwo: RunEvent[] = [
    event("r2", { type: "run.start", segment: 0 }),
    event("r2", {
      type: "blocked",
      segment: 1,
      station: 1,
      reason: "等待修复：去船边没走到 (5, 6)：准备:巴兹 换职业:测试三",
    }),
    // The same chest opened again on resume must count once.
    event("r2", {
      type: "chest",
      segment: 0,
      station: 0,
      map: 10,
      cell: [2, 2],
      item: "帐篷",
      opened: true,
    }),
    event("r2", {
      type: "chest",
      segment: 1,
      station: 0,
      map: 11,
      cell: [4, 4],
      item: "眼药",
      opened: true,
    }),
    event("r2", { type: "run.end", segment: 1, status: "exception", modelCalls: 2 }),
  ];
  const report = buildChapterRunReport({
    game: "ff5",
    run: "r1",
    events: runOne,
    plan: null,
    progress: null,
    chapter: 2,
    chapterEvents: [...runOne, ...runTwo],
  });
  assert.equal(report.modelCalls, 0);
  assert.equal(report.metrics.blocked, 3);
  assert.equal(report.metrics.repeatedBlocks, 1);
  assert.deepEqual(report.metrics.repeatedGroups, [
    {
      key: "2:1:1:去船边没走到",
      chapter: 2,
      segment: 1,
      station: 1,
      reason: "去船边没走到",
      count: 2,
    },
  ]);
  assert.equal(report.metrics.modelCalls, 2);
  assert.equal(report.metrics.chestsOpened, 2);
  const text = formatChapterRunReport(report);
  assert.match(text, /指标: 阻塞 3 次（同因重复 1 次） · 模型调用 2 次 · 宝箱开 2 个/u);
  assert.match(text, /重复阻塞: 第 2 节第 2 站「去船边没走到」×2/u);
});

void test("same reason head on different stations stays in different groups", () => {
  const events: RunEvent[] = [
    event("r1", { type: "run.start", segment: 0 }),
    event("r1", {
      type: "blocked",
      segment: 0,
      station: 0,
      reason: "去船边没走到 (1, 2)：准备:巴兹 换职业:测试一",
    }),
    event("r1", {
      type: "blocked",
      segment: 0,
      station: 1,
      reason: "去船边没走到 (3, 4)：准备:巴兹 换职业:测试二",
    }),
  ];
  const report = buildChapterRunReport({
    game: "ff5",
    run: "r1",
    events,
    plan: null,
    progress: null,
    chapter: 2,
    chapterEvents: events,
  });
  assert.equal(report.metrics.blocked, 2);
  assert.equal(report.metrics.repeatedBlocks, 0);
  assert.deepEqual(report.metrics.repeatedGroups, []);
  assert.doesNotMatch(formatChapterRunReport(report), /重复阻塞:/u);
});

void test("repeated groups are sorted by count and the text lists only the top five", () => {
  const events: RunEvent[] = [event("r1", { type: "run.start", segment: 0 })];
  for (const [station, count] of [6, 5, 4, 3, 2, 2].entries()) {
    for (let index = 0; index < count; index += 1) {
      events.push(
        event("r1", {
          type: "blocked",
          segment: 0,
          station,
          reason: `问题${station} (${index}, ${index})：准备:第 ${index + 1} 次`,
        }),
      );
    }
  }
  const report = buildChapterRunReport({
    game: "ff5",
    run: "r1",
    events,
    plan: null,
    progress: null,
    chapter: 2,
    chapterEvents: events,
  });
  assert.deepEqual(
    report.metrics.repeatedGroups.map((group) => [group.station, group.count]),
    [
      [0, 6],
      [1, 5],
      [2, 4],
      [3, 3],
      [4, 2],
      [5, 2],
    ],
  );
  assert.equal(report.metrics.repeatedBlocks, 16);
  const text = formatChapterRunReport(report);
  assert.match(text, /第 1 节第 1 站「问题0」×6/u);
  assert.match(text, /第 1 节第 5 站「问题4」×2/u);
  assert.doesNotMatch(text, /第 1 节第 6 站「问题5」/u);
});

void test("v2 plan stations use target ids for display and skipped collection targets", () => {
  const report = buildChapterRunReport({
    game: "ff5",
    run: "r1",
    events: [
      event("r1", { type: "run.start", segment: 0 }),
      event("r1", { type: "run.end", segment: 1, status: "done", modelCalls: 0 }),
    ],
    plan: planWithSkipped(),
    progress: null,
  });
  const chest = report.segments[0]?.stations[0];
  assert.ok(chest !== undefined);
  assert.equal(chest.do, "open");
  assert.equal(chest.to, "宝箱 10:12");
  assert.equal(chest.map, 10);
  assert.equal(chest.cell, null);
  assert.equal(chest.result, "pending");
  const exit = report.segments[0]?.stations[1];
  assert.ok(exit !== undefined);
  assert.equal(exit.to, "测试地图（地图 10）");
  assert.equal(exit.map, 10);
  const save = report.segments[1]?.stations[1];
  assert.ok(save !== undefined);
  assert.equal(save.to, "存档点 11:4,5");
  assert.deepEqual(save.cell, [4, 5]);
  assert.equal(report.chests.planned, 4);
  assert.equal(report.chests.opened, 0);
  assert.equal(report.chests.skipped, 2);
  assert.deepEqual(
    report.chests.skippedItems.map((item) => [item.item, item.reason]),
    [
      ["宝箱", "测试故意放弃宝箱"],
      ["隐藏道具", "测试故意放弃隐藏道具"],
    ],
  );
});

void test("the report command prints the same counts and metrics as JSON", async (context) => {
  const directory = await mkdtemp(join(tmpdir(), "ffpr-chapter-report-"));
  context.after(async () => {
    await rm(directory, { recursive: true, force: true });
  });
  const runDirectory = join(directory, "run");
  await mkdir(runDirectory, { recursive: true });
  const events = sampleEvents();
  await writeFile(
    join(runDirectory, "run-ff5.jsonl"),
    `${events.map((line) => JSON.stringify(line)).join("\n")}\n`,
    "utf8",
  );
  await writeFile(
    join(runDirectory, "chapter-plan-ff5.json"),
    `${JSON.stringify({ game: "ff5", current: planBase(), history: {} }, null, 2)}\n`,
    "utf8",
  );
  const script = join(REPO, "src", "host", "cli", "chapter-report.ts");
  const { stdout } = await execFileAsync(process.execPath, [
    script,
    "--deps",
    directory,
    "--game",
    "ff5",
    "--run",
    "r1",
    "--json",
  ]);
  const parsed: unknown = JSON.parse(stdout);
  assert.equal(typeof parsed, "object");
  const report = parsed as {
    chests: { opened: number };
    fallbacks: { total: number };
    metrics: { blocked: number; modelCalls: number; chestsOpened: number };
  };
  assert.equal(report.chests.opened, 1);
  assert.equal(report.fallbacks.total, 2);
  assert.equal(report.metrics.blocked, 1);
  assert.equal(report.metrics.modelCalls, 0);
  assert.equal(report.metrics.chestsOpened, 1);

  const last = await execFileAsync(process.execPath, [
    script,
    "--deps",
    directory,
    "--game",
    "ff5",
    "--last",
    "--chapter",
    "2",
  ]);
  assert.match(last.stdout, /章 2/u);
  assert.match(last.stdout, /指标: 阻塞 1 次（同因重复 0 次）/u);
});
