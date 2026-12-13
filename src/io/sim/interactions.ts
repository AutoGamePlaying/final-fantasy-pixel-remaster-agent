/**
 * Confirm-key interactions of the offline fake game (docs/migration-plan.md §2 principles 1–2,
 * §6 M4). The party faces a cell and the fake game uses the exported objects on the cell in
 * front: chests open once per chest flag, NPCs with a script replay that script, save points are
 * recognized, and story events that are not chests or NPCs belong to events.ts. A restore point
 * is not special: its same-cell event object decides whether it is stepped on or confirmed, and
 * its own script does the healing and dialog (11-24 live map 192).
 */

import {
  actionDirectionAllows,
  actionSideOfFacing,
  actionSideText,
  triggerModeOf,
  type EventNode,
  type FlagGraph,
  type GameMapChest,
} from "../../data/index.ts";
import type { CellObjectsQuery, GameRepository } from "./repository.ts";
import type { GameState } from "./state.ts";
import type { Facing, CellTuple, ItemStack } from "./types.ts";
import { applyEventEffects, EventLayers, type ApplyEventEffectsResult } from "./effects.ts";
import {
  cellInFront,
  findTriggeredEvents,
  finishTriggeredEvent,
  type ConfirmEventTrigger,
  type TriggeredEvent,
} from "./events.ts";

export type InteractionKind = "chest" | "npc" | "event" | "save" | "none";

export interface InteractionOptions {
  /** Shared event-layer recorder; use the same one as events.ts. */
  readonly layers?: EventLayers;
  /** Replay one node's effects; the story module uses this to own battles, choices and layers. */
  readonly apply?: (event: TriggeredEvent) => ApplyEventEffectsResult;
  /** Story nodes the confirm should leave to another rule, e.g. a touch jump's own script. */
  readonly ignore?: (node: EventNode) => boolean;
  /** Open a clerk's exported product group when the NPC has no script of its own. */
  readonly openShop?: (shopId: number) => void;
  readonly signal?: AbortSignal;
}

export interface InteractionResult {
  readonly kind: InteractionKind;
  readonly cell: CellTuple;
  readonly opened: boolean;
  readonly item: ItemStack | null;
  readonly money: number;
  readonly events: readonly TriggeredEvent[];
  readonly applied: readonly ApplyEventEffectsResult[];
  readonly reason: string | null;
}

export function interactAt(
  state: GameState,
  repository: GameRepository,
  graph: FlagGraph,
  trigger: ConfirmEventTrigger,
  options: InteractionOptions = {},
): InteractionResult {
  const target = cellInFront(trigger.cell, trigger.facing);
  const objects = repository.objectsOn(trigger.mapId, target, state);
  const layers = options.layers ?? new EventLayers();
  const side = actionSideOfFacing(trigger.facing);
  const chest = objects.chests[0];
  if (chest !== undefined) {
    if (!actionDirectionAllows(chest.acceptActionDirection, side)) {
      return noReaction(target, trigger.facing, chest.name);
    }
    return openChest(state, repository, trigger.mapId, target, chest);
  }
  const hidden = objects.hiddenItems[0];
  // An unflagged hidden item with a script is a script-driven object, not a chest: its
  // GetItem/SetFlag effects live in the bound event script (map 40's (38,20) sc_e_0362_1 is
  // one). Treating it as a chest refused it for lacking a flag and never ran the script, so
  // the station saw no change. Let the event path below replay the script and pause on its
  // dialog/choice like any other confirm event.
  if (hidden !== undefined) {
    if (!actionDirectionAllows(hidden.acceptActionDirection, side)) {
      return noReaction(target, trigger.facing, "隐藏道具");
    }
    if (hidden.flagId !== null || hidden.script === null) {
      return openChest(state, repository, trigger.mapId, target, hidden);
    }
  }
  const npc = objects.npcs[0];
  if (npc !== undefined) {
    return interactNpc(state, repository, graph, trigger, target, npc, options, layers, false);
  }
  const save = objects.savePoints[0];
  if (save !== undefined) {
    if (!actionDirectionAllows(save.acceptActionDirection, side)) {
      return noReaction(target, trigger.facing, save.name);
    }
    return empty("save", target, `存档点「${save.name}」只被识别，假游戏不写存档`);
  }
  const confirmEvents = objects.events.filter((event) => triggerModeOf(event) === "confirm");
  if (
    confirmEvents.length > 0 &&
    !confirmEvents.some((event) => actionDirectionAllows(event.acceptActionDirection, side))
  ) {
    return noReaction(target, trigger.facing, confirmEvents[0]?.name ?? "事件");
  }
  const events = findTriggeredEvents(state, repository, graph, trigger).filter(
    (event) => event.node.objectKind === "event" && options.ignore?.(event.node) !== true,
  );
  if (events.length > 0) {
    return runEvents("event", state, events, target, repository, options, layers);
  }
  // An NPC behind a counter (FF5's RelayInteraction cell, e.g. map 43/45 shop clerks and 12-13
  // map 31 Beginner's Hall receptionist). The counter cell in front is unwalkable and has no
  // exported interactive object of its own; the player talks to the NPC one cell beyond it.
  // Check a shop clerk before scripted NPCs: map 37 has both the active shop clerk (entity 1)
  // and a late-game event-layer NPC (entity 31, ev_e_0175) on the same cell behind the counter.
  const beyond = cellInFront(target, trigger.facing);
  if (!repository.canWalk(trigger.mapId, target, null, state).walkable) {
    const beyondNpcs = repository.objectsOn(trigger.mapId, beyond, state).npcs;
    const clerk = beyondNpcs.find((candidate) => candidate.shopId !== null);
    if (clerk !== undefined && clerk.shopId !== null) {
      if (options.openShop === undefined) {
        throw new Error(`假游戏店员「${clerk.name}」的商店 ${clerk.shopId} 没有打开入口`);
      }
      options.openShop(clerk.shopId);
      return empty("npc", target, `隔着柜台打开商店 ${clerk.shopId}`);
    }
    const relayNpc = beyondNpcs[0];
    if (relayNpc !== undefined) {
      return interactNpc(
        state,
        repository,
        graph,
        { ...trigger, cell: target },
        beyond,
        relayNpc,
        options,
        layers,
        true,
      );
    }
  }
  return empty("none", target, `格子 (${target[0]},${target[1]}) 没有可交互对象`);
}

function interactNpc(
  state: GameState,
  repository: GameRepository,
  graph: FlagGraph,
  trigger: ConfirmEventTrigger,
  npcCell: CellTuple,
  npc: CellObjectsQuery["npcs"][number],
  options: InteractionOptions,
  layers: EventLayers,
  acrossCounter: boolean,
): InteractionResult {
  const side = actionSideOfFacing(trigger.facing);
  if (!actionDirectionAllows(npc.acceptActionDirection, side)) {
    return noReaction(npcCell, trigger.facing, npc.name);
  }
  const atCell = findTriggeredEvents(state, repository, graph, trigger);
  const npcEvents = atCell.filter((event) => event.node.objectKind === "npc");
  const events = npcEvents.length > 0 ? npcEvents : atCell;
  if (events.length === 0) {
    if (npc.shopId !== null) {
      if (options.openShop === undefined) {
        throw new Error(`假游戏店员「${npc.name}」的商店 ${npc.shopId} 没有打开入口`);
      }
      options.openShop(npc.shopId);
      return empty("npc", npcCell, `${acrossCounter ? "隔着柜台" : ""}打开商店 ${npc.shopId}`);
    }
    if (npc.messageKey !== null) {
      state.openDialog(npc.messageKey);
      return empty("npc", npcCell, `对话 ${npc.messageKey}`);
    }
    return empty("npc", npcCell, "这个 NPC 没有脚本，只算搭话");
  }
  return runEvents("npc", state, events, npcCell, repository, options, layers);
}

/** Wrong side means the real game's confirm has no reaction at all. */
function noReaction(cell: CellTuple, facing: Facing, name: string): InteractionResult {
  return empty(
    "none",
    cell,
    `方向不对：不能从${actionSideText(actionSideOfFacing(facing))}边调查「${name}」，没有反应`,
  );
}

function openChest(
  state: GameState,
  repository: GameRepository,
  mapId: number,
  cell: CellTuple,
  chest: Pick<GameMapChest, "cell" | "contentId" | "contentNum" | "flagId">,
): InteractionResult {
  if (chest.flagId === null) {
    return {
      ...empty("chest", cell, "宝箱没有旗标，假游戏不能保证只开一次"),
      opened: false,
    };
  }
  if (state.isChestOpen(mapId, chest.flagId)) {
    return {
      ...empty("chest", cell, "宝箱已经开过，再按也没有效果"),
      opened: false,
    };
  }
  const count = chest.contentNum !== null && chest.contentNum > 0 ? chest.contentNum : 1;
  const item = repository.gameData().items.find((candidate) => candidate.id === chest.contentId);
  if (item?.kind === "gil") {
    state.openChest(mapId, chest.flagId);
    state.addMoney(count);
    return {
      ...empty("chest", cell, null),
      opened: true,
      item: { itemId: chest.contentId, count },
      money: count,
    };
  }
  state.openChest(mapId, chest.flagId, { itemId: chest.contentId, count });
  return {
    ...empty("chest", cell, null),
    opened: true,
    item: { itemId: chest.contentId, count },
  };
}

function runEvents(
  kind: InteractionKind,
  state: GameState,
  events: readonly TriggeredEvent[],
  cell: CellTuple,
  repository: GameRepository,
  options: InteractionOptions,
  layers: EventLayers,
): InteractionResult {
  const applied: ApplyEventEffectsResult[] = [];
  for (const event of events) {
    const result =
      options.apply?.(event) ??
      applyEventEffects(state, event.effects, {
        repository,
        layers,
        signal: options.signal,
        eventId: event.node.id,
      });
    applied.push(result);
    if (result.status !== "done") break;
    // Without the story module this is the whole replay; mark after it finished, not on lookup.
    finishTriggeredEvent(state, event.node, repository);
  }
  return {
    ...empty(kind, cell, null),
    events,
    applied,
  };
}

function empty(kind: InteractionKind, cell: CellTuple, reason: string | null): InteractionResult {
  return {
    kind,
    cell,
    opened: false,
    item: null,
    money: 0,
    events: [],
    applied: [],
    reason,
  };
}
