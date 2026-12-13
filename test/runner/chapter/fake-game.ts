/**
 * Self-written chapter fixture game: data comes from `test/fixtures/runner/chapter`, never from
 * the real game. The flag graph gives one replayable confirm-triggered boss on map 10 and the
 * wrapped IO lets a test decide how many boss battles the party loses. Losing is simulated by
 * zeroing HP just before the fake game's direct win, so `judge` sees a wipe without the fake
 * game needing a full damage model. Each won battle raises the level by one, standing in for
 * the experience table the fake game does not model.
 */

import { join } from "node:path";
import {
  loadGameData,
  type Cell,
  type EventNode,
  type FlagGraph,
  type GameData,
} from "../../../src/data/index.ts";
import type { Fields, GameIO, Reply } from "../../../src/io/index.ts";
import {
  createSimGameIO,
  GameRepository,
  GameState,
  type Facing,
} from "../../../src/io/sim/index.ts";
import { interactAt as simInteractAt } from "../../../src/io/sim/interactions.ts";
import {
  TEST_CHARACTER_ID,
  TEST_CHARACTER_STATS,
  withTestCharacterData,
} from "../../fixtures/io/sim/character.ts";

export const CHAPTER_FIXTURE_DEPS = join(
  import.meta.dirname,
  "..",
  "..",
  "fixtures",
  "runner",
  "chapter",
);

const BOSS_GROUP = 900;
const BOSS_EVENT_ID = "ff1:10:ev_boss:6";
const RESTORE_EVENT_ID = "ff1:10:ev_restore:7";

function bossNode(): EventNode {
  return {
    id: BOSS_EVENT_ID,
    mapId: 10,
    mapName: "Map_ChapterCamp",
    objectKind: "event",
    objectName: "测试营地首领",
    cell: [2, 1],
    entityId: 6,
    scriptId: 78,
    scriptName: "ev_boss",
    scriptLocation: "fixture/ev_boss",
    layer: "ev_boss",
    availability: { kind: "always" },
    effects: [
      {
        scriptName: "ev_boss",
        scriptLocation: "fixture/ev_boss",
        instructionIndex: 0,
        path: { kind: "always" },
        afterBattle: false,
        effect: {
          kind: "battle",
          group: BOSS_GROUP,
          boss: true,
          instructionIndex: 0,
          entryPoint: 0,
          segment: "main",
          path: { kind: "always" },
          occurrence: "unconditional",
        },
      },
      {
        scriptName: "ev_boss",
        scriptLocation: "fixture/ev_boss",
        instructionIndex: 1,
        path: { kind: "always" },
        afterBattle: true,
        effect: {
          kind: "flag-write",
          flag: { kind: "state", stateKind: "flag", name: "ScenarioFlag1", index: 1 },
          value: true,
          instructionIndex: 1,
          entryPoint: 0,
          segment: "main",
          path: { kind: "always" },
          occurrence: "unconditional",
        },
      },
    ],
    writes: [
      {
        flag: "ScenarioFlag1",
        index: 1,
        value: true,
        path: { kind: "always" },
        afterBattle: true,
        scriptName: "ev_boss",
      },
    ],
    reads: [],
  };
}

function restoreNode(): EventNode {
  const effect = (operation: "RecoveryHP" | "RecoveryMP", instructionIndex: number) => ({
    scriptName: "ev_restore",
    scriptLocation: "fixture/ev_restore",
    instructionIndex,
    path: { kind: "always" as const },
    afterBattle: false,
    effect: {
      kind: "state-change" as const,
      operation,
      operands: { iValues: [], rValues: [], sValues: [] },
      instructionIndex,
      entryPoint: 0,
      segment: "main",
      path: { kind: "always" as const },
      occurrence: "unconditional" as const,
    },
  });
  return {
    id: RESTORE_EVENT_ID,
    mapId: 10,
    mapName: "Map_ChapterCamp",
    objectKind: "event",
    objectName: "测试回复点事件",
    cell: [3, 3],
    entityId: 7,
    scriptId: 79,
    scriptName: "ev_restore",
    scriptLocation: "fixture/ev_restore",
    layer: null,
    availability: { kind: "always" },
    effects: [effect("RecoveryHP", 0), effect("RecoveryMP", 1)],
    writes: [],
    reads: [],
  };
}

export interface MutableGraph extends FlagGraph {
  retryBoss(): void;
}

export function chapterGraph(): MutableGraph {
  let nodes: EventNode[] = [bossNode(), restoreNode()];
  return {
    get nodes(): readonly EventNode[] {
      return nodes;
    },
    edges: [],
    bindings: [],
    issues: [],
    layerStats: [],
    retryBoss(): void {
      nodes = [{ ...bossNode(), id: `${BOSS_EVENT_ID}:retry` }, restoreNode()];
    },
  };
}

export interface ChapterGame {
  readonly io: GameIO;
  readonly state: GameState;
  readonly data: GameData;
  readonly graph: MutableGraph;
  /** Battle attempts that will be forced to a loss, from now on. */
  failNextBattles: number;
  /** Raise every member's level after a won battle (the fake game has no exp table). */
  readonly levelUpAfterBattle: boolean;
}

export interface ChapterGameOptions {
  readonly start?: {
    readonly mapId: number;
    readonly cell: Cell;
    readonly facing?: Facing;
  };
  readonly encounterEverySteps?: number;
  readonly failNextBattles?: number;
  readonly levelUpAfterBattle?: boolean;
  readonly seed?: number;
}

function keysOf(fields: Fields): string[] {
  return Array.isArray(fields.keys)
    ? fields.keys.flatMap((key) => (typeof key === "string" ? [key] : []))
    : [];
}

function battleWon(state: GameState, before: string, reply: Reply): boolean {
  return before === "battle" && state.snapshot().scene === "free" && reply.ok === true;
}

function frontCell(cell: Cell, facing: Facing): Cell {
  switch (facing) {
    case "Up":
      return [cell[0], cell[1] - 1];
    case "Right":
      return [cell[0] + 1, cell[1]];
    case "Down":
      return [cell[0], cell[1] + 1];
    case "Left":
      return [cell[0] - 1, cell[1]];
  }
}

export async function createChapterGame(options: ChapterGameOptions = {}): Promise<ChapterGame> {
  process.env.FFPR_DEPS = CHAPTER_FIXTURE_DEPS;
  process.env.FFPR_GAME_EXPORT = CHAPTER_FIXTURE_DEPS;
  const data = withTestCharacterData(await loadGameData("ff1"));
  const repository = new GameRepository(data);
  const start = options.start ?? {
    mapId: 10,
    cell: [1, 3] as Cell,
    facing: "Right" as Facing,
  };
  const state = new GameState({
    position: {
      mapId: start.mapId,
      cell: [start.cell[0], start.cell[1]],
      layer: 1,
      facing: start.facing ?? "Right",
    },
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
    money: 100,
  });
  const graph = chapterGraph();
  const base = createSimGameIO(state, repository, {
    millisecondsPerCell: 5,
    seed: options.seed ?? 1,
    ...(options.encounterEverySteps === undefined
      ? {}
      : { encounterEverySteps: options.encounterEverySteps }),
    graph,
  });
  const game: ChapterGame = {
    state,
    data,
    graph,
    failNextBattles: options.failNextBattles ?? 0,
    levelUpAfterBattle: options.levelUpAfterBattle ?? true,
    io: {
      send: async (op: string, fields: Fields = {}, waitMs?: number): Promise<Reply> => {
        const beforeSnapshot = state.snapshot();
        const before = beforeSnapshot.scene;
        let forcedLoss = false;
        const names = keysOf(fields).map((key) => key.split(":")[0] ?? key);
        const directions = names.filter(
          (name): name is Facing =>
            name === "Up" || name === "Down" || name === "Left" || name === "Right",
        );
        if (before === "free" && directions.length === names.length && directions.length > 0) {
          for (const direction of directions) state.setFacing(direction);
          return { ok: true, sent: names.length, via: "game", error: null };
        }
        const confirm =
          op === "keys" && names.some((name) => name === "Enter" || name === "TextEnter");
        if (before === "free" && confirm) {
          const front = frontCell(beforeSnapshot.position.cell, beforeSnapshot.position.facing);
          const objects = repository.objectsOn(beforeSnapshot.position.mapId, front);
          if (objects.chests.length > 0) {
            simInteractAt(state, repository, chapterGraph(), {
              kind: "confirm",
              mapId: beforeSnapshot.position.mapId,
              cell: beforeSnapshot.position.cell,
              facing: beforeSnapshot.position.facing,
            });
            return { ok: true, sent: 1, via: "game", error: null };
          }
        }
        if (before === "battle" && confirm && game.failNextBattles > 0) {
          forcedLoss = true;
          game.failNextBattles -= 1;
          for (const member of state.snapshot().party) {
            state.updatePartyMember(member.name, { hp: 0 });
          }
        }
        const reply = await base.send(op, fields, waitMs);
        if (forcedLoss && state.snapshot().scene === "free") {
          // A forced loss leaves the scripted boss one-off; a fresh node id makes the retry a
          // real second battle, exactly like walking back to a replayable event trigger.
          graph.retryBoss();
        }
        if (game.levelUpAfterBattle && battleWon(state, before, reply)) {
          for (const member of state.snapshot().party) {
            state.updatePartyMember(member.name, { level: member.level + 1 });
          }
        }
        return reply;
      },
      query: async (query, fields = {}) => {
        if (query !== "scenarioflags") return await base.query(query, fields);
        const entries = state.snapshot().flags;
        return {
          ok: true,
          scenarioflags: {
            ready: true,
            flags: Object.fromEntries(
              entries.map((flag) => [`${flag.kind}[${flag.index}]`, flag.value]),
            ),
            total: entries.length,
          },
        };
      },
      runPs: (script) => base.runPs(script),
      sleep: (ms) => base.sleep(ms),
      now: () => base.now(),
    },
  };
  return game;
}

/** Give the test a deterministic-looking but self-written start on map 10, next to the boss. */
export const BOSS_START = {
  mapId: 10,
  cell: [2, 2] as Cell,
  facing: "Up" as Facing,
};
