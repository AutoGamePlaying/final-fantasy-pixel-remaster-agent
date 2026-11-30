/**
 * Action evidence for interactions (docs/game-split.md §2.3 `planEntitySnapshot`,
 * `planActionSnapshot`, `planEntityChanges`, `planNearbyInteractives`, `planActionEffects`,
 * `planChestAlreadyOpen/planChestAt/planChestOpened`, §4 `skills/interact/evidence`). Before and
 * after an action this reads live entities, the whole treasure flag table, the bag, position and
 * the story scene, then returns a structured change list. A read that failed is null in the
 * snapshot and a diagnostic in `issues`; it never becomes "nothing changed".
 */

import { cellKey, type Cell } from "../../data/index.ts";
import { createGameClient, type GameEntity, type GameIO, type Position } from "../../io/index.ts";
import { readTreasureFlags } from "../progress/index.ts";
import { readScene, type StoryScene } from "../story/index.ts";
import type {
  ActionSnapshot,
  ChestState,
  EvidenceContext,
  EvidenceEffect,
  InteractionTarget,
  NearbyInteractive,
  SnapshotEntity,
  SnapshotPosition,
} from "./types.ts";

const ENTITY_QUERY_MAX = 600;
const DEFAULT_EVIDENCE_DISTANCE = 3;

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

async function positionSnapshot(io: GameIO, issues: string[]): Promise<SnapshotPosition | null> {
  try {
    const position: Position = await createGameClient(io).pos();
    return {
      map: position.map,
      cell: position.cell,
      state: position.state,
      dir: position.dir,
      dialog: position.dialog,
      battle: position.battle,
    };
  } catch (error) {
    issues.push(`读位置失败:${errorText(error)}`);
    return null;
  }
}

function entityKey(entity: GameEntity, index: number): string {
  if (entity.id !== null) return `id:${entity.id}`;
  return [
    entity.kind ?? entity.class ?? "?",
    entity.name ?? "?",
    entity.cell === null ? "?" : cellKey(entity.cell[0], entity.cell[1]),
    String(index),
  ].join("|");
}

function entitySnapshot(entity: GameEntity, index: number): SnapshotEntity {
  return {
    key: entityKey(entity, index),
    id: entity.id,
    kind: entity.kind ?? entity.class,
    name: entity.name,
    cell: entity.cell,
    // Only an explicit false hides an entity; null (unreadable) is not evidence of an open chest.
    active: entity.active !== false,
    opened: entity.opened,
    script: entity.script,
    isAlreadyHit: entity.isAlreadyHit,
    pos: entity.pos,
  };
}

async function entitySnapshots(
  io: GameIO,
  issues: string[],
): Promise<ReadonlyMap<string, SnapshotEntity> | null> {
  let entities: readonly GameEntity[];
  try {
    entities = (await createGameClient(io).entities("All", ENTITY_QUERY_MAX)).entities;
  } catch (error) {
    issues.push(`读实体失败:${errorText(error)}`);
    return null;
  }
  const out = new Map<string, SnapshotEntity>();
  for (const [index, entity] of entities.entries()) {
    const snapshot = entitySnapshot(entity, index);
    if (out.has(snapshot.key)) continue;
    out.set(snapshot.key, snapshot);
  }
  return out;
}

async function itemSnapshot(
  io: GameIO,
  issues: string[],
): Promise<ReadonlyMap<string, number> | null> {
  try {
    const bag = await createGameClient(io).items();
    const out = new Map<string, number>();
    const rows = [...bag.normal, ...bag.important];
    for (const [index, row] of rows.entries()) {
      if (row.count === null) continue;
      const key = row.name ?? `#${index + 1}`;
      out.set(key, (out.get(key) ?? 0) + row.count);
    }
    return out;
  } catch (error) {
    issues.push(`读背包失败:${errorText(error)}`);
    return null;
  }
}

async function flagSnapshot(
  io: GameIO,
  issues: string[],
): Promise<ReadonlyMap<number, boolean | null> | null> {
  try {
    const read = await readTreasureFlags(io);
    if (read.kind === "flags") return read.flags;
    issues.push(
      read.kind === "unsupported"
        ? "桥插件不支持宝箱旗标,只能看实体状态"
        : read.kind === "not-ready"
          ? "宝箱旗标还没准备好(标题画面或读档中)"
          : `读宝箱旗标失败:${read.error}`,
    );
    return null;
  } catch (error) {
    issues.push(`读宝箱旗标失败:${errorText(error)}`);
    return null;
  }
}

async function sceneSnapshot(io: GameIO, issues: string[]): Promise<StoryScene | null> {
  try {
    return await readScene(io);
  } catch (error) {
    issues.push(`读场面失败:${errorText(error)}`);
    return null;
  }
}

/** Read every evidence section; one failed section stays null and is named in `issues`. */
export async function captureActionSnapshot(io: GameIO): Promise<ActionSnapshot> {
  const issues: string[] = [];
  const position = await positionSnapshot(io, issues);
  const entities = await entitySnapshots(io, issues);
  const items = await itemSnapshot(io, issues);
  const flags = await flagSnapshot(io, issues);
  const scene = await sceneSnapshot(io, issues);
  return { position, entities, items, flags, scene, issues };
}

function entitySignature(entity: SnapshotEntity): string {
  return JSON.stringify([
    entity.cell,
    entity.active,
    entity.opened,
    entity.script,
    entity.isAlreadyHit,
    entity.pos,
    entity.kind,
    entity.name,
  ]);
}

function entityLabel(entity: SnapshotEntity): string {
  return entity.name ?? entity.kind ?? entity.key;
}

function flagText(value: boolean | null): string {
  if (value === true) return "已开";
  if (value === false) return "未开";
  return "读不到";
}

function sameDialog(
  before: StoryScene | null,
  after: Extract<StoryScene, { readonly kind: "dialog" }>,
): boolean {
  if (before?.kind !== "dialog") return false;
  return (
    before.dialog.speaker === after.dialog.speaker &&
    before.dialog.lines.join("\n") === after.dialog.lines.join("\n") &&
    before.dialog.playing === after.dialog.playing
  );
}

function sameChoice(
  before: StoryScene | null,
  after: Extract<StoryScene, { readonly kind: "choice" }>,
): boolean {
  if (before?.kind !== "choice") return false;
  return (
    before.choice.kind === after.choice.kind &&
    before.choice.options.join("\n") === after.choice.options.join("\n") &&
    before.choice.defaultIndex === after.choice.defaultIndex
  );
}

function enemyNames(scene: Extract<StoryScene, { readonly kind: "battle" }>): string[] {
  return scene.enemies.flatMap((enemy) => (enemy.name === null ? [] : [enemy.name]));
}

function sceneEffects(
  before: StoryScene | null,
  after: StoryScene | null,
  pages: number,
  out: EvidenceEffect[],
): void {
  if (pages > 0) out.push({ kind: "dialog-pages", pages, detail: `翻了 ${pages} 页对话` });
  if (after === null) return;
  switch (after.kind) {
    case "dialog":
      if (!sameDialog(before, after)) {
        const lines = after.dialog.lines.filter((line) => line.trim() !== "");
        out.push({
          kind: "dialog",
          speaker: after.dialog.speaker,
          lines,
          playing: after.dialog.playing,
          detail:
            lines.length === 0 ? "出现对话窗口(没有读到文字)" : `出现对话:${lines.join(" / ")}`,
        });
      }
      break;
    case "choice":
      if (!sameChoice(before, after)) {
        out.push({
          kind: "choice",
          choiceKind: after.choice.kind,
          options: after.choice.options,
          defaultIndex: after.choice.defaultIndex,
          detail: `出现选项:${after.choice.options.join(" / ") || "(空)"}`,
        });
      }
      break;
    case "battle":
      if (before?.kind !== "battle") {
        out.push({
          kind: "battle",
          boss: after.boss,
          enemies: enemyNames(after),
          detail: after.boss ? "开始了首领战斗" : "开始了战斗",
        });
      }
      break;
    case "shop":
      if (before?.kind !== "shop") {
        out.push({ kind: "shop", detail: "打开了商店" });
      }
      break;
    case "menu":
      if (before?.kind !== "menu") {
        out.push({ kind: "menu", detail: "打开了菜单" });
      }
      break;
    case "naming":
    case "gameover":
    case "title":
    case "loading":
      if (before?.kind !== after.kind) {
        out.push({
          kind: "scene-changed",
          from: before?.kind ?? null,
          to: after.kind,
          detail: `场面变成 ${after.kind}`,
        });
      }
      break;
    default:
      break;
  }
}

function entityEffects(
  before: ReadonlyMap<string, SnapshotEntity>,
  after: ReadonlyMap<string, SnapshotEntity>,
  context: EvidenceContext,
  out: EvidenceEffect[],
): void {
  const distance = context.distance ?? DEFAULT_EVIDENCE_DISTANCE;
  const keys = [...new Set([...before.keys(), ...after.keys()])].sort();
  for (const key of keys) {
    const first = before.get(key);
    const second = after.get(key);
    if (
      first !== undefined &&
      second !== undefined &&
      entitySignature(first) === entitySignature(second)
    ) {
      continue;
    }
    const firstNear =
      first?.cell !== null && first?.cell !== undefined
        ? manhattan(first.cell, context.cell) <= distance
        : false;
    const secondNear =
      second?.cell !== null && second?.cell !== undefined
        ? manhattan(second.cell, context.cell) <= distance
        : false;
    if (!firstNear && !secondNear) continue;
    const entity = second ?? first;
    if (entity === undefined) continue;
    const change = first === undefined ? "appeared" : second === undefined ? "gone" : "changed";
    out.push({
      kind: "entity-changed",
      change,
      entityId: entity.id,
      entityKind: entity.kind,
      name: entity.name,
      cell: entity.cell,
      detail:
        change === "appeared"
          ? `${entityLabel(entity)} 出现`
          : change === "gone"
            ? `${entityLabel(entity)} 消失`
            : `${entityLabel(entity)} 状态变化`,
    });
  }
}

function itemEffects(
  before: ReadonlyMap<string, number>,
  after: ReadonlyMap<string, number>,
  out: EvidenceEffect[],
): void {
  const keys = [...new Set([...before.keys(), ...after.keys()])].sort();
  for (const item of keys) {
    const first = before.get(item) ?? 0;
    const second = after.get(item) ?? 0;
    const delta = second - first;
    if (delta > 0) {
      out.push({ kind: "item-gained", item, count: delta, detail: `得到 ${item}×${delta}` });
    } else if (delta < 0) {
      out.push({ kind: "item-lost", item, count: -delta, detail: `失去 ${item}×${-delta}` });
    }
  }
}

function flagEffects(
  before: ReadonlyMap<number, boolean | null>,
  after: ReadonlyMap<number, boolean | null>,
  out: EvidenceEffect[],
): void {
  const ids = [...new Set([...before.keys(), ...after.keys()])].sort((left, right) => left - right);
  for (const flagId of ids) {
    const first = before.get(flagId) ?? null;
    const second = after.get(flagId) ?? null;
    if (first === second) continue;
    out.push({
      kind: "chest-flag",
      flagId,
      before: first,
      after: second,
      detail: `宝箱旗标 ${flagId} 从${flagText(first)}变成${flagText(second)}`,
    });
  }
}

/**
 * Compare two action snapshots. Entity changes count only within three cells of the pressed
 * cell, and a cell-only position change is reported but deliberately not itself proof of
 * success (E:3433/3621: ordinary entrances and small displacements are not a finished station).
 */
export function diffActionSnapshots(
  before: ActionSnapshot,
  after: ActionSnapshot,
  context: EvidenceContext,
): EvidenceEffect[] {
  const out: EvidenceEffect[] = [];
  sceneEffects(before.scene, after.scene, context.pages ?? 0, out);
  if (before.entities !== null && after.entities !== null) {
    entityEffects(before.entities, after.entities, context, out);
  }
  if (before.flags !== null && after.flags !== null) {
    flagEffects(before.flags, after.flags, out);
  }
  if (before.items !== null && after.items !== null) {
    itemEffects(before.items, after.items, out);
  }
  if (before.position !== null && after.position !== null) {
    if (before.position.map !== after.position.map) {
      out.push({
        kind: "map-changed",
        fromMap: before.position.map,
        toMap: after.position.map,
        fromCell: before.position.cell,
        toCell: after.position.cell,
        detail: `从地图 ${before.position.map ?? "读不到"} 到 ${after.position.map ?? "读不到"}`,
      });
    } else if (!sameCell(before.position.cell, after.position.cell)) {
      out.push({
        kind: "position-changed",
        fromCell: before.position.cell,
        toCell: after.position.cell,
        detail: `格子从 ${cellText(before.position.cell)} 到 ${cellText(after.position.cell)}`,
      });
    }
  }
  return out;
}

function interactiveKind(kind: string | null): boolean {
  const text = (kind ?? "").replace(/Property$/u, "").toLowerCase();
  return (
    text.includes("runscript") ||
    text.includes("npc") ||
    text.includes("tresurebox") ||
    text.includes("treasurebox")
  );
}

function interactiveName(name: string | null): boolean {
  if (name === null) return false;
  return /^(?:sc_e_|ev_e_)/u.test(name) || name.includes("扉") || name.includes("スイッチ");
}

/**
 * Interactives one step from a cell, for the "nothing happened" hint. Names are used only for
 * this display hint, never to locate or choose the action target (§7 item 2).
 */
export function nearbyInteractives(snapshot: ActionSnapshot, cell: Cell): NearbyInteractive[] {
  if (snapshot.entities === null) return [];
  const out: NearbyInteractive[] = [];
  const seen = new Set<string>();
  for (const entity of snapshot.entities.values()) {
    if (!entity.active || entity.cell === null) continue;
    if (manhattan(entity.cell, cell) !== 1) continue;
    if (!interactiveKind(entity.kind) && !interactiveName(entity.name)) continue;
    const key = `${entity.cell[0]},${entity.cell[1]}|${entity.kind ?? ""}|${entity.name ?? ""}`;
    if (seen.has(key)) continue;
    seen.add(key);
    out.push({
      cell: entity.cell,
      entityId: entity.id,
      entityKind: entity.kind,
      name: entity.name,
      detail: `${cellText(entity.cell)} ${entity.name ?? entity.kind ?? "可交互物"}`,
    });
  }
  return out.sort((left, right) => left.cell[0] - right.cell[0] || left.cell[1] - right.cell[1]);
}

const KIND_WORDS: Readonly<Record<InteractionTarget["kind"], readonly string[]>> = {
  chest: ["tresurebox", "treasurebox", "treasure"],
  hiddenItem: ["tresurebox", "treasurebox", "treasure"],
  npc: ["npc"],
  event: ["event", "runscript"],
  mechanism: [
    "tolayer",
    "opentrigger",
    "tileanimregion",
    "pointin",
    "switch",
    "collider",
    "gimmick",
  ],
  restorePoint: ["event", "npc", "pointin", "restore"],
  savePoint: ["event", "npc", "pointin", "save"],
  shop: ["npc", "relayinteraction"],
  trigger: ["event", "runscript", "gotomap"],
};

function matchesKind(entity: SnapshotEntity, target: InteractionTarget): boolean {
  const kind = (entity.kind ?? "").replace(/Property$/u, "").toLowerCase();
  return KIND_WORDS[target.kind].some((word) => kind.includes(word));
}

/**
 * The live entity behind a data-resolved target: by id when the plan supplies one, else by the
 * target cell and data kind. A display name is never compared. When the map's entity read failed
 * the caller must treat this as unknown, which is why this returns null rather than guessing.
 */
export function findTargetEntity(
  entities: ReadonlyMap<string, SnapshotEntity>,
  target: InteractionTarget,
): SnapshotEntity | null {
  const values = [...entities.values()];
  if (target.entityId !== undefined && target.entityId !== null) {
    const byId = values.find((entity) => entity.id === target.entityId);
    if (byId !== undefined) return byId;
  }
  const atCell = values.filter((entity) => sameCell(entity.cell, target.cell));
  return atCell.find((entity) => matchesKind(entity, target)) ?? atCell[0] ?? null;
}

/** Whether one snapshot alone says the target chest is open (flag first, entity fallback). */
export function isChestOpened(snapshot: ActionSnapshot, target: InteractionTarget): boolean {
  if (
    target.flagId !== undefined &&
    target.flagId !== null &&
    snapshot.flags?.get(target.flagId) === true
  ) {
    return true;
  }
  if (snapshot.entities === null) return false;
  const entity = findTargetEntity(snapshot.entities, target);
  return entity !== null && (entity.opened === true || !entity.active);
}

/** Whether the action turned this chest from not-open into open, by flag or entity state. */
export function chestTurnedOpen(
  before: ActionSnapshot,
  after: ActionSnapshot,
  target: InteractionTarget,
): boolean {
  if (isChestOpened(after, target) && !isChestOpened(before, target)) return true;
  if (after.flags !== null && target.flagId !== undefined && target.flagId !== null) {
    if (after.flags.get(target.flagId) === true) return true;
  }
  return false;
}

/** Effects that can prove an interaction happened; position jitter and item loss do not. */
export function hasMeaningfulEffect(effects: readonly EvidenceEffect[]): boolean {
  return effects.some(
    (effect) =>
      (effect.kind === "chest-flag" && effect.after === true) ||
      (effect.kind === "item-gained" && effect.count > 0) ||
      effect.kind === "entity-changed" ||
      effect.kind === "map-changed" ||
      effect.kind === "dialog" ||
      effect.kind === "dialog-pages" ||
      effect.kind === "choice" ||
      effect.kind === "battle" ||
      effect.kind === "shop" ||
      effect.kind === "menu",
  );
}

async function readAllEntities(io: GameIO): Promise<GameEntity[] | null> {
  try {
    return (await createGameClient(io).entities("All", ENTITY_QUERY_MAX)).entities;
  } catch {
    return null;
  }
}

function entityMap(entities: readonly GameEntity[]): Map<string, SnapshotEntity> {
  const out = new Map<string, SnapshotEntity>();
  for (const [index, entity] of entities.entries()) {
    const snapshot = entitySnapshot(entity, index);
    if (out.has(snapshot.key)) continue;
    out.set(snapshot.key, snapshot);
  }
  return out;
}

/**
 * Read one chest's state. The save flag is authoritative (G:3819: the content id is more
 * reliable than a truncated entity name and open state is save progress, not map data); the
 * live entity's opened flag is only the fallback for an older bridge that cannot answer flags.
 */
export async function readChestState(io: GameIO, target: InteractionTarget): Promise<ChestState> {
  let flagReason = "目标没有宝箱旗标号";
  if (target.flagId !== undefined && target.flagId !== null) {
    const flagId = target.flagId;
    const read = await readTreasureFlags(io);
    if (read.kind === "flags") {
      const value = read.flags.get(flagId);
      if (value === true) {
        return { kind: "open", source: "flag", detail: `宝箱旗标 ${flagId} 已经是已开` };
      }
      if (value === false) {
        return { kind: "closed", source: "flag", detail: `宝箱旗标 ${flagId} 是未开` };
      }
      flagReason = `宝箱旗标 ${flagId} 读不到`;
    } else {
      flagReason =
        read.kind === "unsupported"
          ? "桥插件不支持宝箱旗标"
          : read.kind === "not-ready"
            ? "宝箱旗标还没准备好"
            : `读宝箱旗标失败:${read.error}`;
    }
  }
  const entities = await readAllEntities(io);
  if (entities === null) {
    return {
      kind: "unknown",
      source: "flag",
      detail: `${flagReason};实体也读不到`,
    };
  }
  const entity = findTargetEntity(entityMap(entities), target);
  if (entity === null) {
    return {
      kind: "unknown",
      source: "flag",
      detail: `${flagReason};目标实体不在`,
    };
  }
  if (entity.opened === true || !entity.active) {
    return {
      kind: "open",
      source: "entity",
      detail: `${flagReason};实体标记为已开`,
    };
  }
  if (entity.opened === false) {
    return {
      kind: "closed",
      source: "entity",
      detail: `${flagReason};实体标记为未开`,
    };
  }
  return {
    kind: "unknown",
    source: "entity",
    detail: `${flagReason};实体状态读不到`,
  };
}
