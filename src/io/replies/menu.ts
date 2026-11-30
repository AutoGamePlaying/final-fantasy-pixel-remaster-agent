/**
 * `query("menu")`: the field main menu and its magic, item, equipment and job windows
 * (bridge/README.md `查询通道` menu). Two cursor traps are kept from the old code:
 * `magic.abilityIndex` counts from the top of the whole list while `abilityCursor` counts from
 * the first visible row (they differ after scrolling); `item.listCursor` is the index in the
 * whole list, and the field item window is a two-column grid, so Up/Down move two entries.
 */

import {
  booleanOrFalse,
  booleanOrNull,
  listOrEmpty,
  nameOrNull,
  nullableNumbersOrEmpty,
  numberOrNull,
  recordOrNull,
  replyMember,
  stringOrNull,
} from "./common.ts";

export interface MenuCommand {
  /** Command id as text (`Item`, `Magic`, `Equipment`, `Job`, `Save` ...). */
  readonly id: string | null;
  readonly name: string | null;
  readonly enabled: boolean;
}

export interface MenuTarget {
  readonly name: string | null;
  readonly hp: number | null;
  readonly maxHp: number | null;
  readonly mp: number | null;
}

export interface ItemWindowRow {
  readonly name: string | null;
  readonly count: number | null;
}

export interface ItemWindow {
  /** Window state (`CommandSelect`, `UseSelect`, ...). */
  readonly state: string | null;
  readonly commandCursor: number | null;
  /** The highlighted item's name. */
  readonly selected: string | null;
  readonly rows: ItemWindowRow[];
  /**
   * Index in the whole item list. 11-09 first read it as a visible-window row; 11-10's real
   * machine check showed it is the whole-table index (0..30) on a two-column grid, so Down/Up
   * move two entries and `listCursor` jumps by two. `selected` is the reliable position when
   * the list has scrolled.
   */
  readonly listCursor: number | null;
  readonly targets: MenuTarget[];
  readonly targetCursor: number | null;
  readonly targetMode: string | null;
}

export interface MagicCommand {
  readonly name: string | null;
  readonly enabled: boolean;
}

export interface MagicAbility {
  readonly name: string | null;
  readonly id: number | null;
  readonly mp: number | null;
  /** False when the game greys the spell; null when the bridge does not say. */
  readonly usable: boolean | null;
}

export interface MagicWindow {
  readonly state: string | null;
  /** The character whose magic window is open. */
  readonly character: string | null;
  readonly commands: MagicCommand[];
  readonly commandCursor: number | null;
  readonly abilities: MagicAbility[];
  /** Selected index from the top of the whole list. */
  readonly abilityIndex: number | null;
  /**
   * Cursor index from the first visible row; differs from `abilityIndex` after the list
   * scrolls (10-20: the old menu read the wrong row when it used one for the other).
   */
  readonly abilityCursor: number | null;
  /** Ability id of every slot of the magic type, learned or not. */
  readonly slotIds: (number | null)[];
  /** Ability id drawn in every grid cell; blank cells keep their previous value. */
  readonly contentIds: (number | null)[];
  /** The highlighted ability id. */
  readonly selectedId: number | null;
  readonly targets: MenuTarget[];
  readonly targetCursor: number | null;
  readonly targetMode: string | null;
}

export interface EquipmentSlot {
  /** Slot name (`Weapon`, `Head`, ...). */
  readonly slot: string | null;
  /** Equipped item name; null/empty for an empty slot. */
  readonly item: string | null;
  /** FF4-FF6: whether the slot can be selected; null on FF1-FF3. */
  readonly enabled: boolean | null;
}

export interface EquipmentWindow {
  readonly state: string | null;
  readonly commandCursor: number | null;
  readonly slot: string | null;
  readonly slots: EquipmentSlot[];
  readonly slotCursor: number | null;
  readonly candidates: ItemWindowRow[];
  readonly candidateCursor: number | null;
}

export interface JobCell {
  /** Cell index in the drawn grid. */
  readonly index: number | null;
  readonly row: number | null;
  readonly col: number | null;
  readonly name: string | null;
  /** False when the job has not been unlocked. */
  readonly enabled: boolean;
  readonly active: boolean;
  readonly id: number | null;
}

export interface JobPopupCommand {
  readonly name: string | null;
  readonly enabled: boolean;
}

export interface JobPopup {
  readonly open: boolean;
  readonly job: string | null;
  readonly confirm: string | null;
  readonly cursor: number | null;
  readonly commands: JobPopupCommand[];
}

export interface JobWindow {
  readonly state: string | null;
  readonly character: string | null;
  readonly targetCursor: number | null;
  readonly jobCursor: number | null;
  /** Grid cursor's row/column; the base controller spells column "Colm". */
  readonly gridCursor: { readonly row: number | null; readonly col: number | null };
  readonly maxColumnCount: number | null;
  readonly maxRowCount: number | null;
  readonly targets: string[];
  readonly jobs: JobCell[];
  readonly popup: JobPopup | null;
}

export interface Menu {
  readonly open: boolean;
  readonly state: string | null;
  readonly commands: MenuCommand[];
  readonly cursor: number | null;
  readonly partyCursor: number | null;
  readonly item: ItemWindow | null;
  readonly magic: MagicWindow | null;
  readonly equipment: EquipmentWindow | null;
  readonly job: JobWindow | null;
}

const ACTION = "查菜单";

export function parseMenu(reply: unknown): Menu {
  const body = recordOrNull(replyMember(reply, "menu", ACTION), "menu", ACTION);
  if (body === null) return emptyMenu();
  return {
    open: booleanOrFalse(body.open, "menu.open", ACTION),
    state: stringOrNull(body.state, "menu.state", ACTION),
    commands: parseCommands(body.commands, "menu.commands"),
    cursor: numberOrNull(body.cursor, "menu.cursor", ACTION),
    partyCursor: numberOrNull(body.partyCursor, "menu.partyCursor", ACTION),
    item: parseItemWindow(body.item),
    magic: parseMagicWindow(body.magic),
    equipment: parseEquipmentWindow(body.equipment),
    job: parseJobWindow(body.job),
  };
}

function emptyMenu(): Menu {
  return {
    open: false,
    state: null,
    commands: [],
    cursor: null,
    partyCursor: null,
    item: null,
    magic: null,
    equipment: null,
    job: null,
  };
}

function parseCommands(value: unknown, path: string): MenuCommand[] {
  return listOrEmpty(value, path, ACTION).map((item, index) => {
    const row = recordOrNull(item, `${path}[${index}]`, ACTION);
    if (row === null) throw new Error(`${ACTION}失败:${path}[${index}] 不是对象`);
    return {
      id: stringOrNull(row.id, `${path}[${index}].id`, ACTION),
      name: nameOrNull(row.name, `${path}[${index}].name`, ACTION),
      enabled: booleanOrNull(row.enabled, `${path}[${index}].enabled`, ACTION) !== false,
    };
  });
}

function parseTargets(value: unknown, path: string): MenuTarget[] {
  return listOrEmpty(value, path, ACTION).map((item, index) => {
    const row = recordOrNull(item, `${path}[${index}]`, ACTION);
    if (row === null) throw new Error(`${ACTION}失败:${path}[${index}] 不是对象`);
    return {
      name: nameOrNull(row.name, `${path}[${index}].name`, ACTION),
      hp: numberOrNull(row.hp, `${path}[${index}].hp`, ACTION),
      maxHp: numberOrNull(row.maxHp, `${path}[${index}].maxHp`, ACTION),
      mp: numberOrNull(row.mp, `${path}[${index}].mp`, ACTION),
    };
  });
}

function parseItemWindow(value: unknown): ItemWindow | null {
  const body = recordOrNull(value, "menu.item", ACTION);
  if (body === null) return null;
  return {
    state: stringOrNull(body.state, "menu.item.state", ACTION),
    commandCursor: numberOrNull(body.commandCursor, "menu.item.commandCursor", ACTION),
    selected: nameOrNull(body.selected, "menu.item.selected", ACTION),
    rows: parseRows(body.rows, "menu.item.rows"),
    listCursor: numberOrNull(body.listCursor, "menu.item.listCursor", ACTION),
    targets: parseTargets(body.targets, "menu.item.targets"),
    targetCursor: numberOrNull(body.targetCursor, "menu.item.targetCursor", ACTION),
    targetMode: stringOrNull(body.targetMode, "menu.item.targetMode", ACTION),
  };
}

function parseRows(value: unknown, path: string): ItemWindowRow[] {
  return listOrEmpty(value, path, ACTION).map((item, index) => {
    const row = recordOrNull(item, `${path}[${index}]`, ACTION);
    if (row === null) throw new Error(`${ACTION}失败:${path}[${index}] 不是对象`);
    return {
      name: nameOrNull(row.name, `${path}[${index}].name`, ACTION),
      count: numberOrNull(row.count, `${path}[${index}].count`, ACTION),
    };
  });
}

function parseMagicWindow(value: unknown): MagicWindow | null {
  const body = recordOrNull(value, "menu.magic", ACTION);
  if (body === null) return null;
  return {
    state: stringOrNull(body.state, "menu.magic.state", ACTION),
    character: nameOrNull(body.character, "menu.magic.character", ACTION),
    commands: parseMagicCommands(body.commands, "menu.magic.commands"),
    commandCursor: numberOrNull(body.commandCursor, "menu.magic.commandCursor", ACTION),
    abilities: parseMagicAbilities(body.abilities, "menu.magic.abilities"),
    abilityIndex: numberOrNull(body.abilityIndex, "menu.magic.abilityIndex", ACTION),
    abilityCursor: numberOrNull(body.abilityCursor, "menu.magic.abilityCursor", ACTION),
    slotIds: nullableNumbersOrEmpty(body.slotIds, "menu.magic.slotIds", ACTION),
    contentIds: nullableNumbersOrEmpty(body.contentIds, "menu.magic.contentIds", ACTION),
    selectedId: numberOrNull(body.selectedId, "menu.magic.selectedId", ACTION),
    targets: parseTargets(body.targets, "menu.magic.targets"),
    targetCursor: numberOrNull(body.targetCursor, "menu.magic.targetCursor", ACTION),
    targetMode: stringOrNull(body.targetMode, "menu.magic.targetMode", ACTION),
  };
}

function parseMagicCommands(value: unknown, path: string): MagicCommand[] {
  return listOrEmpty(value, path, ACTION).map((item, index) => {
    const row = recordOrNull(item, `${path}[${index}]`, ACTION);
    if (row === null) throw new Error(`${ACTION}失败:${path}[${index}] 不是对象`);
    return {
      name: nameOrNull(row.name, `${path}[${index}].name`, ACTION),
      enabled: booleanOrNull(row.enabled, `${path}[${index}].enabled`, ACTION) !== false,
    };
  });
}

function parseMagicAbilities(value: unknown, path: string): MagicAbility[] {
  return listOrEmpty(value, path, ACTION).map((item, index) => {
    const row = recordOrNull(item, `${path}[${index}]`, ACTION);
    if (row === null) throw new Error(`${ACTION}失败:${path}[${index}] 不是对象`);
    return {
      name: nameOrNull(row.name, `${path}[${index}].name`, ACTION),
      id: numberOrNull(row.id, `${path}[${index}].id`, ACTION),
      mp: numberOrNull(row.mp, `${path}[${index}].mp`, ACTION),
      usable: booleanOrNull(row.usable, `${path}[${index}].usable`, ACTION),
    };
  });
}

function parseEquipmentWindow(value: unknown): EquipmentWindow | null {
  const body = recordOrNull(value, "menu.equipment", ACTION);
  if (body === null) return null;
  return {
    state: stringOrNull(body.state, "menu.equipment.state", ACTION),
    commandCursor: numberOrNull(body.commandCursor, "menu.equipment.commandCursor", ACTION),
    slot: nameOrNull(body.slot, "menu.equipment.slot", ACTION),
    slots: listOrEmpty(body.slots, "menu.equipment.slots", ACTION).map((item, index) => {
      const row = recordOrNull(item, `menu.equipment.slots[${index}]`, ACTION);
      if (row === null) throw new Error(`${ACTION}失败:menu.equipment.slots[${index}] 不是对象`);
      return {
        slot: nameOrNull(row.slot, `menu.equipment.slots[${index}].slot`, ACTION),
        item: nameOrNull(row.item, `menu.equipment.slots[${index}].item`, ACTION),
        enabled: booleanOrNull(row.enabled, `menu.equipment.slots[${index}].enabled`, ACTION),
      };
    }),
    slotCursor: numberOrNull(body.slotCursor, "menu.equipment.slotCursor", ACTION),
    candidates: parseRows(body.candidates, "menu.equipment.candidates"),
    candidateCursor: numberOrNull(body.candidateCursor, "menu.equipment.candidateCursor", ACTION),
  };
}

function parseJobWindow(value: unknown): JobWindow | null {
  const body = recordOrNull(value, "menu.job", ACTION);
  if (body === null) return null;
  const grid = recordOrNull(body.gridCursor, "menu.job.gridCursor", ACTION);
  return {
    state: stringOrNull(body.state, "menu.job.state", ACTION),
    character: nameOrNull(body.character, "menu.job.character", ACTION),
    targetCursor: numberOrNull(body.targetCursor, "menu.job.targetCursor", ACTION),
    jobCursor: numberOrNull(body.jobCursor, "menu.job.jobCursor", ACTION),
    gridCursor: {
      row: grid === null ? null : numberOrNull(grid.row, "menu.job.gridCursor.row", ACTION),
      col: grid === null ? null : numberOrNull(grid.col, "menu.job.gridCursor.col", ACTION),
    },
    maxColumnCount: numberOrNull(body.maxColumnCount, "menu.job.maxColumnCount", ACTION),
    maxRowCount: numberOrNull(body.maxRowCount, "menu.job.maxRowCount", ACTION),
    // The bridge can write a null target row; it carries no name.
    targets: listOrEmpty(body.targets, "menu.job.targets", ACTION)
      .map((item, index) =>
        item === null || item === undefined
          ? null
          : nameOrNull(item, `menu.job.targets[${index}]`, ACTION),
      )
      .filter((name): name is string => name !== null),
    jobs: listOrEmpty(body.jobs, "menu.job.jobs", ACTION).map((item, index) => {
      const row = recordOrNull(item, `menu.job.jobs[${index}]`, ACTION);
      if (row === null) throw new Error(`${ACTION}失败:menu.job.jobs[${index}] 不是对象`);
      return {
        index: numberOrNull(row.index, `menu.job.jobs[${index}].index`, ACTION),
        row: numberOrNull(row.row, `menu.job.jobs[${index}].row`, ACTION),
        col: numberOrNull(row.col, `menu.job.jobs[${index}].col`, ACTION),
        name: nameOrNull(row.name, `menu.job.jobs[${index}].name`, ACTION),
        enabled: booleanOrNull(row.enabled, `menu.job.jobs[${index}].enabled`, ACTION) !== false,
        active: booleanOrFalse(row.active, `menu.job.jobs[${index}].active`, ACTION),
        id: numberOrNull(row.id, `menu.job.jobs[${index}].id`, ACTION),
      };
    }),
    popup: parseJobPopup(body.popup),
  };
}

function parseJobPopup(value: unknown): JobPopup | null {
  const body = recordOrNull(value, "menu.job.popup", ACTION);
  if (body === null) return null;
  return {
    open: booleanOrFalse(body.open, "menu.job.popup.open", ACTION),
    job: nameOrNull(body.job, "menu.job.popup.job", ACTION),
    confirm: nameOrNull(body.confirm, "menu.job.popup.confirm", ACTION),
    cursor: numberOrNull(body.cursor, "menu.job.popup.cursor", ACTION),
    commands: listOrEmpty(body.commands, "menu.job.popup.commands", ACTION).map((item, index) => {
      const row = recordOrNull(item, `menu.job.popup.commands[${index}]`, ACTION);
      if (row === null) {
        throw new Error(`${ACTION}失败:menu.job.popup.commands[${index}] 不是对象`);
      }
      return {
        name: nameOrNull(row.name, `menu.job.popup.commands[${index}].name`, ACTION),
        enabled:
          booleanOrNull(row.enabled, `menu.job.popup.commands[${index}].enabled`, ACTION) !== false,
      };
    }),
  };
}
