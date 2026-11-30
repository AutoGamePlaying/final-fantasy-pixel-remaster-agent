/**
 * Chinese display text for travel results and data gaps (docs/game-split.md §3.2
 * `goalEntranceHint/explainNoPath/travelText`, §4 `skills/travel/diagnostics`). Control flow
 * never parses these lines; every reason is also a structured field on the result.
 */

import type { Cell } from "../../data/index.ts";
import type { MapPathResult } from "./graph.ts";
import type { TravelResult } from "./types.ts";

function cellText(cell: Cell | null): string {
  return cell === null ? "读不到格子" : `(${cell[0]}, ${cell[1]})`;
}

export function mapPathText(result: MapPathResult): string {
  if (result.kind === "found") {
    if (result.hops.length === 0) return "已经在这张图的目标区里,不用换图";
    const lines = [`走 ${result.hops.length} 跳:`];
    for (const hop of result.hops) {
      const how = hop.kind === "ride" ? "坐电梯" : hop.kind === "script" ? "用脚本换图" : "走出口";
      lines.push(
        `  地图 ${hop.from} ${cellText(hop.cell)} ${how} → 地图 ${hop.to}` +
          (hop.landing === null ? "(落点没记过)" : `,落点 ${cellText(hop.landing)}`),
      );
    }
    return lines.join("\n");
  }
  const lines = [result.reason.detail];
  for (const gap of result.reason.gaps) {
    lines.push(`  ${gap.detail}`);
  }
  return lines.join("\n");
}

/** The old `travelText`: one multi-line result for the report, not a control-flow input. */
export function travelText(result: TravelResult): string {
  const parts: string[] = [];
  if (result.hops.length === 0) {
    parts.push(
      result.reached
        ? `跳数:0(已经在${result.mapId === null ? "目标" : `地图 ${result.mapId}`})`
        : "没有换图",
    );
  } else {
    parts.push(`走了 ${result.hops.length} 跳:`);
    for (const hop of result.hops) {
      const how = hop.kind === "ride" ? "坐电梯" : hop.kind === "script" ? "用脚本换图" : "走出口";
      parts.push(
        `  地图 ${hop.from} ${cellText(hop.cell)} ${how} → 地图 ${hop.actual}` +
          (hop.landing === null ? "" : `,落点 ${cellText(hop.landing)}`),
      );
      if (hop.changed) {
        parts.push(`    (记录里写的是地图 ${hop.to})`);
      }
    }
  }
  const where =
    result.mapId === null
      ? "地图读不到"
      : `地图 ${result.mapId}${result.cell === null ? "" : ` ${cellText(result.cell)}`}`;
  parts.push(`停在:${where}`);
  parts.push(result.detail);
  if (result.stop.kind === "no-path") {
    for (const gap of result.stop.gaps) parts.push(`  数据缺口:${gap}`);
  }
  if (result.blocked.length > 0) {
    parts.push(
      `没走通的出口:${result.blocked
        .map((blocked) => `地图 ${blocked.from} ${cellText(blocked.cell)}→地图 ${blocked.to}`)
        .join("、")}`,
    );
  }
  for (const note of result.notes ?? []) parts.push(`注意:${note}`);
  return parts.join("\n");
}
