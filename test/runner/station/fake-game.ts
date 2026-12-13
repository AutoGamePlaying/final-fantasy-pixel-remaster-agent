import { join } from "node:path";
import { loadGameData, type FlagGraph, type GameData } from "../../../src/data/index.ts";
import {
  createSimGameIO,
  GameRepository,
  GameState,
  type Facing,
} from "../../../src/io/sim/index.ts";
import { interactAt as simInteractAt } from "../../../src/io/sim/interactions.ts";
import type { GameIO, Reply } from "../../../src/io/index.ts";
import {
  TEST_CHARACTER_ID,
  TEST_CHARACTER_STATS,
  withTestCharacterData,
} from "../../fixtures/io/sim/character.ts";

/** Self-written fixture export, never real game data. */
export const STATION_FIXTURE_DEPS = join(
  import.meta.dirname,
  "..",
  "..",
  "fixtures",
  "runner",
  "station",
);

const EMPTY_GRAPH: FlagGraph = {
  nodes: [],
  edges: [],
  bindings: [],
  issues: [],
  layerStats: [],
};

export interface DialogSpec {
  readonly speaker: string;
  readonly lines: readonly string[];
}

export interface ChoiceSpec {
  readonly options: readonly string[];
  readonly cursor?: number;
}

/**
 * Cell-keyed fake behavior. The real sim supplies walking, chests, battles and script dialog;
 * this wrapper adds custom dialog/choice screens and delegates ordinary story paging back to it.
 */
export interface StationBehaviors {
  readonly dialogs?: ReadonlyMap<string, DialogSpec>;
  readonly choices?: ReadonlyMap<string, ChoiceSpec>;
  readonly shops?: ReadonlySet<string>;
}

export interface FakeExtras {
  readonly chosen: { readonly index: number; readonly option: string } | null;
  readonly interactions: number;
}

export interface FakeGame {
  readonly io: GameIO;
  readonly state: GameState;
  readonly repository: GameRepository;
  readonly data: GameData;
  readonly behaviors: StationBehaviors;
  readonly extras: {
    chosen: { index: number; option: string } | null;
    interactions: number;
  };
}

export function cellKey(mapId: number, cell: readonly [number, number]): string {
  return `${mapId}:${cell[0]},${cell[1]}`;
}

export function emptyBehaviors(): StationBehaviors {
  return { dialogs: new Map(), choices: new Map(), shops: new Set() };
}

interface MutableExtras {
  dialog: DialogSpec | null;
  choice: (ChoiceSpec & { cursor: number }) | null;
  chosen: { index: number; option: string } | null;
  interactions: number;
}

function asRecord(value: unknown): Record<string, unknown> {
  return typeof value === "object" && value !== null ? (value as Record<string, unknown>) : {};
}

function stringArray(value: unknown): string[] {
  return Array.isArray(value)
    ? value.flatMap((item) => (typeof item === "string" ? [item] : []))
    : [];
}

function keyName(raw: string): string {
  return raw.split(":")[0] ?? raw;
}

function cellInFront(cell: readonly [number, number], facing: Facing): [number, number] {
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

function currentCell(state: GameState): readonly [number, number] {
  return state.snapshot().position.cell;
}

export async function fixtureGameData(): Promise<GameData> {
  process.env.FFPR_DEPS = STATION_FIXTURE_DEPS;
  process.env.FFPR_GAME_EXPORT = STATION_FIXTURE_DEPS;
  return await loadGameData("ff1");
}

export interface FakeGameOptions {
  readonly encounterEverySteps?: number;
  readonly seed?: number;
  /** Script flag graph for story events and `EncountBoss` groups. */
  readonly graph?: FlagGraph;
}

export async function createFakeGame(
  start: {
    readonly mapId: number;
    readonly cell: readonly [number, number];
    readonly facing?: Facing;
  },
  behaviors: StationBehaviors = emptyBehaviors(),
  options: FakeGameOptions = {},
): Promise<FakeGame> {
  const data = withTestCharacterData(await fixtureGameData());
  const repository = new GameRepository(data);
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
  const base = createSimGameIO(state, repository, {
    millisecondsPerCell: 100,
    ...(options.encounterEverySteps === undefined
      ? {}
      : { encounterEverySteps: options.encounterEverySteps }),
    ...(options.seed === undefined ? {} : { seed: options.seed }),
    ...(options.graph === undefined ? {} : { graph: options.graph }),
  });
  const extras: MutableExtras = {
    dialog: null,
    choice: null,
    chosen: null,
    interactions: 0,
  };
  const behaviorAt = (
    mapId: number,
    cell: readonly [number, number],
  ): "dialog" | "choice" | "shop" | "chest" | null => {
    const key = cellKey(mapId, cell);
    if (behaviors.choices?.has(key) === true) return "choice";
    if (behaviors.dialogs?.has(key) === true) return "dialog";
    if (behaviors.shops?.has(key) === true) return "shop";
    const objects = repository.objectsOn(mapId, [cell[0], cell[1]]);
    if (objects.chests.length > 0) return "chest";
    if (objects.npcs.length > 0) {
      return objects.npcs.some((npc) => npc.shopId !== null) ? "shop" : "dialog";
    }
    return null;
  };

  const applyDialog = (mapId: number, front: readonly [number, number]): void => {
    const spec = behaviors.dialogs?.get(cellKey(mapId, front));
    extras.dialog = spec ?? { speaker: "测试旅人", lines: ["测试对话"] };
    state.setScene("dialog");
  };

  const applyChoice = (mapId: number, front: readonly [number, number]): void => {
    const spec = behaviors.choices?.get(cellKey(mapId, front)) ?? { options: ["是", "否"] };
    extras.choice = { ...spec, cursor: spec.cursor ?? 0 };
    state.setScene("choice");
  };

  const io: GameIO = {
    send: async (op, fields = {}, waitMs) => {
      if (op === "story") {
        if (extras.choice !== null) {
          return {
            ok: true,
            error: null,
            stop: "choice",
            kind: "select",
            options: [...extras.choice.options],
            pages: 0,
            map: state.snapshot().position.mapId,
            cell: [...currentCell(state)],
          };
        }
        if (extras.dialog !== null) {
          extras.dialog = null;
          state.setScene("free");
          return {
            ok: true,
            error: null,
            stop: "free",
            kind: null,
            options: [],
            pages: 1,
            map: state.snapshot().position.mapId,
            cell: [...currentCell(state)],
          };
        }
        return await base.send(op, fields, waitMs);
      }
      if (op === "leave") {
        extras.dialog = null;
        extras.choice = null;
        state.setScene("free");
        return await base.send(op, fields, waitMs);
      }
      if (op !== "keys") return await base.send(op, fields, waitMs);
      if (state.snapshot().scene === "battle") return await base.send(op, fields, waitMs);

      const keys = stringArray(fields.keys);
      for (const raw of keys) {
        const name = keyName(raw);
        if (name === "Up" || name === "Down" || name === "Left" || name === "Right") {
          if (extras.choice !== null) {
            const size = extras.choice.options.length;
            const delta = name === "Down" ? 1 : name === "Up" ? -1 : 0;
            extras.choice.cursor = Math.max(0, Math.min(size - 1, extras.choice.cursor + delta));
          } else {
            state.setFacing(name);
          }
          continue;
        }
        if (name !== "Enter" && name !== "TextEnter") continue;
        if (extras.choice !== null) {
          const index = extras.choice.cursor;
          extras.chosen = {
            index,
            option: extras.choice.options[index] ?? String(index),
          };
          extras.choice = null;
          state.setScene("free");
          continue;
        }
        if (extras.dialog !== null) {
          extras.dialog = null;
          state.setScene("free");
          continue;
        }
        const snapshot = state.snapshot();
        const front = cellInFront(snapshot.position.cell, snapshot.position.facing);
        const behavior = behaviorAt(snapshot.position.mapId, front);
        if (behavior === "chest") {
          simInteractAt(state, repository, EMPTY_GRAPH, {
            kind: "confirm",
            mapId: snapshot.position.mapId,
            cell: snapshot.position.cell,
            facing: snapshot.position.facing,
          });
          extras.interactions += 1;
          continue;
        }
        if (behavior === "dialog") {
          applyDialog(snapshot.position.mapId, front);
          continue;
        }
        if (behavior === "choice") {
          applyChoice(snapshot.position.mapId, front);
          continue;
        }
        if (behavior === "shop") {
          state.setScene("shop");
          continue;
        }
      }
      return { ok: true, sent: keys.length, via: "game", error: null } satisfies Reply;
    },
    query: async (query, fields = {}) => {
      const reply = await base.query(query, fields);
      if (query !== "sample") return reply;
      const sample = { ...asRecord(reply.sample) };
      if (extras.dialog !== null) {
        sample.dialog = {
          open: true,
          playing: true,
          speaker: extras.dialog.speaker,
          lines: [...extras.dialog.lines],
        };
        sample.choice = null;
        sample.scene = { name: "Field", state: "Event" };
      } else if (extras.choice !== null) {
        const options = [...extras.choice.options];
        sample.dialog = {
          open: true,
          playing: false,
          speaker: null,
          lines: ["测试问题"],
        };
        sample.choice = {
          select: {
            open: true,
            options,
            labels: options,
            cursor: extras.choice.cursor,
          },
          multiple: null,
        };
        sample.scene = { name: "Field", state: "Event" };
      }
      return { ...reply, sample };
    },
    runPs: (script) => base.runPs(script),
    sleep: (ms) => base.sleep(ms),
    now: () => base.now(),
  };

  return {
    io,
    state,
    repository,
    data,
    behaviors,
    extras,
  };
}
