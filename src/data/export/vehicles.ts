/**
 * Vehicle data for M2a exits. The game stores an entrance's allowed vehicle ids in the map
 * object's `target_transportation_ids` property; that is the only entrance condition. Separately,
 * an exit script can select a vehicle with `SetVehicle`/`OnTheVehicle` before `ChangeMap`; that is
 * the ride after the exit, not a requirement (11-23: the old code mixed the two and blocked 54
 * walking airship exits). An id names a row in `Data/Master/transportation.csv`; that row's
 * `type_id` is a `MapConstants.TransportationType` (decompiled game code). Nothing here reads an
 * exit name.
 */

import { isRecord, list, records, text } from "../../shared/index.ts";
import { csvInteger, parseCsvTable } from "./csv.ts";
import { propertyValue } from "./tiled.ts";
import type { NamedJsonFile, TransportKind, VehicleKind } from "./types.ts";

/** MapConstants.TransportationType 1 (Player) is walking, not a vehicle. */
const TYPE_VEHICLES: ReadonlyMap<number, VehicleKind> = new Map([
  [2, "ship"],
  [3, "airship"],
  [6, "submarine"],
  [7, "drake"],
  [8, "airship"],
  [9, "chocobo"],
  [10, "blackChocobo"],
  [11, "chocobo"],
  [12, "magicalArmor"],
]);

/**
 * `transportation.csv` row id -> transport kind, including `walk` for type 1. Unknown type
 * stays absent so callers do not turn it into a guess.
 */
export function parseTransportationModes(csvText: string): Map<number, TransportKind> {
  const modes = new Map<number, TransportKind>();
  for (const row of parseCsvTable(csvText)) {
    const id = csvInteger(row.id);
    const type = csvInteger(row.type_id);
    if (id === null || id <= 0 || type === null) continue;
    if (type === 1) {
      modes.set(id, "walk");
      continue;
    }
    const kind = TYPE_VEHICLES.get(type);
    if (kind !== undefined) modes.set(id, kind);
  }
  return modes;
}

/** Vehicle-only view of `parseTransportationModes`, for callers that cannot use walking. */
export function parseTransportationKinds(csvText: string): Map<number, VehicleKind> {
  const kinds = new Map<number, VehicleKind>();
  for (const [id, mode] of parseTransportationModes(csvText)) {
    if (mode !== "walk") kinds.set(id, mode);
  }
  return kinds;
}

export interface ExitVehicleContext {
  readonly transportationKinds?: ReadonlyMap<number, TransportKind>;
  readonly scriptNames?: ReadonlyMap<number, string>;
  readonly scripts?: readonly NamedJsonFile[];
}

interface ScriptProgram {
  readonly mnemonic: string;
  readonly values: readonly number[];
}

function scriptProgram(value: unknown): readonly ScriptProgram[] | null {
  if (!isRecord(value) || !Array.isArray(value.Mnemonics)) return null;
  const program: ScriptProgram[] = [];
  for (const entry of records(value.Mnemonics)) {
    const operands = isRecord(entry.operands) ? entry.operands : {};
    program.push({
      mnemonic: text(entry.mnemonic) ?? "",
      values: list(operands.iValues).map((item) => csvInteger(item) ?? 0),
    });
  }
  return program;
}

/** A script that mounts a vehicle before leaving carries the vehicle through the exit. */
export function vehicleFromScript(
  value: unknown,
  transportationKinds: ReadonlyMap<number, TransportKind> | undefined,
): VehicleKind | null {
  const program = scriptProgram(value);
  if (program === null) return null;
  const found = new Set<VehicleKind>();
  for (const instruction of program) {
    if (instruction.mnemonic === "ChangeMap") break;
    if (instruction.mnemonic !== "SetVehicle" && instruction.mnemonic !== "OnTheVehicle") continue;
    const id = instruction.values[0];
    if (id === undefined || id <= 1) continue;
    const kind = transportationKinds?.get(id);
    if (kind !== undefined && kind !== "walk") found.add(kind);
  }
  return found.size === 1 ? ([...found][0] ?? null) : null;
}

function transportationIds(value: unknown): number[] {
  if (typeof value === "number" && Number.isInteger(value)) return [value];
  if (typeof value !== "string") return [];
  return value.split(/[,、\s]+/u).flatMap((part) => {
    const id = csvInteger(part);
    return id === null ? [] : [id];
  });
}

interface ParsedTransportationIds {
  /** Distinct kinds in list order; `walk` stays in the list because it is an allowed mode. */
  readonly modes: readonly TransportKind[];
  /** False when any id is unknown, so the list cannot be represented without guessing. */
  readonly complete: boolean;
}

function parseTransportationIds(
  value: unknown,
  transportationKinds: ReadonlyMap<number, TransportKind> | undefined,
): ParsedTransportationIds {
  const ids = transportationIds(value);
  const modes: TransportKind[] = [];
  let complete = ids.length > 0;
  for (const id of ids) {
    // Row 1 is `TransportationType` 1 (walking) even in older maps built without that row.
    const mode = id === 1 ? "walk" : transportationKinds?.get(id);
    if (mode === undefined) {
      complete = false;
      continue;
    }
    if (!modes.includes(mode)) modes.push(mode);
  }
  return { modes, complete };
}

function requiredVehicle(modes: readonly TransportKind[]): VehicleKind | null {
  const vehicles = modes.filter((mode): mode is VehicleKind => mode !== "walk");
  return vehicles.length === 1 ? (vehicles[0] ?? null) : null;
}

/** The full allow-list, or null when the raw list cannot be read without guessing. */
export function allowedTransportFromIds(
  value: unknown,
  transportationKinds: ReadonlyMap<number, TransportKind> | undefined,
): readonly TransportKind[] | null {
  const parsed = parseTransportationIds(value, transportationKinds);
  return parsed.complete && parsed.modes.length > 0 ? parsed.modes : null;
}

/**
 * The one vehicle the entrance requires, only when the list excludes `walk` and names one
 * vehicle kind. A list like `walk,chocobo` accepts walking, so it never requires the bird.
 */
export function vehicleFromIds(
  value: unknown,
  transportationKinds: ReadonlyMap<number, TransportKind> | undefined,
): VehicleKind | null {
  const parsed = parseTransportationIds(value, transportationKinds);
  if (!parsed.complete || parsed.modes.includes("walk")) return null;
  return requiredVehicle(parsed.modes);
}

export interface ObjectTransportFields {
  readonly allowedTransport?: readonly TransportKind[];
  readonly requiresVehicle?: VehicleKind;
}

/** Both exported fields from one object's `target_transportation_ids` property. */
export function transportFieldsForObject(
  object: unknown,
  transportationKinds: ReadonlyMap<number, TransportKind> | undefined,
): ObjectTransportFields {
  const raw = text(propertyValue(object, "target_transportation_ids"));
  if (raw === undefined || raw.trim() === "") return {};
  const parsed = parseTransportationIds(raw, transportationKinds);
  if (!parsed.complete || parsed.modes.length === 0) return {};
  const requires = parsed.modes.includes("walk") ? null : requiredVehicle(parsed.modes);
  return {
    allowedTransport: parsed.modes,
    ...(requires === null ? {} : { requiresVehicle: requires }),
  };
}

function findScript(
  scriptName: string,
  scripts: readonly NamedJsonFile[],
): NamedJsonFile | undefined {
  return scripts.find(
    (script) =>
      script.file === scriptName ||
      script.file === `${scriptName}.json` ||
      script.file.replace(/\.json$/u, "") === scriptName,
  );
}

/** The entrance condition, from the object's own `target_transportation_ids` only. */
export function vehicleRequiredForObject(
  object: unknown,
  transportationKinds: ReadonlyMap<number, TransportKind> | undefined,
): VehicleKind | null {
  return transportFieldsForObject(object, transportationKinds).requiresVehicle ?? null;
}

/** The ride after the exit, from the bound script's SetVehicle/OnTheVehicle before ChangeMap. */
export function vehicleAfterExitForObject(
  object: unknown,
  context: ExitVehicleContext,
): VehicleKind | null {
  const scriptId = csvInteger(propertyValue(object, "script_id"));
  if (scriptId === null || context.scriptNames === undefined || context.scripts === undefined) {
    return null;
  }
  const scriptName = context.scriptNames.get(scriptId);
  if (scriptName === undefined) return null;
  const script = findScript(scriptName, context.scripts);
  return script === undefined ? null : vehicleFromScript(script.value, context.transportationKinds);
}
