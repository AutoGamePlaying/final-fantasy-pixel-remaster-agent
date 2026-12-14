import assert from "node:assert/strict";
import { join } from "node:path";
import test from "node:test";
import { loadFlagGraph, loadGameData } from "../../../src/data/index.ts";
import { createSimGameIO, GameRepository, GameState } from "../../../src/io/sim/index.ts";
import { runSegment, runStation } from "../../../src/runner/station/index.ts";
import { MemoryLog, runnerContext, segment, station, stationContext } from "./helpers.ts";

const EVENT_FIXTURE = join(import.meta.dirname, "..", "..", "fixtures", "io", "sim", "events");

async function loadFlowEnv(cell: readonly [number, number]) {
  process.env.FFPR_DEPS = EVENT_FIXTURE;
  process.env.FFPR_GAME_EXPORT = EVENT_FIXTURE;
  const data = await loadGameData("ff1");
  const graph = await loadFlagGraph("ff1");
  const mapEvents = data.maps.find((map) => map.id === 20)?.events ?? [];
  const added = mapEvents.map((event) => ({ mapId: 20, ...event }));
  const eventIndex = new Map(data.indexes.events);
  for (const event of added) {
    if (event.entityId !== null) {
      eventIndex.set(JSON.stringify([20, event.file, event.entityId]), [event]);
    }
  }
  const runData = {
    ...data,
    events: [...data.events, ...added],
    indexes: { ...data.indexes, events: eventIndex },
  };
  const state = new GameState({
    position: { mapId: 20, cell: [cell[0], cell[1]], layer: 1, facing: "Down" },
    party: [
      {
        characterId: 1,
        name: "测试勇者",
        jobId: 1,
        job: "自由人",
        level: 1,
        hp: 30,
        maxHp: 30,
        mp: 5,
        maxMp: 5,
        statuses: [],
        skills: [],
      },
    ],
  });
  const io = createSimGameIO(state, new GameRepository(runData), {
    graph,
    encounterEverySteps: 0,
  });
  return { runData, graph, state, io };
}

void test("章首第一站 choose 会走到邻近踩格事件并回答途中的选项", async () => {
  const { runData, graph, state, io } = await loadFlowEnv([5, 0]);
  const log = new MemoryLog();
  const plan = station(
    0,
    "choose",
    { kind: "event", mapId: 20, file: "ev_flow_choice.json", entityId: 202 },
    { choose: 1 },
  );
  const ctx = stationContext(io, runData, log, segment([plan]), { graph });

  const result = await runStation(ctx, plan);

  assert.equal(result.kind, "done", result.detail);
  assert.deepEqual(state.snapshot().position.cell, [5, 1]);
  assert.equal(state.snapshot().scene, "free");
  assert.equal(state.flagValue("ScenarioFlag1", 83), 1);
});

const MULTI_CHOICE_TARGET = {
  kind: "event" as const,
  mapId: 20,
  file: "ev_flow_multi_choice.json",
  entityId: 205,
};

const OTHER_CHOICE_TARGET = {
  kind: "event" as const,
  mapId: 20,
  file: "ev_flow_choice.json",
  entityId: 202,
};

void test("连续两个同目标 choose 站按顺序答完同一事件的两个问题", async () => {
  const { runData, graph, state, io } = await loadFlowEnv([4, 0]);
  const log = new MemoryLog();
  const plan = segment([
    station(0, "choose", MULTI_CHOICE_TARGET, { choose: 0 }),
    station(1, "choose", MULTI_CHOICE_TARGET, { choose: 1 }),
  ]);

  const outcome = await runSegment(runnerContext(io, runData, log, { graph }), plan);

  assert.equal(
    outcome.kind,
    "done",
    outcome.kind === "done"
      ? ""
      : outcome.kind === "failed"
        ? outcome.failed.result.detail
        : outcome.needs.result.detail,
  );
  assert.equal(outcome.stations.length, 2);
  const first = outcome.stations[0]?.result;
  const second = outcome.stations[1]?.result;
  assert.equal(first?.kind, "done");
  assert.equal(second?.kind, "done");
  assert.ok(
    first.evidence.some(
      (row) => row.detail.includes("第一问：要继续吗？") && row.detail.includes("是"),
    ),
  );
  assert.ok(
    first.evidence.some((row) =>
      row.detail.includes("又出现选项：第二问：要看说明吗？，交给下一站"),
    ),
  );
  assert.ok(
    second.evidence.some(
      (row) => row.detail.includes("第二问：要看说明吗？") && row.detail.includes("否"),
    ),
  );
  assert.equal(state.snapshot().scene, "free");
  assert.equal(state.flagValue("ScenarioFlag1", 91), undefined);
  assert.equal(state.flagValue("ScenarioFlag1", 92), 1);
  assert.equal(state.flagValue("ScenarioFlag1", 93), 1);
});

void test("只有一个 choose 站却出现第二个问题时仍停在 unanswered-choice 并报出第二问", async () => {
  const { runData, graph, state, io } = await loadFlowEnv([4, 0]);
  const log = new MemoryLog();
  const plan = segment([station(0, "choose", MULTI_CHOICE_TARGET, { choose: 0 })]);

  const outcome = await runSegment(runnerContext(io, runData, log, { graph }), plan);

  assert.equal(outcome.kind, "needs-handling");
  assert.equal(outcome.needs.result.kind, "needs-handling");
  assert.equal(outcome.needs.result.need, "unanswered-choice");
  assert.match(outcome.needs.result.detail, /第二问：要看说明吗？/u);
  assert.match(outcome.needs.result.detail, /选项:是、否/u);
  assert.equal(state.snapshot().scene, "choice");
  assert.equal(state.flagValue("ScenarioFlag1", 93), undefined);
});

void test("下一站也是 choose 但目标不同时仍停在 unanswered-choice", async () => {
  const { runData, graph, state, io } = await loadFlowEnv([4, 0]);
  const log = new MemoryLog();
  const plan = segment([
    station(0, "choose", MULTI_CHOICE_TARGET, { choose: 0 }),
    station(1, "choose", OTHER_CHOICE_TARGET, { choose: 1 }),
  ]);

  const outcome = await runSegment(runnerContext(io, runData, log, { graph }), plan);

  assert.equal(outcome.kind, "needs-handling");
  assert.equal(outcome.stations.length, 1);
  assert.equal(outcome.needs.result.kind, "needs-handling");
  assert.equal(outcome.needs.result.need, "unanswered-choice");
  assert.match(outcome.needs.result.detail, /第二问：要看说明吗？/u);
  assert.equal(state.snapshot().scene, "choice");
  assert.equal(state.flagValue("ScenarioFlag1", 93), undefined);
});
