/**
 * The one place that decides how a map event object is started (docs/migration-plan.md §2
 * principle 2: game data is the skeleton). The fake game and the submit gate used to infer this
 * separately; they now read this answer instead.
 *
 * FF5 evidence (all exported event objects, `.deps` not in the repository):
 * - object_type 5: 425 objects, 422 carry `collision=true`; doors/switches are examined with the
 *   confirm button, never by walking onto their cell.
 * - object_type 2: 957 objects, none sets `collision`; they are event regions triggered by the
 *   party stepping onto the cell.
 * - object_type 6: NPCs, talked to with the confirm button.
 * - object_type 10: decorative puppets, except the scripted ones (bosses, crystal shards, ...);
 *   the scripted ones carry `collision=true` or are examined like an item.
 * - object_type 0: event-layer markers with no script; the map script activates the layer with
 *   `SetEntities`/`Call` after a map change, so nothing is stepped on or confirmed.
 * - object_type 28: percentage encounter regions (`percentage`/`percentage_rate`), stepped on.
 * Object types not listed, and objects with no script, stay `unknown`: no nearest behaviour is
 * invented.
 *
 * 11-24 live map 192 (9,11): the restore spring is an `Event` object with object_type 2,
 * action_id 2 (`RunScript`), no collision, and the live entity reports the same `RunScript`.
 * `action_id` says which action runs, not when it runs; the trigger comes from object_type 2
 * plus the absence of collision, so the party steps onto the cell. A save/restore marker only
 * keeps the cell and object_type, so the same-cell event row supplies script_id/collision.
 *
 * 11-25 live map 39 (4,9) `ベッド頭(左)`: decompiled `MapConstants.ObjectType` defines 10 as
 * `AnimEntity` (`PropertyDefaultAnimEntity` / `FieldMapObjectAnimDefault`), and
 * `EventActionDefine.NoneActionId` / `action.csv` define `action_id=0` as no action (`2=RunScript`).
 * Of all 397 `object_type=10` objects in FF5, 386 (including all 24 `ベッド頭` overlays) have
 * `action_id=0`, `script_id=0`, `collision=false` and cannot be triggered; 0 are sleepable beds.
 * Real FF5 free beds are scripted `object_type=5` (`Entity`, `collision=true`, confirm) or
 * `object_type=2` (`Event`, step) running `Select` (`MSG_SYSTEM_099`/`100`, yes/no) ->
 * `Branch(MessageSelection=0)` -> `RemoveCondition(0)` + `RecoveryHP` + `RecoveryMP`
 * (`Last.Interpreter.Instructions.External.Misc.RecoveryHP`/`RecoveryMP`, full HP/MP/status, free).
 */

import type { CellTuple, EventTrigger } from "../export/index.ts";
import type { Condition, PathCondition } from "./cfg.ts";
import type { EventEffect, FlagGraph } from "./graph.ts";

export type TriggerMode = "step" | "confirm" | "auto" | "unknown";

export type TriggerObject = Pick<EventTrigger, "objectType" | "scriptId" | "inline" | "solid">;

/** What a save/restore marker exports: its cell and Tiled object_type. */
export interface TriggerPoint {
  readonly cell: CellTuple;
  readonly objectType: number | null;
}

/**
 * Script-derived recovery behavior of a restore point (e.g. healing pot, spring, or free bed).
 * Every field comes from the bound script's `FlagGraph` effects rather than object names.
 */
export interface RestorePointBehavior {
  readonly restoresHp: boolean;
  readonly restoresMp: boolean;
  readonly clearsConditions: boolean;
  readonly hasChoice: boolean;
  /** Unique `MessageSelection` index leading to HP/MP recovery, or null if absent or ambiguous. */
  readonly choiceIndex: number | null;
  /** Scripted `RemoveGil` cost on a recovery path; 0 when free, null when unreadable/ambiguous. */
  readonly costGil: number | null;
  readonly basis: string;
}

const HAS_SCRIPT = (event: TriggerObject): boolean =>
  event.inline || (event.scriptId !== null && event.scriptId > 0);

/**
 * How the object starts. `confirm` means stand in front and press the action button; `step`
 * means walking onto the object's cell; `auto` means a map change runs the layer by itself.
 */
export function triggerModeOf(event: TriggerObject): TriggerMode {
  if (event.objectType === null) return "unknown";
  if (event.objectType === 0) return HAS_SCRIPT(event) ? "unknown" : "auto";
  // Without a script the object is a collision/dressing placeholder, not an interactable.
  if (!HAS_SCRIPT(event)) return "unknown";
  // A solid object can never be stepped on; the player examines it from a neighbour.
  if (event.solid === true) return "confirm";
  switch (event.objectType) {
    case 5:
    case 6:
    case 10:
      return "confirm";
    case 2:
    case 28:
      return "step";
    default:
      return "unknown";
  }
}

/**
 * How a save/restore point starts. The marker alone has no script or collision, so the one
 * event object on the same cell with the marker's object_type decides it; zero or several
 * candidates stay `unknown` instead of falling back to a nearby object.
 */
export function triggerModeOfPoint(
  point: TriggerPoint,
  events: readonly EventTrigger[],
): TriggerMode {
  const event = eventOfPoint(point, events);
  return event === null ? "unknown" : triggerModeOf(event);
}

/** Why `triggerModeOfPoint` chose its answer; mirrors `triggerBasisOf` for a point marker. */
export function triggerBasisOfPoint(point: TriggerPoint, events: readonly EventTrigger[]): string {
  const candidates = pointEvents(point, events);
  if (candidates.length === 0) {
    if (point.objectType === 10) {
      return (
        "object_type 10（AnimEntity）在地图数据里没有同格脚本事件对象；" +
        "无脚本的 AnimEntity 是装饰/演出精灵（如ベッド頭），不是可触发的存档/回复点"
      );
    }
    return `地图数据里没有与 object_type ${point.objectType ?? "?"} 的存档/回复点同格的唯一事件对象`;
  }
  if (candidates.length > 1) {
    return `同格有 ${candidates.length} 个 object_type ${point.objectType ?? "?"} 的事件对象，不能猜是哪一个`;
  }
  const event = candidates[0];
  return event === undefined ? "没有同格事件对象" : triggerBasisOf(event);
}

function selectionComparison(condition: Condition): { readonly value: number } | null {
  if (condition.kind !== "comparison") return null;
  if (condition.operator !== "＝" && condition.operator !== "=") return null;
  if (
    condition.left.kind === "state" &&
    condition.left.stateKind === "selection" &&
    condition.right.kind === "immediate"
  ) {
    return { value: condition.right.value };
  }
  if (
    condition.right.kind === "state" &&
    condition.right.stateKind === "selection" &&
    condition.left.kind === "immediate"
  ) {
    return { value: condition.left.value };
  }
  return null;
}

/**
 * Whether `path` can hold when `MessageSelection === selection`. Non-selection guards (story flags,
 * player direction, variables) are treated as satisfiable so only the choice branch is tested.
 */
function pathAllowsSelection(path: PathCondition, selection: number): boolean {
  switch (path.kind) {
    case "always":
    case "unknown":
      return true;
    case "atom": {
      const comparison = selectionComparison(path.condition);
      return comparison === null ? true : comparison.value === selection;
    }
    case "not": {
      if (path.value.kind === "atom") {
        const comparison = selectionComparison(path.value.condition);
        return comparison === null ? true : comparison.value !== selection;
      }
      return true;
    }
    case "all":
      return path.values.every((entry) => pathAllowsSelection(entry, selection));
    case "any":
      return path.values.some((entry) => pathAllowsSelection(entry, selection));
  }
}

function uniqueSelectionFor(paths: readonly PathCondition[], optionCount: number): number | null {
  if (paths.length === 0 || optionCount <= 0) return null;
  const matching: number[] = [];
  for (let index = 0; index < optionCount; index += 1) {
    if (paths.some((path) => pathAllowsSelection(path, index))) matching.push(index);
  }
  return matching.length === 1 ? (matching[0] ?? null) : null;
}

function recoveryCost(effects: readonly EventEffect[], choiceIndex: number | null): number | null {
  const gilEffects = effects.filter(
    (entry) =>
      entry.effect.kind === "state-change" &&
      entry.effect.operation === "RemoveGil" &&
      (choiceIndex === null || pathAllowsSelection(entry.path, choiceIndex)),
  );
  if (gilEffects.length === 0) return 0;
  const amounts = new Set<number>();
  for (const entry of gilEffects) {
    if (entry.effect.kind !== "state-change") continue;
    const amount = entry.effect.operands.iValues[0];
    if (amount === undefined || !Number.isInteger(amount) || amount < 0) return null;
    amounts.add(amount);
  }
  return amounts.size === 1 ? ([...amounts][0] ?? null) : null;
}

/**
 * Inspect a restore script's effects for HP/MP/status recovery, gil cost, and the unique choice
 * index leading to recovery. Ambiguous choices stay `null` rather than being guessed.
 */
export function restoreBehaviorOfEffects(effects: readonly EventEffect[]): RestorePointBehavior {
  const hpEffects = effects.filter(
    (entry) => entry.effect.kind === "state-change" && entry.effect.operation === "RecoveryHP",
  );
  const mpEffects = effects.filter(
    (entry) => entry.effect.kind === "state-change" && entry.effect.operation === "RecoveryMP",
  );
  const clearsConditions = effects.some(
    (entry) =>
      entry.effect.kind === "state-change" &&
      entry.effect.operation === "RemoveCondition" &&
      entry.effect.operands.iValues[0] === 0,
  );
  const choices = effects.filter((entry) => entry.effect.kind === "choice");
  const restoresHp = hpEffects.length > 0;
  const restoresMp = mpEffects.length > 0;
  const hasChoice = choices.length > 0;
  const recoveryPaths = [...hpEffects, ...mpEffects].map((entry) => entry.path);
  let choiceIndex: number | null = null;
  if (hasChoice && choices.length === 1) {
    const choiceEffect = choices[0]?.effect;
    const mode =
      choiceEffect?.kind === "choice" && choiceEffect.mode !== undefined && choiceEffect.mode > 0
        ? choiceEffect.mode
        : 2;
    choiceIndex = uniqueSelectionFor(recoveryPaths, mode);
  }
  const costGil = recoveryCost(effects, choiceIndex);
  const parts: string[] = [];
  if (restoresHp || restoresMp) {
    const bars = [
      ...(restoresHp ? ["HP"] : []),
      ...(restoresMp ? ["MP"] : []),
      ...(clearsConditions ? ["状态"] : []),
    ].join("/");
    parts.push(`脚本回复 ${bars}`);
  } else {
    parts.push("脚本里没有 RecoveryHP/RecoveryMP");
  }
  if (hasChoice) {
    parts.push(
      choiceIndex === null
        ? "脚本有选项但无法唯一确定回复分支的 MessageSelection"
        : `选项 MessageSelection=${choiceIndex} 走回复分支`,
    );
  }
  if (costGil === 0) parts.push("免费");
  else if (costGil !== null) parts.push(`收费 ${costGil} 吉尔`);
  else parts.push("收费金额无法确定");
  return {
    restoresHp,
    restoresMp,
    clearsConditions,
    hasChoice,
    choiceIndex,
    costGil,
    basis: parts.join("，"),
  };
}

/**
 * Derive recovery and choice metadata for a restore marker from its unique same-cell event in
 * `FlagGraph`. Returns null when no unique event or graph node matches.
 */
export function restoreBehaviorOfPoint(
  mapId: number,
  point: TriggerPoint,
  events: readonly EventTrigger[],
  graph: FlagGraph,
): RestorePointBehavior | null {
  const event = eventOfPoint(point, events);
  if (event === null) return null;
  const nodes = graph.nodes.filter(
    (node) =>
      node.mapId === mapId &&
      node.objectKind === "event" &&
      node.cell !== null &&
      node.cell[0] === point.cell[0] &&
      node.cell[1] === point.cell[1] &&
      (event.scriptId === null || node.scriptId === event.scriptId) &&
      (event.entityId === null || node.entityId === null || node.entityId === event.entityId),
  );
  if (nodes.length !== 1) return null;
  const node = nodes[0];
  return node === undefined ? null : restoreBehaviorOfEffects(node.effects);
}

function pointEvents(point: TriggerPoint, events: readonly EventTrigger[]): EventTrigger[] {
  return events.filter(
    (event) =>
      event.cell !== null &&
      event.cell[0] === point.cell[0] &&
      event.cell[1] === point.cell[1] &&
      event.objectType === point.objectType,
  );
}

function eventOfPoint(point: TriggerPoint, events: readonly EventTrigger[]): EventTrigger | null {
  const candidates = pointEvents(point, events);
  return candidates.length === 1 ? (candidates[0] ?? null) : null;
}

/** Why `triggerModeOf` chose its answer, for the chapter facts and problem reports. */
export function triggerBasisOf(event: TriggerObject): string {
  const mode = triggerModeOf(event);
  switch (mode) {
    case "auto":
      return "object_type 0 是事件层定位标记；换图后由地图脚本 SetEntities/Call 启动该层，不经过踩格或确认";
    case "confirm":
      if (event.solid === true) return "对象的 collision=true（实心），只能面朝它按确认";
      return `object_type ${event.objectType ?? "?"} 是可调查物件或 NPC，面朝它按确认`;
    case "step":
      return `object_type ${event.objectType ?? "?"} 是事件/遇敌区域，没有 collision，踩上触发`;
    case "unknown":
      if (event.objectType === null) return "对象没有 object_type，无法判断触发方式";
      if (event.objectType === 0) return "object_type 0 却绑定了脚本，不能确定是自动层还是别的方式";
      if (!HAS_SCRIPT(event))
        return `object_type ${event.objectType} 没有脚本，是碰撞或装饰占位，不触发`;
      return `object_type ${event.objectType} 没有已知的触发语义`;
  }
}
