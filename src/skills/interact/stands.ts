/**
 * Stand-cell calculation (including `RelayInteraction` counters used by shopkeepers, innkeepers
 * and counter NPCs) and facing-verified confirm inputs shared by `skills/interact` and
 * `skills/move` (docs/game-split.md §2.3 `planKeyPilot`/`planConfirmAgain`, task 107).
 * Kept free of `skills/move` imports so both modules share one implementation without cycles.
 */

import { actionDirectionAllows, actionSideOfFacing, type Cell } from "../../data/index.ts";
import { createGameClient, type GameEntity, type GameIO } from "../../io/index.ts";
import type {
  ConfirmAgainResult,
  FaceAndConfirmOptions,
  FaceAndConfirmResult,
  Facing,
} from "./types.ts";

const FACING: readonly (readonly [number, number, Facing])[] = [
  [0, -1, "Up"],
  [0, 1, "Down"],
  [-1, 0, "Left"],
  [1, 0, "Right"],
];

export const FACING_TIMEOUT_MS = 1_500;
export const FACING_POLL_MS = 100;
export const TURN_KEY_MS = 60;
export const CONFIRM_SETTLE_MS = 300;
export const CONFIRM_AFTER_MS = 150;
export const CONFIRM_KEY_GAP_MS = 200;
export const SECOND_CONFIRM_SETTLE_MS = 300;

export interface StandCandidate {
  readonly spot: Cell;
  /** Null means the target cell itself: press Enter without turning. */
  readonly facing: Facing | null;
  readonly rank: number;
  readonly note: string;
}

function errorText(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

function manhattan(left: Cell, right: Cell): number {
  return Math.abs(left[0] - right[0]) + Math.abs(left[1] - right[1]);
}

function blockingKind(kind: string | null): boolean {
  const text = (kind ?? "").replace(/Property$/u, "").toLowerCase();
  // 11-24 task 90: an NPC was listed on the only side that `accept_action_direction` allows
  // (map 198 (20,10)) although walking there was possible; the live party stood there and
  // triggered the helm. Navigation/collision decides NPC occupants, so they are not pre-filtered.
  return (
    text.includes("tresurebox") ||
    text.includes("treasurebox") ||
    text.includes("relayinteraction") ||
    text.includes("collider")
  );
}

function counterKind(entity: GameEntity): boolean {
  const text = `${entity.kind ?? ""} ${entity.class ?? ""}`
    .replace(/Property$/gu, "")
    .toLowerCase();
  return (
    text.includes("relayinteraction") ||
    text.includes("collider") ||
    /カウンター|counter/iu.test(entity.name ?? "")
  );
}

function occupiedCells(entities: readonly GameEntity[]): Set<string> {
  const out = new Set<string>();
  for (const entity of entities) {
    if (!entity.active || entity.cell === null) continue;
    if (!blockingKind(entity.kind ?? entity.class)) continue;
    out.add(`${entity.cell[0]},${entity.cell[1]}`);
  }
  return out;
}

function relayCells(entities: readonly GameEntity[], target: Cell): Set<string> {
  const out = new Set<string>();
  for (const entity of entities) {
    if (!entity.active || entity.cell === null) continue;
    if (manhattan(entity.cell, target) !== 1) continue;
    if (!counterKind(entity)) continue;
    out.add(`${entity.cell[0]},${entity.cell[1]}`);
  }
  return out;
}

/**
 * Stand cells around an object. 10-27 (M:3468): a shopkeeper/innkeeper behind a counter is
 * talked to from the relay's other side, two cells away, before any walk around the counter.
 * Adjacent sides come next so an unreachable side can fall back to another (E:548: do not step
 * on the clerk's cell). Solid objects are investigated from beside them (E:2299/C:992): a target
 * cell that cannot be stood on is not a missing object. A two-cell facing spot is the last
 * resort for a larger object.
 */
export function standCandidates(
  targetCell: Cell,
  here: Cell,
  entities: readonly GameEntity[],
  approach: "adjacent" | "on-target",
  actionDirection: number | null | undefined,
  exits: ReadonlySet<string>,
): StandCandidate[] {
  if (approach === "on-target") {
    return [{ spot: targetCell, facing: null, rank: 0, note: "站在目标格上" }];
  }
  const relays = relayCells(entities, targetCell);
  const occupied = occupiedCells(entities);
  const targetKey = `${targetCell[0]},${targetCell[1]}`;
  const candidates: StandCandidate[] = [];
  const seen = new Set<string>();
  const allows = (facing: Facing): boolean =>
    actionDirectionAllows(actionDirection, actionSideOfFacing(facing));
  const add = (spot: Cell, facing: Facing | null, rank: number, note: string): void => {
    const key = `${spot[0]},${spot[1]}`;
    if (key === targetKey || seen.has(key) || occupied.has(key) || exits.has(key)) return;
    if (spot[0] < 0 || spot[1] < 0) return;
    if (facing !== null && !allows(facing)) return;
    seen.add(key);
    candidates.push({ spot, facing, rank, note });
  };

  for (const [dx, dy, facing] of FACING) {
    const relay: Cell = [targetCell[0] - dx, targetCell[1] - dy];
    if (!relays.has(`${relay[0]},${relay[1]}`)) continue;
    add([targetCell[0] - dx * 2, targetCell[1] - dy * 2], facing, 0, "隔柜台");
  }
  for (const [dx, dy, facing] of FACING) {
    add([targetCell[0] - dx, targetCell[1] - dy], facing, 1, "旁边");
  }
  for (const [dx, dy, facing] of FACING) {
    const between: Cell = [targetCell[0] - dx, targetCell[1] - dy];
    if (relays.has(`${between[0]},${between[1]}`)) continue;
    add([targetCell[0] - dx * 2, targetCell[1] - dy * 2], facing, 2, "隔一格");
  }

  const order = new Map(FACING.map(([, , facing], index) => [facing, index]));
  return candidates.sort(
    (left, right) =>
      left.rank - right.rank ||
      manhattan(left.spot, here) - manhattan(right.spot, here) ||
      (left.facing === null ? -1 : (order.get(left.facing) ?? 0)) -
        (right.facing === null ? -1 : (order.get(right.facing) ?? 0)),
  );
}

export function pressConfirm(
  io: GameIO,
): Promise<{ readonly ok: boolean; readonly error: string | null }> {
  return createGameClient(io).keys(["Enter"], { gap: CONFIRM_KEY_GAP_MS });
}

/**
 * Press the direction, wait until `pos.dir` really is that direction, then press Enter
 * (11-12 task 145 follow-up 9: a direction + Enter sent together can confirm before the turn).
 */
export async function faceAndConfirm(
  io: GameIO,
  facing: Facing,
  options: FaceAndConfirmOptions = {},
): Promise<FaceAndConfirmResult> {
  const client = createGameClient(io);
  const startedAt = io.now();
  const pressed = await client.keys([`${facing}:${TURN_KEY_MS}`], { gap: 250 });
  if (!pressed.ok) {
    return {
      kind: "failed",
      facing,
      reason: "keys-failed",
      detail: `朝${facing}转身没按成:${pressed.error ?? "桥插件没有说明原因"}`,
    };
  }
  const timeoutMs = Math.max(0, options.timeoutMs ?? FACING_TIMEOUT_MS);
  const pollMs = Math.max(1, Math.trunc(options.pollMs ?? FACING_POLL_MS));
  const deadline = io.now() + timeoutMs;
  for (;;) {
    let direction: string | null;
    try {
      direction = (await client.pos()).dir;
    } catch (error) {
      return {
        kind: "failed",
        facing,
        reason: "position-unreadable",
        detail: `等朝向时读位置失败:${errorText(error)}`,
      };
    }
    if (direction === facing) break;
    if (io.now() >= deadline) {
      return {
        kind: "failed",
        facing,
        reason: "facing-timeout",
        detail: `朝${facing}等了 ${timeoutMs} 毫秒,朝向还是${direction ?? "读不到"},没有按确认`,
      };
    }
    await io.sleep(pollMs);
  }
  await io.sleep(options.settleMs ?? CONFIRM_SETTLE_MS);
  const confirmed = await pressConfirm(io);
  if (!confirmed.ok) {
    return {
      kind: "failed",
      facing,
      reason: "keys-failed",
      detail: `朝向到位后按确认没成功:${confirmed.error ?? "桥插件没有说明原因"}`,
    };
  }
  await io.sleep(options.afterConfirmMs ?? CONFIRM_AFTER_MS);
  const waitedMs = Math.max(0, io.now() - startedAt);
  return {
    kind: "confirmed",
    facing,
    waitedMs,
    detail: `朝${facing}等了 ${waitedMs} 毫秒才按确认`,
  };
}

/**
 * A second confirm in place, only when the first snapshot proved nothing. It does not page the
 * story; the caller takes the after-snapshot and reads the resulting scene.
 */
export async function confirmAgain(io: GameIO): Promise<ConfirmAgainResult> {
  await io.sleep(SECOND_CONFIRM_SETTLE_MS);
  const pressed = await pressConfirm(io);
  if (!pressed.ok) {
    return {
      kind: "failed",
      detail: `第 2 次按确认没成功:${pressed.error ?? "桥插件没有说明原因"}`,
    };
  }
  await io.sleep(SECOND_CONFIRM_SETTLE_MS);
  return { kind: "pressed", detail: "第 2 次按了确认" };
}
