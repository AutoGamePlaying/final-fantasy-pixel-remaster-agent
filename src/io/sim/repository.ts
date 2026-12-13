/**
 * Read-only data repository for the offline fake game (docs/migration-plan.md §2 principles 1–2,
 * §6 M4). It answers questions on top of data/query and data/world only: whether a cell is
 * walkable, where an exit lands, whether a travel mode may cross a world cell, and what objects
 * sit on a cell. Preflight reports missing maps, collision data and exit landings before a run
 * starts. Export parsing stays in data/export; this repository only reads prepared master tables
 * and never writes game data.
 */

import { readFile } from "node:fs/promises";
import { join } from "node:path";
import {
  LAYER_Z,
  OPEN,
  cellKey as gridCellKey,
  characterById,
  characterLevelAt,
  charactersNamed,
  collisionSnapshotFromMap,
  csvInteger,
  eventCellsFromMap,
  findExitLanding,
  loadGameData,
  loadScripts,
  mapById,
  mapLayerAt,
  npcDoorOpenersForMap,
  objectsAt,
  parseCsvTable,
  parseMessageTable,
  parseScript,
  summarizeScript,
  verifyGameExport,
  worldPoint as worldPointAt,
  itemById,
  type CellObjects,
  type CellTuple,
  type CollisionSnapshot,
  type EventEffect,
  type ExitLanding,
  type GameCharacter,
  type GameData,
  type GameMap,
  type GameMapFile,
  type LocatedExit,
  type MapSolid,
  type ScriptFileIndex,
  type ToLayer,
} from "../../data/index.ts";
import type { GameState } from "./state.ts";
import {
  EQUIPMENT_SLOTS,
  type EquipmentSlot,
  type PartyMemberState,
  type TravelMode,
  type VehicleKind,
} from "./types.ts";

export interface Walkability {
  readonly mapId: number;
  readonly cell: CellTuple;
  readonly layer: number | null;
  readonly walkable: boolean;
  /** Null when the answer came from data; Chinese reason otherwise. */
  readonly reason: string | null;
}

export interface Travelability {
  readonly mapId: number;
  readonly cell: CellTuple;
  readonly mode: TravelMode;
  readonly passable: boolean;
  readonly reason: string | null;
}

export interface ExitLandingQuery {
  readonly exit: LocatedExit | null;
  readonly landing: ExitLanding | null;
  readonly reason: string | null;
}

export interface CellObjectsQuery {
  readonly mapId: number;
  readonly cell: CellTuple;
  readonly events: CellObjects["events"];
  readonly npcs: CellObjects["npcs"];
  readonly chests: CellObjects["chests"];
  readonly hiddenItems: CellObjects["hiddenItems"];
  readonly exits: CellObjects["exits"];
  readonly savePoints: CellObjects["savePoints"];
  readonly restorePoints: CellObjects["restorePoints"];
  readonly reason: string | null;
}

export interface WorldPointQuery {
  readonly cell: CellTuple | null;
  readonly layer: number | null;
  readonly reason: string | null;
}

export type PreflightProblemKind =
  | "missing-map"
  | "duplicate-map"
  | "missing-collision"
  | "missing-exit-target"
  | "missing-exit-landing";

export interface PreflightProblem {
  readonly kind: PreflightProblemKind;
  readonly mapId: number;
  readonly detail: string;
}

export interface PreflightReport {
  readonly maps: readonly number[];
  readonly ok: boolean;
  readonly problems: readonly PreflightProblem[];
}

export interface LoadGameRepositoryOptions {
  readonly data?: GameData;
  readonly env?: NodeJS.ProcessEnv;
  readonly signal?: AbortSignal;
}

const MODE_NAMES: Readonly<Record<TravelMode, string>> = {
  walk: "步行",
  chocobo: "陆行鸟",
  blackChocobo: "黑陆行鸟",
  ship: "船",
  drake: "飞龙",
  airship: "飞空艇",
  submarine: "潜水艇",
};

function mapCellKey(cell: CellTuple): string {
  return gridCellKey(cell[0], cell[1]);
}

function sameCell(left: CellTuple, right: CellTuple): boolean {
  return left[0] === right[0] && left[1] === right[1];
}

function valueAt(rows: readonly string[], cell: CellTuple): string | undefined {
  return rows[cell[1]]?.[cell[0]];
}

function inRows(rows: readonly string[], cell: CellTuple): boolean {
  return cell[0] >= 0 && cell[1] >= 0 && cell[1] < rows.length;
}

/** Message files are read in this order; the first file that holds a key wins. */
const MESSAGE_FILES = [
  "system_zhc.txt",
  "story_mes_zhc.txt",
  "system_ja.txt",
  "story_mes_ja.txt",
  "system_en.txt",
  "story_mes_en.txt",
];

/** `transportation.csv` message ids name the vehicle a SetVehicle row creates. */
const TRANSPORTATION_VEHICLES: Readonly<Record<string, VehicleKind>> = {
  MSG_SYSTEM_390: "chocobo",
  MSG_SYSTEM_391: "blackChocobo",
  MSG_SYSTEM_392: "drake",
  MSG_SYSTEM_393: "ship",
  MSG_MAP_NAME_02: "airship",
  MSG_MAP_NAME_13: "ship",
  MSG_MAP_NAME_27: "ship",
  MSG_MAP_NAME_60: "submarine",
};

export interface EquipmentDefinition {
  readonly itemId: number;
  readonly name: string;
  readonly kind: "weapon" | "armor";
  readonly slots: readonly EquipmentSlot[];
  readonly jobGroup: number;
  readonly power: number;
}

interface EquipmentRules {
  readonly definitions: ReadonlyMap<number, EquipmentDefinition>;
  readonly jobs: ReadonlyMap<string, number>;
  readonly acceptedJobs: ReadonlyMap<string, boolean>;
  readonly missing: readonly string[];
}

interface MasterNames {
  readonly conditions: ReadonlyMap<number, string>;
  readonly vehicles: ReadonlyMap<number, VehicleKind>;
  /** `transportation.csv.encounter_flag`: whether this row may roll encounters. */
  readonly encounterFlags: ReadonlyMap<number, boolean>;
  /** `foot_information.csv.subtract_steps` when every terrain row agrees (FF5: 5). */
  readonly stepUnits: number | null;
  readonly messages: ReadonlyMap<string, string>;
}

async function readMasterText(path: string): Promise<string | null> {
  try {
    return await readFile(path, "utf8");
  } catch {
    return null;
  }
}

async function loadMessages(filesRoot: string): Promise<ReadonlyMap<string, string>> {
  const messages = new Map<string, string>();
  for (const file of MESSAGE_FILES) {
    const path = join(filesRoot, "Data", "Message", file);
    const text = await readMasterText(path);
    if (text === null) continue;
    for (const [key, value] of parseMessageTable(text)) {
      if (!messages.has(key)) messages.set(key, value);
    }
  }
  return messages;
}

/**
 * Read the two master tables the fake game needs besides data/query: condition names and the
 * transportation row `SetVehicle` points at. They are loaded once before the first operation,
 * not during a run; data/query does not export either table, so data/export's public CSV readers
 * parse them. A missing file means "name unknown", never a failed run.
 */
async function loadMasterNames(filesRoot: string): Promise<MasterNames> {
  const master = join(filesRoot, "Data", "Master");
  const [messages, conditionText, transportationText, footText] = await Promise.all([
    loadMessages(filesRoot),
    readMasterText(join(master, "condition.csv")),
    readMasterText(join(master, "transportation.csv")),
    readMasterText(join(master, "foot_information.csv")),
  ]);
  const conditions = new Map<number, string>();
  if (conditionText !== null) {
    for (const row of parseCsvTable(conditionText)) {
      const id = csvInteger(row.id);
      const key = (row.mes_id_name ?? "").trim();
      if (id === null || key === "" || key === "None") continue;
      const translated = messages.get(key);
      const name = translated === undefined && !key.startsWith("MSG_") ? key : translated;
      if (name !== undefined && name !== "") conditions.set(id, name);
    }
  }
  const vehicles = new Map<number, VehicleKind>();
  const encounterFlags = new Map<number, boolean>();
  if (transportationText !== null) {
    for (const row of parseCsvTable(transportationText)) {
      const id = csvInteger(row.id);
      const kind = TRANSPORTATION_VEHICLES[(row.message_id ?? "").trim()];
      if (id !== null && kind !== undefined) vehicles.set(id, kind);
      const flag = (row.encounter_flag ?? "").trim();
      if (id !== null && (flag === "0" || flag === "1")) {
        encounterFlags.set(id, flag === "1");
      }
    }
  }
  const stepUnits = new Set<number>();
  if (footText !== null) {
    for (const row of parseCsvTable(footText)) {
      const value = csvInteger(row.subtract_steps);
      if (value !== null && value > 0) stepUnits.add(value);
    }
  }
  return {
    conditions,
    vehicles,
    encounterFlags,
    stepUnits: stepUnits.size === 1 ? ([...stepUnits][0] ?? null) : null,
    messages,
  };
}

function requiredCsvInteger(row: Record<string, string>, key: string, file: string): number {
  const value = csvInteger(row[key]);
  if (value === null) throw new Error(`${file} 的 ${key} 不是整数：${row[key] ?? "（缺字段）"}`);
  return value;
}

function masterName(key: string, messages: ReadonlyMap<string, string>): string {
  return messages.get(key) ?? key;
}

async function loadEquipmentRules(
  filesRoot: string,
  data: GameData,
  messages: ReadonlyMap<string, string>,
): Promise<EquipmentRules> {
  const master = join(filesRoot, "Data", "Master");
  const names = ["weapon.csv", "armor.csv", "job.csv", "job_group.csv", "parts_group.csv"];
  const texts = await Promise.all(
    names.map(async (name) => await readMasterText(join(master, name))),
  );
  const [weaponText, armorText, jobText, jobGroupText, partsText] = texts;
  const missing = names.filter((_, index) => texts[index] === null);
  const parts = new Map<number, EquipmentSlot[]>();
  for (const row of parseCsvTable(partsText ?? "")) {
    const group = requiredCsvInteger(row, "id", "parts_group.csv");
    const slots: EquipmentSlot[] = [];
    for (let index = 0; index < EQUIPMENT_SLOTS.length; index += 1) {
      if (requiredCsvInteger(row, `equip${index + 1}_possible`, "parts_group.csv") === 1) {
        const slot = EQUIPMENT_SLOTS[index];
        if (slot !== undefined) slots.push(slot);
      }
    }
    parts.set(group, slots);
  }
  const jobs = new Map<string, number>();
  for (const row of parseCsvTable(jobText ?? "")) {
    const id = requiredCsvInteger(row, "id", "job.csv");
    const name = masterName((row.mes_id_name ?? "").trim(), messages);
    if (name === "" || name === "None") continue;
    if (jobs.has(name)) throw new Error(`job.csv 的职业名「${name}」重复，不能确定职业 id`);
    jobs.set(name, id);
  }
  const acceptedJobs = new Map<string, boolean>();
  for (const row of parseCsvTable(jobGroupText ?? "")) {
    const group = requiredCsvInteger(row, "id", "job_group.csv");
    for (const job of jobs.values()) {
      const accepted = requiredCsvInteger(row, `job${job}_accept`, "job_group.csv");
      acceptedJobs.set(`${group}:${job}`, accepted === 1);
    }
  }
  const definitions = new Map<number, EquipmentDefinition>();
  const readDefinitions = (
    text: string | null | undefined,
    kind: "weapon" | "armor",
    powerField: "attack" | "defense",
  ): void => {
    for (const row of parseCsvTable(text ?? "")) {
      const masterId = requiredCsvInteger(row, "id", `${kind}.csv`);
      const items = data.items.filter((item) => item.kind === kind && item.typeValue === masterId);
      if (items.length > 1) throw new Error(`道具数据有多个 ${kind} ${masterId}，不能确定装备`);
      const item = items[0];
      if (item === undefined) continue;
      const jobGroup = requiredCsvInteger(row, "equip_job_group_id", `${kind}.csv`);
      const partsGroup = requiredCsvInteger(row, "parts_group_id", `${kind}.csv`);
      const slots = parts.get(partsGroup);
      if (slots === undefined) {
        throw new Error(`parts_group.csv 没有装备 ${item.id} 的部位组 ${partsGroup}`);
      }
      const name = item.names.zhc ?? item.names.en ?? item.names.ja ?? null;
      if (name === null) throw new Error(`装备 ${item.id} 没有可用名字`);
      definitions.set(item.id, {
        itemId: item.id,
        name,
        kind,
        slots,
        jobGroup,
        power: requiredCsvInteger(row, powerField, `${kind}.csv`),
      });
    }
  };
  readDefinitions(weaponText, "weapon", "attack");
  readDefinitions(armorText, "armor", "defense");
  return { definitions, jobs, acceptedJobs, missing };
}

/** The effects of one timer script, or a Chinese reason why the data cannot supply them. */
export interface TimerScriptEffects {
  readonly effects: readonly EventEffect[];
  readonly reason: string | null;
}

export class GameRepository {
  readonly game: string;
  private readonly data: GameData;
  private readonly env: NodeJS.ProcessEnv | undefined;
  private readonly mapFiles: Map<number, GameMapFile>;
  private readonly collisions: Map<number, CollisionSnapshot | null>;
  private readonly eventCells: Map<number, ReadonlySet<string>>;
  /** Touch stones are solid objects: their exported event row must not open the cell. */
  private readonly touchJumpCells: Map<number, ReadonlySet<string>>;
  /** Cells occupied by a chest or a data-marked solid event: never walkable. */
  private readonly solidCells: Map<number, ReadonlySet<string>>;
  /** Scripted `collision:true` objects by cell; hiding one removes its block (task 89). */
  private readonly solidObjects: Map<number, ReadonlyMap<string, readonly MapSolid[]>>;
  /** Solid event cells whose condition can make them passable once the flag is set. */
  private readonly conditionalSolidCells: Map<
    number,
    ReadonlyMap<
      string,
      readonly { readonly flag: string; readonly index: number; readonly value: number }[]
    >
  >;
  private readonly duplicateMaps: Set<number>;
  private masterNames: MasterNames = {
    conditions: new Map(),
    vehicles: new Map(),
    encounterFlags: new Map(),
    stepUnits: null,
    messages: new Map(),
  };
  private scripts: ScriptFileIndex | null = null;
  private equipment: EquipmentRules | null = null;
  private preparePromise: Promise<void> | null = null;

  constructor(data: GameData, env?: NodeJS.ProcessEnv) {
    this.game = data.game;
    this.data = data;
    this.env = env;
    this.mapFiles = new Map();
    this.collisions = new Map();
    this.eventCells = new Map();
    this.touchJumpCells = new Map();
    this.solidCells = new Map();
    this.solidObjects = new Map();
    this.conditionalSolidCells = new Map();
    this.duplicateMaps = new Set();
    for (const map of data.maps) {
      if (this.mapFiles.has(map.id)) {
        this.duplicateMaps.add(map.id);
        continue;
      }
      this.mapFiles.set(map.id, map);
      this.collisions.set(map.id, collisionSnapshotFromMap(map));
      this.eventCells.set(map.id, eventCellsFromMap(map));
      this.touchJumpCells.set(
        map.id,
        new Set(
          map.jumps.filter((jump) => jump.kind === "touch").map((jump) => mapCellKey(jump.cell)),
        ),
      );
      const solid = new Set<string>();
      const solidObjects = new Map<string, MapSolid[]>();
      const conditional = new Map<
        string,
        readonly { readonly flag: string; readonly index: number; readonly value: number }[]
      >();
      for (const chest of map.chests) solid.add(mapCellKey(chest.cell));
      // Only exported door links with a known opener block here: either an event switch
      // (`switch !== null`, task 89) or a unique same-map NPC script opener resolved by
      // `data/script/npc-doors.ts` (12-13, tasks 107/108: FF5 map 31 Beginner's Hall counters
      // and map 70 gate). Other `collision:true` type-5 objects and unresolved `switch === null`
      // links stay optimistic so the fake game does not turn furniture/unknown doors into walls.
      const knownDoors = (map.doors ?? []).filter((door) => door.switch !== null);
      const npcDoors = npcDoorOpenersForMap(data, map.id);
      const doorCells = new Set([
        ...knownDoors.map((door) => mapCellKey(door.door.cell)),
        ...npcDoors.map((opener) => mapCellKey(opener.door.cell)),
      ]);
      const doorEntities = new Set([
        ...knownDoors.flatMap((door) => (door.door.entityId === null ? [] : [door.door.entityId])),
        ...npcDoors.map((opener) => opener.door.entityId),
      ]);
      for (const object of map.solids ?? []) {
        if (object.entityId === null || !doorEntities.has(object.entityId)) continue;
        const key = mapCellKey(object.cell);
        const rows = solidObjects.get(key) ?? [];
        rows.push(object);
        solidObjects.set(key, rows);
      }
      for (const event of map.events) {
        if (event.cell === null || event.solid !== true) continue;
        // A door-link cell is handled by the dynamic door object above, which disappears after
        // the switch script. Other type-5 scripted objects stay a static wall as before.
        if (event.objectType === 5 && doorCells.has(mapCellKey(event.cell))) continue;
        if (event.condition === null) solid.add(mapCellKey(event.cell));
        else conditional.set(mapCellKey(event.cell), event.condition);
      }
      this.solidCells.set(map.id, solid);
      this.solidObjects.set(map.id, solidObjects);
      this.conditionalSolidCells.set(map.id, conditional);
    }
  }

  /**
   * The loaded data, for the fake game's query and battle modules. They only call data/query
   * on it and never mutate the export.
   */
  gameData(): GameData {
    return this.data;
  }

  characterNamed(name: string): GameCharacter {
    const found = charactersNamed(this.data, name);
    if (found.reason !== null || found.values.length !== 1) {
      throw new Error(
        found.reason ??
          `三语名「${name}」对应 ${found.values.length} 个角色，不能任选一个入队或离队`,
      );
    }
    const character = found.values[0];
    if (character === undefined) throw new Error(`游戏数据里找不到角色「${name}」`);
    return character;
  }

  /**
   * First join uses `character_status.csv`'s own lv/exp. 11-11 live: Reina and Galuf join together
   * at 13:24:55 at Lv1 while Bartz is already Lv2, and Faris joins at 15:30:51 at Lv3 (row 4:
   * lv3/exp50). `UserDataManager.GetAverageExpInPartyCharacter` exists, but applying it here
   * would put them at Bartz's level and Faris above Lv8; task 62 checked that the fake game's
   * "Galuf 1→7" was one station's accumulated levels from the wrong encounter table, not a
   * join-level rule.
   */
  initialPartyMember(characterId: number): PartyMemberState {
    const found = characterById(this.data, characterId);
    const character = found.value;
    if (character === undefined) {
      throw new Error(`假游戏入队失败：${found.reason ?? `角色 ${characterId} 没有数据`}`);
    }
    const initial = characterLevelAt(this.data, characterId, character.initialLevel);
    if (initial.value === undefined) {
      throw new Error(`假游戏入队失败：${initial.reason ?? "角色初始成长未知"}`);
    }
    const name = character.names.zhc ?? character.names.en ?? character.names.ja;
    const job =
      character.initialJobNames.zhc ?? character.initialJobNames.en ?? character.initialJobNames.ja;
    if (name === null || job === null) {
      throw new Error(
        `假游戏入队失败：角色 ${characterId} 或职业 ${character.initialJobId} 没有名字`,
      );
    }
    return {
      characterId,
      name,
      jobId: character.initialJobId,
      job,
      level: character.initialLevel,
      hp: initial.value.maxHp,
      maxHp: initial.value.maxHp,
      mp: initial.value.maxMp,
      maxMp: initial.value.maxMp,
      statuses: [],
      skills: [],
      experience: character.initialExperience,
      stats: initial.value.stats,
    };
  }

  equipmentDefinition(itemId: number): EquipmentDefinition {
    const rules = this.equipmentRules();
    const definition = rules.definitions.get(itemId);
    if (definition === undefined) {
      const found = itemById(this.data, itemId).value;
      throw new Error(
        `装备规则表里没有道具 ${itemId}（${found?.names.zhc ?? "名字未知"}）的攻击/防御或职业数据`,
      );
    }
    return definition;
  }

  canEquip(member: PartyMemberState, definition: EquipmentDefinition): boolean {
    const rules = this.equipmentRules();
    const job = rules.jobs.get(member.job);
    if (job === undefined) throw new Error(`job.csv 里找不到职业「${member.job}」的 id`);
    const accepted = rules.acceptedJobs.get(`${definition.jobGroup}:${job}`);
    if (accepted === undefined) {
      throw new Error(
        `job_group.csv 没有职业「${member.job}」对装备组 ${definition.jobGroup} 的许可`,
      );
    }
    return accepted;
  }

  private equipmentRules(): EquipmentRules {
    if (this.equipment === null)
      throw new Error("假游戏还没装载装备规则，先完成 repository.prepare");
    if (this.equipment.missing.length > 0) {
      throw new Error(`假游戏缺少装备规则表：${this.equipment.missing.join("、")}`);
    }
    return this.equipment;
  }

  /** Load the master names and the script index once, before the first fake-game operation. */
  prepare(signal?: AbortSignal): Promise<void> {
    this.preparePromise ??= this.prepareOnce(signal);
    return this.preparePromise;
  }

  private async prepareOnce(signal?: AbortSignal): Promise<void> {
    const env = this.env ?? process.env;
    const { directory } = await verifyGameExport(this.game, { env, signal });
    const [names, scripts] = await Promise.all([
      loadMasterNames(directory),
      // Fixtures without Res/Map simply cannot run timer scripts; that is not a failed run.
      loadScripts(this.game, env).catch(() => null),
    ]);
    const equipment = await loadEquipmentRules(directory, this.data, names.messages);
    signal?.throwIfAborted();
    this.masterNames = names;
    this.scripts = scripts;
    this.equipment = equipment;
  }

  /**
   * Whether the map event object on this cell is active under the current flags. The graph
   * node's availability is the script's path, not the map object's `condition`; ignoring the
   * latter made the helm event fire even after [13]=1.
   */
  eventActive(state: GameState, mapId: number, cell: CellTuple, entityId: number | null): boolean {
    if (entityId !== null && state.entityState(mapId, entityId)?.active === false) return false;
    const atCell = this.objectsOn(mapId, cell).events;
    const event =
      entityId === null
        ? atCell[0]
        : (this.map(mapId)?.events.find((row) => row.entityId === entityId) ??
          atCell.find((row) => row.entityId === entityId));
    if (event === undefined || event.condition === null) return true;
    return event.condition.every(
      (condition) => (state.flagValue(condition.flag, condition.index) ?? 0) === condition.value,
    );
  }

  /** A message table entry by key, used for the bridge's yes/no choice labels. */
  messageText(key: string): string | null {
    return this.masterNames.messages.get(key) ?? null;
  }

  /** The Chinese condition name from condition.csv and the system messages, or null. */
  conditionName(id: number): string | null {
    return this.masterNames.conditions.get(id) ?? null;
  }

  /** The vehicle kind a SetVehicle transportation id creates, or null when unknown. */
  vehicleKind(transportationId: number): VehicleKind | null {
    return this.masterNames.vehicles.get(transportationId) ?? null;
  }

  /**
   * `transportation.csv.encounter_flag` for a script-created row. Null means the row or the
   * table was not read, so the caller must fall back to the kind, never to "no encounters".
   */
  vehicleEncounter(transportationId: number): boolean | null {
    return this.masterNames.encounterFlags.get(transportationId) ?? null;
  }

  /**
   * Encounter counter units added by one walked cell: `foot_information.csv.subtract_steps`
   * (all 30 FF5 terrain rows are 5). Null when the table is absent or disagrees; callers then
   * use 1, never a guessed per-map rate.
   */
  encounterStepUnits(): number | null {
    return this.masterNames.stepUnits;
  }

  /**
   * A SetTimer names a script file, not a bound map object, so the flag graph cannot supply it.
   * The prepared script index can: summarize that file's main entry as event effects.
   */
  timerEffects(script: string): TimerScriptEffects {
    if (this.scripts === null) {
      return { effects: [], reason: "假游戏没有读到脚本文件" };
    }
    const files = this.scripts.byName.get(script.toLowerCase());
    if (files === undefined || files.length === 0) {
      return { effects: [], reason: `数据里找不到到期脚本 ${script}` };
    }
    const locations = new Set(files.map((file) => file.location));
    if (locations.size > 1) {
      return {
        effects: [],
        reason: `到期脚本 ${script} 有 ${locations.size} 个同名文件，不能确定`,
      };
    }
    const file = files[0];
    if (file === undefined) {
      return { effects: [], reason: `数据里找不到到期脚本 ${script}` };
    }
    const parsed = parseScript(file.value, file.name);
    const segment = parsed.segments.find((candidate) => candidate.label.toLowerCase() === "main");
    const entryPoint = segment?.entryPoint ?? parsed.segments[0]?.entryPoint ?? 0;
    const summary = summarizeScript(parsed);
    const effects = summary.effects
      .filter((effect) => effect.entryPoint === entryPoint)
      .map((effect) => ({
        scriptName: parsed.name,
        scriptLocation: file.location,
        instructionIndex: effect.instructionIndex,
        path: effect.path,
        afterBattle: false,
        effect,
      }));
    return { effects, reason: null };
  }

  /** Every exported ToLayer object on a cell; an empty list means this is not a layer cell. */
  toLayersOn(mapId: number, cell: CellTuple): readonly ToLayer[] {
    const map = this.map(mapId);
    if (map === null) return [];
    return map.toLayers.filter((layer) => layer.cell[0] === cell[0] && layer.cell[1] === cell[1]);
  }

  /** Resolve one map without ever choosing between duplicate exports. */
  map(mapId: number): GameMap | null {
    return this.uniqueMap(mapId).map;
  }

  /** Whether the party can stand on this cell on the given layer (null = the search layer). */
  canWalk(
    mapId: number,
    cell: CellTuple,
    layer: number | null = null,
    state?: GameState,
  ): Walkability {
    const resolved = this.uniqueMap(mapId);
    if (resolved.map === null) {
      return { mapId, cell, layer, walkable: false, reason: resolved.reason };
    }
    const collision = this.collisions.get(mapId) ?? null;
    if (collision === null) {
      if (resolved.map.world !== undefined) {
        const world = this.worldTravel(resolved.map, cell, "walk");
        return {
          mapId,
          cell,
          layer,
          walkable: world.passable,
          reason: world.reason,
        };
      }
      return {
        mapId,
        cell,
        layer,
        walkable: false,
        reason: `地图 ${mapId} 没有碰撞数据，也没有世界地形数据`,
      };
    }
    const heights = this.heightsOf(collision);
    // A cutscene layer may not be an exported collision layer; on a single-layer map a script
    // layer 0–3 is the same floor (map 192's script layer 2 vs GroundCollision height 1).
    const height =
      layer === null
        ? this.defaultHeight(collision, heights)
        : (this.collisionHeightFor(mapId, layer) ?? layer);
    if (height === null) {
      return {
        mapId,
        cell,
        layer,
        walkable: false,
        reason: `地图 ${mapId} 没有碰撞层`,
      };
    }
    const rows = heights.get(height);
    if (rows === undefined) {
      return {
        mapId,
        cell,
        layer,
        walkable: false,
        reason: `地图 ${mapId} 没有第 ${height} 层碰撞`,
      };
    }
    if (!inRows(rows, cell)) {
      return {
        mapId,
        cell,
        layer,
        walkable: false,
        reason: `地图 ${mapId} 格子 (${cell[0]},${cell[1]}) 超出第 ${height} 层碰撞范围`,
      };
    }
    const blockingNpc = resolved.map.npcs.find((npc) => {
      if (npc.entityId === null) return false;
      const runtime = state?.entityState(mapId, npc.entityId);
      if (runtime?.active !== true) return false;
      return sameCell(runtime.cell, cell);
    });
    // A door collision is an entity, not a collision-grid value: it blocks until the switch
    // script hides it. A hidden object (state active false) no longer blocks (task 89).
    const solidRows = this.solidObjects.get(mapId)?.get(mapCellKey(cell)) ?? [];
    const blockingSolid = solidRows.find((row) => {
      if (row.entityId !== null && state?.entityState(mapId, row.entityId)?.active === false) {
        return false;
      }
      if (row.condition !== undefined && row.condition !== null) {
        return row.condition.every(
          (condition) =>
            (state?.flagValue(condition.flag, condition.index) ?? 0) === condition.value,
        );
      }
      return true;
    });
    if (
      blockingNpc !== undefined ||
      blockingSolid !== undefined ||
      this.solidCells.get(mapId)?.has(mapCellKey(cell)) === true
    ) {
      return {
        mapId,
        cell,
        layer: height,
        walkable: false,
        reason:
          blockingSolid === undefined
            ? `地图 ${mapId} 格子 (${cell[0]},${cell[1]}) 被实心物件占用（宝箱/NPC/实心事件）`
            : `地图 ${mapId} 格子 (${cell[0]},${cell[1]}) 被门/机关物件「${blockingSolid.name}」占用`,
      };
    }
    const conditional = this.conditionalSolidCells.get(mapId)?.get(mapCellKey(cell));
    if (
      conditional !== undefined &&
      state !== undefined &&
      !conditional.every((row) => (state.flagValue(row.flag, row.index) ?? 0) === row.value)
    ) {
      // The blocking event's condition is false (boss already beaten); the stair is open.
    } else if (conditional !== undefined && state === undefined) {
      return {
        mapId,
        cell,
        layer: height,
        walkable: false,
        reason: `地图 ${mapId} 格子 (${cell[0]},${cell[1]}) 的实心事件条件未知`,
      };
    } else if (conditional !== undefined) {
      return {
        mapId,
        cell,
        layer: height,
        walkable: false,
        reason: `地图 ${mapId} 格子 (${cell[0]},${cell[1]}) 被条件成立的实心事件挡住`,
      };
    }
    const value = valueAt(rows, cell);
    const isEvent =
      this.eventCells.get(mapId)?.has(mapCellKey(cell)) === true &&
      this.touchJumpCells.get(mapId)?.has(mapCellKey(cell)) !== true;
    const walkable = value !== undefined && (OPEN.has(value) || isEvent);
    return {
      mapId,
      cell,
      layer: height,
      walkable,
      reason: walkable
        ? null
        : `地图 ${mapId} 格子 (${cell[0]},${cell[1]}) 在第 ${height} 层是墙（碰撞值 ${value ?? "?"}）`,
    };
  }

  /**
   * Whether one travel mode may cross a cell. World maps use their terrain grids. The canal
   * maps are not world maps but carry a ship lane; other indoor maps stay walk-only.
   */
  canTravel(mapId: number, cell: CellTuple, mode: TravelMode): Travelability {
    if (mode === "walk") {
      const walk = this.canWalk(mapId, cell);
      return {
        mapId,
        cell,
        mode,
        passable: walk.walkable,
        reason: walk.reason,
      };
    }
    const resolved = this.uniqueMap(mapId);
    if (resolved.map === null) {
      return { mapId, cell, mode, passable: false, reason: resolved.reason };
    }
    if (resolved.map.world === undefined) {
      // A chocobo that walked through a "while riding" exit (map 189) keeps carrying the party
      // on the next map, so land vehicles use the same ground collision as walking.
      if (mode === "chocobo" || mode === "blackChocobo") {
        const walk = this.canWalk(mapId, cell);
        return { mapId, cell, mode, passable: walk.walkable, reason: walk.reason };
      }
      // The canal maps are not world maps but still carry a ship lane: collision "0" is water,
      // "1" is land. Only the water vehicles use that lane; other modes stay unsupported.
      if (
        (mode === "ship" || mode === "submarine") &&
        resolved.map.exits.some(
          (exit) => exit.requiresVehicle === mode || exit.vehicleAfterExit === mode,
        )
      ) {
        const water = this.nonWorldWater(resolved.map, cell);
        return { mapId, cell, mode, passable: water.passable, reason: water.reason };
      }
      return {
        mapId,
        cell,
        mode,
        passable: false,
        reason: `地图 ${mapId} 不是世界地图，${MODE_NAMES[mode]}不能用`,
      };
    }
    const result = this.worldTravel(resolved.map, cell, mode);
    return {
      mapId,
      cell,
      mode,
      passable: result.passable,
      reason: result.reason,
    };
  }

  private nonWorldWater(
    map: GameMap,
    cell: CellTuple,
  ): { readonly passable: boolean; readonly reason: string | null } {
    const collision = this.collisions.get(map.id) ?? null;
    if (collision === null) {
      return { passable: false, reason: `地图 ${map.id} 没有碰撞数据，船不能走` };
    }
    const heights = this.heightsOf(collision);
    const height = this.defaultHeight(collision, heights);
    if (height === null) return { passable: false, reason: `地图 ${map.id} 没有碰撞层` };
    const rows = heights.get(height);
    if (rows === undefined) {
      return { passable: false, reason: `地图 ${map.id} 没有第 ${height} 层碰撞` };
    }
    if (!inRows(rows, cell)) {
      return {
        passable: false,
        reason: `地图 ${map.id} 格子 (${cell[0]},${cell[1]}) 超出船道范围`,
      };
    }
    const value = valueAt(rows, cell);
    if (value === "0") return { passable: true, reason: null };
    return {
      passable: false,
      reason: `地图 ${map.id} 格子 (${cell[0]},${cell[1]}) 不是船道（碰撞值 ${value ?? "?"}）`,
    };
  }

  /** The exact exit on a cell, plus the landing that data/world computes for it. */
  exitLanding(
    mapId: number,
    cell: CellTuple,
    options: { readonly toMap?: number; readonly toPoint?: number } = {},
    state?: GameState,
  ): ExitLandingQuery {
    const rows = this.data.exits.filter(
      (exit) =>
        exit.mapId === mapId &&
        exit.cell[0] === cell[0] &&
        exit.cell[1] === cell[1] &&
        (options.toMap === undefined || exit.toMap === options.toMap) &&
        (options.toPoint === undefined || exit.toPoint === options.toPoint),
    );
    // A cell can have a world exit and an event exit. If the event object's condition is
    // true the script owns the step (it changes the map itself); otherwise the normal exit runs.
    const event = rows.find((exit) => exit.kind === "event");
    const normal = rows.find((exit) => exit.kind !== "event");
    const hasEventObject = this.objectsOn(mapId, cell).events.length > 0;
    const eventWins =
      event !== undefined &&
      hasEventObject &&
      state !== undefined &&
      this.eventActive(state, mapId, cell, null);
    const found = eventWins ? event : (normal ?? event);
    if (found === undefined) {
      return {
        exit: null,
        landing: null,
        reason: `地图 ${mapId} 格子 (${cell[0]},${cell[1]}) 没有出口`,
      };
    }
    const landing = findExitLanding(this.mapFiles, mapId, found);
    if (landing === null) {
      return {
        exit: found,
        landing: null,
        reason: `地图 ${mapId} 格子 (${cell[0]},${cell[1]}) 的出口「${found.name}」没有落点数据`,
      };
    }
    return { exit: found, landing, reason: null };
  }

  /** Every object exactly on a cell, including puppet moves and visibility when state is given. */
  objectsOn(mapId: number, cell: CellTuple, state?: GameState): CellObjectsQuery {
    const resolved = this.uniqueMap(mapId);
    if (resolved.map === null) return this.emptyObjects(mapId, cell, resolved.reason);
    if (state === undefined) {
      const found = objectsAt(this.data, mapId, cell);
      if (found.value === undefined) return this.emptyObjects(mapId, cell, found.reason);
      return { ...found.value, reason: null };
    }
    const events = resolved.map.events.flatMap((event) => {
      if (event.cell === null) return [];
      const runtime = event.entityId === null ? null : state.entityState(mapId, event.entityId);
      const occupied = runtime?.cell ?? event.cell;
      if (runtime?.active === false || !sameCell(occupied, cell)) return [];
      return [{ ...event, mapId, cell: occupied }];
    });
    const npcs = resolved.map.npcs.flatMap((npc) => {
      const runtime = npc.entityId === null ? null : state.entityState(mapId, npc.entityId);
      const occupied = runtime?.cell ?? npc.spawnCell ?? npc.cell;
      if (runtime?.active === false || !sameCell(occupied, cell)) return [];
      return [{ ...npc, mapId, cell: occupied }];
    });
    const found = objectsAt(this.data, mapId, cell);
    if (found.value === undefined) return this.emptyObjects(mapId, cell, found.reason);
    return { ...found.value, events, npcs, reason: null };
  }

  /** Resolve a named world arrival point to its cell and floor. */
  worldPoint(mapId: number, point: number): WorldPointQuery {
    const resolved = this.uniqueMap(mapId);
    if (resolved.map === null) return { cell: null, layer: null, reason: resolved.reason };
    if (resolved.map.world === undefined) {
      return {
        cell: null,
        layer: null,
        reason: `地图 ${mapId} 不是世界地图，没有世界落点`,
      };
    }
    const cell = worldPointAt(resolved.map.world, point);
    if (cell === null) {
      return {
        cell: null,
        layer: null,
        reason: `地图 ${mapId} 没有世界落点 ${point}`,
      };
    }
    return { cell, layer: mapLayerAt(resolved.map, cell) ?? 0, reason: null };
  }

  /** Check collision, duplicate maps and every exit landing for a planned map list. */
  preflight(mapIds: readonly number[]): PreflightReport {
    const maps = [...new Set(mapIds)];
    const problems: PreflightProblem[] = [];
    for (const mapId of maps) {
      if (this.duplicateMaps.has(mapId)) {
        problems.push({
          kind: "duplicate-map",
          mapId,
          detail: `地图 ${mapId} 有重复导出，引用不唯一`,
        });
        continue;
      }
      const resolved = this.uniqueMap(mapId);
      if (resolved.map === null) {
        problems.push({
          kind: "missing-map",
          mapId,
          detail: resolved.reason ?? `地图 ${mapId} 没有数据`,
        });
        continue;
      }
      const map = resolved.map;
      const collision = this.collisions.get(mapId) ?? null;
      if (collision === null && map.world === undefined) {
        problems.push({
          kind: "missing-collision",
          mapId,
          detail: `地图 ${mapId} 没有碰撞数据，也没有世界地形数据`,
        });
      } else if (collision?.layers.some((layer) => layer.rows.length === 0) === true) {
        problems.push({
          kind: "missing-collision",
          mapId,
          detail: `地图 ${mapId} 的碰撞层有空行`,
        });
      }
      for (const exit of map.exits) {
        if (!this.mapFiles.has(exit.toMap)) {
          problems.push({
            kind: "missing-exit-target",
            mapId,
            detail:
              `地图 ${mapId} 格子 (${exit.cell[0]},${exit.cell[1]}) 的出口「${exit.name}」` +
              `指向没有数据的地图 ${exit.toMap}`,
          });
          continue;
        }
        if (findExitLanding(this.mapFiles, mapId, exit) === null) {
          problems.push({
            kind: "missing-exit-landing",
            mapId,
            detail:
              `地图 ${mapId} 格子 (${exit.cell[0]},${exit.cell[1]}) 的出口「${exit.name}」` +
              `到地图 ${exit.toMap} 没有落点`,
          });
        }
      }
    }
    return { maps, ok: problems.length === 0, problems };
  }

  private uniqueMap(mapId: number): {
    readonly map: GameMap | null;
    readonly reason: string | null;
  } {
    const hit = mapById(this.data, mapId);
    if (hit.value === undefined) return { map: null, reason: hit.reason };
    return { map: hit.value, reason: null };
  }

  /**
   * The collision height to use for a script/map layer. A cutscene may set a script layer the
   * map does not export (map 192 falls from script layer 3 to 2 while only GroundCollision
   * exists); on a single-layer map a script layer 0–3 is that same floor. A larger number is
   * not a script floor, so it stays a missing collision layer.
   */
  collisionHeightFor(mapId: number, layer: number): number | null {
    const collision = this.collisions.get(mapId) ?? null;
    if (collision === null) return null;
    const heights = this.heightsOf(collision);
    if (heights.has(layer)) return layer;
    if (layer >= 0 && layer <= 3 && heights.size === 1) return [...heights.keys()][0] ?? null;
    return null;
  }

  private heightsOf(collision: CollisionSnapshot): Map<number, readonly string[]> {
    const heights = new Map<number, readonly string[]>();
    collision.layers.forEach((layer, index) => {
      heights.set(LAYER_Z.get(layer.name) ?? index, layer.rows);
    });
    return heights;
  }

  private defaultHeight(
    collision: CollisionSnapshot,
    heights: ReadonlyMap<number, readonly string[]>,
  ): number | null {
    const search = collision.searchLayer;
    if (search !== undefined && heights.has(search)) return search;
    const first = heights.keys().next();
    return first.done ? null : first.value;
  }

  private worldTravel(
    map: GameMap,
    cell: CellTuple,
    mode: TravelMode,
  ): { readonly passable: boolean; readonly reason: string | null } {
    const rows = map.world?.modes[mode];
    if (rows === undefined) {
      return {
        passable: false,
        reason: `地图 ${map.id} 没有${MODE_NAMES[mode]}的世界地形数据`,
      };
    }
    if (!inRows(rows, cell)) {
      return {
        passable: false,
        reason: `地图 ${map.id} 格子 (${cell[0]},${cell[1]}) 超出世界地形范围`,
      };
    }
    const value = valueAt(rows, cell);
    if (value === "1") return { passable: true, reason: null };
    if (value === "0") {
      return {
        passable: false,
        reason: `地图 ${map.id} 格子 (${cell[0]},${cell[1]}) 不能${MODE_NAMES[mode]}通行`,
      };
    }
    return {
      passable: false,
      reason: `地图 ${map.id} 格子 (${cell[0]},${cell[1]}) 的${MODE_NAMES[mode]}地形值未知（${value ?? "?"}）`,
    };
  }

  private emptyObjects(mapId: number, cell: CellTuple, reason: string | null): CellObjectsQuery {
    return {
      mapId,
      cell,
      events: [],
      npcs: [],
      chests: [],
      hiddenItems: [],
      exits: [],
      savePoints: [],
      restorePoints: [],
      reason,
    };
  }
}

export async function loadGameRepository(
  game: string,
  options: LoadGameRepositoryOptions = {},
): Promise<GameRepository> {
  const data =
    options.data ?? (await loadGameData(game, { env: options.env, signal: options.signal }));
  if (data.game !== game) throw new Error(`要装载 ${game} 的数据仓库，实际数据属于 ${data.game}`);
  return new GameRepository(data, options.env);
}
