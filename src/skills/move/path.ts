/**
 * Pure path conversions for walking execution (docs/game-split.md §3.1 `expandCorners`,
 * `walkPathCells` and `routeCells`). Planning stays in data/world and plan.ts.
 */

import type { Cell } from "../../data/index.ts";
import type { RouteResult } from "../../io/index.ts";
import type { MoveStep } from "./types.ts";

function sameCell(left: Cell | null, right: Cell | null): boolean {
  return left !== null && right !== null && left[0] === right[0] && left[1] === right[1];
}

function adjacent(left: Cell, right: Cell): boolean {
  return Math.abs(left[0] - right[0]) + Math.abs(left[1] - right[1]) === 1;
}

/** Fill straight segments between turns; a diagonal pair is not a walkable corner route. */
export function expandCorners(route: readonly Cell[]): Cell[] | null {
  const out: Cell[] = [];
  for (const cell of route) {
    const before = out[out.length - 1];
    if (before === undefined || sameCell(before, cell)) {
      out.push(cell);
      continue;
    }
    const dx = cell[0] - before[0];
    const dy = cell[1] - before[1];
    if (dx !== 0 && dy !== 0) return null;
    const stepX = Math.sign(dx);
    const stepY = Math.sign(dy);
    for (let index = 1; index <= Math.abs(dx) + Math.abs(dy); index += 1) {
      out.push([before[0] + stepX * index, before[1] + stepY * index]);
    }
  }
  return out;
}

/** Stop before the first non-adjacent edge; a jump/carry is a separate execution primitive. */
export function walkPathCells(route: readonly Cell[]): Cell[] {
  const out: Cell[] = [];
  for (const cell of route) {
    const before = out[out.length - 1];
    if (before === undefined || sameCell(before, cell) || adjacent(before, cell)) {
      out.push(cell);
      continue;
    }
    break;
  }
  return out;
}

export function moveStepsToCells(route: readonly MoveStep[]): Cell[] {
  return route.map((step) => step.cell);
}

/**
 * 10-27: convert every bridge point relative to the first point, not by rounding each absolute
 * point independently; half-cell offsets otherwise collapse a valid route into duplicates.
 */
export function routeCells(route: RouteResult): Cell[] {
  const start = route.from;
  const first = route.cells[0];
  if (start === null || first === undefined) return [];
  const cells: Cell[] = [];
  for (const point of route.cells) {
    const next: Cell = [
      start[0] + Math.round((point[0] - first[0]) / 16),
      start[1] - Math.round((point[1] - first[1]) / 16),
    ];
    if (!sameCell(cells[cells.length - 1] ?? null, next)) cells.push(next);
  }
  return cells;
}
