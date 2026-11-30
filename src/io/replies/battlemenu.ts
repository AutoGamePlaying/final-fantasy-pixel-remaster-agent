/**
 * `query("battlemenu")`: whose turn it is, the command list and cursor, and any open magic or
 * item list (bridge/README.md `查询通道` battlemenu). State names are the game's own; a
 * window that no longer has the keys keeps its state, so callers check `menuState`,
 * `commandState`, `abilityState` and `itemState` before pressing.
 */

import {
  booleanOrFalse,
  booleanOrNull,
  listOrEmpty,
  listOrNull,
  nameOrNull,
  numberOrNull,
  recordOrNull,
  replyMember,
  stringOrNull,
  stringsOrEmpty,
} from "./common.ts";
import type { BattleUnit } from "./sample.ts";

export interface BattleCommand {
  readonly name: string | null;
  readonly id: number | null;
  /** False when the game greys the command out. */
  readonly enabled: boolean;
}

export interface BattleTarget {
  /** Target state (`Players`, `Enemys`, `EnemyAll`, `None` ...). */
  readonly state: string | null;
  /** Highlighted target row; null when the cursor cannot be read. */
  readonly cursor: number | null;
}

export interface BattleMenuItem {
  readonly id: number | null;
  readonly name: string | null;
  readonly count: number | null;
}

export interface BattleAbility {
  readonly name: string | null;
  readonly id: number | null;
  readonly mp: number | null;
}

export interface BattleShownAbility {
  readonly name: string | null;
  readonly id: number | null;
  readonly mp: number | null;
  /** True on the row the game draws as selected. */
  readonly focus: boolean;
}

export interface BattleMenu {
  /** True while a battle runs. */
  readonly battle: boolean;
  /** Battle menu state (`Waiting`, `CommandSelecting`, ...); null when no menu is up. */
  readonly menuState: string | null;
  /** Command-list state (`None` once a command was chosen). */
  readonly commandState: string | null;
  /** The character whose command is being chosen. */
  readonly actor: string | null;
  readonly commands: BattleCommand[];
  /** Highlighted command row. */
  readonly cursor: number | null;
  readonly target: BattleTarget | null;
  /** Item-list state (`UseSelect` while it has the keys). */
  readonly itemState: string | null;
  readonly items: BattleMenuItem[];
  readonly itemCursor: number | null;
  /** Every slot of the open magic type, learned or not. */
  readonly abilities: BattleAbility[];
  readonly abilityCursor: number | null;
  /** Magic-list state (`AbilitySelect` while it has the keys). */
  readonly abilityState: string | null;
  /** Name of the highlighted spell as drawn. */
  readonly ability: string | null;
  /** The spells actually drawn (blank slots keep old text and are filtered out by callers). */
  readonly shown: BattleShownAbility[];
  /** Null when the list could not be read; [] means the game has no such rows. */
  readonly players: BattleUnit[] | null;
  readonly enemies: BattleUnit[] | null;
  /** True when `MonsterParty.NotEscape` is set; null when it could not be read. */
  readonly notEscape: boolean | null;
  /** True when any enemy has the master's boss flag; null when it could not be read. */
  readonly boss: boolean | null;
}

export function parseBattleMenu(reply: unknown): BattleMenu {
  const body = recordOrNull(
    replyMember(reply, "battlemenu", "查战斗菜单"),
    "battlemenu",
    "查战斗菜单",
  );
  if (body === null) return emptyBattleMenu();
  return {
    battle: booleanOrFalse(body.battle, "battlemenu.battle", "查战斗菜单"),
    menuState: stringOrNull(body.menuState, "battlemenu.menuState", "查战斗菜单"),
    commandState: stringOrNull(body.commandState, "battlemenu.commandState", "查战斗菜单"),
    actor: nameOrNull(body.actor, "battlemenu.actor", "查战斗菜单"),
    commands: parseCommands(body.commands, "battlemenu.commands"),
    cursor: numberOrNull(body.cursor, "battlemenu.cursor", "查战斗菜单"),
    target: parseTarget(body.target),
    itemState: stringOrNull(body.itemState, "battlemenu.itemState", "查战斗菜单"),
    items: parseItems(body.items, "battlemenu.items"),
    itemCursor: numberOrNull(body.itemCursor, "battlemenu.itemCursor", "查战斗菜单"),
    abilities: parseAbilities(body.abilities, "battlemenu.abilities"),
    abilityCursor: numberOrNull(body.abilityCursor, "battlemenu.abilityCursor", "查战斗菜单"),
    abilityState: stringOrNull(body.abilityState, "battlemenu.abilityState", "查战斗菜单"),
    ability: nameOrNull(body.ability, "battlemenu.ability", "查战斗菜单"),
    shown: parseShown(body.shown, "battlemenu.shown"),
    players: parseUnits(body.players, "battlemenu.players"),
    enemies: parseUnits(body.enemies, "battlemenu.enemies"),
    notEscape: booleanOrNull(body.notEscape, "battlemenu.notEscape", "查战斗菜单"),
    boss: booleanOrNull(body.boss, "battlemenu.boss", "查战斗菜单"),
  };
}

function emptyBattleMenu(): BattleMenu {
  return {
    battle: false,
    menuState: null,
    commandState: null,
    actor: null,
    commands: [],
    cursor: null,
    target: null,
    itemState: null,
    items: [],
    itemCursor: null,
    abilities: [],
    abilityCursor: null,
    abilityState: null,
    ability: null,
    shown: [],
    players: null,
    enemies: null,
    notEscape: null,
    boss: null,
  };
}

function parseCommands(value: unknown, path: string): BattleCommand[] {
  return listOrEmpty(value, path, "查战斗菜单").map((item, index) => {
    const row = recordOrNull(item, `${path}[${index}]`, "查战斗菜单");
    if (row === null) throw new Error(`查战斗菜单失败:${path}[${index}] 不是对象`);
    return {
      name: nameOrNull(row.name, `${path}[${index}].name`, "查战斗菜单"),
      id: numberOrNull(row.id, `${path}[${index}].id`, "查战斗菜单"),
      enabled: booleanOrNull(row.enabled, `${path}[${index}].enabled`, "查战斗菜单") !== false,
    };
  });
}

function parseTarget(value: unknown): BattleTarget | null {
  const row = recordOrNull(value, "battlemenu.target", "查战斗菜单");
  if (row === null) return null;
  return {
    state: stringOrNull(row.state, "battlemenu.target.state", "查战斗菜单"),
    cursor: numberOrNull(row.cursor, "battlemenu.target.cursor", "查战斗菜单"),
  };
}

function parseItems(value: unknown, path: string): BattleMenuItem[] {
  return listOrEmpty(value, path, "查战斗菜单").map((item, index) => {
    const row = recordOrNull(item, `${path}[${index}]`, "查战斗菜单");
    if (row === null) throw new Error(`查战斗菜单失败:${path}[${index}] 不是对象`);
    return {
      id: numberOrNull(row.id, `${path}[${index}].id`, "查战斗菜单"),
      name: nameOrNull(row.name, `${path}[${index}].name`, "查战斗菜单"),
      count: numberOrNull(row.count, `${path}[${index}].count`, "查战斗菜单"),
    };
  });
}

function parseAbilities(value: unknown, path: string): BattleAbility[] {
  return listOrEmpty(value, path, "查战斗菜单").map((item, index) => {
    const row = recordOrNull(item, `${path}[${index}]`, "查战斗菜单");
    if (row === null) throw new Error(`查战斗菜单失败:${path}[${index}] 不是对象`);
    return {
      name: nameOrNull(row.name, `${path}[${index}].name`, "查战斗菜单"),
      id: numberOrNull(row.id, `${path}[${index}].id`, "查战斗菜单"),
      mp: numberOrNull(row.mp, `${path}[${index}].mp`, "查战斗菜单"),
    };
  });
}

function parseShown(value: unknown, path: string): BattleShownAbility[] {
  return listOrEmpty(value, path, "查战斗菜单").map((item, index) => {
    const row = recordOrNull(item, `${path}[${index}]`, "查战斗菜单");
    if (row === null) throw new Error(`查战斗菜单失败:${path}[${index}] 不是对象`);
    return {
      name: nameOrNull(row.name, `${path}[${index}].name`, "查战斗菜单"),
      id: numberOrNull(row.id, `${path}[${index}].id`, "查战斗菜单"),
      mp: numberOrNull(row.mp, `${path}[${index}].mp`, "查战斗菜单"),
      focus: booleanOrFalse(row.focus, `${path}[${index}].focus`, "查战斗菜单"),
    };
  });
}

function parseUnits(value: unknown, path: string): BattleUnit[] | null {
  const rows = listOrNull(value, path, "查战斗菜单");
  if (rows === null) return null;
  return rows.map((item, index) => {
    const row = recordOrNull(item, `${path}[${index}]`, "查战斗菜单");
    if (row === null) throw new Error(`查战斗菜单失败:${path}[${index}] 不是对象`);
    return {
      name: nameOrNull(row.name, `${path}[${index}].name`, "查战斗菜单"),
      id: numberOrNull(row.id, `${path}[${index}].id`, "查战斗菜单"),
      book: numberOrNull(row.book, `${path}[${index}].book`, "查战斗菜单"),
      hp: numberOrNull(row.hp, `${path}[${index}].hp`, "查战斗菜单"),
      maxHp: numberOrNull(row.maxHp, `${path}[${index}].maxHp`, "查战斗菜单"),
      mp: numberOrNull(row.mp, `${path}[${index}].mp`, "查战斗菜单"),
      status: stringsOrEmpty(row.status, `${path}[${index}].status`, "查战斗菜单"),
      // 11-24 live: enemy rows carry the monster master's Boss column (an int), not a boolean.
      boss:
        typeof row.boss === "boolean"
          ? row.boss
          : (numberOrNull(row.boss, `${path}[${index}].boss`, "查战斗菜单") ?? 0) !== 0,
    };
  });
}
