import assert from "node:assert/strict";
import { join } from "node:path";
import test from "node:test";
import { loadFlagGraph, loadGameData } from "../../../src/data/index.ts";
import { createSimGameIO, GameRepository, GameState } from "../../../src/io/sim/index.ts";
import { runStation } from "../../../src/runner/station/index.ts";
import { MemoryLog, segment, station, stationContext } from "./helpers.ts";

const EVENT_FIXTURE = join(import.meta.dirname, "..", "..", "fixtures", "io", "sim", "events");

void test("章首第一站 choose 会走到邻近踩格事件并回答途中的选项", async () => {
  process.env.FFPR_DEPS = EVENT_FIXTURE;
  process.env.FFPR_GAME_EXPORT = EVENT_FIXTURE;
  const data = await loadGameData("ff1");
  const graph = await loadFlagGraph("ff1");
  const mapEvent = data.maps
    .find((map) => map.id === 20)
    ?.events.find((event) => event.entityId === 202);
  assert.ok(mapEvent);
  const exportedEvent = { mapId: 20, ...mapEvent };
  const eventIndex = new Map(data.indexes.events);
  eventIndex.set(JSON.stringify([20, "ev_flow_choice.json", 202]), [exportedEvent]);
  const runData = {
    ...data,
    events: [...data.events, exportedEvent],
    indexes: { ...data.indexes, events: eventIndex },
  };
  const state = new GameState({
    position: { mapId: 20, cell: [5, 0], layer: 1, facing: "Down" },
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
