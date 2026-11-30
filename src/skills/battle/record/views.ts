/**
 * The Chinese lines the sidebar and the summary report draw from a battle record (task 36):
 * live cards, recent-battle summaries, one record's turn/event timeline and its rule hits.
 * Pure formatting; no file or bridge access. Corresponds to docs/migration-plan.md §6 M5;
 * migrated from engine/battle-record.ts.
 */

import type {
  BattleEventView,
  BattleLiveView,
  BattleRecord,
  BattleRecordEvent,
  BattleRecordView,
  BattleSummaryView,
  BattleTable,
  BattleTurnRecord,
  BattleTurnView,
  BattleUnit,
  BattleUnitView,
  UnitChange,
} from "./types.ts";
import { gapText } from "./summary.ts";
import { RESULT_TEXT } from "./types.ts";

export function unitView(unit: BattleUnit): BattleUnitView {
  return {
    name: unit.name,
    idText: unit.id === null ? "" : `#${unit.id}`,
    hp: unit.hp,
    maxHp: unit.maxHp,
    hpText: `${unit.hp}/${unit.maxHp}`,
    mpText: unit.mp === null ? "" : `MP ${unit.mp}`,
    statusText: unit.status.join("、"),
  };
}

export function turnView(turn: BattleTurnRecord): BattleTurnView {
  const atText = `${turn.at} 秒`;
  const target = turn.target === "" ? "" : ` → ${turn.target}`;
  return {
    atText,
    line: `${atText} ${turn.actor} → ${turn.action}${target}${changeText(turn.changes, turn.target)}`,
    basis: `${
      turn.basis ??
      (turn.rule === 0 ? "兜底" : turn.condition === "" ? `规则 ${turn.rule}` : `规则 ${turn.rule}`)
    }${turn.condition === "" ? "" : `:${turn.condition}`}`,
    skippedText:
      turn.skipped.length === 0
        ? ""
        : "跳过:" +
          turn.skipped.map((skip) => `${skip.basis ?? `规则 ${skip.rule}`}(${skip.why})`).join(";"),
  };
}

export function eventView(event: BattleRecordEvent): BattleEventView {
  const amount =
    event.value === null || event.value === 0 ? "" : ` ${event.heal ? "+" : "-"}${event.value}`;
  const target = event.target === "" ? "" : ` → ${event.target}${amount}`;
  const counter = event.counter ? "（反击）" : "";
  const detail =
    event.kind === "battle.hit" && event.detail !== undefined ? ` (${event.detail})` : "";
  return {
    atText: eventClock(event.at),
    line: `${eventClock(event.at)} ${event.actor} → ${event.action}${target}${detail}${counter}`,
    counter: event.counter,
  };
}

export function liveTitle(battle: {
  readonly kind: "regular" | "boss";
  readonly mapId: number | null;
  readonly mapName: string;
}): string {
  return [battle.kind === "boss" ? "首领战" : "普通战斗", mapText(battle.mapId, battle.mapName)]
    .filter((part) => part !== "")
    .join(" · ");
}

export function liveView(view: {
  readonly id: number;
  readonly kind: "regular" | "boss";
  readonly mapId: number | null;
  readonly mapName: string;
  readonly enemies: readonly BattleUnit[];
  readonly party: readonly BattleUnit[];
  readonly turns: readonly BattleTurnRecord[];
  readonly events: readonly BattleRecordEvent[];
}): BattleLiveView {
  return {
    id: view.id,
    title: liveTitle(view),
    enemies: view.enemies.map(unitView),
    party: view.party.map(unitView),
    turns: view.turns.slice(-10).map(turnView),
    events: view.events.slice(-20).map(eventView),
  };
}

export function summaryView(record: BattleRecord): BattleSummaryView {
  const resultText = RESULT_TEXT[record.result];
  const items = Object.entries(record.summary.items)
    .map(([name, count]) => `${name}×${count}`)
    .join("、");
  const atText = clock(record.startedAt);
  return {
    id: record.id,
    atText,
    result: record.result,
    resultText,
    seconds: record.seconds,
    line:
      `${atText} ${enemyLabel(record.enemies)} ${resultText} ${record.seconds} 秒` +
      (items === "" ? "" : ` 道具:${items}`),
  };
}

export function recordView(record: BattleRecord): BattleRecordView {
  const resultText = RESULT_TEXT[record.result];
  const items = Object.entries(record.summary.items)
    .map(([name, count]) => `${name}×${count}`)
    .join("、");
  const gaps = gapText(record.summary.gaps ?? []);
  return {
    id: record.id,
    title: `第 ${record.id} 场 · ${clock(record.startedAt)} · ${enemyLabel(record.enemies)} · ${resultText} · ${record.seconds} 秒`,
    result: record.result,
    resultText,
    tableText: tableLabel(record.table),
    summaryText:
      `${record.detail};共 ${record.turns.length} 回合,造成伤害 ${record.summary.damageDealt},` +
      `受到伤害 ${record.summary.damageTaken},道具:${items === "" ? "无" : items}` +
      (gaps === "" ? "" : `;${gaps}`),
    turns: record.turns.map(turnView),
    events: (Array.isArray(record.events) ? record.events : []).map(eventView),
    hits: record.summary.rules.map(
      (hit) => `${hit.actor} ${hit.rule === 0 ? "兜底" : `规则 ${hit.rule}`}:${hit.count} 次`,
    ),
  };
}

function changeText(changes: readonly UnitChange[], target: string): string {
  const notes: string[] = [];
  // The acted-on unit first, so target HP delta reads next to the target's name.
  const ordered = [...changes].sort(
    (a, b) => Number(b.name === target) - Number(a.name === target),
  );
  for (const change of ordered) {
    const parts: string[] = [];
    if (change.hp !== undefined) parts.push(`HP ${signed(change.hp.to - change.hp.from)}`);
    if (change.mp !== undefined) parts.push(`MP ${signed(change.mp.to - change.mp.from)}`);
    if (change.status !== undefined) {
      parts.push(`状态 ${statusText(change.status.from)}→${statusText(change.status.to)}`);
    }
    if (parts.length === 0) continue;
    notes.push(change.name === target ? parts.join(" ") : `${change.name} ${parts.join(" ")}`);
  }
  return notes.length > 0 ? `(${notes.join("; ")})` : "";
}

function statusText(statuses: readonly string[]): string {
  return statuses.length === 0 ? "无" : statuses.join("、");
}

function signed(value: number): string {
  return value > 0 ? `+${value}` : String(value);
}

function mapText(mapId: number | null, name: string): string {
  const where = mapId === null ? "" : `地图 ${mapId}`;
  return [where, name].filter((part) => part !== "").join(" ");
}

function tableLabel(table: BattleTable): string {
  switch (table.kind) {
    case "map": {
      const where = `地图 ${table.mapId ?? "?"}`;
      return table.table === null ? `${where} 的策略` : `${where} 第 ${table.table} 套`;
    }
    case "default":
      return "默认规则";
    case "boss":
      return "首领表";
    case "manual":
      return "手动规则表";
  }
}

function enemyLabel(enemies: readonly BattleUnit[]): string {
  const counts = new Map<string, number>();
  for (const enemy of enemies) {
    counts.set(enemy.name, (counts.get(enemy.name) ?? 0) + 1);
  }
  const labels = [...counts].map(([name, count]) => (count > 1 ? `${name}×${count}` : name));
  return labels.length === 0 ? "未知敌人" : labels.join("、");
}

function eventClock(seconds: number): string {
  const total = Math.max(0, Math.trunc(seconds));
  const pad = (value: number): string => String(value).padStart(2, "0");
  return `${pad(Math.floor(total / 60))}:${pad(total % 60)}`;
}

function clock(iso: string): string {
  const date = new Date(iso);
  if (Number.isNaN(date.getTime())) return "--:--:--";
  const pad = (value: number): string => String(value).padStart(2, "0");
  return `${pad(date.getHours())}:${pad(date.getMinutes())}:${pad(date.getSeconds())}`;
}
