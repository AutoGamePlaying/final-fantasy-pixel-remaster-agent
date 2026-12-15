/**
 * Parity dump for the `flag-graph` layer (`docs/rust-plan.md` §3): the complete result of
 * `loadFlagGraph`, with every typed `PathCondition` replaced by `{"$path": id}` and a top-level
 * `paths` table mapping SHA-256 ids to shallow condition nodes.
 */

import { createHash } from "node:crypto";
import {
  loadFlagGraph,
  type BoundObject,
  type EventEffect,
  type EventFlagRead,
  type EventFlagWrite,
  type EventNode,
  type FlagGraph,
  type LayerVisibility,
  type MapBinding,
  type PathCondition,
  type PuppetEntityVisibility,
  type PuppetVisibility,
  type ScriptEffect,
} from "../../../data/index.ts";
import { canonicalJson } from "./canonical.ts";

export interface PathRef {
  readonly $path: string;
}

export interface PathConditionTable {
  readonly paths: Map<string, unknown>;
  readonly ref: (path: PathCondition) => PathRef;
}

export interface EncodedFlagGraph {
  readonly paths: Map<string, unknown>;
  readonly nodes: readonly unknown[];
  readonly edges: FlagGraph["edges"];
  readonly bindings: readonly unknown[];
  readonly issues: FlagGraph["issues"];
  readonly layerStats: FlagGraph["layerStats"];
}

/** Memoize path-condition ids by object identity and collect their shallow nodes. */
export function createPathConditionTable(): PathConditionTable {
  const ids = new WeakMap<object, string>();
  const paths = new Map<string, unknown>();

  const ref = (path: PathCondition): PathRef => {
    const cached = ids.get(path);
    if (cached !== undefined) return { $path: cached };
    const shallow = shallowPath(path, ref);
    const id = createHash("sha256")
      .update(canonicalJson(shallow, { compact: true }), "utf8")
      .digest("hex");
    ids.set(path, id);
    if (!paths.has(id)) paths.set(id, shallow);
    return { $path: id };
  };

  return { paths, ref };
}

function shallowPath(path: PathCondition, ref: (path: PathCondition) => PathRef): unknown {
  switch (path.kind) {
    case "always":
      return { kind: "always" };
    case "atom":
      return { kind: "atom", condition: path.condition };
    case "not":
      return { kind: "not", value: ref(path.value) };
    case "all":
    case "any":
      return { kind: path.kind, values: path.values.map((value) => ref(value)) };
    case "unknown":
      return { kind: "unknown", reason: path.reason };
  }
}

function encodeScriptEffect(effect: ScriptEffect, ref: (path: PathCondition) => PathRef): unknown {
  return { ...effect, path: ref(effect.path) };
}

function encodeEventEffect(effect: EventEffect, ref: (path: PathCondition) => PathRef): unknown {
  return {
    ...effect,
    path: ref(effect.path),
    effect: encodeScriptEffect(effect.effect, ref),
  };
}

function encodeWrite(write: EventFlagWrite, ref: (path: PathCondition) => PathRef): unknown {
  return { ...write, path: ref(write.path) };
}

function encodeRead(read: EventFlagRead, ref: (path: PathCondition) => PathRef): unknown {
  return { ...read, path: ref(read.path) };
}

function encodeNode(node: EventNode, ref: (path: PathCondition) => PathRef): unknown {
  return {
    ...node,
    availability: ref(node.availability),
    effects: node.effects.map((effect) => encodeEventEffect(effect, ref)),
    writes: node.writes.map((write) => encodeWrite(write, ref)),
    reads: node.reads.map((read) => encodeRead(read, ref)),
  };
}

function encodeLayer(layer: LayerVisibility, ref: (path: PathCondition) => PathRef): unknown {
  return { ...layer, path: ref(layer.path) };
}

function encodePuppet(puppet: PuppetVisibility, ref: (path: PathCondition) => PathRef): unknown {
  return { ...puppet, path: ref(puppet.path) };
}

function encodeVisibility(
  visibility: PuppetEntityVisibility,
  ref: (path: PathCondition) => PathRef,
): unknown {
  return {
    show: visibility.show.map((path) => ref(path)),
    hide: visibility.hide.map((path) => ref(path)),
  };
}

function encodeObject(object: BoundObject, ref: (path: PathCondition) => PathRef): unknown {
  return { ...object, availability: ref(object.availability) };
}

function encodeBinding(binding: MapBinding, ref: (path: PathCondition) => PathRef): unknown {
  const puppetVisibility = new Map(
    [...binding.puppetVisibility].map(([entityId, visibility]) => [
      entityId,
      encodeVisibility(visibility, ref),
    ]),
  );
  return {
    ...binding,
    mainEffects: binding.mainEffects.map((effect) => encodeScriptEffect(effect, ref)),
    layers: binding.layers.map((layer) => encodeLayer(layer, ref)),
    puppets: binding.puppets.map((puppet) => encodePuppet(puppet, ref)),
    puppetVisibility,
    objects: binding.objects.map((object) => encodeObject(object, ref)),
  };
}

export function encodeFlagGraph(graph: FlagGraph): EncodedFlagGraph {
  const { paths, ref } = createPathConditionTable();
  return {
    paths,
    nodes: graph.nodes.map((node) => encodeNode(node, ref)),
    edges: graph.edges,
    bindings: graph.bindings.map((binding) => encodeBinding(binding, ref)),
    issues: graph.issues,
    layerStats: graph.layerStats,
  };
}

export async function loadFlagGraphLayer(
  game: string,
  env: NodeJS.ProcessEnv = process.env,
): Promise<EncodedFlagGraph> {
  return encodeFlagGraph(await loadFlagGraph(game, env));
}
