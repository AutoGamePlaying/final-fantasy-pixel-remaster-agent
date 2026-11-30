/**
 * Executing one planned walking segment through the bridge's `walkpath` (docs/game-split.md
 * §3.1 `walkLeg`, `settleWalkEvent` and `afterWalk`, §5 task E). The bridge walks a whole cell
 * route per command; this module turns its stop reason into a structured outcome and keeps
 * only live observations in the caller's `MoveSession`. Battles and story are handed back to
 * the caller as outcomes; choosing rules or answers lives above this layer.
 */

import { cellKey, type Cell } from "../../data/index.ts";
import { createGameClient, type GameIO, type Position } from "../../io/index.ts";
import { walkPathCells } from "./path.ts";
import { readPosition } from "./read.ts";
import { recordObservedMove } from "./session.ts";
import type { MoveSession, MoveStep, MoveUnknownReason } from "./types.ts";

/** Task 58's defaults; a caller may override each one explicitly. */
export const WALKPATH_TIMEOUT_MS = 60_000;
export const WALKPATH_BLOCKED_MS = 800;
export const WALKPATH_TURN_LEAD = 0.6;
export const WALKPATH_EVENT_POLL_MS = 200;
export const WALKPATH_EVENT_WAIT_MS = 2_500;
/** 11-05: a whole-map route can pass 100 cells; one second a cell, up to the bridge's cap. */
export const WALKPATH_MAX_TIMEOUT_MS = 300_000;
/** The transport may take five seconds longer than the bridge's own deadline. */
export const WALKPATH_WAIT_MARGIN_MS = 5_000;

/** A conveyor ride or a fall can move the party for a few seconds; watch until it stops. */
export const RIDE_MS = 8_000;
export const RIDE_POLL_MS = 300;

/** How long an arrival is watched for the map change an entrance makes (10-27). */
export const ARRIVAL_SETTLE_MS = 1_500;
export const ARRIVAL_POLL_MS = 250;

export interface WalkStart {
  readonly mapId: number;
  readonly cell: Cell;
}

export interface WalkPathOptions {
  /** Live cuts and observed moves; omitted means a throwaway session. */
  readonly session?: MoveSession;
  /** Start read by the caller; omitted reads a stable position through the bridge. */
  readonly from?: WalkStart;
  /** Display-only target and label; they do not change the walked cells. */
  readonly goal?: Cell;
  readonly label?: string;
  readonly timeoutMs?: number;
  readonly blockedMs?: number;
  readonly turnLead?: number;
  readonly eventPollMs?: number;
  readonly eventWaitMs?: number;
  readonly rideMs?: number;
  readonly ridePollMs?: number;
  /** Cells on this route the planner marked as conveyor/current hazards. */
  readonly dangers?: readonly Cell[];
}

export interface WalkBase {
  readonly mapId: number | null;
  readonly cell: Cell | null;
  readonly position: Position | null;
  /** Chinese display text; control flow never parses it. */
  readonly detail: string;
}

export interface WalkArrived extends WalkBase {
  readonly kind: "arrived";
  readonly mapId: number;
  readonly cell: Cell;
  /** The requested goal itself was a hazard cell; the carry away is still the arrival. */
  readonly goalReached?: boolean;
}

/** The command stopped short (a partial world window, a short event, a gimmick wait). */
export interface WalkStopped extends WalkBase {
  readonly kind: "stopped";
  readonly reason: string;
}

export interface WalkBlocked extends WalkBase {
  readonly kind: "blocked";
  readonly next: Cell | null;
  readonly layer: number | null;
  readonly index: number | null;
}

export interface WalkBattle extends WalkBase {
  readonly kind: "battle";
  /** The planned cell whose step started the battle, when the reply names it. */
  readonly triggerCell?: Cell | null;
}

export interface WalkInterrupted extends WalkBase {
  readonly kind: "interrupted";
  readonly reason: "event" | "dialog" | "state";
  readonly state: string | null;
  readonly dialog: boolean;
  /**
   * The planned cell the story started on. A step trigger can change the map before the reply
   * reports the party position, so `cell` alone no longer proves the goal was reached.
   */
  readonly triggerCell?: Cell | null;
}

export interface WalkCarried extends WalkBase {
  readonly kind: "carried";
  readonly from: Cell;
  readonly to: Cell;
  readonly how: "conveyor" | "fall";
  readonly layer: number | null;
}

export interface WalkMapChanged extends WalkBase {
  readonly kind: "map-changed";
  /** The planned cell the party stood on before the map changed, when it can be told. */
  readonly from: Cell | null;
}

export type WalkUnknownReason =
  MoveUnknownReason | { readonly kind: "walkpath-unreadable"; readonly detail: string };

export interface WalkUnknown extends WalkBase {
  readonly kind: "unknown";
  readonly reason: WalkUnknownReason;
}

export type WalkOutcome =
  | WalkArrived
  | WalkStopped
  | WalkBlocked
  | WalkBattle
  | WalkInterrupted
  | WalkCarried
  | WalkMapChanged
  | WalkUnknown;

export interface SettleEventOptions {
  readonly pollMs?: number;
  readonly waitMs?: number;
}

export type EventSettle =
  | { readonly outcome: "battle"; readonly position: Position | null }
  | { readonly outcome: "clear"; readonly position: Position | null }
  | { readonly outcome: "event"; readonly position: Position | null };

function sameCell(left: Cell | null, right: Cell | null): boolean {
  return left !== null && right !== null && left[0] === right[0] && left[1] === right[1];
}

function cellOf(position: Position | null): Cell | null {
  return position?.cell ?? null;
}

function mapOf(position: Position | null): number | null {
  return position?.map ?? null;
}

/** A whole-map route can run past 100 cells; a fixed 60 s would cut it off (11-05). */
export function walkpathTimeout(cells: number, base = WALKPATH_TIMEOUT_MS): number {
  return Math.min(WALKPATH_MAX_TIMEOUT_MS, Math.max(base, cells * 1_000));
}

/**
 * 11-08: an encounter starts on a MainState=Event frame before the battle is up. Watch `pos`
 * rather than trust that first frame: a fight takes over, a short cutscene leaves the party in
 * Player/Transport, and anything still in Event or dialog is a real story stop.
 */
export async function settleWalkEvent(
  io: GameIO,
  options: SettleEventOptions = {},
): Promise<EventSettle> {
  const client = createGameClient(io);
  const pollMs = Math.max(1, Math.trunc(options.pollMs ?? WALKPATH_EVENT_POLL_MS));
  const waitMs = Math.max(0, Math.trunc(options.waitMs ?? WALKPATH_EVENT_WAIT_MS));
  const deadline = io.now() + waitMs;
  let position: Position | null = null;
  for (;;) {
    const left = deadline - io.now();
    if (left <= 0) return { outcome: "event", position };
    await io.sleep(Math.min(pollMs, left));
    position = await client.pos();
    if (position.battle || position.state === "Battle") return { outcome: "battle", position };
    if (!position.dialog && (position.state === "Player" || position.state === "Transport")) {
      return { outcome: "clear", position };
    }
  }
}

/**
 * Wait for a belt ride or fall to end at a still position off the hazard cells (10-27: the
 * walk reply can be read while the party still stands on the belt).
 */
async function rideEnd(
  io: GameIO,
  hazardKeys: ReadonlySet<string>,
  pollMs: number,
  waitMs: number,
): Promise<Position | null> {
  const client = createGameClient(io);
  const deadline = io.now() + Math.max(0, waitMs);
  let position = await client.pos();
  while (
    io.now() < deadline &&
    (position.moving ||
      (position.cell !== null && hazardKeys.has(cellKey(position.cell[0], position.cell[1]))))
  ) {
    await io.sleep(Math.max(1, pollMs));
    position = await client.pos();
  }
  return position;
}

/**
 * 10-27: stepping into an entrance changes the map a moment after the last step; keep the
 * old map until the change settles, then read where the game actually put the party.
 */
async function settleMapChange(io: GameIO): Promise<Position | null> {
  const client = createGameClient(io);
  await client.wait(30_000, 40_000);
  return await client.pos();
}

interface Hazard {
  readonly cell: Cell;
  readonly how: "conveyor" | "fall";
}

function hazardsOnWalk(
  steps: readonly MoveStep[],
  cells: readonly Cell[],
  session: MoveSession | undefined,
  mapId: number,
  dangers: readonly Cell[],
): Hazard[] {
  const onWalk = new Set(cells.map((cell) => cellKey(cell[0], cell[1])));
  const found: Hazard[] = [];
  const add = (cell: Cell, how: "conveyor" | "fall"): void => {
    if (!onWalk.has(cellKey(cell[0], cell[1]))) return;
    if (found.some((hazard) => sameCell(hazard.cell, cell) && hazard.how === how)) return;
    found.push({ cell, how });
  };
  for (const step of steps) {
    if (step.kind === "conveyor") add(step.cell, "conveyor");
    if (step.kind === "fall") add(step.cell, "fall");
  }
  for (const danger of dangers) add(danger, "conveyor");
  for (const move of session?.observations.get(mapId) ?? []) {
    if (move.kind === "conveyor" || move.how.includes("传送带")) add(move.from, "conveyor");
    if (move.kind === "fall" || move.how.includes("掉下去")) add(move.from, "fall");
  }
  // 10-27: the named conveyor and fall entities are the first-walk evidence; a static damage
  // cell from the map file is a different hazard and must not be called a carry.
  for (const entity of session?.liveGrids.get(mapId)?.entities ?? []) {
    if (entity.active === false || entity.cell === null) continue;
    const name = entity.name ?? "";
    if (name.includes("流される")) add(entity.cell, "conveyor");
    if (name.includes("落下点")) add(entity.cell, "fall");
  }
  return found;
}

function walkIndex(replyIndex: number | null, length: number): number | null {
  if (replyIndex === null || !Number.isFinite(replyIndex)) return null;
  const index = Math.trunc(replyIndex);
  return index >= 0 && index < length ? index : null;
}

/**
 * Execute the adjacent prefix of one planned route. A jump edge or a non-adjacent cell ends
 * the prefix; the caller uses `takeJump` and replans from the landing. A map change, carry or
 * event is reported as its own outcome so the caller can apply the matching budget.
 */
export async function walkPath(
  io: GameIO,
  steps: readonly MoveStep[],
  options: WalkPathOptions = {},
): Promise<WalkOutcome> {
  const session = options.session;
  const client = createGameClient(io);
  if (steps.length === 0) {
    return {
      kind: "unknown",
      mapId: null,
      cell: null,
      position: null,
      reason: { kind: "position-unreadable", detail: "没有可走的格子" },
      detail: "没有可走的格子",
    };
  }
  let startMap = options.from?.mapId ?? null;
  let startCell = options.from?.cell ?? null;
  if (startMap === null || startCell === null) {
    const start = await readPosition(io);
    if (start.kind === "unknown") {
      return {
        kind: "unknown",
        mapId: start.position?.map ?? null,
        cell: start.position?.cell ?? null,
        position: start.position,
        reason: start.reason,
        detail: start.reason.detail,
      };
    }
    startMap = start.position.map;
    startCell = start.position.cell;
  }
  if (startMap === null || startCell === null) {
    return {
      kind: "unknown",
      mapId: null,
      cell: null,
      position: null,
      reason: { kind: "position-unreadable", detail: "读不到起点地图或格子" },
      detail: "读不到起点地图或格子",
    };
  }

  const rawCells = steps.map((step) => step.cell);
  const cells = walkPathCells(rawCells);
  const walkedSteps = steps.slice(0, cells.length);
  const timeoutMs = walkpathTimeout(cells.length, options.timeoutMs ?? WALKPATH_TIMEOUT_MS);
  const label = (options.label ?? "").slice(0, 80);
  const reply = await client.walkpath(cells, {
    timeoutMs,
    blockedMs: options.blockedMs ?? WALKPATH_BLOCKED_MS,
    turnLead: options.turnLead ?? WALKPATH_TURN_LEAD,
    ...(options.goal === undefined ? {} : { goal: options.goal }),
    ...(label === "" ? {} : { label }),
  });

  let position = reply.pos;
  let state = position?.state ?? null;
  const reason = reply.reason ?? (reply.ok ? "arrived" : "");
  const index = walkIndex(reply.index, cells.length);
  const stoppedCell = cellOf(position);

  if (state === "Gimmick" || (reply.error ?? "").includes("Gimmick")) {
    // 11-10: a moving platform is entity state, not a fixed wall. Keep the map marked for this
    // move, wait for the platform, and let the caller replan from here without cutting a step.
    session?.movingGimmicks.add(startMap);
    await client.wait(30_000, 40_000);
    return {
      kind: "stopped",
      mapId: mapOf(position) ?? startMap,
      cell: stoppedCell ?? startCell,
      position,
      reason: "gimmick",
      detail: `在移动机关前停下(${stoppedCell === null ? "读不到位置" : stoppedCell.join(",")})`,
    };
  }

  if (reason === "state:Event" || reason === "dialog") {
    const settled = await settleWalkEvent(io, {
      ...(options.eventPollMs === undefined ? {} : { pollMs: options.eventPollMs }),
      ...(options.eventWaitMs === undefined ? {} : { waitMs: options.eventWaitMs }),
    });
    if (settled.outcome === "battle") {
      return {
        kind: "battle",
        mapId: mapOf(settled.position) ?? startMap,
        cell: cellOf(settled.position) ?? stoppedCell,
        position: settled.position,
        triggerCell: index !== null ? (cells[index] ?? stoppedCell) : stoppedCell,
        detail: "走路途中遇敌",
      };
    }
    if (settled.outcome === "clear") {
      return {
        kind: "stopped",
        mapId: mapOf(settled.position) ?? startMap,
        cell: cellOf(settled.position) ?? stoppedCell,
        position: settled.position,
        reason: "short-event",
        detail: "短事件结束,继续走路",
      };
    }
    position = settled.position ?? position;
    state = position?.state ?? state;
    return {
      kind: "interrupted",
      mapId: mapOf(position) ?? startMap,
      cell: cellOf(position) ?? stoppedCell,
      position,
      reason: reason === "dialog" ? "dialog" : "event",
      state,
      dialog: position?.dialog ?? true,
      triggerCell: index !== null ? (cells[index] ?? null) : stoppedCell,
      detail: `停在 ${cellText(cellOf(position) ?? stoppedCell)}:${reason}`,
    };
  }

  const changedMap =
    (position !== null && position.map !== null && position.map !== startMap) ||
    reason === "map_changed" ||
    reason === "state:ChangeMap" ||
    reason === "state:FieldReady" ||
    state === "ChangeMap" ||
    state === "FieldReady" ||
    (reply.error ?? "").includes("ChangeMap");
  if (changedMap) {
    const settled = await settleMapChange(io);
    const from =
      index !== null ? (cells[index] ?? startCell) : (cells[cells.length - 1] ?? startCell);
    const mapId = mapOf(settled) ?? mapOf(position);
    return {
      kind: "map-changed",
      mapId,
      cell: cellOf(settled) ?? stoppedCell,
      position: settled ?? position,
      from,
      detail:
        mapId === null
          ? `从 ${cellText(from)} 换图了,读不到新地图`
          : `从 ${cellText(from)} 进入地图 ${mapId}`,
    };
  }

  if (position?.battle === true || state === "Battle" || reason === "battle") {
    return {
      kind: "battle",
      mapId: mapOf(position) ?? startMap,
      cell: stoppedCell ?? startCell,
      position,
      triggerCell: index !== null ? (cells[index] ?? stoppedCell) : stoppedCell,
      detail: "走路途中遇敌",
    };
  }

  const hazards = hazardsOnWalk(walkedSteps, cells, session, startMap, options.dangers ?? []);
  const hazardKeys = new Set(hazards.map((hazard) => cellKey(hazard.cell[0], hazard.cell[1])));
  if (
    position !== null &&
    mapOf(position) === startMap &&
    position.cell !== null &&
    hazardKeys.has(cellKey(position.cell[0], position.cell[1]))
  ) {
    position = await rideEnd(
      io,
      hazardKeys,
      options.ridePollMs ?? RIDE_POLL_MS,
      options.rideMs ?? RIDE_MS,
    );
    state = position?.state ?? state;
  }

  if (position !== null && mapOf(position) !== startMap && mapOf(position) !== null) {
    const settled = await settleMapChange(io);
    const from =
      index !== null ? (cells[index] ?? startCell) : (cells[cells.length - 1] ?? startCell);
    return {
      kind: "map-changed",
      mapId: mapOf(settled) ?? mapOf(position),
      cell: cellOf(settled) ?? cellOf(position),
      position: settled ?? position,
      from,
      detail: `被带走后到了地图 ${mapOf(settled) ?? mapOf(position)},在 ${cellText(cellOf(settled))}`,
    };
  }

  const nowCell = cellOf(position);
  if (nowCell === null) {
    return {
      kind: "unknown",
      mapId: mapOf(position) ?? startMap,
      cell: null,
      position,
      reason: { kind: "position-unreadable", detail: "走路命令之后读不到格子" },
      detail: "走路命令之后读不到格子",
    };
  }

  const onPath = cells.some((cell) => sameCell(cell, nowCell));
  const backToStart =
    cells.length > 1 &&
    sameCell(nowCell, cells[0] ?? null) &&
    !sameCell(nowCell, cells[cells.length - 1] ?? null);
  if ((!onPath || backToStart) && hazards.length > 0) {
    const stepAt = index === null ? undefined : walkedSteps[index];
    const from =
      stepAt?.cell ?? hazards.find((hazard) => !sameCell(hazard.cell, nowCell))?.cell ?? nowCell;
    const hazard = hazards.find((candidate) => sameCell(candidate.cell, from)) ?? hazards[0];
    if (hazard !== undefined) {
      if (sameCell(hazard.cell, options.goal ?? null)) {
        // The request was the hazard cell itself: the carry is the arrival, as the old code
        // reported for a belt on the goal.
        return {
          kind: "arrived",
          mapId: startMap,
          cell: nowCell,
          position,
          goalReached: true,
          detail: `到达 ${cellText(hazard.cell)},踩上去后被带到 ${cellText(nowCell)}`,
        };
      }
      if (session !== undefined) {
        recordObservedMove(session, startMap, {
          from: hazard.cell,
          to: nowCell,
          how: hazard.how === "conveyor" ? "传送带" : "掉下去",
          kind: hazard.how,
        });
      }
      return {
        kind: "carried",
        mapId: startMap,
        cell: nowCell,
        position,
        from: hazard.cell,
        to: nowCell,
        how: hazard.how,
        layer: walkedSteps[index ?? 0]?.layer ?? null,
        detail:
          hazard.how === "conveyor"
            ? `在 ${cellText(hazard.cell)} 踩到传送带,被带到 ${cellText(nowCell)}`
            : `在 ${cellText(hazard.cell)} 踩到落下点,掉到 ${cellText(nowCell)}`,
      };
    }
  }

  const target = options.goal ?? cells[cells.length - 1] ?? null;
  if (target !== null && sameCell(nowCell, target)) {
    return {
      kind: "arrived",
      mapId: mapOf(position) ?? startMap,
      cell: nowCell,
      position,
      detail: options.goal === undefined ? `走到 ${cellText(target)}` : `到达 ${cellText(target)}`,
    };
  }
  if (reply.ok || reason === "arrived") {
    return {
      kind: "stopped",
      mapId: mapOf(position) ?? startMap,
      cell: nowCell,
      position,
      reason: "half-way",
      detail: `命令停在半路 ${cellText(nowCell)},还没到 ${cellText(target)}`,
    };
  }
  if (reason === "state:FieldHelp" || state === "FieldHelp") {
    return {
      kind: "stopped",
      mapId: mapOf(position) ?? startMap,
      cell: nowCell,
      position,
      reason: "field-help",
      detail: "走路被首次操作提示挡住",
    };
  }
  if (reason === "blocked") {
    const next = reply.next ?? (index !== null ? (cells[index + 1] ?? null) : null);
    const layer = (walkedSteps[index ?? 0] ?? walkedSteps[0])?.layer ?? null;
    return {
      kind: "blocked",
      mapId: mapOf(position) ?? startMap,
      cell: nowCell,
      position,
      next,
      layer,
      index,
      detail:
        next === null
          ? `在 ${cellText(nowCell)} 被挡住`
          : `在 ${cellText(nowCell)} 到 ${cellText(next)} 被挡住`,
    };
  }
  if (reason === "off_path") {
    return {
      kind: "stopped",
      mapId: mapOf(position) ?? startMap,
      cell: nowCell,
      position,
      reason: "off-path",
      detail: `偏离了计划路线,现在在 ${cellText(nowCell)}`,
    };
  }
  if (reason === "dialog" || reason.startsWith("state:")) {
    return {
      kind: "interrupted",
      mapId: mapOf(position) ?? startMap,
      cell: nowCell,
      position,
      reason: reason === "dialog" ? "dialog" : "state",
      state,
      dialog: position?.dialog ?? false,
      triggerCell: index !== null ? (cells[index] ?? null) : nowCell,
      detail: `停在 ${cellText(nowCell)}:${reason}`,
    };
  }
  if (
    reason === "timeout" ||
    reason === "stopped" ||
    reason === "no_player" ||
    reason === "bad_path"
  ) {
    return {
      kind: "stopped",
      mapId: mapOf(position) ?? startMap,
      cell: nowCell,
      position,
      reason,
      detail: `停在 ${cellText(nowCell)}:${reason}`,
    };
  }
  return {
    kind: "unknown",
    mapId: mapOf(position) ?? startMap,
    cell: nowCell,
    position,
    reason: {
      kind: "walkpath-unreadable",
      detail: reason === "" ? (reply.error ?? "走路回复没有原因") : reason,
    },
    detail: `停在 ${cellText(nowCell)}:${reason === "" ? "走路回复没有原因" : reason}`,
  };
}

function cellText(cell: Cell | null): string {
  return cell === null ? "读不到格子" : `(${cell[0]}, ${cell[1]})`;
}
