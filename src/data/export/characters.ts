/**
 * FF5 character initialization and growth from character_status, job, intermediate_growth_curve,
 * growth_curve and exp_table. The calculated HP/MP formula is the one used by
 * GrowthCurveUtility.SetDefaultParameterByInsertType3: base + floor(base * stat / 32).
 */

import { isRecord, num, records, text } from "../../shared/index.ts";
import { csvInteger, parseCsvTable, type CsvRow } from "./csv.ts";
import type { MessageTables, TrilingualNames } from "./internal-types.ts";

export interface CharacterStats {
  readonly strength: number;
  readonly vitality: number;
  readonly agility: number;
  readonly intelligence: number;
  readonly spirit: number;
  readonly magic: number;
  readonly luck: number;
}

export interface CharacterLevelStats {
  readonly level: number;
  readonly maxHp: number;
  readonly maxMp: number;
  readonly stats: CharacterStats;
}

export interface GameCharacter {
  readonly id: number;
  readonly names: TrilingualNames;
  readonly initialJobId: number;
  readonly initialJobNames: TrilingualNames;
  readonly initialLevel: number;
  readonly initialExperience: number;
  readonly initialHp: number;
  readonly initialMp: number;
  readonly initialStats: CharacterStats;
  readonly growthCurveGroupId: number;
  readonly experienceTableGroupId: number;
  readonly baseHp: number;
  readonly baseMp: number;
  readonly baseStats: CharacterStats;
  readonly jobStats: CharacterStats;
}

export interface CharacterGrowthRow {
  readonly groupId: number;
  readonly level: number;
  readonly hp: number;
  readonly mp: number;
  readonly stats: CharacterStats;
}

export interface CharacterExperienceRow {
  readonly groupId: number;
  readonly level: number;
  readonly totalExperience: number;
}

export interface CharacterExport {
  readonly characters: readonly GameCharacter[];
  readonly growth: readonly CharacterGrowthRow[];
  readonly experience: readonly CharacterExperienceRow[];
}

export const EMPTY_CHARACTER_EXPORT: CharacterExport = {
  characters: [],
  growth: [],
  experience: [],
};

const STAT_KEYS = [
  "strength",
  "vitality",
  "agility",
  "intelligence",
  "spirit",
  "magic",
  "luck",
] as const;

function requiredInteger(row: CsvRow, key: string, file: string): number {
  const value = csvInteger(row[key]);
  if (value === null) throw new Error(`${file} 的 ${key} 不是整数：${row[key] ?? "（缺字段）"}`);
  return value;
}

function csvStats(row: CsvRow, file: string): CharacterStats {
  return Object.fromEntries(
    STAT_KEYS.map((key) => [key, requiredInteger(row, key, file)]),
  ) as unknown as CharacterStats;
}

function addStats(...values: readonly CharacterStats[]): CharacterStats {
  return Object.fromEntries(
    STAT_KEYS.map((key) => [key, values.reduce((sum, value) => sum + value[key], 0)]),
  ) as unknown as CharacterStats;
}

function namesAt(key: string, messages: MessageTables): TrilingualNames {
  return {
    ja: key === "" || key === "None" ? null : (messages.ja.get(key) ?? null),
    en: key === "" || key === "None" ? null : (messages.en.get(key) ?? null),
    zhc: key === "" || key === "None" ? null : (messages.zhc.get(key) ?? null),
  };
}

export function characterLevelFromGrowth(
  character: Pick<GameCharacter, "baseHp" | "baseMp" | "baseStats" | "jobStats">,
  growth: CharacterGrowthRow,
): CharacterLevelStats {
  const stats = addStats(character.baseStats, character.jobStats, growth.stats);
  return {
    level: growth.level,
    maxHp: character.baseHp + growth.hp + Math.floor((growth.hp * stats.vitality) / 32),
    maxMp: character.baseMp + growth.mp + Math.floor((growth.mp * stats.magic) / 32),
    stats,
  };
}

export function buildCharacterExport(
  statusCsv: string,
  defaultNameCsv: string,
  jobCsv: string,
  intermediateCsv: string,
  growthCsv: string,
  experienceCsv: string,
  messages: MessageTables,
): CharacterExport {
  if (statusCsv.trim() === "") return EMPTY_CHARACTER_EXPORT;
  const defaultNames = new Map<number, string>();
  for (const row of parseCsvTable(defaultNameCsv)) {
    const characterId = csvInteger(row.character_id);
    const key = (row.mes_id_name ?? "").trim();
    if (characterId !== null && key !== "") defaultNames.set(characterId, key);
  }
  const jobs = new Map<
    number,
    { readonly names: TrilingualNames; readonly stats: CharacterStats }
  >();
  for (const row of parseCsvTable(jobCsv)) {
    const id = requiredInteger(row, "id", "job.csv");
    jobs.set(id, {
      names: namesAt((row.mes_id_name ?? "").trim(), messages),
      stats: {
        strength: requiredInteger(row, "strength", "job.csv"),
        vitality: requiredInteger(row, "vitality", "job.csv"),
        agility: requiredInteger(row, "agility", "job.csv"),
        magic: requiredInteger(row, "magic", "job.csv"),
        intelligence: 0,
        spirit: 0,
        luck: 0,
      },
    });
  }
  const intermediates = new Map<
    number,
    {
      readonly characterId: number;
      readonly jobId: number;
      readonly growth: number;
      readonly exp: number;
    }
  >();
  for (const row of parseCsvTable(intermediateCsv)) {
    const id = requiredInteger(row, "id", "intermediate_growth_curve.csv");
    intermediates.set(id, {
      characterId: requiredInteger(row, "character_id", "intermediate_growth_curve.csv"),
      jobId: requiredInteger(row, "job_id", "intermediate_growth_curve.csv"),
      growth: requiredInteger(row, "growth_curve_group_id", "intermediate_growth_curve.csv"),
      exp: requiredInteger(row, "exp_table_group_id", "intermediate_growth_curve.csv"),
    });
  }
  const growth = parseCsvTable(growthCsv).map((row) => {
    const insertType = requiredInteger(row, "insert_type_1", "growth_curve.csv");
    if (insertType !== 3) {
      throw new Error(`growth_curve.csv 的 HP/MP 计算方式 ${insertType} 尚未核对，不能编造成长`);
    }
    return {
      groupId: requiredInteger(row, "group_id", "growth_curve.csv"),
      level: requiredInteger(row, "lv", "growth_curve.csv"),
      hp: requiredInteger(row, "hp_value1", "growth_curve.csv"),
      mp: requiredInteger(row, "mp_value1", "growth_curve.csv"),
      stats: csvStats(row, "growth_curve.csv"),
    };
  });
  const growthByLevel = new Map(growth.map((row) => [`${row.groupId}:${row.level}`, row]));
  const experience = parseCsvTable(experienceCsv).flatMap((row) => {
    if (requiredInteger(row, "type_id", "exp_table.csv") !== 1) return [];
    return [
      {
        groupId: requiredInteger(row, "group_id", "exp_table.csv"),
        level: requiredInteger(row, "lv", "exp_table.csv"),
        totalExperience: requiredInteger(row, "total_exp", "exp_table.csv"),
      },
    ];
  });
  const characters = parseCsvTable(statusCsv).map((row) => {
    const id = requiredInteger(row, "id", "character_status.csv");
    const jobId = requiredInteger(row, "job_id", "character_status.csv");
    const intermediateId = requiredInteger(row, "growth_curve_group_id", "character_status.csv");
    const intermediate = intermediates.get(intermediateId);
    if (intermediate === undefined) {
      throw new Error(`角色 ${id} 缺少 intermediate_growth_curve.csv 第 ${intermediateId} 行`);
    }
    if (intermediate.characterId !== id || intermediate.jobId !== jobId) {
      throw new Error(`角色 ${id} 的中间成长行 ${intermediateId} 指向了别的角色或职业`);
    }
    const job = jobs.get(jobId);
    if (job === undefined) throw new Error(`角色 ${id} 的初始职业 ${jobId} 不在 job.csv 里`);
    const base = {
      baseHp: requiredInteger(row, "hp", "character_status.csv"),
      baseMp: requiredInteger(row, "mp", "character_status.csv"),
      baseStats: csvStats(row, "character_status.csv"),
      jobStats: job.stats,
    };
    const initialLevel = requiredInteger(row, "lv", "character_status.csv");
    const initialGrowth = growthByLevel.get(`${intermediate.growth}:${initialLevel}`);
    if (initialGrowth === undefined) {
      throw new Error(`角色 ${id} 缺少成长组 ${intermediate.growth} 的 ${initialLevel} 级数据`);
    }
    const initial = characterLevelFromGrowth(base, initialGrowth);
    const nameKey = defaultNames.get(id) ?? (row.mes_id_name ?? "").trim();
    return {
      id,
      names: namesAt(nameKey, messages),
      initialJobId: jobId,
      initialJobNames: job.names,
      initialLevel,
      initialExperience: requiredInteger(row, "exp", "character_status.csv"),
      initialHp: initial.maxHp,
      initialMp: initial.maxMp,
      initialStats: initial.stats,
      growthCurveGroupId: intermediate.growth,
      experienceTableGroupId: intermediate.exp,
      ...base,
    };
  });
  return { characters, growth, experience };
}

function jsonStats(value: unknown): CharacterStats | null {
  if (!isRecord(value)) return null;
  const values = STAT_KEYS.map((key) => num(value[key]));
  if (values.some((entry) => entry === undefined || !Number.isInteger(entry))) return null;
  return Object.fromEntries(
    STAT_KEYS.map((key, index) => [key, values[index]]),
  ) as unknown as CharacterStats;
}

function jsonNames(value: unknown): TrilingualNames {
  const row = isRecord(value) ? value : {};
  return {
    ja: text(row.ja) ?? null,
    en: text(row.en) ?? null,
    zhc: text(row.zhc) ?? null,
  };
}

function jsonGrowth(value: unknown): CharacterGrowthRow[] {
  return records(value).flatMap((row) => {
    const groupId = num(row.groupId);
    const level = num(row.level);
    const hp = num(row.hp);
    const mp = num(row.mp);
    const stats = jsonStats(row.stats);
    if (
      groupId === undefined ||
      level === undefined ||
      hp === undefined ||
      mp === undefined ||
      stats === null
    ) {
      return [];
    }
    return [{ groupId, level, hp, mp, stats }];
  });
}

export function parseCharacterExport(value: unknown): CharacterExport {
  if (!isRecord(value)) return EMPTY_CHARACTER_EXPORT;
  const growth = jsonGrowth(value.growth);
  const experience = records(value.experience).flatMap((row) => {
    const groupId = num(row.groupId);
    const level = num(row.level);
    const totalExperience = num(row.totalExperience);
    if (groupId === undefined || level === undefined || totalExperience === undefined) return [];
    return [{ groupId, level, totalExperience }];
  });
  const characters = records(value.characters).flatMap((row) => {
    const id = num(row.id);
    const initialJobId = num(row.initialJobId);
    const initialLevel = num(row.initialLevel);
    const initialExperience = num(row.initialExperience);
    const initialHp = num(row.initialHp);
    const initialMp = num(row.initialMp);
    const growthCurveGroupId = num(row.growthCurveGroupId);
    const experienceTableGroupId = num(row.experienceTableGroupId);
    const baseHp = num(row.baseHp);
    const baseMp = num(row.baseMp);
    const initialStats = jsonStats(row.initialStats);
    const baseStats = jsonStats(row.baseStats);
    const jobStats = jsonStats(row.jobStats);
    if (
      id === undefined ||
      initialJobId === undefined ||
      initialLevel === undefined ||
      initialExperience === undefined ||
      initialHp === undefined ||
      initialMp === undefined ||
      growthCurveGroupId === undefined ||
      experienceTableGroupId === undefined ||
      baseHp === undefined ||
      baseMp === undefined ||
      initialStats === null ||
      baseStats === null ||
      jobStats === null
    ) {
      return [];
    }
    return [
      {
        id,
        names: jsonNames(row.names),
        initialJobId,
        initialJobNames: jsonNames(row.initialJobNames),
        initialLevel,
        initialExperience,
        initialHp,
        initialMp,
        initialStats,
        growthCurveGroupId,
        experienceTableGroupId,
        baseHp,
        baseMp,
        baseStats,
        jobStats,
      },
    ];
  });
  return { characters, growth, experience };
}
