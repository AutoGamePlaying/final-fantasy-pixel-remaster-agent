import assert from "node:assert/strict";
import test from "node:test";
import { loadFlagGraph } from "../../../src/data/index.ts";
import type { Fields, GameIO, Reply } from "../../../src/io/index.ts";
import {
  createSimGameIO,
  GameRepository,
  GameState,
  SimBattle,
} from "../../../src/io/sim/index.ts";
import { runStation } from "../../../src/runner/station/index.ts";
import { BattleLog, type Strategy } from "../../../src/skills/index.ts";
import {
  TEST_CHARACTER_ID,
  TEST_CHARACTER_STATS,
  withTestCharacterData,
} from "../../fixtures/io/sim/character.ts";
import { createFakeGame, fixtureGameData } from "./fake-game.ts";
import { MemoryLog, segment, station, stationContext } from "./helpers.ts";

const REACH_NPC = {
  kind: "npc" as const,
  mapId: 15,
  file: "entity_default.json",
  entityId: 150,
};
const INTERACT_NPC = { ...REACH_NPC, entityId: 151 };
const CHEST = { kind: "chest" as const, mapId: 16, flagId: 160 };
const DEFEND_TABLE: Strategy = {
  version: 2,
  roles: {},
  reactions: [],
  phases: [],
  rules: [{ who: "all", do: "防御" }],
};

async function crossMapGame() {
  const data = withTestCharacterData(await fixtureGameData());
  const graph = await loadFlagGraph("ff1");
  const repository = new GameRepository(data);
  const state = new GameState({
    position: { mapId: 15, cell: [1, 1], layer: 1, facing: "Right" },
    party: [
      {
        characterId: TEST_CHARACTER_ID,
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
        stats: TEST_CHARACTER_STATS,
      },
    ],
  });
  const io = createSimGameIO(state, repository, { encounterEverySteps: 0, graph });
  return { fake: { io, state, repository, data }, graph };
}

async function scriptedGame() {
  const { fake, graph } = await crossMapGame();
  return { fake: { ...fake, io: skipEarlyCrossMapTravel(fake) }, graph };
}

async function behaviorGame() {
  await fixtureGameData();
  const graph = await loadFlagGraph("ff1");
  const fake = await createFakeGame({ mapId: 15, cell: [1, 1] }, undefined, {
    encounterEverySteps: 0,
    graph,
  });
  return { fake, graph };
}

function skipEarlyCrossMapTravel(fake: { readonly io: GameIO }): GameIO {
  let positionReads = 0;
  return {
    ...fake.io,
    send: async (op, fields = {}, waitMs) => {
      const reply = await fake.io.send(op, fields, waitMs);
      if (op !== "pos" || positionReads >= 2) return reply;
      positionReads += 1;
      return { ...reply, pos: { ...recordBody(reply, "pos"), map: 16 } };
    },
  };
}

function planFor(target: typeof CHEST | typeof INTERACT_NPC) {
  return segment([station(0, target.kind === "chest" ? "open" : "talk", target)], {
    battle: [{ maps: [15], tables: [DEFEND_TABLE] }],
  });
}

function hasConfirm(fields: Fields): boolean {
  return (
    Array.isArray(fields.keys) && fields.keys.some((key) => key === "Enter" || key === "TextEnter")
  );
}

function recordBody(reply: Reply, section: string): Record<string, unknown> {
  const value = reply[section];
  return typeof value === "object" && value !== null ? (value as Record<string, unknown>) : {};
}

void test("reach 交还战斗时按段规则表打赢并再次到达到开箱", async () => {
  const { fake, graph } = await scriptedGame();
  const log = new MemoryLog();
  const battles = await BattleLog.load("ff1", undefined);
  const plan = planFor(CHEST);
  const context = stationContext(fake.io, fake.data, log, plan, { graph, battles });
  const target = plan.stations[0];
  assert.ok(target);

  const result = await runStation(context, target);

  assert.equal(result.kind, "done", result.detail);
  assert.equal(fake.state.snapshot().position.mapId, 16);
  assert.equal(fake.state.isChestOpen(16, 160), true);
  assert.equal(log.byType("battle").length, 1);
  const record = battles.recentRecords()[0];
  assert.ok(record);
  assert.deepEqual(record.table, { kind: "map", mapId: 15, table: 1 });
});

function wipeOnBattle(fake: { readonly io: GameIO; readonly state: GameState }): GameIO {
  let wiped = false;
  return {
    ...fake.io,
    send: async (op, fields = {}, waitMs) => {
      if (op === "keys" && !wiped && fake.state.snapshot().scene === "battle") {
        wiped = true;
        fake.state.setScene("free");
        return { ok: true, sent: 1, via: "game", error: null };
      }
      return await fake.io.send(op, fields, waitMs);
    },
    query: async (query, fields = {}) => {
      if (query === "battlemenu" && wiped) return { battlemenu: { battle: false } };
      const reply = await fake.io.query(query, fields);
      if (query !== "battlemenu" || fake.state.snapshot().scene !== "battle") return reply;
      const menu = recordBody(reply, "battlemenu");
      const players = Array.isArray(menu.players) ? menu.players : [];
      return {
        ...reply,
        battlemenu: {
          ...menu,
          players: players.map((player) => {
            const row: Record<string, unknown> =
              typeof player === "object" && player !== null
                ? (player as Record<string, unknown>)
                : {};
            return { ...row, hp: 0, status: ["UnableFight"] };
          }),
        },
      };
    },
  };
}

void test("跨图预到达途中遇到战斗时打完继续并完成站点", async () => {
  const { fake, graph } = await crossMapGame();
  const log = new MemoryLog();
  const battles = await BattleLog.load("ff1", undefined);
  const plan = planFor(CHEST);
  const context = stationContext(fake.io, fake.data, log, plan, { graph, battles });
  const target = plan.stations[0];
  assert.ok(target);

  const result = await runStation(context, target);

  assert.equal(result.kind, "done", result.detail);
  assert.equal(fake.state.snapshot().position.mapId, 16);
  assert.equal(fake.state.isChestOpen(16, 160), true);
  assert.equal(log.byType("battle").length, 1);
  const record = battles.recentRecords()[0];
  assert.ok(record);
  assert.deepEqual(record.table, { kind: "map", mapId: 15, table: 1 });
});

void test("跨图预到达途中战斗打输时报 battle-failed", async () => {
  const { fake, graph } = await crossMapGame();
  const io = wipeOnBattle(fake);
  const log = new MemoryLog();
  const plan = planFor(CHEST);
  const context = stationContext(io, fake.data, log, plan, { graph });
  const target = plan.stations[0];
  assert.ok(target);

  const result = await runStation(context, target);

  assert.equal(result.kind, "failed");
  assert.equal(result.reason, "battle-failed");
  assert.equal(result.retryable, false);
  assert.equal(fake.state.isChestOpen(16, 160), false);
  assert.equal(log.byType("battle").length, 1);
  assert.equal(log.byType("battle")[0]?.won, false);
});

void test("跨图移动站途中交还战斗时打完继续到达目标地图", async () => {
  const { fake, graph } = await crossMapGame();
  const log = new MemoryLog();
  const moveStation = station(0, "move", { kind: "map", mapId: 16 });
  const plan = segment([moveStation], {
    battle: [{ maps: [15], tables: [DEFEND_TABLE] }],
  });
  const context = stationContext(fake.io, fake.data, log, plan, { graph });

  const result = await runStation(context, moveStation);

  assert.equal(result.kind, "done", result.detail);
  assert.equal(fake.state.snapshot().position.mapId, 16);
  assert.equal(log.byType("battle").length, 1);
});

void test("reach 交还战斗打输时报 battle-failed 且不再重试", async () => {
  const { fake, graph } = await scriptedGame();
  const io = wipeOnBattle(fake);
  const log = new MemoryLog();
  const plan = planFor(CHEST);
  const context = stationContext(io, fake.data, log, plan, { graph });
  const target = plan.stations[0];
  assert.ok(target);

  const result = await runStation(context, target);

  assert.equal(result.kind, "failed");
  assert.equal(result.reason, "battle-failed");
  assert.equal(result.retryable, false);
  assert.equal(log.byType("battle").length, 1);
  assert.equal(log.byType("battle")[0]?.won, false);
});

void test("reach 连续交还战斗时最多打三场，第四场不再由到达流程代打", async () => {
  const { fake, graph } = await scriptedGame();
  const io: GameIO = {
    ...fake.io,
    send: async (op, fields = {}, waitMs) => {
      const reply = await fake.io.send(op, fields, waitMs);
      if (op === "keys" && fake.state.snapshot().position.mapId === 16) {
        fake.state.changeMap(15, [1, 1], 1);
      }
      return reply;
    },
  };
  const log = new MemoryLog();
  const plan = planFor(CHEST);
  const context = stationContext(io, fake.data, log, plan, { graph });
  const target = plan.stations[0];
  assert.ok(target);

  const result = await runStation(context, target);

  assert.equal(result.kind, "needs-handling");
  assert.equal(result.need, "off-plan");
  assert.equal(log.byType("battle").length, 3);
  assert.equal(fake.state.snapshot().scene, "battle");
});

void test("interactAt 交还战斗时按段规则表打赢并重新调查同一 NPC", async () => {
  const { fake, graph } = await behaviorGame();
  const interruption = new SimBattle(fake.state, fake.repository, {
    encounterEverySteps: 1,
    graph,
  });
  let injected = false;
  let fieldConfirms = 0;
  const io: GameIO = {
    ...fake.io,
    send: async (op, fields = {}, waitMs) => {
      if (op === "keys" && interruption.active() !== null) {
        return interruption.keysReply(fields);
      }
      if (op === "keys" && hasConfirm(fields)) fieldConfirms += 1;
      const reply = await fake.io.send(op, fields, waitMs);
      if (op === "keys" && !injected && hasConfirm(fields)) {
        injected = true;
        assert.equal(interruption.step(1), true);
      }
      return reply;
    },
    query: async (query, fields = {}) => {
      if (query === "battlemenu" && interruption.active() !== null) {
        return interruption.menuReply();
      }
      const reply = await fake.io.query(query, fields);
      if (query !== "sample" || interruption.active() === null) return reply;
      return {
        ...reply,
        sample: { ...recordBody(reply, "sample"), battle: interruption.sampleBattle() },
      };
    },
  };
  const log = new MemoryLog();
  const battles = await BattleLog.load("ff1", undefined);
  const plan = planFor(INTERACT_NPC);
  const context = stationContext(io, fake.data, log, plan, { graph, battles });
  const target = plan.stations[0];
  assert.ok(target);

  const result = await runStation(context, target);

  assert.equal(result.kind, "done", result.detail);
  assert.equal(injected, true);
  assert.equal(fieldConfirms, 2);
  assert.equal(log.byType("battle").length, 1);
  const record = battles.recentRecords()[0];
  assert.ok(record);
  assert.deepEqual(record.table, { kind: "map", mapId: 15, table: 1 });
});
