import assert from "node:assert/strict";
import { join } from "node:path";
import test from "node:test";
import { loadFlagGraph, loadGameData, type FlagGraph } from "../../../src/data/index.ts";
import { EventLayers } from "../../../src/io/sim/effects.ts";
import { createSimGameIO } from "../../../src/io/sim/game-io.ts";
import { interactAt } from "../../../src/io/sim/interactions.ts";
import { GameRepository } from "../../../src/io/sim/repository.ts";
import { GameState } from "../../../src/io/sim/state.ts";
import type { CellTuple, Facing, PartyMemberState } from "../../../src/io/sim/types.ts";

const FIXTURE = join(import.meta.dirname, "..", "..", "fixtures", "io", "sim", "events");

async function fixture(): Promise<{
  repository: GameRepository;
  graph: FlagGraph;
}> {
  process.env.FFPR_DEPS = FIXTURE;
  process.env.FFPR_GAME_EXPORT = FIXTURE;
  const data = await loadGameData("ff1");
  const graph = await loadFlagGraph("ff1", {
    ...process.env,
    FFPR_DEPS: FIXTURE,
    FFPR_GAME_EXPORT: FIXTURE,
  });
  return { repository: new GameRepository(data), graph };
}

function party(): PartyMemberState[] {
  return [
    {
      name: "测试勇者",
      job: "自由人",
      level: 1,
      hp: 10,
      maxHp: 30,
      mp: 2,
      maxMp: 5,
      statuses: [],
      skills: [],
    },
  ];
}

function stateAt(cell: CellTuple, facing: Facing): GameState {
  return new GameState({
    position: { mapId: 10, cell, layer: 1, facing },
    party: party(),
  });
}

function trigger(cell: CellTuple, facing: Facing) {
  return { kind: "confirm" as const, mapId: 10, cell, facing };
}

void test("a chest opens once by its flag and a second press changes nothing", async () => {
  const { repository, graph } = await fixture();
  const state = stateAt([2, 1], "Left");
  const first = interactAt(state, repository, graph, trigger([2, 1], "Left"));
  assert.equal(first.kind, "chest");
  assert.equal(first.opened, true);
  assert.deepEqual(first.item, { itemId: 10, count: 2 });
  assert.equal(state.snapshot().items.find((item) => item.itemId === 10)?.count, 2);
  assert.equal(state.isChestOpen(10, 11), true);

  const second = interactAt(state, repository, graph, trigger([2, 1], "Left"));
  assert.equal(second.kind, "chest");
  assert.equal(second.opened, false);
  assert.match(second.reason ?? "", /已经开过/u);
  assert.equal(state.snapshot().items.find((item) => item.itemId === 10)?.count, 2);
});

void test("a chest restricted to its right side does nothing when confirmed from the left", async () => {
  const { repository, graph } = await fixture();
  const state = stateAt([0, 1], "Right");
  const result = interactAt(state, repository, graph, trigger([0, 1], "Right"));
  assert.equal(result.kind, "none");
  assert.match(result.reason ?? "", /方向不对/u);
  assert.equal(state.isChestOpen(10, 11), false);
  assert.equal(state.snapshot().items.length, 0);
});

void test("an NPC with a script runs that script and can be talked to again", async () => {
  const { repository, graph } = await fixture();
  const state = stateAt([2, 2], "Down");
  const layers = new EventLayers();
  const first = interactAt(state, repository, graph, trigger([2, 2], "Down"), {
    layers,
  });
  assert.equal(first.kind, "npc");
  assert.equal(first.events.length, 1);
  assert.equal(first.applied[0]?.status, "done");
  assert.equal(state.flagValue("ScenarioFlag1", 60), 1);

  const second = interactAt(state, repository, graph, trigger([2, 2], "Down"), {
    layers,
  });
  assert.equal(second.kind, "npc");
  assert.equal(second.events.length, 1);
});

void test("a stationary NPC finishes two dialog pages and gives the scripted items", async () => {
  const { repository, graph } = await fixture();
  const state = stateAt([0, 4], "Down");
  const io = createSimGameIO(state, repository, { graph });

  await io.send("keys", { keys: ["Enter"] });
  assert.deepEqual(state.snapshot().dialog?.lines, ["TEST_GIFT_1"]);
  assert.equal(state.snapshot().items.length, 0);

  await io.send("story");
  assert.deepEqual(state.snapshot().dialog?.lines, ["TEST_GIFT_2"]);
  await io.send("story");
  assert.equal(state.snapshot().scene, "free");
  assert.deepEqual(state.snapshot().items, [{ itemId: 10, count: 5 }]);
});

void test("an unflagged hidden item with a script runs its bound event script", async () => {
  const { repository, graph } = await fixture();
  const state = stateAt([2, 4], "Right");
  const result = interactAt(state, repository, graph, trigger([2, 4], "Right"));

  assert.equal(result.kind, "event");
  assert.equal(result.events.length, 1);
  assert.equal(result.events[0]?.node.scriptName, "sc_e_choice");
  assert.equal(result.applied[0]?.status, "choice");
  assert.equal(state.snapshot().scene, "choice");
});

void test("a confirm-triggered restore point runs its script dialog before refilling", async () => {
  const { repository, graph } = await fixture();
  const state = stateAt([0, 0], "Right");
  state.updatePartyMember("测试勇者", { hp: 10, mp: 1 });
  const io = createSimGameIO(state, repository, { graph });

  await io.send("keys", { keys: ["Enter"] });
  assert.equal(state.snapshot().scene, "dialog");
  assert.deepEqual(state.snapshot().dialog?.lines, ["TEST_RESTORE_1"]);
  assert.equal(state.snapshot().party[0]?.hp, 10, "the message pauses before RecoveryHP");

  await io.send("story");
  assert.equal(state.snapshot().scene, "free");
  assert.equal(state.snapshot().party[0]?.hp, 30);
  assert.equal(state.snapshot().party[0]?.mp, 5);
});

void test("a save point is recognized without pretending a save was written", async () => {
  const { repository, graph } = await fixture();
  const state = stateAt([1, 2], "Down");
  const before = state.snapshot();
  const result = interactAt(state, repository, graph, trigger([1, 2], "Down"));
  assert.equal(result.kind, "save");
  assert.match(result.reason ?? "", /不写存档/u);
  assert.deepEqual(state.snapshot(), before);
});

void test("confirming at an empty cell has no effect", async () => {
  const { repository, graph } = await fixture();
  const state = stateAt([4, 5], "Left");
  const before = state.snapshot();
  const result = interactAt(state, repository, graph, trigger([4, 5], "Left"));
  assert.equal(result.kind, "none");
  assert.deepEqual(state.snapshot(), before);
});

void test("an unscripted object_type 10 bed sprite does not heal on confirm or step", async () => {
  const { repository, graph } = await fixture();
  await repository.prepare();
  const state = new GameState({
    position: { mapId: 11, cell: [3, 2], layer: 1, facing: "Up" },
    party: party(),
  });
  state.updatePartyMember("测试勇者", { hp: 8, mp: 1, statuses: ["无法战斗"] });
  const io = createSimGameIO(state, repository, { graph });

  await io.send("keys", { keys: ["Enter"] });
  assert.equal(state.snapshot().scene, "free");
  assert.equal(state.snapshot().party[0]?.hp, 8);
  assert.equal(state.snapshot().party[0]?.mp, 1);

  await io.send("walkpath", {
    path: [
      [3, 2],
      [3, 1],
    ],
  });
  assert.deepEqual(state.snapshot().position.cell, [3, 1]);
  assert.equal(state.snapshot().scene, "free");
  assert.equal(state.snapshot().party[0]?.hp, 8);
  assert.equal(state.snapshot().party[0]?.mp, 1);
});

void test("a scripted bed requires an allowed side and Yes choice, deducts gil, and is repeatable", async () => {
  const { repository, graph } = await fixture();
  await repository.prepare();
  const state = new GameState({
    position: { mapId: 11, cell: [0, 1], layer: 1, facing: "Right" },
    party: party(),
    money: 50,
  });
  state.updatePartyMember("测试勇者", { hp: 8, mp: 1, statuses: ["无法战斗"] });
  const io = createSimGameIO(state, repository, { graph });

  // Wrong side (West, bit 8; bed only allows Down/South, bit 4): no reaction and no heal.
  await io.send("keys", { keys: ["Enter"] });
  assert.equal(state.snapshot().scene, "free");
  assert.equal(state.snapshot().party[0]?.hp, 8);
  assert.equal(state.snapshot().money, 50);

  // Move to the allowed South cell [1, 2] facing Up and confirm: opens dialog then choice.
  state.moveTo([1, 2]);
  state.setFacing("Up");
  await io.send("keys", { keys: ["Enter"] });
  assert.equal(state.snapshot().scene, "dialog");
  assert.equal(state.snapshot().party[0]?.hp, 8, "dialog pauses before healing");

  await io.send("story");
  assert.equal(state.snapshot().scene, "choice");
  assert.equal(state.snapshot().party[0]?.hp, 8, "choice pauses before healing");

  // Default cursor is 1 ("否"): confirming declines without healing or charging gil.
  await io.send("keys", { keys: ["Enter"] });
  assert.equal(state.snapshot().scene, "free");
  assert.equal(state.snapshot().party[0]?.hp, 8);
  assert.equal(state.snapshot().money, 50);

  // Repeat interaction (bed is repeatable) and move cursor Up to 0 ("是"): heals and deducts 10 gil.
  await io.send("keys", { keys: ["Enter"] });
  await io.send("story");
  assert.equal(state.snapshot().scene, "choice");
  await io.send("keys", { keys: ["Up", "Enter"] });
  assert.equal(state.snapshot().scene, "free");
  assert.equal(state.snapshot().party[0]?.hp, 30);
  assert.equal(state.snapshot().party[0]?.mp, 5);
  assert.deepEqual(state.snapshot().party[0]?.statuses, []);
  assert.equal(state.snapshot().money, 40);
});

void test("a restore point can be triggered a second time in the fake game", async () => {
  const { repository, graph } = await fixture();
  const state = stateAt([0, 0], "Right");
  const io = createSimGameIO(state, repository, { graph });

  state.updatePartyMember("测试勇者", { hp: 10, mp: 1 });
  await io.send("keys", { keys: ["Enter"] });
  await io.send("story");
  assert.equal(state.snapshot().party[0]?.hp, 30);

  state.updatePartyMember("测试勇者", { hp: 12, mp: 2 });
  await io.send("keys", { keys: ["Enter"] });
  assert.equal(state.snapshot().scene, "dialog");
  await io.send("story");
  assert.equal(state.snapshot().party[0]?.hp, 30);
  assert.equal(state.snapshot().party[0]?.mp, 5);
});
