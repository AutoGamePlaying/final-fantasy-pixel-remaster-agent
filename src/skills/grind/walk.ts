/**
 * Grind walking helpers (docs/game-split.md §3.3 `readWalkGrid/nextStep/stepTo` and
 * `leaveChocobo`, §4 `skills/grind/walk` and §5 task I). The old loop had its own walking state
 * machine; this module only chooses a nearby cell inside the encounter region and lets
 * `skills/move.navigate` do the actual walking.
 *
 * 11-10 live: the opening starts the party on Boko, and the old grind rode it for eight minutes
 * without one battle. A ground mount must be left before grinding, and the game only proves the
 * dismount by changing `sample.field.moveState`; the key press alone is not enough.
 */

import type { Cell } from "../../data/index.ts";
import { createGameClient, type GameIO, type Sample } from "../../io/index.ts";
import type { EncounterRegion } from "../../io/index.ts";

/** How long a chocobo dismount is watched for before giving up (old task 128). */
export const CHOCOBO_DISMOUNT_MS = 4_000;
const DISMOUNT_POLL_MS = 300;

const STEPS: readonly Cell[] = [
  [1, 0],
  [-1, 0],
  [0, 1],
  [0, -1],
  [1, 1],
  [-1, 1],
  [1, -1],
  [-1, -1],
  [2, 0],
  [-2, 0],
  [0, 2],
  [0, -2],
];

export type OnFootResult =
  | {
      readonly kind: "on-foot";
      readonly dismounted: boolean;
      readonly detail: string;
    }
  | { readonly kind: "failed"; readonly detail: string }
  | { readonly kind: "unknown"; readonly detail: string };

function errorText(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

async function readMoveState(io: GameIO): Promise<string | null> {
  const sample: Sample = await createGameClient(io).sample();
  if (sample.field === null) return null;
  return sample.field.moveState ?? "";
}

/**
 * Leave a ground chocobo before grinding. A ship is not left here: the ship check is whether
 * this sea region has encounters at all, which `skills/grind/loop` does from live data.
 */
export async function ensureOnFoot(io: GameIO): Promise<OnFootResult> {
  let ride: string | null;
  try {
    ride = await readMoveState(io);
  } catch (error) {
    return { kind: "unknown", detail: `读骑乘状态失败:${errorText(error)}` };
  }
  if (ride === null) return { kind: "unknown", detail: "快照里没有场地状态,读不到骑着什么" };
  if (ride !== "Chocobo") return { kind: "on-foot", dismounted: false, detail: "" };

  try {
    await createGameClient(io).keys(["Backspace"], { gap: 200 });
  } catch (error) {
    return { kind: "failed", detail: `按取消下鸟失败:${errorText(error)}` };
  }
  const deadline = io.now() + CHOCOBO_DISMOUNT_MS;
  for (;;) {
    try {
      ride = await readMoveState(io);
    } catch (error) {
      return {
        kind: "unknown",
        detail: `下鸟后读骑乘状态失败:${errorText(error)}`,
      };
    }
    if (ride !== "Chocobo") {
      return {
        kind: "on-foot",
        dismounted: true,
        detail: "先从陆行鸟上下来再刷",
      };
    }
    if (io.now() >= deadline) {
      return { kind: "failed", detail: "骑着陆行鸟,按取消也没下来;先下鸟再刷" };
    }
    await io.sleep(DISMOUNT_POLL_MS);
  }
}

function insideRegion(cell: Cell, region: EncounterRegion | null): boolean {
  if (region === null) return true;
  const start = region.start;
  const end = region.end;
  if (start === null || end === null) return true;
  return (
    cell[0] >= Math.min(start[0], end[0]) &&
    cell[0] <= Math.max(start[0], end[0]) &&
    cell[1] >= Math.min(start[1], end[1]) &&
    cell[1] <= Math.max(start[1], end[1])
  );
}

/** Nearby cells to try, nearest ring first; the loop rotates them so the party paces. */
export function nearbyCells(here: Cell, region: EncounterRegion | null): Cell[] {
  const out: Cell[] = [];
  for (const [dx, dy] of STEPS) {
    const cell: Cell = [here[0] + dx, here[1] + dy];
    if (insideRegion(cell, region)) out.push(cell);
  }
  return out;
}

/** Pick the turn-th candidate so two calls in a row do not stand still. */
export function nextCell(candidates: readonly Cell[], turn: number): Cell | null {
  if (candidates.length === 0) return null;
  return candidates[turn % candidates.length] ?? null;
}

/**
 * A live region restricts walking when its bounds are readable. 11-12/G:4381: a world region's
 * bounds may be all zero, so an unreadable bound means "whole map", never "not in the region".
 */
export function regionBounds(region: EncounterRegion | null): string {
  const start = region?.start;
  const end = region?.end;
  if (start == null || end == null) return "整张地图";
  return `区域 (${start[0]}, ${start[1]})–(${end[0]}, ${end[1]})`;
}
