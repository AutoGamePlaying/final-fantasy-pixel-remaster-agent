/**
 * Map objects whose scripts create and mount a vehicle. Travel uses this data to hand an NPC or
 * confirm event back to the chapter plan when no parked vehicle exists on the current map.
 */

import { readFile } from "node:fs/promises";
import { join } from "node:path";
import { parseTransportationKinds } from "../export/vehicles.ts";
import {
  verifyGameExport,
  type CellTuple,
  type GameMapFile,
  type Npc,
  type TransportKind,
} from "../export/index.ts";
import { loadGameData } from "../query/load.ts";
import type { EventNode, FlagGraph } from "./graph.ts";
import { loadFlagGraph } from "./load.ts";

export interface VehicleMountEvent {
  readonly mapId: number;
  readonly objectName: string;
  readonly objectKind: EventNode["objectKind"];
  readonly entityId: number | null;
  readonly file: string | null;
  readonly cell: CellTuple | null;
  readonly scriptId: number | null;
  readonly trigger: "confirm";
  readonly vehicle: TransportKind;
}

function mountEffect(
  node: EventNode,
  kinds: ReadonlyMap<number, TransportKind>,
): TransportKind | null {
  let vehicle: TransportKind | null = null;
  let mounts = false;
  for (const entry of node.effects) {
    const effect = entry.effect;
    if (effect.kind === "state-change" && effect.operation === "SetVehicle") {
      const id = effect.operands.iValues[0];
      vehicle = id === undefined ? null : (kinds.get(id) ?? null);
    }
    if (effect.kind === "state-change" && effect.operation === "OnTheVehicle") mounts = true;
    if (effect.kind === "sys-call" && effect.meaning.kind === "vehicle") {
      mounts = effect.meaning.operation === "mount";
    }
  }
  return mounts && vehicle !== "walk" ? vehicle : null;
}

function objectFile(map: GameMapFile | undefined, node: EventNode): string | null {
  if (node.objectKind !== "npc") return node.layer === null ? null : `${node.layer}.json`;
  const npc: Npc | undefined = map?.npcs.find((row) => row.entityId === node.entityId);
  return npc?.file ?? null;
}

export function vehicleMountEvents(
  graph: FlagGraph,
  maps: readonly GameMapFile[],
  transportationKinds: ReadonlyMap<number, TransportKind>,
): readonly VehicleMountEvent[] {
  const mapsById = new Map(maps.map((map) => [map.id, map]));
  const found: VehicleMountEvent[] = [];
  for (const node of graph.nodes) {
    const vehicle = mountEffect(node, transportationKinds);
    if (vehicle === null || node.objectKind !== "npc") continue;
    found.push({
      mapId: node.mapId,
      objectName: node.objectName,
      objectKind: node.objectKind,
      entityId: node.entityId,
      file: objectFile(mapsById.get(node.mapId), node),
      cell: node.cell,
      scriptId: node.scriptId,
      trigger: "confirm",
      vehicle,
    });
  }
  return found;
}

export async function loadVehicleMountEvents(
  game: string,
  env: NodeJS.ProcessEnv = process.env,
): Promise<readonly VehicleMountEvent[]> {
  const { directory } = await verifyGameExport(game, { env });
  const csvPath = join(directory, "Data", "Master", "transportation.csv");
  const [graph, data, csv] = await Promise.all([
    loadFlagGraph(game, env),
    loadGameData(game, { env }),
    readFile(csvPath, "utf8"),
  ]);
  return vehicleMountEvents(graph, data.maps, parseTransportationKinds(csv));
}
