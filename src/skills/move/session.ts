/**
 * Mutable state for exactly one move (docs/game-split.md §1 `MoveSession`, §3.1 and §7 item 3).
 * Cuts are directed and scoped by map and height. Nothing here reads, writes or imports an atlas.
 */

import { cellKey, edgeKey } from "../../data/index.ts";
import type { Cell, ObservedMove } from "../../data/index.ts";
import type { BlockedStep, MoveSession, SessionCut } from "./types.ts";

export function createMoveSession(): MoveSession {
  return {
    liveGrids: new Map(),
    cuts: [],
    observations: new Map(),
    movingGimmicks: new Set(),
  };
}

/**
 * 11-03: a confirmed directed cut survives every replan in this move, avoiding repeated collisions.
 * 11-09: the same step on another height remains open. 11-10: an event or entrance refusal is
 * timing evidence, never a permanent wall. Unverified cuts are eligible for live revalidation.
 */
export function recordBlockedStep(session: MoveSession, step: BlockedStep): boolean {
  if (step.target === "event" || step.target === "entrance") return false;
  const edge = edgeKey(step.from, step.to);
  const existing = session.cuts.find(
    (cut) =>
      cut.mapId === step.mapId && cut.layer === step.layer && edgeKey(cut.from, cut.to) === edge,
  );
  const confidence = step.confidence ?? "confirmed";
  if (existing === undefined) {
    session.cuts.push({
      mapId: step.mapId,
      from: step.from,
      to: step.to,
      layer: step.layer,
      confidence,
    });
    return true;
  }
  if (existing.confidence === "unverified" && confidence === "confirmed") {
    session.cuts[session.cuts.indexOf(existing)] = { ...existing, confidence };
    return true;
  }
  return false;
}

export function recordObservedMove(session: MoveSession, mapId: number, move: ObservedMove): void {
  const moves = session.observations.get(mapId) ?? [];
  const duplicate = moves.some(
    (known) =>
      edgeKey(known.from, known.to) === edgeKey(move.from, move.to) &&
      known.kind === move.kind &&
      known.how === move.how &&
      known.layer === move.layer &&
      known.toLayer === move.toLayer,
  );
  if (!duplicate) {
    moves.push(move);
    session.observations.set(mapId, moves);
  }
}

export function clearBlockedSteps(session: MoveSession, mapId?: number): void {
  const kept = session.cuts.filter((cut) => mapId !== undefined && cut.mapId !== mapId);
  session.cuts.splice(0, session.cuts.length, ...kept);
}

/**
 * Remove only unverified cuts contradicted by a fresh grid; confirmed cuts survive replans.
 * 11-09, map 252: one temporary NPC turned (9,13)→(9,14) into a permanent wall; a later grid
 * that shows the edge open revalidates that record instead of closing the corridor forever.
 */
export function revalidateBlockedSteps(
  session: MoveSession,
  mapId: number,
  stillBlocked: (cut: SessionCut) => boolean,
): SessionCut[] {
  const removed = session.cuts.filter(
    (cut) => cut.mapId === mapId && cut.confidence === "unverified" && !stillBlocked(cut),
  );
  if (removed.length > 0) {
    const keys = new Set(removed.map((cut) => cutKey(cut)));
    session.cuts.splice(
      0,
      session.cuts.length,
      ...session.cuts.filter((cut) => !keys.has(cutKey(cut))),
    );
  }
  return removed;
}

export function worldCuts(session: MoveSession, mapId: number): ReadonlySet<string> {
  return new Set(
    session.cuts
      .filter((cut) => cut.mapId === mapId && cut.layer === null)
      .map((cut) => edgeKey(cut.from, cut.to)),
  );
}

export function layeredCuts(
  session: MoveSession,
  mapId: number,
): ReadonlyMap<number, ReadonlySet<string>> {
  const cuts = new Map<number, ReadonlySet<string>>();
  for (const cut of session.cuts) {
    // 11-09: an unknown indoor height cannot be allowed to close the same cell on every floor.
    if (cut.mapId !== mapId || cut.layer === null) continue;
    const edges = new Set(cuts.get(cut.layer) ?? []);
    edges.add(edgeKey(cut.from, cut.to));
    cuts.set(cut.layer, edges);
  }
  return cuts;
}

export function cutTouchesCell(cut: SessionCut, cell: Cell): boolean {
  const key = cellKey(cell[0], cell[1]);
  return cellKey(cut.from[0], cut.from[1]) === key || cellKey(cut.to[0], cut.to[1]) === key;
}

function cutKey(cut: SessionCut): string {
  return `${cut.mapId}:${cut.layer ?? "world"}:${edgeKey(cut.from, cut.to)}`;
}
