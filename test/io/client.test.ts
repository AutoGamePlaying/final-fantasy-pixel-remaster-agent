import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { join } from "node:path";
import { test } from "node:test";
import { createGameClient } from "../../src/io/client.ts";
import type { Fields, GameIO, Reply } from "../../src/io/types.ts";

interface Fixture {
  readonly full: Readonly<Record<string, Record<string, unknown>>>;
}

const sendFixture = JSON.parse(
  await readFile(join(import.meta.dirname, "..", "fixtures", "io", "replies", "send.json"), "utf8"),
) as Fixture;
const queryFixture = JSON.parse(
  await readFile(
    join(import.meta.dirname, "..", "fixtures", "io", "replies", "query.json"),
    "utf8",
  ),
) as Fixture;

interface Call {
  readonly method: "send" | "query";
  readonly op: string;
  readonly fields: Fields | undefined;
  readonly waitMs: number | undefined;
}

class RecordingIO implements GameIO {
  readonly calls: Call[] = [];

  send(op: string, fields?: Fields, waitMs?: number): Promise<Reply> {
    this.calls.push({ method: "send", op, fields, waitMs });
    return Promise.resolve(sendFixture.full[op] ?? {});
  }

  query(query: string, fields?: Fields): Promise<Reply> {
    this.calls.push({ method: "query", op: query, fields, waitMs: undefined });
    return Promise.resolve(queryFixture.full[query] ?? {});
  }

  runPs(): Promise<string> {
    return Promise.reject(new Error("离线不可用"));
  }

  sleep(): Promise<void> {
    return Promise.resolve();
  }

  now(): number {
    return 0;
  }
}

void test("send methods forward the op and typed fields and return the narrowed reply", async () => {
  const io = new RecordingIO();
  const client = createGameClient(io);

  const pos = await client.pos();
  assert.equal(pos.map, 101);
  assert.deepEqual(io.calls.at(-1), {
    method: "send",
    op: "pos",
    fields: undefined,
    waitMs: undefined,
  });

  const collision = await client.collision();
  assert.equal(collision.layers.length, 2);
  assert.deepEqual(io.calls.at(-1), {
    method: "send",
    op: "collision",
    fields: undefined,
    waitMs: undefined,
  });

  const entities = await client.entities("Event", 50);
  assert.equal(entities.entities.length, 4);
  assert.deepEqual(io.calls.at(-1), {
    method: "send",
    op: "entities",
    fields: { kind: "Event", max: 50 },
    waitMs: undefined,
  });

  const cells = await client.cells(4, [12, 8]);
  assert.deepEqual(cells.center, [12, 8]);
  assert.deepEqual(io.calls.at(-1), {
    method: "send",
    op: "cells",
    fields: { r: 4, at: [12, 8] },
    waitMs: undefined,
  });

  const walked = await client.walkpath(
    [
      [12, 8],
      [12, 9],
    ],
    { timeoutMs: 5000, blockedMs: 400, turnLead: 0.5, goal: [12, 9], label: "去测试格" },
  );
  assert.equal(walked.reason, "blocked");
  assert.deepEqual(walked.next, [13, 8]);
  assert.deepEqual(io.calls.at(-1), {
    method: "send",
    op: "walkpath",
    fields: {
      path: [
        [12, 8],
        [12, 9],
      ],
      timeoutMs: 5000,
      blockedMs: 400,
      turnLead: 0.5,
      goal: [12, 9],
      label: "去测试格",
    },
    waitMs: undefined,
  });

  const walk = await client.walk([12, 8], 12_000);
  assert.equal(walk.ok, true);
  assert.deepEqual(io.calls.at(-1), {
    method: "send",
    op: "walk",
    fields: { to: [12, 8], timeout: 12_000 },
    waitMs: undefined,
  });

  const wait = await client.wait();
  assert.equal(wait.pos?.dialog, true);
  assert.deepEqual(io.calls.at(-1), {
    method: "send",
    op: "wait",
    fields: { timeout: 30_000 },
    waitMs: undefined,
  });

  const patientWait = await client.wait(30_000, 40_000);
  assert.equal(patientWait.pos?.dialog, true);
  assert.deepEqual(io.calls.at(-1), {
    method: "send",
    op: "wait",
    fields: { timeout: 30_000 },
    waitMs: 40_000,
  });

  const keys = await client.keys(["Enter", "Down"], { gap: 50, via: "game" });
  assert.equal(keys.sent, 3);
  assert.deepEqual(io.calls.at(-1), {
    method: "send",
    op: "keys",
    fields: { keys: ["Enter", "Down"], gap: 50, via: "game" },
    waitMs: undefined,
  });

  const hold = await client.hold("PadL1", true, 2500);
  assert.equal(hold.ok, true);
  assert.deepEqual(io.calls.at(-1), {
    method: "send",
    op: "hold",
    fields: { key: "PadL1", down: true, ms: 2500 },
    waitMs: undefined,
  });

  const stop = await client.stop();
  assert.equal(stop.ok, true);
  assert.deepEqual(io.calls.at(-1), {
    method: "send",
    op: "stop",
    fields: {},
    waitMs: undefined,
  });

  const story = await client.story({ pageMs: 2000, timeout: 60_000 });
  assert.equal(story.pages, 5);
  assert.deepEqual(io.calls.at(-1), {
    method: "send",
    op: "story",
    fields: { pageMs: 2000, timeout: 60_000 },
    waitMs: undefined,
  });

  const route = await client.route([13, 9], false);
  assert.equal(route.tries.used, "theirs");
  assert.deepEqual(io.calls.at(-1), {
    method: "send",
    op: "route",
    fields: { to: [13, 9], collision: false },
    waitMs: undefined,
  });

  const status = await client.status();
  assert.equal(status.gameButtons, true);
  assert.deepEqual(io.calls.at(-1), {
    method: "send",
    op: "status",
    fields: undefined,
    waitMs: undefined,
  });

  const leave = await client.leave();
  assert.equal(leave.presses, 2);
  assert.equal(leave.pos?.map, 41);
  assert.deepEqual(io.calls.at(-1), {
    method: "send",
    op: "leave",
    fields: {},
    waitMs: 30_000,
  });

  const battle = await client.battle();
  assert.equal(battle.presses, 12);
  assert.equal(battle.seconds, 8.5);
  assert.deepEqual(io.calls.at(-1), {
    method: "send",
    op: "battle",
    fields: { timeout: 180_000 },
    waitMs: 200_000,
  });
});

void test("query methods forward the query and return the narrowed reply", async () => {
  const io = new RecordingIO();
  const client = createGameClient(io);

  const sample = await client.sample();
  assert.equal(sample.user?.mapId, 101);
  assert.deepEqual(io.calls.at(-1), {
    method: "query",
    op: "sample",
    fields: undefined,
    waitMs: undefined,
  });

  const items = await client.items();
  assert.equal(items.normal[0]?.name, "测试药");
  assert.equal(io.calls.at(-1)?.op, "items");

  const battlemenu = await client.battlemenu();
  assert.equal(battlemenu.actor, "角色甲");
  assert.equal(io.calls.at(-1)?.op, "battlemenu");

  const encounters = await client.encounters();
  assert.equal(encounters.monsterSet, 3);
  assert.equal(io.calls.at(-1)?.op, "encounters");

  const bestiary = await client.bestiary();
  assert.equal(bestiary[0]?.group, 12);
  assert.equal(io.calls.at(-1)?.op, "bestiary");

  const achievements = await client.achievements();
  assert.equal(achievements.save?.saveCount, 4);
  assert.equal(io.calls.at(-1)?.op, "achievements");

  const treasureflags = await client.treasureflags();
  assert.equal(treasureflags.flags.get(12), true);
  assert.equal(io.calls.at(-1)?.op, "treasureflags");

  const scenarioflags = await client.scenarioflags();
  assert.equal(scenarioflags.flags["ScenarioFlag1[0]"], 1);
  assert.equal(scenarioflags.variables["ScenarioVariable[0]"], 3);
  assert.equal(io.calls.at(-1)?.op, "scenarioflags");

  const vehicles = await client.vehicles();
  assert.equal(vehicles.list[1]?.typeName, "YellowChocobo");
  assert.equal(io.calls.at(-1)?.op, "vehicles");

  const bluemagic = await client.bluemagic();
  assert.equal(bluemagic.learned?.[0]?.name, "测试青魔法");
  assert.equal(io.calls.at(-1)?.op, "bluemagic");

  const menu = await client.menu();
  assert.equal(menu.magic?.selectedId, 301);
  assert.equal(io.calls.at(-1)?.op, "menu");

  const saveui = await client.saveui();
  assert.deepEqual(saveui.slots, [21, 22, 1, 2, 20]);
  assert.equal(io.calls.at(-1)?.op, "saveui");

  const shop = await client.shop();
  assert.equal(shop.trade?.price, 1000);
  assert.equal(io.calls.at(-1)?.op, "shop");

  const textinput = await client.textinput();
  assert.equal(textinput.fields[0]?.focused, true);
  assert.equal(io.calls.at(-1)?.op, "textinput");

  const title = await client.title();
  assert.equal(title.commands[1]?.name, "测试读取");
  assert.equal(io.calls.at(-1)?.op, "title");

  const gameover = await client.gameover();
  assert.equal(gameover.autosave?.label, "自动保存");
  assert.equal(io.calls.at(-1)?.op, "gameover");

  const config = await client.config();
  assert.equal(config?.battleMode, "wait");
  assert.equal(io.calls.at(-1)?.op, "config");

  const monsters = await client.monsters();
  assert.equal(monsters[0]?.number, 12);
  assert.equal(io.calls.at(-1)?.op, "monsters");

  // Every query method sends no fields: the bridge's own defaults apply.
  for (const call of io.calls) assert.equal(call.fields, undefined);
});

void test("a client method makes exactly one call and never retries", async () => {
  const io = new RecordingIO();
  const client = createGameClient(io);
  await client.pos();
  assert.equal(io.calls.length, 1);
});
