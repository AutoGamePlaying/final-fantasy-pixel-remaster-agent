import assert from "node:assert/strict";
import test from "node:test";
import { runSegment } from "../../../src/runner/station/index.ts";
import { cellKey, createFakeGame, emptyBehaviors } from "./fake-game.ts";
import { MemoryLog, segment, station, stationContext } from "./helpers.ts";

const STORY = { kind: "event" as const, mapId: 10, file: "ev_story.json", entityId: 7 };

void test("剧情选项交给下一站时日志写 handoff，不写 blocked", async () => {
  const fake = await createFakeGame(
    { mapId: 10, cell: [2, 2] },
    {
      ...emptyBehaviors(),
      choices: new Map([[cellKey(10, [2, 3]), { options: ["继续", "离开"] }]]),
    },
  );
  const log = new MemoryLog();
  const plan = segment([station(0, "choose", STORY), station(1, "choose", STORY, { choose: 1 })]);
  const context = stationContext(fake.io, fake.data, log, plan);

  const outcome = await runSegment(context, plan);

  assert.equal(outcome.kind, "done", outcome.kind === "failed" ? outcome.failed.result.detail : "");
  assert.equal(log.byType("blocked").length, 0);
  const handoff = log.byType("handoff")[0];
  assert.ok(handoff);
  assert.equal(handoff.station, 0);
  assert.equal(handoff.reason, "unanswered-choice");
  assert.match(handoff.note ?? "", /下一站/u);
  const firstEnd = log.byType("station.end").find((event) => event.station === 0);
  assert.equal(firstEnd?.result, "done");
});
