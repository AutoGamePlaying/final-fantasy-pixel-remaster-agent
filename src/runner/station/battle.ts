/**
 * The station layer's only battle entry (docs/game-split.md §2.3 `planFightBoss`/
 * `planFightNormal`, §3.5 `fightNormal/fightScene`, §4 `runner/station` and §7 item 5).
 * Normal walking battles use the plan's map table (default table when no row matches); a boss
 * uses the boss plan's table. The old two implementations are not copied: both call the same
 * `skills/battle/fight` loop, read the result with `judge`, and write one log line. When the
 * context carries a `BattleLog`, every fight also writes one record (boss fights marked boss).
 */

import { bossGroupById, encounterGroupById, type EncounterGroup } from "../../data/index.ts";
import type { GameIO, Sample } from "../../io/index.ts";
import { createGameClient } from "../../io/index.ts";
import type { BattleUnit as SampleUnit, PartyMember } from "../../io/index.ts";
import {
  battleTableFor,
  battleTableForMap,
  battleTableIndexForMap,
  bossTablesForGroup,
  defaultBattleTable,
} from "./policy.ts";
import { fight, judge, navigate, type BattleHooks, type Strategy } from "../../skills/index.ts";
import type {
  BattleResult,
  BattleStepResult,
  BattleTable,
  BattleUnit,
  NavigateOptions,
  NavigateResult,
} from "../../skills/index.ts";
import type { SegmentPlan } from "../plan/index.ts";
import type { StationContext } from "./types.ts";

export interface BattleRun {
  readonly kind: "normal" | "boss";
  readonly ok: boolean;
  readonly won: boolean;
  readonly verdict: "ok" | "hard" | "lost";
  readonly detail: string;
  readonly enemies: readonly string[];
  readonly table: "plan" | "boss" | "default";
  readonly error: string | null;
}

export interface FightCurrentOptions {
  readonly kind: "normal" | "boss";
  readonly hooks?: BattleHooks;
  readonly groupId?: number;
  readonly bossTables?: readonly Strategy[];
  /** When true, do not write the structured run-log line (the caller logs a combined attempt). */
  readonly quiet?: boolean;
}

function enemyNames(rows: readonly { readonly name: string | null }[] | null): string[] {
  return (rows ?? []).flatMap((row) => (row.name === null ? [] : [row.name]));
}

function recordEnemies(rows: readonly SampleUnit[] | null): BattleUnit[] {
  return (rows ?? []).flatMap((row) =>
    row.name === null
      ? []
      : [
          {
            name: row.name,
            id: row.id,
            book: row.book,
            maxHp: row.maxHp ?? row.hp ?? 0,
            hp: row.hp ?? 0,
            mp: row.mp,
            status: [...row.status],
            boss: row.boss,
          },
        ],
  );
}

function recordParty(rows: readonly PartyMember[]): BattleUnit[] {
  return rows.flatMap((row) =>
    row.name === null || row.name === ""
      ? []
      : [
          {
            name: row.name,
            id: row.id,
            book: null,
            maxHp: row.maxHp ?? row.hp ?? 0,
            hp: row.hp ?? 0,
            mp: row.mp,
            status: [...row.status],
            boss: false,
          },
        ],
  );
}

/** The record's map name is display text only; it never takes part in matching. */
function placeName(
  areaText: string | null | undefined,
  locationText: string | null | undefined,
): string {
  return [areaText ?? "", locationText ?? ""].filter((value) => value !== "").join(" ");
}

function recordTable(
  context: StationContext,
  mapId: number | null,
  from: BattleRun["table"],
): BattleTable {
  if (from === "boss") return { kind: "boss", mapId };
  if (from === "plan") {
    return { kind: "map", mapId, table: battleTableIndexForMap(context.segment, mapId) };
  }
  return { kind: "default", mapId };
}

function recordResult(
  lost: boolean,
  verdict: BattleRun["verdict"],
  error: string | null,
): BattleResult {
  if (lost) return "wipe";
  if (error === "timeout") return "timeout";
  return verdict === "hard" ? "hard" : "ok";
}

async function tableForBattle(
  io: GameIO,
  context: StationContext,
  mapId: number | null,
  options: FightCurrentOptions,
): Promise<{ readonly table: unknown; readonly from: BattleRun["table"] }> {
  if (options.kind === "boss") {
    const planned =
      options.bossTables === undefined || options.bossTables.length === 0
        ? options.groupId === undefined
          ? []
          : bossTablesForGroup(context.segment, options.groupId)
        : options.bossTables;
    const first = planned[0];
    if (first !== undefined) return { table: first, from: "boss" };
  }
  const hooked = options.hooks?.tableFor?.(mapId);
  if (hooked !== undefined && hooked !== null) return { table: hooked, from: "plan" };
  const planned = battleTableForMap(context.segment, mapId);
  if (planned !== null) return { table: planned, from: "plan" };
  const plannedDefault = await battleTableFor(io, context.segment, mapId);
  return { table: plannedDefault.table, from: plannedDefault.source };
}

/**
 * The game's own boss marks, in order: the running battle's group is `EncountBoss`; a story
 * `Encount` formation is ordinary even when its monster row carries a Boss bit (group 439/569
 * "哥布林" in the prologue); otherwise the bridge's monster `Boss` bit decides, which also covers
 * random encounters. The plan's group hint is only used when the sample has no group id.
 */
/** Whether any readable enemy on screen is one of the group's monsters; unreadable means yes. */
function enemiesMatchGroup(group: EncounterGroup, sample: Sample): boolean {
  const onScreen = enemyNames(sample.battle?.enemies ?? null);
  const expected = (group.monsterNames ?? []).flatMap((name) => (name === null ? [] : [name]));
  if (onScreen.length === 0 || expected.length === 0) return true;
  return onScreen.some((name) => expected.includes(name));
}

export function battleIsBoss(
  context: Pick<StationContext, "data" | "graph">,
  options: Pick<FightCurrentOptions, "groupId">,
  sample: Sample,
): boolean {
  const sampleGroupId = sample.battle?.groupId ?? null;
  const groupId = sampleGroupId ?? options.groupId;
  const eventId = sample.battle?.eventId;
  if (groupId !== undefined) {
    const graph = context.graph ?? null;
    const bossGroup = bossGroupById(context.data, groupId, graph).value;
    if (bossGroup !== undefined) {
      // 12-14 live: next to the Wind Shrine 3F trigger a random 黑哥布林/白蛇 fight took the station's
      // group hint (440) because the bridge sent no group, so the boss station reported 巨翼猛禽
      // beaten and chapter 1 segment 11 found the stairs still closed. A hinted group must also
      // match the enemies on screen when both name lists are readable.
      if (sampleGroupId === null && !enemiesMatchGroup(bossGroup, sample)) return false;
      // The fake game marks a random encounter with an explicit null; it is not the story boss.
      // The live bridge does not send eventId yet, so there the group alone decides.
      return eventId !== null;
    }
    const group = encounterGroupById(context.data, groupId, graph).value;
    if (group?.origins?.some((origin) => origin.kind === "event")) return false;
  }
  return sample.battle?.boss === true;
}

/**
 * Fight the battle on screen once. A wipe is not automatically a game over (11-03); the caller
 * gets `verdict:"lost"` and the chapter/fallback layer decides whether to load, recover or stop.
 */
export async function fightCurrent(
  io: GameIO,
  context: StationContext,
  options: FightCurrentOptions,
): Promise<BattleRun> {
  const sample = await createGameClient(io).sample();
  const mapId = sample.user?.mapId ?? null;
  const enemiesBefore = enemyNames(sample.battle?.enemies ?? null);
  // The station's `kind` is only an intent. The record and the table follow the game data, so a
  // planned boss met during an approach is still a boss and a scripted ordinary fight is not.
  const kind = battleIsBoss(context, options, sample) ? "boss" : "normal";
  const chosen = await tableForBattle(io, context, mapId, { ...options, kind });
  const started = io.now();
  const startedAt = new Date().toISOString();
  const session = context.battles?.start({
    mapId,
    mapName: placeName(sample.user?.areaText, sample.user?.locationText),
    boss: kind === "boss",
    enemies: recordEnemies(sample.battle?.enemies ?? null),
    party: recordParty(sample.party),
    table: recordTable(context, mapId, chosen.from),
    startedAt,
    startedMs: started,
  });
  const result = await fight(io, chosen.table, 300, context.say ?? (() => undefined), null, {});
  const [verdict, judgeDetail] = await judge(io);
  const enemies = enemyNames(result.enemies);
  const names = enemies.length > 0 ? enemies : enemiesBefore;
  const lost = result.error === "wiped" || verdict === "lost";
  const won = !lost && result.ok;
  const detail = lost
    ? `战斗失败(敌人:${names.join("、") || "读不到"};${result.error ?? judgeDetail})`
    : result.ok
      ? `战斗胜利(敌人:${names.join("、") || "读不到"};${judgeDetail})`
      : `战斗没打完(敌人:${names.join("、") || "读不到"};${result.error ?? judgeDetail})`;
  if (session !== undefined) {
    await session.finish(
      io.now(),
      recordResult(lost, lost ? "lost" : verdict === "hard" ? "hard" : "ok", result.error ?? null),
      detail,
    );
  }
  if (options.quiet !== true) {
    context.log.record({
      type: "battle",
      kind,
      enemies: names,
      won,
      ms: Math.max(0, io.now() - started),
      note: detail,
      map: mapId,
    });
  }
  return {
    kind,
    ok: result.ok && !lost,
    won,
    verdict: lost ? "lost" : verdict === "hard" ? "hard" : "ok",
    detail,
    enemies: names,
    table: chosen.from,
    error: result.error ?? null,
  };
}

/** The narrow callback `skills/move.navigate` uses for a battle met while walking. */
export function battleStep(
  context: StationContext,
  options: FightCurrentOptions,
): (io: GameIO, hooks: BattleHooks) => Promise<BattleStepResult> {
  return async (io, hooks) => {
    const result = await fightCurrent(io, context, { ...options, hooks });
    return { ok: result.ok, detail: result.detail };
  };
}

/** A walking seam for `skills/travel` that keeps using the plan's table on each battle. */
export function walkWithBattles(
  context: StationContext,
  options: FightCurrentOptions,
): (
  io: GameIO,
  goal: Parameters<typeof navigate>[1],
  move: NavigateOptions,
) => Promise<NavigateResult> {
  const fightStep = battleStep(context, options);
  return async (io, goal, move) => await navigate(io, goal, { ...move, fight: fightStep });
}

/** The hooks `navigate`/`regular` expect; the station supplies the actual fight seam too. */
export function battleHooksFor(segment: SegmentPlan): BattleHooks {
  return {
    tableFor: (mapId) => battleTableForMap(segment, mapId),
    tableIndexFor: (mapId) => battleTableIndexForMap(segment, mapId),
  };
}

/** The default table, exported so a caller can inspect it when no plan row matches. */
export async function defaultTableFor(io: GameIO): Promise<unknown> {
  return await defaultBattleTable(io);
}
