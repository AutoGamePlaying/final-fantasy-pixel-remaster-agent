import assert from "node:assert/strict";
import { join } from "node:path";
import test from "node:test";
import {
  cellKey,
  parseGameMapFile,
  type Cell,
  type GameData,
  type GameMapFile,
} from "../../../src/data/index.ts";
import { buildIndexes } from "../../../src/data/query/indexes.ts";
import type { StaticTables } from "../../../src/data/query/static.ts";
import { createSimGameIO, GameRepository, GameState } from "../../../src/io/sim/index.ts";
import type { GameEntity } from "../../../src/io/index.ts";
import {
  createMoveSession,
  navigate,
  type LiveMapGrid,
  type NavigateResult,
} from "../../../src/skills/move/index.ts";
import {
  buildWalkSurface,
  grind,
  paceLineKey,
  selectPaceLine,
  type GrindContext,
} from "../../../src/skills/grind/index.ts";
import { FakeGrindWorld } from "../../fixtures/skills/grind/fake-grind.ts";

/** io/sim reads raw files through the export tool's layout; the shared sim fixture has an ff1 manifest. */
const SIM_ENV: NodeJS.ProcessEnv = {
  ...process.env,
  FFPR_GAME_EXPORT: join(import.meta.dirname, "..", "..", "fixtures", "io", "sim"),
};
import {
  GRIND_AREA,
  GRIND_MAP,
  SLIME_BOOK,
  SLIME_ID,
  grindGameData,
} from "../../fixtures/skills/grind/game-data.ts";

function makeEntity(overrides: Partial<GameEntity> = {}): GameEntity {
  return {
    kind: null,
    class: null,
    name: null,
    cell: null,
    active: true,
    tile: null,
    pos: null,
    id: null,
    layer: null,
    myLayer: null,
    linkObjectId: null,
    script: null,
    isAlreadyHit: false,
    isPlaying: false,
    switchSeconds: null,
    gimmickArea: null,
    toMap: null,
    npc: null,
    content: null,
    num: null,
    flag: null,
    hidden: null,
    treasureType: null,
    opened: null,
    contentName: null,
    ...overrides,
  };
}

function makeLiveGrid(
  mapId: number,
  rows: string[],
  entities: readonly GameEntity[] = [],
  playerCell: Cell = [1, 1],
): LiveMapGrid {
  return {
    mapId,
    world: null,
    collision: {
      name: `Map_${mapId}`,
      searchLayer: 1,
      playerCell,
      layers: [{ name: "GroundCollision", rows }],
    },
    entities,
  };
}

function makeIndoorData(
  mapId: number,
  rows: readonly string[],
  extra: Partial<{
    readonly exits: readonly {
      readonly cell: Cell;
      readonly name: string;
      readonly toMap: number;
      readonly toPoint: number;
      readonly kind: string;
    }[];
    readonly chests: readonly {
      readonly cell: Cell;
      readonly name: string;
      readonly contentId: number;
      readonly contentNum: number;
      readonly flagId: number;
      readonly hidden: boolean;
    }[];
    readonly npcs: readonly {
      readonly cell: Cell;
      readonly name: string;
      readonly objectType: number;
      readonly file: string;
      readonly entityId: number;
      readonly messageKey: string | null;
      readonly scriptId: number;
      readonly shopId: number | null;
    }[];
    readonly events: readonly Record<string, unknown>[];
  }> = {},
): GameData {
  const height = rows.length;
  const width = rows[0]?.length ?? 0;
  const parsed: GameMapFile | null = parseGameMapFile({
    id: mapId,
    name: `WalkMap_${mapId}`,
    title: null,
    packageName: `walk_${mapId}`,
    assetName: `walk_${mapId}`,
    titleKey: null,
    areaId: GRIND_AREA,
    saveAvailable: null,
    width,
    height,
    chests: extra.chests ?? [],
    exits: extra.exits ?? [],
    events: extra.events ?? [],
    jumps: [],
    npcs: extra.npcs ?? [],
    hiddenItems: [],
    hiddenItemSkipped: 0,
    savePoints: [],
    restorePoints: [],
    moveAreas: [],
    collision: [{ name: "GroundCollision", width, height, rows: [...rows] }],
    damage: [],
    hiddenPassages: [],
    toLayers: [],
    unresolved: [],
  });
  if (parsed === null) throw new Error(`自编地图 ${mapId} 解析失败`);
  const tables: StaticTables = {
    maps: [
      {
        id: mapId,
        name: `WalkMap_${mapId}`,
        areaId: GRIND_AREA,
        areaName: "测试练级区",
        areaType: "field",
      },
    ],
    encounters: [
      {
        scope: "map",
        mapId,
        areaId: GRIND_AREA,
        groupId: 1,
        weight: 100,
        monsterIds: [SLIME_ID],
      },
    ],
    items: [],
    magic: [],
    monsters: [
      {
        id: SLIME_ID,
        name: "测试史莱姆",
        bookId: SLIME_BOOK,
        level: 1,
        hp: 10,
        mp: 0,
        weak: [],
        absorb: [],
        nullify: [],
        statusImmune: [],
        drops: [],
        steal: [],
        boss: false,
        scriptId: null,
        moves: [],
      },
    ],
    shops: [],
    treasures: [],
  };
  return buildIndexes(
    "ff1",
    { maps: [parsed], items: [], summary: { game: "ff1", maps: 1 } },
    tables,
  );
}

function arrivedAt(goal: Cell, cell: Cell = goal, battle = false): NavigateResult {
  return {
    kind: "arrived",
    goal,
    mapId: GRIND_MAP,
    cell,
    enteredMap: false,
    detail: battle ? "途中遇敌" : "到达",
    tally: { plans: 1, turns: 1, elapsedMs: 10, carries: 0, storyStops: 0 },
    events: battle ? [{ kind: "battle", cell, detail: "途中遇敌" }] : [],
  };
}

function blockedAt(goal: Cell, cell: Cell): NavigateResult {
  return {
    kind: "blocked",
    goal,
    mapId: GRIND_MAP,
    cell,
    next: goal,
    reason: "blocked",
    detail: "被挡住",
    tally: { plans: 1, turns: 1, elapsedMs: 10, carries: 0, storyStops: 0 },
    events: [],
  };
}

void test("walk surface excludes walls, half-walls, chests, NPCs, solid events, exits and outside-region cells", () => {
  const rows = ["11111111", "10000031", "10000001", "11111111"];
  const data = makeIndoorData(GRIND_MAP, rows, {
    events: [
      {
        file: "ev_solid.json",
        name: "实心机关",
        cell: [4, 1],
        rect: { x1: 4, y1: 1, x2: 4, y2: 1 },
        scriptId: 100,
        objectType: 5,
        entityId: 50,
        solid: true,
        encounterGroupId: null,
        monsterIds: null,
        layer: null,
        condition: null,
        inline: false,
      },
      {
        file: "ev_gone.json",
        name: "已消失首领",
        cell: [5, 1],
        rect: { x1: 5, y1: 1, x2: 5, y2: 1 },
        scriptId: 101,
        objectType: 10,
        entityId: 51,
        solid: true,
        encounterGroupId: null,
        monsterIds: null,
        layer: null,
        condition: null,
        inline: false,
      },
    ],
  });
  const live = makeLiveGrid(GRIND_MAP, rows, [
    makeEntity({ kind: "TresureBox", name: "宝箱", cell: [2, 1], active: true }),
    makeEntity({ kind: "Npc", name: "路人", cell: [3, 1], active: true }),
    makeEntity({ kind: "Event", name: "实心机关", cell: [4, 1], id: 50, active: true }),
    makeEntity({ kind: "Event", name: "已消失首领", cell: [5, 1], id: 51, active: false }),
    makeEntity({ kind: "GotoMap", name: "出口", cell: [1, 2], active: true }),
  ]);
  const surface = buildWalkSurface({
    live,
    map: data.maps[0],
    exitCells: new Set([cellKey(2, 2)]),
    region: { grid: 1, start: [1, 1], end: [5, 2], current: true, parties: [] },
    here: [1, 1],
    mode: "walk",
    session: createMoveSession(),
  });
  assert.ok(surface !== null);

  assert.equal(surface.isWalkable([0, 0]), false); // wall
  assert.equal(surface.isWalkable([6, 1]), false); // half-wall "3" outside encounter region
  assert.equal(surface.isWalkable([2, 1]), false); // chest
  assert.equal(surface.isWalkable([3, 1]), false); // NPC
  assert.equal(surface.isWalkable([4, 1]), false); // active solid event
  assert.equal(surface.isWalkable([5, 1]), true); // inactive solid event
  assert.equal(surface.isWalkable([1, 2]), false); // live GotoMap exit
  assert.equal(surface.isWalkable([2, 2]), false); // static exitCells
  assert.equal(surface.isWalkable([6, 2]), false); // outside encounter region
  assert.equal(surface.isWalkable([1, 1]), true);
  assert.equal(surface.isWalkable([3, 2]), true);
  assert.deepEqual(surface.walkableNeighbors([1, 1]), []);
  assert.deepEqual(surface.walkableNeighbors([4, 2]), [
    [5, 2],
    [3, 2],
  ]);
});

void test("buildWalkSurface treats half-wall cells as walkable and closes only their walled edge", () => {
  // 12-14 sim, FF5 map 193: the cell below the chest pocket is a "5" (walled on its left); it is
  // the only way out, so a surface that only accepted "0" found no neighbours at all.
  const rows = ["11111", "10111", "00500", "11111"];
  const data = makeIndoorData(GRIND_MAP, rows);
  const surface = buildWalkSurface({
    live: makeLiveGrid(GRIND_MAP, rows, [], [1, 1]),
    map: data.maps[0],
    exitCells: new Set(),
    region: null,
    here: [1, 1],
    mode: "walk",
    session: createMoveSession(),
  });
  assert.ok(surface !== null);
  assert.equal(surface.isWalkable([2, 2]), true);
  assert.deepEqual(surface.walkableNeighbors([1, 1]), [[1, 2]]);
  // "5" walls off its left edge: (1,2)→(2,2) is closed, (3,2)→(2,2) is open.
  assert.equal(surface.isEdgeOpen([1, 2], [2, 2]), false);
  assert.equal(surface.isEdgeOpen([3, 2], [2, 2]), true);
  assert.equal(surface.isEdgeOpen([2, 2], [3, 2]), true);
});

void test("grind paces strictly between corridor endpoints using cached session.liveGrids", async () => {
  const rows = ["1111111", "1000001", "1111111"];
  const session = createMoveSession();
  session.liveGrids.set(GRIND_MAP, makeLiveGrid(GRIND_MAP, rows, [], [1, 1]));

  const game = new FakeGrindWorld({ mapId: GRIND_MAP, cell: [1, 1] });
  const goals: Cell[] = [];
  const says: string[] = [];
  const report = await grind(
    game,
    {
      mapId: GRIND_MAP,
      targets: [{ kind: "battles", count: 1 }],
      maxMinutes: 5,
      session,
      say: (line) => says.push(line),
    },
    {
      data: grindGameData(),
      move: (_io, goal) => {
        goals.push(goal);
        game.cell = goal;
        const fightNow = goals.length === 4;
        if (fightNow) game.winBattle(SLIME_BOOK);
        return Promise.resolve(arrivedAt(goal, goal, fightNow));
      },
    },
  );
  assert.equal(report.kind, "done");
  assert.deepEqual(goals, [
    [5, 1],
    [1, 1],
    [5, 1],
    [1, 1],
  ]);
  assert.equal(
    says.some((line) => line.includes("退回")),
    false,
  );
});

void test("grind resumes toward the unfinished endpoint after a mid-corridor battle", async () => {
  const rows = ["1111111", "1000001", "1111111"];
  const session = createMoveSession();
  session.liveGrids.set(GRIND_MAP, makeLiveGrid(GRIND_MAP, rows, [], [1, 1]));

  const game = new FakeGrindWorld({ mapId: GRIND_MAP, cell: [1, 1] });
  const goals: Cell[] = [];
  const report = await grind(
    game,
    {
      mapId: GRIND_MAP,
      targets: [{ kind: "battles", count: 2 }],
      maxMinutes: 5,
      session,
    },
    {
      data: grindGameData(),
      move: (_io, goal) => {
        goals.push(goal);
        if (goals.length === 1) {
          // Battle interrupts halfway at (3,1); endpoint (5,1) is not reached yet.
          game.cell = [3, 1];
          game.winBattle(SLIME_BOOK);
          return Promise.resolve(arrivedAt(goal, [3, 1], true));
        }
        game.cell = goal;
        const win = goals.length === 3;
        if (win) game.winBattle(SLIME_BOOK);
        return Promise.resolve(arrivedAt(goal, goal, win));
      },
    },
  );
  assert.equal(report.kind, "done");
  assert.deepEqual(goals, [
    [5, 1],
    [5, 1], // resumed from (3,1) toward unfinished (5,1)
    [1, 1], // flipped to the other end once (5,1) was reached
  ]);
});

void test("grind switches to another straight line after two consecutive failures to reach an endpoint", async () => {
  const rows = ["1111111", "1000001", "1000001", "1111111"];
  const session = createMoveSession();
  session.liveGrids.set(GRIND_MAP, makeLiveGrid(GRIND_MAP, rows, [], [1, 1]));

  const game = new FakeGrindWorld({ mapId: GRIND_MAP, cell: [1, 1] });
  const goals: Cell[] = [];
  const report = await grind(
    game,
    {
      mapId: GRIND_MAP,
      targets: [{ kind: "battles", count: 1 }],
      maxMinutes: 5,
      session,
    },
    {
      data: grindGameData(),
      move: (_io, goal) => {
        goals.push(goal);
        if (goal[0] === 5 && goal[1] === 1) {
          return Promise.resolve(blockedAt(goal, game.cell));
        }
        game.cell = goal;
        game.winBattle(SLIME_BOOK);
        return Promise.resolve(arrivedAt(goal, goal, true));
      },
    },
  );
  assert.equal(report.kind, "done");
  assert.deepEqual(goals.slice(0, 2), [
    [5, 1],
    [5, 1],
  ]);
  const switched = goals[2];
  assert.ok(switched !== undefined);
  assert.equal(switched[1], 2);
  assert.ok(switched[0] === 1 || switched[0] === 5);
});

void test("selectPaceLine prefers a nearby 1-wide corridor over an open room row, and a row inside an open room", () => {
  const openRows = ["111111111", "100000001", "100000001", "100000001", "100000001", "111111111"];
  const openSurface = buildWalkSurface({
    live: makeLiveGrid(GRIND_MAP, openRows, [], [4, 2]),
    map: undefined,
    exitCells: new Set(),
    region: null,
    here: [4, 2],
    mode: "walk",
    session: createMoveSession(),
  });
  assert.ok(openSurface !== null);
  const roomLine = selectPaceLine(openSurface, [4, 2]);
  assert.ok(roomLine !== null);
  assert.equal(roomLine.axis, "horizontal");
  assert.equal(roomLine.start[1], 2);
  assert.ok(roomLine.steps >= 3 && roomLine.steps <= 6);

  const corridorRows = ["1111111111", "1000011111", "1000000001", "1000011111", "1111111111"];
  const corridorSurface = buildWalkSurface({
    live: makeLiveGrid(GRIND_MAP, corridorRows, [], [2, 2]),
    map: undefined,
    exitCells: new Set(),
    region: null,
    here: [2, 2],
    mode: "walk",
    session: createMoveSession(),
  });
  assert.ok(corridorSurface !== null);
  const narrowLine = selectPaceLine(corridorSurface, [2, 2]);
  assert.ok(narrowLine !== null);
  assert.equal(narrowLine.narrow, true);
  assert.equal(paceLineKey(narrowLine), "5,2|8,2");
});

void test("grind falls back to rotating adjacent walkable cells when no line of length >= 2 exists", async () => {
  const rows = ["1111", "1001", "1001", "1111"];
  const session = createMoveSession();
  session.liveGrids.set(GRIND_MAP, makeLiveGrid(GRIND_MAP, rows, [], [1, 1]));

  const game = new FakeGrindWorld({ mapId: GRIND_MAP, cell: [1, 1] });
  const goals: Cell[] = [];
  const report = await grind(
    game,
    {
      mapId: GRIND_MAP,
      targets: [{ kind: "battles", count: 1 }],
      maxMinutes: 5,
      session,
    },
    {
      data: grindGameData(),
      move: (_io, goal) => {
        goals.push(goal);
        game.cell = goal;
        const win = goals.length === 4;
        if (win) game.winBattle(SLIME_BOOK);
        return Promise.resolve(arrivedAt(goal, goal, win));
      },
    },
  );
  assert.equal(report.kind, "done");
  assert.equal(goals.length, 4);
  for (const [x, y] of goals) {
    assert.equal(rows[y]?.[x], "0", `选中了墙格 (${x},${y})`);
  }
});

void test("grind falls back to nearbyCells and explains once when collision cannot be read", async () => {
  const game = new FakeGrindWorld({ mapId: GRIND_MAP, cell: [1, 1] });
  const goals: Cell[] = [];
  const says: string[] = [];
  const report = await grind(
    game,
    {
      mapId: GRIND_MAP,
      targets: [{ kind: "battles", count: 1 }],
      maxMinutes: 5,
      say: (line) => says.push(line),
    },
    {
      data: grindGameData(),
      move: (_io, goal) => {
        goals.push(goal);
        const win = goals.length === 3;
        if (win) game.winBattle(SLIME_BOOK);
        return Promise.resolve(arrivedAt(goal, goal, win));
      },
    },
  );
  assert.equal(report.kind, "done");
  assert.deepEqual(goals, [
    [2, 1],
    [0, 1],
    [1, 2],
  ]);
  const fallbackNotes = says.filter((line) => line.includes("读不到") && line.includes("退回"));
  assert.equal(fallbackNotes.length, 1);
});

void test("grind with io/sim and real navigate avoids walls, chest, NPC and exit with zero replans", async () => {
  const rows = ["111111111", "111011111", "100000001", "111111111"];
  const data = makeIndoorData(GRIND_MAP, rows, {
    exits: [{ cell: [3, 1], name: "楼梯出口", toMap: 501, toPoint: 1, kind: "goto" }],
    chests: [
      {
        cell: [7, 2],
        name: "测试宝箱",
        contentId: 1,
        contentNum: 1,
        flagId: 1,
        hidden: false,
      },
    ],
    npcs: [
      {
        cell: [1, 2],
        name: "站岗NPC",
        objectType: 5,
        file: "npc.json",
        entityId: 99,
        messageKey: null,
        scriptId: 0,
        shopId: null,
      },
    ],
  });
  const repository = new GameRepository(data, SIM_ENV);
  const state = new GameState({
    position: { mapId: GRIND_MAP, cell: [3, 2], layer: 1, facing: "Down" },
    party: [
      {
        name: "角色甲",
        job: "自由人",
        level: 5,
        hp: 100,
        maxHp: 100,
        mp: 20,
        maxMp: 20,
        statuses: [],
        skills: [],
      },
    ],
  });
  const io = createSimGameIO(state, repository, {
    encounterEverySteps: 4,
    millisecondsPerCell: 20,
    seed: 1,
  });

  const goals: Cell[] = [];
  let blockedOrNoPath = 0;
  const session = createMoveSession();
  const move: NonNullable<GrindContext["move"]> = async (game, goal, opts) => {
    goals.push(goal);
    const result = await navigate(game, goal, opts);
    if (result.kind === "blocked") blockedOrNoPath += 1;
    if (result.events.some((event) => event.kind === "walk-failed")) blockedOrNoPath += 1;
    return result;
  };

  const report = await grind(
    io,
    {
      mapId: GRIND_MAP,
      targets: [{ kind: "battles", count: 3 }],
      maxMinutes: 5,
      session,
    },
    { data, move },
  );
  assert.equal(report.kind, "done");
  assert.ok(report.battles >= 3);
  assert.equal(blockedOrNoPath, 0);
  assert.ok(session.liveGrids.has(GRIND_MAP));
  // Row 2 has walkable cells (2,2)..(6,2): NPC at (1,2), exit above (3,2) at (3,1), chest at (7,2).
  // Every move target must be one of the two walkable ends (2,2) or (6,2), never walls/NPC/chest/exit.
  assert.ok(goals.length >= 2);
  for (const [x, y] of goals) {
    assert.equal(y, 2);
    assert.ok(x === 2 || x === 6, `期望走廊两端 (2,2)/(6,2)，实际 (${x},${y})`);
  }
});

void test("grind reads live collision once when session.liveGrids is empty and caches it for later turns", async () => {
  const rows = ["1111111", "1000001", "1111111"];
  const data = makeIndoorData(GRIND_MAP, rows);
  const repository = new GameRepository(data, SIM_ENV);
  const state = new GameState({
    position: { mapId: GRIND_MAP, cell: [1, 1], layer: 1, facing: "Right" },
    party: [
      {
        name: "角色甲",
        job: "自由人",
        level: 5,
        hp: 100,
        maxHp: 100,
        mp: 20,
        maxMp: 20,
        statuses: [],
        skills: [],
      },
    ],
  });
  const baseIo = createSimGameIO(state, repository, { encounterEverySteps: 0 });
  let collisionReads = 0;
  const countedIo = {
    ...baseIo,
    send: async (op: string, fields?: Record<string, unknown>, waitMs?: number) => {
      if (op === "collision") collisionReads += 1;
      return await baseIo.send(op, fields, waitMs);
    },
  };

  const session = createMoveSession();
  const goals: Cell[] = [];
  const report = await grind(
    countedIo,
    {
      mapId: GRIND_MAP,
      targets: [{ kind: "battles", count: 1 }],
      maxMinutes: 5,
      session,
    },
    {
      data,
      move: (_io, goal) => {
        goals.push(goal);
        state.moveTo([goal[0], goal[1]], 1);
        const win = goals.length === 4;
        return Promise.resolve(arrivedAt(goal, goal, win));
      },
    },
  );
  assert.equal(report.kind, "done");
  assert.equal(collisionReads, 1);
  assert.ok(session.liveGrids.has(GRIND_MAP));
  assert.deepEqual(goals, [
    [5, 1],
    [1, 1],
    [5, 1],
    [1, 1],
  ]);
});

void test("walk surface filters world terrain by travel mode, entrances and encounter region", () => {
  const cells = new Map<string, number | null>([
    ["10,10", 1],
    ["11,10", 1],
    ["12,10", 19], // mountain
    ["13,10", 16], // sea
    ["14,10", 16], // sea
    ["15,10", 16], // sea outside region
  ]);
  const live: LiveMapGrid = {
    mapId: 1,
    world: {
      cells,
      minX: 10,
      maxX: 15,
      minY: 10,
      maxY: 10,
      known: [{ minX: 10, maxX: 15, minY: 10, maxY: 10 }],
    },
    collision: null,
    entities: [makeEntity({ kind: "GotoMap", name: "城镇入口", cell: [11, 10], active: true })],
  };
  const region = {
    grid: 1,
    start: [10, 10] as Cell,
    end: [14, 10] as Cell,
    current: true,
    parties: [],
  };

  const foot = buildWalkSurface({
    live,
    map: undefined,
    exitCells: new Set(),
    region,
    here: [10, 10],
    mode: "walk",
    session: createMoveSession(),
  });
  assert.ok(foot !== null);
  assert.equal(foot.isWalkable([10, 10]), true);
  assert.equal(foot.isWalkable([11, 10]), false); // GotoMap entrance
  assert.equal(foot.isWalkable([12, 10]), false); // mountain
  assert.equal(foot.isWalkable([13, 10]), false); // sea on foot

  const ship = buildWalkSurface({
    live,
    map: undefined,
    exitCells: new Set(),
    region,
    here: [13, 10],
    mode: "ship",
    session: createMoveSession(),
  });
  assert.ok(ship !== null);
  assert.equal(ship.isWalkable([10, 10]), false); // land by ship
  assert.equal(ship.isWalkable([13, 10]), true);
  assert.equal(ship.isWalkable([14, 10]), true);
  assert.equal(ship.isWalkable([15, 10]), false); // outside region
});
