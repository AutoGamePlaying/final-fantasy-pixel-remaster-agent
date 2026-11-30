/**
 * The last look at the screen before a chapter stops (task 93, 11-24). Twice on the live machine
 * the executor blocked on a failed state read while a battle was still running; the party stood
 * there until Bartz fell and the battle could no longer finish. Every chapter stop goes through
 * `settleBattleBeforeStop`: if the scene is a battle, fight it with the current segment's table
 * (the default table when the segment has none) before stopping. A fight that cannot be finished
 * is reported with the visible party/enemy HP instead of leaving the battle running.
 */

import type { BattleUnit } from "../../io/index.ts";
import { createGameClient } from "../../io/index.ts";
import type { SegmentPlan } from "../plan/index.ts";
import { fightCurrent } from "./battle.ts";
import { withSegment } from "./context.ts";
import { observe, readPartyHealth } from "./observe.ts";
import type { RunnerContext } from "./types.ts";

export interface StopBattleSettlement {
  /** Text appended to the stop reason; empty when the scene was not a battle. */
  readonly detail: string;
  readonly fought: boolean;
  readonly won: boolean;
}

interface StopUnit {
  readonly name: string | null;
  readonly hp: number | null;
  readonly maxHp: number | null;
  readonly status: readonly string[];
}

/** Rules-only segment used when a stop is outside any segment: no plan row, so the default. */
const EMPTY_SEGMENT: SegmentPlan = {
  version: 2,
  index: 0,
  section: "",
  goal: "",
  prep: { jobs: [], equip: "keep", buy: [], rows: [] },
  stations: [],
  battle: [],
  bosses: [],
  turnBack: [],
};

interface StopState {
  readonly active: boolean;
  readonly boss: boolean;
  readonly enemies: readonly StopUnit[];
  readonly party: readonly StopUnit[];
  readonly readError: string | null;
}

function errorText(error: unknown): string {
  return error instanceof Error ? error.message || error.name : String(error);
}

function partyUnits(
  members: readonly {
    readonly name: string | null;
    readonly hp: number | null;
    readonly maxHp: number | null;
  }[],
): StopUnit[] {
  return members.map((member) => ({
    name: member.name,
    hp: member.hp,
    maxHp: member.maxHp,
    status: [],
  }));
}

function battleUnits(rows: readonly BattleUnit[]): StopUnit[] {
  return rows.map((row) => ({
    name: row.name,
    hp: row.hp,
    maxHp: row.maxHp,
    status: row.status,
  }));
}

/** The same battle reading with a direct snapshot fallback when `observe` cannot read. */
async function readStopState(context: RunnerContext): Promise<StopState> {
  try {
    const seen = await observe(context.io);
    if (seen.scene.kind !== "battle") {
      return { active: false, boss: false, enemies: [], party: [], readError: null };
    }
    const health = await readPartyHealth(context.io);
    return {
      active: true,
      boss: seen.scene.boss,
      enemies: battleUnits(seen.scene.enemies),
      party: partyUnits(health?.members ?? []),
      readError: null,
    };
  } catch (error) {
    try {
      const sample = await createGameClient(context.io).sample();
      const battle = sample.battle;
      const enemies = battle?.enemies ?? [];
      const active =
        battle?.active === true || sample.scene?.state === "Battle" || enemies.length > 0;
      return {
        active,
        boss: battle?.boss === true,
        enemies: battleUnits(enemies),
        party: partyUnits(sample.party),
        readError: `读场面失败：${errorText(error)}`,
      };
    } catch (fallbackError) {
      return {
        active: false,
        boss: false,
        enemies: [],
        party: [],
        readError: `读场面失败：${errorText(error)}；读快照也失败：${errorText(fallbackError)}`,
      };
    }
  }
}

function hpText(unit: StopUnit): string {
  if (unit.hp === null || unit.maxHp === null) return "HP 读不到";
  return `${String(unit.hp)}/${String(unit.maxHp)}`;
}

function isDown(unit: StopUnit): boolean {
  if (unit.hp !== null && unit.hp <= 0) return true;
  return unit.status.some((status) => status.includes("战斗不能") || status.includes("无法战斗"));
}

function unitText(unit: StopUnit): string {
  const name = unit.name?.trim() || "?";
  return `${name} ${hpText(unit)}${isDown(unit) ? "（倒下）" : ""}`;
}

function stateText(state: StopState): string {
  const enemies =
    state.enemies.length === 0 ? "敌人读不到" : state.enemies.map(unitText).join("、");
  const party = state.party.length === 0 ? "队伍读不到" : state.party.map(unitText).join("、");
  return `当时敌人：${enemies}；队伍：${party}`;
}

/**
 * Fight a battle that is still on screen before the chapter stops. `segment` is the segment the
 * chapter was executing; null means no segment applies and `fightCurrent` uses the default table.
 * This function never throws: a failed read or fight is returned as stop text.
 */
export async function settleBattleBeforeStop(
  context: RunnerContext,
  segment: SegmentPlan | null,
): Promise<StopBattleSettlement> {
  const state = await readStopState(context);
  if (!state.active) {
    const detail = state.readError === null ? "" : `；停下前读不到场面（${state.readError}）`;
    return { detail, fought: false, won: false };
  }
  const before = stateText(state);
  try {
    const run = await fightCurrent(context.io, withSegment(context, segment ?? EMPTY_SEGMENT), {
      kind: state.boss ? "boss" : "normal",
    });
    if (run.won) {
      return {
        detail: `；停下前先把当前的战斗打完：${run.detail}`,
        fought: true,
        won: true,
      };
    }
    return {
      detail: `；停下时这场战斗没打完：${run.detail}；${before}`,
      fought: true,
      won: false,
    };
  } catch (error) {
    return {
      detail: `；停下时还在战斗，没能打完：${errorText(error)}；${before}`,
      fought: true,
      won: false,
    };
  }
}
