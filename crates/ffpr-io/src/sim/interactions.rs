//! Confirm-key interactions of the offline fake game (`docs/migration-plan.md` §2 principles 1–2,
//! §6 M4; `docs/rust-plan.md` §2 R2).
//!
//! Corresponds to TypeScript `src/io/sim/interactions.ts`. The party faces a cell and the fake
//! game uses the exported objects on the cell in front: chests open once per chest flag, NPCs with
//! a script replay that script, save points are recognized, and story events that are not chests
//! or NPCs belong to events.rs. A restore point is not special: its same-cell event object decides
//! whether it is stepped on or confirmed, and its own script does the healing and dialog (11-24
//! live map 192).

use std::sync::Arc;

use ffpr_data::{
    ActionSide, BoundObjectKind, CellTuple, EventNode, FlagGraph, ItemKind, MapNpc, TriggerMode,
    action_direction_allows, action_side_of_facing, action_side_text, trigger_mode_of,
};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio_util::sync::CancellationToken;

use super::effects::{
    ApplyEventEffectsOptions, ApplyEventEffectsResult, EventLayers, EventScriptStatus,
    SimEffectsError, apply_event_effects,
};
use super::events::{
    ConfirmEventTrigger, SimEventError, SimEventTrigger, TriggeredEvent, cell_in_front,
    find_triggered_events, finish_triggered_event,
};
use super::repository::GameRepository;
use super::state::{GameState, SimStateError};
use super::types::{Facing, ItemStack};

/// Errors returned by [`interact_at`].
///
/// Chinese error messages match `src/io/sim/interactions.ts` and the modules it calls.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
#[error("{0}")]
pub struct SimInteractionError(pub String);

impl SimInteractionError {
    fn new(message: impl Into<String>) -> Self {
        Self(message.into())
    }
}

impl From<SimEventError> for SimInteractionError {
    fn from(error: SimEventError) -> Self {
        Self(error.0)
    }
}

impl From<SimEffectsError> for SimInteractionError {
    fn from(error: SimEffectsError) -> Self {
        Self(error.0)
    }
}

impl From<SimStateError> for SimInteractionError {
    fn from(error: SimStateError) -> Self {
        Self(error.0)
    }
}

/// What the confirm key acted on.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum InteractionKind {
    Chest,
    Npc,
    Event,
    Save,
    None,
}

/// Replays one node's effects; the story module uses this to own battles, choices and layers.
pub type InteractionApplyCallback =
    Arc<dyn Fn(&TriggeredEvent) -> Result<ApplyEventEffectsResult, String> + Send + Sync>;
/// Story nodes the confirm should leave to another rule, e.g. a touch jump's own script.
pub type InteractionIgnoreCallback = Arc<dyn Fn(&EventNode) -> bool + Send + Sync>;
/// Opens a clerk's exported product group when the NPC has no script of its own.
pub type InteractionOpenShopCallback = Arc<dyn Fn(i64) -> Result<(), String> + Send + Sync>;

/// Options for [`interact_at`], mirroring `InteractionOptions` in `interactions.ts`.
#[derive(Clone, Default)]
pub struct InteractionOptions {
    /// Shared event-layer recorder; use the same one as events.rs.
    pub layers: Option<EventLayers>,
    /// Replay one node's effects; the story module uses this to own battles, choices and layers.
    pub apply: Option<InteractionApplyCallback>,
    /// Story nodes the confirm should leave to another rule, e.g. a touch jump's own script.
    pub ignore: Option<InteractionIgnoreCallback>,
    /// Open a clerk's exported product group when the NPC has no script of its own.
    pub open_shop: Option<InteractionOpenShopCallback>,
    pub signal: Option<CancellationToken>,
}

/// Result of a confirm press, with the same field order as `InteractionResult` in TypeScript.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InteractionResult {
    pub kind: InteractionKind,
    pub cell: CellTuple,
    pub opened: bool,
    pub item: Option<ItemStack>,
    pub money: i64,
    pub events: Vec<TriggeredEvent>,
    pub applied: Vec<ApplyEventEffectsResult>,
    pub reason: Option<String>,
}

const fn action_side(facing: Facing) -> ActionSide {
    match facing {
        Facing::Up => ActionSide::Up,
        Facing::Right => ActionSide::Right,
        Facing::Down => ActionSide::Down,
        Facing::Left => ActionSide::Left,
    }
}

/// Handles a confirm press on the cell in front of `trigger.cell`.
pub fn interact_at(
    state: &GameState,
    repository: &GameRepository,
    graph: &FlagGraph,
    trigger: &ConfirmEventTrigger,
    options: InteractionOptions,
) -> Result<InteractionResult, SimInteractionError> {
    let target = cell_in_front(trigger.cell, trigger.facing);
    let objects = repository.objects_on(trigger.map_id, target, Some(state));
    let layers = options.layers.clone().unwrap_or_default();
    let side = action_side_of_facing(action_side(trigger.facing));
    if let Some(chest) = objects.chests.first() {
        if !action_direction_allows(chest.accept_action_direction, side) {
            return Ok(no_reaction(target, trigger.facing, &chest.name));
        }
        return open_chest(
            state,
            repository,
            trigger.map_id,
            target,
            chest.content_id,
            chest.content_num,
            chest.flag_id,
        );
    }
    if let Some(hidden) = objects.hidden_items.first() {
        if !action_direction_allows(hidden.accept_action_direction, side) {
            return Ok(no_reaction(target, trigger.facing, "隐藏道具"));
        }
        // An unflagged hidden item with a script is a script-driven object, not a chest: its
        // GetItem/SetFlag effects live in the bound event script (map 40's (38,20) sc_e_0362_1 is
        // one). Treating it as a chest refused it for lacking a flag and never ran the script, so
        // the station saw no change. Let the event path below replay the script and pause on its
        // dialog/choice like any other confirm event.
        if hidden.flag_id.is_some() || hidden.script.is_none() {
            return open_chest(
                state,
                repository,
                trigger.map_id,
                target,
                hidden.content_id,
                hidden.content_num,
                hidden.flag_id,
            );
        }
    }
    if let Some(npc) = objects.npcs.first() {
        return interact_npc(
            state, repository, graph, trigger, target, npc, &options, &layers, false,
        );
    }
    if let Some(save) = objects.save_points.first() {
        if !action_direction_allows(save.accept_action_direction, side) {
            return Ok(no_reaction(target, trigger.facing, &save.name));
        }
        return Ok(empty(
            InteractionKind::Save,
            target,
            Some(format!("存档点「{}」只被识别，假游戏不写存档", save.name)),
        ));
    }
    let confirm_events: Vec<&ffpr_data::MapEvent> = objects
        .events
        .iter()
        .filter(|event| trigger_mode_of(&event.event) == TriggerMode::Confirm)
        .collect();
    if !confirm_events.is_empty()
        && !confirm_events
            .iter()
            .any(|event| action_direction_allows(event.accept_action_direction, side))
    {
        let name = confirm_events
            .first()
            .map_or("事件", |event| event.name.as_str());
        return Ok(no_reaction(target, trigger.facing, name));
    }
    let sim_trigger = SimEventTrigger::from(trigger);
    let events: Vec<TriggeredEvent> =
        find_triggered_events(state, repository, graph, &sim_trigger)?
            .into_iter()
            .filter(|event| {
                event.node.object_kind == BoundObjectKind::Event
                    && !options
                        .ignore
                        .as_ref()
                        .is_some_and(|ignore| ignore(&event.node))
            })
            .collect();
    if !events.is_empty() {
        return run_events(
            InteractionKind::Event,
            state,
            events,
            target,
            repository,
            &options,
            &layers,
        );
    }
    // An NPC behind a counter (FF5's RelayInteraction cell, e.g. map 43/45 shop clerks and 12-13
    // map 31 Beginner's Hall receptionist). The counter cell in front is unwalkable and has no
    // exported interactive object of its own; the player talks to the NPC one cell beyond it.
    // Check a shop clerk before scripted NPCs: map 37 has both the active shop clerk (entity 1)
    // and a late-game event-layer NPC (entity 31, ev_e_0175) on the same cell behind the counter.
    let beyond = cell_in_front(target, trigger.facing);
    if !repository
        .can_walk(trigger.map_id, target, None, Some(state))
        .walkable
    {
        let beyond_npcs = repository
            .objects_on(trigger.map_id, beyond, Some(state))
            .npcs;
        if let Some(clerk) = beyond_npcs
            .iter()
            .find(|candidate| candidate.shop_id.is_some())
            && let Some(shop_id) = clerk.shop_id
        {
            let Some(open_shop) = &options.open_shop else {
                return Err(SimInteractionError::new(format!(
                    "假游戏店员「{}」的商店 {shop_id} 没有打开入口",
                    clerk.name
                )));
            };
            open_shop(shop_id).map_err(SimInteractionError::new)?;
            return Ok(empty(
                InteractionKind::Npc,
                target,
                Some(format!("隔着柜台打开商店 {shop_id}")),
            ));
        }
        if let Some(relay_npc) = beyond_npcs.first() {
            let relay_trigger = ConfirmEventTrigger {
                map_id: trigger.map_id,
                cell: target,
                facing: trigger.facing,
            };
            return interact_npc(
                state,
                repository,
                graph,
                &relay_trigger,
                beyond,
                relay_npc,
                &options,
                &layers,
                true,
            );
        }
    }
    Ok(empty(
        InteractionKind::None,
        target,
        Some(format!("格子 ({},{}) 没有可交互对象", target[0], target[1])),
    ))
}

#[allow(clippy::too_many_arguments)]
fn interact_npc(
    state: &GameState,
    repository: &GameRepository,
    graph: &FlagGraph,
    trigger: &ConfirmEventTrigger,
    npc_cell: CellTuple,
    npc: &MapNpc,
    options: &InteractionOptions,
    layers: &EventLayers,
    across_counter: bool,
) -> Result<InteractionResult, SimInteractionError> {
    let side = action_side_of_facing(action_side(trigger.facing));
    if !action_direction_allows(npc.accept_action_direction, side) {
        return Ok(no_reaction(npc_cell, trigger.facing, &npc.name));
    }
    let at_cell = find_triggered_events(
        state,
        repository,
        graph,
        &SimEventTrigger::Confirm {
            map_id: trigger.map_id,
            cell: trigger.cell,
            facing: trigger.facing,
        },
    )?;
    let npc_events: Vec<TriggeredEvent> = at_cell
        .iter()
        .filter(|event| event.node.object_kind == BoundObjectKind::Npc)
        .cloned()
        .collect();
    let events = if npc_events.is_empty() {
        at_cell
    } else {
        npc_events
    };
    if events.is_empty() {
        if let Some(shop_id) = npc.shop_id {
            let Some(open_shop) = &options.open_shop else {
                return Err(SimInteractionError::new(format!(
                    "假游戏店员「{}」的商店 {shop_id} 没有打开入口",
                    npc.name
                )));
            };
            open_shop(shop_id).map_err(SimInteractionError::new)?;
            let prefix = if across_counter { "隔着柜台" } else { "" };
            return Ok(empty(
                InteractionKind::Npc,
                npc_cell,
                Some(format!("{prefix}打开商店 {shop_id}")),
            ));
        }
        if let Some(message_key) = &npc.message_key {
            state.open_dialog(message_key.clone());
            return Ok(empty(
                InteractionKind::Npc,
                npc_cell,
                Some(format!("对话 {message_key}")),
            ));
        }
        return Ok(empty(
            InteractionKind::Npc,
            npc_cell,
            Some("这个 NPC 没有脚本，只算搭话".to_owned()),
        ));
    }
    run_events(
        InteractionKind::Npc,
        state,
        events,
        npc_cell,
        repository,
        options,
        layers,
    )
}

/// Wrong side means the real game's confirm has no reaction at all.
fn no_reaction(cell: CellTuple, facing: Facing, name: &str) -> InteractionResult {
    let side_text = action_side_text(action_side_of_facing(action_side(facing)));
    empty(
        InteractionKind::None,
        cell,
        Some(format!(
            "方向不对：不能从{side_text}边调查「{name}」，没有反应"
        )),
    )
}

fn open_chest(
    state: &GameState,
    repository: &GameRepository,
    map_id: i64,
    cell: CellTuple,
    content_id: i64,
    content_num: Option<i64>,
    flag_id: Option<i64>,
) -> Result<InteractionResult, SimInteractionError> {
    let Some(flag_id) = flag_id else {
        return Ok(empty(
            InteractionKind::Chest,
            cell,
            Some("宝箱没有旗标，假游戏不能保证只开一次".to_owned()),
        ));
    };
    if state.is_chest_open(map_id, flag_id) {
        return Ok(empty(
            InteractionKind::Chest,
            cell,
            Some("宝箱已经开过，再按也没有效果".to_owned()),
        ));
    }
    let count = match content_num {
        Some(count) if count > 0 => count,
        _ => 1,
    };
    let item = repository
        .game_data()
        .items
        .iter()
        .find(|candidate| candidate.id == content_id);
    if item.is_some_and(|item| item.kind == ItemKind::Gil) {
        state.open_chest(map_id, flag_id, None)?;
        state.add_money(count)?;
        return Ok(InteractionResult {
            kind: InteractionKind::Chest,
            cell,
            opened: true,
            item: Some(ItemStack {
                item_id: content_id,
                count,
            }),
            money: count,
            events: Vec::new(),
            applied: Vec::new(),
            reason: None,
        });
    }
    state.open_chest(
        map_id,
        flag_id,
        Some(ItemStack {
            item_id: content_id,
            count,
        }),
    )?;
    Ok(InteractionResult {
        kind: InteractionKind::Chest,
        cell,
        opened: true,
        item: Some(ItemStack {
            item_id: content_id,
            count,
        }),
        money: 0,
        events: Vec::new(),
        applied: Vec::new(),
        reason: None,
    })
}

#[allow(clippy::too_many_arguments)]
fn run_events(
    kind: InteractionKind,
    state: &GameState,
    events: Vec<TriggeredEvent>,
    cell: CellTuple,
    repository: &GameRepository,
    options: &InteractionOptions,
    layers: &EventLayers,
) -> Result<InteractionResult, SimInteractionError> {
    let mut applied = Vec::new();
    for event in &events {
        let result = if let Some(apply) = &options.apply {
            apply(event).map_err(SimInteractionError::new)?
        } else {
            let mut effect_options = ApplyEventEffectsOptions::new(repository.clone());
            effect_options.layers = Some(layers.clone());
            effect_options.signal = options.signal.clone();
            effect_options.event_id = Some(event.node.id.clone());
            apply_event_effects(state, &event.effects, effect_options)?
        };
        let done = result.status == EventScriptStatus::Done;
        applied.push(result);
        if !done {
            break;
        }
        // Without the story module this is the whole replay; mark after it finished, not on lookup.
        finish_triggered_event(state, &event.node, Some(repository));
    }
    Ok(InteractionResult {
        kind,
        cell,
        opened: false,
        item: None,
        money: 0,
        events,
        applied,
        reason: None,
    })
}

fn empty(kind: InteractionKind, cell: CellTuple, reason: Option<String>) -> InteractionResult {
    InteractionResult {
        kind,
        cell,
        opened: false,
        item: None,
        money: 0,
        events: Vec::new(),
        applied: Vec::new(),
        reason,
    }
}

#[cfg(test)]
mod tests {
    use super::{InteractionKind, InteractionOptions, interact_at};
    use crate::sim::effects::{EventLayers, EventScriptStatus};
    use crate::sim::events::ConfirmEventTrigger;
    use crate::sim::state::GameState;
    use crate::sim::testing::events_fixture_repository;
    use crate::sim::types::{
        CellTuple, Facing, GameScene, GameStateInit, PartyMemberState, PositionState,
    };

    fn party() -> Vec<PartyMemberState> {
        vec![PartyMemberState {
            character_id: None,
            name: "测试勇者".to_owned(),
            job_id: None,
            job: "自由人".to_owned(),
            level: 1,
            hp: 10,
            max_hp: 30,
            mp: 2,
            max_mp: 5,
            statuses: Vec::new(),
            skills: Vec::new(),
            equipment: None,
            experience: None,
            stats: None,
        }]
    }

    fn state_at(cell: CellTuple, facing: Facing) -> GameState {
        let mut init = GameStateInit::new(PositionState {
            map_id: 10,
            cell,
            layer: Some(1),
            facing,
        });
        init.party = Some(party());
        GameState::new(init).expect("interactions test state")
    }

    fn trigger(cell: CellTuple, facing: Facing) -> ConfirmEventTrigger {
        ConfirmEventTrigger {
            map_id: 10,
            cell,
            facing,
        }
    }

    #[tokio::test]
    async fn a_chest_opens_once_by_its_flag_and_a_second_press_changes_nothing() {
        let (repository, graph) = events_fixture_repository().await;
        let state = state_at([2, 1], Facing::Left);
        let first = interact_at(
            &state,
            &repository,
            &graph,
            &trigger([2, 1], Facing::Left),
            InteractionOptions::default(),
        )
        .expect("first chest press");
        assert_eq!(first.kind, InteractionKind::Chest);
        assert!(first.opened);
        assert_eq!(
            first.item,
            Some(crate::sim::types::ItemStack {
                item_id: 10,
                count: 2
            })
        );
        assert_eq!(
            state
                .snapshot()
                .items
                .iter()
                .find(|item| item.item_id == 10)
                .map(|item| item.count),
            Some(2)
        );
        assert!(state.is_chest_open(10, 11));

        let second = interact_at(
            &state,
            &repository,
            &graph,
            &trigger([2, 1], Facing::Left),
            InteractionOptions::default(),
        )
        .expect("second chest press");
        assert_eq!(second.kind, InteractionKind::Chest);
        assert!(!second.opened);
        assert!(
            second
                .reason
                .as_deref()
                .is_some_and(|reason| reason.contains("已经开过"))
        );
        assert_eq!(
            state
                .snapshot()
                .items
                .iter()
                .find(|item| item.item_id == 10)
                .map(|item| item.count),
            Some(2)
        );
    }

    #[tokio::test]
    async fn a_chest_restricted_to_its_right_side_does_nothing_when_confirmed_from_the_left() {
        let (repository, graph) = events_fixture_repository().await;
        let state = state_at([0, 1], Facing::Right);
        let result = interact_at(
            &state,
            &repository,
            &graph,
            &trigger([0, 1], Facing::Right),
            InteractionOptions::default(),
        )
        .expect("restricted chest press");
        assert_eq!(result.kind, InteractionKind::None);
        assert!(
            result
                .reason
                .as_deref()
                .is_some_and(|reason| reason.contains("方向不对"))
        );
        assert!(!state.is_chest_open(10, 11));
        assert!(state.snapshot().items.is_empty());
    }

    #[tokio::test]
    async fn an_npc_with_a_script_runs_that_script_and_can_be_talked_to_again() {
        let (repository, graph) = events_fixture_repository().await;
        let state = state_at([2, 2], Facing::Down);
        let layers = EventLayers::new();
        let options = InteractionOptions {
            layers: Some(layers.clone()),
            ..InteractionOptions::default()
        };
        let first = interact_at(
            &state,
            &repository,
            &graph,
            &trigger([2, 2], Facing::Down),
            options.clone(),
        )
        .expect("first npc talk");
        assert_eq!(first.kind, InteractionKind::Npc);
        assert_eq!(first.events.len(), 1);
        assert_eq!(first.applied[0].status, EventScriptStatus::Done);
        assert_eq!(state.flag_value("ScenarioFlag1", 60), Some(1));

        let second = interact_at(
            &state,
            &repository,
            &graph,
            &trigger([2, 2], Facing::Down),
            options,
        )
        .expect("second npc talk");
        assert_eq!(second.kind, InteractionKind::Npc);
        assert_eq!(second.events.len(), 1);
    }

    #[tokio::test]
    async fn an_unflagged_hidden_item_with_a_script_runs_its_bound_event_script() {
        let (repository, graph) = events_fixture_repository().await;
        let state = state_at([2, 4], Facing::Right);
        let result = interact_at(
            &state,
            &repository,
            &graph,
            &trigger([2, 4], Facing::Right),
            InteractionOptions::default(),
        )
        .expect("hidden item press");
        assert_eq!(result.kind, InteractionKind::Event);
        assert_eq!(result.events.len(), 1);
        assert_eq!(result.events[0].node.script_name, "sc_e_choice");
        assert_eq!(result.applied[0].status, EventScriptStatus::Choice);
        assert_eq!(state.snapshot().scene, GameScene::Choice);
    }

    #[tokio::test]
    async fn a_save_point_is_recognized_without_pretending_a_save_was_written() {
        let (repository, graph) = events_fixture_repository().await;
        let state = state_at([1, 2], Facing::Down);
        let before = state.snapshot();
        let result = interact_at(
            &state,
            &repository,
            &graph,
            &trigger([1, 2], Facing::Down),
            InteractionOptions::default(),
        )
        .expect("save point press");
        assert_eq!(result.kind, InteractionKind::Save);
        assert!(
            result
                .reason
                .as_deref()
                .is_some_and(|reason| reason.contains("不写存档"))
        );
        assert_eq!(state.snapshot(), before);
    }

    #[tokio::test]
    async fn confirming_at_an_empty_cell_has_no_effect() {
        let (repository, graph) = events_fixture_repository().await;
        let state = state_at([4, 5], Facing::Left);
        let before = state.snapshot();
        let result = interact_at(
            &state,
            &repository,
            &graph,
            &trigger([4, 5], Facing::Left),
            InteractionOptions::default(),
        )
        .expect("empty cell press");
        assert_eq!(result.kind, InteractionKind::None);
        assert_eq!(state.snapshot(), before);
    }
}
