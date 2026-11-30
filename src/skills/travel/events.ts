/**
 * Attribute an off-plan story stop or unexpected map change to the event(s) on the cell where
 * walking stopped. 11-24: map 191 (32,35) carries four events with different flag conditions;
 * the old code reported the first row (`sc_e_0008`) even though its `ScenarioFlag1[7]=0` no
 * longer held on the live game, sending the model to the wrong event.
 *
 * Availability comes from the live `scenarioflags`, never from the conditions alone. A
 * condition with an unreadable part ranks after a definitely-true one, and every remaining
 * candidate is listed. A condition that is definitely false is dropped.
 *
 * Dialogue/choice text is not used to narrow the candidates: `NavigateResult` carries choice
 * option labels only, while `data/script` summarizes `Msg` as a message key and `Select` as a
 * mode/default choice without the text, and `GameData` does not load the message tables. There
 * is no script text to compare against yet.
 */

import {
  allConditions,
  conditionOfEntity,
  evaluatePath,
  type FlagState,
  type MapEvent,
  type PathCondition,
} from "../../data/index.ts";

export interface CellEventCandidate {
  readonly event: MapEvent;
  /** `true` is a definite match; `unknown` means part of its condition could not be read. */
  readonly truth: "true" | "unknown";
}

export interface CellEventAttribution {
  readonly candidates: readonly CellEventCandidate[];
  /** How many events were dropped because their conditions definitely do not hold. */
  readonly excluded: number;
  /** The sentence after the cell, e.g. `触发了事件 X（…）`; null when none can hold. */
  readonly text: string | null;
}

/**
 * Pick the events on one cell that may have fired. `flags` is the live `ScenarioFlags.flags`
 * table, or null when `scenarioflags` could not be read; null keeps conditional events as
 * unknown instead of treating them as false.
 */
export function attributeCellEvents(
  events: readonly MapEvent[],
  flags: FlagState | null,
): CellEventAttribution {
  const state = flags ?? {};
  const candidates: { readonly event: MapEvent; readonly truth: "true" | "unknown" }[] = [];
  let excluded = 0;
  for (const event of events) {
    const truth = evaluatePath(conditionOfEvent(event), state);
    if (truth === "false") {
      excluded += 1;
      continue;
    }
    candidates.push({ event, truth });
  }
  const ordered = [
    ...candidates.filter((candidate) => candidate.truth === "true"),
    ...candidates.filter((candidate) => candidate.truth === "unknown"),
  ];
  return { candidates: ordered, excluded, text: textOf(ordered) };
}

function conditionOfEvent(event: MapEvent): PathCondition {
  if (event.condition === null) {
    return { kind: "unknown", reason: "事件条件读不出" };
  }
  return allConditions(event.condition.map(conditionOfEntity));
}

function textOf(candidates: readonly CellEventCandidate[]): string | null {
  const first = candidates[0];
  if (first === undefined) return null;
  if (candidates.length === 1) {
    return first.truth === "true" ? `触发了事件 ${labelOf(first)}` : `可能是事件 ${labelOf(first)}`;
  }
  const allTrue = candidates.every((candidate) => candidate.truth === "true");
  const head = allTrue
    ? `有 ${candidates.length} 个事件条件都成立`
    : `有 ${candidates.length} 个候选事件`;
  return `${head}：${candidates.map(labelOf).join("；")}`;
}

function labelOf(candidate: CellEventCandidate): string {
  const unknown = candidate.truth === "unknown" ? "，条件读不到" : "";
  return `${candidate.event.name}（${candidate.event.file}#${String(candidate.event.entityId)}${unknown}）`;
}
