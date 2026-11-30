import assert from "node:assert/strict";
import test from "node:test";
import type { GameIO, Reply } from "../../../src/io/index.ts";
import { isRunEvent } from "../../../src/runner/log.ts";
import { runSegment, runStation } from "../../../src/runner/station/index.ts";
import type { Strategy } from "../../../src/skills/index.ts";
import { FakeStoryIO } from "../../fixtures/skills/story/fake-story-io.ts";
import { createFakeGame, emptyBehaviors, fixtureGameData } from "./fake-game.ts";
import { MemoryLog, runnerContext, segment, station, stationContext } from "./helpers.ts";

const STEP = { kind: "event" as const, mapId: 10, file: "ev_step.json", entityId: 21 };
const STORY = { kind: "event" as const, mapId: 10, file: "ev_story.json", entityId: 7 };
const CHEST = { kind: "chest" as const, mapId: 10, flagId: 11 };
const MAP_13 = { kind: "map" as const, mapId: 13 };
const MAP_14 = { kind: "map" as const, mapId: 14 };
const DEFEND_TABLE: Strategy = {
  version: 2,
  roles: {},
  reactions: [],
  phases: [],
  rules: [{ who: "all", do: "防御" }],
};

function asRecord(value: unknown): Record<string, unknown> {
  return typeof value === "object" && value !== null ? (value as Record<string, unknown>) : {};
}

function cutsceneDialogSample(base: Reply, mapId: number, line: string): Reply {
  const sample = asRecord(base.sample);
  return {
    ...base,
    sample: {
      ...sample,
      scene: { name: "Field", state: "Event" },
      user: { ...asRecord(sample.user), mapId },
      dialog: { open: true, playing: true, speaker: "蕾娜", lines: [line] },
      choice: null,
    },
  };
}

function cutscenePos(base: Reply, mapId: number, state: string): Reply {
  return {
    ...base,
    pos: { ...asRecord(base.pos), map: mapId, state },
  };
}

void test("踩格后第一次观察是 Player、下一次才变成对话时，本站翻完剧情后才完成且下一站从正确地图寻路", async () => {
  const fake = await createFakeGame({ mapId: 10, cell: [2, 2] }, emptyBehaviors(), {
    encounterEverySteps: 0,
  });
  let phase: "idle" | "waiting" | "cutscene" | "done" = "idle";
  let storyCount = 0;
  const io: GameIO = {
    send: async (op, fields = {}, waitMs) => {
      if (op === "story" && phase === "cutscene") {
        storyCount += 1;
        phase = "done";
        return {
          ok: true,
          error: null,
          stop: "free",
          kind: null,
          options: [],
          pages: 2,
          map: 10,
          cell: [2, 1],
        };
      }
      const reply = await fake.io.send(op, fields, waitMs);
      if (op === "walkpath" && phase === "idle") {
        const cell = fake.state.snapshot().position.cell;
        if (cell[0] === 2 && cell[1] === 1) phase = "waiting";
      }
      if (op === "pos" && phase === "cutscene") return cutscenePos(reply, 578, "Event");
      return reply;
    },
    query: async (query, fields = {}) => {
      const reply = await fake.io.query(query, fields);
      if (query === "sample" && phase === "cutscene") {
        return cutsceneDialogSample(reply, 578, "唔……");
      }
      return reply;
    },
    runPs: fake.io.runPs.bind(fake.io),
    sleep: async (ms) => {
      await fake.io.sleep(ms);
      if (phase === "waiting") phase = "cutscene";
    },
    now: fake.io.now.bind(fake.io),
  };

  const log = new MemoryLog();
  const plan = segment([station(0, "story", STEP), station(1, "move", MAP_14)]);
  const result = await runSegment(runnerContext(io, fake.data, log), plan);

  assert.equal(result.kind, "done", result.kind === "failed" ? result.failed.result.detail : "");
  assert.equal(storyCount, 1);
  assert.equal(phase, "done");
  assert.equal(fake.state.snapshot().position.mapId, 14);
  const firstEnd = log.byType("station.end").find((event) => event.station === 0);
  assert.ok(firstEnd);
  assert.equal(firstEnd.result, "done");
  assert.ok(firstEnd.evidence?.some((line) => line.includes("翻剧情")));
  assert.equal(log.byType("presettle").length, 0);
});

void test("一站开始时还停在对话框里，先翻完再动作并记 presettle 日志", async () => {
  const fake = await createFakeGame({ mapId: 10, cell: [2, 2] }, emptyBehaviors(), {
    encounterEverySteps: 0,
  });
  let inCutscene = true;
  const order: string[] = [];
  const io: GameIO = {
    send: async (op, fields = {}, waitMs) => {
      if (op === "story" && inCutscene) {
        order.push("story");
        inCutscene = false;
        return {
          ok: true,
          error: null,
          stop: "free",
          kind: null,
          options: [],
          pages: 2,
          map: 10,
          cell: [2, 2],
        };
      }
      if (op === "walkpath") order.push("walkpath");
      const reply = await fake.io.send(op, fields, waitMs);
      if (op === "pos" && inCutscene) return cutscenePos(reply, 578, "Event");
      return reply;
    },
    query: async (query, fields = {}) => {
      const reply = await fake.io.query(query, fields);
      if (query === "sample" && inCutscene) return cutsceneDialogSample(reply, 578, "残留对话");
      return reply;
    },
    runPs: fake.io.runPs.bind(fake.io),
    sleep: fake.io.sleep.bind(fake.io),
    now: fake.io.now.bind(fake.io),
  };

  const log = new MemoryLog();
  const move = station(0, "move", MAP_14);
  const ctx = stationContext(io, fake.data, log, segment([move]));
  const result = await runStation(ctx, move);

  assert.equal(result.kind, "done", result.detail);
  assert.equal(fake.state.snapshot().position.mapId, 14);
  assert.equal(order[0], "story");
  assert.ok(order.includes("walkpath"));
  const pre = log.byType("presettle");
  assert.equal(pre.length, 1);
  const firstPre = pre[0];
  assert.ok(firstPre);
  assert.equal(firstPre.kind, "dialog");
  assert.equal(firstPre.map, 10);
  assert.match(firstPre.used ?? "", /翻剧情（2 页）/u);
  assert.match(firstPre.note ?? "", /地图 578.*翻剧情（2 页）.*地图 10/u);
  assert.equal(
    isRunEvent({
      at: "2026-11-24T00:00:00.000Z",
      run: "r1",
      chapter: 1,
      segment: 0,
      section: "测试段",
      station: 0,
      ...firstPre,
    }),
    true,
  );
});

void test("一站开始时有选项且本站是 choose 时保留选项交给本站", async () => {
  const fake = await createFakeGame({ mapId: 10, cell: [2, 2] }, emptyBehaviors(), {
    encounterEverySteps: 0,
  });
  let openChoice: { options: string[]; cursor: number } | null = {
    options: ["继续", "离开"],
    cursor: 0,
  };
  let chosen: { index: number; option: string } | null = null;
  let storyCalls = 0;
  const io: GameIO = {
    send: async (op, fields = {}, waitMs) => {
      if (op === "story") storyCalls += 1;
      if (op === "keys" && openChoice !== null) {
        const keys = Array.isArray(fields.keys)
          ? fields.keys.filter((item): item is string => typeof item === "string")
          : [];
        for (const raw of keys) {
          const name = raw.split(":")[0] ?? raw;
          if (name === "Down") {
            openChoice.cursor = Math.min(openChoice.options.length - 1, openChoice.cursor + 1);
          } else if (name === "Up") {
            openChoice.cursor = Math.max(0, openChoice.cursor - 1);
          } else if (name === "Enter" || name === "TextEnter") {
            const index = openChoice.cursor;
            chosen = { index, option: openChoice.options[index] ?? String(index) };
            openChoice = null;
            break;
          }
        }
        return { ok: true, sent: keys.length, via: "game", error: null };
      }
      const reply = await fake.io.send(op, fields, waitMs);
      if (op === "pos" && openChoice !== null) return cutscenePos(reply, 10, "Event");
      return reply;
    },
    query: async (query, fields = {}) => {
      const reply = await fake.io.query(query, fields);
      if (query !== "sample" || openChoice === null) return reply;
      const sample = asRecord(reply.sample);
      return {
        ...reply,
        sample: {
          ...sample,
          scene: { name: "Field", state: "Event" },
          dialog: { open: true, playing: false, speaker: null, lines: ["要换人掌舵吗？"] },
          choice: {
            select: {
              open: true,
              options: [...openChoice.options],
              labels: [...openChoice.options],
              cursor: openChoice.cursor,
            },
            multiple: null,
          },
        },
      };
    },
    runPs: fake.io.runPs.bind(fake.io),
    sleep: fake.io.sleep.bind(fake.io),
    now: fake.io.now.bind(fake.io),
  };

  const log = new MemoryLog();
  const plan = station(0, "choose", STORY, { choose: 1 });
  const ctx = stationContext(io, fake.data, log, segment([plan]));
  const result = await runStation(ctx, plan);

  assert.equal(result.kind, "done", result.detail);
  assert.deepEqual(chosen, { index: 1, option: "离开" });
  assert.equal(storyCalls, 0);
  assert.equal(log.byType("presettle").length, 0);
});

void test("一站开始时有选项但本站不是 choose 时不替模型选、照旧停下", async () => {
  const fake = await createFakeGame({ mapId: 10, cell: [2, 2] }, emptyBehaviors(), {
    encounterEverySteps: 0,
  });
  let keysSent = 0;
  const io: GameIO = {
    send: async (op, fields = {}, waitMs) => {
      if (op === "keys") keysSent += 1;
      const reply = await fake.io.send(op, fields, waitMs);
      if (op === "pos") return cutscenePos(reply, 10, "Event");
      return reply;
    },
    query: async (query, fields = {}) => {
      const reply = await fake.io.query(query, fields);
      if (query !== "sample") return reply;
      const sample = asRecord(reply.sample);
      return {
        ...reply,
        sample: {
          ...sample,
          scene: { name: "Field", state: "Event" },
          dialog: { open: true, playing: false, speaker: null, lines: ["未计划问题"] },
          choice: {
            select: { open: true, options: ["继续", "离开"], labels: ["继续", "离开"], cursor: 0 },
            multiple: null,
          },
        },
      };
    },
    runPs: fake.io.runPs.bind(fake.io),
    sleep: fake.io.sleep.bind(fake.io),
    now: fake.io.now.bind(fake.io),
  };

  const log = new MemoryLog();
  const open = station(0, "open", CHEST);
  const ctx = stationContext(io, fake.data, log, segment([open]));
  const result = await runStation(ctx, open);

  assert.equal(result.kind, "needs-handling");
  assert.equal(result.need, "unanswered-choice");
  assert.deepEqual(result.choice?.options, ["继续", "离开"]);
  assert.equal(keysSent, 0);
  assert.equal(log.byType("presettle").length, 0);
});

void test("一站开始时在战斗中，先按规则表打完再执行本站动作", async () => {
  const fake = await createFakeGame({ mapId: 12, cell: [1, 1] }, emptyBehaviors(), {
    encounterEverySteps: 1,
  });
  await fake.io.send("walkpath", { path: [[2, 1]] });
  assert.equal(fake.state.snapshot().scene, "battle");

  const log = new MemoryLog();
  const move = station(0, "move", MAP_13);
  const plan = segment([move], {
    battle: [{ maps: [12], tables: [DEFEND_TABLE] }],
  });
  const ctx = stationContext(fake.io, fake.data, log, plan);
  const result = await runStation(ctx, move);

  assert.equal(result.kind, "done", result.detail);
  assert.equal(fake.state.snapshot().position.mapId, 13);
  assert.ok(log.byType("battle").length >= 1);
  assert.equal(log.byType("battle")[0]?.won, true);
  const pre = log.byType("presettle");
  assert.equal(pre.length, 1);
  const firstPre = pre[0];
  assert.ok(firstPre);
  assert.equal(firstPre.kind, "battle");
  assert.equal(firstPre.map, 12);
  assert.match(firstPre.used ?? "", /打完战斗/u);
});

void test("一站开始时画面载入超过 30 秒，照载入等待的现有失败结果结束", async () => {
  const world = new FakeStoryIO();
  world.state = "ChangeMap";
  world.map = 10;
  const data = await fixtureGameData();
  const log = new MemoryLog();
  const move = station(0, "move", MAP_14);
  const ctx = stationContext(world, data, log, segment([move]));

  const result = await runStation(ctx, move);

  assert.equal(result.kind, "needs-handling");
  assert.equal(result.need, "loading");
  assert.match(result.detail, /画面载入超过 30 秒还没结束/u);
  assert.ok(world.now() >= 30_000);
  assert.equal(log.byType("presettle").length, 0);
  assert.equal(log.byType("blocked")[0]?.reason, "loading");
  assert.equal(
    world.calls.some((call) => call.op === "walkpath"),
    false,
  );
});

void test("一站开始时残留剧情卡住，按 story-failed 原样结束且不执行本站动作", async () => {
  const world = new FakeStoryIO();
  world.state = "Event";
  world.map = 10;
  world.dialogOpen = true;
  world.dialogCloses = false;
  world.lines = ["卡住的对话框"];
  const data = await fixtureGameData();
  const log = new MemoryLog();
  const move = station(0, "move", MAP_14);
  const ctx = stationContext(world, data, log, segment([move]));

  const result = await runStation(ctx, move);

  assert.equal(result.kind, "failed");
  assert.equal(result.reason, "story-failed");
  assert.match(result.detail, /60 秒没有变化/u);
  assert.equal(
    world.calls.some((call) => call.op === "walkpath"),
    false,
  );
});

void test("踩格后宽限期内先换图再开对话，本站一并翻完后再报完成", async () => {
  const fake = await createFakeGame({ mapId: 10, cell: [2, 2] }, emptyBehaviors(), {
    encounterEverySteps: 0,
  });
  let phase: "idle" | "waiting" | "map-changed" | "dialog" | "done" = "idle";
  let storyCount = 0;
  const io: GameIO = {
    send: async (op, fields = {}, waitMs) => {
      if (op === "story" && phase === "dialog") {
        storyCount += 1;
        phase = "done";
        return {
          ok: true,
          error: null,
          stop: "free",
          kind: null,
          options: [],
          pages: 1,
          map: 10,
          cell: [2, 1],
        };
      }
      const reply = await fake.io.send(op, fields, waitMs);
      if (op === "walkpath" && phase === "idle") {
        const cell = fake.state.snapshot().position.cell;
        if (cell[0] === 2 && cell[1] === 1) phase = "waiting";
      }
      if (op === "pos" && phase === "map-changed") return cutscenePos(reply, 578, "Player");
      if (op === "pos" && phase === "dialog") return cutscenePos(reply, 578, "Event");
      return reply;
    },
    query: async (query, fields = {}) => {
      const reply = await fake.io.query(query, fields);
      if (query === "sample" && phase === "map-changed") {
        // After this poll sees the map change while still Player, the next read opens dialog.
        phase = "dialog";
        const sample = asRecord(reply.sample);
        return { ...reply, sample: { ...sample, user: { ...asRecord(sample.user), mapId: 578 } } };
      }
      if (query === "sample" && phase === "dialog") {
        return cutsceneDialogSample(reply, 578, "换图后打开的对话");
      }
      return reply;
    },
    runPs: fake.io.runPs.bind(fake.io),
    sleep: async (ms) => {
      await fake.io.sleep(ms);
      if (phase === "waiting") phase = "map-changed";
    },
    now: fake.io.now.bind(fake.io),
  };

  const log = new MemoryLog();
  const plan = segment([station(0, "story", STEP), station(1, "move", MAP_14)]);
  const result = await runSegment(runnerContext(io, fake.data, log), plan);

  assert.equal(result.kind, "done", result.kind === "failed" ? result.failed.result.detail : "");
  assert.equal(storyCount, 1);
  assert.equal(fake.state.snapshot().position.mapId, 14);
  assert.equal(log.byType("presettle").length, 0);
});
