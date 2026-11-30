/**
 * Script-moved jump objects for M2a. This is the sole jump parser: it follows player Move
 * instructions, ChangeScript chains, timer relocation and chained step stones. 11-12: keeping
 * a second legacy parser in the map exporter silently omitted more than thirty valid jumps.
 */

import { isRecord, list, records, text } from "../../shared/index.ts";
import { csvInteger } from "./csv.ts";
import { objectCell, objectName, objectType, propertyValue, tileLayers } from "./tiled.ts";
import type { CellTuple, JumpFacing, JumpKind, JumpSkip, MapJump, NamedJsonFile } from "./types.ts";

export const JUMP_FACINGS: readonly JumpFacing[] = ["Up", "Right", "Down", "Left"];
export const JUMP_DELTAS: Readonly<Record<JumpFacing, CellTuple>> = {
  Up: [0, -1],
  Right: [1, 0],
  Down: [0, 1],
  Left: [-1, 0],
};

interface ScriptInstruction {
  readonly mnemonic: string;
  readonly values: readonly number[];
  readonly texts: readonly string[];
}

type PlayerSteps = readonly (readonly [direction: number, cells: number])[];

function scriptProgram(value: unknown): readonly ScriptInstruction[] | null {
  if (!isRecord(value) || !Array.isArray(value.Mnemonics)) return null;
  const instructions: ScriptInstruction[] = [];
  for (const entry of records(value.Mnemonics)) {
    const mnemonic = text(entry.mnemonic) ?? "";
    if (mnemonic === "") continue;
    const operands = isRecord(entry.operands) ? entry.operands : {};
    instructions.push({
      mnemonic,
      values: list(operands.iValues).map((item) => csvInteger(item) ?? 0),
      texts: list(operands.sValues).map((item) => text(item) ?? ""),
    });
  }
  return instructions.length === 0 ? null : instructions;
}

/** SetPuppet slot 0 with entity -1001 is the player; its third operand is the script entry. */
function directPaths(instructions: readonly ScriptInstruction[]): Map<JumpFacing, PlayerSteps> {
  const run = (entry: number): PlayerSteps | null => {
    const steps: (readonly [number, number])[] = [];
    const returns: number[] = [];
    const seen = new Set<number>();
    let index = entry;
    for (let guard = 0; guard < 1024; guard += 1) {
      const instruction = instructions[index];
      if (instruction === undefined) break;
      if (seen.has(index)) return null;
      seen.add(index);
      if (instruction.mnemonic === "Move") {
        const direction = instruction.values[0] ?? -1;
        const cells = instruction.values[1] ?? 0;
        if (direction < 0 || direction > 3 || cells <= 0 || cells > 64) return null;
        steps.push([direction, cells]);
        index += 1;
        continue;
      }
      if (instruction.mnemonic === "SetPuppet" && instruction.values[1] === -1001) {
        const target = instruction.values[2] ?? -1;
        if (target < 0 || target >= instructions.length) return null;
        returns.push(index + 1);
        index = target;
        continue;
      }
      if (instruction.mnemonic === "Call") {
        const target = instruction.values[0] ?? -1;
        if (target < 0 || target >= instructions.length) return null;
        returns.push(index + 1);
        index = target;
        continue;
      }
      if (instruction.mnemonic === "Exit" || instruction.mnemonic === "ChangeScript") break;
      if (instruction.mnemonic === "Return") {
        const next = returns.pop();
        if (next === undefined) break;
        index = next;
        continue;
      }
      index += 1;
    }
    return steps.length === 0 ? null : steps;
  };

  const paths = new Map<JumpFacing, PlayerSteps>();
  const branch = instructions.find((item) => item.mnemonic === "BranchByPlayerDirection");
  if (branch !== undefined) {
    // Operands are labels in Up, Right, Down, Left order.
    JUMP_FACINGS.forEach((facing, direction) => {
      const target = branch.values[direction] ?? 0;
      if (target <= 0 || target >= instructions.length) return;
      const steps = run(target);
      if (steps !== null) paths.set(facing, steps);
    });
    return paths;
  }
  const puppet = instructions.find(
    (item) => item.mnemonic === "SetPuppet" && item.values[1] === -1001,
  );
  if (puppet === undefined) return paths;
  const steps = run(puppet.values[2] ?? -1);
  if (steps !== null) for (const facing of JUMP_FACINGS) paths.set(facing, steps);
  return paths;
}

function scriptPrograms(
  scripts: readonly NamedJsonFile[],
): Map<string, readonly ScriptInstruction[]> {
  const programs = new Map<string, readonly ScriptInstruction[]>();
  for (const item of scripts) {
    const name = item.file.replace(/\.json$/u, "");
    const program = scriptProgram(item.value);
    if (program !== null) programs.set(name, program);
  }
  return programs;
}

function stripJson(value: string): string {
  return value.replace(/\.json$/u, "");
}

function scriptPaths(
  instructions: readonly ScriptInstruction[],
  programs: ReadonlyMap<string, readonly ScriptInstruction[]>,
  seen: Set<readonly ScriptInstruction[]>,
): Map<JumpFacing, PlayerSteps> {
  const local = directPaths(instructions);
  const change = instructions.find(
    (item) => item.mnemonic === "ChangeScript" && (item.texts[0] ?? "") !== "",
  );
  if (change === undefined) return local;
  const next = programs.get(stripJson(change.texts[0] ?? ""));
  if (next === undefined || seen.has(next)) return local;
  seen.add(next);
  const more = scriptPaths(next, programs, seen);
  if (local.size === 0) return more;
  const out = new Map<JumpFacing, PlayerSteps>();
  for (const [facing, steps] of local) {
    const after = more.get(facing);
    out.set(facing, after === undefined ? steps : [...steps, ...after]);
  }
  return out;
}

function timerJumpName(instructions: readonly ScriptInstruction[]): string | null {
  const timer = instructions.find(
    (item) => item.mnemonic === "SetTimer" && (item.texts[0] ?? "") !== "",
  );
  return timer === undefined ? null : stripJson(timer.texts[0] ?? "");
}

const JUMP_WALKABLE = new Set(["0", "2", "3", "4", "5"]);

interface JumpLayer {
  readonly width: number;
  readonly height: number;
  readonly walkable: readonly boolean[];
  readonly components: Int32Array;
}

function jumpLayerRows(rows: readonly string[]): JumpLayer | null {
  const height = rows.length;
  const width = rows[0]?.length ?? 0;
  if (width === 0 || height === 0) return null;
  const walkable = new Array<boolean>(width * height).fill(false);
  for (let y = 0; y < height; y += 1) {
    const row = rows[y] ?? "";
    for (let x = 0; x < width; x += 1) {
      walkable[y * width + x] = JUMP_WALKABLE.has(row[x] ?? "");
    }
  }
  const components = new Int32Array(width * height).fill(-1);
  let next = 0;
  const queue: number[] = [];
  for (let start = 0; start < walkable.length; start += 1) {
    if (walkable[start] !== true || components[start] !== -1) continue;
    components[start] = next;
    queue.length = 0;
    queue.push(start);
    for (const index of queue) {
      const x = index % width;
      const y = Math.floor(index / width);
      for (const [dx, dy] of [
        [1, 0],
        [-1, 0],
        [0, 1],
        [0, -1],
      ] as const) {
        const nx = x + dx;
        const ny = y + dy;
        if (nx < 0 || ny < 0 || nx >= width || ny >= height) continue;
        const neighbour = ny * width + nx;
        if (walkable[neighbour] !== true || components[neighbour] !== -1) continue;
        components[neighbour] = next;
        queue.push(neighbour);
      }
    }
    next += 1;
  }
  return { width, height, walkable, components };
}

function jumpCell(layer: JumpLayer, cell: CellTuple): number | null {
  if (cell[0] < 0 || cell[1] < 0 || cell[0] >= layer.width || cell[1] >= layer.height) return null;
  return cell[1] * layer.width + cell[0];
}

function jumpLanding(start: CellTuple, steps: PlayerSteps): CellTuple {
  let x = start[0];
  let y = start[1];
  for (const [direction, cells] of steps) {
    const delta = JUMP_DELTAS[JUMP_FACINGS[direction] ?? "Up"];
    x += delta[0] * cells;
    y += delta[1] * cells;
  }
  return [x, y];
}

function directionBetween(from: CellTuple, to: CellTuple): JumpFacing | null {
  if (from[0] === to[0] && from[1] !== to[1]) return to[1] < from[1] ? "Up" : "Down";
  if (from[1] === to[1] && from[0] !== to[0]) return to[0] < from[0] ? "Left" : "Right";
  return null;
}

export interface JumpParse {
  readonly jumps: readonly MapJump[];
  readonly skipped: readonly JumpSkip[];
}

interface StepTrigger {
  readonly facing: JumpFacing;
  readonly land: CellTuple;
}

interface RawJump {
  readonly cell: CellTuple;
  readonly kind: JumpKind;
  readonly facing: JumpFacing;
  readonly start: CellTuple;
  readonly land: CellTuple;
  readonly script: string;
  readonly exportable: boolean;
}

function triggerFor(
  triggers: ReadonlyMap<string, readonly StepTrigger[]>,
  cell: CellTuple,
  arrival: JumpFacing | null,
  previous: CellTuple,
): StepTrigger | null {
  const found = triggers.get(`${cell[0]},${cell[1]}`);
  if (found === undefined || found.length === 0) return null;
  if (arrival !== null) {
    const exact = found.find((item) => item.facing === arrival);
    if (exact !== undefined) return exact;
  }
  const forward = found.find(
    (item) => item.land[0] !== previous[0] || item.land[1] !== previous[1],
  );
  return forward ?? found[0] ?? null;
}

/** A step trigger runs on arrival, so follow it until the chain reaches a normal cell. */
function chainLanding(
  start: CellTuple,
  landing: CellTuple,
  triggers: ReadonlyMap<string, readonly StepTrigger[]>,
): CellTuple {
  let previous = start;
  let current = landing;
  const seen = new Set<string>([`${start[0]},${start[1]}`, `${landing[0]},${landing[1]}`]);
  for (let guard = 0; guard < 32; guard += 1) {
    const trigger = triggerFor(triggers, current, directionBetween(previous, current), previous);
    if (trigger === null) break;
    const next = trigger.land;
    const key = `${next[0]},${next[1]}`;
    if (seen.has(key)) break;
    seen.add(key);
    previous = current;
    current = next;
  }
  return current;
}

interface Candidate {
  readonly cell: CellTuple;
  readonly name: string;
  readonly scriptId: number;
  readonly kind: JumpKind;
  readonly scriptName: string;
  readonly paths: ReadonlyMap<JumpFacing, PlayerSteps>;
  readonly timer?: boolean;
}

function addTrigger(
  triggers: Map<string, StepTrigger[]>,
  cell: CellTuple,
  trigger: StepTrigger,
): void {
  const key = `${cell[0]},${cell[1]}`;
  const found = triggers.get(key) ?? [];
  if (
    found.some(
      (item) =>
        item.facing === trigger.facing &&
        item.land[0] === trigger.land[0] &&
        item.land[1] === trigger.land[1],
    )
  ) {
    return;
  }
  found.push(trigger);
  triggers.set(key, found);
}

function timerCandidate(
  candidate: Candidate,
  programs: ReadonlyMap<string, readonly ScriptInstruction[]>,
  instructions: readonly ScriptInstruction[],
): Candidate | null {
  const timer = timerJumpName(instructions);
  if (timer === null) return null;
  const timerProgram = programs.get(timer);
  const change = timerProgram?.find(
    (item) => item.mnemonic === "ChangeScript" && (item.texts[0] ?? "") !== "",
  );
  const jumpName = change === undefined ? null : stripJson(change.texts[0] ?? "");
  const jumpProgram = jumpName === null ? undefined : programs.get(jumpName);
  if (jumpProgram === undefined) return null;
  const paths = scriptPaths(jumpProgram, programs, new Set([jumpProgram]));
  const entry = [...paths.entries()][0];
  if (entry === undefined) return null;
  const steps = entry[1];
  const facing = JUMP_FACINGS[steps[0]?.[0] ?? 0] ?? "Down";
  return {
    ...candidate,
    kind: "step",
    scriptName: jumpName ?? candidate.scriptName,
    paths: new Map([[facing, steps]]),
    timer: true,
  };
}

function rawJumps(candidate: Candidate, layers: readonly JumpLayer[]): RawJump[] {
  const raw: RawJump[] = [];
  if (candidate.timer === true) {
    const entry = [...candidate.paths.entries()][0];
    if (entry !== undefined) {
      const [facing, steps] = entry;
      raw.push({
        cell: candidate.cell,
        kind: "step",
        facing,
        start: candidate.cell,
        land: jumpLanding(candidate.cell, steps),
        script: candidate.scriptName,
        exportable: true,
      });
    }
    return raw;
  }
  const hasStand =
    candidate.kind === "step" &&
    layers.some((feature) =>
      JUMP_FACINGS.some((facing) => {
        const delta = JUMP_DELTAS[facing];
        const stand: CellTuple = [candidate.cell[0] - delta[0], candidate.cell[1] - delta[1]];
        const index = jumpCell(feature, stand);
        return index !== null && feature.walkable[index] === true;
      }),
    );
  if (candidate.kind === "step" && !hasStand) {
    const entry = [...candidate.paths.entries()][0];
    if (entry !== undefined) {
      const steps = entry[1];
      const facing = JUMP_FACINGS[steps[0]?.[0] ?? 0] ?? "Down";
      raw.push({
        cell: candidate.cell,
        kind: "step",
        facing,
        start: candidate.cell,
        land: jumpLanding(candidate.cell, steps),
        script: candidate.scriptName,
        exportable: true,
      });
    }
    return raw;
  }
  for (const feature of layers) {
    const cellIndex = jumpCell(feature, candidate.cell);
    if (cellIndex === null) continue;
    for (const facing of JUMP_FACINGS) {
      const steps = candidate.paths.get(facing);
      if (steps === undefined) continue;
      const delta = JUMP_DELTAS[facing];
      const stand: CellTuple = [candidate.cell[0] - delta[0], candidate.cell[1] - delta[1]];
      const standIndex = jumpCell(feature, stand);
      const standable = standIndex !== null && feature.walkable[standIndex] === true;
      if (candidate.kind === "touch" && !standable) continue;
      const start = candidate.kind === "step" ? candidate.cell : stand;
      raw.push({
        cell: candidate.cell,
        kind: candidate.kind,
        facing,
        start,
        land: jumpLanding(start, steps),
        script: candidate.scriptName,
        exportable: candidate.kind === "touch" || standable,
      });
    }
  }
  return raw;
}

function validLanding(entry: RawJump, final: CellTuple, layers: readonly JumpLayer[]): boolean {
  for (const feature of layers) {
    const startIndex =
      entry.kind === "step" ? jumpCell(feature, entry.cell) : jumpCell(feature, entry.start);
    const landIndex = jumpCell(feature, final);
    if (startIndex === null || landIndex === null) continue;
    if (feature.walkable[landIndex] !== true) continue;
    const startBlock = feature.components[startIndex] ?? -1;
    const landBlock = feature.components[landIndex] ?? -1;
    if (landBlock < 0) continue;
    if (startBlock < 0) {
      if (entry.kind !== "step") continue;
    } else if (startBlock === landBlock) {
      continue;
    }
    return true;
  }
  return false;
}

/**
 * Candidates are type 2 step and type 5 touch objects whose script moves the player. A step with
 * no walkable stand remains available as a trigger-cell edge for another jump landing there.
 */
export function parseJumps(
  entity: unknown,
  scripts: readonly NamedJsonFile[],
  scriptNames: ReadonlyMap<number, string> | undefined,
  layers: readonly { readonly rows: readonly string[] }[],
): JumpParse {
  const layersReady = layers
    .map((layer) => jumpLayerRows(layer.rows))
    .filter((layer): layer is JumpLayer => layer !== null);
  const jumps: MapJump[] = [];
  const skipped: JumpSkip[] = [];
  if (layersReady.length === 0) return { jumps, skipped };
  const programs = scriptPrograms(scripts);
  const allTriggers = new Map<string, StepTrigger[]>();
  const candidates: Candidate[] = [];

  for (const layer of tileLayers(entity)) {
    for (const object of records(layer.objects)) {
      const type = objectType(object);
      if (type !== 2 && type !== 5) continue;
      const scriptId = csvInteger(propertyValue(object, "script_id"));
      const cell = objectCell(object);
      if (scriptId === null || scriptId <= 0 || cell === null) continue;
      const name = objectName(object);
      const scriptName = scriptNames?.get(scriptId);
      if (scriptName === undefined) {
        skipped.push({ cell, name, scriptId, reason: `script.csv 里没有脚本 ${scriptId}` });
        continue;
      }
      const script = scripts.find(
        (item) => item.file === `${scriptName}.json` || item.file === scriptName,
      );
      if (script === undefined) {
        skipped.push({ cell, name, scriptId, reason: `没有脚本文件 ${scriptName}` });
        continue;
      }
      const instructions = scriptProgram(script.value);
      if (instructions === null) {
        skipped.push({ cell, name, scriptId, reason: `脚本 ${scriptName} 读不懂` });
        continue;
      }
      const base: Candidate = {
        cell,
        name,
        scriptId,
        kind: type === 2 ? "step" : "touch",
        scriptName,
        paths: new Map(),
      };
      const timed = timerCandidate(base, programs, instructions);
      if (timed !== null) {
        candidates.push(timed);
        continue;
      }
      const movesPlayer = instructions.some(
        (item) => item.mnemonic === "SetPuppet" && item.values[1] === -1001,
      );
      if (!movesPlayer) continue;
      const paths = scriptPaths(instructions, programs, new Set([instructions]));
      if (paths.size === 0) {
        skipped.push({ cell, name, scriptId, reason: `脚本 ${scriptName} 没有玩家的 Move` });
        continue;
      }
      const candidate = { ...base, paths };
      candidates.push(candidate);
      if (candidate.kind !== "step") continue;
      for (const facing of JUMP_FACINGS) {
        const steps = paths.get(facing);
        if (steps !== undefined)
          addTrigger(allTriggers, cell, { facing, land: jumpLanding(cell, steps) });
      }
    }
  }

  for (const candidate of candidates) {
    const raw = rawJumps(candidate, layersReady);
    if (raw.length === 0) {
      skipped.push({
        cell: candidate.cell,
        name: candidate.name,
        scriptId: candidate.scriptId,
        reason: `脚本 ${candidate.scriptName} 四周没有可站的格子`,
      });
      continue;
    }
    let found = false;
    for (const entry of raw) {
      if (!entry.exportable) {
        found = true;
        continue;
      }
      const final = chainLanding(entry.start, entry.land, allTriggers);
      if (!validLanding(entry, final, layersReady)) continue;
      const duplicate = jumps.some(
        (jump) =>
          jump.cell[0] === entry.cell[0] &&
          jump.cell[1] === entry.cell[1] &&
          jump.kind === entry.kind &&
          jump.facing === entry.facing &&
          jump.land[0] === final[0] &&
          jump.land[1] === final[1],
      );
      if (duplicate) {
        found = true;
        continue;
      }
      jumps.push({
        cell: entry.cell,
        kind: entry.kind,
        facing: entry.facing,
        land: final,
        script: entry.script,
      });
      found = true;
    }
    if (!found) {
      skipped.push({
        cell: candidate.cell,
        name: candidate.name,
        scriptId: candidate.scriptId,
        reason: `脚本 ${candidate.scriptName} 的落点不可走或和起点同一块`,
      });
    }
  }
  return { jumps, skipped };
}
