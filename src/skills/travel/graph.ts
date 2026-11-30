/**
 * Static map graph over the game data (docs/game-split.md §3.2 `mapPath` and its block/world
 * zone helpers, §4 `skills/travel/graph.findMapPath`). It never reads an atlas: exits,
 * landing points, collision regions and world terrain all come from data. Only the trip's
 * `unavailable` edges and observed landings are passed in.
 */

import {
  LAYER_Z,
  allConditions,
  buildMapRegion,
  buildWorldZones,
  conditionOfEntity,
  evaluatePath,
  findExitLanding,
  formatPath,
  mapLayerAt,
  worldZoneAt,
  type Cell,
  type FlagState,
  type GameData,
  type GameMapFile,
  type LocatedExit,
  type MapExit,
  type MapRegion,
  type PathCondition,
  type ScriptMapEdge,
  type TransportKind,
  type VehicleKind,
  type WorldMode,
  type WorldZones,
} from "../../data/index.ts";
import type { MapHop, ObservedLanding, TravelRide } from "./types.ts";

export type MapPathGapKind =
  "vehicle" | "script-edge" | "unknown-region" | "missing-landing" | "missing-zone" | "goal-region";

export interface MapPathGap {
  readonly kind: MapPathGapKind;
  readonly mapId: number;
  readonly cell: Cell | null;
  readonly toMap: number | null;
  readonly detail: string;
}

export type MapPathFailureKind =
  "no-route" | "missing-data" | "goal-region" | "same-map-unreachable";

export interface MapPathFailure {
  readonly kind: MapPathFailureKind;
  readonly detail: string;
  readonly gaps: readonly MapPathGap[];
}

export type MapPathResult =
  | {
      readonly kind: "found";
      readonly hops: readonly MapHop[];
      readonly sameMap: boolean;
      /** Data notes from script edges left unused (unreadable flags/condition, uncertain). */
      readonly notes: readonly string[];
    }
  | { readonly kind: "failed"; readonly reason: MapPathFailure };

export interface MapPathOptions {
  readonly data: GameData;
  readonly from: number;
  readonly to: number;
  readonly start?: Cell | null;
  readonly startLayer?: number | null;
  /** The cell the caller will walk to after the last hop; the landing must reach it. */
  readonly goal?: Cell | null;
  readonly goalLayer?: number | null;
  /** Vehicles that can cross the world map now; the caller reads them before planning. */
  readonly worldModes: readonly WorldMode[];
  /** Edges that failed in this trip, keyed by `mapEdgeKey`. */
  readonly unavailable?: ReadonlySet<string>;
  /** Landings actually observed in this trip, keyed by `exitEdgeKey`. */
  readonly landings?: ReadonlyMap<string, ObservedLanding>;
  /** Caller-supplied lifts the data layer does not export. */
  readonly rides?: readonly TravelRide[];
  /** Script-driven ChangeMap edges from `data/script.loadScriptMapEdges`. */
  readonly scriptEdges?: readonly ScriptMapEdge[];
  /**
   * Story flags the caller read before planning (`flagKey` format). Absent or null means
   * unreadable: an edge whose condition needs a flag is treated as uncertain and not used.
   */
  readonly flags?: FlagState | null;
  /** The vehicle the party is on at the start, if a previous exit put it there. */
  readonly startRide?: WorldMode | null;
}

export interface MapWorld {
  readonly data: GameData;
  readonly maps: ReadonlyMap<number, GameMapFile>;
  readonly exits: ReadonlyMap<number, readonly LocatedExit[]>;
  readonly rides: ReadonlyMap<number, readonly TravelRide[]>;
  readonly scriptEdges: ReadonlyMap<number, readonly ScriptMapEdge[]>;
}

/** Static caches for one plan; never persisted and never shared between trips. */
export interface GraphCache {
  readonly regions: Map<string, MapRegion | null>;
  readonly zones: Map<string, WorldZones | null>;
}

export function createGraphCache(): GraphCache {
  return { regions: new Map(), zones: new Map() };
}

export function mapWorld(
  data: GameData,
  rides: readonly TravelRide[] = [],
  scriptEdges: readonly ScriptMapEdge[] = [],
): MapWorld {
  const maps = new Map<number, GameMapFile>();
  for (const map of data.maps) maps.set(map.id, map);
  const exits = new Map<number, LocatedExit[]>();
  for (const exit of data.exits) {
    const rows = exits.get(exit.mapId) ?? [];
    rows.push(exit);
    exits.set(exit.mapId, rows);
  }
  const byMap = new Map<number, TravelRide[]>();
  for (const ride of rides) {
    const rows = byMap.get(ride.from) ?? [];
    rows.push(ride);
    byMap.set(ride.from, rows);
  }
  const edgesByMap = new Map<number, ScriptMapEdge[]>();
  for (const edge of scriptEdges) {
    const rows = edgesByMap.get(edge.mapId) ?? [];
    rows.push(edge);
    edgesByMap.set(edge.mapId, rows);
  }
  return { data, maps, exits, rides: byMap, scriptEdges: edgesByMap };
}

export function isWorldMap(world: MapWorld, mapId: number): boolean {
  return world.maps.get(mapId)?.world !== undefined;
}

export function exitsOf(world: MapWorld, mapId: number): readonly LocatedExit[] {
  return world.exits.get(mapId) ?? [];
}

export function ridesOf(world: MapWorld, mapId: number): readonly TravelRide[] {
  return world.rides.get(mapId) ?? [];
}

export function scriptEdgesOf(world: MapWorld, mapId: number): readonly ScriptMapEdge[] {
  return world.scriptEdges.get(mapId) ?? [];
}

/** A script edge tried from one region gets its own per-trip key. */
export function scriptEdgeKey(from: number, cell: Cell, to: number, scriptId: number): string {
  return `${from}:${cell[0]},${cell[1]}:${to}:script:${scriptId}`;
}

/** The static landing of one exit, or null when the data cannot resolve it. */
export function landingOf(
  world: MapWorld,
  sourceMap: number,
  exit: MapExit,
): ObservedLanding | null {
  const landing = findExitLanding(world.maps, sourceMap, exit);
  return landing === null ? null : { cell: landing.cell, layer: landing.layer };
}

/** The height an exit's collision-layer name names; null for an unknown/absent name. */
export function exitLayer(exit: MapExit): number | null {
  return exit.layer === null || exit.layer === undefined ? null : (LAYER_Z.get(exit.layer) ?? null);
}

/** One exit edge, independent of the region it is tried from. */
export function exitEdgeKey(from: number, cell: Cell, to: number): string {
  return `${from}:${cell[0]},${cell[1]}:${to}:exit`;
}

/**
 * An exit tried from one region is only closed there (old task 74): the same exit may still
 * work after entering the map somewhere else. `at` null means "landing unknown", which never
 * matches a key and keeps the optimistic "try it and see".
 */
export function mapEdgeKey(
  from: number,
  at: Cell | null,
  cell: Cell,
  to: number,
  kind: "exit" | "ride" | "script" = "exit",
): string {
  const where = at === null ? "?" : `${at[0]},${at[1]}`;
  return `${from}@${where}:${cell[0]},${cell[1]}:${to}:${kind}`;
}

export type StaticReach =
  | { readonly kind: "reachable" }
  | { readonly kind: "unreachable" }
  | { readonly kind: "unknown"; readonly detail: string };

function regionAt(
  world: MapWorld,
  mapId: number,
  center: Cell,
  cache: GraphCache,
): MapRegion | null {
  const key = `${mapId}:${center[0]},${center[1]}`;
  const cached = cache.regions.get(key);
  if (cached !== undefined) return cached;
  const file = world.maps.get(mapId);
  const region = file === undefined ? null : buildMapRegion(file, { center });
  cache.regions.set(key, region);
  return region;
}

function zonesFor(
  world: MapWorld,
  mapId: number,
  modes: readonly WorldMode[],
  cache: GraphCache,
): WorldZones | null {
  const key = `${mapId}:${modes.join(",")}`;
  const cached = cache.zones.get(key);
  if (cached !== undefined) return cached;
  const map = world.maps.get(mapId)?.world;
  const zones = map === undefined ? null : buildWorldZones(map, modes);
  cache.zones.set(key, zones);
  return zones;
}

/** The zone exactly at the cell; a sea/land check must not borrow a neighbour's zone. */
export function worldZoneAtCell(
  world: MapWorld,
  mapId: number,
  cell: Cell,
  modes: readonly WorldMode[],
  cache: GraphCache,
): number | null {
  const zones = zonesFor(world, mapId, modes, cache);
  return zones === null ? null : worldZoneAt(zones, cell);
}

/** The zone at the cell or one of its four neighbours; an entrance can sit just outside. */
export function worldZoneNear(
  world: MapWorld,
  mapId: number,
  cell: Cell,
  modes: readonly WorldMode[],
  cache: GraphCache,
): number | null {
  const zones = zonesFor(world, mapId, modes, cache);
  if (zones === null) return null;
  const direct = worldZoneAt(zones, cell);
  if (direct !== null) return direct;
  const neighbours: readonly Cell[] = [
    [cell[0] + 1, cell[1]],
    [cell[0] - 1, cell[1]],
    [cell[0], cell[1] + 1],
    [cell[0], cell[1] - 1],
  ];
  for (const neighbour of neighbours) {
    const zone = worldZoneAt(zones, neighbour);
    if (zone !== null) return zone;
  }
  return null;
}

/**
 * Whether one map's own static layers take the party from `from` to `goal`. A missing map
 * region or an off-grid cell is `unknown`, not "disconnected" (§7 item 8): the live walk may
 * still know a stair the collision data does not. Exit reachability uses the real layered
 * search, never "the whole map is one block" (T:1011).
 */
export function staticReach(
  world: MapWorld,
  mapId: number,
  from: ObservedLanding,
  goal: Cell,
  goalLayer: number | null,
  cache: GraphCache,
): StaticReach {
  if (isWorldMap(world, mapId)) {
    const zones = zonesFor(world, mapId, ["walk"], cache);
    if (zones === null) {
      return { kind: "unknown", detail: `世界地图 ${mapId} 没有地形数据` };
    }
    const fromZone = worldZoneAt(zones, from.cell);
    if (fromZone === null) {
      return { kind: "unknown", detail: `世界地图 ${mapId} 的起点不在步行区` };
    }
    const goalZone = worldZoneAt(zones, goal);
    // A sea entrance or another non-walk cell is not reachable on foot; a vehicle hop has to
    // take the party there instead of pretending "no zone" means "no evidence".
    if (goalZone === null) return { kind: "unreachable" };
    return fromZone === goalZone ? { kind: "reachable" } : { kind: "unreachable" };
  }
  const file = world.maps.get(mapId);
  // A wall-centered start is only forced open when it touches real floor. An isolated wall
  // cell is an unproven start (a stale post-map-change cell), not a one-cell region that makes
  // every exit unreachable (11-24, 193 (15,2) from the previous map).
  if (
    file !== undefined &&
    mapLayerAt(file, from.cell) === null &&
    !neighboursOf(from.cell).some((neighbour) => mapLayerAt(file, neighbour) !== null)
  ) {
    return {
      kind: "unknown",
      detail: `地图 ${mapId} 的起点 (${from.cell[0]}, ${from.cell[1]}) 不在碰撞网格里`,
    };
  }
  const region = regionAt(world, mapId, from.cell, cache);
  if (region === null) {
    return { kind: "unknown", detail: `没有地图 ${mapId} 的碰撞数据` };
  }
  const start = region.blocksAt(from.cell, from.layer);
  const target = region.blocksAt(goal, goalLayer);
  if (start.length === 0 || target.length === 0) {
    return {
      kind: "unknown",
      detail: `地图 ${mapId} 的起点或目标不在静态网格里`,
    };
  }
  return region.reachable(start, goal, goalLayer).ok
    ? { kind: "reachable" }
    : { kind: "unreachable" };
}

/**
 * The world-map terrain a vehicle kind crosses. An object's `target_transportation_ids` is an
 * allow-list and is never read from an exit name (11-24: names found only a few of the 74
 * vehicle-only entrances). `magicalArmor` has no world terrain, so it returns null.
 */
function worldModeOfVehicle(kind: VehicleKind): WorldMode | null {
  switch (kind) {
    case "ship":
    case "chocobo":
    case "blackChocobo":
    case "drake":
    case "airship":
    case "submarine":
      return kind;
    case "magicalArmor":
      return null;
  }
}

/** One transport allow-list entry as a travel mode; null when it has no world terrain. */
export function worldModeOfTransport(kind: TransportKind): WorldMode | null {
  return kind === "walk" ? "walk" : worldModeOfVehicle(kind);
}

/** The ride an exit script leaves the party on; an effect, never the entrance condition. */
function afterModeOf(exit: MapExit): WorldMode | null {
  return exit.vehicleAfterExit === undefined ? null : worldModeOfVehicle(exit.vehicleAfterExit);
}

/** The exit's full allow-list; null means no list, [] means no represented mode. */
function allowedModesOf(exit: MapExit): readonly WorldMode[] | null {
  if (exit.allowedTransport === undefined) return null;
  const modes: WorldMode[] = [];
  for (const kind of exit.allowedTransport) {
    const mode = worldModeOfTransport(kind);
    if (mode !== null && !modes.includes(mode)) modes.push(mode);
  }
  return modes;
}

/** The single required vehicle, from the walk-aware allow-list or the older single field. */
function requiredModeOf(exit: MapExit): WorldMode | null {
  const allowed = allowedModesOf(exit);
  if (allowed !== null) {
    const vehicles = allowed.filter((mode) => mode !== "walk");
    return allowed.includes("walk") || vehicles.length !== 1 ? null : (vehicles[0] ?? null);
  }
  return exit.requiresVehicle === undefined ? null : worldModeOfVehicle(exit.requiresVehicle);
}

interface NodeIdentity {
  readonly mapId: number;
  readonly landing: ObservedLanding | null;
  /** The world block this landing is in; null for an indoor map or an unreadable zone. */
  readonly worldZone: number | null;
  /** A vehicle the previous exit put the party on; null unless predicted by `vehicleAfterExit`. */
  readonly ride: WorldMode | null;
}

interface SearchNode extends NodeIdentity {
  readonly path: readonly MapHop[];
}

function nodeKey(world: MapWorld, node: NodeIdentity): string {
  const ride = node.ride ?? "-";
  if (isWorldMap(world, node.mapId)) {
    return `${node.mapId}@world:${node.worldZone ?? "?"}:${ride}`;
  }
  return node.landing === null
    ? `${node.mapId}@?:${ride}`
    : `${node.mapId}@${node.landing.cell[0]},${node.landing.cell[1]}:${ride}`;
}

/** Modes for one node: the live set plus a vehicle a previous exit put the party on. */
function modesForNode(node: NodeIdentity, worldModes: readonly WorldMode[]): readonly WorldMode[] {
  if (node.ride === null || worldModes.includes(node.ride)) return worldModes;
  return [...worldModes, node.ride];
}

interface Verified {
  readonly ok: boolean;
  readonly proven: boolean;
  readonly detail: string;
}

/**
 * Task 140/171: the last hop must land in the goal's own block, not merely on its map. A
 * landing the data cannot resolve keeps the old optimistic "walk in and see", but says it was
 * not proven.
 */
function lastHopVerified(
  world: MapWorld,
  to: number,
  landing: ObservedLanding | null,
  goal: Cell | null | undefined,
  goalLayer: number | null | undefined,
  cache: GraphCache,
): Verified {
  if (goal === null || goal === undefined) return { ok: true, proven: false, detail: "" };
  if (isWorldMap(world, to)) {
    const zones = zonesFor(world, to, ["walk"], cache);
    if (zones === null) {
      return {
        ok: true,
        proven: false,
        detail: `世界地图 ${to} 没有地形数据,落点没法核对`,
      };
    }
    const targetZone = worldZoneAt(zones, goal);
    const landZone = landing === null ? null : worldZoneAt(zones, landing.cell);
    if (targetZone === null || landZone === null) {
      return {
        ok: true,
        proven: false,
        detail: `世界地图 ${to} 的落点或目标不在步行区`,
      };
    }
    return targetZone === landZone
      ? { ok: true, proven: true, detail: "" }
      : {
          ok: false,
          proven: true,
          detail: `落点 ${landing === null ? "读不到" : `(${landing.cell[0]}, ${landing.cell[1]})`} 不在目标 (${goal[0]}, ${goal[1]}) 的步行区`,
        };
  }
  if (landing === null) {
    return {
      ok: true,
      proven: false,
      detail: `地图 ${to} 的落点没记过,只能进去再看`,
    };
  }
  const reach = staticReach(
    world,
    to,
    { cell: landing.cell, layer: landing.layer },
    goal,
    goalLayer ?? null,
    cache,
  );
  if (reach.kind === "reachable") return { ok: true, proven: true, detail: "" };
  if (reach.kind === "unknown") return { ok: true, proven: false, detail: reach.detail };
  return {
    ok: false,
    proven: true,
    detail: `地图 ${to} 的落点 (${landing.cell[0]}, ${landing.cell[1]}) 到不了目标 (${goal[0]}, ${goal[1]})`,
  };
}

function addGap(gaps: MapPathGap[], gap: MapPathGap): void {
  if (gaps.length >= 12) return;
  if (gaps.some((entry) => entry.detail === gap.detail && entry.cell === gap.cell)) return;
  gaps.push(gap);
}

function addNote(notes: string[], detail: string): void {
  if (notes.length >= 12) return;
  if (!notes.includes(detail)) notes.push(detail);
}

/**
 * A script edge's full condition: the ChangeMap effect's path plus the exported event object's
 * own flag conditions when that row is readable. A null entity condition means the opening flow
 * was unreadable, but the data layer's `uncertain` flag already covers the edges where that
 * makes the condition unusable; unrelated unconditional elevators must stay usable.
 */
function scriptConditionOf(edge: ScriptMapEdge): PathCondition {
  const entity = edge.entityCondition;
  return entity === null
    ? edge.condition
    : allConditions([edge.condition, ...entity.map(conditionOfEntity)]);
}

type ScriptEdgeUse =
  { readonly kind: "usable" } | { readonly kind: "skip"; readonly detail: string | null };

/**
 * Whether one script edge may be used now. The data layer marks incomplete edges; those and
 * conditional edges without readable flags stay unused, never optimistically on.
 */
function scriptEdgeUse(edge: ScriptMapEdge, flags: FlagState | null | undefined): ScriptEdgeUse {
  const label = `地图 ${edge.mapId} ${cellText(edge.cell ?? null)} 的脚本换图边「${edge.objectName}」`;
  if (edge.uncertain) {
    return {
      kind: "skip",
      detail: `${label}不确定（${edge.reason ?? "数据层没有说明原因"}），默认不用`,
    };
  }
  if (edge.toMap === null || edge.landing === null || edge.cell === null) {
    return { kind: "skip", detail: `${label}缺少目标或落点，按不确定不用` };
  }
  const condition = scriptConditionOf(edge);
  if (condition.kind === "unknown") {
    return { kind: "skip", detail: `${label}的条件不完整，按不确定不用` };
  }
  if (condition.kind === "always") return { kind: "usable" };
  if (flags === null || flags === undefined) {
    return {
      kind: "skip",
      detail: `${label}要剧情旗标（${formatPath(condition)}），调用方没给旗标，按不确定不用`,
    };
  }
  const truth = evaluatePath(condition, flags);
  if (truth === "true") return { kind: "usable" };
  if (truth === "false") return { kind: "skip", detail: null };
  return {
    kind: "skip",
    detail: `${label}的条件按当前旗标判不了（${formatPath(condition)}），按不确定不用`,
  };
}

/** A step edge is walked onto; an interact edge needs a reachable neighbour to stand on. */
function scriptTriggerReach(
  world: MapWorld,
  node: SearchNode,
  edge: ScriptMapEdge,
  cache: GraphCache,
): StaticReach {
  if (node.landing === null) return { kind: "unknown", detail: "起点格子读不到" };
  const cell = edge.cell;
  if (cell === null) return { kind: "unknown", detail: "触发格读不到" };
  if (edge.trigger === "step") {
    const layer = edge.layer === null ? null : (LAYER_Z.get(edge.layer) ?? null);
    return staticReach(world, node.mapId, node.landing, cell, layer, cache);
  }
  let unknown: StaticReach | null = null;
  for (const stand of neighboursOf(cell)) {
    const reach = staticReach(world, node.mapId, node.landing, stand, null, cache);
    if (reach.kind === "reachable") return reach;
    if (reach.kind === "unknown") unknown = reach;
  }
  return unknown ?? { kind: "unreachable" };
}

function neighboursOf(cell: Cell): readonly Cell[] {
  return [
    [cell[0] - 1, cell[1]],
    [cell[0] + 1, cell[1]],
    [cell[0], cell[1] - 1],
    [cell[0], cell[1] + 1],
  ];
}

/**
 * A route over the data's exits, script-driven map changes and lifts, or a structured failure.
 * A node is (map, landing) indoors and (map, world zone) on the world map, plus the vehicle a
 * previous exit put the party on. Script edges are only used when their flag condition is true;
 * an unreadable flag state makes them uncertain, never usable.
 */
export function findMapPath(options: MapPathOptions): MapPathResult {
  const scriptEdges = options.scriptEdges ?? [];
  const world = mapWorld(options.data, options.rides ?? [], scriptEdges);
  const cache = createGraphCache();
  const worldModes = options.worldModes;
  const flags = options.flags ?? null;
  const gaps: MapPathGap[] = [];
  const scriptGaps: MapPathGap[] = [];
  const notes: string[] = [];
  const unavailable = options.unavailable ?? new Set<string>();
  const landings = options.landings ?? new Map<string, ObservedLanding>();
  const fromFile = world.maps.get(options.from);
  if (fromFile === undefined) {
    return {
      kind: "failed",
      reason: {
        kind: "missing-data",
        detail: `没有地图 ${options.from} 的静态数据`,
        gaps,
      },
    };
  }
  if (!world.maps.has(options.to)) {
    return {
      kind: "failed",
      reason: {
        kind: "missing-data",
        detail: `没有地图 ${options.to} 的静态数据`,
        gaps,
      },
    };
  }
  const startLanding =
    options.start === null || options.start === undefined
      ? null
      : { cell: options.start, layer: options.startLayer ?? null };
  const startRide = options.startRide ?? null;
  const startModes =
    startRide === null || worldModes.includes(startRide) ? worldModes : [...worldModes, startRide];
  const startZone =
    isWorldMap(world, options.from) && startLanding !== null
      ? worldZoneNear(world, options.from, startLanding.cell, startModes, cache)
      : null;

  if (options.from === options.to) {
    if (options.goal === null || options.goal === undefined) {
      return { kind: "found", hops: [], sameMap: true, notes };
    }
    if (startLanding !== null) {
      const reach = staticReach(
        world,
        options.from,
        startLanding,
        options.goal,
        options.goalLayer ?? null,
        cache,
      );
      if (reach.kind !== "unreachable") {
        return { kind: "found", hops: [], sameMap: true, notes };
      }
    } else {
      // No start cell means no proof that a detour is needed; keep the old "already there".
      return { kind: "found", hops: [], sameMap: true, notes };
    }
  }

  const start: SearchNode = {
    mapId: options.from,
    landing: startLanding,
    worldZone: startZone,
    ride: startRide,
    path: [],
  };
  const queue: SearchNode[] = [start];
  const seen = new Set<string>([nodeKey(world, start)]);
  let head = 0;
  while (head < queue.length) {
    const node = queue[head];
    head += 1;
    if (node === undefined) break;
    const modes = modesForNode(node, worldModes);
    for (const edge of scriptEdgesOf(world, node.mapId)) {
      const use = scriptEdgeUse(edge, flags);
      if (use.kind === "skip") {
        if (use.detail !== null) {
          addNote(notes, use.detail);
          addGap(scriptGaps, {
            kind: "script-edge",
            mapId: node.mapId,
            cell: edge.cell,
            toMap: edge.toMap,
            detail: use.detail,
          });
        }
        continue;
      }
      const toMap = edge.toMap;
      const target = edge.landing;
      if (toMap === null || target === null || edge.cell === null) continue;
      if (
        unavailable.has(
          mapEdgeKey(node.mapId, node.landing?.cell ?? null, edge.cell, toMap, "script"),
        )
      ) {
        continue;
      }
      if (isWorldMap(world, node.mapId)) {
        if (node.worldZone !== null) {
          const zone = worldZoneNear(world, node.mapId, edge.cell, modes, cache);
          if (zone === null || zone !== node.worldZone) continue;
        }
      } else if (node.landing !== null) {
        const reach = scriptTriggerReach(world, node, edge, cache);
        if (reach.kind === "unreachable") continue;
        if (reach.kind === "unknown") {
          addGap(gaps, {
            kind: "unknown-region",
            mapId: node.mapId,
            cell: edge.cell,
            toMap,
            detail: reach.detail,
          });
        }
      }
      const observed = landings.get(scriptEdgeKey(node.mapId, edge.cell, toMap, edge.scriptId));
      const landing = observed ?? { cell: target, layer: edge.landingLayer };
      const hop: MapHop = {
        from: node.mapId,
        to: toMap,
        cell: edge.cell,
        kind: "script",
        name: edge.objectName,
        requiredMode: null,
        afterMode: null,
        landing: landing.cell,
        landingLayer: landing.layer,
        verified: false,
        trigger: edge.trigger,
        scriptId: edge.scriptId,
      };
      if (toMap === options.to) {
        const check = lastHopVerified(
          world,
          options.to,
          landing,
          options.goal,
          options.goalLayer,
          cache,
        );
        if (!check.ok) {
          addGap(gaps, {
            kind: "goal-region",
            mapId: node.mapId,
            cell: edge.cell,
            toMap,
            detail: check.detail,
          });
          continue;
        }
        return {
          kind: "found",
          hops: [...node.path, { ...hop, verified: check.proven }],
          sameMap: options.from === options.to,
          notes,
        };
      }
      const next = nextNode(world, toMap, landing, modes, null, cache, gaps);
      if (next === null) continue;
      const key = nodeKey(world, next);
      if (seen.has(key)) continue;
      seen.add(key);
      queue.push({ ...next, path: [...node.path, hop] });
    }
    for (const exit of exitsOf(world, node.mapId)) {
      if (
        unavailable.has(mapEdgeKey(node.mapId, node.landing?.cell ?? null, exit.cell, exit.toMap))
      ) {
        continue;
      }
      const required = requiredModeOf(exit);
      const allowed = allowedModesOf(exit);
      if (allowed !== null) {
        if (allowed.length === 0) {
          addGap(gaps, {
            kind: "vehicle",
            mapId: node.mapId,
            cell: exit.cell,
            toMap: exit.toMap,
            detail: `地图 ${node.mapId} (${exit.cell[0]}, ${exit.cell[1]}) 的交通方式名单没有能走世界地图的方式`,
          });
          continue;
        }
        if (!allowed.some((mode) => modes.includes(mode))) {
          addGap(gaps, {
            kind: "vehicle",
            mapId: node.mapId,
            cell: exit.cell,
            toMap: exit.toMap,
            detail: `地图 ${node.mapId} (${exit.cell[0]}, ${exit.cell[1]}) 只允许 ${allowed.join("、")}，现在可用 ${modes.join("、")}`,
          });
          continue;
        }
        if (!allowed.includes("walk") && allowed.length !== 1) {
          addGap(gaps, {
            kind: "vehicle",
            mapId: node.mapId,
            cell: exit.cell,
            toMap: exit.toMap,
            detail: `地图 ${node.mapId} (${exit.cell[0]}, ${exit.cell[1]}) 允许 ${allowed.join("、")}，出行只会在名单只有一种交通工具时自动选`,
          });
          continue;
        }
      }
      if (
        allowed === null &&
        (exit.requiresVehicle === "magicalArmor" ||
          (required === null && exit.requiresVehicle !== undefined))
      ) {
        addGap(gaps, {
          kind: "vehicle",
          mapId: node.mapId,
          cell: exit.cell,
          toMap: exit.toMap,
          detail: `地图 ${node.mapId} (${exit.cell[0]}, ${exit.cell[1]}) 要求的交通工具 ${exit.requiresVehicle ?? "?"} 没有世界地形`,
        });
        continue;
      }
      if (required !== null && !modes.includes(required)) {
        addGap(gaps, {
          kind: "vehicle",
          mapId: node.mapId,
          cell: exit.cell,
          toMap: exit.toMap,
          detail: `地图 ${node.mapId} (${exit.cell[0]}, ${exit.cell[1]}) 需要 ${required} 才能走`,
        });
        continue;
      }
      if (isWorldMap(world, node.mapId)) {
        if (node.worldZone !== null) {
          const zone = worldZoneNear(world, node.mapId, exit.cell, modes, cache);
          if (zone === null || zone !== node.worldZone) continue;
        }
      } else if (node.landing !== null) {
        const reach = staticReach(
          world,
          node.mapId,
          node.landing,
          exit.cell,
          exitLayer(exit),
          cache,
        );
        if (reach.kind === "unreachable") continue;
        if (reach.kind === "unknown") {
          addGap(gaps, {
            kind: "unknown-region",
            mapId: node.mapId,
            cell: exit.cell,
            toMap: exit.toMap,
            detail: reach.detail,
          });
        }
      }
      const staticLanding = landingOf(world, node.mapId, exit);
      if (staticLanding === null) {
        addGap(gaps, {
          kind: "missing-landing",
          mapId: node.mapId,
          cell: exit.cell,
          toMap: exit.toMap,
          detail: `地图 ${node.mapId} (${exit.cell[0]}, ${exit.cell[1]}) 到地图 ${exit.toMap} 的落点没记过`,
        });
      }
      const observed = landings.get(exitEdgeKey(node.mapId, exit.cell, exit.toMap));
      const landing = observed ?? staticLanding;
      const afterMode = afterModeOf(exit);
      const hop: MapHop = {
        from: node.mapId,
        to: exit.toMap,
        cell: exit.cell,
        kind: "exit",
        name: exit.name,
        requiredMode: required,
        ...(allowed === null ? {} : { allowedModes: allowed }),
        afterMode,
        landing: landing?.cell ?? null,
        landingLayer: landing?.layer ?? null,
        verified: false,
      };
      if (exit.toMap === options.to) {
        const check = lastHopVerified(
          world,
          options.to,
          landing,
          options.goal,
          options.goalLayer,
          cache,
        );
        if (!check.ok) {
          addGap(gaps, {
            kind: "goal-region",
            mapId: node.mapId,
            cell: exit.cell,
            toMap: exit.toMap,
            detail: check.detail,
          });
          continue;
        }
        return {
          kind: "found",
          hops: [...node.path, { ...hop, verified: check.proven }],
          sameMap: options.from === options.to,
          notes,
        };
      }
      const next = nextNode(world, exit.toMap, landing, modes, afterMode, cache, gaps);
      if (next === null) continue;
      const key = nodeKey(world, next);
      if (seen.has(key)) continue;
      seen.add(key);
      queue.push({ ...next, path: [...node.path, hop] });
    }
    for (const ride of ridesOf(world, node.mapId)) {
      if (
        unavailable.has(
          mapEdgeKey(node.mapId, node.landing?.cell ?? null, ride.cell, ride.to, "ride"),
        )
      ) {
        continue;
      }
      if (isWorldMap(world, node.mapId)) {
        if (node.worldZone !== null) {
          const zone = worldZoneNear(world, node.mapId, ride.cell, modes, cache);
          if (zone === null || zone !== node.worldZone) continue;
        }
      } else if (node.landing !== null) {
        const reach = staticReach(world, node.mapId, node.landing, ride.cell, null, cache);
        if (reach.kind === "unreachable") continue;
      }
      const landing =
        ride.landing === null ? null : { cell: ride.landing, layer: ride.landingLayer };
      const hop: MapHop = {
        from: node.mapId,
        to: ride.to,
        cell: ride.cell,
        kind: "ride",
        name: "",
        requiredMode: null,
        afterMode: null,
        landing: ride.landing,
        landingLayer: ride.landingLayer,
        verified: false,
        direction: ride.direction,
        ...(ride.press === undefined ? {} : { press: ride.press }),
      };
      if (ride.to === options.to) {
        const check = lastHopVerified(
          world,
          options.to,
          landing,
          options.goal,
          options.goalLayer,
          cache,
        );
        if (!check.ok) {
          addGap(gaps, {
            kind: "goal-region",
            mapId: node.mapId,
            cell: ride.cell,
            toMap: ride.to,
            detail: check.detail,
          });
          continue;
        }
        return {
          kind: "found",
          hops: [...node.path, { ...hop, verified: check.proven }],
          sameMap: options.from === options.to,
          notes,
        };
      }
      const next = nextNode(world, ride.to, landing, modes, null, cache, gaps);
      if (next === null) continue;
      const key = nodeKey(world, next);
      if (seen.has(key)) continue;
      seen.add(key);
      queue.push({ ...next, path: [...node.path, hop] });
    }
  }

  for (const gap of scriptGaps) addGap(gaps, gap);
  if (options.from === options.to) {
    return {
      kind: "failed",
      reason: {
        kind: "same-map-unreachable",
        detail: `地图 ${options.from} 里没有从 ${cellText(options.start ?? null)} 到 ${cellText(options.goal ?? null)} 的路,绕别的图也没有走通`,
        gaps,
      },
    };
  }
  if (gaps.some((gap) => gap.kind === "goal-region")) {
    return {
      kind: "failed",
      reason: {
        kind: "goal-region",
        detail: `地图 ${options.to} 的入口落点都到不了目标 ${cellText(options.goal ?? null)}`,
        gaps,
      },
    };
  }
  const dataGap = gaps.some(
    (gap) =>
      gap.kind === "missing-landing" ||
      gap.kind === "missing-zone" ||
      gap.kind === "unknown-region",
  );
  if (dataGap) {
    return {
      kind: "failed",
      reason: {
        kind: "missing-data",
        detail: `地图数据里找不到从 ${options.from} 到 ${options.to} 的完整路线`,
        gaps,
      },
    };
  }
  return {
    kind: "failed",
    reason: {
      kind: "no-route",
      detail: `地图数据里没有从 ${options.from} 到 ${options.to} 的出口路线`,
      gaps,
    },
  };
}

function nextNode(
  world: MapWorld,
  mapId: number,
  landing: ObservedLanding | null,
  worldModes: readonly WorldMode[],
  ride: WorldMode | null,
  cache: GraphCache,
  gaps: MapPathGap[],
): NodeIdentity | null {
  if (!isWorldMap(world, mapId)) return { mapId, landing, worldZone: null, ride };
  const file = world.maps.get(mapId);
  // A world map the data does not describe is still tried as one whole block.
  if (file?.world === undefined) return { mapId, landing, worldZone: null, ride };
  const modes = ride === null || worldModes.includes(ride) ? worldModes : [...worldModes, ride];
  const zone = landing === null ? null : worldZoneNear(world, mapId, landing.cell, modes, cache);
  if (zone === null) {
    addGap(gaps, {
      kind: "missing-zone",
      mapId,
      cell: landing?.cell ?? null,
      toMap: mapId,
      detail: `地图 ${mapId} 的落点没有可通行的世界区`,
    });
    return null;
  }
  return { mapId, landing, worldZone: zone, ride };
}

function cellText(cell: Cell | null): string {
  return cell === null ? "读不到格子" : `(${cell[0]}, ${cell[1]})`;
}
