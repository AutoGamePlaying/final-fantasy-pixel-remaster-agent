/**
 * `query("sample")` and its `send("pos")` sibling: one whole game snapshot (bridge/README.md
 * `记录格式` sample). Each section is read on its own by the bridge, so one broken read can
 * leave a section null while the others stay usable. A failed section is written as
 * `{"error": "..."}`; it is treated as an unreadable section (null, or [] for the party) and the
 * message is kept in `Sample.errors`, not turned into an empty object. The fields below are the
 * ones the old engine actually read (game.ts, skills/*, the overview panel).
 */

import {
  booleanOrFalse,
  booleanOrNull,
  cellOrNull,
  isReply,
  listOrEmpty,
  listOrNull,
  nameOrNull,
  numberOrNull,
  recordOrNull,
  replyMember,
  stringOrNull,
  stringsOrEmpty,
  type Cell,
} from "./common.ts";
import { parseGameoverValue, type Gameover } from "./gameover.ts";
import { parseTimer, type GameTimer } from "./timer.ts";

export interface Scene {
  /** Unity scene name ("Title", the field scene ...). */
  readonly name: string | null;
  /** Main-game state (`Player`, `Event`, `Battle`, `Menu` ...); null outside the main game. */
  readonly state: string | null;
}

export interface SampleUser {
  /** Current map id (`CurrentMapId`). */
  readonly mapId: number | null;
  /** The game's GpsAreaId at the player (17 in Tycoon Castle); use this for maps/treasures. */
  readonly areaId: number | null;
  /**
   * The area's message key (`CurrentArea`, e.g. "MSG_MAP_NAME_18"), not a numeric area id.
   * Null when the game has no current area. 11-24 live: this was wrongly narrowed as a number.
   */
  readonly area: string | null;
  /** `CurrentAreaType`: 0 on the world map, 1 elsewhere. */
  readonly areaType: number | null;
  /** The area's display text. */
  readonly areaText: string | null;
  /** The finer location text inside the area. */
  readonly locationText: string | null;
  /** Gil held now (`OwendGil`). */
  readonly gil: number | null;
  /** FF5 win count. */
  readonly wins: number | null;
  /** Number of escapes. */
  readonly escapes: number | null;
  /** Chests opened in this save. */
  readonly chests: number | null;
  /** `SaveCompleteCount`: how many times this save has been written. */
  readonly saves: number | null;
}

export interface SampleField {
  /** Player cell (x right, y down); null when the bridge cannot convert the position. */
  readonly cell: Cell | null;
  /** The player's movement state name (`Walk`, `Ship`, `Airship`, ...). */
  readonly moveState: string | null;
}

export interface PartyAbility {
  /** The ability's display name as the game writes it. */
  readonly name: string | null;
  /** Ability type id (magic school / command kind). */
  readonly type: number | null;
  /** MP cost (`Ability.UseValue`). */
  readonly mp: number | null;
}

export interface PartyMember {
  /** Character id. */
  readonly id: number | null;
  readonly name: string | null;
  /** Current job id. */
  readonly job: number | null;
  /** Current job's display name. */
  readonly jobName: string | null;
  /** Confirmed character level. */
  readonly lv: number | null;
  /** Current HP; null when unreadable (never silently 0, which would mean dead). */
  readonly hp: number | null;
  readonly maxHp: number | null;
  readonly mp: number | null;
  readonly maxMp: number | null;
  /** Current status names (`毒` poison, `石化` petrify, ...); empty when there are none. */
  readonly status: string[];
  /**
   * Learned abilities, in the game's order. Null when the bridge could not read the list; an
   * empty array means it read the list and the character has learned nothing. Callers never
   * assume a spell from a null list; healing only uses spells that are actually here.
   */
  readonly abilities: PartyAbility[] | null;
}

export interface SampleDialog {
  readonly open: boolean;
  /** True while the game is typing a page. */
  readonly playing: boolean;
  /** Speaker name; null when the box has none. */
  readonly speaker: string | null;
  /** The lines currently shown, one per drawn line. */
  readonly lines: string[];
}

export interface ChoiceWindow {
  readonly open: boolean;
  /** Option texts from the message list; empty for a system yes/no prompt. */
  readonly options: string[];
  /** Labels drawn on screen (fallback when options is empty). */
  readonly labels: string[];
  /** Highlighted option, counted from the top; null when the cursor cannot be read. */
  readonly cursor: number | null;
}

export interface SampleChoice {
  /** The two-option window (`select`). */
  readonly select: ChoiceWindow | null;
  /** The multi-option window (`multiple`). */
  readonly multiple: ChoiceWindow | null;
}

export interface BattleUnit {
  readonly name: string | null;
  /** Monster id for an enemy, character id for a player. */
  readonly id: number | null;
  /** Bestiary number; enemies only. */
  readonly book: number | null;
  readonly hp: number | null;
  readonly maxHp: number | null;
  readonly mp: number | null;
  /** Status names (`毒` poison, `石化` petrify, ...); empty when none. */
  readonly status: string[];
  /** Enemy only: the master's boss flag. */
  readonly boss: boolean;
}

export interface SampleBattle {
  /** True while a battle is running. */
  readonly active: boolean;
  /** The running battle's `MonsterParty.Id` (encounter group); null when the bridge omitted it. */
  readonly groupId: number | null;
  /**
   * The story event that started this battle; null for a random encounter, undefined when the
   * bridge does not report it (which is not the same as "random").
   */
  readonly eventId?: string | null;
  /** FF4-FF6 ATB mode as `wait` / `active`; null for turn-based games. */
  readonly atb: string | null;
  /** Null when the list could not be read; [] means the game has no such rows. */
  readonly enemies: BattleUnit[] | null;
  readonly players: BattleUnit[] | null;
  /** The game's MonsterParty.NotEscape; null when the flag could not be read. */
  readonly notEscape: boolean | null;
  /** True when any enemy has the master's boss flag; null when it could not be read. */
  readonly boss: boolean | null;
}

/** The sections that the bridge reads independently and can fail one at a time. */
export type SampleSection =
  "scene" | "user" | "field" | "party" | "dialog" | "choice" | "battle" | "timer" | "gameover";

export interface Sample {
  readonly scene: Scene | null;
  readonly user: SampleUser | null;
  readonly field: SampleField | null;
  /** [] when the party section failed or the party is empty; see `errors.party`. */
  readonly party: PartyMember[];
  readonly dialog: SampleDialog | null;
  readonly choice: SampleChoice | null;
  readonly battle: SampleBattle | null;
  readonly timer: GameTimer | null;
  readonly gameover: Gameover | null;
  /** The bridge's `{error}` text per failed section, so a log can name the failed read. */
  readonly errors: Readonly<Partial<Record<SampleSection, string>>>;
}

const ACTION = "查快照";

export function parseSample(reply: unknown): Sample {
  const body = recordOrNull(replyMember(reply, "sample", ACTION), "sample", ACTION);
  const errors: Partial<Record<SampleSection, string>> = {};
  if (body === null) {
    return {
      scene: null,
      user: null,
      field: null,
      party: [],
      dialog: null,
      choice: null,
      battle: null,
      timer: null,
      gameover: null,
      errors,
    };
  }
  return {
    scene: parseSection("scene", body.scene, parseScene, errors),
    user: parseSection("user", body.user, parseUser, errors),
    field: parseSection("field", body.field, parseField, errors),
    party: parseSection("party", body.party, parseParty, errors) ?? [],
    dialog: parseSection("dialog", body.dialog, parseDialog, errors),
    choice: parseSection("choice", body.choice, parseChoice, errors),
    battle: parseSection("battle", body.battle, parseBattle, errors),
    timer: parseSection(
      "timer",
      body.timer,
      (value) => parseTimer(value, "sample.timer", ACTION),
      errors,
    ),
    gameover: parseSection(
      "gameover",
      body.gameover,
      (value) => parseGameoverValue(value, "sample.gameover", ACTION),
      errors,
    ),
    errors,
  };
}

/** A failed section's `{"error": "..."}` text; null when the section has no error key. */
function sectionError(value: unknown): string | null {
  if (!isReply(value)) return null;
  const error = value.error;
  if (error === undefined || error === null) return null;
  if (typeof error !== "string") throw new Error(`${ACTION}失败:分节的 error 不是字符串`);
  return error;
}

function parseSection<T>(
  section: SampleSection,
  value: unknown,
  parse: (value: unknown) => T | null,
  errors: Partial<Record<SampleSection, string>>,
): T | null {
  const error = sectionError(value);
  if (error !== null) {
    errors[section] = error;
    return null;
  }
  return parse(value);
}

function parseParty(value: unknown): PartyMember[] {
  return listOrEmpty(value, "sample.party", ACTION).map((item, index) =>
    parsePartyMember(item, `sample.party[${index}]`),
  );
}

function parseScene(value: unknown): Scene | null {
  const body = recordOrNull(value, "sample.scene", ACTION);
  if (body === null) return null;
  return {
    name: nameOrNull(body.name, "sample.scene.name", ACTION),
    state: stringOrNull(body.state, "sample.scene.state", ACTION),
  };
}

function parseUser(value: unknown): SampleUser | null {
  const body = recordOrNull(value, "sample.user", ACTION);
  if (body === null) return null;
  return {
    mapId: numberOrNull(body.mapId, "sample.user.mapId", ACTION),
    areaId: numberOrNull(body.areaId, "sample.user.areaId", ACTION),
    area: stringOrNull(body.area, "sample.user.area", ACTION),
    areaType: numberOrNull(body.areaType, "sample.user.areaType", ACTION),
    areaText: nameOrNull(body.areaText, "sample.user.areaText", ACTION),
    locationText: nameOrNull(body.locationText, "sample.user.locationText", ACTION),
    gil: numberOrNull(body.gil, "sample.user.gil", ACTION),
    wins: numberOrNull(body.wins, "sample.user.wins", ACTION),
    escapes: numberOrNull(body.escapes, "sample.user.escapes", ACTION),
    chests: numberOrNull(body.chests, "sample.user.chests", ACTION),
    saves: numberOrNull(body.saves, "sample.user.saves", ACTION),
  };
}

function parseField(value: unknown): SampleField | null {
  const body = recordOrNull(value, "sample.field", ACTION);
  if (body === null) return null;
  return {
    cell: cellOrNull(body.cell, "sample.field.cell", ACTION),
    moveState: stringOrNull(body.moveState, "sample.field.moveState", ACTION),
  };
}

function parsePartyMember(value: unknown, path: string): PartyMember {
  const body = recordOrNull(value, path, ACTION);
  if (body === null) throw new Error(`${ACTION}失败:${path} 不是对象`);
  return {
    id: numberOrNull(body.id, `${path}.id`, ACTION),
    name: nameOrNull(body.name, `${path}.name`, ACTION),
    job: numberOrNull(body.job, `${path}.job`, ACTION),
    jobName: nameOrNull(body.jobName, `${path}.jobName`, ACTION),
    lv: numberOrNull(body.lv, `${path}.lv`, ACTION),
    hp: numberOrNull(body.hp, `${path}.hp`, ACTION),
    maxHp: numberOrNull(body.maxHp, `${path}.maxHp`, ACTION),
    mp: numberOrNull(body.mp, `${path}.mp`, ACTION),
    maxMp: numberOrNull(body.maxMp, `${path}.maxMp`, ACTION),
    status: stringsOrEmpty(body.status, `${path}.status`, ACTION),
    abilities:
      body.abilities === undefined || body.abilities === null
        ? null
        : listOrEmpty(body.abilities, `${path}.abilities`, ACTION).map((item, index) =>
            parseAbility(item, `${path}.abilities[${index}]`),
          ),
  };
}

function parseAbility(value: unknown, path: string): PartyAbility {
  const body = recordOrNull(value, path, ACTION);
  if (body === null) throw new Error(`${ACTION}失败:${path} 不是对象`);
  return {
    name: nameOrNull(body.name, `${path}.name`, ACTION),
    type: numberOrNull(body.type, `${path}.type`, ACTION),
    mp: numberOrNull(body.mp, `${path}.mp`, ACTION),
  };
}

function parseDialog(value: unknown): SampleDialog | null {
  const body = recordOrNull(value, "sample.dialog", ACTION);
  if (body === null) return null;
  return {
    open: booleanOrFalse(body.open, "sample.dialog.open", ACTION),
    playing: booleanOrFalse(body.playing, "sample.dialog.playing", ACTION),
    speaker: nameOrNull(body.speaker, "sample.dialog.speaker", ACTION),
    lines: stringsOrEmpty(body.lines, "sample.dialog.lines", ACTION),
  };
}

function parseChoice(value: unknown): SampleChoice | null {
  const body = recordOrNull(value, "sample.choice", ACTION);
  if (body === null) return null;
  return {
    select: parseChoiceWindow(body.select, "sample.choice.select"),
    multiple: parseChoiceWindow(body.multiple, "sample.choice.multiple"),
  };
}

function parseChoiceWindow(value: unknown, path: string): ChoiceWindow | null {
  const body = recordOrNull(value, path, ACTION);
  if (body === null) return null;
  return {
    open: booleanOrFalse(body.open, `${path}.open`, ACTION),
    options: stringsOrEmpty(body.options, `${path}.options`, ACTION),
    labels: stringsOrEmpty(body.labels, `${path}.labels`, ACTION),
    cursor: numberOrNull(body.cursor, `${path}.cursor`, ACTION),
  };
}

function parseBattle(value: unknown): SampleBattle | null {
  const body = recordOrNull(value, "sample.battle", ACTION);
  if (body === null) return null;
  return {
    active: booleanOrFalse(body.active, "sample.battle.active", ACTION),
    groupId: numberOrNull(body.party, "sample.battle.party", ACTION),
    ...(body.eventId === undefined
      ? {}
      : { eventId: stringOrNull(body.eventId, "sample.battle.eventId", ACTION) }),
    atb: stringOrNull(body.atb, "sample.battle.atb", ACTION),
    enemies: parseUnits(body.enemies, "sample.battle.enemies"),
    players: parseUnits(body.players, "sample.battle.players"),
    notEscape: booleanOrNull(body.notEscape, "sample.battle.notEscape", ACTION),
    boss: booleanOrNull(body.boss, "sample.battle.boss", ACTION),
  };
}

function parseUnits(value: unknown, path: string): BattleUnit[] | null {
  const rows = listOrNull(value, path, ACTION);
  if (rows === null) return null;
  return rows.map((item, index) => {
    const body = recordOrNull(item, `${path}[${index}]`, ACTION);
    if (body === null) throw new Error(`${ACTION}失败:${path}[${index}] 不是对象`);
    return {
      name: nameOrNull(body.name, `${path}[${index}].name`, ACTION),
      id: numberOrNull(body.id, `${path}[${index}].id`, ACTION),
      book: numberOrNull(body.book, `${path}[${index}].book`, ACTION),
      hp: numberOrNull(body.hp, `${path}[${index}].hp`, ACTION),
      maxHp: numberOrNull(body.maxHp, `${path}[${index}].maxHp`, ACTION),
      mp: numberOrNull(body.mp, `${path}[${index}].mp`, ACTION),
      status: stringsOrEmpty(body.status, `${path}[${index}].status`, ACTION),
      // 11-24 live: the bridge sends the monster master's Boss column (an int, e.g. 1), not a
      // boolean (bridge/src/GameState.Battle.cs `o["boss"] = monster?.Boss`); non-zero is a boss.
      boss:
        typeof body.boss === "boolean"
          ? body.boss
          : (numberOrNull(body.boss, `${path}[${index}].boss`, ACTION) ?? 0) !== 0,
    };
  });
}
