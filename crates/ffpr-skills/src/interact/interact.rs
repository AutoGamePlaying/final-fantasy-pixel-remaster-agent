//! Stand next to a data-resolved object, face it, confirm, page the story and verify what changed
//! (`docs/game-split.md` §2.3 `toolInteract`, `planKeyPilot`, `planConfirmAgain`, `planInteract`,
//! §4 `skills/interact`, §5 task G). The target is a cell plus kind plus game data ids, resolved
//! by the caller from data; no display name is matched. The result is a discriminated union:
//! done with evidence, already done, a scene handed to the runner, uncertain when the snapshots
//! prove nothing, or failed when no stand cell works.
//!
//! Corresponds to TypeScript `src/skills/interact/interact.ts`.

use std::collections::HashSet;

use ffpr_data::{ALL_ACTION_SIDES, Cell, GameData, action_sides_text, cell_key, objects_at};
use ffpr_io::{GameEntity, GameIO, create_game_client};
use tokio_util::sync::CancellationToken;

use super::evidence::{
    capture_action_snapshot, chest_turned_open, diff_action_snapshots, find_target_entity,
    has_meaningful_effect, nearby_interactives, read_chest_state,
};
use super::stands::{
    CONFIRM_AFTER_MS, StandCandidate, confirm_again, face_and_confirm, press_confirm,
    stand_candidates,
};
use super::types::{
    ActionSnapshot, ChestStateKind, EvidenceContext, EvidenceEffect, FaceAndConfirmFailureReason,
    FaceAndConfirmOptions, FaceAndConfirmResult, Facing, InteractApproach, InteractError,
    InteractFailed, InteractFailedReason, InteractHandoff, InteractHandoffReason, InteractOptions,
    InteractResult, InteractUncertain, InteractUncertainReason, InteractionKind, InteractionTarget,
    NavigateOverrides,
};
use crate::move_::{
    BoxFuture, FightFuture, FightHook, MoveError, MoveSession, NavigateError, NavigateEvent,
    NavigateOptions, NavigateResult, ReadPositionOptions, ReadPositionResult, SayHook, StoryHook,
    WalkFailedEvent, WalkFailedHook, create_move_session, navigate, read_position,
};
use crate::story::{
    AdvanceStoryOptions, ChoiceKind, StoryError, StoryOutcome, StoryScene, advance_story,
    read_scene,
};

pub const DEFAULT_MAX_STANDS: usize = 8;
pub const DEFAULT_EVIDENCE_DISTANCE: i64 = 3;

enum Settled {
    Ok,
    Handoff {
        scene: StoryScene,
    },
    Failed {
        reason: InteractFailedReason,
        detail: String,
    },
}

enum TryStandsResult {
    Arrived {
        candidate: StandCandidate,
        door_effects: Vec<EvidenceEffect>,
    },
    Interrupted {
        result: Box<InteractResult>,
    },
    Unknown {
        detail: String,
        walk_failures: Vec<WalkFailedEvent>,
    },
    Failed {
        reason: InteractFailedReason,
        detail: String,
        walk_failures: Vec<WalkFailedEvent>,
    },
}

impl From<MoveError> for InteractError {
    fn from(error: MoveError) -> Self {
        match error {
            MoveError::Io(err) => Self::Io(err),
            MoveError::Reply(err) => Self::Reply(err),
            MoveError::Nav(err) => Self::Failed(err.to_string()),
        }
    }
}

impl From<NavigateError> for InteractError {
    fn from(error: NavigateError) -> Self {
        match error {
            NavigateError::Move(err) => Self::from(err),
            NavigateError::Story(err) => Self::from(err),
            NavigateError::Interact(err) => err,
            NavigateError::Fight(err) => Self::Failed(err.to_string()),
            NavigateError::Failed(message) => Self::Failed(message),
        }
    }
}

impl From<StoryError> for InteractError {
    fn from(error: StoryError) -> Self {
        match error {
            StoryError::Io(err) => Self::Io(err),
            StoryError::Reply(err) => Self::Reply(err),
            StoryError::Failed(message) => Self::Failed(message),
        }
    }
}

pub(crate) fn rebind_say<'a: 'b, 'b>(hook: &SayHook<'a>) -> SayHook<'b> {
    let original = hook.clone();
    SayHook::new(move |line: &str| original.call(line))
}

pub(crate) fn rebind_story<'a: 'b, 'b>(hook: &StoryHook<'a>) -> StoryHook<'b> {
    let original = hook.clone();
    StoryHook::new(move || {
        let original = original.clone();
        let future: BoxFuture<'b, Result<StoryOutcome, NavigateError>> =
            Box::pin(async move { original.call().await });
        future
    })
}

pub(crate) fn rebind_fight<'a: 'b, 'b>(hook: &FightHook<'a>) -> FightHook<'b> {
    let original = hook.clone();
    FightHook::new(move || {
        let original = original.clone();
        let future: FightFuture<'b> = Box::pin(async move { original.call().await });
        future
    })
}

pub(crate) fn rebind_walk_failed<'a: 'b, 'b>(hook: &WalkFailedHook<'a>) -> WalkFailedHook<'b> {
    let original = hook.clone();
    WalkFailedHook::new(move |event: &WalkFailedEvent| original.call(event))
}

pub(crate) fn rebind_navigate_overrides<'a: 'b, 'b>(
    overrides: &NavigateOverrides<'a>,
) -> NavigateOverrides<'b> {
    NavigateOverrides {
        mode: overrides.mode,
        start: overrides.start,
        world_radius: overrides.world_radius,
        max_world_windows: overrides.max_world_windows,
        expected_map_id: overrides.expected_map_id,
        budget: overrides.budget,
        walk: overrides.walk.clone(),
        label: overrides.label.clone(),
        save_slot: overrides.save_slot,
        flee: overrides.flee,
        battle: overrides.battle.clone(),
        fight: overrides.fight.as_ref().map(rebind_fight),
        story: overrides.story.as_ref().map(rebind_story),
        step_event_cells: overrides.step_event_cells,
        say: overrides.say.as_ref().map(rebind_say),
        on_walk_failed: overrides.on_walk_failed.as_ref().map(rebind_walk_failed),
    }
}

fn say_line(say: Option<&SayHook<'_>>, line: &str) {
    if let Some(hook) = say {
        hook.call(line);
    }
}

fn same_cell(left: Option<Cell>, right: Option<Cell>) -> bool {
    matches!((left, right), (Some(l), Some(r)) if l == r)
}

fn cell_text(cell: Option<Cell>) -> String {
    match cell {
        None => "读不到格子".to_owned(),
        Some([x, y]) => format!("({x}, {y})"),
    }
}

fn target_kind_text(kind: InteractionKind) -> &'static str {
    match kind {
        InteractionKind::Chest => "宝箱",
        InteractionKind::HiddenItem => "隐藏道具",
        InteractionKind::Npc => "NPC",
        InteractionKind::Event => "事件",
        InteractionKind::Mechanism => "机关",
        InteractionKind::RestorePoint => "回复点",
        InteractionKind::SavePoint => "存档点",
        InteractionKind::Shop => "店员",
        InteractionKind::Trigger => "触发事件",
    }
}

fn target_label(target: &InteractionTarget) -> String {
    let name = target.name().or(target.content());
    let suffix = name.map_or_else(String::new, |name| format!("「{name}」"));
    format!(
        "{}{} {}",
        target_kind_text(target.kind),
        suffix,
        cell_text(Some(target.cell))
    )
}

/// One direction for a cell with several objects only when every one that set it agrees.
fn unique_direction<I>(values: I) -> Option<Option<i64>>
where
    I: IntoIterator<Item = Option<Option<i64>>>,
{
    let mut found: Option<Option<i64>> = None;
    for value in values {
        let Some(value) = value else {
            continue;
        };
        if found.is_some() && found != Some(value) {
            return None;
        }
        found = Some(value);
    }
    found
}

/// Read the target object's `accept_action_direction` from static data when the caller did not
/// carry it. The target is resolved by kind and game id, never by display name; several objects
/// that disagree leave the restriction unknown rather than guessing one.
fn action_direction_for(data: &GameData, target: &InteractionTarget) -> Option<Option<i64>> {
    if target.accept_action_direction.is_some() {
        return target.accept_action_direction;
    }
    if target.kind == InteractionKind::Trigger {
        return None;
    }
    let objects = objects_at(data, target.map_id, target.cell).value?;
    match target.kind {
        InteractionKind::Npc | InteractionKind::Shop => {
            let entity_id = target.entity_id();
            unique_direction(
                objects
                    .npcs
                    .iter()
                    .filter(|npc| entity_id.is_none_or(|id| npc.entity_id == Some(id)))
                    .map(|npc| npc.accept_action_direction),
            )
        }
        InteractionKind::Chest | InteractionKind::HiddenItem => {
            let flag_id = target.flag_id();
            unique_direction(
                objects
                    .chests
                    .iter()
                    .filter(|row| flag_id.is_none_or(|id| row.flag_id == Some(id)))
                    .map(|row| row.accept_action_direction)
                    .chain(
                        objects
                            .hidden_items
                            .iter()
                            .filter(|row| flag_id.is_none_or(|id| row.flag_id == Some(id)))
                            .map(|row| row.accept_action_direction),
                    ),
            )
        }
        InteractionKind::SavePoint => unique_direction(
            objects
                .save_points
                .iter()
                .map(|point| point.accept_action_direction),
        ),
        InteractionKind::RestorePoint => unique_direction(
            objects
                .restore_points
                .iter()
                .map(|point| point.accept_action_direction),
        )
        .or_else(|| {
            unique_direction(
                objects
                    .events
                    .iter()
                    .map(|event| event.accept_action_direction),
            )
        }),
        InteractionKind::Event | InteractionKind::Mechanism => {
            let entity_id = target.entity_id();
            unique_direction(
                objects
                    .events
                    .iter()
                    .filter(|event| entity_id.is_none_or(|id| event.entity_id == Some(id)))
                    .map(|event| event.accept_action_direction),
            )
        }
        InteractionKind::Trigger => None,
    }
}

/// `None` when every side is allowed; a Chinese explanation otherwise.
fn direction_limit_text(direction: Option<Option<i64>>) -> Option<String> {
    match direction {
        None => None,
        Some(Some(direction)) if direction == ALL_ACTION_SIDES => None,
        Some(None) => Some("方向限制值未知".to_owned()),
        Some(Some(direction)) => Some(format!("只接受从{}方向调查", action_sides_text(direction))),
    }
}

fn scene_detail(scene: &StoryScene) -> String {
    let mut parts = vec![
        format!("场面 {}", scene.kind()),
        format!("状态 {}", scene.state().unwrap_or("None")),
        format!(
            "地图 {}",
            scene
                .map()
                .map_or_else(|| "None".to_owned(), |map| map.to_string())
        ),
    ];
    match scene {
        StoryScene::Choice(choice) => {
            let joined = choice.choice.options.join(" / ");
            parts.push(format!(
                "选项:{}",
                if joined.is_empty() { "(空)" } else { &joined }
            ));
        }
        StoryScene::Dialog(dialog) => {
            let joined = dialog.dialog.lines.join(" / ");
            parts.push(format!(
                "对话:{}",
                if joined.is_empty() {
                    "(无文字)"
                } else {
                    &joined
                }
            ));
        }
        StoryScene::Battle(battle) => {
            let names: Vec<String> = battle
                .enemies
                .iter()
                .filter_map(|enemy| enemy.name.clone())
                .collect();
            let joined = names.join(" / ");
            parts.push(format!(
                "敌人:{}",
                if joined.is_empty() {
                    "(读不到名字)"
                } else {
                    &joined
                }
            ));
        }
        _ => {}
    }
    parts.join(" · ")
}

fn handoff_reason(scene: &StoryScene) -> Option<InteractHandoffReason> {
    match scene {
        StoryScene::Choice(_) => Some(InteractHandoffReason::Choice),
        StoryScene::Shop(_) => Some(InteractHandoffReason::Shop),
        StoryScene::Battle(_) => Some(InteractHandoffReason::Battle),
        StoryScene::Menu(_) => Some(InteractHandoffReason::Menu),
        StoryScene::Naming(_) => Some(InteractHandoffReason::Naming),
        StoryScene::Gameover(_) => Some(InteractHandoffReason::Gameover),
        StoryScene::Title(_) => Some(InteractHandoffReason::Title),
        StoryScene::Free(_) | StoryScene::Dialog(_) | StoryScene::Loading(_) => None,
    }
}

fn handoff_detail(scene: &StoryScene) -> String {
    match handoff_reason(scene) {
        // 11-12: the handoff text must contain the visible question/options, not a generic stop.
        Some(InteractHandoffReason::Choice) => {
            format!("出现选项,交给上层回答;{}", scene_detail(scene))
        }
        Some(InteractHandoffReason::Battle) => {
            format!("进入战斗,交给上层按规则表打;{}", scene_detail(scene))
        }
        Some(InteractHandoffReason::Shop) => {
            format!("打开商店,交给上层处理;{}", scene_detail(scene))
        }
        // 11-10: a menu left by a restart is closed by the menu skill, not guessed at here.
        _ => format!("场面要由上层处理;{}", scene_detail(scene)),
    }
}

/// Hand an open choice/shop/battle to the runner. E:1442/1449: a resumed choice can already be
/// open and the talk+choose pair belongs to the runner, which binds it to one object and consumes
/// it once; E:1341/1359: no answer is inferred from the question text here.
fn handoff_result(
    scene: StoryScene,
    target: &InteractionTarget,
    effects: Vec<EvidenceEffect>,
    pages: i64,
    attempts: i64,
) -> Result<InteractResult, InteractError> {
    let Some(reason) = handoff_reason(&scene) else {
        return Err(InteractError::failed(format!(
            "场面 {} 不能当作交给上层的场面",
            scene.kind()
        )));
    };
    let detail = handoff_detail(&scene);
    Ok(InteractResult::Handoff(InteractHandoff {
        reason,
        scene,
        target: target.clone(),
        effects,
        pages,
        attempts,
        detail,
    }))
}

fn failed(
    target: &InteractionTarget,
    reason: InteractFailedReason,
    detail: String,
    walk_failures: Vec<WalkFailedEvent>,
) -> InteractResult {
    InteractResult::Failed(InteractFailed {
        target: target.clone(),
        reason,
        detail,
        walk_failures,
    })
}

fn done(
    target: &InteractionTarget,
    effects: Vec<EvidenceEffect>,
    pages: i64,
    attempts: i64,
) -> InteractResult {
    let joined = effects
        .iter()
        .map(|effect| effect.detail())
        .collect::<Vec<_>>()
        .join(";");
    let detail = format!(
        "{}:{}",
        target_label(target),
        if joined.is_empty() {
            "动作完成".to_owned()
        } else {
            joined
        }
    );
    InteractResult::Done(super::types::InteractDone {
        target: target.clone(),
        effects,
        pages,
        attempts,
        detail,
    })
}

fn already_done(
    target: &InteractionTarget,
    effects: Vec<EvidenceEffect>,
    detail: String,
) -> InteractResult {
    InteractResult::AlreadyDone(super::types::InteractAlreadyDone {
        target: target.clone(),
        effects,
        pages: 0,
        attempts: 0,
        detail,
    })
}

fn uncertain(
    target: &InteractionTarget,
    reason: InteractUncertainReason,
    effects: Vec<EvidenceEffect>,
    nearby: Vec<super::types::NearbyInteractive>,
    pages: i64,
    attempts: i64,
    detail: String,
) -> InteractResult {
    InteractResult::Uncertain(InteractUncertain {
        target: target.clone(),
        effects,
        pages,
        attempts,
        nearby,
        reason,
        detail,
    })
}

fn is_story_state(state: Option<&str>) -> bool {
    matches!(state, Some("Event" | "Message" | "FieldHelp"))
}

fn story_outcome_detail(outcome: &StoryOutcome) -> Option<&str> {
    match outcome {
        StoryOutcome::Stuck { detail, .. }
        | StoryOutcome::Timeout { detail, .. }
        | StoryOutcome::FieldHelp { detail, .. } => Some(detail),
        _ => None,
    }
}

/// Clear a leftover dialog or short event before reading the action's before-snapshot.
async fn settle_before_action<'a>(
    io: &'a dyn GameIO,
    cancel: &'a CancellationToken,
    story: Option<&StoryHook<'a>>,
) -> Settled {
    let scene = match read_scene(io, cancel).await {
        Ok(scene) => scene,
        Err(error) => {
            return Settled::Failed {
                reason: InteractFailedReason::ReadFailed,
                detail: format!("读场面失败:{error}"),
            };
        }
    };
    if scene.kind() == "free" {
        return Settled::Ok;
    }
    if scene.kind() != "dialog" && !is_story_state(scene.state()) {
        if handoff_reason(&scene).is_some() {
            return Settled::Handoff { scene };
        }
        return Settled::Failed {
            reason: InteractFailedReason::UnexpectedScene,
            detail: format!("当前不是可交互的场面;{}", scene_detail(&scene)),
        };
    }
    // 10-29/11-02: skills/story handles first-visit FieldHelp and the default naming box while
    // paging, so this module only has to classify its final outcome.
    let outcome_result = match story {
        Some(hook) => hook.call().await.map_err(|error| error.to_string()),
        None => advance_story(io, AdvanceStoryOptions::default(), cancel)
            .await
            .map_err(|error| error.to_string()),
    };
    let outcome = match outcome_result {
        Ok(outcome) => outcome,
        Err(error) => {
            return Settled::Failed {
                reason: InteractFailedReason::StoryFailed,
                detail: format!("清残留对话失败:{error}"),
            };
        }
    };
    match outcome {
        StoryOutcome::Free { .. } => Settled::Ok,
        StoryOutcome::Choice { .. }
        | StoryOutcome::Shop { .. }
        | StoryOutcome::Battle { .. }
        | StoryOutcome::Menu { .. }
        | StoryOutcome::Naming { .. }
        | StoryOutcome::Gameover { .. }
        | StoryOutcome::Title { .. } => Settled::Handoff {
            scene: outcome.scene(),
        },
        StoryOutcome::FieldHelp { detail, .. } => Settled::Failed {
            reason: InteractFailedReason::FieldHelp,
            detail,
        },
        StoryOutcome::Stuck { detail, .. } => Settled::Failed {
            reason: InteractFailedReason::StoryStuck,
            detail,
        },
        StoryOutcome::Timeout { detail, .. } => Settled::Failed {
            reason: InteractFailedReason::StoryTimeout,
            detail,
        },
    }
}

async fn read_entity_list(io: &dyn GameIO, cancel: &CancellationToken) -> Vec<GameEntity> {
    create_game_client(io, cancel)
        .entities("All", Some(600))
        .await
        .map(|reply| reply.entities)
        .unwrap_or_default()
}

fn action_proves(
    before: &ActionSnapshot,
    after: &ActionSnapshot,
    target: &InteractionTarget,
    effects: &[EvidenceEffect],
) -> bool {
    if matches!(
        target.kind,
        InteractionKind::Chest | InteractionKind::HiddenItem
    ) {
        if chest_turned_open(before, after, target) {
            return true;
        }
        return effects.iter().any(
            |effect| matches!(effect, EvidenceEffect::ItemGained { count, .. } if *count > 0),
        );
    }
    has_meaningful_effect(effects)
}

fn navigate_options_for<'a, 'b>(
    options: &InteractOptions<'a>,
    session: &'b mut MoveSession,
    target: &InteractionTarget,
) -> NavigateOptions<'b>
where
    'a: 'b,
{
    let mut nav = NavigateOptions::new(options.data);
    if let Some(overrides) = options.move_.as_ref() {
        let rebound = rebind_navigate_overrides(overrides);
        nav.mode = rebound.mode;
        nav.start = rebound.start;
        nav.world_radius = rebound.world_radius;
        nav.max_world_windows = rebound.max_world_windows;
        nav.expected_map_id = rebound.expected_map_id;
        nav.budget = rebound.budget;
        nav.walk = rebound.walk;
        nav.label = rebound.label;
        nav.save_slot = rebound.save_slot;
        nav.flee = rebound.flee;
        nav.battle = rebound.battle;
        nav.fight = rebound.fight;
        nav.story = rebound.story;
        nav.step_event_cells = rebound.step_event_cells;
        nav.say = rebound.say;
        nav.on_walk_failed = rebound.on_walk_failed;
    }
    if let Some(story) = options.story.as_ref() {
        nav.story = Some(rebind_story(story));
    }
    if let Some(fight) = options.fight.as_ref() {
        nav.fight = Some(rebind_fight(fight));
    }
    if let Some(say) = options.say.as_ref() {
        nav.say = Some(rebind_say(say));
    }
    nav.session = Some(session);
    if nav.label.is_none() {
        nav.label = Some(format!("interact {}", cell_text(Some(target.cell))));
    }
    nav
}

fn door_event_to_effect(event: &crate::move_::NpcDoorOpenedEvent) -> EvidenceEffect {
    if let Some(choice_index) = event.choice_index {
        return EvidenceEffect::Choice {
            choice_kind: ChoiceKind::Select,
            options: event
                .choice_text
                .as_ref()
                .map(|text| vec![text.clone()])
                .unwrap_or_default(),
            default_index: Some(choice_index),
            detail: event.detail.clone(),
        };
    }
    EvidenceEffect::Dialog {
        speaker: Some(event.npc.name.clone()),
        lines: Vec::new(),
        playing: false,
        detail: event.detail.clone(),
    }
}

async fn handoff_from_interruption<'a>(
    io: &'a dyn GameIO,
    cancel: &'a CancellationToken,
    target: &InteractionTarget,
    detail: &str,
    prior_effects: &[EvidenceEffect],
) -> Result<InteractResult, InteractError> {
    match read_scene(io, cancel).await {
        Ok(scene) => {
            if handoff_reason(&scene).is_some() {
                return handoff_result(scene, target, prior_effects.to_vec(), 0, 0);
            }
            Ok(failed(
                target,
                InteractFailedReason::Unreachable,
                detail.to_owned(),
                Vec::new(),
            ))
        }
        Err(error) => Ok(failed(
            target,
            InteractFailedReason::ReadFailed,
            format!("读场面失败:{error}"),
            Vec::new(),
        )),
    }
}

async fn try_stands<'a, 's>(
    io: &'a dyn GameIO,
    cancel: &'a CancellationToken,
    target: &InteractionTarget,
    candidates: &[StandCandidate],
    options: &mut InteractOptions<'a>,
    session: &'s mut MoveSession,
) -> Result<TryStandsResult, InteractError>
where
    'a: 's,
{
    let say = options.say.clone();
    let max_stands = options.max_stands.unwrap_or(DEFAULT_MAX_STANDS).max(1);
    let mut last_detail = "没有能站的格子".to_owned();
    let mut walk_failures: Vec<WalkFailedEvent> = Vec::new();
    let mut door_effects: Vec<EvidenceEffect> = Vec::new();
    for candidate in candidates.iter().take(max_stands) {
        say_line(
            say.as_ref(),
            &format!(
                "  去 {} {}(朝{})",
                cell_text(Some(candidate.spot)),
                candidate.note,
                candidate
                    .facing
                    .map_or_else(|| "原方向".to_owned(), |facing| facing.to_string())
            ),
        );
        let nav_options = navigate_options_for(options, &mut *session, target);
        let result = navigate(io, cancel, candidate.spot, nav_options).await?;
        for event in result.events() {
            match event {
                NavigateEvent::WalkFailed(event) => walk_failures.push(event.clone()),
                NavigateEvent::NpcDoorOpened(event) => {
                    door_effects.push(door_event_to_effect(event));
                }
                _ => {}
            }
        }
        match result {
            NavigateResult::Arrived(arrived) => {
                if !arrived.entered_map && same_cell(Some(arrived.cell), Some(candidate.spot)) {
                    return Ok(TryStandsResult::Arrived {
                        candidate: candidate.clone(),
                        door_effects,
                    });
                }
                return Ok(TryStandsResult::Failed {
                    reason: InteractFailedReason::WrongMap,
                    detail: format!(
                        "站到 {} 时却到了地图 {}",
                        cell_text(Some(candidate.spot)),
                        arrived.map_id
                    ),
                    walk_failures,
                });
            }
            NavigateResult::Interrupted(interrupted) => {
                let result = handoff_from_interruption(
                    io,
                    cancel,
                    target,
                    &interrupted.detail,
                    &door_effects,
                )
                .await?;
                return Ok(TryStandsResult::Interrupted {
                    result: Box::new(result),
                });
            }
            NavigateResult::MapChanged(changed) => {
                let map_id = changed
                    .map_id
                    .map_or_else(|| "null".to_owned(), |id| id.to_string());
                return Ok(TryStandsResult::Failed {
                    reason: InteractFailedReason::WrongMap,
                    detail: format!(
                        "去 {} 的途中换到了地图 {map_id}",
                        cell_text(Some(candidate.spot))
                    ),
                    walk_failures,
                });
            }
            NavigateResult::Unknown(unknown) => {
                // Read failure is not evidence that every side is unreachable (§7 item 8).
                return Ok(TryStandsResult::Unknown {
                    detail: unknown.detail,
                    walk_failures,
                });
            }
            NavigateResult::Blocked(_)
            | NavigateResult::Carried(_)
            | NavigateResult::BudgetExhausted(_) => {
                last_detail = result.detail().to_owned();
                say_line(say.as_ref(), &format!("  这一侧不行:{last_detail}"));
            }
        }
    }
    Ok(TryStandsResult::Failed {
        reason: InteractFailedReason::Unreachable,
        detail: last_detail,
        walk_failures,
    })
}

fn combined_effects(
    approach: &[EvidenceEffect],
    effects: &[EvidenceEffect],
) -> Vec<EvidenceEffect> {
    let mut all = Vec::with_capacity(approach.len() + effects.len());
    all.extend(approach.iter().cloned());
    all.extend(effects.iter().cloned());
    all
}

/// Interact with one data-resolved object; see the module comment for the result contract.
pub async fn interact_at<'a>(
    io: &'a dyn GameIO,
    cancel: &'a CancellationToken,
    target: InteractionTarget,
    options: InteractOptions<'a>,
) -> Result<InteractResult, InteractError> {
    let mut options = options;
    let say = options.say.clone();
    if matches!(
        target.kind,
        InteractionKind::Chest | InteractionKind::HiddenItem
    ) {
        let state = read_chest_state(io, &target, cancel).await;
        let label = target_label(&target);
        say_line(say.as_ref(), &format!("  {label}:{}", state.detail));
        if state.kind == ChestStateKind::Open {
            let effects = match target.flag_id() {
                None => Vec::new(),
                Some(flag_id) => vec![EvidenceEffect::ChestFlag {
                    flag_id,
                    before: Some(true),
                    after: Some(true),
                    detail: state.detail.clone(),
                }],
            };
            return Ok(already_done(
                &target,
                effects,
                format!("{label} 已经做过:{}", state.detail),
            ));
        }
    }

    match settle_before_action(io, cancel, options.story.as_ref()).await {
        Settled::Failed { reason, detail } => {
            return Ok(failed(&target, reason, detail, Vec::new()));
        }
        Settled::Handoff { scene } => {
            return handoff_result(scene, &target, Vec::new(), 0, 0);
        }
        Settled::Ok => {}
    }

    let position = read_position(io, cancel, ReadPositionOptions::default())
        .await
        .map_err(InteractError::from)?;
    let position = match position {
        ReadPositionResult::Unknown { reason, .. } => {
            return Ok(failed(
                &target,
                InteractFailedReason::ReadFailed,
                format!("读位置失败:{}", reason.detail),
                Vec::new(),
            ));
        }
        ReadPositionResult::Ready { position } => position,
    };
    if position.map != Some(target.map_id) {
        let map_text = position
            .map
            .map_or_else(|| "读不到".to_owned(), |id| id.to_string());
        return Ok(failed(
            &target,
            InteractFailedReason::WrongMap,
            format!("目标在地图 {},现在在地图 {map_text};先换图", target.map_id),
            Vec::new(),
        ));
    }
    let Some(here) = position.cell else {
        return Ok(failed(
            &target,
            InteractFailedReason::ReadFailed,
            "位置回复里没有格子".to_owned(),
            Vec::new(),
        ));
    };
    let entities = read_entity_list(io, cancel).await;
    let action_direction = action_direction_for(options.data, &target);
    let exits: HashSet<String> = options
        .data
        .exits
        .iter()
        .filter(|exit| exit.map_id == target.map_id)
        .map(|exit| cell_key(exit.cell[0], exit.cell[1]))
        .collect();
    // A step-on script event is walked onto; an object is pressed from beside it.
    let approach = options
        .approach
        .unwrap_or(if target.kind == InteractionKind::Trigger {
            InteractApproach::OnTarget
        } else {
            InteractApproach::Adjacent
        });
    let candidates = stand_candidates(
        target.cell,
        here,
        &entities,
        approach,
        action_direction,
        &exits,
    );
    let limit = direction_limit_text(action_direction);
    if candidates.is_empty() {
        let mut detail = format!("{} 四周没有能站的格子", target_label(&target));
        if let Some(limit) = limit.as_ref() {
            detail.push(';');
            detail.push_str(limit);
        }
        return Ok(failed(
            &target,
            InteractFailedReason::Unreachable,
            detail,
            Vec::new(),
        ));
    }
    let mut default_session = create_move_session();
    let session = match options.session.take() {
        Some(session) => session,
        None => &mut default_session,
    };
    let arrival = try_stands(io, cancel, &target, &candidates, &mut options, session).await?;
    let (candidate, approach_effects) = match arrival {
        TryStandsResult::Failed {
            reason,
            detail,
            walk_failures,
        } => {
            let detail = if limit.is_none() || reason != InteractFailedReason::Unreachable {
                detail
            } else {
                format!(
                    "{detail};{}，这些站位都到不了",
                    limit.as_deref().unwrap_or_default()
                )
            };
            return Ok(failed(&target, reason, detail, walk_failures));
        }
        TryStandsResult::Unknown {
            detail,
            walk_failures,
        } => {
            return Ok(failed(
                &target,
                InteractFailedReason::ReadFailed,
                detail,
                walk_failures,
            ));
        }
        TryStandsResult::Interrupted { result } => return Ok(*result),
        TryStandsResult::Arrived {
            candidate,
            door_effects,
        } => (candidate, door_effects),
    };

    match settle_before_action(io, cancel, options.story.as_ref()).await {
        Settled::Failed { reason, detail } => {
            return Ok(failed(&target, reason, detail, Vec::new()));
        }
        Settled::Handoff { scene } => {
            return handoff_result(scene, &target, approach_effects, 0, 0);
        }
        Settled::Ok => {}
    }

    let before = capture_action_snapshot(io, cancel).await;
    if target.entity_id().is_some()
        && let Some(entities) = before.entities.as_ref()
        && find_target_entity(entities, &target).is_none()
    {
        return Ok(failed(
            &target,
            InteractFailedReason::TargetMissing,
            format!("{} 在实体里找不到", target_label(&target)),
            Vec::new(),
        ));
    }

    let mut effects: Vec<EvidenceEffect> = Vec::new();
    let mut previous = before.clone();
    let mut pages: i64 = 0;
    let mut attempts: i64 = 0;
    for attempt in 1..=2 {
        attempts = attempt;
        if attempt == 1 && candidate.facing.is_some() {
            let facing = candidate.facing.unwrap_or(Facing::Up);
            match face_and_confirm(io, facing, FaceAndConfirmOptions::default(), cancel).await? {
                FaceAndConfirmResult::Failed { reason, detail, .. } => {
                    let reason = if reason == FaceAndConfirmFailureReason::KeysFailed {
                        InteractFailedReason::KeysFailed
                    } else {
                        InteractFailedReason::FacingFailed
                    };
                    return Ok(failed(&target, reason, detail, Vec::new()));
                }
                FaceAndConfirmResult::Confirmed { .. } => {}
            }
        } else if attempt == 2 {
            let again = confirm_again(io, cancel).await?;
            if again.kind == super::types::ConfirmAgainKind::Failed {
                return Ok(failed(
                    &target,
                    InteractFailedReason::KeysFailed,
                    again.detail,
                    Vec::new(),
                ));
            }
        } else {
            let pressed = press_confirm(io, cancel).await?;
            if !pressed.ok {
                return Ok(failed(
                    &target,
                    InteractFailedReason::KeysFailed,
                    format!(
                        "按确认没成功:{}",
                        pressed.error.as_deref().unwrap_or("桥插件没有说明原因")
                    ),
                    Vec::new(),
                ));
            }
            io.sleep(CONFIRM_AFTER_MS, cancel).await?;
        }

        let outcome_result = match options.story.as_ref() {
            Some(hook) => hook.call().await.map_err(|error| error.to_string()),
            None => advance_story(io, AdvanceStoryOptions::default(), cancel)
                .await
                .map_err(|error| error.to_string()),
        };
        let outcome = match outcome_result {
            Ok(outcome) => outcome,
            Err(error) => {
                return Ok(failed(
                    &target,
                    InteractFailedReason::StoryFailed,
                    format!("推进对话失败:{error}"),
                    Vec::new(),
                ));
            }
        };
        pages += outcome.pages();
        let after = capture_action_snapshot(io, cancel).await;
        let step_effects = diff_action_snapshots(
            &previous,
            &after,
            &EvidenceContext {
                cell: target.cell,
                pages: Some(outcome.pages()),
                distance: Some(DEFAULT_EVIDENCE_DISTANCE),
            },
        );
        effects.extend(step_effects);

        let stop = outcome.stop();
        if stop == "fieldHelp" {
            let detail = story_outcome_detail(&outcome)
                .unwrap_or_default()
                .to_owned();
            return Ok(failed(
                &target,
                InteractFailedReason::FieldHelp,
                detail,
                Vec::new(),
            ));
        }
        if stop == "stuck" || stop == "timeout" {
            let detail = story_outcome_detail(&outcome)
                .unwrap_or_default()
                .to_owned();
            if action_proves(&before, &after, &target, &effects) {
                return Ok(done(
                    &target,
                    combined_effects(&approach_effects, &effects),
                    pages,
                    attempts,
                ));
            }
            let reason = if stop == "stuck" {
                InteractUncertainReason::StoryStuck
            } else {
                InteractUncertainReason::StoryTimeout
            };
            return Ok(uncertain(
                &target,
                reason,
                combined_effects(&approach_effects, &effects),
                nearby_interactives(&before, target.cell),
                pages,
                attempts,
                format!("{} 之后{detail}", target_label(&target)),
            ));
        }
        if stop != "free" {
            return handoff_result(
                outcome.scene(),
                &target,
                combined_effects(&approach_effects, &effects),
                pages,
                attempts,
            );
        }
        if action_proves(&before, &after, &target, &effects) {
            return Ok(done(
                &target,
                combined_effects(&approach_effects, &effects),
                pages,
                attempts,
            ));
        }
        if attempt == 1 {
            previous = after;
            say_line(say.as_ref(), "  第一次按确认没有证据,原地再按一次");
        }
    }

    let last = if effects.is_empty() {
        "没有可读的变化"
    } else {
        "变化不能证明动作成功"
    };
    let nearby = nearby_interactives(&before, target.cell);
    let mut detail = format!("{} 调查后没有可核对的证据({last})", target_label(&target));
    if !nearby.is_empty() {
        let items = nearby
            .iter()
            .map(|item| item.detail.clone())
            .collect::<Vec<_>>()
            .join("、");
        detail.push_str(&format!(";附近有 {items}"));
    }
    Ok(uncertain(
        &target,
        InteractUncertainReason::NoEffect,
        combined_effects(&approach_effects, &effects),
        nearby,
        pages,
        attempts,
        detail,
    ))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use ffpr_data::query::{BuildIndexesExtras, ExportInput, StaticTables, build_indexes};
    use ffpr_data::{
        Cell, CellTuple, DoorOpenerDoor, DoorOpenerFlag, DoorOpenerNpc, GameData, GameDataSummary,
        NpcDoorOpener,
    };
    use serde_json::{Value, json};
    use tokio_util::sync::CancellationToken;

    use super::super::types::{
        InteractDone, InteractFailed, InteractHandoff, InteractResult, InteractUncertain,
        InteractionKind, InteractionTarget, NearbyInteractive,
    };
    use super::interact_at;
    use crate::interact::InteractOptions;
    use crate::story::StoryScene;
    use crate::testing::interact_io::{
        FakeInteractEntity, FakeInteractIO, FakeInteractLayer, FakeWalkReply,
    };
    use crate::testing::move_maps::{make_map, move_game_data};
    use crate::testing::move_replies::entity;
    use crate::testing::npc_door_io::NpcDoorFakeIO;
    use crate::testing::walk_io::{FakeCollisionLayer, FakeWalkState};

    fn target(kind: InteractionKind, map_id: i64, cell: Cell) -> InteractionTarget {
        InteractionTarget::new(kind, map_id, cell)
    }

    fn target_with(
        kind: InteractionKind,
        map_id: i64,
        cell: Cell,
        entity_id: Option<i64>,
        name: &str,
    ) -> InteractionTarget {
        InteractionTarget {
            entity_id: entity_id.map(Some),
            name: Some(Some(name.to_owned())),
            ..target(kind, map_id, cell)
        }
    }

    fn open_field(io: &FakeInteractIO) {
        io.edit(|state| {
            state.layers = vec![FakeInteractLayer::new(
                "GroundCollision",
                &["00000", "00000", "00000", "00000", "00000"],
            )];
        });
    }

    fn done(result: &InteractResult) -> &InteractDone {
        match result {
            InteractResult::Done(done) => done,
            other => panic!("expected done, got {}:{}", other.kind(), other.detail()),
        }
    }

    fn failed(result: &InteractResult) -> &InteractFailed {
        match result {
            InteractResult::Failed(failed) => failed,
            other => panic!("expected failed, got {}:{}", other.kind(), other.detail()),
        }
    }

    fn uncertain(result: &InteractResult) -> &InteractUncertain {
        match result {
            InteractResult::Uncertain(uncertain) => uncertain,
            other => panic!(
                "expected uncertain, got {}:{}",
                other.kind(),
                other.detail()
            ),
        }
    }

    fn handoff(result: &InteractResult) -> &InteractHandoff {
        match result {
            InteractResult::Handoff(handoff) => handoff,
            other => panic!("expected handoff, got {}:{}", other.kind(), other.detail()),
        }
    }

    fn already_done(result: &InteractResult) -> &super::super::types::InteractAlreadyDone {
        match result {
            InteractResult::AlreadyDone(done) => done,
            other => panic!(
                "expected already-done, got {}:{}",
                other.kind(),
                other.detail()
            ),
        }
    }

    fn nearby_names(items: &[NearbyInteractive]) -> Vec<Option<&str>> {
        items.iter().map(|item| item.name.as_deref()).collect()
    }

    #[tokio::test]
    async fn a_clerk_behind_a_counter_is_talked_to_from_the_relays_far_side() {
        let io = FakeInteractIO::new();
        open_field(&io);
        io.edit(|state| {
            state.cell = [0, 3];
            state.entities = vec![
                FakeInteractEntity {
                    id: Some(7),
                    kind: Some("Npc".to_owned()),
                    name: Some("测试店员".to_owned()),
                    cell: Some([2, 1]),
                    ..Default::default()
                },
                FakeInteractEntity {
                    id: Some(8),
                    kind: Some("RelayInteraction".to_owned()),
                    name: Some("测试柜台".to_owned()),
                    cell: Some([2, 2]),
                    ..Default::default()
                },
            ];
        });
        io.set_on_keys(|keys, state| {
            if !keys.iter().any(|key| key == "Enter") {
                return;
            }
            state.state = Some("Event".to_owned());
            state.dialog = true;
            state.dialog_lines = vec!["测试台词".to_owned()];
        });
        let game = move_game_data();
        let cancel = CancellationToken::new();
        let result = interact_at(
            &io,
            &cancel,
            target_with(InteractionKind::Npc, 100, [2, 1], Some(7), "测试店员"),
            InteractOptions::new(&game),
        )
        .await
        .expect("interact_at");

        assert_eq!(result.kind(), "done");
        assert_eq!(io.keys()[0], vec!["Up:60".to_owned()]);
        assert_eq!(io.keys()[1], vec!["Enter".to_owned()]);
        assert!(
            done(&result)
                .effects
                .iter()
                .any(|effect| effect.kind() == "dialog-pages")
        );
    }

    #[tokio::test]
    async fn an_unreachable_side_falls_back_to_another_side_before_pressing() {
        let io = FakeInteractIO::new();
        open_field(&io);
        io.edit(|state| {
            state.cell = [0, 2];
            state.entities = vec![FakeInteractEntity {
                id: Some(11),
                kind: Some("TresureBox".to_owned()),
                name: Some("测试宝箱".to_owned()),
                cell: Some([2, 2]),
                flag: Some(12),
                ..Default::default()
            }];
            state.flags.insert(12, Some(false));
        });
        io.set_on_walk(|path, _state| {
            let last = path.last().copied()?;
            if last == [1, 2] {
                return Some(FakeWalkReply {
                    ok: Some(false),
                    reason: Some(Some("blocked".to_owned())),
                    index: Some(0),
                    next: Some([1, 2]),
                    ..Default::default()
                });
            }
            None
        });
        io.set_on_keys(|keys, state| {
            if keys.iter().any(|key| key == "Enter") {
                state.flags.insert(12, Some(true));
            }
        });
        let game = move_game_data();
        let cancel = CancellationToken::new();
        let result = interact_at(
            &io,
            &cancel,
            InteractionTarget {
                entity_id: Some(Some(11)),
                flag_id: Some(Some(12)),
                ..target(InteractionKind::Chest, 100, [2, 2])
            },
            InteractOptions::new(&game),
        )
        .await
        .expect("interact_at");

        assert_eq!(result.kind(), "done");
        assert!(
            io.walk_calls()
                .iter()
                .any(|path| path.last().is_some_and(|cell| cell[0] == 1))
        );
        assert!(
            io.walk_calls()
                .iter()
                .any(|path| path.last().is_some_and(|cell| cell[0] != 1))
        );
        let first_key = io.keys().first().and_then(|keys| keys.first().cloned());
        let first_key = first_key.unwrap_or_default();
        assert!(
            ["Up:60", "Down:60", "Left:60", "Right:60"].contains(&first_key.as_str()),
            "unexpected first key: {first_key}"
        );
        assert_eq!(io.enter_presses(), 1);
    }

    #[tokio::test]
    async fn a_chest_flag_change_is_the_evidence_that_the_chest_opened_on_the_first_confirm() {
        let io = FakeInteractIO::new();
        open_field(&io);
        io.edit(|state| {
            state.cell = [1, 2];
            state.entities = vec![FakeInteractEntity {
                id: Some(11),
                kind: Some("TresureBox".to_owned()),
                name: Some("测试宝箱".to_owned()),
                cell: Some([2, 2]),
                flag: Some(12),
                opened: Some(false),
                ..Default::default()
            }];
            state.flags.insert(12, Some(false));
        });
        io.set_on_keys(|keys, state| {
            if keys.iter().any(|key| key == "Enter") {
                state.flags.insert(12, Some(true));
            }
        });
        let game = move_game_data();
        let cancel = CancellationToken::new();
        let result = interact_at(
            &io,
            &cancel,
            InteractionTarget {
                entity_id: Some(Some(11)),
                flag_id: Some(Some(12)),
                ..target(InteractionKind::Chest, 100, [2, 2])
            },
            InteractOptions::new(&game),
        )
        .await
        .expect("interact_at");

        assert_eq!(result.kind(), "done");
        let done = done(&result);
        assert_eq!(done.attempts, 1);
        assert_eq!(io.enter_presses(), 1);
        assert!(done.effects.iter().any(|effect| matches!(
            effect,
            super::super::types::EvidenceEffect::ChestFlag {
                flag_id: 12,
                after: Some(true),
                ..
            }
        )));
    }

    #[tokio::test]
    async fn a_chest_that_needs_a_second_confirm_reports_two_attempts() {
        let io = FakeInteractIO::new();
        open_field(&io);
        io.edit(|state| {
            state.cell = [1, 2];
            state.entities = vec![FakeInteractEntity {
                id: Some(11),
                kind: Some("TresureBox".to_owned()),
                name: Some("测试宝箱".to_owned()),
                cell: Some([2, 2]),
                flag: Some(12),
                opened: Some(false),
                ..Default::default()
            }];
            state.flags.insert(12, Some(false));
        });
        let presses = Arc::new(AtomicUsize::new(0));
        let presses_handler = presses.clone();
        io.set_on_keys(move |keys, state| {
            if !keys.iter().any(|key| key == "Enter") {
                return;
            }
            presses_handler.fetch_add(1, Ordering::SeqCst);
            if presses_handler.load(Ordering::SeqCst) == 2 {
                state.flags.insert(12, Some(true));
            }
        });
        let game = move_game_data();
        let cancel = CancellationToken::new();
        let result = interact_at(
            &io,
            &cancel,
            InteractionTarget {
                entity_id: Some(Some(11)),
                flag_id: Some(Some(12)),
                ..target(InteractionKind::Chest, 100, [2, 2])
            },
            InteractOptions::new(&game),
        )
        .await
        .expect("interact_at");

        assert_eq!(result.kind(), "done");
        assert_eq!(done(&result).attempts, 2);
        assert_eq!(io.enter_presses(), 2);
        assert!(
            done(&result)
                .effects
                .iter()
                .any(|effect| effect.kind() == "chest-flag")
        );
    }

    #[tokio::test]
    async fn an_action_with_no_readable_change_is_uncertain_not_done() {
        let io = FakeInteractIO::new();
        open_field(&io);
        io.edit(|state| {
            state.cell = [1, 2];
            state.entities = vec![
                FakeInteractEntity {
                    id: Some(21),
                    kind: Some("Event".to_owned()),
                    name: Some("测试机关".to_owned()),
                    cell: Some([2, 2]),
                    ..Default::default()
                },
                FakeInteractEntity {
                    id: Some(22),
                    kind: Some("Npc".to_owned()),
                    name: Some("附近的人".to_owned()),
                    cell: Some([2, 3]),
                    ..Default::default()
                },
            ];
        });
        let game = move_game_data();
        let cancel = CancellationToken::new();
        let result = interact_at(
            &io,
            &cancel,
            target_with(
                InteractionKind::Mechanism,
                100,
                [2, 2],
                Some(21),
                "测试机关",
            ),
            InteractOptions::new(&game),
        )
        .await
        .expect("interact_at");

        assert_eq!(result.kind(), "uncertain");
        let uncertain = uncertain(&result);
        assert_eq!(
            uncertain.reason,
            super::super::types::InteractUncertainReason::NoEffect
        );
        assert_eq!(uncertain.attempts, 2);
        assert!(uncertain.effects.is_empty());
        assert!(nearby_names(&uncertain.nearby).contains(&Some("附近的人")));
    }

    #[tokio::test]
    async fn a_chest_whose_flag_is_already_open_is_already_done_without_walking() {
        let io = FakeInteractIO::new();
        open_field(&io);
        io.edit(|state| {
            state.cell = [1, 2];
            state.entities = vec![FakeInteractEntity {
                id: Some(11),
                kind: Some("TresureBox".to_owned()),
                name: Some("测试宝箱".to_owned()),
                cell: Some([2, 2]),
                flag: Some(12),
                opened: Some(true),
                ..Default::default()
            }];
            state.flags.insert(12, Some(true));
        });
        let game = move_game_data();
        let cancel = CancellationToken::new();
        let result = interact_at(
            &io,
            &cancel,
            InteractionTarget {
                entity_id: Some(Some(11)),
                flag_id: Some(Some(12)),
                ..target(InteractionKind::Chest, 100, [2, 2])
            },
            InteractOptions::new(&game),
        )
        .await
        .expect("interact_at");

        assert_eq!(result.kind(), "already-done");
        assert!(io.walk_calls().is_empty());
        assert!(io.keys().is_empty());
        let _ = already_done(&result);
    }

    #[tokio::test]
    async fn a_dialog_choice_after_the_confirm_is_handed_to_the_caller_not_answered_here() {
        let io = FakeInteractIO::new();
        open_field(&io);
        io.edit(|state| {
            state.cell = [1, 2];
            state.entities = vec![FakeInteractEntity {
                id: Some(31),
                kind: Some("Npc".to_owned()),
                name: Some("测试人物".to_owned()),
                cell: Some([2, 2]),
                ..Default::default()
            }];
        });
        io.set_on_keys(|keys, state| {
            if !keys.iter().any(|key| key == "Enter") {
                return;
            }
            state.state = Some("Event".to_owned());
            state.dialog = true;
            state.dialog_lines = vec!["测试问题".to_owned()];
            state.choice_open = true;
            state.choice_options = vec!["甲".to_owned(), "乙".to_owned()];
        });
        let game = move_game_data();
        let cancel = CancellationToken::new();
        let result = interact_at(
            &io,
            &cancel,
            target_with(InteractionKind::Npc, 100, [2, 2], Some(31), "测试人物"),
            InteractOptions::new(&game),
        )
        .await
        .expect("interact_at");

        assert_eq!(result.kind(), "handoff");
        let handoff = handoff(&result);
        assert_eq!(
            handoff.reason,
            super::super::types::InteractHandoffReason::Choice
        );
        let options = handoff
            .effects
            .iter()
            .find_map(|effect| match effect {
                super::super::types::EvidenceEffect::Choice { options, .. } => {
                    Some(options.clone())
                }
                _ => None,
            })
            .unwrap_or_default();
        assert_eq!(options, vec!["甲".to_owned(), "乙".to_owned()]);
        assert!(!io.flat_keys().iter().any(|key| key == "Up"));
        assert!(!io.flat_keys().iter().any(|key| key == "Down"));
    }

    #[tokio::test]
    async fn a_battle_after_investigating_is_handed_to_the_caller_and_not_fought_here() {
        let io = FakeInteractIO::new();
        open_field(&io);
        io.edit(|state| {
            state.cell = [1, 2];
            state.entities = vec![FakeInteractEntity {
                id: Some(21),
                kind: Some("Event".to_owned()),
                name: Some("测试机关".to_owned()),
                cell: Some([2, 2]),
                ..Default::default()
            }];
        });
        io.set_on_keys(|keys, state| {
            if !keys.iter().any(|key| key == "Enter") {
                return;
            }
            state.state = Some("Battle".to_owned());
            state.battle = true;
            state.battle_boss = true;
            state.battle_enemies = vec!["测试首领".to_owned()];
        });
        let game = move_game_data();
        let cancel = CancellationToken::new();
        let result = interact_at(
            &io,
            &cancel,
            target_with(
                InteractionKind::Mechanism,
                100,
                [2, 2],
                Some(21),
                "测试机关",
            ),
            InteractOptions::new(&game),
        )
        .await
        .expect("interact_at");

        assert_eq!(result.kind(), "handoff");
        assert_eq!(
            handoff(&result).reason,
            super::super::types::InteractHandoffReason::Battle
        );
        assert!(!io.calls().iter().any(|call| call.op == "battle"));
    }

    #[tokio::test]
    async fn a_missing_data_entity_is_a_failure_before_pressing_confirm() {
        let io = FakeInteractIO::new();
        open_field(&io);
        io.edit(|state| {
            state.cell = [1, 2];
        });
        let game = move_game_data();
        let cancel = CancellationToken::new();
        let result = interact_at(
            &io,
            &cancel,
            InteractionTarget {
                entity_id: Some(Some(404)),
                flag_id: Some(Some(12)),
                ..target(InteractionKind::Chest, 100, [2, 2])
            },
            InteractOptions::new(&game),
        )
        .await
        .expect("interact_at");

        assert_eq!(result.kind(), "failed");
        assert_eq!(
            failed(&result).reason,
            super::super::types::InteractFailedReason::TargetMissing
        );
        assert!(io.keys().is_empty());
    }

    #[tokio::test]
    async fn an_unreadable_collision_is_a_read_failure_not_an_unreachable_object() {
        let io = FakeInteractIO::new();
        io.edit(|state| {
            state.cell = [1, 2];
            state.layers = Vec::new();
        });
        let game = move_game_data();
        let cancel = CancellationToken::new();
        let result = interact_at(
            &io,
            &cancel,
            InteractionTarget {
                entity_id: Some(Some(11)),
                flag_id: Some(Some(12)),
                ..target(InteractionKind::Chest, 100, [2, 2])
            },
            InteractOptions::new(&game),
        )
        .await
        .expect("interact_at");

        assert_eq!(result.kind(), "failed");
        assert_eq!(
            failed(&result).reason,
            super::super::types::InteractFailedReason::ReadFailed
        );
    }

    #[tokio::test]
    async fn an_accept_action_direction_of_1_stands_above_the_object_and_faces_down() {
        let io = FakeInteractIO::new();
        open_field(&io);
        io.edit(|state| {
            state.cell = [0, 0];
            state.entities = vec![FakeInteractEntity {
                id: Some(41),
                kind: Some("Event".to_owned()),
                name: Some("方向限制机关".to_owned()),
                cell: Some([2, 2]),
                ..Default::default()
            }];
        });
        io.set_on_keys(|keys, state| {
            if !keys.iter().any(|key| key == "Enter") {
                return;
            }
            state.state = Some("Event".to_owned());
            state.dialog = true;
            state.dialog_lines = vec!["测试台词".to_owned()];
        });
        let game = move_game_data();
        let cancel = CancellationToken::new();
        let result = interact_at(
            &io,
            &cancel,
            InteractionTarget {
                accept_action_direction: Some(Some(1)),
                ..target_with(
                    InteractionKind::Mechanism,
                    100,
                    [2, 2],
                    Some(41),
                    "方向限制机关",
                )
            },
            InteractOptions::new(&game),
        )
        .await
        .expect("interact_at");

        assert_eq!(result.kind(), "done");
        assert_eq!(
            io.walk_calls()
                .first()
                .and_then(|path| path.last().copied()),
            Some([2, 1])
        );
        assert_eq!(io.keys()[0], vec!["Down:60".to_owned()]);
    }

    #[tokio::test]
    async fn an_allowed_side_with_no_stand_cell_fails_and_names_the_direction() {
        let io = FakeInteractIO::new();
        open_field(&io);
        io.edit(|state| {
            state.cell = [0, 0];
        });
        let game = move_game_data();
        let cancel = CancellationToken::new();
        let result = interact_at(
            &io,
            &cancel,
            InteractionTarget {
                entity_id: Some(Some(41)),
                accept_action_direction: Some(Some(1)),
                ..target(InteractionKind::Chest, 100, [2, 0])
            },
            InteractOptions::new(&game),
        )
        .await
        .expect("interact_at");

        assert_eq!(result.kind(), "failed");
        let failed = failed(&result);
        assert_eq!(
            failed.reason,
            super::super::types::InteractFailedReason::Unreachable
        );
        assert!(failed.detail.contains('上'));
        assert!(io.walk_calls().is_empty());
        assert_eq!(io.enter_presses(), 0);
    }

    #[tokio::test]
    async fn an_npc_listed_on_the_allowed_side_does_not_hide_that_stand_cell() {
        let io = FakeInteractIO::new();
        open_field(&io);
        io.edit(|state| {
            state.cell = [0, 0];
            state.entities = vec![
                FakeInteractEntity {
                    id: Some(50),
                    kind: Some("Npc".to_owned()),
                    name: Some("舵手".to_owned()),
                    cell: Some([2, 1]),
                    ..Default::default()
                },
                FakeInteractEntity {
                    id: Some(41),
                    kind: Some("Event".to_owned()),
                    name: Some("方向限制机关".to_owned()),
                    cell: Some([2, 2]),
                    ..Default::default()
                },
            ];
        });
        io.set_on_keys(|keys, state| {
            if !keys.iter().any(|key| key == "Enter") {
                return;
            }
            state.state = Some("Event".to_owned());
            state.dialog = true;
            state.dialog_lines = vec!["测试台词".to_owned()];
        });
        let game = move_game_data();
        let cancel = CancellationToken::new();
        let result = interact_at(
            &io,
            &cancel,
            InteractionTarget {
                accept_action_direction: Some(Some(1)),
                ..target_with(
                    InteractionKind::Mechanism,
                    100,
                    [2, 2],
                    Some(41),
                    "方向限制机关",
                )
            },
            InteractOptions::new(&game),
        )
        .await
        .expect("interact_at");

        assert_eq!(result.kind(), "done");
        assert_eq!(
            io.walk_calls()
                .first()
                .and_then(|path| path.last().copied()),
            Some([2, 1])
        );
        assert_eq!(io.keys()[0], vec!["Down:60".to_owned()]);
    }

    #[tokio::test]
    async fn a_solid_default_entity_with_accept_action_direction_1_is_detoured_around_to_stand_above_it()
     {
        let io = FakeInteractIO::new();
        io.edit(|state| {
            state.map_id = 111;
            state.cell = [2, 3];
            let rows = ["11111", "10001", "10101", "10001", "11111"];
            state.layers = vec![FakeInteractLayer::new("GroundCollision", &rows)];
            state.entities = vec![FakeInteractEntity {
                id: Some(61),
                kind: Some("DefaultEntity".to_owned()),
                name: Some("方向限制实心机关".to_owned()),
                cell: Some([2, 2]),
                ..Default::default()
            }];
        });
        io.set_on_walk(|path, state| {
            let rows = ["11111", "10001", "10101", "10001", "11111"];
            for index in 1..path.len() {
                let next = path[index];
                let row = rows.get(next[1] as usize).copied().unwrap_or("11111");
                let ch = row.chars().nth(next[0] as usize).unwrap_or('1');
                if ch != '0' {
                    if let Some(before) = path.get(index - 1) {
                        state.cell = *before;
                    }
                    return Some(FakeWalkReply {
                        ok: Some(false),
                        reason: Some(Some("blocked".to_owned())),
                        index: Some(index as i64 - 1),
                        next: Some(next),
                        ..Default::default()
                    });
                }
                state.cell = next;
            }
            Some(FakeWalkReply {
                ok: Some(true),
                reason: Some(Some("arrived".to_owned())),
                index: Some(path.len() as i64 - 1),
                ..Default::default()
            })
        });
        io.set_on_keys(|keys, state| {
            if keys.iter().any(|key| key == "Enter")
                && state.cell == [2, 1]
                && state.dir.as_deref() == Some("Down")
            {
                state.state = Some("Event".to_owned());
                state.dialog = true;
                state.dialog_lines = vec!["机关已触发".to_owned()];
            }
        });
        let game = move_game_data();
        let cancel = CancellationToken::new();
        let result = interact_at(
            &io,
            &cancel,
            target_with(
                InteractionKind::Event,
                111,
                [2, 2],
                Some(61),
                "方向限制实心机关",
            ),
            InteractOptions::new(&game),
        )
        .await
        .expect("interact_at");

        assert_eq!(result.kind(), "done", "{}", result.detail());
        assert_eq!(io.walk_calls().len(), 1);
        assert_eq!(io.walk_calls()[0].last().copied(), Some([2, 1]));
        assert!(io.walk_calls()[0].iter().all(|cell| *cell != [2, 2]));
        assert_eq!(io.keys()[0], vec!["Down:60".to_owned()]);
        assert_eq!(io.keys()[1], vec!["Enter".to_owned()]);
    }

    #[tokio::test]
    async fn an_unreachable_interact_target_preserves_walk_failed_traces_from_stand_approaches() {
        let io = FakeInteractIO::new();
        io.edit(|state| {
            state.map_id = 111;
            state.cell = [2, 3];
            let rows = ["11111", "11011", "11111", "11011", "11111"];
            state.layers = vec![FakeInteractLayer::new("GroundCollision", &rows)];
            state.entities = vec![FakeInteractEntity {
                id: Some(61),
                kind: Some("DefaultEntity".to_owned()),
                name: Some("方向限制实心机关".to_owned()),
                cell: Some([2, 2]),
                ..Default::default()
            }];
        });
        let game = move_game_data();
        let cancel = CancellationToken::new();
        let result = interact_at(
            &io,
            &cancel,
            target_with(
                InteractionKind::Event,
                111,
                [2, 2],
                Some(61),
                "方向限制实心机关",
            ),
            InteractOptions::new(&game),
        )
        .await
        .expect("interact_at");

        assert_eq!(result.kind(), "failed");
        let failed = failed(&result);
        assert_eq!(
            failed.reason,
            super::super::types::InteractFailedReason::Unreachable
        );
        assert!(!failed.walk_failures.is_empty());
        assert_eq!(failed.walk_failures[0].goal, [2, 1]);
    }

    // --- Two npc-doors interactAt cases deferred by task 148 ---

    const ALCOVE_ROWS: [&str; 6] = [
        "11111111", "10000001", "11111001", "10000001", "10000001", "11111111",
    ];

    fn make_opener(
        door_entity_id: i64,
        door_cell: CellTuple,
        door_name: &str,
        choice_index: Option<i64>,
        choice_count: Option<i64>,
    ) -> NpcDoorOpener {
        NpcDoorOpener {
            map_id: 200,
            door: DoorOpenerDoor {
                entity_id: door_entity_id,
                cell: door_cell,
                name: door_name.to_owned(),
            },
            npc: DoorOpenerNpc {
                entity_id: 8,
                cell: [2, 1],
                name: "测试柜台员".to_owned(),
                file: "entity_default.json".to_owned(),
                accept_action_direction: Some(Some(15)),
            },
            script_id: 901,
            script_name: "sc_npc_test_gate".to_owned(),
            choice_index,
            choice_count,
            sets_flags: vec![DoorOpenerFlag {
                flag: "ScenarioFlag3".to_owned(),
                index: 1,
            }],
        }
    }

    fn alcove_game_data(openers: Vec<NpcDoorOpener>) -> GameData {
        let map = make_map(
            200,
            json!({
                "width": 8,
                "height": 6,
                "solids": [
                    {
                        "entityId": 40,
                        "cell": [4, 3],
                        "name": "测试柜台门上",
                        "objectType": 5,
                        "scriptId": 0,
                        "file": "entity_default.json",
                        "layer": "entity_default",
                    },
                    {
                        "entityId": 41,
                        "cell": [4, 4],
                        "name": "测试柜台门下",
                        "objectType": 5,
                        "scriptId": 0,
                        "file": "entity_default.json",
                        "layer": "entity_default",
                    },
                ],
                "chests": [
                    {
                        "cell": [6, 1],
                        "name": "测试宝箱",
                        "file": "entity_default.json",
                        "entityId": 60,
                        "flagId": 50,
                        "content": "测试药水",
                        "contentId": 1,
                        "count": 1,
                        "hidden": false,
                    },
                ],
            }),
        );
        build_indexes(
            "ff5",
            ExportInput {
                maps: vec![map],
                items: Vec::new(),
                characters: None,
                summary: GameDataSummary {
                    game: "ff5".to_owned(),
                    maps: 1,
                },
            },
            StaticTables::default(),
            BuildIndexesExtras {
                npc_door_openers: openers,
                ..BuildIndexesExtras::default()
            },
        )
    }

    fn setup_alcove_io() -> NpcDoorFakeIO {
        let io = NpcDoorFakeIO::new();
        io.edit(|state| {
            state.map_id = 200;
            state.cell = [2, 4];
            state.layers = vec![FakeCollisionLayer::new("GroundCollision", &ALCOVE_ROWS)];
            state.entities = vec![
                entity(json!({"id": 8, "active": true, "kind": "Npc", "name": "测试柜台员", "cell": [2, 1]})),
                entity(json!({"id": 9, "active": true, "kind": "RelayInteraction", "name": "RelayInteraction", "cell": [2, 2]})),
                entity(json!({"id": 40, "active": true, "kind": "DefaultEntity", "name": "测试柜台门上", "cell": [4, 3]})),
                entity(json!({"id": 41, "active": true, "kind": "DefaultEntity", "name": "测试柜台门下", "cell": [4, 4]})),
                entity(json!({"id": 60, "active": true, "kind": "TreasureBox", "name": "测试宝箱", "cell": [6, 1], "opened": false})),
            ];
        });
        io
    }

    fn set_entities_active(state: &mut FakeWalkState, ids: &[i64], active: bool) {
        for entity in &mut state.entities {
            let id = entity.get("id").and_then(Value::as_i64);
            if id.is_some_and(|id| ids.contains(&id))
                && let Some(object) = entity.as_object_mut()
            {
                object.insert("active".to_owned(), json!(active));
            }
        }
    }

    #[tokio::test]
    async fn interact_at_keeps_the_door_choice_evidence_and_the_chest_evidence_together() {
        let data = alcove_game_data(vec![
            make_opener(40, [4, 3], "测试柜台门上", Some(0), Some(2)),
            make_opener(41, [4, 4], "测试柜台门下", Some(0), Some(2)),
        ]);
        let io = Arc::new(setup_alcove_io());
        let confirm_io = io.clone();
        let chest_opened = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let chest_opened_handler = chest_opened.clone();
        io.set_on_confirm_at(move |cell, dir, state| {
            if cell == [2, 3] && dir == "Up" {
                state.state = Some("Message".to_owned());
                state.dialog = true;
                state.choice_open = true;
                state.choice_options = vec!["继续".to_owned(), "离开".to_owned()];
                state.choice_cursor = Some(0);
                return;
            }
            let chest_cell = (cell == [5, 1] && dir == "Right") || (cell == [6, 2] && dir == "Up");
            if chest_cell && !chest_opened_handler.load(std::sync::atomic::Ordering::SeqCst) {
                chest_opened_handler.store(true, std::sync::atomic::Ordering::SeqCst);
                confirm_io.set_chest_opened(true);
                for entity in &mut state.entities {
                    if entity.get("id").and_then(Value::as_i64) == Some(60)
                        && let Some(object) = entity.as_object_mut()
                    {
                        object.insert("opened".to_owned(), json!(true));
                    }
                }
                state.dialog = true;
                state.dialog_lines = vec!["获得了测试药水。".to_owned()];
            }
        });
        io.set_on_choice_confirm(|index, state| {
            if index == 0 {
                set_entities_active(state, &[40, 41], false);
                state.dialog = true;
            }
        });
        let cancel = CancellationToken::new();
        let acted = interact_at(
            io.as_ref(),
            &cancel,
            InteractionTarget {
                entity_id: Some(Some(60)),
                flag_id: Some(Some(50)),
                name: Some(Some("测试宝箱".to_owned())),
                ..target(InteractionKind::Chest, 200, [6, 1])
            },
            InteractOptions::new(&data),
        )
        .await
        .expect("interact_at");

        assert_eq!(acted.kind(), "done");
        let done = done(&acted);
        assert!(
            done.effects.iter().any(|effect| matches!(
                effect,
                super::super::types::EvidenceEffect::Choice { detail, .. }
                    if detail.contains("测试柜台门")
                        && detail.contains("测试柜台员")
                        && detail.contains("第 0 项「继续」")
            )),
            "交互证据应包含开门对话与选项记录"
        );
        assert!(done.effects.iter().any(|effect| matches!(
            effect,
            super::super::types::EvidenceEffect::ChestFlag {
                flag_id: 50,
                after: Some(true),
                ..
            }
        )));
    }

    #[tokio::test]
    async fn interact_at_hands_off_a_null_choice_index_door_choice_to_the_caller() {
        let data = alcove_game_data(vec![
            make_opener(40, [4, 3], "测试柜台门上", None, None),
            make_opener(41, [4, 4], "测试柜台门下", None, None),
        ]);
        let io = setup_alcove_io();
        io.set_on_confirm_at(|cell, dir, state| {
            if cell == [2, 3] && dir == "Up" {
                state.state = Some("Message".to_owned());
                state.dialog = true;
                state.choice_open = true;
                state.choice_options = vec!["是".to_owned(), "否".to_owned()];
                state.choice_cursor = Some(0);
            }
        });
        let cancel = CancellationToken::new();
        let acted = interact_at(
            &io,
            &cancel,
            InteractionTarget {
                entity_id: Some(Some(60)),
                flag_id: Some(Some(50)),
                name: Some(Some("测试宝箱".to_owned())),
                ..target(InteractionKind::Chest, 200, [6, 1])
            },
            InteractOptions::new(&data),
        )
        .await
        .expect("interact_at");

        assert_eq!(acted.kind(), "handoff");
        let handoff = handoff(&acted);
        assert_eq!(
            handoff.reason,
            super::super::types::InteractHandoffReason::Choice
        );
        match &handoff.scene {
            StoryScene::Choice(scene) => {
                assert_eq!(scene.choice.options, vec!["是".to_owned(), "否".to_owned()]);
            }
            other => panic!("expected choice scene, got {}", other.kind()),
        }
    }
}
