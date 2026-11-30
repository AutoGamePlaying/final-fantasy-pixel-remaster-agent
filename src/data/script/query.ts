/** Read-only queries over the event flag graph. */

import type { Truth, FlagState } from "./conditions.ts";
import { evaluatePath } from "./conditions.ts";
import type { EventEffect, EventNode, FlagGraph } from "./graph.ts";

export interface QueriedEffect extends EventEffect {
  readonly reachable: Truth;
}

export interface EventQueryResult {
  readonly node: EventNode;
  readonly availability: Truth;
  readonly effects: readonly QueriedEffect[];
}

export function queryEvents(graph: FlagGraph, flags: FlagState): EventQueryResult[] {
  return graph.nodes.map((node) => ({
    node,
    availability: evaluatePath(node.availability, flags),
    effects: node.effects.map((effect) => ({
      ...effect,
      reachable: evaluatePath(effect.path, flags),
    })),
  }));
}

export function triggerableEvents(graph: FlagGraph, flags: FlagState): EventQueryResult[] {
  return queryEvents(graph, flags).filter((result) => result.availability === "true");
}

export function eventsSettingFlag(
  graph: FlagGraph,
  flag: string,
  index: number,
  value?: boolean,
): EventNode[] {
  return graph.nodes.filter((node) =>
    node.writes.some(
      (write) =>
        write.flag === flag &&
        write.index === index &&
        (value === undefined || write.value === value),
    ),
  );
}

export function findEvents(
  graph: FlagGraph,
  selector: { readonly mapId?: number; readonly scriptName?: string; readonly eventId?: string },
): EventNode[] {
  return graph.nodes.filter(
    (node) =>
      (selector.mapId === undefined || node.mapId === selector.mapId) &&
      (selector.scriptName === undefined ||
        node.scriptName.toLowerCase() === selector.scriptName.toLowerCase()) &&
      (selector.eventId === undefined || node.id === selector.eventId),
  );
}
