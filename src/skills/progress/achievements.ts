/**
 * Achievement progress for the current save: the save layer of the design's two layers
 * (design §13.2). The Steam list is fixed; the per-save side comes from the bridge's
 * `achievements` query, read from the game's save data instead of AchievementManager.values,
 * which (like Steam) never goes backwards and is shared by every save. The typed reply comes
 * from `createGameClient` and the per-game list from <deps>/profiles (docs/migration-plan.md
 * §2 principle 6, §3, §6 M5). Migrated from the old engine/achievements.ts; the dated live-dump
 * comments are kept because they explain why a rule looks odd.
 */

import { createGameClient } from "../../io/index.ts";
import type {
  AchievementBestiary,
  AchievementBestiaryEntry,
  AchievementDefinition,
  AchievementSave,
  AchievementTreasure,
  Achievements,
  GameIO,
  MonsterInfo,
} from "../../io/index.ts";
import { byKey } from "../../shared/index.ts";
import { elementNames, formatMonsterDetails, monsterStatus } from "./bestiary.ts";
import type { AchievementInfo, GameProfile, OneTimePlace } from "./profiles/index.ts";

/**
 * TreasureBox.TreasureType: which rows are chests and which are hidden items. 10-27 live dump:
 * type 1 totals 225 (Steam's treasure_box_225), and the per-place opens add up to the game's
 * GetOpenChestCount (21) and GetOpenHiddenItemCount (5).
 */
export const TREASURE_KINDS = { chest: 1, hidden: 2 } as const;

export interface AchievementProgress {
  readonly api: string;
  readonly name: string;
  readonly description: string;
  readonly hidden: boolean;
  readonly typeName: string | null;
  readonly current: number | null;
  readonly target: number | null;
  readonly done: boolean;
  readonly steam: boolean | null;
  /** PictureBookComplete is account-wide, so the table says `全账号` next to its number. */
  readonly accountWide: boolean;
}

export interface AchievementViewRow {
  readonly name: string;
  readonly description: string;
  /** The save column, already formatted ("22 / 112 ✓", "读不到", "—"). */
  readonly save: string;
  readonly done: boolean;
  readonly steam: boolean | null;
}

export interface AchievementViewPlace {
  readonly name: string;
  readonly chests: string;
  readonly hidden: string;
  /** "已错过 2" or "限时:…", already formatted; "—" when nothing is lost or timed. */
  readonly lost: string;
  readonly done: boolean;
}

export interface AchievementBestiaryMonster {
  readonly label: string;
  readonly registered: boolean;
  /** "不可再获得", "限时:…", or null. */
  readonly status: string | null;
  readonly details: readonly string[];
}

export interface AchievementBestiaryPlace {
  readonly name: string;
  readonly count: string;
  /** This save's registered count, beside the account-wide count (task 45). */
  readonly save?: string;
  readonly done: boolean;
  readonly monsters: readonly AchievementBestiaryMonster[];
}

export type AchievementBestiaryView =
  | { readonly message: string }
  | {
      readonly header: string;
      readonly areas: readonly AchievementBestiaryPlace[];
    };

export type AchievementTreasureView =
  | { readonly message: string }
  | {
      readonly header: string;
      /** Whether the game has any hidden items: FF1/FF2 do not, so their hidden column is gone. */
      readonly hidden: boolean;
      /** Missed-chest sentence, absent when no chest is lost for good. */
      readonly warning?: string;
      readonly places: readonly AchievementViewPlace[];
    };

export interface AchievementView {
  readonly title: string;
  /** Normal saves have two lines: game time/saves, then this save vs Steam. */
  readonly summary: readonly string[];
  readonly rows: readonly AchievementViewRow[];
  readonly notes: readonly string[];
  readonly bestiary: AchievementBestiaryView;
  readonly treasure: AchievementTreasureView;
}

const STEAM_PLATFORM = 1; // AchievementManager.Platform.Steam
const ALL_ACHIEVEMENTS = "all_achievement";

/**
 * Read the current save's achievement master, account and save layers through the typed client.
 * A null master means the bridge has not loaded the definitions yet, so retry a few times before
 * handing the unreadable view to the caller (task 38).
 */
export async function readAchievements(io: GameIO): Promise<Achievements> {
  const client = createGameClient(io);
  let data = await client.achievements();
  for (let tries = 0; tries < 3 && data.defs === null; tries++) {
    await io.sleep(300);
    data = await client.achievements();
  }
  return data;
}

/**
 * An API name split into its stat and tier. Steam's tiered achievements share one stat row per
 * tier in the master: total_gil_100000 is the row total_gil with Value 100000 (10-27 live dump).
 */
function statOf(api: string): {
  readonly stat: string;
  readonly tier: number | null;
} {
  const match = /^(.*)_(\d+)$/.exec(api);
  const stat = match?.[1];
  const digits = match?.[2];
  return stat === undefined || digits === undefined
    ? { stat: api, tier: null }
    : { stat, tier: Number(digits) };
}

/**
 * The master's Steam row for one achievement of the Steam list. The master also holds a full set
 * of Google Play and iOS rows (195 in all), told apart only by PlatformType.
 */
function steamDefinition(
  defs: readonly AchievementDefinition[] | null,
  api: string,
): AchievementDefinition | undefined {
  if (defs === null) return undefined;
  const steam = defs.filter((definition) => definition.platform === STEAM_PLATFORM);
  const exact = steam.find((definition) => definition.api === api);
  if (exact !== undefined) return exact;
  const { stat, tier } = statOf(api);
  return steam.find((definition) => definition.api === stat && definition.value === tier);
}

/** The account entry for one achievement: by name, or by stat and target for a tier. */
function accountFor(data: Achievements, api: string) {
  if (data.account === null) return undefined;
  const exact = data.account.find((entry) => entry.api === api);
  if (exact !== undefined) return exact;
  const { stat, tier } = statOf(api);
  return data.account.find((entry) => entry.api === stat && entry.max === tier);
}

const UNREADABLE = "读不到";

interface SaveProgress {
  readonly current: number;
  readonly target: number | null;
  readonly accountWide?: boolean;
}

type SaveRule = (
  definition: AchievementDefinition,
  data: Achievements,
  api: string,
) => SaveProgress | null;

/** The master's Value; when it is 0 or missing, the number at the end of the Steam API name. */
function targetOf(definition: AchievementDefinition, api: string): number | null {
  if (definition.value !== null && definition.value !== 0) return definition.value;
  return statOf(api).tier;
}

function progress(current: number | null | undefined, target: number | null): SaveProgress | null {
  return current === undefined || current === null ? null : { current, target };
}

function memberLevel(
  definition: AchievementDefinition,
  data: Achievements,
  api: string,
): SaveProgress | null {
  const levels = (data.save?.members ?? [])
    .map((member) => member.level)
    .filter((level): level is number => level !== null);
  if (levels.length === 0) return null;
  return { current: Math.min(...levels), target: targetOf(definition, api) };
}

function jobMasters(
  definition: AchievementDefinition,
  data: Achievements,
  api: string,
): SaveProgress | null {
  const members = data.save?.members ?? [];
  if (members.length === 0) return null;
  const mastered = new Set<number>();
  for (const member of members) {
    for (const job of member.jobs) {
      if (job.mastered === true && job.id !== null) mastered.add(job.id);
    }
  }
  return { current: mastered.size, target: targetOf(definition, api) };
}

/** 10-27 live dump: the first bank holds the story flags (scenario_1–3 set, the rest clear). */
function scenario(definition: AchievementDefinition, data: Achievements): SaveProgress | null {
  const condition = definition.condition;
  const flags = data.save?.flags;
  if (condition === null || flags === undefined || flags === null) return null;
  const first = flags[String(condition)]?.[0];
  return first === undefined || first === null ? null : { current: first === 0 ? 0 : 1, target: 1 };
}

/** Opened and total boxes of one kind, over the places that pass the filter. */
function treasureCount(
  data: Achievements,
  kind: number,
  where: (row: AchievementTreasure) => boolean = () => true,
): { readonly open: number | null; readonly total: number } | null {
  const rows = (data.save?.treasure ?? []).filter((row) => row.type === kind && where(row));
  if (rows.length === 0) return null;
  const open = rows.some((row) => row.open === null)
    ? null
    : rows.reduce((sum, row) => sum + (row.open ?? 0), 0);
  return { open, total: rows.reduce((sum, row) => sum + (row.total ?? 0), 0) };
}

/** The master's Value is 1 ("all of them"), so the target is the hidden-item total. */
function hiddenItems(_definition: AchievementDefinition, data: Achievements): SaveProgress | null {
  return progress(
    data.save?.hiddenItems,
    treasureCount(data, TREASURE_KINDS.hidden)?.total ?? null,
  );
}

/** One place's treasure of one kind, for a profile's area goal (FF5: the sealed weapons). */
function areaGoal(data: Achievements, profile: GameProfile, api: string): SaveProgress | null {
  const goal = profile.areaGoals.find((item) => item.api === api);
  if (goal === undefined) return null;
  const count = treasureCount(data, TREASURE_KINDS[goal.kind], (row) => row.area === goal.area);
  return count === null ? null : progress(count.open, count.total);
}

function pictureBook(
  definition: AchievementDefinition,
  data: Achievements,
  api: string,
): SaveProgress | null {
  const result = progress(accountFor(data, api)?.current, targetOf(definition, api));
  return result === null ? null : { ...result, accountWide: true };
}

/**
 * The per-save rules, keyed by the master's Type name. Types outside this table are unreadable:
 * LearningBlueMagic (OwnedMagicList is not the learned list: 10-27 it held none of the party's
 * white or black magic), IdentificationSenarios (piano) and BaseBookComplete (places).
 */
const SAVE_RULES: Readonly<Record<string, SaveRule>> = {
  SlotTotalGil: (definition, data, api) => progress(data.save?.totalGil, targetOf(definition, api)),
  OwnedGil: (definition, data, api) => progress(data.save?.gil, targetOf(definition, api)),
  MonsterSubjugationCount: (definition, data, api) =>
    progress(data.save?.kills, targetOf(definition, api)),
  ChestComplete: (definition, data, api) => progress(data.save?.chests, targetOf(definition, api)),
  HiddenItems: hiddenItems,
  MemberLevel: memberLevel,
  JobMasters: jobMasters,
  Scenario: scenario,
  PictureBookComplete: pictureBook,
};

function makeRow(
  info: AchievementInfo,
  definition: AchievementDefinition | undefined,
  progressValue: SaveProgress | null,
  steam: boolean | null,
): AchievementProgress {
  const current = progressValue?.current ?? null;
  const target =
    progressValue?.target ?? (definition === undefined ? null : targetOf(definition, info.api));
  return {
    api: info.api,
    name: info.name,
    description: info.description,
    hidden: info.hidden,
    typeName: definition?.typeName ?? null,
    current,
    target,
    done: current !== null && target !== null && current >= target,
    steam,
    accountWide: progressValue?.accountWide ?? false,
  };
}

function achievementRow(
  info: AchievementInfo,
  data: Achievements,
  profile: GameProfile,
): AchievementProgress {
  const definition = steamDefinition(data.defs, info.api);
  const rule = definition?.typeName === null ? undefined : SAVE_RULES[definition?.typeName ?? ""];
  const goal = data.save === null ? null : areaGoal(data, profile, info.api);
  const progressValue =
    goal ??
    (definition === undefined || rule === undefined || data.save === null
      ? null
      : rule(definition, data, info.api));
  return makeRow(info, definition, progressValue, accountFor(data, info.api)?.achieved ?? null);
}

/**
 * all_achievement counts the other rows. Its own account flag is not used: 10-27 the account
 * list said achieved with current 0 and max 0, though the game never reported it to Steam.
 */
function allRow(
  info: AchievementInfo,
  others: readonly AchievementProgress[],
  data: Achievements,
): AchievementProgress {
  const definition = steamDefinition(data.defs, info.api);
  const done = others.filter((row) => row.done).length;
  const progressValue = data.save === null ? null : { current: done, target: others.length };
  const steam = data.account === null ? null : others.every((row) => row.steam === true);
  return makeRow(info, definition, progressValue, steam);
}

/** One row per Steam achievement of the profile, in the Steam page's order. */
export function progressRows(data: Achievements, profile: GameProfile): AchievementProgress[] {
  const achievements = profile.achievements;
  const others = achievements
    .filter((info) => info.api !== ALL_ACHIEVEMENTS)
    .map((info) => achievementRow(info, data, profile));
  return achievements.map((info) =>
    info.api === ALL_ACHIEVEMENTS
      ? allRow(info, others, data)
      : (others.find((row) => row.api === info.api) ?? achievementRow(info, data, profile)),
  );
}

export function formatNumber(value: number): string {
  return Math.trunc(value)
    .toString()
    .replace(/\B(?=(\d{3})+(?!\d))/g, ",");
}

function formatCount(value: number | null): string {
  return value === null ? "?" : formatNumber(value);
}

function formatPlayTime(seconds: number | null): string {
  if (seconds === null) return "?";
  const total = Math.max(0, Math.floor(seconds));
  const hours = Math.floor(total / 3600);
  const minutes = Math.floor((total % 3600) / 60);
  const rest = total % 60;
  return `${String(hours).padStart(2, "0")}:${String(minutes).padStart(2, "0")}:${String(rest).padStart(2, "0")}`;
}

function cell(value: string): string {
  return value.replace(/\r?\n/g, " ").replace(/\|/g, "\\|");
}

function saveCell(row: AchievementProgress): string {
  if (row.current === null) return UNREADABLE;
  if (row.typeName === "Scenario") return row.done ? "✓" : "未达成"; // a flag, not a count
  let text = `${formatNumber(row.current)} / ${formatCount(row.target)}`;
  if (row.done) text += " ✓";
  if (row.accountWide) text += "(全账号)";
  return text;
}

function treasureTotal(rows: readonly AchievementTreasure[], kind: number): number {
  return rows.filter((row) => row.type === kind).reduce((sum, row) => sum + (row.total ?? 0), 0);
}

function treasureOpen(
  rows: readonly AchievementTreasure[],
  kind: number,
  fallback: number | null,
): string {
  if (fallback !== null) return formatNumber(fallback);
  const selected = rows.filter((row) => row.type === kind);
  if (selected.some((row) => row.open === null)) return UNREADABLE;
  return formatNumber(selected.reduce((sum, row) => sum + (row.open ?? 0), 0));
}

function treasureCell(rows: readonly AchievementTreasure[], kind: number): string {
  const selected = rows.filter((row) => row.type === kind);
  const total = selected.reduce((sum, row) => sum + (row.total ?? 0), 0);
  if (total === 0) return "—";
  if (selected.some((row) => row.open === null)) return `${UNREADABLE} / ${formatNumber(total)}`;
  const open = selected.reduce((sum, row) => sum + (row.open ?? 0), 0);
  return `${formatNumber(open)} / ${formatNumber(total)}${open >= total ? " ✓" : ""}`;
}

function storyPassed(data: Achievements, api: string): boolean {
  const definition = steamDefinition(data.defs, api);
  return definition !== undefined && scenario(definition, data)?.current === 1;
}

interface Lost {
  readonly missed: number;
  /** A one-time place with boxes left and its deadline not yet behind us. */
  readonly until: string | null;
}

/** One one-time place's already-lost chests, for the incident log (task 45). */
export interface MissedTreasurePlace {
  readonly area: number;
  readonly place: string;
  readonly missed: number;
}

/** Per one-time place, how many of its chests are gone for good in this save. */
export function missedTreasureByArea(
  data: Achievements,
  profile: GameProfile,
): MissedTreasurePlace[] {
  const places = new Map(profile.oneTimePlaces.map((place) => [place.area, place]));
  const missed = new Map<number, { count: number; name: string }>();
  for (const row of data.save?.treasure ?? []) {
    if (row.type !== TREASURE_KINDS.chest || row.area === null) continue;
    const place = places.get(row.area);
    const left = (row.total ?? 0) - (row.open ?? 0);
    if (place === undefined || row.open === null || left <= 0) continue;
    if (place.past === undefined || !storyPassed(data, place.past)) continue;
    const known = missed.get(row.area);
    missed.set(row.area, {
      count: (known?.count ?? 0) + left,
      name: row.name !== null && row.name !== "" ? row.name : (known?.name ?? `地点 ${row.area}`),
    });
  }
  return [...missed.entries()]
    .filter(([, item]) => item.count > 0)
    .map(([area, item]) => ({ area, place: item.name, missed: item.count }));
}

/** The boxes of these rows that are gone for good, and the warning for the ones still open. */
function lostBoxes(
  rows: readonly AchievementTreasure[],
  data: Achievements,
  places: ReadonlyMap<number, OneTimePlace>,
): Lost {
  let missed = 0;
  let until: string | null = null;
  for (const row of rows) {
    const place = row.area === null ? undefined : places.get(row.area);
    const left = (row.total ?? 0) - (row.open ?? 0);
    if (place === undefined || row.open === null || left <= 0) continue;
    if (place.past !== undefined && storyPassed(data, place.past)) missed += left;
    else until ??= place.until;
  }
  return { missed, until };
}

function lostCell(
  rows: readonly AchievementTreasure[],
  data: Achievements,
  places: ReadonlyMap<number, OneTimePlace>,
): string {
  const { missed, until } = lostBoxes(rows, data, places);
  if (missed > 0) return `已错过 ${formatNumber(missed)}`;
  return until === null ? "—" : `限时:${until}`;
}

function placeName(row: AchievementTreasure): string {
  if (row.name !== null && row.name !== "") return row.name;
  return row.area === null ? "地点 ?" : `地点 ${row.area}`;
}

/**
 * Rows grouped by place name, in area order. One name can cover two areas with their own boxes
 * (10-27: `慕亚大森林` (Great Forest of Moore) is areas 79 and 86, 12 each, all counted in the 225), so they share a row.
 */
function byPlace(
  treasure: readonly AchievementTreasure[],
): Map<string, readonly AchievementTreasure[]> {
  const sorted = [...treasure].sort(
    (left, right) =>
      (left.area ?? Number.MAX_SAFE_INTEGER) - (right.area ?? Number.MAX_SAFE_INTEGER),
  );
  const places = new Map<string, readonly AchievementTreasure[]>();
  for (const row of sorted) {
    const name = placeName(row);
    places.set(name, [...(places.get(name) ?? []), row]);
  }
  return places;
}

function treasureView(data: Achievements, profile: GameProfile): AchievementTreasureView {
  const save = data.save;
  // The bridge writes the top-level totals on the title screen, when there is no save to read.
  const treasure = save?.treasure ?? data.treasure;
  if (treasure === null) {
    return { message: "桥插件还读不到按地点的宝箱数" };
  }
  const placesByArea = new Map(profile.oneTimePlaces.map((place) => [place.area, place]));
  // The profile names the hidden-item achievement explicitly; a profile without it has no
  // hidden-item column. Never guess from a name such as "get_hidden_job" or "all_hidden_summon".
  const hasHidden = profile.hiddenItemAchievement !== undefined;
  const chestTotal = treasureTotal(treasure, TREASURE_KINDS.chest);
  const hiddenTotal = treasureTotal(treasure, TREASURE_KINDS.hidden);
  const chests = `宝箱 ${treasureOpen(treasure, TREASURE_KINDS.chest, save?.chests ?? null)} / ${formatNumber(chestTotal)}`;
  const header = hasHidden
    ? `宝箱和隐藏道具(按地点) ${chests} · ` +
      `隐藏道具 ${treasureOpen(treasure, TREASURE_KINDS.hidden, save?.hiddenItems ?? null)} / ${formatNumber(hiddenTotal)}`
    : `宝箱(按地点) ${chests}`;
  const missedChests = lostBoxes(
    treasure.filter((row) => row.type === TREASURE_KINDS.chest),
    data,
    placesByArea,
  ).missed;
  // Name the 100% chest achievement from the profile, never from a hard-coded or guessed entry.
  const chestAchievement =
    profile.chestCompletionAchievement === undefined
      ? null
      : (profile.achievements.find((info) => info.api === profile.chestCompletionAchievement)
          ?.name ?? null);
  const warning =
    missedChests > 0
      ? chestAchievement === null
        ? `已错过 ${formatNumber(missedChests)} 个宝箱，这个存档拿不到宝箱全收集成就(100%)`
        : `已错过 ${formatNumber(missedChests)} 个宝箱，这个存档拿不到「${chestAchievement}」(100%)`
      : undefined;
  const places = [...byPlace(treasure)].map(([name, rows]) => ({
    name,
    chests: treasureCell(rows, TREASURE_KINDS.chest),
    hidden: treasureCell(rows, TREASURE_KINDS.hidden),
    lost: lostCell(rows, data, placesByArea),
    done: rows.every((row) => row.total !== null && row.open !== null && row.open >= row.total),
  }));
  return warning === undefined
    ? { header, hidden: hasHidden, places }
    : { header, hidden: hasHidden, warning, places };
}

/** The notes under the achievement table; empty when none of them applies. */
function achievementNotes(rows: readonly AchievementProgress[], save: AchievementSave): string[] {
  const notes: string[] = [];
  if (rows.some((row) => row.typeName === "MonsterSubjugationCount")) {
    notes.push(`击杀：本档 ${formatCount(save.kills)} 只;Steam 的击杀数是全账号累计的`);
  }
  if (rows.some((row) => row.typeName === "PictureBookComplete")) {
    notes.push("图鉴全账号共用，没有本档进度");
  }
  if (rows.some((row) => row.current === null)) {
    notes.push("桥插件还读不到这些成就的本档进度");
  }
  return notes;
}

/**
 * Area 0 has no Area row. 10-27 live dump: its monsters are the overworld's (goblin, killer bee,
 * nut eater, porcupine), so it is the world map.
 */
const WORLD_MAP_AREA = 0;

function habitatName(names: Readonly<Record<string, string | null>>, area: number): string {
  const known = names[String(area)];
  if (known !== null && known !== undefined && known !== "") return known;
  return area === WORLD_MAP_AREA ? "世界地图" : `地点 ${area}`;
}

export interface MonsterGuide {
  monsterNote(book: number): string;
}

function monsterLabel(entry: AchievementBestiaryEntry): string {
  const number = `No.${String(entry.number ?? 0).padStart(3, "0")}`;
  return entry.name !== null && entry.name !== "" ? `${number} ${entry.name}` : number;
}

/** One row per place name, with all entries and their details/status. */
function bestiaryView(
  data: Achievements,
  profile: GameProfile,
  monsters: readonly MonsterInfo[] | null,
  guide: MonsterGuide | null,
  saveBestiary: ReadonlySet<number> | null,
): AchievementBestiaryView {
  const bestiary: AchievementBestiary | null = data.bestiary;
  if (bestiary === null) return { message: "桥插件还读不到图鉴" };
  const infoByNumber = new Map<number, MonsterInfo>();
  for (const info of monsters ?? []) {
    if (info.number !== null) infoByNumber.set(info.number, info);
  }
  const names = elementNames(monsters ?? [], profile.elements);
  const statusByNumber = new Map<number, string | null>();
  for (const entry of bestiary.entries) {
    const number = entry.number ?? 0;
    statusByNumber.set(
      number,
      entry.registered === true
        ? null
        : monsterStatus(
            number,
            entry.areas,
            (api) => storyPassed(data, api),
            profile.bestiaryMissables,
          ),
    );
  }
  const missedTotal = bestiary.entries.filter(
    (entry) => statusByNumber.get(entry.number ?? 0) === "不可再获得",
  ).length;
  const registered = bestiary.entries.filter((entry) => entry.registered === true).length;
  const suffix = missedTotal > 0 ? ` · 这个存档已错过 ${formatNumber(missedTotal)} 只` : "";
  const header = `魔物图鉴(全账号共用) 已登记 ${formatNumber(registered)} / ${formatNumber(bestiary.entries.length)}${suffix}`;
  const places = new Map<
    string,
    { minArea: number; entries: Map<number, AchievementBestiaryEntry> }
  >();
  for (const entry of bestiary.entries) {
    const number = entry.number ?? 0;
    for (const area of entry.areas) {
      const name = habitatName(bestiary.areas, area);
      let place = places.get(name);
      if (place === undefined) {
        place = { minArea: area, entries: new Map() };
        places.set(name, place);
      } else {
        place.minArea = Math.min(place.minArea, area);
      }
      place.entries.set(number, entry);
    }
  }
  const areas = [...places.entries()]
    .sort((left, right) => left[1].minArea - right[1].minArea)
    .map(([name, place]) => {
      const entries = [...place.entries.values()].sort(
        (left, right) => (left.number ?? 0) - (right.number ?? 0),
      );
      const done = entries.filter((entry) => entry.registered === true).length;
      const monstersInPlace = entries.map((entry) => {
        const number = entry.number ?? 0;
        const status = statusByNumber.get(number) ?? null;
        const info = infoByNumber.get(number);
        const habitats = [...new Set(entry.areas.map((area) => habitatName(bestiary.areas, area)))];
        const guideNote = guide?.monsterNote(number) ?? null;
        return {
          label: monsterLabel(entry),
          registered: entry.registered === true,
          status,
          details:
            info === undefined
              ? []
              : formatMonsterDetails(info, habitats, guideNote, status, names),
        };
      });
      const missed = monstersInPlace.filter((monster) => monster.status === "不可再获得").length;
      const count =
        `${formatNumber(done)} / ${formatNumber(entries.length)}` +
        (done === entries.length ? " ✓" : "") +
        (missed > 0 ? ` · 已错过 ${formatNumber(missed)}` : "");
      const saveDone =
        saveBestiary === null
          ? undefined
          : `${formatNumber(entries.filter((entry) => saveBestiary.has(entry.number ?? 0)).length)} / ${formatNumber(entries.length)}`;
      return {
        name,
        count,
        ...(saveDone === undefined ? {} : { save: saveDone }),
        done: done === entries.length,
        monsters: monstersInPlace,
      };
    });
  return { header, areas };
}

/** The structured content behind `/ach` and the sidebar panel. */
export function achievementView(
  data: Achievements,
  profile: GameProfile,
  monsters: readonly MonsterInfo[] | null = null,
  guide: MonsterGuide | null = null,
  saveBestiary: ReadonlySet<number> | null = null,
): AchievementView {
  const rows = progressRows(data, profile);
  const total = rows.length;
  const title = `${byKey(profile.key).label} 成就 · 当前存档`;
  let summary: string[];
  if (data.save === null) {
    summary = ["还没读档，只能看 Steam 的解锁情况。"];
    if (data.defs === null) summary.push("成就主数据还没载入，稍后重试。");
  } else {
    const local = rows.filter((row) => row.current !== null && row.done).length;
    const steam =
      data.account === null
        ? "Steam 进度读不到"
        : `Steam 已解锁 ${formatNumber(rows.filter((row) => row.steam === true).length)} / ${formatNumber(total)}`;
    summary = [
      `游戏时间 ${formatPlayTime(data.save.playTime)},存过 ${formatCount(data.save.saveCount)} 次`,
      `本档达成 ${formatNumber(local)} / ${formatNumber(total)} · ${steam}`,
    ];
    if (data.defs === null) summary.push("成就主数据还没载入，稍后重试。");
  }
  return {
    title,
    summary,
    rows: rows.map((row) => ({
      name: row.name,
      description: row.description,
      save: data.save === null ? "—" : saveCell(row),
      done: row.done,
      steam: row.steam,
    })),
    notes: data.save === null ? [] : achievementNotes(rows, data.save),
    bestiary: bestiaryView(data, profile, monsters, guide, saveBestiary),
    treasure: treasureView(data, profile),
  };
}

function formatView(view: AchievementView): string {
  const lines: string[] = [`**${view.title}**`];
  const first = view.summary[0];
  if (first !== undefined) {
    if (view.summary.length > 1) {
      lines[0] = `${lines[0] ?? ""}(${first})`;
      lines.push(...view.summary.slice(1));
    } else {
      lines.push(first);
    }
  }
  lines.push("", "| 成就 | 条件 | 本档 | Steam |", "| --- | --- | --- | --- |");
  for (const row of view.rows) {
    lines.push(
      `| ${cell(row.name)} | ${cell(row.description)} | ${row.save} | ${row.steam === true ? "✓" : "—"} |`,
    );
  }
  if (view.notes.length > 0) lines.push("", ...view.notes);
  const bestiary = view.bestiary;
  if ("message" in bestiary) {
    lines.push("", bestiary.message);
  } else {
    lines.push("", bestiary.header);
    if (bestiary.areas.length > 0) {
      const hasSave = bestiary.areas.some((area) => area.save !== undefined);
      lines.push(
        "",
        hasSave
          ? "| 地点 | 全账号 | 本档 | 未登记 | 不可再获得 |"
          : "| 地点 | 已登记 | 未登记 | 不可再获得 |",
        hasSave ? "| --- | --- | --- | --- | --- |" : "| --- | --- | --- | --- |",
      );
      for (const area of bestiary.areas) {
        const missing = area.monsters
          .filter((monster) => !monster.registered)
          .map((monster) => monster.label)
          .join("、");
        const missed = area.monsters
          .filter((monster) => monster.status === "不可再获得")
          .map((monster) => monster.label.split(" ")[0] ?? monster.label)
          .join("、");
        lines.push(
          hasSave
            ? `| ${cell(area.name)} | ${area.count} | ${area.save ?? "—"} | ${cell(missing)} | ${cell(missed)} |`
            : `| ${cell(area.name)} | ${area.count} | ${cell(missing)} | ${cell(missed)} |`,
        );
      }
    }
  }
  // No save means the whole per-place section is absent (task 13's exact /ach output).
  if (view.summary.length > 1) {
    const treasure = view.treasure;
    if ("message" in treasure) {
      lines.push("", treasure.message);
    } else {
      const heading = treasure.hidden
        ? treasure.header.replace("宝箱和隐藏道具(按地点)", "**宝箱和隐藏道具(按地点)**")
        : treasure.header.replace("宝箱(按地点)", "**宝箱(按地点)**");
      lines.push("", heading);
      if (treasure.warning !== undefined) lines.push(treasure.warning);
      if (treasure.places.length > 0) {
        if (treasure.hidden) {
          lines.push("", "| 地点 | 宝箱 | 隐藏道具 | 不可回收 |", "| --- | --- | --- | --- |");
          for (const place of treasure.places) {
            lines.push(
              `| ${cell(place.name)} | ${place.chests} | ${place.hidden} | ${place.lost} |`,
            );
          }
        } else {
          lines.push("", "| 地点 | 宝箱 | 不可回收 |", "| --- | --- | --- |");
          for (const place of treasure.places) {
            lines.push(`| ${cell(place.name)} | ${place.chests} | ${place.lost} |`);
          }
        }
      }
    }
  }
  return lines.join("\n");
}

/** Markdown for `/ach`: the save's progress next to Steam's unlocked flag for each achievement. */
export function formatAchievements(data: Achievements, profile: GameProfile): string;
export function formatAchievements(data: AchievementView): string;
export function formatAchievements(
  data: Achievements | AchievementView,
  profile?: GameProfile,
): string {
  if (!("defs" in data)) return formatView(data);
  if (profile === undefined) throw new Error("格式化成就需要作品资料");
  return formatView(achievementView(data, profile));
}
