/**
 * Grind targets, progress and the per-monster bestiary budget (docs/game-split.md §1
 * `bestiaryDeferBattles`/`bestiaryMissableMinutes`, §3.3 `bestiaryBudget/refreshBudget/
 * budgetCheck`, §4 `skills/grind/targets` and §5 task I). The target is a discriminated union of
 * a bestiary monster id, a blue-magic content id, a battle count, a level or a gil amount; the
 * caller resolves plan ids to these.
 *
 * Two live lessons shape the checks:
 * - 11-12: blue magic is judged by `bluemagic.learned`, never by `all`. `all` is every spell in
 *   the game and made the old loop believe it had learned everything.
 * - 11-12: a target with no number must not finish at zero battles just because the book looks
 *   complete. Every battle line below is explicit, and a missing read is `unknown`, not done.
 * - The target area is checked against data's encounter rows before the first step: an
 *   unreachable monster is reported instead of wasting the whole budget.
 */

import {
  encountersForArea,
  encountersForMap,
  monsterById,
  type EncounterRow,
  type GameData,
  type MonsterRow,
} from "../../data/index.ts";
import { createGameClient, type GameIO } from "../../io/index.ts";
import type { GrindSnapshot } from "./state.ts";

export type GrindTarget =
  | { readonly kind: "bestiary"; readonly monsterIds: readonly number[] }
  | { readonly kind: "blueMagic"; readonly magicIds: readonly number[] }
  | { readonly kind: "battles"; readonly count: number }
  | { readonly kind: "level"; readonly level: number }
  | { readonly kind: "gil"; readonly amount: number };

export interface BestiaryTargetProgress {
  readonly registered: number;
  readonly total: number;
  readonly missingBookIds: readonly number[];
  readonly missing: readonly {
    readonly bookId: number;
    readonly name: string;
  }[];
}

export interface BlueMagicTargetProgress {
  readonly learned: number;
  readonly total: number;
  readonly missingMagicIds: readonly number[];
  readonly missing: readonly {
    readonly magicId: number;
    readonly name: string;
  }[];
}

export interface CountTargetProgress {
  readonly current: number;
  readonly target: number;
}

export interface ValueTargetProgress {
  readonly current: number | null;
  readonly target: number;
}

export interface TargetProgress {
  readonly bestiary: BestiaryTargetProgress | null;
  readonly blueMagic: BlueMagicTargetProgress | null;
  readonly battles: CountTargetProgress | null;
  readonly level: ValueTargetProgress | null;
  readonly gil: ValueTargetProgress | null;
  readonly done: boolean;
  /** A monotonic number for "did this battle make any progress". */
  readonly score: number;
}

export type ProgressStage = "bestiary" | "blueMagic" | "level" | "gil" | "data";

export type ProgressRead =
  | { readonly kind: "ok"; readonly progress: TargetProgress }
  | {
      readonly kind: "unknown";
      readonly stage: ProgressStage;
      readonly detail: string;
    };

function errorText(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

/** The book rows behind the target monster ids; a missing id is a data gap, not a target. */
function bestiaryBooks(
  data: GameData,
  monsterIds: readonly number[],
): { readonly books: ReadonlyMap<number, string> } | { readonly error: string } {
  const books = new Map<number, string>();
  for (const monsterId of monsterIds) {
    const found = monsterById(data, monsterId);
    const monster = found.value;
    if (monster === undefined) {
      return { error: found.reason ?? `没有怪物 ${monsterId} 的数据` };
    }
    if (monster.bookId === null) {
      return {
        error: `怪物 ${monsterId}「${monster.name ?? ""}」没有图鉴编号,不能按图鉴判断`,
      };
    }
    books.set(monster.bookId, monster.name ?? `图鉴 ${monster.bookId}`);
  }
  return { books };
}

function blueMagicNames(
  data: GameData,
  magicIds: readonly number[],
): { readonly names: ReadonlyMap<number, string> } | { readonly error: string } {
  const names = new Map<number, string>();
  for (const magicId of magicIds) {
    const row = data.magic.find((magic) => magic.id === magicId);
    if (row === undefined) return { error: `没有魔法 ${magicId} 的数据` };
    names.set(magicId, row.name ?? `魔法 ${magicId}`);
  }
  return { names };
}

function countBestiary(
  books: ReadonlyMap<number, string>,
  registered: ReadonlySet<number>,
): BestiaryTargetProgress {
  const missing = [...books.entries()]
    .filter(([bookId]) => !registered.has(bookId))
    .map(([bookId, name]) => ({ bookId, name }));
  return {
    registered: books.size - missing.length,
    total: books.size,
    missingBookIds: missing.map((item) => item.bookId),
    missing,
  };
}

function countBlueMagic(
  names: ReadonlyMap<number, string>,
  learnedIds: ReadonlySet<number>,
  learnedNames: ReadonlySet<string>,
): BlueMagicTargetProgress {
  const missing = [...names.entries()]
    .filter(([id, name]) => !learnedIds.has(id) && !learnedNames.has(name))
    .map(([magicId, name]) => ({ magicId, name }));
  return {
    learned: names.size - missing.length,
    total: names.size,
    missingMagicIds: missing.map((item) => item.magicId),
    missing,
  };
}

function doneOf(parts: {
  bestiary: BestiaryTargetProgress | null;
  blueMagic: BlueMagicTargetProgress | null;
  battles: CountTargetProgress | null;
  level: ValueTargetProgress | null;
  gil: ValueTargetProgress | null;
}): boolean {
  if (parts.bestiary !== null && parts.bestiary.missingBookIds.length > 0) return false;
  if (parts.blueMagic !== null && parts.blueMagic.missingMagicIds.length > 0) return false;
  if (parts.battles !== null && parts.battles.current < parts.battles.target) return false;
  if (
    parts.level !== null &&
    (parts.level.current === null || parts.level.current < parts.level.target)
  ) {
    return false;
  }
  if (parts.gil !== null && (parts.gil.current === null || parts.gil.current < parts.gil.target)) {
    return false;
  }
  return true;
}

/**
 * Read the progress the targets need. `battles` is this grind call's count (the plan's `battles`
 * means battles fought here, not the save's lifetime wins). Bestiary and blue magic come from
 * the save's own reads; gil and level come from the same snapshot the loop already has.
 */
export async function readProgress(
  io: GameIO,
  targets: readonly GrindTarget[],
  data: GameData,
  snapshot: GrindSnapshot,
  battles: number,
): Promise<ProgressRead> {
  const client = createGameClient(io);
  const bestiaryTarget = targets.find(
    (target): target is Extract<GrindTarget, { kind: "bestiary" }> => target.kind === "bestiary",
  );
  const blueTarget = targets.find(
    (target): target is Extract<GrindTarget, { kind: "blueMagic" }> => target.kind === "blueMagic",
  );
  const levelTarget = targets.find(
    (target): target is Extract<GrindTarget, { kind: "level" }> => target.kind === "level",
  );
  const gilTarget = targets.find(
    (target): target is Extract<GrindTarget, { kind: "gil" }> => target.kind === "gil",
  );
  const battlesTarget = targets.find(
    (target): target is Extract<GrindTarget, { kind: "battles" }> => target.kind === "battles",
  );

  let bestiary: BestiaryTargetProgress | null = null;
  if (bestiaryTarget !== undefined) {
    const books = bestiaryBooks(data, bestiaryTarget.monsterIds);
    if ("error" in books) return { kind: "unknown", stage: "data", detail: books.error };
    let registered: ReadonlySet<number>;
    try {
      const achievements = await client.achievements();
      if (achievements.bestiary === null) {
        return {
          kind: "unknown",
          stage: "bestiary",
          detail: "成就回复里没有本档图鉴,不能判断目标怪登记了没有",
        };
      }
      registered = new Set(
        achievements.bestiary.entries
          .filter((entry) => entry.registered === true && entry.number !== null)
          .map((entry) => entry.number ?? -1),
      );
    } catch (error) {
      return {
        kind: "unknown",
        stage: "bestiary",
        detail: `读本档图鉴失败:${errorText(error)}`,
      };
    }
    bestiary = countBestiary(books.books, registered);
  }

  let blueMagic: BlueMagicTargetProgress | null = null;
  if (blueTarget !== undefined) {
    const names = blueMagicNames(data, blueTarget.magicIds);
    if ("error" in names) return { kind: "unknown", stage: "data", detail: names.error };
    let learnedIds: ReadonlySet<number>;
    let learnedNames: ReadonlySet<string>;
    try {
      const blue = await client.bluemagic();
      // 11-12: only `learned` answers "does the party know this?"; `all` is the whole game list.
      if (blue.learned === null) {
        return {
          kind: "unknown",
          stage: "blueMagic",
          detail: "青魔法回复里读不到已学会列表(learned 是 null),不能判断学没学会",
        };
      }
      learnedIds = new Set(
        blue.learned.map((row) => row.id).filter((id): id is number => id !== null),
      );
      learnedNames = new Set(
        blue.learned
          .map((row) => row.name)
          .filter((name): name is string => name !== null && name !== ""),
      );
    } catch (error) {
      return {
        kind: "unknown",
        stage: "blueMagic",
        detail: `读青魔法失败:${errorText(error)}`,
      };
    }
    blueMagic = countBlueMagic(names.names, learnedIds, learnedNames);
  }

  let level: ValueTargetProgress | null = null;
  if (levelTarget !== undefined) {
    if (snapshot.minLevel === null) {
      return {
        kind: "unknown",
        stage: "level",
        detail: "队伍回复里读不到等级,不能判断成长目标达没达成",
      };
    }
    level = { current: snapshot.minLevel, target: levelTarget.level };
  }

  let gil: ValueTargetProgress | null = null;
  if (gilTarget !== undefined) {
    if (snapshot.gil === null) {
      return {
        kind: "unknown",
        stage: "gil",
        detail: "队伍回复里读不到钱,不能判断攒钱目标",
      };
    }
    gil = { current: snapshot.gil, target: gilTarget.amount };
  }

  const battlesProgress: CountTargetProgress | null =
    battlesTarget === undefined ? null : { current: battles, target: battlesTarget.count };
  const done = doneOf({
    bestiary,
    blueMagic,
    battles: battlesProgress,
    level,
    gil,
  });
  let score = 0;
  if (bestiary !== null) score += bestiary.registered;
  if (blueMagic !== null) score += blueMagic.learned;
  if (battlesProgress !== null) score += battlesProgress.current;
  if (level !== null && level.current !== null) score += level.current;
  if (gil !== null && gil.current !== null) score += gil.current;
  return {
    kind: "ok",
    progress: {
      bestiary,
      blueMagic,
      battles: battlesProgress,
      level,
      gil,
      done,
      score,
    },
  };
}

export interface AreaEncounters {
  readonly mapId: number;
  readonly areaId: number | null;
  readonly rows: readonly EncounterRow[];
  readonly monsterIds: ReadonlySet<number>;
}

export type Availability =
  | { readonly kind: "ok"; readonly area: AreaEncounters }
  | {
      readonly kind: "not-in-area";
      readonly bestiary: readonly string[];
      readonly blueMagic: readonly string[];
      readonly detail: string;
    }
  | { readonly kind: "no-encounters"; readonly detail: string }
  | { readonly kind: "unknown"; readonly detail: string };

function areaRows(data: GameData, mapId: number, areaId: number | null): AreaEncounters {
  // A map's own rows are the live table (map 205: 65% for book 10). The area-wide table is
  // shared by many maps (area 8 has 140 duplicate rows) and made the same monster look 2%.
  const onMap = encountersForMap(data, mapId);
  const mapOnly = onMap.values.filter((row) => row.mapId === mapId);
  const list =
    mapOnly.length > 0
      ? { values: mapOnly }
      : areaId === null
        ? onMap
        : encountersForArea(data, areaId);
  const monsterIds = new Set<number>();
  for (const row of list.values) {
    if ((row.weight ?? 0) <= 0) continue;
    for (const monsterId of row.monsterIds) monsterIds.add(monsterId);
  }
  return { mapId, areaId, rows: list.values, monsterIds };
}

/**
 * Can this area meet every target? Bestiary ids and blue-magic learning monsters must appear in
 * the data's encounter rows; no rows at all cannot fight anything. Data that cannot be resolved
 * is `unknown`, never "not in the area" (§7 item 8).
 */
export function availability(
  data: GameData,
  mapId: number,
  areaId: number | null,
  targets: readonly GrindTarget[],
): Availability {
  const area = areaRows(data, mapId, areaId);
  if (area.rows.length === 0 || area.monsterIds.size === 0) {
    const where = areaId === null ? `地图 ${mapId}` : `区域 ${areaId}`;
    return {
      kind: "no-encounters",
      detail: `数据里${where}没有有效的遇敌组,刷不出战斗`,
    };
  }
  const missingBestiary: string[] = [];
  const missingBlue: string[] = [];
  for (const target of targets) {
    if (target.kind === "bestiary") {
      for (const monsterId of target.monsterIds) {
        const found = monsterById(data, monsterId);
        if (found.value === undefined) {
          return {
            kind: "unknown",
            detail: found.reason ?? `没有怪物 ${monsterId} 的数据`,
          };
        }
        if (!area.monsterIds.has(monsterId)) {
          missingBestiary.push(`${monsterId}「${found.value.name ?? ""}」`);
        }
      }
      continue;
    }
    if (target.kind !== "blueMagic") continue;
    for (const magicId of target.magicIds) {
      const magic = data.magic.find((row) => row.id === magicId);
      if (magic === undefined) {
        return { kind: "unknown", detail: `没有魔法 ${magicId} 的数据` };
      }
      const canLearn = [...area.monsterIds].some((monsterId) => {
        const found = monsterById(data, monsterId);
        return found.value !== undefined && hasBlueMagicMove(found.value, magicId);
      });
      if (!canLearn) missingBlue.push(`${magicId}「${magic.name ?? ""}」`);
    }
  }
  if (missingBestiary.length > 0 || missingBlue.length > 0) {
    const parts: string[] = [];
    if (missingBestiary.length > 0) parts.push(`图鉴怪 ${missingBestiary.join("、")}`);
    if (missingBlue.length > 0) parts.push(`青魔法 ${missingBlue.join("、")}`);
    return {
      kind: "not-in-area",
      bestiary: missingBestiary,
      blueMagic: missingBlue,
      detail: `目标不在这个区域的遇敌表里:${parts.join(";")};没有开刷`,
    };
  }
  return { kind: "ok", area };
}

function hasBlueMagicMove(monster: MonsterRow, magicId: number): boolean {
  return (monster.moves ?? []).some(
    (move) => move.abilityId === magicId && move.blueMagic === true,
  );
}

export interface BestiaryBudgetItem {
  readonly monsterId: number;
  readonly bookId: number;
  readonly name: string;
  readonly chance: number | null;
  readonly expectedBattles: number | null;
  readonly missable: boolean;
  readonly deferBattles: number | null;
  readonly missableBattles: number | null;
  readonly gaveUp: boolean;
  readonly gaveUpAt: number | null;
  readonly registered: boolean;
}

export interface BestiaryBudgetOptions {
  /** Task 68 default: a monster that appears later gets this many battles before deferring. */
  readonly deferBattles?: number;
  /** Task 68 default: a missable monster's grind stops after this many minutes. */
  readonly missableMinutes?: number;
  /** Monsters the caller knows are lost after a story point (profile data, not in data/). */
  readonly missableMonsterIds?: readonly number[];
}

export const DEFAULT_BESTIARY_DEFER_BATTLES = 15;
export const DEFAULT_BESTIARY_MISSABLE_MINUTES = 40;

function clampBudget(expected: number, low: number, high: number): number {
  return Math.max(low, Math.min(expected, Math.max(low, high)));
}

function chanceOf(monsterId: number, rows: readonly EncounterRow[]): number | null {
  let total = 0;
  let present = 0;
  for (const row of rows) {
    const weight = Math.max(0, row.weight ?? 0);
    if (weight === 0) continue;
    total += weight;
    if (row.monsterIds.includes(monsterId)) present += weight;
  }
  return total === 0 ? null : present / total;
}

/**
 * One budget per missing bestiary monster, from its share of the area's formation weights.
 * A missable monster gets a wider cap and also a wall-clock cap; an ordinary low-probability
 * monster is deferred after a bounded battle count instead of spending the whole grind on it.
 */
export function planBestiaryBudget(
  data: GameData,
  area: AreaEncounters,
  monsterIds: readonly number[],
  options: BestiaryBudgetOptions = {},
): readonly BestiaryBudgetItem[] {
  const deferMax = options.deferBattles ?? DEFAULT_BESTIARY_DEFER_BATTLES;
  const missableIds = new Set(options.missableMonsterIds ?? []);
  const items: BestiaryBudgetItem[] = [];
  for (const monsterId of monsterIds) {
    const found = monsterById(data, monsterId);
    const monster = found.value;
    if (monster === undefined || monster.bookId === null) continue;
    const chance = chanceOf(monsterId, area.rows);
    const expected = chance === null || chance <= 0 ? null : Math.max(1, Math.ceil(1 / chance));
    const missable = missableIds.has(monsterId);
    // Only a genuinely low-probability monster is deferred after a small battle budget. At 58%
    // (map 192's `恶魔蟹` Devil Crab) expected is 2 and the old clamp gave up after 3 battles, which missed
    // it three times and stopped the chapter; let the station's minutes budget decide instead.
    // An explicit `deferBattles` keeps the old test/CLI meaning.
    const lowChance = chance !== null && chance < 0.4;
    const canDefer = options.deferBattles !== undefined || lowChance;
    const deferBattles =
      !missable && expected !== null && canDefer ? clampBudget(expected, 3, deferMax) : null;
    const missableBattles =
      missable && expected !== null ? Math.max(5 * expected, Math.max(3, deferMax)) : null;
    items.push({
      monsterId,
      bookId: monster.bookId,
      name: monster.name ?? `图鉴 ${monster.bookId}`,
      chance,
      expectedBattles: expected,
      missable,
      deferBattles,
      missableBattles,
      gaveUp: false,
      gaveUpAt: null,
      registered: false,
    });
  }
  return items;
}

/** Copy the budget with this read's registered set applied; returns the updated items. */
export function refreshBestiaryBudget(
  budget: readonly BestiaryBudgetItem[],
  progress: BestiaryTargetProgress | null,
): BestiaryBudgetItem[] {
  if (progress === null) return budget.map((item) => ({ ...item }));
  const missing = new Set(progress.missingBookIds);
  return budget.map((item) => ({
    ...item,
    registered: !missing.has(item.bookId),
  }));
}

export type BestiaryBudgetStop =
  | { readonly kind: "deferred"; readonly detail: string }
  | { readonly kind: "missable"; readonly detail: string };

function percentText(chance: number | null): string {
  return chance === null ? "?" : `${Math.round(chance * 100)}%`;
}

function deferredDetail(items: readonly BestiaryBudgetItem[]): string {
  return items
    .map(
      (item) =>
        `${item.name}:低概率(${percentText(item.chance)}),刷了 ${item.gaveUpAt ?? 0} 场没遇到;` +
        "以后还会出现,留到以后补",
    )
    .join(";");
}

function missableDetail(items: readonly BestiaryBudgetItem[], battles: number): string {
  return items
    .map(
      (item) =>
        `${item.name}会错过,刷了 ${battles} 场(平均 ${item.expectedBattles ?? "?"} 场一次)还没遇到;` +
        "可能是数据有误,要接着刷就再调一次",
    )
    .join(";");
}

/**
 * After a progress refresh, stop when every remaining ordinary monster used its deferral budget
 * or a missable one hit either cap. `null` means keep grinding. Registered monsters are ignored;
 * a completely registered target is `done` before this is consulted.
 */
export function bestiaryBudgetStop(
  budget: readonly BestiaryBudgetItem[],
  battles: number,
  elapsedMinutes: number,
  options: BestiaryBudgetOptions = {},
): BestiaryBudgetStop | null {
  const missableMinutes = options.missableMinutes ?? DEFAULT_BESTIARY_MISSABLE_MINUTES;
  const pending = budget.map((item) => ({ ...item }));
  for (const item of pending) {
    if (!item.registered && !item.gaveUp && item.deferBattles !== null) {
      if (battles >= item.deferBattles) {
        item.gaveUp = true;
        item.gaveUpAt ??= battles;
      }
    }
  }
  const missed = pending.filter(
    (item) =>
      !item.registered &&
      !item.gaveUp &&
      item.missable &&
      ((item.missableBattles !== null && battles >= item.missableBattles) ||
        elapsedMinutes >= missableMinutes),
  );
  if (missed.length > 0) {
    return { kind: "missable", detail: missableDetail(missed, battles) };
  }
  const left = pending.filter((item) => !item.registered && !item.gaveUp);
  if (left.length > 0) return null;
  const deferred = pending.filter((item) => item.gaveUp && !item.registered);
  if (deferred.length > 0) {
    return { kind: "deferred", detail: deferredDetail(deferred) };
  }
  return null;
}
