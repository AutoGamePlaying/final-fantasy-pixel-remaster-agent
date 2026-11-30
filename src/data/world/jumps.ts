/** Directed same-map jump edges and stand cells used by the pure route and region searches. */

import { JUMP_DELTAS } from "../export/jumps.ts";
import type { MapJump } from "../export/types.ts";
import type { Cell, ObservedMove } from "./nav.ts";

/** A step jump is entered in front of its trigger; a touch jump is used from that cell. */
export function jumpStand(jump: MapJump): Cell {
  const [dx, dy] = JUMP_DELTAS[jump.facing];
  return [jump.cell[0] - dx, jump.cell[1] - dy];
}

/** Exported jumps become directed stand-to-landing moves, deduplicated by endpoints. */
export function jumpMoves(jumps: readonly MapJump[]): ObservedMove[] {
  const seen = new Set<string>();
  const moves: ObservedMove[] = [];
  const add = (from: Cell, land: Cell): void => {
    const key = `${from[0]},${from[1]}>${land[0]},${land[1]}`;
    if (seen.has(key)) return;
    seen.add(key);
    moves.push({ from, to: land, how: "调查后跳", kind: "jump" });
  };
  for (const jump of jumps) {
    add(jumpStand(jump), jump.land);
    // A step with no walkable stand can still be triggered by another jump landing on it.
    if (jump.kind === "step") add(jump.cell, jump.land);
  }
  return moves;
}

function directionBetween(from: Cell, to: Cell): "Up" | "Right" | "Down" | "Left" | null {
  if (from[0] === to[0] && from[1] !== to[1]) return to[1] < from[1] ? "Up" : "Down";
  if (from[1] === to[1] && from[0] !== to[0]) return to[0] < from[0] ? "Left" : "Right";
  return null;
}

/** Convert an observed touch link to a jump; an unusable trigger uses its standable neighbour. */
export function jumpsFromObserved(
  moves: readonly ObservedMove[],
  isWalkable: (cell: Cell) => boolean,
): MapJump[] {
  const jumps: MapJump[] = [];
  const seen = new Set<string>();
  for (const move of moves) {
    if (!move.how.includes("调查后跳") || move.kind === "jump") continue;
    const from = move.from;
    const to = move.to;
    let stand: Cell | null = isWalkable(from) ? from : null;
    if (stand === null) {
      for (const [dx, dy] of [
        [1, 0],
        [-1, 0],
        [0, 1],
        [0, -1],
      ] as const) {
        const neighbour: Cell = [from[0] + dx, from[1] + dy];
        if (isWalkable(neighbour)) {
          stand = neighbour;
          break;
        }
      }
    }
    if (stand === null) continue;
    const facing =
      stand[0] === from[0] && stand[1] === from[1]
        ? directionBetween(from, to)
        : directionBetween(stand, from);
    if (facing === null) continue;
    let cell: Cell;
    if (stand[0] === from[0] && stand[1] === from[1]) {
      const delta = JUMP_DELTAS[facing];
      cell = [from[0] + delta[0], from[1] + delta[1]];
      if (cell[0] === to[0] && cell[1] === to[1]) continue;
    } else {
      cell = from;
    }
    const key = `${cell[0]},${cell[1]}:${facing}:${to[0]},${to[1]}`;
    if (seen.has(key)) continue;
    seen.add(key);
    jumps.push({ cell, kind: "touch", facing, land: to, script: "atlas-link" });
  }
  return jumps;
}

export function isJumpMove(move: ObservedMove): boolean {
  return move.kind === "jump" || move.how.includes("跳石") || move.how.includes("调查后跳");
}
