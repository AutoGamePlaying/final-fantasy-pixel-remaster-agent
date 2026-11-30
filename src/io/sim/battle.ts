/**
 * Normal battles of the offline fake game (docs/migration-plan.md §2 principle 1, §4 and §6
 * M4). Walking feeds the encounter table and a per-map step counter. Every map takes its target
 * from `map.csv`'s `required_steps_min`/`required_steps_max` band minus `subtract_steps`, while
 * one cell adds `foot_information.csv`'s 5 counter units; world-map `NonEncountArea` cells and
 * encounter-disabled vehicles pause the counter (task 71). When the counter reaches the target
 * the fake game rolls one formation with a seeded generator and enters the battle scene. `keys`/`battle` then award the
 * win directly: every enemy is registered in the bestiary, experience and gil come from the
 * monster rows, and the scene returns to free.
 *
 * Story battles, wipes and fleeing are not modeled yet. A request for one of those throws a
 * Chinese "假游戏还不支持" error instead of pretending the battle happened.
 */

import {
  bossGroupById,
  encounterGroupById,
  encountersForMap,
  encountersForWorldCell,
  monsterById,
  monsterRewardById,
  type EncounterGroup,
  type EncounterRow,
  type FlagGraph,
  type MonsterRow,
} from "../../data/index.ts";
import type { BattleUnit } from "../replies/index.ts";
import type { Fields, Reply } from "../types.ts";
import { positionBody } from "./field.ts";
import type { GameRepository } from "./repository.ts";
import type { GameState } from "./state.ts";
import type { PartyMemberState } from "./types.ts";

export interface SimBattleOptions {
  /**
   * Walked cells between normal battles; 0 turns walking-triggered battles off. The default
   * is one battle per eight cells, enough for a chapter run to meet ordinary encounters.
   */
  readonly encounterEverySteps?: number;
  /** Seed for the weighted formation choice; the same seed and inputs pick the same battle. */
  readonly seed?: number;
  /** Flag graph for event-only boss groups (`EncountBoss`); without it story battles stop. */
  readonly graph?: FlagGraph | null;
}

export interface BattleStats {
  readonly battles: number;
  readonly wins: number;
  readonly escapes: number;
  readonly kills: number;
}

export interface BattleEnemy {
  readonly monsterId: number;
  readonly name: string;
  readonly bookId: number | null;
  readonly level: number | null;
  readonly hp: number;
  readonly maxHp: number;
  readonly mp: number;
  readonly boss: boolean;
}

export interface ActiveBattle {
  readonly groupId: number;
  readonly enemies: readonly BattleEnemy[];
  readonly notEscape: boolean;
  readonly startedMs: number;
  /** The event whose Encount/EncountBoss started this battle; null for a random encounter. */
  readonly eventId: string | null;
}

export interface BattleReward {
  readonly exp: number;
  readonly gil: number;
  readonly books: readonly number[];
  /** Enemy names whose monster.csv row (or exp/gil cell) is missing. */
  readonly unknown: readonly string[];
}

const CONFIRM_KEYS = new Set(["Enter", "TextEnter"]);
const FLEE_KEYS = new Set(["Escape", "Flee", "Run"]);

export class SimBattle {
  private readonly state: GameState;
  private readonly repository: GameRepository;
  /** Test/host override; null means use the map's `map.csv` step range. */
  private readonly fixedEverySteps: number | null;
  private readonly graph: FlagGraph | null;
  private readonly random: () => number;
  /**
   * Per-map walked steps and the random target for this visit. `SaveMapData.MoveCount` restores
   * the counter when a map is re-entered, so the fake game keeps one entry per map instead of one
   * global counter: dungeon steps must not make the first world-map step fight.
   */
  private readonly progress = new Map<number, { units: number; target: number }>();
  private currentBattle: ActiveBattle | null = null;
  private readonly counters = { battles: 0, wins: 0, escapes: 0, kills: 0 };

  constructor(state: GameState, repository: GameRepository, options: SimBattleOptions = {}) {
    this.state = state;
    this.repository = repository;
    this.fixedEverySteps =
      options.encounterEverySteps === undefined ? null : stepInterval(options.encounterEverySteps);
    this.graph = options.graph ?? null;
    this.random = seededRandom(options.seed ?? 1);
  }

  active(): ActiveBattle | null {
    return this.currentBattle;
  }

  /** The counters the sample/achievement queries report. */
  stats(): BattleStats {
    return { ...this.counters };
  }

  /**
   * Account for `steps` walked cells. Returns true only when this call starts a battle.
   *
   * 11-23 task 71: the old fake game fought every 8 cells. `map.csv` instead gives each map a
   * `required_steps_min`/`required_steps_max` band and a `subtract_steps` adjustment;
   * `EncounterLot` holds `moveCounter`, `stepsRange` and `subtractSteps` with the same names.
   * A walked cell is not one unit: `foot_information.csv.subtract_steps` is 5 on all 30 FF5
   * terrains, so one cell adds 5 counter units. The live logs decide this: dungeon battles in
   * 192/193/205 happen every ~9-30 cells, not every 100-150; the band 100..150 divided by 5 is
   * 20..30. World maps are 125..175 / 5 = 25..35 cells, which matches the 23-28-cell gaps seen
   * between chapter-2 map-1 fights. The decompiled classes are signature-only, so this is the
   * field-name-plus-live-log reading, not a copied method body.
   *
   * Encounter-disabled vehicles and `NonEncountArea` cells pause the counter instead of resetting
   * it: the inland-sea ship route must not bank 128 steps for the first step on land.
   */
  step(steps: number): boolean {
    if (!Number.isInteger(steps) || steps <= 0 || this.currentBattle !== null) return false;
    if (!this.vehicleEncounters()) return false;
    const snapshot = this.state.snapshot();
    const mapId = snapshot.position.mapId;
    if (this.inNoEncountArea(mapId, snapshot.position.cell)) return false;
    const rows = this.encounterRows();
    if (rows.length === 0) return false;
    const now = this.progressFor(mapId);
    now.units += steps * this.stepUnits();
    if (now.units < now.target) return false;
    this.progress.set(mapId, { units: 0, target: this.rollTarget(mapId) });
    this.begin(rows);
    return true;
  }

  private progressFor(mapId: number): { units: number; target: number } {
    const found = this.progress.get(mapId);
    if (found !== undefined) return found;
    const fresh = { units: 0, target: this.rollTarget(mapId) };
    this.progress.set(mapId, fresh);
    return fresh;
  }

  /** Counter units per walked cell; 1 only for self-written fixtures without the master table. */
  private stepUnits(): number {
    return this.repository.encounterStepUnits() ?? 1;
  }

  /**
   * Draw the next encounter target in counter units. The map gives the band; `subtract_steps`
   * lowers its floor (dungeons 5, world maps 0). One walked cell then adds `stepUnits()`, so the
   * same formula covers dungeons (100..150 / 5 = 20..30 cells) and world maps (125..175 / 5 =
   * 25..35 cells). A test/host override fixes the target in **cells**, not units.
   */
  private rollTarget(mapId: number): number {
    if (this.fixedEverySteps !== null) {
      return this.fixedEverySteps <= 0
        ? Number.POSITIVE_INFINITY
        : this.fixedEverySteps * this.stepUnits();
    }
    const map = this.repository.map(mapId);
    const min = map?.requiredStepsMin ?? null;
    const max = map?.requiredStepsMax ?? null;
    if (min === null || max === null || min <= 0 || max <= 0) {
      throw new Error(
        `假游戏地图 ${mapId} 有遇敌表，但导出没有 required_steps_min/max；重新导出地图数据`,
      );
    }
    const low = Math.min(min, max);
    const high = Math.max(min, max);
    const drawn = low + Math.floor(this.random() * (high - low + 1));
    const subtract = Math.max(0, map?.subtractSteps ?? 0);
    return Math.max(1, drawn - subtract);
  }

  /** `object_type` 23 (`NonEncountArea`) on the loaded world map, inclusive rectangle. */
  private inNoEncountArea(mapId: number, cell: readonly [number, number]): boolean {
    const mapping = this.repository.gameData().worldEncounters?.maps.get(mapId);
    if (mapping === undefined) return false;
    return mapping.nonEncountAreas.some(
      (rect) =>
        cell[0] >= rect.x1 && cell[0] <= rect.x2 && cell[1] >= rect.y1 && cell[1] <= rect.y2,
    );
  }

  /**
   * Start the battle a story effect asked for. Bosses must come from `EncountBoss` in the flag
   * graph; an ordinary `Encount` group is not accepted as a boss.
   */
  startStoryBattle(groupId: number, boss: boolean, eventId: string): void {
    if (this.currentBattle !== null) {
      throw new Error(`假游戏不能在战斗 ${this.currentBattle.groupId} 里再开始战斗 ${groupId}`);
    }
    const found = boss
      ? bossGroupById(this.repository.gameData(), groupId, this.graph)
      : encounterGroupById(this.repository.gameData(), groupId, this.graph);
    if (found.value === undefined) {
      throw new Error(`假游戏不能开始剧情战 ${groupId}：${found.reason}`);
    }
    const enemies = this.enemiesOf(found.value, groupId);
    this.currentBattle = {
      groupId,
      enemies,
      notEscape: boss,
      startedMs: this.state.snapshot().clockMs,
      eventId,
    };
    this.counters.battles += 1;
    this.state.setScene("battle");
  }

  /** The in-battle menu; closed when no battle is running. */
  menuReply(): Reply {
    const battle = this.currentBattle;
    if (battle === null) {
      return { ok: true, battlemenu: emptyBattleMenu() };
    }
    const snapshot = this.state.snapshot();
    const actor = firstAliveName(snapshot.party);
    return {
      ok: true,
      battlemenu: {
        battle: true,
        menuState: "CommandSelecting",
        commandState: "CommandSelecting",
        actor,
        commands: [
          { name: "攻击", id: 1, enabled: true },
          { name: "防御", id: 2, enabled: true },
        ],
        cursor: 0,
        target: { state: "None", cursor: null },
        itemState: "None",
        items: [],
        itemCursor: null,
        abilities: [],
        abilityCursor: null,
        abilityState: "None",
        ability: null,
        shown: [],
        players: partyUnits(snapshot.party),
        enemies: enemyUnits(battle),
        notEscape: battle.notEscape,
        boss: battle.enemies.some((enemy) => enemy.boss),
      },
    };
  }

  /** The `sample.battle` section while a battle runs; null outside battle. */
  sampleBattle(): Record<string, unknown> | null {
    const battle = this.currentBattle;
    if (battle === null) return null;
    const snapshot = this.state.snapshot();
    return {
      active: true,
      // The same key the bridge's Battle() section already sends (`MonsterParty.Id`).
      party: battle.groupId,
      eventId: battle.eventId,
      atb: null,
      enemies: enemyUnits(battle),
      players: partyUnits(snapshot.party),
      notEscape: battle.notEscape,
      boss: battle.enemies.some((enemy) => enemy.boss),
    };
  }

  /** The pilot's composite battle op: outside battle it reports a failure, never a fake win. */
  battleReply(fields: Fields): Reply {
    if (isFleeRequest(fields)) throw new Error("假游戏还不支持逃跑");
    const battle = this.currentBattle;
    if (battle === null) {
      return {
        ok: false,
        presses: 0,
        seconds: 0,
        pos: positionBody(this.state.snapshot(), this.repository),
        error: "假游戏现在不在战斗中",
      };
    }
    if (partyWiped(this.state.snapshot().party)) {
      throw new Error("假游戏还不支持全灭");
    }
    const reward = this.win(battle);
    return {
      ok: true,
      presses: 1,
      seconds: Math.max(0, (this.state.snapshot().clockMs - battle.startedMs) / 1000),
      pos: positionBody(this.state.snapshot(), this.repository),
      error: null,
      exp: reward.exp,
      gil: reward.gil,
      rewardUnknown: reward.unknown.length > 0,
      rewardError: rewardError(reward.unknown),
    };
  }

  /** Battle keys: Enter accepts the attack and wins; fleeing is not modeled yet. */
  keysReply(fields: Fields): Reply {
    const keys = keysField(fields.keys);
    if (this.currentBattle === null) {
      throw new Error("假游戏现在不在战斗中，不能按战斗键");
    }
    if (keys.some((key) => FLEE_KEYS.has(key))) {
      throw new Error("假游戏还不支持逃跑");
    }
    let reward: BattleReward | null = null;
    if (keys.some((key) => CONFIRM_KEYS.has(key))) {
      reward = this.win(this.currentBattle);
    }
    return {
      ok: true,
      sent: keys.length,
      via: "game",
      error: null,
      rewardUnknown: reward !== null && reward.unknown.length > 0,
      rewardError: reward === null ? null : rewardError(reward.unknown),
    };
  }

  /**
   * A world map's table depends on the party's current cell: `encount_grid.json` gives the
   * area grid number, the attribute layer gives the foot/terrain column, and that column names
   * the weighted `monster_set` parties (task 69). Ordinary maps keep using their own
   * `monster_set_id`; the old map `area_id` fallback stays out (11-23 task 62).
   */
  private encounterRows(): readonly EncounterRow[] {
    const data = this.repository.gameData();
    const snapshot = this.state.snapshot();
    const mapId = snapshot.position.mapId;
    const world = data.worldEncounters;
    if (world?.maps.has(mapId) === true) {
      return this.worldEncounterRows(mapId, snapshot.position.cell);
    }
    return encountersForMap(data, mapId).values.filter(
      (row) => row.monsterIds.length > 0 && (row.weight ?? 0) > 0,
    );
  }

  private worldEncounterRows(mapId: number, cell: readonly [number, number]): EncounterRow[] {
    const data = this.repository.gameData();
    const world = data.worldEncounters;
    if (world === undefined) return [];
    const mapping = world.maps.get(mapId);
    if (mapping === undefined || !world.grids.has(mapping.gridId)) {
      throw new Error(`假游戏有世界地图 ${mapId}，但没有它的遇敌格数据`);
    }
    if (cell[0] < 0 || cell[1] < 0 || cell[0] >= mapping.width || cell[1] >= mapping.height) {
      throw new Error(
        `假游戏不能在世界地图 ${mapId} 的格 (${cell[0]},${cell[1]}) 抽遇敌：超出 ${mapping.width}×${mapping.height}`,
      );
    }
    const found = encountersForWorldCell(data, mapId, cell);
    if (found.value === undefined) {
      // No grid number, no terrain attribute, or a zero foot column is a real "no encounter
      // here" on the world map. A missing area for a non-zero grid number is bad data.
      if (found.reason?.includes("没有对应的遇敌区") === true) {
        throw new Error(`假游戏的世界地图 ${mapId} 格 (${cell[0]},${cell[1]}) ${found.reason}`);
      }
      return [];
    }
    const area = found.value;
    return area.groups
      .filter((group) => group.monsterIds.length > 0 && group.weight > 0)
      .map((group) => ({
        scope: "area" as const,
        mapId: null,
        areaId: area.areaId,
        groupId: group.partyId,
        weight: group.weight,
        monsterIds: group.monsterIds,
      }));
  }

  /**
   * `TransportationInfo.EncountFlag` is `transportation.csv.encounter_flag` for the row a script
   * put the party on. Task 71: rows of type 2 are not interchangeable (ids 2/10/14/15/17/18 are
   * 1/1/1/1/1/1, id 12 is 0), so the fake game stores the script's row id. The kind is only a
   * fallback for self-written fixtures that have no row id: ship rolls, the other vehicles do not.
   */
  private vehicleEncounters(): boolean {
    const vehicle = this.state.snapshot().vehicle;
    if (vehicle?.riding !== true) return true;
    if (vehicle.transportationId !== undefined && vehicle.transportationId !== null) {
      const flag = this.repository.vehicleEncounter(vehicle.transportationId);
      if (flag !== null) return flag;
    }
    switch (vehicle.kind) {
      case "ship":
        return true;
      case "chocobo":
      case "blackChocobo":
      case "drake":
      case "airship":
      case "submarine":
        return false;
    }
  }

  private begin(rows: readonly EncounterRow[]): void {
    const row = this.pick(rows);
    const enemies = this.enemiesOfMonsterIds(row.monsterIds, row.groupId);
    this.currentBattle = {
      groupId: row.groupId,
      enemies,
      notEscape: false,
      startedMs: this.state.snapshot().clockMs,
      eventId: null,
    };
    this.counters.battles += 1;
    this.state.setScene("battle");
  }

  private enemiesOf(group: EncounterGroup, groupId: number): BattleEnemy[] {
    if (group.monsterIds.length === 0) {
      throw new Error(`遇敌组 ${groupId} 没有怪物，不能开战`);
    }
    return this.enemiesOfMonsterIds(group.monsterIds, groupId);
  }

  private enemiesOfMonsterIds(monsterIds: readonly number[], groupId: number): BattleEnemy[] {
    const enemies: BattleEnemy[] = [];
    for (const monsterId of monsterIds) {
      const found = monsterById(this.repository.gameData(), monsterId);
      if (found.value === undefined) {
        throw new Error(`遇敌组 ${groupId} 的怪物 ${monsterId} 没有数据：${found.reason}`);
      }
      enemies.push(enemyOf(found.value));
    }
    if (enemies.length === 0) {
      throw new Error(`遇敌组 ${groupId} 没有怪物，不能开战`);
    }
    return enemies;
  }

  private pick(rows: readonly EncounterRow[]): EncounterRow {
    const total = rows.reduce((sum, row) => sum + Math.max(0, row.weight ?? 0), 0);
    if (total <= 0) {
      const first = rows[0];
      if (first === undefined) throw new Error("遇敌表是空的，不能开战");
      return first;
    }
    let roll = this.random() * total;
    for (const row of rows) {
      roll -= Math.max(0, row.weight ?? 0);
      if (roll < 0) return row;
    }
    const last = rows[rows.length - 1];
    if (last === undefined) throw new Error("遇敌表是空的，不能开战");
    return last;
  }

  private win(battle: ActiveBattle): BattleReward {
    let exp = 0;
    let gil = 0;
    const books: number[] = [];
    const unknown = new Set<string>();
    const data = this.repository.gameData();
    for (const enemy of battle.enemies) {
      if (enemy.bookId !== null) {
        this.state.registerBestiary(enemy.bookId);
        books.push(enemy.bookId);
      }
      const found = monsterRewardById(data, enemy.monsterId);
      if (found.value === undefined) {
        unknown.add(enemy.name);
        continue;
      }
      if (found.value.exp === null || found.value.gil === null) unknown.add(enemy.name);
      exp += found.value.exp ?? 0;
      gil += found.value.gil ?? 0;
    }
    this.state.addExperience(exp, data);
    this.state.addMoney(gil);
    this.counters.kills += battle.enemies.length;
    this.counters.wins += 1;
    this.currentBattle = null;
    this.state.setScene("free");
    return { exp, gil, books, unknown: [...unknown] };
  }
}

/** Battle units for `sample` and `battlemenu`, read from the live party rows. */
export function partyUnits(party: readonly PartyMemberState[]): BattleUnit[] {
  return party.map((member) => ({
    name: member.name,
    id: null,
    book: null,
    hp: member.hp,
    maxHp: member.maxHp,
    mp: member.mp,
    status: [...member.statuses],
    boss: false,
  }));
}

export function enemyUnits(battle: ActiveBattle): BattleUnit[] {
  return battle.enemies.map((enemy) => ({
    name: enemy.name,
    id: enemy.monsterId,
    book: enemy.bookId,
    hp: enemy.hp,
    maxHp: enemy.maxHp,
    mp: enemy.mp,
    status: [],
    boss: enemy.boss,
  }));
}

export function emptyBattleMenu(): Record<string, unknown> {
  return {
    battle: false,
    menuState: null,
    commandState: null,
    actor: null,
    commands: [],
    cursor: null,
    target: null,
    itemState: null,
    items: [],
    itemCursor: null,
    abilities: [],
    abilityCursor: null,
    abilityState: null,
    ability: null,
    shown: [],
    players: [],
    enemies: [],
    notEscape: false,
    boss: false,
  };
}

function enemyOf(monster: MonsterRow): BattleEnemy {
  const hp = monster.hp !== null && monster.hp > 0 ? monster.hp : 1;
  return {
    monsterId: monster.id,
    name: monster.name ?? `怪物${monster.id}`,
    bookId: monster.bookId,
    level: monster.level,
    hp,
    maxHp: hp,
    mp: monster.mp ?? 0,
    boss: monster.boss === true,
  };
}

function rewardError(unknown: readonly string[]): string | null {
  if (unknown.length === 0) return null;
  return `奖励未知：${unknown.join("、")} 没有 monster.csv 奖励`;
}

function firstAliveName(party: readonly PartyMemberState[]): string | null {
  return party.find((member) => member.hp > 0)?.name ?? null;
}

function partyWiped(party: readonly PartyMemberState[]): boolean {
  return party.length > 0 && party.every((member) => member.hp <= 0);
}

function isFleeRequest(fields: Fields): boolean {
  return (
    fields.flee === true ||
    fields.action === "flee" ||
    fields.mode === "flee" ||
    fields.command === "flee"
  );
}

function stepInterval(value: number): number {
  if (!Number.isInteger(value) || value < 0) {
    throw new Error(`假游戏的遇敌步数必须是正整数或 0，实际是 ${String(value)}`);
  }
  return value;
}

/** mulberry32: small, deterministic, and enough for weighted encounter picks. */
export function seededRandom(seed: number): () => number {
  if (!Number.isInteger(seed))
    throw new Error(`假游戏的遇敌种子必须是整数，实际是 ${String(seed)}`);
  let current = seed >>> 0;
  return () => {
    current = (current + 0x6d2b79f5) | 0;
    let value = current;
    value = Math.imul(value ^ (value >>> 15), value | 1);
    value ^= value + Math.imul(value ^ (value >>> 7), value | 61);
    return ((value ^ (value >>> 14)) >>> 0) / 4294967296;
  };
}

function keysField(value: unknown): string[] {
  if (!Array.isArray(value)) throw new Error("假游戏的战斗键不是按键名数组");
  return value.map((item, index) => {
    if (typeof item !== "string") throw new Error(`假游戏的战斗键[${index}] 不是按键名`);
    return item.split(":")[0] ?? item;
  });
}
