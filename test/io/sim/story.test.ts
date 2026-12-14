import assert from "node:assert/strict";
import { join } from "node:path";
import test from "node:test";
import { createGameClient } from "../../../src/io/client.ts";
import {
  ALWAYS,
  loadFlagGraph,
  loadGameData,
  type EventEffect,
  type FlagGraph,
} from "../../../src/data/index.ts";
import { applyEventEffects } from "../../../src/io/sim/effects.ts";
import { findTriggeredEvents } from "../../../src/io/sim/events.ts";
import { SimBattle } from "../../../src/io/sim/battle.ts";
import { createSimGameIO } from "../../../src/io/sim/game-io.ts";
import { GameRepository } from "../../../src/io/sim/repository.ts";
import { GameState } from "../../../src/io/sim/state.ts";
import { SimStory } from "../../../src/io/sim/story.ts";
import type { Facing, FlagEntry, ItemStack } from "../../../src/io/sim/types.ts";

const FIXTURE = join(import.meta.dirname, "..", "..", "fixtures", "io", "sim", "events");

async function fixture(): Promise<{ repository: GameRepository; graph: FlagGraph }> {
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

function stateAt(
  cell: readonly [number, number],
  options: {
    readonly mapId?: number;
    readonly facing?: Facing;
    readonly flags?: readonly FlagEntry[];
    readonly items?: readonly ItemStack[];
  } = {},
): GameState {
  return new GameState({
    position: {
      mapId: options.mapId ?? 10,
      cell: [cell[0], cell[1]],
      layer: 1,
      facing: options.facing ?? "Down",
    },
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
    flags: options.flags ?? [],
    items: options.items ?? [],
  });
}

void test("walkpath stops on a stepped event cell and applies its effects", async () => {
  const { repository, graph } = await fixture();
  const state = stateAt([1, 3]);
  const client = createGameClient(createSimGameIO(state, repository, { graph }));

  const walked = await client.walkpath([
    [1, 3],
    [1, 2],
  ]);
  assert.equal(walked.reason, "state:Event");
  assert.deepEqual(walked.pos?.cell, [1, 2]);
  assert.equal(state.variableValue("Variable1", 0), 7);
});

void test("a stepped restore point runs its script dialog then refills HP/MP", async () => {
  const { repository, graph } = await fixture();
  const state = stateAt([3, 5]);
  state.updatePartyMember("测试勇者", { hp: 10, mp: 1, statuses: ["毒"] });
  const client = createGameClient(createSimGameIO(state, repository, { graph }));

  const walked = await client.walkpath([
    [3, 5],
    [2, 5],
  ]);
  assert.equal(walked.reason, "state:Event");
  assert.deepEqual(walked.pos?.cell, [2, 5]);
  assert.equal(state.snapshot().scene, "dialog");
  assert.deepEqual(state.snapshot().dialog?.lines, ["TEST_RESTORE_1"]);
  assert.equal(state.snapshot().party[0]?.hp, 10, "RecoveryHP runs only after the message");

  await client.story();
  assert.equal(state.snapshot().scene, "free");
  assert.equal(state.snapshot().party[0]?.hp, 30);
  assert.equal(state.snapshot().party[0]?.mp, 5);
  assert.deepEqual(state.snapshot().party[0]?.statuses, []);
});

void test("confirm uses the data-layer mode and runs a ChangeScript chain once", async () => {
  const { repository, graph } = await fixture();
  const state = stateAt([0, 2], { facing: "Down" });
  const client = createGameClient(createSimGameIO(state, repository, { graph }));

  await client.keys(["Enter"]);
  assert.equal(state.flagValue("ScenarioFlag1", 70), 1);
  assert.equal(state.flagValue("ScenarioFlag1", 71), 1);
});

void test("a confirm-only object is not triggered by stepping onto its cell", async () => {
  const { repository, graph } = await fixture();
  const state = stateAt([0, 2], { facing: "Down" });
  const client = createGameClient(
    createSimGameIO(state, repository, { graph, encounterEverySteps: 0 }),
  );

  await client.walkpath([
    [0, 2],
    [0, 3],
  ]);
  assert.equal(state.flagValue("ScenarioFlag1", 70), undefined);
  assert.equal(state.flagValue("ScenarioFlag1", 71), undefined);
});

void test("a map change runs the auto object and the arrival step event", async () => {
  const { repository, graph } = await fixture();
  const state = stateAt([4, 3], { facing: "Up" });
  const client = createGameClient(createSimGameIO(state, repository, { graph }));

  await client.keys(["Enter"]);
  assert.equal(state.snapshot().position.mapId, 11);
  assert.equal(state.flagValue("ScenarioFlag1", 80), 1);
  assert.ok(
    state.snapshot().debug.some((note) => note.includes("换图后自动对象")),
    "调试信息应列出换图后自动对象",
  );
});

void test("an object with an unknown trigger mode never fires and is listed in debug", async () => {
  const { repository, graph } = await fixture();
  const state = stateAt([0, 4], { facing: "Down" });
  const client = createGameClient(createSimGameIO(state, repository, { graph }));

  await client.keys(["Enter"]);
  assert.equal(state.flagValue("ScenarioFlag1", 72), undefined);
  assert.ok(state.snapshot().debug.some((note) => note.includes("触发方式未知")));
});

void test("after winning a scripted boss battle the stored continuation runs", async () => {
  const { repository, graph } = await fixture();
  const state = stateAt([3, 3], {
    facing: "Up",
    flags: [
      { kind: "ScenarioFlag1", index: 1, value: 1 },
      { kind: "ScenarioFlag1", index: 24, value: 0 },
    ],
    items: [{ itemId: 44, count: 1 }],
  });
  const io = createSimGameIO(state, repository, { graph });
  const client = createGameClient(io);

  await client.keys(["Enter"]);
  assert.equal(state.snapshot().scene, "battle");
  assert.equal(state.flagValue("ScenarioFlag1", 24), 1);

  const battle = await client.battle();
  assert.equal(battle.ok, true);
  assert.equal(state.snapshot().scene, "free");
  assert.equal(state.flagValue("ScenarioFlag1", 25), 1);
});

void test("Calc writes a variable and a Branch reads it", async () => {
  const { repository, graph } = await fixture();
  const state = stateAt([1, 2]);

  const calc = findAndApply(state, repository, graph, "step", [1, 2]);
  assert.equal(calc, "done");
  assert.equal(state.variableValue("Variable1", 0), 7);

  state.moveTo([5, 1]);
  const branch = findAndApply(state, repository, graph, "step", [5, 1]);
  assert.equal(branch, "done");
  assert.equal(state.flagValue("ScenarioFlag1", 61), 1);
});

void test("ChangeScriptAtOnTrigger replaces the NPC script on the next talk", async () => {
  const { repository, graph } = await fixture();
  const state = stateAt([5, 4], { facing: "Down" });
  const client = createGameClient(createSimGameIO(state, repository, { graph }));

  await client.keys(["Enter"]);
  assert.equal(state.flagValue("ScenarioFlag1", 73), 1);
  assert.equal(state.snapshot().scriptOverrides.length, 1);
  assert.equal(state.snapshot().scriptOverrides[0]?.script, "sc_e_changed");

  await client.keys(["Enter"]);
  assert.equal(state.flagValue("ScenarioFlag1", 71), 1);
});

void test("a job-unlock SysCall adds the job to the state", async () => {
  const { repository, graph } = await fixture();
  const state = stateAt([5, 1], { facing: "Up" });
  const client = createGameClient(createSimGameIO(state, repository, { graph }));

  await client.keys(["Enter"]);
  assert.deepEqual(state.snapshot().unlockedJobs, ["試験職"]);
});

void test("AddCondition and RemoveCondition add and remove a status", async () => {
  const { repository, graph } = await fixture();
  const state = stateAt([1, 3], { facing: "Down" });
  const client = createGameClient(createSimGameIO(state, repository, { graph }));

  await client.keys(["Enter"]);
  assert.deepEqual(state.snapshot().party[0]?.statuses, ["毒"]);

  state.moveTo([1, 4]);
  await client.keys(["Enter"]);
  assert.deepEqual(state.snapshot().party[0]?.statuses, []);
});

void test("a timer starts on the fake clock, counts down and finishes", async () => {
  const { repository, graph } = await fixture();
  const state = stateAt([0, 1], { facing: "Up" });
  const io = createSimGameIO(state, repository, { graph });
  const client = createGameClient(io);

  await client.keys(["Enter"]);
  const started = await client.pos();
  const timer = started.timer;
  assert.ok(timer);
  assert.equal(timer.active, true);
  assert.equal(timer.seconds, 2.5);

  await io.sleep(1000);
  const ticked = await client.pos();
  assert.equal(ticked.timer?.seconds, 1.5);

  state.moveTo([0, 1]);
  state.setFacing("Down");
  await client.keys(["Enter"]);
  assert.equal(state.snapshot().timers.length, 0);
});

void test("逐页翻完对话、旗标、木偶移动和离队按脚本顺序执行", async () => {
  const { repository, graph } = await fixture();
  const state = new GameState({
    position: { mapId: 20, cell: [1, 0], layer: 1, facing: "Down" },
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
      {
        characterId: 7,
        name: "仮想員",
        jobId: 1,
        job: "自由人",
        level: 1,
        hp: 10,
        maxHp: 10,
        mp: 0,
        maxMp: 0,
        statuses: [],
        skills: [],
      },
    ],
    items: [{ itemId: 42, count: 1 }],
  });
  const client = createGameClient(
    createSimGameIO(state, repository, { graph, encounterEverySteps: 0 }),
  );

  const walked = await client.walkpath([
    [1, 0],
    [1, 1],
  ]);
  assert.equal(walked.reason, "state:Event");
  assert.equal(state.snapshot().scene, "dialog");
  assert.equal(state.flagValue("ScenarioFlag1", 80), undefined);
  assert.deepEqual(state.snapshot().triggeredEvents, []);

  const first = await client.story();
  assert.equal(first.stop, "dialog");
  assert.equal(state.flagValue("ScenarioFlag1", 80), 1);
  assert.deepEqual(state.snapshot().triggeredEvents, []);

  const second = await client.story();
  assert.equal(second.stop, "free");
  assert.equal(state.flagValue("ScenarioFlag1", 81), 1);
  assert.deepEqual(state.snapshot().position.cell, [3, 3]);
  assert.equal(
    state.snapshot().party.some((member) => member.name === "仮想員"),
    false,
  );
  assert.equal(
    state.snapshot().items.some((item) => item.itemId === 42),
    false,
  );
  assert.equal(state.snapshot().triggeredEvents.length, 1);
  assert.deepEqual(
    findTriggeredEvents(state, repository, graph, {
      kind: "step",
      mapId: 20,
      cell: [1, 1],
    }),
    [],
  );
});

void test("Select 的 0 模式使用系统是否二选一，不是零个选项", async () => {
  const { repository } = await fixture();
  const entry: EventEffect = {
    scriptName: "sc_test",
    scriptLocation: "test/sc_test.json",
    instructionIndex: 2,
    path: ALWAYS,
    afterBattle: false,
    effect: {
      kind: "choice",
      mode: 0,
      defaultChoice: 0,
      instructionIndex: 2,
      entryPoint: 0,
      segment: "Main",
      path: ALWAYS,
      occurrence: "unconditional",
    },
  };

  const result = applyEventEffects(stateAt([1, 1]), [entry], { repository });
  assert.equal(result.status, "choice");
  assert.deepEqual(result.choice, { mode: 2, defaultChoice: 0 });
});

void test("选项停在中间，确认后按默认分支继续到脚本结束", async () => {
  const { repository, graph } = await fixture();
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
  const client = createGameClient(
    createSimGameIO(state, repository, { graph, encounterEverySteps: 0 }),
  );

  const walked = await client.walkpath([
    [5, 0],
    [5, 1],
  ]);
  assert.equal(walked.reason, "state:Event");
  assert.equal(state.snapshot().scene, "dialog");
  await client.story();
  assert.equal(state.snapshot().scene, "choice");
  assert.equal(state.flagValue("ScenarioFlag1", 82), 1);
  assert.equal(state.flagValue("ScenarioFlag1", 84), undefined);

  await client.keys(["Enter"]);
  assert.equal(state.snapshot().scene, "free");
  assert.equal(state.flagValue("ScenarioFlag1", 83), undefined);
  assert.equal(state.flagValue("ScenarioFlag1", 84), 1);
  assert.equal(state.flagValue("ScenarioFlag1", 85), 1);
  assert.equal(state.snapshot().triggeredEvents.length, 1);
});

void test("战斗停在中间，打赢后先跑接续再回到原脚本", async () => {
  const { repository, graph } = await fixture();
  const state = new GameState({
    position: { mapId: 20, cell: [6, 0], layer: 1, facing: "Down" },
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
  const client = createGameClient(
    createSimGameIO(state, repository, { graph, encounterEverySteps: 0 }),
  );

  const walked = await client.walkpath([
    [6, 0],
    [6, 1],
  ]);
  assert.equal(walked.reason, "state:Event");
  assert.equal(state.snapshot().scene, "dialog");
  await client.story();
  assert.equal(state.snapshot().scene, "battle");
  assert.equal(state.flagValue("ScenarioFlag1", 87), undefined);

  await client.battle();
  assert.equal(state.snapshot().scene, "dialog");
  assert.equal(state.flagValue("ScenarioFlag1", 87), 1);
  assert.equal(state.flagValue("ScenarioFlag1", 86), undefined);

  await client.story();
  assert.equal(state.snapshot().scene, "free");
  assert.equal(state.flagValue("ScenarioFlag1", 86), 1);
  assert.equal(state.snapshot().triggeredEvents.length, 1);
});

void test("不支持的效果停在中间不打一次性标记且可以重试", async () => {
  const { repository, graph } = await fixture();
  const state = new GameState({
    position: { mapId: 20, cell: [7, 6], layer: 1, facing: "Down" },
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
  const story = new SimStory(state, repository, new SimBattle(state, repository), { graph });
  const trigger = { kind: "step" as const, mapId: 20, cell: [7, 6] as const };

  assert.throws(
    () => story.step(),
    /假游戏不支持效果 SetEventSkipMode 的事件跳过模式没有可回放的状态（脚本 sc_flow_bad 第 1 条）/u,
  );
  assert.equal(state.snapshot().scene, "free");
  assert.equal(state.flagValue("ScenarioFlag1", 88), 1);
  assert.equal(state.flagValue("ScenarioFlag1", 89), undefined);
  assert.deepEqual(state.snapshot().triggeredEvents, []);
  assert.equal(findTriggeredEvents(state, repository, graph, trigger).length, 1);

  assert.throws(() => story.step(), /sc_flow_bad 第 1 条/u);
  assert.equal(state.flagValue("ScenarioFlag1", 89), undefined);
  assert.deepEqual(state.snapshot().triggeredEvents, []);
});

function findAndApply(
  state: GameState,
  repository: GameRepository,
  graph: FlagGraph,
  kind: "step" | "confirm",
  cell: readonly [number, number],
): string {
  const events =
    kind === "step"
      ? findTriggeredEvents(state, repository, graph, { kind, mapId: 10, cell })
      : findTriggeredEvents(state, repository, graph, {
          kind,
          mapId: 10,
          cell,
          facing: state.snapshot().position.facing,
        });
  const first = events[0];
  assert.ok(first);
  return applyEventEffects(state, first.effects, {
    repository,
    eventId: first.node.id,
  }).status;
}

void test("选项出现在 sample，方向键移动光标后走第二个分支", async () => {
  const { repository, graph } = await fixture();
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
  const client = createGameClient(
    createSimGameIO(state, repository, { graph, encounterEverySteps: 0 }),
  );

  await client.walkpath([
    [5, 0],
    [5, 1],
  ]);
  await client.story();
  const sample = await client.sample();
  assert.deepEqual(sample.dialog?.lines, ["要测试吗？"]);
  const choice = sample.choice?.select;
  assert.ok(choice?.open);
  assert.ok(choice.options.length >= 2);

  await client.keys(["Down"]);
  const moved = (await client.sample()).choice?.select;
  assert.equal(moved?.cursor, 1);
  await client.keys(["Enter"]);
  assert.equal(state.snapshot().scene, "free");
  assert.equal(state.flagValue("ScenarioFlag1", 83), 1);
});

void test("条件不成立的实体事件不触发，也不封路", async () => {
  const { repository, graph } = await fixture();
  const inactive = stateAt([5, 3]);
  assert.equal(repository.eventActive(inactive, 10, [5, 4], 11), false);
  assert.deepEqual(
    findTriggeredEvents(inactive, repository, graph, {
      kind: "confirm",
      mapId: 10,
      cell: [5, 3],
      facing: "Down",
    }),
    [],
  );

  const active = stateAt([5, 3], {
    flags: [{ kind: "ScenarioFlag1", index: 50, value: 1 }],
  });
  assert.equal(repository.eventActive(active, 10, [5, 4], 11), true);
  assert.equal(
    findTriggeredEvents(active, repository, graph, {
      kind: "confirm",
      mapId: 10,
      cell: [5, 3],
      facing: "Down",
    }).length,
    1,
  );
});

void test("a solid event stops blocking once its condition is false", async () => {
  const { repository } = await fixture();
  const open = stateAt([5, 3]);
  assert.equal(repository.canWalk(10, [5, 4], 1, open).walkable, true);

  const blocked = stateAt([5, 3], {
    flags: [{ kind: "ScenarioFlag1", index: 50, value: 1 }],
  });
  assert.equal(repository.canWalk(10, [5, 4], 1, blocked).walkable, false);
});

void test("同一脚本连续两个 Select 每次都停下，两次答案分别决定各自与汇合分支", async () => {
  const { repository, graph } = await fixture();
  const makeState = (flags: readonly FlagEntry[] = []) =>
    new GameState({
      position: { mapId: 20, cell: [4, 0], layer: 1, facing: "Down" },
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
      flags,
    });

  // 1) (是=0, 否=1): 第一题答是后停在第二题，汇合旗标 93 尚未置位；第二题答否走 92 再汇合 93
  const yesNoState = makeState();
  const yesNo = createGameClient(
    createSimGameIO(yesNoState, repository, { graph, encounterEverySteps: 0 }),
  );
  await yesNo.walkpath([
    [4, 0],
    [4, 1],
  ]);
  assert.equal(yesNoState.snapshot().scene, "dialog");
  await yesNo.story();
  const firstPrompt = await yesNo.sample();
  assert.equal(yesNoState.snapshot().scene, "choice");
  assert.deepEqual(firstPrompt.dialog?.lines, ["第一问：要继续吗？"]);
  assert.deepEqual(firstPrompt.choice?.select?.options, ["是", "否"]);

  await yesNo.keys(["Enter"]);
  assert.equal(yesNoState.snapshot().scene, "dialog");
  assert.equal(
    yesNoState.flagValue("ScenarioFlag1", 93),
    undefined,
    "汇合点不能抢在第二问之前执行",
  );
  await yesNo.story();
  const secondPrompt = await yesNo.sample();
  assert.equal(yesNoState.snapshot().scene, "choice");
  assert.deepEqual(secondPrompt.dialog?.lines, ["第二问：要看说明吗？"]);
  assert.deepEqual(secondPrompt.choice?.select?.options, ["是", "否"]);
  assert.equal(yesNoState.flagValue("ScenarioFlag1", 93), undefined);

  await yesNo.keys(["Down", "Enter"]);
  assert.equal(yesNoState.snapshot().scene, "free");
  assert.equal(yesNoState.flagValue("ScenarioFlag1", 90), undefined);
  assert.equal(yesNoState.flagValue("ScenarioFlag1", 91), undefined);
  assert.equal(yesNoState.flagValue("ScenarioFlag1", 92), 1);
  assert.equal(yesNoState.flagValue("ScenarioFlag1", 93), 1);

  // 2) (是=0, 是=0): 第二题答是走 91 再汇合 93
  const yesYesState = makeState();
  const yesYes = createGameClient(
    createSimGameIO(yesYesState, repository, { graph, encounterEverySteps: 0 }),
  );
  await yesYes.walkpath([
    [4, 0],
    [4, 1],
  ]);
  await yesYes.story();
  await yesYes.keys(["Enter"]);
  await yesYes.story();
  assert.equal(yesYesState.snapshot().scene, "choice");
  await yesYes.keys(["Enter"]);
  assert.equal(yesYesState.snapshot().scene, "free");
  assert.equal(yesYesState.flagValue("ScenarioFlag1", 91), 1);
  assert.equal(yesYesState.flagValue("ScenarioFlag1", 92), undefined);
  assert.equal(yesYesState.flagValue("ScenarioFlag1", 93), 1);

  // 3) (否=1): 第一题答否直接走 90 结束，不出现第二题
  const noState = makeState();
  const no = createGameClient(
    createSimGameIO(noState, repository, { graph, encounterEverySteps: 0 }),
  );
  await no.walkpath([
    [4, 0],
    [4, 1],
  ]);
  await no.story();
  await no.keys(["Down", "Enter"]);
  assert.equal(noState.snapshot().scene, "free");
  assert.equal(noState.flagValue("ScenarioFlag1", 90), 1);
  assert.equal(noState.flagValue("ScenarioFlag1", 91), undefined);
  assert.equal(noState.flagValue("ScenarioFlag1", 92), undefined);
  assert.equal(noState.flagValue("ScenarioFlag1", 93), undefined);

  // 4) 旗标 94=1 且第一题答是: 跳过第二题直接汇合 93
  const fastState = makeState([{ kind: "ScenarioFlag1", index: 94, value: 1 }]);
  const fast = createGameClient(
    createSimGameIO(fastState, repository, { graph, encounterEverySteps: 0 }),
  );
  await fast.walkpath([
    [4, 0],
    [4, 1],
  ]);
  await fast.story();
  await fast.keys(["Enter"]);
  assert.equal(fastState.snapshot().scene, "free");
  assert.equal(fastState.flagValue("ScenarioFlag1", 91), undefined);
  assert.equal(fastState.flagValue("ScenarioFlag1", 92), undefined);
  assert.equal(fastState.flagValue("ScenarioFlag1", 93), 1);
});
