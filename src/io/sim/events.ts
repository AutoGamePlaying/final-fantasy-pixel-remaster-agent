/**
 * Story-event lookup of the offline fake game (docs/migration-plan.md §2 principles 1–2, §6 M4,
 * §9 first two risks). It turns "stepped on a cell / pressed confirm in front of an object /
 * entered a map / a battle ended" into the event nodes whose object and event-layer conditions
 * hold for the current flag values. The graph comes from data/script, so the fake game replays
 * the real scripts instead of a hand-written story.
 *
 * An event object is one-off, but the id only goes into GameState.triggeredEvents after its
 * script (including every continuation) has finished; story.ts owns that marking, so a script
 * stopped by an unsupported effect can be retried. NPC scripts stay repeatable. Effects keep the
 * graph's order, with a battle continuation inserted right after its Encount instruction; the
 * story executor therefore resumes at `nextIndex` and runs the continuation before the rest.
 */

import {
  triggerBasisOf,
  triggerModeOf,
  type EventEffect,
  type EventNode,
  type EventTrigger,
  type FlagGraph,
  type TriggerMode,
} from "../../data/index.ts";
import type { GameRepository } from "./repository.ts";
import type { GameState } from "./state.ts";
import type { CellTuple, Facing } from "./types.ts";
import { evaluateEventPath, flagStateOf, variableStateOf } from "./effects.ts";
import { travelMode } from "./vehicles.ts";

export interface StepEventTrigger {
  readonly kind: "step";
  readonly mapId: number;
  readonly cell: CellTuple;
  /** An event exit is unconditional once entered; its transport tag must not hide the script. */
  readonly ignoreTransport?: boolean;
}

export interface ConfirmEventTrigger {
  readonly kind: "confirm";
  readonly mapId: number;
  readonly cell: CellTuple;
  readonly facing: Facing;
}

export interface MapEnterEventTrigger {
  readonly kind: "map-enter";
  readonly mapId: number;
  readonly cell: CellTuple;
}

export interface BattleEndEventTrigger {
  readonly kind: "battle-end";
  readonly mapId: number;
  /** The event whose Encount/EncountBoss started the battle. */
  readonly eventId: string;
}

export type SimEventTrigger =
  StepEventTrigger | ConfirmEventTrigger | MapEnterEventTrigger | BattleEndEventTrigger;

export interface TriggeredEvent {
  readonly node: EventNode;
  /**
   * The script in graph order, including continuations inserted after their battle. A
   * battle-end lookup keeps only the post-battle continuation.
   */
  readonly effects: readonly EventEffect[];
}

const STEPS: Readonly<Record<Facing, readonly [number, number]>> = {
  Up: [0, -1],
  Right: [1, 0],
  Down: [0, 1],
  Left: [-1, 0],
};

/** The cell in front of the party; interactions.ts uses the same rule as confirm triggers. */
export function cellInFront(cell: CellTuple, facing: Facing): CellTuple {
  const step = STEPS[facing];
  return [cell[0] + step[0], cell[1] + step[1]];
}

export function findTriggeredEvents(
  state: GameState,
  repository: GameRepository,
  graph: FlagGraph,
  trigger: SimEventTrigger,
): TriggeredEvent[] {
  if (repository.map(trigger.mapId) === null) {
    throw new Error(`假游戏找不到地图 ${trigger.mapId}，不能找触发事件`);
  }
  const flags = flagStateOf(state);
  const variables = variableStateOf(state);
  // BranchByLeader compares the first party slot's character id; scripts use character ids.
  const leader = state.snapshot().party[0]?.characterId ?? null;
  const afterBattle = trigger.kind === "battle-end";
  const target =
    trigger.kind === "battle-end"
      ? null
      : trigger.kind === "confirm"
        ? cellInFront(trigger.cell, trigger.facing)
        : trigger.cell;
  const triggered = new Set(state.snapshot().triggeredEvents);
  const found: TriggeredEvent[] = [];
  for (const node of graph.nodes) {
    if (node.mapId !== trigger.mapId) continue;
    if (afterBattle) {
      if (node.id !== trigger.eventId) continue;
    } else if (target === null || node.cell === null) {
      continue;
    }
    const runtime = node.entityId === null ? null : state.entityState(node.mapId, node.entityId);
    const nodeCell = runtime?.cell ?? node.cell;
    if (!afterBattle && (nodeCell === null || !sameCell(nodeCell, target))) continue;
    if (
      !afterBattle &&
      node.cell !== null &&
      !repository.eventActive(state, node.mapId, node.cell, node.entityId)
    ) {
      continue;
    }
    if (!afterBattle && isOneOff(repository, node, triggered)) continue;
    if (!afterBattle && !triggerModeMatches(state, repository, node, trigger)) continue;
    const effective = overrideNode(state, graph, node);
    if (
      evaluateEventPath(
        effective.availability,
        flags,
        undefined,
        variables,
        state.snapshot().position.facing,
        leader,
      ) !== "true"
    ) {
      continue;
    }
    const effects = effective.effects.filter((effect) => {
      if (afterBattle && !effect.afterBattle) return false;
      return (
        evaluateEventPath(
          effect.path,
          flags,
          undefined,
          variables,
          state.snapshot().position.facing,
          leader,
        ) !== "false"
      );
    });
    if (effects.length === 0) continue;
    found.push({ node, effects });
  }
  return found;
}

/**
 * Restore points (healing springs, pots, and free beds) stay repeatable like NPCs: stepping on
 * the Pirate Cave spring (`sc_e_0205`) a second time or retrying a bed after declining still
 * replays the script in the real game.
 */
function isRepeatableRestorePoint(repository: GameRepository, node: EventNode): boolean {
  if (node.objectKind !== "event" || node.cell === null) return false;
  const map = repository.map(node.mapId);
  if (map === null) return false;
  const object = eventObjectOf(repository, node);
  if (object === null) return false;
  return map.restorePoints.some(
    (point) => sameCell(point.cell, node.cell) && point.objectType === object.objectType,
  );
}

/**
 * 12-13: a door switch re-arms on every map load. Map 193's Init_obj shows both the door
 * collision (entity 29) and the skull switch (entity 11), and sc_e_0206 writes no flag, so the
 * real game lets the party press it again after leaving and coming back. Marking it one-off
 * closed the cave behind the party in chapter 1 segment 2 (heal on 192, then back through 193).
 */
function isRepeatableDoorSwitch(repository: GameRepository, node: EventNode): boolean {
  if (node.objectKind !== "event" || node.cell === null) return false;
  const map = repository.map(node.mapId);
  if (map === null) return false;
  return (map.doors ?? []).some(
    (door) =>
      door.switch !== null &&
      sameCell(door.switch.cell, node.cell) &&
      (node.entityId === null || door.switch.entityId === node.entityId),
  );
}

function isRepeatable(repository: GameRepository, node: EventNode): boolean {
  return isRepeatableRestorePoint(repository, node) || isRepeatableDoorSwitch(repository, node);
}

function isOneOff(
  repository: GameRepository,
  node: EventNode,
  triggered: ReadonlySet<string>,
): boolean {
  if (node.objectKind !== "event") return false;
  if (isRepeatable(repository, node)) return false;
  return triggered.has(node.id);
}

/** Mark a one-off event only after its script and all continuations have finished. */
export function finishTriggeredEvent(
  state: GameState,
  node: EventNode,
  repository?: GameRepository,
): void {
  if (node.objectKind !== "event") return;
  if (repository !== undefined && isRepeatable(repository, node)) return;
  state.triggerEvent(node.id);
}

/** The exported map object behind a graph node, or null when the export has no matching row. */
export function eventObjectOf(repository: GameRepository, node: EventNode): EventTrigger | null {
  const map = repository.map(node.mapId);
  if (map === null) return null;
  const events = map.events.filter(
    (event) => event.scriptId === node.scriptId && sameCell(event.cell, node.cell),
  );
  if (node.entityId !== null) {
    const exact = events.find((event) => event.entityId === node.entityId);
    if (exact !== undefined) return exact;
  }
  return events.length === 1 ? (events[0] ?? null) : null;
}

/**
 * How this node starts, from task 40's single data-layer answer. NPC nodes have no
 * EventTrigger row, but object_type 6 is the documented confirm-only NPC type.
 */
export function triggerModeOfNode(repository: GameRepository, node: EventNode): TriggerMode {
  if (node.objectKind === "npc") {
    return triggerModeOf({ objectType: 6, scriptId: node.scriptId, inline: false, solid: false });
  }
  const object = eventObjectOf(repository, node);
  if (object === null) return "unknown";
  return triggerModeOf(object);
}

function triggerModeMatches(
  state: GameState,
  repository: GameRepository,
  node: EventNode,
  trigger: SimEventTrigger,
): boolean {
  const mode = triggerModeOfNode(repository, node);
  if (mode === "unknown") {
    const object = eventObjectOf(repository, node);
    const basis = object === null ? "导出数据里找不到对应的事件对象" : triggerBasisOf(object);
    state.note(
      `地图 ${node.mapId} 事件「${node.objectName}」触发方式未知，不触发：${basis}` +
        `（脚本 ${node.scriptName}）`,
    );
    return false;
  }
  const ignoreTransport = trigger.kind === "step" && trigger.ignoreTransport === true;
  if (
    trigger.kind !== "battle-end" &&
    !ignoreTransport &&
    !transportAllows(state, repository, node)
  ) {
    return false;
  }
  switch (trigger.kind) {
    case "step":
      return mode === "step";
    case "confirm":
      return mode === "confirm";
    case "map-enter":
      // Arriving on a stepped event region is a step; an auto event layer runs by itself.
      return mode === "step" || mode === "auto";
    case "battle-end":
      return true;
  }
}

/**
 * `target_transportation_ids` on an event is the same allow-list as on an exit (task 53).
 * Map 189's chocobo-wait event allows only chocobo; walking over it must not dismount the
 * party and strand the bird inside, which made world-map 1→191 unreachable.
 */
function transportAllows(state: GameState, repository: GameRepository, node: EventNode): boolean {
  const object = eventObjectOf(repository, node);
  if (object === null) return true;
  const allowed = object.allowedTransport;
  const required = object.requiresVehicle;
  if (allowed === undefined && required === undefined) return true;
  const current = travelMode(state.snapshot());
  if (allowed !== undefined) {
    return allowed.some((kind) => (kind === "walk" ? current === "walk" : kind === current));
  }
  return required === current;
}

/**
 * A `ChangeScriptAtOnTrigger` recorded by effects.ts replaces this object's script on its next
 * trigger. The flag graph does not inline that target, so find its node and use those effects.
 */
function overrideNode(state: GameState, graph: FlagGraph, node: EventNode): EventNode {
  const script = state.scriptOverride(node.id);
  if (script === undefined) return node;
  const candidates = graph.nodes.filter(
    (candidate) => candidate.mapId === node.mapId && candidate.scriptName === script,
  );
  if (candidates.length === 0) {
    throw new Error(`假游戏换脚本失败：地图 ${node.mapId} 的旗标图里没有脚本 ${script} 的节点`);
  }
  if (candidates.length > 1) {
    throw new Error(
      `假游戏换脚本失败：地图 ${node.mapId} 的脚本 ${script} 有 ${candidates.length} 个节点，不能确定`,
    );
  }
  return candidates[0] ?? node;
}

function sameCell(left: CellTuple | null, right: CellTuple | null): boolean {
  if (left === null || right === null) return false;
  return left[0] === right[0] && left[1] === right[1];
}
