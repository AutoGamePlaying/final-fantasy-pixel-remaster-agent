/**
 * Doors opened by an NPC script (task 107, live FF5 map 31 Beginner's Hall counter).
 * Exported `map.doors` already pairs each hidden solid (`object_type 5`) with the script that
 * hides it, leaving `switch: null` when the script belongs to an NPC rather than an event trigger.
 * This module matches each `switch === null` door link to the unique same-map NPC with that
 * `scriptId`, then walks the script CFG from its main entry to determine whether hiding the door
 * happens without a choice (`choiceIndex: null`) or on one unique `MessageSelection` branch after
 * a single `Select`. Ambiguous or unanalyzable scripts are excluded rather than guessed.
 */

import { readdir, readFile } from "node:fs/promises";
import { basename, join } from "node:path";
import { isMissingFile, isRecord } from "../../shared/index.ts";
import type { CellTuple, GameMapFile, MapDoorSwitch, Npc } from "../export/index.ts";
import { resolveMapScript } from "./bindings.ts";
import {
  ALWAYS,
  allConditions,
  buildControlFlow,
  type Condition,
  type ControlFlowEdge,
  type PathCondition,
  type ValueOperand,
} from "./cfg.ts";
import type { ScriptFile, ScriptFileIndex } from "./files.ts";
import { integerOperand, mainEntryPoint, stringOperand, type Script } from "./ir.ts";
import { parsePuppetProgram } from "./puppets.ts";

export interface DoorOpenerFlag {
  readonly flag: string;
  readonly index: number;
}

export interface NpcDoorOpener {
  readonly mapId: number;
  readonly door: {
    readonly entityId: number;
    readonly cell: CellTuple;
    readonly name: string;
  };
  readonly npc: {
    readonly entityId: number;
    readonly cell: CellTuple;
    readonly name: string;
    readonly file: string;
    /** `accept_action_direction` from the map export, when present. */
    readonly acceptActionDirection?: number | null;
  };
  readonly scriptId: number;
  readonly scriptName: string;
  /** Zero-based `MessageSelection` index that hides the door; null means talking opens it. */
  readonly choiceIndex: number | null;
  /** Expected option count from the script's `Select` instruction; null when `choiceIndex` is null. */
  readonly choiceCount: number | null;
  /** Flags set via `SetFlag` along the door-opening path. */
  readonly setsFlags: readonly DoorOpenerFlag[];
}

export interface NpcDoorScriptAnalysis {
  readonly choiceIndex: number | null;
  readonly choiceCount: number | null;
  readonly setsFlags: readonly DoorOpenerFlag[];
}

interface SelectSite {
  readonly instructionIndex: number;
  readonly optionCount: number;
}

interface HideSite {
  readonly selects: readonly SelectSite[];
  readonly selectionPath: PathCondition;
}

interface FlagSite {
  readonly flag: string;
  readonly index: number;
  readonly selects: readonly SelectSite[];
  readonly selectionPath: PathCondition;
}

type SelectionTruth = "true" | "false" | "unknown";

const MAX_TRAVERSAL_STATES = 4096;

/** Option count for a `Select` instruction: 0 or omitted is the engine's 2-option yes/no prompt. */
function selectOptionCount(mode: number | undefined): number | null {
  if (mode === undefined || mode === 0) return 2;
  if (Number.isInteger(mode) && mode >= 2) return mode;
  return null;
}

function groupEdges(
  edges: readonly ControlFlowEdge[],
): ReadonlyMap<number, readonly ControlFlowEdge[]> {
  const groups = new Map<number, ControlFlowEdge[]>();
  for (const edge of edges) {
    const list = groups.get(edge.from) ?? [];
    list.push(edge);
    groups.set(edge.from, list);
  }
  return groups;
}

function containsUnknownCondition(path: PathCondition): boolean {
  switch (path.kind) {
    case "always":
      return false;
    case "unknown":
      return true;
    case "atom":
      return path.condition.kind === "unknown";
    case "not":
      return containsUnknownCondition(path.value);
    case "all":
    case "any":
      return path.values.some(containsUnknownCondition);
  }
}

function referencesSelectionOperand(operand: ValueOperand): boolean {
  return operand.kind === "state" && operand.stateKind === "selection";
}

function referencesSelection(path: PathCondition): boolean {
  switch (path.kind) {
    case "always":
    case "unknown":
      return false;
    case "atom":
      return (
        path.condition.kind === "comparison" &&
        (referencesSelectionOperand(path.condition.left) ||
          referencesSelectionOperand(path.condition.right))
      );
    case "not":
      return referencesSelection(path.value);
    case "all":
    case "any":
      return path.values.some(referencesSelection);
  }
}

function projectSelectionEdge(condition: PathCondition | undefined): PathCondition | null {
  if (condition === undefined || condition.kind === "always") return null;
  if (containsUnknownCondition(condition)) {
    return { kind: "unknown", reason: "分支条件无法完整解析" };
  }
  return referencesSelection(condition) ? condition : null;
}

function compareValues(left: number, operator: string, right: number): boolean | null {
  switch (operator) {
    case "＝":
    case "=":
      return left === right;
    case "≠":
    case "!=":
      return left !== right;
    case "＜":
    case "<":
      return left < right;
    case "＞":
    case ">":
      return left > right;
    case "≤":
    case "<=":
      return left <= right;
    case "≥":
    case ">=":
      return left >= right;
    default:
      return null;
  }
}

function selectionAtomCheck(
  condition: Condition,
  optionCount: number,
): { readonly valid: boolean; readonly evalFor: (selection: number) => SelectionTruth } {
  if (condition.kind !== "comparison") {
    return { valid: true, evalFor: () => "unknown" };
  }
  const leftIsSel = referencesSelectionOperand(condition.left);
  const rightIsSel = referencesSelectionOperand(condition.right);
  if (!leftIsSel && !rightIsSel) {
    return { valid: true, evalFor: () => "unknown" };
  }
  if (leftIsSel && rightIsSel) {
    return { valid: false, evalFor: () => "unknown" };
  }
  const other = leftIsSel ? condition.right : condition.left;
  if (other.kind !== "immediate" || !Number.isInteger(other.value)) {
    return { valid: false, evalFor: () => "unknown" };
  }
  if (other.value < 0 || other.value >= optionCount) {
    return { valid: false, evalFor: () => "unknown" };
  }
  const testSample = compareValues(0, condition.operator, other.value);
  if (testSample === null) {
    return { valid: false, evalFor: () => "unknown" };
  }
  return {
    valid: true,
    evalFor: (selection: number): SelectionTruth => {
      const left = leftIsSel ? selection : other.value;
      const right = leftIsSel ? other.value : selection;
      const result = compareValues(left, condition.operator, right);
      if (result === null) return "unknown";
      return result ? "true" : "false";
    },
  };
}

function selectionPathValid(path: PathCondition, optionCount: number): boolean {
  switch (path.kind) {
    case "always":
      return true;
    case "unknown":
      return false;
    case "atom":
      return selectionAtomCheck(path.condition, optionCount).valid;
    case "not":
      return selectionPathValid(path.value, optionCount);
    case "all":
    case "any":
      return path.values.every((entry) => selectionPathValid(entry, optionCount));
  }
}

function evaluateSelectionPath(
  path: PathCondition,
  selection: number,
  optionCount: number,
): SelectionTruth {
  switch (path.kind) {
    case "always":
      return "true";
    case "unknown":
      return "unknown";
    case "atom":
      return selectionAtomCheck(path.condition, optionCount).evalFor(selection);
    case "not": {
      const inner = evaluateSelectionPath(path.value, selection, optionCount);
      return inner === "true" ? "false" : inner === "false" ? "true" : "unknown";
    }
    case "all": {
      let unknown = false;
      for (const entry of path.values) {
        const value = evaluateSelectionPath(entry, selection, optionCount);
        if (value === "false") return "false";
        if (value === "unknown") unknown = true;
      }
      return unknown ? "unknown" : "true";
    }
    case "any": {
      let unknown = false;
      for (const entry of path.values) {
        const value = evaluateSelectionPath(entry, selection, optionCount);
        if (value === "true") return "true";
        if (value === "unknown") unknown = true;
      }
      return unknown ? "unknown" : "false";
    }
  }
}

function puppetHidesDoor(
  script: Script,
  entityId: number | undefined,
  entryPoint: number | undefined,
  doorEntityId: number,
): "hides" | "other" | "invalid" {
  if (entityId !== doorEntityId) return "other";
  if (entryPoint === undefined) return "invalid";
  const program = parsePuppetProgram(script, entryPoint);
  if (program.issue !== null) return "invalid";
  const visibility = program.moves.filter((move) => move.kind === "visibility");
  const last = visibility[visibility.length - 1];
  return last !== undefined && !last.visible ? "hides" : "other";
}

function uniqueFlags(flags: readonly DoorOpenerFlag[]): DoorOpenerFlag[] {
  const seen = new Set<string>();
  const out: DoorOpenerFlag[] = [];
  for (const item of flags) {
    const key = `${item.flag}[${item.index}]`;
    if (seen.has(key)) continue;
    seen.add(key);
    out.push(item);
  }
  return out;
}

/**
 * Analyze one NPC script to see how it hides `doorEntityId`. Returns null when the script does
 * not hide the door, hides it on multiple choice branches, or cannot be analyzed safely.
 */
export function analyzeNpcDoorScript(
  script: Script,
  doorEntityId: number,
): NpcDoorScriptAnalysis | null {
  const flow = buildControlFlow(script);
  const edges = groupEdges(flow.edges);
  const flowIssueSites = new Set(flow.issues.map((issue) => issue.instructionIndex));
  const hideSites: HideSite[] = [];
  const flagSites: FlagSite[] = [];
  const memo = new Map<string, boolean>();
  const active = new Set<string>();
  const state = { visitedStates: 0, unanalyzable: false };

  const explore = (
    index: number,
    returns: readonly number[],
    selects: readonly SelectSite[],
    selectionPath: PathCondition,
    hidBefore: boolean,
  ): boolean => {
    if (state.unanalyzable) return false;
    state.visitedStates += 1;
    if (state.visitedStates > MAX_TRAVERSAL_STATES) {
      state.unanalyzable = true;
      return false;
    }
    const activeKey = `${index}:${returns.join(",")}`;
    if (active.has(activeKey)) {
      state.unanalyzable = true;
      return false;
    }
    const selectsKey = selects
      .map((site) => `${site.instructionIndex}/${site.optionCount}`)
      .join(",");
    const memoKey = `${activeKey}|${selectsKey}|${JSON.stringify(selectionPath)}|${hidBefore ? 1 : 0}`;
    const cached = memo.get(memoKey);
    if (cached !== undefined) return cached;

    const instruction = script.instructions[index];
    if (instruction === undefined || flowIssueSites.has(index)) {
      state.unanalyzable = true;
      return false;
    }

    let nextSelects = selects;
    if (instruction.mnemonic === "Select") {
      const optionCount = selectOptionCount(integerOperand(instruction, 0));
      if (optionCount === null) {
        state.unanalyzable = true;
        return false;
      }
      nextSelects = [...selects, { instructionIndex: index, optionCount }];
    }

    let hidNow = false;
    if (instruction.mnemonic === "SetPuppet") {
      const verdict = puppetHidesDoor(
        script,
        integerOperand(instruction, 1),
        integerOperand(instruction, 2),
        doorEntityId,
      );
      if (verdict === "invalid") {
        state.unanalyzable = true;
        return false;
      }
      if (verdict === "hides") {
        hidNow = true;
        hideSites.push({ selects: nextSelects, selectionPath });
      }
    }

    active.add(activeKey);
    let hidAfter = false;
    for (const edge of edges.get(index) ?? []) {
      if (edge.kind === "unknown") {
        state.unanalyzable = true;
        break;
      }
      if (edge.kind === "return") {
        const returnIndex = returns[returns.length - 1];
        if (
          returnIndex !== undefined &&
          explore(
            returnIndex,
            returns.slice(0, -1),
            nextSelects,
            selectionPath,
            hidBefore || hidNow,
          )
        ) {
          hidAfter = true;
        }
        continue;
      }
      if (
        edge.to === undefined ||
        (edge.kind !== "next" &&
          edge.kind !== "jump" &&
          edge.kind !== "branch" &&
          edge.kind !== "call")
      ) {
        continue;
      }
      const projected = projectSelectionEdge(edge.condition);
      const nextPath =
        projected === null ? selectionPath : allConditions([selectionPath, projected]);
      const nextReturns =
        edge.kind === "call" && edge.returnTo !== undefined ? [...returns, edge.returnTo] : returns;
      if (explore(edge.to, nextReturns, nextSelects, nextPath, hidBefore || hidNow)) {
        hidAfter = true;
      }
    }
    active.delete(activeKey);

    const reachesHide = hidNow || hidAfter;
    const onOpeningPath = hidBefore || reachesHide;
    if (!state.unanalyzable && onOpeningPath && instruction.mnemonic === "SetFlag") {
      const flag = stringOperand(instruction, 0);
      const flagIndex = integerOperand(instruction, 0);
      if (flag !== undefined && flagIndex !== undefined && /flag/i.test(flag)) {
        flagSites.push({
          flag,
          index: flagIndex,
          selects: nextSelects,
          selectionPath,
        });
      }
    }

    memo.set(memoKey, reachesHide);
    return reachesHide;
  };

  explore(mainEntryPoint(script), [], [], ALWAYS, false);
  if (state.unanalyzable || hideSites.length === 0) return null;

  // Every hiding site must agree on whether it passed through no Select or the exact same Select.
  if (hideSites.every((site) => site.selects.length === 0)) {
    if (
      hideSites.some(
        (site) =>
          containsUnknownCondition(site.selectionPath) || referencesSelection(site.selectionPath),
      )
    ) {
      return null;
    }
    const flags = uniqueFlags(
      flagSites
        .filter((site) => site.selects.length === 0)
        .map((site) => ({ flag: site.flag, index: site.index })),
    );
    return { choiceIndex: null, choiceCount: null, setsFlags: flags };
  }

  if (!hideSites.every((site) => site.selects.length === 1)) return null;
  const selectIds = new Set(hideSites.map((site) => site.selects[0]?.instructionIndex));
  if (selectIds.size !== 1) return null;
  const select = hideSites[0]?.selects[0];
  if (select === undefined) return null;

  for (const site of hideSites) {
    if (!selectionPathValid(site.selectionPath, select.optionCount)) return null;
  }

  const matchingChoices: number[] = [];
  for (let option = 0; option < select.optionCount; option += 1) {
    const allowed = hideSites.some(
      (site) => evaluateSelectionPath(site.selectionPath, option, select.optionCount) !== "false",
    );
    if (allowed) matchingChoices.push(option);
  }
  if (matchingChoices.length !== 1) return null;
  const choiceIndex = matchingChoices[0];
  if (choiceIndex === undefined) return null;

  const flags = uniqueFlags(
    flagSites
      .filter(
        (site) =>
          site.selects.length === 1 &&
          site.selects[0]?.instructionIndex === select.instructionIndex &&
          selectionPathValid(site.selectionPath, select.optionCount) &&
          evaluateSelectionPath(site.selectionPath, choiceIndex, select.optionCount) !== "false",
      )
      .map((site) => ({ flag: site.flag, index: site.index })),
  );

  return {
    choiceIndex,
    choiceCount: select.optionCount,
    setsFlags: flags,
  };
}

interface CandidateDoorLink {
  readonly map: GameMapFile;
  readonly link: MapDoorSwitch;
  readonly npc: Npc & { readonly entityId: number };
}

function candidateDoorLinks(maps: readonly GameMapFile[]): CandidateDoorLink[] {
  const found: CandidateDoorLink[] = [];
  for (const map of maps) {
    for (const link of map.doors ?? []) {
      if (link.switch !== null) continue;
      if (link.scriptId <= 0 || link.door.entityId === null) continue;
      const npcs = map.npcs.filter((npc) => npc.scriptId === link.scriptId);
      if (npcs.length !== 1) continue;
      const npc = npcs[0];
      if (npc === undefined || npc.entityId === null) continue;
      found.push({ map, link, npc: { ...npc, entityId: npc.entityId } });
    }
  }
  return found;
}

/**
 * Find every `switch === null` door link opened by a unique same-map NPC script, along with the
 * choice option index (or `null` when dialog alone opens it) and the flags set on that branch.
 */
export function npcDoorOpeners(
  maps: readonly GameMapFile[],
  scripts: ScriptFileIndex,
): readonly NpcDoorOpener[] {
  const candidates = candidateDoorLinks(maps);
  if (candidates.length === 0) return [];
  const openers: NpcDoorOpener[] = [];
  const seen = new Set<string>();
  for (const { map, link, npc } of candidates) {
    if (link.door.entityId === null) continue;
    const resolved = resolveMapScript(scripts, map, link.scriptName);
    if (!("script" in resolved)) continue;
    const analysis = analyzeNpcDoorScript(resolved.script, link.door.entityId);
    if (analysis === null) continue;
    const key = `${map.id}:${link.door.entityId}:${npc.entityId}:${link.scriptId}`;
    if (seen.has(key)) continue;
    seen.add(key);
    openers.push({
      mapId: map.id,
      door: {
        entityId: link.door.entityId,
        cell: link.door.cell,
        name: link.door.name,
      },
      npc: {
        entityId: npc.entityId,
        cell: npc.cell,
        name: npc.name,
        file: npc.file,
        ...(npc.acceptActionDirection === undefined
          ? {}
          : { acceptActionDirection: npc.acceptActionDirection }),
      },
      scriptId: link.scriptId,
      scriptName: link.scriptName,
      choiceIndex: analysis.choiceIndex,
      choiceCount: analysis.choiceCount,
      setsFlags: analysis.setsFlags,
    });
  }
  return openers;
}

function decodeBase64(value: string): string | null {
  const compact = value.replace(/\s/g, "");
  if (
    compact.length % 4 !== 0 ||
    !/^(?:[A-Za-z0-9+/]{4})*(?:[A-Za-z0-9+/]{2}==|[A-Za-z0-9+/]{3}=)?$/.test(compact)
  ) {
    return null;
  }
  return Buffer.from(compact, "base64").toString("utf8");
}

function scriptNameOf(value: unknown, fallback: string): string {
  if (isRecord(value) && typeof value.Name === "string" && value.Name !== "") return value.Name;
  return fallback;
}

async function readOptionalJson(path: string, signal: AbortSignal | undefined): Promise<unknown> {
  let body: string;
  try {
    body = await readFile(path, { encoding: "utf8", signal });
  } catch (error) {
    signal?.throwIfAborted();
    if (isMissingFile(error)) return null;
    throw new Error(
      `读取门脚本文件 ${path} 失败：${error instanceof Error ? error.message : String(error)}`,
      { cause: error },
    );
  }
  try {
    return JSON.parse(body) as unknown;
  } catch (error) {
    throw new Error(
      `解析门脚本文件 ${path} 失败：${error instanceof Error ? error.message : String(error)}`,
      { cause: error },
    );
  }
}

async function readMapScriptFiles(
  filesRoot: string,
  map: Pick<GameMapFile, "name" | "packageName">,
  signal: AbortSignal | undefined,
): Promise<ScriptFile[]> {
  signal?.throwIfAborted();
  const files: ScriptFile[] = [];
  const mapDir = join(filesRoot, "Res", "Map", map.packageName, map.name);
  try {
    const entries = await readdir(mapDir, { withFileTypes: true });
    for (const entry of entries) {
      if (!entry.isFile() || !entry.name.startsWith("sc_") || !entry.name.endsWith(".json")) {
        continue;
      }
      const value = await readOptionalJson(join(mapDir, entry.name), signal);
      if (value === null) continue;
      const base = basename(entry.name, ".json");
      const name = scriptNameOf(value, base);
      files.push({
        name,
        aliases: [...new Set([base, name])],
        source: "disk",
        location: `Res/Map/${map.packageName}/${map.name}/${entry.name}`,
        value,
      });
    }
  } catch (error) {
    signal?.throwIfAborted();
    if (!isMissingFile(error)) {
      throw new Error(
        `读取地图脚本目录 ${mapDir} 失败：${error instanceof Error ? error.message : String(error)}`,
        { cause: error },
      );
    }
  }

  const pkgPath = join(filesRoot, "Res", "Map", map.packageName, "package.json");
  const pkgValue = await readOptionalJson(pkgPath, signal);
  if (isRecord(pkgValue) && Array.isArray(pkgValue.map)) {
    for (const [mapIndex, mapEntry] of pkgValue.map.entries()) {
      if (!isRecord(mapEntry) || mapEntry.name !== map.name || !Array.isArray(mapEntry.script)) {
        continue;
      }
      for (const [scriptIndex, script] of mapEntry.script.entries()) {
        if (!isRecord(script) || typeof script.inline !== "string" || script.inline === "") {
          continue;
        }
        const decoded = decodeBase64(script.inline);
        if (decoded === null) continue;
        let parsed: unknown;
        try {
          parsed = JSON.parse(decoded) as unknown;
        } catch {
          continue;
        }
        const base =
          typeof script.name === "string" && script.name !== ""
            ? script.name
            : `inline_${mapIndex}_${scriptIndex}`;
        const name = scriptNameOf(parsed, base);
        files.push({
          name,
          aliases: [...new Set([base, name])],
          source: "inline",
          location: `Res/Map/${map.packageName}/package.json:${map.name}:${base}`,
          value: parsed,
        });
      }
    }
  }
  return files;
}

function indexScriptFiles(files: readonly ScriptFile[]): ScriptFileIndex {
  const ordered = [...files].sort((left, right) => left.location.localeCompare(right.location));
  const byName = new Map<string, ScriptFile[]>();
  for (const file of ordered) {
    for (const alias of file.aliases) {
      const key = alias.toLowerCase();
      const group = byName.get(key) ?? [];
      if (!group.some((candidate) => candidate.location === file.location)) group.push(file);
      byName.set(key, group);
    }
  }
  return { files: ordered, byName };
}

/**
 * Load only the map scripts needed to resolve NPC-opened doors during `loadGameData`, avoiding
 * parsing every script in the title when only a few maps have `switch === null` NPC door links.
 */
export async function loadNpcDoorOpenersForMaps(
  maps: readonly GameMapFile[],
  filesRoot: string,
  signal?: AbortSignal,
): Promise<readonly NpcDoorOpener[]> {
  const candidates = candidateDoorLinks(maps);
  if (candidates.length === 0) return [];
  const candidateMaps = new Map<number, GameMapFile>();
  for (const candidate of candidates) {
    if (!candidateMaps.has(candidate.map.id)) candidateMaps.set(candidate.map.id, candidate.map);
  }
  const perMap = await Promise.all(
    [...candidateMaps.values()].map((map) => readMapScriptFiles(filesRoot, map, signal)),
  );
  const index = indexScriptFiles(perMap.flat());
  return npcDoorOpeners([...candidateMaps.values()], index);
}
