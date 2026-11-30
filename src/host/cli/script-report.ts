/** CLI: print Chinese whole-title script coverage, including every unknown name. */

import { byKey } from "../../shared/index.ts";
import {
  coverageFromFiles,
  loadScripts,
  MNEMONIC_CATEGORIES,
  type MnemonicCategory,
  type ScriptCoverage,
} from "../../data/index.ts";

const CATEGORY_LABELS: Readonly<Record<MnemonicCategory, string>> = {
  condition: "条件",
  "flag-write": "写旗标",
  "variable-write": "写变量",
  "map-change": "换图",
  battle: "战斗",
  item: "道具",
  entity: "实体/显隐/移动",
  choice: "选项",
  "control-flow": "控制流",
  timer: "计时器",
  "engine-call": "引擎调用",
  "state-change": "其他状态",
  presentation: "画面声音表现",
  unknown: "未知",
};

export function formatCoverage(game: string, report: ScriptCoverage): string {
  const lines = [
    `作品：${game}`,
    `脚本：${report.scripts}（磁盘 ${report.diskScripts}，内嵌 ${report.inlineScripts}）`,
    `指令：${report.instructions} 条，${report.mnemonicKinds} 种`,
    "按类别统计：",
  ];
  for (const category of MNEMONIC_CATEGORIES) {
    const value = report.categories[category];
    lines.push(`  ${CATEGORY_LABELS[category]}：${value.instructions} 条，${value.kinds} 种`);
  }
  lines.push(`未知指令名：${formatCounts(report.unknownMnemonics)}`);
  lines.push(`未知 SysCall 名：${formatCounts(report.unknownSysCalls)}`);
  lines.push(`分析不了的脚本：${report.unanalyzableScripts.length} 个`);
  for (const script of report.unanalyzableScripts.slice(0, 20)) {
    const reasons = [...new Set(script.issues.map((issue) => issue.reason))].slice(0, 3).join("；");
    lines.push(`  ${script.script}（${script.location}）：${reasons}`);
  }
  if (report.unanalyzableScripts.length > 20) {
    lines.push(`  ……另有 ${report.unanalyzableScripts.length - 20} 个未展开`);
  }
  return lines.join("\n");
}

async function main(): Promise<void> {
  const game = process.argv[2];
  if (!game || process.argv.length !== 3) {
    throw new Error("用法：node src/host/cli/script-report.ts <ffN>");
  }
  byKey(game);
  const index = await loadScripts(game);
  const report = coverageFromFiles(index);
  console.log(formatCoverage(game, report));
}

function formatCounts(counts: Readonly<Record<string, number>>): string {
  const entries = Object.entries(counts);
  if (entries.length === 0) return "无";
  return `${entries.length} 种\n${entries.map(([name, count]) => `  ${name}：${count} 次`).join("\n")}`;
}

await main().catch((error: unknown) => {
  console.error(error instanceof Error ? error.message : String(error));
  process.exitCode = 1;
});
