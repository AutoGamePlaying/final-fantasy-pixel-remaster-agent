/**
 * Main-story requirements for a chapter ending. Explicit positive ScenarioFlag prerequisites are
 * followed first. When a story event has no such prerequisite, the previous usable writer in the
 * same ScenarioFlag sequence is the predecessor: several FF5 scenes are ordered by the story
 * itself, not by a Branch instruction (for example flag 16 does not read flag 14). Repeated
 * trigger cells and alternative usable writers stay in one requirement group; uncertain chains
 * produce issues instead of mandatory events.
 */

import { evaluatePath, flagKey, type FlagState } from "./conditions.ts";
import { allConditions, negate, type PathCondition } from "./cfg.ts";
import type { EventNode, FlagGraph } from "./graph.ts";

export interface StoryEventSelector {
  readonly mapId: number;
  readonly file: string;
  readonly entityId: number;
}

export interface RequiredStoryEvent {
  readonly flag: string;
  readonly index: number;
  /** Alternative objects that set the same story flag; any one can satisfy this requirement. */
  readonly nodes: readonly EventNode[];
  /** Planned dependent events that necessarily trigger this explicit prerequisite on their route. */
  readonly automaticBefore: readonly EventNode[];
}

export interface RequiredStoryEvents {
  readonly events: readonly RequiredStoryEvent[];
  /** Places where the graph cannot decide a unique chain; callers must not turn these into passes. */
  readonly issues: readonly string[];
}

interface FlagRequirement {
  readonly flag: string;
  readonly index: number;
}

function zeroFlags(flags: FlagState): FlagState {
  return new Proxy(flags, {
    get(target, property, receiver) {
      if (typeof property === "string" && !(property in target)) return 0;
      return Reflect.get(target, property, receiver) as number;
    },
  });
}

export function flagGraphNodes(
  graph: FlagGraph,
  selector: StoryEventSelector,
): readonly EventNode[] {
  const layer = selector.file.endsWith(".json") ? selector.file.slice(0, -5) : selector.file;
  return graph.nodes.filter(
    (node) =>
      node.mapId === selector.mapId && node.entityId === selector.entityId && node.layer === layer,
  );
}

function storyFlag(flag: string): boolean {
  return /^ScenarioFlag\d+$/u.test(flag);
}

function nodeStoryFlags(node: EventNode): FlagRequirement[] {
  const found = new Map<string, FlagRequirement>();
  for (const write of node.writes) {
    if (!write.value || !storyFlag(write.flag)) continue;
    found.set(flagKey(write.flag, write.index), { flag: write.flag, index: write.index });
  }
  return [...found.values()].sort((left, right) => left.index - right.index);
}

function positiveFlagRequirement(path: PathCondition): FlagRequirement | null {
  if (path.kind !== "atom" && path.kind !== "not") return null;
  const atomPath = path.kind === "not" ? path.value : path;
  if (atomPath.kind !== "atom" || atomPath.condition.kind !== "comparison") return null;
  const condition = atomPath.condition;
  const wantedValue = path.kind === "atom" ? 1 : 0;
  if (
    (condition.operator !== "=" && condition.operator !== "＝") ||
    condition.left.kind !== "state" ||
    condition.left.stateKind !== "flag" ||
    !storyFlag(condition.left.name) ||
    condition.right.kind !== "immediate" ||
    condition.right.value !== wantedValue
  ) {
    return null;
  }
  return { flag: condition.left.name, index: condition.left.index };
}

function requirements(path: PathCondition, flags: FlagState, issues: string[]): FlagRequirement[] {
  if (evaluatePath(path, flags) === "true") return [];
  switch (path.kind) {
    case "always":
      return [];
    case "unknown":
      issues.push(`触发条件无法解析：${path.reason}`);
      return [];
    case "not": {
      const requirement = positiveFlagRequirement(path);
      return requirement === null ? [] : [requirement];
    }
    case "atom": {
      const requirement = positiveFlagRequirement(path);
      return requirement === null ? [] : [requirement];
    }
    case "all":
      return path.values.flatMap((value) => requirements(value, flags, issues));
    case "any": {
      const possible = path.values.filter((value) => evaluatePath(value, flags) !== "false");
      if (possible.length === 1) {
        const only = possible[0];
        return only === undefined ? [] : requirements(only, flags, issues);
      }
      issues.push(
        possible.length === 0
          ? "触发条件的所有可选分支都与当前起始旗标矛盾"
          : "触发条件有多个可选分支，不能唯一确定前置剧情",
      );
      return [];
    }
  }
}

interface ProducerCandidate {
  readonly node: EventNode;
  readonly path: PathCondition;
}

interface ProducerGroup {
  readonly flag: string;
  readonly index: number;
  readonly candidates: readonly ProducerCandidate[];
}

function producerGroups(graph: FlagGraph): ReadonlyMap<string, ProducerGroup> {
  const groups = new Map<
    string,
    { requirement: FlagRequirement; candidates: ProducerCandidate[] }
  >();
  for (const node of graph.nodes) {
    for (const write of node.writes) {
      if (!write.value || !storyFlag(write.flag)) continue;
      const requirement = { flag: write.flag, index: write.index };
      const key = flagKey(write.flag, write.index);
      const group = groups.get(key) ?? { requirement, candidates: [] };
      group.candidates.push({ node, path: allConditions([node.availability, write.path]) });
      groups.set(key, group);
    }
  }
  return new Map(
    [...groups].map(([key, group]) => [
      key,
      { ...group.requirement, candidates: group.candidates },
    ]),
  );
}

function predecessor(
  producers: ReadonlyMap<string, ProducerGroup>,
  current: FlagRequirement,
): ProducerGroup | null {
  let previous: ProducerGroup | null = null;
  for (const candidate of producers.values()) {
    if (candidate.flag !== current.flag || candidate.index >= current.index) continue;
    if (previous === null || candidate.index > previous.index) previous = candidate;
  }
  return previous;
}

interface CandidateAnalysis {
  readonly nodes: readonly EventNode[];
  readonly prerequisites: readonly FlagRequirement[];
  readonly certain: boolean;
}

function blockedByInitialFlags(path: PathCondition, flags: FlagState): boolean {
  if (evaluatePath(path, flags) !== "false") return false;
  if (path.kind === "atom" || path.kind === "not") {
    return positiveFlagRequirement(path) === null;
  }
  if (path.kind === "all") return path.values.some((value) => blockedByInitialFlags(value, flags));
  if (path.kind === "any") return path.values.every((value) => blockedByInitialFlags(value, flags));
  return true;
}

function needsUnconfirmedResource(candidate: ProducerCandidate, flags: FlagState): boolean {
  return candidate.node.effects.some((entry) => {
    const effect = entry.effect;
    const consumesItem = effect.kind === "item" && effect.operation === "use";
    const removesMember =
      effect.kind === "sys-call" &&
      effect.meaning.kind === "party" &&
      effect.meaning.operation === "leave";
    if (!consumesItem && !removesMember) return false;
    const pathWithoutEffect = allConditions([candidate.path, negate(entry.path)]);
    return evaluatePath(pathWithoutEffect, flags) === "false";
  });
}

function samePrerequisites(
  left: readonly FlagRequirement[],
  right: readonly FlagRequirement[],
): boolean {
  const keys = (values: readonly FlagRequirement[]) =>
    values.map((value) => flagKey(value.flag, value.index)).sort();
  return JSON.stringify(keys(left)) === JSON.stringify(keys(right));
}

function analyzeCandidates(
  group: ProducerGroup,
  flags: FlagState,
  issues: string[],
  keepAll: boolean,
  endNodeId: string,
): CandidateAnalysis {
  const candidates = keepAll
    ? group.candidates
    : group.candidates.filter(
        (candidate) =>
          !blockedByInitialFlags(candidate.path, flags) &&
          !needsUnconfirmedResource(candidate, flags),
      );
  const key = flagKey(group.flag, group.index);
  if (candidates.length === 0) {
    issues.push(`${key} 的置位者都与本章起始状态矛盾，或置位路径需要无法确认的道具、队员`);
    return { nodes: [], prerequisites: [], certain: false };
  }
  const nodes = [
    ...new Map(candidates.map((candidate) => [candidate.node.id, candidate.node])).values(),
  ];
  const endCandidates = keepAll
    ? candidates.filter((candidate) => candidate.node.id === endNodeId)
    : [];
  const ready = candidates.filter((candidate) => evaluatePath(candidate.path, flags) === "true");
  const prerequisiteCandidates =
    endCandidates.length > 0 ? endCandidates : ready.length > 0 ? ready : candidates;
  const prerequisites: FlagRequirement[][] = [];
  let certain = true;
  for (const candidate of prerequisiteCandidates) {
    const issueCount = issues.length;
    const found = requirements(candidate.node.availability, flags, issues);
    if (issues.length !== issueCount) certain = false;
    prerequisites.push(found);
  }
  const first = prerequisites[0] ?? [];
  if (prerequisites.some((found) => !samePrerequisites(first, found))) {
    issues.push(`${key} 有多个可达置位者，但它们的前置剧情不唯一`);
    certain = false;
  }
  return { nodes, prerequisites: first, certain };
}

function addParent(parents: Map<string, EventNode[]>, key: string, node: EventNode): void {
  const existing = parents.get(key) ?? [];
  if (existing.some((parent) => parent.id === node.id)) return;
  parents.set(key, [...existing, node]);
}

/**
 * Return one group per required story flag. `end` itself is always required, even when its
 * one-shot availability is already true in the starting state. A producer whose flag was already
 * set before the chapter is the recursion boundary. Every write path is an alternative candidate;
 * only candidates compatible with the chapter start contribute prerequisites. The adjacent-flag
 * fallback stops with an issue when no unique, usable candidate chain can be established.
 */
export function requiredStoryEvents(
  graph: FlagGraph,
  end: EventNode,
  initialFlags: FlagState = {},
): RequiredStoryEvents {
  const flags = zeroFlags(initialFlags);
  const producers = producerGroups(graph);
  const issues: string[] = [];
  const required = new Map<string, RequiredStoryEvent>();
  const visited = new Set<string>();
  const queue = nodeStoryFlags(end);
  const parents = new Map<string, EventNode[]>();
  const endFlags = new Set(queue.map((entry) => flagKey(entry.flag, entry.index)));
  const minimum = new Map<string, number>();
  for (const producer of producers.values()) {
    if (producer.index === 0) continue;
    minimum.set(
      producer.flag,
      Math.min(minimum.get(producer.flag) ?? producer.index, producer.index),
    );
  }

  while (queue.length > 0) {
    const wanted = queue.shift();
    if (wanted === undefined) break;
    const key = flagKey(wanted.flag, wanted.index);
    if (visited.has(key)) continue;
    visited.add(key);
    const group = producers.get(key);
    if (group === undefined) {
      issues.push(`没有事件会设置 ${key}`);
      continue;
    }
    if (!endFlags.has(key) && flags[key] === 1) continue;
    const analysis = analyzeCandidates(group, flags, issues, endFlags.has(key), end.id);
    if (analysis.nodes.length === 0) continue;
    required.set(key, {
      flag: group.flag,
      index: group.index,
      nodes: analysis.nodes,
      automaticBefore: parents.get(key) ?? [],
    });
    if (!analysis.certain) continue;
    for (const prerequisite of analysis.prerequisites) {
      const prerequisiteKey = flagKey(prerequisite.flag, prerequisite.index);
      for (const node of analysis.nodes) addParent(parents, prerequisiteKey, node);
      queue.push(prerequisite);
    }
    if (analysis.prerequisites.length > 0 || wanted.index === minimum.get(wanted.flag)) continue;
    const previous = predecessor(producers, wanted);
    if (previous !== null && previous.index !== minimum.get(wanted.flag)) {
      queue.push({ flag: previous.flag, index: previous.index });
    }
  }
  return {
    events: [...required.values()].sort(
      (left, right) => left.flag.localeCompare(right.flag) || left.index - right.index,
    ),
    issues: [...new Set(issues)],
  };
}
