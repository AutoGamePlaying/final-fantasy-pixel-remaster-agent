/**
 * Pure connected walking regions from exported collision, events, damage, ToLayer cells and jumps
 * (docs/migration-plan.md §6, M2a). Exit, landing and lift cells all use blocksAt. Cache storage,
 * atlas ownership and Pilot calls deliberately remain outside this data-layer module.
 */

import { isRecord } from "../../shared/index.ts";
import type { GameMapFile, MapJump } from "../export/types.ts";
import {
  LAYER_Z,
  cellKey,
  layeredComponents,
  layeredGrid,
  type Cell,
  type DangerCell,
  type LayerChange,
  type LayeredGrid,
  type ObservedMove,
  type PassageCell,
} from "./nav.ts";
import { isJumpMove, jumpMoves, jumpsFromObserved } from "./jumps.ts";

export interface CollisionSnapshot {
  readonly name?: string;
  readonly searchLayer?: number;
  readonly layers: readonly { readonly name: string; readonly rows: readonly string[] }[];
  readonly source?: string;
  readonly at?: string;
  readonly passages?: readonly PassageCell[];
}

const EMPTY_EVENT_CELLS: ReadonlySet<string> = new Set();
const DEFAULT_BLOCKED_TRUST_COUNT = 3;

export function collisionSnapshot(value: unknown): CollisionSnapshot | null {
  if (!isRecord(value)) return null;
  const layers: { name: string; rows: string[] }[] = [];
  for (const layer of Array.isArray(value.layers) ? value.layers : []) {
    if (!isRecord(layer) || typeof layer.name !== "string" || !Array.isArray(layer.rows)) continue;
    if (!layer.rows.every((row) => typeof row === "string")) continue;
    layers.push({ name: layer.name, rows: [...layer.rows] });
  }
  if (layers.length === 0) return null;
  return {
    ...(typeof value.name === "string" ? { name: value.name } : {}),
    ...(typeof value.searchLayer === "number"
      ? { searchLayer: Math.trunc(value.searchLayer) }
      : {}),
    ...(typeof value.source === "string" ? { source: value.source } : {}),
    ...(typeof value.at === "string" ? { at: value.at } : {}),
    layers,
  };
}

/** GroundHiddenPassage opens GroundCollision; GroundDamage belongs to that same floor. */
function collisionNameFor(valueName: string): string {
  if (valueName.endsWith("HiddenPassage")) {
    return `${valueName.slice(0, -"HiddenPassage".length)}Collision`;
  }
  if (valueName.endsWith("Damage")) {
    return `${valueName.slice(0, -"Damage".length)}Collision`;
  }
  return "Collision";
}

function layerHeight(name: string): number | null {
  return LAYER_Z.get(collisionNameFor(name)) ?? null;
}

function defaultSearchLayer(layers: CollisionSnapshot["layers"]): number {
  const names = new Set(layers.map((layer) => layer.name));
  if (names.has("GroundCollision")) return LAYER_Z.get("GroundCollision") ?? 1;
  if (names.has("BottomCollision")) return LAYER_Z.get("BottomCollision") ?? 0;
  if (names.has("UpperCollision")) return LAYER_Z.get("UpperCollision") ?? 2;
  if (names.has("TopCollision")) return LAYER_Z.get("TopCollision") ?? 2;
  const first = layers[0];
  return first === undefined ? 0 : (LAYER_Z.get(first.name) ?? 0);
}

function setRowCell(rows: string[], x: number, y: number, value: string): void {
  const row = rows[y];
  if (row === undefined || x < 0 || x >= row.length) return;
  rows[y] = `${row.slice(0, x)}${value}${row.slice(x + 1)}`;
}

function openHiddenPassages(file: GameMapFile, layers: { name: string; rows: string[] }[]): void {
  for (const passage of file.hiddenPassages) {
    if (passage.cells.length === 0) continue;
    const wanted = collisionNameFor(passage.name);
    let index = layers.findIndex((layer) => layer.name === wanted);
    if (index < 0 && layers.length === 1) index = 0;
    const layer = layers[index];
    if (layer === undefined) continue;
    const rows = [...layer.rows];
    for (const entry of passage.cells) setRowCell(rows, entry[0], entry[1], "0");
    layers[index] = { name: layer.name, rows };
  }
}

export function passageCellsFromMap(file: GameMapFile): PassageCell[] {
  const found = new Map<string, PassageCell>();
  for (const layer of file.hiddenPassages) {
    const height = layerHeight(layer.name);
    for (const entry of layer.cells) {
      const cell: Cell = [entry[0], entry[1]];
      const key = `${cell[0]},${cell[1]}:${height ?? "*"}`;
      found.set(key, { cell, layer: height });
    }
  }
  return [...found.values()];
}

export function dangerCellsFromMap(file: GameMapFile): DangerCell[] {
  const found = new Map<string, DangerCell>();
  for (const layer of file.damage) {
    const height = layerHeight(layer.name);
    for (const entry of layer.cells) {
      const cell: Cell = [entry[0], entry[1]];
      const key = `${cell[0]},${cell[1]}:${height ?? "*"}`;
      found.set(key, { cell, layer: height });
    }
  }
  return [...found.values()];
}

export function eventCellsFromMap(file: GameMapFile): ReadonlySet<string> {
  return new Set([
    ...file.events.flatMap((event) =>
      event.cell === null ? [] : [cellKey(event.cell[0], event.cell[1])],
    ),
    // A door collision is solid in the live entity list but the party may still need to walk
    // through it after its switch script runs. Keep static planning optimistic, exactly like a
    // story-trigger cell; walking execution re-reads the active entity (task 89).
    ...(file.solids ?? []).map((solid) => cellKey(solid.cell[0], solid.cell[1])),
  ]);
}

export function collisionSnapshotFromMap(file: GameMapFile): CollisionSnapshot | null {
  if (file.collision.length === 0) return null;
  const layers = file.collision.map((layer) => ({ name: layer.name, rows: [...layer.rows] }));
  openHiddenPassages(file, layers);
  const passages = passageCellsFromMap(file);
  return {
    searchLayer: defaultSearchLayer(layers),
    layers,
    ...(passages.length === 0 ? {} : { passages }),
  };
}

export interface RegionBlock {
  readonly id: string;
  readonly risky: number;
  readonly safe: number | null;
  readonly passage: number | null;
}

export interface Reachability {
  readonly ok: boolean;
  readonly risky: boolean;
  readonly passage?: boolean;
}

export interface MapRegion {
  readonly mapId: number;
  readonly layer: number | null;
  blocksAt(cell: Cell, layer: number | null): RegionBlock[];
  reachable(from: readonly RegionBlock[], cell: Cell, layer: number | null): Reachability;
}

function hazardCells(moves: readonly ObservedMove[]): DangerCell[] {
  const found = new Map<string, DangerCell>();
  for (const move of moves) {
    const kind = move.kind ?? "";
    const carries =
      kind === "conveyor" ||
      kind === "fall" ||
      move.how.includes("传送带") ||
      move.how.includes("掉下去");
    if (!carries) continue;
    found.set(cellKey(move.from[0], move.from[1]), {
      cell: move.from,
      layer: move.layer ?? null,
    });
  }
  return [...found.values()];
}

/** Only a blocked step observed trust times is a cut; story-trigger refusals are not walls. */
function trustedCuts(
  moves: readonly ObservedMove[],
  grid: LayeredGrid,
  trust: number,
  eventCells: ReadonlySet<string>,
): Map<number, Set<string>> {
  const cuts = new Map<number, Set<string>>();
  const base = grid.heights.keys().next().value;
  if (base === undefined) return cuts;
  const center = cellKey(grid.center[0], grid.center[1]);
  for (const move of moves) {
    if (move.how !== "走不过去" || (move.count ?? 1) < trust) continue;
    const from = cellKey(move.from[0], move.from[1]);
    const to = cellKey(move.to[0], move.to[1]);
    if (from === center || to === center) continue;
    if (eventCells.has(from) || eventCells.has(to)) continue;
    const layer = move.layer ?? base;
    if (!grid.heights.has(layer)) continue;
    const set = cuts.get(layer) ?? new Set<string>();
    set.add(`${move.from[0]},${move.from[1]}>${move.to[0]},${move.to[1]}`);
    cuts.set(layer, set);
  }
  return cuts;
}

function nodeKey(x: number, y: number, z: number): string {
  return `${x},${y},${z}`;
}

/** Directed jump edges connect component ids without merging them into undirected components. */
function jumpEdges(
  moves: readonly ObservedMove[],
  grid: LayeredGrid,
  blocks: ReadonlyMap<string, number>,
): Map<number, number[]> {
  const edges = new Map<number, number[]>();
  for (const move of moves) {
    if (!move.how.includes("调查后跳")) continue;
    const fromLayers = move.layer === undefined ? [...grid.heights.keys()] : [move.layer];
    for (const fromLayer of fromLayers) {
      const from = blocks.get(nodeKey(move.from[0], move.from[1], fromLayer));
      if (from === undefined) continue;
      const toLayer = move.toLayer ?? fromLayer;
      const to = blocks.get(nodeKey(move.to[0], move.to[1], toLayer));
      if (to === undefined) continue;
      const list = edges.get(from) ?? [];
      if (!list.includes(to)) list.push(to);
      edges.set(from, list);
    }
  }
  return edges;
}

function jumpReaches(
  edges: ReadonlyMap<number, readonly number[]>,
  from: readonly number[],
  target: readonly number[],
): boolean {
  if (from.length === 0 || target.length === 0) return false;
  const seen = new Set<number>(from);
  const queue = [...from];
  for (const id of queue) {
    for (const next of edges.get(id) ?? []) {
      if (seen.has(next)) continue;
      seen.add(next);
      queue.push(next);
    }
  }
  return target.some((id) => seen.has(id));
}

class StaticMapRegion implements MapRegion {
  readonly mapId: number;
  readonly layer: number | null;
  private readonly grid: LayeredGrid;
  private readonly safe: ReadonlyMap<string, number>;
  private readonly passage: ReadonlyMap<string, number>;
  private readonly risky: ReadonlyMap<string, number>;
  private readonly safeJumps: ReadonlyMap<number, readonly number[]>;
  private readonly passageJumps: ReadonlyMap<number, readonly number[]>;
  private readonly riskyJumps: ReadonlyMap<number, readonly number[]>;

  constructor(
    mapId: number,
    grid: LayeredGrid,
    safe: ReadonlyMap<string, number>,
    passage: ReadonlyMap<string, number>,
    risky: ReadonlyMap<string, number>,
    jumps: readonly ObservedMove[],
  ) {
    this.mapId = mapId;
    this.grid = grid;
    this.layer = grid.z;
    this.safe = safe;
    this.passage = passage;
    this.risky = risky;
    this.safeJumps = jumpEdges(jumps, grid, safe);
    this.passageJumps = jumpEdges(jumps, grid, passage);
    this.riskyJumps = jumpEdges(jumps, grid, risky);
  }

  blocksAt(cell: Cell, layer: number | null): RegionBlock[] {
    const layers =
      layer === null ? [...this.grid.heights.keys()] : this.grid.heights.has(layer) ? [layer] : [];
    const found = new Map<string, RegionBlock>();
    for (const z of layers) {
      const key = nodeKey(cell[0], cell[1], z);
      const risky = this.risky.get(key);
      if (risky === undefined) continue;
      const safe = this.safe.get(key) ?? null;
      const passage = this.passage.get(key) ?? null;
      const id = `${risky}:${safe ?? "-"}`;
      found.set(id, { id, risky, safe, passage });
    }
    return [...found.values()];
  }

  reachable(from: readonly RegionBlock[], cell: Cell, layer: number | null): Reachability {
    const target = this.blocksAt(cell, layer);
    // Off-grid doors and old partial data stay optimistic; absence of geometry is not a wall.
    if (target.length === 0 || from.length === 0) return { ok: true, risky: false };
    const fromSafe = from.flatMap((block) => (block.safe === null ? [] : [block.safe]));
    const targetSafe = target.flatMap((block) => (block.safe === null ? [] : [block.safe]));
    if (
      fromSafe.some((id) => targetSafe.includes(id)) ||
      jumpReaches(this.safeJumps, fromSafe, targetSafe)
    ) {
      return { ok: true, risky: false };
    }
    const fromPassage = from.flatMap((block) => (block.passage === null ? [] : [block.passage]));
    const targetPassage = target.flatMap((block) =>
      block.passage === null ? [] : [block.passage],
    );
    if (
      fromPassage.some((id) => targetPassage.includes(id)) ||
      jumpReaches(this.passageJumps, fromPassage, targetPassage)
    ) {
      return { ok: true, risky: false, passage: true };
    }
    const fromRisky = from.map((block) => block.risky);
    const targetRisky = target.map((block) => block.risky);
    if (
      fromRisky.some((id) => targetRisky.includes(id)) ||
      jumpReaches(this.riskyJumps, fromRisky, targetRisky)
    ) {
      return { ok: true, risky: true };
    }
    return { ok: false, risky: false };
  }
}

export interface RegionOptions {
  readonly moves?: readonly ObservedMove[];
  readonly trust?: number;
  readonly dangers?: readonly DangerCell[];
  readonly eventCells?: ReadonlySet<string>;
  readonly jumps?: readonly MapJump[];
  readonly transitions?: readonly LayerChange[];
}

export function buildRegionFromSnapshot(
  mapId: number,
  collision: CollisionSnapshot,
  center: Cell,
  options: RegionOptions = {},
): MapRegion | null {
  const moves = options.moves ?? [];
  const eventCells = options.eventCells ?? EMPTY_EVENT_CELLS;
  const reply = {
    ...collision,
    playerCell: [center[0], center[1]],
    layers: collision.layers.map((layer) => ({ name: layer.name, rows: [...layer.rows] })),
  };
  const hazards = [...hazardCells(moves), ...(options.dangers ?? [])];
  const jumpSeeds = moves.filter((move) => move.kind !== "jump" && move.how.includes("调查后跳"));
  const walkMoves = moves.filter((move) => !isJumpMove(move));
  const grid = layeredGrid(reply, [], options.transitions ?? [], walkMoves, hazards, eventCells);
  if (grid === null) return null;
  const cuts = trustedCuts(
    moves,
    grid,
    Math.max(1, Math.trunc(options.trust ?? DEFAULT_BLOCKED_TRUST_COUNT)),
    eventCells,
  );
  const safe = layeredComponents(grid, new Set(), cuts, false, false);
  const passage = layeredComponents(grid, new Set(), cuts, false, true);
  const risky = layeredComponents(grid, new Set(), cuts, true, true);
  const heights = [...grid.heights.keys()];
  const observedJumps = jumpsFromObserved(jumpSeeds, (cell) =>
    heights.some((z) => safe.has(nodeKey(cell[0], cell[1], z))),
  );
  const jumpLinks = [...jumpMoves(options.jumps ?? []), ...jumpMoves(observedJumps)];
  return new StaticMapRegion(mapId, grid, safe, passage, risky, jumpLinks);
}

export function buildMapRegion(
  file: GameMapFile,
  options: RegionOptions & { readonly center?: Cell } = {},
): MapRegion | null {
  const snapshot = collisionSnapshotFromMap(file);
  if (snapshot === null) return null;
  const eventCells = new Set([...eventCellsFromMap(file), ...(options.eventCells ?? [])]);
  return buildRegionFromSnapshot(file.id, snapshot, options.center ?? [-1, -1], {
    ...options,
    dangers: [...dangerCellsFromMap(file), ...(options.dangers ?? [])],
    eventCells,
    jumps: [...file.jumps, ...(options.jumps ?? [])],
    transitions: [
      ...file.toLayers.map((item) => ({ cell: item.cell, to: item.layer })),
      ...(options.transitions ?? []),
    ],
  });
}
