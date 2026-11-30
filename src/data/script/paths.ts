/**
 * Per-instruction path conditions for entity-layer and puppet visibility. Instead of enumerating
 * every branch combination, each target does a reverse walk over the CFG and keeps only the
 * branch edges that every route to the target must take. Large `sc_map_*` scripts therefore stay
 * linear in their instruction count. Call sites and `SetPuppet` sub-entries contribute their own
 * conditions, so puppet `Show`/`Hide` instructions inherit the map flow that registers them.
 */

import {
  ALWAYS,
  allConditions,
  anyConditions,
  buildControlFlow,
  type ControlFlow,
  type ControlFlowEdge,
  type PathCondition,
} from "./cfg.ts";
import type { Script, ScriptSegment } from "./ir.ts";

export interface LayerVisibility {
  readonly layer: string;
  readonly instructionIndex: number;
  readonly path: PathCondition;
}

export interface PuppetVisibility {
  readonly instructionIndex: number;
  readonly entryPoint: number;
  readonly segment: string;
  readonly visible: boolean;
  readonly path: PathCondition;
}

export interface VisibilityAnalysis {
  readonly layers: readonly LayerVisibility[];
  readonly puppets: readonly PuppetVisibility[];
  readonly issues: readonly string[];
}

interface SegmentFlow {
  readonly outgoing: ReadonlyMap<number, readonly ControlFlowEdge[]>;
  readonly predecessors: ReadonlyMap<number, readonly number[]>;
}

interface LocalCondition {
  readonly path: PathCondition;
  readonly issue: string | null;
}

interface EntrySite {
  readonly segment: ScriptSegment;
  readonly instructionIndex: number;
}

const CONDITION_MNEMONICS = new Set([
  "Branch",
  "BranchByPlayerDirection",
  "BranchByEntityActive",
  "BranchByLeader",
  "BranchByOriginalAudioType",
]);

export function analyzeVisibility(script: Script): VisibilityAnalysis {
  const flow = buildControlFlow(script);
  const analysis = new ConditionAnalysis(script, flow);
  const layers: LayerVisibility[] = [];
  const puppets: PuppetVisibility[] = [];
  const issues: string[] = [];
  const visitedEntries = new Set<number>();
  for (const segment of script.segments) {
    if (visitedEntries.has(segment.entryPoint)) continue;
    visitedEntries.add(segment.entryPoint);
    for (let index = segment.entryPoint; index < segment.entryPoint + segment.count; index += 1) {
      const instruction = script.instructions[index];
      if (!instruction) continue;
      if (
        !["SetEntities", "Show", "Hide", "ShowPlayer", "HidePlayer"].includes(instruction.mnemonic)
      ) {
        continue;
      }
      const condition = analysis.conditionAt(segment, index);
      if (condition.issue) issues.push(condition.issue);
      if (instruction.mnemonic === "SetEntities") {
        const layer = instruction.operands.sValues[0] ?? "";
        if (layer === "") {
          issues.push(`${script.name} 第 ${index} 条 SetEntities 缺少层名`);
        } else {
          layers.push({ layer, instructionIndex: index, path: condition.path });
        }
      } else {
        puppets.push({
          instructionIndex: index,
          entryPoint: analysis.nearestEntry(segment, index),
          segment: segment.label,
          visible: instruction.mnemonic === "Show" || instruction.mnemonic === "ShowPlayer",
          path: condition.path,
        });
      }
    }
  }
  return { layers, puppets, issues: uniqueStrings(issues) };
}

/** Solve one segment's conditions relative to its own entry, for callers and diagnostics. */
export function solveSegmentConditions(
  script: Script,
  segment: ScriptSegment,
): { readonly conditions: ReadonlyMap<number, PathCondition>; readonly issues: readonly string[] } {
  const flow = buildControlFlow(script);
  const analysis = new ConditionAnalysis(script, flow);
  const conditions = new Map<number, PathCondition>();
  const issues = new Set<string>();
  for (let index = segment.entryPoint; index < segment.entryPoint + segment.count; index += 1) {
    const condition = analysis.conditionAt(segment, index);
    conditions.set(index, condition.path);
    if (condition.issue) issues.add(condition.issue);
  }
  return { conditions, issues: [...issues] };
}

class ConditionAnalysis {
  private readonly script: Script;
  private readonly flow: ControlFlow;
  private readonly segmentByIndex: ReadonlyMap<number, ScriptSegment>;
  private readonly segmentFlow = new Map<number, SegmentFlow>();
  private readonly entrySources = new Map<number, EntrySite[]>();
  private readonly puppetEntries = new Map<number, number[]>();
  private readonly entries = new Map<number, PathCondition>();
  private readonly rootEntry: number;

  constructor(script: Script, flow: ControlFlow) {
    this.script = script;
    this.flow = flow;
    this.segmentByIndex = segmentOwners(script);
    this.rootEntry =
      script.segments.find((segment) => segment.label.toLowerCase() === "main")?.entryPoint ??
      script.segments[0]?.entryPoint ??
      0;
    for (const edge of flow.edges) {
      if (edge.kind !== "call" || edge.to === undefined) continue;
      const caller = this.segmentByIndex.get(edge.from);
      if (!caller) continue;
      this.addEntrySource(edge.to, { segment: caller, instructionIndex: edge.from });
    }
    for (const instruction of script.instructions) {
      if (instruction.mnemonic !== "SetPuppet") continue;
      const target = instruction.operands.iValues[2];
      if (target === undefined || target <= 0 || target >= script.instructions.length) continue;
      const segment = this.segmentByIndex.get(instruction.index);
      if (!segment) continue;
      this.addEntrySource(target, { segment, instructionIndex: instruction.index });
      this.puppetEntries.set(segment.entryPoint, [
        ...(this.puppetEntries.get(segment.entryPoint) ?? []),
        target,
      ]);
    }
  }

  nearestEntry(segment: ScriptSegment, index: number): number {
    let entry = segment.entryPoint;
    for (const candidate of this.puppetEntries.get(segment.entryPoint) ?? []) {
      if (candidate > entry && candidate <= index) entry = candidate;
    }
    return entry;
  }

  conditionAt(
    segment: ScriptSegment,
    index: number,
    stack: ReadonlySet<number> = new Set(),
  ): LocalCondition {
    const entry = this.nearestEntry(segment, index);
    const local = this.localCondition(segment, entry, index);
    const entryCondition = this.entryCondition(entry, stack);
    if (local.path.kind === "unknown") return local;
    if (entryCondition.kind === "unknown") {
      return { path: entryCondition, issue: entryCondition.reason };
    }
    const path = allConditions([entryCondition, local.path]);
    if (containsUnknown(path)) {
      const reason = `${this.script.name} 第 ${index} 条的路径条件含未知分支`;
      return { path: { kind: "unknown", reason }, issue: reason };
    }
    return { path, issue: local.issue };
  }

  private addEntrySource(entry: number, site: EntrySite): void {
    this.entrySources.set(entry, [...(this.entrySources.get(entry) ?? []), site]);
  }

  private entryCondition(entryPoint: number, stack: ReadonlySet<number>): PathCondition {
    const cached = this.entries.get(entryPoint);
    if (cached) return cached;
    if (entryPoint === this.rootEntry) {
      this.entries.set(entryPoint, ALWAYS);
      return ALWAYS;
    }
    const sources = this.entrySources.get(entryPoint) ?? [];
    if (sources.length === 0) {
      this.entries.set(entryPoint, ALWAYS);
      return ALWAYS;
    }
    if (stack.has(entryPoint)) {
      const reason = `${this.script.name} 的入口 ${entryPoint} 处在调用环中，调用条件未知`;
      return { kind: "unknown", reason };
    }
    const nextStack = new Set(stack);
    nextStack.add(entryPoint);
    const conditions: PathCondition[] = [];
    for (const source of sources) {
      const condition = this.conditionAt(source.segment, source.instructionIndex, nextStack);
      if (condition.path.kind === "unknown") continue;
      conditions.push(condition.path);
    }
    const path = conditions.length === 0 ? ALWAYS : anyConditions(conditions);
    this.entries.set(entryPoint, path);
    return path;
  }

  private localCondition(segment: ScriptSegment, entry: number, target: number): LocalCondition {
    if (target === entry) return { path: ALWAYS, issue: null };
    const flow = this.segmentFlowFor(segment);
    const visited = new Set<number>([target]);
    const queue = [target];
    while (queue.length > 0) {
      const index = queue.shift();
      if (index === undefined) break;
      for (const predecessor of flow.predecessors.get(index) ?? []) {
        if (predecessor < entry || visited.has(predecessor)) continue;
        visited.add(predecessor);
        queue.push(predecessor);
      }
    }
    if (!visited.has(entry)) {
      const reason = `${this.script.name} 第 ${target} 条不可从入口 ${entry} 到达`;
      return { path: { kind: "unknown", reason }, issue: reason };
    }
    const conditions: PathCondition[] = [];
    let issue: string | null = null;
    for (const index of visited) {
      if (!CONDITION_MNEMONICS.has(this.script.instructions[index]?.mnemonic ?? "")) continue;
      const outgoing = flow.outgoing.get(index) ?? [];
      const reached = outgoing.filter(
        (edge) => edge.to !== undefined && edge.to >= entry && visited.has(edge.to),
      );
      if (reached.length === 0) continue;
      if (this.script.instructions[index]?.mnemonic === "BranchByPlayerDirection") {
        if (reached.length < 4) {
          for (const edge of reached) {
            if (!edge.condition) {
              issue = `${this.script.name} 第 ${index} 条朝向分支缺少条件`;
              continue;
            }
            conditions.push(edge.condition);
          }
        }
        continue;
      }
      if (reached.length === 1) {
        const edge = reached[0];
        if (!edge?.condition) {
          issue = `${this.script.name} 第 ${index} 条条件分支缺少条件`;
          continue;
        }
        conditions.push(edge.condition);
      } else if (this.reachesItself(index, flow, visited, entry)) {
        issue = `${this.script.name} 的段 ${segment.label} 在第 ${index} 条分支处有环，路径条件未知`;
      }
    }
    if (issue) return { path: { kind: "unknown", reason: issue }, issue };
    const path = allConditions(conditions);
    if (containsUnknown(path)) {
      const reason = `${this.script.name} 第 ${target} 条的路径条件含未知分支`;
      return { path: { kind: "unknown", reason }, issue: reason };
    }
    return { path, issue: null };
  }

  private reachesItself(
    start: number,
    flow: SegmentFlow,
    visited: ReadonlySet<number>,
    entry: number,
  ): boolean {
    const seen = new Set<number>();
    const queue = [start];
    while (queue.length > 0) {
      const index = queue.shift();
      if (index === undefined) break;
      for (const edge of flow.outgoing.get(index) ?? []) {
        if (edge.to === undefined || edge.to < entry || !visited.has(edge.to)) continue;
        if (edge.to === start) return true;
        if (seen.has(edge.to)) continue;
        seen.add(edge.to);
        queue.push(edge.to);
      }
    }
    return false;
  }

  private segmentFlowFor(segment: ScriptSegment): SegmentFlow {
    const cached = this.segmentFlow.get(segment.entryPoint);
    if (cached) return cached;
    const inside = (index: number | undefined, entry: number): index is number =>
      index !== undefined && index >= entry && index < segment.entryPoint + segment.count;
    const outgoing = new Map<number, ControlFlowEdge[]>();
    for (const edge of this.flow.edges) {
      if (!inside(edge.from, segment.entryPoint)) continue;
      if (edge.kind === "call") {
        if (inside(edge.returnTo, segment.entryPoint)) {
          outgoing.set(edge.from, [
            ...(outgoing.get(edge.from) ?? []),
            { from: edge.from, kind: "next", to: edge.returnTo },
          ]);
        }
        continue;
      }
      if (!["next", "jump", "branch"].includes(edge.kind) || !inside(edge.to, segment.entryPoint)) {
        continue;
      }
      outgoing.set(edge.from, [...(outgoing.get(edge.from) ?? []), edge]);
    }
    const predecessors = new Map<number, number[]>();
    for (const [from, edges] of outgoing) {
      for (const edge of edges) {
        if (edge.to === undefined) continue;
        predecessors.set(edge.to, [...(predecessors.get(edge.to) ?? []), from]);
      }
    }
    const result = { outgoing, predecessors };
    this.segmentFlow.set(segment.entryPoint, result);
    return result;
  }
}

function segmentOwners(script: Script): ReadonlyMap<number, ScriptSegment> {
  const owners = new Map<number, ScriptSegment>();
  for (const segment of script.segments) {
    for (let index = segment.entryPoint; index < segment.entryPoint + segment.count; index += 1) {
      if (!owners.has(index)) owners.set(index, segment);
    }
  }
  return owners;
}

function containsUnknown(path: PathCondition): boolean {
  if (path.kind === "unknown") return true;
  if (path.kind === "atom") return path.condition.kind === "unknown";
  if (path.kind === "not") return containsUnknown(path.value);
  if (path.kind === "all" || path.kind === "any") return path.values.some(containsUnknown);
  return false;
}

function uniqueStrings(values: readonly string[]): string[] {
  return [...new Set(values)];
}
