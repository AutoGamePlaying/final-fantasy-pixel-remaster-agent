/**
 * `send("entities")`: active map entities (entrances, chests, NPCs, events and the gimmicks
 * `kind:"All"` adds), from bridge/README.md `查询通道` entities. Field meanings follow
 * bridge 0.13.4-0.13.6: `layer` is a ToLayer's target floor (0 bottom, 1 ground, 2 upper),
 * `myLayer` the entity's own floor, `switchSeconds` the time-switch interval in seconds.
 */

import {
  booleanOrFalse,
  booleanOrNull,
  cellOrNull,
  listOrEmpty,
  nameOrNull,
  numberOrNull,
  recordOrNull,
  replyMember,
  stringOrNull,
  type Cell,
} from "./common.ts";

export interface GimmickArea {
  readonly x: number | null;
  readonly y: number | null;
  readonly width: number | null;
  readonly height: number | null;
}

export interface GameEntity {
  /** Property class without the `Property` prefix (GotoMap, TresureBox, Npc, Event ...). */
  readonly kind: string | null;
  /** The full property class name, present on `kind:"All"` rows. */
  readonly class: string | null;
  /** The entity's display name as the game stores it (often Japanese). */
  readonly name: string | null;
  /** Cell (x right, y down); null when its transform cannot be converted. */
  readonly cell: Cell | null;
  /** False only when the game marks the object inactive; null when it could not be read. */
  readonly active: boolean | null;
  /** Tiled position in cells; only the first two (x, y) are kept, z is ignored. */
  readonly tile: Cell | null;
  /** Property position in cells; only the first two (x, y) are kept, z is ignored. */
  readonly pos: Cell | null;
  /** Entity id from the map property. */
  readonly id: number | null;
  /** ToLayer target layer: 0 bottom, 1 ground, 2 upper. */
  readonly layer: number | null;
  /** The entity's own layer, used to tell two floors of the same cell apart. */
  readonly myLayer: number | null;
  /** Id of the linked TileAnimRegion / PointIn object. */
  readonly linkObjectId: number | null;
  /** Event script id (0 when the event has none). */
  readonly script: number | null;
  /** OpenTrigger: already walked into once in this save. */
  readonly isAlreadyHit: boolean;
  /** TileAnimRegion: its animation is playing now. */
  readonly isPlaying: boolean;
  /** Time-switching floor: seconds between switches. */
  readonly switchSeconds: number | null;
  /** Gimmick area rectangle in cells; used to list every cell a fall/switch covers. */
  readonly gimmickArea: GimmickArea | null;
  /** GotoMap's destination map id. */
  readonly toMap: number | null;
  /** Npc id behind an NPC property. */
  readonly npc: number | null;
  /** Chest content id (item/weapon/armour content row). */
  readonly content: number | null;
  /** Chest content count. */
  readonly num: number | null;
  /** TreasureBox save flag id. */
  readonly flag: number | null;
  /** True for a hidden item (`TreasureType == 2`); null when the master did not answer. */
  readonly hidden: boolean | null;
  /** TreasureType from the master: 1 chest, 2 hidden item; null when the master is not loaded. */
  readonly treasureType: number | null;
  /** Save flag: this chest/hidden item has been opened; null when the read threw. */
  readonly opened: boolean | null;
  /** The content's display name from the game's content master. */
  readonly contentName: string | null;
}

export interface Entities {
  /** Entities on the map before filtering; null when the bridge could not read the list. */
  readonly total: number | null;
  readonly entities: GameEntity[];
}

export function parseEntities(reply: unknown): Entities {
  const body = recordOrNull(replyMember(reply, "entities", "查实体"), "entities", "查实体");
  if (body === null) return { total: null, entities: [] };
  return {
    total: numberOrNull(body.total, "entities.total", "查实体"),
    entities: listOrEmpty(body.entities, "entities.entities", "查实体").map((item, index) =>
      parseEntity(item, `entities.entities[${index}]`),
    ),
  };
}

function parseEntity(value: unknown, path: string): GameEntity {
  const entity = recordOrNull(value, path, "查实体");
  if (entity === null) throw new Error(`查实体失败:${path} 不是对象`);
  return {
    kind: stringOrNull(entity.kind, `${path}.kind`, "查实体"),
    class: stringOrNull(entity.class, `${path}.class`, "查实体"),
    name: nameOrNull(entity.name, `${path}.name`, "查实体"),
    cell: cellOrNull(entity.cell, `${path}.cell`, "查实体"),
    active: booleanOrNull(entity.active, `${path}.active`, "查实体"),
    tile: cellOrNull(entity.tile, `${path}.tile`, "查实体"),
    pos: cellOrNull(entity.pos, `${path}.pos`, "查实体"),
    id: numberOrNull(entity.id, `${path}.id`, "查实体"),
    layer: numberOrNull(entity.layer, `${path}.layer`, "查实体"),
    myLayer: numberOrNull(entity.myLayer, `${path}.myLayer`, "查实体"),
    linkObjectId: numberOrNull(entity.linkObjectId, `${path}.linkObjectId`, "查实体"),
    script: numberOrNull(entity.script, `${path}.script`, "查实体"),
    isAlreadyHit: booleanOrFalse(entity.isAlreadyHit, `${path}.isAlreadyHit`, "查实体"),
    isPlaying: booleanOrFalse(entity.isPlaying, `${path}.isPlaying`, "查实体"),
    switchSeconds: numberOrNull(entity.switchSeconds, `${path}.switchSeconds`, "查实体"),
    gimmickArea: parseArea(entity.gimmickArea, `${path}.gimmickArea`),
    toMap: numberOrNull(entity.toMap, `${path}.toMap`, "查实体"),
    npc: numberOrNull(entity.npc, `${path}.npc`, "查实体"),
    content: numberOrNull(entity.content, `${path}.content`, "查实体"),
    num: numberOrNull(entity.num, `${path}.num`, "查实体"),
    flag: numberOrNull(entity.flag, `${path}.flag`, "查实体"),
    hidden: booleanOrNull(entity.hidden, `${path}.hidden`, "查实体"),
    treasureType: numberOrNull(entity.treasureType, `${path}.treasureType`, "查实体"),
    opened: booleanOrNull(entity.opened, `${path}.opened`, "查实体"),
    contentName: nameOrNull(entity.contentName, `${path}.contentName`, "查实体"),
  };
}

function parseArea(value: unknown, path: string): GimmickArea | null {
  const area = recordOrNull(value, path, "查实体");
  if (area === null) return null;
  return {
    x: numberOrNull(area.x, `${path}.x`, "查实体"),
    y: numberOrNull(area.y, `${path}.y`, "查实体"),
    width: numberOrNull(area.width, `${path}.width`, "查实体"),
    height: numberOrNull(area.height, `${path}.height`, "查实体"),
  };
}
