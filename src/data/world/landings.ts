/** Exact exit landing rules over exported maps, including world arrival points (M2a). */

import { LAYER_Z, OPEN } from "./nav.ts";
import type { GameMapFile, GameMapPointEntry, MapExit } from "../export/types.ts";
import type { Cell } from "./nav.ts";
import { worldPoint } from "./world.ts";

export type LandingSource = "point" | "rule";

export interface ExitLanding {
  readonly cell: Cell;
  readonly layer: number | null;
  /** `point`: an exported arrival point named the number; `rule`: reverse-exit inference. */
  readonly source: LandingSource;
}

/** The floor a landing cell is open on, preferring ground over other floors. */
export function mapLayerAt(file: GameMapFile, cell: Cell): number | null {
  for (const name of ["GroundCollision", "BottomCollision", "UpperCollision", "TopCollision"]) {
    const layer = file.collision.find((candidate) => candidate.name === name);
    const row = layer?.rows[cell[1]];
    if (row !== undefined && OPEN.has(row[cell[0]] ?? "")) return LAYER_Z.get(name) ?? null;
  }
  for (const layer of file.collision) {
    const row = layer.rows[cell[1]];
    if (row !== undefined && OPEN.has(row[cell[0]] ?? "")) {
      return LAYER_Z.get(layer.name) ?? null;
    }
  }
  return null;
}

/** PointIn names the number exactly; the exported id is not an array index. */
function pointFor(points: readonly GameMapPointEntry[], toPoint: number): GameMapPointEntry | null {
  return points.find((point) => point.id === toPoint) ?? null;
}

export function findExitLanding(
  maps: ReadonlyMap<number, GameMapFile>,
  sourceMap: number,
  exit: MapExit,
): ExitLanding | null {
  const targetWorldFile = maps.get(exit.toMap);
  const world = targetWorldFile?.world;
  if (world !== undefined && targetWorldFile !== undefined) {
    const source = maps.get(sourceMap);
    // A source map can arrive on the same world from several points (map 129 has both point 1
    // and the black-chocobo point 1001). Pick the worldExits row that matches this exit's
    // toPoint instead of the first one; otherwise a script edge to 1001 landed on point 1 and
    // the route continued from the wrong world cell.
    const candidates = source?.worldExits.filter((candidate) => candidate.to === exit.toMap) ?? [];
    const fromScript =
      candidates.find((candidate) => candidate.point === exit.toPoint) ??
      (candidates.length === 1 ? candidates[0] : undefined);
    const point = fromScript?.point ?? exit.toPoint;
    const cell = point === null ? null : (worldPoint(world, point) ?? null);
    if (cell !== null) {
      return { cell, layer: mapLayerAt(targetWorldFile, cell), source: "point" };
    }
  }
  if (exit.toPoint === null) return null;
  const target = maps.get(exit.toMap);
  if (target === undefined) return null;
  const point = pointFor(target.points ?? [], exit.toPoint);
  if (point !== null) {
    return {
      cell: point.cell,
      layer: point.layer ?? mapLayerAt(target, point.cell),
      source: "point",
    };
  }
  const back = target.exits.filter((candidate) => candidate.toMap === sourceMap);
  const exact = back.find((candidate) => candidate.toPoint === exit.toPoint);
  const samePoint = target.exits.filter((candidate) => candidate.toPoint === exit.toPoint);
  const landing =
    exact ?? (back.length === 1 ? back[0] : samePoint.length === 1 ? samePoint[0] : undefined);
  if (landing === undefined) return null;
  return { cell: landing.cell, layer: mapLayerAt(target, landing.cell), source: "rule" };
}
