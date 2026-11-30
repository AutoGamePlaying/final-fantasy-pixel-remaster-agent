import assert from "node:assert/strict";
import test from "node:test";
import { runSegment } from "../../../src/runner/station/index.ts";
import { cellKey, createFakeGame, emptyBehaviors, type StationBehaviors } from "./fake-game.ts";
import { MemoryLog, runnerContext, segment, station } from "./helpers.ts";

const STORY = { kind: "event" as const, mapId: 10, file: "ev_story.json", entityId: 7 };
const NPC = { kind: "npc" as const, mapId: 10, file: "entity_default.json", entityId: 8 };

function choices(): StationBehaviors {
  return {
    ...emptyBehaviors(),
    choices: new Map([[cellKey(10, [2, 3]), { options: ["继续", "离开"] }]]),
  };
}

void test("一站留下未回答选项且下一站是 choose 时本站完成并由下一站回答", async () => {
  const fake = await createFakeGame({ mapId: 10, cell: [2, 2] }, choices());
  const first = station(0, "story", STORY);
  const second = station(1, "choose", STORY, { choose: 1 });
  const plan = segment([first, second]);
  const log = new MemoryLog();

  const result = await runSegment(runnerContext(fake.io, fake.data, log), plan);

  assert.equal(result.kind, "done");
  assert.equal(result.stations.length, 2);
  const firstRun = result.stations[0];
  assert.ok(firstRun);
  assert.equal(firstRun.result.kind, "done");
  assert.match(firstRun.result.detail, /交给下一站回答/u);
  assert.equal(result.stations[1]?.result.kind, "done");
  assert.deepEqual(fake.extras.chosen, { index: 1, option: "离开" });
  assert.equal(fake.state.snapshot().scene, "free");
});

void test("一站留下未回答选项但下一站不是 choose 时照旧停下", async () => {
  const fake = await createFakeGame({ mapId: 10, cell: [2, 2] }, choices());
  const first = station(0, "story", STORY);
  const second = station(1, "talk", NPC);
  const log = new MemoryLog();

  const result = await runSegment(runnerContext(fake.io, fake.data, log), segment([first, second]));

  assert.equal(result.kind, "needs-handling");
  assert.equal(result.stations.length, 1);
  assert.equal(result.needs.result.kind, "needs-handling");
  assert.equal(result.needs.result.need, "unanswered-choice");
  assert.equal(fake.extras.chosen, null);
  assert.equal(fake.state.snapshot().scene, "choice");
});
