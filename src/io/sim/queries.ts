/**
 * Read-only queries of the offline fake game (docs/migration-plan.md §2 principle 1, §4 and
 * §6 M4). Party, bag, bestiary, treasure flags, achievements and encounters come from the one
 * game state; static tables (monsters, magic, items, encounter rows) come from data/query.
 * Everything is deterministic: encounter rows stay in the data's order and the battle module
 * owns the only seeded choice.
 *
 * Missing static sections are reported as "not read" (null) rather than as progress. Menus,
 * shops, save UI and the naming box are answered in menus.ts.
 */

import {
  encountersForMap,
  flagKey,
  moveStateOfWorldMode,
  itemById,
  monsterById,
  monsterRewardById,
  type EncounterRow,
  type GameItemDetails,
  type FlagGraph,
  type MonsterRow,
} from "../../data/index.ts";
import type { EncounterParty, PartyAbility } from "../replies/index.ts";
import type { Reply } from "../types.ts";
import type { BattleStats, SimBattle } from "./battle.ts";
import type { SimStory } from "./story.ts";
import { sceneState } from "./field.ts";
import type { GameRepository } from "./repository.ts";
import type { GameState } from "./state.ts";
import type { GameStateSnapshot } from "./types.ts";
import { travelMode } from "./vehicles.ts";

const ZERO_STATS: BattleStats = { battles: 0, wins: 0, escapes: 0, kills: 0 };
const SCENARIO_FLAG_BANKS = ["ScenarioFlag1", "ScenarioFlag2", "ScenarioFlag3", "ScenarioFlag4"];
const SCENARIO_FLAG_BANK_WIDTH = 512;
const SCENARIO_VARIABLE_BANKS = [
  "ScenarioVariable",
  "AreaLocalVariable",
  "MapLocalVariable",
  "ScriptLocalVariable",
];
const SCENARIO_VARIABLE_BANK_WIDTH = 256;

/** Match bridge 0.14.11: every slot is present, including unset flags and zero variables. */
export function scenarioFlagsReply(state: GameState, graph: FlagGraph | null = null): Reply {
  const snapshot = state.snapshot();
  const storedFlags = new Map(snapshot.flags.map((flag) => [`${flag.kind}[${flag.index}]`, flag]));
  const flags: Record<string, number> = {};
  const banks: Record<string, number[]> = {};
  for (const kind of SCENARIO_FLAG_BANKS) {
    const setIndices: number[] = [];
    for (let index = 0; index < SCENARIO_FLAG_BANK_WIDTH; index += 1) {
      const key = `${kind}[${index}]`;
      const value = storedFlags.get(key)?.value === 1 ? 1 : 0;
      flags[key] = value;
      if (value === 1) setIndices.push(index);
    }
    banks[kind] = setIndices;
  }
  // Self-written fixtures may use extra flag banks; graph writes make their unset slots visible.
  for (const node of graph?.nodes ?? []) {
    for (const write of node.writes) {
      const key = flagKey(write.flag, write.index);
      flags[key] ??= storedFlags.get(key)?.value === 1 ? 1 : 0;
    }
  }
  const storedVariables = new Map(
    snapshot.variables.map((variable) => [`${variable.kind}[${variable.index}]`, variable.value]),
  );
  const variables: Record<string, number> = {};
  for (const kind of SCENARIO_VARIABLE_BANKS) {
    for (let index = 0; index < SCENARIO_VARIABLE_BANK_WIDTH; index += 1) {
      const key = `${kind}[${index}]`;
      variables[key] = storedVariables.get(key) ?? 0;
    }
  }
  return {
    ok: true,
    scenarioflags: {
      ready: true,
      flags,
      banks,
      variables,
      total: Object.keys(flags).length,
      variableTotal: Object.keys(variables).length,
    },
  };
}

export function sampleReply(
  state: GameState,
  repository: GameRepository,
  battle: SimBattle | null = null,
  story: SimStory | null = null,
): Reply {
  const snapshot = state.snapshot();
  const map = repository.map(snapshot.position.mapId);
  const stats = battle?.stats() ?? ZERO_STATS;
  const data = repository.gameData();
  const choice = story?.currentChoice() ?? null;
  const dialog =
    choice?.question === null || choice?.question === undefined
      ? snapshot.dialog
      : { open: true, playing: false, speaker: null, lines: choice.question };
  return {
    ok: true,
    sample: {
      scene: { name: "Field", state: sceneState(snapshot.scene) },
      user: {
        mapId: snapshot.position.mapId,
        areaId: map?.areaId ?? null,
        // Same as the bridge's `sample.user.area`: the map's message key, not its area id.
        area: map?.titleKey ?? null,
        areaType: areaTypeNumber(map?.areaType ?? null),
        areaText: map?.areaName ?? null,
        locationText: null,
        gil: snapshot.money,
        wins: stats.wins,
        escapes: stats.escapes,
        chests: snapshot.openedChests.length,
        saves: snapshot.saves,
      },
      field: {
        cell: [...snapshot.position.cell],
        moveState: moveStateOfWorldMode(travelMode(snapshot)),
      },
      party: snapshot.party.map((member) => ({
        id: member.characterId ?? null,
        name: member.name,
        job: member.jobId ?? null,
        jobName: member.job,
        lv: member.level,
        hp: member.hp,
        maxHp: member.maxHp,
        mp: member.mp,
        maxMp: member.maxMp,
        status: [...member.statuses],
        abilities: member.skills.map((skill) => abilityOf(data, skill)),
      })),
      dialog,
      choice:
        choice === null
          ? null
          : {
              select: {
                open: true,
                options: [...choice.options],
                labels: [...choice.options],
                cursor: choice.cursor,
              },
              multiple: null,
            },
      battle: battle?.sampleBattle() ?? null,
      timer: timerOf(snapshot),
      gameover: gameoverOf(snapshot) ?? null,
    },
  };
}

function timerOf(snapshot: GameStateSnapshot): Record<string, unknown> | null {
  let nearest: GameStateSnapshot["timers"][number] | null = null;
  for (const timer of snapshot.timers) {
    if (nearest === null || timer.remainingMs < nearest.remainingMs) nearest = timer;
  }
  if (nearest === null) return null;
  return { active: true, seconds: Math.max(0, nearest.remainingMs / 1000), paused: false };
}

export function itemsReply(state: GameState, repository: GameRepository): Reply {
  const data = repository.gameData();
  const normal: Record<string, unknown>[] = [];
  const important: Record<string, unknown>[] = [];
  for (const stack of state.snapshot().items) {
    const found = itemById(data, stack.itemId);
    const item = found.value;
    const row = { name: item === undefined ? null : itemName(item), count: stack.count };
    if (item !== undefined && (item.kind === "other" || item.kind === "gil")) important.push(row);
    else normal.push(row);
  }
  return { ok: true, items: { normal, important } };
}

export function encountersReply(state: GameState, repository: GameRepository): Reply {
  const snapshot = state.snapshot();
  const parties = encounterParties(snapshot, repository);
  const seen = new Set<number>();
  const groups: EncounterParty[] = [];
  const setIds: number[] = [];
  for (const party of parties) {
    const groupId = party.id;
    if (groupId === null || seen.has(groupId)) continue;
    seen.add(groupId);
    groups.push(party);
    setIds.push(groupId);
  }
  const first = parties[0];
  return {
    ok: true,
    encounters: {
      monsterSet: first?.id ?? null,
      parties,
      region: null,
      regions: [],
      enabled: snapshot.scene === "free",
      vehicle:
        snapshot.vehicle === null
          ? null
          : {
              id: snapshot.vehicle.transportationId ?? 0,
              encounter:
                repository.vehicleEncounter(snapshot.vehicle.transportationId ?? 0) ??
                snapshot.vehicle.kind === "ship",
            },
      map: {
        scope: "map",
        grids: [],
        parties: groups,
        debug: { setIds },
        error: null,
      },
    },
  };
}

export function bestiaryReply(repository: GameRepository): Reply {
  const rows = repository
    .gameData()
    .monsters.filter((monster) => monster.bookId !== null)
    .slice()
    .sort((left, right) => (left.bookId ?? 0) - (right.bookId ?? 0) || left.id - right.id);
  return {
    ok: true,
    bestiary: rows.map((monster) => ({
      id: monster.id,
      monster: monster.id,
      name: monster.name,
      scenario: null,
      display: null,
      habitat: null,
      group: monster.bookId,
      groupType: null,
    })),
  };
}

export function achievementsReply(
  state: GameState,
  repository: GameRepository,
  battle: SimBattle | null = null,
): Reply {
  const snapshot = state.snapshot();
  const stats = battle?.stats() ?? ZERO_STATS;
  const books = bestiaryBooks(repository);
  return {
    ok: true,
    achievements: {
      defs: [],
      account: null,
      save: {
        playTime: Math.floor(snapshot.clockMs / 1000),
        saveCount: snapshot.saves,
        gil: snapshot.money,
        totalGil: snapshot.money,
        kills: stats.kills,
        battles: stats.battles,
        chests: snapshot.openedChests.length,
        openChestCount: snapshot.openedChests.length,
        hiddenItems: null,
        treasure: null,
        members: snapshot.party.map((member) => ({
          id: null,
          name: member.name,
          level: member.level,
          jobs: [],
        })),
        releasedJobs: null,
        flags: null,
      },
      bestiary: {
        entries: books.map((book) => ({
          number: book.book,
          name: book.name,
          registered: snapshot.bestiary.includes(book.book),
          areas: [],
        })),
        areas: {},
      },
    },
  };
}

export function treasureFlagsReply(state: GameState, repository: GameRepository): Reply {
  const snapshot = state.snapshot();
  const data = repository.gameData();
  const opened = new Set<number>();
  for (const chest of snapshot.openedChests) opened.add(chest.flagId);
  const flags: Record<string, boolean> = {};
  for (const flag of knownTreasureFlags(data.chests, data.hiddenItems)) {
    flags[String(flag)] = opened.has(flag);
  }
  for (const flag of opened) flags[String(flag)] = true;
  return {
    ok: true,
    treasureflags: { ready: true, flags, total: Object.keys(flags).length },
  };
}

export function blueMagicReply(state: GameState, repository: GameRepository): Reply {
  const data = repository.gameData();
  const blue = data.magic.filter((row) => isBlueMagic(row.school));
  const learnedNames = new Set(state.snapshot().party.flatMap((member) => member.skills));
  return {
    ok: true,
    bluemagic: {
      learned: blue
        .filter((row) => row.name !== null && learnedNames.has(row.name))
        .map((row) => ({ id: row.id, name: row.name })),
      all: blue.map((row) => ({ id: row.id, name: row.name, learnedBy: null })),
    },
  };
}

export function monstersReply(repository: GameRepository): Reply {
  const data = repository.gameData();
  return {
    ok: true,
    monsters: data.monsters.map((monster) => ({
      number: monster.bookId,
      monster: monster.id,
      name: monster.name,
      lv: monster.level,
      hp: monster.hp,
      mp: monster.mp,
      exp: monsterRewardById(data, monster.id).value?.exp ?? null,
      gil: monsterRewardById(data, monster.id).value?.gil ?? null,
      boss: monster.boss,
      species: null,
      resistanceAttribute: null,
      resistanceCondition: null,
      attributes: monsterAttributes(monster),
      conditions: [...monster.statusImmune],
      drops: monster.drops.map((drop) => drop.name ?? itemNameById(data, drop.itemId)),
      steals: monster.steal.map((drop) => drop.name ?? itemNameById(data, drop.itemId)),
    })),
  };
}

export function configReply(state: GameState): Reply {
  return {
    ok: true,
    config: {
      isKeepAutoBattle: false,
      battleModeIndex: 0,
      battleMode: "wait",
      battleSpeedIndex: 0,
      battleMessageSpeedIndex: 0,
      messageSpeed: 0,
      isAutoDash: 0,
      reequipIndex: 0,
      isCursorMemory: true,
      battleModeButton: 0,
      battleModeButtonName: "Wait",
      battleAuto: state.snapshot().scene === "battle" ? false : null,
    },
  };
}

export function gameoverReply(state: GameState): Reply {
  const open = gameoverOf(state.snapshot());
  return {
    ok: true,
    gameover: open ?? { open: false, prompt: null, cursor: null, autosave: null },
  };
}

function encounterParties(
  snapshot: GameStateSnapshot,
  repository: GameRepository,
): EncounterParty[] {
  const data = repository.gameData();
  return encountersForMap(data, snapshot.position.mapId).values.map((row) =>
    encounterParty(data, row),
  );
}

function encounterParty(
  data: ReturnType<GameRepository["gameData"]>,
  row: EncounterRow,
): EncounterParty {
  return {
    id: row.groupId,
    rate: row.weight ?? 0,
    notEscape: false,
    monsters: row.monsterIds.map((monsterId) => {
      const found = monsterById(data, monsterId);
      return {
        name: found.value?.name ?? null,
        book: found.value?.bookId ?? null,
      };
    }),
  };
}

function abilityOf(data: ReturnType<GameRepository["gameData"]>, name: string): PartyAbility {
  const spell = data.magic.find((row) => row.name === name);
  return { name, type: null, mp: spell?.mp ?? null };
}

function itemName(item: GameItemDetails): string | null {
  return item.names.zhc ?? item.names.en ?? item.names.ja ?? null;
}

function itemNameById(
  data: ReturnType<GameRepository["gameData"]>,
  itemId: number | null,
): string | null {
  if (itemId === null) return null;
  const found = itemById(data, itemId);
  return found.value === undefined ? null : itemName(found.value);
}

function monsterAttributes(monster: MonsterRow): Record<string, unknown>[] {
  const out: Record<string, unknown>[] = [];
  for (const name of monster.weak) out.push({ id: null, name, type: 1 });
  for (const name of monster.nullify) out.push({ id: null, name, type: 3 });
  for (const name of monster.absorb) out.push({ id: null, name, type: 4 });
  return out;
}

function bestiaryBooks(
  repository: GameRepository,
): { readonly book: number; readonly name: string | null }[] {
  const books = new Map<number, string | null>();
  for (const monster of repository.gameData().monsters) {
    if (monster.bookId === null) continue;
    if (!books.has(monster.bookId)) books.set(monster.bookId, monster.name);
  }
  return [...books.entries()]
    .map(([book, name]) => ({ book, name }))
    .sort((left, right) => left.book - right.book);
}

function knownTreasureFlags(
  chests: ReturnType<GameRepository["gameData"]>["chests"],
  hiddenItems: ReturnType<GameRepository["gameData"]>["hiddenItems"],
): number[] {
  const flags = new Set<number>();
  for (const chest of chests) if (chest.flagId !== null) flags.add(chest.flagId);
  for (const item of hiddenItems) if (item.flagId !== null) flags.add(item.flagId);
  return [...flags].sort((left, right) => left - right);
}

function isBlueMagic(school: string | null): boolean {
  return school !== null && /blue|青/iu.test(school);
}

function gameoverOf(snapshot: GameStateSnapshot): Record<string, unknown> | null {
  if (snapshot.scene !== "gameOver") return null;
  return { open: true, prompt: "to-title", cursor: 0, autosave: null };
}

function areaTypeNumber(value: string | null): number | null {
  if (value === null) return null;
  const parsed = Number(value);
  return Number.isFinite(parsed) ? parsed : null;
}
