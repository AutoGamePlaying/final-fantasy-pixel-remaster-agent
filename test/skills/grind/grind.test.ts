import assert from "node:assert/strict";
import test from "node:test";
import type { NavigateResult } from "../../../src/skills/move/index.ts";
import {
  grind,
  type GrindContext,
  type GrindOptions,
  type GrindReport,
} from "../../../src/skills/grind/index.ts";
import type { InnPoint, SleepAtInnResult } from "../../../src/skills/recovery/index.ts";
import { planBestiaryBudget } from "../../../src/skills/grind/targets.ts";
import type { AreaEncounters } from "../../../src/skills/grind/targets.ts";
import type { EncounterRow } from "../../../src/data/index.ts";
import {
  BLUE_MAGIC_ID,
  GOBLIN_BOOK,
  GOBLIN_ID,
  GRIND_AREA,
  GRIND_MAP,
  SLIME_BOOK,
  SLIME_ID,
  grindGameData,
} from "../../fixtures/skills/grind/game-data.ts";
import { FakeGrindWorld, type FakeGrindOptions } from "../../fixtures/skills/grind/fake-grind.ts";

function world(options: FakeGrindOptions = {}): FakeGrindWorld {
  return new FakeGrindWorld(options);
}

function battleResult(
  goal: readonly [number, number],
  detail = "走一步并打了 1 场",
): NavigateResult {
  return {
    kind: "arrived",
    goal: [goal[0], goal[1]],
    mapId: GRIND_MAP,
    cell: [goal[0], goal[1]],
    enteredMap: false,
    detail,
    tally: { plans: 1, turns: 1, elapsedMs: 10, carries: 0, storyStops: 0 },
    events: [{ kind: "battle", cell: null, detail: "途中遇敌" }],
  };
}

function plainResult(goal: readonly [number, number]): NavigateResult {
  return {
    kind: "arrived",
    goal: [goal[0], goal[1]],
    mapId: GRIND_MAP,
    cell: [goal[0], goal[1]],
    enteredMap: false,
    detail: "走了一步",
    tally: { plans: 1, turns: 1, elapsedMs: 10, carries: 0, storyStops: 0 },
    events: [],
  };
}

function battleEveryStep(game: FakeGrindWorld, book: number | null): GrindContext["move"] {
  return (_io, goal) => {
    game.winBattle(book);
    return Promise.resolve(battleResult(goal));
  };
}

function options(overrides: Partial<GrindOptions> = {}): GrindOptions {
  return {
    mapId: GRIND_MAP,
    targets: [{ kind: "battles", count: 1 }],
    maxMinutes: 5,
    ...overrides,
  };
}

function done(report: GrindReport): void {
  if (report.kind !== "done") {
    assert.fail(`期望 done，实际 ${report.kind}:${report.detail}`);
  }
}

void test("grind reaches a battle-count target and counts every injection", async () => {
  const game = world();
  const report = await grind(game, options({ targets: [{ kind: "battles", count: 2 }] }), {
    data: grindGameData(),
    move: battleEveryStep(game, SLIME_BOOK),
  });
  done(report);
  assert.equal(report.battles, 2);
});

void test("grind stops at the battle budget instead of fighting past it", async () => {
  const game = world();
  const report = await grind(
    game,
    options({ targets: [{ kind: "battles", count: 5 }], maxBattles: 2 }),
    { data: grindGameData(), move: battleEveryStep(game, SLIME_BOOK) },
  );
  if (report.kind !== "budget") assert.fail("unexpected result");
  assert.equal(report.reason, "battles");
  assert.equal(report.battles, 2);
});

void test("grind returns done at once when the bestiary target is already registered", async () => {
  const game = world({ bestiary: [SLIME_BOOK] });
  let steps = 0;
  const report = await grind(game, options({ targets: [{ kind: "bestiary", monsterIds: [10] }] }), {
    data: grindGameData(),
    move: (_io, goal) => {
      steps += 1;
      return Promise.resolve(plainResult(goal));
    },
  });
  done(report);
  assert.equal(report.battles, 0);
  assert.equal(steps, 0);
});

void test("grind refuses a bestiary target this area's encounter rows cannot meet", async () => {
  const game = world();
  let steps = 0;
  const report = await grind(game, options({ targets: [{ kind: "bestiary", monsterIds: [12] }] }), {
    data: grindGameData(),
    move: (_io, goal) => {
      steps += 1;
      return Promise.resolve(plainResult(goal));
    },
  });
  if (report.kind !== "blocked") assert.fail("unexpected result");
  assert.equal(report.reason, "not-in-area");
  assert.equal(report.battles, 0);
  assert.equal(steps, 0);
});

void test("grind leaves a chocobo before walking and then grinds", async () => {
  const game = world({ ride: "Chocobo" });
  let sawWalking = false;
  const report = await grind(game, options({ targets: [{ kind: "battles", count: 1 }] }), {
    data: grindGameData(),
    move: (_io, goal) => {
      sawWalking = game.ride === "Walk";
      game.winBattle(SLIME_BOOK);
      return Promise.resolve(battleResult(goal));
    },
  });
  done(report);
  assert.equal(sawWalking, true);
  assert.ok(game.keysSent.some((keys) => keys.includes("Backspace")));
});

void test("grind stops on a ship when the sea region has no formations", async () => {
  const game = world({
    ride: "Ship",
    encounters: {
      enabled: true,
      vehicle: { id: 2, encounter: true },
      parties: [],
      region: null,
    },
  });
  let steps = 0;
  const report = await grind(game, options({ targets: [{ kind: "battles", count: 1 }] }), {
    data: grindGameData(),
    move: (_io, goal) => {
      steps += 1;
      return Promise.resolve(plainResult(goal));
    },
  });
  if (report.kind !== "blocked") assert.fail("unexpected result");
  assert.equal(report.reason, "no-encounters");
  assert.equal(report.battles, 0);
  assert.equal(steps, 0);
});

void test("grind never treats blue magic 'all' as learned and stops on the budget", async () => {
  const game = world({
    blueMagic: [],
    blueMagicAll: [{ id: BLUE_MAGIC_ID, name: "测试青魔法", learnedBy: "魔法石" }],
  });
  const report = await grind(
    game,
    options({
      targets: [{ kind: "blueMagic", magicIds: [BLUE_MAGIC_ID] }],
      maxBattles: 0,
    }),
    { data: grindGameData() },
  );
  if (report.kind !== "budget") assert.fail("unexpected result");
  assert.equal(report.reason, "battles");
  assert.equal(report.blueMagic.length, 0);
});

void test("grind finishes a blue-magic target only from the learned list", async () => {
  const game = world({
    blueMagic: [{ id: BLUE_MAGIC_ID, name: "测试青魔法" }],
  });
  const report = await grind(
    game,
    options({ targets: [{ kind: "blueMagic", magicIds: [BLUE_MAGIC_ID] }] }),
    { data: grindGameData() },
  );
  done(report);
  assert.equal(report.battles, 0);
});

void test("grind reports an unreadable bestiary as unknown, not as done", async () => {
  const game = world({ unreadableBestiary: true });
  const report = await grind(game, options({ targets: [{ kind: "bestiary", monsterIds: [10] }] }), {
    data: grindGameData(),
  });
  if (report.kind !== "unknown") assert.fail("unexpected result");
  assert.equal(report.stage, "bestiary");
});

void test("grind reports a failed return from the inn after sleeping", async () => {
  const game = world({
    party: [{ name: "角色甲", level: 10, hp: 10, maxHp: 100, mp: 0, maxMp: 20 }],
  });
  const inn: InnPoint = { kind: "inn", mapId: 600, cell: [2, 2] };
  const travels: string[] = [];
  const slept: SleepAtInnResult = {
    kind: "slept",
    target: inn,
    before: { members: [] },
    after: { members: [] },
    revived: 0,
    detail: "住了一晚",
  };
  const report = await grind(game, options({ targets: [{ kind: "battles", count: 5 }], inn }), {
    data: grindGameData(),
    recover: () => Promise.resolve({ kind: "needs-rest", detail: "血量低" }),
    rest: () => {
      const member = game.party[0];
      if (member !== undefined) game.party[0] = { ...member, hp: 100, mp: 20 };
      return Promise.resolve(slept);
    },
    travel: (_io, goal) => {
      travels.push(`${goal[0]},${goal[1]}`);
      return Promise.resolve(
        travels.length === 1
          ? { reached: true, detail: "到旅店" }
          : { reached: false, detail: "回不去" },
      );
    },
    move: (_io, goal) => {
      assert.fail(`住店失败后不该再走 ${goal[0]},${goal[1]}`);
    },
  });
  if (report.kind !== "blocked") assert.fail("unexpected result");
  assert.equal(report.reason, "return-failed");
  assert.equal(report.rests, 1);
  assert.equal(travels.length, 2);
});

void test("grind counts a fight exposed by a move seam and keeps going", async () => {
  const game = world();
  const report = await grind(game, options({ targets: [{ kind: "battles", count: 1 }] }), {
    data: grindGameData(),
    move: battleEveryStep(game, GOBLIN_BOOK),
  });
  done(report);
  assert.equal(report.battles, 1);
});

void test("grind stops when the wall clock budget is used up", async () => {
  const game = world();
  const report = await grind(
    game,
    options({ targets: [{ kind: "battles", count: 5 }], maxMinutes: 1 }),
    {
      data: grindGameData(),
      move: (_io, goal) => {
        game.advanceClock(60_000);
        return Promise.resolve(plainResult(goal));
      },
    },
  );
  if (report.kind !== "budget") assert.fail("unexpected result");
  assert.equal(report.reason, "minutes");
  assert.equal(report.battles, 0);
});

void test("grind stops after consecutive battles without target progress", async () => {
  const game = world();
  const report = await grind(
    game,
    options({
      targets: [{ kind: "bestiary", monsterIds: [10] }],
      maxNoProgressBattles: 2,
      bestiaryDeferBattles: 100,
    }),
    { data: grindGameData(), move: battleEveryStep(game, null) },
  );
  if (report.kind !== "budget") assert.fail("unexpected result");
  assert.equal(report.reason, "no-progress");
  assert.equal(report.battles, 2);
});

void test("grind defers an ordinary low-probability bestiary target after its budget", async () => {
  const game = world();
  const report = await grind(
    game,
    options({
      targets: [{ kind: "bestiary", monsterIds: [10] }],
      bestiaryDeferBattles: 3,
      maxNoProgressBattles: 100,
    }),
    { data: grindGameData(), move: battleEveryStep(game, null) },
  );
  if (report.kind !== "blocked") assert.fail("unexpected result");
  assert.equal(report.reason, "bestiary-deferred");
  assert.equal(report.battles, 3);
});

void test("a high-chance bestiary target is not deferred after a few battles", () => {
  const rows: EncounterRow[] = [
    {
      scope: "map",
      mapId: GRIND_MAP,
      areaId: GRIND_AREA,
      groupId: 1,
      weight: 58,
      monsterIds: [SLIME_ID],
    },
    {
      scope: "map",
      mapId: GRIND_MAP,
      areaId: GRIND_AREA,
      groupId: 2,
      weight: 42,
      monsterIds: [GOBLIN_ID],
    },
  ];
  const area: AreaEncounters = {
    mapId: GRIND_MAP,
    areaId: GRIND_AREA,
    rows,
    monsterIds: new Set([SLIME_ID, GOBLIN_ID]),
  };

  const budget = planBestiaryBudget(grindGameData(), area, [SLIME_ID]);
  const item = budget[0];
  assert.ok(item);

  assert.equal(item.chance, 0.58);
  assert.equal(item.deferBattles, null);
});
