/**
 * Puppet bindings and their movement programs. FF5 cutscenes bind one entity (often the party,
 * entity -1001) to a `type 2` subroutine with `SetPuppet`, start the subroutines with
 * `ExecPuppet`, and move the puppets with `Move`/`MoveTo`/`SetPos`/`Lerp`. This module is the
 * data-layer reader: it turns those subroutines into structured moves, and marks every form whose
 * operand meaning is not confirmed as unknown instead of guessing (migration plan §9).
 *
 * Operand evidence:
 * - `SetPuppet` is `[track, entity, entry]`: the decompiled instruction class names the fields
 *   `kTrackID`, `kEntityID`, `kAddress`, and every real FF5 script uses entry 0..N of the same
 *   script. Entity -1001 is the party; other negative ids are camera/party-member puppets.
 * - `Move` is `[direction, cells, speed]` with directions North/East/South/West = 0..3.
 * - `MoveTo` is `[axis, target, value, layer, speed]`: axis 0 = X, 1 = Y; target 0 = direct
 *   coordinate, 1 = another entity, 2 = screen edge. It changes one axis only (the decompiled
 *   accessors are axis accessors).
 * - `SetPos` is `[x, y, layer, target, entity]`: target 0 = direct cell, 1 = entity plus offset.
 * - `Lerp` is `[x, y, layer]` with the duration in `rValues[0]`.
 * - `LookAt` is a direction 0..3; `Orient` names an entity to face.
 */

import { integerOperand, realOperand, type Script, type ScriptInstruction } from "./ir.ts";
import { classifyMnemonic } from "./mnemonics.ts";

/** The four directions in the instruction operand order used by Move/LookAt. */
export const PUPPET_DIRECTIONS = ["Up", "Right", "Down", "Left"] as const;
export type PuppetDirection = (typeof PUPPET_DIRECTIONS)[number];

/** Entity -1001 is the party leader in every FF5 script. */
export const PLAYER_PUPPET_ENTITY = -1001;

export type PuppetEntity =
  | { readonly kind: "player" }
  | { readonly kind: "entity"; readonly entityId: number }
  | { readonly kind: "unknown"; readonly reason: string };

export type PuppetAxis = "x" | "y";

export type PuppetMoveToTarget =
  | { readonly kind: "direct"; readonly value: number }
  | { readonly kind: "entity"; readonly entityId: number }
  | { readonly kind: "unknown"; readonly reason: string };

export type PuppetPositionTarget =
  | { readonly kind: "cell"; readonly cell: readonly [number, number] }
  | {
      readonly kind: "entity";
      readonly entityId: number;
      readonly offset: readonly [number, number];
    }
  | { readonly kind: "unknown"; readonly reason: string };

export type PuppetMove =
  | {
      readonly kind: "move";
      readonly instructionIndex: number;
      readonly direction: PuppetDirection;
      readonly cells: number;
      readonly speed: number;
    }
  | {
      readonly kind: "move-to";
      readonly instructionIndex: number;
      readonly axis: PuppetAxis;
      readonly target: PuppetMoveToTarget;
      readonly layer: number;
      readonly speed: number;
    }
  | {
      readonly kind: "set-pos";
      readonly instructionIndex: number;
      readonly position: PuppetPositionTarget;
      readonly layer: number;
    }
  | {
      readonly kind: "lerp";
      readonly instructionIndex: number;
      readonly cell: readonly [number, number];
      readonly layer: number;
      readonly duration: number;
    }
  | {
      readonly kind: "route";
      readonly instructionIndex: number;
      readonly cell: readonly [number, number];
      readonly layer: number;
      readonly speed: number;
    }
  | {
      readonly kind: "look-at";
      readonly instructionIndex: number;
      readonly direction: PuppetDirection;
    }
  | {
      readonly kind: "orient";
      readonly instructionIndex: number;
      readonly target: PuppetEntity;
    }
  | {
      readonly kind: "visibility";
      readonly instructionIndex: number;
      readonly visible: boolean;
    }
  | {
      readonly kind: "unknown";
      readonly instructionIndex: number;
      readonly mnemonic: string;
      readonly reason: string;
    };

export interface PuppetProgram {
  readonly entryPoint: number;
  readonly moves: readonly PuppetMove[];
  /** Non-null when the subroutine contains a control-flow or instruction the reader cannot follow. */
  readonly issue: string | null;
}

export function puppetEntityOf(entityId: number | undefined): PuppetEntity {
  if (entityId === undefined) return { kind: "unknown", reason: "缺少实体编号" };
  if (entityId === PLAYER_PUPPET_ENTITY) return { kind: "player" };
  return { kind: "entity", entityId };
}

export function puppetDirectionOf(value: number | undefined): PuppetDirection | null {
  if (value === undefined || !Number.isInteger(value)) return null;
  return PUPPET_DIRECTIONS[value] ?? null;
}

/**
 * Follow one `SetPuppet` entry to its Exit, collecting movement instructions. A Call/Jump is
 * followed only when its target is static; branches, nested puppets, battles and map changes make
 * the whole program unknown because the fake game would otherwise replay a path the game did not.
 */
export function parsePuppetProgram(script: Script, entryPoint: number): PuppetProgram {
  if (!Number.isInteger(entryPoint) || entryPoint < 0 || entryPoint >= script.instructions.length) {
    return {
      entryPoint,
      moves: [],
      issue: `子程序入口 ${entryPoint} 不在 0..${script.instructions.length - 1} 内`,
    };
  }
  const moves: PuppetMove[] = [];
  let issue: string | null = null;
  const fail = (reason: string): void => {
    issue ??= reason;
  };
  const returns: number[] = [];
  const visited = new Set<number>();
  let index: number | undefined = entryPoint;
  for (let guard = 0; index !== undefined && guard < 4096; guard += 1) {
    if (visited.has(index)) {
      fail(`木偶程序在指令 ${index} 形成环`);
      break;
    }
    visited.add(index);
    const instruction = script.instructions[index];
    if (instruction === undefined) {
      fail(`木偶程序到达不存在的指令 ${index}`);
      break;
    }
    const move = parsePuppetMove(instruction);
    if (move !== null) {
      moves.push(move);
      index += 1;
      continue;
    }
    switch (instruction.mnemonic) {
      case "Call": {
        const target = integerOperand(instruction, 0);
        if (target === undefined || target < 0 || target >= script.instructions.length) {
          fail(`第 ${index} 条 Call 的目标不在脚本内`);
          index = undefined;
        } else {
          returns.push(index + 1);
          index = target;
        }
        break;
      }
      case "Jump": {
        const target = integerOperand(instruction, 0);
        if (target === undefined || target < 0 || target >= script.instructions.length) {
          fail(`第 ${index} 条 Jump 的目标不在脚本内`);
          index = undefined;
        } else {
          index = target;
        }
        break;
      }
      case "Return":
        index = returns.pop();
        break;
      case "Exit":
        index = undefined;
        break;
      case "Branch":
      case "BranchByPlayerDirection":
      case "BranchByEntityActive":
      case "BranchByLeader":
      case "BranchByOriginalAudioType":
        fail(`第 ${index} 条 ${instruction.mnemonic} 让木偶程序依赖运行时分支`);
        index = undefined;
        break;
      case "SetPuppet":
      case "ExecPuppet":
      case "FinishPuppet":
        fail(`第 ${index} 条在木偶程序里又出现 ${instruction.mnemonic}`);
        index = undefined;
        break;
      case "ChangeScript":
      case "ChangeScriptAtOnTrigger":
      case "ChangeMap":
      case "Encount":
      case "EncountBoss":
      case "SysCall":
      case "SetTimer":
      case "FinishTimer":
      case "ResetTimer":
        fail(`第 ${index} 条 ${instruction.mnemonic} 会离开木偶子程序`);
        index = undefined;
        break;
      default:
        if (classifyMnemonic(instruction.mnemonic) === "unknown") {
          fail(`第 ${index} 条未知指令 ${instruction.mnemonic}`);
          index = undefined;
        } else {
          // Presentation, visibility and facing are cosmetic for movement replay.
          index += 1;
        }
        break;
    }
  }
  if (index !== undefined) fail("木偶程序超过 4096 条指令");
  return { entryPoint, moves, issue };
}

function parsePuppetMove(instruction: ScriptInstruction): PuppetMove | null {
  switch (instruction.mnemonic) {
    case "Move": {
      const direction = puppetDirectionOf(integerOperand(instruction, 0));
      const cells = integerOperand(instruction, 1);
      if (direction === null || cells === undefined || !Number.isInteger(cells) || cells <= 0) {
        return unknownMove(instruction, "Move 的方向或格数不对");
      }
      return {
        kind: "move",
        instructionIndex: instruction.index,
        direction,
        cells,
        speed: integerOperand(instruction, 2) ?? 0,
      };
    }
    case "MoveTo": {
      const axisValue = integerOperand(instruction, 0);
      const axis = axisValue === 0 ? "x" : axisValue === 1 ? "y" : null;
      const targetValue = integerOperand(instruction, 1);
      const value = integerOperand(instruction, 2);
      if (axis === null || targetValue === undefined || value === undefined) {
        return unknownMove(instruction, "MoveTo 的轴、目标类型或坐标不完整");
      }
      const target = moveToTargetOf(targetValue, value);
      if (target.kind === "unknown") return unknownMove(instruction, target.reason);
      return {
        kind: "move-to",
        instructionIndex: instruction.index,
        axis,
        target,
        layer: integerOperand(instruction, 3) ?? 0,
        speed: integerOperand(instruction, 4) ?? 0,
      };
    }
    case "SetPos": {
      const x = integerOperand(instruction, 0);
      const y = integerOperand(instruction, 1);
      if (x === undefined || y === undefined) {
        return unknownMove(instruction, "SetPos 缺少横纵坐标");
      }
      const layer = integerOperand(instruction, 2) ?? 0;
      const target = integerOperand(instruction, 3) ?? 0;
      if (target === 1) {
        const entityId = integerOperand(instruction, 4);
        if (entityId === undefined)
          return unknownMove(instruction, "SetPos 以实体为目标但缺少实体号");
        return {
          kind: "set-pos",
          instructionIndex: instruction.index,
          position: { kind: "entity", entityId, offset: [x, y] },
          layer,
        };
      }
      if (target !== 0) {
        return unknownMove(instruction, `SetPos 的目标类型 ${target} 未确认`);
      }
      return {
        kind: "set-pos",
        instructionIndex: instruction.index,
        position: { kind: "cell", cell: [x, y] },
        layer,
      };
    }
    case "Lerp": {
      const x = integerOperand(instruction, 0);
      const y = integerOperand(instruction, 1);
      if (x === undefined || y === undefined) return unknownMove(instruction, "Lerp 缺少目标格");
      return {
        kind: "lerp",
        instructionIndex: instruction.index,
        cell: [x, y],
        layer: integerOperand(instruction, 2) ?? 0,
        duration: realOperand(instruction, 0) ?? 0,
      };
    }
    case "LookAt": {
      const direction = puppetDirectionOf(integerOperand(instruction, 0));
      if (direction === null) return unknownMove(instruction, "LookAt 的朝向不是 0..3");
      return { kind: "look-at", instructionIndex: instruction.index, direction };
    }
    case "Show":
    case "ShowPlayer":
      return { kind: "visibility", instructionIndex: instruction.index, visible: true };
    case "Hide":
    case "HidePlayer":
      return { kind: "visibility", instructionIndex: instruction.index, visible: false };
    case "Orient": {
      const entityId = integerOperand(instruction, 0);
      if (entityId === undefined) return unknownMove(instruction, "Orient 缺少目标实体");
      return {
        kind: "orient",
        instructionIndex: instruction.index,
        target: puppetEntityOf(entityId),
      };
    }
    case "Route": {
      const x = integerOperand(instruction, 0);
      const y = integerOperand(instruction, 1);
      if (x === undefined || y === undefined) return unknownMove(instruction, "Route 缺少目标格");
      return {
        kind: "route",
        instructionIndex: instruction.index,
        cell: [x, y],
        layer: integerOperand(instruction, 2) ?? 0,
        speed: integerOperand(instruction, 3) ?? 0,
      };
    }
    case "AssignMoveRoute":
      return unknownMove(instruction, "AssignMoveRoute 的路径编号语义未确认");
    default:
      return null;
  }
}

function moveToTargetOf(target: number, value: number): PuppetMoveToTarget {
  if (target === 0) return { kind: "direct", value };
  if (target === 1) return { kind: "entity", entityId: value };
  if (target === 2) return { kind: "unknown", reason: "MoveTo 以画面边缘为目标，依赖镜头状态" };
  return { kind: "unknown", reason: `MoveTo 的目标类型 ${target} 未确认` };
}

function unknownMove(instruction: ScriptInstruction, reason: string): PuppetMove {
  return {
    kind: "unknown",
    instructionIndex: instruction.index,
    mnemonic: instruction.mnemonic,
    reason,
  };
}
