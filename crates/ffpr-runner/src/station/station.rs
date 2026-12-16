//! One station, dispatched to the existing primitives (`docs/game-split.md` §2.3 all `plan*`
//! ports, §3.5 `runStation`, §4 `runner/station`, §5 task J and §7 items 1, 2, 4, 5, 6, 8).
//! The runner resolves the plan's data reference, walks/travels, calls interact/story/battle/
//! recovery/grind/shop, and returns a discriminated result. It never matches names, never parses
//! Chinese skill text for control flow and never calls a model.
//!
//! Corresponds to TypeScript `src/runner/station/station.ts`.

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::sync::{Arc, Mutex, PoisonError};

use ffpr_data::script::BoundObjectKind;
use ffpr_data::{
    Cell, EventNode, GameData, GameMap, MonsterRow, ScriptEffectPayload, TriggerMode, map_by_id,
    monsters_by_book_id,
};
use ffpr_io::create_game_client;
use ffpr_skills::battle::rules::Strategy;
use ffpr_skills::grind::loop_::grind;
use ffpr_skills::grind::{
    GrindBlockedReason, GrindContext, GrindOptions, GrindReport, GrindTarget,
};
use ffpr_skills::interact::{
    EvidenceEffect, InteractApproach, InteractHandoffReason, InteractOptions, InteractResult,
    InteractionKind, InteractionTarget, NavigateOverrides,
};
use ffpr_skills::interact_at;
use ffpr_skills::move_::{
    BattleStepResult, FightFuture, FightHook, MoveSession, NavigateError, ReadPositionOptions,
    ReadPositionResult, SayHook, read_position,
};
use ffpr_skills::recovery::{
    HealPartyOptions, HealPartyResult, RecoveryPointTarget, RestAtOptions, RestResult, RestTarget,
    UsePointOptions, UsePointResult, heal_party, rest_at, use_point,
};
use ffpr_skills::story::{ChoiceOption, StoryChoice, StoryScene, choose_option};
use ffpr_skills::travel::{TravelOptions, ensure_entry_transport};
use tokio_util::sync::CancellationToken;

use crate::log::{RunEventInput, RunEventType, RunStationResult};
use crate::plan::{
    ChapterGrowthTarget, EventReference, NpcReference, PlanBoss, PlanChoose, PlanStation,
    PlanStationAction, SegmentPlan, StationTarget,
};

use super::battle::{
    BattleRunKind, FightCurrentOptions as StationFightCurrentOptions, battle_hooks_for,
    fight_current,
};
use super::context::with_segment;
use super::observe::{
    Observation, PartyHealth, PartyLevel, observe, read_party_health, read_party_levels,
};
use super::purchases::buy_at_shop;
use super::reach::{ReachCellOptions, ReachOutcome, reach_cell, reach_map};
use super::resolve::{
    ResolveOutcome, ResolvedBoss, ResolvedInteract, ResolvedTarget, describe_reference,
    resolve_target,
};
use super::scene::{
    SettleAction, SettleActionKind, SettleFailureReason, SettleOptions, SettleOutcome,
    settle_scene, wait_for_step_event,
};
use super::types::{
    RunnerContext, SayFn, StationContext, StationError, StationEvidence, StationEvidenceKind,
    StationFailureReason, StationHandlingNeed, StationOutcome, already_done, done, evidence,
    failure, needs_handling,
};

/// Options for [`run_station`]; `handoff_to` is the next station known to answer a visible choice.
#[derive(Debug, Clone, Default)]
pub struct StationRunOptions {
    pub handoff_to: Option<PlanStation>,
}

fn error_text(error: &dyn std::fmt::Display) -> String {
    error.to_string()
}

fn effect_kind(effect: &EvidenceEffect) -> StationEvidenceKind {
    match effect {
        EvidenceEffect::ChestFlag { .. } => StationEvidenceKind::Chest,
        EvidenceEffect::ItemGained { .. } | EvidenceEffect::ItemLost { .. } => {
            StationEvidenceKind::Item
        }
        EvidenceEffect::EntityChanged { .. }
        | EvidenceEffect::PositionChanged { .. }
        | EvidenceEffect::SceneChanged { .. } => StationEvidenceKind::Position,
        EvidenceEffect::MapChanged { .. } => StationEvidenceKind::Map,
        EvidenceEffect::Dialog { .. } | EvidenceEffect::DialogPages { .. } => {
            StationEvidenceKind::Dialog
        }
        EvidenceEffect::Choice { .. } => StationEvidenceKind::Choice,
        EvidenceEffect::Battle { .. } => StationEvidenceKind::Battle,
        EvidenceEffect::Shop { .. } | EvidenceEffect::Menu { .. } => StationEvidenceKind::Menu,
    }
}

fn evidence_from_effects(effects: &[EvidenceEffect]) -> Vec<StationEvidence> {
    effects
        .iter()
        .map(|effect| evidence(effect_kind(effect), effect.detail().to_owned()))
        .collect()
}

fn interaction_evidence(result: &InteractResult) -> Vec<StationEvidence> {
    match result {
        InteractResult::Failed(_) => Vec::new(),
        InteractResult::Done(value) => evidence_from_effects(&value.effects),
        InteractResult::AlreadyDone(value) => {
            let rows = evidence_from_effects(&value.effects);
            if rows.is_empty() {
                vec![evidence(StationEvidenceKind::Chest, value.detail.clone())]
            } else {
                rows
            }
        }
        InteractResult::Handoff(value) => evidence_from_effects(&value.effects),
        InteractResult::Uncertain(value) => evidence_from_effects(&value.effects),
    }
}

fn interact_failure_reason(result: &InteractResult) -> StationFailureReason {
    let InteractResult::Failed(value) = result else {
        return StationFailureReason::InteractFailed;
    };
    match value.reason {
        ffpr_skills::interact::InteractFailedReason::WrongMap => StationFailureReason::WrongMap,
        ffpr_skills::interact::InteractFailedReason::Unreachable => {
            StationFailureReason::Unreachable
        }
        ffpr_skills::interact::InteractFailedReason::TargetMissing => {
            StationFailureReason::TargetUnresolved
        }
        ffpr_skills::interact::InteractFailedReason::StoryFailed
        | ffpr_skills::interact::InteractFailedReason::StoryStuck
        | ffpr_skills::interact::InteractFailedReason::StoryTimeout
        | ffpr_skills::interact::InteractFailedReason::FieldHelp => {
            StationFailureReason::StoryFailed
        }
        ffpr_skills::interact::InteractFailedReason::ReadFailed => StationFailureReason::ReadFailed,
        ffpr_skills::interact::InteractFailedReason::KeysFailed
        | ffpr_skills::interact::InteractFailedReason::FacingFailed
        | ffpr_skills::interact::InteractFailedReason::UnexpectedScene => {
            StationFailureReason::InteractFailed
        }
    }
}

fn settle_failure(settle: &SettleOutcome, prior: &[StationEvidence]) -> StationOutcome {
    match settle {
        SettleOutcome::Free { observation, .. } => {
            if !prior.is_empty() {
                StationOutcome::Done(done(prior.to_vec(), observation.detail.clone()))
            } else {
                StationOutcome::Failed(failure(
                    StationFailureReason::NoEffect,
                    "场面空了,但没有动作证据",
                    true,
                ))
            }
        }
        SettleOutcome::Choice { choice, .. } => StationOutcome::NeedsHandling(needs_handling(
            StationHandlingNeed::UnansweredChoice,
            format!("出现选项,计划没有回答:{}", choice.options.join("、")),
            prior.to_vec(),
            Some(choice.clone()),
        )),
        SettleOutcome::Failed {
            reason,
            detail,
            retryable,
            ..
        } => {
            let mapped = match reason {
                SettleFailureReason::BattleFailed => StationFailureReason::BattleFailed,
                SettleFailureReason::ReadFailed => StationFailureReason::ReadFailed,
                SettleFailureReason::StoryFailed | SettleFailureReason::MenuFailed => {
                    StationFailureReason::StoryFailed
                }
            };
            StationOutcome::Failed(failure(mapped, detail.clone(), *retryable))
        }
        SettleOutcome::NeedsHandling { need, detail, .. } => StationOutcome::NeedsHandling(
            needs_handling(*need, detail.clone(), prior.to_vec(), None),
        ),
    }
}

fn question_summary(choice: &StoryChoice) -> Option<String> {
    let lines: Vec<String> = choice
        .question
        .as_ref()
        .map(|question| {
            question
                .lines
                .iter()
                .filter(|line| !line.trim().is_empty())
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    if lines.is_empty() {
        None
    } else {
        Some(lines.join(" / "))
    }
}

fn question_text(choice: &StoryChoice) -> String {
    let options = if choice.options.is_empty() {
        "(空)".to_owned()
    } else {
        choice.options.join("、")
    };
    format!(
        "{};选项:{}",
        question_summary(choice).unwrap_or_else(|| "没有读到问题".to_owned()),
        options
    )
}

fn same_cell(left: Option<Cell>, right: Option<Cell>) -> bool {
    left == right
}

fn same_target(left: &StationTarget, right: &StationTarget) -> bool {
    match (left, right) {
        (StationTarget::Map(left), StationTarget::Map(right)) => left.map_id == right.map_id,
        (StationTarget::Event(left), StationTarget::Event(right)) => {
            left.map_id == right.map_id
                && left.file == right.file
                && left.entity_id == right.entity_id
        }
        (StationTarget::Npc(left), StationTarget::Npc(right)) => {
            left.map_id == right.map_id
                && left.file == right.file
                && left.entity_id == right.entity_id
        }
        (StationTarget::Chest(left), StationTarget::Chest(right)) => {
            left.map_id == right.map_id && left.flag_id == right.flag_id
        }
        (StationTarget::HiddenItem(left), StationTarget::HiddenItem(right)) => {
            left.map_id == right.map_id
                && left.flag_id == right.flag_id
                && same_cell(left.cell, right.cell)
                && left.content_id == right.content_id
        }
        (StationTarget::Shop(left), StationTarget::Shop(right)) => left.shop_id == right.shop_id,
        (StationTarget::Boss(left), StationTarget::Boss(right)) => left.group_id == right.group_id,
        (StationTarget::Exit(left), StationTarget::Exit(right)) => {
            left.map_id == right.map_id
                && same_cell(Some(left.cell), Some(right.cell))
                && left.to_map == right.to_map
                && left.to_point == right.to_point
        }
        (StationTarget::SavePoint(left), StationTarget::SavePoint(right)) => {
            left.map_id == right.map_id && same_cell(Some(left.cell), Some(right.cell))
        }
        (StationTarget::RestorePoint(left), StationTarget::RestorePoint(right)) => {
            left.map_id == right.map_id && same_cell(Some(left.cell), Some(right.cell))
        }
        _ => false,
    }
}

fn reference_key(target: &StationTarget) -> String {
    serde_json::to_string(target).unwrap_or_default()
}

fn node_reference(context: &StationContext<'_>, node: &EventNode) -> Option<StationTarget> {
    let entity_id = node.entity_id?;
    let layer = node.layer.as_deref()?;
    if matches!(
        node.object_kind,
        BoundObjectKind::Event | BoundObjectKind::Exit
    ) {
        return Some(StationTarget::Event(EventReference {
            map_id: node.map_id,
            file: format!("{layer}.json"),
            entity_id,
            name: None,
        }));
    }
    let map: Option<&GameMap> = context.data.maps.iter().find(|map| map.id == node.map_id);
    let npc = map?
        .npcs
        .iter()
        .find(|candidate| candidate.entity_id == Some(entity_id))?;
    Some(StationTarget::Npc(NpcReference {
        map_id: node.map_id,
        file: npc.file.clone(),
        entity_id,
        name: None,
    }))
}

struct ChoiceSource {
    reference: StationTarget,
    script_name: String,
}

fn choice_reference(
    context: &StationContext<'_>,
    station: &PlanStation,
    observation: &Observation,
) -> Option<ChoiceSource> {
    let map_id = observation.map_id?;
    let cell = observation.cell?;
    let [x, y] = cell;
    let mut cells: Vec<Cell> = vec![[x, y]];
    if let Some(facing) = observation.facing.as_deref() {
        let front = match facing {
            "Up" => Some([x, y - 1]),
            "Down" => Some([x, y + 1]),
            "Left" => Some([x - 1, y]),
            "Right" => Some([x + 1, y]),
            _ => None,
        };
        if let Some(front) = front {
            cells.push(front);
        }
    }
    let mut candidates: HashMap<String, ChoiceSource> = HashMap::new();
    if let Some(graph) = context.graph {
        for node in &graph.nodes {
            if node.map_id != map_id {
                continue;
            }
            if !node
                .effects
                .iter()
                .any(|entry| matches!(entry.effect.payload, ScriptEffectPayload::Choice { .. }))
            {
                continue;
            }
            let Some(node_cell) = node.cell else {
                continue;
            };
            if !cells.contains(&node_cell) {
                continue;
            }
            let Some(reference) = node_reference(context, node) else {
                continue;
            };
            let key = reference_key(&reference);
            candidates.insert(
                key,
                ChoiceSource {
                    reference,
                    script_name: node.script_name.clone(),
                },
            );
        }
    }
    if matches!(
        station.target,
        StationTarget::Event(_) | StationTarget::Npc(_)
    ) && let Some(planned) = candidates.get(&reference_key(&station.target))
    {
        return Some(ChoiceSource {
            reference: planned.reference.clone(),
            script_name: planned.script_name.clone(),
        });
    }
    if candidates.len() == 1 {
        candidates.into_values().next()
    } else {
        None
    }
}

async fn with_choice_report(
    context: &StationContext<'_>,
    station: &PlanStation,
    outcome: StationOutcome,
    cancel: &CancellationToken,
) -> Result<StationOutcome, StationError> {
    let StationOutcome::NeedsHandling(value) = outcome else {
        return Ok(outcome);
    };
    if value.need != StationHandlingNeed::UnansweredChoice {
        return Ok(StationOutcome::NeedsHandling(value));
    }
    let observation = match Box::pin(observe(context.io, cancel)).await {
        Ok(observation) => observation,
        Err(error) => {
            return Ok(StationOutcome::NeedsHandling(needs_handling(
                value.need,
                format!("{}；来源事件读取失败:{}", value.detail, error_text(&error)),
                value.evidence,
                value.choice,
            )));
        }
    };
    let choice = value.choice.clone().or_else(|| match &observation.scene {
        StoryScene::Choice(scene) => Some(scene.choice.clone()),
        _ => None,
    });
    let Some(choice) = choice else {
        return Ok(StationOutcome::NeedsHandling(value));
    };
    let source = choice_reference(context, station, &observation);
    let source_text = match source {
        None => "来源事件：当前地图和格子找不到唯一的选项脚本".to_owned(),
        Some(source) => format!(
            "来源事件:{}（{}）",
            reference_key(&source.reference),
            source.script_name
        ),
    };
    let question = if value.detail.contains("选项:") {
        String::new()
    } else {
        format!("；{}", question_text(&choice))
    };
    Ok(StationOutcome::NeedsHandling(needs_handling(
        value.need,
        format!("{}；{}{}", value.detail, source_text, question),
        value.evidence,
        Some(choice),
    )))
}

fn choice_option_of(choose: &PlanChoose) -> ChoiceOption {
    match choose {
        PlanChoose::Index(index) => ChoiceOption::Index(*index),
        PlanChoose::Text(text) => ChoiceOption::Text(text.clone()),
    }
}

fn plan_choose_text(choose: &PlanChoose) -> String {
    match choose {
        PlanChoose::Index(index) => index.to_string(),
        PlanChoose::Text(text) => text.clone(),
    }
}

async fn answer_choice(
    context: &StationContext<'_>,
    station: &PlanStation,
    choice: &StoryChoice,
    prior: &[StationEvidence],
    next_station: Option<&PlanStation>,
    cancel: &CancellationToken,
) -> Result<StationOutcome, StationError> {
    let Some(plan_choose) = station.choose.as_ref() else {
        return Ok(StationOutcome::NeedsHandling(needs_handling(
            StationHandlingNeed::UnansweredChoice,
            format!("计划没回答这个选项:{}", question_text(choice)),
            prior.to_vec(),
            Some(choice.clone()),
        )));
    };
    let selected = match Box::pin(choose_option(
        context.io,
        choice_option_of(plan_choose),
        cancel,
    ))
    .await
    {
        Ok(result) => result,
        Err(error) => {
            return Ok(StationOutcome::NeedsHandling(needs_handling(
                StationHandlingNeed::UnansweredChoice,
                format!(
                    "计划答案「{}」选不了:{};{}",
                    plan_choose_text(plan_choose),
                    error_text(&error),
                    question_text(choice)
                ),
                prior.to_vec(),
                Some(choice.clone()),
            )));
        }
    };
    let selected_option = selected.option;
    let selected_index = selected.index;
    let choice_evidence = match question_summary(choice) {
        None => format!("选择了「{selected_option}」({selected_index})"),
        Some(answered) => {
            format!("回答「{answered}」：选择了「{selected_option}」({selected_index})")
        }
    };
    let mut rows = prior.to_vec();
    rows.push(evidence(StationEvidenceKind::Choice, choice_evidence));
    let settled = Box::pin(settle_scene(context, SettleOptions::default(), cancel)).await?;
    match &settled {
        SettleOutcome::Free { .. } => Ok(StationOutcome::Done(done(
            rows,
            format!("选项「{selected_option}」已确认"),
        ))),
        SettleOutcome::Choice {
            choice: next_choice,
            ..
        } => {
            if station.do_action == PlanStationAction::Choose
                && next_station.is_some_and(|next| {
                    next.do_action == PlanStationAction::Choose
                        && same_target(&station.target, &next.target)
                })
            {
                let follow_up =
                    question_summary(next_choice).unwrap_or_else(|| "没有读到问题".to_owned());
                let note = format!("又出现选项：{follow_up}，交给下一站");
                rows.push(evidence(StationEvidenceKind::Choice, note.clone()));
                return Ok(StationOutcome::Done(done(
                    rows,
                    format!("选项「{selected_option}」已确认；{note}"),
                )));
            }
            Ok(StationOutcome::NeedsHandling(needs_handling(
                StationHandlingNeed::UnansweredChoice,
                format!(
                    "选了「{selected_option}」后又出现选项:{}",
                    question_text(next_choice)
                ),
                rows,
                Some(next_choice.clone()),
            )))
        }
        _ => Ok(settle_failure(&settled, &rows)),
    }
}

fn trigger_failure(
    trigger_mode: Option<TriggerMode>,
    trigger_basis: Option<&str>,
) -> Option<StationOutcome> {
    if trigger_mode != Some(TriggerMode::Unknown) {
        return None;
    }
    Some(StationOutcome::Failed(failure(
        StationFailureReason::TargetUnresolved,
        format!(
            "这个对象的触发方式数据层判不了:{}",
            trigger_basis.unwrap_or("数据层没有给出依据")
        ),
        false,
    )))
}

async fn fight_interruption(
    context: &StationContext<'_>,
    cancel: &CancellationToken,
) -> Result<Option<StationOutcome>, StationError> {
    let fight = Box::pin(fight_current(
        context.io,
        cancel,
        context,
        StationFightCurrentOptions {
            kind: BattleRunKind::Normal,
            ..Default::default()
        },
    ))
    .await?;
    if fight.won {
        Ok(None)
    } else {
        Ok(Some(StationOutcome::Failed(failure(
            StationFailureReason::BattleFailed,
            fight.detail,
            false,
        ))))
    }
}

#[allow(clippy::large_enum_variant)]
enum ReachAttempt {
    Reached(ReachOutcome),
    Lost(StationOutcome),
}

async fn reach_fighting<F, Fut>(
    context: &StationContext<'_>,
    cancel: &CancellationToken,
    mut reach: F,
) -> Result<ReachAttempt, StationError>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Result<ReachOutcome, StationError>>,
{
    let mut reached = reach().await?;
    for _ in 0..3 {
        let battle_handoff = matches!(
            &reached,
            ReachOutcome::Handoff { handoff, .. }
                if handoff.reason == InteractHandoffReason::Battle
        );
        if !battle_handoff {
            return Ok(ReachAttempt::Reached(reached));
        }
        if let Some(lost) = Box::pin(fight_interruption(context, cancel)).await? {
            return Ok(ReachAttempt::Lost(lost));
        }
        reached = reach().await?;
    }
    Ok(ReachAttempt::Reached(reached))
}

fn reach_handoff(reached: &ReachOutcome) -> Option<StationOutcome> {
    let ReachOutcome::Handoff { handoff, detail } = reached else {
        return None;
    };
    let rows = evidence_from_effects(&handoff.effects);
    match handoff.reason {
        InteractHandoffReason::Choice => match &handoff.scene {
            StoryScene::Choice(scene) => Some(StationOutcome::NeedsHandling(needs_handling(
                StationHandlingNeed::UnansweredChoice,
                detail.clone(),
                rows,
                Some(scene.choice.clone()),
            ))),
            _ => Some(StationOutcome::NeedsHandling(needs_handling(
                StationHandlingNeed::OffPlan,
                detail.clone(),
                rows,
                None,
            ))),
        },
        InteractHandoffReason::Shop => Some(StationOutcome::NeedsHandling(needs_handling(
            StationHandlingNeed::Shop,
            detail.clone(),
            rows,
            None,
        ))),
        InteractHandoffReason::Menu => Some(StationOutcome::NeedsHandling(needs_handling(
            StationHandlingNeed::Menu,
            detail.clone(),
            rows,
            None,
        ))),
        InteractHandoffReason::Gameover => Some(StationOutcome::NeedsHandling(needs_handling(
            StationHandlingNeed::Gameover,
            detail.clone(),
            rows,
            None,
        ))),
        InteractHandoffReason::Title => Some(StationOutcome::NeedsHandling(needs_handling(
            StationHandlingNeed::Title,
            detail.clone(),
            rows,
            None,
        ))),
        InteractHandoffReason::Battle | InteractHandoffReason::Naming => {
            Some(StationOutcome::NeedsHandling(needs_handling(
                StationHandlingNeed::OffPlan,
                detail.clone(),
                rows,
                None,
            )))
        }
    }
}

async fn reach_or_stop<F, Fut>(
    context: &StationContext<'_>,
    cancel: &CancellationToken,
    reach: F,
) -> Result<Option<StationOutcome>, StationError>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Result<ReachOutcome, StationError>>,
{
    let attempt = Box::pin(reach_fighting(context, cancel, reach)).await?;
    let reached = match attempt {
        ReachAttempt::Lost(lost) => return Ok(Some(lost)),
        ReachAttempt::Reached(reached) => reached,
    };
    if let Some(handling) = reach_handoff(&reached) {
        return Ok(Some(handling));
    }
    if let ReachOutcome::Failed {
        reason,
        detail,
        retryable,
    } = reached
    {
        return Ok(Some(StationOutcome::Failed(failure(
            reason, detail, retryable,
        ))));
    }
    Ok(None)
}

async fn run_automatic(
    context: &StationContext<'_>,
    station: &PlanStation,
    target_map_id: i64,
    cancel: &CancellationToken,
) -> Result<StationOutcome, StationError> {
    if let Some(stop) = Box::pin(reach_or_stop(context, cancel, || {
        reach_map(context, cancel, target_map_id, None, None)
    }))
    .await?
    {
        return Ok(stop);
    }
    let settled = Box::pin(settle_scene(context, SettleOptions::default(), cancel)).await?;
    if let SettleOutcome::Free { observation, .. } = &settled {
        return Ok(StationOutcome::Done(done(
            vec![evidence(
                StationEvidenceKind::Position,
                observation.detail.clone(),
            )],
            format!("触发方式是自动,换图后等它发生:{}", observation.detail),
        )));
    }
    if let SettleOutcome::Choice { choice, .. } = &settled {
        return Box::pin(answer_choice(context, station, choice, &[], None, cancel)).await;
    }
    Ok(settle_failure(&settled, &[]))
}

fn say_hook(say: Option<&SayFn>) -> Option<SayHook<'_>> {
    say.map(|say| {
        let say = say.clone();
        SayHook::new(move |line: &str| say(line))
    })
}

fn rebind_fight<'a: 'b, 'b>(hook: &FightHook<'a>) -> FightHook<'b> {
    let original = hook.clone();
    FightHook::new(move || {
        let original = original.clone();
        let future: FightFuture<'b> = Box::pin(async move { original.call().await });
        future
    })
}

fn station_fight_hook<'a>(
    context: &StationContext<'a>,
    cancel: &CancellationToken,
    options: StationFightCurrentOptions,
) -> FightHook<'a> {
    let context = StationContext::clone(context);
    let cancel = cancel.clone();
    FightHook::new(move || {
        let context = context.clone();
        let cancel = cancel.clone();
        let options = options.clone();
        Box::pin(async move {
            let result = Box::pin(fight_current(context.io, &cancel, &context, options))
                .await
                .map_err(|error| NavigateError::Failed(error.to_string()))?;
            Ok(BattleStepResult {
                ok: result.ok,
                detail: result.detail,
            })
        }) as FightFuture<'a>
    })
}

fn interact_options<'a>(
    context: &'a StationContext<'_>,
    cancel: &'a CancellationToken,
    target: &InteractionTarget,
    kind: BattleRunKind,
    boss_tables: Option<Vec<Strategy>>,
    session: &'a mut MoveSession,
) -> InteractOptions<'a> {
    let fight = station_fight_hook(
        context,
        cancel,
        StationFightCurrentOptions {
            kind,
            boss_tables,
            ..Default::default()
        },
    );
    let mut options = InteractOptions::new(context.data);
    options.approach = Some(if target.kind == InteractionKind::Trigger {
        InteractApproach::OnTarget
    } else {
        InteractApproach::Adjacent
    });
    options.session = Some(session);
    options.move_ = Some(NavigateOverrides {
        battle: Some(battle_hooks_for(&context.segment)),
        ..Default::default()
    });
    options.fight = Some(rebind_fight(&fight));
    options.say = say_hook(context.say.as_ref());
    options
}

async fn ensure_target_transport(
    context: &StationContext<'_>,
    target: &ResolvedInteract,
    cancel: &CancellationToken,
) -> Result<Option<StationOutcome>, StationError> {
    let position = Box::pin(read_position(
        context.io,
        cancel,
        ReadPositionOptions::default(),
    ))
    .await?;
    match position {
        ReadPositionResult::Unknown { reason, .. } => {
            return Ok(Some(StationOutcome::Failed(failure(
                StationFailureReason::ReadFailed,
                format!("读位置失败:{}", reason.detail),
                true,
            ))));
        }
        ReadPositionResult::Ready { position } => {
            if position.map != Some(target.map_id)
                && let Some(stop) = Box::pin(reach_or_stop(context, cancel, || {
                    reach_map(context, cancel, target.map_id, None, None)
                }))
                .await?
            {
                return Ok(Some(stop));
            }
        }
    }
    let mut session = context
        .session
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone();
    let mut travel = TravelOptions::new(context.data);
    travel.battle = Some(battle_hooks_for(&context.segment));
    let say = match context.say.as_ref() {
        Some(say) => {
            let say = say.clone();
            SayHook::new(move |line: &str| say(line))
        }
        None => SayHook::new(|_| {}),
    };
    let stop = Box::pin(ensure_entry_transport(
        context.io,
        cancel,
        &travel,
        &mut session,
        &say,
        target.map_id,
        target.cell,
    ))
    .await
    .map_err(|error| StationError::Message(error.to_string()));
    *context
        .session
        .lock()
        .unwrap_or_else(PoisonError::into_inner) = session;
    let stop = stop?;
    match stop {
        None => Ok(None),
        Some(stop) => Ok(Some(StationOutcome::Failed(failure(
            StationFailureReason::MoveFailed,
            stop.detail().to_owned(),
            true,
        )))),
    }
}

async fn settle_after_interact(
    context: &StationContext<'_>,
    station: &PlanStation,
    acted: &InteractResult,
    kind: BattleRunKind,
    boss_tables: Option<Vec<Strategy>>,
    cancel: &CancellationToken,
) -> Result<StationOutcome, StationError> {
    let rows = interaction_evidence(acted);
    if matches!(
        acted,
        InteractResult::Failed(_) | InteractResult::Uncertain(_)
    ) {
        let reason = if matches!(acted, InteractResult::Uncertain(_)) {
            StationFailureReason::NoEffect
        } else {
            interact_failure_reason(acted)
        };
        return Ok(StationOutcome::Failed(failure(
            reason,
            acted.detail().to_owned(),
            true,
        )));
    }
    if let InteractResult::Handoff(handoff) = acted {
        match handoff.reason {
            InteractHandoffReason::Choice => match &handoff.scene {
                StoryScene::Choice(scene) => {
                    return Box::pin(answer_choice(
                        context,
                        station,
                        &scene.choice,
                        &rows,
                        None,
                        cancel,
                    ))
                    .await;
                }
                _ => {
                    return Ok(StationOutcome::NeedsHandling(needs_handling(
                        StationHandlingNeed::OffPlan,
                        handoff.detail.clone(),
                        rows,
                        None,
                    )));
                }
            },
            InteractHandoffReason::Battle => {
                let fight = Box::pin(fight_current(
                    context.io,
                    cancel,
                    context,
                    StationFightCurrentOptions {
                        kind,
                        boss_tables,
                        ..Default::default()
                    },
                ))
                .await?;
                if !fight.won {
                    return Ok(StationOutcome::Failed(failure(
                        if kind == BattleRunKind::Boss {
                            StationFailureReason::BossLost
                        } else {
                            StationFailureReason::BattleFailed
                        },
                        fight.detail.clone(),
                        false,
                    )));
                }
                let mut evidence_rows = rows;
                evidence_rows.push(evidence(StationEvidenceKind::Battle, fight.detail.clone()));
                return Ok(StationOutcome::Done(done(evidence_rows, fight.detail)));
            }
            _ => {}
        }
        let need = match handoff.reason {
            InteractHandoffReason::Gameover => StationHandlingNeed::Gameover,
            InteractHandoffReason::Title => StationHandlingNeed::Title,
            InteractHandoffReason::Menu => StationHandlingNeed::Menu,
            InteractHandoffReason::Shop => StationHandlingNeed::Shop,
            _ => StationHandlingNeed::OffPlan,
        };
        return Ok(StationOutcome::NeedsHandling(needs_handling(
            need,
            handoff.detail.clone(),
            rows,
            None,
        )));
    }
    let settled = Box::pin(settle_scene(
        context,
        SettleOptions {
            boss_tables,
            ..Default::default()
        },
        cancel,
    ))
    .await?;
    match &settled {
        SettleOutcome::Free { .. } => {
            if rows.is_empty() {
                return Ok(StationOutcome::Failed(failure(
                    StationFailureReason::NoEffect,
                    format!("动作没有证据:{}", acted.detail()),
                    true,
                )));
            }
            if matches!(acted, InteractResult::AlreadyDone(_)) {
                Ok(StationOutcome::AlreadyDone(already_done(
                    rows,
                    acted.detail().to_owned(),
                )))
            } else {
                Ok(StationOutcome::Done(done(rows, acted.detail().to_owned())))
            }
        }
        SettleOutcome::Choice { choice, .. } => {
            Box::pin(answer_choice(context, station, choice, &rows, None, cancel)).await
        }
        _ => Ok(settle_failure(&settled, &rows)),
    }
}

fn settle_action_evidence_kind(kind: SettleActionKind) -> StationEvidenceKind {
    match kind {
        SettleActionKind::Dialog | SettleActionKind::Naming => StationEvidenceKind::Dialog,
        SettleActionKind::Battle => StationEvidenceKind::Battle,
        SettleActionKind::Menu => StationEvidenceKind::Menu,
        SettleActionKind::Loading => StationEvidenceKind::Position,
    }
}

fn settle_observation(settled: &SettleOutcome) -> Option<&Observation> {
    match settled {
        SettleOutcome::Free { observation, .. }
        | SettleOutcome::Choice { observation, .. }
        | SettleOutcome::NeedsHandling { observation, .. } => Some(observation),
        SettleOutcome::Failed { observation, .. } => observation.as_ref(),
    }
}

async fn run_step(
    context: &StationContext<'_>,
    station: &PlanStation,
    target: &ResolvedInteract,
    cancel: &CancellationToken,
) -> Result<StationOutcome, StationError> {
    if let Some(transport) = Box::pin(ensure_target_transport(context, target, cancel)).await? {
        return Ok(transport);
    }
    let attempt = Box::pin(reach_fighting(context, cancel, || {
        Box::pin(reach_cell(
            context,
            cancel,
            target.map_id,
            target.cell,
            ReachCellOptions {
                kind: BattleRunKind::Normal,
                step_event_cells: target.trigger_cells.clone(),
                ..Default::default()
            },
        ))
    }))
    .await?;
    let reached = match attempt {
        ReachAttempt::Lost(lost) => return Ok(lost),
        ReachAttempt::Reached(reached) => reached,
    };
    if let Some(handling) = reach_handoff(&reached) {
        return Ok(handling);
    }
    let mut settled = Box::pin(settle_scene(context, SettleOptions::default(), cancel)).await?;
    if let SettleOutcome::Choice { choice, .. } = &settled {
        return Box::pin(answer_choice(context, station, choice, &[], None, cancel)).await;
    }
    if settled.kind() != "free" {
        return Ok(settle_failure(&settled, &[]));
    }
    if let ReachOutcome::Failed {
        reason,
        detail,
        retryable,
    } = &reached
        && *reason != StationFailureReason::StoryFailed
    {
        return Ok(StationOutcome::Failed(failure(
            *reason,
            detail.clone(),
            *retryable,
        )));
    }
    if settled.actions().is_empty() {
        let initial = settle_observation(&settled).cloned();
        if let Some(initial) = initial
            && let Some(delayed) = Box::pin(wait_for_step_event(context, initial, cancel)).await?
        {
            settled = delayed;
            if let SettleOutcome::Choice { choice, .. } = &settled {
                return Box::pin(answer_choice(context, station, choice, &[], None, cancel)).await;
            }
            if settled.kind() != "free" {
                return Ok(settle_failure(&settled, &[]));
            }
        }
    }
    let step_detail = format!(
        "踩上地图 {} 的 ({},{}) 触发格",
        target.map_id, target.cell[0], target.cell[1]
    );
    let actions: &[SettleAction] = settled.actions();
    let extra_evidence: Vec<StationEvidence> = actions
        .iter()
        .map(|action| {
            evidence(
                settle_action_evidence_kind(action.kind),
                action.detail.clone(),
            )
        })
        .collect();
    let detail = if actions.is_empty() {
        step_detail.clone()
    } else {
        format!(
            "{step_detail}（{}）",
            actions
                .iter()
                .map(|action| action.detail.as_str())
                .collect::<Vec<_>>()
                .join("、")
        )
    };
    let mut rows = vec![evidence(StationEvidenceKind::Position, step_detail)];
    rows.extend(extra_evidence);
    Ok(StationOutcome::Done(done(rows, detail)))
}

async fn run_interact_station(
    context: &StationContext<'_>,
    station: &PlanStation,
    target: &ResolvedInteract,
    cancel: &CancellationToken,
) -> Result<StationOutcome, StationError> {
    if let Some(blocked) = trigger_failure(target.trigger_mode, target.trigger_basis.as_deref()) {
        return Ok(blocked);
    }
    if target.trigger_mode == Some(TriggerMode::Auto) {
        return Box::pin(run_automatic(context, station, target.map_id, cancel)).await;
    }
    if target.trigger_mode == Some(TriggerMode::Step) {
        return Box::pin(run_step(context, station, target, cancel)).await;
    }
    if let Some(transport) = Box::pin(ensure_target_transport(context, target, cancel)).await? {
        return Ok(transport);
    }
    if let Some(stop) = Box::pin(reach_or_stop(context, cancel, || {
        reach_map(context, cancel, target.map_id, Some(target.cell), None)
    }))
    .await?
    {
        return Ok(stop);
    }
    let interacted = {
        let mut session = context
            .session
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let options = interact_options(
            context,
            cancel,
            &target.interaction,
            BattleRunKind::Normal,
            None,
            &mut session,
        );
        let result = Box::pin(interact_at(
            context.io,
            cancel,
            target.interaction.clone(),
            options,
        ))
        .await
        .map_err(|error| StationError::Message(error.to_string()));
        *context
            .session
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = session;
        result?
    };
    let mut acted = interacted;
    if matches!(
        &acted,
        InteractResult::Handoff(handoff) if handoff.reason == InteractHandoffReason::Battle
    ) {
        if let Some(lost) = Box::pin(fight_interruption(context, cancel)).await? {
            return Ok(lost);
        }
        let mut session = context
            .session
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let options = interact_options(
            context,
            cancel,
            &target.interaction,
            BattleRunKind::Normal,
            None,
            &mut session,
        );
        let result = Box::pin(interact_at(
            context.io,
            cancel,
            target.interaction.clone(),
            options,
        ))
        .await
        .map_err(|error| StationError::Message(error.to_string()));
        *context
            .session
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = session;
        acted = result?;
    }
    Box::pin(settle_after_interact(
        context,
        station,
        &acted,
        BattleRunKind::Normal,
        None,
        cancel,
    ))
    .await
}

async fn run_open(
    context: &StationContext<'_>,
    station: &PlanStation,
    target: &ResolvedInteract,
    cancel: &CancellationToken,
) -> Result<StationOutcome, StationError> {
    if let Some(transport) = Box::pin(ensure_target_transport(context, target, cancel)).await? {
        return Ok(transport);
    }
    if let Some(stop) = Box::pin(reach_or_stop(context, cancel, || {
        reach_map(context, cancel, target.map_id, Some(target.cell), None)
    }))
    .await?
    {
        return Ok(stop);
    }
    let acted = {
        let mut session = context
            .session
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let options = interact_options(
            context,
            cancel,
            &target.interaction,
            BattleRunKind::Normal,
            None,
            &mut session,
        );
        let result = Box::pin(interact_at(
            context.io,
            cancel,
            target.interaction.clone(),
            options,
        ))
        .await
        .map_err(|error| StationError::Message(error.to_string()));
        *context
            .session
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = session;
        result?
    };
    let mut acted = acted;
    if matches!(
        &acted,
        InteractResult::Handoff(handoff) if handoff.reason == InteractHandoffReason::Battle
    ) {
        if let Some(lost) = Box::pin(fight_interruption(context, cancel)).await? {
            return Ok(lost);
        }
        let mut session = context
            .session
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let options = interact_options(
            context,
            cancel,
            &target.interaction,
            BattleRunKind::Normal,
            None,
            &mut session,
        );
        let result = Box::pin(interact_at(
            context.io,
            cancel,
            target.interaction.clone(),
            options,
        ))
        .await
        .map_err(|error| StationError::Message(error.to_string()));
        *context
            .session
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = session;
        acted = result?;
    }
    let rows = interaction_evidence(&acted);
    if matches!(acted, InteractResult::AlreadyDone(_)) {
        let mut event = RunEventInput::new(RunEventType::Chest);
        event.item = target.name.clone();
        event.opened = Some(true);
        event.note = Some(acted.detail().to_owned());
        event.map = Some(Some(target.map_id));
        event.cell = Some(Some(target.cell));
        context.log.record(event);
        return Ok(StationOutcome::AlreadyDone(already_done(
            rows,
            acted.detail().to_owned(),
        )));
    }
    if matches!(
        acted,
        InteractResult::Failed(_) | InteractResult::Uncertain(_)
    ) {
        let reason = if matches!(acted, InteractResult::Uncertain(_)) {
            StationFailureReason::NoEffect
        } else {
            interact_failure_reason(&acted)
        };
        return Ok(StationOutcome::Failed(failure(
            reason,
            acted.detail().to_owned(),
            true,
        )));
    }
    if let InteractResult::Handoff(handoff) = &acted {
        let need = match handoff.reason {
            InteractHandoffReason::Gameover => StationHandlingNeed::Gameover,
            InteractHandoffReason::Title => StationHandlingNeed::Title,
            InteractHandoffReason::Menu => StationHandlingNeed::Menu,
            _ => StationHandlingNeed::OffPlan,
        };
        return Ok(StationOutcome::NeedsHandling(needs_handling(
            need,
            handoff.detail.clone(),
            rows,
            None,
        )));
    }
    if rows.is_empty() {
        return Ok(StationOutcome::Failed(failure(
            StationFailureReason::NoEffect,
            format!("宝箱动作没有证据:{}", acted.detail()),
            true,
        )));
    }
    let gained = interaction_item_gain(&acted);
    let mut event = RunEventInput::new(RunEventType::Chest);
    event.item = match &gained {
        Some((item, _)) => Some(item.clone()),
        None => target.name.clone(),
    };
    if let Some((_, count)) = &gained {
        event.count = Some(*count);
    }
    event.opened = Some(true);
    event.note = Some(acted.detail().to_owned());
    event.map = Some(Some(target.map_id));
    event.cell = Some(Some(target.cell));
    context.log.record(event);
    let settled = Box::pin(settle_scene(context, SettleOptions::default(), cancel)).await?;
    match &settled {
        SettleOutcome::Free { .. } => {
            Ok(StationOutcome::Done(done(rows, acted.detail().to_owned())))
        }
        SettleOutcome::Choice { choice, .. } => {
            Box::pin(answer_choice(context, station, choice, &rows, None, cancel)).await
        }
        _ => Ok(settle_failure(&settled, &rows)),
    }
}

fn interaction_item_gain(acted: &InteractResult) -> Option<(String, i64)> {
    let effects = match acted {
        InteractResult::Done(value) => &value.effects,
        InteractResult::AlreadyDone(value) => &value.effects,
        InteractResult::Handoff(value) => &value.effects,
        InteractResult::Uncertain(value) => &value.effects,
        InteractResult::Failed(_) => return None,
    };
    effects.iter().find_map(|effect| match effect {
        EvidenceEffect::ItemGained { item, count, .. } => Some((item.clone(), *count)),
        _ => None,
    })
}

async fn run_move(
    context: &StationContext<'_>,
    target: &ResolvedTarget,
    cancel: &CancellationToken,
) -> Result<StationOutcome, StationError> {
    if let ResolvedTarget::Map(_) = target {
        let map_id = target.map_id();
        if let Some(stop) = Box::pin(reach_or_stop(context, cancel, || {
            reach_map(context, cancel, map_id, None, None)
        }))
        .await?
        {
            return Ok(stop);
        }
        return Ok(StationOutcome::Done(done(
            vec![evidence(
                StationEvidenceKind::Map,
                format!("到了地图 {map_id}"),
            )],
            format!("到了地图 {map_id}"),
        )));
    }
    let map_id = target.map_id();
    let Some(cell) = target.cell() else {
        return Ok(StationOutcome::Failed(failure(
            StationFailureReason::InvalidStation,
            "移动站目标没有格子",
            false,
        )));
    };
    if let Some(stop) = Box::pin(reach_or_stop(context, cancel, || {
        reach_cell(
            context,
            cancel,
            map_id,
            cell,
            ReachCellOptions {
                kind: BattleRunKind::Normal,
                ..Default::default()
            },
        )
    }))
    .await?
    {
        return Ok(stop);
    }
    Ok(StationOutcome::Done(done(
        vec![evidence(
            StationEvidenceKind::Position,
            format!("到了地图 {map_id} ({},{})", cell[0], cell[1]),
        )],
        format!("到了地图 {map_id} 的 ({},{})", cell[0], cell[1]),
    )))
}

/// Resolve a grind station's bestiary/blue-magic/battle-count stop conditions.
pub fn grind_targets(data: &GameData, station: &PlanStation) -> Result<Vec<GrindTarget>, String> {
    let Some(until) = station.until.as_ref() else {
        return Ok(Vec::new());
    };
    let mut targets: Vec<GrindTarget> = Vec::new();
    if let Some(bestiary) = until.bestiary.as_ref()
        && !bestiary.is_empty()
    {
        let mut monster_ids: Vec<i64> = Vec::new();
        for book_id in bestiary {
            let rows: Vec<MonsterRow> = monsters_by_book_id(data, *book_id)
                .values
                .into_iter()
                .filter(|row| row.name.as_deref() != Some("？？？？"))
                .collect();
            let mut ids: Vec<i64> = Vec::new();
            for row in rows {
                if !ids.contains(&row.id) {
                    ids.push(row.id);
                }
            }
            let Some(first) = ids.first().copied() else {
                return Err(format!("图鉴 {book_id} 号没有可刷的怪物"));
            };
            if ids.len() != 1 {
                return Err(format!(
                    "图鉴 {book_id} 号对应 {} 个怪物编号，不能任选一条",
                    ids.len()
                ));
            }
            monster_ids.push(first);
        }
        targets.push(GrindTarget::Bestiary { monster_ids });
    }
    if let Some(blue_magic) = until.blue_magic.as_ref()
        && !blue_magic.is_empty()
    {
        targets.push(GrindTarget::BlueMagic {
            magic_ids: blue_magic.clone(),
        });
    }
    if let Some(battles) = until.battles {
        targets.push(GrindTarget::Battles { count: battles });
    }
    Ok(targets)
}

fn grind_failure(report: &GrindReport) -> StationOutcome {
    match report.kind() {
        "done" => StationOutcome::Done(done(
            vec![evidence(StationEvidenceKind::Battle, report.detail.clone())],
            report.detail.clone(),
        )),
        "budget" => StationOutcome::Failed(failure(
            StationFailureReason::GrindFailed,
            report.detail.clone(),
            true,
        )),
        "blocked" => {
            let retryable = matches!(
                report.blocked_reason(),
                Some(GrindBlockedReason::BattleFailed | GrindBlockedReason::Wiped)
            );
            StationOutcome::Failed(failure(
                StationFailureReason::GrindFailed,
                report.detail.clone(),
                retryable,
            ))
        }
        _ => StationOutcome::Failed(failure(
            StationFailureReason::ReadFailed,
            report.detail.clone(),
            true,
        )),
    }
}

async fn run_grind(
    context: &StationContext<'_>,
    target: &ResolvedTarget,
    station: &PlanStation,
    cancel: &CancellationToken,
) -> Result<StationOutcome, StationError> {
    if matches!(target.kind(), "shop" | "boss") {
        return Ok(StationOutcome::Failed(failure(
            StationFailureReason::InvalidStation,
            format!("{} 不能当刷怪地点", target.kind()),
            false,
        )));
    }
    let map_id = target.map_id();
    if let Some(stop) = Box::pin(reach_or_stop(context, cancel, || {
        reach_map(context, cancel, map_id, target.cell(), None)
    }))
    .await?
    {
        return Ok(stop);
    }
    let targets = match grind_targets(context.data, station) {
        Ok(targets) => targets,
        Err(error) => {
            return Ok(StationOutcome::Failed(failure(
                StationFailureReason::TargetUnresolved,
                error,
                false,
            )));
        }
    };
    if targets.is_empty() {
        return Ok(StationOutcome::Failed(failure(
            StationFailureReason::InvalidStation,
            "刷怪站没有图鉴/青魔法/场数目标",
            false,
        )));
    }
    let found = map_by_id(context.data, map_id);
    let Some(found_map) = found.value else {
        return Ok(StationOutcome::Failed(failure(
            StationFailureReason::TargetUnresolved,
            found
                .reason
                .unwrap_or_else(|| "地图没有解析出来".to_owned()),
            false,
        )));
    };
    let mut session = context
        .session
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone();
    let say = say_hook(context.say.as_ref());
    let options = GrindOptions {
        map_id,
        area_id: found_map.area_id,
        targets,
        max_minutes: station.until.as_ref().and_then(|until| until.minutes),
        battle: Some(battle_hooks_for(&context.segment)),
        session: Some(&mut session),
        say: say.clone(),
        ..Default::default()
    };
    let mut grind_context = GrindContext::new(context.data);
    grind_context.say = say;
    let result = Box::pin(grind(context.io, cancel, options, grind_context)).await;
    *context
        .session
        .lock()
        .unwrap_or_else(PoisonError::into_inner) = session;
    let report = result.map_err(|error| StationError::Message(error.to_string()))?;
    Ok(grind_failure(&report))
}

/// Run one pre-segment chapter growth target with `skills/grind`.
pub async fn run_growth(
    context: &RunnerContext<'_>,
    segment: &SegmentPlan,
    growth: &ChapterGrowthTarget,
    cancel: &CancellationToken,
) -> Result<StationOutcome, StationError> {
    let station_context = with_segment(context, segment.clone());
    let found = map_by_id(context.data, growth.where_map.map_id);
    let Some(found_map) = found.value else {
        return Ok(StationOutcome::Failed(failure(
            StationFailureReason::TargetUnresolved,
            found
                .reason
                .unwrap_or_else(|| format!("地图 {} 没有解析出来", growth.where_map.map_id)),
            false,
        )));
    };
    let mut targets: Vec<GrindTarget> = Vec::new();
    if let Some(level) = growth.level {
        targets.push(GrindTarget::Level { level });
    }
    if let Some(gil) = growth.gil {
        targets.push(GrindTarget::Gil { amount: gil });
    }
    if targets.is_empty() {
        return Ok(StationOutcome::Failed(failure(
            StationFailureReason::InvalidStation,
            "成长目标没有等级或金钱目标",
            false,
        )));
    }
    if let Some(stop) = Box::pin(reach_or_stop(&station_context, cancel, || {
        reach_map(
            &station_context,
            cancel,
            growth.where_map.map_id,
            None,
            None,
        )
    }))
    .await?
    {
        return Ok(stop);
    }
    let mut session = station_context
        .session
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone();
    let say = say_hook(station_context.say.as_ref());
    let options = GrindOptions {
        map_id: growth.where_map.map_id,
        area_id: found_map.area_id,
        targets,
        max_minutes: Some(growth.max_minutes),
        battle: Some(battle_hooks_for(segment)),
        session: Some(&mut session),
        say: say.clone(),
        ..Default::default()
    };
    let mut grind_context = GrindContext::new(context.data);
    grind_context.say = say;
    let result = Box::pin(grind(context.io, cancel, options, grind_context)).await;
    *station_context
        .session
        .lock()
        .unwrap_or_else(PoisonError::into_inner) = session;
    let report = result.map_err(|error| StationError::Message(error.to_string()))?;
    Ok(grind_failure(&report))
}

fn heal_evidence(
    before: Option<i64>,
    after: Option<i64>,
    detail: impl Into<String>,
) -> Vec<StationEvidence> {
    let mut rows = vec![evidence(StationEvidenceKind::Heal, detail)];
    if before.is_some() || after.is_some() {
        let before_text = before.map_or_else(|| "?".to_owned(), |value| value.to_string());
        let after_text = after.map_or_else(|| "?".to_owned(), |value| value.to_string());
        rows.push(evidence(
            StationEvidenceKind::Heal,
            format!("队伍最低 HP {before_text}% → {after_text}%"),
        ));
    }
    rows
}

fn rest_detail(result: &RestResult) -> &str {
    match result {
        RestResult::Rested { detail, .. }
        | RestResult::Incomplete { detail, .. }
        | RestResult::Failed { detail, .. }
        | RestResult::Unknown { detail, .. } => detail,
    }
}

fn use_point_detail(result: &UsePointResult) -> &str {
    match result {
        UsePointResult::Saved { detail, .. }
        | UsePointResult::Restored { detail, .. }
        | UsePointResult::Incomplete { detail, .. }
        | UsePointResult::Failed { detail, .. }
        | UsePointResult::Unknown { detail, .. } => detail,
    }
}

async fn run_heal(
    context: &StationContext<'_>,
    target: &ResolvedTarget,
    station: &PlanStation,
    cancel: &CancellationToken,
) -> Result<StationOutcome, StationError> {
    let is_point = matches!(target.kind(), "savePoint" | "restorePoint");
    if is_point
        && let Some(stop) = Box::pin(reach_or_stop(context, cancel, || {
            reach_map(context, cancel, target.map_id(), target.cell(), None)
        }))
        .await?
    {
        return Ok(stop);
    }
    let before: Option<PartyHealth> = Box::pin(read_party_health(context.io, cancel)).await;
    let before_pct = before.as_ref().and_then(|health| health.lowest_hp_percent);
    if is_point {
        let name = Some(target.name().map(str::to_owned));
        let rest_target = if target.kind() == "savePoint" {
            RestTarget::Save {
                map_id: target.map_id(),
                cell: target.cell().unwrap_or([0, 0]),
                name,
            }
        } else {
            RestTarget::Restore {
                map_id: target.map_id(),
                cell: target.cell().unwrap_or([0, 0]),
                entity_id: None,
                name,
                choice: station.choose.as_ref().map(choice_option_of),
            }
        };
        let mut session = context
            .session
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let fight = station_fight_hook(
            context,
            cancel,
            StationFightCurrentOptions {
                kind: BattleRunKind::Normal,
                ..Default::default()
            },
        );
        let mut options = RestAtOptions::new(context.data);
        options.graph = context.graph;
        options.session = Some(&mut session);
        options.move_ = Some(NavigateOverrides {
            battle: Some(battle_hooks_for(&context.segment)),
            fight: Some(rebind_fight(&fight)),
            ..Default::default()
        });
        options.say = say_hook(context.say.as_ref());
        let result = Box::pin(rest_at(context.io, cancel, rest_target, options)).await;
        *context
            .session
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = session;
        let rest = result.map_err(|error| StationError::Message(error.to_string()))?;
        let after: Option<PartyHealth> = Box::pin(read_party_health(context.io, cancel)).await;
        let after_pct = after.as_ref().and_then(|health| health.lowest_hp_percent);
        let detail = rest_detail(&rest).to_owned();
        let rows = heal_evidence(before_pct, after_pct, detail.clone());
        let mut event = RunEventInput::new(RunEventType::Heal);
        event.before_hp = Some(before_pct);
        event.after_hp = Some(after_pct);
        event.used = Some(target.kind().to_owned());
        event.note = Some(detail.clone());
        event.map = Some(Some(target.map_id()));
        context.log.record(event);
        if matches!(rest, RestResult::Rested { .. }) {
            return Ok(StationOutcome::Done(done(rows, detail)));
        }
        return Ok(StationOutcome::Failed(failure(
            StationFailureReason::HealFailed,
            detail,
            matches!(rest, RestResult::Unknown { .. }),
        )));
    }
    if matches!(target.kind(), "shop" | "boss") {
        return Ok(StationOutcome::Failed(failure(
            StationFailureReason::InvalidStation,
            format!("{} 不能当回复地点", target.kind()),
            false,
        )));
    }
    if let Some(stop) = Box::pin(reach_or_stop(context, cancel, || {
        reach_map(context, cancel, target.map_id(), target.cell(), None)
    }))
    .await?
    {
        return Ok(stop);
    }
    let say = context.say.clone();
    let mut forwarding = move |line: String| {
        if let Some(say) = &say {
            say(&line);
        }
    };
    let minimum_hp_percent = if context.policy.heal_below_pct.is_finite() {
        context.policy.heal_below_pct.trunc() as i64
    } else {
        30
    };
    let healed = Box::pin(heal_party(
        context.io,
        HealPartyOptions {
            minimum_hp_percent: Some(minimum_hp_percent),
            full_hp_percent: Some(100),
            allow_tent: Some(false),
            say: Some(&mut forwarding),
            ..Default::default()
        },
        cancel,
    ))
    .await?;
    let after: Option<PartyHealth> = Box::pin(read_party_health(context.io, cancel)).await;
    let after_pct = after.as_ref().and_then(|health| health.lowest_hp_percent);
    let detail = healed.detail().to_owned();
    let rows = heal_evidence(before_pct, after_pct, detail.clone());
    let mut event = RunEventInput::new(RunEventType::Heal);
    event.before_hp = Some(before_pct);
    event.after_hp = Some(after_pct);
    event.used = Some(healed.kind().to_owned());
    event.note = Some(detail.clone());
    event.map = Some(Some(target.map_id()));
    context.log.record(event);
    match &healed {
        HealPartyResult::Healed { .. } => Ok(StationOutcome::Done(done(rows, detail))),
        HealPartyResult::NotNeeded { .. } => {
            Ok(StationOutcome::AlreadyDone(already_done(rows, detail)))
        }
        HealPartyResult::NoMeans { .. } | HealPartyResult::Incomplete { .. } => Ok(
            StationOutcome::Failed(failure(StationFailureReason::HealFailed, detail, false)),
        ),
        HealPartyResult::Unreadable { .. } => Ok(StationOutcome::Failed(failure(
            StationFailureReason::ReadFailed,
            detail,
            true,
        ))),
    }
}

async fn run_save(
    context: &StationContext<'_>,
    target: &ResolvedTarget,
    cancel: &CancellationToken,
) -> Result<StationOutcome, StationError> {
    if !matches!(target, ResolvedTarget::SavePoint(_)) {
        return Ok(StationOutcome::Failed(failure(
            StationFailureReason::InvalidStation,
            "存档站的目标不是存档点",
            false,
        )));
    }
    let map_id = target.map_id();
    let Some(cell) = target.cell() else {
        return Ok(StationOutcome::Failed(failure(
            StationFailureReason::InvalidStation,
            "存档站的目标没有格子",
            false,
        )));
    };
    if let Some(stop) = Box::pin(reach_or_stop(context, cancel, || {
        reach_cell(
            context,
            cancel,
            map_id,
            cell,
            ReachCellOptions {
                kind: BattleRunKind::Normal,
                ..Default::default()
            },
        )
    }))
    .await?
    {
        return Ok(stop);
    }
    let mut session = context
        .session
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone();
    let fight = station_fight_hook(
        context,
        cancel,
        StationFightCurrentOptions {
            kind: BattleRunKind::Normal,
            ..Default::default()
        },
    );
    let mut options = UsePointOptions::new(context.data);
    options.session = Some(&mut session);
    options.move_ = Some(NavigateOverrides {
        battle: Some(battle_hooks_for(&context.segment)),
        fight: Some(rebind_fight(&fight)),
        ..Default::default()
    });
    options.say = say_hook(context.say.as_ref());
    let result = Box::pin(use_point(
        context.io,
        cancel,
        RecoveryPointTarget::Save {
            map_id,
            cell,
            name: Some(target.name().map(str::to_owned)),
        },
        options,
    ))
    .await;
    *context
        .session
        .lock()
        .unwrap_or_else(PoisonError::into_inner) = session;
    let used = result.map_err(|error| StationError::Message(error.to_string()))?;
    if let UsePointResult::Saved {
        save_text, detail, ..
    } = &used
    {
        return Ok(StationOutcome::Done(done(
            vec![evidence(StationEvidenceKind::Save, save_text.clone())],
            detail.clone(),
        )));
    }
    Ok(StationOutcome::Failed(failure(
        StationFailureReason::SaveFailed,
        use_point_detail(&used).to_owned(),
        true,
    )))
}

async fn run_buy(
    context: &StationContext<'_>,
    target: &ResolvedTarget,
    station: &PlanStation,
    cancel: &CancellationToken,
) -> Result<StationOutcome, StationError> {
    let ResolvedTarget::Shop(shop) = target else {
        return Ok(StationOutcome::Failed(failure(
            StationFailureReason::InvalidStation,
            "购买站的目标不是商店",
            false,
        )));
    };
    let Some(items) = station.items.as_deref() else {
        return Ok(StationOutcome::Failed(failure(
            StationFailureReason::InvalidStation,
            "购买站没有写要买什么",
            false,
        )));
    };
    if items.is_empty() {
        return Ok(StationOutcome::Failed(failure(
            StationFailureReason::InvalidStation,
            "购买站没有写要买什么",
            false,
        )));
    }
    let bought = Box::pin(buy_at_shop(context, cancel, shop, items)).await?;
    if !bought.ok {
        return Ok(StationOutcome::Failed(failure(
            StationFailureReason::BuyFailed,
            bought.detail,
            true,
        )));
    }
    if bought.evidence.is_empty() {
        return Ok(StationOutcome::Failed(failure(
            StationFailureReason::NoEffect,
            bought.detail,
            true,
        )));
    }
    Ok(StationOutcome::Done(done(bought.evidence, bought.detail)))
}

fn boss_plan(segment: &SegmentPlan, group_id: i64) -> Option<&PlanBoss> {
    segment
        .bosses
        .iter()
        .find(|boss| boss.target.group_id == group_id)
}

async fn boss_preparation(
    context: &StationContext<'_>,
    plan: Option<&PlanBoss>,
    cancel: &CancellationToken,
) -> Result<Option<StationOutcome>, StationError> {
    let Some(plan) = plan else {
        return Ok(None);
    };
    if plan.heal_first {
        let say = context.say.clone();
        let mut forwarding = move |line: String| {
            if let Some(say) = &say {
                say(&line);
            }
        };
        match Box::pin(heal_party(
            context.io,
            HealPartyOptions {
                minimum_hp_percent: Some(95),
                full_hp_percent: Some(100),
                mp_reserve_percent: Some(0),
                allow_tent: Some(false),
                say: Some(&mut forwarding),
                ..Default::default()
            },
            cancel,
        ))
        .await
        {
            Ok(healed) => {
                if !matches!(healed.kind(), "healed" | "not-needed") {
                    let mut event = RunEventInput::new(RunEventType::Warn);
                    event.note = Some(format!("首领前回复没做满:{}", healed.detail()));
                    context.log.record(event);
                }
            }
            Err(error) => {
                let mut event = RunEventInput::new(RunEventType::Warn);
                event.note = Some(format!("首领前回复失败:{}", error_text(&error)));
                context.log.record(event);
            }
        }
    }
    if let Some(point) = plan.save_first.as_ref() {
        let where_text = format!(
            "地图 {} ({},{})",
            point.map_id, point.cell[0], point.cell[1]
        );
        let log_warn = |note: String| {
            let mut event = RunEventInput::new(RunEventType::Warn);
            event.note = Some(note);
            context.log.record(event);
        };
        let attempt = async {
            let on_map_attempt = Box::pin(reach_fighting(context, cancel, || {
                reach_map(context, cancel, point.map_id, None, None)
            }))
            .await?;
            let on_map = match on_map_attempt {
                ReachAttempt::Lost(lost) => return Ok(Some(lost)),
                ReachAttempt::Reached(reached) => reached,
            };
            if let ReachOutcome::Handoff { handoff, detail } = &on_map {
                log_warn(format!(
                    "首领前存档途中出现场面 {}:{}",
                    handoff_reason_text(handoff.reason),
                    detail
                ));
                return Ok(None);
            }
            if let ReachOutcome::Failed { detail, .. } = &on_map {
                log_warn(format!("首领前存档没走到 {where_text}:{detail}"));
                return Ok(None);
            }
            let reached_attempt = Box::pin(reach_fighting(context, cancel, || {
                reach_cell(
                    context,
                    cancel,
                    point.map_id,
                    point.cell,
                    ReachCellOptions {
                        kind: BattleRunKind::Normal,
                        ..Default::default()
                    },
                )
            }))
            .await?;
            let reached = match reached_attempt {
                ReachAttempt::Lost(lost) => return Ok(Some(lost)),
                ReachAttempt::Reached(reached) => reached,
            };
            if let ReachOutcome::Handoff { handoff, detail } = &reached {
                log_warn(format!(
                    "首领前存档途中出现场面 {}:{}",
                    handoff_reason_text(handoff.reason),
                    detail
                ));
                return Ok(None);
            }
            if let ReachOutcome::Failed { detail, .. } = &reached {
                log_warn(format!("首领前存档没走到 {where_text}:{detail}"));
                return Ok(None);
            }
            let mut session = context
                .session
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone();
            let fight = station_fight_hook(
                context,
                cancel,
                StationFightCurrentOptions {
                    kind: BattleRunKind::Normal,
                    ..Default::default()
                },
            );
            let mut options = UsePointOptions::new(context.data);
            options.session = Some(&mut session);
            options.move_ = Some(NavigateOverrides {
                battle: Some(battle_hooks_for(&context.segment)),
                fight: Some(rebind_fight(&fight)),
                ..Default::default()
            });
            options.say = say_hook(context.say.as_ref());
            let result = Box::pin(use_point(
                context.io,
                cancel,
                RecoveryPointTarget::Save {
                    map_id: point.map_id,
                    cell: point.cell,
                    name: point.name.clone().map(Some),
                },
                options,
            ))
            .await;
            *context
                .session
                .lock()
                .unwrap_or_else(PoisonError::into_inner) = session;
            let used = result.map_err(|error| StationError::Message(error.to_string()))?;
            if !matches!(used, UsePointResult::Saved { .. }) {
                log_warn(format!(
                    "首领前存档没成功:已走到 {where_text};{}",
                    use_point_detail(&used)
                ));
            }
            Ok::<Option<StationOutcome>, StationError>(None)
        }
        .await;
        match attempt {
            Ok(Some(lost)) => return Ok(Some(lost)),
            Ok(None) => {}
            Err(error) => {
                let mut event = RunEventInput::new(RunEventType::Warn);
                event.note = Some(format!("首领前存档失败:{}", error_text(&error)));
                context.log.record(event);
            }
        }
    }
    Ok(None)
}

fn handoff_reason_text(reason: InteractHandoffReason) -> &'static str {
    match reason {
        InteractHandoffReason::Choice => "choice",
        InteractHandoffReason::Shop => "shop",
        InteractHandoffReason::Battle => "battle",
        InteractHandoffReason::Menu => "menu",
        InteractHandoffReason::Naming => "naming",
        InteractHandoffReason::Gameover => "gameover",
        InteractHandoffReason::Title => "title",
    }
}

#[derive(Debug, Clone, Default)]
struct BossWon {
    count: i64,
    enemies: Vec<String>,
}

fn continuation_maps(context: &StationContext<'_>, group_id: i64) -> HashSet<i64> {
    let mut maps: HashSet<i64> = HashSet::new();
    let Some(graph) = context.graph else {
        return maps;
    };
    for node in &graph.nodes {
        let has_boss = node.effects.iter().any(|entry| {
            matches!(
                &entry.effect.payload,
                ScriptEffectPayload::Battle {
                    group: Some(group),
                    boss: true,
                    ..
                } if *group == group_id
            )
        });
        if !has_boss {
            continue;
        }
        for entry in &node.effects {
            if let ScriptEffectPayload::MapChange {
                map_id: Some(map_id),
                ..
            } = &entry.effect.payload
            {
                maps.insert(*map_id);
            }
        }
    }
    maps
}

async fn at_boss_trigger(
    context: &StationContext<'_>,
    target: &ResolvedBoss,
    maps: &HashSet<i64>,
    cancel: &CancellationToken,
) -> Result<bool, StationError> {
    if target.trigger_mode == TriggerMode::Auto {
        return Ok(true);
    }
    let sample = create_game_client(context.io, cancel).sample().await?;
    let map_id = sample.user.as_ref().and_then(|user| user.map_id);
    let cell = sample.field.as_ref().and_then(|field| field.cell);
    if let Some(map_id) = map_id
        && maps.contains(&map_id)
    {
        return Ok(true);
    }
    if map_id != Some(target.map_id) {
        return Ok(false);
    }
    let Some(cell) = cell else {
        return Ok(false);
    };
    let cells: Vec<Cell> = target
        .trigger_cells
        .clone()
        .unwrap_or_else(|| vec![target.cell]);
    Ok(cells.iter().any(|trigger| {
        let distance = (cell[0] - trigger[0]).abs() + (cell[1] - trigger[1]).abs();
        if target.trigger_mode == TriggerMode::Step {
            distance == 0
        } else {
            distance <= 1
        }
    }))
}

async fn fight_boss(
    context: &StationContext<'_>,
    cancel: &CancellationToken,
    target: &ResolvedBoss,
    tables: &[Strategy],
    maps: &HashSet<i64>,
    won: &Arc<Mutex<BossWon>>,
) -> Result<BattleStepResult, StationError> {
    let boss_battle = Box::pin(at_boss_trigger(context, target, maps, cancel)).await?;
    let result = Box::pin(fight_current(
        context.io,
        cancel,
        context,
        StationFightCurrentOptions {
            kind: if boss_battle {
                BattleRunKind::Boss
            } else {
                BattleRunKind::Normal
            },
            group_id: if boss_battle {
                Some(target.group.group_id)
            } else {
                None
            },
            boss_tables: Some(tables.to_vec()),
            ..Default::default()
        },
    ))
    .await?;
    if result.won && result.kind == BattleRunKind::Boss {
        let mut state = won.lock().unwrap_or_else(PoisonError::into_inner);
        state.count += 1;
        state.enemies = result.enemies.clone();
    }
    Ok(BattleStepResult {
        ok: result.ok,
        detail: result.detail,
    })
}

fn boss_fight_hook<'a>(
    context: &StationContext<'a>,
    cancel: &CancellationToken,
    target: &ResolvedBoss,
    tables: Vec<Strategy>,
    maps: HashSet<i64>,
    won: Arc<Mutex<BossWon>>,
) -> FightHook<'a> {
    let context = StationContext::clone(context);
    let cancel = cancel.clone();
    let target = target.clone();
    FightHook::new(move || {
        let context = context.clone();
        let cancel = cancel.clone();
        let target = target.clone();
        let tables = tables.clone();
        let maps = maps.clone();
        let won = Arc::clone(&won);
        Box::pin(async move {
            Box::pin(fight_boss(&context, &cancel, &target, &tables, &maps, &won))
                .await
                .map_err(|error| NavigateError::Failed(error.to_string()))
        }) as FightFuture<'a>
    })
}

fn won_snapshot(won: &Arc<Mutex<BossWon>>) -> BossWon {
    won.lock().unwrap_or_else(PoisonError::into_inner).clone()
}

fn boss_done(group_id: i64, won: &Arc<Mutex<BossWon>>) -> StationOutcome {
    let state = won_snapshot(won);
    let enemies = if state.enemies.is_empty() {
        "读不到".to_owned()
    } else {
        state.enemies.join("、")
    };
    StationOutcome::Done(done(
        vec![evidence(
            StationEvidenceKind::Battle,
            format!("首领组 {group_id} 已打赢"),
        )],
        format!("首领组 {group_id} 已打赢(敌人:{enemies})"),
    ))
}

async fn finish_after_win(
    context: &StationContext<'_>,
    target: &ResolvedBoss,
    tables: &[Strategy],
    rows: &[StationEvidence],
    won: &Arc<Mutex<BossWon>>,
    cancel: &CancellationToken,
) -> Result<StationOutcome, StationError> {
    let settled = Box::pin(settle_scene(
        context,
        SettleOptions {
            boss_tables: Some(tables.to_vec()),
            ..Default::default()
        },
        cancel,
    ))
    .await?;
    if let SettleOutcome::Choice { choice, .. } = &settled {
        return Ok(StationOutcome::NeedsHandling(needs_handling(
            StationHandlingNeed::UnansweredChoice,
            question_text(choice),
            rows.to_vec(),
            Some(choice.clone()),
        )));
    }
    if settled.kind() != "free" {
        return Ok(settle_failure(&settled, rows));
    }
    let state = won_snapshot(won);
    let enemies = if state.enemies.is_empty() {
        "读不到".to_owned()
    } else {
        state.enemies.join("、")
    };
    let group_id = target.group.group_id;
    let mut evidence_rows = rows.to_vec();
    evidence_rows.push(evidence(
        StationEvidenceKind::Battle,
        format!("首领组 {group_id} 已打赢"),
    ));
    Ok(StationOutcome::Done(done(
        evidence_rows,
        format!("首领组 {group_id} 已打赢(敌人:{enemies})"),
    )))
}

async fn run_boss(
    context: &StationContext<'_>,
    target: &ResolvedBoss,
    cancel: &CancellationToken,
) -> Result<StationOutcome, StationError> {
    if let Some(blocked) = trigger_failure(Some(target.trigger_mode), Some(&target.trigger_basis)) {
        return Ok(blocked);
    }
    let plan = boss_plan(&context.segment, target.group.group_id);
    if let Some(prep_failed) = Box::pin(boss_preparation(context, plan, cancel)).await? {
        return Ok(prep_failed);
    }
    let tables: Vec<Strategy> = plan.map_or_else(Vec::new, |plan| plan.tables.clone());
    let maps = Arc::new(continuation_maps(context, target.group.group_id));
    let won = Arc::new(Mutex::new(BossWon::default()));
    let group_id = target.group.group_id;

    if target.trigger_mode == TriggerMode::Auto {
        let reached = Box::pin(reach_map(context, cancel, target.map_id, None, None)).await?;
        if let Some(handling) = reach_handoff(&reached) {
            return Ok(handling);
        }
        if let ReachOutcome::Failed {
            reason,
            detail,
            retryable,
        } = reached
        {
            return Ok(StationOutcome::Failed(failure(reason, detail, retryable)));
        }
        let current = Box::pin(observe(context.io, cancel)).await?;
        if current.scene.kind() == "battle" {
            let fight = Box::pin(fight_boss(
                context,
                cancel,
                target,
                &tables,
                maps.as_ref(),
                &won,
            ))
            .await?;
            if fight.ok {
                return Box::pin(finish_after_win(
                    context,
                    target,
                    &tables,
                    &[],
                    &won,
                    cancel,
                ))
                .await;
            }
            return Ok(StationOutcome::Failed(failure(
                StationFailureReason::BossLost,
                fight.detail,
                false,
            )));
        }
        let settled = Box::pin(settle_scene(
            context,
            SettleOptions {
                boss_tables: Some(tables.clone()),
                ..Default::default()
            },
            cancel,
        ))
        .await?;
        if won_snapshot(&won).count > 0 {
            return Ok(boss_done(group_id, &won));
        }
        if let SettleOutcome::Choice { choice, .. } = &settled {
            return Ok(StationOutcome::NeedsHandling(needs_handling(
                StationHandlingNeed::UnansweredChoice,
                question_text(choice),
                Vec::new(),
                Some(choice.clone()),
            )));
        }
        if settled.kind() != "free" {
            return Ok(settle_failure(&settled, &[]));
        }
        return Ok(StationOutcome::Failed(failure(
            StationFailureReason::NoEffect,
            format!("首领组 {group_id} 的触发方式是自动,换图后没有首领战"),
            true,
        )));
    }

    if target.trigger_mode == TriggerMode::Step {
        let hook = boss_fight_hook(
            context,
            cancel,
            target,
            tables.clone(),
            (*maps).clone(),
            Arc::clone(&won),
        );
        let reached = Box::pin(reach_cell(
            context,
            cancel,
            target.map_id,
            target.cell,
            ReachCellOptions {
                kind: BattleRunKind::Boss,
                boss_tables: Some(tables.clone()),
                fight: Some(hook),
                step_event_cells: target.trigger_cells.clone(),
            },
        ))
        .await?;
        if won_snapshot(&won).count > 0 {
            let after = Box::pin(settle_scene(
                context,
                SettleOptions {
                    boss_tables: Some(tables.clone()),
                    ..Default::default()
                },
                cancel,
            ))
            .await?;
            if after.kind() != "free" {
                return Ok(settle_failure(&after, &[]));
            }
            return Ok(boss_done(group_id, &won));
        }
        if let Some(handling) = reach_handoff(&reached) {
            return Ok(handling);
        }
        if let ReachOutcome::Failed {
            reason,
            detail,
            retryable,
        } = &reached
            && *reason != StationFailureReason::StoryFailed
        {
            let mapped = if *reason == StationFailureReason::BattleFailed {
                StationFailureReason::BossLost
            } else {
                *reason
            };
            return Ok(StationOutcome::Failed(failure(
                mapped,
                detail.clone(),
                *retryable,
            )));
        }
        let settled = Box::pin(settle_scene(
            context,
            SettleOptions {
                boss_tables: Some(tables.clone()),
                ..Default::default()
            },
            cancel,
        ))
        .await?;
        if won_snapshot(&won).count > 0 {
            return Ok(boss_done(group_id, &won));
        }
        if let SettleOutcome::Choice { choice, .. } = &settled {
            return Ok(StationOutcome::NeedsHandling(needs_handling(
                StationHandlingNeed::UnansweredChoice,
                question_text(choice),
                Vec::new(),
                Some(choice.clone()),
            )));
        }
        if settled.kind() != "free" {
            return Ok(settle_failure(&settled, &[]));
        }
        if let ReachOutcome::Failed {
            reason,
            detail,
            retryable,
        } = reached
        {
            return Ok(StationOutcome::Failed(failure(reason, detail, retryable)));
        }
        let observation_detail = settle_observation(&settled)
            .map(|observation| observation.detail.clone())
            .unwrap_or_else(|| "读不到场面".to_owned());
        return Ok(StationOutcome::Failed(failure(
            StationFailureReason::NoEffect,
            format!("踩上首领触发格后没有首领战:{observation_detail}"),
            true,
        )));
    }

    if let Some(stop) = Box::pin(reach_or_stop(context, cancel, || {
        reach_map(
            context,
            cancel,
            target.map_id,
            Some(target.cell),
            Some(tables.as_slice()),
        )
    }))
    .await?
    {
        return Ok(stop);
    }
    let acted = {
        let mut session = context
            .session
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let mut options = interact_options(
            context,
            cancel,
            &target.interaction,
            BattleRunKind::Boss,
            Some(tables.clone()),
            &mut session,
        );
        options.fight = Some(boss_fight_hook(
            context,
            cancel,
            target,
            tables.clone(),
            (*maps).clone(),
            Arc::clone(&won),
        ));
        let result = Box::pin(interact_at(
            context.io,
            cancel,
            target.interaction.clone(),
            options,
        ))
        .await
        .map_err(|error| StationError::Message(error.to_string()));
        *context
            .session
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = session;
        result?
    };
    let acted_rows = interaction_evidence(&acted);
    if won_snapshot(&won).count > 0 {
        return Box::pin(finish_after_win(
            context,
            target,
            &tables,
            &acted_rows,
            &won,
            cancel,
        ))
        .await;
    }
    if matches!(
        &acted,
        InteractResult::Handoff(handoff) if handoff.reason == InteractHandoffReason::Battle
    ) {
        let fight = Box::pin(fight_boss(
            context,
            cancel,
            target,
            &tables,
            maps.as_ref(),
            &won,
        ))
        .await?;
        if fight.ok {
            return Box::pin(finish_after_win(
                context,
                target,
                &tables,
                &acted_rows,
                &won,
                cancel,
            ))
            .await;
        }
        return Ok(StationOutcome::Failed(failure(
            StationFailureReason::BossLost,
            fight.detail,
            false,
        )));
    }
    if matches!(
        acted,
        InteractResult::Failed(_) | InteractResult::Uncertain(_)
    ) {
        let reason = if matches!(acted, InteractResult::Uncertain(_)) {
            StationFailureReason::NoEffect
        } else {
            interact_failure_reason(&acted)
        };
        return Ok(StationOutcome::Failed(failure(
            reason,
            acted.detail().to_owned(),
            true,
        )));
    }
    if let InteractResult::Handoff(handoff) = &acted {
        if handoff.reason == InteractHandoffReason::Choice {
            return Ok(StationOutcome::NeedsHandling(needs_handling(
                StationHandlingNeed::UnansweredChoice,
                acted.detail().to_owned(),
                acted_rows,
                None,
            )));
        }
        return Ok(StationOutcome::NeedsHandling(needs_handling(
            StationHandlingNeed::OffPlan,
            acted.detail().to_owned(),
            acted_rows,
            None,
        )));
    }
    let settled = Box::pin(settle_scene(
        context,
        SettleOptions {
            boss_tables: Some(tables.clone()),
            ..Default::default()
        },
        cancel,
    ))
    .await?;
    if won_snapshot(&won).count > 0 {
        let mut rows = acted_rows;
        rows.push(evidence(
            StationEvidenceKind::Battle,
            format!("首领组 {group_id} 已打赢"),
        ));
        return Ok(StationOutcome::Done(done(
            rows,
            format!("首领组 {group_id} 已打赢"),
        )));
    }
    if settled.kind() == "free" {
        return Ok(StationOutcome::Failed(failure(
            StationFailureReason::NoEffect,
            format!("交互后没有首领战:{}", acted.detail()),
            true,
        )));
    }
    if let SettleOutcome::Choice { choice, .. } = &settled {
        return Ok(StationOutcome::NeedsHandling(needs_handling(
            StationHandlingNeed::UnansweredChoice,
            question_text(choice),
            acted_rows,
            Some(choice.clone()),
        )));
    }
    Ok(settle_failure(&settled, &acted_rows))
}

async fn run_choose(
    context: &StationContext<'_>,
    station: &PlanStation,
    resolved: &ResolvedTarget,
    next_station: Option<&PlanStation>,
    cancel: &CancellationToken,
) -> Result<StationOutcome, StationError> {
    let current = Box::pin(observe(context.io, cancel)).await?;
    if let StoryScene::Choice(scene) = &current.scene {
        return Box::pin(answer_choice(
            context,
            station,
            &scene.choice,
            &[],
            next_station,
            cancel,
        ))
        .await;
    }
    let resolved_interact = match resolved {
        ResolvedTarget::Interact(target) => Some(target),
        ResolvedTarget::Map(_) => None,
        other => {
            return Ok(StationOutcome::Failed(failure(
                StationFailureReason::InvalidStation,
                format!("选项站不能指向 {}", other.kind()),
                false,
            )));
        }
    };
    let Some(resolved) = resolved_interact else {
        let settled = Box::pin(settle_scene(context, SettleOptions::default(), cancel)).await?;
        if let SettleOutcome::Choice { choice, .. } = &settled {
            return Box::pin(answer_choice(
                context,
                station,
                choice,
                &[],
                next_station,
                cancel,
            ))
            .await;
        }
        if settled.kind() == "free" {
            return Ok(StationOutcome::Failed(failure(
                StationFailureReason::ChoiceFailed,
                "选项站没有出现选项",
                true,
            )));
        }
        return Ok(settle_failure(&settled, &[]));
    };
    if let Some(blocked) = trigger_failure(resolved.trigger_mode, resolved.trigger_basis.as_deref())
    {
        return Ok(blocked);
    }
    if resolved.trigger_mode == Some(TriggerMode::Auto) {
        let settled = Box::pin(settle_scene(context, SettleOptions::default(), cancel)).await?;
        if let SettleOutcome::Choice { choice, .. } = &settled {
            return Box::pin(answer_choice(
                context,
                station,
                choice,
                &[],
                next_station,
                cancel,
            ))
            .await;
        }
        if settled.kind() == "free" {
            return Ok(StationOutcome::Failed(failure(
                StationFailureReason::ChoiceFailed,
                "自动事件没有出现选项",
                true,
            )));
        }
        return Ok(settle_failure(&settled, &[]));
    }
    let attempt = if resolved.trigger_mode == Some(TriggerMode::Step) {
        Box::pin(reach_fighting(context, cancel, || {
            reach_cell(
                context,
                cancel,
                resolved.map_id,
                resolved.cell,
                ReachCellOptions {
                    kind: BattleRunKind::Normal,
                    ..Default::default()
                },
            )
        }))
        .await?
    } else {
        Box::pin(reach_fighting(context, cancel, || {
            reach_map(context, cancel, resolved.map_id, Some(resolved.cell), None)
        }))
        .await?
    };
    let reached = match attempt {
        ReachAttempt::Lost(lost) => return Ok(lost),
        ReachAttempt::Reached(reached) => reached,
    };
    if let Some(handling) = reach_handoff(&reached) {
        if let ReachOutcome::Handoff { handoff, .. } = &reached
            && handoff.reason == InteractHandoffReason::Choice
            && let StoryScene::Choice(scene) = &handoff.scene
        {
            return Box::pin(answer_choice(
                context,
                station,
                &scene.choice,
                &evidence_from_effects(&handoff.effects),
                next_station,
                cancel,
            ))
            .await;
        }
        return Ok(handling);
    }
    if let ReachOutcome::Failed {
        reason,
        detail,
        retryable,
    } = &reached
    {
        let scene = Box::pin(observe(context.io, cancel)).await?;
        if let StoryScene::Choice(choice_scene) = &scene.scene {
            return Box::pin(answer_choice(
                context,
                station,
                &choice_scene.choice,
                &[],
                next_station,
                cancel,
            ))
            .await;
        }
        if scene.scene.kind() != "free" {
            let settled = Box::pin(settle_scene(
                context,
                SettleOptions {
                    initial: Some(scene),
                    ..Default::default()
                },
                cancel,
            ))
            .await?;
            if let SettleOutcome::Choice { choice, .. } = &settled {
                return Box::pin(answer_choice(
                    context,
                    station,
                    choice,
                    &[],
                    next_station,
                    cancel,
                ))
                .await;
            }
        }
        return Ok(StationOutcome::Failed(failure(
            *reason,
            detail.clone(),
            *retryable,
        )));
    }
    let acted = {
        let mut session = context
            .session
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let options = interact_options(
            context,
            cancel,
            &resolved.interaction,
            BattleRunKind::Normal,
            None,
            &mut session,
        );
        let result = Box::pin(interact_at(
            context.io,
            cancel,
            resolved.interaction.clone(),
            options,
        ))
        .await
        .map_err(|error| StationError::Message(error.to_string()));
        *context
            .session
            .lock()
            .unwrap_or_else(PoisonError::into_inner) = session;
        result?
    };
    if matches!(
        acted,
        InteractResult::Failed(_) | InteractResult::Uncertain(_)
    ) {
        let reason = if matches!(acted, InteractResult::Uncertain(_)) {
            StationFailureReason::NoEffect
        } else {
            interact_failure_reason(&acted)
        };
        return Ok(StationOutcome::Failed(failure(
            reason,
            acted.detail().to_owned(),
            true,
        )));
    }
    if let InteractResult::Handoff(handoff) = &acted {
        if handoff.reason == InteractHandoffReason::Choice {
            if let StoryScene::Choice(scene) = &handoff.scene {
                return Box::pin(answer_choice(
                    context,
                    station,
                    &scene.choice,
                    &interaction_evidence(&acted),
                    next_station,
                    cancel,
                ))
                .await;
            }
            return Ok(StationOutcome::NeedsHandling(needs_handling(
                StationHandlingNeed::OffPlan,
                acted.detail().to_owned(),
                Vec::new(),
                None,
            )));
        }
        let need = match handoff.reason {
            InteractHandoffReason::Gameover => StationHandlingNeed::Gameover,
            InteractHandoffReason::Title => StationHandlingNeed::Title,
            InteractHandoffReason::Menu => StationHandlingNeed::Menu,
            _ => StationHandlingNeed::OffPlan,
        };
        return Ok(StationOutcome::NeedsHandling(needs_handling(
            need,
            acted.detail().to_owned(),
            interaction_evidence(&acted),
            None,
        )));
    }
    Ok(StationOutcome::Failed(failure(
        StationFailureReason::ChoiceFailed,
        format!("选项站没有出现选项:{}", acted.detail()),
        true,
    )))
}

async fn run_action(
    context: &StationContext<'_>,
    station: &PlanStation,
    resolved: &ResolvedTarget,
    next_station: Option<&PlanStation>,
    cancel: &CancellationToken,
) -> Result<StationOutcome, StationError> {
    match station.do_action {
        PlanStationAction::Story => match resolved {
            ResolvedTarget::Interact(target) => {
                Box::pin(run_interact_station(context, station, target, cancel)).await
            }
            ResolvedTarget::Map(_) => {
                let settled =
                    Box::pin(settle_scene(context, SettleOptions::default(), cancel)).await?;
                if let SettleOutcome::Free { observation, .. } = &settled {
                    return Ok(StationOutcome::Done(done(
                        vec![evidence(
                            StationEvidenceKind::Position,
                            observation.detail.clone(),
                        )],
                        observation.detail.clone(),
                    )));
                }
                if let SettleOutcome::Choice { choice, .. } = &settled {
                    return Box::pin(answer_choice(context, station, choice, &[], None, cancel))
                        .await;
                }
                Ok(settle_failure(&settled, &[]))
            }
            other => Ok(StationOutcome::Failed(failure(
                StationFailureReason::InvalidStation,
                format!("剧情站不能指向 {}", other.kind()),
                false,
            ))),
        },
        PlanStationAction::Open => match resolved {
            ResolvedTarget::Interact(target) => {
                Box::pin(run_open(context, station, target, cancel)).await
            }
            other => Ok(StationOutcome::Failed(failure(
                StationFailureReason::InvalidStation,
                format!("开箱站不能指向 {}", other.kind()),
                false,
            ))),
        },
        PlanStationAction::Talk => match resolved {
            ResolvedTarget::Interact(target) => {
                Box::pin(run_interact_station(context, station, target, cancel)).await
            }
            other => Ok(StationOutcome::Failed(failure(
                StationFailureReason::InvalidStation,
                format!("对话站不能指向 {}", other.kind()),
                false,
            ))),
        },
        PlanStationAction::Move => Box::pin(run_move(context, resolved, cancel)).await,
        PlanStationAction::Grind => Box::pin(run_grind(context, resolved, station, cancel)).await,
        PlanStationAction::Heal => Box::pin(run_heal(context, resolved, station, cancel)).await,
        PlanStationAction::Save => Box::pin(run_save(context, resolved, cancel)).await,
        PlanStationAction::Buy => Box::pin(run_buy(context, resolved, station, cancel)).await,
        PlanStationAction::Choose => {
            Box::pin(run_choose(context, station, resolved, next_station, cancel)).await
        }
        PlanStationAction::Boss => match resolved {
            ResolvedTarget::Boss(target) => Box::pin(run_boss(context, target, cancel)).await,
            other => Ok(StationOutcome::Failed(failure(
                StationFailureReason::InvalidStation,
                format!("首领站不能指向 {}", other.kind()),
                false,
            ))),
        },
    }
}

fn outcome_status(outcome: &StationOutcome) -> (&'static str, RunStationResult) {
    match outcome {
        StationOutcome::Done(_) | StationOutcome::AlreadyDone(_) => {
            ("done", RunStationResult::Done)
        }
        StationOutcome::Skipped(_) => ("skipped", RunStationResult::Skipped),
        StationOutcome::Failed(_) => ("failed", RunStationResult::Failed),
        StationOutcome::NeedsHandling(_) => ("blocked", RunStationResult::Blocked),
    }
}

fn outcome_detail(outcome: &StationOutcome) -> &str {
    match outcome {
        StationOutcome::Done(value) => &value.detail,
        StationOutcome::AlreadyDone(value) => &value.detail,
        StationOutcome::Skipped(value) => &value.detail,
        StationOutcome::Failed(value) => &value.detail,
        StationOutcome::NeedsHandling(value) => &value.detail,
    }
}

fn outcome_evidence(outcome: &StationOutcome) -> Option<&[StationEvidence]> {
    match outcome {
        StationOutcome::Done(value) => Some(&value.evidence),
        StationOutcome::AlreadyDone(value) => Some(&value.evidence),
        StationOutcome::NeedsHandling(value) => Some(&value.evidence),
        StationOutcome::Skipped(_) | StationOutcome::Failed(_) => None,
    }
}

fn handoff_choice(
    station: &PlanStation,
    outcome: &StationOutcome,
    next: &PlanStation,
) -> Option<StationOutcome> {
    let StationOutcome::NeedsHandling(value) = outcome else {
        return None;
    };
    if value.need != StationHandlingNeed::UnansweredChoice
        || next.do_action != PlanStationAction::Choose
    {
        return None;
    }
    if station.do_action == PlanStationAction::Choose
        && (station.choose.is_some() || !same_target(&station.target, &next.target))
    {
        return None;
    }
    let mut rows = value.evidence.clone();
    rows.push(evidence(
        StationEvidenceKind::Choice,
        format!(
            "剧情结束时出现选项，交给下一站（第 {} 站 choose）回答",
            next.index + 1
        ),
    ));
    Some(StationOutcome::Done(done(
        rows,
        format!("{}；交给下一站回答", value.detail),
    )))
}

fn allowed_maps(context: &StationContext<'_>, current_station: &PlanStation) -> Vec<i64> {
    let mut out: Vec<i64> = Vec::new();
    for station in &context.segment.stations {
        if let ResolveOutcome::Resolved { target } =
            resolve_target(context.data, &station.target, context.graph)
        {
            let map_id = target.map_id();
            if !out.contains(&map_id) {
                out.push(map_id);
            }
        }
    }
    let (map_id, file, entity_id, is_event_or_npc) = match &current_station.target {
        StationTarget::Event(target) => {
            (target.map_id, target.file.as_str(), target.entity_id, true)
        }
        StationTarget::Npc(target) => (target.map_id, target.file.as_str(), target.entity_id, true),
        _ => (0, "", 0, false),
    };
    if !is_event_or_npc {
        return out;
    }
    let layer = file.strip_suffix(".json").unwrap_or(file);
    let Some(graph) = context.graph else {
        return out;
    };
    for node in &graph.nodes {
        if node.map_id != map_id
            || node.entity_id != Some(entity_id)
            || node.layer.as_deref() != Some(layer)
        {
            continue;
        }
        for entry in &node.effects {
            if let ScriptEffectPayload::MapChange {
                map_id: Some(target_map),
                ..
            } = &entry.effect.payload
                && !out.contains(target_map)
            {
                out.push(*target_map);
            }
        }
    }
    out
}

async fn off_plan(
    context: &StationContext<'_>,
    allowed: &[i64],
    cancel: &CancellationToken,
) -> Result<Option<StationOutcome>, StationError> {
    let current = Box::pin(observe(context.io, cancel)).await?;
    let Some(map_id) = current.map_id else {
        return Ok(None);
    };
    if allowed.contains(&map_id) {
        return Ok(None);
    }
    let list = if allowed.is_empty() {
        "(空)".to_owned()
    } else {
        allowed
            .iter()
            .map(ToString::to_string)
            .collect::<Vec<_>>()
            .join("、")
    };
    Ok(Some(StationOutcome::NeedsHandling(needs_handling(
        StationHandlingNeed::OffPlan,
        format!(
            "剧情把队伍带到了计划外的地图 {map_id} ({});计划里的地图:{list}",
            current.detail
        ),
        Vec::new(),
        None,
    ))))
}

fn record_level_changes(
    context: &StationContext<'_>,
    station: &PlanStation,
    before: Option<&[PartyLevel]>,
    after: Option<&[PartyLevel]>,
) {
    let (Some(before), Some(after)) = (before, after) else {
        return;
    };
    let mut previous: HashMap<&str, Option<i64>> = HashMap::new();
    for row in before {
        previous.insert(row.key.as_str(), row.level);
    }
    for row in after {
        let Some(was) = previous.get(row.key.as_str()) else {
            continue;
        };
        let Some(was) = was else {
            continue;
        };
        let Some(level) = row.level else {
            continue;
        };
        if level <= *was {
            continue;
        }
        let mut event = RunEventInput::new(RunEventType::Level);
        event.chapter = context.chapter;
        event.segment = Some(context.segment.index);
        event.section = Some(context.segment.section.clone());
        event.station = Some(station.index);
        event.member = Some(row.name.clone());
        event.from_level = Some(Some(*was));
        event.to_level = Some(Some(level));
        context.log.record(event);
    }
}

async fn presettle_before_station(
    context: &StationContext<'_>,
    station: &PlanStation,
    cancel: &CancellationToken,
) -> Result<Option<StationOutcome>, StationError> {
    let started = context.io.now();
    let before = Box::pin(observe(context.io, cancel)).await?;
    if before.scene.kind() == "free" {
        return Ok(None);
    }
    if before.scene.kind() == "choice" && station.do_action == PlanStationAction::Choose {
        return Ok(None);
    }
    let before_kind = before.scene.kind().to_owned();
    let before_detail = before.detail.clone();
    let settled = Box::pin(settle_scene(
        context,
        SettleOptions {
            initial: Some(before),
            ..Default::default()
        },
        cancel,
    ))
    .await?;
    let did = settled
        .actions()
        .iter()
        .map(|action| action.detail.as_str())
        .collect::<Vec<_>>()
        .join("、");
    if !settled.actions().is_empty() {
        let after = settle_observation(&settled);
        let after_detail =
            after.map_or("读不到场面", |observation| observation.detail.as_str());
        let mut event = RunEventInput::new(RunEventType::Presettle);
        event.chapter = context.chapter;
        event.segment = Some(context.segment.index);
        event.section = Some(context.segment.section.clone());
        event.station = Some(station.index);
        event.kind = Some(before_kind);
        event.used = Some(did.clone());
        event.map = Some(after.and_then(|observation| observation.map_id));
        event.cell = Some(after.and_then(|observation| observation.cell));
        event.ms = Some(Some((context.io.now() - started).max(0.0)));
        event.note = Some(format!(
            "进站前场面是 {before_detail}；理顺：{did}；理顺后：{after_detail}"
        ));
        context.log.record(event);
    }
    if settled.kind() == "free" {
        return Ok(None);
    }
    if settled.kind() == "choice" && station.do_action == PlanStationAction::Choose {
        return Ok(None);
    }
    Ok(Some(settle_failure(&settled, &[])))
}

fn is_abort(error: &StationError, cancel: &CancellationToken) -> bool {
    if cancel.is_cancelled() {
        return true;
    }
    let text = error.to_string();
    text == "操作已取消" || text.contains("操作已取消")
}

async fn run_station_action(
    context: &StationContext<'_>,
    station: &PlanStation,
    resolved: &ResolvedTarget,
    handoff_to: Option<&PlanStation>,
    cancel: &CancellationToken,
) -> Result<(StationOutcome, bool), StationError> {
    let pre_blocked = Box::pin(presettle_before_station(context, station, cancel)).await?;
    if let Some(blocked) = pre_blocked {
        let out = Box::pin(with_choice_report(context, station, blocked, cancel)).await?;
        return Ok((out, false));
    }
    let mut outcome = Box::pin(run_action(context, station, resolved, handoff_to, cancel)).await?;
    outcome = Box::pin(with_choice_report(context, station, outcome, cancel)).await?;
    if station.do_action == PlanStationAction::Story
        && matches!(
            outcome,
            StationOutcome::Done(_) | StationOutcome::AlreadyDone(_)
        )
    {
        let allowed = allowed_maps(context, station);
        if let Some(moved) = Box::pin(off_plan(context, &allowed, cancel)).await? {
            outcome = moved;
        }
    }
    let mut handed_off = false;
    if let Some(next) = handoff_to
        && let Some(handoff) = handoff_choice(station, &outcome, next)
    {
        outcome = handoff;
        handed_off = true;
    }
    Ok((outcome, handed_off))
}

/// Execute one station and write its start/end/battle/chest/heal/buy log lines. A station that
/// fails becomes a structured failure; cancellation is propagated so the host can stop the run.
pub async fn run_station(
    context: &StationContext<'_>,
    station: &PlanStation,
    options: StationRunOptions,
    cancel: &CancellationToken,
) -> Result<StationOutcome, StationError> {
    let started = context.io.now();
    let handoff_to = options.handoff_to;
    let levels_before = Box::pin(read_party_levels(context.io, cancel)).await;
    let resolved = resolve_target(context.data, &station.target, context.graph);
    let (location_map, location_cell, resolved_result) = match resolved {
        ResolveOutcome::Resolved { target } => (Some(target.map_id()), target.cell(), Ok(target)),
        ResolveOutcome::Failed { detail } => (None, None, Err(detail)),
    };
    let mut start_event = RunEventInput::new(RunEventType::StationStart);
    start_event.chapter = context.chapter;
    start_event.segment = Some(context.segment.index);
    start_event.section = Some(context.segment.section.clone());
    start_event.station = Some(station.index);
    start_event.action = Some(station.do_action.as_str().to_owned());
    start_event.to = Some(describe_reference(&station.target));
    start_event.map = Some(location_map);
    start_event.cell = Some(location_cell);
    context.log.record(start_event);

    let (outcome, handed_off) = match resolved_result {
        Err(detail) => (
            StationOutcome::Failed(failure(
                StationFailureReason::TargetUnresolved,
                detail,
                false,
            )),
            false,
        ),
        Ok(target) => {
            match Box::pin(run_station_action(
                context,
                station,
                &target,
                handoff_to.as_ref(),
                cancel,
            ))
            .await
            {
                Ok((result, handed)) => (result, handed),
                Err(error) => {
                    if is_abort(&error, cancel) {
                        return Err(error);
                    }
                    (
                        StationOutcome::Failed(failure(
                            StationFailureReason::StationError,
                            error_text(&error),
                            true,
                        )),
                        false,
                    )
                }
            }
        }
    };
    let (status, result) = outcome_status(&outcome);
    let evidence_rows: Vec<String> = outcome_evidence(&outcome)
        .map(|rows| rows.iter().map(|row| row.detail.clone()).collect())
        .unwrap_or_default();
    let is_failed_or_blocked =
        matches!(result, RunStationResult::Failed | RunStationResult::Blocked);
    let levels_after = Box::pin(read_party_levels(context.io, cancel)).await;
    // 12-16 (task 182): in live mode, also capture one bounded read-only state snapshot for
    // failed/blocked `station.end` and `blocked`. `capture_failure_state` returns `None` when no
    // capture is configured (simulated execution).
    let failure_state = if is_failed_or_blocked {
        Box::pin(context.capture_failure_state(cancel)).await
    } else {
        None
    };
    record_level_changes(
        context,
        station,
        levels_before.as_deref(),
        levels_after.as_deref(),
    );
    let mut end_event = RunEventInput::new(RunEventType::StationEnd);
    end_event.chapter = context.chapter;
    end_event.segment = Some(context.segment.index);
    end_event.section = Some(context.segment.section.clone());
    end_event.station = Some(station.index);
    end_event.status = Some(status.to_owned());
    end_event.result = Some(result);
    end_event.action = Some(station.do_action.as_str().to_owned());
    end_event.to = Some(describe_reference(&station.target));
    end_event.map = Some(location_map);
    end_event.cell = Some(location_cell);
    end_event.evidence = Some(evidence_rows);
    end_event.note = Some(outcome_detail(&outcome).to_owned());
    end_event.ms = Some(Some((context.io.now() - started).max(0.0)));
    end_event.state = failure_state.clone();
    context.log.record(end_event);
    if let StationOutcome::NeedsHandling(value) = &outcome {
        let mut blocked = RunEventInput::new(RunEventType::Blocked);
        blocked.chapter = context.chapter;
        blocked.segment = Some(context.segment.index);
        blocked.section = Some(context.segment.section.clone());
        blocked.station = Some(station.index);
        blocked.reason = Some(value.need.as_str().to_owned());
        blocked.note = Some(value.detail.clone());
        blocked.state = failure_state;
        context.log.record(blocked);
    }
    if handed_off && let Some(handoff_to) = handoff_to.as_ref() {
        let mut event = RunEventInput::new(RunEventType::Handoff);
        event.chapter = context.chapter;
        event.segment = Some(context.segment.index);
        event.section = Some(context.segment.section.clone());
        event.station = Some(station.index);
        event.to = Some(format!("station:{}", handoff_to.index));
        event.reason = Some("unanswered-choice".to_owned());
        event.note = Some(format!(
            "剧情选项交给下一站（第 {} 站 choose）回答",
            handoff_to.index + 1
        ));
        context.log.record(event);
    }
    Ok(outcome)
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use async_trait::async_trait;
    use ffpr_data::script::{
        BoundObjectKind, EffectOccurrence, EventEffect, EventNode, ScriptEffect,
        ScriptEffectPayload, ScriptFile, ScriptFileIndex, ScriptSource, always, build_flag_graph,
    };
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Mutex};

    use ffpr_data::shared::Env;
    use ffpr_data::{Cell, FlagGraph, GameData, load_flag_graph, load_game_data};
    use ffpr_io::sim::battle::{SimBattle, SimBattleOptions};
    use ffpr_io::sim::{
        Facing, GameRepository, GameScene, GameState, GameStateInit, PartyMemberState,
        PositionState, SimGameIO, SimGameIOOptions, create_sim_game_io,
    };
    use ffpr_io::{Fields, GameIO, GameIoError, Reply};
    use ffpr_skills::battle::record::BattleLog;
    use ffpr_skills::battle::record::types::BattleKind;
    use ffpr_skills::battle::rules::Strategy;
    use ffpr_skills::testing::story::FakeStoryIO;
    use serde_json::{Map, Value, json};
    use tokio_util::sync::CancellationToken;

    use crate::log::{RunEvent, RunEventType, RunStationResult, is_run_event};
    use crate::plan::{
        BossReference, ChestReference, EventReference, NpcReference, PlanBattle, PlanBoss,
        PlanChoose, PlanStation, PlanStationAction, RestorePointReference, SavePointReference,
        SegmentPlan, StationTarget,
    };
    use crate::testing::character::{
        TEST_CHARACTER_ID, TEST_CHARACTER_STATS, with_test_character_data,
    };
    use crate::testing::station_fake_game::{
        ChoiceSpec, ChosenOption, DialogSpec, FakeGame, FakeGameOptions, FakeGameStart,
        StationBehaviors, cell_key, create_fake_game, empty_behaviors, fixture_game_data,
        station_fixture_env,
    };
    use crate::testing::station_helpers::{
        ContextOptions, MemoryLog, map_target, runner_context, segment, station, station_context,
    };

    use super::{StationRunOptions, grind_targets, run_station};
    use crate::station::battle::{BattleRunKind, FightCurrentOptions, fight_current};
    use crate::station::segment::run_segment;
    use crate::station::types::{
        SegmentOutcome, StationEvidenceKind, StationFailureReason, StationHandlingNeed,
        StationOutcome,
    };
    use crate::testing::plan::boss_table;

    fn event_target(map_id: i64, file: &str, entity_id: i64) -> StationTarget {
        StationTarget::Event(EventReference {
            map_id,
            file: file.to_owned(),
            entity_id,
            name: None,
        })
    }

    fn npc_target_public(map_id: i64, file: &str, entity_id: i64) -> StationTarget {
        StationTarget::Npc(NpcReference {
            map_id,
            file: file.to_owned(),
            entity_id,
            name: None,
        })
    }

    fn chest_target(map_id: i64, flag_id: i64) -> StationTarget {
        StationTarget::Chest(ChestReference {
            map_id,
            flag_id,
            name: None,
        })
    }

    fn save_target(map_id: i64, cell: Cell) -> StationTarget {
        StationTarget::SavePoint(SavePointReference {
            map_id,
            cell,
            name: None,
        })
    }

    fn restore_target(map_id: i64, cell: Cell) -> StationTarget {
        StationTarget::RestorePoint(RestorePointReference {
            map_id,
            cell,
            name: None,
        })
    }

    fn boss_target(group_id: i64) -> StationTarget {
        StationTarget::Boss(BossReference {
            group_id,
            name: None,
        })
    }

    fn dialog_at(map_id: i64, cell: Cell, lines: &[&str]) -> HashMap<String, DialogSpec> {
        let mut dialogs = HashMap::new();
        dialogs.insert(
            cell_key(map_id, cell),
            DialogSpec {
                speaker: "测试旅人".to_owned(),
                lines: lines.iter().map(|line| (*line).to_owned()).collect(),
            },
        );
        dialogs
    }

    fn choose_at(map_id: i64, cell: Cell, options: &[&str]) -> HashMap<String, ChoiceSpec> {
        let mut choices = HashMap::new();
        choices.insert(
            cell_key(map_id, cell),
            ChoiceSpec {
                options: options.iter().map(|option| (*option).to_owned()).collect(),
                cursor: None,
            },
        );
        choices
    }

    fn behaviors_with(
        dialogs: HashMap<String, DialogSpec>,
        choices: HashMap<String, ChoiceSpec>,
    ) -> StationBehaviors {
        let mut behaviors = empty_behaviors();
        behaviors.dialogs = dialogs;
        behaviors.choices = choices;
        behaviors
    }

    fn make_game(
        map_id: i64,
        cell: Cell,
        behaviors: StationBehaviors,
        options: FakeGameOptions,
    ) -> FakeGame {
        create_fake_game(
            FakeGameStart {
                map_id,
                cell,
                facing: None,
            },
            behaviors,
            options,
        )
        .expect("station fake game")
    }

    fn chosen(fake: &FakeGame) -> Option<ChosenOption> {
        fake.extras
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .chosen
            .clone()
    }

    fn evidence_details(outcome: &StationOutcome) -> Vec<String> {
        match outcome {
            StationOutcome::Done(value) => value
                .evidence
                .iter()
                .map(|row| row.detail.clone())
                .collect(),
            StationOutcome::AlreadyDone(value) => value
                .evidence
                .iter()
                .map(|row| row.detail.clone())
                .collect(),
            StationOutcome::NeedsHandling(value) => value
                .evidence
                .iter()
                .map(|row| row.detail.clone())
                .collect(),
            _ => Vec::new(),
        }
    }

    fn outcome_kind(outcome: &StationOutcome) -> &'static str {
        outcome.kind()
    }

    fn segment_outcome_kind(outcome: &SegmentOutcome) -> &'static str {
        match outcome {
            SegmentOutcome::Done { .. } => "done",
            SegmentOutcome::Failed { .. } => "failed",
            SegmentOutcome::NeedsHandling { .. } => "needs-handling",
        }
    }

    fn instruction(mnemonic: &str, i_values: Vec<i64>, s_values: Vec<&str>) -> serde_json::Value {
        json!({
            "mnemonic": mnemonic,
            "type": 1,
            "operands": {
                "iValues": i_values,
                "rValues": [],
                "sValues": s_values,
            },
        })
    }

    fn boss_graph(data: &ffpr_data::GameData, with_after_battle: bool) -> FlagGraph {
        let name = "sc_e_boss";
        let next = "sc_e_boss_next";
        let location = "Res/Map/Map_StationBoss/Map_StationBoss";
        let start = ScriptFile {
            name: name.to_owned(),
            aliases: vec![name.to_owned()],
            source: ScriptSource::Disk,
            location: format!("{location}/sc_e_boss.json"),
            value: json!({
                "Name": name,
                "Segments": [{ "Label": "Main", "EntryPoint": 0, "Count": 2 }],
                "Mnemonics": [
                    instruction("Nop", vec![], vec![]),
                    instruction("ChangeScript", vec![], vec![next]),
                ],
            })
            .into(),
        };
        let mut mnemonics = vec![
            instruction("Nop", vec![], vec![]),
            instruction("EncountBoss", vec![900], vec![]),
        ];
        if with_after_battle {
            mnemonics.push(instruction("Msg", vec![0], vec!["TEST_BOSS_AFTER"]));
            mnemonics.push(instruction("SetFlag", vec![29], vec!["ScenarioFlag1"]));
        }
        let continuation = ScriptFile {
            name: next.to_owned(),
            aliases: vec![next.to_owned()],
            source: ScriptSource::Disk,
            location: format!("{location}/sc_e_boss_next.json"),
            value: json!({
                "Name": next,
                "Segments": [{
                    "Label": "Main",
                    "EntryPoint": 0,
                    "Count": if with_after_battle { 4 } else { 2 },
                }],
                "Mnemonics": mnemonics,
            })
            .into(),
        };
        let files = vec![start.clone(), continuation.clone()];
        let mut script_index = ScriptFileIndex {
            files,
            by_name: Default::default(),
        };
        script_index
            .by_name
            .insert(name.to_lowercase(), vec![start]);
        script_index
            .by_name
            .insert(next.to_lowercase(), vec![continuation]);
        let maps = data
            .maps
            .iter()
            .map(|map| map.file.clone())
            .collect::<Vec<_>>();
        let names = [(77_i64, name.to_owned())].into_iter().collect();
        build_flag_graph(&maps, &script_index, &names).expect("boss graph builds")
    }

    fn fake_with_graph(
        start_map: i64,
        start_cell: Cell,
        options: FakeGameOptions,
    ) -> (FakeGame, FlagGraph) {
        let data = fixture_game_data();
        let graph = boss_graph(data.as_ref(), false);
        let mut options = options;
        options.graph = Some(graph.clone());
        let fake = make_game(start_map, start_cell, empty_behaviors(), options);
        (fake, graph)
    }

    fn segment_with_battle(stations: Vec<PlanStation>, battle: Vec<PlanBattle>) -> SegmentPlan {
        let mut plan = segment(stations);
        plan.battle = battle;
        plan
    }

    fn segment_with_bosses(stations: Vec<PlanStation>, bosses: Vec<PlanBoss>) -> SegmentPlan {
        let mut plan = segment(stations);
        plan.bosses = bosses;
        plan
    }

    fn boss_plan(save_first: Option<SavePointReference>) -> PlanBoss {
        PlanBoss {
            target: BossReference {
                group_id: 900,
                name: None,
            },
            heal_first: false,
            save_first,
            tables: vec![boss_table()],
            notes: None,
        }
    }

    fn events_fixture_env() -> Env {
        let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("..")
            .join("test")
            .join("fixtures")
            .join("io")
            .join("sim")
            .join("events");
        let root = root.to_string_lossy().into_owned();
        Env::from_pairs([
            ("FFPR_DEPS", root.as_str()),
            ("FFPR_GAME_EXPORT", root.as_str()),
        ])
    }

    struct FlowEnv {
        data: Arc<GameData>,
        graph: FlagGraph,
        state: GameState,
        io: SimGameIO,
    }

    fn load_flow_env(cell: Cell) -> FlowEnv {
        let env = events_fixture_env();
        let data = load_game_data("ff1", &env).expect("event fixture data");
        let graph = load_flag_graph("ff1", &env).expect("event fixture graph");
        let init = GameStateInit {
            position: PositionState {
                map_id: 20,
                cell,
                layer: Some(1),
                facing: Facing::Down,
            },
            party: Some(vec![PartyMemberState {
                character_id: Some(TEST_CHARACTER_ID),
                name: "测试勇者".to_owned(),
                job_id: Some(1),
                job: "自由人".to_owned(),
                level: 1,
                hp: 30,
                max_hp: 30,
                mp: 5,
                max_mp: 5,
                statuses: Vec::new(),
                skills: Vec::new(),
                equipment: None,
                experience: None,
                stats: Some(TEST_CHARACTER_STATS),
            }]),
            ..GameStateInit::new(PositionState {
                map_id: 20,
                cell,
                layer: Some(1),
                facing: Facing::Down,
            })
        };
        let state = GameState::new(init).expect("flow state");
        let repository = GameRepository::new(Arc::clone(&data), Some(env));
        let io = create_sim_game_io(
            state.clone(),
            repository,
            SimGameIOOptions {
                milliseconds_per_cell: None,
                encounter_every_steps: Some(0.0),
                seed: None,
                graph: Some(graph.clone()),
                layers: None,
                signal: None,
            },
        )
        .expect("flow sim io");
        FlowEnv {
            data,
            graph,
            state,
            io,
        }
    }

    fn object_value(value: Option<&Value>) -> Map<String, Value> {
        match value {
            Some(Value::Object(map)) => map.clone(),
            _ => Map::new(),
        }
    }

    fn reply_from_json(value: Value) -> Reply {
        match value {
            Value::Object(map) => map,
            _ => Map::new(),
        }
    }

    fn cutscene_dialog_sample(base: Reply, map_id: i64, line: &str) -> Reply {
        let mut reply = base;
        let mut sample = object_value(reply.get("sample"));
        sample.insert(
            "scene".to_owned(),
            json!({ "name": "Field", "state": "Event" }),
        );
        let mut user = object_value(sample.get("user"));
        user.insert("mapId".to_owned(), json!(map_id));
        sample.insert("user".to_owned(), Value::Object(user));
        sample.insert(
            "dialog".to_owned(),
            json!({
                "open": true,
                "playing": true,
                "speaker": "蕾娜",
                "lines": [line],
            }),
        );
        sample.insert("choice".to_owned(), Value::Null);
        reply.insert("sample".to_owned(), Value::Object(sample));
        reply
    }

    fn cutscene_pos(base: Reply, map_id: i64, state: &str) -> Reply {
        let mut reply = base;
        let mut pos = object_value(reply.get("pos"));
        pos.insert("map".to_owned(), json!(map_id));
        pos.insert("state".to_owned(), json!(state));
        reply.insert("pos".to_owned(), Value::Object(pos));
        reply
    }

    fn story_reply(pages: i64, map_id: i64, cell: Cell) -> Reply {
        reply_from_json(json!({
            "ok": true,
            "error": null,
            "stop": "free",
            "kind": null,
            "options": [],
            "pages": pages,
            "map": map_id,
            "cell": [cell[0], cell[1]],
        }))
    }

    struct CutsceneStepIo<'a> {
        inner: &'a dyn GameIO,
        state: GameState,
        phase: Mutex<&'static str>,
        story_count: AtomicUsize,
    }

    #[async_trait]
    impl GameIO for CutsceneStepIo<'_> {
        async fn send(
            &self,
            op: &str,
            fields: Option<Fields>,
            wait_ms: Option<u64>,
            cancel: &CancellationToken,
        ) -> Result<Reply, GameIoError> {
            {
                let mut phase = self.phase.lock().expect("phase");
                if op == "story" && *phase == "cutscene" {
                    self.story_count.fetch_add(1, Ordering::SeqCst);
                    *phase = "done";
                    return Ok(story_reply(2, 10, [2, 1]));
                }
            }
            let reply = self.inner.send(op, fields, wait_ms, cancel).await?;
            let mut phase = self.phase.lock().expect("phase");
            if op == "walkpath" && *phase == "idle" && self.state.snapshot().position.cell == [2, 1]
            {
                *phase = "waiting";
            }
            if op == "pos" && *phase == "cutscene" {
                return Ok(cutscene_pos(reply, 578, "Event"));
            }
            Ok(reply)
        }

        async fn query(
            &self,
            query: &str,
            fields: Option<Fields>,
            cancel: &CancellationToken,
        ) -> Result<Reply, GameIoError> {
            let reply = self.inner.query(query, fields, cancel).await?;
            let phase = self.phase.lock().expect("phase");
            if query == "sample" && *phase == "cutscene" {
                return Ok(cutscene_dialog_sample(reply, 578, "唔……"));
            }
            Ok(reply)
        }

        async fn run_ps(
            &self,
            script: &str,
            cancel: &CancellationToken,
        ) -> Result<String, GameIoError> {
            self.inner.run_ps(script, cancel).await
        }

        async fn sleep(&self, ms: u64, cancel: &CancellationToken) -> Result<(), GameIoError> {
            self.inner.sleep(ms, cancel).await?;
            let mut phase = self.phase.lock().expect("phase");
            if *phase == "waiting" {
                *phase = "cutscene";
            }
            Ok(())
        }

        fn now(&self) -> f64 {
            self.inner.now()
        }
    }

    struct PreDialogIo<'a> {
        inner: &'a dyn GameIO,
        in_cutscene: Mutex<bool>,
        order: Mutex<Vec<String>>,
    }

    #[async_trait]
    impl GameIO for PreDialogIo<'_> {
        async fn send(
            &self,
            op: &str,
            fields: Option<Fields>,
            wait_ms: Option<u64>,
            cancel: &CancellationToken,
        ) -> Result<Reply, GameIoError> {
            {
                let mut cutscene = self.in_cutscene.lock().expect("cutscene");
                if op == "story" && *cutscene {
                    self.order.lock().expect("order").push("story".to_owned());
                    *cutscene = false;
                    return Ok(story_reply(2, 10, [2, 2]));
                }
            }
            if op == "walkpath" {
                self.order
                    .lock()
                    .expect("order")
                    .push("walkpath".to_owned());
            }
            let reply = self.inner.send(op, fields, wait_ms, cancel).await?;
            let cutscene = self.in_cutscene.lock().expect("cutscene");
            if op == "pos" && *cutscene {
                return Ok(cutscene_pos(reply, 578, "Event"));
            }
            Ok(reply)
        }

        async fn query(
            &self,
            query: &str,
            fields: Option<Fields>,
            cancel: &CancellationToken,
        ) -> Result<Reply, GameIoError> {
            let reply = self.inner.query(query, fields, cancel).await?;
            let cutscene = self.in_cutscene.lock().expect("cutscene");
            if query == "sample" && *cutscene {
                return Ok(cutscene_dialog_sample(reply, 578, "残留对话"));
            }
            Ok(reply)
        }

        async fn run_ps(
            &self,
            script: &str,
            cancel: &CancellationToken,
        ) -> Result<String, GameIoError> {
            self.inner.run_ps(script, cancel).await
        }

        async fn sleep(&self, ms: u64, cancel: &CancellationToken) -> Result<(), GameIoError> {
            self.inner.sleep(ms, cancel).await
        }

        fn now(&self) -> f64 {
            self.inner.now()
        }
    }

    struct ChoiceAtStartIo<'a> {
        inner: &'a dyn GameIO,
        choice: Mutex<Option<(Vec<String>, i64)>>,
        chosen: Mutex<Option<ChosenOption>>,
        story_calls: AtomicUsize,
    }

    #[async_trait]
    impl GameIO for ChoiceAtStartIo<'_> {
        async fn send(
            &self,
            op: &str,
            fields: Option<Fields>,
            wait_ms: Option<u64>,
            cancel: &CancellationToken,
        ) -> Result<Reply, GameIoError> {
            if op == "story" {
                self.story_calls.fetch_add(1, Ordering::SeqCst);
            }
            if op == "keys" {
                let mut choice = self.choice.lock().expect("choice");
                if let Some((options, cursor)) = choice.as_mut() {
                    let keys: Vec<String> = fields
                        .as_ref()
                        .and_then(|fields| fields.get("keys"))
                        .and_then(Value::as_array)
                        .map(|items| {
                            items
                                .iter()
                                .filter_map(|item| item.as_str().map(str::to_owned))
                                .collect()
                        })
                        .unwrap_or_default();
                    for raw in &keys {
                        let name = raw.split(':').next().unwrap_or(raw);
                        if name == "Down" {
                            *cursor = (*cursor + 1).min(options.len() as i64 - 1);
                        } else if name == "Up" {
                            *cursor = (*cursor - 1).max(0);
                        } else if name == "Enter" || name == "TextEnter" {
                            let index = *cursor;
                            let option = options
                                .get(index as usize)
                                .cloned()
                                .unwrap_or_else(|| index.to_string());
                            *self.chosen.lock().expect("chosen") =
                                Some(ChosenOption { index, option });
                            *choice = None;
                            break;
                        }
                    }
                    return Ok(reply_from_json(json!({
                        "ok": true,
                        "sent": keys.len(),
                        "via": "game",
                        "error": null,
                    })));
                }
            }
            let reply = self.inner.send(op, fields, wait_ms, cancel).await?;
            let choice = self.choice.lock().expect("choice");
            if op == "pos" && choice.is_some() {
                return Ok(cutscene_pos(reply, 10, "Event"));
            }
            Ok(reply)
        }

        async fn query(
            &self,
            query: &str,
            fields: Option<Fields>,
            cancel: &CancellationToken,
        ) -> Result<Reply, GameIoError> {
            let reply = self.inner.query(query, fields, cancel).await?;
            if query != "sample" {
                return Ok(reply);
            }
            let choice = self.choice.lock().expect("choice");
            let Some((options, cursor)) = choice.as_ref() else {
                return Ok(reply);
            };
            let mut reply = reply;
            let mut sample = object_value(reply.get("sample"));
            sample.insert(
                "scene".to_owned(),
                json!({ "name": "Field", "state": "Event" }),
            );
            sample.insert(
                "dialog".to_owned(),
                json!({
                    "open": true,
                    "playing": false,
                    "speaker": null,
                    "lines": ["要换人掌舵吗？"],
                }),
            );
            sample.insert(
                "choice".to_owned(),
                json!({
                    "select": {
                        "open": true,
                        "options": options,
                        "labels": options,
                        "cursor": cursor,
                    },
                    "multiple": null,
                }),
            );
            reply.insert("sample".to_owned(), Value::Object(sample));
            Ok(reply)
        }

        async fn run_ps(
            &self,
            script: &str,
            cancel: &CancellationToken,
        ) -> Result<String, GameIoError> {
            self.inner.run_ps(script, cancel).await
        }

        async fn sleep(&self, ms: u64, cancel: &CancellationToken) -> Result<(), GameIoError> {
            self.inner.sleep(ms, cancel).await
        }

        fn now(&self) -> f64 {
            self.inner.now()
        }
    }

    struct UnplannedChoiceIo<'a> {
        inner: &'a dyn GameIO,
        keys_sent: AtomicUsize,
    }

    #[async_trait]
    impl GameIO for UnplannedChoiceIo<'_> {
        async fn send(
            &self,
            op: &str,
            fields: Option<Fields>,
            wait_ms: Option<u64>,
            cancel: &CancellationToken,
        ) -> Result<Reply, GameIoError> {
            if op == "keys" {
                self.keys_sent.fetch_add(1, Ordering::SeqCst);
            }
            let reply = self.inner.send(op, fields, wait_ms, cancel).await?;
            if op == "pos" {
                return Ok(cutscene_pos(reply, 10, "Event"));
            }
            Ok(reply)
        }

        async fn query(
            &self,
            query: &str,
            fields: Option<Fields>,
            cancel: &CancellationToken,
        ) -> Result<Reply, GameIoError> {
            let reply = self.inner.query(query, fields, cancel).await?;
            if query != "sample" {
                return Ok(reply);
            }
            let mut reply = reply;
            let mut sample = object_value(reply.get("sample"));
            sample.insert(
                "scene".to_owned(),
                json!({ "name": "Field", "state": "Event" }),
            );
            sample.insert(
                "dialog".to_owned(),
                json!({
                    "open": true,
                    "playing": false,
                    "speaker": null,
                    "lines": ["未计划问题"],
                }),
            );
            sample.insert(
                "choice".to_owned(),
                json!({
                    "select": {
                        "open": true,
                        "options": ["继续", "离开"],
                        "labels": ["继续", "离开"],
                        "cursor": 0,
                    },
                    "multiple": null,
                }),
            );
            reply.insert("sample".to_owned(), Value::Object(sample));
            Ok(reply)
        }

        async fn run_ps(
            &self,
            script: &str,
            cancel: &CancellationToken,
        ) -> Result<String, GameIoError> {
            self.inner.run_ps(script, cancel).await
        }

        async fn sleep(&self, ms: u64, cancel: &CancellationToken) -> Result<(), GameIoError> {
            self.inner.sleep(ms, cancel).await
        }

        fn now(&self) -> f64 {
            self.inner.now()
        }
    }

    struct DeferredCutsceneIo<'a> {
        inner: &'a dyn GameIO,
        state: GameState,
        phase: Mutex<&'static str>,
        story_count: AtomicUsize,
    }

    #[async_trait]
    impl GameIO for DeferredCutsceneIo<'_> {
        async fn send(
            &self,
            op: &str,
            fields: Option<Fields>,
            wait_ms: Option<u64>,
            cancel: &CancellationToken,
        ) -> Result<Reply, GameIoError> {
            {
                let mut phase = self.phase.lock().expect("phase");
                if op == "story" && *phase == "dialog" {
                    self.story_count.fetch_add(1, Ordering::SeqCst);
                    *phase = "done";
                    return Ok(story_reply(1, 10, [2, 1]));
                }
            }
            let reply = self.inner.send(op, fields, wait_ms, cancel).await?;
            let mut phase = self.phase.lock().expect("phase");
            if op == "walkpath" && *phase == "idle" && self.state.snapshot().position.cell == [2, 1]
            {
                *phase = "waiting";
            }
            if op == "pos" && *phase == "map-changed" {
                return Ok(cutscene_pos(reply, 578, "Player"));
            }
            if op == "pos" && *phase == "dialog" {
                return Ok(cutscene_pos(reply, 578, "Event"));
            }
            Ok(reply)
        }

        async fn query(
            &self,
            query: &str,
            fields: Option<Fields>,
            cancel: &CancellationToken,
        ) -> Result<Reply, GameIoError> {
            let reply = self.inner.query(query, fields, cancel).await?;
            let mut phase = self.phase.lock().expect("phase");
            if query == "sample" && *phase == "map-changed" {
                *phase = "dialog";
                let mut reply = reply;
                let mut sample = object_value(reply.get("sample"));
                let mut user = object_value(sample.get("user"));
                user.insert("mapId".to_owned(), json!(578));
                sample.insert("user".to_owned(), Value::Object(user));
                reply.insert("sample".to_owned(), Value::Object(sample));
                return Ok(reply);
            }
            if query == "sample" && *phase == "dialog" {
                return Ok(cutscene_dialog_sample(reply, 578, "换图后打开的对话"));
            }
            Ok(reply)
        }

        async fn run_ps(
            &self,
            script: &str,
            cancel: &CancellationToken,
        ) -> Result<String, GameIoError> {
            self.inner.run_ps(script, cancel).await
        }

        async fn sleep(&self, ms: u64, cancel: &CancellationToken) -> Result<(), GameIoError> {
            self.inner.sleep(ms, cancel).await?;
            let mut phase = self.phase.lock().expect("phase");
            if *phase == "waiting" {
                *phase = "map-changed";
            }
            Ok(())
        }

        fn now(&self) -> f64 {
            self.inner.now()
        }
    }

    async fn run_one(
        fake: &FakeGame,
        log: &MemoryLog,
        plan: &SegmentPlan,
        station: &PlanStation,
        options: ContextOptions<'_>,
    ) -> StationOutcome {
        let context = station_context(&fake.io, fake.data.as_ref(), log, plan.clone(), options);
        let cancel = CancellationToken::new();
        run_station(&context, station, StationRunOptions::default(), &cancel)
            .await
            .expect("run_station")
    }

    #[tokio::test]
    async fn an_open_station_proves_a_chest_by_its_flag_and_the_item_it_gained() {
        let fake = make_game(10, [2, 1], empty_behaviors(), FakeGameOptions::default());
        let log = MemoryLog::new();
        let target = chest_target(10, 11);
        let plan = segment(vec![station(0, PlanStationAction::Open, target.clone())]);
        let result = run_one(&fake, &log, &plan, &plan.stations[0], Default::default()).await;

        assert_eq!(outcome_kind(&result), "done");
        match &result {
            StationOutcome::Done(value) => {
                assert!(
                    value
                        .evidence
                        .iter()
                        .any(|row| row.kind == StationEvidenceKind::Chest)
                );
                assert!(
                    value
                        .evidence
                        .iter()
                        .any(|row| row.kind == StationEvidenceKind::Item)
                );
            }
            _ => panic!("expected done"),
        }
        assert!(fake.state.is_chest_open(10, 11));
        assert_eq!(
            fake.state
                .snapshot()
                .items
                .iter()
                .find(|item| item.item_id == 10)
                .map(|item| item.count),
            Some(2)
        );
        let chest = log.by_type(RunEventType::Chest);
        assert_eq!(chest[0].opened, Some(true));
        assert_eq!(chest[0].count, Some(2));
        assert_eq!(
            log.by_type(RunEventType::StationStart)[0].action.as_deref(),
            Some("open")
        );
        assert_eq!(
            log.by_type(RunEventType::StationEnd)[0].result,
            Some(RunStationResult::Done)
        );
    }

    #[tokio::test]
    async fn a_chest_that_was_already_open_is_reported_as_already_done_without_another_reward() {
        let fake = make_game(10, [2, 1], empty_behaviors(), FakeGameOptions::default());
        fake.state
            .open_chest(
                10,
                11,
                Some(ffpr_io::sim::ItemStack {
                    item_id: 10,
                    count: 2,
                }),
            )
            .expect("open chest");
        let before = fake
            .state
            .snapshot()
            .items
            .iter()
            .find(|item| item.item_id == 10)
            .map(|item| item.count);
        let log = MemoryLog::new();
        let target = chest_target(10, 11);
        let plan = segment(vec![station(0, PlanStationAction::Open, target)]);
        let result = run_one(&fake, &log, &plan, &plan.stations[0], Default::default()).await;

        assert_eq!(outcome_kind(&result), "already-done");
        match &result {
            StationOutcome::AlreadyDone(value) => {
                assert!(
                    value
                        .evidence
                        .iter()
                        .any(|row| row.kind == StationEvidenceKind::Chest)
                );
            }
            _ => panic!("expected already-done"),
        }
        assert_eq!(
            fake.state
                .snapshot()
                .items
                .iter()
                .find(|item| item.item_id == 10)
                .map(|item| item.count),
            before
        );
    }

    #[tokio::test]
    async fn talking_to_an_npc_is_done_only_after_the_dialog_evidence() {
        let behaviors =
            behaviors_with(dialog_at(10, [3, 1], &["你好", "路上小心"]), HashMap::new());
        let fake = make_game(10, [2, 1], behaviors, FakeGameOptions::default());
        let log = MemoryLog::new();
        let target = npc_target_public(10, "entity_default.json", 8);
        let plan = segment(vec![station(0, PlanStationAction::Talk, target)]);
        let result = run_one(&fake, &log, &plan, &plan.stations[0], Default::default()).await;

        assert_eq!(outcome_kind(&result), "done");
        match &result {
            StationOutcome::Done(value) => {
                assert!(
                    value
                        .evidence
                        .iter()
                        .any(|row| row.kind == StationEvidenceKind::Dialog)
                );
                assert!(value.detail.contains("对话"));
            }
            _ => panic!("expected done"),
        }
    }

    #[tokio::test]
    async fn an_answered_choice_is_selected_and_the_plans_option_is_consumed_once() {
        let behaviors = behaviors_with(HashMap::new(), choose_at(10, [2, 3], &["继续", "离开"]));
        let fake = make_game(10, [2, 2], behaviors, FakeGameOptions::default());
        let log = MemoryLog::new();
        let target = event_target(10, "ev_story.json", 7);
        let mut plan_station = station(0, PlanStationAction::Choose, target);
        plan_station.choose = Some(PlanChoose::Index(1));
        let plan = segment(vec![plan_station.clone()]);
        let result = run_one(&fake, &log, &plan, &plan_station, Default::default()).await;

        assert_eq!(outcome_kind(&result), "done");
        match &result {
            StationOutcome::Done(value) => {
                assert!(
                    value
                        .evidence
                        .iter()
                        .any(|row| row.kind == StationEvidenceKind::Choice
                            && row.detail.contains("离开"))
                );
            }
            _ => panic!("expected done"),
        }
        assert_eq!(
            chosen(&fake),
            Some(ChosenOption {
                index: 1,
                option: "离开".to_owned()
            })
        );
        assert_eq!(fake.state.snapshot().scene, GameScene::Free);
    }

    #[tokio::test]
    async fn an_option_the_plan_did_not_answer_stops_the_station_with_the_visible_options() {
        let behaviors = behaviors_with(HashMap::new(), choose_at(10, [2, 3], &["继续", "离开"]));
        let fake = make_game(10, [2, 2], behaviors, FakeGameOptions::default());
        let log = MemoryLog::new();
        let target = event_target(10, "ev_story.json", 7);
        let plan_station = station(0, PlanStationAction::Choose, target);
        let plan = segment(vec![plan_station.clone()]);
        let result = run_one(&fake, &log, &plan, &plan_station, Default::default()).await;

        assert_eq!(outcome_kind(&result), "needs-handling");
        match &result {
            StationOutcome::NeedsHandling(value) => {
                assert_eq!(value.need, StationHandlingNeed::UnansweredChoice);
                assert_eq!(
                    value.choice.as_ref().map(|choice| choice.options.clone()),
                    Some(vec!["继续".to_owned(), "离开".to_owned()])
                );
                assert!(value.detail.contains("计划没回答这个选项"));
            }
            _ => panic!("expected needs-handling"),
        }
        assert_eq!(chosen(&fake), None);
        assert_eq!(fake.state.snapshot().scene, GameScene::Choice);
        let end = &log.by_type(RunEventType::StationEnd)[0];
        assert_eq!(end.result, Some(RunStationResult::Blocked));
    }

    fn choice_graph() -> FlagGraph {
        let always_path = always();
        FlagGraph {
            nodes: vec![EventNode {
                id: "test-choice".to_owned(),
                map_id: 10,
                map_name: "测试地图".to_owned(),
                object_kind: BoundObjectKind::Exit,
                object_name: "测试选项".to_owned(),
                cell: Some([2, 3]),
                entity_id: Some(7),
                script_id: 1,
                script_name: "sc_test_choice".to_owned(),
                script_location: "Test/sc_test_choice.json".to_owned(),
                layer: Some("ev_story".to_owned()),
                availability: always_path.clone(),
                effects: vec![EventEffect {
                    script_name: "sc_test_choice".to_owned(),
                    script_location: "Test/sc_test_choice.json".to_owned(),
                    instruction_index: 1,
                    path: always(),
                    after_battle: false,
                    effect: ScriptEffect {
                        instruction_index: 1,
                        entry_point: 0,
                        segment: "Main".to_owned(),
                        path: always(),
                        occurrence: EffectOccurrence::Unconditional,
                        payload: ScriptEffectPayload::Choice {
                            mode: Some(0),
                            default_choice: Some(0),
                        },
                    },
                }],
                writes: Vec::new(),
                reads: Vec::new(),
            }],
            edges: Vec::new(),
            bindings: Vec::new(),
            issues: Vec::new(),
            layer_stats: Vec::new(),
        }
    }

    #[tokio::test]
    async fn unanswered_choice_report_carries_the_source_event_question_and_options() {
        let graph = choice_graph();
        let behaviors = behaviors_with(HashMap::new(), choose_at(10, [2, 3], &["继续", "离开"]));
        let fake = make_game(
            10,
            [2, 2],
            behaviors,
            FakeGameOptions {
                encounter_every_steps: None,
                seed: None,
                graph: Some(graph.clone()),
            },
        );
        let log = MemoryLog::new();
        let target = event_target(10, "ev_story.json", 7);
        let plan_station = station(0, PlanStationAction::Choose, target);
        let plan = segment(vec![plan_station.clone()]);
        let result = run_one(
            &fake,
            &log,
            &plan,
            &plan_station,
            ContextOptions {
                graph: Some(&graph),
                ..Default::default()
            },
        )
        .await;

        assert_eq!(outcome_kind(&result), "needs-handling");
        let detail = match &result {
            StationOutcome::NeedsHandling(value) => value.detail.clone(),
            _ => String::new(),
        };
        assert!(
            detail.contains(
                r#"来源事件:{"kind":"event","mapId":10,"file":"ev_story.json","entityId":7}（sc_test_choice）"#
            ),
            "{detail}"
        );
        assert!(detail.contains("测试问题;选项:继续、离开"), "{detail}");
        assert_eq!(
            log.by_type(RunEventType::StationEnd)[0].note.as_deref(),
            Some(detail.as_str())
        );
    }

    #[test]
    fn grind_targets_resolve_the_plans_bestiary_book_ids_to_monster_ids() {
        let data = fixture_game_data();
        let mut plan = station(0, PlanStationAction::Grind, map_target(12));
        plan.until = Some(crate::plan::GrindUntil {
            bestiary: Some(vec![600]),
            blue_magic: None,
            battles: None,
            minutes: Some(1.0),
        });
        let targets = grind_targets(data.as_ref(), &plan).expect("grind targets");
        assert_eq!(
            targets[0],
            ffpr_skills::grind::GrindTarget::Bestiary {
                monster_ids: vec![60]
            }
        );
    }

    #[tokio::test]
    async fn a_restore_station_travels_to_the_points_map_before_rest_at_investigates_it() {
        let fake = make_game(
            12,
            [1, 1],
            empty_behaviors(),
            FakeGameOptions {
                encounter_every_steps: Some(0.0),
                ..Default::default()
            },
        );
        let log = MemoryLog::new();
        let target = restore_target(13, [2, 1]);
        let plan_station = station(0, PlanStationAction::Heal, target);
        let plan = segment(vec![plan_station.clone()]);
        let result = run_one(&fake, &log, &plan, &plan_station, Default::default()).await;

        assert_eq!(
            outcome_kind(&result),
            "done",
            "{}",
            evidence_details(&result).join(",")
        );
        assert_eq!(fake.state.snapshot().position.map_id, 13);
        match &result {
            StationOutcome::Done(value) => {
                assert!(value.detail.contains("回复点"), "{}", value.detail)
            }
            _ => panic!("expected done"),
        }
        let heal = log.by_type(RunEventType::Heal);
        assert_eq!(heal[0].used.as_deref(), Some("restorePoint"));
    }

    #[tokio::test]
    async fn a_move_station_crosses_maps_through_data_exits() {
        let fake = make_game(
            12,
            [1, 1],
            empty_behaviors(),
            FakeGameOptions {
                encounter_every_steps: Some(0.0),
                ..Default::default()
            },
        );
        let log = MemoryLog::new();
        let target = map_target(13);
        let plan_station = station(0, PlanStationAction::Move, target);
        let plan = segment(vec![plan_station.clone()]);
        let result = run_one(&fake, &log, &plan, &plan_station, Default::default()).await;

        assert_eq!(outcome_kind(&result), "done");
        match &result {
            StationOutcome::Done(value) => {
                assert!(
                    value
                        .evidence
                        .iter()
                        .any(|row| row.kind == StationEvidenceKind::Map)
                );
            }
            _ => panic!("expected done"),
        }
        assert_eq!(fake.state.snapshot().position.map_id, 13);
    }

    #[tokio::test]
    async fn an_unresolved_reference_fails_with_a_structured_reason_and_no_guessed_cell() {
        let fake = make_game(10, [1, 1], empty_behaviors(), FakeGameOptions::default());
        let log = MemoryLog::new();
        let target = chest_target(10, 999);
        let plan_station = station(0, PlanStationAction::Open, target);
        let plan = segment(vec![plan_station.clone()]);
        let result = run_one(&fake, &log, &plan, &plan_station, Default::default()).await;

        assert_eq!(outcome_kind(&result), "failed");
        match &result {
            StationOutcome::Failed(value) => {
                assert_eq!(value.reason, StationFailureReason::TargetUnresolved);
                assert!(!value.retryable);
                assert!(value.detail.contains("没有找到"), "{}", value.detail);
            }
            _ => panic!("expected failed"),
        }
    }

    #[tokio::test]
    async fn a_step_event_is_reached_by_walking_onto_its_cell_without_pressing_confirm() {
        let fake = make_game(10, [2, 2], empty_behaviors(), FakeGameOptions::default());
        let log = MemoryLog::new();
        let target = event_target(10, "ev_step.json", 21);
        let plan_station = station(0, PlanStationAction::Talk, target);
        let plan = segment(vec![plan_station.clone()]);
        let result = run_one(&fake, &log, &plan, &plan_station, Default::default()).await;

        assert_eq!(
            outcome_kind(&result),
            "done",
            "{}",
            evidence_details(&result).join(",")
        );
        assert_eq!(fake.state.snapshot().position.cell, [2, 1]);
        match &result {
            StationOutcome::Done(value) => {
                assert!(value.detail.contains("踩上"), "{}", value.detail)
            }
            _ => panic!("expected done"),
        }
    }

    #[tokio::test]
    async fn a_confirm_event_is_examined_from_a_neighbouring_cell_and_the_party_stays_there() {
        let behaviors = behaviors_with(dialog_at(10, [2, 3], &["确认测试"]), HashMap::new());
        let fake = make_game(10, [2, 2], behaviors, FakeGameOptions::default());
        let log = MemoryLog::new();
        let target = event_target(10, "ev_story.json", 7);
        let plan_station = station(0, PlanStationAction::Talk, target);
        let plan = segment(vec![plan_station.clone()]);
        let result = run_one(&fake, &log, &plan, &plan_station, Default::default()).await;

        assert_eq!(outcome_kind(&result), "done");
        assert_eq!(fake.state.snapshot().position.cell, [2, 2]);
        match &result {
            StationOutcome::Done(value) => {
                assert!(
                    value
                        .evidence
                        .iter()
                        .any(|row| row.kind == StationEvidenceKind::Dialog)
                );
            }
            _ => panic!("expected done"),
        }
    }

    #[tokio::test]
    async fn an_auto_event_is_not_walked_onto_and_the_station_waits_after_the_map_change() {
        let fake = make_game(10, [2, 2], empty_behaviors(), FakeGameOptions::default());
        let log = MemoryLog::new();
        let target = event_target(10, "ev_auto.json", 22);
        let plan_station = station(0, PlanStationAction::Story, target);
        let plan = segment(vec![plan_station.clone()]);
        let result = run_one(&fake, &log, &plan, &plan_station, Default::default()).await;

        assert_eq!(outcome_kind(&result), "done");
        match &result {
            StationOutcome::Done(value) => {
                assert!(value.detail.contains("触发方式是自动"));
            }
            _ => panic!("expected done"),
        }
        assert_eq!(fake.state.snapshot().position.cell, [2, 2]);
    }

    #[tokio::test]
    async fn an_unknown_trigger_mode_fails_the_station_and_names_the_data_layer_gap() {
        let fake = make_game(10, [3, 2], empty_behaviors(), FakeGameOptions::default());
        let log = MemoryLog::new();
        let target = event_target(10, "ev_unknown.json", 23);
        let plan_station = station(0, PlanStationAction::Talk, target);
        let plan = segment(vec![plan_station.clone()]);
        let result = run_one(&fake, &log, &plan, &plan_station, Default::default()).await;

        assert_eq!(outcome_kind(&result), "failed");
        match &result {
            StationOutcome::Failed(value) => {
                assert!(!value.retryable);
                assert!(value.detail.contains("触发方式数据层判不了"));
            }
            _ => panic!("expected failed"),
        }
        assert_eq!(fake.state.snapshot().position.cell, [3, 2]);
    }

    #[tokio::test]
    async fn a_same_map_disconnected_block_walks_out_and_back_in() {
        let fake = make_game(14, [0, 1], empty_behaviors(), FakeGameOptions::default());
        let log = MemoryLog::new();
        let target = chest_target(14, 90);
        let plan_station = station(0, PlanStationAction::Open, target);
        let plan = segment(vec![plan_station.clone()]);
        let result = run_one(&fake, &log, &plan, &plan_station, Default::default()).await;

        assert_eq!(
            outcome_kind(&result),
            "done",
            "{}",
            evidence_details(&result).join(",")
        );
        assert!(fake.state.is_chest_open(14, 90));
    }

    #[tokio::test]
    async fn an_optional_save_station_whose_menu_cannot_open_becomes_a_skip() {
        let fake = make_game(10, [1, 1], empty_behaviors(), FakeGameOptions::default());
        let log = MemoryLog::new();
        let target = save_target(10, [1, 3]);
        let mut plan_station = station(0, PlanStationAction::Save, target);
        plan_station.optional = Some(true);
        let plan = segment(vec![plan_station]);
        let mut policy = crate::station::DEFAULT_STATION_POLICY.clone();
        policy.retries = 0;
        let context = runner_context(
            &fake.io,
            fake.data.as_ref(),
            &log,
            ContextOptions {
                policy: Some(policy),
                ..Default::default()
            },
        );
        let cancel = CancellationToken::new();
        let result = run_segment(&context, &plan, Default::default(), &cancel)
            .await
            .expect("run_segment");

        match result {
            SegmentOutcome::Done { stations, .. } => {
                assert_eq!(stations.len(), 1);
                assert_eq!(stations[0].attempts, 1);
                match &stations[0].result {
                    StationOutcome::Skipped(value) => {
                        assert_eq!(value.reason, StationFailureReason::SaveFailed);
                    }
                    other => panic!("expected skipped, got {other:?}"),
                }
            }
            other => panic!("expected done, got {other:?}"),
        }
        let fallback = log.by_type(RunEventType::Fallback);
        assert_eq!(fallback[0].kind.as_deref(), Some("skip"));
    }

    #[tokio::test]
    async fn a_required_save_failure_is_retried_by_policy_and_returned_as_a_structured_failure() {
        let fake = make_game(10, [1, 1], empty_behaviors(), FakeGameOptions::default());
        let log = MemoryLog::new();
        let target = save_target(10, [1, 3]);
        let plan_station = station(0, PlanStationAction::Save, target);
        let plan = segment(vec![plan_station]);
        let mut policy = crate::station::DEFAULT_STATION_POLICY.clone();
        policy.retries = 1;
        let context = runner_context(
            &fake.io,
            fake.data.as_ref(),
            &log,
            ContextOptions {
                policy: Some(policy),
                chapter: None,
                graph: None,
                battles: None,
            },
        );
        let cancel = CancellationToken::new();
        let result = run_segment(&context, &plan, Default::default(), &cancel)
            .await
            .expect("run_segment");

        match result {
            SegmentOutcome::Failed { failed, .. } => {
                assert_eq!(failed.attempts, 2);
                match &failed.result {
                    StationOutcome::Failed(value) => {
                        assert_eq!(value.reason, StationFailureReason::SaveFailed);
                    }
                    other => panic!("expected failed, got {other:?}"),
                }
            }
            other => panic!("expected failed, got {other:?}"),
        }
        let retries = log
            .by_type(RunEventType::Fallback)
            .into_iter()
            .filter(|event| event.kind.as_deref() == Some("retry"))
            .count();
        assert_eq!(retries, 1);
    }
    #[tokio::test]
    async fn a_boss_station_finds_the_deep_encount_boss_event_and_records_a_boss_battle() {
        let (fake, graph) = fake_with_graph(
            11,
            [1, 1],
            FakeGameOptions {
                encounter_every_steps: Some(0.0),
                ..Default::default()
            },
        );
        let log = MemoryLog::new();
        let cancel = CancellationToken::new();
        let directory = std::env::temp_dir().join(format!(
            "ffpr-station-boss-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|value| value.as_nanos())
                .unwrap_or(0)
        ));
        std::fs::create_dir_all(&directory).expect("create temp dir");
        let path = directory.join("battles-ff1.jsonl");
        let battles = BattleLog::load("ff1", Some(&path), &cancel)
            .await
            .expect("battle log");
        let target = boss_target(900);
        let plan_station = station(0, PlanStationAction::Boss, target);
        let plan = segment_with_bosses(vec![plan_station.clone()], vec![boss_plan(None)]);
        let context = station_context(
            &fake.io,
            fake.data.as_ref(),
            &log,
            plan.clone(),
            ContextOptions {
                graph: Some(&graph),
                battles: Some(&battles),
                ..Default::default()
            },
        );
        let result = run_station(
            &context,
            &plan_station,
            StationRunOptions::default(),
            &cancel,
        )
        .await
        .expect("run_station");

        assert_eq!(outcome_kind(&result), "done");
        match &result {
            StationOutcome::Done(value) => {
                assert!(
                    value
                        .evidence
                        .iter()
                        .any(|row| row.kind == StationEvidenceKind::Battle)
                );
            }
            _ => panic!("expected done"),
        }
        let lines = log.by_type(RunEventType::Battle);
        assert!(!lines.is_empty());
        assert_eq!(lines[0].kind.as_deref(), Some("boss"));
        assert_eq!(lines[0].won, Some(true));
        assert_eq!(fake.state.snapshot().scene, GameScene::Free);
        let records = battles.recent_records();
        assert_eq!(records.len(), 1);
        assert_eq!(records[0].kind, BattleKind::Boss);
        assert_eq!(records[0].map_id, Some(11));
        let written = std::fs::read_to_string(&path).expect("read battle log");
        let lines: Vec<&str> = written.trim().split('\n').collect();
        assert_eq!(lines.len(), 1);
        let parsed: serde_json::Value =
            serde_json::from_str(lines[0]).expect("parse battle record");
        assert_eq!(
            parsed.get("kind").and_then(|value| value.as_str()),
            Some("boss")
        );
        let _ = std::fs::remove_dir_all(&directory);
    }

    #[tokio::test]
    async fn a_confirm_boss_finishes_its_after_battle_dialog_and_flag_writes_before_completing() {
        let data = fixture_game_data();
        let graph = boss_graph(data.as_ref(), true);
        let fake = make_game(
            11,
            [1, 1],
            empty_behaviors(),
            FakeGameOptions {
                encounter_every_steps: Some(0.0),
                seed: None,
                graph: Some(graph.clone()),
            },
        );
        let log = MemoryLog::new();
        let cancel = CancellationToken::new();
        let target = boss_target(900);
        let plan_station = station(0, PlanStationAction::Boss, target);
        let plan = segment_with_bosses(vec![plan_station.clone()], vec![boss_plan(None)]);
        let context = station_context(
            &fake.io,
            fake.data.as_ref(),
            &log,
            plan.clone(),
            ContextOptions {
                graph: Some(&graph),
                ..Default::default()
            },
        );
        let result = run_station(
            &context,
            &plan_station,
            StationRunOptions::default(),
            &cancel,
        )
        .await
        .expect("run_station");

        assert_eq!(outcome_kind(&result), "done");
        assert_eq!(fake.state.snapshot().scene, GameScene::Free);
        assert_eq!(fake.state.flag_value("ScenarioFlag1", 29), Some(1));
    }

    struct SampleBossIo<'a> {
        io: &'a dyn GameIO,
        boss: bool,
    }

    #[async_trait]
    impl GameIO for SampleBossIo<'_> {
        async fn send(
            &self,
            op: &str,
            fields: Option<Fields>,
            wait_ms: Option<u64>,
            cancel: &CancellationToken,
        ) -> Result<Reply, GameIoError> {
            self.io.send(op, fields, wait_ms, cancel).await
        }

        async fn query(
            &self,
            query: &str,
            fields: Option<Fields>,
            cancel: &CancellationToken,
        ) -> Result<Reply, GameIoError> {
            let mut reply = self.io.query(query, fields, cancel).await?;
            if query != "sample" {
                return Ok(reply);
            }
            if let Some(serde_json::Value::Object(sample)) = reply.get_mut("sample")
                && let Some(serde_json::Value::Object(battle)) = sample.get_mut("battle")
            {
                battle.insert("boss".to_owned(), json!(self.boss));
            }
            Ok(reply)
        }

        async fn run_ps(
            &self,
            script: &str,
            cancel: &CancellationToken,
        ) -> Result<String, GameIoError> {
            self.io.run_ps(script, cancel).await
        }

        async fn sleep(&self, ms: u64, cancel: &CancellationToken) -> Result<(), GameIoError> {
            self.io.sleep(ms, cancel).await
        }

        fn now(&self) -> f64 {
            self.io.now()
        }
    }

    async fn walk_into_battle(fake: &FakeGame, path: &[Cell]) {
        let cancel = CancellationToken::new();
        let mut fields = Fields::new();
        fields.insert(
            "path".to_owned(),
            serde_json::Value::Array(path.iter().map(|cell| json!([cell[0], cell[1]])).collect()),
        );
        fake.io
            .send("walkpath", Some(fields), None, &cancel)
            .await
            .expect("walkpath");
        assert_eq!(fake.state.snapshot().scene, GameScene::Battle);
    }

    #[tokio::test]
    async fn battle_classification_follows_game_data_so_a_normal_encounter_is_normal_even_if_the_station_says_boss()
     {
        let (fake, graph) = fake_with_graph(
            12,
            [1, 1],
            FakeGameOptions {
                encounter_every_steps: Some(1.0),
                ..Default::default()
            },
        );
        walk_into_battle(&fake, &[[2, 1]]).await;
        let log = MemoryLog::new();
        let cancel = CancellationToken::new();
        let plan = segment(Vec::new());
        let context = station_context(
            &fake.io,
            fake.data.as_ref(),
            &log,
            plan,
            ContextOptions {
                graph: Some(&graph),
                ..Default::default()
            },
        );

        let result = fight_current(
            &fake.io,
            &cancel,
            &context,
            FightCurrentOptions {
                kind: BattleRunKind::Boss,
                ..Default::default()
            },
        )
        .await
        .expect("fight_current");

        assert_eq!(result.kind, BattleRunKind::Normal);
        assert_eq!(
            log.by_type(RunEventType::Battle)[0].kind.as_deref(),
            Some("normal")
        );
    }

    #[tokio::test]
    async fn the_monsters_boss_bit_makes_an_ordinary_intent_battle_count_as_boss() {
        let (fake, graph) = fake_with_graph(
            12,
            [1, 1],
            FakeGameOptions {
                encounter_every_steps: Some(1.0),
                ..Default::default()
            },
        );
        walk_into_battle(&fake, &[[2, 1]]).await;
        let log = MemoryLog::new();
        let cancel = CancellationToken::new();
        let io = SampleBossIo {
            io: &fake.io,
            boss: true,
        };
        let plan = segment(Vec::new());
        let context = station_context(
            &io,
            fake.data.as_ref(),
            &log,
            plan,
            ContextOptions {
                graph: Some(&graph),
                ..Default::default()
            },
        );

        let result = fight_current(
            &io,
            &cancel,
            &context,
            FightCurrentOptions {
                kind: BattleRunKind::Normal,
                ..Default::default()
            },
        )
        .await
        .expect("fight_current");

        assert_eq!(result.kind, BattleRunKind::Boss);
        let battle = &log.by_type(RunEventType::Battle)[0];
        assert_eq!(battle.kind.as_deref(), Some("boss"));
        assert!(
            battle
                .enemies
                .as_ref()
                .is_some_and(|names| !names.is_empty())
        );
    }

    #[tokio::test]
    async fn an_encount_boss_group_counts_as_boss_even_when_the_monster_boss_bit_cannot_be_read() {
        let (fake, graph) = fake_with_graph(
            11,
            [1, 1],
            FakeGameOptions {
                encounter_every_steps: Some(0.0),
                ..Default::default()
            },
        );
        let log = MemoryLog::new();
        let cancel = CancellationToken::new();
        let target = boss_target(900);
        let plan_station = station(0, PlanStationAction::Boss, target);
        let plan = segment_with_bosses(vec![plan_station.clone()], vec![boss_plan(None)]);
        let io = SampleBossIo {
            io: &fake.io,
            boss: false,
        };
        let context = station_context(
            &io,
            fake.data.as_ref(),
            &log,
            plan,
            ContextOptions {
                graph: Some(&graph),
                ..Default::default()
            },
        );
        let result = run_station(
            &context,
            &plan_station,
            StationRunOptions::default(),
            &cancel,
        )
        .await
        .expect("run_station");

        assert_eq!(outcome_kind(&result), "done");
        assert_eq!(
            log.by_type(RunEventType::Battle)[0].kind.as_deref(),
            Some("boss")
        );
        match &result {
            StationOutcome::Done(value) => assert!(value.detail.contains("敌人:测试首领")),
            _ => panic!("expected done"),
        }
    }

    #[tokio::test]
    async fn a_normal_battle_on_the_way_is_fought_with_the_plan_table_and_the_walk_continues() {
        let fake = make_game(
            12,
            [1, 1],
            empty_behaviors(),
            FakeGameOptions {
                encounter_every_steps: Some(2.0),
                ..Default::default()
            },
        );
        let log = MemoryLog::new();
        let cancel = CancellationToken::new();
        let target = map_target(13);
        let plan_station = station(0, PlanStationAction::Move, target);
        let plan = segment_with_battle(
            vec![plan_station.clone()],
            vec![PlanBattle {
                maps: vec![12],
                tables: vec![boss_table()],
            }],
        );
        let battles = BattleLog::load("ff1", None, &cancel)
            .await
            .expect("battle log");
        let context = station_context(
            &fake.io,
            fake.data.as_ref(),
            &log,
            plan,
            ContextOptions {
                battles: Some(&battles),
                ..Default::default()
            },
        );
        let result = run_station(
            &context,
            &plan_station,
            StationRunOptions::default(),
            &cancel,
        )
        .await
        .expect("run_station");

        assert_eq!(outcome_kind(&result), "done");
        let lines = log.by_type(RunEventType::Battle);
        assert!(!lines.is_empty());
        assert_eq!(lines[0].kind.as_deref(), Some("normal"));
        assert_eq!(lines[0].won, Some(true));
        assert_eq!(fake.state.snapshot().position.map_id, 13);
        let records = battles.recent_records();
        assert_eq!(records.len(), lines.len());
        assert!(
            records
                .iter()
                .all(|record| record.kind == BattleKind::Regular)
        );
    }

    #[tokio::test]
    async fn before_a_boss_save_first_walks_to_the_reference_and_ordinary_battles_are_not_marked_boss()
     {
        let (fake, graph) = fake_with_graph(
            11,
            [0, 1],
            FakeGameOptions {
                encounter_every_steps: Some(1.0),
                ..Default::default()
            },
        );
        let log = MemoryLog::new();
        let cancel = CancellationToken::new();
        let target = boss_target(900);
        let plan_station = station(0, PlanStationAction::Boss, target);
        let save_first = SavePointReference {
            map_id: 11,
            cell: [1, 2],
            name: None,
        };
        let plan = segment_with_bosses(
            vec![plan_station.clone()],
            vec![boss_plan(Some(save_first))],
        );
        let context = station_context(
            &fake.io,
            fake.data.as_ref(),
            &log,
            plan,
            ContextOptions {
                graph: Some(&graph),
                ..Default::default()
            },
        );
        let result = run_station(
            &context,
            &plan_station,
            StationRunOptions::default(),
            &cancel,
        )
        .await
        .expect("run_station");

        assert_eq!(outcome_kind(&result), "done");
        let warning = log.by_type(RunEventType::Warn).into_iter().find(|event| {
            event
                .note
                .as_deref()
                .is_some_and(|note| note.contains("首领前存档"))
        });
        assert!(warning.is_some());
        let battles = log.by_type(RunEventType::Battle);
        assert!(battles.len() >= 2, "battles: {battles:?}");
        assert_eq!(
            battles.last().and_then(|event| event.kind.as_deref()),
            Some("boss")
        );
        assert!(
            battles[..battles.len() - 1]
                .iter()
                .all(|battle| battle.kind.as_deref() == Some("normal"))
        );
    }

    #[tokio::test]
    async fn when_a_story_choice_is_handed_to_the_next_station_the_log_writes_handoff_not_blocked()
    {
        let behaviors = behaviors_with(HashMap::new(), choose_at(10, [2, 3], &["继续", "离开"]));
        let fake = make_game(10, [2, 2], behaviors, FakeGameOptions::default());
        let log = MemoryLog::new();
        let story = event_target(10, "ev_story.json", 7);
        let mut second = station(1, PlanStationAction::Choose, story.clone());
        second.choose = Some(PlanChoose::Index(1));
        let plan = segment(vec![station(0, PlanStationAction::Choose, story), second]);
        let context = runner_context(
            &fake.io,
            fake.data.as_ref(),
            &log,
            ContextOptions::default(),
        );
        let cancel = CancellationToken::new();
        let outcome = run_segment(&context, &plan, Default::default(), &cancel)
            .await
            .expect("run_segment");

        assert_eq!(segment_outcome_kind(&outcome), "done");
        assert!(log.by_type(RunEventType::Blocked).is_empty());
        let handoff = &log.by_type(RunEventType::Handoff)[0];
        assert_eq!(handoff.station, Some(0));
        assert_eq!(handoff.reason.as_deref(), Some("unanswered-choice"));
        assert!(
            handoff
                .note
                .as_deref()
                .is_some_and(|note| note.contains("下一站"))
        );
        let first_end = log
            .by_type(RunEventType::StationEnd)
            .into_iter()
            .find(|event| event.station == Some(0))
            .expect("first station end");
        assert_eq!(first_end.result, Some(RunStationResult::Done));
    }

    #[tokio::test]
    async fn a_station_leaving_an_unanswered_choice_finishes_when_the_next_is_choose_and_the_next_answers_it()
     {
        let behaviors = behaviors_with(HashMap::new(), choose_at(10, [2, 3], &["继续", "离开"]));
        let fake = make_game(10, [2, 2], behaviors, FakeGameOptions::default());
        let story = event_target(10, "ev_story.json", 7);
        let first = station(0, PlanStationAction::Story, story.clone());
        let mut second = station(1, PlanStationAction::Choose, story);
        second.choose = Some(PlanChoose::Index(1));
        let plan = segment(vec![first, second]);
        let log = MemoryLog::new();
        let context = runner_context(
            &fake.io,
            fake.data.as_ref(),
            &log,
            ContextOptions::default(),
        );
        let cancel = CancellationToken::new();

        let result = run_segment(&context, &plan, Default::default(), &cancel)
            .await
            .expect("run_segment");

        assert_eq!(segment_outcome_kind(&result), "done");
        match result {
            SegmentOutcome::Done { stations, .. } => {
                assert_eq!(stations.len(), 2);
                match &stations[0].result {
                    StationOutcome::Done(value) => {
                        assert!(value.detail.contains("交给下一站回答"));
                    }
                    other => panic!("expected done, got {other:?}"),
                }
                assert_eq!(outcome_kind(&stations[1].result), "done");
            }
            other => panic!("expected done, got {other:?}"),
        }
        assert_eq!(
            chosen(&fake),
            Some(ChosenOption {
                index: 1,
                option: "离开".to_owned()
            })
        );
        assert_eq!(fake.state.snapshot().scene, GameScene::Free);
    }

    #[tokio::test]
    async fn a_station_leaving_an_unanswered_choice_stops_when_the_next_is_not_choose() {
        let behaviors = behaviors_with(HashMap::new(), choose_at(10, [2, 3], &["继续", "离开"]));
        let fake = make_game(10, [2, 2], behaviors, FakeGameOptions::default());
        let story = event_target(10, "ev_story.json", 7);
        let first = station(0, PlanStationAction::Story, story);
        let second = station(
            1,
            PlanStationAction::Talk,
            npc_target_public(10, "entity_default.json", 8),
        );
        let plan = segment(vec![first, second]);
        let log = MemoryLog::new();
        let context = runner_context(
            &fake.io,
            fake.data.as_ref(),
            &log,
            ContextOptions::default(),
        );
        let cancel = CancellationToken::new();

        let result = run_segment(&context, &plan, Default::default(), &cancel)
            .await
            .expect("run_segment");

        match result {
            SegmentOutcome::NeedsHandling {
                stations, needs, ..
            } => {
                assert_eq!(stations.len(), 1);
                match &needs.result {
                    StationOutcome::NeedsHandling(value) => {
                        assert_eq!(value.need, StationHandlingNeed::UnansweredChoice);
                    }
                    other => panic!("expected needs-handling, got {other:?}"),
                }
            }
            other => panic!("expected needs-handling, got {other:?}"),
        }
        assert_eq!(chosen(&fake), None);
        assert_eq!(fake.state.snapshot().scene, GameScene::Choice);
    }

    #[tokio::test]
    async fn the_first_choose_station_walks_to_the_adjacent_step_event_and_answers_the_choice_on_the_way()
     {
        let env = load_flow_env([5, 0]);
        let log = MemoryLog::new();
        let cancel = CancellationToken::new();
        let mut plan_station = station(
            0,
            PlanStationAction::Choose,
            event_target(20, "ev_flow_choice.json", 202),
        );
        plan_station.choose = Some(PlanChoose::Index(1));
        let plan = segment(vec![plan_station.clone()]);
        let context = station_context(
            &env.io,
            env.data.as_ref(),
            &log,
            plan,
            ContextOptions {
                graph: Some(&env.graph),
                ..Default::default()
            },
        );

        let result = run_station(
            &context,
            &plan_station,
            StationRunOptions::default(),
            &cancel,
        )
        .await
        .expect("run_station");

        assert_eq!(outcome_kind(&result), "done");
        assert_eq!(env.state.snapshot().position.cell, [5, 1]);
        assert_eq!(env.state.snapshot().scene, GameScene::Free);
        assert_eq!(env.state.flag_value("ScenarioFlag1", 83), Some(1));
    }

    #[tokio::test]
    async fn two_consecutive_choose_stations_with_the_same_target_answer_both_questions_in_order() {
        let env = load_flow_env([4, 0]);
        let log = MemoryLog::new();
        let cancel = CancellationToken::new();
        let multi = event_target(20, "ev_flow_multi_choice.json", 205);
        let mut first = station(0, PlanStationAction::Choose, multi.clone());
        first.choose = Some(PlanChoose::Index(0));
        let mut second = station(1, PlanStationAction::Choose, multi);
        second.choose = Some(PlanChoose::Index(1));
        let plan = segment(vec![first, second]);
        let context = runner_context(
            &env.io,
            env.data.as_ref(),
            &log,
            ContextOptions {
                graph: Some(&env.graph),
                ..Default::default()
            },
        );

        let outcome = run_segment(&context, &plan, Default::default(), &cancel)
            .await
            .expect("run_segment");

        assert_eq!(segment_outcome_kind(&outcome), "done", "{outcome:?}");
        match outcome {
            SegmentOutcome::Done { stations, .. } => {
                assert_eq!(stations.len(), 2);
                match (&stations[0].result, &stations[1].result) {
                    (StationOutcome::Done(first), StationOutcome::Done(second)) => {
                        assert!(first.evidence.iter().any(|row| {
                            row.detail.contains("第一问：要继续吗？") && row.detail.contains("是")
                        }));
                        assert!(first.evidence.iter().any(|row| {
                            row.detail
                                .contains("又出现选项：第二问：要看说明吗？，交给下一站")
                        }));
                        assert!(second.evidence.iter().any(|row| {
                            row.detail.contains("第二问：要看说明吗？") && row.detail.contains("否")
                        }));
                    }
                    other => panic!("expected both done, got {other:?}"),
                }
            }
            other => panic!("expected done, got {other:?}"),
        }
        assert_eq!(env.state.snapshot().scene, GameScene::Free);
        assert_eq!(env.state.flag_value("ScenarioFlag1", 91), None);
        assert_eq!(env.state.flag_value("ScenarioFlag1", 92), Some(1));
        assert_eq!(env.state.flag_value("ScenarioFlag1", 93), Some(1));
    }

    #[tokio::test]
    async fn one_choose_station_seeing_a_second_question_stops_as_unanswered_choice_and_reports_it()
    {
        let env = load_flow_env([4, 0]);
        let log = MemoryLog::new();
        let cancel = CancellationToken::new();
        let mut plan_station = station(
            0,
            PlanStationAction::Choose,
            event_target(20, "ev_flow_multi_choice.json", 205),
        );
        plan_station.choose = Some(PlanChoose::Index(0));
        let plan = segment(vec![plan_station]);
        let context = runner_context(
            &env.io,
            env.data.as_ref(),
            &log,
            ContextOptions {
                graph: Some(&env.graph),
                ..Default::default()
            },
        );

        let outcome = run_segment(&context, &plan, Default::default(), &cancel)
            .await
            .expect("run_segment");

        match outcome {
            SegmentOutcome::NeedsHandling { needs, .. } => match &needs.result {
                StationOutcome::NeedsHandling(value) => {
                    assert_eq!(value.need, StationHandlingNeed::UnansweredChoice);
                    assert!(
                        value.detail.contains("第二问：要看说明吗？"),
                        "{}",
                        value.detail
                    );
                    assert!(value.detail.contains("选项:是、否"), "{}", value.detail);
                }
                other => panic!("expected needs-handling, got {other:?}"),
            },
            other => panic!("expected needs-handling, got {other:?}"),
        }
        assert_eq!(env.state.snapshot().scene, GameScene::Choice);
        assert_eq!(env.state.flag_value("ScenarioFlag1", 93), None);
    }

    #[tokio::test]
    async fn a_next_choose_station_with_a_different_target_still_stops_as_unanswered_choice() {
        let env = load_flow_env([4, 0]);
        let log = MemoryLog::new();
        let cancel = CancellationToken::new();
        let mut first = station(
            0,
            PlanStationAction::Choose,
            event_target(20, "ev_flow_multi_choice.json", 205),
        );
        first.choose = Some(PlanChoose::Index(0));
        let mut second = station(
            1,
            PlanStationAction::Choose,
            event_target(20, "ev_flow_choice.json", 202),
        );
        second.choose = Some(PlanChoose::Index(1));
        let plan = segment(vec![first, second]);
        let context = runner_context(
            &env.io,
            env.data.as_ref(),
            &log,
            ContextOptions {
                graph: Some(&env.graph),
                ..Default::default()
            },
        );

        let outcome = run_segment(&context, &plan, Default::default(), &cancel)
            .await
            .expect("run_segment");

        match outcome {
            SegmentOutcome::NeedsHandling {
                stations, needs, ..
            } => {
                assert_eq!(stations.len(), 1);
                match &needs.result {
                    StationOutcome::NeedsHandling(value) => {
                        assert_eq!(value.need, StationHandlingNeed::UnansweredChoice);
                        assert!(
                            value.detail.contains("第二问：要看说明吗？"),
                            "{}",
                            value.detail
                        );
                    }
                    other => panic!("expected needs-handling, got {other:?}"),
                }
            }
            other => panic!("expected needs-handling, got {other:?}"),
        }
        assert_eq!(env.state.snapshot().scene, GameScene::Choice);
        assert_eq!(env.state.flag_value("ScenarioFlag1", 93), None);
    }

    fn defend_table() -> Strategy {
        serde_json::from_value::<Strategy>(json!({
            "version": 2,
            "roles": {},
            "reactions": [],
            "phases": [],
            "rules": [{ "who": "all", "do": "防御" }],
        }))
        .expect("defend table")
    }

    struct RawGame {
        io: SimGameIO,
        state: GameState,
        data: Arc<GameData>,
    }

    fn ensure_station_process_env() {
        use std::sync::Once;
        static ONCE: Once = Once::new();
        ONCE.call_once(|| {
            let root = crate::testing::station_fake_game::station_fixture_deps();
            // SAFETY: like the TS fixture (`process.env.FFPR_DEPS = ...`), `reach` reads the
            // process environment. Other test threads only touch the environment through
            // `std::env`, which serializes reads and writes with its own lock; nothing in this
            // test binary reads it through libc directly.
            unsafe {
                std::env::set_var("FFPR_DEPS", &root);
                std::env::set_var("FFPR_GAME_EXPORT", &root);
            }
        });
    }

    fn cross_map_game() -> (RawGame, FlagGraph) {
        ensure_station_process_env();
        let env = station_fixture_env();
        let data = Arc::new(with_test_character_data(&fixture_game_data()));
        let graph = load_flag_graph("ff1", &env).expect("fixture graph");
        let repository = GameRepository::new(Arc::clone(&data), Some(env));
        let cell = [1, 1];
        let position = PositionState {
            map_id: 15,
            cell,
            layer: Some(1),
            facing: Facing::Right,
        };
        let init = GameStateInit {
            position,
            party: Some(vec![PartyMemberState {
                character_id: Some(TEST_CHARACTER_ID),
                name: "测试勇者".to_owned(),
                job_id: Some(1),
                job: "自由人".to_owned(),
                level: 1,
                hp: 30,
                max_hp: 30,
                mp: 5,
                max_mp: 5,
                statuses: Vec::new(),
                skills: Vec::new(),
                equipment: None,
                experience: None,
                stats: Some(TEST_CHARACTER_STATS),
            }]),
            ..GameStateInit::new(position)
        };
        let state = GameState::new(init).expect("cross map state");
        let io = create_sim_game_io(
            state.clone(),
            repository.clone(),
            SimGameIOOptions {
                milliseconds_per_cell: None,
                encounter_every_steps: Some(0.0),
                seed: None,
                graph: Some(graph.clone()),
                layers: None,
                signal: None,
            },
        )
        .expect("cross map sim io");
        (RawGame { io, state, data }, graph)
    }

    fn behavior_game() -> (FakeGame, FlagGraph) {
        ensure_station_process_env();
        let graph = load_flag_graph("ff1", &station_fixture_env()).expect("fixture graph");
        let fake = make_game(
            15,
            [1, 1],
            empty_behaviors(),
            FakeGameOptions {
                encounter_every_steps: Some(0.0),
                seed: None,
                graph: Some(graph.clone()),
            },
        );
        (fake, graph)
    }

    fn plan_for_interruption(target: StationTarget) -> SegmentPlan {
        let action = if matches!(target, StationTarget::Chest(_)) {
            PlanStationAction::Open
        } else {
            PlanStationAction::Talk
        };
        let mut plan = segment_with_battle(
            vec![station(0, action, target)],
            vec![PlanBattle {
                maps: vec![15],
                tables: vec![defend_table()],
            }],
        );
        plan.version = 2;
        plan
    }

    struct SkipEarlyCrossMapIo<'a> {
        inner: &'a SimGameIO,
        position_reads: AtomicUsize,
    }

    #[async_trait]
    impl GameIO for SkipEarlyCrossMapIo<'_> {
        async fn send(
            &self,
            op: &str,
            fields: Option<Fields>,
            wait_ms: Option<u64>,
            cancel: &CancellationToken,
        ) -> Result<Reply, GameIoError> {
            let mut reply = self.inner.send(op, fields, wait_ms, cancel).await?;
            if op == "pos" {
                let read = self.position_reads.fetch_add(1, Ordering::SeqCst);
                if read < 2 {
                    let mut pos = object_value(reply.get("pos"));
                    pos.insert("map".to_owned(), json!(16));
                    reply.insert("pos".to_owned(), Value::Object(pos));
                }
            }
            Ok(reply)
        }

        async fn query(
            &self,
            query: &str,
            fields: Option<Fields>,
            cancel: &CancellationToken,
        ) -> Result<Reply, GameIoError> {
            self.inner.query(query, fields, cancel).await
        }

        async fn run_ps(
            &self,
            script: &str,
            cancel: &CancellationToken,
        ) -> Result<String, GameIoError> {
            self.inner.run_ps(script, cancel).await
        }

        async fn sleep(&self, ms: u64, cancel: &CancellationToken) -> Result<(), GameIoError> {
            self.inner.sleep(ms, cancel).await
        }

        fn now(&self) -> f64 {
            self.inner.now()
        }
    }

    struct WipeOnBattleIo<'a> {
        inner: &'a dyn GameIO,
        state: &'a GameState,
        wiped: Mutex<bool>,
    }

    #[async_trait]
    impl GameIO for WipeOnBattleIo<'_> {
        async fn send(
            &self,
            op: &str,
            fields: Option<Fields>,
            wait_ms: Option<u64>,
            cancel: &CancellationToken,
        ) -> Result<Reply, GameIoError> {
            if op == "keys" {
                let mut wiped = self.wiped.lock().expect("wiped");
                if !*wiped && self.state.snapshot().scene == GameScene::Battle {
                    *wiped = true;
                    self.state.set_scene(GameScene::Free);
                    return Ok(reply_from_json(json!({
                        "ok": true,
                        "sent": 1,
                        "via": "game",
                        "error": null,
                    })));
                }
            }
            self.inner.send(op, fields, wait_ms, cancel).await
        }

        async fn query(
            &self,
            query: &str,
            fields: Option<Fields>,
            cancel: &CancellationToken,
        ) -> Result<Reply, GameIoError> {
            if query == "battlemenu" && *self.wiped.lock().expect("wiped") {
                return Ok(reply_from_json(json!({
                    "battlemenu": { "battle": false },
                })));
            }
            let mut reply = self.inner.query(query, fields, cancel).await?;
            if query != "battlemenu" || self.state.snapshot().scene != GameScene::Battle {
                return Ok(reply);
            }
            let mut menu = object_value(reply.get("battlemenu"));
            let players: Vec<Value> = menu
                .get("players")
                .and_then(Value::as_array)
                .map(|rows| {
                    rows.iter()
                        .map(|player| {
                            let mut row = object_value(Some(player));
                            row.insert("hp".to_owned(), json!(0));
                            row.insert("status".to_owned(), json!(["UnableFight"]));
                            Value::Object(row)
                        })
                        .collect()
                })
                .unwrap_or_default();
            menu.insert("players".to_owned(), Value::Array(players));
            reply.insert("battlemenu".to_owned(), Value::Object(menu));
            Ok(reply)
        }

        async fn run_ps(
            &self,
            script: &str,
            cancel: &CancellationToken,
        ) -> Result<String, GameIoError> {
            self.inner.run_ps(script, cancel).await
        }

        async fn sleep(&self, ms: u64, cancel: &CancellationToken) -> Result<(), GameIoError> {
            self.inner.sleep(ms, cancel).await
        }

        fn now(&self) -> f64 {
            self.inner.now()
        }
    }

    struct ReturnToMap15Io<'a> {
        inner: &'a dyn GameIO,
        state: &'a GameState,
    }

    #[async_trait]
    impl GameIO for ReturnToMap15Io<'_> {
        async fn send(
            &self,
            op: &str,
            fields: Option<Fields>,
            wait_ms: Option<u64>,
            cancel: &CancellationToken,
        ) -> Result<Reply, GameIoError> {
            let reply = self.inner.send(op, fields, wait_ms, cancel).await?;
            if op == "keys" && self.state.snapshot().position.map_id == 16 {
                self.state
                    .change_map(15, [1, 1], Some(1))
                    .expect("change map back to 15");
            }
            Ok(reply)
        }

        async fn query(
            &self,
            query: &str,
            fields: Option<Fields>,
            cancel: &CancellationToken,
        ) -> Result<Reply, GameIoError> {
            self.inner.query(query, fields, cancel).await
        }

        async fn run_ps(
            &self,
            script: &str,
            cancel: &CancellationToken,
        ) -> Result<String, GameIoError> {
            self.inner.run_ps(script, cancel).await
        }

        async fn sleep(&self, ms: u64, cancel: &CancellationToken) -> Result<(), GameIoError> {
            self.inner.sleep(ms, cancel).await
        }

        fn now(&self) -> f64 {
            self.inner.now()
        }
    }

    fn has_confirm(fields: &Fields) -> bool {
        fields
            .get("keys")
            .and_then(Value::as_array)
            .is_some_and(|keys| {
                keys.iter()
                    .any(|key| matches!(key.as_str(), Some("Enter" | "TextEnter")))
            })
    }

    struct InterruptBattleIo<'a> {
        inner: &'a dyn GameIO,
        interruption: SimBattle,
        injected: Mutex<bool>,
        field_confirms: AtomicUsize,
    }

    #[async_trait]
    impl GameIO for InterruptBattleIo<'_> {
        async fn send(
            &self,
            op: &str,
            fields: Option<Fields>,
            wait_ms: Option<u64>,
            cancel: &CancellationToken,
        ) -> Result<Reply, GameIoError> {
            let fields = fields.unwrap_or_default();
            if op == "keys" && self.interruption.active().is_some() {
                return self
                    .interruption
                    .keys_reply(&fields)
                    .map_err(|error| GameIoError::new(error.to_string()));
            }
            if op == "keys" && has_confirm(&fields) {
                self.field_confirms.fetch_add(1, Ordering::SeqCst);
            }
            let reply = self
                .inner
                .send(op, Some(fields.clone()), wait_ms, cancel)
                .await?;
            if op == "keys" && has_confirm(&fields) {
                let mut injected = self.injected.lock().expect("injected");
                if !*injected {
                    *injected = true;
                    let _ = self.interruption.step(1);
                }
            }
            Ok(reply)
        }

        async fn query(
            &self,
            query: &str,
            fields: Option<Fields>,
            cancel: &CancellationToken,
        ) -> Result<Reply, GameIoError> {
            if query == "battlemenu" && self.interruption.active().is_some() {
                return Ok(self.interruption.menu_reply());
            }
            let mut reply = self.inner.query(query, fields, cancel).await?;
            if query != "sample" || self.interruption.active().is_none() {
                return Ok(reply);
            }
            let mut sample = object_value(reply.get("sample"));
            if let Some(battle) = self.interruption.sample_battle() {
                sample.insert("battle".to_owned(), Value::Object(battle));
            }
            reply.insert("sample".to_owned(), Value::Object(sample));
            Ok(reply)
        }

        async fn run_ps(
            &self,
            script: &str,
            cancel: &CancellationToken,
        ) -> Result<String, GameIoError> {
            self.inner.run_ps(script, cancel).await
        }

        async fn sleep(&self, ms: u64, cancel: &CancellationToken) -> Result<(), GameIoError> {
            self.inner.sleep(ms, cancel).await
        }

        fn now(&self) -> f64 {
            self.inner.now()
        }
    }

    #[tokio::test]
    async fn after_a_step_trigger_sees_player_then_dialog_the_station_finishes_the_cutscene_and_the_next_station_pathfinds_from_the_right_map()
     {
        let fake = make_game(
            10,
            [2, 2],
            empty_behaviors(),
            FakeGameOptions {
                encounter_every_steps: Some(0.0),
                ..Default::default()
            },
        );
        let io = CutsceneStepIo {
            inner: &fake.io,
            state: fake.state.clone(),
            phase: Mutex::new("idle"),
            story_count: AtomicUsize::new(0),
        };
        let log = MemoryLog::new();
        let cancel = CancellationToken::new();
        let plan = segment(vec![
            station(
                0,
                PlanStationAction::Story,
                event_target(10, "ev_step.json", 21),
            ),
            station(1, PlanStationAction::Move, map_target(14)),
        ]);
        let context = runner_context(&io, fake.data.as_ref(), &log, ContextOptions::default());

        let result = run_segment(&context, &plan, Default::default(), &cancel)
            .await
            .expect("run_segment");

        assert_eq!(segment_outcome_kind(&result), "done");
        assert_eq!(io.story_count.load(Ordering::SeqCst), 1);
        assert_eq!(*io.phase.lock().expect("phase"), "done");
        assert_eq!(fake.state.snapshot().position.map_id, 14);
        let first_end = log
            .by_type(RunEventType::StationEnd)
            .into_iter()
            .find(|event| event.station == Some(0))
            .expect("first end");
        assert_eq!(first_end.result, Some(RunStationResult::Done));
        assert!(
            first_end
                .evidence
                .as_ref()
                .is_some_and(|rows| rows.iter().any(|line| line.contains("翻剧情")))
        );
        assert!(log.by_type(RunEventType::Presettle).is_empty());
    }

    #[tokio::test]
    async fn a_station_starting_inside_a_dialog_finishes_it_first_and_logs_presettle() {
        let fake = make_game(
            10,
            [2, 2],
            empty_behaviors(),
            FakeGameOptions {
                encounter_every_steps: Some(0.0),
                ..Default::default()
            },
        );
        let io = PreDialogIo {
            inner: &fake.io,
            in_cutscene: Mutex::new(true),
            order: Mutex::new(Vec::new()),
        };
        let log = MemoryLog::new();
        let cancel = CancellationToken::new();
        let move_station = station(0, PlanStationAction::Move, map_target(14));
        let plan = segment(vec![move_station.clone()]);
        let context = station_context(
            &io,
            fake.data.as_ref(),
            &log,
            plan,
            ContextOptions::default(),
        );
        let result = run_station(
            &context,
            &move_station,
            StationRunOptions::default(),
            &cancel,
        )
        .await
        .expect("run_station");

        assert_eq!(outcome_kind(&result), "done");
        assert_eq!(fake.state.snapshot().position.map_id, 14);
        let order = io.order.lock().expect("order").clone();
        assert_eq!(order.first().map(String::as_str), Some("story"));
        assert!(order.iter().any(|entry| entry == "walkpath"));
        let pre = log.by_type(RunEventType::Presettle);
        assert_eq!(pre.len(), 1);
        let first_pre = &pre[0];
        assert_eq!(first_pre.kind.as_deref(), Some("dialog"));
        assert_eq!(first_pre.map, Some(Some(10)));
        assert!(
            first_pre
                .used
                .as_deref()
                .is_some_and(|used| used.contains("翻剧情（2 页）"))
        );
        assert!(
            first_pre
                .note
                .as_deref()
                .is_some_and(|note| note.contains("地图 578")
                    && note.contains("翻剧情（2 页）")
                    && note.contains("地图 10"))
        );
        let event = RunEvent::from_input(
            "2026-11-24T00:00:00.000Z".to_owned(),
            "r1".to_owned(),
            Some(1),
            Some(0),
            Some("测试段".to_owned()),
            first_pre.clone(),
        );
        let encoded = serde_json::to_value(&event).expect("serialize event");
        assert!(is_run_event(&encoded), "{encoded}");
    }

    #[tokio::test]
    async fn a_station_starting_with_a_choice_keeps_it_for_itself_when_the_station_is_choose() {
        let fake = make_game(
            10,
            [2, 2],
            empty_behaviors(),
            FakeGameOptions {
                encounter_every_steps: Some(0.0),
                ..Default::default()
            },
        );
        let io = ChoiceAtStartIo {
            inner: &fake.io,
            choice: Mutex::new(Some((vec!["继续".to_owned(), "离开".to_owned()], 0))),
            chosen: Mutex::new(None),
            story_calls: AtomicUsize::new(0),
        };
        let log = MemoryLog::new();
        let cancel = CancellationToken::new();
        let mut plan_station = station(
            0,
            PlanStationAction::Choose,
            event_target(10, "ev_story.json", 7),
        );
        plan_station.choose = Some(PlanChoose::Index(1));
        let plan = segment(vec![plan_station.clone()]);
        let context = station_context(
            &io,
            fake.data.as_ref(),
            &log,
            plan,
            ContextOptions::default(),
        );
        let result = run_station(
            &context,
            &plan_station,
            StationRunOptions::default(),
            &cancel,
        )
        .await
        .expect("run_station");

        assert_eq!(outcome_kind(&result), "done");
        assert_eq!(
            io.chosen.lock().expect("chosen").clone(),
            Some(ChosenOption {
                index: 1,
                option: "离开".to_owned()
            })
        );
        assert_eq!(io.story_calls.load(Ordering::SeqCst), 0);
        assert!(log.by_type(RunEventType::Presettle).is_empty());
    }

    #[tokio::test]
    async fn a_station_starting_with_a_choice_does_not_answer_for_the_model_and_stops_when_not_choose()
     {
        let fake = make_game(
            10,
            [2, 2],
            empty_behaviors(),
            FakeGameOptions {
                encounter_every_steps: Some(0.0),
                ..Default::default()
            },
        );
        let io = UnplannedChoiceIo {
            inner: &fake.io,
            keys_sent: AtomicUsize::new(0),
        };
        let log = MemoryLog::new();
        let cancel = CancellationToken::new();
        let open_station = station(0, PlanStationAction::Open, chest_target(10, 11));
        let plan = segment(vec![open_station.clone()]);
        let context = station_context(
            &io,
            fake.data.as_ref(),
            &log,
            plan,
            ContextOptions::default(),
        );
        let result = run_station(
            &context,
            &open_station,
            StationRunOptions::default(),
            &cancel,
        )
        .await
        .expect("run_station");

        match &result {
            StationOutcome::NeedsHandling(value) => {
                assert_eq!(value.need, StationHandlingNeed::UnansweredChoice);
                assert_eq!(
                    value.choice.as_ref().map(|choice| choice.options.clone()),
                    Some(vec!["继续".to_owned(), "离开".to_owned()])
                );
            }
            other => panic!("expected needs-handling, got {other:?}"),
        }
        assert_eq!(io.keys_sent.load(Ordering::SeqCst), 0);
        assert!(log.by_type(RunEventType::Presettle).is_empty());
    }

    #[tokio::test]
    async fn a_station_starting_in_battle_finishes_it_with_the_rule_table_before_acting() {
        let fake = make_game(
            12,
            [1, 1],
            empty_behaviors(),
            FakeGameOptions {
                encounter_every_steps: Some(1.0),
                ..Default::default()
            },
        );
        let cancel = CancellationToken::new();
        let mut fields = Fields::new();
        fields.insert("path".to_owned(), json!([[2, 1]]));
        fake.io
            .send("walkpath", Some(fields), None, &cancel)
            .await
            .expect("walkpath");
        assert_eq!(fake.state.snapshot().scene, GameScene::Battle);

        let log = MemoryLog::new();
        let move_station = station(0, PlanStationAction::Move, map_target(13));
        let defend = serde_json::from_value::<Strategy>(json!({
            "version": 2,
            "roles": {},
            "reactions": [],
            "phases": [],
            "rules": [{ "who": "all", "do": "防御" }],
        }))
        .expect("defend table");
        let plan = segment_with_battle(
            vec![move_station.clone()],
            vec![PlanBattle {
                maps: vec![12],
                tables: vec![defend],
            }],
        );
        let context = station_context(
            &fake.io,
            fake.data.as_ref(),
            &log,
            plan,
            ContextOptions::default(),
        );
        let result = run_station(
            &context,
            &move_station,
            StationRunOptions::default(),
            &cancel,
        )
        .await
        .expect("run_station");

        assert_eq!(outcome_kind(&result), "done");
        assert_eq!(fake.state.snapshot().position.map_id, 13);
        let battles = log.by_type(RunEventType::Battle);
        assert!(!battles.is_empty());
        assert_eq!(battles[0].won, Some(true));
        let pre = log.by_type(RunEventType::Presettle);
        assert_eq!(pre.len(), 1);
        assert_eq!(pre[0].kind.as_deref(), Some("battle"));
        assert_eq!(pre[0].map, Some(Some(12)));
        assert!(
            pre[0]
                .used
                .as_deref()
                .is_some_and(|used| used.contains("打完战斗"))
        );
    }

    #[tokio::test]
    async fn a_station_starting_on_a_loading_screen_over_thirty_seconds_ends_with_the_loading_wait_failure()
     {
        let world = FakeStoryIO::new();
        world.edit(|state| {
            state.state = Some("ChangeMap".to_owned());
            state.map = Some(10);
        });
        let data = fixture_game_data();
        let log = MemoryLog::new();
        let cancel = CancellationToken::new();
        let move_station = station(0, PlanStationAction::Move, map_target(14));
        let plan = segment(vec![move_station.clone()]);
        let context = station_context(&world, data.as_ref(), &log, plan, ContextOptions::default());
        let result = run_station(
            &context,
            &move_station,
            StationRunOptions::default(),
            &cancel,
        )
        .await
        .expect("run_station");

        match &result {
            StationOutcome::NeedsHandling(value) => {
                assert_eq!(value.need, StationHandlingNeed::Loading);
                assert!(value.detail.contains("画面载入超过 30 秒还没结束"));
            }
            other => panic!("expected needs-handling, got {other:?}"),
        }
        assert!(world.now() >= 30_000.0);
        assert!(log.by_type(RunEventType::Presettle).is_empty());
        assert_eq!(
            log.by_type(RunEventType::Blocked)[0].reason.as_deref(),
            Some("loading")
        );
        assert!(!world.calls().iter().any(|call| call.op == "walkpath"));
    }

    #[tokio::test]
    async fn a_station_starting_on_a_stuck_residual_story_ends_as_story_failed_without_acting() {
        let world = FakeStoryIO::new();
        world.edit(|state| {
            state.state = Some("Event".to_owned());
            state.map = Some(10);
            state.dialog_open = true;
            state.dialog_closes = false;
            state.lines = vec!["卡住的对话框".to_owned()];
        });
        let data = fixture_game_data();
        let log = MemoryLog::new();
        let cancel = CancellationToken::new();
        let move_station = station(0, PlanStationAction::Move, map_target(14));
        let plan = segment(vec![move_station.clone()]);
        let context = station_context(&world, data.as_ref(), &log, plan, ContextOptions::default());
        let result = run_station(
            &context,
            &move_station,
            StationRunOptions::default(),
            &cancel,
        )
        .await
        .expect("run_station");

        match &result {
            StationOutcome::Failed(value) => {
                assert_eq!(value.reason, StationFailureReason::StoryFailed);
                assert!(value.detail.contains("60 秒没有变化"), "{}", value.detail);
            }
            other => panic!("expected failed, got {other:?}"),
        }
        assert!(!world.calls().iter().any(|call| call.op == "walkpath"));
    }

    #[tokio::test]
    async fn after_a_step_trigger_a_map_change_then_dialog_in_the_grace_window_is_finished_by_the_same_station()
     {
        let fake = make_game(
            10,
            [2, 2],
            empty_behaviors(),
            FakeGameOptions {
                encounter_every_steps: Some(0.0),
                ..Default::default()
            },
        );
        let io = DeferredCutsceneIo {
            inner: &fake.io,
            state: fake.state.clone(),
            phase: Mutex::new("idle"),
            story_count: AtomicUsize::new(0),
        };
        let log = MemoryLog::new();
        let cancel = CancellationToken::new();
        let plan = segment(vec![
            station(
                0,
                PlanStationAction::Story,
                event_target(10, "ev_step.json", 21),
            ),
            station(1, PlanStationAction::Move, map_target(14)),
        ]);
        let context = runner_context(&io, fake.data.as_ref(), &log, ContextOptions::default());

        let result = run_segment(&context, &plan, Default::default(), &cancel)
            .await
            .expect("run_segment");

        assert_eq!(segment_outcome_kind(&result), "done");
        assert_eq!(io.story_count.load(Ordering::SeqCst), 1);
        assert_eq!(fake.state.snapshot().position.map_id, 14);
        assert!(log.by_type(RunEventType::Presettle).is_empty());
    }

    #[tokio::test]
    async fn when_reach_hands_back_a_battle_the_segment_table_wins_and_reach_runs_again_to_open_the_chest()
     {
        let (fake, graph) = cross_map_game();
        let io = SkipEarlyCrossMapIo {
            inner: &fake.io,
            position_reads: AtomicUsize::new(0),
        };
        let log = MemoryLog::new();
        let cancel = CancellationToken::new();
        let battles = BattleLog::load("ff1", None, &cancel)
            .await
            .expect("battle log");
        let plan = plan_for_interruption(chest_target(16, 160));
        let context = station_context(
            &io,
            fake.data.as_ref(),
            &log,
            plan.clone(),
            ContextOptions {
                graph: Some(&graph),
                battles: Some(&battles),
                ..Default::default()
            },
        );
        let target = &plan.stations[0];

        let result = run_station(&context, target, StationRunOptions::default(), &cancel)
            .await
            .expect("run_station");

        assert_eq!(outcome_kind(&result), "done");
        assert_eq!(fake.state.snapshot().position.map_id, 16);
        assert!(fake.state.is_chest_open(16, 160));
        assert_eq!(log.by_type(RunEventType::Battle).len(), 1);
        let record = battles.recent_records()[0].clone();
        assert_eq!(
            record.table,
            ffpr_skills::battle::record::types::BattleTable::Map {
                map_id: Some(15),
                table: Some(1),
            }
        );
    }

    #[tokio::test]
    async fn a_battle_met_on_the_way_across_maps_is_finished_and_the_station_completes() {
        let (fake, graph) = cross_map_game();
        let log = MemoryLog::new();
        let cancel = CancellationToken::new();
        let battles = BattleLog::load("ff1", None, &cancel)
            .await
            .expect("battle log");
        let plan = plan_for_interruption(chest_target(16, 160));
        let context = station_context(
            &fake.io,
            fake.data.as_ref(),
            &log,
            plan.clone(),
            ContextOptions {
                graph: Some(&graph),
                battles: Some(&battles),
                ..Default::default()
            },
        );
        let target = &plan.stations[0];

        let result = run_station(&context, target, StationRunOptions::default(), &cancel)
            .await
            .expect("run_station");

        assert_eq!(outcome_kind(&result), "done");
        assert_eq!(fake.state.snapshot().position.map_id, 16);
        assert!(fake.state.is_chest_open(16, 160));
        assert_eq!(log.by_type(RunEventType::Battle).len(), 1);
        let record = battles.recent_records()[0].clone();
        assert_eq!(
            record.table,
            ffpr_skills::battle::record::types::BattleTable::Map {
                map_id: Some(15),
                table: Some(1),
            }
        );
    }

    #[tokio::test]
    async fn losing_a_battle_met_while_approaching_across_maps_reports_battle_failed() {
        let (fake, graph) = cross_map_game();
        let io = WipeOnBattleIo {
            inner: &fake.io,
            state: &fake.state,
            wiped: Mutex::new(false),
        };
        let log = MemoryLog::new();
        let cancel = CancellationToken::new();
        let plan = plan_for_interruption(chest_target(16, 160));
        let context = station_context(
            &io,
            fake.data.as_ref(),
            &log,
            plan.clone(),
            ContextOptions {
                graph: Some(&graph),
                ..Default::default()
            },
        );
        let target = &plan.stations[0];

        let result = run_station(&context, target, StationRunOptions::default(), &cancel)
            .await
            .expect("run_station");

        match &result {
            StationOutcome::Failed(value) => {
                assert_eq!(value.reason, StationFailureReason::BattleFailed);
                assert!(!value.retryable);
            }
            other => panic!("expected failed, got {other:?}"),
        }
        assert!(!fake.state.is_chest_open(16, 160));
        let battles = log.by_type(RunEventType::Battle);
        assert_eq!(battles.len(), 1);
        assert_eq!(battles[0].won, Some(false));
    }

    #[tokio::test]
    async fn a_cross_map_move_station_finishes_a_battle_handed_back_on_the_way_and_reaches_the_map()
    {
        let (fake, graph) = cross_map_game();
        let log = MemoryLog::new();
        let cancel = CancellationToken::new();
        let move_station = station(0, PlanStationAction::Move, map_target(16));
        let plan = segment_with_battle(
            vec![move_station.clone()],
            vec![PlanBattle {
                maps: vec![15],
                tables: vec![defend_table()],
            }],
        );
        let context = station_context(
            &fake.io,
            fake.data.as_ref(),
            &log,
            plan,
            ContextOptions {
                graph: Some(&graph),
                ..Default::default()
            },
        );

        let result = run_station(
            &context,
            &move_station,
            StationRunOptions::default(),
            &cancel,
        )
        .await
        .expect("run_station");

        assert_eq!(outcome_kind(&result), "done");
        assert_eq!(fake.state.snapshot().position.map_id, 16);
        assert_eq!(log.by_type(RunEventType::Battle).len(), 1);
    }

    #[tokio::test]
    async fn losing_a_battle_handed_back_by_reach_reports_battle_failed_without_retrying() {
        let (fake, graph) = cross_map_game();
        let scripted = SkipEarlyCrossMapIo {
            inner: &fake.io,
            position_reads: AtomicUsize::new(0),
        };
        let io = WipeOnBattleIo {
            inner: &scripted,
            state: &fake.state,
            wiped: Mutex::new(false),
        };
        let log = MemoryLog::new();
        let cancel = CancellationToken::new();
        let plan = plan_for_interruption(chest_target(16, 160));
        let context = station_context(
            &io,
            fake.data.as_ref(),
            &log,
            plan.clone(),
            ContextOptions {
                graph: Some(&graph),
                ..Default::default()
            },
        );
        let target = &plan.stations[0];

        let result = run_station(&context, target, StationRunOptions::default(), &cancel)
            .await
            .expect("run_station");

        match &result {
            StationOutcome::Failed(value) => {
                assert_eq!(value.reason, StationFailureReason::BattleFailed);
                assert!(!value.retryable);
            }
            other => panic!("expected failed, got {other:?}"),
        }
        let battles = log.by_type(RunEventType::Battle);
        assert_eq!(battles.len(), 1);
        assert_eq!(battles[0].won, Some(false));
    }

    #[tokio::test]
    async fn reach_fights_at_most_three_handed_back_battles_and_leaves_the_fourth_to_the_caller() {
        let (fake, graph) = cross_map_game();
        let scripted = SkipEarlyCrossMapIo {
            inner: &fake.io,
            position_reads: AtomicUsize::new(0),
        };
        let io = ReturnToMap15Io {
            inner: &scripted,
            state: &fake.state,
        };
        let log = MemoryLog::new();
        let cancel = CancellationToken::new();
        let plan = plan_for_interruption(chest_target(16, 160));
        let context = station_context(
            &io,
            fake.data.as_ref(),
            &log,
            plan.clone(),
            ContextOptions {
                graph: Some(&graph),
                ..Default::default()
            },
        );
        let target = &plan.stations[0];

        let result = run_station(&context, target, StationRunOptions::default(), &cancel)
            .await
            .expect("run_station");

        match &result {
            StationOutcome::NeedsHandling(value) => {
                assert_eq!(value.need, StationHandlingNeed::OffPlan);
            }
            other => panic!("expected needs-handling, got {other:?}"),
        }
        assert_eq!(log.by_type(RunEventType::Battle).len(), 3);
        assert_eq!(fake.state.snapshot().scene, GameScene::Battle);
    }

    #[tokio::test]
    async fn when_interact_hands_back_a_battle_the_segment_table_wins_and_the_same_npc_is_investigated_again()
     {
        let (fake, graph) = behavior_game();
        let interruption = SimBattle::new(
            fake.state.clone(),
            fake.repository.clone(),
            SimBattleOptions {
                encounter_every_steps: Some(1.0),
                seed: None,
                graph: Some(graph.clone()),
            },
        )
        .expect("interruption battle");
        let io = InterruptBattleIo {
            inner: &fake.io,
            interruption,
            injected: Mutex::new(false),
            field_confirms: AtomicUsize::new(0),
        };
        let log = MemoryLog::new();
        let cancel = CancellationToken::new();
        let battles = BattleLog::load("ff1", None, &cancel)
            .await
            .expect("battle log");
        let plan = plan_for_interruption(npc_target_public(15, "entity_default.json", 151));
        let context = station_context(
            &io,
            fake.data.as_ref(),
            &log,
            plan.clone(),
            ContextOptions {
                graph: Some(&graph),
                battles: Some(&battles),
                ..Default::default()
            },
        );
        let target = &plan.stations[0];

        let result = run_station(&context, target, StationRunOptions::default(), &cancel)
            .await
            .expect("run_station");

        assert_eq!(outcome_kind(&result), "done", "{result:?}");
        assert!(*io.injected.lock().expect("injected"));
        assert_eq!(io.field_confirms.load(Ordering::SeqCst), 2);
        assert_eq!(log.by_type(RunEventType::Battle).len(), 1);
        let record = battles.recent_records()[0].clone();
        assert_eq!(
            record.table,
            ffpr_skills::battle::record::types::BattleTable::Map {
                map_id: Some(15),
                table: Some(1),
            }
        );
    }
}
