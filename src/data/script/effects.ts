/**
 * Path-sensitive, conservative summaries of one script. Every effect carries its entry segment and
 * path condition; external continuations stay external, and loops/unknown operations remain visible.
 */

import {
  ALWAYS,
  allConditions,
  anyConditions,
  buildControlFlow,
  conditionOf,
  type ControlFlowEdge,
  type PathCondition,
  type StateKind,
  type ValueOperand,
} from "./cfg.ts";
import {
  integerOperand,
  realOperand,
  stringOperand,
  type Script,
  type ScriptInstruction,
  type ScriptOperands,
} from "./ir.ts";
import { classifyMnemonic } from "./mnemonics.ts";
import {
  parsePuppetProgram,
  puppetEntityOf,
  type PuppetEntity,
  type PuppetProgram,
} from "./puppets.ts";

export type EffectOccurrence = "unconditional" | "conditional" | "unknown";

interface EffectBase {
  readonly instructionIndex: number;
  readonly entryPoint: number;
  readonly segment: string;
  readonly path: PathCondition;
  readonly occurrence: EffectOccurrence;
}

export type EntityTarget =
  | { readonly kind: "layer"; readonly name: string }
  | { readonly kind: "player" }
  | { readonly kind: "puppet" }
  | { readonly kind: "mob" }
  | { readonly kind: "unknown"; readonly reason: string };

export type PuppetEffect =
  | {
      readonly kind: "bind";
      readonly slot: number;
      readonly entity: PuppetEntity;
      readonly entryPoint: number;
      readonly program: PuppetProgram;
    }
  | { readonly kind: "exec"; readonly async: boolean }
  | { readonly kind: "finish" };

export type SysCallMeaning =
  | { readonly kind: "party"; readonly operation: "join" | "leave"; readonly character: string }
  | { readonly kind: "job-unlock"; readonly job: string }
  | {
      readonly kind: "vehicle";
      readonly operation: "mount" | "dismount";
      readonly vehicle?: string;
    }
  | { readonly kind: "battle-result" }
  | { readonly kind: "name-input"; readonly character: string }
  | { readonly kind: "leader-change"; readonly character: string }
  | { readonly kind: "shop"; readonly name: string }
  | { readonly kind: "tutorial"; readonly topic: string }
  | { readonly kind: "bestiary"; readonly entry: string }
  | { readonly kind: "party-save" | "party-restore" }
  | { readonly kind: "presentation"; readonly name: string }
  | { readonly kind: "unknown"; readonly reason: string };

export type ScriptEffect = EffectBase &
  (
    | {
        readonly kind: "flag-write";
        readonly flag: ValueOperand;
        readonly value: boolean;
      }
    | {
        readonly kind: "variable-write";
        readonly variable: ValueOperand;
        readonly operator: string;
        readonly value: ValueOperand;
        /** SetRandomValue's inclusive integer bounds; Calc leaves this absent. */
        readonly randomRange?: { readonly minimum: number; readonly maximum: number };
      }
    | {
        readonly kind: "map-change";
        readonly mapId?: number;
        readonly arrivalPoint?: number;
        readonly continuation?: string;
      }
    | {
        readonly kind: "battle";
        readonly group?: number;
        readonly boss: boolean;
        readonly continuation?: string;
      }
    | {
        readonly kind: "item";
        readonly operation: "get" | "treasure" | "use" | "remove";
        readonly itemId?: number;
        readonly quantity?: number;
      }
    | {
        readonly kind: "entity";
        readonly operation: "show" | "hide" | "activate-layer" | "restore";
        readonly target: EntityTarget;
      }
    | {
        readonly kind: "choice";
        readonly mode?: number;
        readonly defaultChoice?: number;
      }
    | {
        readonly kind: "timer";
        readonly operation: "set" | "finish" | "reset";
        readonly script?: string;
        readonly seconds?: number;
        readonly repeating?: number;
        readonly enabled?: number;
      }
    | {
        readonly kind: "script-change";
        readonly script?: string;
        readonly onTrigger: boolean;
      }
    | { readonly kind: "sys-call"; readonly name: string; readonly meaning: SysCallMeaning }
    | {
        readonly kind: "state-change";
        readonly operation: string;
        readonly operands: ScriptOperands;
        /** SetPuppet/ExecPuppet/FinishPuppet carry their parsed puppet payload here. */
        readonly puppet?: PuppetEffect;
      }
    | { readonly kind: "message"; readonly key: string; readonly funfare: boolean }
    | { readonly kind: "unknown"; readonly mnemonic: string; readonly reason: string }
  );

export interface ConditionSite {
  readonly instructionIndex: number;
  readonly entryPoint: number;
  readonly path: PathCondition;
  readonly condition: PathCondition;
  readonly targets: readonly number[];
}

export interface ScriptContinuation {
  readonly instructionIndex: number;
  readonly kind: "change-script" | "battle-continuation" | "timer";
  readonly script: string;
  readonly asynchronous: boolean;
}

export interface AnalysisIssue {
  readonly instructionIndex?: number;
  readonly entryPoint?: number;
  readonly kind:
    | "control-flow"
    | "loop"
    | "analysis-limit"
    | "unknown-condition"
    | "unknown-instruction"
    | "unknown-sys-call";
  readonly reason: string;
}

export interface ScriptSummary {
  readonly script: string;
  readonly effects: readonly ScriptEffect[];
  readonly conditions: readonly ConditionSite[];
  readonly continuations: readonly ScriptContinuation[];
  readonly issues: readonly AnalysisIssue[];
  readonly complete: boolean;
}

interface SegmentContext {
  readonly entryPoint: number;
  readonly label: string;
}

interface TraversalState {
  readonly index: number;
  readonly condition: PathCondition;
  readonly returns: readonly number[];
  readonly active: ReadonlySet<string>;
  /** Zero-based index of the most recent Select on this path, or -1 before any Select. */
  readonly selectDepth: number;
  /** Most recently recorded effect key on this path, used to order reconverging branches. */
  readonly lastEffectKey: string | undefined;
}

interface TraversalBudget {
  states: number;
}

const STATE_LIMIT_PER_SEGMENT = 4096;
const STATE_CHANGE_MNEMONICS = new Set([
  "AutoSave",
  "OpenSaveWindow",
  "AddCondition",
  "RemoveCondition",
  "RecoveryHP",
  "RecoveryMP",
  "SubtractionHP",
  "ExecDamageFloor",
  "SetVehicle",
  "SwitchVehicleActive",
  "LoseVehicle",
  "OnTheVehicle",
  "AddAirShipRotateChangeTask",
  "StartAirShipAutoManipulate",
  "AddAirShipMoveTask",
  "AddTelepoCache",
  "RemoveTelepoCache",
  "RemoveGil",
  "SetGilTag",
  "OrganizePartySlot",
  "ChangePartySlot",
  "ChangeGpsData",
  "ChangeMapRenderArea",
  "SetEventSkipMode",
]);

export function summarizeScript(script: Script): ScriptSummary {
  const flow = buildControlFlow(script);
  const edges = groupEdges(flow.edges);
  const effects = new Map<string, ScriptEffect>();
  const precedence = new Map<string, Set<string>>();
  const conditions = new Map<string, ConditionSite>();
  const issues: AnalysisIssue[] = flow.issues.map((issue) => ({
    instructionIndex: issue.instructionIndex,
    kind: "control-flow",
    reason: issue.reason,
  }));
  for (const instruction of script.instructions) {
    if (instruction.mnemonic === "SysCall") {
      const name = stringOperand(instruction, 0) ?? "";
      const meaning = classifySysCall(name);
      if (meaning.kind === "unknown") {
        issues.push({
          instructionIndex: instruction.index,
          kind: "unknown-sys-call",
          reason: `未知的 SysCall：${name || "（空名字）"}`,
        });
      }
    } else if (classifyMnemonic(instruction.mnemonic) === "unknown") {
      issues.push({
        instructionIndex: instruction.index,
        kind: "unknown-instruction",
        reason: `未知指令：${instruction.mnemonic}`,
      });
    }
  }
  const visitedEntries = new Set<number>();
  for (const segment of script.segments) {
    if (visitedEntries.has(segment.entryPoint)) continue;
    visitedEntries.add(segment.entryPoint);
    const context = { entryPoint: segment.entryPoint, label: segment.label };
    traverse(
      script,
      edges,
      context,
      {
        index: segment.entryPoint,
        condition: ALWAYS,
        returns: [],
        active: new Set(),
        selectDepth: -1,
        lastEffectKey: undefined,
      },
      { states: 0 },
      effects,
      precedence,
      conditions,
      issues,
    );
  }
  return {
    script: script.name,
    effects: orderEffects(effects, precedence),
    conditions: [...conditions.values()],
    continuations: flow.edges.flatMap(continuationOf),
    issues: uniqueIssues(issues),
    complete: issues.length === 0,
  };
}

export function classifySysCall(name: string): SysCallMeaning {
  const prefixes: readonly [string, (value: string) => SysCallMeaning][] = [
    ["パーティ加入：", (value) => ({ kind: "party", operation: "join", character: value })],
    ["パーティ離脱：", (value) => ({ kind: "party", operation: "leave", character: value })],
    ["ジョブ開放：", (value) => ({ kind: "job-unlock", job: value })],
    ["乗り物に乗る：", (value) => ({ kind: "vehicle", operation: "mount", vehicle: value })],
    ["名前入力：", (value) => ({ kind: "name-input", character: value })],
    ["操作キャラ変更:", (value) => ({ kind: "leader-change", character: value })],
    ["チュートリアル：", (value) => ({ kind: "tutorial", topic: value })],
    ["図鑑登録：", (value) => ({ kind: "bestiary", entry: value })],
  ];
  for (const [prefix, make] of prefixes) {
    if (name.startsWith(prefix) && name.length > prefix.length)
      return make(name.slice(prefix.length));
  }
  if (name === "乗り物から降りる" || name === "乗り物から降りる【アニメ・BGMなし】") {
    return { kind: "vehicle", operation: "dismount" };
  }
  if (name === "戦闘結果取得") return { kind: "battle-result" };
  if (name === "パーティ保存") return { kind: "party-save" };
  if (name === "パーティ復元") return { kind: "party-restore" };
  if (name.endsWith("：武器屋") || name.endsWith("：防具屋")) return { kind: "shop", name };
  if (isPresentationSysCall(name)) return { kind: "presentation", name };
  return { kind: "unknown", reason: name ? `未映射的 SysCall 名：${name}` : "SysCall 名字为空" };
}

function traverse(
  script: Script,
  edges: ReadonlyMap<number, readonly ControlFlowEdge[]>,
  context: SegmentContext,
  state: TraversalState,
  budget: TraversalBudget,
  effects: Map<string, ScriptEffect>,
  precedence: Map<string, Set<string>>,
  conditions: Map<string, ConditionSite>,
  issues: AnalysisIssue[],
): void {
  if (budget.states >= STATE_LIMIT_PER_SEGMENT) {
    issues.push({
      instructionIndex: state.index,
      entryPoint: context.entryPoint,
      kind: "analysis-limit",
      reason: `段 ${context.label} 的路径状态超过 ${STATE_LIMIT_PER_SEGMENT}，剩余路径按未知处理`,
    });
    return;
  }
  budget.states += 1;
  const activeKey = `${state.index}:${state.returns.join(",")}`;
  if (state.active.has(activeKey)) {
    issues.push({
      instructionIndex: state.index,
      entryPoint: context.entryPoint,
      kind: "loop",
      reason: `段 ${context.label} 在第 ${state.index} 条指令形成循环，停止展开这条路径`,
    });
    return;
  }
  const instruction = script.instructions[state.index];
  if (!instruction) {
    issues.push({
      instructionIndex: state.index,
      entryPoint: context.entryPoint,
      kind: "control-flow",
      reason: `段 ${context.label} 到达不存在的指令 ${state.index}`,
    });
    return;
  }
  const active = new Set(state.active);
  active.add(activeKey);
  const effectKey = recordEffect(
    script,
    instruction,
    context,
    state.condition,
    state.selectDepth,
    effects,
  );
  if (
    effectKey !== undefined &&
    state.lastEffectKey !== undefined &&
    state.lastEffectKey !== effectKey
  ) {
    let nextKeys = precedence.get(state.lastEffectKey);
    if (nextKeys === undefined) {
      nextKeys = new Set<string>();
      precedence.set(state.lastEffectKey, nextKeys);
    }
    nextKeys.add(effectKey);
  }
  const nextState: TraversalState = {
    ...state,
    active,
    selectDepth: instruction.mnemonic === "Select" ? state.selectDepth + 1 : state.selectDepth,
    lastEffectKey: effectKey ?? state.lastEffectKey,
  };
  if (isCondition(instruction)) {
    recordCondition(
      instruction,
      context,
      state.condition,
      edges.get(state.index) ?? [],
      conditions,
      issues,
    );
  }
  for (const edge of edges.get(state.index) ?? []) {
    followEdge(
      script,
      edges,
      context,
      nextState,
      edge,
      budget,
      effects,
      precedence,
      conditions,
      issues,
    );
  }
}

function followEdge(
  script: Script,
  edges: ReadonlyMap<number, readonly ControlFlowEdge[]>,
  context: SegmentContext,
  state: TraversalState,
  edge: ControlFlowEdge,
  budget: TraversalBudget,
  effects: Map<string, ScriptEffect>,
  precedence: Map<string, Set<string>>,
  conditions: Map<string, ConditionSite>,
  issues: AnalysisIssue[],
): void {
  let index: number | undefined;
  let returns = state.returns;
  let condition = state.condition;
  if (edge.kind === "return") {
    index = state.returns.at(-1);
    returns = state.returns.slice(0, -1);
  } else if (edge.to !== undefined && ["next", "jump", "branch", "call"].includes(edge.kind)) {
    index = edge.to;
    if (edge.condition) {
      // 12-15 (task 110): tag each Branch MessageSelection with the Select ordinal on this path
      // so consecutive Selects in one script (e.g. sc_e_0210) do not contradict each other.
      const edgeCondition =
        state.selectDepth > 0
          ? rewriteSelectionPath(edge.condition, state.selectDepth)
          : edge.condition;
      condition = allConditions([condition, edgeCondition]);
    }
    if (edge.kind === "call") {
      returns = edge.returnTo === undefined ? returns : [...returns, edge.returnTo];
    }
  }
  if (index !== undefined) {
    traverse(
      script,
      edges,
      context,
      {
        index,
        condition,
        returns,
        active: state.active,
        selectDepth: state.selectDepth,
        lastEffectKey: state.lastEffectKey,
      },
      budget,
      effects,
      precedence,
      conditions,
      issues,
    );
  }
}

function recordEffect(
  script: Script,
  instruction: ScriptInstruction,
  context: SegmentContext,
  path: PathCondition,
  selectDepth: number,
  effects: Map<string, ScriptEffect>,
): string | undefined {
  const base = {
    instructionIndex: instruction.index,
    entryPoint: context.entryPoint,
    segment: context.label,
    path,
    occurrence: occurrenceOf(path),
  } as const;
  const effect = makeEffect(script, instruction, base, selectDepth);
  if (!effect) return undefined;
  const payload = Object.fromEntries(Object.entries(effect).filter(([key]) => !(key in base)));
  const key = `${context.entryPoint}:${instruction.index}:${JSON.stringify(payload)}`;
  const previous = effects.get(key);
  if (previous) {
    const mergedPath = anyConditions([previous.path, path]);
    effects.set(key, { ...effect, path: mergedPath, occurrence: occurrenceOf(mergedPath) });
  } else {
    effects.set(key, effect);
  }
  return key;
}

function makeEffect(
  script: Script,
  instruction: ScriptInstruction,
  base: EffectBase,
  selectDepth: number,
): ScriptEffect | undefined {
  const name = instruction.mnemonic;
  const firstInteger = integerOperand(instruction, 0);
  const firstString = stringOperand(instruction, 0);
  if (name === "Msg" || name === "MsgFunfare") {
    if (!firstString) return unknownEffect(base, name, "对话缺少消息键");
    return { ...base, kind: "message", key: firstString, funfare: name === "MsgFunfare" };
  }
  if (name === "SetFlag" || name === "ResetFlag") {
    if (!firstString || firstInteger === undefined)
      return unknownEffect(base, name, "写旗标缺少类型或位号");
    return {
      ...base,
      kind: "flag-write",
      flag: reference(firstString, firstInteger),
      value: name === "SetFlag",
    };
  }
  if (name === "Calc") {
    const rightName = stringOperand(instruction, 2);
    const rightValue = integerOperand(instruction, 1);
    if (!firstString || !rightName || firstInteger === undefined || rightValue === undefined) {
      return unknownEffect(base, name, "Calc 的变量或右操作数不完整");
    }
    return {
      ...base,
      kind: "variable-write",
      variable: reference(firstString, firstInteger),
      operator: stringOperand(instruction, 1) ?? "未知运算",
      value:
        rightName === "imm"
          ? { kind: "immediate", value: rightValue }
          : reference(
              rightName,
              rightName === "MessageSelection" && selectDepth > 0 ? selectDepth : rightValue,
            ),
    };
  }
  if (name === "SetRandomValue") {
    const maximum = integerOperand(instruction, 1);
    const minimum = integerOperand(instruction, 2);
    if (
      !firstString ||
      firstInteger === undefined ||
      maximum === undefined ||
      minimum === undefined
    ) {
      return unknownEffect(base, name, "随机数目标变量或范围不完整");
    }
    return {
      ...base,
      kind: "variable-write",
      variable: reference(firstString, firstInteger),
      operator: "随机数",
      value: { kind: "unknown", name: "随机范围" },
      randomRange: { minimum, maximum },
    };
  }
  if (name === "ChangeMap") {
    return {
      ...base,
      kind: "map-change",
      mapId: firstInteger,
      arrivalPoint: integerOperand(instruction, 1),
      continuation: firstString || undefined,
    };
  }
  if (name === "Encount" || name === "EncountBoss") {
    return {
      ...base,
      kind: "battle",
      group: firstInteger,
      boss: name === "EncountBoss",
      continuation: firstString || undefined,
    };
  }
  if (["GetItem", "TreasureBox", "UseItem", "RemoveItem"].includes(name)) {
    const operations = {
      GetItem: "get",
      TreasureBox: "treasure",
      UseItem: "use",
      RemoveItem: "remove",
    } as const;
    return {
      ...base,
      kind: "item",
      operation: operations[name as keyof typeof operations],
      itemId: firstInteger,
      quantity: integerOperand(instruction, 1),
    };
  }
  if (name === "SetEntities") {
    if (!firstString) return unknownEffect(base, name, "SetEntities 缺少实体层名");
    return {
      ...base,
      kind: "entity",
      operation: "activate-layer",
      target: { kind: "layer", name: firstString },
    };
  }
  const entityEffect = makeEntityEffect(name);
  if (entityEffect) return { ...base, kind: "entity", ...entityEffect };
  if (name === "Select") {
    return {
      ...base,
      kind: "choice",
      mode: firstInteger,
      defaultChoice: integerOperand(instruction, 1),
    };
  }
  if (name === "SetTimer" || name === "FinishTimer" || name === "ResetTimer") {
    return {
      ...base,
      kind: "timer",
      operation: name === "SetTimer" ? "set" : name === "FinishTimer" ? "finish" : "reset",
      script: firstString || undefined,
      seconds: realOperand(instruction, 0),
      enabled: firstInteger,
      repeating: integerOperand(instruction, 1),
    };
  }
  if (name === "ChangeScript" || name === "ChangeScriptAtOnTrigger") {
    return {
      ...base,
      kind: "script-change",
      script: firstString || undefined,
      onTrigger: name === "ChangeScriptAtOnTrigger",
    };
  }
  if (name === "SetPuppet") {
    const slot = integerOperand(instruction, 0);
    const entityId = integerOperand(instruction, 1);
    const entryPoint = integerOperand(instruction, 2);
    if (slot === undefined || entityId === undefined || entryPoint === undefined) {
      return unknownEffect(base, name, "SetPuppet 缺少轨道、实体或子程序入口");
    }
    return {
      ...base,
      kind: "state-change",
      operation: name,
      operands: instruction.operands,
      puppet: {
        kind: "bind",
        slot,
        entity: puppetEntityOf(entityId),
        entryPoint,
        program: parsePuppetProgram(script, entryPoint),
      },
    };
  }
  if (name === "ExecPuppet") {
    return {
      ...base,
      kind: "state-change",
      operation: name,
      operands: instruction.operands,
      puppet: { kind: "exec", async: (firstInteger ?? 0) !== 0 },
    };
  }
  if (name === "FinishPuppet") {
    return {
      ...base,
      kind: "state-change",
      operation: name,
      operands: instruction.operands,
      puppet: { kind: "finish" },
    };
  }
  if (name === "SysCall") {
    return {
      ...base,
      kind: "sys-call",
      name: firstString ?? "",
      meaning: classifySysCall(firstString ?? ""),
    };
  }
  if (STATE_CHANGE_MNEMONICS.has(name)) {
    return { ...base, kind: "state-change", operation: name, operands: instruction.operands };
  }
  if (classifyMnemonic(name) === "unknown") {
    return unknownEffect(base, name, "没有该指令的语义映射");
  }
  return undefined;
}

function makeEntityEffect(
  name: string,
): { operation: "show" | "hide" | "restore"; target: EntityTarget } | undefined {
  if (name === "Show" || name === "Hide") {
    return { operation: name === "Show" ? "show" : "hide", target: { kind: "puppet" } };
  }
  if (name === "ShowPlayer" || name === "HidePlayer") {
    return { operation: name === "ShowPlayer" ? "show" : "hide", target: { kind: "player" } };
  }
  if (name === "HideMob") return { operation: "hide", target: { kind: "mob" } };
  if (name === "RestoreMob") return { operation: "restore", target: { kind: "mob" } };
  return undefined;
}

function recordCondition(
  instruction: ScriptInstruction,
  context: SegmentContext,
  path: PathCondition,
  outgoing: readonly ControlFlowEdge[],
  conditions: Map<string, ConditionSite>,
  issues: AnalysisIssue[],
): void {
  const condition =
    instruction.mnemonic === "BranchByPlayerDirection"
      ? anyConditions(outgoing.flatMap((edge) => (edge.condition ? [edge.condition] : [])))
      : conditionOf(instruction);
  if (containsUnknownCondition(condition)) {
    issues.push({
      instructionIndex: instruction.index,
      entryPoint: context.entryPoint,
      kind: "unknown-condition",
      reason: `第 ${instruction.index} 条 ${instruction.mnemonic} 的条件无法完整解析`,
    });
  }
  const targets = outgoing.flatMap((edge) => (edge.to === undefined ? [] : [edge.to]));
  const key = `${context.entryPoint}:${instruction.index}`;
  const previous = conditions.get(key);
  if (previous) {
    conditions.set(key, {
      ...previous,
      path: anyConditions([previous.path, path]),
      targets: uniqueNumbers([...previous.targets, ...targets]),
    });
  } else {
    conditions.set(key, {
      instructionIndex: instruction.index,
      entryPoint: context.entryPoint,
      path,
      condition,
      targets: uniqueNumbers(targets),
    });
  }
}

function groupEdges(
  edges: readonly ControlFlowEdge[],
): ReadonlyMap<number, readonly ControlFlowEdge[]> {
  const groups = new Map<number, ControlFlowEdge[]>();
  for (const edge of edges) {
    groups.set(edge.from, [...(groups.get(edge.from) ?? []), edge]);
  }
  return groups;
}

function continuationOf(edge: ControlFlowEdge): ScriptContinuation[] {
  if (
    (edge.kind === "change-script" ||
      edge.kind === "battle-continuation" ||
      edge.kind === "timer") &&
    edge.script
  ) {
    return [
      {
        instructionIndex: edge.from,
        kind: edge.kind,
        script: edge.script,
        asynchronous: edge.asynchronous ?? false,
      },
    ];
  }
  return [];
}

function reference(name: string, index: number): ValueOperand {
  const stateKind: StateKind = /flag/i.test(name)
    ? "flag"
    : /variable/i.test(name)
      ? "variable"
      : name === "MessageSelection"
        ? "selection"
        : "unknown";
  return { kind: "state", stateKind, name, index };
}

function occurrenceOf(path: PathCondition): EffectOccurrence {
  if (containsUnknownCondition(path)) return "unknown";
  return path.kind === "always" ? "unconditional" : "conditional";
}

function containsUnknownCondition(path: PathCondition): boolean {
  if (path.kind === "unknown") return true;
  if (path.kind === "atom") return path.condition.kind === "unknown";
  if (path.kind === "not") return containsUnknownCondition(path.value);
  if (path.kind === "all" || path.kind === "any") return path.values.some(containsUnknownCondition);
  return false;
}

function isCondition(instruction: ScriptInstruction): boolean {
  return [
    "Branch",
    "BranchByPlayerDirection",
    "BranchByEntityActive",
    "BranchByLeader",
    "BranchByOriginalAudioType",
  ].includes(instruction.mnemonic);
}

function isPresentationSysCall(name: string): boolean {
  return [
    "特殊セピア",
    "BGMテンポ",
    "スタッフロール",
    "エンディングオフセット",
    "エンディング：",
    "エピローグメッセージ",
    "キー入力待ち",
    "UIを",
    "空中要塞爆発：",
    "海設定：",
    "長老の木",
  ].some((prefix) => name.startsWith(prefix));
}

function unknownEffect(base: EffectBase, mnemonic: string, reason: string): ScriptEffect {
  return { ...base, kind: "unknown", mnemonic, reason };
}

function uniqueIssues(issues: readonly AnalysisIssue[]): AnalysisIssue[] {
  const seen = new Set<string>();
  return issues.filter((issue) => {
    const key = JSON.stringify(issue);
    if (seen.has(key)) return false;
    seen.add(key);
    return true;
  });
}

function uniqueNumbers(values: readonly number[]): number[] {
  return [...new Set(values)].sort((left, right) => left - right);
}

function rewriteSelectionOperand(operand: ValueOperand, selectIndex: number): ValueOperand {
  if (operand.kind === "state" && operand.stateKind === "selection") {
    return { ...operand, index: selectIndex };
  }
  return operand;
}

function rewriteSelectionPath(path: PathCondition, selectIndex: number): PathCondition {
  switch (path.kind) {
    case "always":
    case "unknown":
      return path;
    case "not":
      return { kind: "not", value: rewriteSelectionPath(path.value, selectIndex) };
    case "all":
    case "any":
      return {
        kind: path.kind,
        values: path.values.map((value) => rewriteSelectionPath(value, selectIndex)),
      };
    case "atom": {
      if (path.condition.kind !== "comparison") return path;
      return {
        kind: "atom",
        condition: {
          ...path.condition,
          left: rewriteSelectionOperand(path.condition.left, selectIndex),
          right: rewriteSelectionOperand(path.condition.right, selectIndex),
        },
      };
    }
  }
}

/**
 * 12-15 (task 110): keep reconverging join points after every branch that leads into them.
 * DFS insertion order placed sc_e_0210's End (SetFlag 197, ChangeMap 1) before the second
 * Select because the flag-197 fast path visited End first. Kahn's topological sort with
 * discovery-rank tie-breaking preserves existing order on non-reconverging branches while
 * guaranteeing every causal edge runs in script order.
 */
function orderEffects(
  effects: ReadonlyMap<string, ScriptEffect>,
  precedence: ReadonlyMap<string, ReadonlySet<string>>,
): ScriptEffect[] {
  const keys = [...effects.keys()];
  const rank = new Map<string, number>();
  const inDegree = new Map<string, number>();
  for (const [index, key] of keys.entries()) {
    rank.set(key, index);
    inDegree.set(key, 0);
  }
  for (const [from, targets] of precedence) {
    if (!inDegree.has(from)) continue;
    for (const to of targets) {
      if (!inDegree.has(to)) continue;
      inDegree.set(to, (inDegree.get(to) ?? 0) + 1);
    }
  }
  const remaining = new Set(keys);
  const ready = new Set<string>();
  for (const key of keys) {
    if ((inDegree.get(key) ?? 0) === 0) ready.add(key);
  }
  const ordered: ScriptEffect[] = [];
  while (remaining.size > 0) {
    const pool = ready.size > 0 ? ready : remaining;
    let chosen: string | undefined;
    let chosenRank = Number.POSITIVE_INFINITY;
    for (const candidate of pool) {
      const candidateRank = rank.get(candidate) ?? Number.POSITIVE_INFINITY;
      if (candidateRank < chosenRank) {
        chosen = candidate;
        chosenRank = candidateRank;
      }
    }
    if (chosen === undefined) break;
    ready.delete(chosen);
    remaining.delete(chosen);
    const effect = effects.get(chosen);
    if (effect !== undefined) ordered.push(effect);
    for (const next of precedence.get(chosen) ?? []) {
      if (!remaining.has(next)) continue;
      const degree = (inDegree.get(next) ?? 0) - 1;
      inDegree.set(next, degree);
      if (degree <= 0) ready.add(next);
    }
  }
  return ordered;
}
