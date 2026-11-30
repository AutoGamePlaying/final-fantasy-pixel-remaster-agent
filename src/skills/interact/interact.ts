/**
 * Stand next to a data-resolved object, face it, confirm, page the story and verify what changed
 * (docs/game-split.md §2.3 `toolInteract`, `planKeyPilot`, `planConfirmAgain`, `planInteract`,
 * §4 `skills/interact`, §5 task G). The target is a cell plus kind plus game data ids, resolved
 * by the caller from data; no display name is matched. The result is a discriminated union:
 * done with evidence, already done, a scene handed to the runner, uncertain when the snapshots
 * prove nothing, or failed when no stand cell works.
 */

import {
  actionDirectionAllows,
  actionSideOfFacing,
  actionSidesText,
  objectsAt,
  ALL_ACTION_SIDES,
  type Cell,
  type GameData,
} from "../../data/index.ts";
import { createGameClient, type GameEntity, type GameIO } from "../../io/index.ts";
import {
  createMoveSession,
  navigate,
  readPosition,
  type MoveSession,
  type NavigateOptions,
  type WalkFailedEvent,
} from "../move/index.ts";
import { advanceStory, readScene, type StoryOutcome, type StoryScene } from "../story/index.ts";
import {
  captureActionSnapshot,
  chestTurnedOpen,
  diffActionSnapshots,
  findTargetEntity,
  hasMeaningfulEffect,
  nearbyInteractives,
  readChestState,
} from "./evidence.ts";
import type {
  ActionSnapshot,
  ConfirmAgainResult,
  EvidenceEffect,
  Facing,
  FaceAndConfirmOptions,
  FaceAndConfirmResult,
  InteractHandoff,
  InteractHandoffReason,
  InteractOptions,
  InteractResult,
  InteractionTarget,
  NearbyInteractive,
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
export const DEFAULT_MAX_STANDS = 8;
export const DEFAULT_EVIDENCE_DISTANCE = 3;

interface StandCandidate {
  readonly spot: Cell;
  /** Null means the target cell itself: press Enter without turning. */
  readonly facing: Facing | null;
  readonly rank: number;
  readonly note: string;
}

type Settled =
  | { readonly kind: "ok" }
  | {
      readonly kind: "handoff";
      readonly scene: StoryScene;
      readonly detail: string;
    }
  | {
      readonly kind: "failed";
      readonly reason:
        | "read-failed"
        | "story-failed"
        | "story-stuck"
        | "story-timeout"
        | "field-help"
        | "unexpected-scene";
      readonly detail: string;
    };

function errorText(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

function sameCell(left: Cell | null, right: Cell | null): boolean {
  return left !== null && right !== null && left[0] === right[0] && left[1] === right[1];
}

function cellText(cell: Cell | null): string {
  return cell === null ? "读不到格子" : `(${cell[0]}, ${cell[1]})`;
}

function manhattan(left: Cell, right: Cell): number {
  return Math.abs(left[0] - right[0]) + Math.abs(left[1] - right[1]);
}

function targetKindText(target: InteractionTarget): string {
  switch (target.kind) {
    case "chest":
      return "宝箱";
    case "hiddenItem":
      return "隐藏道具";
    case "npc":
      return "NPC";
    case "event":
      return "事件";
    case "mechanism":
      return "机关";
    case "restorePoint":
      return "回复点";
    case "savePoint":
      return "存档点";
    case "shop":
      return "店员";
    case "trigger":
      return "触发事件";
  }
}

function targetLabel(target: InteractionTarget): string {
  const name = target.name ?? target.content;
  return `${targetKindText(target)}${name === null || name === undefined ? "" : `「${name}」`} ${cellText(target.cell)}`;
}

interface DirectionRow {
  readonly acceptActionDirection?: number | null;
}

/** One direction for a cell with several objects only when every one that set it agrees. */
function uniqueDirection(rows: readonly DirectionRow[]): number | null | undefined {
  let found: number | null | undefined;
  for (const row of rows) {
    const value = row.acceptActionDirection;
    if (value === undefined) continue;
    if (found !== undefined && found !== value) return undefined;
    found = value;
  }
  return found;
}

/**
 * Read the target object's `accept_action_direction` from static data when the caller did not
 * carry it. The target is resolved by kind and game id, never by display name; several objects
 * that disagree leave the restriction unknown rather than guessing one.
 */
function actionDirectionFor(data: GameData, target: InteractionTarget): number | null | undefined {
  if (target.acceptActionDirection !== undefined) return target.acceptActionDirection;
  if (target.kind === "trigger") return undefined;
  const found = objectsAt(data, target.mapId, target.cell);
  if (found.value === undefined) return undefined;
  const objects = found.value;
  switch (target.kind) {
    case "npc":
    case "shop":
      return uniqueDirection(
        target.entityId === undefined || target.entityId === null
          ? objects.npcs
          : objects.npcs.filter((npc) => npc.entityId === target.entityId),
      );
    case "chest":
    case "hiddenItem": {
      const rows = [...objects.chests, ...objects.hiddenItems];
      return uniqueDirection(
        target.flagId === undefined || target.flagId === null
          ? rows
          : rows.filter((row) => row.flagId === target.flagId),
      );
    }
    case "savePoint":
      return uniqueDirection(objects.savePoints);
    case "restorePoint":
      return uniqueDirection(objects.restorePoints) ?? uniqueDirection(objects.events);
    case "event":
    case "mechanism":
      return uniqueDirection(
        target.entityId === undefined || target.entityId === null
          ? objects.events
          : objects.events.filter((event) => event.entityId === target.entityId),
      );
  }
}

/** Null when every side is allowed; a Chinese explanation otherwise. */
function directionLimitText(direction: number | null | undefined): string | null {
  if (direction === undefined || direction === ALL_ACTION_SIDES) return null;
  if (direction === null) return "方向限制值未知";
  return `只接受从${actionSidesText(direction)}方向调查`;
}

function sceneDetail(scene: StoryScene): string {
  const parts = [
    `场面 ${scene.kind}`,
    `状态 ${scene.state ?? "None"}`,
    `地图 ${scene.map ?? "None"}`,
  ];
  if (scene.kind === "choice") parts.push(`选项:${scene.choice.options.join(" / ") || "(空)"}`);
  if (scene.kind === "dialog") parts.push(`对话:${scene.dialog.lines.join(" / ") || "(无文字)"}`);
  if (scene.kind === "battle") {
    const names = scene.enemies.flatMap((enemy) => (enemy.name === null ? [] : [enemy.name]));
    parts.push(`敌人:${names.join(" / ") || "(读不到名字)"}`);
  }
  return parts.join(" · ");
}

function handoffReason(scene: StoryScene): InteractHandoffReason | null {
  switch (scene.kind) {
    case "choice":
    case "shop":
    case "battle":
    case "menu":
    case "naming":
    case "gameover":
    case "title":
      return scene.kind;
    default:
      return null;
  }
}

function handoffDetail(scene: StoryScene): string {
  const reason = handoffReason(scene);
  if (reason === "choice") {
    // 11-12: the handoff text must contain the visible question/options, not a generic stop.
    return `出现选项,交给上层回答;${sceneDetail(scene)}`;
  }
  if (reason === "battle") {
    return `进入战斗,交给上层按规则表打;${sceneDetail(scene)}`;
  }
  if (reason === "shop") return `打开商店,交给上层处理;${sceneDetail(scene)}`;
  // 11-10: a menu left by a restart is closed by the menu skill, not guessed at here.
  return `场面要由上层处理;${sceneDetail(scene)}`;
}

/**
 * Hand an open choice/shop/battle to the runner. E:1442/1449: a resumed choice can already be
 * open and the talk+choose pair belongs to the runner, which binds it to one object and consumes
 * it once; E:1341/1359: no answer is inferred from the question text here.
 */
function handoffResult(
  scene: StoryScene,
  target: InteractionTarget,
  effects: readonly EvidenceEffect[],
  pages: number,
  attempts: number,
): InteractHandoff {
  const reason = handoffReason(scene);
  if (reason === null) throw new Error(`场面 ${scene.kind} 不能当作交给上层的场面`);
  return {
    kind: "handoff",
    reason,
    scene,
    target,
    effects,
    pages,
    attempts,
    detail: handoffDetail(scene),
  };
}

function failed(
  target: InteractionTarget,
  reason:
    | "wrong-map"
    | "unreachable"
    | "target-missing"
    | "keys-failed"
    | "facing-failed"
    | "story-failed"
    | "story-stuck"
    | "story-timeout"
    | "field-help"
    | "unexpected-scene"
    | "read-failed",
  detail: string,
  walkFailures?: readonly WalkFailedEvent[],
): InteractResult {
  return {
    kind: "failed",
    target,
    reason,
    detail,
    ...(walkFailures !== undefined && walkFailures.length > 0 ? { walkFailures } : {}),
  };
}

function done(
  target: InteractionTarget,
  effects: readonly EvidenceEffect[],
  pages: number,
  attempts: number,
): InteractResult {
  return {
    kind: "done",
    target,
    effects,
    pages,
    attempts,
    detail: `${targetLabel(target)}:${effects.map((effect) => effect.detail).join(";") || "动作完成"}`,
  };
}

function alreadyDone(
  target: InteractionTarget,
  effects: readonly EvidenceEffect[],
  detail: string,
): InteractResult {
  return {
    kind: "already-done",
    target,
    effects,
    pages: 0,
    attempts: 0,
    detail,
  };
}

function uncertain(
  target: InteractionTarget,
  reason: "no-effect" | "story-stuck" | "story-timeout" | "unexpected-scene",
  effects: readonly EvidenceEffect[],
  nearby: readonly NearbyInteractive[],
  pages: number,
  attempts: number,
  detail: string,
): InteractResult {
  return {
    kind: "uncertain",
    target,
    effects,
    pages,
    attempts,
    nearby,
    reason,
    detail,
  };
}

function isStoryState(state: string | null): boolean {
  return state === "Event" || state === "Message" || state === "FieldHelp";
}

/** Clear a leftover dialog or short event before reading the action's before-snapshot. */
async function settleBeforeAction(
  io: GameIO,
  story: ((io: GameIO) => Promise<StoryOutcome>) | undefined,
): Promise<Settled> {
  let scene: StoryScene;
  try {
    scene = await readScene(io);
  } catch (error) {
    return {
      kind: "failed",
      reason: "read-failed",
      detail: `读场面失败:${errorText(error)}`,
    };
  }
  if (scene.kind === "free") return { kind: "ok" };
  if (scene.kind !== "dialog" && !isStoryState(scene.state)) {
    const reason = handoffReason(scene);
    if (reason !== null) return { kind: "handoff", scene, detail: handoffDetail(scene) };
    return {
      kind: "failed",
      reason: "unexpected-scene",
      detail: `当前不是可交互的场面;${sceneDetail(scene)}`,
    };
  }
  let outcome: StoryOutcome;
  try {
    // 10-29/11-02: skills/story handles first-visit FieldHelp and the default naming box while
    // paging, so this module only has to classify its final outcome.
    outcome = await (story ?? advanceStory)(io);
  } catch (error) {
    return {
      kind: "failed",
      reason: "story-failed",
      detail: `清残留对话失败:${errorText(error)}`,
    };
  }
  switch (outcome.stop) {
    case "free":
      return { kind: "ok" };
    case "choice":
    case "shop":
    case "battle":
    case "menu":
    case "naming":
    case "gameover":
    case "title":
      return {
        kind: "handoff",
        scene: outcome.scene,
        detail: handoffDetail(outcome.scene),
      };
    case "fieldHelp":
      return { kind: "failed", reason: "field-help", detail: outcome.detail };
    case "stuck":
      return { kind: "failed", reason: "story-stuck", detail: outcome.detail };
    case "timeout":
      return {
        kind: "failed",
        reason: "story-timeout",
        detail: outcome.detail,
      };
  }
}

async function readEntityList(io: GameIO): Promise<GameEntity[]> {
  try {
    return (await createGameClient(io).entities("All", 600)).entities;
  } catch {
    return [];
  }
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
function standCandidates(
  target: InteractionTarget,
  here: Cell,
  entities: readonly GameEntity[],
  approach: "adjacent" | "on-target",
  actionDirection: number | null | undefined,
  exits: ReadonlySet<string>,
): StandCandidate[] {
  if (approach === "on-target") {
    return [{ spot: target.cell, facing: null, rank: 0, note: "站在目标格上" }];
  }
  const relays = relayCells(entities, target.cell);
  const occupied = occupiedCells(entities);
  const targetKey = `${target.cell[0]},${target.cell[1]}`;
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
    const relay: Cell = [target.cell[0] - dx, target.cell[1] - dy];
    if (!relays.has(`${relay[0]},${relay[1]}`)) continue;
    add([target.cell[0] - dx * 2, target.cell[1] - dy * 2], facing, 0, "隔柜台");
  }
  for (const [dx, dy, facing] of FACING) {
    add([target.cell[0] - dx, target.cell[1] - dy], facing, 1, "旁边");
  }
  for (const [dx, dy, facing] of FACING) {
    const between: Cell = [target.cell[0] - dx, target.cell[1] - dy];
    if (relays.has(`${between[0]},${between[1]}`)) continue;
    add([target.cell[0] - dx * 2, target.cell[1] - dy * 2], facing, 2, "隔一格");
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

function pressConfirm(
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

function actionProves(
  before: ActionSnapshot,
  after: ActionSnapshot,
  target: InteractionTarget,
  effects: readonly EvidenceEffect[],
): boolean {
  if (target.kind === "chest" || target.kind === "hiddenItem") {
    if (chestTurnedOpen(before, after, target)) return true;
    return effects.some((effect) => effect.kind === "item-gained" && effect.count > 0);
  }
  return hasMeaningfulEffect(effects);
}

function navigateOptionsFor(
  options: InteractOptions,
  session: MoveSession,
  target: InteractionTarget,
): NavigateOptions {
  return {
    data: options.data,
    ...options.move,
    session,
    ...(options.story === undefined ? {} : { story: options.story }),
    ...(options.fight === undefined ? {} : { fight: options.fight }),
    ...(options.say === undefined ? {} : { say: options.say }),
    label: options.move?.label ?? `interact ${cellText(target.cell)}`,
  };
}

async function handoffFromInterruption(
  io: GameIO,
  target: InteractionTarget,
  detail: string,
): Promise<InteractResult> {
  try {
    const scene = await readScene(io);
    if (handoffReason(scene) !== null) {
      return handoffResult(scene, target, [], 0, 0);
    }
    return failed(target, "unreachable", detail);
  } catch (error) {
    return failed(target, "read-failed", `读场面失败:${errorText(error)}`);
  }
}

async function tryStands(
  io: GameIO,
  target: InteractionTarget,
  candidates: readonly StandCandidate[],
  options: InteractOptions,
  session: MoveSession,
): Promise<
  | {
      readonly kind: "arrived";
      readonly candidate: StandCandidate;
    }
  | { readonly kind: "interrupted"; readonly result: InteractResult }
  | {
      readonly kind: "unknown";
      readonly detail: string;
      readonly walkFailures: readonly WalkFailedEvent[];
    }
  | {
      readonly kind: "failed";
      readonly reason: "wrong-map" | "unreachable";
      readonly detail: string;
      readonly walkFailures: readonly WalkFailedEvent[];
    }
> {
  const say = options.say ?? (() => undefined);
  const maxStands = Math.max(1, Math.trunc(options.maxStands ?? DEFAULT_MAX_STANDS));
  let lastDetail = `没有能站的格子`;
  const walkFailures: WalkFailedEvent[] = [];
  for (const candidate of candidates.slice(0, maxStands)) {
    say(`  去 ${cellText(candidate.spot)} ${candidate.note}(朝${candidate.facing ?? "原方向"})`);
    const result = await navigate(io, candidate.spot, navigateOptionsFor(options, session, target));
    for (const event of result.events) {
      if (event.kind === "walk-failed") walkFailures.push(event);
    }
    switch (result.kind) {
      case "arrived":
        if (!result.enteredMap && sameCell(result.cell, candidate.spot)) {
          return { kind: "arrived", candidate };
        }
        return {
          kind: "failed",
          reason: "wrong-map",
          detail: `站到 ${cellText(candidate.spot)} 时却到了地图 ${result.mapId}`,
          walkFailures,
        };
      case "interrupted":
        return {
          kind: "interrupted",
          result: await handoffFromInterruption(io, target, result.detail),
        };
      case "map-changed":
        return {
          kind: "failed",
          reason: "wrong-map",
          detail: `去 ${cellText(candidate.spot)} 的途中换到了地图 ${result.mapId}`,
          walkFailures,
        };
      case "unknown":
        // Read failure is not evidence that every side is unreachable (§7 item 8).
        return { kind: "unknown", detail: result.detail, walkFailures };
      default:
        lastDetail = result.detail;
        say(`  这一侧不行:${result.detail}`);
        break;
    }
  }
  return { kind: "failed", reason: "unreachable", detail: lastDetail, walkFailures };
}

/** Interact with one data-resolved object; see the module comment for the result contract. */
export async function interactAt(
  io: GameIO,
  target: InteractionTarget,
  options: InteractOptions,
): Promise<InteractResult> {
  const say = options.say ?? (() => undefined);
  if (target.kind === "chest" || target.kind === "hiddenItem") {
    const state = await readChestState(io, target);
    say(`  ${targetLabel(target)}:${state.detail}`);
    if (state.kind === "open") {
      const effects: EvidenceEffect[] =
        target.flagId === undefined || target.flagId === null
          ? []
          : [
              {
                kind: "chest-flag",
                flagId: target.flagId,
                before: true,
                after: true,
                detail: state.detail,
              },
            ];
      return alreadyDone(target, effects, `${targetLabel(target)} 已经做过:${state.detail}`);
    }
  }

  const settled = await settleBeforeAction(io, options.story);
  if (settled.kind === "failed") return failed(target, settled.reason, settled.detail);
  if (settled.kind === "handoff") {
    return handoffResult(settled.scene, target, [], 0, 0);
  }

  const position = await readPosition(io);
  if (position.kind === "unknown") {
    return failed(target, "read-failed", `读位置失败:${position.reason.detail}`);
  }
  if (position.position.map !== target.mapId) {
    return failed(
      target,
      "wrong-map",
      `目标在地图 ${target.mapId},现在在地图 ${position.position.map ?? "读不到"};先换图`,
    );
  }
  const here = position.position.cell;
  if (here === null) return failed(target, "read-failed", "位置回复里没有格子");
  const entities = await readEntityList(io);
  const actionDirection = actionDirectionFor(options.data, target);
  const exits = new Set(
    options.data.exits
      .filter((exit) => exit.mapId === target.mapId)
      .map((exit) => `${exit.cell[0]},${exit.cell[1]}`),
  );
  // A step-on script event is walked onto; an object is pressed from beside it.
  const approach = options.approach ?? (target.kind === "trigger" ? "on-target" : "adjacent");
  const candidates = standCandidates(target, here, entities, approach, actionDirection, exits);
  const limit = directionLimitText(actionDirection);
  if (candidates.length === 0) {
    const detail =
      `${targetLabel(target)} 四周没有能站的格子` + (limit === null ? "" : `;${limit}`);
    return failed(target, "unreachable", detail);
  }
  const session = options.session ?? createMoveSession();
  const arrival = await tryStands(io, target, candidates, options, session);
  if (arrival.kind === "failed") {
    const detail =
      limit === null || arrival.reason !== "unreachable"
        ? arrival.detail
        : `${arrival.detail};${limit}，这些站位都到不了`;
    return failed(target, arrival.reason, detail, arrival.walkFailures);
  }
  if (arrival.kind === "unknown") {
    return failed(target, "read-failed", arrival.detail, arrival.walkFailures);
  }
  if (arrival.kind === "interrupted") return arrival.result;

  const beforeSettled = await settleBeforeAction(io, options.story);
  if (beforeSettled.kind === "failed") {
    return failed(target, beforeSettled.reason, beforeSettled.detail);
  }
  if (beforeSettled.kind === "handoff") {
    return handoffResult(beforeSettled.scene, target, [], 0, 0);
  }

  const before = await captureActionSnapshot(io);
  if (target.entityId !== undefined && target.entityId !== null && before.entities !== null) {
    const entity = findTargetEntity(before.entities, target);
    if (entity === null) {
      return failed(target, "target-missing", `${targetLabel(target)} 在实体里找不到`);
    }
  }

  const effects: EvidenceEffect[] = [];
  let previous = before;
  let pages = 0;
  let attempts = 0;
  for (let attempt = 1; attempt <= 2; attempt += 1) {
    attempts = attempt;
    if (attempt === 1 && arrival.candidate.facing !== null) {
      const faced = await faceAndConfirm(io, arrival.candidate.facing);
      if (faced.kind === "failed") {
        return failed(
          target,
          faced.reason === "keys-failed" ? "keys-failed" : "facing-failed",
          faced.detail,
        );
      }
    } else {
      if (attempt === 2) {
        const again = await confirmAgain(io);
        if (again.kind === "failed") return failed(target, "keys-failed", again.detail);
      } else {
        const pressed = await pressConfirm(io);
        if (!pressed.ok) {
          return failed(
            target,
            "keys-failed",
            `按确认没成功:${pressed.error ?? "桥插件没有说明原因"}`,
          );
        }
        await io.sleep(CONFIRM_AFTER_MS);
      }
    }

    let outcome: StoryOutcome;
    try {
      outcome = await (options.story ?? advanceStory)(io);
    } catch (error) {
      return failed(target, "story-failed", `推进对话失败:${errorText(error)}`);
    }
    pages += outcome.pages;
    const after = await captureActionSnapshot(io);
    const stepEffects = diffActionSnapshots(previous, after, {
      cell: target.cell,
      pages: outcome.pages,
      distance: DEFAULT_EVIDENCE_DISTANCE,
    });
    effects.push(...stepEffects);

    if (outcome.stop === "fieldHelp") {
      return failed(target, "field-help", outcome.detail);
    }
    if (outcome.stop === "stuck" || outcome.stop === "timeout") {
      if (actionProves(before, after, target, effects)) {
        return done(target, effects, pages, attempts);
      }
      return uncertain(
        target,
        outcome.stop === "stuck" ? "story-stuck" : "story-timeout",
        effects,
        nearbyInteractives(before, target.cell),
        pages,
        attempts,
        `${targetLabel(target)} 之后${outcome.detail}`,
      );
    }
    if (outcome.stop !== "free") {
      return handoffResult(outcome.scene, target, effects, pages, attempts);
    }
    if (actionProves(before, after, target, effects)) {
      return done(target, effects, pages, attempts);
    }
    if (attempt === 1) {
      previous = after;
      say(`  第一次按确认没有证据,原地再按一次`);
    }
  }

  const last = effects.length === 0 ? "没有可读的变化" : "变化不能证明动作成功";
  return uncertain(
    target,
    "no-effect",
    effects,
    nearbyInteractives(before, target.cell),
    pages,
    attempts,
    `${targetLabel(target)} 调查后没有可核对的证据(${last})` +
      (nearbyInteractives(before, target.cell).length === 0
        ? ""
        : `;附近有 ${nearbyInteractives(before, target.cell)
            .map((item) => item.detail)
            .join("、")}`),
  );
}
