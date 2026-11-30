/**
 * Read-only FF5 growth audit against old live JSONL logs. This command only reads files below
 * `.deps` (or `FFPR_DEPS`); it never writes a save, a log or game data. Run with explicit paths:
 * node src/host/cli/check-live-growth.ts <battles.jsonl> <run.jsonl> <activity.jsonl>
 * Chapter 1 only: its party grows but never shrinks, and its members still use their initial jobs.
 */

import { readFile } from "node:fs/promises";
import {
  characterLevelAt,
  charactersNamed,
  loadGameData,
  monsterRewardById,
  type GameCharacter,
  type GameData,
} from "../../data/index.ts";
import { isRecord, list, num, text } from "../../shared/index.ts";

interface Observation {
  readonly name: string;
  readonly level: number;
  readonly maxHp: number;
  readonly maxMp: number;
}

interface Battle {
  readonly at: number;
  readonly exp: number;
  readonly actors: readonly string[];
}

interface LevelEvent {
  readonly at: number;
  readonly name: string;
  readonly from: number;
  readonly to: number;
}

function records(path: string, body: string): Record<string, unknown>[] {
  return body.split(/\r?\n/u).flatMap((line, index) => {
    if (line.trim() === "") return [];
    let value: unknown;
    try {
      value = JSON.parse(line) as unknown;
    } catch (error) {
      throw new Error(`${path} 第 ${index + 1} 行不是 JSON`, { cause: error });
    }
    if (!isRecord(value)) throw new Error(`${path} 第 ${index + 1} 行不是对象`);
    return [value];
  });
}

function integer(value: unknown): number | null {
  const result = num(value);
  return result !== undefined && Number.isInteger(result) ? result : null;
}

function time(value: unknown): number | null {
  const body = text(value);
  if (body === undefined) return null;
  const result = Date.parse(body);
  return Number.isFinite(result) ? result : null;
}

function characterForName(data: GameData, name: string): GameCharacter | null {
  const found = charactersNamed(data, name).values;
  const first = found[0];
  if (first === undefined) return null;
  const equivalent = found.every(
    (character) =>
      character.initialExperience === first.initialExperience &&
      character.growthCurveGroupId === first.growthCurveGroupId &&
      character.experienceTableGroupId === first.experienceTableGroupId &&
      JSON.stringify(character.baseStats) === JSON.stringify(first.baseStats) &&
      JSON.stringify(character.jobStats) === JSON.stringify(first.jobStats),
  );
  return equivalent ? first : null;
}

function growthObservations(
  rows: readonly Record<string, unknown>[],
  started: number,
  cutoff: number,
): Observation[] {
  const unique = new Map<string, Observation>();
  for (const row of rows) {
    const at = time(row.at);
    const body = text(row.text);
    if (at === null || at < started || at > cutoff || !body?.startsWith("出发状态:")) {
      continue;
    }
    for (const part of body.split("；")) {
      const match = /^(.+?) Lv(\d+) HP \d+\/(\d+) MP \d+\/(\d+)$/u.exec(part);
      const [, name, level, maxHp, maxMp] = match ?? [];
      if (name === undefined || level === undefined || maxHp === undefined || maxMp === undefined) {
        continue;
      }
      const observation = {
        name,
        level: Number(level),
        maxHp: Number(maxHp),
        maxMp: Number(maxMp),
      };
      unique.set(JSON.stringify(observation), observation);
    }
  }
  return [...unique.values()];
}

function battles(
  data: GameData,
  rows: readonly Record<string, unknown>[],
  cutoff: number,
): Battle[] {
  return rows.flatMap((row) => {
    const at = time(row.endedAt);
    if (at === null || at > cutoff || row.result !== "ok") return [];
    let exp = 0;
    for (const value of list(row.enemies)) {
      if (!isRecord(value)) return [];
      const id = integer(value.id);
      if (id === null) return [];
      const reward = monsterRewardById(data, id).value;
      if (reward?.exp === null || reward?.exp === undefined) return [];
      exp += reward.exp;
    }
    const actors = list(row.turns).flatMap((turn) => {
      if (!isRecord(turn)) return [];
      const actor = text(turn.actor);
      return actor !== undefined && characterForName(data, actor) !== null ? [actor] : [];
    });
    return [{ at, exp, actors: [...new Set(actors)] }];
  });
}

function levelEvents(rows: readonly Record<string, unknown>[], cutoff: number): LevelEvent[] {
  return rows.flatMap((row) => {
    const at = time(row.at);
    const name = text(row.member);
    const from = integer(row.fromLevel);
    const to = integer(row.toLevel);
    if (
      row.type !== "level" ||
      at === null ||
      at > cutoff ||
      name === undefined ||
      from === null ||
      to === null
    ) {
      return [];
    }
    return [{ at, name, from, to }];
  });
}

function levelForExperience(data: GameData, character: GameCharacter, experience: number): number {
  const level = data.characterExperience
    .filter(
      (row) =>
        row.groupId === character.experienceTableGroupId && row.totalExperience <= experience,
    )
    .sort((left, right) => right.level - left.level)[0]?.level;
  if (level === undefined) throw new Error(`角色 ${character.id} 的经验 ${experience} 没有等级`);
  return level;
}

const args = process.argv.slice(2);
if (args.length !== 3) {
  throw new Error(
    "用法：node src/host/cli/check-live-growth.ts <battles.jsonl> <run.jsonl> <activity.jsonl>（只读 .deps 下的日志）",
  );
}
const [battlePath, runPath, activityPath] = args;
if (battlePath === undefined || runPath === undefined || activityPath === undefined) {
  throw new Error("核对脚本需要三个日志路径");
}
const [battleBody, runBody, activityBody] = await Promise.all([
  readFile(battlePath, "utf8"),
  readFile(runPath, "utf8"),
  readFile(activityPath, "utf8"),
]);
const data = await loadGameData("ff5");
const runRows = records(runPath, runBody);
const started = runRows
  .filter((row) => row.type === "run.start" && row.chapter === 1)
  .map((row) => time(row.at))
  .filter((at): at is number => at !== null)
  .sort((left, right) => left - right)[0];
const cutoff = runRows
  .filter((row) => row.type === "run.end" && row.status === "done" && row.chapter === 1)
  .map((row) => time(row.at))
  .filter((at): at is number => at !== null)
  .sort((left, right) => left - right)[0];
if (started === undefined || cutoff === undefined) {
  throw new Error("run 日志里没有第 1 章开始或完成时间");
}
const observations = growthObservations(records(activityPath, activityBody), started, cutoff);
const battleRows = battles(data, records(battlePath, battleBody), cutoff);
const levels = levelEvents(runRows, cutoff);
let checked = 0;
let matched = 0;
let skipped = 0;
const mismatches: string[] = [];

function check(ok: boolean, detail: string): void {
  checked += 1;
  if (ok) matched += 1;
  else if (mismatches.length < 20) mismatches.push(detail);
}

for (const observed of observations) {
  const character = characterForName(data, observed.name);
  const expected =
    character === null ? undefined : characterLevelAt(data, character.id, observed.level).value;
  if (expected === undefined) {
    skipped += 1;
    continue;
  }
  check(
    observed.maxHp === expected.maxHp && observed.maxMp === expected.maxMp,
    `${observed.name} Lv${observed.level}：表 ${expected.maxHp}/${expected.maxMp}，真机 ${observed.maxHp}/${observed.maxMp}`,
  );
}

const bartz = characterForName(data, "巴兹");
if (bartz === null) throw new Error("角色导出里没有巴兹");
const party = [bartz.names.zhc ?? "巴兹"];
const experience = new Map<string, number>([[party[0] ?? "巴兹", bartz.initialExperience]]);
let namedBattleStarted = false;
for (const battle of battleRows) {
  if (!namedBattleStarted && battle.actors.length === 0) {
    // The opening two-Goblin script awards only one monster's 3 exp; the live level transitions
    // below verify this reconstruction instead of treating the special script as a normal battle.
    experience.set(party[0] ?? "巴兹", Math.floor(battle.exp / 2));
    continue;
  }
  namedBattleStarted = true;
  for (const actor of battle.actors) {
    if (party.includes(actor)) continue;
    const character = characterForName(data, actor);
    if (character === null) continue;
    party.push(actor);
    experience.set(actor, character.initialExperience);
  }
  const before = new Map<string, number>();
  for (const name of party) {
    const character = characterForName(data, name);
    if (character === null) throw new Error(`战斗行动者 ${name} 没有角色数据`);
    const current = experience.get(name);
    if (current === undefined) throw new Error(`队员 ${name} 没有经验初值`);
    before.set(name, levelForExperience(data, character, current));
  }
  const share = Math.floor(battle.exp / party.length);
  const after = new Map<string, number>();
  for (const name of party) {
    const character = characterForName(data, name);
    if (character === null) continue;
    const current = (experience.get(name) ?? 0) + share;
    experience.set(name, current);
    after.set(name, levelForExperience(data, character, current));
  }
  const actual = levels.filter((level) => level.at >= battle.at && level.at - battle.at <= 10_000);
  for (const event of actual) {
    check(
      event.to === after.get(event.name),
      `${new Date(battle.at).toISOString()} ${event.name}：模拟 ${before.get(event.name)}→${after.get(event.name)}（每人 ${share} 经验），真机 ${event.from}→${event.to}`,
    );
  }
}

console.log(`核对 ${checked} 次、对上 ${matched} 次；跳过 ${skipped} 次`);
for (const mismatch of mismatches) console.log(`不一致：${mismatch}`);
if (matched !== checked) process.exitCode = 1;
