//! Choosing one character's action in battle and pressing it in (task 14; control plan §4.6).
//! The first strategy step that holds and can be done is done; a step that cannot be done (no
//! such command, spell not learned, MP short, item missing) is backed out of and the next one
//! tried. The old loop's target and command traps are kept: `防御` (Defend) and `换列` (Row) hide
//! behind Right and Left, a list must actually open, and Enter is never pressed on the command list
//! itself.
//!
//! Corresponds to TypeScript `src/skills/battle/fight/act.ts` (`docs/migration-plan.md` §3 and
//! §6 M5).

use ffpr_data::shared::{Json, format_js_number, py_round};
use ffpr_io::replies::BattleMenu;
use ffpr_io::types::GameIO;
use serde_json::Value;
use thiserror::Error;
use tokio_util::sync::CancellationToken;

use crate::battle::record::BattleSkipped;
use crate::battle::rules::{
    AILING, Action, BEST, BattleSnapshot, ENEMY, EffectKind, Element, EnemyResistances, FALLEN,
    SELF, Situation, StepSource, Strategy, StrategyRuntime, StrategyStep, Target, WEAKEST,
    ability_candidates, cure_ailment_of, default_catalog, element_of, enemy_index, explain,
    is_version_two, normalize, strategy_for,
};
use crate::menu::{MenuContext, MenuError, menu_context, move_cursor, pick, show, steer};

use super::flee::{FLEE_CLOSE_MENU, FLEE_TIMEOUT_MS, flee_with};
use super::poll::{back_to_commands, press_key, press_until, wait_for};
use super::state::{command_ready, list_open, read_menu, situation_of_rows, target_open};
use super::target::{aim, alive_enemy_rows, casts_from, prefer_weak, resistance_of};
use super::types::{ActContext, ActDecision, ElementalCast, FleeOptions};

/// Hidden commands reachable from the command list via Right/Left (`command -> (key, state)`).
pub const HIDDEN: [(&str, (&str, &str)); 2] =
    [("防御", ("Right", "Defence")), ("换列", ("Left", "Change"))];

/// Reverse key for each hidden-command trigger.
pub const UNDO: [(&str, &str); 2] = [("Right", "Left"), ("Left", "Right")];

fn hidden_command(command: &str) -> Option<(&'static str, &'static str)> {
    HIDDEN
        .iter()
        .find_map(|&(name, pair)| (name == command).then_some(pair))
}

fn undo_key(key: &str) -> Option<&'static str> {
    UNDO.iter()
        .find_map(|&(from, to)| (from == key).then_some(to))
}

/// This rule cannot be done now (the reason is the message); try the next one.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("{message}")]
pub struct CannotDo {
    pub message: String,
}

impl CannotDo {
    pub fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

/// Error from [`choose_ability`], [`choose_item`], or an internal `attempt`: distinguishes a
/// skippable rule failure ([`CannotDo`]) from transport/cancellation errors ([`MenuError`]).
#[derive(Debug, Error)]
pub enum AttemptError {
    #[error(transparent)]
    CannotDo(#[from] CannotDo),
    #[error(transparent)]
    Menu(#[from] MenuError),
}

/// One elemental spell about to land on an enemy, remembered until the next menu reading.
pub type CastListener<'a> = &'a mut (dyn FnMut(&[ElementalCast]) + Send);

/// Optional observer callbacks invoked by [`act`].
#[derive(Default)]
pub struct ActCallbacks<'a> {
    pub on_cast: Option<CastListener<'a>>,
    pub on_action: Option<&'a mut (dyn FnMut(Action) + Send)>,
    pub on_decision: Option<&'a mut (dyn FnMut(ActDecision) + Send)>,
}

/// Do the first rule that can be done; returns what was done, with why earlier rules were
/// passed over. A 2.0 strategy and the old per-actor rule list both go through the same
/// executor (task 41); the old list is converted with `from_legacy`.
pub async fn act(
    io: &dyn GameIO,
    menu: &BattleMenu,
    table: &Value,
    context: ActContext<'_>,
    mut callbacks: ActCallbacks<'_>,
    cancel: &CancellationToken,
) -> Result<String, MenuError> {
    let menu_ctx = menu_context(io, cancel);
    let mut local_runtime = StrategyRuntime::new();
    let runtime = match context.runtime {
        Some(existing) => existing,
        None => &mut local_runtime,
    };
    let snapshot = context.snapshot;
    let rows = context.rows;
    let elements = context.elements;
    let instinct = context.instinct.unwrap_or_default();
    let character = snapshot.actor.as_deref().unwrap_or("");

    let read = if table.is_array() {
        let mut wrapped = Json::new();
        wrapped.insert(character.to_owned(), table.clone());
        strategy_for(&Value::Object(wrapped), Some(character))
    } else {
        strategy_for(table, Some(character))
    };
    let strategy = match read {
        Ok(strategy) => strategy,
        Err(errors) => {
            // Task 53: a table that cannot even be read must not break the battle.
            runtime.note_table_problem(&errors);
            Strategy::default()
        }
    };

    let situation = situation_of_rows(rows, snapshot, elements);
    runtime.observe(snapshot, io.now());
    let choice = runtime.choices(&strategy, snapshot, instinct);
    let steps = choice.steps;
    let skipped = choice.skipped;

    let mut passed: Vec<String> = Vec::new();
    let legacy = legacy_rules(table, character);
    let mut tried: Vec<BattleSkipped> = skipped
        .into_iter()
        .map(|skip| BattleSkipped {
            rule: skip.rule as i64,
            condition: skip.text.clone(),
            why: skip.why,
            basis: Some(skip.basis),
            text: Some(skip.text),
        })
        .collect();

    let mut reading = menu.clone();
    for step in &steps {
        if reading.actor.as_deref() != Some(character) {
            // Never press on: these would be someone else's commands (10-20).
            return Ok(format!("回合已经轮到别人{}", note(&passed)));
        }
        if step.action.command == "逃跑" {
            let escaped = flee_with(
                &menu_ctx,
                Some(FLEE_TIMEOUT_MS),
                FleeOptions {
                    close_menu: Some(FLEE_CLOSE_MENU),
                },
            )
            .await?;
            if escaped.fled {
                runtime.done(step, snapshot, io.now());
                let action = Action {
                    command: "逃跑".to_owned(),
                    ability: String::new(),
                    target: SELF.to_owned(),
                    whom: None,
                    enemy: None,
                    rule: step.rule_index,
                    item_id: None,
                    magic_id: None,
                };
                if let Some(on_action) = callbacks.on_action.as_mut() {
                    on_action(action.clone());
                }
                if let Some(on_decision) = callbacks.on_decision.as_mut() {
                    on_decision(ActDecision {
                        action,
                        condition: condition_for(step, legacy.as_deref(), &situation),
                        basis: step.basis.clone(),
                        text: step.text.clone(),
                        skipped: tried.clone(),
                        done: true,
                        fled: Some(true),
                        fled_seconds: Some(escaped.seconds),
                    });
                }
                return Ok(format!(
                    "逃跑成功(用了 {} 秒){}",
                    seconds_text(escaped.seconds),
                    note(&passed)
                ));
            }
            let why = format!("逃跑失败:{}", escaped.reason);
            passed.push(why.clone());
            if step.rule_index > 0 {
                let cond = condition_for(step, legacy.as_deref(), &situation);
                tried.push(BattleSkipped {
                    rule: step.rule_index as i64,
                    condition: if cond.is_empty() {
                        step.text.clone()
                    } else {
                        cond
                    },
                    why,
                    basis: Some(step.basis.clone()),
                    text: Some(step.text.clone()),
                });
            }
            back_to_commands(&menu_ctx).await?;
            continue;
        }
        if step.effect == Some(EffectKind::Revive)
            && !matches!(&step.target, Some(crate::battle::rules::Target::Unit { unit, .. }) if unit.hp <= 0)
        {
            tried.push(BattleSkipped {
                rule: step.rule_index as i64,
                condition: step.text.clone(),
                why: "没有倒下的人".to_owned(),
                basis: Some(step.basis.clone()),
                text: Some(step.text.clone()),
            });
            continue;
        }
        let action = step_action(step, snapshot);
        match attempt(
            &menu_ctx,
            &reading,
            &action,
            snapshot,
            rows,
            elements,
            &mut callbacks.on_cast,
        )
        .await
        {
            Ok(done) => {
                runtime.done(step, snapshot, io.now());
                if let Some(on_action) = callbacks.on_action.as_mut() {
                    on_action(action.clone());
                }
                if let Some(on_decision) = callbacks.on_decision.as_mut() {
                    on_decision(ActDecision {
                        action,
                        condition: condition_for(step, legacy.as_deref(), &situation),
                        basis: step.basis.clone(),
                        text: step.text.clone(),
                        skipped: tried.clone(),
                        done: true,
                        fled: None,
                        fled_seconds: None,
                    });
                }
                let suffix = if step.rule_index > 0 && step.source != StepSource::Fallback {
                    ""
                } else {
                    "(兜底)"
                };
                return Ok(format!("{done}{suffix}{}", note(&passed)));
            }
            Err(AttemptError::CannotDo(error)) => {
                let joined = format!("{}:{}", step.action.command, step.action.ability);
                let label = joined.strip_suffix(':').unwrap_or(&joined);
                let why = missing_item_why(step, &error.message)
                    .unwrap_or_else(|| format!("{label} {}", error.message));
                passed.push(why.clone());
                if step.rule_index > 0 {
                    let cond = condition_for(step, legacy.as_deref(), &situation);
                    tried.push(BattleSkipped {
                        rule: step.rule_index as i64,
                        condition: if cond.is_empty() {
                            step.text.clone()
                        } else {
                            cond
                        },
                        why,
                        basis: Some(step.basis.clone()),
                        text: Some(step.text.clone()),
                    });
                }
                runtime.note_skip(step, &error.message, snapshot);
                back_to_commands(&menu_ctx).await?;
            }
            Err(AttemptError::Menu(error)) => return Err(error),
        }
        reading = wait_for(&menu_ctx, command_ready, None).await?;
    }

    if let Some(on_decision) = callbacks.on_decision.as_mut() {
        on_decision(ActDecision {
            action: Action {
                command: "攻击".to_owned(),
                ability: String::new(),
                target: ENEMY.to_owned(),
                whom: None,
                enemy: None,
                rule: 0,
                item_id: None,
                magic_id: None,
            },
            condition: String::new(),
            basis: "兜底".to_owned(),
            text: "兜底:攻击".to_owned(),
            skipped: tried,
            done: false,
            fled: None,
            fled_seconds: None,
        });
    }
    Ok(format!("什么也没做成{}", note(&passed)))
}

/// The old per-actor rule list behind a table, for the record's value-filled condition.
fn legacy_rules(table: &Value, actor: &str) -> Option<Vec<Json>> {
    if let Some(array) = table.as_array() {
        return Some(
            array
                .iter()
                .filter_map(|v| v.as_object().cloned())
                .collect(),
        );
    }
    let obj = table.as_object()?;
    if is_version_two(obj.get("version")) {
        return None;
    }
    let normalized = normalize(table);
    let list = normalized
        .get(actor)
        .map(|rules| {
            rules
                .iter()
                .filter_map(|v| v.as_object().cloned())
                .collect()
        })
        .unwrap_or_default();
    Some(list)
}

/// A legacy rule's condition with this turn's values, as the record always showed it.
fn condition_for(
    step: &StrategyStep,
    legacy: Option<&[Json]>,
    situation: &Situation<'_>,
) -> String {
    if let Some(rules) = legacy
        && step.rule_index > 0
        && let Some(rule) = rules.get(step.rule_index - 1)
        && let Some(condition) = rule.get("if").and_then(Value::as_str)
        && !condition.trim().is_empty()
    {
        return explain(Some(condition), situation).unwrap_or_else(|_| step.condition.clone());
    }
    step.condition.clone()
}

/// The old action shape `attempt()` presses keys for, from a 2.0 step.
fn step_action(step: &StrategyStep, snapshot: &BattleSnapshot) -> Action {
    let command = step.action.command.clone();
    let catalog = snapshot
        .catalog
        .as_ref()
        .unwrap_or_else(|| default_catalog());
    let item_id = step.rule.as_ref().and_then(|rule| rule.item_id);
    let magic_id = step.rule.as_ref().and_then(|rule| rule.magic_id);
    let mut ability = step.action.ability.clone();
    if let Some(id) = item_id
        && let Some(items) = &snapshot.items
        && let Some(held) = items
            .keys()
            .find(|name| catalog.item_by_name(name).is_some_and(|item| item.id == id))
    {
        ability = held.clone();
    }
    if let Some(id) = magic_id
        && let Some(spell) = catalog.magic(id)
        && let Some(name) = spell
            .names
            .zhc
            .as_deref()
            .or(spell.names.en.as_deref())
            .or(spell.names.ja.as_deref())
    {
        ability = name.to_owned();
    }
    let mut target = ENEMY.to_owned();
    let mut whom: Option<String> = None;
    let mut enemy: Option<usize> = None;
    match &step.target {
        Some(Target::Unit { side, unit }) => {
            if *side == crate::battle::rules::Side::Ally {
                target = SELF.to_owned();
                whom = Some(unit.name.clone());
            } else {
                enemy = enemy_index(snapshot, unit);
            }
        }
        Some(Target::All {
            side: crate::battle::rules::Side::Enemy,
        }) => {
            target = ENEMY.to_owned();
        }
        _ => {}
    }
    match step.effect {
        Some(EffectKind::Revive) => {
            target = FALLEN.to_owned();
            if whom.is_none()
                && let Some(Target::Unit {
                    side: crate::battle::rules::Side::Ally,
                    unit,
                }) = &step.target
            {
                whom = Some(unit.name.clone());
            }
        }
        Some(EffectKind::Cure) => {
            target = AILING.to_owned();
        }
        Some(EffectKind::Heal) => {
            target = WEAKEST.to_owned();
        }
        None => {}
    }
    Action {
        command,
        ability,
        target,
        whom,
        enemy,
        rule: step.rule_index,
        item_id,
        magic_id,
    }
}

/// Format `想用「眼药」治黑暗,包里没有` for an out-of-stock item; `None` for other failures.
fn missing_item_why(step: &StrategyStep, message: &str) -> Option<String> {
    if step.action.command != "道具" || !message.starts_with("没有") {
        return None;
    }
    let ability = &step.action.ability;
    let ailment = if step.effect == Some(EffectKind::Cure) {
        cure_ailment_of(ability, None).unwrap_or_default()
    } else {
        String::new()
    };
    Some(if ailment.is_empty() {
        format!("想用「{ability}」,包里没有")
    } else {
        format!("想用「{ability}」治{ailment},包里没有")
    })
}

fn note(passed: &[String]) -> String {
    if passed.is_empty() {
        String::new()
    } else {
        format!("(跳过:{})", passed.join(";"))
    }
}

fn seconds_text(seconds: f64) -> String {
    format_js_number(py_round(seconds, 1))
}

/// Choose the command, the ability and the target; returns `AttemptError::CannotDo` when this
/// action cannot be done now (the caller then backs out to the command list).
async fn attempt(
    context: &MenuContext<'_>,
    initial: &BattleMenu,
    action: &Action,
    snapshot: &BattleSnapshot,
    rows: &super::types::BattleRows,
    elements: Option<&dyn crate::battle::rules::ElementKnowledge>,
    on_cast: &mut Option<CastListener<'_>>,
) -> Result<String, AttemptError> {
    let mut menu = initial.clone();
    let mut names: Vec<String> = menu
        .commands
        .iter()
        .map(|command| command.name.clone().unwrap_or_default())
        .collect();
    let mut index = pick(&names, &action.command);
    let hidden = hidden_command(&action.command);
    if index.is_none()
        && let Some((key, state)) = hidden
    {
        // Defend and row change sit behind Right / Left on the command list (10-20). With
        // several characters waiting the same key may move to another one instead (Galuf,
        // 10-20), so press once, and undo it when the command set did not change.
        press_key(context, key, Some(120)).await?;
        menu = wait_for(
            context,
            |reading| reading.command_state.as_deref() == Some(state),
            Some(0.8),
        )
        .await?;
        if menu.command_state.as_deref() != Some(state) {
            if let Some(undo) = undo_key(key) {
                press_key(context, undo, Some(120)).await?;
            }
            wait_for(context, command_ready, Some(0.8)).await?;
            return Err(CannotDo::new(format!("按 {key} 没有切出「{}」", action.command)).into());
        }
        names = menu
            .commands
            .iter()
            .map(|command| command.name.clone().unwrap_or_default())
            .collect();
        index = pick(&names, &action.command);
    }
    let Some(index) = index else {
        let available: Vec<&str> = names
            .iter()
            .map(String::as_str)
            .filter(|name| !name.is_empty())
            .collect();
        return Err(CannotDo::new(format!("没有这个指令(有:{})", available.join("、"))).into());
    };
    if menu.commands.get(index).is_some_and(|cmd| !cmd.enabled) {
        return Err(CannotDo::new("现在不能用").into());
    }
    move_cursor(context, menu.cursor.unwrap_or(0), index as i64).await?;
    // A command opens a magic list or a target cursor (Defend does neither and ends the turn).
    // 10-20/task 41: `!ready` during the menu's transition used to end this wait early, so the
    // Enter that should have opened the item list was never pressed and the turn was lost.
    // A command that opens a list must see the list, not merely a menu that is not ready yet.
    let wants_list = action.command == "道具" || !action.ability.is_empty();
    if wants_list {
        press_until(
            context,
            "Enter",
            |reading| list_open(reading) || target_open(reading),
            Some(1),
        )
        .await?;
    } else {
        press_until(
            context,
            "Enter",
            |reading| list_open(reading) || target_open(reading) || !command_ready(reading),
            Some(3),
        )
        .await?;
    }
    let mut used = names
        .get(index)
        .cloned()
        .unwrap_or_else(|| action.command.clone());
    let mut cast_spell = String::new();
    let target = resistance_of(elements, &rows.enemies, action.enemy);
    if !action.ability.is_empty() && action.command == "道具" {
        let item = choose_item(context, &action.ability).await?;
        used = format!("{used}:{item}");
    } else if !action.ability.is_empty() {
        cast_spell = choose_ability(
            context,
            &action.ability,
            actor_mp(snapshot),
            target.as_ref(),
            &action.command,
            action.magic_id,
        )
        .await?;
        used = format!("{used}:{cast_spell}");
    }
    // With the target cursor open the game has picked the enemy the spell will hit; remember
    // its HP so the next menu reading can tell an absorb (HP rose) from a normal hit.
    let aimed = aim(context, action, snapshot).await?;
    // A revive aimed at the wrong party member is worse than not acting at all (task 41).
    if !aimed {
        return Err(
            CannotDo::new(format!("没对准{}", action.whom.as_deref().unwrap_or(""))).into(),
        );
    }
    let casts = if cast_spell.is_empty() {
        Vec::new()
    } else {
        casts_from(&read_menu(context).await?, &rows.enemies, &cast_spell)
    };
    // `防御` (Defend) and `换列` (Row) have no target cursor and already ended the turn; pressing
    // Enter here would choose the next actor's highlighted command (10-20's class of bug, task 34's
    // tests).
    if hidden.is_none() {
        press_until(context, "Enter", |reading| !target_open(reading), None).await?;
    }
    if !casts.is_empty()
        && let Some(listener) = on_cast.as_mut()
    {
        listener(&casts);
    }
    let enemy_name = match action.enemy {
        None => "",
        Some(enemy_idx) => alive_enemy_rows(&rows.enemies)
            .get(enemy_idx)
            .and_then(|enemy| enemy.name.as_deref())
            .map(str::trim)
            .unwrap_or(""),
    };
    let target_suffix = match action.whom.as_deref() {
        Some(whom) if !whom.is_empty() => format!("→{whom}"),
        _ if !enemy_name.is_empty() => format!("→{enemy_name}"),
        _ => String::new(),
    };
    Ok(format!("{used}{target_suffix}"))
}

fn actor_mp(snapshot: &BattleSnapshot) -> Option<i64> {
    let actor = snapshot.actor.as_deref().unwrap_or("");
    snapshot
        .allies
        .iter()
        .find(|unit| unit.name == actor)
        .and_then(|unit| unit.mp)
}

/// Deduplicates `names` preserving first-seen order and reverses the result.
fn unique_reversed(names: &[String]) -> Vec<String> {
    let mut seen: Vec<String> = Vec::new();
    for name in names {
        if !seen.contains(name) {
            seen.push(name.clone());
        }
    }
    seen.reverse();
    seen
}

/// Highlight `wanted` in the open magic list and press Enter; returns its name. The list is
/// a grid of every slot of the magic type, three to a row, unlearned ones blank (10-20);
/// `abilities` holds the slots in order and `ability_cursor` indexes them. The learned ones,
/// with their names, are `shown`.
pub async fn choose_ability(
    context: &MenuContext<'_>,
    wanted: &str,
    mp: Option<i64>,
    target: Option<&EnemyResistances>,
    command: &str,
    magic_id: Option<i64>,
) -> Result<String, AttemptError> {
    let menu = wait_for(context, list_open, Some(1.5)).await?;
    if !list_open(&menu) {
        return Err(CannotDo::new("魔法列表没有打开").into());
    }
    // A blank slot keeps the text it last drew (Lenna's list read `冰结` (Blizzard), 10-20): only
    // names whose spell is one of this list's slots count.
    let slots: Vec<Option<i64>> = menu.abilities.iter().map(|ability| ability.id).collect();
    let shown: Vec<_> = menu
        .shown
        .iter()
        .filter(|entry| slots.contains(&entry.id))
        .collect();
    let names: Vec<String> = shown
        .iter()
        .map(|entry| {
            entry
                .name
                .as_deref()
                .map(str::trim)
                .unwrap_or("")
                .to_owned()
        })
        .collect();
    // `治疗+` / `最强` (gambit::ability_candidates): the best one known and affordable. With a
    // target, elements it absorbs or is immune to are gone and its weaknesses come first.
    // Task 104: on the summon command the opened list is itself the summon list, so `最强` takes
    // its top entry (the game lists spells weakest first) whatever the Chinese names are.
    let by_id = magic_id.and_then(|id| shown.iter().copied().find(|entry| entry.id == Some(id)));
    let best_summon = command == "召唤" && wanted == BEST;
    let all_known: Vec<String> = if let Some(entry) = by_id {
        vec![
            entry
                .name
                .as_deref()
                .map(str::trim)
                .unwrap_or(wanted)
                .to_owned(),
        ]
    } else if best_summon {
        unique_reversed(&names)
    } else {
        ability_candidates(wanted, None, command)
            .into_iter()
            .filter(|candidate| names.contains(candidate))
            .collect()
    };
    let known: Vec<String> = if let Some(entry) = by_id {
        vec![
            entry
                .name
                .as_deref()
                .map(str::trim)
                .unwrap_or(wanted)
                .to_owned(),
        ]
    } else if best_summon {
        prefer_weak(&unique_reversed(&names), target)
    } else {
        ability_candidates(wanted, target, command)
            .into_iter()
            .filter(|candidate| names.contains(candidate))
            .collect()
    };
    if known.is_empty() {
        if !all_known.is_empty()
            && let Some(resist) = target
        {
            return Err(CannotDo::new(format!(
                "目标{},不放这个属性",
                resist_reason(&all_known, resist)
            ))
            .into());
        }
        let joined = names.join("、");
        let list_text = if joined.is_empty() { "无" } else { &joined };
        return Err(CannotDo::new(format!("没学会(会的:{list_text})")).into());
    }
    let affordable: Vec<&String> = known
        .iter()
        .filter(|candidate| {
            let Some(available_mp) = mp else {
                return true;
            };
            let cost = names
                .iter()
                .position(|name| name == *candidate)
                .and_then(|idx| shown.get(idx))
                .and_then(|entry| entry.mp)
                .unwrap_or(0);
            cost <= available_mp
        })
        .collect();
    if affordable.is_empty() {
        let fallback_name = known.last().map(String::as_str).unwrap_or(wanted);
        let need = names
            .iter()
            .position(|name| name == fallback_name)
            .and_then(|idx| shown.get(idx))
            .and_then(|entry| entry.mp);
        return Err(CannotDo::new(format!("MP 不够({} > {})", show(&need), show(&mp))).into());
    }
    let chosen_name = affordable.first().map(|s| s.as_str()).unwrap_or(wanted);
    let k = names.iter().position(|name| name == chosen_name);
    let entry = k.and_then(|idx| shown.get(idx)).copied();
    let slot_index = entry.and_then(|e| slots.iter().position(|slot_id| *slot_id == e.id));
    let Some(slot_index) = slot_index else {
        return Err(CannotDo::new("光标移不过去").into());
    };
    if !steer(
        || async { Ok(read_menu(context).await?.ability_cursor) },
        |key| async move { press_key(context, key, Some(120)).await },
        slot_index as i64,
        None,
    )
    .await?
    {
        return Err(CannotDo::new("光标移不过去").into());
    }
    press_until(context, "Enter", target_open, None).await?;
    Ok(k.and_then(|idx| names.get(idx).cloned())
        .unwrap_or_else(|| wanted.to_owned()))
}

/// Why the known spells were all refused, e.g. `吸收冰、无效火`.
fn resist_reason(candidates: &[String], target: &EnemyResistances) -> String {
    let mut absorbed: Vec<Element> = Vec::new();
    let mut immune: Vec<Element> = Vec::new();
    for spell in candidates {
        let Some(element) = element_of(spell) else {
            continue;
        };
        if target.absorb.contains(&element) && !absorbed.contains(&element) {
            absorbed.push(element);
        }
        if target.immune.contains(&element) && !immune.contains(&element) {
            immune.push(element);
        }
    }
    let mut parts: Vec<String> = Vec::new();
    if !absorbed.is_empty() {
        let joined: Vec<&str> = absorbed.iter().map(|e| e.as_str()).collect();
        parts.push(format!("吸收{}", joined.join("、")));
    }
    if !immune.is_empty() {
        let joined: Vec<&str> = immune.iter().map(|e| e.as_str()).collect();
        parts.push(format!("无效{}", joined.join("、")));
    }
    if parts.is_empty() {
        "不吃这些属性".to_owned()
    } else {
        parts.join("、")
    }
}

/// Highlight `wanted` in the open item list (what is held, in list order, and the cursor) and
/// press Enter; returns its name.
pub async fn choose_item(context: &MenuContext<'_>, wanted: &str) -> Result<String, AttemptError> {
    let mut menu = wait_for(
        context,
        |reading| reading.item_state.as_deref() == Some("UseSelect") && !reading.items.is_empty(),
        Some(0.9),
    )
    .await?;
    if menu.item_state.as_deref() != Some("UseSelect") || menu.items.is_empty() {
        // The Enter that should have opened the list may have landed in its inputWait. Retry once,
        // and only from the command list: pressing Enter on a stray window chooses things.
        if command_ready(&read_menu(context).await?) {
            press_until(
                context,
                "Enter",
                |reading| list_open(reading) || target_open(reading),
                Some(1),
            )
            .await?;
            menu = wait_for(
                context,
                |reading| {
                    reading.item_state.as_deref() == Some("UseSelect") && !reading.items.is_empty()
                },
                Some(0.9),
            )
            .await?;
        }
    }
    if menu.item_state.as_deref() != Some("UseSelect") || menu.items.is_empty() {
        return Err(CannotDo::new("道具列表没有打开").into());
    }
    let items = &menu.items;
    let names: Vec<String> = items
        .iter()
        .map(|item| item.name.as_deref().map(str::trim).unwrap_or("").to_owned())
        .collect();
    let Some(k) = pick(&names, wanted) else {
        return Err(CannotDo::new(format!("没有「{wanted}」")).into());
    };
    if items.get(k).and_then(|item| item.count).unwrap_or(0) <= 0 {
        return Err(CannotDo::new(format!("没有「{wanted}」")).into());
    }
    if !steer(
        || async { Ok(read_menu(context).await?.item_cursor) },
        |key| async move { press_key(context, key, Some(120)).await },
        k as i64,
        None,
    )
    .await?
    {
        return Err(CannotDo::new("光标移不过去").into());
    }
    press_until(context, "Enter", target_open, None).await?;
    Ok(names.get(k).cloned().unwrap_or_else(|| wanted.to_owned()))
}
