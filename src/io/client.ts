/**
 * The typed face of a GameIO: one method per bridge/pilot op, each calling `send`/`query`
 * exactly once and narrowing the reply with src/io/replies. It is only a thin wrapper — no
 * retry, no cache and no game logic; the caller still owns polling, fallbacks and interpretation.
 * Corresponds to docs/migration-plan.md §3 (L2) and §4.
 */

import type { Fields, GameIO } from "./types.ts";
import type { Cell } from "./replies/common.ts";
import { parseAchievements, type Achievements } from "./replies/achievements.ts";
import { parseBattleMenu, type BattleMenu } from "./replies/battlemenu.ts";
import { parseBattle, type BattleResult } from "./replies/battle.ts";
import { parseBestiary, type BestiaryEntry } from "./replies/bestiary.ts";
import { parseBlueMagic, type BlueMagic } from "./replies/bluemagic.ts";
import { parseCells, type Cells } from "./replies/cells.ts";
import { parseCollision, type Collision } from "./replies/collision.ts";
import { parseConfig, type GameConfig } from "./replies/config.ts";
import { parseEncounters, type EncounterTable } from "./replies/encounters.ts";
import { parseEntities, type Entities } from "./replies/entities.ts";
import { parseGameover, type Gameover } from "./replies/gameover.ts";
import { parseItems, type Items } from "./replies/items.ts";
import { parseLeave, type LeaveResult } from "./replies/leave.ts";
import {
  parseHold,
  parseKeys,
  parseStop,
  type ActionResult,
  type KeysReply,
} from "./replies/keys.ts";
import { parseMenu, type Menu } from "./replies/menu.ts";
import { parseMonsters, type MonsterInfo } from "./replies/monsters.ts";
import { parsePos, type Position } from "./replies/pos.ts";
import { parseRoute, type RouteResult } from "./replies/route.ts";
import { parseSample, type Sample } from "./replies/sample.ts";
import { parseSaveUi, type SaveUi } from "./replies/saveui.ts";
import { parseScenarioFlags, type ScenarioFlags } from "./replies/scenarioflags.ts";
import { parseShop, type Shop } from "./replies/shop.ts";
import { parseStatus, type GameStatus } from "./replies/status.ts";
import { parseStory, type StoryResult } from "./replies/story.ts";
import { parseTextInput, type TextInput } from "./replies/textinput.ts";
import { parseTitle, type Title } from "./replies/title.ts";
import { parseTreasureFlags, type TreasureFlags } from "./replies/treasureflags.ts";
import { parseVehicles, type Vehicles } from "./replies/vehicles.ts";
import { parseWalkResult, type WalkResult } from "./replies/walkpath.ts";

export interface WalkpathOptions {
  /** Bridge-side deadline in milliseconds (default 60000, max 300000). */
  readonly timeoutMs?: number;
  /** How long a held direction may stop moving before `blocked` (default 800). */
  readonly blockedMs?: number;
  /** Fraction of a cell before a corner, for fractional cell readings (default 0.6). */
  readonly turnLead?: number;
  /** Display-only target cell; may differ from the last path cell. */
  readonly goal?: Cell;
  /** Display-only label, at most 80 characters. */
  readonly label?: string;
}

export interface KeysOptions {
  /** Gap between key presses in milliseconds (agent default 120). */
  readonly gap?: number;
  /** `game` presses the in-game virtual gamepad; omitted lets the bridge/agent decide. */
  readonly via?: string;
}

export interface StoryOptions {
  /** Reading time per page in milliseconds (agent default 3000). */
  readonly pageMs?: number;
  /** Total time limit in milliseconds (agent default 600000). */
  readonly timeout?: number;
}

export interface GameClient {
  pos(): Promise<Position>;
  collision(): Promise<Collision>;
  entities(kind: string, max?: number): Promise<Entities>;
  cells(radius?: number, at?: Cell): Promise<Cells>;
  walkpath(path: readonly Cell[], options?: WalkpathOptions): Promise<WalkResult>;
  walk(to: Cell, timeout?: number): Promise<WalkResult>;
  /** `timeout` is the bridge/agent wait; `waitMs` how long the transport may take. */
  wait(timeout?: number, waitMs?: number): Promise<WalkResult>;
  keys(keys: readonly string[], options?: KeysOptions): Promise<KeysReply>;
  hold(key: string, down: boolean, ms?: number): Promise<ActionResult>;
  stop(): Promise<ActionResult>;
  /** Pilot composite: Backspace out of shops/menus (30 s; Invoke-Leave). */
  leave(): Promise<LeaveResult>;
  /** Pilot composite: press Enter through a routine battle (180 s wait, 200 s timeout). */
  battle(timeoutMs?: number): Promise<BattleResult>;
  story(options?: StoryOptions): Promise<StoryResult>;
  route(to: Cell, collision?: boolean): Promise<RouteResult>;
  status(): Promise<GameStatus>;
  sample(): Promise<Sample>;
  items(): Promise<Items>;
  battlemenu(): Promise<BattleMenu>;
  encounters(): Promise<EncounterTable>;
  bestiary(): Promise<BestiaryEntry[]>;
  achievements(): Promise<Achievements>;
  treasureflags(): Promise<TreasureFlags>;
  scenarioflags(): Promise<ScenarioFlags>;
  vehicles(): Promise<Vehicles>;
  bluemagic(): Promise<BlueMagic>;
  menu(): Promise<Menu>;
  saveui(): Promise<SaveUi>;
  shop(): Promise<Shop>;
  textinput(): Promise<TextInput>;
  title(): Promise<Title>;
  gameover(): Promise<Gameover>;
  config(): Promise<GameConfig | null>;
  monsters(): Promise<MonsterInfo[]>;
}

export function createGameClient(io: GameIO): GameClient {
  return {
    pos: async () => parsePos(await io.send("pos")),
    collision: async () => parseCollision(await io.send("collision")),
    entities: async (kind, max = 200) => parseEntities(await io.send("entities", { kind, max })),
    cells: async (radius = 8, at) => {
      const fields: Fields = { r: radius };
      if (at !== undefined) fields.at = [...at];
      return parseCells(await io.send("cells", fields));
    },
    walkpath: async (path, options = {}) => {
      const fields: Fields = { path: path.map((cell) => [...cell]) };
      if (options.timeoutMs !== undefined) fields.timeoutMs = options.timeoutMs;
      if (options.blockedMs !== undefined) fields.blockedMs = options.blockedMs;
      if (options.turnLead !== undefined) fields.turnLead = options.turnLead;
      if (options.goal !== undefined) fields.goal = [...options.goal];
      if (options.label !== undefined) fields.label = options.label;
      return parseWalkResult(await io.send("walkpath", fields));
    },
    walk: async (to, timeout = 30_000) =>
      parseWalkResult(await io.send("walk", { to: [...to], timeout })),
    wait: async (timeout = 30_000, waitMs) =>
      parseWalkResult(await io.send("wait", { timeout }, waitMs)),
    keys: async (keys, options = {}) => {
      const fields: Fields = { keys: [...keys], gap: options.gap ?? 120 };
      if (options.via !== undefined) fields.via = options.via;
      return parseKeys(await io.send("keys", fields));
    },
    hold: async (key, down, ms = 2500) => parseHold(await io.send("hold", { key, down, ms })),
    stop: async () => parseStop(await io.send("stop", {})),
    leave: async () => parseLeave(await io.send("leave", {}, 30_000)),
    battle: async (timeoutMs = 180_000) =>
      parseBattle(await io.send("battle", { timeout: timeoutMs }, 200_000)),
    story: async (options = {}) => {
      const fields: Fields = {};
      if (options.pageMs !== undefined) fields.pageMs = options.pageMs;
      if (options.timeout !== undefined) fields.timeout = options.timeout;
      return parseStory(await io.send("story", fields));
    },
    route: async (to, collision = true) =>
      parseRoute(await io.send("route", { to: [...to], collision })),
    status: async () => parseStatus(await io.send("status")),
    sample: async () => parseSample(await io.query("sample")),
    items: async () => parseItems(await io.query("items")),
    battlemenu: async () => parseBattleMenu(await io.query("battlemenu")),
    encounters: async () => parseEncounters(await io.query("encounters")),
    bestiary: async () => parseBestiary(await io.query("bestiary")),
    achievements: async () => parseAchievements(await io.query("achievements")),
    treasureflags: async () => parseTreasureFlags(await io.query("treasureflags")),
    scenarioflags: async () => parseScenarioFlags(await io.query("scenarioflags")),
    vehicles: async () => parseVehicles(await io.query("vehicles")),
    bluemagic: async () => parseBlueMagic(await io.query("bluemagic")),
    menu: async () => parseMenu(await io.query("menu")),
    saveui: async () => parseSaveUi(await io.query("saveui")),
    shop: async () => parseShop(await io.query("shop")),
    textinput: async () => parseTextInput(await io.query("textinput")),
    title: async () => parseTitle(await io.query("title")),
    gameover: async () => parseGameover(await io.query("gameover")),
    config: async () => parseConfig(await io.query("config")),
    monsters: async () => parseMonsters(await io.query("monsters")),
  };
}
