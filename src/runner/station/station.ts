/**
 * One station, dispatched to the existing primitives (docs/game-split.md §2.3 all `plan*`
 * ports, §3.5 `runStation`, §4 `runner/station`, §5 task J and §7 items 1, 2, 4, 5, 6, 8).
 * The runner resolves the plan's data reference, walks/travels, calls interact/story/battle/
 * recovery/grind/shop, and returns a discriminated result. It never matches names, never parses
 * Chinese skill text for control flow and never calls a model.
 */

import {
  mapById,
  monstersByBookId,
  type EventNode,
  type GameData,
  type TriggerMode,
} from "../../data/index.ts";
import { createGameClient, type GameIO } from "../../io/index.ts";
import {
  chooseOption,
  grind,
  healParty,
  ensureEntryTransport,
  interactAt,
  readPosition,
  restAt,
  usePoint,
  type BattleHooks,
  type BattleStepResult,
  type EvidenceEffect,
  type GrindReport,
  type GrindTarget,
  type InteractHandoff,
  type InteractOptions,
  type InteractResult,
  type InteractionTarget,
  type StoryChoice,
  type Strategy,
} from "../../skills/index.ts";
import type {
  ChapterGrowthTarget,
  EventReference,
  NpcReference,
  PlanBoss,
  PlanStation,
  SegmentPlan,
  StationTarget,
} from "../plan/index.ts";
import { battleHooksFor, battleStep, fightCurrent } from "./battle.ts";
import { withSegment } from "./context.ts";
import {
  observe,
  readPartyHealth,
  readPartyLevels,
  type Observation,
  type PartyLevel,
} from "./observe.ts";
import { reachCell, reachMap, type ReachOutcome } from "./reach.ts";
import {
  describeReference,
  resolveTarget,
  type ResolvedBoss,
  type ResolvedInteract,
  type ResolvedTarget,
} from "./resolve.ts";
import { settleScene, waitForStepEvent, type SettleAction, type SettleOutcome } from "./scene.ts";
import { buyAtShop } from "./purchases.ts";
import type {
  RunnerContext,
  StationContext,
  StationEvidence,
  StationEvidenceKind,
  StationFailureReason,
  StationOutcome,
} from "./types.ts";
import { alreadyDone, done, evidence, failure, needsHandling } from "./types.ts";

function errorText(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}

function effectKind(effect: EvidenceEffect): StationEvidenceKind {
  switch (effect.kind) {
    case "chest-flag":
      return "chest";
    case "item-gained":
    case "item-lost":
      return "item";
    case "entity-changed":
    case "position-changed":
    case "scene-changed":
      return "position";
    case "map-changed":
      return "map";
    case "dialog":
    case "dialog-pages":
      return "dialog";
    case "choice":
      return "choice";
    case "battle":
      return "battle";
    case "shop":
    case "menu":
      return "menu";
  }
}

function interactionEvidence(result: InteractResult): StationEvidence[] {
  if (result.kind === "failed") return [];
  const rows = result.effects.map((effect) => evidence(effectKind(effect), effect.detail));
  if (rows.length > 0) return rows;
  if (result.kind === "already-done") return [evidence("chest", result.detail)];
  return [];
}

function interactFailureReason(result: InteractResult): StationFailureReason {
  if (result.kind !== "failed") return "interact-failed";
  switch (result.reason) {
    case "wrong-map":
      return "wrong-map";
    case "unreachable":
      return "unreachable";
    case "target-missing":
      return "target-unresolved";
    case "story-failed":
    case "story-stuck":
    case "story-timeout":
    case "field-help":
      return "story-failed";
    case "read-failed":
      return "read-failed";
    default:
      return "interact-failed";
  }
}

function settleFailure(
  settle: SettleOutcome,
  prior: readonly StationEvidence[] = [],
): StationOutcome {
  switch (settle.kind) {
    case "free":
      return prior.length > 0
        ? done(prior, settle.observation.detail)
        : failure("no-effect", "场面空了,但没有动作证据", true);
    case "choice":
      return needsHandling(
        "unanswered-choice",
        `出现选项,计划没有回答:${settle.choice.options.join("、")}`,
        prior,
        settle.choice,
      );
    case "failed":
      return failure(
        settle.reason === "battle-failed"
          ? "battle-failed"
          : settle.reason === "read-failed"
            ? "read-failed"
            : "story-failed",
        settle.detail,
        settle.retryable,
      );
    case "needs-handling":
      return needsHandling(settle.need, settle.detail, prior);
  }
}

function questionSummary(choice: {
  readonly question: { readonly lines: readonly string[] } | null;
}): string | null {
  const lines = choice.question?.lines.filter((line) => line.trim() !== "") ?? [];
  return lines.length === 0 ? null : lines.join(" / ");
}

function questionText(choice: {
  readonly question: { readonly lines: readonly string[] } | null;
  readonly options: readonly string[];
}): string {
  return `${questionSummary(choice) ?? "没有读到问题"};选项:${choice.options.join("、") || "(空)"}`;
}

function sameCell(
  left: readonly [number, number] | undefined,
  right: readonly [number, number] | undefined,
): boolean {
  if (left === undefined || right === undefined) return left === right;
  return left[0] === right[0] && left[1] === right[1];
}

function sameTarget(left: StationTarget, right: StationTarget): boolean {
  switch (left.kind) {
    case "map":
      return right.kind === "map" && left.mapId === right.mapId;
    case "event":
      return (
        right.kind === "event" &&
        left.mapId === right.mapId &&
        left.file === right.file &&
        left.entityId === right.entityId
      );
    case "npc":
      return (
        right.kind === "npc" &&
        left.mapId === right.mapId &&
        left.file === right.file &&
        left.entityId === right.entityId
      );
    case "chest":
      return right.kind === "chest" && left.mapId === right.mapId && left.flagId === right.flagId;
    case "hiddenItem":
      return (
        right.kind === "hiddenItem" &&
        left.mapId === right.mapId &&
        left.flagId === right.flagId &&
        sameCell(left.cell, right.cell) &&
        left.contentId === right.contentId
      );
    case "shop":
      return right.kind === "shop" && left.shopId === right.shopId;
    case "boss":
      return right.kind === "boss" && left.groupId === right.groupId;
    case "exit":
      return (
        right.kind === "exit" &&
        left.mapId === right.mapId &&
        sameCell(left.cell, right.cell) &&
        left.toMap === right.toMap &&
        left.toPoint === right.toPoint
      );
    case "savePoint":
      return (
        right.kind === "savePoint" && left.mapId === right.mapId && sameCell(left.cell, right.cell)
      );
    case "restorePoint":
      return (
        right.kind === "restorePoint" &&
        left.mapId === right.mapId &&
        sameCell(left.cell, right.cell)
      );
  }
}

function nodeReference(
  context: StationContext,
  node: EventNode,
): EventReference | NpcReference | null {
  if (node.entityId === null || node.layer === null) return null;
  if (node.objectKind === "event" || node.objectKind === "exit") {
    return {
      kind: "event",
      mapId: node.mapId,
      file: `${node.layer}.json`,
      entityId: node.entityId,
    };
  }
  const npc = context.data.maps
    .find((map) => map.id === node.mapId)
    ?.npcs.find((candidate) => candidate.entityId === node.entityId);
  return npc === undefined
    ? null
    : { kind: "npc", mapId: node.mapId, file: npc.file, entityId: node.entityId };
}

function choiceReference(
  context: StationContext,
  station: PlanStation,
  observation: Observation,
): { readonly reference: EventReference | NpcReference; readonly scriptName: string } | null {
  if (observation.mapId === null || observation.cell === null) return null;
  const [x, y] = observation.cell;
  const front: Readonly<Record<string, readonly [number, number]>> = {
    Up: [x, y - 1],
    Down: [x, y + 1],
    Left: [x - 1, y],
    Right: [x + 1, y],
  };
  const cells = [[x, y], ...(observation.facing === null ? [] : [front[observation.facing]])];
  const candidates = new Map<
    string,
    { readonly reference: EventReference | NpcReference; readonly scriptName: string }
  >();
  for (const node of context.graph?.nodes ?? []) {
    if (
      node.mapId !== observation.mapId ||
      !node.effects.some((entry) => entry.effect.kind === "choice")
    ) {
      continue;
    }
    if (
      node.cell === null ||
      !cells.some((cell) => cell?.[0] === node.cell?.[0] && cell?.[1] === node.cell?.[1])
    ) {
      continue;
    }
    const reference = nodeReference(context, node);
    if (reference === null) continue;
    candidates.set(JSON.stringify(reference), { reference, scriptName: node.scriptName });
  }
  if (station.target.kind === "event" || station.target.kind === "npc") {
    const planned = candidates.get(JSON.stringify(station.target));
    if (planned !== undefined) return planned;
  }
  return candidates.size === 1 ? (candidates.values().next().value ?? null) : null;
}

async function withChoiceReport(
  context: StationContext,
  station: PlanStation,
  outcome: StationOutcome,
): Promise<StationOutcome> {
  if (outcome.kind !== "needs-handling" || outcome.need !== "unanswered-choice") return outcome;
  let observation: Observation;
  try {
    observation = await observe(context.io);
  } catch (error) {
    return needsHandling(
      outcome.need,
      `${outcome.detail}；来源事件读取失败:${errorText(error)}`,
      outcome.evidence,
      ...(outcome.choice === undefined ? [] : [outcome.choice]),
    );
  }
  const choice =
    outcome.choice ?? (observation.scene.kind === "choice" ? observation.scene.choice : null);
  if (choice === null) return outcome;
  const source = choiceReference(context, station, observation);
  const sourceText =
    source === null
      ? "来源事件：当前地图和格子找不到唯一的选项脚本"
      : `来源事件:${JSON.stringify(source.reference)}（${source.scriptName}）`;
  const question = outcome.detail.includes("选项:") ? "" : `；${questionText(choice)}`;
  return needsHandling(
    outcome.need,
    `${outcome.detail}；${sourceText}${question}`,
    outcome.evidence,
    choice,
  );
}

/**
 * `E:1442/1449`: a resumed run can start with the choice already open, so the visible choice is
 * used directly. `E:1341/1359`: no answer is inferred from question text; an option the plan
 * did not answer stops the station. `11-12`: the stop text includes the visible question and
 * options, not a generic "interrupted".
 */
async function answerChoice(
  context: StationContext,
  station: PlanStation,
  choice: StoryChoice,
  prior: readonly StationEvidence[],
  nextStation: PlanStation | null = null,
): Promise<StationOutcome> {
  if (station.choose === undefined) {
    return needsHandling(
      "unanswered-choice",
      `计划没回答这个选项:${questionText(choice)}`,
      prior,
      choice,
    );
  }
  let selected: { readonly option: string; readonly index: number };
  try {
    const result = await chooseOption(context.io, station.choose);
    selected = { option: result.option, index: result.index };
  } catch (error) {
    return needsHandling(
      "unanswered-choice",
      `计划答案「${String(station.choose)}」选不了:${errorText(error)};${questionText(choice)}`,
      prior,
      choice,
    );
  }
  const answered = questionSummary(choice);
  const choiceEvidence =
    answered === null
      ? `选择了「${selected.option}」(${selected.index})`
      : `回答「${answered}」：选择了「${selected.option}」(${selected.index})`;
  const rows = [...prior, evidence("choice", choiceEvidence)];
  const settled = await settleScene(context);
  if (settled.kind === "free") return done(rows, `选项「${selected.option}」已确认`);
  if (settled.kind === "choice") {
    // 12-15 (task 110): an event can ask several questions in sequence (e.g. sc_e_0210).
    // When the next planned station is also `choose` on the exact same target object, mark
    // this station done so the next `choose` station picks up the visible choice screen.
    if (
      station.do === "choose" &&
      nextStation !== null &&
      nextStation.do === "choose" &&
      sameTarget(station.target, nextStation.target)
    ) {
      const followUp = questionSummary(settled.choice) ?? "没有读到问题";
      const note = `又出现选项：${followUp}，交给下一站`;
      return done([...rows, evidence("choice", note)], `选项「${selected.option}」已确认；${note}`);
    }
    return needsHandling(
      "unanswered-choice",
      `选了「${selected.option}」后又出现选项:${questionText(settled.choice)}`,
      rows,
      settled.choice,
    );
  }
  return settleFailure(settled, rows);
}

/**
 * An object the data layer cannot place is stopped before walking: no nearest behaviour is
 * invented here (task 45). `triggerBasisOf` explains why in the station's failure text.
 */
function triggerFailure(target: {
  readonly triggerMode?: TriggerMode;
  readonly triggerBasis?: string;
}): StationOutcome | null {
  if (target.triggerMode !== "unknown") return null;
  return failure(
    "target-unresolved",
    `这个对象的触发方式数据层判不了:${target.triggerBasis ?? "数据层没有给出依据"}`,
    false,
  );
}

/**
 * 11-24 live: a random battle can start just as a reach or an action hands control back (three
 * steel bats right after the cave chest's approach). That is not an off-plan scene: fight it with
 * the segment's tables, then let the caller try the same step once more.
 */
async function fightInterruption(context: StationContext): Promise<StationOutcome | null> {
  const fight = await fightCurrent(context.io, context, { kind: "normal" });
  return fight.won ? null : failure("battle-failed", fight.detail, false);
}

/** Reach, and if a battle interrupts the reach, fight it and reach again (up to three times). */
async function reachFighting(
  context: StationContext,
  reach: () => Promise<ReachOutcome>,
): Promise<{ readonly lost: StationOutcome } | { readonly reached: ReachOutcome }> {
  let reached = await reach();
  for (let round = 0; round < 3; round += 1) {
    if (reached.kind !== "handoff" || reached.handoff.reason !== "battle") return { reached };
    const lost = await fightInterruption(context);
    if (lost !== null) return { lost };
    reached = await reach();
  }
  return { reached };
}

/**
 * A travel script edge that opened a choice/shop/battle hands the scene up unchanged. The
 * station never answers it on travel's behalf; `choice` keeps the visible options when present.
 */
function reachHandoff(reached: ReachOutcome): StationOutcome | null {
  if (reached.kind !== "handoff") return null;
  const handoff: InteractHandoff = reached.handoff;
  const rows = interactionEvidence(handoff);
  switch (handoff.reason) {
    case "choice":
      return handoff.scene.kind === "choice"
        ? needsHandling("unanswered-choice", reached.detail, rows, handoff.scene.choice)
        : needsHandling("off-plan", reached.detail, rows);
    case "shop":
      return needsHandling("shop", reached.detail, rows);
    case "menu":
      return needsHandling("menu", reached.detail, rows);
    case "gameover":
      return needsHandling("gameover", reached.detail, rows);
    case "title":
      return needsHandling("title", reached.detail, rows);
    case "battle":
    case "naming":
      return needsHandling("off-plan", reached.detail, rows);
  }
}

/**
 * Reach with normal battle-interruption retries, returning a station stop on wipe, remaining
 * handoff, or travel failure, and `null` once the destination is reached.
 */
async function reachOrStop(
  context: StationContext,
  reach: () => Promise<ReachOutcome>,
): Promise<StationOutcome | null> {
  const attempt = await reachFighting(context, reach);
  if ("lost" in attempt) return attempt.lost;
  const handling = reachHandoff(attempt.reached);
  if (handling !== null) return handling;
  if (attempt.reached.kind === "failed") {
    return failure(attempt.reached.reason, attempt.reached.detail, attempt.reached.retryable);
  }
  return null;
}

/**
 * `auto` objects run after a map change, so the station does not walk onto them or press
 * confirm; it only gets to the map and lets the scene settle. The result proves that no action
 * was invented, not that the script ran.
 */
async function runAutomatic(
  context: StationContext,
  station: PlanStation,
  target: { readonly mapId: number },
): Promise<StationOutcome> {
  const stop = await reachOrStop(context, () => reachMap(context, target.mapId, null));
  if (stop !== null) return stop;
  const settled = await settleScene(context);
  if (settled.kind === "free") {
    return done(
      [evidence("position", settled.observation.detail)],
      `触发方式是自动,换图后等它发生:${settled.observation.detail}`,
    );
  }
  if (settled.kind === "choice") return await answerChoice(context, station, settled.choice, []);
  return settleFailure(settled);
}

function interactOptions(
  context: StationContext,
  target: InteractionTarget,
  kind: "normal" | "boss",
  bossTables?: readonly Strategy[],
): InteractOptions {
  return {
    data: context.data,
    session: context.session,
    approach: target.kind === "trigger" ? "on-target" : "adjacent",
    move: { battle: battleHooksFor(context.segment) },
    fight: battleStep(context, {
      kind,
      ...(bossTables === undefined ? {} : { bossTables }),
    }),
    ...(context.say === undefined ? {} : { say: context.say }),
  };
}

/**
 * A story/step object may only fire while riding a particular vehicle (`target_transportation_ids`
 * on the event, e.g. sc_e_0006 needs the chocobo). Board or dismount with skills/travel before
 * the station walks to it; the runner does not reimplement vehicle logic.
 *
 * 11-23: on another map, travel first. A vehicle parked on the target map cannot be boarded
 * from here; passing its cell to the same-map boarder made the walk planner chase a world-map
 * coordinate inside map 189 ("目标 (164, 149) 的地形不完整").
 */
async function ensureTargetTransport(
  context: StationContext,
  target: ResolvedInteract,
): Promise<StationOutcome | null> {
  const position = await readPosition(context.io);
  if (position.kind === "unknown") {
    return failure("read-failed", `读位置失败:${position.reason.detail}`, true);
  }
  if (position.position.map !== target.mapId) {
    const reachedStop = await reachOrStop(context, () => reachMap(context, target.mapId, null));
    if (reachedStop !== null) return reachedStop;
  }
  const stop = await ensureEntryTransport(
    context.io,
    { data: context.data, session: context.session, battle: battleHooksFor(context.segment) },
    context.session,
    context.say ?? (() => undefined),
    target.mapId,
    target.cell,
  );
  if (stop === null) return null;
  return failure("move-failed", stop.detail, true);
}

async function settleAfterInteract(
  context: StationContext,
  station: PlanStation,
  acted: InteractResult,
  kind: "normal" | "boss",
  bossTables?: readonly Strategy[],
): Promise<StationOutcome> {
  const rows = interactionEvidence(acted);
  if (acted.kind === "failed" || acted.kind === "uncertain") {
    return failure(
      acted.kind === "uncertain" ? "no-effect" : interactFailureReason(acted),
      acted.detail,
      true,
    );
  }
  if (acted.kind === "handoff") {
    if (acted.reason === "choice") {
      if (acted.scene.kind !== "choice") {
        return needsHandling("off-plan", acted.detail, rows);
      }
      return await answerChoice(context, station, acted.scene.choice, rows);
    }
    if (acted.reason === "battle") {
      const fight = await fightCurrent(context.io, context, {
        kind,
        ...(bossTables === undefined ? {} : { bossTables }),
      });
      if (!fight.won) {
        return failure(kind === "boss" ? "boss-lost" : "battle-failed", fight.detail, false);
      }
      return done([...rows, evidence("battle", fight.detail)], fight.detail);
    }
    return needsHandling(
      acted.reason === "gameover" ||
        acted.reason === "title" ||
        acted.reason === "menu" ||
        acted.reason === "shop"
        ? acted.reason
        : "off-plan",
      acted.detail,
      rows,
    );
  }
  const settled = await settleScene(context, bossTables === undefined ? {} : { bossTables });
  if (settled.kind === "free") {
    if (rows.length === 0) return failure("no-effect", `动作没有证据:${acted.detail}`, true);
    return acted.kind === "already-done"
      ? alreadyDone(rows, acted.detail)
      : done(rows, acted.detail);
  }
  if (settled.kind === "choice") return await answerChoice(context, station, settled.choice, rows);
  return settleFailure(settled, rows);
}

function settleActionEvidenceKind(kind: SettleAction["kind"]): StationEvidenceKind {
  switch (kind) {
    case "dialog":
    case "naming":
      return "dialog";
    case "battle":
      return "battle";
    case "menu":
      return "menu";
    case "loading":
      return "position";
  }
}

/**
 * A `step` object fires by walking onto its cell; no confirm press is sent. The scene is
 * settled afterwards so a dialog or choice the step opened is handled by the same station.
 */
async function runStep(
  context: StationContext,
  station: PlanStation,
  target: ResolvedInteract,
): Promise<StationOutcome> {
  const transport = await ensureTargetTransport(context, target);
  if (transport !== null) return transport;
  const attempt = await reachFighting(context, () =>
    reachCell(context, target.mapId, target.cell, {
      kind: "normal",
      ...(target.triggerCells === undefined ? {} : { stepEventCells: target.triggerCells }),
    }),
  );
  if ("lost" in attempt) return attempt.lost;
  const reached = attempt.reached;
  const handling = reachHandoff(reached);
  if (handling !== null) return handling;
  let settled = await settleScene(context);
  if (settled.kind === "choice") return await answerChoice(context, station, settled.choice, []);
  if (settled.kind !== "free") return settleFailure(settled);
  if (reached.kind === "failed" && reached.reason !== "story-failed") {
    return failure(reached.reason, reached.detail, reached.retryable);
  }
  if (settled.actions.length === 0) {
    const delayed = await waitForStepEvent(context, settled.observation);
    if (delayed !== null) {
      settled = delayed;
      if (settled.kind === "choice") {
        return await answerChoice(context, station, settled.choice, []);
      }
      if (settled.kind !== "free") return settleFailure(settled);
    }
  }
  const stepDetail = `踩上地图 ${target.mapId} 的 (${target.cell[0]},${target.cell[1]}) 触发格`;
  const extraEvidence = settled.actions.map((action) =>
    evidence(settleActionEvidenceKind(action.kind), action.detail),
  );
  const detail =
    settled.actions.length === 0
      ? stepDetail
      : `${stepDetail}（${settled.actions.map((action) => action.detail).join("、")}）`;
  return done([evidence("position", stepDetail), ...extraEvidence], detail);
}

async function runInteractStation(
  context: StationContext,
  station: PlanStation,
  target: ResolvedInteract,
): Promise<StationOutcome> {
  const blocked = triggerFailure(target);
  if (blocked !== null) return blocked;
  if (target.triggerMode === "auto") return await runAutomatic(context, station, target);
  if (target.triggerMode === "step") return await runStep(context, station, target);
  const transport = await ensureTargetTransport(context, target);
  if (transport !== null) return transport;
  const stop = await reachOrStop(context, () => reachMap(context, target.mapId, target.cell));
  if (stop !== null) return stop;
  let acted = await interactAt(
    context.io,
    target.interaction,
    interactOptions(context, target.interaction, "normal"),
  );
  if (acted.kind === "handoff" && acted.reason === "battle") {
    const lost = await fightInterruption(context);
    if (lost !== null) return lost;
    acted = await interactAt(
      context.io,
      target.interaction,
      interactOptions(context, target.interaction, "normal"),
    );
  }
  return await settleAfterInteract(context, station, acted, "normal");
}

/** `open`: a chest/hidden item is done only when its flag/item evidence changed. */
async function runOpen(
  context: StationContext,
  station: PlanStation,
  target: ResolvedInteract,
): Promise<StationOutcome> {
  const transport = await ensureTargetTransport(context, target);
  if (transport !== null) return transport;
  const stop = await reachOrStop(context, () => reachMap(context, target.mapId, target.cell));
  if (stop !== null) return stop;
  let acted = await interactAt(
    context.io,
    target.interaction,
    interactOptions(context, target.interaction, "normal"),
  );
  if (acted.kind === "handoff" && acted.reason === "battle") {
    const lost = await fightInterruption(context);
    if (lost !== null) return lost;
    acted = await interactAt(
      context.io,
      target.interaction,
      interactOptions(context, target.interaction, "normal"),
    );
  }
  const rows = interactionEvidence(acted);
  if (acted.kind === "already-done") {
    context.log.record({
      type: "chest",
      item: target.name ?? undefined,
      opened: true,
      note: acted.detail,
      map: target.mapId,
      cell: target.cell,
    });
    return alreadyDone(rows, acted.detail);
  }
  if (acted.kind === "failed" || acted.kind === "uncertain") {
    return failure(
      acted.kind === "uncertain" ? "no-effect" : interactFailureReason(acted),
      acted.detail,
      true,
    );
  }
  if (acted.kind === "handoff") {
    return needsHandling(
      acted.reason === "gameover" || acted.reason === "title" || acted.reason === "menu"
        ? acted.reason
        : "off-plan",
      acted.detail,
      rows,
    );
  }
  if (rows.length === 0) return failure("no-effect", `宝箱动作没有证据:${acted.detail}`, true);
  const gained = acted.effects.find((effect) => effect.kind === "item-gained");
  context.log.record({
    type: "chest",
    item: gained?.kind === "item-gained" ? gained.item : (target.name ?? undefined),
    opened: true,
    ...(gained?.kind === "item-gained" ? { count: gained.count } : {}),
    note: acted.detail,
    map: target.mapId,
    cell: target.cell,
  });
  const settled = await settleScene(context);
  if (settled.kind === "free") return done(rows, acted.detail);
  if (settled.kind === "choice") return await answerChoice(context, station, settled.choice, rows);
  return settleFailure(settled, rows);
}

/** `move`: arrival must be proven by travel's reached flag and, for a cell move, the cell. */
async function runMove(context: StationContext, target: ResolvedTarget): Promise<StationOutcome> {
  if (target.kind === "map") {
    const stop = await reachOrStop(context, () => reachMap(context, target.mapId, null));
    if (stop !== null) return stop;
    return done([evidence("map", `到了地图 ${target.mapId}`)], `到了地图 ${target.mapId}`);
  }
  const stop = await reachOrStop(context, () =>
    reachCell(context, target.mapId, target.cell, { kind: "normal" }),
  );
  if (stop !== null) return stop;
  // 11-12 (E:3433/3621): a small displacement or an ordinary entrance is not a finished
  // target; travel
  // already checks that the real landing reaches the requested cell, not just the map id.
  return done(
    [evidence("position", `到了地图 ${target.mapId} (${target.cell[0]},${target.cell[1]})`)],
    `到了地图 ${target.mapId} 的 (${target.cell[0]},${target.cell[1]})`,
  );
}

export function grindTargets(data: GameData, station: PlanStation): GrindTarget[] {
  const until = station.until;
  if (until === undefined) return [];
  const targets: GrindTarget[] = [];
  if (until.bestiary !== undefined && until.bestiary.length > 0) {
    const monsterIds: number[] = [];
    for (const bookId of until.bestiary) {
      const rows = monstersByBookId(data, bookId).values.filter((row) => row.name !== "？？？？");
      const ids = [...new Set(rows.map((row) => row.id))];
      const first = ids[0];
      if (ids.length !== 1 || first === undefined) {
        throw new Error(
          ids.length === 0
            ? `图鉴 ${bookId} 号没有可刷的怪物`
            : `图鉴 ${bookId} 号对应 ${ids.length} 个怪物编号，不能任选一条`,
        );
      }
      monsterIds.push(first);
    }
    targets.push({ kind: "bestiary", monsterIds });
  }
  if (until.blueMagic !== undefined && until.blueMagic.length > 0) {
    targets.push({ kind: "blueMagic", magicIds: until.blueMagic });
  }
  if (until.battles !== undefined) targets.push({ kind: "battles", count: until.battles });
  return targets;
}

function grindFailure(report: GrindReport): StationOutcome {
  switch (report.kind) {
    case "done":
      return done([evidence("battle", report.detail)], report.detail);
    case "budget":
      return failure("grind-failed", report.detail, true);
    case "blocked":
      return failure(
        "grind-failed",
        report.detail,
        report.reason === "battle-failed" || report.reason === "wiped",
      );
    case "unknown":
      return failure("read-failed", report.detail, true);
  }
}

async function runGrind(
  context: StationContext,
  target: ResolvedTarget,
  station: PlanStation,
): Promise<StationOutcome> {
  if (target.kind === "shop" || target.kind === "boss") {
    return failure("invalid-station", `${target.kind} 不能当刷怪地点`);
  }
  const stop = await reachOrStop(context, () => reachMap(context, target.mapId, target.cell));
  if (stop !== null) return stop;
  let targets: GrindTarget[];
  try {
    targets = grindTargets(context.data, station);
  } catch (error) {
    return failure("target-unresolved", errorText(error), false);
  }
  if (targets.length === 0) return failure("invalid-station", "刷怪站没有图鉴/青魔法/场数目标");
  const found = mapById(context.data, target.mapId);
  if (found.value === undefined)
    return failure("target-unresolved", found.reason ?? "地图没有解析出来");
  const report = await grind(
    context.io,
    {
      mapId: target.mapId,
      areaId: found.value.areaId,
      targets,
      ...(station.until?.minutes === undefined ? {} : { maxMinutes: station.until.minutes }),
      battle: battleHooksFor(context.segment),
      session: context.session,
      ...(context.say === undefined ? {} : { say: context.say }),
    },
    { data: context.data, ...(context.say === undefined ? {} : { say: context.say }) },
  );
  return grindFailure(report);
}

/**
 * A chapter growth target before a segment (`ChapterGrowthTarget`). 11-12 (C:788): a target
 * already met
 * stops before walking out of the area, which `grind` checks before its first step.
 * C:1589: a target the story has not unlocked yet may be tried again later, so a budget stop is
 * returned as retryable rather than closing the chapter here.
 */
export async function runGrowth(
  context: RunnerContext,
  segment: SegmentPlan,
  growth: ChapterGrowthTarget,
): Promise<StationOutcome> {
  const stationContext = withSegment(context, segment);
  const found = mapById(context.data, growth.where.mapId);
  if (found.value === undefined) {
    return failure("target-unresolved", found.reason ?? `地图 ${growth.where.mapId} 没有解析出来`);
  }
  const targets: GrindTarget[] = [];
  if (growth.level !== undefined) targets.push({ kind: "level", level: growth.level });
  if (growth.gil !== undefined) targets.push({ kind: "gil", amount: growth.gil });
  if (targets.length === 0) return failure("invalid-station", "成长目标没有等级或金钱目标");
  const stop = await reachOrStop(stationContext, () =>
    reachMap(stationContext, growth.where.mapId, null),
  );
  if (stop !== null) return stop;
  const report = await grind(
    context.io,
    {
      mapId: growth.where.mapId,
      areaId: found.value.areaId,
      targets,
      maxMinutes: growth.maxMinutes,
      battle: battleHooksFor(segment),
      session: context.session,
      ...(context.say === undefined ? {} : { say: context.say }),
    },
    { data: context.data, ...(context.say === undefined ? {} : { say: context.say }) },
  );
  return grindFailure(report);
}

function healEvidence(
  before: number | null,
  after: number | null,
  detail: string,
): StationEvidence[] {
  const rows = [evidence("heal", detail)];
  if (before !== null || after !== null) {
    rows.push(evidence("heal", `队伍最低 HP ${before ?? "?"}% → ${after ?? "?"}%`));
  }
  return rows;
}

async function runHeal(
  context: StationContext,
  target: ResolvedTarget,
  station: PlanStation,
): Promise<StationOutcome> {
  if (target.kind === "savePoint" || target.kind === "restorePoint") {
    // A restore/save point may be solid; reach its map/nearby cell, then let restAt approach
    // and interact instead of insisting on standing on the point itself.
    const stop = await reachOrStop(context, () => reachMap(context, target.mapId, target.cell));
    if (stop !== null) return stop;
  }
  const before = await readPartyHealth(context.io);
  if (target.kind === "savePoint" || target.kind === "restorePoint") {
    // 11-12 (C:964): recovery must go to the exact planned point, never a neighbouring one.
    const rest = await restAt(
      context.io,
      target.kind === "savePoint"
        ? { kind: "save", mapId: target.mapId, cell: target.cell, name: target.name }
        : {
            kind: "restore",
            mapId: target.mapId,
            cell: target.cell,
            name: target.name,
            ...(station.choose === undefined ? {} : { choice: station.choose }),
          },
      {
        data: context.data,
        ...(context.graph === undefined ? {} : { graph: context.graph }),
        session: context.session,
        move: {
          battle: battleHooksFor(context.segment),
          fight: battleStep(context, { kind: "normal" }),
        },
        ...(context.say === undefined ? {} : { say: context.say }),
      },
    );
    const after = await readPartyHealth(context.io);
    const rows = healEvidence(
      before?.lowestHpPercent ?? null,
      after?.lowestHpPercent ?? null,
      rest.detail,
    );
    context.log.record({
      type: "heal",
      beforeHp: before?.lowestHpPercent ?? null,
      afterHp: after?.lowestHpPercent ?? null,
      used: target.kind,
      note: rest.detail,
      map: target.mapId,
    });
    if (rest.kind === "rested") return done(rows, rest.detail);
    return failure("heal-failed", rest.detail, rest.kind === "unknown");
  }
  if (target.kind === "shop" || target.kind === "boss") {
    return failure("invalid-station", `${target.kind} 不能当回复地点`);
  }
  const stop = await reachOrStop(context, () => reachMap(context, target.mapId, target.cell));
  if (stop !== null) return stop;
  const healed = await healParty(context.io, {
    minimumHpPercent: context.policy.healBelowPct,
    fullHpPercent: 100,
    allowTent: false,
    ...(context.say === undefined ? {} : { say: context.say }),
  });
  const after = await readPartyHealth(context.io);
  const rows = healEvidence(
    before?.lowestHpPercent ?? null,
    after?.lowestHpPercent ?? null,
    healed.detail,
  );
  context.log.record({
    type: "heal",
    beforeHp: before?.lowestHpPercent ?? null,
    afterHp: after?.lowestHpPercent ?? null,
    used: healed.kind,
    note: healed.detail,
    map: target.mapId,
  });
  switch (healed.kind) {
    case "healed":
      return done(rows, healed.detail);
    case "not-needed":
      return alreadyDone(rows, healed.detail);
    case "no-means":
    case "incomplete":
      return failure("heal-failed", healed.detail, false);
    case "unreadable":
      return failure("read-failed", healed.detail, true);
  }
}

/** 11-11 (E:1901): a save menu that is greyed out or did not increment cannot be done. */
async function runSave(context: StationContext, target: ResolvedTarget): Promise<StationOutcome> {
  if (target.kind !== "savePoint") return failure("invalid-station", "存档站的目标不是存档点");
  const stop = await reachOrStop(context, () =>
    reachCell(context, target.mapId, target.cell, { kind: "normal" }),
  );
  if (stop !== null) return stop;
  const used = await usePoint(
    context.io,
    { kind: "save", mapId: target.mapId, cell: target.cell, name: target.name },
    {
      data: context.data,
      session: context.session,
      move: {
        battle: battleHooksFor(context.segment),
        fight: battleStep(context, { kind: "normal" }),
      },
      ...(context.say === undefined ? {} : { say: context.say }),
    },
  );
  if (used.kind === "saved") return done([evidence("save", used.saveText)], used.detail);
  return failure("save-failed", used.detail, true);
}

async function runBuy(
  context: StationContext,
  target: ResolvedTarget,
  station: PlanStation,
): Promise<StationOutcome> {
  if (target.kind !== "shop") return failure("invalid-station", "购买站的目标不是商店");
  if (station.items === undefined || station.items.length === 0) {
    return failure("invalid-station", "购买站没有写要买什么");
  }
  const bought = await buyAtShop(context, target, station.items);
  if (!bought.ok) return failure("buy-failed", bought.detail, true);
  if (bought.evidence.length === 0) return failure("no-effect", bought.detail, true);
  return done(bought.evidence, bought.detail);
}

function bossPlan(segment: SegmentPlan, groupId: number): PlanBoss | undefined {
  return segment.bosses.find((boss) => boss.target.groupId === groupId);
}

/**
 * 11-12 (E:2425): a boss preparation uses the boss threshold, not the low walking threshold.
 * A `saveFirst` reference is used exactly as written: walk to that point and save to slot 20;
 * no nearby point is guessed when it fails.
 */
async function bossPreparation(
  context: StationContext,
  plan: PlanBoss | undefined,
): Promise<StationOutcome | null> {
  if (plan === undefined) return null;
  if (plan.healFirst) {
    try {
      const healed = await healParty(context.io, {
        minimumHpPercent: 95,
        fullHpPercent: 100,
        mpReservePercent: 0,
        allowTent: false,
        ...(context.say === undefined ? {} : { say: context.say }),
      });
      if (healed.kind !== "healed" && healed.kind !== "not-needed") {
        context.log.record({ type: "warn", note: `首领前回复没做满:${healed.detail}` });
      }
    } catch (error) {
      context.log.record({ type: "warn", note: `首领前回复失败:${errorText(error)}` });
    }
  }
  if (plan.saveFirst !== null) {
    const point = plan.saveFirst;
    const where = `地图 ${point.mapId} (${point.cell[0]},${point.cell[1]})`;
    try {
      // 11-23: the save point may be on an earlier map (203) while the boss is on 205.
      // Travel to the map first without a goal cell: the direct entrance lands in another
      // block of 203, and demanding the save cell in the cross-map search rejected the valid
      // 203 → 204 save room → 203 route. Detouring inside 203 then reaches the point.
      const onMapAttempt = await reachFighting(context, () => reachMap(context, point.mapId, null));
      if ("lost" in onMapAttempt) return onMapAttempt.lost;
      const onMap = onMapAttempt.reached;
      if (onMap.kind === "handoff") {
        context.log.record({
          type: "warn",
          note: `首领前存档途中出现场面 ${onMap.handoff.reason}:${onMap.detail}`,
        });
        return null;
      }
      if (onMap.kind === "failed") {
        context.log.record({
          type: "warn",
          note: `首领前存档没走到 ${where}:${onMap.detail}`,
        });
        return null;
      }
      const reachedAttempt = await reachFighting(context, () =>
        reachCell(context, point.mapId, point.cell, {
          kind: "normal",
        }),
      );
      if ("lost" in reachedAttempt) return reachedAttempt.lost;
      const reached = reachedAttempt.reached;
      if (reached.kind === "handoff") {
        context.log.record({
          type: "warn",
          note: `首领前存档途中出现场面 ${reached.handoff.reason}:${reached.detail}`,
        });
        return null;
      }
      if (reached.kind === "failed") {
        context.log.record({
          type: "warn",
          note: `首领前存档没走到 ${where}:${reached.detail}`,
        });
        return null;
      }
      const used = await usePoint(
        context.io,
        { kind: "save", mapId: point.mapId, cell: point.cell, name: point.name },
        {
          data: context.data,
          session: context.session,
          move: {
            battle: battleHooksFor(context.segment),
            fight: battleStep(context, { kind: "normal" }),
          },
          ...(context.say === undefined ? {} : { say: context.say }),
        },
      );
      if (used.kind !== "saved") {
        context.log.record({
          type: "warn",
          note: `首领前存档没成功:已走到 ${where};${used.detail}`,
        });
      }
    } catch (error) {
      context.log.record({ type: "warn", note: `首领前存档失败:${errorText(error)}` });
    }
  }
  return null;
}

/**
 * Boss: walk to the data trigger, confirm, then fight with the boss plan's table. The trigger
 * may fire on the step itself (E:2640/2661), so a battle met during the approach counts as the
 * boss attempt and is not fought a second time by pressing confirm.
 */
async function runBoss(context: StationContext, target: ResolvedBoss): Promise<StationOutcome> {
  const blocked = triggerFailure(target);
  if (blocked !== null) return blocked;
  const plan = bossPlan(context.segment, target.group.groupId);
  const prepFailed = await bossPreparation(context, plan);
  if (prepFailed !== null) return prepFailed;
  const tables = plan?.tables ?? [];
  const won = { count: 0, enemies: [] as string[] };
  const bossDone = (): StationOutcome =>
    done(
      [evidence("battle", `首领组 ${target.group.groupId} 已打赢`)],
      `首领组 ${target.group.groupId} 已打赢(敌人:${won.enemies.join("、") || "读不到"})`,
    );
  const finishAfterWin = async (rows: readonly StationEvidence[] = []): Promise<StationOutcome> => {
    const settled = await settleScene(context, { bossTables: tables });
    if (settled.kind === "choice") {
      return needsHandling("unanswered-choice", questionText(settled.choice), rows, settled.choice);
    }
    if (settled.kind !== "free") return settleFailure(settled, rows);
    return done(
      [...rows, evidence("battle", `首领组 ${target.group.groupId} 已打赢`)],
      `首领组 ${target.group.groupId} 已打赢(敌人:${won.enemies.join("、") || "读不到"})`,
    );
  };
  const continuationMaps = new Set<number>();
  for (const node of context.graph?.nodes ?? []) {
    if (
      !node.effects.some(
        (entry) =>
          entry.effect.kind === "battle" &&
          entry.effect.boss &&
          entry.effect.group === target.group.groupId,
      )
    ) {
      continue;
    }
    for (const entry of node.effects) {
      if (entry.effect.kind === "map-change" && entry.effect.mapId !== undefined) {
        continuationMaps.add(entry.effect.mapId);
      }
    }
  }
  const atBossTrigger = async (io: GameIO): Promise<boolean> => {
    if (target.triggerMode === "auto") return true;
    const sample = await createGameClient(io).sample();
    const mapId = sample.user?.mapId ?? null;
    const cell = sample.field?.cell ?? null;
    if (mapId !== null && continuationMaps.has(mapId)) return true;
    if (mapId !== target.mapId || cell === null) return false;
    const cells = target.triggerCells ?? [target.cell];
    return cells.some((trigger) => {
      const distance = Math.abs(cell[0] - trigger[0]) + Math.abs(cell[1] - trigger[1]);
      return target.triggerMode === "step" ? distance === 0 : distance <= 1;
    });
  };
  const fightBoss = async (io: GameIO, hooks: BattleHooks): Promise<BattleStepResult> => {
    // The cell check only chooses the plan's boss table and group hint. The recorded kind comes
    // from `fightCurrent`'s data classification, so a confirm boss that changed maps still counts
    // while the random fights met on the way do not.
    const bossBattle = await atBossTrigger(io);
    const result = await fightCurrent(io, context, {
      kind: bossBattle ? "boss" : "normal",
      ...(bossBattle ? { groupId: target.group.groupId } : {}),
      bossTables: tables,
      hooks,
    });
    if (result.won && result.kind === "boss") {
      won.count += 1;
      won.enemies = [...result.enemies];
    }
    return { ok: result.ok, detail: result.detail };
  };

  if (target.triggerMode === "auto") {
    // Intentional direct reach without reachFighting: an auto boss can start on the map
    // transition itself, so fighting with normal segment tables and re-running reachMap would
    // bypass fightBoss/bossTables and report no-effect after winning.
    const reached = await reachMap(context, target.mapId, null);
    const handling = reachHandoff(reached);
    if (handling !== null) return handling;
    if (reached.kind === "failed") {
      return failure(reached.reason, reached.detail, reached.retryable);
    }
    const current = await observe(context.io);
    if (current.scene.kind === "battle") {
      const fight = await fightBoss(context.io, battleHooksFor(context.segment));
      return fight.ok ? await finishAfterWin() : failure("boss-lost", fight.detail, false);
    }
    const settled = await settleScene(context, { bossTables: tables });
    if (won.count > 0) return bossDone();
    if (settled.kind === "choice") {
      return needsHandling("unanswered-choice", questionText(settled.choice), [], settled.choice);
    }
    if (settled.kind !== "free") return settleFailure(settled);
    return failure(
      "no-effect",
      `首领组 ${target.group.groupId} 的触发方式是自动,换图后没有首领战`,
      true,
    );
  }

  if (target.triggerMode === "step") {
    // Intentional direct reach without reachFighting: reachCell already passes fightBoss and
    // bossTables, and a battle on the trigger step is the boss attempt itself (E:2640/2661);
    // fighting with normal tables and re-stepping would lose won.count and report no-effect.
    const reached = await reachCell(context, target.mapId, target.cell, {
      kind: "boss",
      bossTables: tables,
      fight: fightBoss,
      ...(target.triggerCells === undefined ? {} : { stepEventCells: target.triggerCells }),
    });
    if (won.count > 0) {
      const after = await settleScene(context, { bossTables: tables });
      if (after.kind !== "free") return settleFailure(after);
      return bossDone();
    }
    const handling = reachHandoff(reached);
    if (handling !== null) return handling;
    if (reached.kind === "failed" && reached.reason !== "story-failed") {
      return failure(
        reached.reason === "battle-failed" ? "boss-lost" : reached.reason,
        reached.detail,
        reached.retryable,
      );
    }
    const settled = await settleScene(context, { bossTables: tables });
    if (won.count > 0) return bossDone();
    if (settled.kind === "choice") {
      return needsHandling("unanswered-choice", questionText(settled.choice), [], settled.choice);
    }
    if (settled.kind !== "free") return settleFailure(settled);
    if (reached.kind === "failed") {
      return failure(reached.reason, reached.detail, reached.retryable);
    }
    return failure("no-effect", `踩上首领触发格后没有首领战:${settled.observation.detail}`, true);
  }

  // A confirm boss can be on another map (map 205 → 206); travel before pressing. Confirm has
  // not been pressed yet, so any battle handed off here is an approach interruption.
  const stop = await reachOrStop(context, () =>
    reachMap(context, target.mapId, target.cell, tables),
  );
  if (stop !== null) return stop;
  const acted = await interactAt(context.io, target.interaction, {
    ...interactOptions(context, target.interaction, "boss", tables),
    fight: fightBoss,
  });
  if (won.count > 0) {
    return await finishAfterWin(interactionEvidence(acted));
  }
  if (acted.kind === "handoff" && acted.reason === "battle") {
    const fight = await fightBoss(context.io, battleHooksFor(context.segment));
    return fight.ok
      ? await finishAfterWin(interactionEvidence(acted))
      : failure("boss-lost", fight.detail, false);
  }
  if (acted.kind === "failed" || acted.kind === "uncertain") {
    return failure(
      acted.kind === "uncertain" ? "no-effect" : interactFailureReason(acted),
      acted.detail,
      true,
    );
  }
  if (acted.kind === "handoff" && acted.reason === "choice") {
    return needsHandling("unanswered-choice", acted.detail, interactionEvidence(acted));
  }
  if (acted.kind === "handoff") {
    return needsHandling("off-plan", acted.detail, interactionEvidence(acted));
  }
  const settled = await settleScene(context, { bossTables: tables });
  if (won.count > 0) {
    return done(
      [...interactionEvidence(acted), evidence("battle", `首领组 ${target.group.groupId} 已打赢`)],
      `首领组 ${target.group.groupId} 已打赢`,
    );
  }
  if (settled.kind === "free") {
    return failure("no-effect", `交互后没有首领战:${acted.detail}`, true);
  }
  if (settled.kind === "choice") {
    return needsHandling(
      "unanswered-choice",
      questionText(settled.choice),
      interactionEvidence(acted),
      settled.choice,
    );
  }
  return settleFailure(settled, interactionEvidence(acted));
}

/** `choose`: the station exists to answer a visible option; no option means it did not run. */
async function runChoose(
  context: StationContext,
  station: PlanStation,
  resolved: ResolvedTarget,
  nextStation: PlanStation | null,
): Promise<StationOutcome> {
  const current = await observe(context.io);
  if (current.scene.kind === "choice") {
    return await answerChoice(context, station, current.scene.choice, [], nextStation);
  }
  if (resolved.kind !== "interact") {
    if (resolved.kind !== "map") {
      return failure("invalid-station", `选项站不能指向 ${resolved.kind}`);
    }
    const settled = await settleScene(context);
    if (settled.kind === "choice") {
      return await answerChoice(context, station, settled.choice, [], nextStation);
    }
    if (settled.kind === "free") return failure("choice-failed", "选项站没有出现选项", true);
    return settleFailure(settled);
  }
  const blocked = triggerFailure(resolved);
  if (blocked !== null) return blocked;
  if (resolved.triggerMode === "auto") {
    const settled = await settleScene(context);
    if (settled.kind === "choice") {
      return await answerChoice(context, station, settled.choice, [], nextStation);
    }
    if (settled.kind === "free") return failure("choice-failed", "自动事件没有出现选项", true);
    return settleFailure(settled);
  }
  const attempt = await reachFighting(context, () =>
    resolved.triggerMode === "step"
      ? reachCell(context, resolved.mapId, resolved.cell, { kind: "normal" })
      : reachMap(context, resolved.mapId, resolved.cell),
  );
  if ("lost" in attempt) return attempt.lost;
  const reached = attempt.reached;
  const handling = reachHandoff(reached);
  if (handling !== null) {
    if (
      reached.kind === "handoff" &&
      reached.handoff.reason === "choice" &&
      reached.handoff.scene.kind === "choice"
    ) {
      return await answerChoice(
        context,
        station,
        reached.handoff.scene.choice,
        interactionEvidence(reached.handoff),
        nextStation,
      );
    }
    return handling;
  }
  if (reached.kind === "failed") {
    // A stepped event can stop the walk on its choice; a choose station answers it here.
    const scene = await observe(context.io);
    if (scene.scene.kind === "choice") {
      return await answerChoice(context, station, scene.scene.choice, [], nextStation);
    }
    // 12-13 live: after the pirate-ship story (map 198 sc_e_0013) the game was still loading the
    // world map when chapter 1 segment 6 station 1 (choose 否 for sc_e_0014) began. The walk failed
    // with "当前不是可交互的场面；loading", the optional station was skipped, and the helm choice
    // appeared after the load with nothing left to answer it. Wait out the transition first.
    if (scene.scene.kind !== "free") {
      const settled = await settleScene(context, { initial: scene });
      if (settled.kind === "choice") {
        return await answerChoice(context, station, settled.choice, [], nextStation);
      }
    }
    return failure(reached.reason, reached.detail, reached.retryable);
  }
  const acted = await interactAt(
    context.io,
    resolved.interaction,
    interactOptions(context, resolved.interaction, "normal"),
  );
  if (acted.kind === "failed" || acted.kind === "uncertain") {
    return failure(
      acted.kind === "uncertain" ? "no-effect" : interactFailureReason(acted),
      acted.detail,
      true,
    );
  }
  if (acted.kind === "handoff" && acted.reason === "choice") {
    if (acted.scene.kind !== "choice") return needsHandling("off-plan", acted.detail);
    return await answerChoice(
      context,
      station,
      acted.scene.choice,
      interactionEvidence(acted),
      nextStation,
    );
  }
  if (acted.kind === "handoff") {
    return needsHandling(
      acted.reason === "gameover" || acted.reason === "title" || acted.reason === "menu"
        ? acted.reason
        : "off-plan",
      acted.detail,
      interactionEvidence(acted),
    );
  }
  return failure("choice-failed", `选项站没有出现选项:${acted.detail}`, true);
}

async function runAction(
  context: StationContext,
  station: PlanStation,
  resolved: ResolvedTarget,
  nextStation: PlanStation | null,
): Promise<StationOutcome> {
  switch (station.do) {
    case "story": {
      if (resolved.kind === "interact") return await runInteractStation(context, station, resolved);
      if (resolved.kind !== "map") {
        return failure("invalid-station", `剧情站不能指向 ${resolved.kind}`);
      }
      const settled = await settleScene(context);
      if (settled.kind === "free") {
        return done([evidence("position", settled.observation.detail)], settled.observation.detail);
      }
      if (settled.kind === "choice")
        return await answerChoice(context, station, settled.choice, []);
      return settleFailure(settled);
    }
    case "open":
      if (resolved.kind !== "interact")
        return failure("invalid-station", `开箱站不能指向 ${resolved.kind}`);
      return await runOpen(context, station, resolved);
    case "talk":
      if (resolved.kind !== "interact")
        return failure("invalid-station", `对话站不能指向 ${resolved.kind}`);
      return await runInteractStation(context, station, resolved);
    case "move":
      return await runMove(context, resolved);
    case "grind":
      return await runGrind(context, resolved, station);
    case "heal":
      return await runHeal(context, resolved, station);
    case "save":
      return await runSave(context, resolved);
    case "buy":
      return await runBuy(context, resolved, station);
    case "choose":
      return await runChoose(context, station, resolved, nextStation);
    case "boss":
      if (resolved.kind !== "boss")
        return failure("invalid-station", `首领站不能指向 ${resolved.kind}`);
      return await runBoss(context, resolved);
  }
}

function outcomeStatus(outcome: StationOutcome): {
  readonly status: string;
  readonly result: "done" | "failed" | "skipped" | "blocked";
} {
  switch (outcome.kind) {
    case "done":
    case "already-done":
      return { status: "done", result: "done" };
    case "skipped":
      return { status: "skipped", result: "skipped" };
    case "failed":
      return { status: "failed", result: "failed" };
    case "needs-handling":
      return { status: "blocked", result: "blocked" };
  }
}

export interface StationRunOptions {
  /**
   * The next station already known to answer this station's visible choice. 11-24 live: the
   * pirate ship story ends by handing the helm choice to the planned `choose` station; turning it
   * into a done here keeps its station.end and the run log from reporting a block.
   */
  readonly handoffTo?: PlanStation | null;
}

function handoffChoice(
  station: PlanStation,
  outcome: StationOutcome,
  next: PlanStation,
): Extract<StationOutcome, { readonly kind: "done" }> | null {
  if (
    outcome.kind !== "needs-handling" ||
    outcome.need !== "unanswered-choice" ||
    next.do !== "choose"
  ) {
    return null;
  }
  // 12-15 (task 110): a `choose` station that already had an answer only hands off a follow-up
  // choice inside `answerChoice` when the next station targets the same object; never mask a
  // mismatched target or invalid choice option as a generic handoff.
  if (
    station.do === "choose" &&
    (station.choose !== undefined || !sameTarget(station.target, next.target))
  ) {
    return null;
  }
  return done(
    [
      ...outcome.evidence,
      evidence(
        "choice",
        `剧情结束时出现选项，交给下一站（第 ${String(next.index + 1)} 站 choose）回答`,
      ),
    ],
    `${outcome.detail}；交给下一站回答`,
  );
}

function allowedMaps(context: StationContext, currentStation: PlanStation): ReadonlySet<number> {
  const out = new Set<number>();
  for (const station of context.segment.stations) {
    const resolved = resolveTarget(context.data, station.target, context.graph ?? null);
    if (resolved.kind === "resolved") out.add(resolved.target.mapId);
  }
  const target = currentStation.target;
  if (target.kind !== "event" && target.kind !== "npc") return out;
  const layer = target.file.endsWith(".json") ? target.file.slice(0, -5) : target.file;
  for (const node of context.graph?.nodes ?? []) {
    if (node.mapId !== target.mapId || node.entityId !== target.entityId || node.layer !== layer) {
      continue;
    }
    for (const entry of node.effects) {
      if (entry.effect.kind === "map-change" && entry.effect.mapId !== undefined) {
        out.add(entry.effect.mapId);
      }
    }
  }
  return out;
}

async function offPlan(
  context: StationContext,
  allowed: ReadonlySet<number>,
): Promise<StationOutcome | null> {
  const current = await observe(context.io);
  if (current.mapId === null || allowed.has(current.mapId)) return null;
  return needsHandling(
    "off-plan",
    `剧情把队伍带到了计划外的地图 ${current.mapId} (${current.detail});计划里的地图:${
      [...allowed].join("、") || "(空)"
    }`,
  );
}

/**
 * Execute one station and write its start/end/battle/chest/heal/buy log lines. A station that
 * throws becomes a structured failure; cancellation is rethrown so the host can stop the run.
 */
/**
 * One `level` line per member whose confirmed level rose inside this station. The report adds
 * the transitions up, so a 7→10 battle counts as three upgrades instead of one event.
 */
function recordLevelChanges(
  context: StationContext,
  station: PlanStation,
  before: readonly PartyLevel[] | null,
  after: readonly PartyLevel[] | null,
): void {
  if (before === null || after === null) return;
  const previous = new Map(before.map((row) => [row.key, row.level]));
  for (const row of after) {
    const was = previous.get(row.key);
    if (was === undefined || was === null || row.level === null || row.level <= was) continue;
    context.log.record({
      type: "level",
      chapter: context.chapter ?? null,
      segment: context.segment.index,
      section: context.segment.section,
      station: station.index,
      member: row.name,
      fromLevel: was,
      toLevel: row.level,
    });
  }
}

/**
 * 11-24 live: a late-starting cutscene (map 578 sc_e_0480), lingering battle or loading screen
 * from the previous station must be settled before this station starts pathfinding or acting.
 * A visible choice is left untouched when this station is `choose` so the existing choice
 * handoff rules stay intact.
 */
async function presettleBeforeStation(
  context: StationContext,
  station: PlanStation,
): Promise<StationOutcome | null> {
  const started = context.io.now();
  const before = await observe(context.io);
  if (before.scene.kind === "free") return null;
  if (before.scene.kind === "choice" && station.do === "choose") return null;
  const settled = await settleScene(context, { initial: before });
  const after = settled.observation;
  const did = settled.actions.map((action) => action.detail).join("、");
  if (settled.actions.length > 0) {
    context.log.record({
      type: "presettle",
      chapter: context.chapter ?? null,
      segment: context.segment.index,
      section: context.segment.section,
      station: station.index,
      kind: before.scene.kind,
      used: did,
      map: after?.mapId ?? null,
      cell: after?.cell ?? null,
      ms: Math.max(0, context.io.now() - started),
      note: `进站前场面是 ${before.detail}；理顺：${did}；理顺后：${after?.detail ?? "读不到场面"}`,
    });
  }
  if (settled.kind === "free") return null;
  if (settled.kind === "choice" && station.do === "choose") return null;
  return settleFailure(settled);
}

export async function runStation(
  context: StationContext,
  station: PlanStation,
  options: StationRunOptions = {},
): Promise<StationOutcome> {
  const started = context.io.now();
  const handoffTo = options.handoffTo ?? null;
  const levelsBefore = await readPartyLevels(context.io);
  const resolved = resolveTarget(context.data, station.target, context.graph ?? null);
  const location = resolved.kind === "resolved" ? resolved.target : null;
  context.log.record({
    type: "station.start",
    chapter: context.chapter ?? null,
    segment: context.segment.index,
    section: context.segment.section,
    station: station.index,
    do: station.do,
    to: describeReference(station.target),
    map: location?.mapId ?? null,
    cell: location?.cell ?? null,
  });
  let outcome: StationOutcome;
  let handedOff = false;
  if (resolved.kind === "failed") {
    outcome = failure("target-unresolved", resolved.detail, false);
  } else {
    try {
      const preBlocked = await presettleBeforeStation(context, station);
      if (preBlocked !== null) {
        outcome = await withChoiceReport(context, station, preBlocked);
      } else {
        outcome = await runAction(context, station, resolved.target, handoffTo);
        outcome = await withChoiceReport(context, station, outcome);
        if (
          station.do === "story" &&
          (outcome.kind === "done" || outcome.kind === "already-done")
        ) {
          const moved = await offPlan(context, allowedMaps(context, station));
          if (moved !== null) outcome = moved;
        }
        if (handoffTo !== null) {
          const handoff = handoffChoice(station, outcome, handoffTo);
          if (handoff !== null) {
            outcome = handoff;
            handedOff = true;
          }
        }
      }
    } catch (error) {
      if (isAbort(error)) throw error;
      outcome = failure("station-error", errorText(error), true);
    }
  }
  const status = outcomeStatus(outcome);
  const evidenceRows = "evidence" in outcome ? outcome.evidence.map((row) => row.detail) : [];
  recordLevelChanges(context, station, levelsBefore, await readPartyLevels(context.io));
  context.log.record({
    type: "station.end",
    chapter: context.chapter ?? null,
    segment: context.segment.index,
    section: context.segment.section,
    station: station.index,
    status: outcome.kind === "already-done" ? "done" : status.status,
    result: status.result,
    do: station.do,
    to: describeReference(station.target),
    map: location?.mapId ?? null,
    cell: location?.cell ?? null,
    evidence: evidenceRows,
    note: outcome.detail,
    ms: Math.max(0, context.io.now() - started),
  });
  if (outcome.kind === "needs-handling") {
    context.log.record({
      type: "blocked",
      chapter: context.chapter ?? null,
      segment: context.segment.index,
      section: context.segment.section,
      station: station.index,
      reason: outcome.need,
      note: outcome.detail,
    });
  }
  if (handedOff && handoffTo !== null) {
    context.log.record({
      type: "handoff",
      chapter: context.chapter ?? null,
      segment: context.segment.index,
      section: context.segment.section,
      station: station.index,
      to: `station:${String(handoffTo.index)}`,
      reason: "unanswered-choice",
      note: `剧情选项交给下一站（第 ${String(handoffTo.index + 1)} 站 choose）回答`,
    });
  }
  return outcome;
}

function isAbort(error: unknown): boolean {
  return error instanceof Error && (error.name === "AbortError" || error.name === "TimeoutError");
}
