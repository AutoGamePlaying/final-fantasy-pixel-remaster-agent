import assert from "node:assert/strict";
import { join } from "node:path";
import test from "node:test";
import {
  loadFlagGraph,
  loadGameData,
  type EventEffect,
  type FlagGraph,
  type ScriptEffect,
  type SysCallMeaning,
} from "../../../src/data/index.ts";
import { applyEventEffects, EventLayers } from "../../../src/io/sim/effects.ts";
import {
  findTriggeredEvents,
  finishTriggeredEvent,
  type TriggeredEvent,
} from "../../../src/io/sim/events.ts";
import { createSimGameIO } from "../../../src/io/sim/game-io.ts";
import { GameRepository } from "../../../src/io/sim/repository.ts";
import { GameState } from "../../../src/io/sim/state.ts";
import type {
  CellTuple,
  Facing,
  FlagEntry,
  ItemStack,
  PartyMemberState,
} from "../../../src/io/sim/types.ts";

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
  const repository = new GameRepository(data);
  await repository.prepare();
  return { repository, graph };
}

function firstEvent(events: readonly TriggeredEvent[]): TriggeredEvent {
  const event = events[0];
  assert.ok(event);
  return event;
}

function party(): PartyMemberState[] {
  return [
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
  ];
}

function stateAt(
  cell: CellTuple,
  options: {
    readonly facing?: Facing;
    readonly flags?: readonly FlagEntry[];
    readonly items?: readonly ItemStack[];
  } = {},
): GameState {
  return new GameState({
    position: { mapId: 10, cell, layer: 1, facing: options.facing ?? "Down" },
    party: party(),
    flags: options.flags ?? [],
    items: options.items ?? [],
  });
}

function flag(kind: string, index: number, value: number): FlagEntry {
  return { kind, index, value };
}

function scriptEffect(effect: ScriptEffect): EventEffect {
  return {
    scriptName: "sc_test",
    scriptLocation: "test",
    instructionIndex: 0,
    path: { kind: "always" },
    afterBattle: false,
    effect,
  };
}

function sysCallEvent(name: string, meaning: SysCallMeaning): EventEffect {
  return scriptEffect({
    instructionIndex: 0,
    entryPoint: 0,
    segment: "Main",
    path: { kind: "always" },
    occurrence: "unconditional",
    kind: "sys-call",
    name,
    meaning,
  });
}

function stateChangeEvent(operation: string, iValues: readonly number[] = []): EventEffect {
  return scriptEffect({
    instructionIndex: 0,
    entryPoint: 0,
    segment: "Main",
    path: { kind: "always" },
    occurrence: "unconditional",
    kind: "state-change",
    operation,
    operands: { iValues, rValues: [], sValues: [] },
  });
}

void test("a name-input SysCall pauses the script and exposes the default text", async () => {
  const { repository } = await fixture();
  const state = stateAt([2, 2]);
  const effects = [
    sysCallEvent("名前入力：バッツ", { kind: "name-input", character: "バッツ" }),
    sysCallEvent("パーティ加入：レナ", { kind: "party", operation: "join", character: "レナ" }),
  ];

  const paused = applyEventEffects(state, effects, { repository });

  assert.equal(paused.status, "name");
  assert.equal(paused.nextIndex, 1);
  assert.equal(state.snapshot().scene, "nameInput");
  assert.equal(state.snapshot().nameInput, "バッツ");
  assert.equal(state.snapshot().party.length, 1);

  const resumed = applyEventEffects(state, effects, { repository, startIndex: 1 });
  assert.equal(resumed.status, "done");
  assert.equal(state.snapshot().party.length, 2);
  const joined = state.snapshot().party[1];
  assert.equal(joined?.characterId, 2);
  assert.equal(joined.name, "蕾娜");
  assert.equal(joined.job, "自由人");
  assert.equal(joined.hp, 20);
});

void test("LoseVehicle disables the vehicle off-map and preserves its world cell", async () => {
  const { repository } = await fixture();
  const state = stateAt([3, 2]);
  state.setVehicle({ kind: "chocobo", mapId: 1, cell: [30, 40], riding: true });

  applyEventEffects(state, [stateChangeEvent("LoseVehicle")], { repository });

  assert.deepEqual(state.snapshot().vehicle, {
    kind: "chocobo",
    mapId: -1,
    cell: [30, 40],
    riding: false,
    enabled: false,
  });
});

void test("UseItem consumes the script's item just like RemoveItem", async () => {
  const { repository } = await fixture();
  const state = stateAt([2, 2], { items: [{ itemId: 57, count: 2 }] });
  const effect = scriptEffect({
    instructionIndex: 0,
    entryPoint: 0,
    segment: "Main",
    path: { kind: "always" },
    occurrence: "unconditional",
    kind: "item",
    operation: "use",
    itemId: 57,
    quantity: 1,
  });

  assert.equal(applyEventEffects(state, [effect], { repository }).status, "done");
  assert.deepEqual(state.snapshot().items, [{ itemId: 57, count: 1 }]);
});

void test("SwitchVehicleActive only shows a cutscene vehicle and keeps the party's vehicle", async () => {
  const { repository } = await fixture();
  const state = stateAt([2, 2]);
  const vehicle = { kind: "drake" as const, mapId: 10, cell: [2, 2] as const, riding: false };
  state.setVehicle({ ...vehicle, cell: [2, 2] });

  applyEventEffects(state, [stateChangeEvent("SwitchVehicleActive", [0])], { repository });
  assert.deepEqual(state.snapshot().vehicle, vehicle);

  applyEventEffects(state, [stateChangeEvent("SwitchVehicleActive", [1])], { repository });
  assert.deepEqual(state.snapshot().vehicle, vehicle);
});

void test("SetRandomValue uses the inclusive range from the shared deterministic source", async () => {
  const { repository } = await fixture();
  const state = stateAt([2, 2]);
  const effect = scriptEffect({
    instructionIndex: 0,
    entryPoint: 0,
    segment: "Main",
    path: { kind: "always" },
    occurrence: "unconditional",
    kind: "variable-write",
    variable: { kind: "state", stateKind: "variable", name: "AreaLocalVariable", index: 1 },
    operator: "随机数",
    value: { kind: "unknown", name: "随机范围" },
    randomRange: { minimum: 0, maximum: 5 },
  });

  applyEventEffects(state, [effect], { repository, randomInt: () => 5 });
  assert.equal(state.variableValue("AreaLocalVariable", 1), 5);
});

void test("render, airship-flight and tutorial effects keep their non-gameplay semantics", async () => {
  const { repository } = await fixture();
  const state = stateAt([2, 2]);
  const effects = [
    stateChangeEvent("ChangeMapRenderArea"),
    stateChangeEvent("AddAirShipRotateChangeTask"),
    stateChangeEvent("AddAirShipMoveTask"),
    stateChangeEvent("StartAirShipAutoManipulate"),
    sysCallEvent("チュートリアル：ジョブ", { kind: "tutorial", topic: "ジョブ" }),
  ];

  assert.equal(applyEventEffects(state, effects, { repository }).status, "done");
  assert.equal(state.snapshot().debug.length, effects.length);
});

void test("stepping on a trigger cell returns the event and applies its effects", async () => {
  const { repository, graph } = await fixture();
  const state = stateAt([2, 2]);

  const events = findTriggeredEvents(state, repository, graph, {
    kind: "step",
    mapId: 10,
    cell: [2, 2],
  });
  assert.equal(events.length, 1);
  assert.equal(firstEvent(events).node.scriptName, "sc_e_step");

  const effects = firstEvent(events).effects;
  const result = applyEventEffects(state, effects, { repository });
  assert.equal(result.status, "done");
  assert.equal(state.flagValue("ScenarioFlag1", 10), 1);
  assert.equal(state.snapshot().items.find((item) => item.itemId === 50)?.count, 1);
});

void test("confirm in front of a door needs the event layer to be visible", async () => {
  const { repository, graph } = await fixture();
  const hidden = stateAt([3, 3], {
    facing: "Up",
    flags: [flag("ScenarioFlag1", 24, 0)],
  });
  assert.deepEqual(
    findTriggeredEvents(hidden, repository, graph, {
      kind: "confirm",
      mapId: 10,
      cell: [3, 3],
      facing: "Up",
    }),
    [],
  );

  const visible = stateAt([3, 3], {
    facing: "Up",
    flags: [flag("ScenarioFlag1", 1, 1), flag("ScenarioFlag1", 24, 0)],
  });
  const events = findTriggeredEvents(visible, repository, graph, {
    kind: "confirm",
    mapId: 10,
    cell: [3, 3],
    facing: "Up",
  });
  assert.equal(events.length, 1);
  assert.equal(firstEvent(events).node.scriptName, "sc_e_door");
});

void test("an event layer disappears again when its flag turns off", async () => {
  const { repository, graph } = await fixture();
  const on = stateAt([3, 3], {
    facing: "Up",
    flags: [flag("ScenarioFlag1", 1, 1), flag("ScenarioFlag1", 24, 0)],
  });
  assert.equal(
    findTriggeredEvents(on, repository, graph, {
      kind: "confirm",
      mapId: 10,
      cell: [3, 3],
      facing: "Up",
    }).length,
    1,
  );
  const off = stateAt([3, 3], {
    facing: "Up",
    flags: [flag("ScenarioFlag1", 1, 0), flag("ScenarioFlag1", 24, 0)],
  });
  assert.deepEqual(
    findTriggeredEvents(off, repository, graph, {
      kind: "confirm",
      mapId: 10,
      cell: [3, 3],
      facing: "Up",
    }),
    [],
  );
});

void test("setting a flag makes the next event triggerable", async () => {
  const { repository, graph } = await fixture();
  const state = stateAt([5, 5], { facing: "Up" });
  assert.deepEqual(
    findTriggeredEvents(state, repository, graph, {
      kind: "step",
      mapId: 10,
      cell: [5, 4],
    }),
    [],
  );

  const first = findTriggeredEvents(state, repository, graph, {
    kind: "step",
    mapId: 10,
    cell: [4, 4],
  });
  assert.equal(first.length, 1);
  applyEventEffects(state, firstEvent(first).effects, { repository });
  assert.equal(state.flagValue("ScenarioFlag1", 50), 1);

  const after = findTriggeredEvents(state, repository, graph, {
    kind: "confirm",
    mapId: 10,
    cell: [5, 5],
    facing: "Up",
  });
  assert.equal(after.length, 1);
  applyEventEffects(state, firstEvent(after).effects, { repository });
  assert.equal(state.flagValue("ScenarioFlag1", 51), 1);
});

void test("a one-off event is recorded and does not trigger again", async () => {
  const { repository, graph } = await fixture();
  const state = stateAt([2, 4]);
  const trigger = {
    kind: "step" as const,
    mapId: 10,
    cell: [2, 4] as CellTuple,
  };

  const first = findTriggeredEvents(state, repository, graph, trigger);
  assert.equal(first.length, 1);
  applyEventEffects(state, firstEvent(first).effects, { repository });
  assert.equal(state.flagValue("ScenarioFlag1", 40), 1);
  assert.equal(findTriggeredEvents(state, repository, graph, trigger).length, 1);
  finishTriggeredEvent(state, firstEvent(first).node);

  assert.deepEqual(findTriggeredEvents(state, repository, graph, trigger), []);
  assert.ok(state.snapshot().triggeredEvents.includes(firstEvent(first).node.id));
});

void test("a choice stops the replay and resumes on the selected branch", async () => {
  const { repository, graph } = await fixture();
  const trigger = {
    kind: "confirm" as const,
    mapId: 10,
    cell: [3, 5] as CellTuple,
    facing: "Up" as const,
  };

  const first = stateAt([3, 5], { facing: "Up" });
  const events = findTriggeredEvents(first, repository, graph, trigger);
  assert.equal(events.length, 1);
  const effects = firstEvent(events).effects;
  const stopped = applyEventEffects(first, effects, { repository });
  assert.equal(stopped.status, "choice");
  assert.equal(stopped.choice?.mode, 2);
  assert.equal(first.snapshot().scene, "choice");
  assert.equal(first.flagValue("ScenarioFlag1", 31), undefined);

  const trueBranch = applyEventEffects(first, effects, {
    repository,
    selection: 1,
    startIndex: stopped.nextIndex,
  });
  assert.equal(trueBranch.status, "done");
  assert.equal(first.flagValue("ScenarioFlag1", 31), 1);
  assert.equal(first.flagValue("ScenarioFlag1", 30), undefined);

  const second = stateAt([3, 5], { facing: "Up" });
  const secondStopped = applyEventEffects(second, effects, { repository });
  applyEventEffects(second, effects, {
    repository,
    selection: 0,
    startIndex: secondStopped.nextIndex,
  });
  assert.equal(second.flagValue("ScenarioFlag1", 30), 1);
  assert.equal(second.flagValue("ScenarioFlag1", 31), undefined);
});

void test("a battle stops at the battle scene and the after-battle continuation runs", async () => {
  const { repository, graph } = await fixture();
  const state = stateAt([3, 3], {
    facing: "Up",
    flags: [flag("ScenarioFlag1", 1, 1), flag("ScenarioFlag1", 24, 0)],
    items: [{ itemId: 44, count: 1 }],
  });
  const layers = new EventLayers();
  const events = findTriggeredEvents(state, repository, graph, {
    kind: "confirm",
    mapId: 10,
    cell: [3, 3],
    facing: "Up",
  });
  const result = applyEventEffects(state, firstEvent(events).effects, {
    repository,
    layers,
  });
  assert.equal(result.status, "battle");
  const battle = result.battle;
  assert.ok(battle);
  assert.equal(battle.groupId, 441);
  assert.equal(battle.boss, true);
  assert.equal(battle.continuation, "sc_e_door_after");
  assert.equal(state.snapshot().scene, "battle");
  assert.equal(state.flagValue("ScenarioFlag1", 24), 1);
  assert.equal(
    state.snapshot().items.some((item) => item.itemId === 44),
    false,
  );
  assert.equal(state.snapshot().vehicle?.kind, "ship");
  assert.equal(state.snapshot().vehicle?.riding, true);
  assert.deepEqual(result.visibleLayers, ["ev_lobster"]);

  state.setScene("free");
  const after = findTriggeredEvents(state, repository, graph, {
    kind: "battle-end",
    mapId: 10,
    eventId: firstEvent(events).node.id,
  });
  assert.equal(after.length, 1);
  const continued = applyEventEffects(state, firstEvent(after).effects, {
    repository,
    layers,
  });
  assert.equal(continued.status, "done");
  assert.equal(state.flagValue("ScenarioFlag1", 25), 1);
  assert.equal(state.snapshot().scene, "free");
});

void test("a script map change moves the party to the exported arrival point", async () => {
  const { repository, graph } = await fixture();
  const state = stateAt([4, 3]);

  const events = findTriggeredEvents(state, repository, graph, {
    kind: "confirm",
    mapId: 10,
    cell: [4, 3],
    facing: "Up",
  });
  const result = applyEventEffects(state, firstEvent(events).effects, {
    repository,
  });
  assert.equal(result.status, "done");
  assert.equal(result.mapChanged, true);
  assert.equal(state.snapshot().position.mapId, 11);
  assert.deepEqual(state.snapshot().position.cell, [2, 2]);
});

void test("a map change without an exported arrival point stops instead of guessing", async () => {
  const { repository, graph } = await fixture();
  const state = stateAt([0, 1]);
  const events = findTriggeredEvents(state, repository, graph, {
    kind: "step",
    mapId: 10,
    cell: [0, 1],
  });
  assert.equal(firstEvent(events).node.scriptName, "sc_e_missing_landing");
  assert.throws(
    () => applyEventEffects(state, firstEvent(events).effects, { repository }),
    /落点未知（地图 11 到达点 999）/u,
  );
});

void test("party join and leave follow the scripted SysCall", async () => {
  const { repository, graph } = await fixture();
  const state = stateAt([3, 4]);
  const join = findTriggeredEvents(state, repository, graph, {
    kind: "confirm",
    mapId: 10,
    cell: [3, 4],
    facing: "Up",
  });
  applyEventEffects(state, firstEvent(join).effects, { repository });
  assert.ok(state.snapshot().party.some((member) => member.name === "仮想員"));

  const leave = findTriggeredEvents(state, repository, graph, {
    kind: "confirm",
    mapId: 10,
    cell: [4, 4],
    facing: "Up",
  });
  applyEventEffects(state, firstEvent(leave).effects, { repository });
  assert.equal(
    state.snapshot().party.some((member) => member.name === "仮想員"),
    false,
  );
});

void test("leaving a character who is not in the party is a no-op and the script continues", async () => {
  const { repository } = await fixture();
  const state = stateAt([3, 4]);
  const before = state.snapshot().party;
  const leave = sysCallEvent("パーティ離脱：レナ", {
    kind: "party",
    operation: "leave",
    character: "レナ",
  });
  const write = scriptEffect({
    instructionIndex: 1,
    entryPoint: 0,
    segment: "Main",
    path: { kind: "always" },
    occurrence: "unconditional",
    kind: "flag-write",
    flag: { kind: "state", stateKind: "flag", name: "ScenarioFlag1", index: 61 },
    value: true,
  });

  const result = applyEventEffects(state, [leave, write], { repository });

  assert.equal(result.status, "done");
  assert.deepEqual(state.snapshot().party, before);
  assert.equal(state.flagValue("ScenarioFlag1", 61), 1);
});

void test("joining an existing party member is a no-op and the script continues", async () => {
  const { repository } = await fixture();
  const state = stateAt([3, 4]);
  state.addPartyMember(repository.initialPartyMember(2));
  const before = state.snapshot().party;
  const join = sysCallEvent("パーティ加入：レナ", {
    kind: "party",
    operation: "join",
    character: "レナ",
  });
  const write = scriptEffect({
    instructionIndex: 1,
    entryPoint: 0,
    segment: "Main",
    path: { kind: "always" },
    occurrence: "unconditional",
    kind: "flag-write",
    flag: { kind: "state", stateKind: "flag", name: "ScenarioFlag1", index: 60 },
    value: true,
  });

  const result = applyEventEffects(state, [join, write], { repository });

  assert.equal(result.status, "done");
  assert.deepEqual(state.snapshot().party, before);
  assert.equal(state.flagValue("ScenarioFlag1", 60), 1);
});

void test("party join rejects a character missing from master data", async () => {
  const { repository } = await fixture();
  const state = stateAt([3, 4]);
  const unknown = sysCallEvent("パーティ加入：未知", {
    kind: "party",
    operation: "join",
    character: "未知",
  });
  assert.throws(() => applyEventEffects(state, [unknown], { repository }), /没有找到三语名/);
});

void test("a script can dismount the vehicle before another effect", async () => {
  const { repository, graph } = await fixture();
  const state = stateAt([5, 4], { facing: "Up" });
  state.setVehicle({ kind: "ship", mapId: 10, cell: [5, 4], riding: true });
  const events = findTriggeredEvents(state, repository, graph, {
    kind: "confirm",
    mapId: 10,
    cell: [5, 4],
    facing: "Up",
  });
  assert.equal(firstEvent(events).node.scriptName, "sc_e_dismount");
  applyEventEffects(state, firstEvent(events).effects, { repository });
  assert.equal(state.snapshot().vehicle?.riding, false);
});

void test("an unsupported effect stops with the script name and instruction index", async () => {
  const { repository, graph } = await fixture();
  const state = stateAt([5, 3]);
  const events = findTriggeredEvents(state, repository, graph, {
    kind: "confirm",
    mapId: 10,
    cell: [5, 3],
    facing: "Up",
  });
  assert.equal(events.length, 1);
  assert.throws(
    () => applyEventEffects(state, firstEvent(events).effects, { repository }),
    /假游戏不支持效果 SetEventSkipMode 的事件跳过模式没有可回放的状态（脚本 sc_e_bad 第 0 条）/u,
  );
});

void test("map-enter triggers the event on the arrival cell", async () => {
  const { repository, graph } = await fixture();
  const state = stateAt([2, 2]);
  const events = findTriggeredEvents(state, repository, graph, {
    kind: "map-enter",
    mapId: 10,
    cell: [2, 2],
  });
  assert.equal(events.length, 1);
  assert.equal(firstEvent(events).node.scriptName, "sc_e_step");
});

void test("a numeric condition id resolves its name through condition.csv", async () => {
  const { repository, graph } = await fixture();
  const state = stateAt([2, 1], { facing: "Up" });
  const events = findTriggeredEvents(state, repository, graph, {
    kind: "confirm",
    mapId: 10,
    cell: [2, 1],
    facing: "Up",
  });
  assert.equal(firstEvent(events).node.scriptName, "sc_e_condition_number");
  applyEventEffects(state, firstEvent(events).effects, { repository });
  assert.deepEqual(state.snapshot().party[0]?.statuses, ["无法战斗"]);
});

void test("an unknown numeric condition keeps its number and notes it in debug", async () => {
  const { repository, graph } = await fixture();
  const state = stateAt([3, 1], { facing: "Up" });
  const events = findTriggeredEvents(state, repository, graph, {
    kind: "confirm",
    mapId: 10,
    cell: [3, 1],
    facing: "Up",
  });
  applyEventEffects(state, firstEvent(events).effects, { repository });
  assert.deepEqual(state.snapshot().party[0]?.statuses, ["状态999"]);
  assert.ok(
    state.snapshot().debug.some((note) => note.includes("没有编号 999")),
    "debug 里应说明状态名查不到",
  );
});

void test("RemoveCondition with a numeric id clears that condition", async () => {
  const { repository, graph } = await fixture();
  const state = stateAt([2, 1], { facing: "Up" });
  const add = findTriggeredEvents(state, repository, graph, {
    kind: "confirm",
    mapId: 10,
    cell: [2, 1],
    facing: "Up",
  });
  applyEventEffects(state, firstEvent(add).effects, { repository });
  state.moveTo([4, 1]);
  const remove = findTriggeredEvents(state, repository, graph, {
    kind: "confirm",
    mapId: 10,
    cell: [4, 1],
    facing: "Up",
  });
  assert.equal(firstEvent(remove).node.scriptName, "sc_e_remove_condition_number");
  applyEventEffects(state, firstEvent(remove).effects, { repository });
  assert.deepEqual(state.snapshot().party[0]?.statuses, []);
});

void test("SetVehicle places the named transportation at its exported cell", async () => {
  const { repository, graph } = await fixture();
  const state = stateAt([2, 2], { facing: "Up" });
  const events = findTriggeredEvents(state, repository, graph, {
    kind: "confirm",
    mapId: 10,
    cell: [2, 2],
    facing: "Up",
  });
  assert.equal(firstEvent(events).node.scriptName, "sc_e_set_vehicle");
  applyEventEffects(state, firstEvent(events).effects, { repository });
  assert.deepEqual(state.snapshot().vehicle, {
    kind: "airship",
    mapId: 10,
    cell: [4, 5],
    riding: false,
    enabled: true,
    transportationId: 12,
  });
});

void test("OnTheVehicle makes the party ride the vehicle it stands on", async () => {
  const { repository, graph } = await fixture();
  const state = stateAt([3, 2], { facing: "Up" });
  state.setVehicle({ kind: "ship", mapId: 10, cell: [3, 1], riding: false });
  const events = findTriggeredEvents(state, repository, graph, {
    kind: "confirm",
    mapId: 10,
    cell: [3, 2],
    facing: "Up",
  });
  assert.equal(firstEvent(events).node.scriptName, "sc_e_on_vehicle");
  applyEventEffects(state, firstEvent(events).effects, { repository });
  assert.equal(state.snapshot().vehicle?.riding, true);
});

void test("RemoveGil subtracts the scripted amount without going negative", async () => {
  const { repository, graph } = await fixture();
  const state = stateAt([4, 2], { facing: "Up" });
  state.addMoney(100);
  const events = findTriggeredEvents(state, repository, graph, {
    kind: "confirm",
    mapId: 10,
    cell: [4, 2],
    facing: "Up",
  });
  assert.equal(firstEvent(events).node.scriptName, "sc_e_remove_gil");
  applyEventEffects(state, firstEvent(events).effects, { repository });
  assert.equal(state.snapshot().money, 60);
});

void test("an expired timer runs the script bound to it", async () => {
  const { repository, graph } = await fixture();
  const state = stateAt([0, 1], { facing: "Up" });
  const io = createSimGameIO(state, repository, { graph });

  await io.send("keys", { keys: ["Enter"] });
  assert.equal(state.snapshot().timers.length, 1);
  await io.sleep(2600);
  assert.equal(state.flagValue("ScenarioFlag1", 77), 1);
  assert.equal(state.snapshot().timers.length, 0);
});

void test("a timer that expires while walking also runs its script", async () => {
  const { repository, graph } = await fixture();
  const state = stateAt([1, 2], { facing: "Right" });
  state.startTimer("sc_timer_timeout", 1000, false);
  const io = createSimGameIO(state, repository, { graph, millisecondsPerCell: 2000 });

  await io.send("walkpath", {
    path: [
      [1, 2],
      [2, 2],
    ],
  });
  assert.equal(state.flagValue("ScenarioFlag1", 77), 1);
});

void test("a timer whose script is missing from the data stops the run", async () => {
  const { repository, graph } = await fixture();
  const state = stateAt([0, 1], { facing: "Up" });
  state.startTimer("sc_missing_timeout", 100, false);
  const io = createSimGameIO(state, repository, { graph });

  await assert.rejects(io.sleep(200), /找不到到期脚本/u);
});
