/**
 * Script-driven jump stones of the offline fake game (docs/migration-plan.md §2 principle 1,
 * §6 M4). The exported `MapJump` rows are the only geometry: a `step` stone fires when the party
 * walks onto its trigger cell facing the exported way, a `touch` stone fires on confirm while
 * facing it. The script moves the party to `land`, so the fake game applies the landing and the
 * clock instead of treating the stone as a walkable cell.
 *
 * The export has no per-jump condition field and `GameMap` drops `jumpSkipped`. The only
 * condition available offline is the flag graph's availability for a node with the same map,
 * cell and script name. A missing node means unconditional; a false one blocks the jump; an
 * unknown one blocks it too and is recorded in the debug notes because guessing would hide a
 * script branch the fake game cannot evaluate.
 */

import {
  mapLayerAt,
  jumpStand,
  type FlagGraph,
  type MapJump,
  type Truth,
} from "../../data/index.ts";
import { evaluateEventPath, flagStateOf, variableStateOf } from "./effects.ts";
import type { GameRepository } from "./repository.ts";
import type { GameState } from "./state.ts";
import type { CellTuple, Facing } from "./types.ts";

const STEPS: Readonly<Record<Facing, readonly [number, number]>> = {
  Up: [0, -1],
  Right: [1, 0],
  Down: [0, 1],
  Left: [-1, 0],
};

function sameCell(left: CellTuple, right: CellTuple): boolean {
  return left[0] === right[0] && left[1] === right[1];
}

function cellText(cell: CellTuple): string {
  return `(${cell[0]},${cell[1]})`;
}

/** The `step` stone the party walks onto, or null when this move is an ordinary step. */
export function stepJump(
  state: GameState,
  repository: GameRepository,
  graph: FlagGraph | null,
  mapId: number,
  cell: CellTuple,
  facing: Facing,
): MapJump | null {
  const map = repository.map(mapId);
  if (map === null) return null;
  const onCell = map.jumps.filter((jump) => jump.kind === "step" && sameCell(jump.cell, cell));
  const exact = onCell.filter((jump) => jump.facing === facing);
  const fallback =
    exact.length === 0
      ? onCell.filter(
          (jump) =>
            !repository.canWalk(mapId, jumpStand(jump), state.snapshot().position.layer).walkable,
        )
      : [];
  return chooseJump(state, graph, mapId, [...exact, ...fallback], `踩上 ${cellText(cell)}`);
}

/** The `touch` stone in front of the party when confirm is pressed, or null. */
export function confirmJump(
  state: GameState,
  repository: GameRepository,
  graph: FlagGraph | null,
): MapJump | null {
  const snapshot = state.snapshot();
  const mapId = snapshot.position.mapId;
  const map = repository.map(mapId);
  if (map === null) return null;
  const step = STEPS[snapshot.position.facing];
  const target: CellTuple = [
    snapshot.position.cell[0] + step[0],
    snapshot.position.cell[1] + step[1],
  ];
  const candidates = map.jumps.filter(
    (jump) =>
      jump.kind === "touch" &&
      sameCell(jump.cell, target) &&
      jump.facing === snapshot.position.facing,
  );
  return chooseJump(
    state,
    graph,
    mapId,
    candidates,
    `面朝${snapshot.position.facing}对 ${cellText(target)} 按确认`,
  );
}

/** Whether this event script is the `touch` stone on the target cell and facing. */
export function isTouchJumpScript(
  repository: GameRepository,
  mapId: number,
  cell: CellTuple,
  facing: Facing,
  script: string,
): boolean {
  const map = repository.map(mapId);
  if (map === null) return false;
  return map.jumps.some(
    (jump) =>
      jump.kind === "touch" &&
      sameCell(jump.cell, cell) &&
      jump.facing === facing &&
      jump.script === script,
  );
}

/**
 * Move the party to the jump's landing, keep the landing's floor when the collision data names
 * one, face the exported direction and advance the fake clock by the scripted move's time.
 */
export function applyJump(
  state: GameState,
  repository: GameRepository,
  jump: MapJump,
  milliseconds: number,
  onClockExpired?: (scripts: readonly string[]) => void,
): void {
  const snapshot = state.snapshot();
  const map = repository.map(snapshot.position.mapId);
  const layer =
    map === null
      ? snapshot.position.layer
      : (mapLayerAt(map, jump.land) ?? snapshot.position.layer);
  state.moveTo(jump.land, layer);
  state.setFacing(jump.facing);
  onClockExpired?.(state.advanceClock(milliseconds));
}

function chooseJump(
  state: GameState,
  graph: FlagGraph | null,
  mapId: number,
  candidates: readonly MapJump[],
  trigger: string,
): MapJump | null {
  // The same script may be exported once per direction; group identical endpoints.
  const byLanding = new Map<string, MapJump[]>();
  for (const jump of candidates) {
    const key = `${jump.land[0]},${jump.land[1]}`;
    const group = byLanding.get(key) ?? [];
    group.push(jump);
    byLanding.set(key, group);
  }
  if (byLanding.size === 0) return null;

  const allowed: MapJump[][] = [];
  const unknown: MapJump[] = [];
  for (const group of byLanding.values()) {
    const availability = group.map((jump) => jumpAvailability(state, graph, mapId, jump));
    if (availability.includes("true")) allowed.push(group);
    else if (availability.includes("unknown")) unknown.push(...group);
  }
  if (allowed.length === 1) return allowed[0]?.[0] ?? null;
  if (allowed.length > 1) {
    state.note(
      `假游戏跳石不确定：${trigger} 有 ${allowed.length} 个不同落点，不跳` +
        `（脚本 ${allowed
          .flat()
          .map((jump) => jump.script)
          .join("、")}）`,
    );
    return null;
  }
  if (unknown.length > 0) {
    state.note(
      `假游戏跳石条件不明确，不跳：${trigger}（脚本 ` +
        `${unknown.map((jump) => jump.script).join("、")}）`,
    );
  }
  return null;
}

function jumpAvailability(
  state: GameState,
  graph: FlagGraph | null,
  mapId: number,
  jump: MapJump,
): Truth {
  if (graph === null) return "true";
  const nodes = graph.nodes.filter(
    (node) =>
      node.mapId === mapId &&
      node.scriptName === jump.script &&
      node.cell !== null &&
      sameCell(node.cell, jump.cell),
  );
  if (nodes.length === 0) return "true";
  const flags = flagStateOf(state);
  const variables = variableStateOf(state);
  const leader = state.snapshot().party[0]?.characterId ?? null;
  let unknown = false;
  for (const node of nodes) {
    const available = evaluateEventPath(
      node.availability,
      flags,
      undefined,
      variables,
      undefined,
      leader,
    );
    if (available === "true") return "true";
    if (available === "unknown") unknown = true;
  }
  return unknown ? "unknown" : "false";
}
