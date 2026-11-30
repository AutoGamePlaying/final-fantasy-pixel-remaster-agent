/**
 * The offline fake game's `GameIO` (docs/migration-plan.md §2 principle 1, §4 and §6 M4).
 * Field ops and vehicles come from field.ts/vehicles.ts; this file only dispatches the new
 * query, battle and field-menu ops to queries.ts, battle.ts and menus.ts. An op or query
 * this fake does not know throws a Chinese error instead of returning an empty success, so a
 * chapter run stops at the first unsupported call. `sleep`/`now` use the state's fake clock;
 * `runPs` is never available offline.
 */

import type { FlagGraph } from "../../data/index.ts";
import type { Fields, GameIO, Reply } from "../types.ts";
import {
  cellsReply,
  collisionReply,
  entitiesReply,
  keysReply,
  leaveReply,
  positionBody,
  positionReply,
  waitReply,
  walkReply,
  walkpathReply,
  type FieldOptions,
} from "./field.ts";
import { SimBattle } from "./battle.ts";
import { SimMenus, textInputReply } from "./menus.ts";
import { SimShop } from "./shop.ts";
import {
  achievementsReply,
  bestiaryReply,
  blueMagicReply,
  configReply,
  encountersReply,
  gameoverReply,
  itemsReply,
  monstersReply,
  sampleReply,
  scenarioFlagsReply,
  treasureFlagsReply,
} from "./queries.ts";
import type { GameRepository } from "./repository.ts";
import type { GameState } from "./state.ts";
import { SimStory } from "./story.ts";
import type { EventLayers } from "./effects.ts";
import { vehiclesReply } from "./vehicles.ts";

export interface SimGameIOOptions {
  /** Fake-clock milliseconds one walked cell takes; the old live walks averaged about 200. */
  readonly millisecondsPerCell?: number;
  /** Walked cells between normal battles; 0 disables them (the default is 8). */
  readonly encounterEverySteps?: number;
  /** Seed for the encounter choice; the same seed and inputs always roll the same battle. */
  readonly seed?: number;
  /**
   * The flag graph from data/script. Without it no story event fires and a scripted battle
   * stops with a Chinese error, because guessing the story is worse than not playing it.
   */
  readonly graph?: FlagGraph;
  /** Shared event-layer recorder; one story run should pass the same one to logs and events. */
  readonly layers?: EventLayers;
  readonly signal?: AbortSignal;
}

const DEFAULT_MILLISECONDS_PER_CELL = 200;

export function createSimGameIO(
  state: GameState,
  repository: GameRepository,
  options: SimGameIOOptions = {},
): GameIO {
  // Master names and the script index are read once, before the first operation; a fixture
  // without game files simply cannot name conditions or run timer scripts.
  const prepared = repository.prepare(options.signal);
  const fieldOptions = {
    millisecondsPerCell: millisecondsPerCell(options.millisecondsPerCell),
  };
  const battle = new SimBattle(state, repository, {
    encounterEverySteps: options.encounterEverySteps,
    seed: options.seed,
    graph: options.graph ?? null,
  });
  const menus = new SimMenus(state, repository);
  const shop = new SimShop(state, repository, () => story?.afterShop());
  const story =
    options.graph === undefined
      ? null
      : new SimStory(state, repository, battle, {
          graph: options.graph,
          layers: options.layers,
          signal: options.signal,
          seed: options.seed,
          openShop: (shopId) => {
            shop.open(shopId);
          },
        });
  const walkingOptions: FieldOptions = {
    ...fieldOptions,
    graph: options.graph ?? null,
    afterStep: () => battle.step(1),
    onStep: () => story?.step() ?? null,
    onEventExit: (mapId, cell) => story?.eventExit(mapId, cell) ?? null,
    onMapEnter: () => story?.mapEnter() ?? null,
    onConfirm: () => story?.confirm() ?? false,
    onChoiceDirection: (key) => story?.choiceKey(key),
    onClockExpired: (scripts) => story?.onClockExpired(scripts),
  };
  return {
    send: (op, fields = {}) =>
      prepared.then(() =>
        sendOp(state, repository, battle, menus, shop, walkingOptions, op, fields, story),
      ),
    query: (query) =>
      prepared.then(() =>
        queryOp(state, repository, battle, menus, shop, story, options.graph ?? null, query),
      ),
    runPs: () => Promise.reject(new Error("假游戏离线不可用：runPs 不能执行")),
    sleep: (ms) =>
      prepared.then(() => {
        options.signal?.throwIfAborted();
        if (typeof ms !== "number" || !Number.isFinite(ms) || ms < 0) {
          throw new Error(`假游戏的 sleep 毫秒数不对：${String(ms)}`);
        }
        const expired = state.advanceClock(Math.round(ms));
        story?.onClockExpired(expired);
      }),
    now: () => state.snapshot().clockMs,
  };
}

function sendOp(
  state: GameState,
  repository: GameRepository,
  battle: SimBattle,
  menus: SimMenus,
  shop: SimShop,
  fieldOptions: FieldOptions,
  op: string,
  fields: Fields,
  story: SimStory | null,
): Reply {
  switch (op) {
    case "pos":
      return positionReply(state, repository);
    case "collision":
      return collisionReply(state, repository);
    case "entities":
      return entitiesReply(state, repository);
    case "cells":
      return cellsReply(state, repository, fields);
    case "walkpath":
      return walkOp(state, () => walkpathReply(state, repository, fields, fieldOptions));
    case "walk":
      return walkOp(state, () => walkReply(state, repository, fields, fieldOptions));
    case "wait":
      return waitReply(state, repository);
    case "keys":
      return keysOp(state, repository, battle, menus, shop, fieldOptions, fields, story);
    case "battle":
      return battleOp(state, repository, battle, story, fields);
    case "hold":
    case "stop":
      return { ok: true, error: null };
    case "status":
      return {
        ok: true,
        focused: true,
        locked: false,
        foreground: "假游戏",
        gameButtons: true,
        error: null,
      };
    case "leave": {
      const closed = shop.leaveReply() ?? menus.leaveReply();
      return closed === null
        ? leaveReply(state, repository)
        : { ...closed, pos: positionBody(state.snapshot(), repository) };
    }
    case "story":
      return storyOp(state, story);
    default:
      throw new Error(`假游戏还不支持 op ${op}`);
  }
}

function queryOp(
  state: GameState,
  repository: GameRepository,
  battle: SimBattle,
  menus: SimMenus,
  shop: SimShop,
  story: SimStory | null,
  graph: FlagGraph | null,
  query: string,
): Reply {
  switch (query) {
    case "vehicles":
      return {
        ok: true,
        vehicles: { ready: true, list: vehiclesReply(state, repository) },
      };
    case "sample":
      return sampleReply(state, repository, battle, story);
    case "items":
      return itemsReply(state, repository);
    case "encounters":
      return encountersReply(state, repository);
    case "bestiary":
      return bestiaryReply(repository);
    case "achievements":
      return achievementsReply(state, repository, battle);
    case "treasureflags":
      return treasureFlagsReply(state, repository);
    case "scenarioflags":
      return scenarioFlagsReply(state, graph);
    case "bluemagic":
      return blueMagicReply(state, repository);
    case "monsters":
      return monstersReply(repository);
    case "config":
      return configReply(state);
    case "gameover":
      return gameoverReply(state);
    case "battlemenu":
      return battle.menuReply();
    case "menu":
      return menus.menuReply();
    case "shop":
      return shop.reply();
    case "saveui":
      return menus.saveUiReply();
    case "textinput":
      return textInputReply(state.snapshot());
    default:
      throw new Error(`假游戏还不支持查询 ${query}`);
  }
}

/**
 * Close one dialog page and let the paused script run to its next stop. Without the story
 * module (a bare state fixture) the page still closes so NPC messages keep working.
 */
function storyOp(state: GameState, story: SimStory | null): Reply {
  const snapshot = state.snapshot();
  if (snapshot.dialog === null) return { ok: true, pages: 0, stop: "free", error: null };
  if (story === null) {
    state.closeDialogPage();
    return {
      ok: true,
      pages: 1,
      stop: state.snapshot().scene === "free" ? "free" : "dialog",
      error: null,
    };
  }
  return { ok: true, pages: 1, stop: story.pageStory(), error: null };
}

/** A walk stops at a battle the same way the bridge reports `reason:"battle"`. */
function walkOp(state: GameState, walk: () => Reply): Reply {
  if (state.snapshot().scene === "battle") throw new Error("假游戏在战斗中不能走路");
  return walk();
}

function keysOp(
  state: GameState,
  repository: GameRepository,
  battle: SimBattle,
  menus: SimMenus,
  shop: SimShop,
  fieldOptions: FieldOptions,
  fields: Fields,
  story: SimStory | null,
): Reply {
  const active = battle.active();
  if (active !== null) {
    const reply = battle.keysReply(fields);
    if (active.eventId !== null && battle.active() === null) {
      if (story === null) throw new Error("假游戏缺少旗标图，不能跑战后接续");
      story.afterBattle(active.eventId);
    }
    return reply;
  }
  const keys = keySpecs(fields.keys);
  const shopKeys = shop.keysReply(keys);
  if (shopKeys !== null) return shopKeys;
  const menu = menus.keysReply(keys);
  if (menu !== null) return menu;
  const reply = keysReply(state, repository, fields, fieldOptions);
  return { ...reply, sent: keys.length };
}

function battleOp(
  state: GameState,
  repository: GameRepository,
  battle: SimBattle,
  story: SimStory | null,
  fields: Fields,
): Reply {
  const eventId = battle.active()?.eventId ?? null;
  const reply = battle.battleReply(fields);
  if (eventId !== null && battle.active() === null) {
    if (story === null) throw new Error("假游戏缺少旗标图，不能跑战后接续");
    story.afterBattle(eventId);
    return { ...reply, pos: positionBody(state.snapshot(), repository) };
  }
  return reply;
}

function keySpecs(value: unknown): string[] {
  if (!Array.isArray(value)) throw new Error("假游戏的 keys.keys 不是按键名数组");
  return value.map((item, index) => {
    if (typeof item !== "string") {
      throw new Error(`假游戏的 keys.keys[${index}] 不是按键名`);
    }
    return item;
  });
}

function millisecondsPerCell(value: number | undefined): number {
  if (value === undefined) return DEFAULT_MILLISECONDS_PER_CELL;
  if (!Number.isFinite(value) || value < 0) {
    throw new Error(`假游戏的每格毫秒数不对：${String(value)}`);
  }
  return Math.trunc(value);
}
