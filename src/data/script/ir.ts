/**
 * Typed script IR for unpacked Pixel Remaster map scripts. This is the data-layer boundary where
 * unknown JSON becomes checked segments, instructions, and operands (migration plan §3 and §6 M2b).
 */

import { isRecord } from "../../shared/index.ts";

export type InstructionType = 1 | 2;

export interface ScriptSegment {
  readonly label: string;
  readonly entryPoint: number;
  readonly count: number;
}

export interface ScriptOperands {
  readonly iValues: readonly number[];
  readonly rValues: readonly number[];
  readonly sValues: readonly string[];
}

export interface ScriptInstruction {
  readonly index: number;
  readonly label: string;
  readonly mnemonic: string;
  readonly type: InstructionType;
  readonly comment: string;
  readonly operands: ScriptOperands;
}

export interface Script {
  readonly name: string;
  readonly segments: readonly ScriptSegment[];
  readonly instructions: readonly ScriptInstruction[];
}

export function parseScript(value: unknown, fallbackName = "未命名脚本"): Script {
  if (!isRecord(value)) throw new Error(`脚本 ${fallbackName} 格式错误：顶层必须是对象`);
  const name = optionalString(value.Name, fallbackName, "Name") || fallbackName;
  const context = `脚本 ${name}`;
  const rawSegments = value.Segments ?? [];
  const rawMnemonics = value.Mnemonics ?? [];
  if (!Array.isArray(rawSegments))
    throw new Error(`${context} 格式错误：Segments 必须是数组或空值`);
  if (!Array.isArray(rawMnemonics))
    throw new Error(`${context} 格式错误：Mnemonics 必须是数组或空值`);
  const segments = rawSegments.map((segment, index) => parseSegment(segment, name, index));
  const instructions = rawMnemonics.map((instruction, index) =>
    parseInstruction(instruction, name, index),
  );
  for (const segment of segments) {
    if (!Number.isInteger(segment.entryPoint) || segment.entryPoint < 0) {
      throw new Error(`${context} 段 ${segment.label} 格式错误：EntryPoint 必须是非负整数`);
    }
    if (!Number.isInteger(segment.count) || segment.count < 0) {
      throw new Error(`${context} 段 ${segment.label} 格式错误：Count 必须是非负整数`);
    }
    if (segment.entryPoint + segment.count > instructions.length) {
      throw new Error(
        `${context} 段 ${segment.label} 格式错误：范围 ${segment.entryPoint}..${segment.entryPoint + segment.count} 超出 ${instructions.length} 条指令`,
      );
    }
  }
  return { name, segments, instructions };
}

/** The script entry a caller runs first: the `Main` segment, else the lowest segment entry. */
export function mainEntryPoint(script: Script): number {
  const main = script.segments.find((segment) => segment.label.toLowerCase() === "main");
  return main?.entryPoint ?? script.segments[0]?.entryPoint ?? 0;
}

export function integerOperand(instruction: ScriptInstruction, index: number): number | undefined {
  return instruction.operands.iValues[index];
}

export function realOperand(instruction: ScriptInstruction, index: number): number | undefined {
  return instruction.operands.rValues[index];
}

export function stringOperand(instruction: ScriptInstruction, index: number): string | undefined {
  return instruction.operands.sValues[index];
}

function parseSegment(value: unknown, scriptName: string, index: number): ScriptSegment {
  const context = `脚本 ${scriptName} 的第 ${index} 个段`;
  if (!isRecord(value)) throw new Error(`${context} 格式错误：必须是对象`);
  return {
    label: optionalString(value.Label, context, "Label") ?? "",
    entryPoint: requiredNumber(value.EntryPoint, context, "EntryPoint"),
    count: requiredNumber(value.Count, context, "Count"),
  };
}

function parseInstruction(value: unknown, scriptName: string, index: number): ScriptInstruction {
  const context = `脚本 ${scriptName} 的第 ${index} 条指令`;
  if (!isRecord(value)) throw new Error(`${context} 格式错误：必须是对象`);
  const mnemonic = optionalString(value.mnemonic, context, "mnemonic");
  if (!mnemonic) throw new Error(`${context} 格式错误：mnemonic 必须是非空字符串`);
  if (value.type !== 1 && value.type !== 2) {
    throw new Error(`${context}（${mnemonic}）格式错误：type 只能是 1 或 2`);
  }
  const operands = value.operands ?? {};
  if (!isRecord(operands)) throw new Error(`${context}（${mnemonic}）的 operands 必须是对象或空值`);
  return {
    index,
    label: optionalString(value.label, context, "label") ?? "",
    mnemonic,
    type: value.type,
    comment: optionalString(value.comment, context, "comment") ?? "",
    operands: {
      iValues: numberArray(operands.iValues ?? [], context, "iValues"),
      rValues: numberArray(operands.rValues ?? [], context, "rValues"),
      sValues: stringArray(operands.sValues ?? [], context, "sValues"),
    },
  };
}

function optionalString(value: unknown, context: string, field: string): string | undefined {
  if (value === undefined || value === null) return undefined;
  if (typeof value !== "string") throw new Error(`${context} 的 ${field} 必须是字符串`);
  return value;
}

function requiredNumber(value: unknown, context: string, field: string): number {
  if (typeof value !== "number" || !Number.isFinite(value)) {
    throw new Error(`${context} 的 ${field} 必须是有限数字`);
  }
  return value;
}

function numberArray(value: unknown, context: string, field: string): readonly number[] {
  if (!Array.isArray(value)) throw new Error(`${context} 的 operands.${field} 必须是数组`);
  return value.map((item, index) =>
    requiredNumber(item, `${context} 的 operands.${field}`, `${index}`),
  );
}

function stringArray(value: unknown, context: string, field: string): readonly string[] {
  if (!Array.isArray(value)) throw new Error(`${context} 的 operands.${field} 必须是数组`);
  return value.map((item, index) => {
    if (typeof item !== "string") {
      throw new Error(`${context} 的 operands.${field}[${index}] 必须是字符串`);
    }
    return item;
  });
}
