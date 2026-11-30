/**
 * Door collisions and their switches in cross-map travel (task 89, live FF5 map 193). The live
 * entity list marks a door collision as a solid object; the collision grid does not. When a walk
 * to an exit stops next to such an object, the export's script-derived door link names the one
 * switch event. This module walks to that event, confirms it, verifies the door collision is
 * gone, clears the failed step, and lets the caller retry the same exit. When the data does not
 * name exactly one switch, it reports the blocked exit and the unknown link instead of guessing.
 */

import { triggerModeOf, type Cell, type MapDoorSwitch } from "../../data/index.ts";
import { createGameClient, type GameEntity, type GameIO } from "../../io/index.ts";
import { interactAt } from "../interact/index.ts";
import { clearBlockedSteps, type MoveSession } from "../move/index.ts";
import type { TravelOptions } from "./types.ts";

export type DoorOpenResult =
  | { readonly kind: "none" }
  | { readonly kind: "opened"; readonly detail: string }
  | { readonly kind: "failed"; readonly detail: string };

function sameCell(left: Cell | null, right: Cell | null): boolean {
  return left !== null && right !== null && left[0] === right[0] && left[1] === right[1];
}

function near(left: Cell, right: Cell): boolean {
  return Math.abs(left[0] - right[0]) + Math.abs(left[1] - right[1]) <= 1;
}

function switchKey(link: MapDoorSwitch): string {
  if (link.switch === null) return "unknown";
  return `${link.switch.file}#${link.switch.entityId}`;
}

function switchText(link: MapDoorSwitch): string {
  const reference = link.switch;
  if (reference === null) return `脚本 ${link.scriptName}（${link.scriptId}）的开关未知`;
  return `事件 ${reference.file}#${reference.entityId}「${reference.name}」`;
}

function activeDoor(entities: readonly GameEntity[], link: MapDoorSwitch, at: Cell): boolean {
  if (!near(link.door.cell, at)) return false;
  const live = entities.find(
    (entity) => entity.id === link.door.entityId && sameCell(entity.cell, link.door.cell),
  );
  return live !== undefined && live.active !== false;
}

/** One switch for the whole door; every hiding script must agree and name one event. */
function uniqueSwitch(links: readonly MapDoorSwitch[]): MapDoorSwitch | null {
  if (links.length === 0) return null;
  const keys = new Set(links.map(switchKey));
  if (keys.size !== 1 || keys.has("unknown")) return null;
  return links[0] ?? null;
}

/** Read all active map entities; null when the bridge cannot answer, never an empty guess. */
async function readEntities(io: GameIO): Promise<readonly GameEntity[] | null> {
  try {
    return (await createGameClient(io).entities("All", 600)).entities;
  } catch {
    return null;
  }
}

/**
 * Try to open a door collision next to `at` on `mapId`. The caller passes the cell the walk
 * stopped at; a door is only considered when its data cell is that cell or a neighbour, so an
 * unrelated door on the same map is never opened just because the route failed somewhere.
 */
export async function openDoorBeside(
  io: GameIO,
  options: TravelOptions,
  session: MoveSession,
  say: (line: string) => void,
  mapId: number,
  at: Cell,
  tried: Set<string>,
): Promise<DoorOpenResult> {
  const map = options.data.maps.find((candidate) => candidate.id === mapId);
  if (map === undefined || map.world !== undefined) return { kind: "none" };
  const links = map.doors ?? [];
  if (links.length === 0) return { kind: "none" };
  if (!links.some((link) => near(link.door.cell, at))) return { kind: "none" };
  const entities = await readEntities(io);
  if (entities === null) {
    return {
      kind: "failed",
      detail: `地图 ${mapId} 的路被挡住，但读不到实体，不能判断是不是门`,
    };
  }
  const blocked = links.filter((link) => activeDoor(entities, link, at));
  if (blocked.length === 0) return { kind: "none" };
  const doorKey = (link: MapDoorSwitch): string =>
    `${link.door.entityId}:${link.door.cell[0]},${link.door.cell[1]}`;
  const groups = new Map<string, MapDoorSwitch[]>();
  for (const link of blocked) {
    const key = doorKey(link);
    const rows = groups.get(key) ?? [];
    rows.push(link);
    groups.set(key, rows);
  }
  for (const group of groups.values()) {
    const first = group[0];
    if (first === undefined) continue;
    const key = `door:${doorKey(first)}`;
    if (tried.has(key)) continue;
    tried.add(key);
    const link = uniqueSwitch(group);
    if (link === null) {
      return {
        kind: "failed",
        detail:
          `地图 ${mapId} (${first.door.cell[0]}, ${first.door.cell[1]}) 的通路被门` +
          `「${first.door.name}」挡住，数据里的开关不唯一或未知（` +
          `${group.map((row) => switchText(row)).join("；")}），不能自动开`,
      };
    }
    const reference = link.switch;
    if (reference === null) {
      return {
        kind: "failed",
        detail: `地图 ${mapId} (${first.door.cell[0]}, ${first.door.cell[1]}) 的门开关未知`,
      };
    }
    const event = options.data.events.find(
      (row) =>
        row.mapId === mapId &&
        row.file === reference.file &&
        row.entityId === reference.entityId &&
        sameCell(row.cell, reference.cell),
    );
    if (event === undefined) {
      return {
        kind: "failed",
        detail:
          `地图 ${mapId} (${first.door.cell[0]}, ${first.door.cell[1]}) 的通路被门` +
          `「${first.door.name}」挡住，开关是 ${switchText(link)}，但导出里找不到这个事件`,
      };
    }
    say(
      `  地图 ${mapId} (${first.door.cell[0]}, ${first.door.cell[1]}) 被门` +
        `「${first.door.name}」挡住，先调查开关 ${switchText(link)}`,
    );
    const mode = triggerModeOf(event);
    const result = await interactAt(
      io,
      {
        kind: mode === "step" ? "trigger" : "mechanism",
        mapId,
        cell: event.cell ?? first.door.cell,
        entityId: event.entityId,
        name: event.name,
      },
      {
        data: options.data,
        session,
        say,
        move: {
          say,
          ...(options.battle === undefined ? {} : { battle: options.battle }),
          ...(options.saveSlot === undefined ? {} : { saveSlot: options.saveSlot }),
          ...(options.flee === undefined ? {} : { flee: options.flee }),
          ...(options.stepEventCells === undefined
            ? {}
            : { stepEventCells: options.stepEventCells }),
        },
      },
    );
    if (result.kind !== "done" && result.kind !== "already-done") {
      return {
        kind: "failed",
        detail:
          `地图 ${mapId} (${first.door.cell[0]}, ${first.door.cell[1]}) 被门` +
          `「${first.door.name}」挡住，调查开关 ${switchText(link)} 没成功：${result.detail}`,
      };
    }
    const after = await readEntities(io);
    if (after === null) {
      return {
        kind: "failed",
        detail: `调查开关 ${switchText(link)} 后读不到实体，不能确认门开了`,
      };
    }
    const still = after.find(
      (entity) => entity.id === first.door.entityId && entity.active !== false,
    );
    if (still !== undefined) {
      return {
        kind: "failed",
        detail:
          `地图 ${mapId} (${first.door.cell[0]}, ${first.door.cell[1]}) 的开关` +
          `${switchText(link)} 已调查，但门碰撞「${first.door.name}」还在`,
      };
    }
    clearBlockedSteps(session, mapId);
    return {
      kind: "opened",
      detail:
        `地图 ${mapId} (${first.door.cell[0]}, ${first.door.cell[1]}) 的门` +
        `「${first.door.name}」已由 ${switchText(link)} 打开`,
    };
  }
  return { kind: "none" };
}
