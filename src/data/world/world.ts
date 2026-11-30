/**
 * Pure world-map transportation connectivity (M2a). Each vehicle has connected components;
 * components join where two selected vehicles share or neighbour a cell (ship-to-shore transfer).
 */

import type { CellTuple, WorldMapData, WorldMode } from "../export/types.ts";

export const SURFACE_WORLD_MODES: readonly WorldMode[] = ["walk", "ship"];
export const WORLD_MODES: readonly WorldMode[] = [
  "walk",
  "chocobo",
  "blackChocobo",
  "ship",
  "drake",
  "airship",
  "submarine",
];

export interface WorldZones {
  readonly width: number;
  readonly height: number;
  readonly labels: readonly Int32Array[];
  readonly parent: Int32Array;
}

function worldLabels(rows: readonly string[], width: number, height: number): Int32Array {
  const labels = new Int32Array(width * height).fill(-1);
  let next = 0;
  for (const start of labels.keys()) {
    if ((labels[start] ?? -1) >= 0 || rows[Math.floor(start / width)]?.[start % width] !== "1") {
      continue;
    }
    const queue: number[] = [start];
    labels[start] = next;
    for (const index of queue) {
      const x = index % width;
      const y = Math.floor(index / width);
      const neighbours = [
        x + 1 < width ? index + 1 : -1,
        x > 0 ? index - 1 : -1,
        y + 1 < height ? index + width : -1,
        y > 0 ? index - width : -1,
      ];
      for (const neighbour of neighbours) {
        if (neighbour < 0 || (labels[neighbour] ?? -1) >= 0) continue;
        if (rows[Math.floor(neighbour / width)]?.[neighbour % width] !== "1") continue;
        labels[neighbour] = next;
        queue.push(neighbour);
      }
    }
    next += 1;
  }
  return labels;
}

function worldRoot(parent: Int32Array, value: number): number {
  let root = value;
  while (parent[root] !== root) root = parent[root] ?? root;
  let current = value;
  while (parent[current] !== root) {
    const next = parent[current] ?? root;
    parent[current] = root;
    current = next;
  }
  return root;
}

function worldUnion(parent: Int32Array, left: number, right: number): void {
  const a = worldRoot(parent, left);
  const b = worldRoot(parent, right);
  if (a !== b) parent[b] = a;
}

/**
 * 11-11: every mode numbers components from zero, so shift each later grid before union-find;
 * otherwise unrelated walking and ship components accidentally share a root.
 */
export function buildWorldZones(
  world: WorldMapData,
  modes: readonly WorldMode[],
): WorldZones | null {
  const labels: Int32Array[] = [];
  let count = 0;
  for (const mode of [...new Set(modes)]) {
    const rows = world.modes[mode];
    if (rows === undefined) continue;
    const grid = worldLabels(rows, world.width, world.height);
    let own = 0;
    for (const label of grid) if (label >= own) own = label + 1;
    for (let index = 0; index < grid.length; index += 1) {
      const label = grid[index];
      if (label !== undefined && label >= 0) grid[index] = label + count;
    }
    labels.push(grid);
    count += own;
  }
  if (labels.length === 0) return null;
  const parent = new Int32Array(count);
  for (let index = 0; index < count; index += 1) parent[index] = index;
  for (let left = 0; left < labels.length; left += 1) {
    const first = labels[left];
    if (first === undefined) continue;
    for (let right = left + 1; right < labels.length; right += 1) {
      const second = labels[right];
      if (second === undefined) continue;
      for (let index = 0; index < first.length; index += 1) {
        const a = first[index] ?? -1;
        if (a < 0) continue;
        const x = index % world.width;
        const y = Math.floor(index / world.width);
        const neighbours = [
          index,
          x + 1 < world.width ? index + 1 : -1,
          x > 0 ? index - 1 : -1,
          y + 1 < world.height ? index + world.width : -1,
          y > 0 ? index - world.width : -1,
        ];
        for (const neighbour of neighbours) {
          if (neighbour < 0) continue;
          const b = second[neighbour] ?? -1;
          if (b >= 0) worldUnion(parent, a, b);
        }
      }
    }
  }
  return { width: world.width, height: world.height, labels, parent };
}

export function worldZoneAt(zones: WorldZones, cell: CellTuple): number | null {
  if (cell[0] < 0 || cell[1] < 0 || cell[0] >= zones.width || cell[1] >= zones.height) return null;
  const index = cell[1] * zones.width + cell[0];
  let root = -1;
  for (const labels of zones.labels) {
    const label = labels[index];
    if (label === undefined || label < 0) continue;
    const found = worldRoot(zones.parent, label);
    if (root < 0 || found < root) root = found;
  }
  return root < 0 ? null : root;
}

export function worldPoint(world: WorldMapData, point: number): CellTuple | null {
  return world.points.find((entry) => entry.point === point)?.cell ?? null;
}
