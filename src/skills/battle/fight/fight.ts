/**
 * One battle by rule table (task 14; control plan §4.6). Each turn reads the typed battle
 * menu, builds the strategy snapshot task 07 defines, asks the rule engine what to do, presses
 * the command/target in, handles a wipe, and writes every completed turn to the record. The
 * cross-turn state is the explicit FightState object, not module variables or a Game field.
 * Corresponds to docs/migration-plan.md §3 and §6 M5; migrated from the old repository's
 * engine/skills/battle.ts.
 */

import type { GameIO, Sample } from "../../../io/index.ts";
import type { MenuContext } from "../../menu/context.ts";
import { menuContext } from "../../menu/context.ts";
import { battleUnits } from "../record/index.ts";
import type { BattleRecordEvent, ElementLearner } from "../record/index.ts";
import { StrategyRuntime, type Action } from "../rules/index.ts";
import * as gambit from "../rules/index.ts";
import { act } from "./act.ts";
import { heldItemsWith, itemsForRules } from "./items.ts";
import { backToCommands, turnOver } from "./poll.ts";
import { aliveEnemyRows, checkCasts } from "./target.ts";
import {
  battleRows,
  commandReady,
  listOpen,
  partyWiped,
  readMenu,
  readSample,
  snapshotOf,
  targetOpen,
} from "./state.ts";
import type {
  ActDecision,
  BattleRows,
  FightOptions,
  FightResult,
  FightState,
  FightTurn,
} from "./types.ts";
import { newFightState } from "./state.ts";

const MENU_IDLE_MS = 2500;

/**
 * Fight a battle with a rule table (`{<actor>: [rules...]}`, or the older `{<actor>: "<command>"}`).
 * Characters without rules attack. Returns {"ok", "turns"}; turns say who did what.
 */
export async function fight(
  io: GameIO,
  plan: unknown,
  timeout = 300,
  say: (line: string) => void = () => undefined,
  elements: ElementLearner | null = null,
  options: FightOptions = {},
): Promise<FightResult> {
  const context = menuContext(io);
  const deadline = io.now() + timeout * 1000;
  const battleStarted = io.now();
  const runtime = new StrategyRuntime();
  const bag = await heldItemsWith(context);
  const state = newFightState(bag, io.now());
  let sample: Sample | null = null;
  let sampleLoaded = false;
  const loadSample = async (): Promise<Sample | null> => {
    if (!sampleLoaded) {
      sample = await readSample(context);
      sampleLoaded = true;
    }
    return sample;
  };
  while (io.now() < deadline) {
    const menu = await readMenu(context);
    // Compare on the next command list, not during the animation: right after a command the
    // menu closes before the damage lands, so an early reading still shows the old HP.
    if (elements !== null && state.pending.length > 0 && (commandReady(menu) || !menu.battle)) {
      await checkCasts(state.pending, menu, elements, state.learned);
      state.pending.length = 0;
    }
    if (!menu.battle) return resultOf(state, runtime, true);
    // Only an unreadable menu side falls back to the sample; [] is a real "no rows" (task 38).
    let players = menu.players;
    if (players === null) {
      const older = await loadSample();
      players = older?.battle?.players ?? [];
    }
    if (partyWiped(players)) {
      await passWipeWith(context);
      return resultOf(state, runtime, false, "wiped");
    }
    if (!commandReady(menu)) {
      // The current bridge sends menuState null while the battle menu is not active. Nothing
      // has the keys then, so do not press anything mid-battle. 11-24 live: the result screens
      // after a win also report menuState null and wait for Enter; with every enemy down the
      // first goblin fight stayed "active" for 10 minutes, so page the result screens then.
      if (menu.menuState === null) {
        const enemies = menu.enemies ?? [];
        const won = enemies.length > 0 && enemies.every((enemy) => (enemy.hp ?? 1) <= 0);
        if (won && io.now() - state.idleSince > MENU_IDLE_MS) {
          await context.client.keys(["Enter"], { gap: 100 });
          state.idleSince = io.now();
        }
        await io.sleep(150);
        continue;
      }
      const stuck = io.now() - state.idleSince > MENU_IDLE_MS;
      if (stuck && targetOpen(menu)) {
        // a target cursor left open: confirm it
        await context.client.keys(["Enter"], { gap: 100 });
        state.idleSince = io.now();
        continue;
      }
      if (stuck && listOpen(menu)) {
        // a magic list left open: back out of it
        await backToCommands(context);
        state.idleSince = io.now();
        continue;
      }
      // Enemy turns and animations; on the result screens Enter moves on. Never press it
      // while a command list is up: it would choose whatever is highlighted.
      const idle = io.now() - state.idleSince > MENU_IDLE_MS;
      if (idle && menu.menuState !== "CommandSelecting" && (menu.actor ?? "") === "") {
        await context.client.keys(["Enter"], { gap: 100 });
        state.idleSince = io.now();
      }
      await io.sleep(150);
      continue;
    }
    const actor = menu.actor ?? "";
    const turn = (state.counts.get(actor) ?? 0) + 1;
    state.counts.set(actor, turn);
    // Task 104: the sample carries the countdown and the party's jobs/spells, which the battle
    // menu does not. Read it each turn so a countdown that starts mid-battle also counts.
    const liveSample = await readSample(context);
    const rows: BattleRows = battleRows(menu, liveSample);
    const currentItems = await heldItemsWith(context);
    const ordered = Object.fromEntries(state.ordered);
    const items = itemsForRules(currentItems, state.bag, ordered);
    const snapshot = snapshotOf({
      menu,
      sample: liveSample,
      actor,
      turn,
      seconds: Math.max(0, (io.now() - battleStarted) / 1000),
      items,
      events: eventsOf(options),
      ...(options.catalog === undefined ? {} : { catalog: options.catalog }),
    });
    const taken: { action: Action | null } = { action: null };
    const decided: { value: ActDecision | null } = { value: null };
    const done = await act(
      io,
      menu,
      plan,
      {
        snapshot,
        rows,
        elements,
        runtime,
        ...(options.instinct === undefined ? {} : { instinct: options.instinct }),
      },
      (casts) => {
        state.pending.push(...casts);
      },
      (chosen) => {
        taken.action = chosen;
      },
      (made) => {
        decided.value = made;
      },
    );
    if (decided.value?.fled === true) {
      // 11-05: the escape animation is over and the battle menu is gone. Stop here rather than
      // judging a party that never finished the fight; the turn still belongs in the record.
      state.turns.push(`${actor}→${done}`);
      say(`  ${actor}:${done}`);
      return {
        ok: true,
        fled: true,
        fledSeconds: decided.value.fledSeconds ?? 0,
        turns: [...state.turns],
        learned: [...state.learned],
        players: rows.players,
        enemies: rows.enemies,
        gaps: runtime.gaps(),
      };
    }
    let usedItem: string | null = null;
    if (done.startsWith("道具:")) {
      const item = (done.slice("道具:".length).split("→")[0] ?? "").split("(")[0] ?? "";
      usedItem = item.trim();
      // Items ordered this battle: ATB queues commands before they act, so the bag still shows
      // them (10-20: three potions went where one was meant).
      state.ordered.set(usedItem, (state.ordered.get(usedItem) ?? 0) + 1);
    }
    state.turns.push(`${actor}→${done}`);
    say(`  ${actor}:${done}`);
    await turnOver(context, actor);
    state.lastPlayers = rows.players;
    state.lastEnemies = rows.enemies;
    if (options.onTurn !== undefined || options.record !== undefined) {
      const after = await readMenu(context);
      const afterEnemies = after.enemies;
      const afterPlayers = after.players;
      const action = decided.value?.action ?? taken.action;
      const living = aliveEnemyRows(rows.enemies);
      const targeted =
        action === null
          ? ""
          : (action.whom ??
            (action.enemy !== null
              ? (living[action.enemy]?.name?.trim() ?? "")
              : action.target === gambit.ENEMY
                ? (living[0]?.name?.trim() ?? "")
                : ""));
      const nextEnemies =
        afterEnemies !== null && afterEnemies.length > 0 ? afterEnemies : rows.enemies;
      const nextPlayers =
        afterPlayers !== null && afterPlayers.length > 0 ? afterPlayers : rows.players;
      const payload: FightTurn = {
        actor,
        rule: decided.value?.action.rule ?? 0,
        condition: decided.value?.condition ?? "",
        basis: decided.value?.basis ?? "兜底",
        text: decided.value?.text ?? "",
        skipped: decided.value?.skipped ?? [],
        command: action?.command ?? "",
        ability: action?.ability ?? "",
        target: action?.target ?? "",
        targetName: targeted,
        done,
        item: usedItem,
        beforeEnemies: battleUnits(rows.enemies),
        afterEnemies: battleUnits(nextEnemies),
        beforePlayers: battleUnits(rows.players),
        afterPlayers: battleUnits(nextPlayers),
      };
      state.lastEnemies = nextEnemies;
      state.lastPlayers = nextPlayers;
      options.onTurn?.(payload);
      options.record?.turn(payload, io.now());
    }
    options.record?.noteGaps(runtime.gaps());
    state.idleSince = io.now();
  }
  return resultOf(state, runtime, false, "timeout");
}

function eventsOf(options: FightOptions): readonly BattleRecordEvent[] {
  if (options.events !== undefined) return options.events();
  return options.record?.recentEvents() ?? [];
}

function resultOf(
  state: FightState,
  runtime: StrategyRuntime,
  ok: boolean,
  error?: string,
): FightResult {
  return {
    ok,
    ...(error === undefined ? {} : { error }),
    turns: [...state.turns],
    learned: [...state.learned],
    players: state.lastPlayers,
    enemies: state.lastEnemies,
    gaps: runtime.gaps(),
  };
}

/**
 * On a wipe screen, press confirm until the battle scene is gone. The game stops on a message
 * and waits for a key; 30 seconds at most, checking after each press so a later press cannot
 * skip a menu that has already opened.
 */
export async function passWipe(io: GameIO): Promise<boolean> {
  return await passWipeWith(menuContext(io));
}

/** The same wipe loop with an already built client. */
export async function passWipeWith(context: MenuContext): Promise<boolean> {
  const deadline = context.io.now() + 30_000;
  while (context.io.now() < deadline) {
    await context.client.keys(["Enter"], { gap: 100 });
    await context.io.sleep(500);
    const menu = await readMenu(context);
    if (!menu.battle) return true;
  }
  return false;
}
