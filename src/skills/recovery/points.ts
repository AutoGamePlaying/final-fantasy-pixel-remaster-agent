/**
 * Save points, restore points and the "rest at a place" entry (docs/game-split.md §2.2
 * `planUsePoint`/`planRestAt`, §2.3 `planUsePoint`, §4 `skills/recovery/points` and §5 task I).
 * The caller resolves the point from data and passes its map and cell; this module walks there
 * and verifies the result from the game, never by the name of the map or an NPC.
 *
 * 11-12 live: FF5's save point is a floor cell. The party must stand *on* it and then open the
 * field menu; pressing confirm from the side is the restore-point path and leaves the menu
 * closed. Saves go to slot 20 only (`skills/menu/save` re-checks the highlighted slot).
 *
 * 11-24 live (map 192 (9,11)): a restore point can be an object_type 2 event region. The party
 * steps onto its cell, the script opens its dialog, and the reply heals HP/MP. A solid restore
 * object (object_type 5) is still examined from a neighbouring cell. The data layer resolves the
 * mode from the same-cell event; `unknown` is not guessed into either path.
 */

import {
  mapById,
  restoreBehaviorOfPoint,
  restorePointAt,
  type Cell,
  type FlagGraph,
  type GameData,
  type TriggerMode,
} from "../../data/index.ts";
import type { GameIO } from "../../io/index.ts";
import {
  interactAt,
  type InteractOptions,
  type InteractResult,
  type InteractionTarget,
} from "../interact/index.ts";
import { saveGame } from "../menu/save.ts";
import {
  navigate,
  type MoveSession,
  type NavigateOptions,
  type NavigateResult,
} from "../move/index.ts";
import { advanceStory, chooseOption, type StoryOutcome } from "../story/index.ts";
import { healParty, type HealPartyResult } from "./field.ts";
import {
  readPartyVitals,
  sleepAtInn,
  type InnTarget,
  type PartyVitals,
  type SleepAtInnResult,
  type SleepFailure,
} from "./inn.ts";

export interface SavePointTarget {
  readonly kind: "save";
  readonly mapId: number;
  readonly cell: Cell;
  readonly name?: string | null;
}

export interface RestorePointTarget {
  readonly kind: "restore";
  readonly mapId: number;
  readonly cell: Cell;
  readonly entityId?: number | null;
  readonly name?: string | null;
  /** Optional plan-supplied option index or exact label when the restore script prompts a choice. */
  readonly choice?: number | string;
}

export type RecoveryPointTarget = SavePointTarget | RestorePointTarget;

export interface InnPoint extends InnTarget {
  readonly kind: "inn";
}

/** A place the executor may rest at; all ids/cells were resolved by the caller from data. */
export type RestTarget = RecoveryPointTarget | InnPoint;

export interface UsePointOptions {
  /** Static data the walk and interaction planners read. */
  readonly data: GameData;
  /** Script flag graph used to derive a restore point's choice option from data without guessing. */
  readonly graph?: FlagGraph | null;
  readonly session?: MoveSession;
  readonly move?: Omit<NavigateOptions, "data" | "session">;
  /** Display-only progress lines. */
  readonly say?: (line: string) => void;
  /** Test/host seam for walking; defaults to `skills/move.navigate`. */
  readonly navigate?: (io: GameIO, goal: Cell, options: NavigateOptions) => Promise<NavigateResult>;
  /** Test/host seam for the interaction; defaults to `skills/interact.interactAt`. */
  readonly interact?: (
    io: GameIO,
    target: InteractionTarget,
    options: InteractOptions,
  ) => Promise<InteractResult>;
  /** Test/host seam for a restore point's choice; defaults to `skills/story.chooseOption`. */
  readonly choose?: (io: GameIO, option: number | string) => Promise<unknown>;
  /** Test/host seam for the remaining story pages; defaults to `skills/story.advanceStory`. */
  readonly advance?: (io: GameIO) => Promise<StoryOutcome>;
}

export type UsePointFailure =
  "wrong-map" | "unreachable" | "position" | "save" | "interact" | "story" | "trigger";

export type UsePointUnknownStage = "move" | "interact" | "party-before" | "party-after";

interface UsePointBase {
  readonly target: RecoveryPointTarget;
  /** Chinese display text; control flow uses `kind` and the fields. */
  readonly detail: string;
}

export interface SavedResult extends UsePointBase {
  readonly kind: "saved";
  readonly cell: Cell;
  readonly saveText: string;
}

export interface RestoredResult extends UsePointBase {
  readonly kind: "restored";
  readonly before: PartyVitals | null;
  readonly after: PartyVitals;
}

export interface UsePointIncompleteResult extends UsePointBase {
  readonly kind: "incomplete";
  readonly before: PartyVitals | null;
  readonly after: PartyVitals;
  readonly blockers: readonly string[];
}

export interface UsePointFailedResult extends UsePointBase {
  readonly kind: "failed";
  readonly reason: UsePointFailure;
}

export interface UsePointUnknownResult extends UsePointBase {
  readonly kind: "unknown";
  readonly stage: UsePointUnknownStage;
  readonly error: string;
}

export type UsePointResult =
  | SavedResult
  | RestoredResult
  | UsePointIncompleteResult
  | UsePointFailedResult
  | UsePointUnknownResult;

function errorText(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

function sameCell(left: Cell | null, right: Cell): boolean {
  return left !== null && left[0] === right[0] && left[1] === right[1];
}

function cellText(cell: Cell): string {
  return `(${cell[0]}, ${cell[1]})`;
}

function restoreTarget(target: RestorePointTarget): InteractionTarget {
  return {
    kind: "restorePoint",
    mapId: target.mapId,
    cell: target.cell,
    ...(target.entityId === undefined ? {} : { entityId: target.entityId }),
    ...(target.name === undefined ? {} : { name: target.name }),
  };
}

/** Every living member at full HP and MP; a missing max is not proof of a full bar. */
function fullyRestored(party: PartyVitals): boolean {
  if (party.members.length === 0) return false;
  return party.members.every((member) => {
    if (member.hp === null || member.maxHp === null) return false;
    if (member.hp <= 0 || member.hp < member.maxHp) return false;
    if (member.maxMp !== null && member.maxMp > 0) {
      return member.mp !== null && member.mp >= member.maxMp;
    }
    return true;
  });
}

function unmetMembers(party: PartyVitals): string[] {
  return party.members
    .filter((member) => {
      if (member.hp === null || member.maxHp === null) return true;
      if (member.hp <= 0 || member.hp < member.maxHp) return true;
      return member.maxMp !== null && member.maxMp > 0
        ? member.mp === null || member.mp < member.maxMp
        : false;
    })
    .map((member) => `${member.name} ${member.hp ?? "?"}/${member.maxHp ?? "?"} HP`);
}

async function useSavePoint(
  io: GameIO,
  target: SavePointTarget,
  options: UsePointOptions,
): Promise<UsePointResult> {
  const move = options.navigate ?? navigate;
  const result = await move(io, target.cell, {
    data: options.data,
    expectedMapId: target.mapId,
    ...(options.session === undefined ? {} : { session: options.session }),
    ...(options.move === undefined ? {} : { move: options.move }),
    ...(options.say === undefined ? {} : { say: options.say }),
  });
  switch (result.kind) {
    case "arrived":
      if (result.mapId !== target.mapId || !sameCell(result.cell, target.cell)) {
        return {
          kind: "failed",
          target,
          reason: "wrong-map",
          detail: `没走到存档点 ${cellText(target.cell)}:停在地图 ${result.mapId} ${cellText(result.cell)}`,
        };
      }
      break;
    case "unknown":
      return {
        kind: "unknown",
        target,
        stage: "move",
        error: result.detail,
        detail: `去存档点 ${cellText(target.cell)} 时读不到位置:${result.detail}`,
      };
    case "map-changed":
      return {
        kind: "failed",
        target,
        reason: "wrong-map",
        detail: `去存档点的途中到了地图 ${result.mapId}`,
      };
    default:
      return {
        kind: "failed",
        target,
        reason:
          result.kind === "blocked" && result.reason === "no-path" ? "unreachable" : "position",
        detail: `没走到存档点 ${cellText(target.cell)}:${result.detail}`,
      };
  }

  try {
    const saveText = await saveGame(io);
    return {
      kind: "saved",
      target,
      cell: target.cell,
      saveText,
      detail: `踩上存档点 ${cellText(target.cell)},打开菜单存档;${saveText}`,
    };
  } catch (error) {
    return {
      kind: "failed",
      target,
      reason: "save",
      detail: `存档失败:${errorText(error)}`,
    };
  }
}

async function useRestorePoint(
  io: GameIO,
  target: RestorePointTarget,
  options: UsePointOptions,
): Promise<UsePointResult> {
  const say = options.say ?? (() => undefined);
  const access = restoreAccess(options.data, target);
  if (access.mode !== "step" && access.mode !== "confirm") {
    return {
      kind: "failed",
      target,
      reason: "trigger",
      detail: `回复点 ${cellText(target.cell)} 的触发方式数据层判不了:${access.basis}`,
    };
  }

  let before: PartyVitals | null = null;
  try {
    before = await readPartyVitals(io);
  } catch (error) {
    // The restore action can still be tried, but without a before reading the caller only gets
    // the after check; a failed before read is not a failed restore.
    say(`  回复前读不到队伍:${errorText(error)}`);
  }

  if (access.mode === "step") {
    const walked = await walkOntoRestorePoint(io, target, options, say);
    if (walked !== null) return walked;
  } else {
    const interact = options.interact ?? interactAt;
    const acted = await interact(io, restoreTarget(target), {
      data: options.data,
      ...(options.session === undefined ? {} : { session: options.session }),
      ...(options.move === undefined ? {} : { move: options.move }),
      say,
    });
    if (acted.kind === "failed") {
      return {
        kind: "failed",
        target,
        reason: "interact",
        detail: `调查回复点失败:${acted.detail}`,
      };
    }
    if (acted.kind === "handoff") {
      if (acted.reason !== "choice") {
        return {
          kind: "failed",
          target,
          reason: "interact",
          detail: `回复点没有打开恢复选项(场面:${acted.reason})`,
        };
      }
      const chosen = await answerRestoreChoice(io, target, options);
      if (chosen !== null) return chosen;
    }
  }

  const verb = access.mode === "step" ? "踩上" : "调查";
  let after: PartyVitals;
  try {
    after = await readPartyVitals(io);
  } catch (error) {
    return {
      kind: "unknown",
      target,
      stage: "party-after",
      error: errorText(error),
      detail: `${verb}回复点后读不到队伍:${errorText(error)}`,
    };
  }
  if (!fullyRestored(after)) {
    return {
      kind: "incomplete",
      target,
      before,
      after,
      blockers: unmetMembers(after),
      detail:
        `${verb}了回复点 ${cellText(target.cell)},但没有回满:` +
        (unmetMembers(after).join("、") || "队伍仍是空的"),
    };
  }
  return {
    kind: "restored",
    target,
    before,
    after,
    detail:
      `${verb}回复点 ${cellText(target.cell)},HP/MP 回满` +
      (before?.members.some((member) => (member.hp ?? 0) <= 0) === true ? ",倒下的人复活了" : ""),
  };
}

interface RestoreAccess {
  readonly mode: TriggerMode;
  readonly basis: string;
}

/** The restore marker's own trigger answer, from the same-cell event in the loaded data. */
function restoreAccess(data: GameData, target: RestorePointTarget): RestoreAccess {
  const found = restorePointAt(data, target.mapId, target.cell);
  if (found.value === undefined) {
    return { mode: "unknown", basis: found.reason ?? "回复点不在数据里" };
  }
  return { mode: found.value.triggerMode, basis: found.value.triggerBasis };
}

/**
 * Determine which choice option runs recovery from the caller's target or the script graph's
 * `MessageSelection` branch; never blindly presses 0 when neither source supplies an answer.
 */
function resolveRestoreChoice(
  target: RestorePointTarget,
  options: UsePointOptions,
): { readonly option: number | string | null; readonly basis: string } {
  if (target.choice !== undefined) {
    return { option: target.choice, basis: "目标指定选项" };
  }
  const graph = options.graph;
  if (graph === undefined || graph === null) {
    return { option: null, basis: "未提供脚本旗标图且未指定回复选项，不能盲按" };
  }
  const point = restorePointAt(options.data, target.mapId, target.cell).value;
  const map = mapById(options.data, target.mapId).value;
  if (point === undefined || map === undefined) {
    return { option: null, basis: "数据里找不到该回复点或地图，不能确定选项" };
  }
  const behavior = restoreBehaviorOfPoint(target.mapId, point, map.events, graph);
  if (behavior === null) {
    return { option: null, basis: "旗标图里找不到该回复点唯一的脚本节点，不能盲按" };
  }
  if (behavior.choiceIndex === null) {
    return { option: null, basis: behavior.basis };
  }
  return { option: behavior.choiceIndex, basis: behavior.basis };
}

async function answerRestoreChoice(
  io: GameIO,
  target: RestorePointTarget,
  options: UsePointOptions,
): Promise<UsePointResult | null> {
  const resolved = resolveRestoreChoice(target, options);
  if (resolved.option === null) {
    return {
      kind: "failed",
      target,
      reason: "story",
      detail: `回复点出现选项，但数据给不出回复选项:${resolved.basis}`,
    };
  }
  try {
    await (options.choose ?? chooseOption)(io, resolved.option);
    const outcome = await (options.advance ?? advanceStory)(io);
    if (outcome.stop !== "free") {
      return {
        kind: "failed",
        target,
        reason: "story",
        detail: `回复点的对话没有结束(停在 ${outcome.stop})`,
      };
    }
    return null;
  } catch (error) {
    return {
      kind: "failed",
      target,
      reason: "story",
      detail: `回复点对话失败:${errorText(error)}`,
    };
  }
}

/**
 * Walk onto a step-triggered restore point. `navigate` pages the script dialog that opens on
 * the goal cell as part of the arrival; if the script prompts a choice (e.g. a stepped bed),
 * answer it from data before returning to verify HP/MP.
 */
async function walkOntoRestorePoint(
  io: GameIO,
  target: RestorePointTarget,
  options: UsePointOptions,
  say: (line: string) => void,
): Promise<UsePointResult | null> {
  const move = options.navigate ?? navigate;
  const result = await move(io, target.cell, {
    data: options.data,
    expectedMapId: target.mapId,
    stepEventCells: [target.cell],
    ...(options.session === undefined ? {} : { session: options.session }),
    ...(options.move === undefined ? {} : { move: options.move }),
    say,
  });
  switch (result.kind) {
    case "arrived":
      if (
        result.mapId !== target.mapId ||
        (!sameCell(result.cell, target.cell) && !sameCell(result.triggerCell ?? null, target.cell))
      ) {
        return {
          kind: "failed",
          target,
          reason: "wrong-map",
          detail: `没走到回复点 ${cellText(target.cell)}:停在地图 ${result.mapId} ${cellText(result.cell)}`,
        };
      }
      return null;
    case "interrupted":
      if (result.stop === "choice") {
        return await answerRestoreChoice(io, target, options);
      }
      return {
        kind: "failed",
        target,
        reason: "story",
        detail: `回复点的剧情没有翻完:${result.detail}`,
      };
    case "unknown":
      return {
        kind: "unknown",
        target,
        stage: "move",
        error: result.detail,
        detail: `去回复点 ${cellText(target.cell)} 时读不到位置:${result.detail}`,
      };
    case "map-changed":
      return {
        kind: "failed",
        target,
        reason: "wrong-map",
        detail: `去回复点的途中到了地图 ${result.mapId}`,
      };
    default:
      return {
        kind: "failed",
        target,
        reason:
          result.kind === "blocked" && result.reason === "no-path" ? "unreachable" : "position",
        detail: `没走到回复点 ${cellText(target.cell)}:${result.detail}`,
      };
  }
}

/** Stand on a save point and save to slot 20, or investigate a restore point and verify it. */
export async function usePoint(
  io: GameIO,
  target: RecoveryPointTarget,
  options: UsePointOptions,
): Promise<UsePointResult> {
  return target.kind === "save"
    ? await useSavePoint(io, target, options)
    : await useRestorePoint(io, target, options);
}

export interface RestAtOptions extends UsePointOptions {
  /**
   * Extra field recovery after a restore point/save circle, so a point that only refills HP
   * still leaves the party ready. Defaults to `skills/recovery/field.healParty`.
   */
  readonly heal?: (io: GameIO, allowTent: boolean) => Promise<HealPartyResult>;
}

export type RestResult =
  | {
      readonly kind: "rested";
      readonly target: RestTarget;
      readonly detail: string;
      readonly sleep?: SleepAtInnResult;
    }
  | {
      readonly kind: "incomplete";
      readonly target: RestTarget;
      readonly blockers: readonly string[];
      readonly detail: string;
    }
  | {
      readonly kind: "failed";
      readonly target: RestTarget;
      readonly reason: UsePointFailure | SleepFailure;
      readonly detail: string;
    }
  | {
      readonly kind: "unknown";
      readonly target: RestTarget;
      readonly detail: string;
    };

function restOfSleep(target: InnPoint, result: SleepAtInnResult): RestResult {
  switch (result.kind) {
    case "slept":
      return { kind: "rested", target, detail: result.detail, sleep: result };
    case "incomplete":
      return {
        kind: "incomplete",
        target,
        blockers: result.blockers,
        detail: result.detail,
      };
    case "failed":
      return {
        kind: "failed",
        target,
        reason: result.reason,
        detail: result.detail,
      };
    case "unknown":
      return { kind: "unknown", target, detail: result.detail };
  }
}

async function healAt(io: GameIO, target: RestTarget, options: RestAtOptions): Promise<RestResult> {
  const heal =
    options.heal ??
    ((game: GameIO, allowTent: boolean) =>
      healParty(game, {
        minimumHpPercent: 100,
        fullHpPercent: 100,
        allowTent,
        ...(options.say === undefined ? {} : { say: options.say }),
      }));
  const healed = await heal(io, target.kind === "save" || target.kind === "restore");
  switch (healed.kind) {
    case "healed":
    case "not-needed":
      return { kind: "rested", target, detail: healed.detail };
    case "no-means":
      return {
        kind: "incomplete",
        target,
        blockers: healed.missing,
        detail: `没有能补满队伍的道具或魔法:${healed.detail}`,
      };
    case "incomplete":
      return {
        kind: "incomplete",
        target,
        blockers: healed.blockers.map((blocker) => blocker.kind),
        detail: healed.detail,
      };
    case "unreadable":
      return { kind: "unknown", target, detail: healed.detail };
  }
}

/**
 * Rest at an inn, a restore point or a save circle. Inns sleep directly (the old `planRestAt`
 * passed `revive: true` for them); restore points are investigated first and then topped up
 * with field recovery; a save circle only allows a tent/cottage.
 */
export async function restAt(
  io: GameIO,
  target: RestTarget,
  options: RestAtOptions,
): Promise<RestResult> {
  if (target.kind === "inn") {
    const slept = await sleepAtInn(io, target, {
      data: options.data,
      ...(options.session === undefined ? {} : { session: options.session }),
      ...(options.move === undefined ? {} : { move: options.move }),
      ...(options.say === undefined ? {} : { say: options.say }),
      ...(options.interact === undefined ? {} : { interact: options.interact }),
      ...(options.choose === undefined ? {} : { choose: options.choose }),
      ...(options.advance === undefined ? {} : { advance: options.advance }),
    });
    return restOfSleep(target, slept);
  }
  if (target.kind === "restore") {
    const used = await usePoint(io, target, options);
    if (used.kind === "restored") return { kind: "rested", target, detail: used.detail };
    if (used.kind === "saved") {
      return { kind: "rested", target, detail: used.detail };
    }
    if (used.kind === "failed") {
      return {
        kind: "failed",
        target,
        reason: used.reason,
        detail: used.detail,
      };
    }
    if (used.kind === "unknown") {
      return { kind: "unknown", target, detail: used.detail };
    }
    // A restore point that did not refill everything still allows a tent/cottage beside it.
    options.say?.(`  ${used.detail}`);
  }
  return await healAt(io, target, options);
}
