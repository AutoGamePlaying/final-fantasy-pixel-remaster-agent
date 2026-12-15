import assert from "node:assert/strict";
import { join } from "node:path";
import test from "node:test";
import {
  dumpParityChapterSim,
  parseParityDumpArguments,
} from "../../../src/host/cli/parity-dump.ts";

const FIXTURE_DEPS = join(import.meta.dirname, "..", "..", "fixtures", "planner", "gate", "deps");
const PLAN = join(
  import.meta.dirname,
  "..",
  "..",
  "fixtures",
  "host",
  "cli",
  "parity-chapter-plan.json",
);
const env: NodeJS.ProcessEnv = {
  ...process.env,
  FFPR_DEPS: FIXTURE_DEPS,
  FFPR_GAME_EXPORT: FIXTURE_DEPS,
};

void test("chapter-sim 对拍层在 fixture 假游戏上跑完整章，去掉时间字段且两次一致", async () => {
  assert.deepEqual(parseParityDumpArguments(["chapter-sim", "ff5", PLAN, "--from", "1:1"]), {
    layer: "chapter-sim",
    game: "ff5",
    planFile: PLAN,
    from: { segment: 0, station: 0 },
    help: false,
  });

  const first = await dumpParityChapterSim("ff5", PLAN, undefined, env);
  const second = await dumpParityChapterSim("ff5", PLAN, undefined, env);
  assert.equal(first, second);
  const parsed = JSON.parse(first) as {
    events: Record<string, unknown>[];
    progress: { status: string; chapter: number; segments: { stations: { status: string }[] }[] };
    state: { position: { mapId: number }; flags: unknown[] };
  };
  assert.ok(parsed.events.length > 0);
  for (const event of parsed.events) {
    assert.equal(Object.hasOwn(event, "at"), false);
    assert.equal(Object.hasOwn(event, "run"), false);
    assert.equal(Object.hasOwn(event, "ms"), false);
  }
  assert.ok(parsed.events.some((event) => event.type === "run.start"));
  const end = parsed.events.find((event) => event.type === "run.end");
  assert.equal(end?.status, "done", JSON.stringify(end));
  assert.equal(parsed.progress.chapter, 1);
  assert.equal(parsed.progress.status, "done");
  assert.equal(parsed.progress.segments[0]?.stations[0]?.status, "done");
  assert.equal(parsed.state.position.mapId, 501);
});
