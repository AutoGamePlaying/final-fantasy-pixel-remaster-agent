//! One battle by rule table (task 14; control plan §4.6). Each turn reads the typed battle
//! menu, builds the strategy snapshot task 07 defines, asks the rule engine what to do, presses
//! the command/target in, handles a wipe, and writes every completed turn to the record. The
//! cross-turn state is the explicit `FightState` object, not module variables or a Game field.
//!
//! Corresponds to TypeScript `src/skills/battle/fight/fight.ts` (`docs/migration-plan.md` §3 and
//! §6 M5).

use ffpr_io::client::KeysOptions;
use ffpr_io::replies::{BattleUnit, Sample};
use ffpr_io::types::GameIO;
use serde_json::Value;
use tokio_util::sync::CancellationToken;

use crate::battle::record::{BattleGap, BattleRecordEvent, ElementLearner, battle_units};
use crate::battle::rules::{Action, ENEMY, ElementKnowledge, StrategyGap, StrategyRuntime};
use crate::menu::{MenuContext, MenuError, menu_context};

use super::act::{ActCallbacks, act};
use super::items::{held_items_with, items_for_rules};
use super::poll::{back_to_commands, turn_over};
use super::state::{
    SnapshotOfInput, battle_rows, command_ready, list_open, new_fight_state, party_wiped,
    read_menu, read_sample, snapshot_of, target_open,
};
use super::target::{alive_enemy_rows, check_casts};
use super::types::{
    ActContext, ActDecision, FightError, FightOptions, FightResult, FightState, FightTurn, Say,
};

const MENU_IDLE_MS: f64 = 2500.0;

/// Fight a battle with a rule table (`{<actor>: [rules...]}`, or the older `{<actor>: "<command>"}`).
/// Characters without rules attack. Returns `FightResult` with `ok` and `turns` saying who did what.
pub async fn fight(
    io: &dyn GameIO,
    plan: &Value,
    timeout: Option<f64>,
    mut say: Option<Say<'_>>,
    elements: Option<&dyn ElementLearner>,
    mut options: FightOptions<'_>,
    cancel: &CancellationToken,
) -> Result<FightResult, FightError> {
    let context = menu_context(io, cancel);
    let timeout = timeout.unwrap_or(300.0);
    let deadline = io.now() + timeout * 1000.0;
    let battle_started = io.now();
    let mut runtime = StrategyRuntime::new();
    let bag = held_items_with(&context).await?;
    let mut state = new_fight_state(&bag, io.now());
    let mut sample: Option<Sample> = None;
    let mut sample_loaded = false;

    while io.now() < deadline {
        let menu = read_menu(&context).await?;
        // Compare on the next command list, not during the animation: right after a command the
        // menu closes before the damage lands, so an early reading still shows the old HP.
        if let Some(learner) = elements
            && !state.pending.is_empty()
            && (command_ready(&menu) || !menu.battle)
        {
            check_casts(&state.pending, &menu, learner, &mut state.learned).await?;
            state.pending.clear();
        }
        if !menu.battle {
            return Ok(result_of(&state, &runtime, true, None));
        }
        // Only an unreadable menu side falls back to the sample; [] is a real "no rows" (task 38).
        let players: Vec<BattleUnit> = match &menu.players {
            Some(players) => players.clone(),
            None => {
                if !sample_loaded {
                    sample = read_sample(&context).await?;
                    sample_loaded = true;
                }
                sample
                    .as_ref()
                    .and_then(|s| s.battle.as_ref())
                    .and_then(|battle| battle.players.clone())
                    .unwrap_or_default()
            }
        };
        if party_wiped(&players) {
            pass_wipe_with(&context).await?;
            return Ok(result_of(&state, &runtime, false, Some("wiped".to_owned())));
        }
        if !command_ready(&menu) {
            // The current bridge sends menuState null while the battle menu is not active. Nothing
            // has the keys then, so do not press anything mid-battle. 11-24 live: the result
            // screens after a win also report menuState null and wait for Enter; with every enemy
            // down the first goblin fight stayed "active" for 10 minutes, so page the result
            // screens then.
            if menu.menu_state.is_none() {
                let enemies = menu.enemies.as_deref().unwrap_or(&[]);
                let won =
                    !enemies.is_empty() && enemies.iter().all(|enemy| enemy.hp.unwrap_or(1) <= 0);
                if won && io.now() - state.idle_since > MENU_IDLE_MS {
                    context
                        .keys(
                            &["Enter"],
                            KeysOptions {
                                gap: Some(100),
                                via: None,
                            },
                        )
                        .await?;
                    state.idle_since = io.now();
                }
                context.sleep(150).await?;
                continue;
            }
            let stuck = io.now() - state.idle_since > MENU_IDLE_MS;
            if stuck && target_open(&menu) {
                // a target cursor left open: confirm it
                context
                    .keys(
                        &["Enter"],
                        KeysOptions {
                            gap: Some(100),
                            via: None,
                        },
                    )
                    .await?;
                state.idle_since = io.now();
                continue;
            }
            if stuck && list_open(&menu) {
                // a magic list left open: back out of it
                back_to_commands(&context).await?;
                state.idle_since = io.now();
                continue;
            }
            // Enemy turns and animations; on the result screens Enter moves on. Never press it
            // while a command list is up: it would choose whatever is highlighted.
            let idle = io.now() - state.idle_since > MENU_IDLE_MS;
            if idle
                && menu.menu_state.as_deref() != Some("CommandSelecting")
                && menu.actor.as_deref().unwrap_or("").is_empty()
            {
                context
                    .keys(
                        &["Enter"],
                        KeysOptions {
                            gap: Some(100),
                            via: None,
                        },
                    )
                    .await?;
                state.idle_since = io.now();
            }
            context.sleep(150).await?;
            continue;
        }
        let actor = menu.actor.as_deref().unwrap_or("").to_owned();
        let turn = state.counts.get(&actor).copied().unwrap_or(0) + 1;
        state.counts.insert(actor.clone(), turn);
        // Task 104: the sample carries the countdown and the party's jobs/spells, which the battle
        // menu does not. Read it each turn so a countdown that starts mid-battle also counts.
        let live_sample = read_sample(&context).await?;
        let rows = battle_rows(&menu, live_sample.as_ref());
        let current_items = held_items_with(&context).await?;
        let items = items_for_rules(&current_items, &state.bag, &state.ordered);
        let events = events_of(&options);
        let snapshot = snapshot_of(SnapshotOfInput {
            menu: &menu,
            sample: live_sample.as_ref(),
            actor: &actor,
            turn,
            seconds: 0.0_f64.max((io.now() - battle_started) / 1000.0),
            items: &items,
            events: &events,
            catalog: options.catalog.clone(),
        });
        let mut taken: Option<Action> = None;
        let mut decided: Option<ActDecision> = None;
        let knowledge: Option<&dyn ElementKnowledge> =
            elements.map(|learner| learner as &dyn ElementKnowledge);
        let done = act(
            io,
            &menu,
            plan,
            ActContext {
                snapshot: &snapshot,
                rows: &rows,
                elements: knowledge,
                runtime: Some(&mut runtime),
                instinct: options.instinct,
            },
            ActCallbacks {
                on_cast: Some(&mut |casts| state.pending.extend_from_slice(casts)),
                on_action: Some(&mut |chosen| taken = Some(chosen)),
                on_decision: Some(&mut |made| decided = Some(made)),
            },
            cancel,
        )
        .await?;
        if decided.as_ref().and_then(|decision| decision.fled) == Some(true) {
            // 11-05: the escape animation is over and the battle menu is gone. Stop here rather
            // than judging a party that never finished the fight; the turn still belongs in the
            // record.
            state.turns.push(format!("{actor}→{done}"));
            if let Some(say_cb) = say.as_mut() {
                say_cb(format!("  {actor}:{done}"));
            }
            return Ok(FightResult {
                ok: true,
                error: None,
                fled: Some(true),
                fled_seconds: Some(
                    decided
                        .as_ref()
                        .and_then(|decision| decision.fled_seconds)
                        .unwrap_or(0.0),
                ),
                turns: state.turns.clone(),
                learned: state.learned.clone(),
                players: rows.players,
                enemies: rows.enemies,
                gaps: to_battle_gaps(runtime.gaps()),
            });
        }
        let mut used_item: Option<String> = None;
        if let Some(rest) = done.strip_prefix("道具:") {
            let before_arrow = rest.split('→').next().unwrap_or("");
            let item = before_arrow
                .split('(')
                .next()
                .unwrap_or("")
                .trim()
                .to_owned();
            // Items ordered this battle: ATB queues commands before they act, so the bag still
            // shows them (10-20: three potions went where one was meant).
            let count = state.ordered.get(&item).copied().unwrap_or(0) + 1;
            state.ordered.insert(item.clone(), count);
            used_item = Some(item);
        }
        state.turns.push(format!("{actor}→{done}"));
        if let Some(say_cb) = say.as_mut() {
            say_cb(format!("  {actor}:{done}"));
        }
        turn_over(&context, &actor).await?;
        state.last_players = rows.players.clone();
        state.last_enemies = rows.enemies.clone();
        if options.on_turn.is_some() || options.record.is_some() {
            let after = read_menu(&context).await?;
            let action = decided
                .as_ref()
                .map(|decision| &decision.action)
                .or(taken.as_ref());
            let living = alive_enemy_rows(&rows.enemies);
            let targeted = match action {
                None => String::new(),
                Some(action) => match &action.whom {
                    Some(whom) => whom.clone(),
                    None => match action.enemy {
                        Some(enemy_idx) => living
                            .get(enemy_idx)
                            .and_then(|enemy| enemy.name.as_deref())
                            .map(str::trim)
                            .unwrap_or("")
                            .to_owned(),
                        None if action.target == ENEMY => living
                            .first()
                            .and_then(|enemy| enemy.name.as_deref())
                            .map(str::trim)
                            .unwrap_or("")
                            .to_owned(),
                        None => String::new(),
                    },
                },
            };
            let next_enemies = match after.enemies {
                Some(ref enemies) if !enemies.is_empty() => enemies.clone(),
                _ => rows.enemies.clone(),
            };
            let next_players = match after.players {
                Some(ref players) if !players.is_empty() => players.clone(),
                _ => rows.players.clone(),
            };
            let payload = FightTurn {
                actor,
                rule: decided
                    .as_ref()
                    .map(|decision| decision.action.rule as i64)
                    .unwrap_or(0),
                condition: decided
                    .as_ref()
                    .map(|decision| decision.condition.clone())
                    .unwrap_or_default(),
                basis: decided
                    .as_ref()
                    .map(|decision| decision.basis.clone())
                    .unwrap_or_else(|| "兜底".to_owned()),
                text: decided
                    .as_ref()
                    .map(|decision| decision.text.clone())
                    .unwrap_or_default(),
                skipped: decided
                    .as_ref()
                    .map(|decision| decision.skipped.clone())
                    .unwrap_or_default(),
                command: action
                    .map(|chosen| chosen.command.clone())
                    .unwrap_or_default(),
                ability: action
                    .map(|chosen| chosen.ability.clone())
                    .unwrap_or_default(),
                target: action
                    .map(|chosen| chosen.target.clone())
                    .unwrap_or_default(),
                target_name: targeted,
                done,
                item: used_item,
                before_enemies: battle_units(&rows.enemies),
                after_enemies: battle_units(&next_enemies),
                before_players: battle_units(&rows.players),
                after_players: battle_units(&next_players),
            };
            state.last_enemies = next_enemies;
            state.last_players = next_players;
            let turn_input = options.record.as_ref().map(|_| payload.to_turn_input());
            if let Some(on_turn) = options.on_turn.as_mut() {
                on_turn(payload);
            }
            if let (Some(record), Some(input)) = (&options.record, turn_input.as_ref()) {
                record.turn(input, io.now());
            }
        }
        if let Some(record) = &options.record {
            record.note_gaps(&to_battle_gaps(runtime.gaps()));
        }
        state.idle_since = io.now();
    }
    Ok(result_of(
        &state,
        &runtime,
        false,
        Some("timeout".to_owned()),
    ))
}

fn events_of(options: &FightOptions<'_>) -> Vec<BattleRecordEvent> {
    if let Some(events) = options.events {
        return events();
    }
    options
        .record
        .as_ref()
        .map(crate::battle::record::BattleSession::recent_events)
        .unwrap_or_default()
}

fn to_battle_gaps(gaps: Vec<StrategyGap>) -> Vec<BattleGap> {
    gaps.into_iter()
        .map(|gap| BattleGap {
            item: gap.item,
            held: gap.held,
            basis: gap.basis,
            skips: gap.skips,
            error: gap.error,
        })
        .collect()
}

fn result_of(
    state: &FightState,
    runtime: &StrategyRuntime,
    ok: bool,
    error: Option<String>,
) -> FightResult {
    FightResult {
        ok,
        error,
        fled: None,
        fled_seconds: None,
        turns: state.turns.clone(),
        learned: state.learned.clone(),
        players: state.last_players.clone(),
        enemies: state.last_enemies.clone(),
        gaps: to_battle_gaps(runtime.gaps()),
    }
}

/// On a wipe screen, press confirm until the battle scene is gone. The game stops on a message
/// and waits for a key; 30 seconds at most, checking after each press so a later press cannot
/// skip a menu that has already opened.
pub async fn pass_wipe(io: &dyn GameIO, cancel: &CancellationToken) -> Result<bool, MenuError> {
    pass_wipe_with(&menu_context(io, cancel)).await
}

/// The same wipe loop with an already built client.
pub async fn pass_wipe_with(context: &MenuContext<'_>) -> Result<bool, MenuError> {
    let deadline = context.now() + 30_000.0;
    while context.now() < deadline {
        context
            .keys(
                &["Enter"],
                KeysOptions {
                    gap: Some(100),
                    via: None,
                },
            )
            .await?;
        context.sleep(500).await?;
        let menu = read_menu(context).await?;
        if !menu.battle {
            return Ok(true);
        }
    }
    Ok(false)
}
