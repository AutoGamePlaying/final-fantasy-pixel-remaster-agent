/**
 * Whole-title coverage aggregation for the script-report CLI. Counts include both disk and inline
 * sources and retain concrete unknown names and per-script analysis failures.
 */

import type { ScriptFile, ScriptFileIndex } from "./files.ts";
import { parseScript, stringOperand } from "./ir.ts";
import { MNEMONIC_CATEGORIES, classifyMnemonic, type MnemonicCategory } from "./mnemonics.ts";
import { classifySysCall, summarizeScript, type AnalysisIssue } from "./effects.ts";

export interface CategoryCoverage {
  readonly instructions: number;
  readonly kinds: number;
}

export interface UnanalyzableScript {
  readonly script: string;
  readonly location: string;
  readonly issues: readonly AnalysisIssue[];
}

export interface ScriptCoverage {
  readonly scripts: number;
  readonly diskScripts: number;
  readonly inlineScripts: number;
  readonly instructions: number;
  readonly mnemonicKinds: number;
  readonly categories: Readonly<Record<MnemonicCategory, CategoryCoverage>>;
  readonly unknownMnemonics: Readonly<Record<string, number>>;
  readonly unknownSysCalls: Readonly<Record<string, number>>;
  readonly unanalyzableScripts: readonly UnanalyzableScript[];
}

export function coverageFromFiles(index: ScriptFileIndex): ScriptCoverage {
  const instructionsByCategory = Object.fromEntries(
    MNEMONIC_CATEGORIES.map((category) => [category, 0]),
  ) as Record<MnemonicCategory, number>;
  const namesByCategory = new Map<MnemonicCategory, Set<string>>(
    MNEMONIC_CATEGORIES.map((category) => [category, new Set()]),
  );
  const mnemonicCounts = new Map<string, number>();
  const unknownMnemonics = new Map<string, number>();
  const unknownSysCalls = new Map<string, number>();
  const unanalyzableScripts: UnanalyzableScript[] = [];
  let instructions = 0;
  for (const file of index.files) {
    const script = parseScript(file.value, file.name);
    const summary = summarizeScript(script);
    if (!summary.complete) {
      unanalyzableScripts.push({
        script: file.name,
        location: file.location,
        issues: summary.issues,
      });
    }
    for (const instruction of script.instructions) {
      instructions += 1;
      increment(mnemonicCounts, instruction.mnemonic);
      const category = classifyMnemonic(instruction.mnemonic);
      instructionsByCategory[category] += 1;
      namesByCategory.get(category)?.add(instruction.mnemonic);
      if (category === "unknown") increment(unknownMnemonics, instruction.mnemonic);
      if (instruction.mnemonic === "SysCall") {
        const name = stringOperand(instruction, 0) ?? "";
        if (classifySysCall(name).kind === "unknown")
          increment(unknownSysCalls, name || "（空名字）");
      }
    }
  }
  const categories = Object.fromEntries(
    MNEMONIC_CATEGORIES.map((category) => [
      category,
      {
        instructions: instructionsByCategory[category],
        kinds: namesByCategory.get(category)?.size ?? 0,
      },
    ]),
  ) as unknown as Record<MnemonicCategory, CategoryCoverage>;
  return {
    scripts: index.files.length,
    diskScripts: countSource(index.files, "disk"),
    inlineScripts: countSource(index.files, "inline"),
    instructions,
    mnemonicKinds: mnemonicCounts.size,
    categories,
    unknownMnemonics: sortedCounts(unknownMnemonics),
    unknownSysCalls: sortedCounts(unknownSysCalls),
    unanalyzableScripts,
  };
}

function increment(counts: Map<string, number>, name: string): void {
  counts.set(name, (counts.get(name) ?? 0) + 1);
}

function sortedCounts(counts: ReadonlyMap<string, number>): Readonly<Record<string, number>> {
  return Object.fromEntries(
    [...counts.entries()].sort(([left], [right]) => left.localeCompare(right)),
  );
}

function countSource(files: readonly ScriptFile[], source: ScriptFile["source"]): number {
  return files.filter((file) => file.source === source).length;
}
