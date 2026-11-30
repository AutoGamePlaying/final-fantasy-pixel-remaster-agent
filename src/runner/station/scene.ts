/**
 * Scene stabilization for stations (docs/game-split.md §3.5 `settleScene`, §4 `runner/scene`,
 * §5 task J and §7 item 4). A scene that is not free is finished first: story pages are
 * advanced, a battle on screen is fought with the plan's table, and a leftover menu is closed.
 * Game over and a title screen are handed back; a visible choice is returned without answering.
 */

import {
  advanceStory,
  leaveMenu,
  navigate,
  type NavigateOptions,
  type NavigateResult,
  type BattleHooks,
  type BattleStepResult,
  type StoryChoice,
  type Strategy,
} from "../../skills/index.ts";
import { battleStep, fightCurrent } from "./battle.ts";
import { observe, type Observation } from "./observe.ts";
import type { StationContext, StationPolicy } from "./types.ts";

const MAX_SETTLE_STEPS = 8;
/** A map change or scene load normally ends within seconds; longer means something is wrong. */
const LOADING_WAIT_MS = 30_000;
const LOADING_POLL_MS = 500;
/**
 * 11-24 live: a step trigger (map 1 (156,139) -> map 578 sc_e_0480) can keep reporting `Player`
 * for a beat after walking onto the cell. Poll briefly before declaring the step done so the
 * cutscene stays on the station that triggered it.
 */
const STEP_EVENT_GRACE_MS = 1_500;
const STEP_EVENT_POLL_MS = 250;

/** Poll until the scene is no longer loading; false when it is still loading at the deadline. */
async function waitWhileLoading(context: StationContext): Promise<boolean> {
  const deadline = context.io.now() + LOADING_WAIT_MS;
  while (context.io.now() < deadline) {
    await context.io.sleep(LOADING_POLL_MS);
    const observation = await observe(context.io);
    if (observation.scene.kind !== "loading") return true;
  }
  return false;
}

export interface SettleAction {
  readonly kind: "dialog" | "naming" | "battle" | "menu" | "loading";
  readonly detail: string;
}

export type SettleOutcome =
  | {
      readonly kind: "free";
      readonly observation: Observation;
      readonly actions: readonly SettleAction[];
    }
  | {
      readonly kind: "choice";
      readonly observation: Observation;
      readonly choice: StoryChoice;
      readonly actions: readonly SettleAction[];
    }
  | {
      readonly kind: "failed";
      readonly reason: "story-failed" | "battle-failed" | "menu-failed" | "read-failed";
      readonly detail: string;
      readonly retryable: boolean;
      readonly observation: Observation | null;
      readonly actions: readonly SettleAction[];
    }
  | {
      readonly kind: "needs-handling";
      readonly need: "gameover" | "title" | "loading" | "menu" | "shop";
      readonly detail: string;
      readonly observation: Observation;
      readonly actions: readonly SettleAction[];
    };

export interface SettleOptions {
  readonly bossTables?: readonly Strategy[];
  readonly maxSteps?: number;
  /** Reuse a scene just read by the caller on step 0 instead of reading the bridge twice. */
  readonly initial?: Observation;
}

function sceneDetail(observation: Observation): string {
  return observation.detail;
}

/**
 * The walking seam used by travel/interact. Every battle met on the way goes through the
 * plan's table and the log; the path itself is still `skills/move.navigate`. This is the
 * executor-side binding, not another movement implementation.
 */
export interface PlanWalkOptions {
  readonly kind: "normal" | "boss";
  readonly bossTables?: readonly Strategy[];
  /** Caller-provided seam, e.g. a boss walk that counts the win for the boss station. */
  readonly fight?: (io: StationContext["io"], hooks: BattleHooks) => Promise<BattleStepResult>;
}

export function planWalk(
  context: StationContext,
  options: PlanWalkOptions,
): (
  io: StationContext["io"],
  goal: Parameters<typeof navigate>[1],
  move: NavigateOptions,
) => Promise<NavigateResult> {
  const fight =
    options.fight ??
    battleStep(context, {
      kind: options.kind,
      ...(options.bossTables === undefined ? {} : { bossTables: options.bossTables }),
    });
  return async (io, goal, move) => await navigate(io, goal, { ...move, fight });
}

/**
 * Finish everything that blocks field movement. Loops because a battle can be followed by a
 * dialog, and a dialog by another battle; the step cap stops a screen that keeps changing.
 */
export async function settleScene(
  context: StationContext,
  options: SettleOptions = {},
): Promise<SettleOutcome> {
  const maxSteps = Math.max(1, Math.trunc(options.maxSteps ?? MAX_SETTLE_STEPS));
  const actions: SettleAction[] = [];
  let last: Observation | null = null;
  for (let step = 0; step < maxSteps; step += 1) {
    const observation =
      step === 0 && options.initial !== undefined ? options.initial : await observe(context.io);
    last = observation;
    switch (observation.scene.kind) {
      case "free":
        return { kind: "free", observation, actions };
      case "choice":
        return { kind: "choice", observation, choice: observation.scene.choice, actions };
      case "dialog":
      case "naming": {
        try {
          const outcome = await advanceStory(context.io);
          if (
            outcome.stop === "stuck" ||
            outcome.stop === "timeout" ||
            outcome.stop === "fieldHelp" ||
            outcome.stop === "naming"
          ) {
            return {
              kind: "failed",
              reason: "story-failed",
              detail:
                outcome.stop === "stuck" || outcome.stop === "timeout"
                  ? outcome.detail
                  : `剧情停在 ${outcome.stop}`,
              retryable: outcome.stop === "stuck" || outcome.stop === "timeout",
              observation,
              actions,
            };
          }
          const detail =
            observation.scene.kind === "naming"
              ? "确认起名"
              : outcome.pages > 0
                ? `翻剧情（${String(outcome.pages)} 页）`
                : outcome.notes.length > 0
                  ? outcome.notes.join("、")
                  : "等剧情结束";
          actions.push({ kind: observation.scene.kind, detail });
        } catch (error) {
          return {
            kind: "failed",
            reason: "story-failed",
            detail: `翻剧情失败:${error instanceof Error ? error.message : String(error)}`,
            retryable: true,
            observation,
            actions,
          };
        }
        break;
      }
      case "battle": {
        const result = await fightCurrent(context.io, context, {
          kind: options.bossTables === undefined ? "normal" : "boss",
          ...(options.bossTables === undefined ? {} : { bossTables: options.bossTables }),
        });
        if (!result.won) {
          return {
            kind: "failed",
            reason: "battle-failed",
            detail: result.detail,
            retryable: false,
            observation,
            actions,
          };
        }
        const enemies = result.enemies.join("、");
        actions.push({
          kind: "battle",
          detail: enemies === "" ? "打完战斗" : `打完战斗（${enemies}）`,
        });
        break;
      }
      case "menu": {
        // 11-10: a restart can leave the field menu open; close it before reading anything else.
        try {
          const text = await leaveMenu(context.io);
          context.say?.(`  ${text}`);
          actions.push({ kind: "menu", detail: "关掉菜单" });
        } catch (error) {
          return {
            kind: "failed",
            reason: "menu-failed",
            detail: `关菜单失败:${error instanceof Error ? error.message : String(error)}`,
            retryable: true,
            observation,
            actions,
          };
        }
        break;
      }
      case "shop":
        return {
          kind: "needs-handling",
          need: "shop",
          detail: `商店还开着,交给上层:${sceneDetail(observation)}`,
          observation,
          actions,
        };
      case "gameover":
        return {
          kind: "needs-handling",
          need: "gameover",
          detail: `游戏结束:${sceneDetail(observation)}`,
          observation,
          actions,
        };
      case "title":
        return {
          kind: "needs-handling",
          need: "title",
          detail: `回到标题画面:${sceneDetail(observation)}`,
          observation,
          actions,
        };
      case "loading": {
        // 11-24 live: right after a map change the bridge reports state ChangeMap for a moment;
        // the next station started inside it and blocked as "needs handling". Wait it out.
        if (await waitWhileLoading(context)) {
          actions.push({ kind: "loading", detail: "等完载入" });
          continue;
        }
        return {
          kind: "needs-handling",
          need: "loading",
          detail: `画面载入超过 ${LOADING_WAIT_MS / 1000} 秒还没结束:${sceneDetail(observation)}`,
          observation,
          actions,
        };
      }
    }
  }
  const detail =
    last === null ? "读不到场面" : `场面在 ${maxSteps} 步内没有稳定下来:${sceneDetail(last)}`;
  if (last !== null && last.scene.kind === "menu") {
    return {
      kind: "needs-handling",
      need: "menu",
      detail,
      observation: last,
      actions,
    };
  }
  return {
    kind: "failed",
    reason: "read-failed",
    detail,
    retryable: true,
    observation: last,
    actions,
  };
}

/**
 * Watch briefly after a step trigger landed on a free scene. Returns the settled outcome if a
 * late-starting event (dialog, loading, battle, choice or map change) begins within the grace
 * window, or null when the scene stays free on the same map.
 */
export async function waitForStepEvent(
  context: StationContext,
  initial: Observation,
): Promise<SettleOutcome | null> {
  const deadline = context.io.now() + STEP_EVENT_GRACE_MS;
  let baseMapId = initial.mapId;
  while (context.io.now() < deadline) {
    await context.io.sleep(STEP_EVENT_POLL_MS);
    const observation = await observe(context.io);
    if (observation.scene.kind !== "free") {
      return await settleScene(context, { initial: observation });
    }
    if (observation.mapId !== baseMapId) {
      const settled = await settleScene(context);
      if (settled.kind !== "free" || settled.actions.length > 0) return settled;
      baseMapId = settled.observation.mapId;
    }
  }
  return null;
}

/** Kept for `runSegment` to know the fallback threshold without importing policy twice. */
export function lowHpLine(policy: StationPolicy, lowest: number | null): string | null {
  if (lowest === null) return null;
  return lowest < policy.healBelowPct
    ? `队伍最低 HP ${lowest}%,低于 ${policy.healBelowPct}%`
    : null;
}
