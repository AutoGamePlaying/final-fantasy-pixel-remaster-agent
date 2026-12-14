/**
 * Story dispatch of the offline fake game (docs/migration-plan.md §2 principles 1–2, §6 M4).
 * It is the seam between field walking, confirm interactions and the battle module: step and
 * map-enter triggers are looked up by the data-layer trigger mode, one event script is replayed
 * answer by answer, a scripted battle is handed to battle.ts, and after a win the paused script
 * continues from its stored instruction index.
 *
 * A script is a pausable `EventScriptExecution`: dialog pages, choices, battles and naming boxes
 * stop it; `story`/Enter, the chosen option, the battle result or the name confirmation resume
 * it. Puppet moves, flags, items and party changes between those stops run in script order. A
 * one-off event is marked only after the script (including every continuation) finishes, so an
 * unsupported instruction can be retried instead of losing the event.
 *
 * Every trigger goes through `triggerModeOf` (task 40). Objects whose mode is unknown never
 * fire; their reason is recorded in the state's debug notes instead of being guessed.
 */

import {
  triggerBasisOf,
  triggerModeOf,
  type EventEffect,
  type EventNode,
  type FlagGraph,
} from "../../data/index.ts";
import { EventLayers, EventScriptExecution, type ApplyEventEffectsResult } from "./effects.ts";
import {
  cellInFront,
  findTriggeredEvents,
  finishTriggeredEvent,
  type TriggeredEvent,
} from "./events.ts";
import { isTouchJumpScript } from "./jumps.ts";
import { interactAt } from "./interactions.ts";
import { PuppetRuntime } from "./puppets.ts";
import type { GameRepository } from "./repository.ts";
import type { GameState } from "./state.ts";
import type { CellTuple } from "./types.ts";
import { seededRandom, type SimBattle } from "./battle.ts";

export interface SimStoryOptions {
  readonly graph: FlagGraph;
  readonly layers?: EventLayers;
  readonly signal?: AbortSignal;
  /** Seed shared by script random variables; separate from the battle generator. */
  readonly seed?: number;
  /** The shop screen shared with GameIO; script shops resume after it closes. */
  readonly openShop?: (shopId: number) => void;
}

interface PausedScript {
  readonly execution: EventScriptExecution;
  readonly eventId: string;
  readonly node: EventNode | null;
  readonly result: ApplyEventEffectsResult;
  /** Runs after the script finishes: pending step events, map entry, remaining event nodes. */
  readonly after: (result: ApplyEventEffectsResult) => string | null;
}

const MAX_MAP_ENTER_DEPTH = 8;

export class SimStory {
  private readonly state: GameState;
  private readonly repository: GameRepository;
  private readonly graph: FlagGraph;
  private readonly layers: EventLayers;
  private readonly signal: AbortSignal | undefined;
  private readonly battle: SimBattle;
  private readonly puppets: PuppetRuntime;
  private readonly openShop: ((shopId: number) => void) | undefined;
  private paused: PausedScript | null = null;
  private nameTextAccepted = false;
  private choiceCursor: number | null = null;
  private lastMessageKey: string | null = null;
  private readonly random: () => number;

  constructor(
    state: GameState,
    repository: GameRepository,
    battle: SimBattle,
    options: SimStoryOptions,
  ) {
    this.state = state;
    this.repository = repository;
    this.graph = options.graph;
    this.layers = options.layers ?? new EventLayers();
    this.signal = options.signal;
    this.battle = battle;
    this.random = seededRandom(options.seed ?? 1);
    this.puppets = new PuppetRuntime(state, repository);
    this.openShop = options.openShop;
  }

  /** Check the cell just stepped on; returns the walk stop reason or null. */
  step(): string | null {
    const snapshot = this.state.snapshot();
    if (snapshot.scene !== "free") return null;
    const events = findTriggeredEvents(this.state, this.repository, this.graph, {
      kind: "step",
      mapId: snapshot.position.mapId,
      cell: snapshot.position.cell,
    });
    return this.triggeredReason(this.beginEvents(events, 0), events);
  }

  /** An event exit: try its script even when the object's transport tag does not match. */
  eventExit(mapId: number, cell: CellTuple): string | null {
    const events = findTriggeredEvents(this.state, this.repository, this.graph, {
      kind: "step",
      mapId,
      cell,
      ignoreTransport: true,
    });
    return this.triggeredReason(this.beginEvents(events, 0), events);
  }

  /** A finished event still stops the walk; a script that ends leaves the scene free. */
  private triggeredReason(reason: string | null, events: readonly TriggeredEvent[]): string | null {
    if (reason !== null) return reason;
    return events.length > 0 ? stopReason(this.state) : null;
  }

  /** Check auto objects and the arrival cell after a map change. */
  mapEnter(): string | null {
    return this.enterMap(0);
  }

  /**
   * The choice currently shown, in the bridge's reply shape. Options are the game's system
   * yes/no messages (MSG_SYSTEM_099/100), not story text written here; a plan may also answer
   * by zero-based index.
   */
  currentChoice(): {
    readonly options: string[];
    readonly cursor: number;
    readonly question: string[] | null;
  } | null {
    if (this.state.snapshot().scene !== "choice") return null;
    const choice = this.paused?.result.choice;
    if (choice === undefined || choice === null) return null;
    const labels = ["MSG_SYSTEM_099", "MSG_SYSTEM_100"].map(
      (key, index) => this.repository.messageText(key) ?? String(index),
    );
    const count = Math.max(1, choice.mode);
    const options = Array.from({ length: count }, (_, index) => labels[index] ?? String(index));
    const fallback =
      choice.defaultChoice >= 0 && choice.defaultChoice < options.length ? choice.defaultChoice : 0;
    const question =
      this.lastMessageKey === null ? null : this.repository.messageText(this.lastMessageKey);
    return {
      options,
      cursor: this.choiceCursor ?? fallback,
      question: question === null ? null : question.split(/\\n|\r?\n/u),
    };
  }

  /** The plan's choose skill sends Down/Up before Enter; move the cursor, not the party. */
  choiceKey(key: string): void {
    const choice = this.paused?.result.choice;
    if (choice === undefined || choice === null) return;
    const current = this.choiceCursor ?? choice.defaultChoice;
    const next = key === "Down" || key === "Right" ? current + 1 : current - 1;
    this.choiceCursor = Math.max(0, Math.min(choice.mode - 1, next));
  }

  /** Confirm while free, while a dialog/choice/name waits. */
  confirm(): boolean {
    const scene = this.state.snapshot().scene;
    if (scene === "nameInput") {
      // The story skill sends TextEnter (accept the default text) and then Enter (confirm the
      // box). The first press only accepts; the second resumes the paused script.
      if (!this.nameTextAccepted) {
        this.nameTextAccepted = true;
        return true;
      }
      this.resumeName();
      return true;
    }
    if (scene === "choice") {
      this.resumeChoice(this.choiceCursor ?? undefined);
      return true;
    }
    if (scene === "dialog") {
      this.pageStory();
      return true;
    }
    if (scene !== "free") return false;
    const snapshot = this.state.snapshot();
    const target = cellInFront(snapshot.position.cell, snapshot.position.facing);
    const result = interactAt(
      this.state,
      this.repository,
      this.graph,
      {
        kind: "confirm",
        mapId: snapshot.position.mapId,
        cell: snapshot.position.cell,
        facing: snapshot.position.facing,
      },
      {
        layers: this.layers,
        apply: (event) => this.applyTriggered(event),
        // A touch stone's own script is the jump, not a story event; let field.ts jump it.
        ignore: (node) =>
          isTouchJumpScript(
            this.repository,
            snapshot.position.mapId,
            target,
            snapshot.position.facing,
            node.scriptName,
          ),
        ...(this.openShop === undefined ? {} : { openShop: this.openShop }),
      },
    );
    this.continueInteraction(result.events, result.applied.length);
    return result.kind !== "none" || result.events.length > 0;
  }

  /** Close one dialog page and run the paused script up to its next stop. */
  pageStory(): string {
    this.pageDialog();
    return storyStopReason(this.state);
  }

  /** Replay the after-battle part of the event whose Encount/EncountBoss just ended. */
  afterBattle(eventId: string): void {
    const paused = this.paused;
    if (paused !== null && paused.result.status === "battle") {
      if (paused.eventId !== eventId) {
        throw new Error(`假游戏战后接续对不上：停在事件 ${paused.eventId}，战斗却属于 ${eventId}`);
      }
      this.resumePaused();
      return;
    }
    const snapshot = this.state.snapshot();
    const events = findTriggeredEvents(this.state, this.repository, this.graph, {
      kind: "battle-end",
      mapId: snapshot.position.mapId,
      eventId,
    });
    this.beginEvents(events, 0);
  }

  /** A script paused at SysCall continues only after the player leaves the shop. */
  afterShop(): void {
    if (this.paused?.result.status === "shop") this.resumePaused();
  }

  /** Called by the fake clock; a timer runs the script the game bound to it. */
  onClockExpired(scripts: readonly string[]): void {
    for (const script of scripts) this.runTimerScript(script);
  }

  /**
   * A SetTimer names a script file that is not bound to a map object, so the flag graph may not
   * contain it. The repository summarizes that file; a missing or ambiguous script stops the run.
   */
  private runTimerScript(script: string): void {
    const timer = this.repository.timerEffects(script);
    if (timer.reason !== null) {
      throw new Error(`假游戏计时器 ${script} 到期，但${timer.reason}`);
    }
    if (timer.effects.length === 0) return;
    this.startScript(timer.effects, `timer:${script}`, null, (result) =>
      this.afterEvent(1)(result),
    );
  }

  private enterMap(depth: number): string | null {
    if (depth > MAX_MAP_ENTER_DEPTH) {
      throw new Error(`假游戏换图后的自动事件连续超过 ${MAX_MAP_ENTER_DEPTH} 层`);
    }
    const snapshot = this.state.snapshot();
    const map = this.repository.map(snapshot.position.mapId);
    if (map === null) return null;
    const origin = { mapId: map.id, cell: snapshot.position.cell };
    return this.runMapMain(map.id, depth, () =>
      this.enterMapTail(depth, origin.mapId, origin.cell),
    );
  }

  /** Run the map's main script under the current flags before auto objects and arrival events. */
  private runMapMain(mapId: number, depth: number, then: () => string | null): string | null {
    const binding = this.graph.bindings.find((candidate) => candidate.map.id === mapId);
    const script = binding?.mainScript;
    if (
      binding === undefined ||
      script === null ||
      script === undefined ||
      binding.mainEffects.length === 0
    ) {
      return then();
    }
    const effects: EventEffect[] = binding.mainEffects.map((effect) => ({
      scriptName: script.name,
      scriptLocation: script.file.location,
      instructionIndex: effect.instructionIndex,
      path: effect.path,
      afterBattle: false,
      effect,
    }));
    return this.startScript(effects, `map-main:${mapId}`, null, (result) => {
      if (result.mapChanged) return this.enterMap(depth + 1) ?? "map_changed";
      return then();
    });
  }

  /**
   * Auto objects and arrival events at the cell the party entered on. The cell is the one from
   * before the map main script, matching the real game's arrival trigger; a main script that
   * walks the party must not re-fire the step event it crossed.
   */
  private enterMapTail(depth: number, mapId: number, cell: CellTuple): string | null {
    const map = this.repository.map(mapId);
    if (map === null) return null;
    const autoLayers = new Set<string>();
    for (const object of map.events) {
      if (object.cell === null) continue;
      if (object.cell[0] !== cell[0]) continue;
      if (object.cell[1] !== cell[1]) continue;
      const mode = triggerModeOf(object);
      if (mode !== "auto") continue;
      if (object.layer !== null) autoLayers.add(object.layer);
      this.state.note(`地图 ${map.id} 换图后自动对象「${object.name}」：${triggerBasisOf(object)}`);
    }
    for (const layer of autoLayers) this.layers.show(layer);
    const events = findTriggeredEvents(this.state, this.repository, this.graph, {
      kind: "map-enter",
      mapId,
      cell,
    });
    return this.beginEvents(events, depth, () => (autoLayers.size > 0 ? "event" : null));
  }

  /**
   * Run a queue of triggered events. A paused script keeps the queue in its continuation, so
   * after the player answers the next event starts from exactly where the queue stopped.
   */
  private beginEvents(
    events: readonly TriggeredEvent[],
    depth: number,
    after?: () => string | null,
  ): string | null {
    if (depth > MAX_MAP_ENTER_DEPTH) {
      throw new Error(`假游戏木偶移动后的触发链超过 ${MAX_MAP_ENTER_DEPTH} 层`);
    }
    const queue = [...events];
    const run = (): string | null => {
      const event = queue.shift();
      if (event === undefined) return after?.() ?? null;
      return this.startEvent(event, (result) => {
        if (result.mapChanged) return this.enterMap(depth + 1) ?? "map_changed";
        return run();
      });
    };
    return run();
  }

  private startEvent(
    event: TriggeredEvent,
    after: (result: ApplyEventEffectsResult) => string | null,
  ): string | null {
    return this.startScript(event.effects, event.node.id, event.node, after);
  }

  private startScript(
    effects: TriggeredEvent["effects"],
    eventId: string,
    node: EventNode | null,
    after: (result: ApplyEventEffectsResult) => string | null,
  ): string | null {
    this.lastMessageKey = null;
    const execution = new EventScriptExecution(this.state, effects, {
      repository: this.repository,
      layers: this.layers,
      puppets: this.puppets,
      eventId,
      facing: this.state.snapshot().position.facing,
      randomInt: (minimum, maximum) => this.randomInt(minimum, maximum),
      signal: this.signal,
      ...(node === null || this.openShop === undefined
        ? {}
        : {
            openShop: () => {
              this.openEventShop(node);
            },
          }),
    });
    return this.handleRun(execution, eventId, node, after, execution.run());
  }

  /** One interaction event: interactions.ts calls this for each node on the target cell. */
  private applyTriggered(event: TriggeredEvent): ApplyEventEffectsResult {
    this.lastMessageKey = null;
    const execution = new EventScriptExecution(this.state, event.effects, {
      repository: this.repository,
      layers: this.layers,
      puppets: this.puppets,
      eventId: event.node.id,
      facing: this.state.snapshot().position.facing,
      randomInt: (minimum, maximum) => this.randomInt(minimum, maximum),
      signal: this.signal,
      ...(this.openShop === undefined
        ? {}
        : {
            openShop: () => {
              this.openEventShop(event.node);
            },
          }),
    });
    const result = execution.run();
    this.handleRun(execution, event.node.id, event.node, this.afterEvent(1), result);
    return result;
  }

  private openEventShop(node: EventNode): void {
    const map = this.repository.map(node.mapId);
    const clerks = (map?.npcs ?? []).filter(
      (npc) =>
        npc.shopId !== null &&
        npc.entityId === node.entityId &&
        node.cell !== null &&
        npc.cell[0] === node.cell[0] &&
        npc.cell[1] === node.cell[1],
    );
    const shopId = clerks.length === 1 ? clerks[0]?.shopId : null;
    if (shopId === null || shopId === undefined || this.openShop === undefined) {
      throw new Error(`假游戏事件 ${node.id} 的 SysCall 商店找不到唯一店员和 shopId`);
    }
    this.openShop(shopId);
  }

  private randomInt(minimum: number, maximum: number): number {
    return minimum + Math.floor(this.random() * (maximum - minimum + 1));
  }

  private handleRun(
    execution: EventScriptExecution,
    eventId: string,
    node: EventNode | null,
    after: (result: ApplyEventEffectsResult) => string | null,
    result: ApplyEventEffectsResult,
  ): string | null {
    if (result.status === "dialog") {
      this.lastMessageKey = this.state.snapshot().dialog?.lines.at(-1) ?? this.lastMessageKey;
    }
    if (result.status !== "done") {
      if (result.status === "battle" && result.battle !== null) {
        this.battle.startStoryBattle(result.battle.groupId, result.battle.boss, eventId);
      }
      this.paused = { execution, eventId, node, result, after };
      return stopReasonFor(result.status);
    }
    this.paused = null;
    this.lastMessageKey = null;
    if (node !== null) finishTriggeredEvent(this.state, node, this.repository);
    return after(result);
  }

  private resumePaused(selection?: number): string | null {
    const paused = this.paused;
    if (paused === null) throw new Error("假游戏没有暂停的事件脚本可以继续");
    const result = paused.execution.resume(selection);
    return this.handleRun(paused.execution, paused.eventId, paused.node, paused.after, result);
  }

  private resumeChoice(preferred?: number): void {
    const choice = this.paused?.result.choice;
    if (choice === undefined || choice === null) {
      throw new Error("假游戏在选项场面里没有暂存的选项");
    }
    if (!Number.isInteger(choice.defaultChoice)) {
      throw new Error(`假游戏的默认选项不是整数：${String(choice.defaultChoice)}`);
    }
    const candidate = preferred ?? choice.defaultChoice;
    const selection = candidate >= 0 && candidate < choice.mode ? candidate : 0;
    this.choiceCursor = null;
    this.lastMessageKey = null;
    this.resumePaused(selection);
  }

  /** Close the naming box with its default text and replay the rest of the paused script. */
  private resumeName(): void {
    this.nameTextAccepted = false;
    this.resumePaused();
  }

  private pageDialog(): void {
    if (!this.state.hasDialog()) return;
    this.state.closeDialogPage();
    if (this.state.snapshot().dialog !== null) return;
    if (this.paused?.result.status === "dialog") this.resumePaused();
  }

  /**
   * A confirm interaction stops at its first paused event. Append the remaining event nodes to
   * that pause's continuation, because interactAt cannot resume them itself.
   */
  private continueInteraction(events: readonly TriggeredEvent[], applied: number): void {
    const paused = this.paused;
    if (paused === null) return;
    const rest = events.slice(applied);
    if (rest.length === 0) return;
    const previous = paused.after;
    this.paused = {
      ...paused,
      after: (result) => previous(result) ?? this.beginEvents(rest, 1),
    };
  }

  private afterEvent(depth: number): (result: ApplyEventEffectsResult) => string | null {
    return (result) => {
      if (result.mapChanged) return this.enterMap(depth + 1) ?? "map_changed";
      return null;
    };
  }
}

function stopReasonFor(status: Exclude<ApplyEventEffectsResult["status"], "done">): string {
  if (status === "battle" || status === "shop") return status;
  if (status === "dialog" || status === "choice") return "dialog";
  return "event";
}

function stopReason(state: GameState): string {
  const scene = state.snapshot().scene;
  if (scene === "battle" || scene === "shop") return scene;
  if (scene === "choice" || scene === "dialog") return "dialog";
  return "event";
}

/** The `story` composite reports the screen the page stopped on, including `free`. */
function storyStopReason(state: GameState): string {
  const scene = state.snapshot().scene;
  switch (scene) {
    case "free":
      return "free";
    case "battle":
      return "battle";
    case "choice":
      return "choice";
    case "nameInput":
      return "textinput";
    case "dialog":
      return "dialog";
    default:
      return scene;
  }
}
