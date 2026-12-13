import assert from "node:assert/strict";
import { join } from "node:path";
import test from "node:test";
import { loadFlagGraph, type FlagGraph } from "../../../src/data/index.ts";
import { loadGameData } from "../../../src/data/index.ts";
import { SimBattle } from "../../../src/io/sim/battle.ts";
import { PuppetRuntime } from "../../../src/io/sim/puppets.ts";
import { GameRepository } from "../../../src/io/sim/repository.ts";
import { GameState } from "../../../src/io/sim/state.ts";
import { SimStory } from "../../../src/io/sim/story.ts";
import type { Facing, FlagEntry, PartyMemberState } from "../../../src/io/sim/types.ts";

const FIXTURE = join(import.meta.dirname, "..", "..", "fixtures", "io", "sim", "events");

async function fixture(): Promise<{ repository: GameRepository; graph: FlagGraph }> {
  process.env.FFPR_DEPS = FIXTURE;
  process.env.FFPR_GAME_EXPORT = FIXTURE;
  const [data, graph] = await Promise.all([
    loadGameData("ff1"),
    loadFlagGraph("ff1", { ...process.env, FFPR_DEPS: FIXTURE, FFPR_GAME_EXPORT: FIXTURE }),
  ]);
  return { repository: new GameRepository(data), graph };
}

function party(): PartyMemberState[] {
  return [
    {
      name: "测试勇者",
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
  mapId: number,
  cell: readonly [number, number],
  options: { readonly flags?: readonly FlagEntry[]; readonly facing?: Facing } = {},
): GameState {
  return new GameState({
    position: { mapId, cell, layer: 1, facing: options.facing ?? "Down" },
    party: party(),
    flags: options.flags ?? [],
  });
}

void test("脚本移动队伍经过触发格/出口时不触发踩上事件", async () => {
  const { repository, graph } = await fixture();
  const state = stateAt(10, [2, 2], { flags: [{ kind: "ScenarioFlag1", index: 1, value: 1 }] });
  const story = new SimStory(state, repository, new SimBattle(state, repository), { graph });

  state.changeMap(12, [2, 2], 1);
  const reason = story.mapEnter();

  assert.equal(reason, null);
  assert.equal(state.snapshot().position.mapId, 12);
  assert.deepEqual(state.snapshot().position.cell, [4, 1]);
  assert.equal(state.flagValue("ScenarioFlag1", 90), undefined);
  assert.equal(
    state.snapshot().items.find((item) => item.itemId === 50),
    undefined,
  );
});

void test("主脚本条件不成立时不绑木偶也不移动队伍", async () => {
  const { repository, graph } = await fixture();
  const state = stateAt(10, [2, 2], { flags: [{ kind: "ScenarioFlag1", index: 1, value: 0 }] });
  const story = new SimStory(state, repository, new SimBattle(state, repository), { graph });

  state.changeMap(12, [2, 3], 1);
  assert.equal(story.mapEnter(), null);
  assert.deepEqual(state.snapshot().position.cell, [2, 3]);
  assert.equal(state.flagValue("ScenarioFlag1", 90), undefined);
});

void test("NPC 木偶移动只记位置，不改队伍位置", async () => {
  const { repository } = await fixture();
  const state = stateAt(12, [5, 5]);
  const runtime = new PuppetRuntime(state, repository);

  runtime.bind(
    0,
    { kind: "entity", entityId: 42 },
    {
      entryPoint: 0,
      moves: [{ kind: "move", instructionIndex: 0, direction: "Right", cells: 1, speed: 0 }],
      issue: null,
    },
  );
  runtime.execute();

  assert.deepEqual(state.snapshot().position.cell, [5, 5]);
  assert.deepEqual(runtime.actorPosition(42)?.cell, [2, 1]);
  assert.deepEqual(state.entityState(12, 42), {
    mapId: 12,
    entityId: 42,
    cell: [2, 1],
    active: true,
  });
  assert.equal(repository.canWalk(12, [2, 1], 1, state).walkable, false);
});

void test("未知木偶子程序在执行时停下报出", async () => {
  const { repository } = await fixture();
  const state = stateAt(12, [2, 2]);
  const runtime = new PuppetRuntime(state, repository);
  runtime.bind(
    0,
    { kind: "player" },
    {
      entryPoint: 5,
      moves: [],
      issue: "第 9 条 Route 的路径操作数语义未确认",
    },
  );

  assert.throws(() => {
    runtime.execute();
  }, /不支持木偶子程序 5.*Route/);
});

void test("队首木偶 -1 移动时队伍和骑着的交通工具一起走", async () => {
  const { repository } = await fixture();
  const state = stateAt(12, [5, 5]);
  state.setVehicle({ kind: "chocobo", mapId: 12, cell: [5, 5], riding: true });
  const runtime = new PuppetRuntime(state, repository);
  runtime.bind(
    0,
    { kind: "player" },
    {
      entryPoint: 0,
      moves: [{ kind: "visibility", instructionIndex: 0, visible: false }],
      issue: null,
    },
  );
  runtime.execute();
  runtime.bind(
    0,
    { kind: "entity", entityId: -1 },
    {
      entryPoint: 0,
      moves: [
        {
          kind: "set-pos",
          instructionIndex: 0,
          position: { kind: "cell", cell: [4, 4] },
          layer: 1,
        },
      ],
      issue: null,
    },
  );
  runtime.execute();

  assert.deepEqual(state.snapshot().position.cell, [4, 4]);
  assert.equal(state.snapshot().vehicle?.riding, true);
  assert.deepEqual(state.snapshot().vehicle?.cell, [4, 4]);
});

void test("队伍没被隐藏时，-1 木偶移动不算队伍移动", async () => {
  const { repository } = await fixture();
  const state = stateAt(12, [5, 5]);
  const runtime = new PuppetRuntime(state, repository);

  runtime.bind(
    0,
    { kind: "entity", entityId: -1 },
    {
      entryPoint: 0,
      moves: [
        {
          kind: "set-pos",
          instructionIndex: 0,
          position: { kind: "cell", cell: [2, 4] },
          layer: 1,
        },
      ],
      issue: null,
    },
  );
  runtime.execute();

  assert.deepEqual(state.snapshot().position.cell, [5, 5]);
});

void test("脚本把队伍移出地图边界时不报错，位置留给随后的换图", async () => {
  const { repository } = await fixture();
  const state = stateAt(12, [5, 5]);
  const runtime = new PuppetRuntime(state, repository);
  runtime.bind(
    0,
    { kind: "player" },
    {
      entryPoint: 0,
      moves: [{ kind: "move", instructionIndex: 0, direction: "Up", cells: 6, speed: 0 }],
      issue: null,
    },
  );

  assert.doesNotThrow(() => {
    runtime.execute();
  });
  assert.deepEqual(state.snapshot().position.cell, [5, -1]);

  state.changeMap(10, [2, 2], 1);
  assert.equal(state.snapshot().position.mapId, 10);
  assert.deepEqual(state.snapshot().position.cell, [2, 2]);
});

void test("NPC 木偶也能被脚本移出地图边界（飞出画面）", async () => {
  const { repository } = await fixture();
  const state = stateAt(12, [5, 5]);
  const runtime = new PuppetRuntime(state, repository);
  runtime.bind(
    0,
    { kind: "entity", entityId: 42 },
    {
      entryPoint: 0,
      moves: [
        {
          kind: "set-pos",
          instructionIndex: 0,
          position: { kind: "cell", cell: [9, 9] },
          layer: 1,
        },
      ],
      issue: null,
    },
  );

  assert.doesNotThrow(() => {
    runtime.execute();
  });
  assert.deepEqual(runtime.actorPosition(42)?.cell, [9, 9]);
});

void test("换图后不会拿旧地图的演员格子继续移动", async () => {
  const { repository } = await fixture();
  const state = stateAt(12, [5, 5]);
  const runtime = new PuppetRuntime(state, repository);
  assert.deepEqual(runtime.actorPosition(42)?.cell, [1, 1]);

  state.changeMap(10, [2, 2], 1);
  runtime.bind(
    0,
    { kind: "entity", entityId: 42 },
    {
      entryPoint: 0,
      moves: [
        {
          kind: "set-pos",
          instructionIndex: 0,
          position: { kind: "cell", cell: [3, 3] },
          layer: 1,
        },
      ],
      issue: null,
    },
  );
  runtime.execute();

  assert.deepEqual(state.snapshot().position.cell, [2, 2]);
  assert.equal(runtime.actorPosition(42), null);
});

void test("过场写了一个地图没有的层时落到唯一的碰撞层", async () => {
  const { repository } = await fixture();
  const state = stateAt(12, [5, 5]);
  const runtime = new PuppetRuntime(state, repository);

  runtime.bind(
    0,
    { kind: "player" },
    {
      entryPoint: 0,
      moves: [
        {
          kind: "set-pos",
          instructionIndex: 0,
          position: { kind: "cell", cell: [4, 4] },
          layer: 3,
        },
      ],
      issue: null,
    },
  );
  runtime.execute();

  assert.deepEqual(state.snapshot().position.cell, [4, 4]);
  assert.equal(state.snapshot().position.layer, 1);
});
