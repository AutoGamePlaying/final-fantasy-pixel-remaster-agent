import assert from "node:assert/strict";
import test from "node:test";
import { buildChapterRunReport } from "../../../src/runner/report.ts";
import { resumeChapter } from "../../../src/runner/resume.ts";
import { CHEST, ROAD, chapter, chapterOne, fallback, segment, station } from "./plan.ts";
import { createChapterGame } from "./fake-game.ts";
import { harness, readProgress, stationStatus } from "./helpers.ts";

void test("一整章在假游戏里跑完，模型调用是 0", async () => {
  const game = await createChapterGame({ encounterEverySteps: 1 });
  const h = await harness(game.io, game.data, game.graph);
  const plan = chapterOne();
  const result = await h.run(plan, null);

  assert.equal(result.status, "done");
  const progress = await readProgress("ff1", h.progressPath);
  assert.ok(progress);
  assert.equal(progress.status, "done");
  assert.equal(stationStatus(progress, 0, 0), "done");
  assert.equal(stationStatus(progress, 0, 1), "done");
  assert.equal(stationStatus(progress, 0, 2), "done");
  assert.equal(stationStatus(progress, 1, 0), "done");
  assert.equal(stationStatus(progress, 1, 1), "done");
  const end = h.log.byType("run.end").at(-1);
  assert.equal(end?.status, "done");
  assert.equal(end.modelCalls, 0);
  assert.equal(h.log.byType("resume").length, 0);
});

void test("收尾旗标未置位时报章目标没达成，章状态不能完成", async () => {
  const game = await createChapterGame({ encounterEverySteps: 0 });
  const io = {
    ...game.io,
    query: async (query: string, fields?: Parameters<typeof game.io.query>[1]) => {
      if (query === "scenarioflags") {
        return {
          ok: true,
          scenarioflags: { ready: true, flags: { "ScenarioFlag1[1]": 0 }, total: 1 },
        };
      }
      return await game.io.query(query, fields);
    },
  };
  const h = await harness(io, game.data, game.graph);
  const result = await h.run(chapterOne(), null);

  assert.equal(result.status, "blocked");
  assert.match(result.detail, /章目标没达成/u);
  const progress = await readProgress("ff1", h.progressPath);
  assert.equal(progress?.status, "blocked");
  assert.ok(progress);
  assert.match(progress.blockedText ?? "", /ScenarioFlag1\[1\]/u);
});

void test("桥插件读不到剧情旗标时报无法核对，不把站点完成当章完成", async () => {
  const game = await createChapterGame({ encounterEverySteps: 0 });
  const io = {
    ...game.io,
    query: async (query: string, fields?: Parameters<typeof game.io.query>[1]) => {
      if (query === "scenarioflags") {
        return { ok: true, scenarioflags: { ready: false, flags: {}, total: 0 } };
      }
      return await game.io.query(query, fields);
    },
  };
  const h = await harness(io, game.data, game.graph);
  const result = await h.run(chapterOne(), null);

  assert.equal(result.status, "blocked");
  assert.match(result.detail, /章目标无法核对/u);
  const progress = await readProgress("ff1", h.progressPath);
  assert.equal(progress?.status, "blocked");
});

void test("旧桥插件没有 scenarioflags 时不把章目标当成已核对", async () => {
  const game = await createChapterGame({ encounterEverySteps: 0 });
  const io = {
    ...game.io,
    query: async (query: string, fields?: Parameters<typeof game.io.query>[1]) => {
      // The live query turns an old bridge's "未知的 op" into {}, so no member arrives.
      if (query === "scenarioflags") return {};
      return await game.io.query(query, fields);
    },
  };
  const h = await harness(io, game.data, game.graph);
  const result = await h.run(chapterOne(), null);

  assert.equal(result.status, "blocked");
  assert.match(result.detail, /章目标无法核对/u);
  const progress = await readProgress("ff1", h.progressPath);
  assert.equal(progress?.status, "blocked");
});

void test("可选站失败被跳过并记录，后面的站继续跑", async () => {
  const game = await createChapterGame({ encounterEverySteps: 1 });
  const h = await harness(game.io, game.data, game.graph);
  const base = chapterOne();
  const first = base.segments[0];
  const second = base.segments[1];
  assert.ok(first);
  assert.ok(second);
  const plan = {
    ...base,
    segments: [
      first,
      {
        ...second,
        stations: [
          station(0, "move", { kind: "map" as const, mapId: 999 }, { optional: true }),
          station(1, "move", ROAD),
        ],
      },
    ],
  };
  const result = await h.run(plan, null);

  assert.equal(result.status, "done");
  const progress = await readProgress("ff1", h.progressPath);
  assert.ok(progress);
  assert.equal(stationStatus(progress, 1, 0), "skipped");
  assert.match(progress.segments[1]?.stations[0]?.note ?? "", /999|没有地图/u);
  assert.ok(h.log.byType("fallback").some((event) => event.kind === "skip"));
});

void test("中途崩溃后从最后完成的站续跑，之前完成的站不再执行", async () => {
  const game = await createChapterGame({ encounterEverySteps: 1 });
  const h = await harness(game.io, game.data, game.graph);
  const plan = chapterOne();
  h.log.failAt = { type: "station.start", segment: 0, station: 2 };
  const crashed = await h.run(plan, null);
  assert.equal(crashed.status, "aborted");

  const progress = await readProgress("ff1", h.progressPath);
  assert.ok(progress);
  assert.equal(stationStatus(progress, 0, 0), "done");
  assert.equal(stationStatus(progress, 0, 1), "done");
  assert.equal(stationStatus(progress, 0, 2), "current");
  const beforeResume = h.log.events.length;

  const resumed = await h.run(plan, progress);
  assert.equal(resumed.status, "done");
  const starts = h.log.events.slice(beforeResume).filter((event) => event.type === "station.start");
  assert.equal(starts[0]?.segment, 0);
  assert.equal(starts[0].station, 2);
  assert.equal(
    starts.some((event) => event.segment === 0 && event.station === 0),
    false,
  );
  assert.equal(h.log.byType("resume").length, 1);
  const saved = await readProgress("ff1", h.progressPath);
  assert.equal(saved?.status, "done");
});

void test("--from 从指定段站开始，并把它前面的未完成站记为跳过", async () => {
  const game = await createChapterGame({ encounterEverySteps: 1 });
  const h = await harness(game.io, game.data, game.graph);
  const plan = chapterOne();
  h.log.failAt = { type: "station.start", segment: 0, station: 2 };
  const crashed = await h.run(plan, null);
  assert.equal(crashed.status, "aborted");
  const progress = await readProgress("ff1", h.progressPath);
  assert.ok(progress);
  const before = h.log.events.length;

  const resumed = await h.run(plan, progress, {
    from: { segment: 1, station: 0 },
  });
  assert.equal(resumed.status, "done");
  const starts = h.log.events.slice(before).filter((event) => event.type === "station.start");
  assert.equal(starts[0]?.segment, 1);
  assert.equal(starts[0].station, 0);
  const saved = await readProgress("ff1", h.progressPath);
  assert.ok(saved);
  assert.equal(stationStatus(saved, 0, 2), "skipped");
  assert.match(saved.segments[0]?.stations[2]?.note ?? "", /--from/u);
});

void test("换计划续跑被拒，--abandon 可以放弃旧进度从头跑", async () => {
  const game = await createChapterGame({ encounterEverySteps: 1 });
  const h = await harness(game.io, game.data, game.graph);
  const plan = chapterOne();
  h.log.failAt = { type: "station.start", segment: 0, station: 2 };
  await h.run(plan, null);
  const progress = await readProgress("ff1", h.progressPath);
  assert.ok(progress);

  await assert.rejects(
    h.run({ ...plan, goal: "换了一份计划" }, progress),
    /章进度和当前计划对不上/u,
  );
  const freshPlan = chapter([segment(0, "重来", [station(0, "open", CHEST)])], {
    goal: "换了一份计划",
  });
  const before = h.log.events.length;
  const abandoned = await h.run(freshPlan, progress, { abandon: true });
  assert.equal(abandoned.status, "done");
  const starts = h.log.events.slice(before).filter((event) => event.type === "station.start");
  assert.equal(starts[0]?.segment, 0);
  assert.equal(starts[0].station, 0);
  const saved = await readProgress("ff1", h.progressPath);
  assert.equal(saved?.revision, progress.revision + 1);
});

void test("首领失败且计划不许兜底时整章 blocked，进度和日志都写清原因", async () => {
  const game = await createChapterGame({
    encounterEverySteps: 1,
    failNextBattles: 1,
  });
  const h = await harness(game.io, game.data, game.graph);
  const plan = chapter([segment(0, "首领", [station(0, "boss", { kind: "boss", groupId: 900 })])], {
    fallback: fallback({
      bossLost: { levels: 1, where: { kind: "map", mapId: 12 }, tries: 0 },
    }),
  });
  const result = await h.run(plan, null);

  assert.equal(result.status, "blocked");
  assert.ok(result.blocked);
  assert.match(result.blocked.reason, /首领/u);
  const progress = await readProgress("ff1", h.progressPath);
  assert.ok(progress);
  assert.equal(progress.status, "blocked");
  assert.match(progress.blockedText ?? "", /首领/u);
  assert.equal(stationStatus(progress, 0, 0), "failed");
  const blocked = h.log.byType("blocked").at(-1);
  assert.match(blocked?.reason ?? "", /首领/u);
});

void test("路线兜底重试用尽后整章 blocked，并保留每次尝试", async () => {
  const game = await createChapterGame({ encounterEverySteps: 0 });
  const h = await harness(game.io, game.data, game.graph);
  const plan = chapter([segment(0, "走不到", [station(0, "move", { kind: "map", mapId: 11 })])], {
    fallback: fallback({ retries: 1 }),
  });
  const result = await h.run(plan, null);

  assert.equal(result.status, "blocked");
  const retries = h.log.byType("fallback").filter((event) => event.kind === "retry");
  assert.equal(retries.length, 1);
  const progress = await readProgress("ff1", h.progressPath);
  assert.equal(progress?.status, "blocked");
  assert.match(progress.blockedText ?? "", /走不到|没有|路/u);
});

void test("续跑后的汇总不重复算站、宝箱和战斗", async () => {
  const game = await createChapterGame({ encounterEverySteps: 1 });
  const h = await harness(game.io, game.data, game.graph);
  const plan = chapterOne();
  h.log.failAt = { type: "station.start", segment: 0, station: 2 };
  await h.run(plan, null);
  const progress = await readProgress("ff1", h.progressPath);
  assert.ok(progress);
  await h.run(plan, progress);
  const saved = await readProgress("ff1", h.progressPath);
  assert.ok(saved);

  const report = buildChapterRunReport({
    game: "ff1",
    run: h.log.run,
    events: h.log.events,
    plan,
    progress: saved,
    chapterEvents: h.log.events,
  });
  const stations = report.segments.flatMap((row) => row.stations);
  assert.equal(stations.length, 5);
  const keys = stations.map((row) => `${row.segment}:${row.station}`);
  assert.equal(new Set(keys).size, 5);
  assert.equal(report.chests.opened, 1);
  assert.equal(report.metrics.chestsOpened, 1);
  assert.equal(report.battles.total, 1);
  assert.equal(report.modelCalls, 0);
});

void test("有 beforeStation 闸门时每站开始前（含首站和跨段首站）都调用一次", async () => {
  const game = await createChapterGame({ encounterEverySteps: 0 });
  const h = await harness(game.io, game.data, game.graph);
  const plan = chapterOne();
  const controller = new AbortController();
  const seen: { segment: number; station: number }[] = [];
  const signals: (AbortSignal | undefined)[] = [];

  const result = await h.run(plan, null, {
    signal: controller.signal,
    beforeStation: (at, signal) => {
      seen.push({ segment: at.segment, station: at.station });
      signals.push(signal);
      return Promise.resolve();
    },
  });

  assert.equal(result.status, "done");
  assert.deepEqual(seen, [
    { segment: 0, station: 0 },
    { segment: 0, station: 1 },
    { segment: 0, station: 2 },
    { segment: 1, station: 0 },
    { segment: 1, station: 1 },
  ]);
  assert.ok(signals.every((signal) => signal === controller.signal));
});

void test("beforeStation 等待期间 signal 中止后停在未开始站，不算失败，续跑从同一站开始", async () => {
  const game = await createChapterGame({ encounterEverySteps: 0 });
  const h = await harness(game.io, game.data, game.graph);
  const plan = chapterOne();
  const controller = new AbortController();
  const firstRunSeen: { segment: number; station: number }[] = [];

  const aborted = await h.run(plan, null, {
    signal: controller.signal,
    beforeStation: async (at, signal) => {
      firstRunSeen.push({ segment: at.segment, station: at.station });
      if (at.segment === 0 && at.station === 2) {
        await new Promise<void>((_resolve, reject) => {
          signal?.addEventListener(
            "abort",
            () => {
              const error = new Error("闸门收到取消");
              error.name = "AbortError";
              reject(error);
            },
            { once: true },
          );
          controller.abort(new Error("测试中止闸门"));
        });
      }
    },
  });

  assert.equal(aborted.status, "aborted");
  assert.deepEqual(firstRunSeen, [
    { segment: 0, station: 0 },
    { segment: 0, station: 1 },
    { segment: 0, station: 2 },
  ]);
  const savedAfterAbort = await readProgress("ff1", h.progressPath);
  assert.ok(savedAfterAbort);
  assert.equal(savedAfterAbort.status, "aborted");
  assert.equal(stationStatus(savedAfterAbort, 0, 0), "done");
  assert.equal(stationStatus(savedAfterAbort, 0, 1), "done");
  assert.equal(stationStatus(savedAfterAbort, 0, 2), "pending");
  assert.equal(h.log.byType("warn").length, 0);

  const resumePos = resumeChapter(plan, savedAfterAbort);
  assert.equal(resumePos.segment, 0);
  assert.equal(resumePos.station, 2);
  assert.equal(resumePos.resumed, true);

  // Resume with a new gate: must also call beforeStation before the resumed first station (0:2).
  const resumedSeen: { segment: number; station: number }[] = [];
  const beforeResumeEvents = h.log.events.length;
  const resumed = await h.run(plan, savedAfterAbort, {
    beforeStation: (at) => {
      resumedSeen.push({ segment: at.segment, station: at.station });
      return Promise.resolve();
    },
  });

  assert.equal(resumed.status, "done");
  assert.deepEqual(resumedSeen, [
    { segment: 0, station: 2 },
    { segment: 1, station: 0 },
    { segment: 1, station: 1 },
  ]);
  const starts = h.log.events
    .slice(beforeResumeEvents)
    .filter((event) => event.type === "station.start");
  assert.deepEqual(
    starts.map((event) => ({ segment: event.segment, station: event.station })),
    [
      { segment: 0, station: 2 },
      { segment: 1, station: 0 },
      { segment: 1, station: 1 },
    ],
  );
  const finalProgress = await readProgress("ff1", h.progressPath);
  assert.equal(finalProgress?.status, "done");
});

void test("跨段首站前闸门等待中止时新段未开始，续跑从新段第 0 站开始", async () => {
  const game = await createChapterGame({ encounterEverySteps: 0 });
  const h = await harness(game.io, game.data, game.graph);
  const plan = chapterOne();
  const controller = new AbortController();

  const aborted = await h.run(plan, null, {
    signal: controller.signal,
    beforeStation: async (at, signal) => {
      if (at.segment === 1 && at.station === 0) {
        await new Promise<void>((resolve) => {
          signal?.addEventListener(
            "abort",
            () => {
              resolve();
            },
            { once: true },
          );
          controller.abort();
        });
      }
    },
  });

  assert.equal(aborted.status, "aborted");
  const saved = await readProgress("ff1", h.progressPath);
  assert.ok(saved);
  assert.equal(saved.status, "aborted");
  assert.equal(stationStatus(saved, 0, 2), "done");
  assert.equal(stationStatus(saved, 1, 0), "pending");

  const next = resumeChapter(plan, saved);
  assert.equal(next.segment, 1);
  assert.equal(next.station, 0);

  const resumedSeen: { segment: number; station: number }[] = [];
  const resumed = await h.run(plan, saved, {
    beforeStation: (at) => {
      resumedSeen.push({ segment: at.segment, station: at.station });
      return Promise.resolve();
    },
  });
  assert.equal(resumed.status, "done");
  assert.deepEqual(resumedSeen, [
    { segment: 1, station: 0 },
    { segment: 1, station: 1 },
  ]);
});
