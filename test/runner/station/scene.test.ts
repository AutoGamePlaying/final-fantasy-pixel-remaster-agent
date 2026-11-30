import assert from "node:assert/strict";
import test from "node:test";
import type { GameIO } from "../../../src/io/index.ts";
import { settleScene } from "../../../src/runner/station/index.ts";
import { FakeStoryIO } from "../../fixtures/skills/story/fake-story-io.ts";
import { fixtureGameData } from "./fake-game.ts";
import { MemoryLog, segment, stationContext } from "./helpers.ts";

async function contextFor(io: GameIO) {
  return stationContext(io, await fixtureGameData(), new MemoryLog(), segment([]));
}

void test("settleScene 等过 ChangeMap 和 FieldReady，恢复自由行动后不报 needs-handling", async () => {
  const world = new FakeStoryIO();
  world.state = "ChangeMap";
  const io: GameIO = {
    send: world.send.bind(world),
    query: async (query) => {
      const reply = await world.query(query);
      if (query === "sample") {
        if (world.state === "ChangeMap") world.state = "FieldReady";
        else if (world.state === "FieldReady") world.state = "Player";
      }
      return reply;
    },
    runPs: world.runPs.bind(world),
    sleep: world.sleep.bind(world),
    now: world.now.bind(world),
  };

  const result = await settleScene(await contextFor(io));

  assert.equal(result.kind, "free");
  assert.equal(world.state, "Player");
  assert.ok(world.now() < 30_000);
});

void test("settleScene 只有画面载入超过 30 秒还没结束才交人工处理", async () => {
  const world = new FakeStoryIO();
  world.state = "ChangeMap";

  const result = await settleScene(await contextFor(world));

  assert.equal(result.kind, "needs-handling");
  assert.equal(result.need, "loading");
  assert.match(result.detail, /画面载入超过 30 秒还没结束/u);
  assert.ok(world.now() >= 30_000);
  assert.ok(world.now() < 31_000);
});
